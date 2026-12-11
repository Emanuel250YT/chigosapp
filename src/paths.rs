//! Where Chigosapp keeps its files, and the debug log.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// `%LOCALAPPDATA%\Chigosapp`: the linked-device session, the message store and settings.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Chigosapp")
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The `file://` address egui's loader reads `path` from: `file:///C:/Users/…` on Windows.
/// egui_extras takes `file://C:\…` for a network path (`\\C:\…`) and fails to load it.
pub fn file_uri(path: &std::path::Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

static LOG: Mutex<()> = Mutex::new(());
/// Demo runs log to the temporary folder: they never touch a real session's folder.
static DEMO_LOG: AtomicBool = AtomicBool::new(false);

pub fn log_to_temp() {
    DEMO_LOG.store(true, Ordering::Relaxed);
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
        let _ = writeln!(file, "{stamp} {line}");
    }
}

/// Sends the protocol library's warnings and errors to `debug.log`.
pub struct FileLogger;

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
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

pub fn install_logger() {
    static LOGGER: FileLogger = FileLogger;
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
}

#[cfg(test)]
mod tests {
    use crate::paths::file_uri;

    #[test]
    fn file_uris_name_local_files() {
        let windows = std::path::Path::new(r"C:\Users\ana\media\photo.jpg");
        assert_eq!(file_uri(windows), "file:///C:/Users/ana/media/photo.jpg");
        let unix = std::path::Path::new("/home/ana/photo.jpg");
        assert_eq!(file_uri(unix), "file:///home/ana/photo.jpg");
    }
}
