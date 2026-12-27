//! Notices when the window stops answering (the "Not responding" Windows shows) and leaves
//! evidence behind: a line in `debug.log` saying whether the store's lock was held, and once per
//! run a small dump of every thread's stack (`hang-<time>.dmp` in the data folder) to read with
//! the build's `.pdb`.

use std::sync::Arc;
#[cfg(windows)]
use std::time::Duration;

use crate::db::Db;

/// How long the window may take to answer before it counts as hung.
#[cfg(windows)]
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// Pause between checks.
#[cfg(windows)]
const EVERY: Duration = Duration::from_secs(15);

/// Starts the watch over `window` (an HWND) in its own thread.
#[cfg(windows)]
pub fn start(window: isize, db: Arc<Db>) {
    let spawned = std::thread::Builder::new()
        .name("watchdog".to_owned())
        .spawn(move || watch(window, db));
    if let Err(error) = spawned {
        crate::paths::debug_log(&format!("watchdog: not started: {error}"));
    }
}

#[cfg(not(windows))]
pub fn start(_window: isize, _db: Arc<Db>) {}

#[cfg(windows)]
fn watch(window: isize, db: Arc<Db>) {
    use std::time::Instant;

    let mut hung_since: Option<Instant> = None;
    let mut dumped = false;
    loop {
        std::thread::sleep(EVERY);
        if answers(window, ANSWER_WITHIN) {
            if let Some(since) = hung_since.take() {
                crate::paths::debug_log(&format!(
                    "watchdog: window answers again after {} s",
                    since.elapsed().as_secs()
                ));
            }
            continue;
        }
        let since = *hung_since.get_or_insert_with(Instant::now);
        let held = db.busy();
        crate::paths::debug_log(&format!(
            "watchdog: window not answering for {} s (store lock held: {})",
            since.elapsed().as_secs() + ANSWER_WITHIN.as_secs(),
            if held { "yes" } else { "no" }
        ));
        if !dumped && !crate::paths::demo_run() {
            dumped = true;
            match dump(&crate::paths::data_dir()) {
                Ok(path) => crate::paths::debug_log(&format!(
                    "watchdog: thread stacks in {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )),
                Err(error) => crate::paths::debug_log(&format!("watchdog: no dump: {error}")),
            }
        }
    }
}

/// Whether the window's thread handles a message within `within`.
#[cfg(windows)]
fn answers(window: isize, within: Duration) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_NULL,
    };
    let hwnd = HWND(window as *mut _);
    unsafe {
        // A closed window is not a hung one.
        if !IsWindow(Some(hwnd)).as_bool() {
            return true;
        }
        let mut result = 0usize;
        let answered = SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            WPARAM(0),
            LPARAM(0),
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            within.as_millis() as u32,
            Some(&mut result),
        );
        answered.0 != 0
    }
}

/// Writes the stacks of every thread (no heap) into `dir`; returns the file.
#[cfg(windows)]
fn dump(dir: &std::path::Path) -> anyhow::Result<std::path::PathBuf> {
    use windows::Win32::Foundation::ERROR_BAD_LENGTH;
    use windows::core::HRESULT;

    /// Windows fails with "bad length" when a library loads or unloads while it lists them:
    /// trying again is what it asks for.
    const TRIES: usize = 10;

    let name = format!("hang-{}.dmp", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = dir.join(name);
    let mut tries = 1;
    loop {
        match write_dump(&std::fs::File::create(&path)?) {
            Ok(()) => return Ok(path),
            Err(error)
                if tries < TRIES && error.code() == HRESULT::from_win32(ERROR_BAD_LENGTH.0) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error.into());
            }
        }
    }
}

#[cfg(windows)]
fn write_dump(file: &std::fs::File) -> windows::core::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Diagnostics::Debug::{
        MiniDumpNormal, MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules, MiniDumpWriteDump,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle()),
            MiniDumpNormal | MiniDumpWithThreadInfo | MiniDumpWithUnloadedModules,
            None,
            None,
            None,
        )
    }
}

#[cfg(all(test, windows))]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
        WINDOW_EX_STYLE, WS_OVERLAPPED,
    };
    use windows::core::w;

    use super::{answers, dump};

    /// A hidden window on its own thread, which answers until told to stop pumping messages
    /// and then blocks until released.
    #[test]
    fn a_window_whose_thread_blocks_stops_answering() {
        let (handle_tx, handle_rx) = mpsc::channel::<isize>();
        let (block_tx, block_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let owner = std::thread::spawn(move || unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("watchdog test"),
                WS_OVERLAPPED,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
            .expect("window");
            handle_tx.send(hwnd.0 as isize).unwrap();
            // Pump messages until told to block.
            let mut msg = MSG::default();
            while block_rx.try_recv().is_err() {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            release_rx.recv().unwrap();
            let _ = DestroyWindow(hwnd);
        });
        let window = handle_rx.recv().unwrap();
        assert!(
            answers(window, Duration::from_millis(500)),
            "a live window answers"
        );
        block_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !answers(window, Duration::from_millis(300)),
            "a blocked one does not"
        );
        release_tx.send(()).unwrap();
        owner.join().unwrap();
    }

    #[test]
    fn the_dump_holds_this_process() {
        let dir = std::env::temp_dir().join(format!("chigosapp-watchdog-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dump(&dir).expect("dump written");
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        // A minidump starts with "MDMP" and holds at least the thread and module lists.
        assert_eq!(&bytes[..4], b"MDMP");
        assert!(bytes.len() > 4096, "dump is {} bytes", bytes.len());
    }
}
