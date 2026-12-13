//! Protocol messages into what the interface draws.

use std::sync::Arc;

use wa::message::protocol_message::Type as ProtocolType;
use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::wacore::stanza::groups::GroupNotificationAction as GroupAction;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Body, LinkPreview, Quote, Status, bare_jid, person};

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
            .map(|q| content_of(q).summary())
            .unwrap_or_default();
        Some(Quote {
            id,
            sender: c.participant.clone(),
            summary,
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

/// What an unwrapped message shows (see [`content_of`] for whole messages).
pub fn body_of(message: &wa::Message) -> Body {
    if let Some(text) = message.conversation.as_deref() {
        return Body::Text(text.to_owned());
    }
    if let Some(ext) = message.extended_text_message.as_option() {
        return Body::Text(ext.text.clone().unwrap_or_default());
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
            .clone()
            .or_else(|| doc.title.clone())
            .unwrap_or_else(|| "Document".to_owned());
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
            name: location.name.clone().or_else(|| location.address.clone()),
        };
    }
    if let Some(location) = message.live_location_message.as_option() {
        return Body::Location {
            latitude: location.degrees_latitude.unwrap_or(0.0),
            longitude: location.degrees_longitude.unwrap_or(0.0),
            name: Some("Live location".to_owned()),
        };
    }
    if let Some(contact) = message.contact_message.as_option() {
        return Body::Contact {
            name: contact
                .display_name
                .clone()
                .unwrap_or_else(|| "Contact".to_owned()),
        };
    }
    if let Some(contacts) = message.contacts_array_message.as_option() {
        let name = contacts
            .display_name
            .clone()
            .unwrap_or_else(|| format!("{} contacts", contacts.contacts.len()));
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
        return Body::Notice("📞 Call".to_owned());
    }
    if let Some(body) = other_kinds(message) {
        return body;
    }
    if let Some(caption) = message.get_caption() {
        return Body::Text(caption.to_owned());
    }
    Body::Unsupported("Message not supported yet: open it on your phone".to_owned())
}

/// Kinds drawn as text or as a notice: shared history, pins, events, invitations, sticker
/// packs, and what businesses and AI chats send.
fn other_kinds(message: &wa::Message) -> Option<Body> {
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
        let what = match count {
            Some(1) => "1 recent message".to_owned(),
            Some(n) => format!("{n} recent messages"),
            None => "recent messages".to_owned(),
        };
        let receivers: Vec<String> = history
            .map(|h| h.history_receivers.iter().map(|r| person(r)).collect())
            .unwrap_or_default();
        let with = if receivers.is_empty() {
            "new members".to_owned()
        } else {
            receivers.join(", ")
        };
        return Some(Body::Notice(format!("{SENDER} shared {what} with {with}")));
    }
    if let Some(pin) = message.pin_in_chat_message.as_option() {
        use wa::message::pin_in_chat_message::Type;
        let done = if pin.r#type == Some(Type::UNPIN_FOR_ALL) {
            "unpinned"
        } else {
            "pinned"
        };
        return Some(Body::Notice(format!("{SENDER} {done} a message")));
    }
    if let Some(event) = message.event_message.as_option() {
        let mut lines = vec![format!(
            "📅 {}{}",
            event.name.as_deref().unwrap_or("Event"),
            if event.is_canceled == Some(true) {
                " (canceled)"
            } else {
                ""
            }
        )];
        if let Some(start) = event.start_time.and_then(when) {
            lines.push(start);
        }
        if let Some(place) = event
            .location
            .as_option()
            .and_then(|l| l.name.clone().or_else(|| l.address.clone()))
        {
            lines.push(format!("📍 {place}"));
        }
        if let Some(description) = event.description.as_deref().filter(|d| !d.is_empty()) {
            lines.push(description.to_owned());
        }
        return Some(Body::Text(lines.join("\n")));
    }
    if let Some(invite) = message.group_invite_message.as_option() {
        let name = invite.group_name.as_deref().unwrap_or("a group");
        let mut text = format!("👥 Invitation to join {name}");
        if let Some(caption) = invite.caption.as_deref().filter(|c| !c.is_empty()) {
            text.push('\n');
            text.push_str(caption);
        }
        return Some(Body::Text(text));
    }
    if let Some(pack) = message.sticker_pack_message.as_option() {
        let name = pack.name.as_deref().unwrap_or("Stickers");
        let count = pack.stickers.len();
        return Some(Body::Text(if count > 0 {
            format!("🗂️ Sticker pack: {name} ({count} stickers)")
        } else {
            format!("🗂️ Sticker pack: {name}")
        }));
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
    text.map(Body::Text)
}

/// An event's start, in local time.
fn when(seconds: i64) -> Option<String> {
    use chrono::TimeZone;
    let time = chrono::Local.timestamp_opt(seconds, 0).single()?;
    Some(format!("🕒 {}", time.format("%a %-d %b %Y, %H:%M")))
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

/// Group events that history sync stores as stub messages (created, added, left, subject changed).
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
        person(actor)
    } else {
        "Someone".to_owned()
    };
    let people = || {
        let jids: Vec<&String> = params.iter().filter(|p| p.contains('@')).collect();
        if jids.is_empty() {
            "someone".to_owned()
        } else {
            jids.iter()
                .map(|p| person(p))
                .collect::<Vec<_>>()
                .join(", ")
        }
    };
    let several = params.len() > 1;
    let by_themselves = !actor_known || params.iter().any(|p| bare_jid(p) == bare_jid(actor));
    let text = match stub? {
        T::GROUP_CREATE if first.is_empty() => format!("{who} created this group"),
        T::GROUP_CREATE => format!("{who} created group \"{first}\""),
        T::GROUP_CHANGE_SUBJECT => format!("{who} changed the group name to \"{first}\""),
        T::GROUP_CHANGE_DESCRIPTION => format!("{who} changed the group description"),
        T::GROUP_CHANGE_ICON => format!("{who} changed this group's icon"),
        T::GROUP_PARTICIPANT_ADD if by_themselves => format!("{} joined", people()),
        T::GROUP_PARTICIPANT_ADD => format!("{who} added {}", people()),
        T::GROUP_PARTICIPANT_INVITE => format!("{} joined using an invite link", people()),
        T::GROUP_PARTICIPANT_ACCEPT
        | T::GROUP_PARTICIPANT_LINKED_GROUP_JOIN
        | T::GROUP_PARTICIPANT_JOINED_GROUP_AND_PARENT_GROUP => format!("{} joined", people()),
        T::GROUP_PARTICIPANT_REMOVE if by_themselves => format!("{} left", people()),
        T::GROUP_PARTICIPANT_REMOVE => format!("{who} removed {}", people()),
        T::GROUP_PARTICIPANT_LEAVE => format!("{} left", people()),
        T::GROUP_PARTICIPANT_PROMOTE | T::COMMUNITY_PARTICIPANT_PROMOTE if several => {
            format!("{} are now admins", people())
        }
        T::GROUP_PARTICIPANT_PROMOTE | T::COMMUNITY_PARTICIPANT_PROMOTE => {
            format!("{} is now an admin", people())
        }
        T::GROUP_PARTICIPANT_DEMOTE | T::COMMUNITY_PARTICIPANT_DEMOTE => {
            format!("{} no longer admin", people())
        }
        T::GROUP_PARTICIPANT_CHANGE_NUMBER => format!("{who} changed their phone number"),
        T::CALL_MISSED_VOICE => "📞 Missed voice call".to_owned(),
        T::CALL_MISSED_VIDEO => "📹 Missed video call".to_owned(),
        _ => return None,
    };
    Some(text)
}

/// What a group notification that came live says in the chat ("Ana left", "Ana added Leo"),
/// worded like the same change in history sync. `actor` is who made it (empty when not known),
/// `people` the members it names, both as stored chat keys.
pub fn group_notice(action: &GroupAction, actor: &str, people: &[String]) -> Option<String> {
    use wa::web_message_info::StubType as T;
    let stub = |stub: T, params: &[String]| stub_notice(Some(stub), params, actor);
    let who = if actor.is_empty() {
        "Someone".to_owned()
    } else {
        person(actor)
    };
    match action {
        GroupAction::Add { reason, .. } if reason.as_deref() == Some("invite") => {
            stub(T::GROUP_PARTICIPANT_INVITE, people)
        }
        GroupAction::Add { .. } => stub(T::GROUP_PARTICIPANT_ADD, people),
        GroupAction::Remove { .. } => stub(T::GROUP_PARTICIPANT_REMOVE, people),
        GroupAction::Promote { .. } => stub(T::GROUP_PARTICIPANT_PROMOTE, people),
        GroupAction::Demote { .. } => stub(T::GROUP_PARTICIPANT_DEMOTE, people),
        GroupAction::Subject { subject, .. } => {
            stub(T::GROUP_CHANGE_SUBJECT, std::slice::from_ref(subject))
        }
        GroupAction::Description { .. } => stub(T::GROUP_CHANGE_DESCRIPTION, &[]),
        GroupAction::Create { .. } => stub(T::GROUP_CREATE, &[]),
        GroupAction::Announce => Some(format!(
            "{who} changed this group's settings to allow only admins to send messages"
        )),
        GroupAction::NotAnnounce => Some(format!(
            "{who} changed this group's settings to allow all members to send messages"
        )),
        GroupAction::Locked { .. } => Some(format!(
            "{who} changed this group's settings to allow only admins to edit this group's info"
        )),
        GroupAction::Unlocked => Some(format!(
            "{who} changed this group's settings to allow all members to edit this group's info"
        )),
        GroupAction::Ephemeral { expiration: 0, .. } => {
            Some(format!("{who} turned off disappearing messages"))
        }
        GroupAction::Ephemeral { expiration, .. } => Some(format!(
            "{who} turned on disappearing messages: new messages disappear after {}",
            lasting(*expiration)
        )),
        GroupAction::MembershipApprovalMode { enabled, .. } => Some(format!(
            "{who} turned {} admin approval to join this group",
            if *enabled { "on" } else { "off" }
        )),
        GroupAction::RevokeInvite => Some(format!("{who} reset this group's invite link")),
        GroupAction::Delete { .. } => Some("This group was deleted".to_owned()),
        _ => None,
    }
}

/// How long disappearing messages last, as the phone says it.
fn lasting(seconds: u32) -> String {
    match seconds {
        86_400 => "24 hours".to_owned(),
        604_800 => "7 days".to_owned(),
        7_776_000 => "90 days".to_owned(),
        s if s % 86_400 == 0 => format!("{} days", s / 86_400),
        s if s % 3_600 == 0 => format!("{} hours", s / 3_600),
        s => format!("{s} seconds"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    fn notice_of(message: &wa::Message, sender: &str) -> String {
        match parse(message) {
            Parsed::Content { body, .. } => match for_sender(body, sender) {
                Body::Notice(text) => text,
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
            group_notice(&GroupAction::Announce, me, &[]).unwrap(),
            format!(
                "{} changed this group's settings to allow only admins to send messages",
                person(me)
            )
        );
        assert_eq!(
            group_notice(&GroupAction::RevokeInvite, "", &[]).unwrap(),
            "Someone reset this group's invite link"
        );
        assert_eq!(lasting(604_800), "7 days");
        assert_eq!(lasting(7_200), "2 hours");
        // Removing oneself is leaving, as in history sync.
        let left = stub_notice(
            Some(wa::web_message_info::StubType::GROUP_PARTICIPANT_REMOVE),
            &[me.to_owned()],
            me,
        );
        assert_eq!(left.unwrap(), format!("{} left", person(me)));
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
