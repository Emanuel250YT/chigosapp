//! Putting the staged executable in place of the installed one. Windows does not let a running
//! executable be overwritten, so a helper does it after the app has gone: the staged executable
//! itself, started as this copy quits with `--apply-update <target> <pid> [--start]`. It waits
//! for that process to exit, copies itself beside the target under a temporary name and renames
//! that over the target (a copy cut off half way never leaves a broken executable), then starts
//! the new version when asked. Only `chigosapp.exe` stays next to the installed one; the new
//! version empties the update folder once the helper has gone.
//!
//! These arguments are a contract with every earlier version, which starts the helper of the
//! version that replaces it: keep them.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::paths::debug_log;
use crate::update::stage;

pub const FLAG: &str = "--apply-update";
const START: &str = "--start";
/// Given to the version a helper starts: it applies nothing staged as it starts, so a swap that
/// failed can never turn into a loop of restarts.
pub const AFTER: &str = "--after-update";

/// How long the helper waits for the old copy to save everything and exit.
const WAIT_FOR_EXIT: Duration = Duration::from_secs(120);
/// How long it keeps trying while something (an antivirus scan) still holds the old file.
const RETRY_FOR: Duration = Duration::from_secs(30);

/// Starts the helper staged in `dir`, to replace `target` once this process has exited and, with
/// `start`, to start it again.
pub fn spawn(dir: &Path, target: &Path, start: bool) -> std::io::Result<()> {
    let mut command = Command::new(stage::exe(dir));
    command
        .arg(FLAG)
        .arg(target)
        .arg(std::process::id().to_string());
    if start {
        command.arg(START);
    }
    command.current_dir(dir);
    no_window(&mut command);
    command.spawn().map(|_| ())
}

/// `--apply-update <target> <pid> [--start]`, running from the update folder. Returns the exit
/// code. Its log lines never name paths: they hold the person's user name.
pub fn helper(args: &[String]) -> i32 {
    let (Some(target), Some(pid)) = (
        args.first(),
        args.get(1).and_then(|pid| pid.parse::<u32>().ok()),
    ) else {
        debug_log("update: the helper needs the executable to replace and the process to wait for");
        return 2;
    };
    let start = args.iter().any(|arg| arg == START);
    let target = PathBuf::from(target);
    let version = env!("CARGO_PKG_VERSION");
    let Some((me, dir)) = std::env::current_exe()
        .ok()
        .and_then(|me| Some((me.clone(), me.parent()?.to_owned())))
    else {
        return 1;
    };
    // Only the copy waiting in the update folder installs itself: anywhere else, this flag
    // would copy an installed executable over another and empty its folder on failure.
    if !same_file(&dir, &stage::dir()) || same_file(&me, &target) {
        debug_log("update: the helper runs only from the update folder, onto another file");
        return 2;
    }
    if !wait_for_exit(pid, WAIT_FOR_EXIT) {
        debug_log("update: the old copy is still running; trying anyway");
    }
    let code = match install(&me, &target, RETRY_FOR) {
        Ok(()) => {
            debug_log(&format!("update: installed {version}"));
            0
        }
        Err(error) => {
            debug_log(&format!("update: could not install {version}: {error:#}"));
            // Not tried again for this version; the copy started next runs as it is.
            stage::mark_failed(&dir, version);
            stage::clear(&dir);
            1
        }
    };
    if start {
        let mut command = Command::new(&target);
        command.arg(AFTER);
        if let Some(folder) = target.parent() {
            command.current_dir(folder);
        }
        if let Err(error) = command.spawn() {
            debug_log(&format!("update: could not start the app again: {error}"));
        }
    }
    code
}

/// `chigosapp.exe.update`: where the new version is copied before it is renamed over the old.
pub fn temporary(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_owned();
    name.push(".update");
    target.with_file_name(name)
}

/// Deletes a temporary copy a helper left when it was cut off (Windows shutting down).
pub fn remove_leftover(target: &Path) {
    let temporary = temporary(target);
    if temporary.exists() {
        let _ = std::fs::remove_file(temporary);
    }
}

/// Copies `source` over `target` through [`temporary`], trying again for `retry_for` while the
/// target is still held.
pub fn install(source: &Path, target: &Path, retry_for: Duration) -> anyhow::Result<()> {
    let temporary = temporary(target);
    let deadline = Instant::now() + retry_for;
    loop {
        let attempt =
            std::fs::copy(source, &temporary).and_then(|_| std::fs::rename(&temporary, target));
        match attempt {
            Ok(()) => return Ok(()),
            Err(error) if Instant::now() >= deadline => {
                let _ = std::fs::remove_file(&temporary);
                return Err(error).context("replacing the installed executable");
            }
            Err(_) => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(windows)]
fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_command: &mut Command) {}

/// Waits until process `pid` has exited. True when it did within `timeout` (or was gone).
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    let Ok(process) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        // No such process any more.
        return true;
    };
    let millis = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
    let result = unsafe { WaitForSingleObject(process, millis) };
    unsafe {
        let _ = CloseHandle(process);
    }
    result == WAIT_OBJECT_0
}

#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, timeout: Duration) -> bool {
    std::thread::sleep(timeout.min(Duration::from_secs(2)));
    true
}
