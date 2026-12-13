//! Where Chigosapp keeps its files, and the debug log.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The linked-device session, the message store and settings: `%LOCALAPPDATA%\Chigosapp` on
/// Windows, `$XDG_DATA_HOME/chigosapp` (`~/.local/share/chigosapp`) on Linux and
/// `~/Library/Application Support/Chigosapp` on macOS. Tests get a folder of their own: they
/// never write to a real session's log or files.
pub fn data_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join("chigosapp-test");
    }
    system_data_dir()
}

#[cfg(windows)]
fn system_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Chigosapp")
}

/// Where the data folder is on Linux and macOS, found once. None when this user has no home
/// folder: Chigosapp then refuses to start (`prepare_data_dir`) rather than keep the linked
/// device's keys in a shared folder such as /tmp.
#[cfg(unix)]
static UNIX_DATA_DIR: std::sync::LazyLock<Option<PathBuf>> =
    std::sync::LazyLock::new(find_data_dir);

#[cfg(unix)]
fn system_data_dir() -> PathBuf {
    UNIX_DATA_DIR
        .clone()
        // main stops before anything else runs when there is none (prepare_data_dir).
        .expect("the data folder is found before anything uses it")
}

#[cfg(target_os = "macos")]
fn find_data_dir() -> Option<PathBuf> {
    home_dir().map(|home| home.join("Library/Application Support/Chigosapp"))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn find_data_dir() -> Option<PathBuf> {
    xdg_data_home(std::env::var_os("XDG_DATA_HOME"), home_dir()).map(|dir| dir.join("chigosapp"))
}

/// The XDG base directory for user data: `$XDG_DATA_HOME` when it is an absolute path (the
/// specification says to ignore a relative one), else `~/.local/share`.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_home(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    xdg_data_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            home.filter(|home| home.is_absolute())
                .map(|home| home.join(".local/share"))
        })
}

/// This user's home folder: `$HOME` when it is an absolute path, else the one the user database
/// gives for this user's id (a service or container may start the app without `$HOME`).
#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .or_else(passwd_home)
}

/// The home folder the user database (`getpwuid_r`) gives for this user's id.
#[cfg(unix)]
fn passwd_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    let mut buffer = vec![0u8; 4096];
    loop {
        // SAFETY: `passwd` is plain data; all-zero is a valid value for getpwuid_r to fill.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: `entry`, `buffer` and `found` outlive the call and `buffer.len()` is the
        // buffer's real size; getuid cannot fail.
        let code = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                &mut entry,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
        // The entry did not fit: try again with more room, up to a sane size.
        if code == libc::ERANGE && buffer.len() < 1 << 20 {
            buffer.resize(buffer.len() * 2, 0);
            continue;
        }
        if code != 0 || found.is_null() || entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: getpwuid_r succeeded, so `pw_dir` is a NUL-terminated string inside `buffer`,
        // which is still alive.
        let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
        let dir = PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes()));
        return dir.is_absolute().then_some(dir);
    }
}

/// Finds the data folder before anything touches it and, for a real run (not `demo`), makes it
/// private ([`make_private_dir`]): it holds the linked device's keys. An error means Chigosapp
/// must not start.
#[cfg(unix)]
pub fn prepare_data_dir(demo: bool) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let dir = UNIX_DATA_DIR.as_ref().context(
        "no home folder for this user ($HOME is not set and the user database has none) to keep \
         Chigosapp's data in",
    )?;
    if !demo {
        make_private_dir(dir).with_context(|| format!("the data folder {}", dir.display()))?;
    }
    Ok(())
}

/// Makes `dir` (and its missing parents) and checks it is this user's alone: a real folder, not
/// a link to one elsewhere, owned by this user, with permissions 0700. A new folder in a Unix
/// home is readable by everyone by default, and one made by an older version may be. An error
/// means the folder must not be used; it never names the folder (callers add that where it may
/// be shown).
#[cfg(unix)]
pub fn make_private_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};

    use anyhow::{Context as _, bail};

    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).context("could not make its parent folders")?;
    }
    // mkdir never follows a link in its last part: a link put there is found below.
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(error).context("could not make it");
        }
        _ => {}
    }
    // Everything else goes through this handle, so the folder checked is the folder changed.
    let folder = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(dir)
        .context("it is not a folder of its own (a link or a file?)")?;
    let metadata = folder.metadata().context("could not check it")?;
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    if metadata.uid() != me {
        bail!("it belongs to another user");
    }
    if metadata.mode() & 0o777 != 0o700 {
        folder
            .set_permissions(std::fs::Permissions::from_mode(0o700))
            .context("could not close it to other users")?;
        let mode = folder.metadata().context("could not check it")?.mode();
        if mode & 0o777 != 0o700 {
            bail!("it stays open to other users");
        }
    }
    Ok(())
}

/// A `file://` URI that egui's file loader reads back as `path`. On Windows it must be
/// `file:///C:/dir/name.png`: after `file://` anything not starting with `/` is taken for a
/// network share, so `file://C:\dir\name.png` never loads.
pub fn file_uri(path: &Path) -> String {
    let text = path.display().to_string();
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    if text.starts_with('/') {
        format!("file://{text}")
    } else {
        format!("file:///{text}")
    }
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

static LOG: Mutex<()> = Mutex::new(());
/// Demo runs log to the temporary folder: they never touch a real session's folder.
static DEMO_LOG: AtomicBool = AtomicBool::new(false);

pub fn log_to_temp() {
    DEMO_LOG.store(true, Ordering::Relaxed);
}

/// A demo run (`--demo`, `--demo-login`): nothing is written to the real data folder.
pub fn demo_run() -> bool {
    DEMO_LOG.load(Ordering::Relaxed)
}

/// Stickers made here and the ones downloaded for the stickers tab. Demo runs keep theirs in the
/// temporary folder.
pub fn stickers_dir() -> PathBuf {
    if demo_run() {
        std::env::temp_dir().join("chigosapp-demo").join("stickers")
    } else {
        data_dir().join("stickers")
    }
}

/// Appends one line to `debug.log`. Never message text or phone numbers: only states and errors.
pub fn debug_log(line: &str) {
    let _guard = LOG.lock();
    let dir = if DEMO_LOG.load(Ordering::Relaxed) {
        std::env::temp_dir().join("chigosapp-demo")
    } else {
        data_dir()
    };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("debug.log");
    // Keep the log small: start over past 2 MB.
    if std::fs::metadata(&path)
        .map(|m| m.len() > 2 * 1024 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(file, "{stamp} {}", redact(line));
    }
}

/// Library modules whose debug lines are kept when send diagnostics are on
/// (`CHIGOSAPP_DEBUG_SEND=1`): sending, device lists and prekeys, where a failed group send is
/// decided. Like every log line they pass through [`redact`].
const SEND_TARGETS: &[&str] = &[
    "whatsapp_rust::send",
    "whatsapp_rust::send::group_repair",
    "whatsapp_rust::usync",
    "whatsapp_rust::client::device_registry",
    "whatsapp_rust::prekeys",
    "whatsapp_rust::features::groups",
];

/// Sends the protocol library's warnings and errors to `debug.log`.
pub struct FileLogger;

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
            || (metadata.level() <= log::Level::Debug
                && send_diagnostics()
                && SEND_TARGETS.contains(&metadata.target()))
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            debug_log(&format!(
                "{} {}: {}",
                record.level(),
                record.target(),
                record.args()
            ));
        }
    }

    fn flush(&self) {}
}

fn send_diagnostics() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("CHIGOSAPP_DEBUG_SEND").is_some_and(|v| v == "1"))
}

/// Masks every run of seven or more digits (phone numbers, LIDs, group ids) so the log never
/// holds who someone is.
pub fn redact(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut digits = String::new();
    let flush = |digits: &mut String, out: &mut String| {
        if digits.len() >= 7 {
            out.push_str("<n>");
        } else {
            out.push_str(digits);
        }
        digits.clear();
    };
    for c in line.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            flush(&mut digits, &mut out);
            out.push(c);
        }
    }
    flush(&mut digits, &mut out);
    out
}

pub fn install_logger() {
    static LOGGER: FileLogger = FileLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(if send_diagnostics() {
            log::LevelFilter::Debug
        } else {
            log::LevelFilter::Warn
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_paths_make_loadable_file_uris() {
        let uri = file_uri(Path::new(r"C:\Users\a b\media\x.preview.png"));
        assert_eq!(uri, "file:///C:/Users/a b/media/x.preview.png");
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_paths_make_file_uris() {
        assert_eq!(file_uri(Path::new("/home/a/x.png")), "file:///home/a/x.png");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn linux_keeps_data_where_xdg_says() {
        let home = || Some(PathBuf::from("/home/a"));
        assert_eq!(
            xdg_data_home(Some("/data".into()), home()),
            Some(PathBuf::from("/data"))
        );
        // A relative XDG_DATA_HOME is ignored, as the specification says.
        assert_eq!(
            xdg_data_home(Some("data".into()), home()),
            Some(PathBuf::from("/home/a/.local/share"))
        );
        assert_eq!(
            xdg_data_home(None, home()),
            Some(PathBuf::from("/home/a/.local/share"))
        );
        assert_eq!(xdg_data_home(None, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn private_folders_are_made_closed_and_links_refused() {
        use std::os::unix::fs::PermissionsExt;

        let mode = |dir: &Path| std::fs::metadata(dir).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!("chigosapp-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Made with its parents, closed to others.
        let dir = root.join("share").join("chigosapp");
        make_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // An open one (as an older version left it) is closed.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        make_private_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // A link in its place, even to a folder of this user's, is refused and left alone.
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o755)).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
        assert!(make_private_dir(&link).is_err());
        assert_eq!(mode(&elsewhere), 0o755);
        // So is a file.
        let file = root.join("file");
        std::fs::write(&file, "x").unwrap();
        assert!(make_private_dir(&file).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_user_database_knows_the_home_folder() {
        // Whatever $HOME says, this user has an entry with an absolute home.
        assert!(passwd_home().is_some_and(|home| home.is_absolute()));
    }

    #[test]
    fn long_numbers_are_masked() {
        assert_eq!(
            redact("send to 5491100000000@s.whatsapp.net failed: code=400, 4812 messages"),
            "send to <n>@s.whatsapp.net failed: code=400, 4812 messages"
        );
    }
}
