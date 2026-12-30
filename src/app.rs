//! The application state between frames, and the event pump that applies session events before
//! each frame.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::call::mixer::Mixer;
use crate::call::{CallUpdate, Participant};
use crate::db::{Db, Names};
use crate::model::clock;
use crate::model::{
    Body, Chat, ChatId, ChatKind, Message, Quoted, Status, jid_user, mention_tokens, phone_label,
};
use crate::paths;
use crate::playback::Playback;
use crate::playback::voice::Voice;
use crate::session::{Activity, Command, Event};

#[derive(Clone, Debug, PartialEq)]
pub enum Auth {
    /// The saved session is still being read.
    Unknown,
    LoggedOut,
    LoggedIn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Connecting,
    Online,
    Reconnecting(String),
}

/// How the login screen links this device.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LinkMode {
    #[default]
    Qr,
    Phone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Unread,
    Groups,
    Archived,
    Favorites,
    /// A chat list, by its store key (`crate::lists::ChatList::key`).
    List(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Media {
    Downloading,
    Ready(PathBuf),
    Failed(String),
}

/// How many messages a chat page holds.
pub const PAGE: usize = 60;

/// WhatsApp sends at most 30 files at once.
pub const MAX_ATTACHMENTS: usize = 30;

pub struct App {
    pub started: Instant,
    pub commands: UnboundedSender<Command>,
    events: Receiver<Event>,
    pub db: Arc<Db>,
    /// The chats that are listed: not the ones locked on the phone.
    pub chats: Vec<Chat>,
    /// The chats locked on the phone: never listed, opened or announced here.
    pub locked: HashSet<ChatId>,
    pub names: Names,
    pub me: Option<String>,
    pub my_name: String,
    /// Our LID, when the connection told us.
    pub my_lid: Option<String>,
    pub auth: Auth,
    pub connection: Connection,
    pub link_mode: LinkMode,
    pub qr: Option<String>,
    pub qr_texture: Option<(String, egui::TextureHandle)>,
    pub phone_input: String,
    pub pair_code: Option<String>,
    pub pair_error: Option<String>,
    pub syncing: Option<u32>,
    pub open: Option<ChatId>,
    /// The open chat's loaded messages, oldest first.
    pub messages: Vec<Message>,
    /// Older messages may exist before `messages[0]`.
    pub has_older: bool,
    /// Newer messages exist after the last loaded one: the chat jumped back to an older
    /// message (from its search) and shows the part around it.
    pub has_newer: bool,
    /// A message to bring into view: its id and how many more frames to keep it there while
    /// the layout settles.
    pub scroll_to_message: Option<(String, u8)>,
    /// A message flashing after a jump to it: chat, id, since when.
    pub flash: Option<(ChatId, String, Instant)>,
    /// The open chat's "Search messages" panel.
    pub message_search: Option<crate::search::MessageSearch>,
    /// A second connection to the store for threads (searches, the info panel's lists), so the
    /// window's own reads never wait behind them; the window's own in memory.
    side_db: Option<Arc<Db>>,
    /// Small pictures made from downloaded files (a video's frame, a PDF's first page).
    pub thumbs: crate::thumbs::Thumbs,
    pub drafts: HashMap<ChatId, String>,
    /// Files waiting above the composer, per chat.
    pub pending: HashMap<ChatId, Vec<PathBuf>>,
    pub reply_to: Option<Message>,
    /// Editing a message in the message box, and the delete dialog (`crate::edits`).
    pub edits: crate::edits::Edits,
    /// Mentioning people while writing.
    pub mentions: crate::mentions::Mentions,
    /// The members and admins of the last group asked about.
    pub roster: Option<crate::roster::Roster>,
    pub search: String,
    pub filter: Filter,
    /// The section picked on the navigation rail.
    pub section: Section,
    pub typing: HashMap<ChatId, (String, Activity, Instant)>,
    pub presence: HashMap<String, (bool, Option<i64>)>,
    /// Profile pictures: `None` while asked for or when there is none.
    pub avatars: HashMap<String, Option<Arc<[u8]>>>,
    pub media: HashMap<(ChatId, String), Media>,
    /// A picture shown large over the chat: (chat, message id).
    pub viewer: Option<(ChatId, String)>,
    pub notice: Option<(String, Instant)>,
    /// Frames left to keep the open chat scrolled to its newest message (layout settles over a few).
    pub scroll_to_bottom: u8,
    /// Where each chat was left (`crate::reading`).
    pub reading: crate::reading::Reading,
    pub focus_composer: bool,
    pub last_typing_sent: Option<Instant>,
    pub demo: bool,
    pub screenshot: Option<PathBuf>,
    /// Started with `--no-focus`: coming back from the notification area does not take the
    /// focus either (tests).
    pub no_focus: bool,
    pub focused: bool,
    /// The notification-area icon; `None` in screenshots, or when Windows refused it (then
    /// closing the window quits).
    pub tray: Option<crate::tray::Tray>,
    /// The unread count on the taskbar button; `None` in screenshots or off Windows.
    pub badge: Option<crate::badge::Badge>,
    /// When to draw the badge again: the taskbar button is new after the window comes back
    /// from the notification area, and appears a moment after the window does.
    badge_due: Option<Instant>,
    /// Requests from the icon and from other launches (crate::instance).
    pub signals: Option<Receiver<crate::instance::Signal>>,
    /// The window is closing for real: from the icon's menu or `--quit`.
    quitting: bool,
    /// Updates from GitHub Releases (crate::update); `None` in the demo and in builds from source.
    pub updater: Option<std::sync::Arc<crate::update::Updater>>,
    pub confirm_logout: bool,
    /// A chat action from the chat list's menu waiting for "are you sure?".
    pub confirm_chat: Option<crate::ui::chat_menu::Pending>,
    /// The people the account blocked, read on connecting and after each change.
    pub blocked: Vec<crate::session::settings::Blocked>,
    /// The demo's chat whose menu is shown open.
    pub demo_chat_menu: Option<ChatId>,
    reload_due: Option<Instant>,
    /// Image URIs handed to egui for the open chat, forgotten when it closes.
    pub loaded_uris: HashSet<String>,
    /// GIFs, animated stickers and the viewer's video, playing while on screen.
    pub playback: Playback,
    /// The document open in the viewer (PDF pages, text), kept while it is shown.
    pub documents: crate::docview::Documents,
    /// The call ringing or going on.
    pub call: Option<CallView>,
    /// The voice note or audio playing inside its bubble.
    pub voice: Option<VoiceNote>,
    /// An audio message to play as soon as its download finishes.
    pub play_when_ready: Option<(ChatId, String)>,
    /// The audio message playing out of sight, in the bar at the top (`crate::ui::listening`).
    pub listening: Option<Message>,
    /// How fast audio messages play (1, 1.5 or 2): the last one picked, like on the phone.
    pub voice_speed: f32,
    /// Recording voice messages, audio waveforms and transcripts (`crate::ui::voice`).
    pub voice_notes: crate::voice_note::VoiceNotes,
    /// How big the whole interface is drawn (Ctrl + wheel, Ctrl + plus/minus, Ctrl + 0).
    pub zoom: f32,
    zoom_applied: bool,
    zoom_save_due: Option<Instant>,
    /// The contact or group info panel.
    pub profile: Option<crate::profile::ProfileView>,
    /// Our own profile's settings, in place of the chat list.
    pub my_profile: Option<crate::profile::MyProfileView>,
    /// A profile photo shown full size.
    pub photo: Option<crate::profile::PhotoView>,
    /// Community names by the community's JID.
    pub communities: HashMap<String, String>,
    /// Each community's groups in the order its folder looks for a picture when the community
    /// has none (the one picked by hand, then the busiest).
    pub community_pictures: HashMap<String, Vec<String>>,
    /// When `community_pictures` was counted: message counts move slowly, so not every reload.
    community_pictures_at: Option<Instant>,
    /// Communities opened like folders in the chat list.
    pub expanded: HashSet<String>,
    /// The paperclip's menu and its contact and location dialogs.
    pub attach_menu: crate::ui::attach::AttachMenu,
    /// The stickers tab's lists, the sticker maker and the sounds of sound stickers.
    pub stickers: crate::ui::stickers::StickerPanel,
    /// The emoji, GIF and sticker panel above the composer.
    pub expressions: crate::ui::expressions::Expressions,
    /// Downloads nobody clicked (the GIF panel's tiles): a failure shows no notice.
    pub quiet_downloads: HashSet<(ChatId, String)>,
    /// Contacts' status updates: the Status pane and its viewer.
    pub statuses: crate::status::StatusState,
    /// Favorites and chat lists, and their editor.
    pub lists: crate::lists::Lists,
    /// The open chat's pinned messages.
    pub pins: crate::pins::PinBar,
    /// The Calls section: the call history and its panels.
    pub calls: crate::calls::CallsState,
    /// The channels section: followed channels, suggestions, the directory and the forms.
    pub channels: crate::channels::Channels,
    /// Starred messages: the open chat's, and the "Starred messages" list.
    pub starred: crate::starred::Starred,
    /// The media of every chat (the Media section), once shown.
    pub gallery: Option<crate::gallery::Gallery>,
    /// The "Forward to…" dialog, while it is open.
    pub forwarding: Option<crate::ui::forward::Forwarding>,
    /// The language picked on the profile page; `None` follows Windows' (`crate::i18n`).
    pub language: Option<crate::i18n::Language>,
    /// The business tools: the account's kind, their pages and quick replies.
    pub business: crate::business::Business,
    /// The chat list's panels (new chat, group, community, contact), select mode and the
    /// communities section (`crate::ui::new_chat`).
    pub tools: crate::ui::new_chat::ChatTools,
    /// The Settings section's pages (`crate::ui::settings`).
    pub settings_view: crate::ui::settings::SettingsView,
    /// The app lock (`crate::app_lock`).
    pub lock: crate::app_lock::LockState,
    /// Windows notifications (`crate::notify`).
    pub toasts: crate::notify::Toasts,
    /// The memory lines in `debug.log` (`crate::memory`).
    pub memory_log: crate::memory::MemoryLog,
    /// The window is in the notification area.
    pub hidden: bool,
    /// The hidden window let go of what only drawing needs: nothing is drawn until it shows.
    pub released: bool,
}

/// The interface can shrink to half and grow to double.
const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 2.0;
/// One Ctrl + plus or Ctrl + minus.
const ZOOM_STEP: f32 = 0.1;

fn zoom_file() -> PathBuf {
    paths::data_dir().join("zoom.txt")
}

/// The zoom this frame's input asks for, starting from `zoom`.
fn wanted_zoom(ctx: &egui::Context, zoom: f32) -> f32 {
    use egui::{Key, Modifiers};
    ctx.input_mut(|i| {
        let mut zoom = zoom * i.zoom_delta();
        if i.consume_key(Modifiers::COMMAND, Key::Plus)
            || i.consume_key(Modifiers::COMMAND, Key::Equals)
        {
            zoom = (zoom * 10.0).round() / 10.0 + ZOOM_STEP;
        }
        if i.consume_key(Modifiers::COMMAND, Key::Minus) {
            zoom = (zoom * 10.0).round() / 10.0 - ZOOM_STEP;
        }
        if i.consume_key(Modifiers::COMMAND, Key::Num0) {
            zoom = 1.0;
        }
        zoom.clamp(ZOOM_MIN, ZOOM_MAX)
    })
}

/// What the window's left side shows, picked on the navigation rail (`crate::ui::rail`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Section {
    #[default]
    Chats,
    Calls,
    Status,
    Channels,
    Communities,
    Archived,
    /// The business tools (business profile, catalog, orders, quick replies...).
    Business,
    /// Photos, videos, documents and links of every chat.
    Media,
    Settings,
    Profile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallPhase {
    /// Someone is calling us.
    Ringing,
    /// We are calling; nobody answered yet.
    Calling,
    Connecting,
    Live,
}

/// What the window shows of a call.
pub struct CallView {
    /// Empty until the session confirms a call we placed.
    pub id: String,
    pub chat: ChatId,
    /// Who rang, for an incoming call.
    pub caller: Option<String>,
    pub group: bool,
    /// The call was offered as a video call.
    pub video: bool,
    pub phase: CallPhase,
    pub since: Option<Instant>,
    pub mixer: Option<Arc<Mixer>>,
    pub participants: Vec<Participant>,
    pub peer_muted: HashSet<String>,
    pub muted: bool,
    pub sharing: bool,
    /// Our camera is on.
    pub camera: bool,
    #[cfg(windows)]
    pub frames: Option<crate::video::call::PeerFrames>,
    /// The other side's newest picture (its serial, its texture).
    pub picture: Option<(u64, egui::TextureHandle)>,
    pub big_picture: bool,
    /// Our camera's pictures, for the self-preview.
    #[cfg(windows)]
    pub own_frames: Option<crate::video::call::PeerFrames>,
    /// Our camera's newest picture (its serial, its texture).
    pub own_picture: Option<(u64, egui::TextureHandle)>,
}

impl CallView {
    pub fn new(id: String, chat: ChatId, group: bool, phase: CallPhase) -> Self {
        Self {
            id,
            chat,
            caller: None,
            group,
            video: false,
            phase,
            since: None,
            mixer: None,
            participants: Vec::new(),
            peer_muted: HashSet::new(),
            muted: false,
            sharing: false,
            camera: false,
            #[cfg(windows)]
            frames: None,
            picture: None,
            big_picture: false,
            #[cfg(windows)]
            own_frames: None,
            own_picture: None,
        }
    }
}

/// An audio message playing inside its bubble.
pub struct VoiceNote {
    pub chat: ChatId,
    pub id: String,
    pub player: Voice,
    /// A sticker's sound: it does not go on once its chat is left.
    pub sticker: bool,
}

impl App {
    pub fn new(commands: UnboundedSender<Command>, events: Receiver<Event>, db: Arc<Db>) -> Self {
        let mut app = Self {
            started: Instant::now(),
            commands,
            events,
            db,
            chats: Vec::new(),
            locked: HashSet::new(),
            names: Names::default(),
            me: None,
            my_name: String::new(),
            my_lid: None,
            auth: Auth::Unknown,
            connection: Connection::Connecting,
            link_mode: LinkMode::Qr,
            qr: None,
            qr_texture: None,
            phone_input: String::new(),
            pair_code: None,
            pair_error: None,
            syncing: None,
            open: None,
            messages: Vec::new(),
            has_older: false,
            has_newer: false,
            scroll_to_message: None,
            flash: None,
            message_search: None,
            side_db: None,
            thumbs: Default::default(),
            drafts: HashMap::new(),
            pending: HashMap::new(),
            reply_to: None,
            edits: Default::default(),
            mentions: Default::default(),
            roster: None,
            search: String::new(),
            filter: Filter::All,
            section: Section::Chats,
            typing: HashMap::new(),
            presence: HashMap::new(),
            avatars: HashMap::new(),
            media: HashMap::new(),
            viewer: None,
            notice: None,
            scroll_to_bottom: 0,
            reading: Default::default(),
            focus_composer: false,
            last_typing_sent: None,
            demo: false,
            screenshot: None,
            no_focus: false,
            focused: true,
            tray: None,
            badge: None,
            badge_due: Some(Instant::now() + Duration::from_secs(1)),
            signals: None,
            quitting: false,
            updater: None,
            confirm_logout: false,
            confirm_chat: None,
            blocked: Vec::new(),
            demo_chat_menu: None,
            reload_due: None,
            loaded_uris: HashSet::new(),
            playback: Playback::default(),
            documents: Default::default(),
            call: None,
            voice: None,
            play_when_ready: None,
            listening: None,
            voice_speed: 1.0,
            voice_notes: Default::default(),
            zoom: std::fs::read_to_string(zoom_file())
                .ok()
                .and_then(|text| text.trim().parse::<f32>().ok())
                .filter(|zoom| zoom.is_finite())
                .map_or(1.0, |zoom| zoom.clamp(ZOOM_MIN, ZOOM_MAX)),
            zoom_applied: false,
            zoom_save_due: None,
            profile: None,
            my_profile: None,
            photo: None,
            communities: HashMap::new(),
            community_pictures: HashMap::new(),
            community_pictures_at: None,
            expanded: HashSet::new(),
            attach_menu: Default::default(),
            stickers: Default::default(),
            expressions: Default::default(),
            quiet_downloads: HashSet::new(),
            statuses: Default::default(),
            lists: Default::default(),
            pins: Default::default(),
            calls: Default::default(),
            channels: Default::default(),
            starred: Default::default(),
            gallery: None,
            forwarding: None,
            language: crate::i18n::chosen(),
            business: Default::default(),
            tools: Default::default(),
            settings_view: Default::default(),
            lock: Default::default(),
            toasts: Default::default(),
            memory_log: Default::default(),
            hidden: false,
            released: false,
        };
        app.reload();
        app.business.load(&app.db);
        app.me = app.db.my_jid();
        // A stored session with chats shows them at once; the connection catches up.
        if !app.chats.is_empty() {
            app.auth = Auth::LoggedIn;
        }
        fill_in_search(app.db.clone());
        app
    }

    /// The store for work on other threads: a connection of its own when the store is a file.
    pub fn side_db(&mut self) -> Arc<Db> {
        if let Some(db) = &self.side_db {
            return db.clone();
        }
        let db = match self.db.another() {
            Ok(Some(db)) => Arc::new(db),
            Ok(None) => self.db.clone(),
            Err(error) => {
                paths::debug_log(&format!("store: no second connection: {error:#}"));
                self.db.clone()
            }
        };
        self.side_db = Some(db.clone());
        db
    }

    /// Lets go of the window's SQLite page caches (the store and the side connection).
    pub fn release_store_memory(&self) {
        self.db.release_memory();
        if let Some(side) = &self.side_db {
            side.release_memory();
        }
    }

    pub fn send(&self, command: Command) {
        if !self.demo {
            let _ = self.commands.send(command);
        }
    }

    pub fn reload(&mut self) {
        match self.db.chats() {
            Ok(chats) => {
                let (locked, listed): (Vec<Chat>, Vec<Chat>) =
                    chats.into_iter().partition(|chat| chat.locked);
                let locked: HashSet<ChatId> = locked.into_iter().map(|chat| chat.id).collect();
                if locked != self.locked {
                    // The call history and the orders leave them out too.
                    crate::calls::changed(self);
                    let orders = &mut self.business.orders.orders;
                    orders.retain(|order| !locked.contains(&order.chat));
                    self.locked = locked;
                }
                self.chats = listed;
            }
            Err(error) => paths::debug_log(&format!("chats: {error:#}")),
        }
        if let Ok(names) = self.db.names() {
            self.names = names;
        }
        if let Ok(communities) = self.db.communities() {
            self.communities = communities;
        }
        self.reload_statuses();
        crate::ui::lists::reload(self);
        if self
            .community_pictures_at
            .is_none_or(|at| at.elapsed() > Duration::from_secs(60))
        {
            self.recount_community_pictures();
        }
        // Stored chats mean a linked account, whatever events were missed on the way.
        if !self.chats.is_empty() && self.auth != Auth::LoggedIn {
            self.auth = Auth::LoggedIn;
            self.qr = None;
            self.pair_code = None;
        }
        self.reload_due = None;
    }

    /// Applies what the session sent since the last frame.
    pub fn pump(&mut self, ctx: &egui::Context) {
        let mut count = 0;
        while let Ok(event) = self.events.try_recv() {
            self.apply(ctx, event);
            count += 1;
            // A history sync can queue thousands; spread them over frames.
            if count > 500 {
                ctx.request_repaint();
                break;
            }
        }
        if self.reload_due.is_some_and(|due| due <= Instant::now()) {
            self.reload();
            // Locked on the phone while it was open here.
            if self
                .open
                .as_ref()
                .is_some_and(|open| self.locked.contains(open))
            {
                self.close_chat(ctx);
            }
            self.audio_follows();
        } else if let Some(due) = self.reload_due {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
        let now = Instant::now();
        self.typing
            .retain(|_, (_, _, since)| now.duration_since(*since) < Duration::from_secs(12));
        if !self.typing.is_empty() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        if focused != self.focused {
            self.focused = focused;
            // Before the connection is up it would only fail; `Connected` sends it then.
            if self.auth == Auth::LoggedIn && self.connection == Connection::Online {
                self.send(Command::Available(focused));
            }
            if focused {
                self.mark_open_chat_read();
                // Presence only reaches an available client: ask again for the current state.
                self.subscribe_open_chat();
            }
        }
    }

    pub fn recount_community_pictures(&mut self) {
        match self.db.community_picture_groups() {
            Ok(groups) => self.community_pictures = groups,
            Err(error) => paths::debug_log(&format!("communities: {error:#}")),
        }
        self.community_pictures_at = Some(Instant::now());
    }

    /// Shows the picture of `group` on its community's folder, or with `None` the busiest
    /// group's again.
    pub fn pick_community_picture(&mut self, community: &str, group: Option<&str>) {
        if let Err(error) = self.db.write(|b| b.set_community_picture(community, group)) {
            paths::debug_log(&format!("communities: {error:#}"));
        }
        self.recount_community_pictures();
    }

    pub(crate) fn reload_soon(&mut self) {
        if self.reload_due.is_none() {
            self.reload_due = Some(Instant::now() + Duration::from_millis(250));
        }
    }

    fn apply(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Qr(code) => {
                self.auth = Auth::LoggedOut;
                self.qr = Some(code);
            }
            Event::PairCode(code) => {
                self.auth = Auth::LoggedOut;
                self.pair_code = Some(code);
                self.pair_error = None;
            }
            Event::PairFailed(error) => self.pair_error = Some(error),
            Event::Paired => {
                self.auth = Auth::LoggedIn;
                self.connection = Connection::Connecting;
                self.qr = None;
                self.pair_code = None;
                self.syncing = Some(0);
            }
            Event::Connected { me, lid, name } => {
                self.auth = Auth::LoggedIn;
                self.connection = Connection::Online;
                self.me = Some(me).filter(|m| !m.is_empty());
                self.my_lid = Some(lid).filter(|l| !l.is_empty());
                self.my_name = name;
                self.qr = None;
                self.pair_code = None;
                self.reload();
                // Asked before the connection was up, these failed: ask again now. Pictures known
                // to be missing answer from the disk cache without asking the server.
                self.avatars.retain(|_, bytes| bytes.is_some());
                self.send(Command::Available(self.focused));
                self.send(Command::Settings(
                    crate::session::settings::SettingsCommand::LoadBlocked,
                ));
                self.subscribe_open_chat();
            }
            Event::Disconnected(reason) => self.connection = Connection::Reconnecting(reason),
            Event::LoggedOut => {
                self.auth = Auth::LoggedOut;
                crate::app_lock::forget(self);
                crate::notify::forget(self);
                self.settings_view = Default::default();
                self.blocked.clear();
                self.chats.clear();
                self.messages.clear();
                self.open = None;
                self.me = None;
                self.my_lid = None;
                self.avatars.clear();
                self.media.clear();
                self.viewer = None;
                self.playback.clear();
                self.expressions.close();
                self.expressions.gifs_changed();
                self.voice = None;
                self.listening = None;
                self.play_when_ready = None;
                self.call = None;
                self.profile = None;
                self.roster = None;
                self.message_search = None;
                self.has_newer = false;
                self.reading = Default::default();
                // The pictures made from downloads went with the media folder.
                self.thumbs = Default::default();
                self.my_profile = None;
                self.photo = None;
                self.communities.clear();
                self.tools = Default::default();
                self.statuses = Default::default();
                self.calls = Default::default();
                self.business = Default::default();
                self.starred = Default::default();
                self.gallery = None;
                self.names = Names::default();
                self.qr = None;
                self.pair_code = None;
            }
            Event::Reload { progress } => {
                if progress.is_some() {
                    self.syncing = progress.filter(|p| *p < 100);
                }
                self.reload_soon();
                if self.open.is_some() && self.messages.len() < PAGE && !self.has_newer {
                    // History arrived for the open chat: show it.
                    self.reload_open_chat();
                }
            }
            Event::Message(message) => self.message_arrived(ctx, *message),
            Event::Changed { chat, id } => {
                if self.open.as_deref() == Some(chat.as_str())
                    && let Ok(Some(updated)) = self.db.message(&chat, &id)
                    && let Some(slot) = self.messages.iter_mut().find(|m| m.id == id)
                {
                    *slot = updated;
                    // The server may have taken it at another time than this computer's.
                    self.messages.sort_by_key(|m| m.ts);
                }
                self.edits_follow(&chat, &id, false);
                self.media_lists_follow(&chat, &id);
                self.audio_follows_one(&chat, &id);
            }
            Event::ChatChanged => self.reload_soon(),
            Event::ChatRemoved(chat) => {
                self.reload_soon();
                if self.open.as_deref() == Some(chat.as_str()) {
                    if self.db.chat(&chat).ok().flatten().is_some() {
                        self.reload_open_chat();
                    } else {
                        self.close_chat(ctx);
                    }
                }
                self.audio_follows();
            }
            Event::Typing {
                chat,
                who,
                activity,
            } => {
                if activity == Activity::Idle {
                    self.typing.remove(&chat);
                } else {
                    self.typing.insert(chat, (who, activity, Instant::now()));
                }
            }
            Event::Presence {
                jid,
                online,
                last_seen,
            } => {
                // "Unavailable" without a time keeps the last seen we already know.
                let known = self.presence.get(&jid).and_then(|(_, seen)| *seen);
                self.presence
                    .insert(jid, (online, last_seen.filter(|t| *t > 0).or(known)));
            }
            Event::Members { chat, members } => {
                self.mentions.members.insert(chat, members);
                self.mentions.picker.stale = true;
            }
            Event::Roster { chat, members } => self.roster_arrived(chat, members),
            Event::MemberRemoved { chat, person } => self.member_removed(&chat, &person),
            Event::Profile(info) => self.profile_arrived(*info),
            Event::MyProfile(mine) => self.my_profile_arrived(*mine),
            Event::ProfileEdited { what, result } => self.profile_edited(what, result),
            Event::Avatar { jid, bytes } => {
                let uri = avatar_uri(&jid);
                ctx.forget_image(&uri);
                match bytes {
                    Some(bytes) => {
                        self.avatars.insert(jid, Some(Arc::from(bytes)));
                    }
                    // A changed picture: ask again next time it is drawn.
                    None if self.avatars.get(&jid).is_some_and(Option::is_some) => {
                        self.avatars.remove(&jid);
                    }
                    None => {
                        self.avatars.insert(jid, None);
                    }
                }
            }
            Event::Media { chat, id, result } => {
                let state = match result {
                    Ok(path) => {
                        // Media and documents are shown here; anything else downloadable opens in
                        // the system's app.
                        let open_now = self
                            .messages
                            .iter()
                            .find(|m| m.id == id)
                            .is_some_and(|m| !plays_inside(&m.body));
                        if open_now {
                            open_file(&path);
                        }
                        if self
                            .play_when_ready
                            .as_ref()
                            .is_some_and(|(c, i)| *c == chat && *i == id)
                        {
                            self.play_when_ready = None;
                            self.play_audio(ctx, chat.clone(), id.clone(), &path);
                        }
                        Media::Ready(path)
                    }
                    Err(error) => {
                        if !self.quiet_downloads.contains(&(chat.clone(), id.clone())) {
                            self.notify(t!("Download failed: {error}", error = error));
                        }
                        Media::Failed(error)
                    }
                };
                self.quiet_downloads.remove(&(chat.clone(), id.clone()));
                self.media.insert((chat, id), state);
            }
            Event::Notice(text) => self.notify(text),
            Event::Stickers => self.stickers.changed(),
            Event::StickerFile { hash, ok } => self.stickers.file_arrived(hash, ok),
            Event::StickerSound { chat, id, result } => {
                crate::ui::stickers::sound_arrived(self, ctx, chat, id, result)
            }
            Event::Call(update) => self.apply_call(ctx, update),
            Event::GifSent { token, result } => {
                self.expressions.sent(token);
                if let Err(error) = result {
                    self.notify(t!("GIF not sent: {error}", error = error));
                }
            }
            Event::GifsFound => self.expressions.gifs_changed(),
            Event::Status(event) => self.status_event(event),
            Event::Lists => self.reload_soon(),
            Event::Pins(chat) => self.pins.changed(chat.as_deref()),
            Event::Calls(event) => crate::calls::event(self, event),
            Event::Business(event) => self.business_event(event),
            Event::Channels(event) => self.channel_event(ctx, event),
            Event::Groups(event) => crate::ui::new_chat::event(self, ctx, event),
            Event::Settings(event) => crate::ui::settings::event(self, ctx, event),
            Event::Starred(chat) => self.starred.changed(chat.as_deref()),
            Event::DeletedForMe { chat, ids } => self.deleted_for_me(&chat, &ids),
            Event::GroupAdmin { chat, admin } => self.group_admin(&chat, admin),
        }
    }

    fn message_arrived(&mut self, ctx: &egui::Context, message: Message) {
        crate::notify::message(self, ctx, &message);
        let open = self.open.as_deref() == Some(message.chat.as_str());
        if matches!(message.body, Body::Video { gif: true, .. }) {
            self.expressions.gifs_changed();
        }
        if !message.from_me {
            self.typing.remove(&message.chat);
            // The taskbar button flashes for what a toast would say, whatever the settings show.
            let situation = crate::notify::Situation::of(self, &message);
            if crate::notify::calls_attention(&message, situation) {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                    egui::UserAttentionType::Informational,
                ));
            }
        }
        if open {
            if let Some(slot) = self.messages.iter_mut().find(|m| m.id == message.id) {
                *slot = message;
            } else if self.has_newer {
                // The chat shows an older part: new messages wait below, except our own, which
                // brings the newest part back.
                if message.from_me {
                    self.reload_open_chat();
                    self.scroll_to_bottom = 3;
                }
            } else {
                let from_me = message.from_me;
                let (id, sender) = (message.id.clone(), message.sender.clone());
                self.messages.push(message);
                self.messages.sort_by_key(|m| m.ts);
                if from_me {
                    self.scroll_to_bottom = 3;
                } else if self.focused && self.reading.at_end() {
                    let chat = self.open.clone().unwrap_or_default();
                    self.send(Command::MarkRead {
                        chat,
                        messages: vec![(id, sender)],
                    });
                }
            }
        }
        self.reload_soon();
    }

    /// Draws the interface at `zoom` (Settings > General), kept like Ctrl + wheel keeps it.
    pub fn set_zoom(&mut self, ctx: &egui::Context, zoom: f32) {
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        ctx.set_zoom_factor(self.zoom);
        self.zoom_save_due = Some(Instant::now() + Duration::from_millis(600));
    }

    /// Ctrl + wheel (or a touchpad pinch), Ctrl + plus/minus and Ctrl + 0 make the whole
    /// interface bigger or smaller; the size is kept for the next launch.
    pub fn zoom_input(&mut self, ctx: &egui::Context) {
        if !self.zoom_applied {
            // Handled here instead, so the wheel works too and the size is remembered.
            ctx.options_mut(|o| o.zoom_with_keyboard = false);
            ctx.set_zoom_factor(self.zoom);
            self.zoom_applied = true;
        }
        // A PDF in the document viewer takes Ctrl + wheel and Ctrl + plus/minus for its pages.
        let zoom = if self.documents.takes_zoom() {
            self.zoom
        } else {
            wanted_zoom(ctx, self.zoom)
        };
        if (zoom - self.zoom).abs() > f32::EPSILON {
            self.zoom = zoom;
            ctx.set_zoom_factor(zoom);
            self.zoom_save_due = Some(Instant::now() + Duration::from_millis(600));
        }
        if let Some(due) = self.zoom_save_due {
            if due <= Instant::now() {
                self.zoom_save_due = None;
                if !self.demo
                    && let Err(error) = std::fs::write(zoom_file(), format!("{:.3}", self.zoom))
                {
                    paths::debug_log(&format!("zoom: not saved: {error}"));
                }
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
        }
    }

    fn apply_call(&mut self, ctx: &egui::Context, update: CallUpdate) {
        if matches!(
            update,
            CallUpdate::Ringing { .. } | CallUpdate::Started { .. }
        ) && let Some(voice) = &self.voice
        {
            voice.player.pause();
        }
        if matches!(
            update,
            CallUpdate::Started { .. } | CallUpdate::Connected | CallUpdate::Ended { .. }
        ) {
            crate::notify::call_stopped(self);
        }
        match update {
            CallUpdate::Ringing {
                id,
                chat,
                caller,
                group,
                video,
            } => {
                if self.call.is_none() {
                    crate::notify::call_ringing(self, ctx, &chat, &caller, video);
                    let mut call = CallView::new(id, chat, group, CallPhase::Ringing);
                    call.caller = Some(caller);
                    call.video = video;
                    self.call = Some(call);
                    // Flash the taskbar; the window does not take the focus.
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Critical,
                    ));
                }
            }
            CallUpdate::Started {
                id,
                chat,
                group,
                outgoing,
                mixer,
            } => {
                let phase = if outgoing {
                    CallPhase::Calling
                } else {
                    CallPhase::Connecting
                };
                let call = self
                    .call
                    .get_or_insert_with(|| CallView::new(id.clone(), chat.clone(), group, phase));
                call.id = id;
                call.chat = chat;
                call.group = group;
                call.mixer = Some(mixer);
                if call.phase != CallPhase::Live {
                    call.phase = phase;
                }
            }
            CallUpdate::Connected => {
                if let Some(call) = self.call.as_mut()
                    && call.phase != CallPhase::Live
                {
                    call.phase = CallPhase::Live;
                    call.since = Some(Instant::now());
                }
            }
            CallUpdate::Participants(people) => {
                if let Some(call) = self.call.as_mut() {
                    call.participants = people;
                }
            }
            CallUpdate::PeerMuted { jid, muted } => {
                if let Some(call) = self.call.as_mut() {
                    if muted {
                        call.peer_muted.insert(jid);
                    } else {
                        call.peer_muted.remove(&jid);
                    }
                }
            }
            #[cfg(windows)]
            CallUpdate::Video(frames) => {
                if let Some(call) = self.call.as_mut() {
                    call.frames = Some(frames);
                }
            }
            CallUpdate::Sharing(on) => {
                if let Some(call) = self.call.as_mut() {
                    call.sharing = on;
                }
            }
            #[cfg(windows)]
            CallUpdate::Camera(frames) => {
                if let Some(call) = self.call.as_mut() {
                    call.camera = frames.is_some();
                    if frames.is_none() {
                        call.own_picture = None;
                    }
                    call.own_frames = frames;
                }
            }
            CallUpdate::Problem(text) => self.notify(text),
            CallUpdate::Ended { id, reason } => {
                let ours = self.call.as_ref().is_some_and(|call| call.id == id);
                if ours {
                    let lasted = self
                        .call
                        .as_ref()
                        .and_then(|call| call.since)
                        .map(|since| since.elapsed().as_secs());
                    self.call = None;
                    self.notify(match lasted {
                        Some(seconds) => format!("{reason} · {}", clock(seconds as u32)),
                        None => reason,
                    });
                }
            }
        }
    }

    /// Shows the call card right away while the session places the call (a video call when
    /// `video`).
    pub fn call_placed(&mut self, chat: &Chat, video: bool) {
        let mut call = CallView::new(
            String::new(),
            chat.id.clone(),
            chat.kind == ChatKind::Group,
            CallPhase::Calling,
        );
        call.video = video;
        self.call = Some(call);
    }

    /// The title of the chat with this id: the group's name or the person's.
    pub fn chat_title_for(&self, chat: &str) -> String {
        match self.chats.iter().find(|c| c.id == chat) {
            Some(found) => self.chat_title(found),
            None => self.person_name(chat),
        }
    }

    /// Plays or pauses an audio message inside its bubble, downloading it first if needed.
    pub fn toggle_audio(&mut self, ctx: &egui::Context, message: &Message) {
        if let Some(voice) = self
            .voice
            .as_ref()
            .filter(|v| v.chat == message.chat && v.id == message.id)
        {
            voice.player.toggle();
            return;
        }
        let key = (message.chat.clone(), message.id.clone());
        match self.media.get(&key) {
            Some(Media::Ready(path)) if path.exists() => {
                let path = path.clone();
                self.play_audio(ctx, key.0, key.1, &path);
            }
            Some(Media::Downloading) => self.play_when_ready = Some(key),
            _ => {
                self.play_when_ready = Some(key);
                self.download(message);
            }
        }
    }

    /// Starts an audio message's player: at the speed last picked, and a voice message someone
    /// sent us is marked played (they see it listened to, unless read receipts are off).
    fn play_audio(&mut self, ctx: &egui::Context, chat: ChatId, id: String, path: &Path) {
        let player = Voice::open(ctx, path);
        player.set_speed(self.voice_speed);
        self.mark_played(&chat, &id);
        self.play_when_ready = None;
        self.voice = Some(VoiceNote {
            chat,
            id,
            player,
            sticker: false,
        });
    }

    /// Picks how fast audio messages play, the one playing included.
    pub fn set_voice_speed(&mut self, speed: f32) {
        self.voice_speed = speed;
        if let Some(voice) = &self.voice {
            voice.player.set_speed(speed);
        }
    }

    fn mark_played(&mut self, chat: &str, id: &str) {
        let unheard = |m: &Message| {
            !m.from_me
                && matches!(m.body, Body::Audio { voice: true, .. })
                && m.status != Status::Played
        };
        let shown = self
            .messages
            .iter_mut()
            .find(|m| m.chat == chat && m.id == id);
        let sender = match shown {
            Some(message) if unheard(message) => {
                message.status = Status::Played;
                message.sender.clone()
            }
            Some(_) => return,
            // Its download finished after its chat was left.
            None => match self.db.message(chat, id) {
                Ok(Some(message)) if unheard(&message) => message.sender,
                _ => return,
            },
        };
        self.send(Command::MarkPlayed {
            chat: chat.to_owned(),
            id: id.to_owned(),
            sender,
        });
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now()));
    }

    pub fn open_chat(&mut self, ctx: &egui::Context, chat: ChatId) {
        if self.open.as_deref() == Some(chat.as_str()) {
            return;
        }
        if self.locked.contains(&chat) {
            self.notify(t!("This chat is locked on your phone: open it there"));
            return;
        }
        if let Some(previous) = self.open.take()
            && self.last_typing_sent.is_some()
        {
            self.send(Command::Typing {
                chat: previous,
                typing: false,
            });
            self.last_typing_sent = None;
        }
        for uri in self.loaded_uris.drain() {
            ctx.forget_image(&uri);
        }
        self.playback.clear();
        self.leave_audio();
        self.end_edit();
        self.edits.delete = None;
        self.open = Some(chat.clone());
        self.reply_to = None;
        self.viewer = None;
        self.expressions.close();
        self.reload_open_chat();
        self.scroll_to_bottom = 3;
        self.scroll_to_message = None;
        self.flash = None;
        self.focus_composer = true;
        if self.profile.as_ref().is_some_and(|p| p.chat != chat) {
            self.profile = None;
        }
        if self.message_search.as_ref().is_some_and(|s| s.chat != chat) {
            self.message_search = None;
        }
        self.return_to_place();
        self.subscribe_open_chat();
        self.mark_open_chat_read();
    }

    /// The chat a group's message is answered in privately: its author's. None for our own
    /// messages and outside groups.
    pub fn private_chat_of(&self, message: &Message) -> Option<ChatId> {
        if ChatKind::of(&message.chat) != ChatKind::Group
            || message.from_me
            || self.is_me(&message.sender)
        {
            return None;
        }
        // Stored before the author's number was known: their chat is their number's.
        let author = self
            .names
            .aliases
            .get(&message.sender)
            .unwrap_or(&message.sender);
        (ChatKind::of(author) == ChatKind::Direct).then(|| author.clone())
    }

    /// Opens the author's chat with a group's message quoted in the composer.
    pub fn reply_in_private(&mut self, ctx: &egui::Context, message: &Message) {
        let Some(chat) = self.private_chat_of(message) else {
            return;
        };
        crate::ui::rail::go(self, crate::app::Section::Chats);
        self.open_chat(ctx, chat.clone());
        // A locked chat does not open.
        if self.open.as_deref() == Some(chat.as_str()) {
            self.reply_to = Some(message.clone());
            self.focus_composer = true;
        }
    }

    /// Closes the open chat, as when it was deleted.
    pub fn close_chat(&mut self, ctx: &egui::Context) {
        if self.open.take().is_none() {
            return;
        }
        for uri in self.loaded_uris.drain() {
            ctx.forget_image(&uri);
        }
        self.messages.clear();
        self.playback.clear();
        self.leave_audio();
        self.reply_to = None;
        self.end_edit();
        self.edits.delete = None;
        self.viewer = None;
        self.expressions.close();
        self.profile = None;
        self.message_search = None;
        self.last_typing_sent = None;
    }

    /// Asks for the open person's online state and last seen.
    fn subscribe_open_chat(&self) {
        // Before the connection is up it would only fail; `Connected` asks again.
        if self.connection != Connection::Online {
            return;
        }
        if let Some(chat) = self.open.clone()
            && ChatKind::of(&chat) == ChatKind::Direct
        {
            self.send(Command::Subscribe(chat));
        }
    }

    pub fn reload_open_chat(&mut self) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        match self.db.messages(&chat, None, PAGE) {
            Ok(messages) => {
                self.has_older = messages.len() == PAGE;
                self.has_newer = false;
                self.messages = messages;
            }
            Err(error) => paths::debug_log(&format!("messages: {error:#}")),
        }
    }

    /// Shows a message of the open chat (a search result): loads the part of the chat around
    /// it when it is not loaded, scrolls it into view and flashes it.
    pub fn jump_to(&mut self, id: &str) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        if !self.load_around(id) {
            return;
        }
        self.reading.go_elsewhere();
        self.scroll_to_bottom = 0;
        self.scroll_to_message = Some((id.to_owned(), 6));
        self.flash = Some((chat, id.to_owned(), Instant::now()));
    }

    /// Loads the part of the open chat around a message, unless it is loaded; returns whether
    /// it is now.
    pub(crate) fn load_around(&mut self, id: &str) -> bool {
        if self.messages.iter().any(|m| m.id == id) {
            return true;
        }
        let Some(chat) = self.open.clone() else {
            return false;
        };
        match self.db.messages_around(&chat, id, PAGE / 2) {
            Ok(Some((messages, older, newer))) => {
                self.messages = messages;
                self.has_older = older;
                self.has_newer = newer;
                true
            }
            Ok(None) => false,
            Err(error) => {
                paths::debug_log(&format!("messages: {error:#}"));
                false
            }
        }
    }

    /// Loads the page after the newest loaded message, when the chat shows an older part.
    pub fn load_newer(&mut self) -> usize {
        let (Some(chat), Some(newest)) = (self.open.clone(), self.messages.last().map(|m| m.ts))
        else {
            return 0;
        };
        match self.db.messages_from(&chat, newest, PAGE) {
            Ok(newer) => {
                let fetched = newer.len();
                let fresh: Vec<Message> = newer
                    .into_iter()
                    .filter(|m| !self.messages.iter().any(|loaded| loaded.id == m.id))
                    .collect();
                // A full page of nothing new would ask again forever.
                self.has_newer = fetched == PAGE && !fresh.is_empty();
                let count = fresh.len();
                self.messages.extend(fresh);
                count
            }
            Err(error) => {
                paths::debug_log(&format!("messages: {error:#}"));
                self.has_newer = false;
                0
            }
        }
    }

    /// Loads the page before the oldest loaded message; returns how many arrived.
    pub fn load_older(&mut self) -> usize {
        let (Some(chat), Some(oldest)) = (self.open.clone(), self.messages.first().map(|m| m.ts))
        else {
            return 0;
        };
        match self.db.messages(&chat, Some(oldest), PAGE) {
            Ok(mut older) => {
                older.retain(|m| !self.messages.iter().any(|loaded| loaded.id == m.id));
                self.has_older = older.len() >= PAGE / 2;
                let count = older.len();
                older.append(&mut self.messages);
                self.messages = older;
                count
            }
            Err(_) => {
                self.has_older = false;
                0
            }
        }
    }

    /// Sends read receipts for the open chat's unread messages when the window has focus and
    /// they are in view: scrolled up, they wait until the end is reached.
    pub fn mark_open_chat_read(&mut self) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        if !self.focused || !self.reading.at_end() {
            return;
        }
        let unread = self
            .chats
            .iter()
            .find(|c| c.id == chat)
            .map(|c| c.unread)
            .unwrap_or(0) as usize;
        if unread == 0 {
            return;
        }
        let messages: Vec<(String, String)> = self
            .messages
            .iter()
            .rev()
            .filter(|m| !m.from_me)
            .take(unread.min(PAGE))
            .map(|m| (m.id.clone(), m.sender.clone()))
            .collect();
        self.send(Command::MarkRead {
            chat: chat.clone(),
            messages,
        });
        if let Some(row) = self.chats.iter_mut().find(|c| c.id == chat) {
            row.unread = 0;
        }
    }

    /// The name to show for a person: saved name, then the name they gave themselves, then the number.
    /// Whether `jid` is us, by number or by LID.
    pub fn is_me(&self, jid: &str) -> bool {
        let pn = self
            .names
            .aliases
            .get(jid)
            .map(String::as_str)
            .unwrap_or(jid);
        [jid, pn]
            .iter()
            .any(|j| self.me.as_deref() == Some(*j) || self.my_lid.as_deref() == Some(*j))
    }

    /// Whether a search is for the person using the app, so their own chat ("Message yourself")
    /// is offered: their name, their number, or "me", "you" or "Message yourself" in the
    /// interface's language or in English. Words match from their start, accents ignored.
    pub fn search_means_me(&self, query: &str) -> bool {
        let query = crate::search::fold(query.trim());
        let Some(me) = self.me.as_deref() else {
            return false;
        };
        if query.is_empty() {
            return false;
        }
        // The words, from two letters: one alone ("t", "e") would bring the chat up all the time.
        let words = [
            t!("Me"),
            t!("You"),
            t!("Message yourself"),
            "me",
            "you",
            "myself",
        ];
        let names = std::iter::once(self.my_name.as_str())
            .chain(words.into_iter().filter(|_| query.chars().count() > 1));
        let by_name = names.into_iter().any(|name| {
            let name = crate::search::fold(name);
            if query.contains(' ') {
                name.contains(&query)
            } else {
                name.split(|c: char| !c.is_alphanumeric())
                    .any(|word| word.starts_with(&query))
            }
        });
        // A number typed as people write it: "+54 9 387...", at least three digits.
        let digits: String = query.chars().filter(char::is_ascii_digit).collect();
        let only_digits = query
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '+' | '-' | '(' | ')'));
        let number = me.split(['@', ':']).next().unwrap_or_default();
        by_name || (only_digits && digits.len() >= 3 && number.contains(&digits))
    }

    /// A kept notice or preview in the interface's language, with people's names in it ("you"
    /// where it names us).
    pub fn kept_text(&self, kept: &str) -> String {
        let text = crate::i18n::shown_for(kept, &|jid| self.is_me(jid));
        crate::model::resolve_people(&text, |jid| self.person_name(jid))
    }

    pub fn person_name(&self, jid: &str) -> String {
        if self.is_me(jid) {
            return t!("You").to_owned();
        }
        self.known_name(jid).unwrap_or_else(|| {
            phone_label(
                self.names
                    .aliases
                    .get(jid)
                    .map(String::as_str)
                    .unwrap_or(jid),
            )
        })
    }

    /// The saved contact name, the chat's name or `~` and the profile name, when one is known.
    pub(crate) fn known_name(&self, jid: &str) -> Option<String> {
        let pn = self
            .names
            .aliases
            .get(jid)
            .map(String::as_str)
            .unwrap_or(jid);
        if let Some(name) = self
            .names
            .saved
            .get(pn)
            .or_else(|| self.names.saved.get(jid))
        {
            return Some(name.clone());
        }
        if let Some(name) = self
            .chats
            .iter()
            .find(|c| c.id == pn)
            .and_then(|c| c.name.clone())
        {
            return Some(name);
        }
        self.names
            .pushed
            .get(pn)
            .or_else(|| self.names.pushed.get(jid))
            .map(|name| format!("~{name}"))
    }

    /// The `@number` mentions in `text` that name a known person, with the name to show (`@Name`,
    /// or `@~Name` for an unverified profile name) and who they are. `mentioned` are the JIDs the
    /// message says it mentions; other numbers are looked up as phone numbers and LIDs.
    fn mentions_in(
        &self,
        text: &str,
        mentioned: &[String],
    ) -> Vec<(std::ops::Range<usize>, String, String)> {
        mention_tokens(text)
            .into_iter()
            .filter_map(|(range, user)| {
                let candidates = mentioned
                    .iter()
                    .filter(|jid| jid_user(jid) == user)
                    .cloned()
                    .chain([format!("{user}@s.whatsapp.net"), format!("{user}@lid")]);
                let (name, jid) = candidates.into_iter().find_map(|jid| {
                    let name = if !self.is_me(&jid) {
                        self.known_name(&jid)?
                    } else if self.my_name.is_empty() {
                        t!("You").to_owned()
                    } else {
                        self.my_name.clone()
                    };
                    Some((name, jid))
                })?;
                Some((range, format!("@{name}"), jid))
            })
            .collect()
    }

    /// For text drawn as plain text (previews, quotes): mentions replaced by names.
    pub fn with_mentions(&self, text: &str, mentioned: &[String]) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for (range, name, _) in self.mentions_in(text, mentioned) {
            out.push_str(&text[last..range.start]);
            out.push_str(&name);
            last = range.end;
        }
        out.push_str(&text[last..]);
        out
    }

    /// For text that goes through [`crate::markup::layout`]: each mention becomes a placeholder
    /// the layout swaps for its name only after formatting and links were read, so a name (which
    /// its owner chooses) is never parsed as markup or as a link. Returns the text, the names and
    /// whose they are.
    pub fn mention_marks(
        &self,
        text: &str,
        mentioned: &[String],
    ) -> (String, Vec<String>, Vec<String>) {
        let mut out = String::with_capacity(text.len());
        let mut names = Vec::new();
        let mut people = Vec::new();
        let mut last = 0;
        for (range, name, jid) in self.mentions_in(text, mentioned) {
            out.push_str(&text[last..range.start]);
            out.push_str(&crate::markup::placeholder(names.len()));
            names.push(name);
            people.push(jid);
            last = range.end;
        }
        out.push_str(&text[last..]);
        (out, names, people)
    }

    pub fn chat_title(&self, chat: &Chat) -> String {
        match chat.kind {
            ChatKind::Group => chat.name.clone().unwrap_or_else(|| t!("Group").to_owned()),
            ChatKind::Channel => chat
                .name
                .clone()
                .or_else(|| self.channels.get(&chat.id).map(|c| c.name.clone()))
                .unwrap_or_else(|| t!("Channel").to_owned()),
            ChatKind::Broadcast => chat
                .name
                .clone()
                .unwrap_or_else(|| t!("Broadcast list").to_owned()),
            ChatKind::Direct => {
                if self.is_me(&chat.id) {
                    return t!(
                        "{name} (You)",
                        name = if self.my_name.is_empty() {
                            t!("Me")
                        } else {
                            self.my_name.as_str()
                        }
                    );
                }
                if let Some(name) = self.names.saved.get(&chat.id) {
                    return name.clone();
                }
                if let Some(name) = &chat.name {
                    return name.clone();
                }
                match self.names.pushed.get(&chat.id) {
                    Some(name) => format!("~{name}"),
                    None => phone_label(&chat.id),
                }
            }
        }
    }

    /// Asks for a profile picture the first time one is drawn.
    pub fn avatar(&mut self, jid: &str) -> Option<Arc<[u8]>> {
        match self.avatars.get(jid) {
            Some(bytes) => bytes.clone(),
            None => {
                self.avatars.insert(jid.to_owned(), None);
                self.send(Command::Avatar(jid.to_owned()));
                None
            }
        }
    }

    /// The open chat's draft changed: tell the other side we are typing, at most every 8 s.
    pub fn typed(&mut self) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        let empty = self.drafts.get(&chat).is_none_or(|d| d.trim().is_empty());
        if empty {
            if self.last_typing_sent.take().is_some() {
                self.send(Command::Typing {
                    chat,
                    typing: false,
                });
            }
        } else if self
            .last_typing_sent
            .is_none_or(|t| t.elapsed() > Duration::from_secs(8))
        {
            self.last_typing_sent = Some(Instant::now());
            self.send(Command::Typing { chat, typing: true });
        }
    }

    pub fn send_draft(&mut self) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        let files = self.pending.remove(&chat).unwrap_or_default();
        let text = self.drafts.remove(&chat).unwrap_or_default();
        let text = text.trim().to_owned();
        if text.is_empty() && files.is_empty() {
            return;
        }
        let (text, mentions) = self.take_mentions(&chat, &text);
        let quote = self.reply_to.take().map(Quoted::from);
        self.last_typing_sent = None;
        if self.has_newer {
            // Back to the newest part, where this message goes.
            self.reload_open_chat();
        }
        self.scroll_to_bottom = 3;
        if files.is_empty() {
            self.send(Command::SendText {
                chat,
                text,
                quote,
                mentions,
            });
            return;
        }
        // The text becomes the first file's caption, and the reply quotes that file.
        for (index, path) in files.into_iter().enumerate() {
            let first = index == 0;
            let document = self.attach_menu.documents.remove(&path);
            let view_once = self.attach_menu.view_once.remove(&path)
                && !document
                && crate::ui::attach::can_go_view_once(&path);
            self.send(Command::SendFile {
                chat: chat.clone(),
                path,
                caption: if first { text.clone() } else { String::new() },
                quote: if first { quote.clone() } else { None },
                mentions: if first { mentions.clone() } else { Vec::new() },
                document,
                view_once,
            });
        }
    }

    /// Adds files to the open chat's pending attachments: they wait above the composer, with
    /// the draft as caption, until the person sends them.
    pub fn attach(&mut self, paths: Vec<PathBuf>) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        let pending = self.pending.entry(chat).or_default();
        for path in paths {
            if pending.len() >= MAX_ATTACHMENTS {
                break;
            }
            if path.is_file() && !pending.contains(&path) {
                pending.push(path);
            }
        }
        self.focus_composer = true;
    }

    pub fn unattach(&mut self, chat: &str, index: usize) {
        if let Some(pending) = self.pending.get_mut(chat) {
            if index < pending.len() {
                pending.remove(index);
            }
            if pending.is_empty() {
                self.pending.remove(chat);
            }
        }
    }

    pub fn download(&mut self, message: &Message) {
        let key = (message.chat.clone(), message.id.clone());
        match self.media.get(&key) {
            Some(Media::Downloading) => {}
            Some(Media::Ready(path)) if path.exists() => {
                if !plays_inside(&message.body) {
                    open_file(path);
                }
            }
            _ => {
                // A photo or sticker the background downloads (or an earlier run) left on disk
                // shows at once.
                if !self.demo
                    && matches!(message.body, Body::Image { .. } | Body::Sticker { .. })
                    && let Some(path) = crate::session::best_file(&self.db, message)
                {
                    self.media.insert(key, Media::Ready(path));
                    return;
                }
                self.media.insert(key, Media::Downloading);
                self.send(Command::Download {
                    chat: message.chat.clone(),
                    id: message.id.clone(),
                });
            }
        }
    }

    /// Downloads a message's media that is on screen without being asked for (a GIF panel
    /// tile): a failure leaves the thumbnail and shows no notice.
    pub fn download_quietly(&mut self, chat: &str, id: &str) {
        let key = (chat.to_owned(), id.to_owned());
        if self.media.contains_key(&key) {
            return;
        }
        self.media.insert(key.clone(), Media::Downloading);
        self.quiet_downloads.insert(key);
        self.send(Command::Download {
            chat: chat.to_owned(),
            id: id.to_owned(),
        });
    }

    /// Runs every tick, also while the window is hidden: the notification-area icon, other
    /// launches and the close button, which hides the window instead of quitting.
    pub fn background(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand;
        while let Some(signal) = self.signals.as_ref().and_then(|s| s.try_recv().ok()) {
            match signal {
                crate::instance::Signal::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    if !self.no_focus {
                        ctx.send_viewport_cmd(ViewportCommand::Focus);
                    }
                    self.badge_due = Some(Instant::now() + Duration::from_millis(600));
                    self.window_shown(ctx);
                }
                crate::instance::Signal::Quit => self.quit(ctx),
            }
        }
        if self.tray.is_some()
            && !self.quitting
            && crate::settings::with(|s| s.close_to_tray)
            && ctx.input(|i| i.viewport().close_requested())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.hide_to_tray();
            paths::debug_log("window: hidden in the notification area");
        }
        // Unread messages, as the phone's app icon counts them: not in muted or archived chats.
        let now = paths::now_secs();
        let unread: u32 = self
            .chats
            .iter()
            .filter(|c| !c.archived && !c.is_muted(now) && !crate::channels::is_channel(&c.id))
            .map(|c| c.unread)
            .sum();
        if let Some(tray) = &mut self.tray {
            tray.set_unread(unread);
        }
        if let Some(due) = self.badge_due {
            if Instant::now() >= due {
                self.badge_due = None;
                if let Some(badge) = &mut self.badge {
                    badge.forget();
                }
            } else {
                ctx.request_repaint_after(due - Instant::now());
            }
        }
        if self.badge_due.is_none()
            && let Some(badge) = &mut self.badge
        {
            badge.set(unread);
        }
    }

    /// The window went to the notification area. This frame still draws everything (Windows
    /// fades the window out with it); a moment later [`App::let_go_hidden`] frees what only
    /// drawing needs.
    fn hide_to_tray(&mut self) {
        self.hidden = true;
        self.memory_log.hidden();
    }

    /// The hidden window lets go of what only drawing needs: the pictures and their textures,
    /// the silent GIF and sticker loops and the Media section's lists. One pass runs without
    /// drawing anything, so the graphics card's copies go too and the font atlas starts over,
    /// small. All of it comes back from the messages' bytes, the files and the store when the
    /// window shows.
    pub fn let_go_hidden(&mut self, ctx: &egui::Context) {
        self.released = true;
        ctx.forget_all_images();
        self.loaded_uris.clear();
        self.playback.let_go_loops();
        // A picture open in the viewer may be one of the gallery's: the lists stay then.
        if self.viewer.is_none()
            && let Some(gallery) = self.gallery.as_mut()
        {
            gallery.let_go();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        ctx.request_repaint();
    }

    /// The window came back from the notification area.
    pub fn window_shown(&mut self, ctx: &egui::Context) {
        self.released = false;
        if std::mem::take(&mut self.hidden) {
            crate::memory::MemoryLog::shown(self, ctx);
        }
    }

    /// Closes the window for real, and with it the app.
    pub fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        crate::instance::mark_quitting();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
    }

    pub fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else {
            return;
        };
        if self.started.elapsed() < Duration::from_secs(3) {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.screenshot = None;
        let ctx_for_close = ctx.clone();
        let callback = egui::ScreenshotCallback::new(move |image| {
            let [w, h] = image.resolution();
            let bytes: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
            if let Some(buffer) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                let _ = buffer.save(&path);
            }
            ctx_for_close.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx_for_close.request_repaint();
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
        ctx.request_repaint();
    }
}

/// Media and documents shown inside the window once downloaded (documents in the document
/// viewer), instead of opening in another program.
pub fn plays_inside(body: &Body) -> bool {
    matches!(
        body,
        Body::Image { .. }
            | Body::Sticker { .. }
            | Body::Video { .. }
            | Body::Audio { .. }
            | Body::Document { .. }
    )
}

/// Fills in, on a thread and a connection of its own, the search text of messages an older
/// version stored without it. A quick count first: once done, later launches skip the walk.
fn fill_in_search(db: Arc<Db>) {
    let spawned = std::thread::Builder::new()
        .name("search-index".into())
        .spawn(move || {
            let side = match db.another() {
                Ok(Some(side)) => side,
                Ok(None) => return,
                Err(error) => {
                    paths::debug_log(&format!("search: no connection: {error:#}"));
                    return;
                }
            };
            drop(db);
            match side.search_is_complete() {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    paths::debug_log(&format!("search: {error:#}"));
                    return;
                }
            }
            let started = Instant::now();
            match side.index_search(None) {
                Ok(count) => paths::debug_log(&format!(
                    "search: filled in {count} messages in {:?}",
                    started.elapsed()
                )),
                Err(error) => paths::debug_log(&format!("search: filling in failed: {error:#}")),
            }
        });
    if let Err(error) = spawned {
        paths::debug_log(&format!("search: no thread: {error}"));
    }
}

pub fn avatar_uri(jid: &str) -> String {
    format!("bytes://avatar/{jid}.jpg")
}

/// Kinds a click may open straight away: documents and media whose usual programs do not run
/// code. Anything else (programs, scripts, shortcuts, macro documents) is only shown in its folder.
const SAFE_TO_OPEN: &[&str] = &[
    "pdf", "txt", "jpg", "jpeg", "png", "gif", "webp", "bmp", "mp4", "mov", "webm", "mkv", "ogg",
    "opus", "mp3", "m4a", "aac", "wav", "docx", "xlsx", "pptx", "odt", "ods", "odp",
];

/// Opens a downloaded file with its usual program when its kind is harmless; otherwise selects it
/// in the file manager and leaves the decision to the person.
pub fn open_file(path: &std::path::Path) {
    if !opens_directly(path) {
        reveal_file(path);
        return;
    }
    // Files kept by versions that did not quarantine downloads yet get the mark before
    // Gatekeeper sees them (one already marked keeps its own).
    #[cfg(target_os = "macos")]
    crate::session::mark_from_internet(path);
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let program = "xdg-open";
    let mut command = std::process::Command::new(program);
    command.arg(path);
    spawn_detached(command);
}

pub fn safe_to_open(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| SAFE_TO_OPEN.contains(&e.to_ascii_lowercase().as_str()))
}

/// Whether a click hands the file to its usual program. On Linux the kind must also show in the
/// file's first bytes: `xdg-open` picks the program from the content as well as the name, so a
/// script or a desktop entry named `.txt` or `.pdf` could otherwise reach a program that runs it.
fn opens_directly(path: &std::path::Path) -> bool {
    if !safe_to_open(path) {
        return false;
    }
    if !cfg!(all(unix, not(target_os = "macos"))) {
        return true;
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let mut head = Vec::with_capacity(SNIFFED);
    let read = std::fs::File::open(path).and_then(|file| {
        use std::io::Read as _;
        file.take(SNIFFED as u64).read_to_end(&mut head)
    });
    read.is_ok() && content_matches(&extension, &head)
}

/// How much of a file is read to tell its kind.
const SNIFFED: usize = 4096;

/// Whether `head`, a file's first bytes (up to [`SNIFFED`]), looks like the kind its
/// `extension` (lowercase, one of [`SAFE_TO_OPEN`]) names.
fn content_matches(extension: &str, head: &[u8]) -> bool {
    let at = |offset: usize, magic: &[u8]| head.get(offset..offset + magic.len()) == Some(magic);
    // ISO media (MP4, MOV, M4A) starts with a box whose type is one of these.
    let iso_media = || {
        [b"ftyp", b"moov", b"mdat", b"wide", b"free", b"skip"]
            .iter()
            .any(|kind| at(4, *kind))
    };
    // MPEG audio frames start with eleven set bits.
    let mpeg_frame = || head.len() >= 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0;
    match extension {
        "pdf" => at(0, b"%PDF-"),
        "txt" => plain_text(head),
        "jpg" | "jpeg" => at(0, &[0xFF, 0xD8, 0xFF]),
        "png" => at(0, b"\x89PNG\r\n\x1a\n"),
        "gif" => at(0, b"GIF87a") || at(0, b"GIF89a"),
        "webp" => at(0, b"RIFF") && at(8, b"WEBP"),
        "bmp" => at(0, b"BM"),
        "mp4" | "mov" | "m4a" => iso_media(),
        "webm" | "mkv" => at(0, &[0x1A, 0x45, 0xDF, 0xA3]),
        "ogg" | "opus" => at(0, b"OggS"),
        "mp3" => at(0, b"ID3") || mpeg_frame(),
        "aac" => at(0, b"ID3") || at(0, b"ADIF") || mpeg_frame(),
        "wav" => at(0, b"RIFF") && at(8, b"WAVE"),
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => at(0, b"PK\x03\x04"),
        _ => false,
    }
}

/// Text a text editor would show as such: UTF-8 (the last character may be cut by the read),
/// no NUL bytes, and not a script (`#!`) or a desktop entry, which desktops may offer to run,
/// nor markup (`<`: HTML, SVG, XML), which would go to a browser instead.
fn plain_text(head: &[u8]) -> bool {
    let utf8 = match std::str::from_utf8(head) {
        Ok(_) => true,
        Err(error) => error.error_len().is_none(),
    };
    let head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    utf8 && !head.contains(&0)
        && !head.starts_with(b"#!")
        && !head.trim_ascii_start().starts_with(b"<")
        && !head
            .windows(b"[Desktop Entry]".len())
            .any(|w| w == b"[Desktop Entry]")
}

/// Opens the file's folder in the file manager, with the file selected where the system can.
pub fn reveal_file(path: &std::path::Path) {
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        let mut command = std::process::Command::new("explorer");
        // Explorer wants `/select,"path"` as one argument; Windows paths cannot contain quotes.
        command.raw_arg(format!("/select,\"{}\"", path.display()));
        command
    };
    #[cfg(target_os = "macos")]
    let command = {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(path);
        command
    };
    // The folder itself: file managers differ in how they would be asked to select a file.
    #[cfg(all(unix, not(target_os = "macos")))]
    let command = {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path.parent().unwrap_or(path));
        command
    };
    spawn_detached(command);
}

/// Starts a helper program (the file manager, the system's opener) without waiting for it. On
/// Linux and macOS a thread waits for it instead, so it leaves no zombie process behind.
pub fn spawn_detached(mut command: std::process::Command) {
    match command.spawn() {
        #[cfg(unix)]
        Ok(mut child) => {
            let _ = std::thread::Builder::new()
                .name("opener".into())
                .spawn(move || child.wait());
        }
        #[cfg(not(unix))]
        Ok(_) => {}
        Err(error) => paths::debug_log(&format!("could not start a helper program: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::app::{ZOOM_MAX, ZOOM_MIN, wanted_zoom};

    /// The zoom one frame with `events` (Ctrl held) asks for, from `zoom`.
    fn after(zoom: f32, events: Vec<egui::Event>) -> f32 {
        let ctx = egui::Context::default();
        // Ctrl goes down first, as it does on a real keyboard.
        let mut all = vec![egui::Event::ModifiersChanged(egui::Modifiers::COMMAND)];
        all.extend(events);
        let input = egui::RawInput {
            events: all,
            ..Default::default()
        };
        let mut wanted = zoom;
        let mut output = ctx.run_ui(input, |ui| wanted = wanted_zoom(ui.ctx(), zoom));
        // No renderer here to hand the font textures to.
        output.textures_delta.clear();
        wanted
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }
    }

    #[test]
    fn ctrl_plus_minus_and_zero_zoom() {
        assert!((after(1.0, vec![key(egui::Key::Plus)]) - 1.1).abs() < 1e-4);
        assert!((after(1.0, vec![key(egui::Key::Equals)]) - 1.1).abs() < 1e-4);
        assert!((after(1.0, vec![key(egui::Key::Minus)]) - 0.9).abs() < 1e-4);
        assert!((after(1.7, vec![key(egui::Key::Num0)]) - 1.0).abs() < 1e-4);
        // Never past the limits.
        assert!((after(2.0, vec![key(egui::Key::Plus)]) - ZOOM_MAX).abs() < 1e-4);
        assert!((after(0.5, vec![key(egui::Key::Minus)]) - ZOOM_MIN).abs() < 1e-4);
        // No keys, no change.
        assert!((after(1.3, Vec::new()) - 1.3).abs() < 1e-4);
    }

    #[test]
    fn ctrl_wheel_zooms() {
        let wheel = |y: f32| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::COMMAND,
        };
        assert!(after(1.0, vec![wheel(1.0)]) > 1.0);
        assert!(after(1.0, vec![wheel(-1.0)]) < 1.0);
    }

    #[test]
    fn only_harmless_kinds_open_directly() {
        assert!(super::safe_to_open(Path::new("media/ABC/Report.PDF")));
        assert!(super::safe_to_open(Path::new("media/ABC.ogg")));
        for name in [
            "setup.exe",
            "a.pdf.exe",
            "run.bat",
            "x.lnk",
            "m.docm",
            "s.js",
            "noext",
        ] {
            assert!(!super::safe_to_open(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn files_open_only_when_their_content_matches_their_name() {
        use crate::app::content_matches;

        let mp4 = b"\0\0\0\x20ftypisom\0\0\x02\0";
        let wav = b"RIFF\x24\0\0\0WAVEfmt ";
        for (extension, head) in [
            ("pdf", &b"%PDF-1.7\n"[..]),
            ("txt", "Hola, ¿qué tal?\n".as_bytes()),
            ("txt", b""),
            ("jpg", b"\xFF\xD8\xFF\xE0\0\x10JFIF"),
            ("png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
            ("gif", b"GIF89a\x01\0\x01\0"),
            ("webp", b"RIFF\x24\0\0\0WEBPVP8 "),
            ("mp4", mp4),
            ("m4a", mp4),
            ("mkv", b"\x1A\x45\xDF\xA3\x9F"),
            ("ogg", b"OggS\0\x02"),
            ("mp3", b"ID3\x04\0"),
            ("mp3", b"\xFF\xFB\x90\x64"),
            ("wav", wav),
            ("docx", b"PK\x03\x04\x14\0"),
        ] {
            assert!(content_matches(extension, head), "{extension}");
        }
        for (extension, head) in [
            // A shell script or a desktop entry in disguise.
            ("txt", &b"#!/bin/sh\nrm -rf ~\n"[..]),
            ("pdf", b"#!/bin/sh\n"),
            ("txt", b"\xEF\xBB\xBF#!/usr/bin/env python3\n"),
            ("txt", b"[Desktop Entry]\nType=Application\nExec=sh -c x\n"),
            ("pdf", b"[Desktop Entry]\nExec=x\n"),
            // A web page named as text would open in the browser.
            ("txt", b"\n  <html><script>alert(1)</script>"),
            // An ELF program under harmless names.
            ("txt", b"\x7FELF\x02\x01\x01\0"),
            ("png", b"\x7FELF\x02\x01\x01\0"),
            ("mp4", b"\x7FELF\x02\x01\x01\0"),
            // Another harmless kind than the name says is still not what was asked for.
            ("jpg", b"\x89PNG\r\n\x1a\n"),
            ("wav", b"RIFF\x24\0\0\0WEBPVP8 "),
            ("pdf", b""),
            ("exe", b"MZ\x90\0"),
        ] {
            assert!(!content_matches(extension, head), "{extension}: {head:?}");
        }
        // A UTF-8 character cut by the read is still text.
        assert!(content_matches("txt", &"añ".as_bytes()[..2]));
    }
}
