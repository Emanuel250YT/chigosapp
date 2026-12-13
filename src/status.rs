//! Status updates (WhatsApp's stories): what one shows, which are still up (24 hours after they
//! were posted), how the Status pane groups and orders them, the viewer's place among them, and
//! where their downloads are kept. They are not chat messages: they have a table of their own
//! (`crate::db::status`), arrive through `crate::session::status`, and are drawn by
//! `crate::ui::status`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::waproto::protobuf::Enumeration;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Media};
use crate::convert::{Parsed, parse};
use crate::paths;
use crate::session::{Command, StatusCommand, StatusEvent};

/// The chat statuses are posted to.
pub const CHAT: &str = "status@broadcast";

/// How long a status stays up after it was posted.
pub const LIFETIME: i64 = 24 * 3600;

/// How long a photo (and anything that is not a video) is shown, in seconds.
pub const SHOWN_FOR: f32 = 5.0;

/// What a status is, as the pane and the viewer draw it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    Text,
    #[default]
    Other,
}

impl Kind {
    pub fn code(self) -> i64 {
        match self {
            Kind::Image => 1,
            Kind::Video => 2,
            Kind::Text => 3,
            Kind::Other => 0,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Kind::Image,
            2 => Kind::Video,
            3 => Kind::Text,
            _ => Kind::Other,
        }
    }
}

/// What a status shows, read from its protocol message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub kind: Kind,
    /// A photo's or a video's caption, a text status's text, or what another kind is.
    pub text: Option<String>,
    /// A text status's background colour, as ARGB.
    pub background: Option<u32>,
    /// A text status's text colour, as ARGB.
    pub text_color: Option<u32>,
    /// A text status's font (WhatsApp's `ExtendedTextMessage.FontType`).
    pub font: Option<i32>,
}

/// What a status message shows; `None` for messages that are not a status to show (a deletion,
/// a reaction, key shares).
pub fn content_of(message: &wa::Message) -> Option<Content> {
    let Parsed::Content { body, .. } = parse(message) else {
        return None;
    };
    let base = message.get_base_message();
    // What people wrote: never read as a phrase of the app's own (see `crate::i18n::literal`).
    let written =
        |text: &str| Some(crate::i18n::literal(text).to_owned()).filter(|t| !t.trim().is_empty());
    let some = |text: &Option<String>| text.as_deref().and_then(written);
    if let Some(image) = base.image_message.as_option() {
        return Some(Content {
            kind: Kind::Image,
            text: some(&image.caption),
            ..Default::default()
        });
    }
    if let Some(video) = base.video_message.as_option() {
        return Some(Content {
            kind: Kind::Video,
            text: some(&video.caption),
            ..Default::default()
        });
    }
    if let Some(ext) = base.extended_text_message.as_option() {
        return Some(Content {
            kind: Kind::Text,
            text: some(&ext.text),
            background: ext.background_argb,
            text_color: ext.text_argb,
            font: ext.font.map(|font| font.to_i32()),
        });
    }
    if let Some(text) = base.conversation.as_deref() {
        return Some(Content {
            kind: Kind::Text,
            text: written(text),
            ..Default::default()
        });
    }
    // Kept in the store, so in no language: shown through `crate::i18n::shown`.
    Some(Content {
        kind: Kind::Other,
        text: Some(body.stored_summary()),
        ..Default::default()
    })
}

/// One status update as the window shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    pub id: String,
    /// Who posted it: the contact's number JID when known (a LID otherwise), as chats are keyed.
    pub sender: String,
    /// Who posted it as the update named them (number or LID): the view receipt's participant.
    pub participant: String,
    pub from_me: bool,
    /// When it was posted, Unix seconds.
    pub ts: i64,
    pub content: Content,
    /// The small JPEG a photo or video status carries, shown until the file is downloaded.
    pub thumb: Option<Arc<[u8]>>,
    /// A video's length.
    pub seconds: u32,
    pub width: u32,
    pub height: u32,
    pub viewed: bool,
    /// Its poster's updates are muted (here or on the phone).
    pub muted: bool,
}

impl Update {
    /// Still up at `now`.
    pub fn live(&self, now: i64) -> bool {
        self.ts > now - LIFETIME
    }

    /// Whether it waits to be seen: someone else's, not viewed yet.
    pub fn unviewed(&self) -> bool {
        !self.from_me && !self.viewed
    }

    /// Fills in what only the protocol message holds: the thumbnail, a video's length, the
    /// picture's size.
    pub fn with_media_facts(mut self, message: &wa::Message) -> Self {
        let base = message.get_base_message();
        if let Some(image) = base.image_message.as_option() {
            self.thumb = image.jpeg_thumbnail.as_deref().map(Arc::from);
            self.width = image.width.unwrap_or(0);
            self.height = image.height.unwrap_or(0);
        } else if let Some(video) = base.video_message.as_option() {
            self.thumb = video.jpeg_thumbnail.as_deref().map(Arc::from);
            self.seconds = video.seconds.unwrap_or(0);
            self.width = video.width.unwrap_or(0);
            self.height = video.height.unwrap_or(0);
        }
        self
    }

    /// How long the viewer shows it when it is not a video (videos play to their end). Long
    /// texts stay a little longer.
    pub fn shown_for(&self) -> f32 {
        match self.content.kind {
            Kind::Text => {
                let chars = self
                    .content
                    .text
                    .as_deref()
                    .map_or(0, |t| crate::i18n::shown(t).chars().count());
                (SHOWN_FOR + chars as f32 / 40.0).min(10.0)
            }
            _ => SHOWN_FOR,
        }
    }
}

/// One person's live statuses, oldest first.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub sender: String,
    pub updates: Vec<Update>,
}

impl Group {
    /// When the newest one was posted.
    pub fn newest(&self) -> i64 {
        self.updates.iter().map(|u| u.ts).max().unwrap_or(0)
    }

    pub fn unviewed(&self) -> usize {
        self.updates.iter().filter(|u| u.unviewed()).count()
    }

    /// Where the viewer starts: the oldest one not seen yet, else the first.
    pub fn start(&self) -> usize {
        self.updates.iter().position(Update::unviewed).unwrap_or(0)
    }
}

/// The Status pane's sections.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sections {
    /// Our own statuses, posted from the phone.
    pub mine: Option<Group>,
    /// People with updates not seen yet, the newest update first.
    pub recent: Vec<Group>,
    /// People whose updates were all seen, the newest update first.
    pub viewed: Vec<Group>,
    /// People whose updates are muted, seen or not, the newest update first.
    pub muted: Vec<Group>,
}

impl Sections {
    pub fn group(&self, sender: &str) -> Option<&Group> {
        self.mine
            .iter()
            .chain(&self.recent)
            .chain(&self.viewed)
            .chain(&self.muted)
            .find(|g| g.sender == sender)
    }

    /// Everyone else's groups in the pane's order: recent, viewed, then muted.
    pub fn others(&self) -> impl Iterator<Item = &Group> {
        self.recent.iter().chain(&self.viewed).chain(&self.muted)
    }
}

/// Groups the live updates by who posted them, in the pane's order.
pub fn sections(updates: &[Update], now: i64) -> Sections {
    let mut mine: Vec<Update> = Vec::new();
    let mut by_sender: HashMap<&str, Vec<Update>> = HashMap::new();
    for update in updates.iter().filter(|u| u.live(now)) {
        if update.from_me {
            mine.push(update.clone());
        } else {
            by_sender
                .entry(update.sender.as_str())
                .or_default()
                .push(update.clone());
        }
    }
    let mut sections = Sections::default();
    if !mine.is_empty() {
        mine.sort_by_key(|u| u.ts);
        sections.mine = Some(Group {
            sender: mine[0].sender.clone(),
            updates: mine,
        });
    }
    for (sender, mut updates) in by_sender {
        updates.sort_by_key(|u| u.ts);
        let group = Group {
            sender: sender.to_owned(),
            updates,
        };
        if group.updates.iter().any(|u| u.muted) {
            sections.muted.push(group);
        } else if group.unviewed() > 0 {
            sections.recent.push(group);
        } else {
            sections.viewed.push(group);
        }
    }
    for list in [
        &mut sections.recent,
        &mut sections.viewed,
        &mut sections.muted,
    ] {
        list.sort_by(|a, b| b.newest().cmp(&a.newest()).then(a.sender.cmp(&b.sender)));
    }
    sections
}

/// One person's live updates for the ring around their picture, oldest first: `true` for each
/// one not seen yet. Empty when they have none, are muted (or for our own).
pub fn ring_of(updates: &[Update], sender: &str, now: i64) -> Vec<bool> {
    let mut theirs: Vec<(i64, bool)> = updates
        .iter()
        .filter(|u| !u.from_me && !u.muted && u.sender == sender && u.live(now))
        .map(|u| (u.ts, u.unviewed()))
        .collect();
    theirs.sort_by_key(|(ts, _)| *ts);
    theirs.into_iter().map(|(_, unseen)| unseen).collect()
}

/// Whether anyone's update waits to be seen (muted people's aside): the dot on the Status
/// button.
pub fn has_unviewed(updates: &[Update], now: i64) -> bool {
    updates
        .iter()
        .any(|u| u.unviewed() && !u.muted && u.live(now))
}

/// "Just now", "5 minutes ago", "3 hours ago".
pub fn ago(ts: i64, now: i64) -> String {
    let seconds = (now - ts).max(0);
    if seconds < 60 {
        t!("Just now").to_owned()
    } else if seconds < 3600 {
        tn!("{n} minute ago|{n} minutes ago", n = seconds / 60)
    } else {
        tn!("{n} hour ago|{n} hours ago", n = seconds / 3600)
    }
}

/// The full-window viewer's place: whose statuses, which one, and for how long it was shown.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewer {
    pub sender: String,
    /// That person's statuses when the viewer reached them, oldest first.
    pub ids: Vec<String>,
    pub index: usize,
    /// Seconds the current one was shown (photos, texts; videos follow their player).
    pub shown: f32,
    pub paused: bool,
    /// The people with unseen updates when the viewer opened, in the pane's order: where it
    /// goes after the last status.
    pub order: Vec<String>,
    /// It shows our own statuses: it closes after the last one.
    pub mine: bool,
    /// Everyone else with updates when the viewer opened, in the pane's order: where the
    /// arrows at the window's sides lead.
    pub people: Vec<String>,
}

/// Where a step of the viewer leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// The viewer stays open (on another status, or another person's).
    Open,
    Close,
}

impl Viewer {
    /// The viewer on `sender`'s statuses, starting at the oldest one not seen yet.
    pub fn open(sender: &str, updates: &[Update], now: i64) -> Option<Self> {
        let sections = sections(updates, now);
        let group = sections.group(sender)?;
        Some(Self {
            sender: sender.to_owned(),
            ids: group.updates.iter().map(|u| u.id.clone()).collect(),
            index: group.start(),
            shown: 0.0,
            paused: false,
            order: sections.recent.iter().map(|g| g.sender.clone()).collect(),
            mine: group.updates.iter().all(|u| u.from_me),
            people: sections.others().map(|g| g.sender.clone()).collect(),
        })
    }

    /// The person before (`forward` false) or after this one in the pane's order when the
    /// viewer opened, who still has updates up.
    pub fn neighbour(&self, updates: &[Update], now: i64, forward: bool) -> Option<String> {
        if self.mine {
            return None;
        }
        let sections = sections(updates, now);
        let at = self.people.iter().position(|s| *s == self.sender)?;
        let up = |s: &&String| sections.group(s).is_some();
        if forward {
            self.people[at + 1..].iter().find(up).cloned()
        } else {
            self.people[..at].iter().rev().find(up).cloned()
        }
    }

    /// On to another person's updates (see [`Viewer::neighbour`]); false when there is none.
    pub fn switch_person(&mut self, updates: &[Update], now: i64, forward: bool) -> bool {
        let Some(next) = self.neighbour(updates, now, forward) else {
            return false;
        };
        let Some(viewer) = Viewer::open(&next, updates, now) else {
            return false;
        };
        let order = std::mem::take(&mut self.order);
        let people = std::mem::take(&mut self.people);
        *self = Viewer {
            order,
            people,
            ..viewer
        };
        true
    }

    pub fn current(&self) -> Option<&str> {
        self.ids.get(self.index).map(String::as_str)
    }

    /// The status after the current one: the next of this person's, or the first the viewer
    /// would show of the next person's. It is downloaded ahead.
    pub fn ahead(&self, updates: &[Update], now: i64) -> Option<String> {
        if let Some(id) = self.ids.get(self.index + 1) {
            return Some(id.clone());
        }
        if self.mine {
            return None;
        }
        let next = self.next_person(updates, now)?;
        let sections = sections(updates, now);
        let group = sections.group(&next)?;
        group.updates.get(group.start()).map(|u| u.id.clone())
    }

    /// The next person with updates not seen yet: the first after this one in the pane's order
    /// when the viewer opened, else someone whose updates came in since.
    fn next_person(&self, updates: &[Update], now: i64) -> Option<String> {
        let sections = sections(updates, now);
        let waiting: Vec<&str> = sections
            .recent
            .iter()
            .map(|g| g.sender.as_str())
            .filter(|s| *s != self.sender)
            .collect();
        let after = self
            .order
            .iter()
            .position(|s| *s == self.sender)
            .map_or(0, |at| at + 1);
        self.order[after.min(self.order.len())..]
            .iter()
            .find(|s| waiting.contains(&s.as_str()))
            .cloned()
            .or_else(|| {
                waiting
                    .iter()
                    .find(|s| !self.order.iter().any(|o| o == *s))
                    .map(|s| (*s).to_owned())
            })
    }

    /// On to the next status, or the next person's, or closed after the last.
    pub fn next(&mut self, updates: &[Update], now: i64) -> Step {
        self.shown = 0.0;
        if self.index + 1 < self.ids.len() {
            self.index += 1;
            return Step::Open;
        }
        if self.mine {
            return Step::Close;
        }
        let Some(next) = self.next_person(updates, now) else {
            return Step::Close;
        };
        match Viewer::open(&next, updates, now) {
            Some(viewer) => {
                let order = std::mem::take(&mut self.order);
                let people = std::mem::take(&mut self.people);
                *self = Viewer {
                    order,
                    people,
                    ..viewer
                };
                self.paused = false;
                Step::Open
            }
            None => Step::Close,
        }
    }

    /// Back to the previous status; on the first one, it starts over.
    pub fn previous(&mut self) {
        self.shown = 0.0;
        self.index = self.index.saturating_sub(1);
    }

    /// Counts `seconds` more shown of a status shown for `length`; true once it is done.
    pub fn tick(&mut self, seconds: f32, length: f32) -> bool {
        if !self.paused {
            self.shown += seconds.max(0.0);
        }
        self.shown >= length
    }

    /// How much of each segment is filled: the ones before the current one full, the current one
    /// by `progress` (0 to 1), the rest empty.
    pub fn segments(&self, progress: f32) -> Vec<f32> {
        (0..self.ids.len())
            .map(|i| match i.cmp(&self.index) {
                std::cmp::Ordering::Less => 1.0,
                std::cmp::Ordering::Equal => progress.clamp(0.0, 1.0),
                std::cmp::Ordering::Greater => 0.0,
            })
            .collect()
    }
}

/// The window's statuses: the live ones from the store, the pane, the viewer and downloads.
#[derive(Default)]
pub struct StatusState {
    pub updates: Vec<Update>,
    /// The Status pane is shown in place of the chat list.
    pub pane: bool,
    pub viewer: Option<Viewer>,
    /// Downloads by status id.
    pub media: HashMap<String, Media>,
    /// Keys taken from the window's input while the viewer is open (see
    /// [`crate::ui::status::take_keys`]): they never reach the chat behind it.
    pub keys: Vec<egui::Key>,
    /// What is typed in the viewer's reply field.
    pub reply: String,
    /// The reply field has the keyboard: keys go to it, and the status waits.
    pub typing: bool,
    /// Our reaction to each status reacted to here, by status id.
    pub reactions: HashMap<String, String>,
    /// The reaction just sent, shown big for a moment.
    pub reacted: Option<(String, std::time::Instant)>,
}

/// The heart under a status: WhatsApp's "like" is this reaction.
pub const LIKE: &str = "❤️";

/// The quick reactions beside the reply field.
pub const QUICK_REACTIONS: [&str; 3] = ["😍", "😂", "😮"];

/// Where downloaded status media is kept: a folder of its own, emptied as statuses expire.
pub fn media_dir() -> PathBuf {
    crate::session::media_dir().join("status")
}

/// A status id as a file name. Ids are chosen by whoever posts, so the name is a hash of the
/// whole id: two ids that differ only in characters a file name cannot hold never share a file
/// (one status showing, or deleting, another's picture).
fn safe_name(id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    let digest = <sha2::Sha256 as sha2::Digest>::digest(id.as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

/// The file a status's media downloads to in `dir`; `None` for statuses with nothing to show
/// from a file (texts, and kinds the viewer does not play).
pub fn file_in(dir: &Path, id: &str, kind: Kind) -> Option<PathBuf> {
    let safe = safe_name(id);
    if safe.is_empty() {
        return None;
    }
    match kind {
        Kind::Image => Some(dir.join(format!("{safe}.jpg"))),
        Kind::Video => Some(dir.join(format!("{safe}.mp4"))),
        Kind::Text | Kind::Other => None,
    }
}

/// The part of a file name that names its status: up to the first dot.
fn stem_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    Some(name.split('.').next().unwrap_or_default().to_owned())
}

/// Deletes the files downloaded for status `id` from `dir`. Returns how many went.
pub fn remove_files(dir: &Path, id: &str) -> usize {
    let safe = safe_name(id);
    if safe.is_empty() {
        return 0;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| stem_of(path).as_deref() == Some(safe.as_str()))
        .filter(|path| std::fs::remove_file(path).is_ok())
        .count()
}

/// Deletes the files in `dir` that belong to none of the statuses `kept` (ids): left behind by
/// statuses that expired or were deleted while the app was closed. Returns how many went.
pub fn sweep_files(dir: &Path, kept: &HashSet<String>) -> usize {
    let kept: HashSet<String> = kept.iter().map(|id| safe_name(id)).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| stem_of(path).is_none_or(|stem| !kept.contains(&stem)))
        .filter(|path| std::fs::remove_file(path).is_ok())
        .count()
}

impl App {
    /// Reads the live statuses from the store again.
    pub fn reload_statuses(&mut self) {
        match self.db.statuses(paths::now_secs()) {
            Ok(updates) => {
                let ids: HashSet<&str> = updates.iter().map(|u| u.id.as_str()).collect();
                self.statuses
                    .media
                    .retain(|id, _| ids.contains(id.as_str()));
                self.statuses.updates = updates;
            }
            Err(error) => paths::debug_log(&format!("statuses: {error:#}")),
        }
    }

    pub fn open_status_pane(&mut self) {
        self.my_profile = None;
        self.statuses.pane = true;
    }

    pub fn close_status_pane(&mut self) {
        self.statuses.pane = false;
    }

    /// Opens the full-window viewer on `sender`'s statuses.
    pub fn open_status(&mut self, sender: &str) {
        let Some(viewer) = Viewer::open(sender, &self.statuses.updates, paths::now_secs()) else {
            return;
        };
        // Nothing else stays open over the window: the chat's viewer, a photo.
        self.viewer = None;
        self.playback.close_viewer();
        self.photo = None;
        self.statuses.viewer = Some(viewer);
    }

    pub fn close_status_viewer(&mut self) {
        self.statuses.viewer = None;
        self.statuses.typing = false;
        self.statuses.reply.clear();
        self.statuses.reacted = None;
        self.playback.close_viewer();
    }

    /// Answers a status in its poster's chat, quoting it.
    pub fn reply_to_status(&mut self, id: &str) {
        let text = self.statuses.reply.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.statuses.reply.clear();
        if self.demo {
            return;
        }
        self.send(Command::Status(StatusCommand::Reply {
            id: id.to_owned(),
            text,
        }));
    }

    /// Reacts to a status with `emoji`; the same reaction again takes it back.
    pub fn react_to_status(&mut self, id: &str, emoji: &str) {
        let again = self.statuses.reactions.get(id).map(String::as_str) == Some(emoji);
        if again {
            self.statuses.reactions.remove(id);
            self.statuses.reacted = None;
        } else {
            self.statuses
                .reactions
                .insert(id.to_owned(), emoji.to_owned());
            self.statuses.reacted = Some((emoji.to_owned(), std::time::Instant::now()));
        }
        if self.demo {
            return;
        }
        self.send(Command::Status(StatusCommand::React {
            id: id.to_owned(),
            emoji: if again {
                String::new()
            } else {
                emoji.to_owned()
            },
        }));
    }

    /// Mutes or unmutes a person's status updates, here at once and on the phone.
    pub fn mute_status_updates(&mut self, sender: &str, muted: bool) {
        let mut participant = None;
        for update in self.statuses.updates.iter_mut() {
            if update.sender == sender && !update.from_me {
                update.muted = muted;
                participant.get_or_insert_with(|| update.participant.clone());
            }
        }
        let Some(participant) = participant else {
            return;
        };
        if self.demo {
            let at = chrono::Utc::now().timestamp_millis();
            if let Err(error) = self.db.write(|b| b.set_status_mute(sender, muted, at)) {
                paths::debug_log(&format!("statuses: {error:#}"));
            }
            return;
        }
        self.send(Command::Status(StatusCommand::Mute {
            sender: sender.to_owned(),
            participant,
            muted,
        }));
    }

    /// Closes the viewer and opens the chat with a status's poster.
    pub fn open_poster_chat(&mut self, ctx: &egui::Context, sender: &str) {
        self.close_status_viewer();
        crate::ui::rail::go(self, crate::app::Section::Chats);
        self.open_chat(ctx, sender.to_owned());
    }

    /// Marks a status seen: here at once, in the store and, when the account sends read
    /// receipts, to its poster (the session decides).
    pub fn status_viewed(&mut self, id: &str) {
        let Some(update) = self.statuses.updates.iter_mut().find(|u| u.id == id) else {
            return;
        };
        if update.viewed || update.from_me {
            return;
        }
        update.viewed = true;
        if self.demo {
            let _ = self.db.write(|b| b.set_status_viewed(id));
        } else {
            self.send(Command::Status(StatusCommand::Viewed(id.to_owned())));
        }
    }

    /// Downloads a status's photo or video, once.
    pub fn download_status(&mut self, id: &str) {
        let Some(update) = self.statuses.updates.iter().find(|u| u.id == id) else {
            return;
        };
        if !matches!(update.content.kind, Kind::Image | Kind::Video)
            || self.statuses.media.contains_key(id)
        {
            return;
        }
        self.statuses
            .media
            .insert(id.to_owned(), Media::Downloading);
        self.send(Command::Status(StatusCommand::Download(id.to_owned())));
    }

    pub fn status_event(&mut self, event: StatusEvent) {
        match event {
            StatusEvent::Changed => self.reload_statuses(),
            StatusEvent::Media { id, result } => self.status_media_arrived(id, result),
        }
    }

    pub fn status_media_arrived(&mut self, id: String, result: Result<PathBuf, String>) {
        let state = match result {
            Ok(path) => Media::Ready(path),
            Err(error) => Media::Failed(error),
        };
        self.statuses.media.insert(id, state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::MessageField;

    fn update(id: &str, sender: &str, ts: i64, viewed: bool) -> Update {
        Update {
            id: id.to_owned(),
            sender: sender.to_owned(),
            participant: sender.to_owned(),
            ts,
            viewed,
            content: Content {
                kind: Kind::Image,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn rings_count_live_updates_oldest_first() {
        let mut gone = update("0", ANA, NOW - LIFETIME - 10, false);
        gone.viewed = false;
        let updates = vec![
            update("2", ANA, NOW - 100, false),
            update("1", ANA, NOW - 200, true),
            gone,
            update("3", LEO, NOW - 50, false),
            mine("4", NOW - 10),
        ];
        assert_eq!(ring_of(&updates, ANA, NOW), vec![false, true]);
        assert_eq!(ring_of(&updates, LEO, NOW), vec![true]);
        assert!(ring_of(&updates, NICO, NOW).is_empty());
        assert!(
            ring_of(&updates, ME, NOW).is_empty(),
            "our own get no ring in the list"
        );
    }

    const NOW: i64 = 1_800_000_000;
    const ANA: &str = "15550000001@s.whatsapp.net";
    const LEO: &str = "15550000002@s.whatsapp.net";
    const SOFI: &str = "15550000003@s.whatsapp.net";
    const NICO: &str = "15550000004@s.whatsapp.net";
    const ME: &str = "15550000000@s.whatsapp.net";

    fn mine(id: &str, ts: i64) -> Update {
        Update {
            from_me: true,
            viewed: true,
            ..update(id, ME, ts, true)
        }
    }

    #[test]
    fn the_pane_lists_mine_then_unseen_then_seen_newest_first() {
        let updates = vec![
            update("a1", ANA, NOW - 3000, true),
            update("a2", ANA, NOW - 600, false),
            update("l1", LEO, NOW - 100, true),
            update("s1", SOFI, NOW - 7200, false),
            update("n1", NICO, NOW - 50, true),
            mine("m2", NOW - 20),
            mine("m1", NOW - 4000),
            // Expired: posted more than a day ago.
            update("old", LEO, NOW - LIFETIME - 1, false),
        ];
        let sections = sections(&updates, NOW);
        let my_status = sections.mine.clone().expect("my status");
        assert_eq!(
            my_status
                .updates
                .iter()
                .map(|u| u.id.as_str())
                .collect::<Vec<_>>(),
            ["m1", "m2"]
        );
        let senders =
            |groups: &[Group]| groups.iter().map(|g| g.sender.clone()).collect::<Vec<_>>();
        // Anyone with something unseen is a recent update, newest update first.
        assert_eq!(senders(&sections.recent), [ANA, SOFI]);
        assert_eq!(senders(&sections.viewed), [NICO, LEO]);
        // A person's statuses run oldest first; the viewer starts at the first unseen one.
        let ana = sections.group(ANA).unwrap();
        assert_eq!(ana.updates[0].id, "a1");
        assert_eq!(ana.start(), 1);
        assert_eq!(
            sections.group(LEO).unwrap().updates.len(),
            1,
            "expired left out"
        );
        assert!(has_unviewed(&updates, NOW));
        assert!(!has_unviewed(&updates[2..3], NOW));
        // Our own statuses never wait to be seen.
        assert!(!has_unviewed(&[mine("m3", NOW)], NOW));
    }

    #[test]
    fn the_viewer_moves_on_to_the_next_unseen_person_then_closes() {
        let mut updates = vec![
            update("a1", ANA, NOW - 300, false),
            update("a2", ANA, NOW - 200, false),
            update("s1", SOFI, NOW - 900, false),
            update("l1", LEO, NOW - 100, true),
        ];
        let mut viewer = Viewer::open(ANA, &updates, NOW).unwrap();
        assert_eq!(viewer.current(), Some("a1"));
        assert_eq!(viewer.order, [ANA, SOFI]);
        assert_eq!(viewer.ahead(&updates, NOW).as_deref(), Some("a2"));
        viewer.previous();
        assert_eq!(viewer.current(), Some("a1"), "the first one starts over");
        assert_eq!(viewer.next(&updates, NOW), Step::Open);
        assert_eq!(viewer.current(), Some("a2"));
        assert_eq!(viewer.segments(0.5), [1.0, 0.5]);
        // Ana's are seen; after her last one comes Sofi's first, downloaded ahead.
        for u in updates.iter_mut().filter(|u| u.sender == ANA) {
            u.viewed = true;
        }
        assert_eq!(viewer.ahead(&updates, NOW).as_deref(), Some("s1"));
        assert_eq!(viewer.next(&updates, NOW), Step::Open);
        assert_eq!(viewer.sender, SOFI);
        assert_eq!(viewer.current(), Some("s1"));
        // Leo's were all seen: after Sofi the viewer closes.
        updates[2].viewed = true;
        assert_eq!(viewer.ahead(&updates, NOW), None);
        assert_eq!(viewer.next(&updates, NOW), Step::Close);
    }

    #[test]
    fn muted_people_are_listed_apart_and_skipped() {
        let mut updates = vec![
            update("a1", ANA, NOW - 300, false),
            update("s1", SOFI, NOW - 200, false),
            update("l1", LEO, NOW - 100, true),
            update("n1", NICO, NOW - 50, false),
        ];
        updates[1].muted = true;
        let sections = sections(&updates, NOW);
        let senders =
            |groups: &[Group]| -> Vec<String> { groups.iter().map(|g| g.sender.clone()).collect() };
        assert_eq!(senders(&sections.recent), [NICO, ANA]);
        assert_eq!(senders(&sections.viewed), [LEO]);
        assert_eq!(senders(&sections.muted), [SOFI]);
        assert!(ring_of(&updates, SOFI, NOW).is_empty(), "no ring for muted");
        // Moving on skips the muted; the arrows still reach everyone, in the pane's order.
        let mut viewer = Viewer::open(ANA, &updates, NOW).unwrap();
        assert_eq!(viewer.people, [NICO, ANA, LEO, SOFI]);
        assert_eq!(
            viewer.next(&updates, NOW),
            Step::Close,
            "only Nico was before"
        );
        let mut viewer = Viewer::open(ANA, &updates, NOW).unwrap();
        assert_eq!(
            viewer.neighbour(&updates, NOW, false).as_deref(),
            Some(NICO)
        );
        assert!(viewer.switch_person(&updates, NOW, true));
        assert_eq!(viewer.sender, LEO);
        assert!(viewer.switch_person(&updates, NOW, true));
        assert_eq!(viewer.sender, SOFI);
        assert!(!viewer.switch_person(&updates, NOW, true), "the last one");
        assert_eq!(viewer.people, [NICO, ANA, LEO, SOFI], "kept on the way");
        // Unseen updates of the muted do not light the Status button.
        updates.retain(|u| u.sender == SOFI);
        assert!(!has_unviewed(&updates, NOW));
    }

    #[test]
    fn a_seen_person_opens_at_their_first_status_and_pausing_stops_the_clock() {
        let updates = vec![
            update("l1", LEO, NOW - 300, true),
            update("l2", LEO, NOW - 200, true),
        ];
        let mut viewer = Viewer::open(LEO, &updates, NOW).unwrap();
        assert_eq!(viewer.current(), Some("l1"));
        assert!(!viewer.tick(3.0, SHOWN_FOR));
        viewer.paused = true;
        assert!(!viewer.tick(10.0, SHOWN_FOR), "paused");
        viewer.paused = false;
        assert!(viewer.tick(2.5, SHOWN_FOR));
        assert_eq!(viewer.next(&updates, NOW), Step::Open);
        assert_eq!(viewer.shown, 0.0);
        assert_eq!(
            viewer.next(&updates, NOW),
            Step::Close,
            "nobody unseen left"
        );
        assert!(Viewer::open(NICO, &updates, NOW).is_none());
    }

    #[test]
    fn how_long_ago() {
        assert_eq!(ago(NOW - 5, NOW), "Just now");
        assert_eq!(ago(NOW - 60, NOW), "1 minute ago");
        assert_eq!(ago(NOW - 25 * 60, NOW), "25 minutes ago");
        assert_eq!(ago(NOW - 3600, NOW), "1 hour ago");
        assert_eq!(ago(NOW - 23 * 3600, NOW), "23 hours ago");
        // A clock a little behind the phone's.
        assert_eq!(ago(NOW + 30, NOW), "Just now");
    }

    #[test]
    fn what_a_status_shows() {
        let mut text = wa::Message::default();
        text.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some("Hola!".into());
            ext.background_argb = Some(0xFF54_C265);
            ext.text_argb = Some(0xFFFF_FFFF);
            ext.font = Some(wa::message::extended_text_message::FontType::SYSTEM_BOLD);
            ext
        });
        let content = content_of(&text).unwrap();
        assert_eq!(content.kind, Kind::Text);
        assert_eq!(content.text.as_deref(), Some("Hola!"));
        assert_eq!(content.background, Some(0xFF54_C265));
        assert_eq!(content.font, Some(6));

        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some("En la playa".into());
            image.width = Some(720);
            image.height = Some(1280);
            image
        });
        let content = content_of(&photo).unwrap();
        assert_eq!(content.kind, Kind::Image);
        assert_eq!(content.text.as_deref(), Some("En la playa"));
        assert_eq!(content.background, None);
        // A caption made to look like one of the app's own phrases is shown as written.
        let mut forged = wa::Message::default();
        forged.image_message = MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some(format!("{}[{{\"t\":\"{{who}} left\"}}]", crate::i18n::MARK));
            image
        });
        let caption = content_of(&forged).unwrap().text.unwrap();
        assert!(!caption.starts_with(crate::i18n::MARK));
        assert_eq!(crate::i18n::shown(&caption), caption.as_str());
        let facts = Update::default().with_media_facts(&photo);
        assert_eq!((facts.width, facts.height), (720, 1280));

        let mut voice = wa::Message::default();
        voice.audio_message = MessageField::some(wa::message::AudioMessage::default());
        assert_eq!(content_of(&voice).unwrap().kind, Kind::Other);

        let mut revoke = wa::Message::default();
        revoke.protocol_message = MessageField::some({
            let mut protocol = wa::message::ProtocolMessage::default();
            protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
            protocol.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("X".into());
                key
            });
            protocol
        });
        assert_eq!(content_of(&revoke), None);
    }

    #[test]
    fn downloads_go_with_their_status() {
        let dir =
            std::env::temp_dir().join(format!("chigosapp-status-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let photo = file_in(&dir, "3EB0AA", Kind::Image).unwrap();
        let video = file_in(&dir, "3EB0BB", Kind::Video).unwrap();
        let other = dir.join("3EB0CC.jpg");
        for path in [&photo, &video, &other] {
            std::fs::write(path, b"x").unwrap();
        }
        assert_eq!(file_in(&dir, "T1", Kind::Text), None);
        assert_eq!(remove_files(&dir, "3EB0AA"), 1);
        assert!(!photo.exists() && video.exists());
        // Files of statuses no longer stored go too.
        let kept: HashSet<String> = ["3EB0BB".to_owned()].into();
        assert_eq!(sweep_files(&dir, &kept), 1);
        assert!(video.exists() && !other.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn look_alike_ids_never_share_a_file() {
        let dir = std::path::Path::new("statuses");
        let a = file_in(dir, "3EB0AA", Kind::Image).unwrap();
        let b = file_in(dir, "3EB0-AA", Kind::Image).unwrap();
        let c = file_in(dir, "3eb0aa", Kind::Image).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert_eq!(
            a,
            file_in(dir, "3EB0AA", Kind::Image).unwrap(),
            "the same id, the same file"
        );
        assert_eq!(file_in(dir, "", Kind::Image), None);
    }
}
