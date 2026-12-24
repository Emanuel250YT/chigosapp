//! Updates from GitHub Releases. A minute after start, and every six hours, the latest release of
//! the public repository is compared with this build's version (Cargo.toml's). A newer one is
//! downloaded in the background: its zip is checked against the SHA-256 published with it, and
//! the `chigosapp.exe` inside against an ed25519 signature by the release key built in
//! ([`sign`]). The verified executable waits in the update folder ([`stage`]) and replaces this
//! one when the app quits, or at once with "Restart to update" ([`swap`]); when the app never got
//! to quit (Windows shut down), the next start puts it in place first.
//!
//! Network failures and missing releases only reach debug.log. Builds from source (debug builds,
//! and executables inside a Cargo target folder, which `cargo build` replaces) never update
//! themselves.

mod github;
mod sign;
mod stage;
mod swap;
/// Also unpacks WhatsApp's Lottie stickers (`crate::playback::lottie`).
pub(crate) mod zip;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};

use crate::paths::debug_log;
use crate::session::Repaint;

/// The executable's name, in release zips and in the update folder.
pub const EXE_NAME: &str = "chigosapp.exe";
const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Long enough after start not to compete with connecting and the first history sync.
const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// The checksum and the signature are a line each.
const SMALL: u64 = 4096;

/// Set when the person asks to restart into the new version: [`finish`] starts it once the
/// window has closed and everything is saved.
static RESTART: AtomicBool = AtomicBool::new(false);
/// Updates are on in this run: the updater started.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// What the updater is doing, for the window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Bytes so far, and of how many when the server says.
    Downloading {
        version: String,
        done: u64,
        total: Option<u64>,
    },
    /// Downloaded: checking its hash and signature.
    Verifying(String),
    /// Verified and waiting in the update folder: it runs from the next start.
    Ready(String),
    /// The last check failed; why is in debug.log only.
    Failed,
}

/// A published release: its version (the tag without its `v`) and files.
pub struct Release {
    pub version: String,
    pub assets: Vec<Asset>,
}

pub struct Asset {
    pub name: String,
    pub url: String,
}

impl Release {
    /// The zip the release workflow publishes for `version`.
    pub fn zip_name(version: &str) -> String {
        format!("Chigosapp-{version}-windows-x64.zip")
    }

    /// The files an update needs: the zip, its SHA-256 and its signature.
    pub fn asset_names(version: &str) -> Vec<String> {
        let zip = Self::zip_name(version);
        vec![format!("{zip}.sha256"), format!("{zip}.sig"), zip]
    }
}

/// Where releases come from: GitHub, or a fake in tests.
pub trait Source {
    /// The latest release; `None` when none is published.
    fn latest(&self) -> anyhow::Result<Option<Release>>;
    /// The file at `url`, at most `most` bytes, telling `progress` the bytes so far and the total
    /// when known.
    fn fetch(
        &self,
        url: &str,
        most: u64,
        progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> anyhow::Result<Vec<u8>>;
}

pub struct Updater {
    state: Mutex<State>,
    /// Wakes the checking thread for a check now; `None` for a fixed (demo) updater.
    wake: Option<Sender<()>>,
    repaint: Option<Repaint>,
}

impl Updater {
    /// Starts checking in the background, or `None` for builds that never update themselves.
    pub fn start(repaint: Repaint) -> Option<Arc<Self>> {
        let exe = std::env::current_exe().ok()?;
        if !updates_itself(&exe) {
            return None;
        }
        ACTIVE.store(true, Ordering::Relaxed);
        let (wake, woken) = std::sync::mpsc::channel();
        let updater = Arc::new(Self {
            state: Mutex::default(),
            wake: Some(wake),
            repaint: Some(repaint),
        });
        let task = updater.clone();
        let spawned = std::thread::Builder::new()
            .name("chigosapp-update".into())
            .spawn(move || task.run(&woken, &stage::dir()));
        if let Err(error) = spawned {
            debug_log(&format!("update: no updater thread: {error}"));
        }
        Some(updater)
    }

    /// An updater that only shows `state` and never checks (demo screenshots).
    pub fn fixed(state: State) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(state),
            wake: None,
            repaint: None,
        })
    }

    pub fn state(&self) -> State {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    pub fn check_now(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.send(());
        }
    }

    fn set(&self, state: State) {
        if let Ok(mut current) = self.state.lock() {
            *current = state;
        }
        if let Some(ctx) = self.repaint.as_ref().and_then(|repaint| repaint.get()) {
            ctx.request_repaint();
        }
    }

    fn run(&self, woken: &Receiver<()>, dir: &Path) {
        // A version an earlier run downloaded but never got to install is ready as it is.
        match stage::ready(dir, CURRENT, &sign::RELEASE_KEY) {
            Ok(Some(version)) => return self.set(State::Ready(version)),
            Ok(None) => {}
            Err(error) => {
                debug_log(&format!("update: {error:#}"));
                stage::clear(dir);
            }
        }
        let mut wait = FIRST_CHECK;
        loop {
            if let Err(RecvTimeoutError::Disconnected) = woken.recv_timeout(wait) {
                return;
            }
            wait = EVERY;
            self.set(State::Checking);
            let source = github::GitHub::official();
            let result = check(CURRENT, &source, &sign::RELEASE_KEY, dir, &mut |state| {
                self.set(state)
            });
            match result {
                Ok(Some(version)) => return self.set(State::Ready(version)),
                Ok(None) => self.set(State::UpToDate),
                Err(error) => {
                    debug_log(&format!("update: {error:#}"));
                    self.set(State::Failed);
                }
            }
        }
    }
}

/// Looks for a release newer than `current` from `source` and, when there is one signed by
/// `key`, keeps its executable in `dir`, telling `report` how the download goes. Returns the
/// version staged, or `None` when `current` is the latest.
pub fn check(
    current: &str,
    source: &dyn Source,
    key: &[u8; 32],
    dir: &Path,
    report: &mut dyn FnMut(State),
) -> anyhow::Result<Option<String>> {
    let Some(release) = source.latest()? else {
        debug_log("update: no release is published yet");
        return Ok(None);
    };
    let version = release.version.clone();
    if !newer(&version, current) {
        return Ok(None);
    }
    if stage::failed(dir).as_deref() == Some(version.as_str()) {
        bail!("{version} could not be installed here before; waiting for a newer release");
    }
    if stage::ready(dir, current, key).ok().flatten().as_deref() == Some(version.as_str()) {
        return Ok(Some(version));
    }
    let zip_name = Release::zip_name(&version);
    let find = |name: &str| {
        release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .ok_or_else(|| anyhow!("release {version} has no {name}"))
    };
    let zip_asset = find(&zip_name)?;
    let sum_asset = find(&format!("{zip_name}.sha256"))?;
    let signature_asset = find(&format!("{zip_name}.sig"))?;
    report(State::Downloading {
        version: version.clone(),
        done: 0,
        total: None,
    });
    let signature = text(source.fetch(&signature_asset.url, SMALL, &mut |_, _| {})?)?;
    let sum = text(source.fetch(&sum_asset.url, SMALL, &mut |_, _| {})?)?;
    let expected = sum
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{zip_name}.sha256 holds no SHA-256");
    }
    let mut shown = None;
    let archive = source.fetch(
        &zip_asset.url,
        zip::MOST_BYTES as u64,
        &mut |done, total| {
            // A repaint per percent (or per megabyte when the size is unknown), not per chunk.
            let step = total.map_or(done >> 20, |total| done * 100 / total.max(1));
            if shown != Some(step) {
                shown = Some(step);
                report(State::Downloading {
                    version: version.clone(),
                    done,
                    total,
                });
            }
        },
    )?;
    report(State::Verifying(version.clone()));
    if sign::sha256_hex(&archive) != expected {
        bail!("{zip_name} does not match its SHA-256");
    }
    let exe = zip::extract(&archive, EXE_NAME)?;
    drop(archive);
    sign::verify(
        key,
        &sign::manifest(&version, &sign::sha256_hex(&exe)),
        &signature,
    )
    .with_context(|| format!("{zip_name} is not signed by the release key as {version}"))?;
    stage::write(dir, &version, &exe, &signature)?;
    debug_log(&format!(
        "update: {version} downloaded and verified; it installs when Chigosapp restarts"
    ));
    Ok(Some(version))
}

fn text(bytes: Vec<u8>) -> anyhow::Result<String> {
    String::from_utf8(bytes).context("not text")
}

/// The flags handled before anything else starts: `--apply-update` (the helper that swaps the
/// executable, see [`swap`]) and `--sign-release <zip>` (the release workflow). Returns the exit
/// code when `args` asked for one of them.
pub fn cli(args: &[String]) -> Option<i32> {
    if let Some(i) = args.iter().position(|arg| arg == swap::FLAG) {
        return Some(swap::helper(&args[i + 1..]));
    }
    let i = args.iter().position(|arg| arg == "--sign-release")?;
    let Some(zip) = args.get(i + 1) else {
        eprintln!("--sign-release needs the release zip");
        return Some(2);
    };
    // Release builds have no console: the workflow reads the exit code and the .sig file.
    Some(match sign::sign_release(Path::new(zip)) {
        Ok(path) => {
            println!("signed: {}", path.display());
            0
        }
        Err(error) => {
            eprintln!("signing failed: {error:#}");
            1
        }
    })
}

/// Called once this launch is the only copy, before the stores open. When an earlier run left a
/// verified update it never got to install, starts the helper to put it in place and returns
/// true: this launch then leaves at once, and the helper starts the new version.
pub fn apply_on_start(args: &[String]) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if !updates_itself(&exe) {
        return false;
    }
    swap::remove_leftover(&exe);
    let dir = stage::dir();
    if args.iter().any(|arg| arg == swap::AFTER) {
        // Started by the helper: the update is in place (or could not be), and the helper may
        // still be leaving the update folder.
        stage::clear_soon(dir);
        return false;
    }
    if stage::version(&dir).is_none() {
        if stage::exe(&dir).exists() {
            stage::clear_soon(dir);
        }
        return false;
    }
    match stage::ready(&dir, CURRENT, &sign::RELEASE_KEY) {
        Ok(Some(version)) => match swap::spawn(&dir, &exe, true) {
            Ok(()) => {
                debug_log(&format!(
                    "update: putting {version} in place before starting"
                ));
                return true;
            }
            Err(error) => debug_log(&format!("update: could not start the helper: {error}")),
        },
        // This version or an older one: already in place.
        Ok(None) => stage::clear_soon(dir),
        Err(error) => {
            debug_log(&format!("update: {error:#}"));
            stage::clear_soon(dir);
        }
    }
    false
}

/// Quits into the new version: [`finish`] starts it once everything is saved.
pub fn request_restart() {
    RESTART.store(true, Ordering::Relaxed);
    // The window clicked is in front now; let the next copy's window come to the front too.
    #[cfg(windows)]
    unsafe {
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Called by `main` last, once the window has closed and the stores are saved: a verified update
/// waiting in the update folder replaces this executable now (and starts, after "Restart to
/// update").
pub fn finish() {
    if !ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let restart = RESTART.load(Ordering::Relaxed);
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let dir = stage::dir();
    let staged = stage::ready(&dir, CURRENT, &sign::RELEASE_KEY).unwrap_or_else(|error| {
        debug_log(&format!("update: {error:#}"));
        stage::clear(&dir);
        None
    });
    if let Some(version) = staged {
        match swap::spawn(&dir, &exe, restart) {
            Ok(()) => {
                debug_log(&format!(
                    "update: installing {version} now that Chigosapp quit"
                ));
                return;
            }
            Err(error) => debug_log(&format!("update: could not start the helper: {error}")),
        }
    }
    if restart && let Err(error) = std::process::Command::new(&exe).spawn() {
        debug_log(&format!("update: could not start again: {error}"));
    }
}

/// This build's version.
pub fn current() -> &'static str {
    CURRENT
}

/// The version after this one, for demo screenshots.
pub fn next_minor() -> String {
    let [major, minor, _] = parse_version(CURRENT).unwrap_or([0, 1, 0]);
    format!("{major}.{}.0", minor + 1)
}

/// Release builds update themselves; builds from source do not: debug builds, and executables
/// inside a Cargo target folder (it holds a CACHEDIR.TAG), which `cargo build` replaces anyway.
/// Only on Windows: the releases and their signatures are made for Windows alone.
fn updates_itself(exe: &Path) -> bool {
    cfg!(windows) && !cfg!(debug_assertions) && !in_cargo_target(exe)
}

fn in_cargo_target(exe: &Path) -> bool {
    exe.ancestors()
        .skip(1)
        .take(4)
        .any(|dir| dir.join("CACHEDIR.TAG").is_file())
}

/// Whether version `a` is newer than `b` ("0.10.0" > "0.9.3"); false when either is not one.
pub fn newer(a: &str, b: &str) -> bool {
    match (parse_version(a), parse_version(b)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// `1.2.3` or `v1.2.3`; nothing else (no pre-releases).
pub fn parse_version(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let mut out = [0; 3];
    for slot in &mut out {
        *slot = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}
