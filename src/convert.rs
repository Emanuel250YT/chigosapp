//! Protocol messages into what the interface draws.

use std::sync::Arc;

use wa::message::protocol_message::Type as ProtocolType;
use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as GroupAction;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::i18n::{Composed, literal};
use crate::model::{Body, ChatKind, LinkPreview, Quote, Status, bare_jid, person};

mod legacy;

pub use legacy::notice as legacy_notice;

/// Stands for the message's sender in a notice the message itself makes ("Ana pinned a
/// message"): [`for_sender`] puts the sender in once it is known.
const SENDER: &str = "\u{2064}sender\u{2064}";

/// Puts the sender into a notice made from their message (see [`SENDER`]).
pub fn for_sender(body: Body, sender: &str) -> Body {
    match body {
        Body::Notice(text) if text.contains(SENDER) => {
            Body::Notice(text.replace(SENDER, &person(sender)))
        }
        body => body,
    }
}

/// What one incoming protocol message means for the chat.
#[derive(Debug, PartialEq)]
pub enum Parsed {
    /// A new message to show.
    Content {
        body: Body,
        quote: Option<Quote>,
        mentions: Vec<String>,
    },
    /// A reaction on another message; an empty emoji removes the sender's reaction.
    Reaction { target: String, emoji: String },
    /// New text (or caption) for an earlier message.
    Edit { target: String, body: Body },
    /// An earlier message deleted for everyone.
    Revoke { target: String },
    /// Key shares, history notifications, receipts in disguise: nothing to show.
    Ignore,
}

pub fn parse(message: &wa::Message) -> Parsed {
    let base = message.get_base_message();
    if let Some(protocol) = base.protocol_message.as_option() {
        let target = protocol
            .key
            .as_option()
            .and_then(|k| k.id.clone())
            .unwrap_or_default();
        return match protocol.r#type {
            Some(ProtocolType::REVOKE) if !target.is_empty() => Parsed::Revoke { target },
            Some(ProtocolType::MESSAGE_EDIT) if !target.is_empty() => {
                match protocol.edited_message.as_option() {
                    Some(edited) => Parsed::Edit {
                        target,
                        body: body_of(edited.get_base_message()),
                    },
                    None => Parsed::Ignore,
                }
            }
            _ => Parsed::Ignore,
        };
    }
    // A comment on a message (a community announcement's, say): shown as a reply to it.
    if let Some(comment) = base.comment_message.as_option() {
        let Some(inner) = comment.message.as_option() else {
            return Parsed::Ignore;
        };
        let body = content_of(inner);
        if matches!(body, Body::Unsupported(_)) && is_silent(inner.get_base_message(), &body) {
            return Parsed::Ignore;
        }
        let quote = comment.target_message_key.as_option().and_then(|key| {
            Some(Quote {
                id: key.id.clone().filter(|id| !id.is_empty())?,
                sender: key.participant.clone(),
                // Filled from the stored message when the chat is read (see Db::messages).
                summary: String::new(),
                chat: None,
            })
        });
        let mentions = inner
            .get_base_message()
            .context_info()
            .map(|c| c.mentioned_jid.clone())
            .unwrap_or_default();
        return Parsed::Content {
            body,
            quote,
            mentions,
        };
    }
    if let Some(reaction) = base.reaction_message.as_option() {
        let target = reaction
            .key
            .as_option()
            .and_then(|k| k.id.clone())
            .unwrap_or_default();
        if target.is_empty() {
            return Parsed::Ignore;
        }
        return Parsed::Reaction {
            target,
            emoji: reaction.text.clone().unwrap_or_default(),
        };
    }
    let body = content_of(message);
    if is_silent(base, &body) {
        return Parsed::Ignore;
    }
    let context = base.context_info();
    let quote = context.and_then(|c| {
        let id = c.stanza_id.clone()?;
        let summary = c
            .quoted_message
            .as_option()
            .map(|q| content_of(q).stored_summary())
            .unwrap_or_default();
        Some(Quote {
            id,
            sender: c.participant.clone(),
            summary,
            // A private reply to a group's message names the group.
            chat: c
                .remote_jid
                .as_deref()
                .map(bare_jid)
                .filter(|chat| ChatKind::of(chat) == ChatKind::Group),
        })
    });
    let mentions = context.map(|c| c.mentioned_jid.clone()).unwrap_or_default();
    Parsed::Content {
        body,
        quote,
        mentions,
    }
}

/// Messages that carry only protocol state: sender-key distribution, app state keys, and the like.
/// Poll votes (tallies are not drawn yet) and anything this client cannot draw that came with
/// only protocol state attached.
fn is_silent(message: &wa::Message, body: &Body) -> bool {
    // Votes, answers to events, added poll options, encrypted reactions and comments (sealed
    // for other devices), and an album's header: its photos come as messages of their own.
    if message.poll_update_message.is_set()
        || message.poll_add_option_message.is_set()
        || message.enc_event_response_message.is_set()
        || message.enc_reaction_message.is_set()
        || message.enc_comment_message.is_set()
        || message.album_message.is_set()
        || message.keep_in_chat_message.is_set()
    {
        return true;
    }
    if !matches!(body, Body::Unsupported(_)) {
        return false;
    }
    let mut rest = message.clone();
    rest.sender_key_distribution_message = Default::default();
    rest.message_context_info = Default::default();
    rest == wa::Message::default()
}

/// What a whole message (wrappers and all) shows: its body, or for a view-once message only that
/// it is one (its media is never shown here).
pub fn content_of(message: &wa::Message) -> Body {
    match crate::view_once::kind_of(message) {
        Some(kind) => Body::ViewOnce { kind },
        None => body_of(message.get_base_message()),
    }
}

/// What an unwrapped message shows (see [`content_of`] for whole messages). What the app adds
/// in words (a default name, an event's "canceled") is a [`Composed`] text, kept in no language
/// and shown with `crate::i18n::shown`; what people wrote goes through [`literal`].
pub fn body_of(message: &wa::Message) -> Body {
    if let Some(text) = message.conversation.as_deref() {
        return Body::Text(literal(text).to_owned());
    }
    if let Some(ext) = message.extended_text_message.as_option() {
        return Body::Text(literal(ext.text.as_deref().unwrap_or_default()).to_owned());
    }
    if let Some(image) = message.image_message.as_option() {
        return Body::Image {
            caption: image.caption.clone(),
            thumb: image.jpeg_thumbnail.as_deref().map(Arc::from),
            width: image.width.unwrap_or(0),
            height: image.height.unwrap_or(0),
        };
    }
    // A video note (the round ones) plays like any video.
    if let Some(video) = message
        .video_message
        .as_option()
        .or_else(|| message.ptv_message.as_option())
    {
        return Body::Video {
            caption: video.caption.clone(),
            thumb: video.jpeg_thumbnail.as_deref().map(Arc::from),
            seconds: video.seconds.unwrap_or(0),
            gif: video.gif_playback.unwrap_or(false),
        };
    }
    if let Some(audio) = message.audio_message.as_option() {
        return Body::Audio {
            seconds: audio.seconds.unwrap_or(0),
            voice: audio.ptt.unwrap_or(false),
            waveform: audio
                .waveform
                .as_deref()
                .filter(|levels| !levels.is_empty())
                .map(Arc::from),
        };
    }
    if let Some(doc) = message.document_message.as_option() {
        let name = doc
            .file_name
            .as_deref()
            .or(doc.title.as_deref())
            .map(|name| literal(name).to_owned())
            .unwrap_or_else(|| say!("Document").encode());
        return Body::Document {
            name,
            size: doc.file_length.unwrap_or(0),
            caption: doc.caption.clone(),
            thumb: doc
                .jpeg_thumbnail
                .as_deref()
                .filter(|bytes| !bytes.is_empty())
                .map(Arc::from),
            pages: doc.page_count.unwrap_or(0),
        };
    }
    if let Some(sticker) = message.sticker_message.as_option() {
        return Body::Sticker {
            animated: sticker.is_animated.unwrap_or(false),
            sound: crate::stickers::sound_of(sticker).is_some(),
        };
    }
    if let Some(location) = message.location_message.as_option() {
        return Body::Location {
            latitude: location.degrees_latitude.unwrap_or(0.0),
            longitude: location.degrees_longitude.unwrap_or(0.0),
            name: location
                .name
                .as_deref()
                .or(location.address.as_deref())
                .map(|name| literal(name).to_owned()),
        };
    }
    if let Some(location) = message.live_location_message.as_option() {
        return Body::Location {
            latitude: location.degrees_latitude.unwrap_or(0.0),
            longitude: location.degrees_longitude.unwrap_or(0.0),
            name: Some(say!("Live location").encode()),
        };
    }
    if let Some(contact) = message.contact_message.as_option() {
        return Body::Contact {
            name: contact
                .display_name
                .as_deref()
                .map(|name| literal(name).to_owned())
                .unwrap_or_else(|| say!("Contact").encode()),
        };
    }
    if let Some(contacts) = message.contacts_array_message.as_option() {
        let name = contacts
            .display_name
            .as_deref()
            .map(|name| literal(name).to_owned())
            .unwrap_or_else(|| {
                say_n!("{n} contact|{n} contacts", n = contacts.contacts.len()).encode()
            });
        return Body::Contact { name };
    }
    let poll = message
        .poll_creation_message
        .as_option()
        .or_else(|| message.poll_creation_message_v2.as_option())
        .or_else(|| message.poll_creation_message_v3.as_option())
        .or_else(|| message.poll_creation_message_v5.as_option())
        .or_else(|| message.poll_creation_message_v6.as_option());
    if let Some(poll) = poll {
        return Body::Poll {
            question: poll.name.clone().unwrap_or_default(),
            options: poll
                .options
                .iter()
                .filter_map(|o| o.option_name.clone())
                .collect(),
        };
    }
    if message.call.as_option().is_some() {
        return Body::Notice(Composed::text("📞 ").and(say!("Call")).encode());
    }
    if let Some(body) = other_kinds(message) {
        return body;
    }
    if let Some(caption) = message.get_caption() {
        return Body::Text(literal(caption).to_owned());
    }
    Body::Unsupported(say!("Message not supported yet: open it on your phone").encode())
}

/// Kinds drawn as text or as a notice: shared history, pins, events, invitations, sticker
/// packs, and what businesses and AI chats send.
fn other_kinds(message: &wa::Message) -> Option<Body> {
    // Products and orders a business or its customers sent.
    if let Some(body) = crate::business::message_body(message) {
        return Some(body);
    }
    // A group's admin shared its recent messages with new members.
    let history = message
        .message_history_notice
        .as_option()
        .and_then(|n| n.message_history_metadata.as_option())
        .or_else(|| {
            message
                .message_history_bundle
                .as_option()
                .and_then(|b| b.message_history_metadata.as_option())
        });
    if message.message_history_notice.is_set() || message.message_history_bundle.is_set() {
        let count = history.and_then(|h| h.message_count).filter(|n| *n > 0);
        let receivers: Vec<String> = history
            .map(|h| h.history_receivers.iter().map(|r| person(r)).collect())
            .unwrap_or_default();
        let with = if receivers.is_empty() {
            say!("new members")
        } else {
            Composed::text(receivers.join(", "))
        };
        let notice = match count {
            Some(n) => say_n!(
                "{who} shared {n} recent message with {with}|{who} shared {n} recent messages with {with}",
                n = n,
                who = SENDER,
                with = with,
            ),
            None => say!(
                "{who} shared recent messages with {with}",
                who = SENDER,
                with = with
            ),
        };
        return Some(Body::Notice(notice.encode()));
    }
    if let Some(pin) = message.pin_in_chat_message.as_option() {
        use wa::message::pin_in_chat_message::Type;
        let notice = if pin.r#type == Some(Type::UNPIN_FOR_ALL) {
            say!("{who} unpinned a message", who = SENDER)
        } else {
            say!("{who} pinned a message", who = SENDER)
        };
        return Some(Body::Notice(notice.encode()));
    }
    if let Some(event) = message.event_message.as_option() {
        let name = match event.name.as_deref() {
            Some(name) => Composed::text(literal(name)),
            None => say!("Event"),
        };
        let mut text = Composed::text("📅 ").and(name);
        if event.is_canceled == Some(true) {
            text = text.and_text(" ").and(say!("(canceled)"));
        }
        if let Some(start) = event.start_time.and_then(when) {
            text = text.and_text("\n🕒 ").and(start);
        }
        if let Some(place) = event
            .location
            .as_option()
            .and_then(|l| l.name.as_deref().or(l.address.as_deref()))
        {
            text = text.and_text(&format!("\n📍 {}", literal(place)));
        }
        if let Some(description) = event.description.as_deref().filter(|d| !d.is_empty()) {
            text = text.and_text("\n").and_text(literal(description));
        }
        // A scheduled call's event carries the call link to join it.
        if let Some(link) = event.join_link.as_deref().filter(|l| !l.is_empty()) {
            text = text.and_text("\n📞 ").and_text(literal(link));
        }
        return Some(Body::Text(text.encode()));
    }
    // Scheduled calls as older phones sent them (groups only).
    if let Some(call) = message.scheduled_call_creation_message.as_option() {
        use wa::message::scheduled_call_creation_message::CallType;
        let kind = if call.call_type == Some(CallType::VIDEO) {
            say!("Scheduled video call")
        } else {
            say!("Scheduled voice call")
        };
        let mut text = Composed::text("📅 ").and(kind);
        if let Some(title) = call.title.as_deref().filter(|t| !t.is_empty()) {
            text = text.and_text("\n").and_text(literal(title));
        }
        if let Some(start) = call.scheduled_timestamp_ms.and_then(|ms| when(ms / 1000)) {
            text = text.and_text("\n🕒 ").and(start);
        }
        return Some(Body::Text(text.encode()));
    }
    if let Some(invite) = message.group_invite_message.as_option() {
        let group = match invite.group_name.as_deref() {
            Some(name) => Composed::text(literal(name)),
            None => say!("a group"),
        };
        let mut text = Composed::text("👥 ").and(say!("Invitation to join {group}", group = group));
        if let Some(caption) = invite.caption.as_deref().filter(|c| !c.is_empty()) {
            text = text.and_text("\n").and_text(literal(caption));
        }
        return Some(Body::Text(text.encode()));
    }
    if let Some(pack) = message.sticker_pack_message.as_option() {
        let name = match pack.name.as_deref() {
            Some(name) => Composed::text(literal(name)),
            None => say!("Stickers"),
        };
        let count = pack.stickers.len();
        let text = if count > 0 {
            say_n!(
                "Sticker pack: {name} ({n} sticker)|Sticker pack: {name} ({n} stickers)",
                n = count,
                name = name,
            )
        } else {
            say!("Sticker pack: {name}", name = name)
        };
        return Some(Body::Text(Composed::text("🗂️ ").and(text).encode()));
    }
    let text = message
        .interactive_message
        .as_option()
        .and_then(|i| i.body.as_option())
        .and_then(|b| b.text.clone())
        .or_else(|| {
            message
                .template_message
                .as_option()
                .and_then(|t| t.hydrated_template.as_option())
                .and_then(|h| h.hydrated_content_text.clone())
        })
        .or_else(|| {
            message.rich_response_message.as_option().map(|r| {
                r.submessages
                    .iter()
                    .filter_map(|s| s.message_text.clone())
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
        })
        .filter(|t| !t.trim().is_empty());
    text.map(|text| Body::Text(literal(&text).to_owned()))
}

/// An event's start, in local time: "Saturday, December 5, 2026, 21:30" in the interface's
/// language when drawn.
fn when(seconds: i64) -> Option<Composed> {
    use chrono::TimeZone;
    let time = chrono::Local.timestamp_opt(seconds, 0).single()?;
    Some(
        crate::i18n::composed_weekday(&time)
            .and_text(", ")
            .and(crate::i18n::composed_date(&time))
            .and_text(&format!(", {}", time.format("%H:%M"))),
    )
}

/// The link preview a text message carries (title, description, picture), or `None` when the
/// sender's phone attached none. Only what the message holds: nothing is ever fetched.
pub fn link_of(message: &wa::Message) -> Option<LinkPreview> {
    let ext = message
        .get_base_message()
        .extended_text_message
        .as_option()?;
    let some = |text: &Option<String>| {
        text.as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let title = some(&ext.title);
    let description = some(&ext.description);
    let thumb = ext
        .jpeg_thumbnail
        .as_deref()
        .filter(|bytes| !bytes.is_empty())
        .map(Arc::from);
    if title.is_none() && thumb.is_none() {
        return None;
    }
    let text = ext.text.as_deref().unwrap_or_default();
    // The card opens, and names the site of, a link the message shows: never an address only
    // the preview carries, which the sender could point anywhere.
    let shown: Vec<String> = crate::markup::links(text)
        .into_iter()
        .map(|(_, url)| url)
        .collect();
    let url = some(&ext.matched_text)
        .and_then(|matched| web_url(&matched))
        .filter(|url| shown.contains(url))
        .or_else(|| shown.into_iter().next())?;
    Some(LinkPreview {
        url,
        title,
        description,
        thumb,
    })
}

/// A web address to open: `http(s)://` as given, a bare host gets `https://`, anything else
/// (another scheme) is no link.
fn web_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.starts_with("https://") || text.starts_with("http://") {
        Some(text.to_owned())
    } else if text.contains("://") || text.contains(char::is_whitespace) || !text.contains('.') {
        None
    } else {
        Some(format!("https://{text}"))
    }
}

/// History sync status of one of our own messages.
pub fn history_status(status: Option<wa::web_message_info::Status>) -> Status {
    use wa::web_message_info::Status as S;
    match status {
        Some(S::PENDING) => Status::Pending,
        Some(S::SERVER_ACK) => Status::Sent,
        Some(S::DELIVERY_ACK) => Status::Delivered,
        Some(S::READ) => Status::Read,
        Some(S::PLAYED) => Status::Played,
        Some(S::ERROR) => Status::Failed,
        _ => Status::Sent,
    }
}

/// Group events that history sync stores as stub messages (created, added, left, subject
/// changed), as a [`Composed`] text to keep (`messages.notice`).
pub fn stub_notice(
    stub: Option<wa::web_message_info::StubType>,
    params: &[String],
    actor: &str,
) -> Option<String> {
    use wa::web_message_info::StubType as T;
    let first = params.first().map(String::as_str).unwrap_or_default();
    // The group itself stands in for an unknown actor.
    let actor_known = !actor.is_empty() && !actor.ends_with("@g.us");
    let who = if actor_known {
        Composed::text(person(actor))
    } else {
        say!("Someone")
    };
    let people = || {
        let jids: Vec<&String> = params.iter().filter(|p| p.contains('@')).collect();
        if jids.is_empty() {
            say!("someone")
        } else {
            Composed::text(
                jids.iter()
                    .map(|p| person(p))
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        }
    };
    let several = params.len() > 1;
    let by_themselves = !actor_known || params.iter().any(|p| bare_jid(p) == bare_jid(actor));
    let name = literal(first);
    let text = match stub? {
        T::GROUP_CREATE if first.is_empty() => say!("{who} created this group", who = who),
        T::GROUP_CREATE => say!("{who} created group \"{name}\"", who = who, name = name),
        T::GROUP_CHANGE_SUBJECT => {
            say!(
                "{who} changed the group name to \"{name}\"",
                who = who,
                name = name
            )
        }
        T::GROUP_CHANGE_DESCRIPTION => say!("{who} changed the group description", who = who),
        T::GROUP_CHANGE_ICON => say!("{who} changed this group's icon", who = who),
        T::GROUP_PARTICIPANT_ADD if by_themselves => say!("{people} joined", people = people()),
        T::GROUP_PARTICIPANT_ADD => say!("{who} added {people}", who = who, people = people()),
        T::GROUP_PARTICIPANT_INVITE => {
            say!("{people} joined using an invite link", people = people())
        }
        T::GROUP_PARTICIPANT_ACCEPT
        | T::GROUP_PARTICIPANT_LINKED_GROUP_JOIN
        | T::GROUP_PARTICIPANT_JOINED_GROUP_AND_PARENT_GROUP => {
            say!("{people} joined", people = people())
        }
        T::GROUP_PARTICIPANT_REMOVE if by_themselves => say!("{people} left", people = people()),
        T::GROUP_PARTICIPANT_REMOVE => {
            say!("{who} removed {people}", who = who, people = people())
        }
        T::GROUP_PARTICIPANT_LEAVE => say!("{people} left", people = people()),
        T::GROUP_PARTICIPANT_PROMOTE | T::COMMUNITY_PARTICIPANT_PROMOTE if several => {
            say!("{people} are now admins", people = people())
        }
        T::GROUP_PARTICIPANT_PROMOTE | T::COMMUNITY_PARTICIPANT_PROMOTE => {
            say!("{people} is now an admin", people = people())
        }
        T::GROUP_PARTICIPANT_DEMOTE | T::COMMUNITY_PARTICIPANT_DEMOTE if several => {
            say!("{people} are no longer admins", people = people())
        }
        T::GROUP_PARTICIPANT_DEMOTE | T::COMMUNITY_PARTICIPANT_DEMOTE => {
            say!("{people} is no longer an admin", people = people())
        }
        T::GROUP_PARTICIPANT_CHANGE_NUMBER => {
            say!("{who} changed their phone number", who = who)
        }
        T::CALL_MISSED_VOICE => Composed::text("📞 ").and(say!("Missed voice call")),
        T::CALL_MISSED_VIDEO => Composed::text("📹 ").and(say!("Missed video call")),
        _ => return None,
    };
    Some(text.encode())
}

/// What a group notification that came live says in the chat ("Ana left", "Ana added Leo"),
/// worded like the same change in history sync, as a [`Composed`] text to keep. `actor` is who
/// made it (empty when not known), `people` the members it names, both as stored chat keys.
pub fn group_notice(action: &GroupAction, actor: &str, people: &[String]) -> Option<String> {
    use wa::web_message_info::StubType as T;
    let stub = |stub: T, params: &[String]| stub_notice(Some(stub), params, actor);
    let who = if actor.is_empty() {
        say!("Someone")
    } else {
        Composed::text(person(actor))
    };
    let text = match action {
        GroupAction::Add { reason, .. } if reason.as_deref() == Some("invite") => {
            return stub(T::GROUP_PARTICIPANT_INVITE, people);
        }
        GroupAction::Add { .. } => return stub(T::GROUP_PARTICIPANT_ADD, people),
        GroupAction::Remove { .. } => return stub(T::GROUP_PARTICIPANT_REMOVE, people),
        GroupAction::Promote { .. } => return stub(T::GROUP_PARTICIPANT_PROMOTE, people),
        GroupAction::Demote { .. } => return stub(T::GROUP_PARTICIPANT_DEMOTE, people),
        GroupAction::Subject { subject, .. } => {
            return stub(T::GROUP_CHANGE_SUBJECT, std::slice::from_ref(subject));
        }
        GroupAction::Description { .. } => return stub(T::GROUP_CHANGE_DESCRIPTION, &[]),
        GroupAction::Create { .. } => return stub(T::GROUP_CREATE, &[]),
        GroupAction::Announce => say!(
            "{who} changed this group's settings to allow only admins to send messages",
            who = who
        ),
        GroupAction::NotAnnounce => say!(
            "{who} changed this group's settings to allow all members to send messages",
            who = who
        ),
        GroupAction::Locked { .. } => say!(
            "{who} changed this group's settings to allow only admins to edit this group's info",
            who = who
        ),
        GroupAction::Unlocked => say!(
            "{who} changed this group's settings to allow all members to edit this group's info",
            who = who
        ),
        GroupAction::Ephemeral { expiration: 0, .. } => {
            say!("{who} turned off disappearing messages", who = who)
        }
        GroupAction::Ephemeral { expiration, .. } => say!(
            "{who} turned on disappearing messages: new messages disappear after {time}",
            who = who,
            time = lasting(*expiration),
        ),
        GroupAction::MembershipApprovalMode { enabled: true, .. } => {
            say!(
                "{who} turned on admin approval to join this group",
                who = who
            )
        }
        GroupAction::MembershipApprovalMode { .. } => {
            say!(
                "{who} turned off admin approval to join this group",
                who = who
            )
        }
        GroupAction::RevokeInvite => say!("{who} reset this group's invite link", who = who),
        GroupAction::Delete { .. } => say!("This group was deleted"),
        _ => return None,
    };
    Some(text.encode())
}

/// How long disappearing messages last, as the phone says it.
fn lasting(seconds: u32) -> Composed {
    match seconds {
        86_400 => say_n!("{n} hour|{n} hours", n = 24),
        s if s % 86_400 == 0 => say_n!("{n} day|{n} days", n = s / 86_400),
        s if s % 3_600 == 0 => say_n!("{n} hour|{n} hours", n = s / 3_600),
        s => say_n!("{n} second|{n} seconds", n = s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    fn notice_of(message: &wa::Message, sender: &str) -> String {
        match parse(message) {
            Parsed::Content { body, .. } => match for_sender(body, sender) {
                Body::Notice(text) => crate::i18n::shown(&text).into_owned(),
                other => panic!("not a notice: {other:?}"),
            },
            other => panic!("not shown: {other:?}"),
        }
    }

    #[test]
    fn shared_history_names_who_shared_it_and_with_whom() {
        let mut message = wa::Message::default();
        message.message_history_notice = MessageField::some({
            let mut notice = wa::message::MessageHistoryNotice::default();
            notice.message_history_metadata = MessageField::some({
                let mut meta = wa::message::MessageHistoryMetadata::default();
                meta.history_receivers = vec!["2@s.whatsapp.net".into()];
                meta.message_count = Some(25);
                meta
            });
            notice
        });
        let text = notice_of(&message, "1@s.whatsapp.net");
        assert_eq!(
            text,
            format!(
                "{} shared 25 recent messages with {}",
                person("1@s.whatsapp.net"),
                person("2@s.whatsapp.net")
            )
        );
        assert!(!text.contains(SENDER));
    }

    #[test]
    fn pins_are_notices_and_album_headers_are_hidden() {
        let mut pin = wa::Message::default();
        pin.pin_in_chat_message = MessageField::some(Default::default());
        assert_eq!(
            notice_of(&pin, "1@s.whatsapp.net"),
            format!("{} pinned a message", person("1@s.whatsapp.net"))
        );
        let mut album = wa::Message::default();
        album.album_message = MessageField::some(Default::default());
        assert_eq!(parse(&album), Parsed::Ignore);
    }

    #[test]
    fn comments_show_their_text_as_a_reply() {
        let mut message = wa::Message::default();
        message.comment_message = MessageField::some({
            let mut comment = wa::message::CommentMessage::default();
            comment.message = MessageField::some(wa::Message::text("Genial"));
            comment.target_message_key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("TARGET".into());
                key
            });
            comment
        });
        match parse(&message) {
            Parsed::Content { body, quote, .. } => {
                assert_eq!(body, Body::Text("Genial".into()));
                assert_eq!(quote.map(|q| q.id).as_deref(), Some("TARGET"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn live_group_changes_read_like_the_phones() {
        let me = "1@s.whatsapp.net";
        assert_eq!(
            crate::i18n::shown(&group_notice(&GroupAction::Announce, me, &[]).unwrap()),
            format!(
                "{} changed this group's settings to allow only admins to send messages",
                person(me)
            )
        );
        assert_eq!(
            crate::i18n::shown(&group_notice(&GroupAction::RevokeInvite, "", &[]).unwrap()),
            "Someone reset this group's invite link"
        );
        assert_eq!(lasting(604_800).render(), "7 days");
        assert_eq!(lasting(7_200).render(), "2 hours");
        assert_eq!(lasting(86_400).render(), "24 hours");
        // Removing oneself is leaving, as in history sync.
        let left = stub_notice(
            Some(wa::web_message_info::StubType::GROUP_PARTICIPANT_REMOVE),
            &[me.to_owned()],
            me,
        );
        assert_eq!(
            crate::i18n::shown(&left.unwrap()),
            format!("{} left", person(me))
        );
    }

    #[test]
    fn video_notes_are_videos() {
        let mut message = wa::Message::default();
        message.ptv_message = MessageField::some({
            let mut video = wa::message::VideoMessage::default();
            video.seconds = Some(12);
            video
        });
        assert!(matches!(
            body_of(&message),
            Body::Video {
                seconds: 12,
                gif: false,
                ..
            }
        ));
    }

    #[test]
    fn text_and_reaction() {
        assert_eq!(
            parse(&wa::Message::text("hola")),
            Parsed::Content {
                body: Body::Text("hola".into()),
                quote: None,
                mentions: vec![]
            }
        );
        let mut message = wa::Message::default();
        message.reaction_message = MessageField::some({
            let mut reaction = wa::message::ReactionMessage::default();
            reaction.text = Some("👍".into());
            reaction.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("ABC".into());
                key
            });
            reaction
        });
        assert_eq!(
            parse(&message),
            Parsed::Reaction {
                target: "ABC".into(),
                emoji: "👍".into()
            }
        );
    }

    #[test]
    fn link_previews_come_only_from_the_message() {
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some("mirá https://example.com/a".into());
            ext.matched_text = Some("example.com/a".into());
            ext.title = Some(" Cabañas ".into());
            ext
        });
        let link = link_of(&message).expect("preview");
        assert_eq!(link.url, "https://example.com/a");
        assert_eq!(link.title.as_deref(), Some("Cabañas"));
        // Another scheme is not opened: the text's own link stands in.
        if let Some(ext) = message.extended_text_message.as_option_mut() {
            ext.matched_text = Some("javascript://x".into());
        }
        assert_eq!(link_of(&message).unwrap().url, "https://example.com/a");
        // A preview naming an address the text does not show opens the shown one.
        if let Some(ext) = message.extended_text_message.as_option_mut() {
            ext.matched_text = Some("https://evil.example/x".into());
        }
        assert_eq!(link_of(&message).unwrap().url, "https://example.com/a");
        // With no link in the text there is nothing to open.
        if let Some(ext) = message.extended_text_message.as_option_mut() {
            ext.text = Some("mirá esto".into());
        }
        assert_eq!(link_of(&message), None);
        if let Some(ext) = message.extended_text_message.as_option_mut() {
            ext.text = Some("mirá https://example.com/a".into());
        }
        // No title and no picture: no preview at all.
        if let Some(ext) = message.extended_text_message.as_option_mut() {
            ext.title = None;
        }
        assert_eq!(link_of(&message), None);
        assert_eq!(link_of(&wa::Message::text("https://example.com")), None);
    }

    #[test]
    fn revoke() {
        let mut message = wa::Message::default();
        message.protocol_message = MessageField::some({
            let mut protocol = wa::message::ProtocolMessage::default();
            protocol.r#type = Some(ProtocolType::REVOKE);
            protocol.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("XYZ".into());
                key
            });
            protocol
        });
        assert_eq!(
            parse(&message),
            Parsed::Revoke {
                target: "XYZ".into()
            }
        );
    }

    #[test]
    fn sound_stickers_say_they_have_a_sound() {
        let sticker = |audio: bool| {
            let mut sticker = wa::message::StickerMessage::default();
            sticker.is_animated = Some(true);
            if audio {
                let mut sound = wa::message::AudioMessage::default();
                sound.seconds = Some(4);
                sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
                    sound,
                )));
            }
            sticker
        };
        // As phones send it: the sticker inside `audioStickerMessage`.
        let mut inner = wa::Message::default();
        inner.sticker_message = MessageField::some(sticker(true));
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut message = wa::Message::default();
        message.audio_sticker_message = MessageField::some(wrapper);
        assert_eq!(
            parse(&message),
            Parsed::Content {
                body: Body::Sticker {
                    animated: true,
                    sound: true
                },
                quote: None,
                mentions: vec![]
            }
        );
        let mut plain = wa::Message::default();
        plain.sticker_message = MessageField::some(sticker(false));
        assert_eq!(
            body_of(&plain),
            Body::Sticker {
                animated: true,
                sound: false
            }
        );
    }
}
