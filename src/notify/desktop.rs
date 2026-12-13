//! Notifications on Linux and macOS.
//!
//! Linux: the freedesktop notification service over D-Bus (GNOME, KDE, and the notification
//! daemons of other desktops), on one connection of our own. A worker thread sends the requests
//! (a slow or missing service never holds up the window) and a listener thread hands clicks back,
//! as the Windows toasts' `Activated` event does. A chat's newer notification replaces its older
//! one, and a ringing call's goes when the call stops ringing.
//!
//! macOS: the system's notification center (`notify-rust`), shown only: a click brings nothing
//! back, and they cannot be taken away.

#[cfg(target_os = "macos")]
pub use crate::notify::desktop::mac::Notifier;
#[cfg(all(unix, not(target_os = "macos")))]
pub use crate::notify::desktop::xdg::Notifier;

#[cfg(all(unix, not(target_os = "macos")))]
mod xdg {
    use std::collections::{HashMap, VecDeque};
    use std::sync::mpsc::{Receiver, Sender};
    use std::sync::{Arc, Mutex};

    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::Value;

    use crate::notify::{Sound, Toast};
    use crate::paths;

    const SERVICE: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    /// Ids whose clicks are still mapped to a chat; older ones are forgotten.
    const KEPT: usize = 256;

    /// Which notification (by the service's id) opens what (`chat:<id>`).
    type Launches = Arc<Mutex<VecDeque<(u32, String)>>>;

    /// What the worker is asked to do.
    enum Request {
        Show(Toast),
        Remove(String),
        Clear,
    }

    pub struct Notifier {
        requests: Sender<Request>,
    }

    impl Notifier {
        /// Connects on the worker's thread: a session bus or notification service that is
        /// slow to answer never holds up the window.
        pub fn new(ctx: egui::Context, clicks: Sender<String>) -> anyhow::Result<Self> {
            let (requests, inbox) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("notifications".into())
                .spawn(move || {
                    if let Err(error) = run(ctx, clicks, &inbox) {
                        paths::debug_log(&format!("notifications: unavailable: {error}"));
                    }
                })?;
            Ok(Self { requests })
        }

        pub fn show(&mut self, toast: &Toast) -> anyhow::Result<()> {
            // A worker that stopped has logged why once; nothing more to say per notification.
            let _ = self.requests.send(Request::Show(toast.clone()));
            Ok(())
        }

        pub fn remove(&self, tag: &str) {
            let _ = self.requests.send(Request::Remove(tag.to_owned()));
        }

        pub fn clear(&self) {
            let _ = self.requests.send(Request::Clear);
        }
    }

    /// Connects to the notification service, hands clicks back from a thread of their own and
    /// sends the requests until the app drops the notifier.
    fn run(
        ctx: egui::Context,
        clicks: Sender<String>,
        inbox: &Receiver<Request>,
    ) -> zbus::Result<()> {
        let connection = Connection::session()?;
        let proxy = Proxy::new(&connection, SERVICE, PATH, SERVICE)?;
        // Whether the service reads the body as markup: then `&`, `<` and `>` must be escaped.
        let capabilities: Vec<String> = proxy.call("GetCapabilities", &()).unwrap_or_default();
        let markup = capabilities.iter().any(|c| c == "body-markup");
        let launches: Launches = Arc::default();
        let actions = proxy.receive_signal("ActionInvoked")?;
        let listened = launches.clone();
        let listening = std::thread::Builder::new()
            .name("notifications-clicks".into())
            .spawn(move || {
                for signal in actions {
                    let Ok((id, action)) = signal.body().deserialize::<(u32, String)>() else {
                        continue;
                    };
                    if action != "default" {
                        continue;
                    }
                    let launch = listened
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .iter()
                        .find(|(shown, _)| *shown == id)
                        .map(|(_, launch)| launch.clone());
                    if let Some(launch) = launch {
                        if clicks.send(launch).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                }
            });
        if let Err(error) = listening {
            paths::debug_log(&format!("notifications: clicks not followed: {error}"));
        }
        work(&proxy, inbox, &launches, markup);
        Ok(())
    }

    /// Sends the requests, one at a time, until the app drops the notifier.
    fn work(proxy: &Proxy<'_>, inbox: &Receiver<Request>, launches: &Launches, markup: bool) {
        // Each chat's notification, by its tag: a newer one replaces it in place.
        let mut shown: HashMap<String, u32> = HashMap::new();
        for request in inbox {
            match request {
                Request::Show(toast) => {
                    let replaces = shown.get(&toast.tag).copied().unwrap_or(0);
                    match notify(proxy, &toast, replaces, markup) {
                        Ok(id) => {
                            shown.insert(toast.tag.clone(), id);
                            let mut launches = launches.lock().unwrap_or_else(|e| e.into_inner());
                            launches.retain(|(old, _)| *old != id);
                            launches.push_back((id, toast.launch.clone()));
                            while launches.len() > KEPT {
                                launches.pop_front();
                            }
                        }
                        Err(error) => {
                            paths::debug_log(&format!("notifications: not shown: {error}"));
                        }
                    }
                }
                Request::Remove(tag) => {
                    if let Some(id) = shown.remove(&tag) {
                        let _ = proxy.call::<_, _, ()>("CloseNotification", &(id,));
                    }
                }
                Request::Clear => {
                    for (_, id) in shown.drain() {
                        let _ = proxy.call::<_, _, ()>("CloseNotification", &(id,));
                    }
                    launches.lock().unwrap_or_else(|e| e.into_inner()).clear();
                }
            }
        }
    }

    /// One `Notify` call: the service's id for the notification.
    fn notify(proxy: &Proxy<'_>, toast: &Toast, replaces: u32, markup: bool) -> zbus::Result<u32> {
        let body = if markup {
            escape_markup(&toast.body)
        } else {
            toast.body.clone()
        };
        let mut hints: HashMap<&str, Value<'_>> = HashMap::new();
        match toast.sound {
            Sound::Silent => {
                hints.insert("suppress-sound", Value::from(true));
            }
            // Names from the freedesktop sound theme.
            Sound::Message | Sound::Reaction => {
                hints.insert("sound-name", Value::from("message-new-instant"));
            }
            Sound::Call => {
                hints.insert("sound-name", Value::from("phone-incoming-call"));
            }
        }
        if !matches!(toast.sound, Sound::Call) {
            hints.insert("category", Value::from("im.received"));
        }
        // Critical: a ringing call stays until it is answered or taken away.
        hints.insert("urgency", Value::from(if toast.long { 2u8 } else { 1u8 }));
        let picture = toast.picture.as_ref().map(|p| paths::file_uri(p));
        if let Some(picture) = &picture {
            hints.insert("image-path", Value::from(picture.as_str()));
        }
        let icon = icon_path();
        let icon = icon.to_string_lossy();
        let actions = ["default", t!("Open")];
        let timeout: i32 = if toast.long { 0 } else { -1 };
        proxy.call(
            "Notify",
            &(
                "Chigosapp",
                replaces,
                icon.as_ref(),
                toast.title.as_str(),
                body.as_str(),
                &actions[..],
                hints,
                timeout,
            ),
        )
    }

    /// The app's icon beside each notification: a file the service can read, written into the
    /// data folder once.
    fn icon_path() -> std::path::PathBuf {
        let icon = paths::data_dir().join("notification-icon.png");
        if !icon.exists() {
            let png = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));
            if let Err(error) = std::fs::write(&icon, png) {
                paths::debug_log(&format!("notifications: no icon file: {error}"));
            }
        }
        icon
    }

    /// The services that read markup take `&`, `<` and `>` as markup characters.
    pub(super) fn escape_markup(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use std::sync::mpsc::Sender;

    use crate::notify::{Sound, Toast};
    use crate::paths;

    pub struct Notifier;

    impl Notifier {
        pub fn new(_ctx: egui::Context, _clicks: Sender<String>) -> anyhow::Result<Self> {
            Ok(Self)
        }

        /// On a thread of its own: the notification center may take a moment to answer.
        pub fn show(&mut self, toast: &Toast) -> anyhow::Result<()> {
            let toast = toast.clone();
            std::thread::Builder::new()
                .name("notification".into())
                .spawn(move || {
                    let mut notification = notify_rust::Notification::new();
                    notification.summary(&toast.title).body(&toast.body);
                    match toast.sound {
                        Sound::Silent => {}
                        Sound::Message | Sound::Reaction => {
                            notification.sound_name("Ping");
                        }
                        Sound::Call => {
                            notification.sound_name("Submarine");
                        }
                    }
                    if let Err(error) = notification.show() {
                        paths::debug_log(&format!("notifications: not shown: {error}"));
                    }
                })?;
            Ok(())
        }

        pub fn remove(&self, _tag: &str) {}

        pub fn clear(&self) {}
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn markup_characters_are_escaped() {
        use crate::notify::desktop::xdg::escape_markup;
        assert_eq!(escape_markup("a < b & c > d"), "a &lt; b &amp; c &gt; d");
    }
}
