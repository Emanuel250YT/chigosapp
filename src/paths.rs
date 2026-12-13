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

#[cfg(target_os = "macos")]
fn system_data_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .map_or_else(std::env::temp_dir, |home| {
            home.join("Library/Application Support")
        })
        .join("Chigosapp")
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_data_dir() -> PathBuf {
    xdg_data_home(std::env::var_os("XDG_DATA_HOME"), std::env::var_os("HOME"))
        .unwrap_or_else(std::env::temp_dir)
        .join("chigosapp")
}

/// The XDG base directory for user data: `$XDG_DATA_HOME` when it is an absolute path (the
/// specification says to ignore a relative one), else `~/.local/share`.
#[cfg(all(unix, not(target_os = "macos")))]
fn xdg_data_home(
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    xdg_data_home
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| {
            home.map(PathBuf::from)
                .filter(|home| home.is_absolute())
                .map(|home| home.join(".local/share"))
        })
}

/// Makes the data folder readable by this user only: it holds the linked device's keys, and a
/// new folder in a Unix home is readable by everyone by default (Windows' per-user folder already
/// keeps others out).
#[cfg(unix)]
pub fn make_data_dir() {
    use std::os::unix::fs::PermissionsExt;

    let dir = data_dir();
    if let Err(error) = std::fs::create_dir_all(&dir) {
        debug_log(&format!("data folder: not made: {error}"));
        return;
    }
    if let Err(error) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)) {
        debug_log(&format!("data folder: permissions not set: {error}"));
    }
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
        let home = || Some(std::ffi::OsString::from("/home/a"));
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

    #[test]
    fn long_numbers_are_masked() {
        assert_eq!(
            redact("send to 5491100000000@s.whatsapp.net failed: code=400, 4812 messages"),
            "send to <n>@s.whatsapp.net failed: code=400, 4812 messages"
        );
    }
}
