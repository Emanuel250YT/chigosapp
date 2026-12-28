//! What the interface draws: chats, messages and people, independent of the protocol types.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::i18n::Composed;

/// A chat's JID as text (`5491112345678@s.whatsapp.net`, `1203...@g.us`, `...@lid`).
pub type ChatId = String;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    #[default]
    Direct,
    Group,
    Channel,
    Broadcast,
}

impl ChatKind {
    pub fn of(jid: &str) -> Self {
        match jid.rsplit_once('@').map(|(_, server)| server) {
            Some("g.us") => ChatKind::Group,
            Some("newsletter") => ChatKind::Channel,
            Some("broadcast") => ChatKind::Broadcast,
            _ => ChatKind::Direct,
        }
    }

    pub fn code(self) -> i64 {
        match self {
            ChatKind::Direct => 0,
            ChatKind::Group => 1,
            ChatKind::Channel => 2,
            ChatKind::Broadcast => 3,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => ChatKind::Group,
            2 => ChatKind::Channel,
            3 => ChatKind::Broadcast,
            _ => ChatKind::Direct,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chat {
    pub id: ChatId,
    /// The group subject, or the saved/pushed name of a direct chat once known.
    pub name: Option<String>,
    pub kind: ChatKind,
    /// Unix seconds of the last message.
    pub last_ts: i64,
    pub unread: u32,
    pub pinned: bool,
    pub archived: bool,
    /// Locked on the phone (its "Locked chats"): never listed or announced here.
    pub locked: bool,
    /// Unix seconds; 0 = not muted, -1 = muted forever.
    pub muted_until: i64,
    /// One line summary of the last message.
    pub preview: String,
    pub preview_from_me: bool,
    pub preview_status: Status,
    /// The community this group belongs to (its parent group's JID).
    pub community: Option<ChatId>,
    /// A group the account is no longer in.
    pub left: bool,
}

impl Chat {
    pub fn new(id: ChatId) -> Self {
        let kind = ChatKind::of(&id);
        Self {
            id,
            kind,
            ..Default::default()
        }
    }

    pub fn is_muted(&self, now: i64) -> bool {
        self.muted_until == -1 || self.muted_until > now
    }
}

/// Delivery state of an outgoing message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    #[default]
    None,
    Pending,
    Sent,
    Delivered,
    Read,
    Played,
    Failed,
}

impl Status {
    pub fn code(self) -> i64 {
        match self {
            Status::None => 0,
            Status::Pending => 1,
            Status::Sent => 2,
            Status::Delivered => 3,
            Status::Read => 4,
            Status::Played => 5,
            Status::Failed => 6,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Status::Pending,
            2 => Status::Sent,
            3 => Status::Delivered,
            4 => Status::Read,
            5 => Status::Played,
            6 => Status::Failed,
            _ => Status::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Text(String),
    Image {
        caption: Option<String>,
        thumb: Option<Arc<[u8]>>,
        width: u32,
        height: u32,
    },
    Video {
        caption: Option<String>,
        thumb: Option<Arc<[u8]>>,
        seconds: u32,
        gif: bool,
    },
    Audio {
        seconds: u32,
        voice: bool,
        /// The levels the sender's phone drew (64 bytes from 0 to 100), when it sent them.
        waveform: Option<Arc<[u8]>>,
    },
    Document {
        name: String,
        size: u64,
        caption: Option<String>,
        /// The first page as the sender's phone drew it (PDFs mostly), when it sent one.
        thumb: Option<Arc<[u8]>>,
        /// Pages, when the sender's phone counted them (0 = unknown).
        pages: u32,
    },
    Sticker {
        animated: bool,
        /// A sound sticker: it carries a short sound that plays when it is clicked.
        sound: bool,
    },
    Location {
        latitude: f64,
        longitude: f64,
        name: Option<String>,
    },
    Contact {
        name: String,
    },
    Poll {
        question: String,
        options: Vec<String>,
    },
    /// A view-once photo, video or voice message. Its media is never shown, downloaded or kept
    /// here: WhatsApp gives it to the phone only (see `crate::view_once`).
    ViewOnce {
        kind: ViewOnceKind,
    },
    /// Deleted for everyone.
    Deleted,
    /// A group event or other notice drawn centered in the chat.
    Notice(String),
    /// Something this client does not draw yet; the text says what it is.
    Unsupported(String),
}

/// What a view-once message holds, when the message says (the stub linked devices receive does
/// not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewOnceKind {
    Photo,
    Video,
    Voice,
    Unknown,
}

impl ViewOnceKind {
    /// "View once photo", or "View once message" when the kind is not known, kept in no
    /// language.
    pub fn phrase(self) -> Composed {
        match self {
            ViewOnceKind::Photo => say!("View once photo"),
            ViewOnceKind::Video => say!("View once video"),
            ViewOnceKind::Voice => say!("View once voice message"),
            ViewOnceKind::Unknown => say!("View once message"),
        }
    }

    /// [`ViewOnceKind::phrase`] in the interface's language.
    pub fn label(self) -> &'static str {
        match self {
            ViewOnceKind::Photo => t!("View once photo"),
            ViewOnceKind::Video => t!("View once video"),
            ViewOnceKind::Voice => t!("View once voice message"),
            ViewOnceKind::Unknown => t!("View once message"),
        }
    }
}

impl Body {
    /// The one-line summary used in the chat list and in quotes, kept in no language: what the
    /// app says in it is put into words when it is drawn (see [`Composed`]).
    pub fn composed_summary(&self) -> Composed {
        match self {
            Body::Text(text) => Composed::decode(text).first_line(120),
            Body::Image { caption, .. } => {
                with_caption(Composed::text("📷 ").and(say!("Photo")), caption)
            }
            Body::Video { caption, gif, .. } => with_caption(
                if *gif {
                    say!("GIF")
                } else {
                    Composed::text("🎥 ").and(say!("Video"))
                },
                caption,
            ),
            Body::Audio {
                voice: true,
                seconds,
                ..
            } => Composed::text("🎤 ").and(say!("Voice message ({time})", time = clock(*seconds))),
            Body::Audio { .. } => Composed::text("🎵 ").and(say!("Audio")),
            Body::Document { name, .. } => Composed::text("📄 ").and(Composed::decode(name)),
            Body::Sticker { .. } => say!("Sticker"),
            Body::Location { name, .. } => {
                let place = Composed::text("📍 ").and(say!("Location"));
                match name.as_deref().filter(|n| !n.trim().is_empty()) {
                    Some(name) => place
                        .and_text(" · ")
                        .and(Composed::decode(name).first_line(120)),
                    None => place,
                }
            }
            Body::Contact { name } => Composed::text("👤 ").and(Composed::decode(name)),
            Body::Poll { question, .. } => Composed::text(format!("📊 {question}")),
            Body::ViewOnce { kind } => kind.phrase(),
            Body::Deleted => say!("This message was deleted"),
            Body::Notice(text) | Body::Unsupported(text) => Composed::decode(text),
        }
    }

    /// The summary to keep (a chat's preview, a quote): see [`crate::i18n::shown`].
    pub fn stored_summary(&self) -> String {
        self.composed_summary().encode()
    }

    /// The summary in the interface's language.
    pub fn summary(&self) -> String {
        self.composed_summary().render()
    }

    pub fn has_media(&self) -> bool {
        matches!(
            self,
            Body::Image { .. }
                | Body::Video { .. }
                | Body::Audio { .. }
                | Body::Document { .. }
                | Body::Sticker { .. }
        )
    }

    /// Whether a message of this kind can be forwarded: not a poll, a view-once message, a
    /// deleted one, a notice or something not drawn here.
    pub fn forwardable(&self) -> bool {
        self.has_media()
            || matches!(
                self,
                Body::Text(_) | Body::Location { .. } | Body::Contact { .. }
            )
    }
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(120)
        .collect()
}

/// A label, then " · " and a caption's first line when there is one.
fn with_caption(label: Composed, caption: &Option<String>) -> Composed {
    match caption.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        Some(caption) => label.and_text(&format!(" · {}", first_line(caption))),
        None => label,
    }
}

pub fn clock(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub id: String,
    pub sender: Option<String>,
    pub summary: String,
    /// The group the quoted message is in, when this is a private reply to it. The sender's
    /// word: it is named only when it is a group of ours.
    pub chat: Option<ChatId>,
}

/// The message an outgoing one answers: its id and the chat it is in, which is another one when
/// a group's message is answered in private.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quoted {
    pub chat: ChatId,
    pub id: String,
}

impl From<Message> for Quoted {
    fn from(message: Message) -> Self {
        Self {
            chat: message.chat,
            id: message.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub sender: String,
    pub emoji: String,
}

/// How long a chain of forwards makes a message "Forwarded many times", as on the phone.
pub const FORWARDED_MANY: u32 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub chat: ChatId,
    pub id: String,
    /// The author's JID; for our own messages, our own JID.
    pub sender: String,
    /// The name the author's phone announced, when the message carried one.
    pub push_name: Option<String>,
    pub from_me: bool,
    /// Unix seconds.
    pub ts: i64,
    pub body: Body,
    pub status: Status,
    pub quote: Option<Quote>,
    pub reactions: Vec<Reaction>,
    pub edited: bool,
    /// Marked forwarded by whoever sent it on (WhatsApp edits only what we wrote ourselves).
    pub forwarded: bool,
    /// Forwarded along a chain of [`FORWARDED_MANY`] or more: "Forwarded many times".
    pub forwarded_many: bool,
    pub mentions: Vec<String>,
    /// The link preview the sender's phone attached to a text message (never fetched here).
    pub link: Option<Arc<LinkPreview>>,
}

/// A link's preview as the sender's phone made it: what the message carries, nothing more.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPreview {
    pub url: String,
    pub title: Option<String>,
    pub description: Option<String>,
    pub thumb: Option<Arc<[u8]>>,
}

/// The host of a link without `www.`: `example.com` for `https://www.example.com/a?b`.
pub fn link_domain(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    // A backslash ends the host too, as browsers read web addresses.
    let host = rest.split(['/', '\\', '?', '#']).next().unwrap_or(rest);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next().unwrap_or(host);
    host.trim_start_matches("www.").to_ascii_lowercase()
}

/// A GIF seen in some chat, for the GIF panel: the newest message that carried its file.
#[derive(Clone, Debug, PartialEq)]
pub struct SeenGif {
    pub chat: ChatId,
    pub id: String,
    /// Unix seconds.
    pub ts: i64,
    /// The small JPEG the message carried, shown until the file is downloaded.
    pub thumb: Option<Arc<[u8]>>,
    pub width: u32,
    pub height: u32,
}

/// The user part of a JID, without the device suffix: `5491112345678` for
/// `5491112345678:3@s.whatsapp.net`.
pub fn jid_user(jid: &str) -> &str {
    let user = jid.split('@').next().unwrap_or(jid);
    user.split(':').next().unwrap_or(user)
}

/// The JID without the device part, so all of a person's devices map to one key.
pub fn bare_jid(jid: &str) -> String {
    match jid.split_once('@') {
        Some((user, server)) => format!("{}@{server}", user.split(':').next().unwrap_or(user)),
        None => jid.to_owned(),
    }
}

/// Mentions as WhatsApp writes them in text: `@` and the person's number (or LID digits), not
/// glued to a word before it (so `name@123.com` is left alone). Returns each token's byte range
/// and its digits.
pub fn mention_tokens(text: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices('@') {
        if text[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric())
        {
            continue;
        }
        let digits = text[at + 1..]
            .find(|c: char| !c.is_ascii_digit())
            .map_or(&text[at + 1..], |end| &text[at + 1..at + 1 + end]);
        if digits.len() >= 5 {
            found.push((at..at + 1 + digits.len(), digits));
        }
    }
    found
}

/// Wraps a JID inside stored notice text ("X added Y"); the window swaps it for the person's name
/// when it draws, so the text follows contact names as they arrive.
pub const PERSON: char = '\u{2063}';

pub fn person(jid: &str) -> String {
    format!("{PERSON}{}{PERSON}", bare_jid(jid))
}

/// Replaces every [`person`] token with `name(jid)`.
pub fn resolve_people(text: &str, name: impl Fn(&str) -> String) -> String {
    if !text.contains(PERSON) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for (i, part) in text.split(PERSON).enumerate() {
        if i % 2 == 1 {
            out.push_str(&name(part));
        } else {
            out.push_str(part);
        }
    }
    out
}

/// A number the phone hides behind dots (`+54∙∙∙∙∙∙∙∙∙22`): WhatsApp names chats like that when the
/// person keeps their number private. It is no name, so the real number or profile name shows.
pub fn is_masked_number(name: &str) -> bool {
    let name = name.trim();
    name.starts_with('+')
        && name.chars().any(|c| matches!(c, '∙' | '•' | '·'))
        && name
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '∙' | '•' | '·' | '-'))
}

/// What a message adds to its chat's "Media, links and docs".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shared {
    Nothing,
    /// Photos, videos and GIFs.
    Media,
    Doc,
    Link,
}

impl Shared {
    pub fn of(body: &Body) -> Self {
        match body {
            Body::Image { .. } | Body::Video { .. } => Shared::Media,
            Body::Document { .. } => Shared::Doc,
            Body::Text(text) if !crate::markup::links(&crate::i18n::written(text)).is_empty() => {
                Shared::Link
            }
            _ => Shared::Nothing,
        }
    }

    pub fn code(self) -> i64 {
        match self {
            Shared::Nothing => 0,
            Shared::Media => 1,
            Shared::Doc => 2,
            Shared::Link => 3,
        }
    }
}

/// Our own profile, as the settings show it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MyProfile {
    pub name: String,
    pub about: Option<String>,
    pub picture: Option<Arc<[u8]>>,
    /// WhatsApp answered (even with nothing).
    pub loaded: bool,
    pub error: Option<String>,
}

/// What the profile panel shows beyond the chat list: asked from WhatsApp when the panel opens.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileInfo {
    pub chat: ChatId,
    /// A person's "About" text.
    pub about: Option<String>,
    /// A business account's verified name.
    pub business: Option<String>,
    /// A group's description.
    pub description: Option<String>,
    /// Unix seconds.
    pub created: Option<i64>,
    pub creator: Option<String>,
    /// Members as chat keys (the phone JID when known), admins first.
    pub members: Vec<Member>,
    /// The server's member count, which can exceed `members` in big groups.
    pub member_count: Option<u32>,
    pub community: Option<ChatId>,
    /// Only admins can send messages.
    pub announcement: bool,
    /// The full-size profile picture.
    pub picture: Option<Arc<[u8]>>,
    /// Why WhatsApp could not answer.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub jid: String,
    pub admin: bool,
    /// The group's creator, shown as an admin too.
    pub owner: bool,
}

/// `+54 9 11 1234-5678`-style text is beyond us without a numbering plan; `+5491112345678` reads fine.
/// A LID is an account number, not a phone number, so it is never shown as one.
pub fn phone_label(jid: &str) -> String {
    let user = jid_user(jid);
    if jid.ends_with("@s.whatsapp.net") && user.chars().all(|c| c.is_ascii_digit()) {
        format!("+{user}")
    } else if jid.ends_with("@lid") {
        t!("Unknown contact").to_owned()
    } else {
        user.to_owned()
    }
}

/// How many members of a group got, read and played one of our messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiptCounts {
    pub delivered: usize,
    pub read: usize,
    pub played: usize,
}

/// The ticks of a group message once `counts` of its `members` (us not counted) answered: blue
/// only when every one of them read it, like on the phone.
pub fn group_status(counts: ReceiptCounts, members: Option<usize>) -> Status {
    match members {
        Some(members) if members > 0 => {
            if counts.played >= members {
                Status::Played
            } else if counts.read >= members {
                Status::Read
            } else if counts.delivered >= members {
                Status::Delivered
            } else {
                Status::Sent
            }
        }
        // Members unknown: grey ticks at most, never blue on a guess.
        _ if counts.delivered > 0 => Status::Delivered,
        _ => Status::Sent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_ticks_turn_blue_only_when_everyone_read() {
        let counts = |delivered, read, played| ReceiptCounts {
            delivered,
            read,
            played,
        };
        assert_eq!(group_status(counts(1, 1, 0), Some(3)), Status::Sent);
        assert_eq!(group_status(counts(3, 2, 0), Some(3)), Status::Delivered);
        assert_eq!(group_status(counts(3, 3, 0), Some(3)), Status::Read);
        assert_eq!(group_status(counts(3, 3, 3), Some(3)), Status::Played);
        // Someone left after it was sent: more answers than members still counts.
        assert_eq!(group_status(counts(4, 4, 0), Some(3)), Status::Read);
        assert_eq!(group_status(counts(2, 2, 0), None), Status::Delivered);
        assert_eq!(group_status(counts(0, 0, 0), None), Status::Sent);
    }

    #[test]
    fn jids_normalize() {
        assert_eq!(jid_user("5491112345678:3@s.whatsapp.net"), "5491112345678");
        assert_eq!(
            bare_jid("5491112345678:3@s.whatsapp.net"),
            "5491112345678@s.whatsapp.net"
        );
        assert_eq!(bare_jid("1203630@g.us"), "1203630@g.us");
        assert_eq!(
            phone_label("5491112345678@s.whatsapp.net"),
            "+5491112345678"
        );
        assert_eq!(phone_label("123456789012345@lid"), "Unknown contact");
        assert!(is_masked_number("+54∙∙∙∙∙∙∙∙∙22"));
        assert!(is_masked_number("+52 ••• ••• ••76"));
        assert!(!is_masked_number("+5491112345678"));
        assert!(!is_masked_number("Juan · Salta"));
        let tokens = mention_tokens("hola @5491112345678, mail a@1234567.com y @123");
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].1, "5491112345678");
        let text = format!("{} added {}", person("1@s.whatsapp.net"), person("2@lid"));
        assert_eq!(
            resolve_people(&text, |jid| jid.split('@').next().unwrap().to_owned()),
            "1 added 2"
        );
        assert_eq!(ChatKind::of("1203630@g.us"), ChatKind::Group);
        assert_eq!(ChatKind::of("123@newsletter"), ChatKind::Channel);
        assert_eq!(ChatKind::of("123@lid"), ChatKind::Direct);
        assert_eq!(link_domain("https://www.Example.com/a?b=1"), "example.com");
        assert_eq!(
            link_domain("http://user@maps.example.com:8080"),
            "maps.example.com"
        );
        assert_eq!(link_domain("example.org"), "example.org");
        // Browsers end the host at a backslash: the site shown is the one opened.
        assert_eq!(
            link_domain("https://bank.example\\@evil.example/"),
            "bank.example"
        );
    }

    #[test]
    fn summaries() {
        assert_eq!(Body::Text("hola\nmundo".into()).summary(), "hola");
        assert_eq!(
            Body::Image {
                caption: Some("playa".into()),
                thumb: None,
                width: 0,
                height: 0
            }
            .summary(),
            "📷 Photo · playa"
        );
        assert_eq!(
            Body::Audio {
                seconds: 75,
                voice: true,
                waveform: None,
            }
            .summary(),
            "🎤 Voice message (1:15)"
        );
        // View-once messages say only what they are, in the list and in quotes.
        for (kind, label) in [
            (ViewOnceKind::Photo, "View once photo"),
            (ViewOnceKind::Video, "View once video"),
            (ViewOnceKind::Voice, "View once voice message"),
            (ViewOnceKind::Unknown, "View once message"),
        ] {
            let body = Body::ViewOnce { kind };
            assert_eq!(body.summary(), label);
            assert!(!body.has_media());
            assert_eq!(Shared::of(&body), Shared::Nothing);
        }
    }
}
