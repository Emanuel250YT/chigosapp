//! Windows notifications (toasts) for new messages, reactions to ours and incoming calls, as
//! picked under Settings > Notifications.
//!
//! An app outside the Store needs an AppUserModelID that Windows knows to show toasts. Chigosapp
//! registers its own under `HKCU\Software\Classes\AppUserModelId\Chigosapp.Desktop` (a name and an
//! icon, written the first time a toast is shown; no shortcut and no administrator rights), and
//! removes it when the account logs out. A click on a toast reaches the running app through the
//! toast's `Activated` event: the window comes back and opens the chat.
//!
//! Muted and archived chats, our own messages, notices and the chat open in a focused window never
//! notify. Windows' Do not disturb and focus rules apply on top (it holds the banners back); while
//! a game or presentation runs full screen the toasts go straight to the notification center.
//!
//! Linux and macOS show the same notifications through their own services (`desktop`).

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use crate::app::App;
use crate::model::{Body, ChatKind, Message};
use crate::paths;
use crate::settings::Notifications;

#[cfg(not(windows))]
mod desktop;

#[cfg(not(windows))]
use crate::notify::desktop::Notifier;
#[cfg(windows)]
use crate::notify::imp::Notifier;

/// The AppUserModelID the toasts are shown under.
// Windows toasts only.
#[cfg_attr(not(windows), allow(dead_code))]
pub const AUMID: &str = "Chigosapp.Desktop";
/// Where Windows reads the toasts' name and icon.
#[cfg(windows)]
const REGISTRATION: &str = r"Software\Classes\AppUserModelId\Chigosapp.Desktop";

/// Messages older than this when they arrive (a backlog after being offline) do not notify.
const TOO_OLD: i64 = 10 * 60;
/// At most this many toasts…
const BURST: usize = 5;
/// …in this long; more are left out (each chat's toast is replaced by its newest anyway).
const BURST_WINDOW: Duration = Duration::from_secs(10);

/// The toasts' groups: a new toast replaces the one of the same chat in its group.
const MESSAGES: &str = "messages";
const CALLS: &str = "calls";
const REACTIONS: &str = "reactions";

/// The sound a toast plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Silent,
    Message,
    Reaction,
    /// Rings until the toast goes.
    Call,
}

/// What one toast says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub title: String,
    pub body: String,
    /// What a click hands back: `chat:<id>`.
    pub launch: String,
    /// Per chat: a newer toast of the chat replaces this one.
    pub tag: String,
    pub group: &'static str,
    pub sound: Sound,
    /// A picture beside the text (the chat's profile picture), as a file.
    pub picture: Option<std::path::PathBuf>,
    /// Stays until dismissed (calls).
    pub long: bool,
}

/// Puts text into XML: `&`, `<`, `>` and quotes escaped, control characters left out.
// Windows toasts only.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The toast's XML, in Windows' `ToastGeneric` schema.
// Windows toasts only.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn xml(toast: &Toast) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "<toast launch=\"{}\" activationType=\"foreground\"{}>",
        escape(&toast.launch),
        if toast.long { " duration=\"long\"" } else { "" }
    ));
    out.push_str("<visual><binding template=\"ToastGeneric\">");
    out.push_str(&format!(
        "<text hint-maxLines=\"1\">{}</text>",
        escape(&toast.title)
    ));
    out.push_str(&format!("<text>{}</text>", escape(&toast.body)));
    if let Some(picture) = &toast.picture {
        out.push_str(&format!(
            "<image placement=\"appLogoOverride\" hint-crop=\"circle\" src=\"{}\"/>",
            escape(&paths::file_uri(picture))
        ));
    }
    out.push_str("</binding></visual>");
    out.push_str(match toast.sound {
        Sound::Silent => "<audio silent=\"true\"/>",
        Sound::Message => "<audio src=\"ms-winsoundevent:Notification.IM\"/>",
        Sound::Reaction => "<audio src=\"ms-winsoundevent:Notification.Default\"/>",
        Sound::Call => "<audio src=\"ms-winsoundevent:Notification.Looping.Call\" loop=\"true\"/>",
    });
    out.push_str("</toast>");
    out
}

/// A short tag for a chat (Windows allows 64 characters): its id hashed.
pub fn tag(chat: &str) -> String {
    let hash = chat.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// What decides whether a message notifies.
#[derive(Clone, Copy, Debug)]
pub struct Situation {
    pub group: bool,
    pub muted: bool,
    pub archived: bool,
    /// Locked on the phone: this computer keeps quiet about it.
    pub locked: bool,
    /// The window has the focus: the person sees the chats (and the open one) already.
    pub focused: bool,
    /// Seconds since the message was sent.
    pub age: i64,
}

impl Situation {
    pub fn of(app: &App, message: &Message) -> Self {
        let now = paths::now_secs();
        let listed = app.chats.iter().find(|c| c.id == message.chat);
        // The first message of a chat arrives before the list has it, and a locked one is not
        // in it.
        let stored = match listed {
            Some(_) => None,
            None => app.db.chat(&message.chat).ok().flatten(),
        };
        let chat = listed.or(stored.as_ref());
        Self {
            group: ChatKind::of(&message.chat) == ChatKind::Group,
            muted: chat.is_some_and(|c| c.is_muted(now)),
            archived: chat.is_some_and(|c| c.archived),
            locked: chat.is_some_and(|c| c.locked) || app.locked.contains(&message.chat),
            focused: app.focused,
            age: now - message.ts,
        }
    }
}

/// Whether a message calls for attention at all: the taskbar button flashes for it.
pub fn calls_attention(message: &Message, at: Situation) -> bool {
    !message.from_me
        && !matches!(message.body, Body::Notice(_) | Body::Deleted)
        // Channel updates do not, as on the phone.
        && !crate::channels::is_channel(&message.chat)
        && !at.muted
        && !at.archived
        && !at.locked
        // Attention is for when the person is elsewhere.
        && !at.focused
        && at.age < TOO_OLD
}

/// Whether a message notifies, with these settings.
pub fn notifies(settings: &Notifications, message: &Message, at: Situation) -> bool {
    let kind_on = if at.group {
        settings.groups
    } else {
        settings.messages
    };
    kind_on && calls_attention(message, at)
}

/// The toasts' state while the app runs.
#[derive(Default)]
pub struct Toasts {
    notifier: Option<Notifier>,
    /// The registration or the notifier failed: no more tries this run.
    broken: bool,
    /// Clicks on toasts, from Windows' threads.
    clicks: Option<Receiver<String>>,
    sender: Option<Sender<String>>,
    /// When recent toasts were shown, for the burst limit.
    recent: VecDeque<Instant>,
    /// The ringing call's toast (its tag), taken away when it stops ringing.
    ringing: Option<String>,
}

impl Toasts {
    fn room(&mut self) -> bool {
        let now = Instant::now();
        while self
            .recent
            .front()
            .is_some_and(|at| now.duration_since(*at) > BURST_WINDOW)
        {
            self.recent.pop_front();
        }
        if self.recent.len() >= BURST {
            return false;
        }
        self.recent.push_back(now);
        true
    }

    fn show(&mut self, ctx: &egui::Context, toast: &Toast) {
        if self.broken {
            return;
        }
        if self.notifier.is_none() {
            let sender = match &self.sender {
                Some(sender) => sender.clone(),
                None => {
                    let (sender, clicks) = std::sync::mpsc::channel();
                    self.clicks = Some(clicks);
                    self.sender = Some(sender.clone());
                    sender
                }
            };
            match Notifier::new(ctx.clone(), sender) {
                Ok(notifier) => self.notifier = Some(notifier),
                Err(error) => {
                    paths::debug_log(&format!("notifications: unavailable: {error}"));
                    self.broken = true;
                    return;
                }
            }
        }
        if let Some(notifier) = &mut self.notifier
            && let Err(error) = notifier.show(toast)
        {
            paths::debug_log(&format!("notifications: not shown: {error}"));
        }
    }

    fn remove(&mut self, tag: &str, group: &str) {
        if let Some(notifier) = &self.notifier {
            #[cfg(windows)]
            notifier.remove(tag, group);
            // Elsewhere a chat has one notification, whatever its group.
            #[cfg(not(windows))]
            {
                let _ = group;
                notifier.remove(tag);
            }
        }
    }
}

/// Whether toasts may be shown at all in this run: not in the demo, screenshots or tests.
fn live(app: &App) -> bool {
    !app.demo && app.screenshot.is_none() && !cfg!(test)
}

/// The chat's profile picture, if it is on disk.
fn picture_of(chat: &str) -> Option<std::path::PathBuf> {
    let path = crate::session::avatar_dir().join(crate::session::avatar_file(chat));
    std::fs::metadata(&path)
        .is_ok_and(|m| m.len() > 0)
        .then_some(path)
}

/// What a message's toast says, in the interface's language: the chat, and who wrote what (or
/// only that a message came, when previews are off or the app is locked).
pub fn message_toast(app: &App, message: &Message, settings: &Notifications) -> Toast {
    let group = ChatKind::of(&message.chat) == ChatKind::Group;
    let sound = if settings.sounds {
        Sound::Message
    } else {
        Sound::Silent
    };
    let (title, body, picture) = if app.lock.locked {
        ("Chigosapp".to_owned(), t!("New message").to_owned(), None)
    } else {
        let title = app.chat_title_for(&message.chat);
        let text = if settings.previews {
            let summary = app.with_mentions(&message.body.summary(), &message.mentions);
            crate::markup::plain(&summary)
        } else {
            t!("New message").to_owned()
        };
        let body = if group {
            t!(
                "{name}: {text}",
                name = app.person_name(&message.sender),
                text = text
            )
        } else {
            text
        };
        (title, body, picture_of(&message.chat))
    };
    Toast {
        title,
        body,
        launch: format!("chat:{}", message.chat),
        tag: tag(&message.chat),
        group: MESSAGES,
        sound,
        picture,
        long: false,
    }
}

/// A message arrived (`App::message_arrived`): a toast when the settings and the situation say so.
pub fn message(app: &mut App, ctx: &egui::Context, message: &Message) {
    if !live(app) {
        return;
    }
    let settings = crate::settings::with(|s| s.notifications.clone());
    let situation = Situation::of(app, message);
    if !notifies(&settings, message, situation) || !app.toasts.room() {
        return;
    }
    let toast = message_toast(app, message, &settings);
    app.toasts.show(ctx, &toast);
}

/// Someone reacted to a message: a toast when it is ours and reactions notify.
pub fn reaction(
    app: &mut App,
    ctx: &egui::Context,
    chat: &str,
    target: &str,
    who: &str,
    emoji: &str,
) {
    if !live(app) || emoji.is_empty() || app.focused || app.is_me(who) {
        return;
    }
    let settings = crate::settings::with(|s| s.notifications.clone());
    let now = paths::now_secs();
    let muted = app
        .chats
        .iter()
        .find(|c| c.id == chat)
        .is_some_and(|c| c.is_muted(now) || c.archived)
        || app.locked.contains(chat);
    let ours = app
        .db
        .message(chat, target)
        .ok()
        .flatten()
        .is_some_and(|m| m.from_me);
    if !settings.reactions || muted || !ours || !app.toasts.room() {
        return;
    }
    let (title, body) = if app.lock.locked {
        ("Chigosapp".to_owned(), t!("New reaction").to_owned())
    } else {
        (
            app.chat_title_for(chat),
            t!(
                "{name} reacted {emoji} to your message",
                name = app.person_name(who),
                emoji = emoji
            ),
        )
    };
    let toast = Toast {
        title,
        body,
        launch: format!("chat:{chat}"),
        tag: tag(chat),
        group: REACTIONS,
        sound: if settings.sounds {
            Sound::Reaction
        } else {
            Sound::Silent
        },
        picture: None,
        long: false,
    };
    app.toasts.show(ctx, &toast);
}

/// Whether a chat is muted now and whether it is locked on the phone. The list leaves the locked
/// ones out, so the store tells about those.
fn muted_and_locked(app: &App, chat: &str) -> (bool, bool) {
    let now = paths::now_secs();
    let listed = app.chats.iter().find(|c| c.id == chat);
    let stored = match listed {
        Some(_) => None,
        None => app.db.chat(chat).ok().flatten(),
    };
    let found = listed.or(stored.as_ref());
    (
        found.is_some_and(|c| c.is_muted(now)),
        found.is_some_and(|c| c.locked) || app.locked.contains(chat),
    )
}

/// Who a ringing call's toast says it is from, and their picture: nobody while the app is locked
/// or when their chat is locked on the phone. It rings all the same.
fn call_shown(
    app: &App,
    chat: &str,
    caller: &str,
    locked: bool,
) -> (String, Option<std::path::PathBuf>) {
    if locked || app.lock.locked {
        ("Chigosapp".to_owned(), None)
    } else {
        (app.chat_title_for(caller), picture_of(chat))
    }
}

/// A call started ringing: a toast that rings until the call is answered or ends.
pub fn call_ringing(app: &mut App, ctx: &egui::Context, chat: &str, caller: &str, video: bool) {
    let settings = crate::settings::with(|s| s.notifications.clone());
    let (muted, locked) = muted_and_locked(app, chat);
    if !live(app) || !settings.calls || muted || app.focused {
        return;
    }
    let what = if video {
        t!("Incoming video call")
    } else {
        t!("Incoming voice call")
    };
    let (title, picture) = call_shown(app, chat, caller, locked);
    let toast = Toast {
        title,
        body: what.to_owned(),
        launch: format!("chat:{chat}"),
        tag: tag(chat),
        group: CALLS,
        sound: if settings.sounds {
            Sound::Call
        } else {
            Sound::Silent
        },
        picture,
        long: true,
    };
    app.toasts.ringing = Some(toast.tag.clone());
    app.toasts.show(ctx, &toast);
}

/// The call stopped ringing (answered, declined, missed): its toast goes.
pub fn call_stopped(app: &mut App) {
    if let Some(tag) = app.toasts.ringing.take() {
        app.toasts.remove(&tag, CALLS);
    }
}

/// Runs every frame, also while hidden: a click on a toast brings the window back and opens
/// the chat.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    let launched: Vec<String> = match &app.toasts.clicks {
        Some(clicks) => clicks.try_iter().collect(),
        None => return,
    };
    for launch in launched {
        use egui::ViewportCommand;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        if !app.no_focus {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        app.window_shown(ctx);
        if let Some(chat) = launch.strip_prefix("chat:")
            && !app.lock.locked
            && app.chats.iter().any(|c| c.id == chat)
        {
            crate::ui::rail::go(app, crate::app::Section::Chats);
            app.open_chat(ctx, chat.to_owned());
            // To what the toast said, wherever the chat was left.
            app.go_to_newest();
        }
        paths::debug_log("notifications: a toast was clicked");
    }
}

/// Opens Windows' notification settings (Settings > System > Notifications).
#[cfg(windows)]
pub fn open_windows_settings() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::w;
        // SAFETY: constant wide strings; no window handle.
        unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                w!("ms-settings:notifications"),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}

/// The account logged out: its toasts and the registration go.
pub fn forget(app: &mut App) {
    app.toasts.ringing = None;
    if let Some(notifier) = &app.toasts.notifier {
        notifier.clear();
    }
    app.toasts.notifier = None;
    #[cfg(windows)]
    if live(app) {
        imp::unregister();
    }
    #[cfg(not(windows))]
    if live(app) {
        let _ = std::fs::remove_file(paths::data_dir().join("notification-icon.png"));
    }
}

#[cfg(windows)]
mod imp {
    use std::collections::VecDeque;
    use std::sync::mpsc::Sender;

    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{
        NotificationSetting, ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
        ToastNotifier,
    };
    use windows::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };
    use windows::core::{HSTRING, IInspectable, Interface};

    use super::{AUMID, REGISTRATION, Toast, xml};
    use crate::paths;
    use crate::settings::registry;

    /// Toasts kept alive so a click on them still reaches this app.
    const KEPT: usize = 32;

    pub struct Notifier {
        notifier: ToastNotifier,
        shown: VecDeque<ToastNotification>,
        clicks: Sender<String>,
        ctx: egui::Context,
    }

    /// The icon file the registration points at, in the data folder.
    fn icon_path() -> std::path::PathBuf {
        paths::data_dir().join("notification-icon.png")
    }

    /// Tells Windows the toasts' name and icon, once per run.
    fn register() -> std::io::Result<()> {
        let icon = icon_path();
        if !icon.exists() {
            std::fs::create_dir_all(paths::data_dir())?;
            let png = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));
            std::fs::write(&icon, png)?;
        }
        registry::write_string(REGISTRATION, "DisplayName", "Chigosapp")?;
        registry::write_string(REGISTRATION, "IconUri", &icon.display().to_string())?;
        registry::write_string(REGISTRATION, "IconBackgroundColor", "FF1A1E23")?;
        Ok(())
    }

    pub fn unregister() {
        if let Err(error) = registry::delete_tree(REGISTRATION) {
            paths::debug_log(&format!("notifications: registration not removed: {error}"));
        }
        let _ = std::fs::remove_file(icon_path());
    }

    /// A game, a presentation or Windows' quiet hours: toasts go straight to the notification
    /// center, without a banner.
    fn quiet() -> bool {
        // SAFETY: no arguments; it reads the session's state.
        match unsafe { SHQueryUserNotificationState() } {
            Ok(state) => [
                QUNS_BUSY,
                QUNS_RUNNING_D3D_FULL_SCREEN,
                QUNS_PRESENTATION_MODE,
                QUNS_QUIET_TIME,
            ]
            .contains(&state),
            Err(_) => false,
        }
    }

    impl Notifier {
        pub fn new(ctx: egui::Context, clicks: Sender<String>) -> anyhow::Result<Self> {
            register()?;
            let notifier =
                ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?;
            Ok(Self {
                notifier,
                shown: VecDeque::new(),
                clicks,
                ctx,
            })
        }

        pub fn show(&mut self, toast: &Toast) -> anyhow::Result<()> {
            // Turned off for Chigosapp in Windows' settings: nothing to do.
            if self.notifier.Setting()? != NotificationSetting::Enabled {
                return Ok(());
            }
            let document = XmlDocument::new()?;
            document.LoadXml(&HSTRING::from(xml(toast)))?;
            let notification = ToastNotification::CreateToastNotification(&document)?;
            notification.SetTag(&HSTRING::from(toast.tag.as_str()))?;
            notification.SetGroup(&HSTRING::from(toast.group))?;
            if quiet() {
                notification.SetSuppressPopup(true)?;
            }
            let (clicks, ctx) = (self.clicks.clone(), self.ctx.clone());
            notification.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
                move |_, args| {
                    let launch = args
                        .as_ref()
                        .and_then(|args| args.cast::<ToastActivatedEventArgs>().ok())
                        .and_then(|args| args.Arguments().ok())
                        .map(|launch| launch.to_string());
                    if let Some(launch) = launch {
                        let _ = clicks.send(launch);
                        ctx.request_repaint();
                    }
                    Ok(())
                },
            ))?;
            self.notifier.Show(&notification)?;
            self.shown.push_back(notification);
            while self.shown.len() > KEPT {
                self.shown.pop_front();
            }
            Ok(())
        }

        pub fn remove(&self, tag: &str, group: &str) {
            if let Ok(history) = ToastNotificationManager::History() {
                let _ = history.RemoveGroupedTagWithId(
                    &HSTRING::from(tag),
                    &HSTRING::from(group),
                    &HSTRING::from(AUMID),
                );
            }
        }

        pub fn clear(&self) {
            if let Ok(history) = ToastNotificationManager::History() {
                let _ = history.ClearWithId(&HSTRING::from(AUMID));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(body: &str) -> Message {
        Message {
            chat: "5491100000001@s.whatsapp.net".to_owned(),
            id: "A1".to_owned(),
            sender: "5491100000001@s.whatsapp.net".to_owned(),
            push_name: None,
            from_me: false,
            ts: 0,
            body: Body::Text(body.to_owned()),
            status: crate::model::Status::None,
            quote: None,
            reactions: Vec::new(),
            edited: false,
            forwarded: false,
            forwarded_many: false,
            mentions: Vec::new(),
            link: None,
        }
    }

    fn away() -> Situation {
        Situation {
            group: false,
            muted: false,
            archived: false,
            locked: false,
            focused: false,
            age: 3,
        }
    }

    #[test]
    fn the_xml_escapes_what_people_write() {
        let toast = Toast {
            title: "Ana & <Leo>".to_owned(),
            body: "\"hi\" 'there'\u{7}".to_owned(),
            launch: "chat:1@s.whatsapp.net".to_owned(),
            tag: tag("1@s.whatsapp.net"),
            group: MESSAGES,
            sound: Sound::Silent,
            picture: None,
            long: false,
        };
        let xml = xml(&toast);
        assert!(
            xml.contains("<text hint-maxLines=\"1\">Ana &amp; &lt;Leo&gt;</text>"),
            "{xml}"
        );
        assert!(
            xml.contains("<text>&quot;hi&quot; &apos;there&apos;</text>"),
            "{xml}"
        );
        assert!(xml.contains("<audio silent=\"true\"/>"));
        assert!(!xml.contains('\u{7}'));
        assert!(xml.starts_with("<toast launch=\"chat:1@s.whatsapp.net\""));
        assert!(!xml.contains("duration"));
    }

    // A Windows path in a Windows toast.
    #[cfg(windows)]
    #[test]
    fn calls_ring_and_stay() {
        let toast = Toast {
            title: "Ana".to_owned(),
            body: "Incoming voice call".to_owned(),
            launch: "chat:1@s.whatsapp.net".to_owned(),
            tag: tag("1@s.whatsapp.net"),
            group: CALLS,
            sound: Sound::Call,
            picture: Some(std::path::PathBuf::from(r"C:\data\avatars\1.jpg")),
            long: true,
        };
        let xml = xml(&toast);
        assert!(xml.contains("duration=\"long\""));
        assert!(xml.contains("Notification.Looping.Call\" loop=\"true\""));
        assert!(
            xml.contains("src=\"file:///C:/data/avatars/1.jpg\""),
            "{xml}"
        );
    }

    #[test]
    fn tags_are_short_and_per_chat() {
        let one = tag("120363000000000001@g.us");
        assert_eq!(one.len(), 16);
        assert_eq!(one, tag("120363000000000001@g.us"));
        assert_ne!(one, tag("120363000000000002@g.us"));
    }

    #[test]
    fn what_notifies() {
        let settings = Notifications::default();
        let message = text("hola");
        assert!(notifies(&settings, &message, away()));
        // The window in front: nothing.
        assert!(!notifies(
            &settings,
            &message,
            Situation {
                focused: true,
                ..away()
            }
        ));
        for quiet in [
            Situation {
                muted: true,
                ..away()
            },
            Situation {
                archived: true,
                ..away()
            },
            Situation {
                locked: true,
                ..away()
            },
            Situation {
                age: TOO_OLD + 1,
                ..away()
            },
        ] {
            assert!(!notifies(&settings, &message, quiet), "{quiet:?}");
            assert!(!calls_attention(&message, quiet), "no flash: {quiet:?}");
        }
        assert!(calls_attention(&message, away()));
        let mine = Message {
            from_me: true,
            ..text("hola")
        };
        assert!(!notifies(&settings, &mine, away()));
        let notice = Message {
            body: Body::Notice("x".to_owned()),
            ..text("")
        };
        assert!(!notifies(&settings, &notice, away()));
        assert!(!calls_attention(&notice, away()), "nor does it flash");
        // Groups and chats with one person are switched apart.
        let no_groups = Notifications {
            groups: false,
            ..Notifications::default()
        };
        let in_group = Situation {
            group: true,
            ..away()
        };
        assert!(!notifies(&no_groups, &message, in_group));
        assert!(notifies(&no_groups, &message, away()));
        let no_messages = Notifications {
            messages: false,
            ..Notifications::default()
        };
        assert!(!notifies(&no_messages, &message, away()));
        assert!(notifies(&no_messages, &message, in_group));
    }

    #[test]
    fn a_call_from_a_locked_chat_rings_without_saying_who() {
        use crate::db::ChatFlag;
        let mut app = crate::ui::tests::Window::demo().app;
        let chat = app
            .chats
            .iter()
            .find(|c| c.kind == ChatKind::Direct)
            .map(|c| c.id.clone())
            .expect("a chat with a person");
        let name = app.chat_title_for(&chat);
        assert_eq!(muted_and_locked(&app, &chat), (false, false));
        assert_eq!(call_shown(&app, &chat, &chat, false).0, name);
        let flag = |app: &App, flag, on| {
            app.db
                .write(|b| b.set_chat_flag(&chat, flag, on))
                .expect("stored")
        };
        flag(&app, ChatFlag::Locked, 1);
        app.reload();
        assert!(!app.chats.iter().any(|c| c.id == chat), "not listed");
        assert_eq!(muted_and_locked(&app, &chat), (false, true));
        let (title, picture) = call_shown(&app, &chat, &chat, true);
        assert_eq!((title.as_str(), picture), ("Chigosapp", None));
        // Muted stays muted, though the list does not have it.
        flag(&app, ChatFlag::MutedUntil, -1);
        app.reload();
        assert_eq!(muted_and_locked(&app, &chat), (true, true));
    }

    #[test]
    fn bursts_are_capped() {
        let mut toasts = Toasts::default();
        for _ in 0..BURST {
            assert!(toasts.room());
        }
        assert!(!toasts.room());
    }
}
