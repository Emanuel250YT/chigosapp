//! View-once messages. WhatsApp never gives their media to linked devices: a received one reaches
//! this device as a stub (`<unavailable type="view_once">`, see the session), and history sync
//! hands them over inside `viewOnceMessage`, `viewOnceMessageV2` or `viewOnceMessageV2Extension`.
//! Either way the window only says there is one, and the store keeps the kind of media and what
//! it replied to: never the media's keys, path, thumbnail or caption, so it cannot be shown or
//! downloaded from here. Our own are sent the way WhatsApp's clients send them and whatsapp-rust
//! reads them: the photo or video flagged `view_once` inside `viewOnceMessageV2`.

use std::borrow::Cow;

use anyhow::Result;
use whatsapp_rust::prelude::{MessageExt, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::ViewOnceKind;

/// The kind of a view-once message's media, or `None` when the message is not view-once. A
/// wrapper or the media's own `view_once` flag makes it one, as the library tells them.
pub fn kind_of(message: &wa::Message) -> Option<ViewOnceKind> {
    if !message.is_view_once() {
        return None;
    }
    let base = message.get_base_message();
    Some(if base.image_message.is_set() {
        ViewOnceKind::Photo
    } else if base.video_message.is_set() || base.ptv_message.is_set() {
        ViewOnceKind::Video
    } else if base.audio_message.is_set() {
        ViewOnceKind::Voice
    } else {
        ViewOnceKind::Unknown
    })
}

/// What the store keeps of a view-once message: the kind of media it held (flagged view-once,
/// inside the wrapper WhatsApp uses for that kind) and what it replied to. Nothing that reaches
/// the media itself.
pub fn stored_form(message: &wa::Message, kind: ViewOnceKind) -> wa::Message {
    let context: MessageField<wa::ContextInfo> = message.context_info().cloned().into();
    let mut inner = wa::Message::default();
    match kind {
        ViewOnceKind::Photo => {
            let mut image = wa::message::ImageMessage::default();
            image.view_once = Some(true);
            image.context_info = context;
            inner.image_message = MessageField::some(image);
        }
        ViewOnceKind::Video => {
            let mut video = wa::message::VideoMessage::default();
            video.view_once = Some(true);
            video.context_info = context;
            inner.video_message = MessageField::some(video);
        }
        ViewOnceKind::Voice => {
            let mut audio = wa::message::AudioMessage::default();
            audio.ptt = Some(true);
            audio.view_once = Some(true);
            audio.context_info = context;
            inner.audio_message = MessageField::some(audio);
        }
        ViewOnceKind::Unknown => {}
    }
    wrap(inner, kind)
}

/// [`stored_form`] of a message when it is view-once.
pub fn sanitized(message: &wa::Message) -> Option<wa::Message> {
    kind_of(message).map(|kind| stored_form(message, kind))
}

/// The form a received or synced message is stored in: its innermost message (what the window
/// draws and downloads from), except a view-once one, which keeps only its [`stored_form`].
pub fn storable(message: &wa::Message) -> Cow<'_, wa::Message> {
    match sanitized(message) {
        Some(safe) => Cow::Owned(safe),
        None => Cow::Borrowed(message.get_base_message()),
    }
}

/// What is stored for a view-once message that reached this device as WhatsApp's stub: only
/// that it is one.
pub fn stub() -> wa::Message {
    wrap(wa::Message::default(), ViewOnceKind::Unknown)
}

/// Our photo or video as a view-once message: the media flagged `view_once` inside
/// `viewOnceMessageV2`, as whatsapp-rust's own view-once tests build it (the library then adds
/// the stanza's `<meta view_once="true"/>`). No thumbnail goes along: the other side sees what
/// it is only when they open it. Anything else cannot be sent view once.
pub fn for_sending(mut message: wa::Message) -> Result<wa::Message> {
    let kind = if let Some(image) = message.image_message.as_option_mut() {
        image.view_once = Some(true);
        image.jpeg_thumbnail = None;
        ViewOnceKind::Photo
    } else if let Some(video) = message.video_message.as_option_mut() {
        anyhow::ensure!(
            video.gif_playback != Some(true),
            "GIFs cannot be sent view once"
        );
        video.view_once = Some(true);
        video.jpeg_thumbnail = None;
        ViewOnceKind::Video
    } else {
        anyhow::bail!("only photos and videos can be sent view once");
    };
    Ok(wrap(message, kind))
}

/// `inner` inside the wrapper WhatsApp uses for this kind: voice messages go in
/// `viewOnceMessageV2Extension`, the rest in `viewOnceMessageV2`.
fn wrap(inner: wa::Message, kind: ViewOnceKind) -> wa::Message {
    let mut wrapper = wa::message::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    let mut message = wa::Message::default();
    if kind == ViewOnceKind::Voice {
        message.view_once_message_v2_extension = MessageField::some(wrapper);
    } else {
        message.view_once_message_v2 = MessageField::some(wrapper);
    }
    message
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::prelude::{MessageBuilderExt, ProtoMessage};
    use whatsapp_rust::wacore::send::{
        media_type_from_message, message_meta_from_message, stanza_type_from_message,
    };

    use super::*;
    use crate::convert::{Parsed, parse};
    use crate::db::{Db, Stored};
    use crate::model::{Body, Shared, Status};

    /// A photo as a phone sends it: keys, path, thumbnail and caption.
    fn photo() -> wa::Message {
        let mut image = wa::message::ImageMessage::default();
        image.url = Some("https://mmg.whatsapp.net/v/t62/secret.enc".into());
        image.direct_path = Some("/v/t62/secret.enc".into());
        image.media_key = Some(vec![7; 32]);
        image.file_sha256 = Some(vec![8; 32]);
        image.file_enc_sha256 = Some(vec![9; 32]);
        image.jpeg_thumbnail = Some(vec![0xFF, 0xD8, 1, 2, 3]);
        image.caption = Some("only once".into());
        image.width = Some(800);
        image.height = Some(600);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        message
    }

    fn video() -> wa::Message {
        let mut video = wa::message::VideoMessage::default();
        video.media_key = Some(vec![7; 32]);
        video.direct_path = Some("/v/t62/video.enc".into());
        video.jpeg_thumbnail = Some(vec![1, 2, 3]);
        video.seconds = Some(9);
        let mut message = wa::Message::default();
        message.video_message = MessageField::some(video);
        message
    }

    fn voice() -> wa::Message {
        let mut audio = wa::message::AudioMessage::default();
        audio.ptt = Some(true);
        audio.media_key = Some(vec![7; 32]);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(audio);
        message
    }

    fn future_proof(inner: wa::Message) -> MessageField<wa::message::FutureProofMessage> {
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        MessageField::some(wrapper)
    }

    fn v1(inner: wa::Message) -> wa::Message {
        let mut message = wa::Message::default();
        message.view_once_message = future_proof(inner);
        message
    }

    fn v2(inner: wa::Message) -> wa::Message {
        let mut message = wa::Message::default();
        message.view_once_message_v2 = future_proof(inner);
        message
    }

    fn v2_extension(inner: wa::Message) -> wa::Message {
        let mut message = wa::Message::default();
        message.view_once_message_v2_extension = future_proof(inner);
        message
    }

    fn ephemeral(inner: wa::Message) -> wa::Message {
        let mut message = wa::Message::default();
        message.ephemeral_message = future_proof(inner);
        message
    }

    fn round_trip(message: &wa::Message) -> wa::Message {
        wa::Message::decode_from_slice(&message.encode_to_vec()).unwrap()
    }

    fn body(message: &wa::Message) -> Body {
        match parse(message) {
            Parsed::Content { body, .. } => body,
            other => panic!("not content: {other:?}"),
        }
    }

    #[test]
    fn every_wrapper_and_the_inline_flag_make_a_view_once_message() {
        assert_eq!(kind_of(&v1(photo())), Some(ViewOnceKind::Photo));
        assert_eq!(kind_of(&v2(photo())), Some(ViewOnceKind::Photo));
        assert_eq!(kind_of(&v2(video())), Some(ViewOnceKind::Video));
        assert_eq!(kind_of(&v2_extension(voice())), Some(ViewOnceKind::Voice));
        // Inside a disappearing message too.
        assert_eq!(kind_of(&ephemeral(v2(video()))), Some(ViewOnceKind::Video));
        // Modern clients flag the media itself, with or without a wrapper.
        let mut flagged = photo();
        if let Some(image) = flagged.image_message.as_option_mut() {
            image.view_once = Some(true);
        }
        assert_eq!(kind_of(&flagged), Some(ViewOnceKind::Photo));
        // A wrapper whose media this build does not know still is one.
        assert_eq!(
            kind_of(&v2(wa::Message::default())),
            Some(ViewOnceKind::Unknown)
        );
        // Plain media is not.
        assert_eq!(kind_of(&photo()), None);
        assert_eq!(kind_of(&ephemeral(video())), None);
        assert_eq!(kind_of(&wa::Message::text("hola")), None);
    }

    #[test]
    fn view_once_messages_show_only_what_they_are() {
        assert_eq!(
            body(&v2(photo())),
            Body::ViewOnce {
                kind: ViewOnceKind::Photo
            }
        );
        assert_eq!(
            body(&v1(video())),
            Body::ViewOnce {
                kind: ViewOnceKind::Video
            }
        );
        assert_eq!(
            body(&v2_extension(voice())),
            Body::ViewOnce {
                kind: ViewOnceKind::Voice
            }
        );
        // The stub linked devices get says nothing more, and survives the store.
        let stub = round_trip(&stub());
        assert_eq!(
            body(&stub),
            Body::ViewOnce {
                kind: ViewOnceKind::Unknown
            }
        );
        assert_eq!(body(&stub).summary(), "View once message");
        assert_eq!(body(&v2(photo())).summary(), "View once photo");
        assert_eq!(body(&v1(video())).summary(), "View once video");
        assert_eq!(
            body(&v2_extension(voice())).summary(),
            "View once voice message"
        );
        // A reply to one quotes it as what it is, not as a photo.
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("QUOTED".into());
        context.quoted_message = MessageField::some(v2(photo()));
        let reply = wa::Message::text_with_context("wow", context);
        match parse(&reply) {
            Parsed::Content {
                quote: Some(quote), ..
            } => assert_eq!(crate::i18n::shown(&quote.summary), "View once photo"),
            other => panic!("no quote: {other:?}"),
        }
    }

    #[test]
    fn the_stored_form_keeps_no_way_to_the_media() {
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("ANSWERED".into());
        let mut message = photo();
        if let Some(image) = message.image_message.as_option_mut() {
            image.context_info = MessageField::some(context);
        }
        let received = v2(message);
        let stored = round_trip(&storable(&received));
        let image = stored
            .get_base_message()
            .image_message
            .as_option()
            .expect("still a photo");
        assert_eq!(image.view_once, Some(true));
        assert_eq!(image.media_key, None);
        assert_eq!(image.url, None);
        assert_eq!(image.direct_path, None);
        assert_eq!(image.file_sha256, None);
        assert_eq!(image.jpeg_thumbnail, None);
        assert_eq!(image.caption, None);
        // What it answered stays, so the quote still shows.
        assert_eq!(
            image
                .context_info
                .as_option()
                .and_then(|c| c.stanza_id.as_deref()),
            Some("ANSWERED")
        );
        assert_eq!(kind_of(&stored), Some(ViewOnceKind::Photo));
        // Storing it again changes nothing.
        assert_eq!(storable(&stored).into_owned(), stored);
        // Anything else is stored as its innermost message, as before.
        let plain = ephemeral(photo());
        assert_eq!(storable(&plain).into_owned(), photo());
    }

    #[test]
    fn the_store_never_keeps_view_once_media_nor_lists_it() {
        let db = Db::memory().unwrap();
        let chat = "5491111111111@s.whatsapp.net";
        let store = |id: &str, ts: i64, raw: &wa::Message| {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat,
                    id,
                    sender: chat,
                    push_name: None,
                    from_me: false,
                    ts,
                    status: Status::None,
                    raw: Some(raw),
                    notice: None,
                })
            })
            .unwrap();
        };
        // Stored whole, as our own sends are: the keys go anyway.
        store("A", 10, &v2(photo()));
        store("B", 20, &stub());
        let raw = db.raw(chat, "A").unwrap().unwrap();
        let image = raw.get_base_message().image_message.as_option().unwrap();
        assert_eq!(image.media_key, None);
        assert_eq!(image.direct_path, None);
        // The chat list says what came, and nothing is found by the caption.
        let chats = db.chats().unwrap();
        assert_eq!(crate::i18n::shown(&chats[0].preview), "View once message");
        assert!(
            db.search(chat, &crate::search::query("once"), None, 10)
                .unwrap()
                .is_empty()
        );
        assert!(
            db.search(chat, &crate::search::query("only"), None, 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(db.classify_shared(chat).unwrap(), 0);
        assert!(db.shared(chat, Shared::Media, 10).unwrap().is_empty());
        assert_eq!(
            db.message(chat, "A").unwrap().unwrap().body,
            Body::ViewOnce {
                kind: ViewOnceKind::Photo
            }
        );
    }

    #[test]
    fn rows_listed_as_media_before_view_once_was_known_leave_the_lists() {
        let db = Db::memory().unwrap();
        let chat = "5491111111111@s.whatsapp.net";
        let mut flagged = photo();
        if let Some(image) = flagged.image_message.as_option_mut() {
            image.view_once = Some(true);
        }
        db.write(|b| {
            for (id, ts) in [("OLD", 10), ("NEW", 20)] {
                b.insert_message(&Stored {
                    chat,
                    id,
                    sender: chat,
                    push_name: None,
                    from_me: false,
                    ts,
                    status: Status::None,
                    raw: Some(&photo()),
                    notice: None,
                })?;
            }
            Ok(())
        })
        .unwrap();
        // An older version stored a view-once photo as a plain one, keys and caption included,
        // and sorted it into the media.
        db.lock_for_tests()
            .execute(
                "UPDATE messages SET raw = ?1 WHERE id = 'OLD'",
                [flagged.encode_to_vec()],
            )
            .unwrap();
        let media = db.shared(chat, Shared::Media, 10).unwrap();
        let ids: Vec<&str> = media.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["NEW"]);
        assert_eq!(db.shared_count(chat).unwrap(), 1);
    }

    #[test]
    fn sent_view_once_media_has_the_shape_the_library_expects() {
        let sent = for_sending(photo()).unwrap();
        // Only the wrapper at the top, the photo flagged inside it, with no thumbnail.
        assert!(sent.view_once_message_v2.is_set());
        assert!(sent.image_message.is_unset());
        let inner = sent
            .view_once_message_v2
            .as_option()
            .and_then(|w| w.message.as_option())
            .unwrap();
        let image = inner.image_message.as_option().unwrap();
        assert_eq!(image.view_once, Some(true));
        assert_eq!(image.jpeg_thumbnail, None);
        assert_eq!(image.media_key.as_deref(), Some(&[7; 32][..]));
        assert!(sent.is_view_once());
        // The library reads it as a view-once photo: media stanza, image media type, and the
        // `<meta view_once="true"/>` WhatsApp needs.
        assert_eq!(stanza_type_from_message(&sent), "media");
        assert_eq!(media_type_from_message(&sent), Some("image"));
        let meta = message_meta_from_message(&sent).expect("view-once meta");
        assert_eq!(meta.tag, "meta");
        assert_eq!(
            meta.attrs().optional_string("view_once").unwrap().as_ref(),
            "true"
        );

        let sent = for_sending(video()).unwrap();
        let inner = sent
            .view_once_message_v2
            .as_option()
            .and_then(|w| w.message.as_option())
            .unwrap();
        let sent_video = inner.video_message.as_option().unwrap();
        assert_eq!(sent_video.view_once, Some(true));
        assert_eq!(sent_video.jpeg_thumbnail, None);
        assert_eq!(media_type_from_message(&sent), Some("video"));
        assert!(message_meta_from_message(&sent).is_some());
        assert_eq!(kind_of(&sent), Some(ViewOnceKind::Video));

        // Documents and GIFs cannot be view once.
        let mut document = wa::Message::default();
        document.document_message = MessageField::some(Default::default());
        assert!(for_sending(document).is_err());
        let mut gif = video();
        if let Some(video) = gif.video_message.as_option_mut() {
            video.gif_playback = Some(true);
        }
        assert!(for_sending(gif).is_err());
        // A plain photo carries no view-once meta.
        assert!(message_meta_from_message(&photo()).is_none());
    }
}
