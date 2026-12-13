//! The app's own settings, apart from the account's (those live on WhatsApp's servers, see
//! `crate::session::settings`): `settings.json` in the data folder, read once at start and
//! written again on every change. Demo runs and tests start from the defaults and never write it.
//!
//! Starting at sign-in is not kept here: the Run key in the registry (an autostart entry or a
//! launch agent elsewhere) is the setting itself ([`autostart`]).

use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};

use crate::paths;

#[cfg(windows)]
pub mod registry;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Closing the window keeps Chigosapp in the notification area (else it quits).
    pub close_to_tray: bool,
    /// Enter sends the message (Shift+Enter breaks the line); off, Enter breaks the line and
    /// Ctrl+Enter sends.
    pub enter_sends: bool,
    /// The account's link previews (WhatsApp's "Disable link previews", inverted), as last set
    /// here or synced from the phone.
    pub link_previews: bool,
    /// Behind the open chat's messages.
    pub wallpaper: Wallpaper,
    /// The picture behind the messages when [`Wallpaper::Picture`] is picked.
    pub wallpaper_picture: Option<PathBuf>,
    /// Photos and stickers kept on disk as they arrive (`crate::session::autodownload`).
    pub download_photos: bool,
    pub download_stickers: bool,
    /// A notice in a chat when the contact's security code changes.
    pub security_notifications: bool,
    pub notifications: Notifications,
    /// The camera picked for calls, by the name Windows gives it; `None` is Windows' first.
    pub camera: Option<String>,
    /// The microphone and speakers picked for calls, by their device id; `None` follows Windows'
    /// default device.
    pub microphone: Option<String>,
    pub speakers: Option<String>,
    /// The app lock's password (salted and hashed) and when it locks by itself.
    pub lock: Option<crate::app_lock::Password>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            enter_sends: true,
            link_previews: true,
            wallpaper: Wallpaper::Plain,
            wallpaper_picture: None,
            download_photos: true,
            download_stickers: true,
            security_notifications: false,
            notifications: Notifications::default(),
            camera: None,
            microphone: None,
            speakers: None,
            lock: None,
        }
    }
}

/// Which Windows notifications Chigosapp shows (`crate::notify`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    /// New messages in chats with one person.
    pub messages: bool,
    /// New messages in groups.
    pub groups: bool,
    /// Incoming calls.
    pub calls: bool,
    /// Reactions to messages we sent.
    pub reactions: bool,
    /// The notification's sound.
    pub sounds: bool,
    /// The message's text in the notification (else only who sent it).
    pub previews: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            messages: true,
            groups: true,
            calls: true,
            reactions: true,
            sounds: true,
            previews: true,
        }
    }
}

/// What is drawn behind the open chat's messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wallpaper {
    /// The plain dark background.
    #[default]
    Plain,
    /// Faint doodles on the plain background.
    Doodles,
    /// Faint dots.
    Dots,
    Night,
    Forest,
    Plum,
    Graphite,
    /// A picture of the person's own (`Settings::wallpaper_picture`).
    Picture,
}

impl Wallpaper {
    pub const ALL: [Wallpaper; 8] = [
        Wallpaper::Plain,
        Wallpaper::Doodles,
        Wallpaper::Dots,
        Wallpaper::Night,
        Wallpaper::Forest,
        Wallpaper::Plum,
        Wallpaper::Graphite,
        Wallpaper::Picture,
    ];
}

static SETTINGS: OnceLock<RwLock<Settings>> = OnceLock::new();

fn cell() -> &'static RwLock<Settings> {
    SETTINGS.get_or_init(|| RwLock::new(load()))
}

fn file() -> PathBuf {
    paths::data_dir().join("settings.json")
}

/// Nothing is read or written in tests and demo runs.
fn kept() -> bool {
    !cfg!(test) && !paths::demo_run()
}

fn load() -> Settings {
    if !kept() {
        return Settings::default();
    }
    match std::fs::read_to_string(file()) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Settings::default(),
        Err(error) => {
            paths::debug_log(&format!("settings: not read: {error}"));
            Settings::default()
        }
    }
}

/// The settings in `text`; what is missing or unreadable takes its default.
fn parse(text: &str) -> Settings {
    match serde_json::from_str(text) {
        Ok(settings) => settings,
        Err(error) => {
            paths::debug_log(&format!("settings: unreadable, using defaults: {error}"));
            Settings::default()
        }
    }
}

fn save(settings: &Settings) {
    if !kept() {
        return;
    }
    let result = serde_json::to_string_pretty(settings)
        .map_err(std::io::Error::other)
        .and_then(|text| {
            std::fs::create_dir_all(paths::data_dir())?;
            // Written beside and moved in place: a crash never leaves half a file.
            let partial = file().with_extension("json.partial");
            std::fs::write(&partial, text)?;
            std::fs::rename(&partial, file())
        });
    if let Err(error) = result {
        paths::debug_log(&format!("settings: not saved: {error}"));
    }
}

/// Reads one thing from the settings without copying them all.
pub fn with<T>(read: impl FnOnce(&Settings) -> T) -> T {
    match cell().read() {
        Ok(settings) => read(&settings),
        Err(poisoned) => read(&poisoned.into_inner()),
    }
}

/// Changes the settings and keeps them for the next launch.
pub fn change(edit: impl FnOnce(&mut Settings)) {
    let mut settings = match cell().write() {
        Ok(settings) => settings,
        Err(poisoned) => poisoned.into_inner(),
    };
    let before = settings.clone();
    edit(&mut settings);
    if *settings != before {
        save(&settings);
    }
}

/// Enter (or Ctrl+Enter, when Enter breaks lines) was pressed to send: takes the key. Shift+Enter
/// always breaks the line.
pub fn send_key(ui: &egui::Ui) -> bool {
    use egui::{Key, Modifiers};
    if with(|s| s.enter_sends) {
        ui.input_mut(|i| !i.modifiers.shift && i.consume_key(Modifiers::NONE, Key::Enter))
    } else {
        ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter))
    }
}

// ---- Devices ---------------------------------------------------------------------------------

/// The microphone picked for calls and voice messages, else Windows' default.
pub fn input_device(host: &cpal::Host) -> Option<cpal::Device> {
    use cpal::traits::HostTrait;
    with(|s| s.microphone.clone())
        .and_then(|id| host.device_by_id(&id.parse().ok()?))
        .or_else(|| host.default_input_device())
}

/// The speakers picked for calls, else Windows' default.
pub fn output_device(host: &cpal::Host) -> Option<cpal::Device> {
    use cpal::traits::HostTrait;
    with(|s| s.speakers.clone())
        .and_then(|id| host.device_by_id(&id.parse().ok()?))
        .or_else(|| host.default_output_device())
}

/// The picked camera's place among [`crate::video::camera::cameras`], `None` for the first (or
/// when the picked one is not plugged in). Lists the cameras: call it off the UI thread.
#[cfg(windows)]
pub fn camera_index() -> Option<usize> {
    let picked = with(|s| s.camera.clone())?;
    crate::video::camera::cameras()
        .ok()?
        .iter()
        .position(|camera| camera.name == picked)
}

// ---- Starting at sign-in -----------------------------------------------------------------------

/// Starting with Windows: a value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// that starts this executable hidden in the notification area. On Linux an XDG autostart entry,
/// `~/.config/autostart/chigosapp.desktop`, and on macOS a launch agent,
/// `~/Library/LaunchAgents/ar.dev.chigosapp.plist`, do the same. Written and removed only when
/// the person turns the switch.
pub mod autostart {

    #[cfg(windows)]
    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    #[cfg(windows)]
    const VALUE: &str = "Chigosapp";

    /// The command the Run key holds for `exe`.
    #[cfg(any(windows, test))]
    pub fn command(exe: &std::path::Path) -> String {
        format!("\"{}\" --hidden", exe.display())
    }

    /// The executable to start: an AppImage's own file rather than the copy it runs from, which
    /// is gone once it quits.
    #[cfg(not(windows))]
    fn exe() -> std::io::Result<std::path::PathBuf> {
        match std::env::var_os("APPIMAGE") {
            Some(image) if std::path::Path::new(&image).is_absolute() => Ok(image.into()),
            _ => std::env::current_exe(),
        }
    }

    /// Whether the system starts this very executable when the person signs in.
    pub fn enabled() -> bool {
        #[cfg(windows)]
        {
            let Ok(exe) = std::env::current_exe() else {
                return false;
            };
            crate::settings::registry::read_string(RUN, VALUE)
                .is_some_and(|value| value.eq_ignore_ascii_case(&command(&exe)))
        }
        #[cfg(not(windows))]
        {
            let (Some(file), Ok(exe)) = (entry_file(), exe()) else {
                return false;
            };
            std::fs::read_to_string(file).is_ok_and(|text| text == entry(&exe))
        }
    }

    /// Turns starting at sign-in on or off. Nothing is written in demo runs and tests.
    pub fn set(on: bool) -> std::io::Result<()> {
        if !crate::settings::kept() {
            return Ok(());
        }
        #[cfg(windows)]
        {
            if on {
                let exe = std::env::current_exe()?;
                crate::settings::registry::write_string(RUN, VALUE, &command(&exe))
            } else {
                crate::settings::registry::delete_value(RUN, VALUE)
            }
        }
        #[cfg(not(windows))]
        {
            let file = entry_file().ok_or_else(|| std::io::Error::other("no home folder"))?;
            if on {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(file, entry(&exe()?))
            } else {
                match std::fs::remove_file(file) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                }
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn entry_file() -> Option<std::path::PathBuf> {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".config"))
            })?;
        Some(config.join("autostart").join("chigosapp.desktop"))
    }

    /// The autostart entry for `exe`.
    #[cfg(any(all(unix, not(target_os = "macos")), test))]
    fn desktop_entry(exe: &std::path::Path) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=Chigosapp\nExec={} --hidden\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            desktop_exec_quote(&exe.to_string_lossy())
        )
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn entry(exe: &std::path::Path) -> String {
        desktop_entry(exe)
    }

    /// A program path as the Desktop Entry spec wants it in `Exec`: in double quotes, with `"`,
    /// `` ` ``, `$` and `\` escaped, then the backslashes doubled again for the file's own string
    /// escapes, and `%` (a field code) doubled.
    #[cfg(any(all(unix, not(target_os = "macos")), test))]
    fn desktop_exec_quote(path: &str) -> String {
        let mut quoted = String::from("\"");
        for c in path.chars() {
            match c {
                '"' | '`' | '$' => {
                    quoted.push_str("\\\\");
                    quoted.push(c);
                }
                '\\' => quoted.push_str("\\\\\\\\"),
                '%' => quoted.push_str("%%"),
                _ => quoted.push(c),
            }
        }
        quoted.push('"');
        quoted
    }

    #[cfg(target_os = "macos")]
    fn entry_file() -> Option<std::path::PathBuf> {
        let home = std::env::var_os("HOME")?;
        Some(
            std::path::Path::new(&home)
                .join("Library/LaunchAgents")
                .join("ar.dev.chigosapp.plist"),
        )
    }

    #[cfg(target_os = "macos")]
    fn entry(exe: &std::path::Path) -> String {
        launch_agent(exe)
    }

    /// The launch agent for `exe`: run once at sign-in, not kept alive.
    #[cfg(any(target_os = "macos", test))]
    fn launch_agent(exe: &std::path::Path) -> String {
        let exe = exe
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>ar.dev.chigosapp</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--hidden</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
        )
    }

    #[cfg(test)]
    mod tests {
        use crate::settings::autostart::{desktop_entry, launch_agent};

        #[test]
        fn the_linux_entry_quotes_the_program() {
            let entry = desktop_entry(std::path::Path::new("/opt/My Apps/chigo$app 100%"));
            assert!(entry.starts_with("[Desktop Entry]\n"));
            assert!(
                entry.contains("\nExec=\"/opt/My Apps/chigo\\\\$app 100%%\" --hidden\n"),
                "{entry}"
            );
        }

        #[test]
        fn the_mac_agent_escapes_the_program() {
            let agent = launch_agent(std::path::Path::new("/Applications/A&B.app/chigosapp"));
            assert!(agent.contains("<string>/Applications/A&amp;B.app/chigosapp</string>"));
            assert!(agent.contains("<string>--hidden</string>"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_their_defaults() {
        let settings = parse(r#"{"enter_sends": false, "notifications": {"groups": false}}"#);
        assert!(!settings.enter_sends);
        assert!(settings.close_to_tray, "not in the file: default");
        assert!(!settings.notifications.groups);
        assert!(settings.notifications.messages);
        assert_eq!(settings.wallpaper, Wallpaper::Plain);
    }

    #[test]
    fn unreadable_files_give_the_defaults() {
        assert_eq!(parse("{ not json"), Settings::default());
        assert_eq!(parse(""), Settings::default());
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let mut settings = Settings {
            wallpaper: Wallpaper::Forest,
            microphone: Some("{0.0.1.00000000}.{abc}".to_owned()),
            ..Settings::default()
        };
        settings.notifications.previews = false;
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(parse(&text), settings);
    }

    #[test]
    fn the_run_key_starts_the_app_hidden() {
        let exe = std::path::Path::new(r"C:\Program Files\Chigosapp\chigosapp.exe");
        assert_eq!(
            autostart::command(exe),
            r#""C:\Program Files\Chigosapp\chigosapp.exe" --hidden"#
        );
    }

    #[test]
    fn tests_never_write_the_settings() {
        assert!(!kept());
        // Changing them in a test changes the copy in memory only. No test reads this one.
        change(|s| s.security_notifications = !s.security_notifications);
        change(|s| s.security_notifications = !s.security_notifications);
        assert!(!file().with_extension("json.partial").exists());
    }
}
