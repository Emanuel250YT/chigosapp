//! One Chigosapp at a time. Two copies on the same linked device keep replacing each other's
//! connection (WhatsApp's "conflict: replaced") and write the same stores, so a second launch
//! brings the running window back, also from the notification area, and leaves. `--quit` asks
//! the running copy to quit and waits until it has saved everything.
//!
//! On Windows a named mutex marks the running copy and named events carry the requests between
//! copies; on Linux and macOS a file lock and a Unix socket do the same.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

/// What the running copy is asked to do, by another launch or by the notification-area icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Show,
    Quit,
}

/// How a launch went.
pub enum Claim {
    /// This is the only copy: keep the guard for as long as the app runs, its stores included.
    First(Guard),
    /// Another copy runs, and it brought its window back.
    Shown,
    /// Another copy runs and answered nothing, not even by quitting.
    Busy,
}

/// Set once this copy starts quitting: a launch from then on waits for it to finish instead of
/// asking it to show a window that is about to close.
static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn mark_quitting() {
    QUITTING.store(true, Ordering::SeqCst);
}

/// The names of one scope's mutex and events. The demo has a scope of its own, so trying it
/// never touches the real app.
#[cfg(windows)]
struct Names {
    instance: String,
    show: String,
    shown: String,
    quit: String,
}

#[cfg(windows)]
impl Names {
    fn of(scope: &str) -> Self {
        // `Local\`: this Windows session only, like the per-user data folder.
        let name = |what: &str| format!("Local\\{scope}.{what}");
        Self {
            instance: name("Instance"),
            show: name("Show"),
            shown: name("Shown"),
            quit: name("Quit"),
        }
    }
}

#[cfg(windows)]
pub use imp::{Guard, claim, listen, quit_running};

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, INFINITE, ReleaseMutex, SetEvent, WaitForMultipleObjects,
        WaitForSingleObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    use super::{Claim, Names, QUITTING, Sender, Signal};
    use crate::paths;

    /// How long a launch waits for the running copy to bring its window back.
    const SHOW_ANSWER: Duration = Duration::from_secs(3);
    /// How long a copy on its way out may take to save its session and stores.
    const LEAVING: Duration = Duration::from_secs(45);

    /// Owns the running copy's mutex, and keeps its events in being from before the mutex was
    /// taken: a named event lives only while someone holds it, so a launch's request made
    /// before the window is up still waits there. Dropped on the thread that took the mutex
    /// (the main thread), at the very end, once the session has saved its keys.
    pub struct Guard {
        mutex: Option<HANDLE>,
        events: Vec<HANDLE>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            unsafe {
                if let Some(mutex) = self.mutex {
                    let _ = ReleaseMutex(mutex);
                    let _ = CloseHandle(mutex);
                }
                for event in self.events.drain(..) {
                    let _ = CloseHandle(event);
                }
            }
        }
    }

    fn mutex(name: &str) -> Option<HANDLE> {
        // Creates it, or opens the running copy's; either way this thread does not own it yet.
        unsafe { CreateMutexW(None, false, &HSTRING::from(name)) }
            .map_err(|error| paths::debug_log(&format!("instance: no mutex: {error}")))
            .ok()
    }

    fn event(name: &str) -> Option<HANDLE> {
        // Auto-reset: each request wakes one waiter once.
        unsafe { CreateEventW(None, false, false, &HSTRING::from(name)) }
            .map_err(|error| paths::debug_log(&format!("instance: no event: {error}")))
            .ok()
    }

    fn signal(name: &str) {
        if let Some(handle) = event(name) {
            unsafe {
                let _ = SetEvent(handle);
                let _ = CloseHandle(handle);
            }
        }
    }

    /// Takes the mutex within `wait`. A copy that crashed leaves it abandoned, which counts.
    fn take(mutex: HANDLE, wait: Duration) -> bool {
        let result = unsafe { WaitForSingleObject(mutex, wait.as_millis() as u32) };
        result == WAIT_OBJECT_0 || result == WAIT_ABANDONED
    }

    fn wait_for(name: &str, wait: Duration) -> bool {
        let Some(handle) = event(name) else {
            return false;
        };
        let result = unsafe { WaitForSingleObject(handle, wait.as_millis() as u32) };
        unsafe {
            let _ = CloseHandle(handle);
        }
        result == WAIT_OBJECT_0
    }

    pub fn claim(scope: &str) -> Claim {
        let names = Names::of(scope);
        let events: Vec<HANDLE> = [&names.show, &names.quit, &names.shown]
            .into_iter()
            .filter_map(|name| event(name))
            .collect();
        let Some(mutex) = mutex(&names.instance) else {
            // Without the mutex there is no way to tell; run rather than refuse to start.
            return Claim::First(Guard {
                mutex: None,
                events,
            });
        };
        let first = |mutex| {
            Claim::First(Guard {
                mutex: Some(mutex),
                events: events.clone(),
            })
        };
        let claim = if take(mutex, Duration::ZERO) {
            first(mutex)
        } else {
            // Let the running copy put its window in front: Windows allows that only to the
            // process the person just started, unless that process passes the right on.
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            signal(&names.show);
            if wait_for(&names.shown, SHOW_ANSWER) {
                Claim::Shown
            } else {
                // No answer: it is on its way out. Take its place once it has saved everything.
                paths::debug_log("instance: the running copy is quitting; waiting for it");
                if take(mutex, LEAVING) {
                    first(mutex)
                } else {
                    Claim::Busy
                }
            }
        };
        if !matches!(claim, Claim::First(_)) {
            unsafe {
                let _ = CloseHandle(mutex);
                for event in events {
                    let _ = CloseHandle(event);
                }
            }
        }
        claim
    }

    /// Hands the other launches' requests to the window, waking it even while it is hidden.
    pub fn listen(scope: &str, ctx: egui::Context, signals: Sender<Signal>) {
        let names = Names::of(scope);
        let spawned = std::thread::Builder::new()
            .name("chigosapp-instance".into())
            .spawn(move || {
                let (Some(show), Some(quit), Some(shown)) =
                    (event(&names.show), event(&names.quit), event(&names.shown))
                else {
                    return;
                };
                loop {
                    let result = unsafe { WaitForMultipleObjects(&[show, quit], false, INFINITE) };
                    let signal = if result == WAIT_OBJECT_0 {
                        if QUITTING.load(super::Ordering::SeqCst) {
                            // The launch waits for this copy to leave and starts in its place.
                            continue;
                        }
                        unsafe {
                            let _ = SetEvent(shown);
                        }
                        Signal::Show
                    } else if result.0 == WAIT_OBJECT_0.0 + 1 {
                        Signal::Quit
                    } else {
                        return;
                    };
                    if signals.send(signal).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        if let Err(error) = spawned {
            paths::debug_log(&format!("instance: no listener: {error}"));
        }
    }

    /// Asks the running copy to quit and waits until it has. True when none runs any more.
    pub fn quit_running(scope: &str) -> bool {
        let names = Names::of(scope);
        let Some(mutex) = mutex(&names.instance) else {
            return false;
        };
        let gone = take(mutex, Duration::ZERO) || {
            signal(&names.quit);
            take(mutex, LEAVING)
        };
        unsafe {
            if gone {
                let _ = ReleaseMutex(mutex);
            }
            let _ = CloseHandle(mutex);
        }
        gone
    }
}

#[cfg(unix)]
pub use unix::{Guard, claim, listen, quit_running};

/// Linux and macOS: a lock on `<scope>.lock` marks the running copy (the system lets it go when
/// the process ends, even by a crash), and `<scope>.sock`, a Unix socket beside it, carries the
/// requests between copies: a line `show` (answered `shown`) or `quit`.
#[cfg(unix)]
mod unix {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use crate::instance::{Claim, QUITTING, Sender, Signal};
    use crate::paths;

    /// How long a launch waits for the running copy to bring its window back.
    const SHOW_ANSWER: Duration = Duration::from_secs(3);
    /// How long a copy on its way out may take to save its session and stores.
    const LEAVING: Duration = Duration::from_secs(45);
    /// How often a waiting launch tries the lock again.
    const POLL: Duration = Duration::from_millis(100);

    /// The socket the running copy listens on, bound when it took the lock so a launch's request
    /// made before the window is up already waits there; [`listen`] takes it over.
    static LISTENER: Mutex<Option<UnixListener>> = Mutex::new(None);

    /// Holds the lock (and with it the socket's path) until the app has saved everything; dropped
    /// at the very end of `main`.
    pub struct Guard {
        lock: Option<std::fs::File>,
        socket: Option<PathBuf>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            if let Some(socket) = self.socket.take() {
                let _ = std::fs::remove_file(socket);
            }
            // Closing the file lets the lock go.
            self.lock.take();
        }
    }

    /// The scope's lock and socket, in [`folder`]. None when no private folder can be had.
    fn files(scope: &str) -> Option<(PathBuf, PathBuf)> {
        // Tests stay out of the session's real runtime folder.
        let runtime = if cfg!(test) {
            None
        } else {
            std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        };
        let dir = folder(runtime, paths::demo_run())?;
        Some((
            dir.join(format!("{scope}.lock")),
            dir.join(format!("{scope}.sock")),
        ))
    }

    /// A folder of this user's alone ([`paths::make_private_dir`], checked at every use), so no
    /// other user can take the lock first or answer on the socket: `chigosapp` in `runtime`
    /// (`$XDG_RUNTIME_DIR`, Linux's per-session folder for locks and sockets), else the data
    /// folder. The demo, which never touches a real session's folder, uses `chigosapp-demo` in
    /// `runtime`, else `chigosapp-demo-<user id>` in the temporary folder.
    fn folder(runtime: Option<PathBuf>, demo: bool) -> Option<PathBuf> {
        let private = |dir: PathBuf| match paths::make_private_dir(&dir) {
            Ok(()) => Some(dir),
            Err(error) => {
                paths::debug_log(&format!("instance: folder not used: {error:#}"));
                None
            }
        };
        let name = if demo { "chigosapp-demo" } else { "chigosapp" };
        let runtime = runtime
            // The specification says to ignore a relative one.
            .filter(|dir| dir.is_absolute())
            .and_then(|dir| private(dir.join(name)));
        if runtime.is_some() {
            return runtime;
        }
        if demo {
            // SAFETY: getuid has no preconditions and cannot fail.
            let me = unsafe { libc::getuid() };
            private(std::env::temp_dir().join(format!("chigosapp-demo-{me}")))
        } else {
            private(paths::data_dir())
        }
    }

    /// Opens (or makes) the lock file, never through a link someone put in its place.
    fn open_lock(path: &Path) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;

        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }

    enum Lock {
        Taken,
        /// Another copy holds it.
        Held,
        /// The file system does not lock files (some network ones): nothing can be told.
        Unsupported,
    }

    /// Takes the lock within `wait`.
    fn take(file: &std::fs::File, wait: Duration) -> Lock {
        let until = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Lock::Taken,
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(POLL);
                }
                Err(std::fs::TryLockError::WouldBlock) => return Lock::Held,
                Err(std::fs::TryLockError::Error(error)) => {
                    paths::debug_log(&format!("instance: no lock: {error}"));
                    return Lock::Unsupported;
                }
            }
        }
    }

    /// Sends one request and reads the one-line answer, if any comes within `wait`.
    fn ask(socket: &Path, request: &str, wait: Duration) -> Option<String> {
        let mut stream = UnixStream::connect(socket).ok()?;
        stream.set_read_timeout(Some(wait)).ok()?;
        stream.set_write_timeout(Some(wait)).ok()?;
        stream.write_all(format!("{request}\n").as_bytes()).ok()?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).ok()?;
        Some(answer.trim().to_owned()).filter(|answer| !answer.is_empty())
    }

    /// Becomes the running copy: binds the socket, replacing one a crashed copy left behind.
    fn first(lock: std::fs::File, socket: PathBuf) -> Claim {
        let _ = std::fs::remove_file(&socket);
        match UnixListener::bind(&socket) {
            Ok(listener) => {
                *LISTENER.lock().unwrap_or_else(|e| e.into_inner()) = Some(listener);
                Claim::First(Guard {
                    lock: Some(lock),
                    socket: Some(socket),
                })
            }
            Err(error) => {
                paths::debug_log(&format!("instance: no socket: {error}"));
                Claim::First(Guard {
                    lock: Some(lock),
                    socket: None,
                })
            }
        }
    }

    pub fn claim(scope: &str) -> Claim {
        let Some((lock_path, socket)) = files(scope) else {
            // Without a private folder there is no safe way to tell; run rather than refuse to
            // start.
            return Claim::First(Guard {
                lock: None,
                socket: None,
            });
        };
        let lock = match open_lock(&lock_path) {
            Ok(lock) => lock,
            Err(error) => {
                // Without the lock there is no way to tell; run rather than refuse to start.
                paths::debug_log(&format!("instance: no lock file: {error}"));
                return Claim::First(Guard {
                    lock: None,
                    socket: None,
                });
            }
        };
        let held = take(&lock, Duration::ZERO);
        if matches!(held, Lock::Taken) {
            return first(lock, socket);
        }
        // Held, or no lock to go by: a running copy answers on the socket.
        if ask(&socket, "show", SHOW_ANSWER).as_deref() == Some("shown") {
            return Claim::Shown;
        }
        if matches!(held, Lock::Unsupported) {
            return first(lock, socket);
        }
        // No answer: it is on its way out. Take its place once it has saved everything.
        paths::debug_log("instance: the running copy is quitting; waiting for it");
        match take(&lock, LEAVING) {
            Lock::Held => Claim::Busy,
            Lock::Taken | Lock::Unsupported => first(lock, socket),
        }
    }

    /// Hands the other launches' requests to the window, waking it even while it is hidden.
    pub fn listen(_scope: &str, ctx: egui::Context, signals: Sender<Signal>) {
        let Some(listener) = LISTENER.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        let spawned = std::thread::Builder::new()
            .name("chigosapp-instance".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else {
                        continue;
                    };
                    let _ = stream.set_read_timeout(Some(SHOW_ANSWER));
                    let mut request = String::new();
                    let Ok(reader) = stream.try_clone() else {
                        continue;
                    };
                    if BufReader::new(reader).read_line(&mut request).is_err() {
                        continue;
                    }
                    let signal = match request.trim() {
                        "show" => {
                            if QUITTING.load(std::sync::atomic::Ordering::SeqCst) {
                                // The launch waits for this copy to leave and starts in its place.
                                continue;
                            }
                            let _ = stream.write_all(b"shown\n");
                            Signal::Show
                        }
                        "quit" => {
                            let _ = stream.write_all(b"quitting\n");
                            Signal::Quit
                        }
                        _ => continue,
                    };
                    if signals.send(signal).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            });
        if let Err(error) = spawned {
            paths::debug_log(&format!("instance: no listener: {error}"));
        }
    }

    /// Asks the running copy to quit and waits until it has. True when none runs any more.
    pub fn quit_running(scope: &str) -> bool {
        let Some((lock_path, socket)) = files(scope) else {
            return false;
        };
        let Ok(lock) = open_lock(&lock_path) else {
            return false;
        };
        match take(&lock, Duration::ZERO) {
            Lock::Taken => true,
            Lock::Held => {
                let _ = ask(&socket, "quit", SHOW_ANSWER);
                matches!(take(&lock, LEAVING), Lock::Taken)
            }
            // Nothing to wait on: ask, and take the answer as done.
            Lock::Unsupported => {
                let _ = ask(&socket, "quit", SHOW_ANSWER);
                true
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use crate::instance::unix::{folder, open_lock};

        #[test]
        fn locks_and_sockets_live_in_private_folders() {
            use std::os::unix::fs::PermissionsExt;

            let mode = |dir: &std::path::Path| {
                std::fs::metadata(dir).unwrap().permissions().mode() & 0o777
            };
            let root =
                std::env::temp_dir().join(format!("chigosapp-runtime-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            // The runtime folder's own subfolder, closed to others.
            let dir = folder(Some(root.clone()), false).unwrap();
            assert_eq!(dir, root.join("chigosapp"));
            assert_eq!(mode(&dir), 0o700);
            let demo = folder(Some(root.clone()), true).unwrap();
            assert_eq!(demo, root.join("chigosapp-demo"));
            // A link put in the subfolder's place is not followed: the demo goes to a folder of its
            // own in the temporary folder instead.
            std::fs::remove_dir(&demo).unwrap();
            let elsewhere = root.join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &demo).unwrap();
            let fallback = folder(Some(root.clone()), true).unwrap();
            assert_ne!(fallback, demo);
            assert!(fallback.starts_with(std::env::temp_dir()));
            // SAFETY: getuid has no preconditions and cannot fail.
            let me = unsafe { libc::getuid() };
            assert!(fallback.ends_with(format!("chigosapp-demo-{me}")));
            assert_eq!(mode(&fallback), 0o700);
            // A relative runtime folder is ignored too.
            assert_eq!(folder(Some("run".into()), true), Some(fallback));
            // The lock file is never opened through a link.
            let target = elsewhere.join("target");
            std::fs::write(&target, "").unwrap();
            let link = dir.join("Chigosapp-test.lock");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(open_lock(&link).is_err());
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_launch_finds_the_first() {
        let scope = format!("Chigosapp-test-{}", std::process::id());
        let Claim::First(guard) = claim(&scope) else {
            panic!("nothing else runs in this scope");
        };
        // Another launch, from another thread so it does not share the owner's mutex, and
        // before this copy listens: a launch while the window is still coming up.
        let other = scope.clone();
        let launch = std::thread::spawn(move || matches!(claim(&other), Claim::Shown));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let (sender, signals) = std::sync::mpsc::channel();
        listen(&scope, egui::Context::default(), sender);
        assert_eq!(
            signals.recv_timeout(std::time::Duration::from_secs(5)),
            Ok(Signal::Show)
        );
        assert!(launch.join().unwrap(), "the running copy answered");
        drop(guard);
        // Gone: the next launch is the first again.
        let scope_again = scope.clone();
        let again = std::thread::spawn(move || matches!(claim(&scope_again), Claim::First(_)));
        assert!(again.join().unwrap());
    }
}
