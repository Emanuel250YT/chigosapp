//! The WhatsApp session: runs the protocol client on the background runtime, stores what arrives
//! and tells the interface what changed. The interface talks back with [`Command`]s.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use whatsapp_rust::media::{self, DocumentOptions, ImageOptions, VideoOptions};
use whatsapp_rust::pair_code::PairCodeOptions;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::store::DevicePropsOverride;
use whatsapp_rust::wacore::types::events::UnavailableType;
use whatsapp_rust::wacore::types::presence::{ChatActivity, PresenceStatus, ReceiptType};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{AppStateError, AppStateResyncMode, WAPatchName};
use whatsapp_rust::{
    ProfilePictureLookup, ProfilePictureRequest, ProfilePictureTarget, ProfilePictureType,
};

use crate::convert::{self, Parsed};
use crate::db::{ChatFlag, ChatMeta, Db, Stored};
use crate::i18n::{Said, on_screen};
use crate::model::{ChatId, ChatKind, Message, MyProfile, ProfileInfo, Quoted, Status, bare_jid};
use crate::paths;
use crate::share::{Card, Place};

mod autodownload;
mod business;
mod calls;
mod channels;
mod chat_actions;
mod groups_create;
mod lists;
mod message_actions;
mod pins;
mod reupload;
mod roster;
pub mod settings;
mod status;
mod status_actions;
mod stickers;
mod voice;
pub use chat_actions::{ChatAction, EIGHT_HOURS, ONE_WEEK};
pub use groups_create::{
    CommunitySpec, ContactSpec, Found, GroupSpec, GroupsCommand, GroupsEvent, Joined, Subgroup,
    looks_like_number, phone_digits,
};
pub use message_actions::{FORWARD_TO_AT_MOST, MessageCommand};
pub use status::{StatusCommand, StatusEvent};
pub use stickers::delete_files as delete_sticker_files;
pub use voice::{Samples, VoiceCommand};

#[derive(Debug)]
pub enum Command {
    SendText {
        chat: ChatId,
        text: String,
        quote: Option<Quoted>,
        /// The people the text mentions, each written in it as `@` and their number.
        mentions: Vec<String>,
    },
    /// Mutes a whole community (Unix seconds; -1: always) or unmutes it (0), the groups joined
    /// later too. Its groups' own mutes, which the phone knows, go apart.
    MuteCommunity {
        community: ChatId,
        until: i64,
    },
    /// A group's members, to mention them: answered with [`Event::Members`].
    Members(ChatId),
    /// A group's members and its admins: answered with [`Event::Roster`].
    Roster(ChatId),
    /// Removes someone from a group we admin: answered with [`Event::MemberRemoved`].
    RemoveMember {
        chat: ChatId,
        person: String,
    },
    SendFile {
        chat: ChatId,
        path: PathBuf,
        caption: String,
        /// The message this file answers.
        quote: Option<Quoted>,
        /// The people the caption mentions, as in [`Command::SendText`].
        mentions: Vec<String>,
        /// Sent as a document even when it is a picture or a video, so it arrives untouched.
        document: bool,
        /// A photo or video the other side can open once (see `crate::view_once`).
        view_once: bool,
    },
    /// A GIF, sent as WhatsApp sends them: a silent MP4 uploaded fresh, playing as a GIF.
    /// Answered with [`Event::GifSent`].
    SendGif {
        chat: ChatId,
        source: GifSource,
        caption: String,
        quote: Option<Quoted>,
        /// Echoed in [`Event::GifSent`], so the GIF panel knows which send ended.
        token: u64,
    },
    /// One contact card, or several in one message.
    SendContacts {
        chat: ChatId,
        cards: Vec<Card>,
        quote: Option<Quoted>,
    },
    SendLocation {
        chat: ChatId,
        place: Place,
        quote: Option<Quoted>,
    },
    React {
        chat: ChatId,
        target: String,
        emoji: String,
    },
    /// Read receipts for these messages (id, sender) and a zero unread count.
    MarkRead {
        chat: ChatId,
        messages: Vec<(String, String)>,
    },
    /// A voice message someone sent us was played here: the played receipt goes to them (or
    /// only to our own devices when read receipts are off), and it shows as played.
    MarkPlayed {
        chat: ChatId,
        id: String,
        sender: String,
    },
    /// Something from the chat list's menu: pin, archive, mute, clear, delete, exit.
    ChatAction {
        chat: ChatId,
        action: ChatAction,
    },
    Typing {
        chat: ChatId,
        typing: bool,
    },
    Avatar(String),
    Download {
        chat: ChatId,
        id: String,
    },
    Subscribe(String),
    Available(bool),
    PairPhone(String),
    Logout,
    Call(crate::call::CallCommand),
    /// A person's About and big picture, or a group's description and members.
    Profile(ChatId),
    /// Our own name, About and big picture, for the profile settings.
    MyProfile,
    /// Sends a sticker of the store (by its file hash). Its file is uploaded again, never
    /// forwarded by an old media reference.
    SendSticker {
        chat: ChatId,
        hash: String,
        quote: Option<Quoted>,
    },
    /// Adds a sticker to the favorites or takes it out, here and on the phone.
    FavoriteSticker {
        hash: String,
        favorite: bool,
    },
    /// Downloads a sticker of the store that is not on this computer yet.
    FetchSticker(String),
    /// Deletes a sticker made here.
    DeleteSticker(String),
    /// Downloads the sound of a sound sticker in a chat.
    StickerSound {
        chat: ChatId,
        id: String,
    },
    /// Changes our own profile.
    EditProfile(ProfileEdit),
    /// Statuses: a download, or one seen.
    Status(StatusCommand),
    /// Creates, changes or deletes a chat list, or changes the favorites, here and on the phone.
    Lists(crate::lists::ListCommand),
    /// Pins a message for everyone for this long, or with `None` unpins it.
    Pin {
        chat: ChatId,
        target: String,
        pin: Option<crate::pins::PinFor>,
    },
    /// Voice messages: sending a recording, and "recording audio…" meanwhile.
    Voice(VoiceCommand),
    /// The Calls section: call links, numbers and usernames, scheduled calls.
    Calls(crate::calls::CallsCommand),
    /// The business tools: profile, catalog, orders, quick replies.
    Business(crate::business::BusinessCommand),
    /// Channels: reading them when the section opens, and what the person does to one.
    Channels(crate::channels::ChannelCommand),
    /// New chats, groups, communities and contacts (`groups_create`).
    Groups(GroupsCommand),
    /// Settings: privacy, blocked contacts, the default timer, link previews, mark unread.
    Settings(settings::SettingsCommand),
    /// Starring, deleting for me and forwarding stored messages.
    Messages(MessageCommand),
    /// The window is closing: flush the session and stop.
    Shutdown,
}

impl Command {
    fn is_background(&self) -> bool {
        matches!(
            self,
            Command::Typing { .. }
                | Command::Avatar(_)
                | Command::Subscribe(_)
                | Command::Available(_)
                | Command::MarkRead { .. }
                | Command::MarkPlayed { .. }
                | Command::Profile(_)
                | Command::MyProfile
                | Command::FetchSticker(_)
                | Command::Status(_)
        ) || matches!(self, Command::Voice(voice) if voice.is_background())
            || matches!(self, Command::Business(business) if business.is_background())
            || matches!(
                self,
                Command::Channels(
                    crate::channels::ChannelCommand::Refresh
                        | crate::channels::ChannelCommand::Open(_)
                        | crate::channels::ChannelCommand::Live(_)
                )
            )
    }
}

/// Where a GIF to send comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum GifSource {
    /// A GIF seen in a chat: its file (downloaded first when needed) is uploaded again, never
    /// forwarded by the old message's media reference.
    Seen { chat: ChatId, id: String },
    /// A `.gif` file (converted to an MP4 here) or an H.264 `.mp4`.
    File(PathBuf),
}

/// A change to our own profile.
#[derive(Debug)]
pub enum ProfileEdit {
    Name(String),
    About(String),
    /// A picture file: cropped to its centre square and sent as a 640 px JPEG.
    Picture(PathBuf),
    RemovePicture,
}

impl ProfileEdit {
    /// What changed, kept in English: the window compares it and shows its own sentence for
    /// each one (`App::profile_edited`).
    pub fn label(&self) -> &'static str {
        match self {
            ProfileEdit::Name(_) => "Name",
            ProfileEdit::About(_) => "About",
            ProfileEdit::Picture(_) | ProfileEdit::RemovePicture => "Profile photo",
        }
    }
}

#[derive(Debug)]
pub enum Event {
    Qr(String),
    PairCode(String),
    PairFailed(String),
    /// The phone accepted the link; chats arrive next.
    Paired,
    Connected {
        me: String,
        /// Our own LID: quotes and reactions often name us by it.
        lid: String,
        name: String,
    },
    Disconnected(String),
    /// The phone unlinked this device; everything stored was forgotten.
    LoggedOut,
    /// History sync stored a chunk: chats and names changed, read them again.
    Reload {
        progress: Option<u32>,
    },
    /// A message to add or replace in its chat.
    Message(Box<Message>),
    /// Read receipts, reactions, edits or a deletion changed this message.
    Changed {
        chat: ChatId,
        id: String,
    },
    ChatChanged,
    /// Who is in a group, as chats are named, asked for with [`Command::Members`].
    Members {
        chat: ChatId,
        members: Vec<String>,
    },
    /// Who is in a group and who admins it (nobody for a group people are not removed from
    /// here), asked for with [`Command::Roster`] or [`Command::Profile`].
    Roster {
        chat: ChatId,
        members: Vec<crate::model::Member>,
    },
    /// Someone was removed from a group with [`Command::RemoveMember`].
    MemberRemoved {
        chat: ChatId,
        person: String,
    },
    /// A chat's messages were cleared, or the chat deleted, here or on another device.
    ChatRemoved(ChatId),
    Typing {
        chat: ChatId,
        who: String,
        activity: Activity,
    },
    Presence {
        jid: String,
        online: bool,
        last_seen: Option<i64>,
    },
    Avatar {
        jid: String,
        bytes: Option<Vec<u8>>,
    },
    Media {
        chat: ChatId,
        id: String,
        result: Result<PathBuf, String>,
    },
    Notice(String),
    Call(crate::call::CallUpdate),
    Profile(Box<ProfileInfo>),
    /// Answer to [`Command::MyProfile`].
    MyProfile(Box<MyProfile>),
    /// A [`Command::EditProfile`] ended: what changed, or why it failed.
    ProfileEdited {
        what: &'static str,
        result: Result<(), String>,
    },
    /// The stickers store changed (a favorite synced, a sticker sent or deleted).
    Stickers,
    /// A [`Command::FetchSticker`] ended.
    StickerFile {
        hash: String,
        ok: bool,
    },
    /// Answer to [`Command::StickerSound`]: the sound file, or why there is none.
    StickerSound {
        chat: ChatId,
        id: String,
        result: Result<PathBuf, String>,
    },
    /// A [`Command::SendGif`] ended: the message is on its way (its bubble shows how it goes),
    /// or why it could not be made.
    GifSent {
        token: u64,
        result: Result<(), String>,
    },
    /// GIFs found among older stored messages: the GIF panel's list changed.
    GifsFound,
    Status(StatusEvent),
    /// The chat lists or the favorites changed.
    Lists,
    /// A message was pinned or unpinned in this chat (`None`: in any chat).
    Pins(Option<ChatId>),
    /// The call history changed, or an answer for the Calls section.
    Calls(crate::calls::CallsEvent),
    /// The business tools' answers and changes.
    Business(crate::business::BusinessEvent),
    Channels(crate::channels::ChannelEvent),
    /// Answers about new chats, groups, communities and contacts.
    Groups(GroupsEvent),
    /// Answers to [`Command::Settings`], settings synced from the phone, reactions.
    Settings(settings::SettingsEvent),
    /// A message was starred or unstarred in this chat (`None`: in any chat).
    Starred(Option<ChatId>),
    /// These messages of a chat were deleted for me, here or on the phone.
    DeletedForMe {
        chat: ChatId,
        ids: Vec<String>,
    },
    /// Answer to [`MessageCommand::CheckAdmin`]: whether we admin the group.
    GroupAdmin {
        chat: ChatId,
        admin: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Typing,
    Recording,
    Idle,
}

/// Wakes the window when an event is queued.
pub type Repaint = Arc<OnceLock<egui::Context>>;

#[derive(Clone)]
struct Out {
    tx: Sender<Event>,
    repaint: Repaint,
}

impl Out {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
        if let Some(ctx) = self.repaint.get() {
            ctx.request_repaint();
        }
    }
}

/// The upload step of an error, a common one.
pub(super) fn said_upload() -> Said {
    said!("upload")
}

/// A failed HTTP request as an error that never repeats the transport's own text: some of it
/// quotes the request's address, which holds the media servers' auth token or a signed query,
/// and these errors end up in debug.log.
pub(crate) fn request_failed(
    what: &str,
    error: &whatsapp_rust::wacore::net::HttpError,
) -> anyhow::Error {
    if error.is_timeout() {
        anyhow::anyhow!("{what}: the request timed out")
    } else {
        anyhow::anyhow!("{what}: the request failed")
    }
}

/// A message, or a status, that carries no media to download.
fn said_nothing_to_download() -> Said {
    said!("nothing to download")
}

/// A message asked about that the store does not have (any more).
fn said_not_stored() -> Said {
    said!("message not stored")
}

pub fn session_path() -> PathBuf {
    paths::data_dir().join("session.db")
}

pub fn store_path() -> PathBuf {
    paths::data_dir().join("messages.db")
}

pub fn media_dir() -> PathBuf {
    paths::data_dir().join("media")
}

/// Where a downloaded video (GIFs included) is kept.
pub fn video_path(chat: &str, id: &str) -> PathBuf {
    media_file(
        &media_dir(),
        &media_name(chat, id),
        &MediaFile::Named("mp4"),
    )
}

/// What a message's downloads are called in the media folder: a hash of its chat and its id.
/// Senders pick message ids, so the id alone could name another chat's file.
pub fn media_name(chat: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{chat}\n{id}").as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    hex[..32].to_owned()
}

/// What older versions called a message's downloads: its id's ASCII letters and digits. Such a
/// file is used only when it proves to be the message's (see [`adopt`]).
fn legacy_name(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Which file a message downloads to.
#[derive(Clone, Debug, PartialEq, Eq)]
enum MediaFile {
    /// `<name>.<extension>`: photos, videos, audio, stickers.
    Named(&'static str),
    /// `<name>\<file name>`: documents keep the sender's file name.
    Document(String),
}

impl MediaFile {
    /// The file a message body downloads to, and the preview side for pictures.
    fn of_body(body: &crate::model::Body) -> Option<(Self, Option<u32>)> {
        use crate::model::Body;
        Some(match body {
            Body::Image { .. } => (MediaFile::Named("jpg"), Some(PHOTO_PREVIEW)),
            Body::Video { .. } => (MediaFile::Named("mp4"), None),
            Body::Sticker { .. } => (MediaFile::Named("webp"), Some(STICKER_PREVIEW)),
            Body::Document { name, .. } => {
                // A document that came without a name shows a composed "Document" (see
                // `crate::i18n::shown`); on disk it is "file" in every language, as
                // `Ingest::download_with` names it.
                let name = if name.starts_with(crate::i18n::MARK) {
                    "file"
                } else {
                    name.as_str()
                };
                (MediaFile::Document(sanitize_file_name(name)), None)
            }
            _ => return None,
        })
    }
}

/// The extension an audio message's file gets from its type: voice notes and most audio are Ogg
/// Opus, but a song or a recording shared from another app may be MP3, AAC (M4A), WAV or AMR.
fn audio_extension(mimetype: Option<&str>) -> &'static str {
    let mimetype = mimetype
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    match mimetype.as_str() {
        "audio/mpeg" | "audio/mp3" | "audio/mpeg3" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/aac" | "audio/aacp" | "audio/x-aac" => "aac",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/amr" | "audio/3gpp" => "amr",
        "audio/flac" | "audio/x-flac" => "flac",
        _ => "ogg",
    }
}

/// Preview sides: photos in bubbles, stickers.
const PHOTO_PREVIEW: u32 = 480;
const STICKER_PREVIEW: u32 = 192;

/// `file` of the message called `name` (see [`media_name`]) in `dir`.
fn media_file(dir: &Path, name: &str, file: &MediaFile) -> PathBuf {
    match file {
        MediaFile::Named(extension) => dir.join(format!("{name}.{extension}")),
        MediaFile::Document(file_name) => dir.join(name).join(file_name),
    }
}

/// Takes a file an older version downloaded under the message id alone (`legacy`) as this
/// message's file (`path`), when it is: its SHA-256 must be the message's. It is linked (or
/// copied) under the new name and its preview made; the old name stays for older versions.
/// Returns whether it was taken.
fn adopt(legacy: &Path, path: &Path, sha256: &[u8], preview_side: Option<u32>) -> Result<bool> {
    use sha2::{Digest, Sha256};
    if sha256.is_empty() || legacy == path || !legacy.is_file() {
        return Ok(false);
    }
    // Hashed as it is read: documents can be big.
    let mut hasher = Sha256::new();
    let mut file = std::io::BufReader::new(std::fs::File::open(legacy)?);
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut chunk)?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    if hasher.finalize().as_slice() != sha256 {
        return Ok(false);
    }
    if !path.is_file() {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let part = part_path(path);
        let _ = std::fs::remove_file(&part);
        if std::fs::hard_link(legacy, &part).is_err() {
            std::fs::copy(legacy, &part)?;
        }
        std::fs::rename(&part, path)?;
        mark_from_internet(path);
    }
    if let Some(side) = preview_side
        && !preview_path(path).is_file()
    {
        write_preview(&std::fs::read(path)?, side, &preview_path(path))?;
    }
    Ok(true)
}

pub fn avatar_dir() -> PathBuf {
    paths::data_dir().join("avatars")
}

/// Starts the session on `runtime`; it reconnects by itself and starts over after a logout.
/// The returned task ends once the session flushed its keys after [`Command::Shutdown`]; wait for
/// it before exiting so no encryption state is lost.
pub fn start(
    runtime: &tokio::runtime::Handle,
    db: Arc<Db>,
    repaint: Repaint,
) -> (
    UnboundedSender<Command>,
    Receiver<Event>,
    tokio::task::JoinHandle<()>,
) {
    let (commands, command_rx) = unbounded_channel();
    let (tx, events) = channel();
    let out = Out { tx, repaint };
    let task = runtime.spawn(run(db, out, command_rx));
    (commands, events, task)
}

async fn run(db: Arc<Db>, out: Out, mut commands: UnboundedReceiver<Command>) {
    // Repairs stores written by earlier versions: LID chats whose number became known, and
    // group events that did not name anyone.
    match db.write(|b| Ok((b.merge_known_aliases()?, b.drop_nameless_notices()?))) {
        Ok((0, 0)) => {}
        Ok((merged, dropped)) => paths::debug_log(&format!(
            "store: merged {merged} LID chats, dropped {dropped} nameless notices"
        )),
        Err(error) => paths::debug_log(&format!("store: repair failed: {error:#}")),
    }
    // Chat previews of kinds earlier versions could not show ("Message not supported yet").
    match db.write(|b| b.repair_previews()) {
        Ok(0) => {}
        Ok(fixed) => paths::debug_log(&format!("store: {fixed} chat previews redone")),
        Err(error) => paths::debug_log(&format!("store: previews not redone: {error:#}")),
    }
    forget_community_no_pictures(&db);
    // Versions before the lossless event queue lost most contact names during the first sync;
    // such a store asks the server for its contacts again once. A new link needs no repair.
    if !contacts_marker().exists() && db.chats().map(|c| c.is_empty()).unwrap_or(true) {
        mark_contacts_repaired();
    }
    // The same for favorite stickers: a new link gets them with the first sync.
    if !stickers::synced() && db.chats().map(|c| c.is_empty()).unwrap_or(true) {
        stickers::mark_synced();
    }
    // And for favorite chats.
    if !lists::synced() && db.chats().map(|c| c.is_empty()).unwrap_or(true) {
        lists::mark_synced();
    }
    // And for locked chats, mutes and deletions.
    if !chats_marker().exists() && db.chats().map(|c| c.is_empty()).unwrap_or(true) {
        mark_chats_replayed();
    }
    // And for quick replies.
    if !business::synced() && db.chats().map(|c| c.is_empty()).unwrap_or(true) {
        business::mark_synced();
    }
    tokio::task::spawn_blocking({
        let (db, out) = (db.clone(), out.clone());
        move || pins::scan_stored(&db, &out)
    });
    tokio::task::spawn_blocking({
        let (db, out) = (db.clone(), out.clone());
        move || index_gifs(&db, &out)
    });
    tokio::task::spawn_blocking({
        let (db, out) = (db.clone(), out.clone());
        move || sort_copies(&db, &out)
    });
    tokio::spawn(status::keep_tidy(db.clone(), out.clone()));
    let mut last_logout: Option<std::time::Instant> = None;
    loop {
        match connect_once(&db, &out, &mut commands).await {
            Ok(Ended::LoggedOut) => {
                paths::debug_log("session: logged out, starting over");
                let _ = db.wipe();
                forget_session(&session_path()).await;
                let _ = std::fs::remove_dir_all(media_dir());
                let _ = std::fs::remove_dir_all(avatar_dir());
                let _ = std::fs::remove_dir_all(paths::stickers_dir());
                mark_contacts_repaired();
                stickers::mark_synced();
                lists::mark_synced();
                business::mark_synced();
                mark_chats_replayed();
                out.send(Event::LoggedOut);
                // Whatever goes wrong, a refused start never asks the server every few seconds.
                if last_logout.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
                    paths::debug_log("session: logged out again within a minute, waiting");
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                }
                last_logout = Some(std::time::Instant::now());
            }
            Ok(Ended::Closed) => return,
            Ok(Ended::Stopped) => {
                out.send(Event::Disconnected("connection ended".to_owned()));
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
            Err(error) => {
                paths::debug_log(&format!("session: failed: {error:#}"));
                out.send(Event::Disconnected(format!("{error:#}")));
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            }
        }
    }
}

/// Lists the GIFs among messages stored before the GIF panel existed, a chunk at a time so the
/// store stays free for everything else. Done once per store.
fn index_gifs(db: &Db, out: &Out) {
    let mut found = 0;
    let mut busy = 0;
    loop {
        match db.index_gifs_chunk(5_000) {
            Ok(Some(count)) => found += count,
            Ok(None) => break,
            // Other start-up work (filling in search text) can hold the store for a while: wait
            // for it instead of giving up until the next launch.
            Err(error) if busy < 30 && format!("{error:#}").contains("database is locked") => {
                busy += 1;
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(error) => {
                paths::debug_log(&format!("store: GIF listing failed: {error:#}"));
                break;
            }
        }
    }
    if found > 0 {
        paths::debug_log(&format!("store: listed {found} older GIFs"));
        out.send(Event::GifsFound);
    }
}

fn contacts_marker() -> PathBuf {
    paths::data_dir().join("contacts-repaired")
}

fn mark_contacts_repaired() {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(contacts_marker(), b"");
}

/// Rebuilds the app-state collections (contact names, pins, mutes, archives) from the server's
/// snapshot, which replays them as events into the store. It replays favorite stickers too.
async fn repair_contacts(client: &Client) {
    let collections = [
        WAPatchName::CriticalUnblockLow,
        WAPatchName::CriticalBlock,
        WAPatchName::RegularHigh,
        WAPatchName::Regular,
        WAPatchName::RegularLow,
    ];
    match client
        .resync_app_state(collections, AppStateResyncMode::Snapshot)
        .await
    {
        Ok(report) if report.all_synced() => {
            paths::debug_log("contacts: repaired from the server snapshot");
            mark_contacts_repaired();
            stickers::mark_synced();
        }
        Ok(report) => paths::debug_log(&format!(
            "contacts: repair incomplete: {:?}",
            report.unsynced().collect::<Vec<_>>()
        )),
        Err(error) => paths::debug_log(&format!("contacts: repair failed: {error}")),
    }
}

fn chats_marker() -> PathBuf {
    paths::data_dir().join("chats-replayed")
}

fn mark_chats_replayed() {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(chats_marker(), b"");
}

/// Replays once what the account says of its chats: versions before chat lock and community
/// mutes ignored those, and lost a mute or a deletion that came before its chat. Asked for once
/// only: it sets aside the library's copy of both collections, and one whose rebuild fails is
/// rebuilt by the library itself (from the phone, when the server's snapshot does not validate),
/// which replays it here all the same.
async fn replay_chat_state(client: &Client) {
    match client
        .resync_app_state(
            [WAPatchName::RegularHigh, WAPatchName::RegularLow],
            AppStateResyncMode::Snapshot,
        )
        .await
    {
        Ok(report) if report.all_synced() => {
            paths::debug_log("chats: locks, mutes and deletions replayed from the server snapshot");
            mark_chats_replayed();
        }
        Ok(report) => paths::debug_log(&format!(
            "chats: replay incomplete: {:?}",
            report.unsynced().collect::<Vec<_>>()
        )),
        Err(AppStateError::NotConnected) => {
            paths::debug_log("chats: replay put off, not connected");
        }
        Err(error) => {
            paths::debug_log(&format!("chats: replay left to the phone's copy: {error}"));
            mark_chats_replayed();
        }
    }
}

/// Makes the HD copies earlier versions stored as messages part of the photos and videos they
/// are copies of. Done once per store.
fn sort_copies(db: &Db, out: &Out) {
    match db.copies_unsorted() {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            return paths::debug_log(&format!("store: HD copies not looked at: {error:#}"));
        }
    }
    let started = std::time::Instant::now();
    let preview = |chat: &str, id: &str| {
        let file = media_dir().join(format!("{}.preview.png", media_name(chat, id)));
        std::fs::read(file).ok()
    };
    match db.sort_stored_copies(preview) {
        Ok((matched, unknown)) => {
            paths::debug_log(&format!(
                "store: {matched} HD copies joined their messages, {unknown} more hidden, in {} ms",
                started.elapsed().as_millis()
            ));
            if matched + unknown > 0 {
                out.send(Event::Reload { progress: None });
            }
        }
        // Tried again at the next start.
        Err(error) => paths::debug_log(&format!("store: HD copies not sorted: {error:#}")),
    }
}

fn remove_session_files(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(file));
    }
}

/// Forgets the linked device for good, so the next start links anew with a QR code.
///
/// whatsapp-rust's logout keeps the keys (it does not reset its store), and Windows refuses to
/// delete the file while a handle of the client that just ended is still open. The old keys then
/// stayed: every start was refused (401) and no new code ever came. Deleting is retried for a
/// moment; a store that is still there is reset in place (fresh keys, nothing of the account).
async fn forget_session(path: &Path) {
    for _ in 0..10 {
        remove_session_files(path);
        if !path.exists() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    match reset_session(path).await {
        Ok(()) => paths::debug_log("session: store still open, reset in place"),
        Err(error) => paths::debug_log(&format!("session: store not reset: {error:#}")),
    }
}

async fn reset_session(path: &Path) -> Result<()> {
    let store = SqliteStore::open(path.to_string_lossy().as_ref())
        .await
        .context("open session store")?;
    // `SqliteStore::open` is account 1.
    store
        .database()
        .reset_device(1)
        .await
        .context("reset session store")?;
    Ok(())
}

enum Ended {
    LoggedOut,
    /// The app is closing.
    Closed,
    /// The client stopped on its own (it gave up reconnecting); start a new one.
    Stopped,
}

async fn connect_once(
    db: &Arc<Db>,
    out: &Out,
    commands: &mut UnboundedReceiver<Command>,
) -> Result<Ended> {
    let path = session_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let store = SqliteStore::open(path.to_string_lossy().as_ref())
        .await
        .context("open session store")?;
    let call_log = calls::Recorder::new(db.clone(), out.clone());
    let calls = {
        let (notify, repaint, log) = (out.clone(), out.repaint.clone(), call_log.clone());
        crate::call::Calls::new(
            Arc::new(move |update| {
                log.update(&update);
                notify.send(Event::Call(update))
            }),
            Arc::new(move || {
                if let Some(ctx) = repaint.get() {
                    ctx.request_repaint();
                }
            }),
        )
    };
    let (downloads, jobs) = autodownload::Downloads::new();
    let ingest = Arc::new(Ingest {
        db: db.clone(),
        out: out.clone(),
        calls,
        call_log,
        reuploads: tokio::sync::Semaphore::new(reupload::AT_ONCE),
        tally: Default::default(),
        receipts: Default::default(),
        downloads,
        clock: AtomicI64::new(0),
        sent: Default::default(),
    });
    let (logged_out_tx, mut logged_out) = tokio::sync::watch::channel(false);
    let (live_tx, live_rx) = unbounded_channel();
    let (history_tx, history_rx) = unbounded_channel();
    let bot = Bot::builder()
        .with_backend(store)
        // How this computer is listed under Linked devices on the phone.
        .with_device_props(DevicePropsOverride::new().with_os("Chigosapp"))
        .with_event_handler(Queue {
            live: live_tx,
            history: history_tx,
            logged_out: logged_out_tx,
        })
        .build()
        .await
        .context("start client")?;
    let client = bot.client();
    let mut workers = vec![
        tokio::spawn(drain(ingest.clone(), client.clone(), live_rx)),
        tokio::spawn(drain(ingest.clone(), client.clone(), history_rx)),
    ];
    for _ in 0..autodownload::AT_ONCE {
        workers.push(tokio::spawn(autodownload::work(
            ingest.clone(),
            client.clone(),
            jobs.clone(),
        )));
    }
    let mut handle = bot.spawn();
    let ended = loop {
        tokio::select! {
            outcome = &mut handle => {
                paths::debug_log(&format!("session: client stopped: {outcome:?}"));
                break Ended::Stopped;
            }
            command = commands.recv() => match command {
                Some(Command::Shutdown) | None => break Ended::Closed,
                Some(command) => {
                    let client = client.clone();
                    let ingest = ingest.clone();
                    // Background chatter (presence, typing, pictures) fails quietly; what the
                    // person asked for says so on screen.
                    let quiet = command.is_background();
                    tokio::spawn(async move {
                        if let Err(error) = ingest.command(&client, command).await {
                            paths::debug_log(&format!("command failed: {error:#}"));
                            if !quiet {
                                ingest.out.send(Event::Notice(on_screen(&error)));
                            }
                        }
                    });
                }
            },
            changed = logged_out.changed() => {
                if changed.is_ok() && *logged_out.borrow() {
                    break Ended::LoggedOut;
                }
            }
        }
    };
    ingest.calls.end_all().await;
    ingest.downloads.stop();
    if !matches!(ended, Ended::Stopped) {
        let report = handle.shutdown().await;
        paths::debug_log(&format!("session: shut down: {:?}", report.run));
    }
    for worker in &workers {
        worker.abort();
    }
    // Wait for them to let go of the client (and its store's open file: see `forget_session`).
    for worker in workers {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), worker).await;
    }
    drop(client);
    Ok(ended)
}

/// Takes every event off the protocol client the moment it happens. The client's own async
/// callbacks are a bounded, lossy mailbox (256 events): while history chunks were being stored it
/// filled up and dropped `Connected`. This handler runs synchronously on the dispatch path, so it
/// only queues: in order and without loss. History chunks are slow to store, so they get their
/// own queue and live messages never wait behind them.
struct Queue {
    live: UnboundedSender<Arc<Event_>>,
    history: UnboundedSender<Arc<Event_>>,
    logged_out: tokio::sync::watch::Sender<bool>,
}

impl whatsapp_rust::wacore::types::events::EventHandler for Queue {
    fn handle_event(&self, event: Arc<Event_>) {
        match &*event {
            Event_::LoggedOut(_) => {
                let _ = self.logged_out.send(true);
            }
            Event_::HistorySync(_) => {
                let _ = self.history.send(event);
                return;
            }
            _ => {}
        }
        let _ = self.live.send(event);
    }
}

/// Handles one queue's events one after another, so a message is stored before its receipts.
async fn drain(
    ingest: Arc<Ingest>,
    client: Arc<Client>,
    mut events: UnboundedReceiver<Arc<Event_>>,
) {
    while let Some(event) = events.recv().await {
        ingest.handle(&event, &client).await;
    }
}

use whatsapp_rust::prelude::Event as Event_;

/// How a file goes out (see `Ingest::upload`).
#[derive(Clone, Copy, Debug)]
struct Upload {
    /// As a document, untouched.
    document: bool,
    /// A photo or video to be opened once, sent without a preview.
    view_once: bool,
}

struct Ingest {
    db: Arc<Db>,
    out: Out,
    calls: Arc<crate::call::Calls>,
    /// Files the calls placed and received here in the history.
    call_log: Arc<calls::Recorder>,
    /// Turns for asking the phone to upload expired media again (see [`reupload::AT_ONCE`]).
    reuploads: tokio::sync::Semaphore,
    /// Media recovery outcomes waiting for their summary line in the debug log.
    tally: reupload::SharedTally,
    /// Whether the account's read receipts are off, as last asked (status view receipts).
    receipts: status::ReceiptsGate,
    /// Photos and stickers kept on disk without being opened (see [`autodownload`]).
    downloads: autodownload::Downloads,
    /// How far the server's clock is from this computer's, in seconds, as its last answer to a
    /// message told: our messages are stamped by the server's, like everyone else's.
    clock: AtomicI64,
    /// The chat of each message sent and not answered by the server yet, by id.
    sent: std::sync::Mutex<std::collections::HashMap<String, ChatId>>,
}

fn me(client: &Client) -> String {
    client
        .pn()
        .map(|jid| jid.to_non_ad_string())
        .unwrap_or_default()
}

impl Ingest {
    async fn handle(self: &Arc<Self>, event: &Event_, client: &Arc<Client>) {
        match event {
            Event_::PairingQrCode(qr) => self.out.send(Event::Qr(qr.code.clone())),
            Event_::IncomingCall(call) => {
                use whatsapp_rust::wacore::types::call::CallAction;
                // The caller's chat is their number's, even when the call names their LID.
                let who = match &call.action {
                    CallAction::Offer {
                        caller_pn: Some(pn),
                        ..
                    } => pn.clone(),
                    CallAction::Offer { call_creator, .. } => call_creator.clone(),
                    _ => call.from.clone(),
                };
                let chat = self.chat_key(client, &who).await;
                self.call_log.stanza(&call.action);
                self.calls.incoming(client, call, chat).await;
            }
            Event_::PairingCode(code) => self.out.send(Event::PairCode(code.code.clone())),
            Event_::PairingCodeError(error) => self.out.send(Event::PairFailed(t!(
                "Could not get a code: {error}",
                error = format!("{error:?}")
            ))),
            Event_::PairError(error) => self.out.send(Event::PairFailed(t!(
                "Linking failed: {error}",
                error = format!("{error:?}")
            ))),
            Event_::Connected(_) => {
                paths::debug_log("session: connected");
                self.out.send(Event::Connected {
                    me: me(client),
                    lid: client
                        .lid()
                        .map(|jid| jid.to_non_ad_string())
                        .unwrap_or_default(),
                    name: client.push_name(),
                });
                // Photos and stickers of the last month that are not on disk yet, a while
                // after connecting.
                autodownload::start_backfill(self, client);
                let ingest = Arc::clone(self);
                let client = client.clone();
                tokio::spawn(async move {
                    let _ = client.presence().set_available().await;
                    ingest.load_group_names(&client).await;
                    if !contacts_marker().exists() {
                        repair_contacts(&client).await;
                    }
                    if !chats_marker().exists() {
                        replay_chat_state(&client).await;
                    }
                    if !stickers::synced() {
                        stickers::sync_favorites(&client).await;
                    }
                    ingest.sync_lists(&client).await;
                    ingest.check_business(&client).await;
                });
            }
            Event_::PairSuccess(_) => {
                paths::debug_log("session: paired");
                self.out.send(Event::Paired);
            }
            Event_::Disconnected(reason) => {
                paths::debug_log(&format!("session: disconnected: {:?}", reason.reason));
                self.out
                    .send(Event::Disconnected(format!("{:?}", reason.reason)));
            }
            Event_::LoggedOut(_) => {}
            Event_::Messages(batch) => {
                for inbound in batch.messages.iter() {
                    if let Err(error) = self
                        .live_message(client, &inbound.message, &inbound.info)
                        .await
                    {
                        paths::debug_log(&format!("message not stored: {error:#}"));
                    }
                }
            }
            // A view-once photo, video or voice message: WhatsApp keeps it for the phone and
            // sends linked devices only a stub saying there is one. It shows as such.
            Event_::UndecryptableMessage(stub)
                if stub.is_unavailable && stub.unavailable_type == UnavailableType::ViewOnce =>
            {
                if let Err(error) = self
                    .live_message(client, &crate::view_once::stub(), &stub.info)
                    .await
                {
                    paths::debug_log(&format!("view once stub not stored: {error:#}"));
                }
            }
            Event_::Receipt(receipt) => self.receipt(client, receipt).await,
            Event_::ChatPresence(update) => {
                let chat = self.chat_key(client, &update.source.chat).await;
                let activity = match update.state {
                    ChatActivity::Typing => Activity::Typing,
                    ChatActivity::RecordingAudio => Activity::Recording,
                    _ => Activity::Idle,
                };
                let who = self.chat_key(client, &update.source.sender).await;
                self.out.send(Event::Typing {
                    chat,
                    who,
                    activity,
                });
            }
            Event_::Presence(update) => {
                let jid = self.chat_key(client, &update.from).await;
                // No numbers in the log: only what kind of answer came.
                paths::debug_log(&format!(
                    "presence: from a {}, {}, {}, last seen {}",
                    if update.from.is_lid() {
                        "LID"
                    } else {
                        "number"
                    },
                    if jid.ends_with("@lid") {
                        "no number known"
                    } else {
                        "matched"
                    },
                    if matches!(update.status, PresenceStatus::Available) {
                        "online"
                    } else {
                        "offline"
                    },
                    if update.last_seen.is_some() {
                        "shared"
                    } else {
                        "not shared"
                    },
                ));
                self.out.send(Event::Presence {
                    jid,
                    online: matches!(update.status, PresenceStatus::Available),
                    last_seen: update.last_seen.map(|t| t.as_secs()),
                });
            }
            Event_::HistorySync(sync) => {
                let db = self.db.clone();
                let me = me(client);
                let sync = sync.clone();
                let progress = sync.progress();
                let stored = tokio::task::spawn_blocking(move || match sync.get() {
                    Some(history) => store_history(&db, history, &me),
                    None => Err(anyhow::anyhow!("history sync chunk did not decode")),
                })
                .await;
                match stored {
                    Ok(Ok(count)) => paths::debug_log(&format!(
                        "history: stored {count} messages, progress {progress:?}"
                    )),
                    Ok(Err(error)) => paths::debug_log(&format!("history: {error:#}")),
                    Err(error) => paths::debug_log(&format!("history: {error}")),
                }
                self.out.send(Event::Reload { progress });
            }
            Event_::ContactUpdate(update) => {
                let jid = update.jid.to_non_ad_string();
                let action = &update.action;
                let _ = self.db.write(|b| {
                    if let Some(name) = action
                        .full_name
                        .as_deref()
                        .or(action.first_name.as_deref())
                        .filter(|n| !n.is_empty())
                    {
                        // Contacts come keyed by number or by LID: file the name under both so
                        // the chat finds it whichever way it is stored.
                        b.set_saved_name(&jid, name)?;
                        for other in [&action.pn_jid, &action.lid_jid].into_iter().flatten() {
                            b.set_saved_name(&bare_jid(other), name)?;
                        }
                    }
                    if let (Some(lid), Some(pn)) = (&action.lid_jid, &action.pn_jid) {
                        b.set_alias(&bare_jid(lid), &bare_jid(pn))?;
                    }
                    Ok(())
                });
                self.out.send(Event::Reload { progress: None });
            }
            Event_::ServerAck(ack) => self.server_took(ack),
            Event_::LockChatUpdate(update) => {
                let locked = update.action.locked.unwrap_or(false);
                self.flag(client, &update.jid, ChatFlag::Locked, locked as i64)
                    .await;
            }
            Event_::PinUpdate(update) => {
                let pinned = update.action.pinned.unwrap_or(false);
                self.flag(client, &update.jid, ChatFlag::Pinned, pinned as i64)
                    .await;
            }
            Event_::ArchiveUpdate(update) => {
                let archived = update.action.archived.unwrap_or(false);
                self.flag(client, &update.jid, ChatFlag::Archived, archived as i64)
                    .await;
            }
            Event_::MuteUpdate(update) => {
                let until = if update.action.muted.unwrap_or(false) {
                    normalize_mute(update.action.mute_end_timestamp.unwrap_or(-1))
                } else {
                    0
                };
                self.muted(client, &update.jid, until, update.from_full_sync)
                    .await;
            }
            Event_::DeleteChatUpdate(update) => {
                let range = update.action.message_range.as_option();
                let replayed = update
                    .from_full_sync
                    .then(|| update.action_timestamp.map_or(0, |t| t.as_secs()));
                self.chat_removed(client, &update.jid, range, true, replayed)
                    .await;
            }
            Event_::ClearChatUpdate(update) => {
                let range = update.action.message_range.as_option();
                let replayed = update
                    .from_full_sync
                    .then(|| update.action_timestamp.map_or(0, |t| t.as_secs()));
                self.chat_removed(client, &update.jid, range, false, replayed)
                    .await;
            }
            Event_::MarkChatAsReadUpdate(update) if update.action.read.unwrap_or(false) => {
                let chat = self.chat_key(client, &update.jid).await;
                let _ = self
                    .db
                    .write(|b| b.set_sync_jid(&chat, &update.jid.to_non_ad_string()));
                // A replayed snapshot (the favorite stickers' one-time replay shares this
                // collection) may carry a read mark older than messages that came after it.
                let marked = update
                    .action_timestamp
                    .unwrap_or(update.timestamp)
                    .as_secs();
                let newer = update.from_full_sync
                    && self
                        .db
                        .chat(&chat)
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.unread > 0 && c.last_ts > marked);
                if !newer {
                    let _ = self.db.write(|b| b.clear_unread(&chat));
                    self.out.send(Event::ChatChanged);
                }
            }
            Event_::FavoriteStickerUpdate(update) => {
                let mut sticker = crate::stickers::of_favorite(&update.filehash, &update.action);
                sticker.favorite_ts = update
                    .action_timestamp
                    .unwrap_or(update.timestamp)
                    .as_secs();
                let (favorite, ts) = (sticker.favorite, sticker.favorite_ts);
                let stored = self.db.write(|b| {
                    b.add_sticker(sticker)?;
                    b.set_sticker_favorite(&update.filehash, favorite, ts)
                });
                if let Err(error) = stored {
                    paths::debug_log(&format!("stickers: favorite not stored: {error:#}"));
                }
                self.out.send(Event::Stickers);
            }
            Event_::StarUpdate(update) => self.star_update(client, update).await,
            Event_::DeleteMessageForMeUpdate(update) => {
                self.deleted_for_me_elsewhere(client, update).await
            }
            Event_::UserStatusMuteUpdate(update) => self.status_mute_update(client, update).await,
            Event_::LabelEditUpdate(_)
            | Event_::LabelAssociationUpdate(_)
            | Event_::FavoritesUpdate(_) => self.list_event(client, event).await,
            Event_::QuickReplyUpdate(_) => self.business_event(event).await,
            Event_::RemoveRecentStickerUpdate(update) => {
                let sent = update.action.last_sticker_sent_ts;
                let _ = self
                    .db
                    .write(|b| b.forget_recent_sticker(&update.filehash, sent));
                self.out.send(Event::Stickers);
            }
            Event_::GroupUpdate(update) => {
                if let whatsapp_rust::wacore::stanza::groups::GroupNotificationAction::Subject {
                    subject,
                    ..
                } = &*update.action
                {
                    let chat = update.group_jid.to_non_ad_string();
                    let _ = self.db.write(|b| b.set_chat_name(&chat, subject));
                    self.out.send(Event::ChatChanged);
                }
                self.group_notice(client, update).await;
            }
            Event_::CallLogSync(sync) => self.call_log_synced(client, sync).await,
            Event_::CallLogHistory(history) => self.call_log_history(client, history).await,
            Event_::NewsletterLiveUpdate(update) => self.channel_counts(update),
            Event_::PictureUpdate(update) => {
                let jid = self.chat_key(client, &update.jid).await;
                let _ = std::fs::remove_file(avatar_dir().join(avatar_file(&jid)));
                self.out.send(Event::Avatar { jid, bytes: None });
            }
            Event_::IdentityChange(change) => self.identity_changed(client, change).await,
            Event_::DisableLinkPreviewsUpdate(update) => {
                self.link_previews_synced(update.previews_disabled)
            }
            _ => {}
        }
    }

    /// The server took a message of ours, at its own time: the one the phone shows and orders
    /// the chat by, whatever this computer's clock says.
    fn server_took(&self, ack: &whatsapp_rust::types::events::ServerAck) {
        if ack.class.as_deref() != Some("message") {
            return;
        }
        let chat = self
            .sent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&ack.id);
        let (Some(chat), Some(at), None) = (chat, ack.timestamp, &ack.error) else {
            return;
        };
        let at = at.as_secs();
        self.clock.store(at - paths::now_secs(), Ordering::Relaxed);
        match self.db.write(|b| b.set_time(&chat, &ack.id, at)) {
            Ok(true) => {
                self.out.send(Event::Changed {
                    chat,
                    id: ack.id.clone(),
                });
                self.out.send(Event::ChatChanged);
            }
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("send: time not kept: {error:#}")),
        }
    }

    /// The account muted (or unmuted) a chat, or a whole community.
    async fn muted(&self, client: &Client, jid: &Jid, until: i64, from_full_sync: bool) {
        let chat = jid.to_non_ad_string();
        if self.db.is_community(&chat).unwrap_or(false) {
            let _ = self.db.write(|b| b.mute_community(&chat, until));
            paths::debug_log(&format!(
                "chats: a community {} on another device",
                if until == 0 { "unmuted" } else { "muted" }
            ));
            self.out.send(Event::ChatChanged);
            return;
        }
        // Unmuted just now, not long ago and replayed: also when its community's mute covers it.
        if until == 0 && !from_full_sync {
            let _ = self.db.write(|b| b.unmute(&chat));
        }
        self.flag(client, jid, ChatFlag::MutedUntil, until).await;
    }

    async fn flag(&self, client: &Client, jid: &Jid, flag: ChatFlag, value: i64) {
        let chat = self.chat_key(client, jid).await;
        let _ = self.db.write(|b| {
            b.set_chat_flag(&chat, flag, value)?;
            b.set_sync_jid(&chat, &jid.to_non_ad_string())
        });
        self.out.send(Event::ChatChanged);
    }

    /// Group subjects for groups history sync did not name.
    async fn load_group_names(&self, client: &Client) {
        match client.groups().list_participating().await {
            Ok(groups) => {
                let _ = self.db.write(|b| {
                    // The server lists every group the account is in: the others were left.
                    let participating: std::collections::HashSet<String> =
                        groups.iter().map(|g| g.id.to_non_ad_string()).collect();
                    b.set_left_groups(&participating)?;
                    for group in &groups {
                        let id = group.id.to_non_ad_string();
                        let subject = group.subject.as_deref().filter(|s| !s.is_empty());
                        if let Some(subject) = subject {
                            b.set_chat_name(&id, subject)?;
                        }
                        // Groups of a community are listed inside it, like a folder.
                        match &group.hierarchy {
                            whatsapp_rust::GroupHierarchy::Community => {
                                b.set_community_name(&id, subject)?;
                                b.set_community(&id, None)?;
                            }
                            whatsapp_rust::GroupHierarchy::Subgroup { parent, kind } => {
                                let parent = parent.to_non_ad_string();
                                b.set_community_name(&parent, None)?;
                                b.set_community(&id, Some(&parent))?;
                                if *kind == whatsapp_rust::SubgroupKind::Announcement {
                                    b.set_announcement_group(&parent, &id)?;
                                }
                            }
                            _ => b.set_community(&id, None)?,
                        }
                    }
                    Ok(())
                });
                self.out.send(Event::Reload { progress: None });
            }
            Err(error) => paths::debug_log(&format!("groups: {error}")),
        }
    }

    /// A live group change (someone joined, left, was made admin, a setting changed) as a notice
    /// in the group's chat, like the phone shows it.
    async fn group_notice(
        &self,
        client: &Client,
        update: &whatsapp_rust::wacore::types::events::GroupUpdate,
    ) {
        use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as A;
        let chat = update.group_jid.to_non_ad_string();
        let actor = match update
            .participant_pn
            .as_ref()
            .or(update.participant.as_ref())
        {
            Some(jid) => self.chat_key(client, jid).await,
            None => String::new(),
        };
        let named = match &*update.action {
            A::Add { participants, .. }
            | A::Remove { participants, .. }
            | A::Promote { participants, .. }
            | A::Demote { participants, .. } => participants.as_slice(),
            _ => &[],
        };
        let mut people = Vec::with_capacity(named.len());
        for member in named {
            let jid = member.phone_number.as_ref().unwrap_or(&member.jid);
            people.push(self.chat_key(client, jid).await);
        }
        let Some(text) = convert::group_notice(&update.action, &actor, &people) else {
            return;
        };
        let ts = update.timestamp.as_secs();
        // The same notification delivered again (after a reconnect) is stored once.
        let id = format!(
            "notice-{}-{}",
            update
                .notification_id
                .clone()
                .unwrap_or_else(|| ts.to_string()),
            update.action_index
        );
        let sender = if actor.is_empty() { &chat } else { &actor };
        let inserted = self.db.write(|b| {
            b.insert_message(&Stored {
                chat: &chat,
                id: &id,
                sender,
                push_name: None,
                from_me: false,
                ts,
                status: Status::None,
                raw: None,
                notice: Some(&text),
            })
        });
        match inserted {
            Ok(true) => {
                paths::debug_log("groups: live change shown");
                if let Ok(Some(stored)) = self.db.message(&chat, &id) {
                    self.out.send(Event::Message(Box::new(stored)));
                }
            }
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("groups: notice not stored: {error:#}")),
        }
    }

    /// The key a chat is stored under: the phone-number JID when a LID's number is known.
    async fn chat_key(&self, client: &Client, jid: &Jid) -> String {
        let bare = jid.to_non_ad_string();
        if !jid.is_lid() {
            return bare;
        }
        if let Some(pn) = self.db.alias(&bare) {
            return pn;
        }
        if let Ok(Some(entry)) = client.get_lid_pn_entry(jid).await {
            let pn = format!("{}@s.whatsapp.net", entry.phone_number);
            let _ = self.db.write(|b| b.set_alias(&bare, &pn));
            return pn;
        }
        bare
    }

    async fn live_message(
        &self,
        client: &Client,
        message: &wa::Message,
        info: &MessageInfo,
    ) -> Result<()> {
        let source = &info.source;
        if source.chat.to_non_ad_string() == crate::status::CHAT {
            return self.live_status(client, message, info).await;
        }
        // Statuses posted to groups are not shown.
        if info.is_status_stanza {
            return Ok(());
        }
        // Learn LID -> number pairs the envelope reveals.
        for (jid, alt) in [
            (&source.sender, &source.sender_alt),
            (&source.chat, &source.recipient_alt),
        ] {
            if let Some(alt) = alt
                && jid.is_lid()
                && alt.is_pn()
            {
                let _ = self
                    .db
                    .write(|b| b.set_alias(&jid.to_non_ad_string(), &alt.to_non_ad_string()));
            }
        }
        if !source.is_group
            && !source.is_from_me
            && source.chat.is_lid()
            && let Some(alt) = &source.sender_alt
            && alt.is_pn()
        {
            let _ = self
                .db
                .write(|b| b.set_alias(&source.chat.to_non_ad_string(), &alt.to_non_ad_string()));
        }
        let chat = self.chat_key(client, &source.chat).await;
        let sender = if source.is_from_me {
            me(client)
        } else {
            self.chat_key(client, &source.sender).await
        };
        let id = info.id.to_string();
        let ts = info.timestamp.as_secs();
        let push_name = Some(info.push_name.as_str()).filter(|n| !n.is_empty());
        self.track_pin(&chat, &sender, ts, message);
        let changed = match convert::parse(message) {
            Parsed::Content { body, .. } => {
                // A notice ("Ana pinned a message") is not a message to read.
                let counts = !matches!(body, crate::model::Body::Notice(_));
                // Its innermost message, or what is kept of a view-once one.
                let raw = crate::view_once::storable(message);
                let stored = Stored {
                    chat: &chat,
                    id: &id,
                    sender: &sender,
                    push_name,
                    from_me: source.is_from_me,
                    ts,
                    status: if source.is_from_me {
                        Status::Sent
                    } else {
                        Status::None
                    },
                    raw: Some(&*raw),
                    notice: None,
                };
                // The HD copy of a photo or video that came right before: one message, not two.
                if let Some(copy) = crate::copies::of(message)
                    && self.db.write(|b| b.add_copy(&stored, &copy))?
                {
                    paths::debug_log(&format!(
                        "media: {:?} copy joined its message ({})",
                        copy.kind,
                        if copy.parent.is_some() {
                            "named"
                        } else {
                            "found"
                        }
                    ));
                    if copy.kind.better()
                        && let Some(kind) = autodownload::kind_of(&raw)
                    {
                        self.downloads.queue(&chat, &id, kind);
                    }
                    return Ok(());
                }
                let inserted = self.db.write(|b| {
                    let inserted = b.insert_message(&stored)?;
                    if inserted && !source.is_from_me && counts {
                        b.bump_unread(&chat)?;
                    }
                    if let Some(name) = push_name
                        && !source.is_from_me
                    {
                        b.set_push_name(&sender, name)?;
                    }
                    Ok(inserted)
                })?;
                if let Some(server_id) = info.newsletter_server_id {
                    self.note_channel_update(&chat, &id, server_id);
                }
                if inserted && let Some(stored) = self.db.message(&chat, &id)? {
                    self.out.send(Event::Message(Box::new(stored)));
                }
                // Photos and stickers are kept on disk as they arrive, ours from the phone too.
                if inserted && let Some(kind) = autodownload::kind_of(&raw) {
                    self.downloads.queue(&chat, &id, kind);
                }
                if inserted
                    && ChatKind::of(&chat) == ChatKind::Group
                    && self.db.chat(&chat)?.and_then(|c| c.name).is_none()
                    && let Ok(meta) = client.groups().fetch_metadata(&source.chat).await
                    && let Some(subject) = meta.subject.as_deref().filter(|s| !s.is_empty())
                {
                    let _ = self.db.write(|b| b.set_chat_name(&chat, subject));
                }
                self.out.send(Event::ChatChanged);
                return Ok(());
            }
            Parsed::Reaction { target, emoji } => {
                self.db
                    .write(|b| b.set_reaction(&chat, &target, &sender, &emoji))?;
                if !source.is_from_me {
                    self.reacted(&chat, &target, &sender, &emoji);
                }
                Some(target)
            }
            Parsed::Edit { target, .. } => {
                let edit = edited_message(message);
                let from_me = source.is_from_me;
                self.db
                    .write(|b| {
                        Ok(b.may_change(&chat, &target, &sender, from_me)?
                            && b.set_edit(&chat, &target, &edit)?)
                    })?
                    .then_some(target)
            }
            Parsed::Revoke { target } => {
                let from_me = source.is_from_me;
                self.db
                    .write(|b| {
                        Ok(b.may_change(&chat, &target, &sender, from_me)?
                            && b.set_deleted(&chat, &target)?)
                    })?
                    .then_some(target)
            }
            Parsed::Ignore => None,
        };
        if let Some(target) = changed {
            self.out.send(Event::Changed {
                chat: chat.clone(),
                id: target,
            });
            self.out.send(Event::ChatChanged);
        }
        Ok(())
    }

    async fn receipt(&self, client: &Client, receipt: &whatsapp_rust::types::events::Receipt) {
        if receipt.source.chat.to_non_ad_string() == crate::status::CHAT {
            return self.status_receipt(receipt);
        }
        let chat = self.chat_key(client, &receipt.source.chat).await;
        let status = match receipt.r#type {
            ReceiptType::Delivered => Status::Delivered,
            ReceiptType::Read => Status::Read,
            ReceiptType::Played => Status::Played,
            ReceiptType::ReadSelf | ReceiptType::PlayedSelf => {
                // Played on the phone (or another device of ours): those voice messages show
                // as played here too.
                let played: Vec<String> = if matches!(receipt.r#type, ReceiptType::PlayedSelf) {
                    self.db
                        .write(|b| {
                            let mut changed = Vec::new();
                            for id in &receipt.message_ids {
                                if b.raise_status(&chat, id.as_str(), Status::Played)? {
                                    changed.push(id.to_string());
                                }
                            }
                            Ok(changed)
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let _ = self.db.write(|b| b.clear_unread(&chat));
                for id in played {
                    self.out.send(Event::Changed {
                        chat: chat.clone(),
                        id,
                    });
                }
                self.out.send(Event::ChatChanged);
                return;
            }
            _ => return,
        };
        let changed: Vec<String> = if receipt.source.is_group || chat.ends_with("@g.us") {
            self.group_receipt(client, &chat, receipt, status).await
        } else {
            self.db
                .write(|b| {
                    let mut changed = Vec::new();
                    for id in &receipt.message_ids {
                        if b.raise_status(&chat, id.as_str(), status)? {
                            changed.push(id.to_string());
                        }
                    }
                    Ok(changed)
                })
                .unwrap_or_default()
        };
        for id in changed {
            self.out.send(Event::Changed {
                chat: chat.clone(),
                id,
            });
        }
        self.out.send(Event::ChatChanged);
    }

    /// A group member's receipt: our message turns blue only once every member read it, so each
    /// member's answer is kept and counted against the group's members. Returns the messages
    /// whose ticks changed.
    async fn group_receipt(
        &self,
        client: &Client,
        chat: &str,
        receipt: &whatsapp_rust::types::events::Receipt,
        status: Status,
    ) -> Vec<String> {
        let mine: Vec<String> = [client.pn(), client.lid()]
            .into_iter()
            .flatten()
            .map(|jid| jid.to_non_ad_string())
            .collect();
        let source = &receipt.source;
        // The same person by number when known, so a LID and a number count once.
        let reader = match &source.sender_alt {
            Some(alt) if source.sender.is_lid() && !alt.is_lid() => alt.to_non_ad_string(),
            _ => self.chat_key(client, &source.sender).await,
        };
        if mine.contains(&reader) || mine.contains(&source.sender.to_non_ad_string()) {
            // Our own other devices.
            return Vec::new();
        }
        // The library keeps the member list for sending, so this rarely asks the server.
        let members = match client.groups().routing_info(&source.chat).await {
            Ok(info) => {
                let others: HashSet<String> = info
                    .participants
                    .iter()
                    .map(|jid| jid.to_non_ad_string())
                    .filter(|jid| !mine.contains(jid))
                    .collect();
                Some(others.len())
            }
            Err(error) => {
                paths::debug_log(&format!("receipt: group members unknown: {error}"));
                None
            }
        };
        self.db
            .write(|b| {
                let mut changed = Vec::new();
                for id in &receipt.message_ids {
                    let counts = b.member_receipt(chat, id.as_str(), &reader, status)?;
                    let ticks = crate::model::group_status(counts, members);
                    if ticks > Status::Sent && b.raise_status(chat, id.as_str(), ticks)? {
                        changed.push(id.to_string());
                    }
                }
                Ok(changed)
            })
            .unwrap_or_default()
    }

    async fn command(&self, client: &Arc<Client>, command: Command) -> Result<()> {
        match command {
            Command::MuteCommunity { community, until } => {
                self.db.write(|b| b.mute_community(&community, until))?;
                self.out.send(Event::ChatChanged);
                Ok(())
            }
            Command::Members(chat) => {
                self.group_members(client, chat).await;
                Ok(())
            }
            Command::Roster(chat) => {
                self.roster(client, chat).await;
                Ok(())
            }
            Command::RemoveMember { chat, person } => {
                self.remove_member(client, chat, person).await
            }
            Command::SendText {
                chat,
                text,
                quote,
                mentions,
            } => {
                let (text, mentions) = self.addressed(client, &chat, text, mentions).await;
                let mut message = wa::Message::text(text);
                if let Some(quoted) = quote {
                    message = self.quoting(client, &chat, &quoted, message).await?;
                }
                mention(&mut message, mentions);
                self.send(client, &chat, message).await
            }
            Command::Call(call) => {
                self.call_log.command(&call);
                self.calls.command(client, call).await
            }
            Command::Calls(command) => {
                self.calls_command(client, command).await;
                Ok(())
            }
            Command::Profile(chat) => {
                let info = self.profile(client, &chat).await;
                self.out.send(Event::Profile(Box::new(info)));
                Ok(())
            }
            Command::MyProfile => {
                let mine = self.my_profile(client).await;
                self.out.send(Event::MyProfile(Box::new(mine)));
                Ok(())
            }
            Command::EditProfile(edit) => {
                let what = edit.label();
                let result = self.edit_profile(client, edit).await.map_err(|error| {
                    paths::debug_log(&format!("profile edit failed: {error:#}"));
                    on_screen(&error)
                });
                self.out.send(Event::ProfileEdited { what, result });
                Ok(())
            }
            Command::SendFile {
                chat,
                path,
                caption,
                quote,
                mentions,
                document,
                view_once,
            } => {
                let (caption, mentions) = self.addressed(client, &chat, caption, mentions).await;
                // Elsewhere a moving .gif cannot become the MP4 WhatsApp plays as a GIF (that
                // takes Media Foundation's encoder): it goes as a file.
                #[cfg(not(windows))]
                let document = document
                    || (!view_once && is_gif_file(&path) && {
                        let probed = path.clone();
                        let animated = tokio::task::spawn_blocking(move || {
                            crate::playback::transcode::is_animated(&probed)
                        })
                        .await;
                        matches!(animated, Ok(Ok(true)))
                    });
                // A moving .gif goes as a GIF, like the phone sends it; a still one as a photo.
                if !document && !view_once && is_gif_file(&path) {
                    let probed = path.clone();
                    let animated = tokio::task::spawn_blocking(move || {
                        crate::playback::transcode::is_animated(&probed)
                    })
                    .await;
                    if matches!(animated, Ok(Ok(true))) {
                        return self
                            .send_gif(
                                client,
                                &chat,
                                GifSource::File(path),
                                (caption, mentions),
                                quote,
                            )
                            .await;
                    }
                }
                let media = Upload {
                    document,
                    view_once,
                };
                let mut message = self.upload(client, &path, caption, media).await?;
                // The quote goes on the photo or video itself, so before it is wrapped.
                if let Some(quote) = quote {
                    message = self.quoting(client, &chat, &quote, message).await?;
                }
                mention(&mut message, mentions);
                if view_once {
                    message = crate::view_once::for_sending(message)?;
                }
                self.send(client, &chat, message).await
            }
            Command::SendGif {
                chat,
                source,
                caption,
                quote,
                token,
            } => {
                let result = self
                    .send_gif(client, &chat, source, (caption, Vec::new()), quote)
                    .await
                    .map_err(|error| {
                        paths::debug_log(&format!("GIF not sent: {error:#}"));
                        on_screen(&error)
                    });
                self.out.send(Event::GifSent { token, result });
                Ok(())
            }
            Command::SendContacts { chat, cards, quote } => {
                let mut message = crate::share::contacts_message(&cards);
                if let Some(quote) = quote {
                    message = self.quoting(client, &chat, &quote, message).await?;
                }
                self.send(client, &chat, message).await
            }
            Command::SendLocation { chat, place, quote } => {
                let mut message = crate::share::location_message(&place);
                if let Some(quote) = quote {
                    message = self.quoting(client, &chat, &quote, message).await?;
                }
                self.send(client, &chat, message).await
            }
            Command::React {
                chat,
                target,
                emoji,
            } => {
                let Some(stored) = self.db.message(&chat, &target)? else {
                    return Ok(());
                };
                let jid: Jid = chat.parse().context("chat id")?;
                let key = message_key(&chat, &stored);
                let reaction = {
                    let mut message = wa::Message::default();
                    message.reaction_message = MessageField::some({
                        let mut reaction = wa::message::ReactionMessage::default();
                        reaction.key = MessageField::some(key);
                        reaction.text = Some(emoji.clone());
                        reaction.sender_timestamp_ms = Some(chrono::Utc::now().timestamp_millis());
                        reaction
                    });
                    message
                };
                client
                    .send_message(jid, reaction)
                    .await
                    .context(said!("send reaction"))?;
                let me = me(client);
                self.db
                    .write(|b| b.set_reaction(&chat, &target, &me, &emoji))?;
                self.out.send(Event::Changed { chat, id: target });
                Ok(())
            }
            Command::ChatAction { chat, action } => {
                self.chat_action(client, &chat, action).await;
                Ok(())
            }
            Command::MarkRead { chat, messages } => {
                self.db.write(|b| b.clear_unread(&chat))?;
                self.out.send(Event::ChatChanged);
                // Channel updates are read here only: nothing goes out for them.
                if messages.is_empty() || ChatKind::of(&chat) == ChatKind::Channel {
                    return Ok(());
                }
                let jid: Jid = chat.parse().context("chat id")?;
                let group = ChatKind::of(&chat) == ChatKind::Group;
                let mut by_sender: std::collections::BTreeMap<String, Vec<String>> =
                    Default::default();
                for (id, sender) in messages {
                    by_sender
                        .entry(if group { sender } else { String::new() })
                        .or_default()
                        .push(id);
                }
                for (sender, ids) in by_sender {
                    let sender: Option<Jid> = if group { sender.parse().ok() } else { None };
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    client
                        .mark_as_read(&jid, sender.as_ref(), &ids)
                        .await
                        .context("read receipt")?;
                }
                Ok(())
            }
            Command::MarkPlayed { chat, id, sender } => {
                // Shown played at once, whatever the receipt does.
                if self
                    .db
                    .write(|b| b.raise_status(&chat, &id, Status::Played))?
                {
                    self.out.send(Event::Changed {
                        chat: chat.clone(),
                        id: id.clone(),
                    });
                }
                if ChatKind::of(&chat) == ChatKind::Channel {
                    return Ok(());
                }
                let jid: Jid = chat.parse().context("chat id")?;
                let sender: Option<Jid> = if ChatKind::of(&chat) == ChatKind::Group {
                    sender.parse().ok()
                } else {
                    None
                };
                client
                    .mark_as_played(&jid, sender.as_ref(), &[id.as_str()])
                    .await
                    .context("played receipt")?;
                Ok(())
            }
            Command::Typing { chat, typing } => {
                let jid: Jid = chat.parse().context("chat id")?;
                let activity = if typing {
                    ChatActivity::Typing
                } else {
                    ChatActivity::Idle
                };
                client
                    .chatstate()
                    .send(&jid, activity)
                    .await
                    .context("typing")?;
                Ok(())
            }
            Command::Avatar(jid) => {
                let bytes = self.avatar(client, &jid).await.unwrap_or_else(|error| {
                    paths::debug_log(&format!("avatar: {error:#}"));
                    None
                });
                self.out.send(Event::Avatar { jid, bytes });
                Ok(())
            }
            Command::Download { chat, id } => {
                let result = self
                    .download(client, &chat, &id)
                    .await
                    .map_err(|error| on_screen(&error));
                self.out.send(Event::Media { chat, id, result });
                Ok(())
            }
            Command::Subscribe(jid) => {
                let jid: Jid = jid.parse().context("jid")?;
                // Contacts moved to LIDs answer presence asked for their LID, where the privacy
                // token is kept; the number covers the rest.
                let lid = match client.get_lid_pn_entry(&jid).await {
                    Ok(Some(entry)) if !jid.is_lid() => {
                        format!("{}@lid", entry.lid).parse::<Jid>().ok()
                    }
                    _ => None,
                };
                if let Some(lid) = lid {
                    client.presence().subscribe(lid).await.context("presence")?;
                }
                client.presence().subscribe(jid).await.context("presence")?;
                Ok(())
            }
            Command::Available(available) => {
                let status = if available {
                    PresenceStatus::Available
                } else {
                    PresenceStatus::Unavailable
                };
                client.presence().set(status).await.context("presence")?;
                Ok(())
            }
            Command::PairPhone(phone) => {
                let phone: String = phone.chars().filter(char::is_ascii_digit).collect();
                let options = PairCodeOptions {
                    phone_number: phone,
                    ..Default::default()
                };
                match client.pair_with_code(options).await {
                    Ok(code) => self.out.send(Event::PairCode(code)),
                    Err(error) => self.out.send(Event::PairFailed(t!(
                        "Could not get a code: {error}",
                        error = error
                    ))),
                }
                Ok(())
            }
            Command::Logout => {
                let report = client.logout().await;
                paths::debug_log(&format!("logout: {report:?}"));
                Ok(())
            }
            Command::SendSticker { chat, hash, quote } => {
                self.send_sticker(client, &chat, &hash, quote).await
            }
            Command::FavoriteSticker { hash, favorite } => {
                self.favorite_sticker(client, &hash, favorite).await
            }
            Command::FetchSticker(hash) => self.fetch_sticker(client, &hash).await,
            Command::DeleteSticker(hash) => self.delete_sticker(client, &hash).await,
            Command::Status(command) => self.status_command(client, command).await,
            Command::Lists(command) => {
                self.list_command(client, command).await;
                Ok(())
            }
            Command::Pin { chat, target, pin } => {
                self.pin_command(client, &chat, &target, pin).await
            }
            Command::Voice(command) => self.voice_command(client, command).await,
            Command::Business(command) => self.business_command(client, command).await,
            Command::Channels(command) => self.channel_command(client, command).await,
            Command::Groups(command) => {
                self.groups_command(client, command).await;
                Ok(())
            }
            Command::Settings(command) => {
                self.settings_command(client, command).await;
                Ok(())
            }
            Command::Messages(command) => self.message_command(client, command).await,
            Command::StickerSound { chat, id } => {
                let result = self
                    .sticker_sound(client, &chat, &id)
                    .await
                    .map_err(|error| {
                        paths::debug_log(&format!("stickers: sound not downloaded: {error:#}"));
                        on_screen(&error)
                    });
                self.out.send(Event::StickerSound { chat, id, result });
                Ok(())
            }
            // Handled by the connection loop.
            Command::Shutdown => Ok(()),
        }
    }

    /// Makes a message (text or a file) going to `chat` a reply to a stored message, of that
    /// chat or of a group (a private reply).
    async fn quoting(
        &self,
        client: &Client,
        chat: &str,
        quoted: &Quoted,
        message: wa::Message,
    ) -> Result<wa::Message> {
        let (Some(stored), Some(raw)) = (
            self.db.message(&quoted.chat, &quoted.id)?,
            self.db.raw(&quoted.chat, &quoted.id)?,
        ) else {
            return Ok(message);
        };
        // Named as its own chat addresses its author, also when the reply goes elsewhere.
        let author = self.quoted_author(client, &quoted.chat, &stored).await;
        // Text, photo, video or document: the quote goes on whichever the message carries.
        let mut message = message;
        message.set_context_info(reply_context(&stored, &raw, author, chat));
        Ok(message)
    }

    /// The author of a quoted message as the chat addresses them, as WhatsApp Web names them:
    /// in a group that addresses its members by LID, their LID (ours for our own messages);
    /// otherwise their number, as stored.
    async fn quoted_author(&self, client: &Client, chat: &str, stored: &Message) -> String {
        let fallback = stored.sender.clone();
        if stored.sender.ends_with("@lid") || !addresses_by_lid(client, chat).await {
            return fallback;
        }
        if stored.from_me {
            return client
                .lid()
                .map(|lid| lid.to_non_ad_string())
                .unwrap_or(fallback);
        }
        lid_of(client, &stored.sender).await.unwrap_or(fallback)
    }

    /// A text and the people it mentions as `chat` addresses them: in a group that goes by LID,
    /// `@` and their LID.
    async fn addressed(
        &self,
        client: &Client,
        chat: &str,
        mut text: String,
        mut mentions: Vec<String>,
    ) -> (String, Vec<String>) {
        if mentions.is_empty() || !addresses_by_lid(client, chat).await {
            return (text, mentions);
        }
        for person in &mut mentions {
            if !person.ends_with("@lid")
                && let Some(lid) = lid_of(client, person).await
            {
                text = crate::mentions::readdress(&text, person, &lid);
                *person = lid;
            }
        }
        (text, mentions)
    }

    /// Hands the window a group's members, as chats are named, to mention them.
    async fn group_members(&self, client: &Client, chat: ChatId) {
        let Ok(group) = chat.parse::<Jid>() else {
            return;
        };
        // The library keeps the member list for sending, so this rarely asks the server.
        match client.groups().routing_info(&group).await {
            Ok(info) => {
                let mut members = Vec::with_capacity(info.participants.len());
                for person in &info.participants {
                    members.push(self.chat_key(client, person).await);
                }
                self.out.send(Event::Members { chat, members });
            }
            Err(error) => paths::debug_log(&format!("mentions: group members unknown: {error}")),
        }
    }

    /// Sends and stores a message, showing it as pending until the server takes it.
    async fn send(&self, client: &Client, chat: &str, message: wa::Message) -> Result<()> {
        let id = client.generate_message_id();
        self.send_as(client, chat, message, id).await
    }

    /// [`Self::send`] with the message id chosen beforehand.
    async fn send_as(
        &self,
        client: &Client,
        chat: &str,
        message: wa::Message,
        id: whatsapp_rust::MessageId,
    ) -> Result<()> {
        let jid: Jid = chat.parse().context("chat id")?;
        let me = me(client);
        let now = paths::now_secs() + self.clock.load(Ordering::Relaxed);
        let ts = self.db.next_time(chat, now)?;
        self.sent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string(), chat.to_owned());
        self.db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id: id.as_str(),
                sender: &me,
                push_name: None,
                from_me: true,
                ts,
                status: Status::Pending,
                raw: Some(&message),
                notice: None,
            })
        })?;
        if let Some(stored) = self.db.message(chat, id.as_str())? {
            self.out.send(Event::Message(Box::new(stored)));
        }
        self.out.send(Event::ChatChanged);
        let request = SendRequest::new(&jid, message)
            .with_options(SendOptions::default().with_message_id(id.clone()));
        let status = match client.send(request).await {
            Ok(_) => Status::Sent,
            Err(error) => {
                let kind = if jid.server == whatsapp_rust::Server::Group {
                    "group"
                } else {
                    "direct"
                };
                paths::debug_log(&format!("send failed ({kind}): {error:?}"));
                self.sent
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&id.to_string());
                Status::Failed
            }
        };
        self.db
            .write(|b| b.raise_status(chat, id.as_str(), status))?;
        self.out.send(Event::Changed {
            chat: chat.to_owned(),
            id: id.to_string(),
        });
        Ok(())
    }

    /// Sends a GIF: makes its MP4 (a copy of a seen GIF's file, a converted .gif, or an .mp4
    /// as it is), uploads it fresh and sends it to play as a GIF. The file is kept as the new
    /// message's download, so its bubble plays without fetching it back.
    async fn send_gif(
        &self,
        client: &Client,
        chat: &str,
        source: GifSource,
        (caption, mentions): (String, Vec<String>),
        quote: Option<Quoted>,
    ) -> Result<()> {
        let (mp4, converted) = match source {
            GifSource::Seen { chat, id } => (self.seen_gif_file(client, &chat, &id).await?, false),
            GifSource::File(path) if is_gif_file(&path) => {
                let target = gif_scratch_path()?;
                let (from, to) = (path.clone(), target.clone());
                let made = tokio::task::spawn_blocking(move || {
                    crate::playback::transcode::gif_to_mp4(&from, &to)
                })
                .await?;
                let made = match made {
                    Ok(made) => made,
                    Err(error) => {
                        let _ = std::fs::remove_file(&target);
                        return Err(error.context(said!("convert the GIF")));
                    }
                };
                paths::debug_log(&format!(
                    "GIF converted: {}x{}, {:.1} s",
                    made.width, made.height, made.seconds
                ));
                (target, true)
            }
            GifSource::File(path) => {
                let extension = path
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                anyhow::ensure!(
                    matches!(extension.as_str(), "mp4" | "m4v"),
                    said!("GIFs can be .gif or .mp4 files")
                );
                (path, false)
            }
        };
        let made = self.gif_message(client, &mp4, caption).await;
        let message = match made {
            Ok(message) => message,
            Err(error) => {
                if converted {
                    let _ = std::fs::remove_file(&mp4);
                }
                return Err(error);
            }
        };
        let message = match quote {
            Some(quote) => self.quoting(client, chat, &quote, message).await?,
            None => message,
        };
        let mut message = message;
        mention(&mut message, mentions);
        let id = client.generate_message_id();
        let kept = video_path(chat, id.as_str());
        if let Some(dir) = kept.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let placed = if converted {
            std::fs::rename(&mp4, &kept).or_else(|_| std::fs::copy(&mp4, &kept).map(|_| ()))
        } else {
            std::fs::copy(&mp4, &kept).map(|_| ())
        };
        if converted {
            let _ = std::fs::remove_file(&mp4);
        }
        if let Err(error) = placed {
            paths::debug_log(&format!("GIF file not kept: {error}"));
        }
        self.send_as(client, chat, message, id).await
    }

    /// A GIF's file on this computer: any downloaded copy of the same file, else the newest
    /// message carrying it, downloaded now (older ones are tried when the server lost it).
    async fn seen_gif_file(&self, client: &Client, chat: &str, id: &str) -> Result<PathBuf> {
        let mut copies = self.db.gif_copies(chat, id)?;
        if copies.is_empty() {
            copies.push((chat.to_owned(), id.to_owned()));
        }
        if let Some(path) = copies
            .iter()
            .map(|(chat, id)| video_path(chat, id))
            .find(|path| path.exists())
        {
            return Ok(path);
        }
        let mut last = None;
        for (chat, id) in copies.into_iter().take(3) {
            match self.download(client, &chat, &id).await {
                Ok(path) => {
                    self.out.send(Event::Media {
                        chat,
                        id,
                        result: Ok(path.clone()),
                    });
                    return Ok(path);
                }
                Err(error) => last = Some(error),
            }
        }
        Err(last
            .unwrap_or_else(|| anyhow::Error::new(said!("no copy of the GIF")))
            .context(said!("download the GIF")))
    }

    /// Uploads an MP4 and makes it a GIF message (length, size and thumbnail read from it).
    async fn gif_message(
        &self,
        client: &Client,
        mp4: &Path,
        caption: String,
    ) -> Result<wa::Message> {
        let probed = mp4.to_owned();
        let facts = tokio::task::spawn_blocking(move || crate::playback::video_facts(&probed))
            .await?
            .context(said!("WhatsApp plays only MP4 GIFs in H.264"))?;
        let data = tokio::fs::read(mp4).await.context(said!("read the GIF"))?;
        let upload = client
            .upload(data, MediaType::Video, Default::default())
            .await
            .context(said_upload())?;
        let mut options = VideoOptions::default();
        options.caption = Some(caption).filter(|c| !c.trim().is_empty());
        options.mimetype = Some("video/mp4".to_owned());
        options.jpeg_thumbnail = Some(facts.thumbnail);
        options.duration_seconds = Some(facts.seconds);
        options.gif_playback = Some(true);
        let mut message = media::video_message(upload, options);
        if let Some(video) = message.video_message.as_option_mut() {
            video.width = Some(facts.width);
            video.height = Some(facts.height);
        }
        Ok(message)
    }

    /// Uploads a file as the message WhatsApp shows best: photos as photos, MP4 videos phones can
    /// play as videos, anything else (everything, when `document`) as a document.
    /// Uploads a file as the message that carries it. Nothing is written to the media folder:
    /// pictures are converted in memory.
    async fn upload(
        &self,
        client: &Client,
        path: &Path,
        caption: String,
        how: Upload,
    ) -> Result<wa::Message> {
        let Upload {
            document,
            view_once,
        } = how;
        anyhow::ensure!(
            !(document && view_once),
            said!("documents cannot be sent view once")
        );
        let data = tokio::fs::read(path).await.with_context(|| {
            let file = path.display();
            said!("read {file}", file = file)
        })?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        let extension = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let caption = Some(caption).filter(|c| !c.trim().is_empty());
        let mime = mime_of(&extension);
        // A still GIF is a photo; one that cannot be read goes as a document.
        let still_gif = extension == "gif" && image::load_from_memory(&data).is_ok();
        if !document && (matches!(extension.as_str(), "jpg" | "jpeg" | "png" | "webp") || still_gif)
        {
            // A view-once photo goes without a preview: it shows only when opened.
            let thumbnail = if view_once { None } else { thumbnail(&data) };
            // WhatsApp shows photos as JPEG; convert PNG/WebP/GIF so every phone can open them.
            let data = if extension == "jpg" || extension == "jpeg" {
                data
            } else {
                to_jpeg(&data)?
            };
            let size = crate::playback::picture::dimensions(&data);
            let upload = client
                .upload(data, MediaType::Image, Default::default())
                .await
                .context(said_upload())?;
            let mut options = ImageOptions::default();
            options.caption = caption;
            options.mimetype = Some("image/jpeg".to_owned());
            options.jpeg_thumbnail = thumbnail;
            let mut message = media::image_message(upload, options);
            // Without its size every app has to guess the photo's shape until it downloads.
            if let (Some(image), Some((width, height))) =
                (message.image_message.as_option_mut(), size)
            {
                image.width = Some(width);
                image.height = Some(height);
            }
            return Ok(message);
        }
        if !document && VIDEOS.contains(&extension.as_str()) {
            // Length, size and a thumbnail, read with Media Foundation off the async threads.
            let facts = if matches!(extension.as_str(), "mp4" | "m4v") {
                let probed = path.to_owned();
                tokio::task::spawn_blocking(move || crate::playback::video_facts(&probed))
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|facts| facts)
            } else {
                Err(anyhow::anyhow!("not an MP4 file"))
            };
            match facts {
                Ok(facts) => {
                    let upload = client
                        .upload(data, MediaType::Video, Default::default())
                        .await
                        .context(said_upload())?;
                    let mut options = VideoOptions::default();
                    options.caption = caption;
                    options.mimetype = Some("video/mp4".to_owned());
                    options.jpeg_thumbnail = Some(facts.thumbnail);
                    options.duration_seconds = Some(facts.seconds);
                    let mut message = media::video_message(upload, options);
                    if let Some(video) = message.video_message.as_option_mut() {
                        video.width = Some(facts.width);
                        video.height = Some(facts.height);
                    }
                    return Ok(message);
                }
                Err(why) if view_once => {
                    paths::debug_log(&format!("view once video not sent: {why:#}"));
                    anyhow::bail!(said!(
                        "{name} cannot be sent view once: WhatsApp plays only MP4 videos in H.264",
                        name = name
                    ));
                }
                Err(why) => {
                    paths::debug_log(&format!("video sent as a document: {why:#}"));
                    #[cfg(windows)]
                    let notice = t!(
                        "{name} goes as a document: WhatsApp plays only MP4 videos in H.264",
                        name = name
                    );
                    // Reading a video's length, size and thumbnail takes Media Foundation.
                    #[cfg(not(windows))]
                    let notice = t!(
                        "{name} goes as a document: sending it as a video needs Windows",
                        name = name
                    );
                    self.out.send(Event::Notice(notice));
                }
            }
        }
        anyhow::ensure!(
            !view_once,
            said!("only photos and videos can be sent view once")
        );
        let upload = client
            .upload(data, MediaType::Document, Default::default())
            .await
            .context(said_upload())?;
        let mut options = DocumentOptions::default();
        options.file_name = Some(name.clone());
        options.title = Some(name);
        options.mimetype = Some(mime.to_owned());
        options.caption = caption;
        Ok(media::document_message(upload, options))
    }

    /// A stored message's media, downloaded into the media folder (or found there), for the
    /// person: an expired reference is taken to the phone once.
    async fn download(&self, client: &Client, chat: &str, id: &str) -> Result<PathBuf> {
        self.download_with(client, chat, id, reupload::Recovery::AskPhone)
            .await
    }

    /// [`Self::download`], saying what an expired reference gets. The better copy of a photo or
    /// video comes first; its own media when that one is not to be had any more.
    async fn download_with(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
        recovery: reupload::Recovery,
    ) -> Result<PathBuf> {
        if let Some(copy) = self.db.better_copy(chat, id)? {
            match self
                .download_file(client, chat, &copy, reupload::Recovery::CdnOnly)
                .await
            {
                Ok(path) => return Ok(path),
                Err(_) => paths::debug_log("media: an HD copy was not to be had"),
            }
        }
        self.download_file(client, chat, id, recovery).await
    }

    /// Downloads a message's own file. One download of a message runs at a time: a second one
    /// waits and then finds the file.
    async fn download_file(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
        recovery: reupload::Recovery,
    ) -> Result<PathBuf> {
        let dir = media_dir();
        std::fs::create_dir_all(&dir)?;
        let raw = self.db.raw(chat, id)?.context(said_not_stored())?;
        anyhow::ensure!(
            !raw.is_view_once(),
            said!("view once media opens only on your phone")
        );
        let base = raw.get_base_message();
        let (file, preview_side) = if base.image_message.as_option().is_some() {
            (MediaFile::Named("jpg"), Some(PHOTO_PREVIEW))
        } else if base.video_message.is_set() || base.ptv_message.is_set() {
            (MediaFile::Named("mp4"), None)
        } else if let Some(audio) = base.audio_message.as_option() {
            // Named for what it is: players (and the Linux opener's checks) go by the name.
            (
                MediaFile::Named(audio_extension(audio.mimetype.as_deref())),
                None,
            )
        } else if base.sticker_message.as_option().is_some() {
            (MediaFile::Named("webp"), Some(STICKER_PREVIEW))
        } else if let Some(doc) = base.document_message.as_option() {
            // Keep the sender's file name so "Open" shows something meaningful.
            let name = doc
                .file_name
                .clone()
                .or_else(|| doc.title.clone())
                .unwrap_or_else(|| "file".to_owned());
            (MediaFile::Document(sanitize_file_name(&name)), None)
        } else {
            anyhow::bail!(said_nothing_to_download());
        };
        let path = media_file(&dir, &media_name(chat, id), &file);
        let _turn = self.downloads.turn(chat, id).await;
        // Downloaded before (this run or an earlier one): no network.
        let preview_ready = preview_side.is_none() || preview_path(&path).exists();
        if path.exists() && preview_ready {
            return Ok(path);
        }
        // An older version's file, named by the id alone, counts when it is this message's.
        let legacy = legacy_name(id);
        let sha256 = reupload::media_of(&raw)
            .and_then(|(media, _)| media.file_sha256())
            .map(<[u8]>::to_vec);
        if let Some(sha256) = sha256.filter(|_| !legacy.is_empty()) {
            let legacy = media_file(&dir, &legacy, &file);
            let target = path.clone();
            let adopted =
                tokio::task::spawn_blocking(move || adopt(&legacy, &target, &sha256, preview_side))
                    .await?;
            match adopted {
                Ok(true) => return Ok(path),
                Err(error) if error.is::<crate::playback::picture::TooBig>() => {
                    return Err(self.picture_failed(error));
                }
                // Not this message's, or it could not be taken: download it anew.
                Ok(false) | Err(_) => {}
            }
        }
        // An expired reference is renewed by the phone once, when asked (see `reupload`).
        let bytes = self
            .download_stored(client, chat, id, &raw, recovery)
            .await?;
        // Pictures are decoded for their preview first: one that cannot be leaves no file.
        // A sticker may be a vector one (Lottie): its preview is one of its frames.
        let sticker = base.sticker_message.is_set();
        let (bytes, preview) = match preview_side {
            Some(side) => {
                let (bytes, preview) = tokio::task::spawn_blocking(move || {
                    let preview = if sticker {
                        sticker_preview_png(&bytes, side)
                    } else {
                        preview_png(&bytes, side)
                    };
                    (bytes, preview)
                })
                .await?;
                let preview = preview.map_err(|error| self.picture_failed(error))?;
                (bytes, Some(preview))
            }
            None => (bytes, None),
        };
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let part = part_path(&path);
        tokio::fs::write(&part, &bytes).await?;
        tokio::fs::rename(&part, &path).await?;
        mark_from_internet(&path);
        if let Some(preview) = preview {
            let preview_file = preview_path(&path);
            let part = part_path(&preview_file);
            tokio::fs::write(&part, &preview).await?;
            tokio::fs::rename(&part, &preview_file).await?;
        }
        Ok(path)
    }

    /// A picture that could not be decoded for its preview: one over the size limits is noted
    /// for the log's summary of media outcomes (never with the message).
    fn picture_failed(&self, error: anyhow::Error) -> anyhow::Error {
        if error.is::<crate::playback::picture::TooBig>() {
            self.note(
                "media: a picture over the size limits was not decoded".to_owned(),
                "too big",
            );
        }
        error
    }

    /// What the profile panel shows that only WhatsApp knows. Failures land in `error`, so the
    /// panel still shows what the store has.
    async fn profile(&self, client: &Client, chat: &str) -> ProfileInfo {
        let mut info = ProfileInfo {
            chat: chat.to_owned(),
            ..Default::default()
        };
        let Ok(jid) = chat.parse::<Jid>() else {
            info.error = Some(t!("Not a chat address").to_owned());
            return info;
        };
        match ChatKind::of(chat) {
            ChatKind::Group => match client.groups().fetch_metadata(&jid).await {
                Ok(mut meta) => {
                    client
                        .groups()
                        .resolve_participant_addresses(&mut meta)
                        .await;
                    info.description = meta.description.clone().filter(|d| !d.trim().is_empty());
                    info.created = meta.creation_time.map(|t| t as i64);
                    if let Some(creator) = meta.creator_pn.as_ref().or(meta.creator.as_ref()) {
                        info.creator = Some(self.chat_key(client, creator).await);
                    }
                    info.community = meta.parent_group_jid.as_ref().map(|j| j.to_non_ad_string());
                    info.announcement = meta.is_announcement;
                    let mut members = self.members_of(client, &meta).await;
                    self.send_roster(chat.to_owned(), &meta, &members);
                    // Admins first, like the phone; the window sorts the rest by name.
                    members.sort_by_key(|m| (!m.owner, !m.admin));
                    info.member_count = meta.participant_count.or(Some(members.len() as u32));
                    info.members = members;
                }
                Err(error) => info.error = Some(format!("{error}")),
            },
            ChatKind::Direct => {
                match client
                    .contacts()
                    .get_user_info(std::slice::from_ref(&jid))
                    .await
                {
                    Ok(users) => {
                        if let Some(user) = users.into_values().next() {
                            info.about = user.status.filter(|s| !s.trim().is_empty());
                            info.business = user
                                .verified_name
                                .and_then(|v| v.name)
                                .filter(|n| !n.trim().is_empty());
                        }
                    }
                    Err(error) => info.error = Some(format!("{error}")),
                }
            }
            _ => {}
        }
        match self.big_picture(client, chat, &jid).await {
            Ok(picture) => info.picture = picture.map(Arc::from),
            Err(error) => paths::debug_log(&format!("profile picture: {error:#}")),
        }
        info
    }

    /// The full-size profile picture (the list uses the small preview).
    async fn my_profile(&self, client: &Client) -> MyProfile {
        let snapshot = client.persistence_manager().get_device_snapshot();
        let mut mine = MyProfile {
            name: snapshot.push_name.clone(),
            ..Default::default()
        };
        let Some(me) = snapshot.pn.as_ref().map(Jid::to_non_ad) else {
            mine.error = Some(t!("Not linked").to_owned());
            return mine;
        };
        match client
            .contacts()
            .get_user_info(std::slice::from_ref(&me))
            .await
        {
            Ok(infos) => mine.about = infos.values().find_map(|info| info.status.clone()),
            Err(error) => mine.error = Some(format!("{error}")),
        }
        match self.big_picture(client, &me.to_string(), &me).await {
            Ok(picture) => mine.picture = picture.map(Arc::from),
            Err(error) => paths::debug_log(&format!("my picture: {error:#}")),
        }
        mine.loaded = true;
        mine
    }

    async fn edit_profile(&self, client: &Client, edit: ProfileEdit) -> Result<()> {
        let profile = client.profile();
        match edit {
            ProfileEdit::Name(name) => {
                let name = name.trim();
                anyhow::ensure!(!name.is_empty(), said!("the name cannot be empty"));
                // The phone and contacts see the presence at once; the other linked devices
                // learn it through app state, which can lag: try that part once more.
                if let whatsapp_rust::PushNameOutcome::SyncPending { source } =
                    profile.set_push_name(name).await.context(said!("name"))?
                {
                    paths::debug_log(&format!("name sync pending: {source}"));
                    if let Err(error) = profile.sync_push_name(name).await {
                        paths::debug_log(&format!("name sync failed again: {error}"));
                    }
                }
            }
            ProfileEdit::About(about) => {
                let about = about.trim();
                let step = || said!("about");
                if about.is_empty() {
                    profile.clear_text_status().await.context(step())?;
                } else {
                    profile
                        .set_text_status(about, None, whatsapp_rust::TextStatusExpiry::Never)
                        .await
                        .context(step())?;
                }
                // The classic About too: it is what the profile read answers with.
                if let Err(error) = profile.set_status_text(about).await {
                    paths::debug_log(&format!("classic about: {error}"));
                }
            }
            ProfileEdit::Picture(path) => {
                let jpeg = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                    let data = std::fs::read(&path).context(said!("read picture"))?;
                    profile_jpeg(&data)
                })
                .await??;
                profile
                    .set_profile_picture(jpeg)
                    .await
                    .context(said!("photo"))?;
                self.forget_my_avatar(client);
            }
            ProfileEdit::RemovePicture => {
                profile
                    .remove_profile_picture()
                    .await
                    .context(said!("photo"))?;
                self.forget_my_avatar(client);
            }
        }
        Ok(())
    }

    /// Drops the cached small copy of our picture so the window fetches the new one.
    fn forget_my_avatar(&self, client: &Client) {
        let snapshot = client.persistence_manager().get_device_snapshot();
        if let Some(me) = snapshot.pn.as_ref().map(|j| j.to_non_ad().to_string()) {
            let _ = std::fs::remove_file(avatar_dir().join(avatar_file(&me)));
            self.out.send(Event::Avatar {
                jid: me,
                bytes: None,
            });
        }
    }

    async fn big_picture(&self, client: &Client, chat: &str, jid: &Jid) -> Result<Option<Vec<u8>>> {
        let Some(url) = self
            .picture_url(client, chat, jid, ProfilePictureType::Full)
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(fetch_picture(client, url).await?).filter(|b| !b.is_empty()))
    }

    /// Where `jid`'s picture is, if it has one. Communities are asked the community way first:
    /// asked like a group, they answer that they have none.
    async fn picture_url(
        &self,
        client: &Client,
        chat: &str,
        jid: &Jid,
        kind: ProfilePictureType,
    ) -> Result<Option<String>> {
        let ask = |target| async move {
            client
                .pictures()
                .lookup(ProfilePictureRequest::new(target, kind))
                .await
        };
        if ChatKind::of(chat) == ChatKind::Channel {
            return self.channel_picture_url(chat);
        }
        if ChatKind::of(chat) != ChatKind::Group {
            return Ok(ask(ProfilePictureTarget::Contact(jid))
                .await?
                .into_found()
                .map(|p| p.url));
        }
        if self.db.is_community(chat).unwrap_or(false) {
            match ask(ProfilePictureTarget::Community(jid)).await {
                Ok(ProfilePictureLookup::Found(picture)) => return Ok(Some(picture.url)),
                Ok(_) => {}
                Err(error) => paths::debug_log(&format!("avatar: community route: {error:#}")),
            }
        }
        Ok(ask(ProfilePictureTarget::Group(jid))
            .await?
            .into_found()
            .map(|p| p.url))
    }

    async fn avatar(&self, client: &Client, jid: &str) -> Result<Option<Vec<u8>>> {
        let path = avatar_dir().join(avatar_file(jid));
        if let Ok(bytes) = std::fs::read(&path)
            && (!bytes.is_empty() || no_picture_is_recent(&path))
        {
            return Ok(Some(bytes).filter(|b| !b.is_empty()));
        }
        let parsed: Jid = jid.parse().context("jid")?;
        let bytes = match self
            .picture_url(client, jid, &parsed, ProfilePictureType::Preview)
            .await?
        {
            Some(url) => fetch_picture(client, url).await?,
            None => Vec::new(),
        };
        std::fs::create_dir_all(avatar_dir())?;
        // An empty file remembers "no picture" for a few days so it is not asked every launch.
        std::fs::write(&path, &bytes)?;
        Ok(Some(bytes).filter(|b| !b.is_empty()))
    }
}

async fn fetch_picture(client: &Client, url: String) -> Result<Vec<u8>> {
    let response = client
        .http_client()
        .execute(whatsapp_rust::wacore::net::HttpRequest::get(url))
        .await
        .map_err(|e| request_failed("picture download", &e))?;
    anyhow::ensure!(
        response.status_code == 200,
        "picture download: HTTP {}",
        response.status_code
    );
    Ok(response.body)
}

/// How long a "no picture" answer is believed: people add pictures later.
const NO_PICTURE_FOR: std::time::Duration = std::time::Duration::from_secs(3 * 24 * 3600);

fn no_picture_is_recent(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < NO_PICTURE_FOR)
}

/// Communities used to be asked for their picture like groups, which answers "no picture", and
/// that answer was kept: forget it once so they are asked the community way.
fn forget_community_no_pictures(db: &Db) {
    let marker = paths::data_dir().join("community-pictures-asked");
    if marker.exists() {
        return;
    }
    let mut forgotten = 0;
    for jid in db.community_jids().unwrap_or_default() {
        let path = avatar_dir().join(avatar_file(&jid));
        if std::fs::metadata(&path).is_ok_and(|m| m.len() == 0)
            && std::fs::remove_file(&path).is_ok()
        {
            forgotten += 1;
        }
    }
    paths::debug_log(&format!(
        "avatars: asking {forgotten} communities for their picture again"
    ));
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(marker, b"");
}

/// The small copy of a downloaded picture that bubbles draw; the viewer opens the full file.
pub fn preview_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{stem}.preview.png"))
}

/// Where `Ingest::download` keeps a message's file, when it is there already (downloaded by
/// this run, an earlier one or the background downloads of photos and stickers). A photo or
/// sticker counts only with its preview, which is written last. Files an older version named by
/// the id alone are not looked at here: the download checks them (see [`adopt`]).
pub fn downloaded_file(chat: &str, id: &str, body: &crate::model::Body) -> Option<PathBuf> {
    downloaded_in(&media_dir(), chat, id, body)
}

/// [`downloaded_file`] of a message or, when it is there, of its better copy.
pub fn best_file(db: &Db, message: &Message) -> Option<PathBuf> {
    let (chat, body) = (&message.chat, &message.body);
    if matches!(
        body,
        crate::model::Body::Image { .. } | crate::model::Body::Video { .. }
    ) && let Ok(Some(copy)) = db.better_copy(chat, &message.id)
        && let Some(path) = downloaded_file(chat, &copy, body)
    {
        return Some(path);
    }
    downloaded_file(chat, &message.id, body)
}

fn downloaded_in(dir: &Path, chat: &str, id: &str, body: &crate::model::Body) -> Option<PathBuf> {
    let (file, preview_side) = MediaFile::of_body(body)?;
    let path = media_file(dir, &media_name(chat, id), &file);
    let preview_ready = preview_side.is_none() || preview_path(&path).is_file();
    (path.is_file() && preview_ready).then_some(path)
}

/// A downloaded photo's (or sticker's) file, when both it and its preview are on disk.
pub fn stored_picture(chat: &str, id: &str, sticker: bool) -> Option<PathBuf> {
    let extension = if sticker { "webp" } else { "jpg" };
    let path = media_file(
        &media_dir(),
        &media_name(chat, id),
        &MediaFile::Named(extension),
    );
    (path.is_file() && preview_path(&path).is_file()).then_some(path)
}

/// Where a file is written before it takes its name, so nothing ever reads half of it.
fn part_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    path.with_file_name(name)
}

/// The small PNG bubbles draw for a picture, at most `side` wide and tall. The picture is
/// decoded under the limits for pictures from others: one over them fails with
/// [`crate::playback::picture::TooBig`].
pub(crate) fn preview_png(bytes: &[u8], side: u32) -> Result<Vec<u8>> {
    let image = crate::playback::picture::decode(bytes)?;
    let small = if image.width() > side || image.height() > side {
        image.thumbnail(side, side)
    } else {
        image
    };
    let mut png = std::io::Cursor::new(Vec::new());
    small
        .write_to(&mut png, image::ImageFormat::Png)
        .context(said_save_preview())?;
    Ok(png.into_inner())
}

/// [`preview_png`] for a sticker, which may also be a vector one (WhatsApp's `.was`, Lottie): a
/// frame of it is drawn.
pub(crate) fn sticker_preview_png(bytes: &[u8], side: u32) -> Result<Vec<u8>> {
    if crate::playback::lottie::is_vector(&bytes[..bytes.len().min(64)]) {
        return crate::playback::lottie::still_png(bytes, side).map_err(anyhow::Error::msg);
    }
    preview_png(bytes, side)
}

/// The step of keeping a picture's preview, for an error.
fn said_save_preview() -> Said {
    said!("save preview")
}

/// Writes [`preview_png`] to `path`, whole or not at all.
pub(crate) fn write_preview(bytes: &[u8], side: u32, path: &Path) -> Result<()> {
    let png = preview_png(bytes, side)?;
    let part = part_path(path);
    std::fs::write(&part, png).context(said_save_preview())?;
    std::fs::rename(&part, path).context(said_save_preview())?;
    Ok(())
}

pub fn avatar_file(jid: &str) -> String {
    let safe: String = jid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{safe}.jpg")
}

fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        // Invisible format characters (right-to-left overrides and the like) can make
        // "invoice\u{202E}fdp.exe" read as "invoiceexe.pdf"; they go.
        .filter(|c| !is_format_char(*c))
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_owned();
    if cleaned.is_empty() {
        "file".to_owned()
    } else {
        cleaned.chars().take(120).collect()
    }
}

fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// Marks a downloaded file as coming from the internet (Mark of the Web), so Windows warns before
/// running it and Office opens it in Protected View.
fn is_gif_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
}

/// A new file name for a GIF being converted, in a temporary folder.
fn gif_scratch_path() -> Result<PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join("chigosapp-gifs");
    std::fs::create_dir_all(&dir)?;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(dir.join(format!("{}-{n}.mp4", std::process::id())))
}

/// Marks a file as downloaded from the internet, so the system treats it as such when it is
/// opened: Windows' mark of the web (Office opens it in Protected View, SmartScreen checks
/// programs) and macOS' quarantine (Gatekeeper checks it). Linux has no such mark; opening a
/// file there checks its content instead (`crate::app::open_file`).
pub(crate) fn mark_from_internet(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(PathBuf::from(stream), "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(target_os = "macos")]
    if let Err(error) = quarantine(path) {
        crate::paths::debug_log(&format!("could not quarantine a download: {error}"));
    }
}

/// Sets macOS' `com.apple.quarantine` attribute as browsers do ("downloaded, not yet approved",
/// the time, the app), unless the file already carries one: a copy of a marked file, or one
/// the person already approved, keeps its own.
#[cfg(target_os = "macos")]
fn quarantine(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{seconds:08x};Chigosapp;");
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: both strings are NUL-terminated and live across the call; `value` is read for
    // `value.len()` bytes only.
    let done = unsafe {
        libc::setxattr(
            path.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_CREATE | libc::XATTR_NOFOLLOW,
        )
    };
    if done == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::EEXIST) {
        return Ok(());
    }
    Err(error)
}

/// The edited content inside an edit, whichever wrapper carried it.
fn edited_message(message: &wa::Message) -> wa::Message {
    message
        .get_base_message()
        .protocol_message
        .as_option()
        .and_then(|p| p.edited_message.as_option())
        .map(|m| m.get_base_message().clone())
        .unwrap_or_default()
}

/// Whether a chat is a group that addresses its members by LID.
async fn addresses_by_lid(client: &Client, chat: &str) -> bool {
    if ChatKind::of(chat) != ChatKind::Group {
        return false;
    }
    let Ok(group) = chat.parse::<Jid>() else {
        return false;
    };
    client
        .groups()
        .routing_info(&group)
        .await
        .is_ok_and(|info| {
            info.addressing_mode == whatsapp_rust::wacore::types::message::AddressingMode::Lid
        })
}

/// The LID of someone known by number.
async fn lid_of(client: &Client, number: &str) -> Option<String> {
    let number = number.parse::<Jid>().ok()?;
    match client.get_lid_pn_entry(&number).await {
        Ok(Some(entry)) => Some(format!("{}@lid", entry.lid)),
        _ => None,
    }
}

/// Marks the people a message's text mentions, beside the quote it may carry.
fn mention(message: &mut wa::Message, people: Vec<String>) {
    if people.is_empty() {
        return;
    }
    let mut context = message.context_info().cloned().unwrap_or_default();
    context.mentioned_jid = people;
    message.set_context_info(context);
}

/// A reply's quote: the quoted message's id, its author (`author`, as the chat addresses them)
/// and its content as it reads now (an edit applied), without its own quotes and mentions. A
/// reply going to another chat (`to`) than the quoted message's also names that one.
fn reply_context(stored: &Message, raw: &wa::Message, author: String, to: &str) -> wa::ContextInfo {
    let mut context = wa::ContextInfo::default();
    context.stanza_id = Some(stored.id.clone());
    context.participant = Some(author);
    if stored.chat != to {
        context.remote_jid = Some(stored.chat.clone());
    }
    context.quoted_message =
        MessageField::from_box(crate::edits::current_content(stored, raw).prepare_for_quote());
    context
}

fn message_key(chat: &str, message: &Message) -> wa::MessageKey {
    let mut key = wa::MessageKey::default();
    key.remote_jid = Some(chat.to_owned());
    key.from_me = Some(message.from_me);
    key.id = Some(message.id.clone());
    if ChatKind::of(chat) == ChatKind::Group && !message.from_me {
        key.participant = Some(message.sender.clone());
    }
    key
}

/// Seconds, from a value WhatsApp may give in seconds or milliseconds; -1 for "forever".
fn normalize_mute(value: i64) -> i64 {
    if !(0..=100_000_000_000_000).contains(&value) {
        -1
    } else if value > 100_000_000_000 {
        value / 1000
    } else {
        value
    }
}

/// Video kinds: MP4s that phones can play go as videos, the rest as documents (with a notice).
pub const VIDEOS: &[&str] = &["mp4", "m4v", "mov", "3gp", "mkv", "webm", "avi", "wmv"];

fn mime_of(extension: &str) -> &'static str {
    match extension {
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "txt" => "text/plain",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "3gp" => "video/3gpp",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "wmv" => "video/x-ms-wmv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "application/octet-stream",
    }
}

/// A small JPEG preview, like the one phones attach, so the photo shows before it downloads.
fn thumbnail(data: &[u8]) -> Option<Vec<u8>> {
    let image = crate::playback::picture::decode_own(data).ok()?;
    let small = image.thumbnail(96, 96).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 60)
        .encode_image(&small)
        .ok()?;
    Some(out.into_inner())
}

fn to_jpeg(data: &[u8]) -> Result<Vec<u8>> {
    let picture = crate::playback::picture::decode_own(data).context(said_decode_picture())?;
    encode_jpeg(&picture)
}

/// The step of reading a picture's pixels, for an error.
fn said_decode_picture() -> Said {
    said!("decode picture")
}

/// A profile photo: the picture's centre square at most 640 px wide, as the phone sends it.
fn profile_jpeg(data: &[u8]) -> Result<Vec<u8>> {
    let picture = crate::playback::picture::decode_own(data).context(said_decode_picture())?;
    let side = picture.width().min(picture.height());
    anyhow::ensure!(side > 0, said!("the picture is empty"));
    let square = picture.crop_imm(
        (picture.width() - side) / 2,
        (picture.height() - side) / 2,
        side,
        side,
    );
    let square = if side > 640 {
        square.resize_exact(640, 640, image::imageops::FilterType::Lanczos3)
    } else {
        square
    };
    encode_jpeg(&square)
}

fn encode_jpeg(picture: &image::DynamicImage) -> Result<Vec<u8>> {
    // JPEG has no transparency: see-through parts turn white, as on the phone, not black.
    let image = if picture.color().has_alpha() {
        let rgba = picture.to_rgba8();
        let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
        for (out, pixel) in rgb.pixels_mut().zip(rgba.pixels()) {
            let alpha = u32::from(pixel[3]);
            for c in 0..3 {
                out[c] = ((u32::from(pixel[c]) * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
        }
        rgb
    } else {
        picture.to_rgb8()
    };
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88).encode_image(&image)?;
    Ok(out.into_inner())
}

/// Stores one history sync chunk. Returns how many messages were new.
pub fn store_history(db: &Db, history: &wa::HistorySync, me: &str) -> Result<usize> {
    db.write(|b| {
        for mapping in &history.phone_number_to_lid_mappings {
            if let (Some(lid), Some(pn)) = (&mapping.lid_jid, &mapping.pn_jid) {
                b.set_alias(&bare_jid(lid), &bare_jid(pn))?;
            }
        }
        for pushname in &history.pushnames {
            if let (Some(id), Some(name)) = (&pushname.id, &pushname.pushname)
                && !name.is_empty()
            {
                b.set_push_name(&bare_jid(id), name)?;
            }
        }
        // Statuses go to a table of their own, never into the chats.
        status::store_history(b, history, me, paths::now_secs())?;
        let mut count = 0;
        for conversation in &history.conversations {
            let mut chat = bare_jid(&conversation.id);
            if chat.ends_with("@lid") {
                if let Some(pn) = conversation.pn_jid.as_deref() {
                    let pn = bare_jid(pn);
                    b.set_alias(&chat, &pn)?;
                    chat = pn;
                } else if let Some(pn) = b.alias(&chat)? {
                    chat = pn;
                }
            }
            if chat == "status@broadcast" || chat.is_empty() {
                continue;
            }
            let group = ChatKind::of(&chat) == ChatKind::Group;
            for item in &conversation.messages {
                let Some(info) = item.message.as_option() else {
                    continue;
                };
                let Some(key) = info.key.as_option() else {
                    continue;
                };
                let Some(id) = key.id.as_deref() else {
                    continue;
                };
                let from_me = key.from_me.unwrap_or(false);
                let sender = if from_me {
                    me.to_owned()
                } else if group {
                    bare_jid(
                        key.participant
                            .as_deref()
                            .or(info.participant.as_deref())
                            .unwrap_or(&chat),
                    )
                } else {
                    chat.clone()
                };
                let ts = info.message_timestamp.unwrap_or(0) as i64;
                let push_name = info.push_name.as_deref().filter(|n| !n.is_empty());
                if let Some(name) = push_name
                    && !from_me
                {
                    b.set_push_name(&sender, name)?;
                }
                let status = if from_me {
                    convert::history_status(info.status)
                } else {
                    Status::None
                };
                match info.message.as_option() {
                    Some(message) => match convert::parse(message) {
                        Parsed::Content { .. } => {
                            let raw = crate::view_once::storable(message);
                            let stored = Stored {
                                chat: &chat,
                                id,
                                sender: &sender,
                                push_name,
                                from_me,
                                ts,
                                status,
                                raw: Some(&*raw),
                                notice: None,
                            };
                            if let Some(copy) = crate::copies::of(message)
                                && b.add_copy(&stored, &copy)?
                            {
                                continue;
                            }
                            if b.insert_message(&stored)? {
                                count += 1;
                            }
                        }
                        Parsed::Reaction { target, emoji } => {
                            b.set_reaction(&chat, &target, &sender, &emoji)?
                        }
                        Parsed::Edit { target, .. } => {
                            if b.may_change(&chat, &target, &sender, from_me)? {
                                b.set_edit(&chat, &target, &edited_message(message))?;
                            }
                        }
                        Parsed::Revoke { target } => {
                            if b.may_change(&chat, &target, &sender, from_me)? {
                                b.set_deleted(&chat, &target)?;
                            }
                        }
                        Parsed::Ignore => {}
                    },
                    None => {
                        if let Some(notice) = convert::stub_notice(
                            info.message_stub_type,
                            &info.message_stub_parameters,
                            &sender,
                        ) {
                            b.insert_message(&Stored {
                                chat: &chat,
                                id,
                                sender: &sender,
                                push_name: None,
                                from_me,
                                ts,
                                status: Status::None,
                                raw: None,
                                notice: Some(&notice),
                            })?;
                        }
                    }
                }
                pins::store_history_pins(b, &chat, &sender, me, info)?;
                message_actions::store_history_star(b, &chat, id, info)?;
                for reaction in &info.reactions {
                    let Some(rkey) = reaction.key.as_option() else {
                        continue;
                    };
                    let who = if rkey.from_me.unwrap_or(false) {
                        me.to_owned()
                    } else {
                        bare_jid(
                            rkey.participant
                                .as_deref()
                                .or(rkey.remote_jid.as_deref())
                                .unwrap_or_default(),
                        )
                    };
                    let emoji = reaction.text.clone().unwrap_or_default();
                    b.set_reaction(&chat, id, &who, &emoji)?;
                }
            }
            // History names a conversation for every contact; one with nothing in it is not a
            // chat yet (groups are, even empty).
            if !group && !b.has_messages(&chat)? {
                continue;
            }
            let name = conversation
                .name
                .clone()
                .or_else(|| conversation.display_name.clone())
                .filter(|n| !n.is_empty());
            b.upsert_chat(&ChatMeta {
                id: chat.clone(),
                name,
                last_ts: conversation
                    .conversation_timestamp
                    .or(conversation.last_msg_timestamp)
                    .unwrap_or(0) as i64,
                unread: conversation.unread_count.unwrap_or(0),
                pinned: conversation.pinned.unwrap_or(0) > 0,
                archived: conversation.archived.unwrap_or(false),
                muted_until: conversation
                    .mute_end_time
                    .map(|t| normalize_mute(t as i64))
                    .unwrap_or(0),
                locked: conversation.locked.unwrap_or(false),
            })?;
        }
        b.merge_known_aliases()?;
        Ok(count)
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_reply_quotes_the_id_the_author_and_the_message_as_it_reads_now() {
        use whatsapp_rust::prelude::{MessageBuilderExt, MessageExt};
        use whatsapp_rust::waproto::whatsapp as wa;

        use crate::model::{Body, Message, Status};

        let mut stored = Message {
            chat: "120363000000000001@g.us".to_owned(),
            id: "3EB0QUOTED".to_owned(),
            sender: "5491111111111@s.whatsapp.net".to_owned(),
            push_name: None,
            from_me: false,
            ts: 1_800_000_000,
            body: Body::Text("nos vemos a las 10".to_owned()),
            status: Status::None,
            quote: None,
            reactions: Vec::new(),
            edited: false,
            forwarded: false,
            forwarded_many: false,
            mentions: Vec::new(),
            link: None,
        };
        // What it said first, itself a reply.
        let mut raw = wa::Message::text("nos vemos a las 9");
        let mut earlier = wa::ContextInfo::default();
        earlier.stanza_id = Some("3EB0OLDER".to_owned());
        raw.set_context_info(earlier);

        let author = "100000000000001@lid".to_owned();
        let context = crate::session::reply_context(&stored, &raw, author.clone(), &stored.chat);
        assert_eq!(context.remote_jid, None, "a reply in the same chat");
        assert_eq!(context.stanza_id.as_deref(), Some("3EB0QUOTED"));
        assert_eq!(context.participant.as_deref(), Some(author.as_str()));
        let quoted = context
            .quoted_message
            .as_option()
            .expect("the quoted message");
        assert_eq!(quoted.text_content(), Some("nos vemos a las 9"));
        assert!(
            quoted
                .extended_text_message
                .as_option()
                .and_then(|text| text.context_info.as_option())
                .is_none_or(|earlier| earlier.stanza_id.is_none()),
            "a quote carries no quote of its own"
        );

        // Edited since: the quote carries what it says now.
        stored.edited = true;
        let context = crate::session::reply_context(&stored, &raw, author, &stored.chat);
        let quoted = context
            .quoted_message
            .as_option()
            .expect("the quoted message");
        assert_eq!(quoted.text_content(), Some("nos vemos a las 10"));

        // Answered in private, in its author's chat: the quote names the group it is in.
        let author = "100000000000001@lid".to_owned();
        let to = "5491111111111@s.whatsapp.net";
        let private = crate::session::reply_context(&stored, &raw, author.clone(), to);
        assert_eq!(private.remote_jid.as_deref(), Some(stored.chat.as_str()));
        assert_eq!(private.participant.as_deref(), Some(author.as_str()));
        let mut reply = wa::Message::text("te contesto por acá");
        reply.set_context_info(private);
        match crate::convert::parse(&reply) {
            crate::convert::Parsed::Content {
                quote: Some(quote), ..
            } => {
                assert_eq!(quote.id, "3EB0QUOTED");
                assert_eq!(quote.chat.as_deref(), Some(stored.chat.as_str()));
            }
            other => panic!("no quote: {other:?}"),
        }

        // A reply in a text: the text becomes an extended one that carries the quote.
        let mut reply = wa::Message::text("dale");
        reply.set_context_info(context);
        let text = reply.extended_text_message.as_option().expect("extended");
        assert_eq!(text.text.as_deref(), Some("dale"));
        assert_eq!(
            text.context_info
                .as_option()
                .and_then(|c| c.stanza_id.as_deref()),
            Some("3EB0QUOTED")
        );
        assert!(reply.conversation.is_none());
    }

    #[test]
    fn a_failed_request_never_repeats_its_address() {
        use whatsapp_rust::wacore::net::HttpError;
        let address = "https://mmg.example/pps/x?auth=SECRET-TOKEN&token=abc";
        let failed = HttpError::adapter(std::io::Error::other(format!("bad uri: {address}")));
        let text = format!(
            "{:#}",
            crate::session::request_failed("cover upload", &failed)
        );
        assert_eq!(text, "cover upload: the request failed");
        let slow = HttpError::timeout(std::io::Error::other(address));
        let text = format!(
            "{:#}",
            crate::session::request_failed("cover upload", &slow)
        );
        assert!(
            !text.contains("SECRET") && !text.contains("auth="),
            "{text}"
        );
        assert!(text.contains("timed out"));
    }

    #[test]
    fn audio_files_are_named_for_their_type() {
        use super::audio_extension;
        assert_eq!(audio_extension(Some("audio/ogg; codecs=opus")), "ogg");
        assert_eq!(audio_extension(Some("audio/mpeg")), "mp3");
        assert_eq!(audio_extension(Some("audio/mp4")), "m4a");
        assert_eq!(audio_extension(Some("Audio/AAC")), "aac");
        assert_eq!(audio_extension(Some("audio/wav")), "wav");
        assert_eq!(audio_extension(None), "ogg");
    }

    #[test]
    fn media_files_are_named_by_chat_and_id() {
        use super::{MediaFile, media_file, media_name};
        let (person, group) = ("5491111111111@s.whatsapp.net", "120363000000000001@g.us");
        // Senders pick ids: the same one in two chats names two files.
        let (a, b) = (media_name(person, "3EB0ABC"), media_name(group, "3EB0ABC"));
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(a, media_name(person, "3EB0ABC"));
        // Nor do ids that only differ in what the old names dropped.
        assert_ne!(
            media_name(person, "3EB0-ABC"),
            media_name(person, "3EB0ABC")
        );
        let dir = std::path::Path::new("media");
        let photo = MediaFile::Named("jpg");
        assert_ne!(media_file(dir, &a, &photo), media_file(dir, &b, &photo));
        let document = MediaFile::Document("report.pdf".to_owned());
        assert_ne!(
            media_file(dir, &a, &document).parent(),
            media_file(dir, &b, &document).parent()
        );
    }

    #[test]
    fn an_old_file_is_reused_only_when_it_is_the_messages() {
        use sha2::{Digest, Sha256};

        use super::{
            MediaFile, adopt, downloaded_in, legacy_name, media_file, media_name, preview_path,
        };
        use crate::model::Body;
        let png = |color: [u8; 4]| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(8, 6, image::Rgba(color))
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let dir = std::env::temp_dir().join(format!("chigosapp-adopt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (chat, other, id) = (
            "5491111111111@s.whatsapp.net",
            "120363000000000001@g.us",
            "3EB0ABC",
        );
        let photo = MediaFile::Named("jpg");
        let ours = png([10, 200, 30, 255]);
        let sha = Sha256::digest(&ours).to_vec();
        let legacy = media_file(&dir, &legacy_name(id), &photo);
        let path = media_file(&dir, &media_name(chat, id), &photo);
        let body = Body::Image {
            caption: None,
            thumb: None,
            width: 8,
            height: 6,
        };

        // Another chat's message with the same id left its photo under the old name.
        std::fs::write(&legacy, png([250, 0, 0, 255])).unwrap();
        assert!(!adopt(&legacy, &path, &sha, Some(480)).unwrap());
        assert!(!path.exists());
        assert_eq!(downloaded_in(&dir, chat, id, &body), None);

        // This message's own file is taken under the new name, with a preview; the old name
        // stays.
        std::fs::write(&legacy, &ours).unwrap();
        assert!(adopt(&legacy, &path, &sha, Some(480)).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), ours);
        assert!(preview_path(&path).is_file());
        assert!(legacy.is_file());
        assert_eq!(downloaded_in(&dir, chat, id, &body), Some(path));
        // The other chat's message with the same id does not see it.
        assert_eq!(downloaded_in(&dir, other, id, &body), None);
        // Without a hash to check, nothing is taken.
        let elsewhere = media_file(&dir, &media_name(other, id), &photo);
        assert!(!adopt(&legacy, &elsewhere, &[], Some(480)).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_photos_are_the_centre_square_at_most_640_px() {
        let picture = |w: u32, h: u32| {
            let image = image::RgbaImage::from_fn(w, h, |x, _| {
                // Red in the middle third, blue at the sides: the crop must keep the middle.
                if x > w / 3 && x < 2 * w / 3 {
                    image::Rgba([255, 0, 0, 255])
                } else {
                    image::Rgba([0, 0, 255, 255])
                }
            });
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(image)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let big =
            image::load_from_memory(&super::profile_jpeg(&picture(3000, 1500)).unwrap()).unwrap();
        assert_eq!((big.width(), big.height()), (640, 640));
        let middle = big.to_rgb8().get_pixel(320, 320).0;
        assert!(
            middle[0] > 200 && middle[2] < 60,
            "kept the middle: {middle:?}"
        );
        let small =
            image::load_from_memory(&super::profile_jpeg(&picture(500, 300)).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (300, 300));
    }
    #[cfg(windows)]
    use crate::session::mark_from_internet;
    use crate::session::sanitize_file_name;

    #[cfg(windows)]
    #[test]
    fn downloads_carry_the_mark_of_the_web() {
        let path = std::env::temp_dir().join("chigosapp-motw-test.txt");
        std::fs::write(&path, "x").unwrap();
        mark_from_internet(&path);
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let mark = std::fs::read_to_string(std::path::PathBuf::from(stream)).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(mark.contains("ZoneId=3"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn downloads_are_quarantined() {
        let path = std::env::temp_dir().join(format!(
            "chigosapp-quarantine-test-{}.txt",
            std::process::id()
        ));
        std::fs::write(&path, "x").unwrap();
        crate::session::mark_from_internet(&path);
        // A second mark leaves the first (and anything Gatekeeper added to it) alone.
        crate::session::mark_from_internet(&path);
        let shown = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&path)
            .output()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        let mark = String::from_utf8_lossy(&shown.stdout);
        assert!(mark.starts_with("0081;"), "{mark}");
        assert!(mark.trim_end().ends_with(";Chigosapp;"), "{mark}");
    }

    #[test]
    fn file_names_lose_disguising_characters() {
        assert_eq!(
            sanitize_file_name("invoice\u{202E}fdp.exe"),
            "invoicefdp.exe"
        );
        assert_eq!(sanitize_file_name("..\\..\\evil.txt"), "_.._evil.txt");
        assert_eq!(sanitize_file_name("Q1 report.pdf"), "Q1 report.pdf");
        assert_eq!(sanitize_file_name("\u{200B}"), "file");
    }

    #[test]
    fn a_nameless_document_is_found_under_its_downloads_name() {
        use crate::model::Body;
        use crate::session::MediaFile;
        let document = |name: String| Body::Document {
            name,
            size: 1,
            caption: None,
            thumb: None,
            pages: 0,
        };
        // A composed name ("Document" in the interface's language) is "file" on disk, as the
        // download names it.
        let composed = format!("{}[{{\"t\":\"Document\"}}]", crate::i18n::MARK);
        assert_eq!(
            MediaFile::of_body(&document(composed)),
            Some((MediaFile::Document("file".to_owned()), None))
        );
        assert_eq!(
            MediaFile::of_body(&document("Q1 report.pdf".to_owned())),
            Some((MediaFile::Document("Q1 report.pdf".to_owned()), None))
        );
    }
}
