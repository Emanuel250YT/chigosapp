//! Media whose download reference expired. WhatsApp's CDN forgets files after a while while the
//! phone keeps them, so the client asks the phone to upload the file again (a "media retry"
//! receipt to our own account, answered by a `mediaretry` notification carrying a new direct
//! path), stores the new path with the message and downloads once more. Nothing here loops: one
//! request, then one more download.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use whatsapp_rust::download::{
    ClientDownloadError, DownloadLimits, DownloadParams, Downloadable, MediaDecryptionError,
};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{ErrorChainExt, MediaRetryResult, MediaReuploadError, MediaReuploadRequest};

use crate::i18n::said;
use crate::paths;
use crate::session::{Ingest, said_not_stored, said_nothing_to_download};

/// Requests to the phone running at once, whatever asked for them (chats, the info panel's media
/// grid, the stickers tab). The library would run up to 32.
pub(super) const AT_ONCE: usize = 3;

/// Why expired media could not be had again. Its text is shown on screen (in the interface's
/// language there, see [`said`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// The phone answered that it no longer has the file.
    NotOnPhone,
    /// The phone answered with an error, or its new upload was refused too.
    PhoneFailed,
    /// The phone did not answer in time (it may be off or offline).
    NoAnswer,
    /// WhatsApp's server turned the request down.
    Refused,
    /// Not connected, or not linked, right now.
    NotConnected,
    /// The message cannot be asked about: no media key, a channel, or a group message without
    /// its sender.
    CannotAsk,
    /// No stored message carries the media any more (a favorite sticker never seen in a chat).
    NoMessage,
}

impl Unavailable {
    /// Whether asking again soon is pointless: the answer would be the same.
    pub fn lasting(self) -> bool {
        matches!(
            self,
            Self::NotOnPhone | Self::PhoneFailed | Self::CannotAsk | Self::NoMessage
        )
    }

    /// A few words for the debug log.
    pub fn label(self) -> &'static str {
        match self {
            Self::NotOnPhone => "not on the phone",
            Self::PhoneFailed => "phone failed",
            Self::NoAnswer => "no answer",
            Self::Refused => "refused",
            Self::NotConnected => "not connected",
            Self::CannotAsk => "cannot ask",
            Self::NoMessage => "no stored message",
        }
    }
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotOnPhone => said(
                "this media is no longer on your phone; ask the sender to send it again",
                t!("this media is no longer on your phone; ask the sender to send it again"),
            ),
            Self::PhoneFailed => said(
                "your phone could not upload this media again",
                t!("your phone could not upload this media again"),
            ),
            Self::NoAnswer => said(
                "your phone did not answer the request for this media; try again with it online",
                t!(
                    "your phone did not answer the request for this media; try again with it online"
                ),
            ),
            Self::Refused => said(
                "WhatsApp turned down the request for this media",
                t!("WhatsApp turned down the request for this media"),
            ),
            Self::NotConnected => said("not connected", t!("not connected")),
            Self::CannotAsk => said(
                "this media expired and cannot be asked for again",
                t!("this media expired and cannot be asked for again"),
            ),
            Self::NoMessage => said(
                "this media expired and no stored message carries it",
                t!("this media expired and no stored message carries it"),
            ),
        })
    }
}

impl std::error::Error for Unavailable {}

/// What a download does when the CDN no longer has the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    /// Asks the phone to upload it again, once (the person asked for this media).
    AskPhone,
    /// Gives up with [`Expired`]: downloads nobody asked for (the background ones in
    /// `autodownload`) never bother the phone.
    CdnOnly,
}

impl Recovery {
    /// Whether an expired reference is taken to the phone.
    pub fn asks_phone(self) -> bool {
        self == Recovery::AskPhone
    }
}

/// The CDN no longer has the file, and the download was not to ask the phone for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expired;

impl std::fmt::Display for Expired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(said(
            "this media expired on WhatsApp's servers",
            t!("this media expired on WhatsApp's servers"),
        ))
    }
}

impl std::error::Error for Expired {}

/// Whether a download failed because its reference expired or was revoked: the CDN refused it
/// (the library's `ReferenceRejected`: 401 after a fresh route, 403, 404 or 410). Only a new
/// upload by the phone fixes that.
pub fn expired(error: &ClientDownloadError) -> bool {
    matches!(error, ClientDownloadError::ReferenceRejected(_))
        || matches!(error.http_status(), Some(403 | 404 | 410))
}

/// Whether the file downloaded did not match its reference (its MAC or its hash).
pub fn bad_file(error: &ClientDownloadError) -> bool {
    error
        .sources()
        .any(|cause| cause.is::<MediaDecryptionError>())
}

/// The media a stored message downloads, and what to call it in the log. Same order as
/// [`Ingest::download`]'s file names.
/// View-once media is never downloaded here (WhatsApp keeps it for the phone).
pub fn media_of(message: &wa::Message) -> Option<(&dyn Downloadable, &'static str)> {
    if message.is_view_once() {
        return None;
    }
    let base = message.get_base_message();
    if let Some(image) = base.image_message.as_option() {
        return Some((image, "photo"));
    }
    if let Some(video) = base
        .video_message
        .as_option()
        .or_else(|| base.ptv_message.as_option())
    {
        let kind = if video.gif_playback == Some(true) {
            "GIF"
        } else {
            "video"
        };
        return Some((video, kind));
    }
    if let Some(audio) = base.audio_message.as_option() {
        return Some((audio, "audio"));
    }
    if let Some(sticker) = base.sticker_message.as_option() {
        return Some((sticker, "sticker"));
    }
    base.document_message
        .as_option()
        .map(|document| (document as &dyn Downloadable, "document"))
}

/// The message inside its wrappers (ephemeral, view once, sound sticker, edited…), to change:
/// the same wrappers, in the same order, as the library's `get_base_message`.
fn base_mut(message: &mut wa::Message) -> &mut wa::Message {
    let mut current = message;
    for _ in 0..32 {
        macro_rules! peel {
            ($($field:ident),* $(,)?) => {$(
                if current.$field.as_option().is_some_and(|w| w.message.is_set()) {
                    current = current
                        .$field
                        .as_option_mut()
                        .and_then(|w| w.message.as_option_mut())
                        .expect("checked just above");
                    continue;
                }
            )*};
        }
        peel!(
            device_sent_message,
            ephemeral_message,
            view_once_message,
            view_once_message_v2,
            view_once_message_v2_extension,
            document_with_caption_message,
            group_mentioned_message,
            bot_invoke_message,
            associated_child_message,
            poll_creation_option_image_message,
            event_cover_image,
            group_status_message,
            group_status_message_v2,
            group_status_mention_message,
            status_add_yours,
            status_mention_message,
            question_message,
            question_reply_message,
            spoiler_message,
            lottie_sticker_message,
            audio_sticker_message,
            limit_sharing_message,
            newsletter_admin_profile_message,
            newsletter_admin_profile_message_v2,
            poll_creation_message_v4,
            bot_forwarded_message,
            edited_message,
        );
        break;
    }
    current
}

/// Points a stored message's media at the copy the phone just uploaded again. WhatsApp answers
/// with a new direct path only (the media key, the file's hash and the rest stay). The new
/// upload's encrypted bytes may differ from the first one, so the old encrypted-file hash is
/// dropped: [`fetch`] downloads media without one as the library downloads re-uploads, still
/// checked by the media key's MAC and the file's own hash. False when it holds no media.
pub fn with_new_path(message: &mut wa::Message, direct_path: &str) -> bool {
    let base = base_mut(message);
    macro_rules! renew {
        ($($field:ident),*) => {$(
            if let Some(media) = base.$field.as_option_mut() {
                media.direct_path = Some(direct_path.to_owned());
                media.file_enc_sha256 = None;
                return true;
            }
        )*};
    }
    // Same order as `media_of`.
    renew!(
        image_message,
        video_message,
        audio_message,
        sticker_message,
        document_message
    );
    false
}

/// How media whose path came from the phone's new upload (no encrypted-file hash, see
/// [`with_new_path`]) downloads. `None` for media as it was sent.
pub fn reuploaded(media: &dyn Downloadable) -> Option<DownloadParams> {
    if media.file_enc_sha256().is_some() || media.static_url().is_some() {
        return None;
    }
    DownloadParams::reupload(
        media.direct_path()?,
        media.media_key()?,
        media.file_sha256()?,
        media.file_length().unwrap_or(0),
        media.app_info(),
    )
    .ok()
}

/// Downloads a stored message's media.
pub async fn fetch(
    client: &Client,
    media: &dyn Downloadable,
) -> Result<Vec<u8>, ClientDownloadError> {
    let limits = DownloadLimits::default();
    match reuploaded(media) {
        Some(params) => client.download(&params, limits).await,
        None => client.download(media, limits).await,
    }
}

/// The message the phone is asked about: its chat, and its sender where the request needs one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub chat: Jid,
    pub id: String,
    pub sender: Option<Jid>,
    pub from_me: bool,
}

impl Target {
    /// The library's reference: it names the sender (the receipt's participant) only for groups
    /// and broadcasts, never for a direct chat.
    pub fn reference(&self) -> Result<MessageRef<'_>, MessageRefError> {
        MessageRef::new(
            &self.chat,
            MessageId::new(&self.id)?,
            self.sender.as_ref(),
            self.from_me,
        )
    }
}

/// The target for a stored message (chat, id and sender as the store keeps them). Our own
/// messages name no sender: the library leaves the participant out for them. Someone else's
/// message in a group must name its sender. Channels cannot be asked (their media is not
/// encrypted per message).
pub fn target_of(chat: &str, id: &str, sender: &str, from_me: bool) -> Result<Target, Unavailable> {
    let chat: Jid = chat.parse().map_err(|_| Unavailable::CannotAsk)?;
    let sender = if from_me {
        None
    } else {
        sender
            .parse::<Jid>()
            .ok()
            .filter(|jid| !jid.user.is_empty())
    };
    let target = Target {
        chat,
        id: id.to_owned(),
        sender,
        from_me,
    };
    target.reference().map_err(|_| Unavailable::CannotAsk)?;
    Ok(target)
}

/// Asks the phone to upload a message's media again; answers the new direct path.
pub async fn ask_phone(
    client: &Client,
    target: &Target,
    media_key: &[u8],
) -> Result<String, Unavailable> {
    let media_key: &[u8; 32] = media_key.try_into().map_err(|_| Unavailable::CannotAsk)?;
    let reference = target.reference().map_err(|_| Unavailable::CannotAsk)?;
    let request = MediaReuploadRequest {
        target: reference,
        media_key,
    };
    match client.media_reupload().request(&request).await {
        Ok(MediaRetryResult::Success { direct_path, .. }) => Ok(direct_path),
        Ok(MediaRetryResult::NotFound) => Err(Unavailable::NotOnPhone),
        Ok(_) => Err(Unavailable::PhoneFailed),
        Err(error) => Err(why(&error)),
    }
}

/// A failed request in the terms of [`Unavailable`]. The library's own text is never logged: a
/// conflict names the message.
fn why(error: &MediaReuploadError) -> Unavailable {
    match error {
        MediaReuploadError::Timeout { .. } => Unavailable::NoAnswer,
        MediaReuploadError::Rejected { .. } => Unavailable::Refused,
        // The answer did not decrypt or made no sense: asking again gets the same answer.
        MediaReuploadError::Retry(_) => Unavailable::PhoneFailed,
        MediaReuploadError::NotLoggedIn
        | MediaReuploadError::ClientUnavailable
        | MediaReuploadError::Client(_)
        | MediaReuploadError::Cancelled { .. } => Unavailable::NotConnected,
        // A conflicting request, the local store, or something new: worth a try later.
        _ => Unavailable::NoAnswer,
    }
}

impl Ingest {
    /// A stored message's media (`raw` is the message): downloaded, and when its reference
    /// expired, asked from the phone once and downloaded again, if `recovery` says so
    /// ([`Expired`] otherwise).
    pub(super) async fn download_stored(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
        raw: &wa::Message,
        recovery: Recovery,
    ) -> Result<Vec<u8>> {
        let (media, kind) = media_of(raw).context(said_nothing_to_download())?;
        match fetch(client, media).await {
            Ok(bytes) => return Ok(bytes),
            Err(error) if expired(&error) => {}
            Err(error) => return Err(error.into()),
        }
        if !recovery.asks_phone() {
            return Err(Expired.into());
        }
        let result = self.renew(client, chat, id).await;
        match &result {
            Ok(_) => self.note(
                format!("media: expired {kind} uploaded again by the phone"),
                "recovered",
            ),
            Err(error) => match error.downcast_ref::<Unavailable>() {
                Some(why) => self.note(
                    format!("media: expired {kind} not recovered: {}", why.label()),
                    why.label(),
                ),
                None => self.note(
                    format!("media: expired {kind} not recovered: {error:#}"),
                    "failed",
                ),
            },
        }
        result
    }

    /// Asks the phone to upload a stored message's media again, keeps the new path with the
    /// message and downloads it once more. Errors are [`Unavailable`] when the phone could not
    /// help.
    pub(super) async fn renew(&self, client: &Client, chat: &str, id: &str) -> Result<Vec<u8>> {
        let (sender, from_me) = self.db.envelope(chat, id)?.context(said_not_stored())?;
        let target = target_of(chat, id, &sender, from_me)?;
        let mut raw = self.db.raw(chat, id)?.context(said_not_stored())?;
        let key = media_of(&raw)
            .context(said_nothing_to_download())?
            .0
            .media_key()
            .ok_or(Unavailable::CannotAsk)?
            .to_vec();
        let path = {
            let _turn = self.reuploads.acquire().await?;
            ask_phone(client, &target, &key).await?
        };
        anyhow::ensure!(with_new_path(&mut raw, &path), said_nothing_to_download());
        self.db.write(|b| b.set_raw(chat, id, &raw))?;
        let (media, _) = media_of(&raw).context(said_nothing_to_download())?;
        match fetch(client, media).await {
            Ok(bytes) => Ok(bytes),
            // The phone's new copy is refused too: asking again would not help.
            Err(error) if expired(&error) => Err(Unavailable::PhoneFailed.into()),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes one outcome to the debug log, or counts it for a summary line (see [`Tally`]).
    /// Lines never carry numbers, JIDs, hashes or message text.
    pub(super) fn note(&self, line: String, label: &'static str) {
        let noted = self
            .tally
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .note(line, label, Instant::now());
        match noted {
            Noted::Log(line) => paths::debug_log(&line),
            Noted::Held { flush: true } => {
                let tally = Arc::clone(&self.tally);
                tokio::spawn(async move {
                    tokio::time::sleep(FLUSH_AFTER).await;
                    let summary = tally
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .summary();
                    if let Some(line) = summary {
                        paths::debug_log(&line);
                    }
                });
            }
            Noted::Held { flush: false } => {}
        }
    }
}

/// Outcomes a tally writes one line each before it starts counting.
const SHOWN: usize = 3;
/// After this long without outcomes, lines are written one by one again.
const QUIET: Duration = Duration::from_secs(120);
/// How long counted outcomes wait before their summary line.
const FLUSH_AFTER: Duration = Duration::from_secs(20);

/// Outcomes of media recoveries for the debug log: the first few get a line each, the rest are
/// counted and written as one summary line a little later, so a tab full of expired stickers
/// does not flood the log.
#[derive(Debug, Default)]
pub struct Tally {
    shown: usize,
    last: Option<Instant>,
    held: BTreeMap<&'static str, usize>,
    flushing: bool,
}

/// What to do with one outcome.
#[derive(Debug, PartialEq, Eq)]
pub enum Noted {
    /// Write this line now.
    Log(String),
    /// Counted for the summary; `flush` when a summary must be scheduled.
    Held { flush: bool },
}

pub type SharedTally = Arc<Mutex<Tally>>;

impl Tally {
    pub fn note(&mut self, line: String, label: &'static str, now: Instant) -> Noted {
        let quiet = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= QUIET);
        if quiet && self.held.is_empty() {
            self.shown = 0;
        }
        self.last = Some(now);
        if self.shown < SHOWN {
            self.shown += 1;
            return Noted::Log(line);
        }
        *self.held.entry(label).or_default() += 1;
        let flush = !self.flushing;
        self.flushing = true;
        Noted::Held { flush }
    }

    /// The summary of the counted outcomes, if any; counting starts over.
    pub fn summary(&mut self) -> Option<String> {
        self.flushing = false;
        if self.held.is_empty() {
            return None;
        }
        let total: usize = self.held.values().sum();
        let parts: Vec<String> = self
            .held
            .iter()
            .map(|(label, count)| format!("{count} {label}"))
            .collect();
        self.held.clear();
        Some(format!(
            "media: {total} more outcomes: {}",
            parts.join(", ")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::{MessageField, ProtoMessage};

    fn image() -> wa::message::ImageMessage {
        let mut image = wa::message::ImageMessage::default();
        image.direct_path = Some("/v/t62.7118-24/old.enc?oe=1".into());
        image.media_key = Some(vec![1; 32]);
        image.file_sha256 = Some(vec![2; 32]);
        image.file_enc_sha256 = Some(vec![3; 32]);
        image.file_length = Some(1234);
        image.caption = Some("caption".into());
        image
    }

    #[test]
    fn a_new_path_replaces_the_old_one_and_drops_the_encrypted_hash() {
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image());
        assert!(with_new_path(&mut message, "/v/t62.7118-24/new.enc?oe=2"));
        let image = message.image_message.as_option().unwrap();
        assert_eq!(
            image.direct_path.as_deref(),
            Some("/v/t62.7118-24/new.enc?oe=2")
        );
        assert_eq!(image.file_enc_sha256, None);
        // What decrypts and checks the file stays.
        assert_eq!(image.media_key.as_deref(), Some(&[1; 32][..]));
        assert_eq!(image.file_sha256.as_deref(), Some(&[2; 32][..]));
        assert_eq!(image.caption.as_deref(), Some("caption"));

        // Stored and read back, it downloads the way the library downloads re-uploads.
        let stored = wa::Message::decode_from_slice(&message.encode_to_vec()).unwrap();
        let (media, kind) = media_of(&stored).unwrap();
        assert_eq!(kind, "photo");
        let params = reuploaded(media).expect("a re-upload's download");
        assert!(!params.requires_encrypted_hash());
        assert_eq!(params.direct_path(), Some("/v/t62.7118-24/new.enc?oe=2"));
        assert_eq!(params.file_sha256(), Some(&[2; 32][..]));
    }

    #[test]
    fn view_once_media_is_never_downloaded() {
        let mut flagged = image();
        flagged.view_once = Some(true);
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(flagged);
        assert!(media_of(&message).is_none());
        // Inside the wrapper, without the flag, too.
        let mut inner = wa::Message::default();
        inner.image_message = MessageField::some(image());
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut wrapped = wa::Message::default();
        wrapped.view_once_message = MessageField::some(wrapper);
        assert!(media_of(&wrapped).is_none());
    }

    #[test]
    fn only_asked_for_downloads_take_expired_media_to_the_phone() {
        assert!(Recovery::AskPhone.asks_phone());
        assert!(!Recovery::CdnOnly.asks_phone());
    }

    #[test]
    fn media_as_sent_downloads_as_it_is() {
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image());
        let (media, _) = media_of(&message).unwrap();
        assert!(reuploaded(media).is_none());
    }

    #[test]
    fn wrapped_media_is_renewed_inside_its_wrappers() {
        // A sound sticker we sent is stored whole: the sticker sits in audioStickerMessage.
        let mut sticker = wa::message::StickerMessage::default();
        sticker.direct_path = Some("/old".into());
        sticker.file_enc_sha256 = Some(vec![9; 32]);
        let mut inner = wa::Message::default();
        inner.sticker_message = MessageField::some(sticker);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        let mut sound = wa::Message::default();
        sound.audio_sticker_message = MessageField::some(wrapper);
        // …and a disappearing message wraps that again.
        let mut ephemeral = wa::message::FutureProofMessage::default();
        ephemeral.message = MessageField::some(sound);
        let mut message = wa::Message::default();
        message.ephemeral_message = MessageField::some(ephemeral);

        assert!(with_new_path(&mut message, "/new"));
        let sticker = message
            .get_base_message()
            .sticker_message
            .as_option()
            .unwrap();
        assert_eq!(sticker.direct_path.as_deref(), Some("/new"));
        assert_eq!(sticker.file_enc_sha256, None);
        assert_eq!(media_of(&message).unwrap().1, "sticker");
    }

    #[test]
    fn messages_without_media_are_left_alone() {
        let mut message = wa::Message::text("hello");
        let before = message.clone();
        assert!(!with_new_path(&mut message, "/new"));
        assert_eq!(message, before);
        assert!(media_of(&message).is_none());
    }

    #[test]
    fn targets_follow_the_library_rules_for_senders() {
        let person = "15550000002@s.whatsapp.net";
        let group = "120363000000000001@g.us";
        let member = "15550000003@s.whatsapp.net";

        // A direct chat: the request names no participant, whoever sent it.
        let direct = target_of(person, "A", person, false).unwrap();
        assert_eq!(direct.reference().unwrap().receipt_sender(), None);
        assert!(!direct.reference().unwrap().from_me());

        // Someone else's message in a group names its sender.
        let theirs = target_of(group, "B", member, false).unwrap();
        assert_eq!(
            theirs
                .reference()
                .unwrap()
                .receipt_sender()
                .map(|j| j.to_string()),
            Some(member.to_owned())
        );

        // Our own message in a group names no one.
        let mine = target_of(group, "C", "me@s.whatsapp.net", true).unwrap();
        assert_eq!(mine.sender, None);
        assert!(mine.reference().unwrap().from_me());

        // Someone else's group message without a sender, a channel, an empty id: not asked.
        assert_eq!(
            target_of(group, "D", "", false),
            Err(Unavailable::CannotAsk)
        );
        assert_eq!(
            target_of("120363000000000002@newsletter", "E", "", false),
            Err(Unavailable::CannotAsk)
        );
        assert_eq!(
            target_of(person, "", person, false),
            Err(Unavailable::CannotAsk)
        );
    }

    #[test]
    fn lasting_failures_are_the_ones_asking_again_cannot_fix() {
        assert!(Unavailable::NotOnPhone.lasting());
        assert!(Unavailable::NoMessage.lasting());
        assert!(!Unavailable::NoAnswer.lasting());
        assert!(!Unavailable::NotConnected.lasting());
        assert!(
            Unavailable::NotOnPhone
                .to_string()
                .contains("no longer on your phone")
        );
    }

    #[test]
    fn many_outcomes_become_one_summary_line() {
        let mut tally = Tally::default();
        let start = Instant::now();
        let line = |n: usize| format!("outcome {n}");
        for n in 0..SHOWN {
            assert_eq!(
                tally.note(line(n), "not on the phone", start),
                Noted::Log(line(n))
            );
        }
        assert_eq!(
            tally.note(line(3), "not on the phone", start),
            Noted::Held { flush: true }
        );
        for n in 4..40 {
            assert_eq!(
                tally.note(line(n), "not on the phone", start),
                Noted::Held { flush: false }
            );
        }
        assert_eq!(
            tally.note(line(40), "recovered", start),
            Noted::Held { flush: false }
        );
        assert_eq!(
            tally.summary().as_deref(),
            Some("media: 38 more outcomes: 37 not on the phone, 1 recovered")
        );
        assert_eq!(tally.summary(), None);

        // Still busy: counted again, with a new summary scheduled.
        let soon = start + Duration::from_secs(30);
        assert_eq!(
            tally.note(line(41), "no answer", soon),
            Noted::Held { flush: true }
        );
        assert!(tally.summary().is_some());
        // After a quiet spell, lines are written one by one again.
        let later = soon + QUIET;
        assert_eq!(
            tally.note(line(42), "no answer", later),
            Noted::Log(line(42))
        );
    }
}
