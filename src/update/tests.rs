//! The updater end to end against a local fake of GitHub (plain HTTP on 127.0.0.1): a release
//! signed with a test key is found, downloaded, checked and staged, and the swap puts it in place
//! of a fake installed executable, leaving exactly one executable beside it. Nothing here touches
//! the network, the real update folder or a running Chigosapp.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{Ed25519KeyPair, KeyPair};

use crate::update::github::GitHub;
use crate::update::sign::{manifest, sha256_hex, sign};
use crate::update::{Release, State, check, in_cargo_target, newer, stage, swap, zip};

const SEED: [u8; 32] = [42; 32];

fn seed() -> String {
    STANDARD.encode(SEED)
}

fn key() -> [u8; 32] {
    let pair = Ed25519KeyPair::from_seed_unchecked(&SEED).unwrap();
    pair.public_key().as_ref().try_into().unwrap()
}

/// A folder of its own under the temporary folder, empty.
fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "chigosapp-update-test-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    fn status(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: b"{}".to_vec(),
        }
    }

    fn redirect(to: &str) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".to_owned(), to.to_owned())],
            body: Vec::new(),
        }
    }
}

/// GitHub's API, release pages and downloads, served from memory; unknown paths answer 404.
struct Fake {
    base: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Fake {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
        let requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let (served, seen) = (routes.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let mut head = Vec::new();
                let mut byte = [0u8; 1];
                while !head.ends_with(b"\r\n\r\n") {
                    match stream.read(&mut byte) {
                        Ok(1) => head.push(byte[0]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or_default().to_owned();
                let path = words.next().unwrap_or_default().to_owned();
                seen.lock().unwrap().push(head.clone());
                let reply = served
                    .lock()
                    .unwrap()
                    .get(&path)
                    .cloned()
                    .unwrap_or_else(|| Reply::status(404));
                let mut out = format!(
                    "HTTP/1.1 {} Fake\r\nContent-Length: {}\r\nConnection: close\r\n",
                    reply.status,
                    reply.body.len()
                );
                for (name, value) in &reply.headers {
                    out.push_str(&format!("{name}: {value}\r\n"));
                }
                out.push_str("\r\n");
                let _ = stream.write_all(out.as_bytes());
                if method != "HEAD" {
                    let _ = stream.write_all(&reply.body);
                }
                let _ = stream.flush();
            }
        });
        Self {
            base,
            routes,
            requests,
        }
    }

    fn route(&self, path: &str, reply: Reply) {
        self.routes.lock().unwrap().insert(path.to_owned(), reply);
    }

    fn github(&self) -> GitHub {
        GitHub::at(
            &format!("{}/api/latest", self.base),
            &format!("{}/releases/latest", self.base),
            &format!("{}/download", self.base),
        )
    }

    /// Serves `files` under `tag`'s download folder, and the API naming them as the latest.
    fn publish(&self, tag: &str, files: &[(String, Vec<u8>)]) {
        let assets: Vec<serde_json::Value> = files
            .iter()
            .map(|(name, _)| {
                serde_json::json!({
                    "name": name,
                    "browser_download_url": format!("{}/download/{tag}/{name}", self.base),
                })
            })
            .collect();
        let api = serde_json::json!({ "tag_name": tag, "assets": assets }).to_string();
        self.route("/api/latest", Reply::ok(api));
        for (name, bytes) in files {
            self.route(&format!("/download/{tag}/{name}"), Reply::ok(bytes.clone()));
        }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn zip_downloads(&self) -> usize {
        self.requests()
            .iter()
            .filter(|request| request.contains(".zip HTTP"))
            .count()
    }
}

/// A release's files as the workflow publishes them: the zip with `exe` inside, its SHA-256 and
/// the signature of `signed_as` and the executable's hash by `seed`.
fn release_files(version: &str, exe: &[u8], signed_as: &str, seed: &str) -> Vec<(String, Vec<u8>)> {
    let archive = zip::build(&[
        ("Chigosapp/README.txt", b"read me", false),
        ("Chigosapp/chigosapp.exe", exe, true),
        ("Chigosapp/LICENSE", b"MIT", true),
    ]);
    let zip_name = Release::zip_name(version);
    let sum = format!("{}  {zip_name}\n", sha256_hex(&archive));
    let signature = sign(seed, &manifest(signed_as, &sha256_hex(exe))).unwrap();
    vec![
        (zip_name.clone(), archive),
        (format!("{zip_name}.sha256"), sum.into_bytes()),
        (format!("{zip_name}.sig"), signature.into_bytes()),
    ]
}

fn program(seed: u32) -> Vec<u8> {
    (0..300_000u32)
        .map(|i| (i.wrapping_mul(7).wrapping_add(seed) % 253) as u8)
        .collect()
}

#[test]
fn a_signed_release_is_found_downloaded_staged_and_installed() {
    let fake = Fake::start();
    let exe = program(1);
    fake.publish("v0.2.0", &release_files("0.2.0", &exe, "0.2.0", &seed()));
    let dir = temp("round-trip");
    let stage_dir = dir.join("update");

    let mut states = Vec::new();
    let staged = check("0.1.0", &fake.github(), &key(), &stage_dir, &mut |state| {
        states.push(state)
    })
    .unwrap();
    assert_eq!(staged.as_deref(), Some("0.2.0"));
    assert!(matches!(
        states.first(),
        Some(State::Downloading { done: 0, .. })
    ));
    assert!(
        states.iter().any(|state| matches!(
            state,
            State::Downloading { done, total: Some(total), .. } if done == total
        )),
        "the download reports its progress to the end"
    );
    assert_eq!(states.last(), Some(&State::Verifying("0.2.0".to_owned())));
    assert_eq!(
        stage::ready(&stage_dir, "0.1.0", &key())
            .unwrap()
            .as_deref(),
        Some("0.2.0")
    );
    assert_eq!(
        stage::ready(&stage_dir, "0.2.0", &key()).unwrap(),
        None,
        "not newer than the version running"
    );
    assert_eq!(std::fs::read(stage::exe(&stage_dir)).unwrap(), exe);

    // Checked again, it is already waiting: nothing is downloaded twice.
    let downloads = fake.zip_downloads();
    let again = check("0.1.0", &fake.github(), &key(), &stage_dir, &mut |_| {}).unwrap();
    assert_eq!(again.as_deref(), Some("0.2.0"));
    assert_eq!(fake.zip_downloads(), downloads);

    // The requests carry nothing about who asks: a generic User-Agent and the basics.
    for request in fake.requests() {
        let request = request.to_lowercase();
        assert!(
            request.contains("\r\nuser-agent: chigosapp-updater\r\n"),
            "{request}"
        );
        for line in request.lines().skip(1).filter(|line| !line.is_empty()) {
            let name = line.split(':').next().unwrap_or_default();
            assert!(
                [
                    "host",
                    "user-agent",
                    "accept",
                    "accept-encoding",
                    "connection"
                ]
                .contains(&name),
                "unexpected header {line}"
            );
        }
    }

    // The swap: the installed executable becomes the staged one, alone in its folder.
    let app = dir.join("app");
    std::fs::create_dir_all(&app).unwrap();
    let installed = app.join("chigosapp.exe");
    std::fs::write(&installed, b"the old version").unwrap();
    swap::install(&stage::exe(&stage_dir), &installed, Duration::from_secs(5)).unwrap();
    assert_eq!(std::fs::read(&installed).unwrap(), exe);
    assert_eq!(files_in(&app), ["chigosapp.exe"]);
    // The new version empties the update folder.
    assert!(stage::clear(&stage_dir));
    assert!(files_in(&stage_dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_or_older_releases_change_nothing() {
    let fake = Fake::start();
    let dir = temp("nothing-new");
    // No release published: the API answers 404.
    assert_eq!(
        check("0.1.0", &fake.github(), &key(), &dir, &mut |_| {}).unwrap(),
        None
    );
    for (tag, version) in [("v0.1.0", "0.1.0"), ("v0.0.9", "0.0.9")] {
        fake.publish(tag, &release_files(version, &program(2), version, &seed()));
        assert_eq!(
            check("0.1.0", &fake.github(), &key(), &dir, &mut |_| {}).unwrap(),
            None
        );
    }
    assert!(files_in(&dir).is_empty());
    assert_eq!(fake.zip_downloads(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rate_limited_api_falls_back_to_the_release_page() {
    let fake = Fake::start();
    let exe = program(3);
    for (name, bytes) in release_files("0.3.0", &exe, "0.3.0", &seed()) {
        fake.route(&format!("/download/v0.3.0/{name}"), Reply::ok(bytes));
    }
    fake.route("/api/latest", Reply::status(403));
    let tag_page = format!("{}/releases/tag/v0.3.0", fake.base);
    fake.route("/releases/latest", Reply::redirect(&tag_page));
    fake.route("/releases/tag/v0.3.0", Reply::ok("the release page"));
    let dir = temp("rate-limited");
    let staged = check("0.2.9", &fake.github(), &key(), &dir, &mut |_| {}).unwrap();
    assert_eq!(staged.as_deref(), Some("0.3.0"));
    assert_eq!(std::fs::read(stage::exe(&dir)).unwrap(), exe);

    // With no release at all, the page goes to the list of releases.
    let empty = Fake::start();
    empty.route("/api/latest", Reply::status(429));
    empty.route(
        "/releases/latest",
        Reply::redirect(&format!("{}/releases", empty.base)),
    );
    empty.route("/releases", Reply::ok("no releases"));
    let nothing = temp("no-release");
    assert_eq!(
        check("0.1.0", &empty.github(), &key(), &nothing, &mut |_| {}).unwrap(),
        None
    );
    assert!(files_in(&nothing).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&nothing);
}

#[test]
fn releases_not_signed_by_the_key_for_their_version_are_refused() {
    let exe = program(4);
    let other_seed = STANDARD.encode([1u8; 32]);
    let mut tampered = release_files("0.2.0", &exe, "0.2.0", &seed());
    let last = tampered[0].1.len() - 30;
    tampered[0].1[last] ^= 0x55;
    let mut unsigned = release_files("0.2.0", &exe, "0.2.0", &seed());
    unsigned.retain(|(name, _)| !name.ends_with(".sig"));
    let cases = [
        (
            "another key",
            release_files("0.2.0", &exe, "0.2.0", &other_seed),
        ),
        // An old signed build published under a newer tag: a downgrade.
        (
            "another version",
            release_files("0.2.0", &exe, "0.1.5", &seed()),
        ),
        ("changed after hashing", tampered),
        ("no signature", unsigned),
    ];
    for (case, files) in cases {
        let fake = Fake::start();
        fake.publish("v0.2.0", &files);
        let dir = temp("refused");
        let result = check("0.1.0", &fake.github(), &key(), &dir, &mut |_| {});
        assert!(result.is_err(), "{case}: {result:?}");
        assert_eq!(stage::version(&dir), None, "{case}");
        assert!(!stage::exe(&dir).exists(), "{case}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // A version a helper could not install is not downloaded again.
    let fake = Fake::start();
    fake.publish("v0.2.0", &release_files("0.2.0", &exe, "0.2.0", &seed()));
    let dir = temp("failed-before");
    stage::mark_failed(&dir, "0.2.0");
    assert!(check("0.1.0", &fake.github(), &key(), &dir, &mut |_| {}).is_err());
    assert_eq!(fake.zip_downloads(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_staged_update_is_checked_again_before_it_runs() {
    let dir = temp("stage");
    let exe = b"the new version".to_vec();
    let signature = sign(&seed(), &manifest("0.2.0", &sha256_hex(&exe))).unwrap();
    stage::write(&dir, "0.2.0", &exe, &signature).unwrap();
    assert_eq!(stage::version(&dir).as_deref(), Some("0.2.0"));
    assert_eq!(
        stage::ready(&dir, "0.1.0", &key()).unwrap().as_deref(),
        Some("0.2.0")
    );
    std::fs::write(stage::exe(&dir), b"something else").unwrap();
    assert!(stage::ready(&dir, "0.1.0", &key()).is_err());
    stage::mark_failed(&dir, "0.2.0");
    assert!(stage::clear(&dir));
    assert_eq!(stage::version(&dir), None);
    assert_eq!(
        stage::failed(&dir).as_deref(),
        Some("0.2.0"),
        "the failed marker outlives a clear"
    );
    assert_eq!(files_in(&dir), ["failed"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn the_swap_waits_for_the_old_copy_and_never_leaves_a_second_executable() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::time::Instant;

    // A short-lived process of our own stands in for the copy that is quitting.
    let mut child = std::process::Command::new("cmd")
        .args(["/C", "ping -n 2 127.0.0.1 >NUL"])
        .spawn()
        .unwrap();
    let started = Instant::now();
    assert!(swap::wait_for_exit(child.id(), Duration::from_secs(20)));
    assert!(started.elapsed() >= Duration::from_millis(500));
    let _ = child.wait();

    let dir = temp("held");
    let app = dir.join("app");
    let staged = dir.join("update");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::create_dir_all(&staged).unwrap();
    let target = app.join("chigosapp.exe");
    let source = staged.join("chigosapp.exe");
    std::fs::write(&target, b"old").unwrap();
    std::fs::write(&source, b"new").unwrap();
    {
        // Held without sharing, as a running image is: it cannot be replaced, and after
        // retrying the old file stays, with no temporary copy beside it.
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&target)
            .unwrap();
        assert!(swap::install(&source, &target, Duration::from_millis(800)).is_err());
        assert!(!swap::temporary(&target).exists());
    }
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
    assert_eq!(files_in(&app), ["chigosapp.exe"]);
    // Let go, it goes through.
    swap::install(&source, &target, Duration::from_secs(5)).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert_eq!(files_in(&app), ["chigosapp.exe"]);
    // A temporary copy left by a helper that was cut off goes at the next start.
    std::fs::write(swap::temporary(&target), b"half").unwrap();
    swap::remove_leftover(&target);
    assert_eq!(files_in(&app), ["chigosapp.exe"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn versions_compare_as_numbers() {
    assert!(newer("0.10.0", "0.9.3"));
    assert!(newer("v1.0.0", "0.99.99"));
    assert!(!newer("0.2.0", "0.2.0"));
    assert!(!newer("0.1.0", "0.2.0"));
    assert!(!newer("0.3.0-beta", "0.2.0"));
    assert!(!newer("1.2", "0.2.0"));
}

#[test]
fn builds_from_source_never_update_themselves() {
    // Tests run from target\debug\deps, inside the Cargo target folder.
    let exe = std::env::current_exe().unwrap();
    assert!(in_cargo_target(&exe));
    let dir = temp("installed");
    assert!(!in_cargo_target(
        &dir.join("Chigosapp").join("chigosapp.exe")
    ));
    let _ = std::fs::remove_dir_all(&dir);
}
