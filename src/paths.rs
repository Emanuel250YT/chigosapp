//! Where Chigosapp keeps its files, and the debug log.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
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

static LOG: Mutex<()> = Mutex::new(());

/// Appends one line to `debug.log`. Never message text or phone numbers: only states and errors.
pub fn debug_log(line: &str) {
    let _guard = LOG.lock();
    let dir = data_dir();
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

/// Library parts whose debug lines are kept too: sending, device lists and prekeys, where a
/// failed group send is decided. The library writes numbers there only as hashes.
const SEND_TARGETS: &[&str] = &[
    "whatsapp_rust::send",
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
                && SEND_TARGETS
                    .iter()
                    .any(|t| metadata.target().starts_with(t)))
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
        log::set_max_level(log::LevelFilter::Debug);
    }
}
