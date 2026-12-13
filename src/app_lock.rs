//! The app lock: a password of the person's choosing that hides the whole window behind an
//! unlock screen when Chigosapp starts, after some minutes without use and on demand (Ctrl+L, the
//! chats' menu, Settings). The password is never kept: only a salted PBKDF2-HMAC-SHA256 of it,
//! in `settings.json`. Messages keep arriving while locked; notifications then name nobody.

use std::num::NonZeroU32;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::pbkdf2;
use serde::{Deserialize, Serialize};

use crate::app::{App, Section};
use crate::paths;

/// PBKDF2 rounds for new passwords (OWASP's figure for HMAC-SHA256).
pub const ROUNDS: u32 = 600_000;
/// The shortest password accepted.
pub const MIN_LENGTH: usize = 6;
/// Wrong passwords in a row before the screen makes the person wait.
const TRIES: u32 = 5;
/// How long it waits then.
const WAIT: Duration = Duration::from_secs(30);
/// The choices for locking after a while without use, in minutes (0: only at start and on demand).
pub const AFTER: [u32; 4] = [1, 15, 60, 0];

/// What is kept of the password: a salt and the derived key, never the password.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Password {
    /// Base64 of 16 random bytes.
    pub salt: String,
    /// Base64 of the 32-byte PBKDF2-HMAC-SHA256 of the password.
    pub hash: String,
    pub rounds: u32,
    /// Minutes without input in the window before it locks by itself; 0: never by itself.
    pub after_minutes: u32,
}

impl Password {
    /// Salts and hashes `password` with a fresh salt. Slow (a fraction of a second).
    pub fn new(password: &str, after_minutes: u32) -> Option<Self> {
        use ring::rand::SecureRandom;
        let mut salt = [0u8; 16];
        ring::rand::SystemRandom::new().fill(&mut salt).ok()?;
        Some(Self::with_salt(password, &salt, ROUNDS, after_minutes))
    }

    fn with_salt(password: &str, salt: &[u8], rounds: u32, after_minutes: u32) -> Self {
        let mut hash = [0u8; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            NonZeroU32::new(rounds.max(1)).unwrap_or(NonZeroU32::MIN),
            salt,
            password.as_bytes(),
            &mut hash,
        );
        Self {
            salt: STANDARD.encode(salt),
            hash: STANDARD.encode(hash),
            rounds,
            after_minutes,
        }
    }

    /// Whether `attempt` is the password (compared in constant time). Slow, like [`Self::new`].
    pub fn matches(&self, attempt: &str) -> bool {
        let (Ok(salt), Ok(hash)) = (STANDARD.decode(&self.salt), STANDARD.decode(&self.hash))
        else {
            return false;
        };
        let Some(rounds) = NonZeroU32::new(self.rounds) else {
            return false;
        };
        pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            rounds,
            &salt,
            attempt.as_bytes(),
            &hash,
        )
        .is_ok()
    }
}

/// Why a new password is refused, if it is.
pub fn refuse(password: &str, again: &str) -> Option<&'static str> {
    if password.chars().count() < MIN_LENGTH {
        Some(t!("The password needs at least 6 characters."))
    } else if password != again {
        Some(t!("The passwords do not match."))
    } else {
        None
    }
}

/// Slow password work (hashing a new one, checking one) on its own thread.
pub struct Job<T>(Receiver<T>);

impl<T: Send + 'static> Job<T> {
    pub fn start(work: impl FnOnce() -> T + Send + 'static) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel();
        match std::thread::Builder::new()
            .name("app-lock".into())
            .spawn(move || {
                let _ = tx.send(work());
            }) {
            Ok(_) => Some(Self(rx)),
            Err(error) => {
                paths::debug_log(&format!("app lock: no thread: {error}"));
                None
            }
        }
    }

    /// The answer, once it came.
    pub fn done(&self) -> Option<T> {
        self.0.try_recv().ok()
    }
}

/// Turns the lock on with `password` (already hashed), or off with `None`.
pub fn set(app: &mut App, password: Option<Password>) {
    let on = password.is_some();
    crate::settings::change(|s| s.lock = password);
    app.lock.locked = false;
    app.lock.last_input = Instant::now();
    paths::debug_log(if on {
        "app lock: password set"
    } else {
        "app lock: turned off"
    });
}

/// The lock's state while the app runs.
pub struct LockState {
    pub locked: bool,
    /// The last input in the window: pointer, keys or wheel.
    last_input: Instant,
    /// What is typed on the unlock screen.
    pub attempt: String,
    /// Why the last attempt failed.
    pub error: Option<String>,
    /// A password being checked on its own thread (it takes a moment).
    checking: Option<Job<bool>>,
    failures: u32,
    wait_until: Option<Instant>,
}

impl Default for LockState {
    fn default() -> Self {
        Self {
            // A lock set up in an earlier run locks the window from the start.
            locked: crate::settings::with(|s| s.lock.is_some()),
            last_input: Instant::now(),
            attempt: String::new(),
            error: None,
            checking: None,
            failures: 0,
            wait_until: None,
        }
    }
}

impl LockState {
    pub fn checking(&self) -> bool {
        self.checking.is_some()
    }

    /// Seconds to wait before the next try, after too many wrong ones.
    pub fn wait_left(&self) -> Option<u64> {
        self.wait_until
            .map(|until| until.saturating_duration_since(Instant::now()))
            .filter(|left| !left.is_zero())
            .map(|left| left.as_secs() + 1)
    }

    /// Checks what was typed, on its own thread.
    pub fn try_unlock(&mut self) {
        if self.checking.is_some() || self.wait_left().is_some() || self.attempt.is_empty() {
            return;
        }
        let Some(password) = crate::settings::with(|s| s.lock.clone()) else {
            self.locked = false;
            return;
        };
        let attempt = std::mem::take(&mut self.attempt);
        self.checking = Job::start(move || password.matches(&attempt));
    }

    /// The answer of the check, when it came.
    fn poll(&mut self) {
        let Some(answer) = self.checking.as_ref().and_then(Job::done) else {
            return;
        };
        self.checking = None;
        if answer {
            self.locked = false;
            self.failures = 0;
            self.error = None;
            self.last_input = Instant::now();
            paths::debug_log("app lock: unlocked");
        } else {
            self.failures += 1;
            self.error = Some(t!("Wrong password. Try again.").to_owned());
            if self.failures >= TRIES {
                self.failures = 0;
                self.wait_until = Some(Instant::now() + WAIT);
            }
        }
    }
}

impl App {
    /// Locks the window now. Without a password yet, opens the settings page that sets one.
    pub fn lock_now(&mut self) {
        if crate::settings::with(|s| s.lock.is_some()) {
            lock(self);
        } else {
            crate::ui::rail::go(self, Section::Settings);
            self.settings_view.open_lock_setup();
        }
    }
}

fn lock(app: &mut App) {
    if app.lock.locked {
        return;
    }
    app.lock.locked = true;
    app.lock.attempt.clear();
    app.lock.error = None;
    // Nothing of the chats stays on screen behind the lock: big pictures and menus close.
    app.viewer = None;
    app.photo = None;
    app.confirm_chat = None;
    paths::debug_log("app lock: locked");
}

/// Notes input in the window (the raw input hook), so the lock counts time without use.
pub fn saw_input(app: &mut App, input: &egui::RawInput) {
    let used = input.events.iter().any(|event| {
        matches!(
            event,
            egui::Event::PointerMoved(_)
                | egui::Event::PointerButton { .. }
                | egui::Event::Key { .. }
                | egui::Event::Text(_)
                | egui::Event::MouseWheel { .. }
        )
    });
    if used {
        app.lock.last_input = Instant::now();
    }
}

/// Runs every frame, also while hidden: locks after the minutes without use, and takes the
/// answer of a password check.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    // Not linked (the link screen): a lock left from an account that logged out while the app
    // was closed goes, so the next account starts without it.
    if matches!(app.auth, crate::app::Auth::LoggedOut)
        && crate::settings::with(|s| s.lock.is_some())
    {
        forget(app);
    }
    app.lock.poll();
    if app.lock.checking() || app.lock.wait_left().is_some() {
        ctx.request_repaint_after(Duration::from_millis(200));
    }
    let Some(minutes) = crate::settings::with(|s| s.lock.as_ref().map(|p| p.after_minutes)) else {
        app.lock.locked = false;
        return;
    };
    if app.lock.locked || minutes == 0 {
        return;
    }
    let after = Duration::from_secs(u64::from(minutes) * 60);
    let idle = app.lock.last_input.elapsed();
    if idle >= after {
        lock(app);
    } else {
        ctx.request_repaint_after(after - idle);
    }
}

/// The account was logged out: the next account starts without the lock.
pub fn forget(app: &mut App) {
    crate::settings::change(|s| s.lock = None);
    app.lock.locked = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_password_matches() {
        // Few rounds: the test checks the scheme, not its cost.
        let password = Password::with_salt("correct horse", b"0123456789abcdef", 1_000, 15);
        assert!(password.matches("correct horse"));
        assert!(!password.matches("correct hors"));
        assert!(!password.matches("Correct horse"));
        assert!(!password.matches(""));
        assert!(!password.hash.contains("correct"));
        // Another salt, another hash.
        let other = Password::with_salt("correct horse", b"fedcba9876543210", 1_000, 15);
        assert_ne!(password.hash, other.hash);
        assert!(other.matches("correct horse"));
    }

    #[test]
    fn known_pbkdf2_output() {
        // RFC 7914 section 11's PBKDF2-HMAC-SHA256 vector: P = "passwd", S = "salt", c = 1.
        let password = Password::with_salt("passwd", b"salt", 1, 0);
        let hash = STANDARD.decode(&password.hash).unwrap();
        assert_eq!(
            hash[..16],
            [
                0x55, 0xac, 0x04, 0x6e, 0x56, 0xe3, 0x08, 0x9f, 0xec, 0x16, 0x91, 0xc2, 0x25, 0x44,
                0xb6, 0x05
            ]
        );
    }

    #[test]
    fn damaged_records_never_unlock() {
        let mut password = Password::with_salt("secret1", b"salt-salt-salt!!", 10, 1);
        password.salt = "not base64 ✗".to_owned();
        assert!(!password.matches("secret1"));
        let mut zero = Password::with_salt("secret1", b"salt-salt-salt!!", 10, 1);
        zero.rounds = 0;
        assert!(!zero.matches("secret1"));
    }

    #[test]
    fn new_passwords_are_checked() {
        assert!(refuse("12345", "12345").is_some());
        assert!(refuse("123456", "123457").is_some());
        assert!(refuse("123456", "123456").is_none());
        assert!(
            refuse("ñandú1", "ñandú1").is_none(),
            "characters, not bytes"
        );
    }

    #[test]
    fn fresh_passwords_get_their_own_salt() {
        let one = Password::new("hunter22", 1).unwrap();
        let two = Password::new("hunter22", 1).unwrap();
        assert_ne!(one.salt, two.salt);
        assert_eq!(one.rounds, ROUNDS);
        assert!(one.matches("hunter22"));
    }
}
