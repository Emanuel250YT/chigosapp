//! Protocol messages into what the interface draws.

use std::sync::Arc;

use wa::message::protocol_message::Type as ProtocolType;
use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Body, LinkPreview, Quote, Status, bare_jid, person};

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
    if message.poll_update_message.as_option().is_some() {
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
    if let Some(video) = message.video_message.as_option() {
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
        .or_else(|| message.poll_creation_message_v3.as_option());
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
    if let Some(caption) = message.get_caption() {
        return Body::Text(caption.to_owned());
    }
    Body::Unsupported("Message not supported yet: open it on your phone".to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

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
