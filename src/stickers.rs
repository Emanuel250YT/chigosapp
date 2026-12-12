//! Stickers to send: the store's favorites, recent stickers and the ones made here, their files,
//! and the protocol messages that carry them.
//!
//! A sticker is known by its file hash, the base64 SHA-256 of the decrypted WebP, which is also
//! how WhatsApp keys favorites. A sticker with sound is a normal sticker message whose `audio`
//! holds an Ogg Opus audio message, wrapped in `audioStickerMessage` so clients that predate it
//! skip it instead of showing a silent sticker.

pub mod caption;
pub mod make;
pub mod sound;

use std::path::{Path, PathBuf};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use whatsapp_rust::prelude::{MessageExt, MessageField};
use whatsapp_rust::upload::UploadResponse;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::paths;

/// WhatsApp's stickers are this many pixels wide and tall.
pub const SIDE: u32 = 512;
pub const MIMETYPE: &str = "image/webp";
/// Sticker sounds are Ogg Opus, like voice notes (but not sent as one: `ptt` stays off).
pub const SOUND_MIMETYPE: &str = "audio/ogg; codecs=opus";

/// Where a sticker in the store first came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Sent or received in a chat.
    Seen,
    /// A favorite synced from the phone.
    Favorite,
    /// Made here with the sticker maker.
    Created,
}

impl Origin {
    pub fn code(self) -> i64 {
        match self {
            Origin::Seen => 0,
            Origin::Favorite => 1,
            Origin::Created => 2,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Origin::Favorite,
            2 => Origin::Created,
            _ => Origin::Seen,
        }
    }
}

/// What an upload gave back, as the messages need it. The library's own type cannot be built
/// outside it, which the tests need.
#[derive(Clone, Debug, Default)]
pub struct Uploaded {
    pub url: String,
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_sha256: Vec<u8>,
    pub file_length: u64,
    pub media_key_timestamp: i64,
    pub streaming_sidecar: Option<Vec<u8>>,
}

impl From<&UploadResponse> for Uploaded {
    fn from(upload: &UploadResponse) -> Self {
        Self {
            url: upload.url.clone(),
            direct_path: upload.direct_path.clone(),
            media_key: upload.media_key.to_vec(),
            file_enc_sha256: upload.file_enc_sha256.to_vec(),
            file_sha256: upload.file_sha256.to_vec(),
            file_length: upload.file_length,
            media_key_timestamp: upload.media_key_timestamp,
            streaming_sidecar: upload.streaming_sidecar.clone(),
        }
    }
}

/// What downloads a file from WhatsApp's servers again.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaRef {
    pub direct_path: String,
    pub media_key: Vec<u8>,
    pub file_enc_sha256: Vec<u8>,
    pub file_length: u64,
    pub mimetype: String,
}

impl MediaRef {
    /// Built from a message's fields; `None` when something needed for a download is missing.
    fn from_parts(
        direct_path: Option<&str>,
        media_key: Option<&[u8]>,
        file_enc_sha256: Option<&[u8]>,
        file_length: Option<u64>,
        mimetype: Option<&str>,
    ) -> Option<Self> {
        let media = Self {
            direct_path: direct_path?.to_owned(),
            media_key: media_key?.to_vec(),
            file_enc_sha256: file_enc_sha256?.to_vec(),
            file_length: file_length.unwrap_or(0),
            mimetype: mimetype.unwrap_or_default().to_owned(),
        };
        let usable = !media.direct_path.is_empty()
            && media.media_key.len() == 32
            && media.file_enc_sha256.len() == 32;
        usable.then_some(media)
    }

    /// The media of a file just uploaded.
    pub fn of_upload(upload: &Uploaded, mimetype: &str) -> Self {
        Self {
            direct_path: upload.direct_path.clone(),
            media_key: upload.media_key.clone(),
            file_enc_sha256: upload.file_enc_sha256.clone(),
            file_length: upload.file_length,
            mimetype: mimetype.to_owned(),
        }
    }
}

/// A sticker's sound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sound {
    /// Where a received sound downloads from.
    pub media: Option<MediaRef>,
    /// The sound file's SHA-256.
    pub sha256: Vec<u8>,
    pub seconds: u32,
    /// 64 levels from 0 to 100, as WhatsApp draws voice notes.
    pub waveform: Vec<u8>,
    /// The sound on this computer.
    pub file: Option<PathBuf>,
}

impl Sound {
    pub fn local_file(&self) -> Option<&Path> {
        self.file.as_deref().filter(|p| p.is_file())
    }
}

/// How long a sticker that could not be downloaded or recovered stays out of the stickers tab
/// before it is tried again.
pub const UNAVAILABLE_FOR: i64 = 3 * 24 * 3600;

/// A stored message carrying a sticker: what asks the phone for it again when its own download
/// reference expired. The store keeps the few newest per sticker (see
/// [`crate::db::Batch::add_sticker`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub chat: String,
    pub id: String,
    /// The message's time (Unix seconds).
    pub ts: i64,
    /// We sent it: nobody else can have written its reference.
    pub from_me: bool,
}

/// Whether a sticker marked unavailable at `unavailable_ts` (0: never) stays out of the tab at
/// `now`.
pub fn hidden(unavailable_ts: i64, now: i64) -> bool {
    unavailable_ts > 0 && unavailable_ts > retry_cutoff(now)
}

/// Stickers marked unavailable at or before this time are shown (and tried) again.
pub fn retry_cutoff(now: i64) -> i64 {
    now - UNAVAILABLE_FOR
}

/// One sticker of the store.
#[derive(Clone, Debug, PartialEq)]
pub struct Sticker {
    /// Base64 SHA-256 of the WebP file.
    pub hash: String,
    pub media: Option<MediaRef>,
    /// `media` came from our own account: the phone's favorites sync, or our own upload. Anyone
    /// can send a message claiming a sticker's hash with any reference, so a chat message never
    /// replaces such a reference; it only adds a sighting.
    pub media_ours: bool,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    /// Lottie stickers (`.was`) cannot be drawn or sent here; they stay in the store only.
    pub lottie: bool,
    pub origin: Origin,
    pub favorite: bool,
    /// Unix seconds it became a favorite.
    pub favorite_ts: i64,
    /// Unix seconds it was last sent or received in a chat; 0 when it is not a recent one.
    pub last_used: i64,
    /// Unix seconds it was made here.
    pub created_ts: i64,
    /// The WebP on this computer.
    pub file: Option<PathBuf>,
    pub sound: Option<Sound>,
    /// The newest stored message carrying this sticker. One coming from a message brings that
    /// message here; the store adds it to the sticker's sightings.
    pub seen_in: Option<Seen>,
    /// Unix seconds its download and recovery last failed for good; 0 when it did not. Such a
    /// sticker stays out of the tab for [`UNAVAILABLE_FOR`].
    pub unavailable_ts: i64,
}

impl Sticker {
    pub fn new(hash: String, origin: Origin) -> Self {
        Self {
            hash,
            media: None,
            media_ours: false,
            width: SIDE,
            height: SIDE,
            animated: false,
            lottie: false,
            origin,
            favorite: false,
            favorite_ts: 0,
            last_used: 0,
            created_ts: 0,
            file: None,
            sound: None,
            seen_in: None,
            unavailable_ts: 0,
        }
    }

    /// The file on this computer, when it is still there.
    pub fn local_file(&self) -> Option<&Path> {
        self.file.as_deref().filter(|p| p.is_file())
    }

    /// The same sticker seen again (in a chat, or synced): keeps what this copy knows and takes
    /// the newer download reference, since WhatsApp's direct paths expire. A reference from our
    /// own account (see [`Self::media_ours`]) is never replaced by one from a chat, only by our
    /// account's newer word; between chat references the freshest wins. A new reference or a
    /// newer sighting makes an unavailable sticker worth trying again.
    pub fn merge(mut self, newer: Sticker) -> Sticker {
        let fresher = newer.last_used >= self.last_used;
        let (media_before, seen_before) = (self.media.clone(), self.seen_in.clone());
        let take_media = self.media.is_none() || newer.media_ours || (!self.media_ours && fresher);
        if newer.media.is_some() && take_media {
            self.media = newer.media;
            self.media_ours = newer.media_ours;
        }
        let newest_seen = match (&self.seen_in, &newer.seen_in) {
            (_, None) => false,
            (None, Some(_)) => true,
            (Some(mine), Some(seen)) => seen.ts >= mine.ts,
        };
        if newest_seen {
            self.seen_in = newer.seen_in;
        }
        if self.media != media_before || self.seen_in != seen_before {
            self.unavailable_ts = 0;
        }
        if newer.width > 0 && newer.height > 0 && self.origin != Origin::Created {
            self.width = newer.width;
            self.height = newer.height;
        }
        // Anyone can send the same picture: a sighting never changes what a sticker made here or
        // kept as a favorite is.
        if self.origin != Origin::Created && !self.favorite {
            self.animated |= newer.animated;
            self.lottie |= newer.lottie;
        }
        self.last_used = self.last_used.max(newer.last_used);
        if self.file.is_none() {
            self.file = newer.file;
        }
        // A sound comes as a whole: its file, hash and download reference belong together. A
        // sighting only refreshes where the same sound downloads from; a sticker never gains a
        // sound, or another one, because someone sent its picture with one.
        match (&mut self.sound, newer.sound) {
            (Some(mine), Some(sound))
                if mine.sha256 == sound.sha256
                    && sound.media.is_some()
                    && (mine.media.is_none() || fresher) =>
            {
                mine.media = sound.media;
            }
            _ => {}
        }
        self
    }
}

/// The base64 SHA-256 of a sticker file, its key in the store and in WhatsApp's favorites.
pub fn filehash(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(Sha256::digest(bytes))
}

/// A SHA-256 (as a message carries it) as a file hash.
pub fn hash_of_sha(sha: &[u8]) -> Option<String> {
    (sha.len() == 32).then(|| base64::engine::general_purpose::STANDARD.encode(sha))
}

/// The SHA-256 behind a file hash.
pub fn sha_of_hash(hash: &str) -> Option<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(hash)
        .ok()
        .filter(|sha| sha.len() == 32)
}

pub fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

/// A file name for a hash: base64 has `/` and `+`, which file names cannot carry.
fn file_stem(hash: &str) -> String {
    hash.chars()
        .filter_map(|c| match c {
            '/' => Some('_'),
            '+' => Some('-'),
            '=' => None,
            c if c.is_ascii_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// Where a sticker's WebP is kept.
pub fn file_path(hash: &str) -> PathBuf {
    paths::stickers_dir().join(format!("{}.webp", file_stem(hash)))
}

/// Where a sticker's sound is kept.
pub fn sound_path(hash: &str) -> PathBuf {
    paths::stickers_dir().join(format!("{}.ogg", file_stem(hash)))
}

/// The sound a sticker message carries.
pub fn sound_of(sticker: &wa::message::StickerMessage) -> Option<&wa::message::AudioMessage> {
    match &sticker.audio {
        Some(wa::message::sticker_message::Audio::AudioMessage(audio)) => Some(audio),
        _ => None,
    }
}

/// The sticker a message carries (sent or received, a sound sticker's wrapper peeled), with its
/// sound. `None` for other messages and for stickers without a file hash.
pub fn of_message(message: &wa::Message) -> Option<Sticker> {
    let sticker = message.get_base_message().sticker_message.as_option()?;
    let hash = hash_of_sha(sticker.file_sha256.as_deref()?)?;
    let mut found = Sticker::new(hash, Origin::Seen);
    found.media = MediaRef::from_parts(
        sticker.direct_path.as_deref(),
        sticker.media_key.as_deref(),
        sticker.file_enc_sha256.as_deref(),
        sticker.file_length,
        sticker.mimetype.as_deref(),
    );
    found.width = sticker.width.unwrap_or(0);
    found.height = sticker.height.unwrap_or(0);
    found.animated = sticker.is_animated.unwrap_or(false);
    found.lottie = sticker.is_lottie.unwrap_or(false);
    found.sound = sound_of(sticker).map(|audio| Sound {
        media: MediaRef::from_parts(
            audio.direct_path.as_deref(),
            audio.media_key.as_deref(),
            audio.file_enc_sha256.as_deref(),
            audio.file_length,
            audio.mimetype.as_deref(),
        ),
        sha256: audio.file_sha256.clone().unwrap_or_default(),
        seconds: audio.seconds.unwrap_or(0),
        waveform: audio.waveform.clone().unwrap_or_default(),
        file: None,
    });
    Some(found)
}

/// A favorite the phone synced (`favoriteSticker`), as the store keeps it.
pub fn of_favorite(hash: &str, action: &wa::sync_action_value::StickerAction) -> Sticker {
    let mut sticker = Sticker::new(hash.to_owned(), Origin::Favorite);
    sticker.media = MediaRef::from_parts(
        action.direct_path.as_deref(),
        action.media_key.as_deref(),
        action.file_enc_sha256.as_deref(),
        action.file_length,
        action.mimetype.as_deref(),
    );
    // Our own account's app state: no chat message wrote it.
    sticker.media_ours = sticker.media.is_some();
    sticker.width = action.width.unwrap_or(SIDE);
    sticker.height = action.height.unwrap_or(SIDE);
    sticker.lottie = action.is_lottie.unwrap_or(false);
    sticker.favorite = action.is_favorite.unwrap_or(false);
    sticker
}

/// The app-state value that adds a sticker to the phone's favorites, or takes it out. `None`
/// while the sticker was never uploaded: the phone would have nothing to download.
pub fn favorite_value(
    sticker: &Sticker,
    favorite: bool,
    now_ms: i64,
) -> Option<wa::SyncActionValue> {
    let media = sticker.media.as_ref()?;
    let mut action = wa::sync_action_value::StickerAction::default();
    action.direct_path = Some(media.direct_path.clone());
    action.media_key = Some(media.media_key.clone());
    action.file_enc_sha256 = Some(media.file_enc_sha256.clone());
    action.file_length = Some(media.file_length);
    action.mimetype = Some(if media.mimetype.is_empty() {
        MIMETYPE.to_owned()
    } else {
        media.mimetype.clone()
    });
    action.width = Some(sticker.width);
    action.height = Some(sticker.height);
    action.is_favorite = Some(favorite);
    action.is_lottie = Some(sticker.lottie);
    let mut value = wa::SyncActionValue::default();
    value.sticker_action = MessageField::some(action);
    value.timestamp = Some(now_ms);
    Some(value)
}

/// The message for an upload of a sticker's WebP.
pub fn sticker_message(upload: &Uploaded, sticker: &Sticker, sent_ms: i64) -> wa::Message {
    let mut out = wa::message::StickerMessage::default();
    out.url = Some(upload.url.clone());
    out.direct_path = Some(upload.direct_path.clone());
    out.media_key = Some(upload.media_key.clone());
    out.file_sha256 = Some(upload.file_sha256.clone());
    out.file_enc_sha256 = Some(upload.file_enc_sha256.clone());
    out.file_length = Some(upload.file_length);
    out.media_key_timestamp = Some(upload.media_key_timestamp);
    out.mimetype = Some(MIMETYPE.to_owned());
    out.width = Some(sticker.width.max(1));
    out.height = Some(sticker.height.max(1));
    out.is_animated = Some(sticker.animated);
    out.sticker_sent_ts = Some(sent_ms);
    out.is_avatar = Some(false);
    out.is_ai_sticker = Some(false);
    out.is_lottie = Some(false);
    let mut message = wa::Message::default();
    message.sticker_message = MessageField::some(out);
    message
}

/// The audio message for an upload of a sticker's sound: Ogg Opus with its length and waveform,
/// not a voice note.
pub fn sound_message(upload: &Uploaded, sound: &Sound) -> wa::message::AudioMessage {
    let mut audio = wa::message::AudioMessage::default();
    audio.url = Some(upload.url.clone());
    audio.direct_path = Some(upload.direct_path.clone());
    audio.media_key = Some(upload.media_key.clone());
    audio.file_sha256 = Some(upload.file_sha256.clone());
    audio.file_enc_sha256 = Some(upload.file_enc_sha256.clone());
    audio.file_length = Some(upload.file_length);
    audio.media_key_timestamp = Some(upload.media_key_timestamp);
    audio.streaming_sidecar = upload.streaming_sidecar.clone();
    // A sound received in another format keeps it; the ones made here are Ogg Opus.
    audio.mimetype = Some(
        sound
            .media
            .as_ref()
            .map(|m| m.mimetype.clone())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| SOUND_MIMETYPE.to_owned()),
    );
    audio.seconds = Some(sound.seconds.max(1));
    audio.ptt = Some(false);
    if !sound.waveform.is_empty() {
        audio.waveform = Some(sound.waveform.clone());
    }
    audio
}

/// Puts a sound on a sticker message: the sound goes in the sticker's `audio`, and the whole
/// message into `audioStickerMessage`. Whatever the sticker carries (a quote) stays on it.
pub fn with_sound(message: wa::Message, audio: wa::message::AudioMessage) -> wa::Message {
    let mut message = message;
    let Some(mut sticker) = message.sticker_message.take() else {
        return message;
    };
    sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
        audio,
    )));
    let mut inner = wa::Message::default();
    inner.sticker_message = MessageField::some(sticker);
    let mut wrapper = wa::message::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    let mut out = wa::Message::default();
    out.audio_sticker_message = MessageField::some(wrapper);
    out
}

/// A sticker message the library can download from the store's fields.
pub fn downloadable(sticker: &Sticker) -> Option<wa::message::StickerMessage> {
    let media = sticker.media.as_ref()?;
    let mut out = wa::message::StickerMessage::default();
    out.direct_path = Some(media.direct_path.clone());
    out.media_key = Some(media.media_key.clone());
    out.file_enc_sha256 = Some(media.file_enc_sha256.clone());
    out.file_sha256 = sha_of_hash(&sticker.hash);
    out.file_length = Some(media.file_length);
    out.mimetype = Some(MIMETYPE.to_owned());
    Some(out)
}

/// An audio message the library can download a sticker's sound from.
pub fn downloadable_sound(sound: &Sound) -> Option<wa::message::AudioMessage> {
    let media = sound.media.as_ref()?;
    let mut out = wa::message::AudioMessage::default();
    out.direct_path = Some(media.direct_path.clone());
    out.media_key = Some(media.media_key.clone());
    out.file_enc_sha256 = Some(media.file_enc_sha256.clone());
    out.file_sha256 = Some(sound.sha256.clone()).filter(|sha| sha.len() == 32);
    out.file_length = Some(media.file_length);
    out.mimetype = Some(media.mimetype.clone()).filter(|m| !m.is_empty());
    Some(out)
}

/// The file extension a downloaded sound is saved with, so Windows' decoders recognise it.
pub fn sound_extension(mimetype: &str) -> &'static str {
    let mimetype = mimetype.to_ascii_lowercase();
    if mimetype.contains("mpeg") || mimetype.contains("mp3") {
        "mp3"
    } else if mimetype.contains("mp4") || mimetype.contains("aac") || mimetype.contains("m4a") {
        "m4a"
    } else {
        "ogg"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::ProtoMessage;

    fn upload(seed: u8) -> Uploaded {
        Uploaded {
            url: "https://cdn.example/x".into(),
            direct_path: format!("/v/t62/{seed}.enc"),
            media_key: vec![seed; 32],
            file_enc_sha256: vec![seed + 1; 32],
            file_sha256: vec![seed + 2; 32],
            file_length: 1234,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: None,
        }
    }

    #[test]
    fn hashes_are_base64_sha256() {
        let hash = filehash(b"abc");
        assert_eq!(hash, "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=");
        assert_eq!(sha_of_hash(&hash).unwrap(), sha256(b"abc"));
        assert_eq!(hash_of_sha(&sha256(b"abc")).unwrap(), hash);
        assert!(hash_of_sha(&[1, 2, 3]).is_none());
        let stem = file_path(&hash);
        let name = stem.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, "ungWv48Bz-pBQUDeXa4iI7ADYaOWF3qctBD_YfIAFa0.webp");
    }

    #[test]
    fn a_sticker_with_sound_is_wrapped_and_parsed_back() {
        let mut sticker = Sticker::new(filehash(b"webp"), Origin::Created);
        sticker.animated = true;
        let sound = Sound {
            sha256: vec![9; 32],
            seconds: 4,
            waveform: vec![50; 64],
            ..Default::default()
        };
        let message = with_sound(
            sticker_message(&upload(1), &sticker, 1_700_000_000_000),
            sound_message(&upload(5), &sound),
        );
        assert!(message.sticker_message.as_option().is_none());
        let inner = message
            .audio_sticker_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .and_then(|m| m.sticker_message.as_option())
            .expect("the sticker sits inside audioStickerMessage");
        let audio = sound_of(inner).expect("with its sound");
        assert_eq!(audio.mimetype.as_deref(), Some(SOUND_MIMETYPE));
        assert_eq!(audio.ptt, Some(false));
        assert_eq!(audio.seconds, Some(4));
        assert_eq!(inner.is_animated, Some(true));
        assert_eq!(inner.mimetype.as_deref(), Some(MIMETYPE));

        // On the wire and back, as a phone would send it.
        let bytes = message.encode_to_vec();
        let decoded = wa::Message::decode_from_slice(&bytes).unwrap();
        let seen = of_message(&decoded).expect("a sticker");
        assert_eq!(seen.hash, hash_of_sha(&[3; 32]).unwrap());
        assert!(seen.animated);
        let sound = seen.sound.expect("its sound");
        assert_eq!(sound.seconds, 4);
        assert_eq!(sound.sha256, vec![7; 32]);
        assert_eq!(sound.waveform.len(), 64);
        let media = sound.media.expect("downloadable");
        assert_eq!(media.direct_path, "/v/t62/5.enc");
        assert_eq!(media.mimetype, SOUND_MIMETYPE);
        // The body the chat draws says it has a sound.
        match crate::convert::body_of(decoded.get_base_message()) {
            crate::model::Body::Sticker { animated, sound } => {
                assert!(animated);
                assert!(sound);
            }
            other => panic!("expected a sticker, got {other:?}"),
        }
    }

    #[test]
    fn plain_stickers_have_no_sound() {
        let sticker = Sticker::new(filehash(b"webp"), Origin::Seen);
        let message = sticker_message(&upload(1), &sticker, 1);
        let seen = of_message(&message).unwrap();
        assert!(seen.sound.is_none());
        assert!(!seen.animated);
        assert!(of_message(&wa::Message::default()).is_none());
    }

    fn reference(path: &str) -> Option<MediaRef> {
        Some(MediaRef {
            direct_path: path.into(),
            ..Default::default()
        })
    }

    fn seen_at(id: &str, ts: i64) -> Option<Seen> {
        Some(Seen {
            chat: "1@s.whatsapp.net".into(),
            id: id.into(),
            ts,
            from_me: false,
        })
    }

    #[test]
    fn chat_references_follow_the_newest_sighting() {
        let mut old = Sticker::new("h".into(), Origin::Seen);
        old.file = Some(PathBuf::from("mine.webp"));
        old.last_used = 100;
        old.media = reference("/old");
        let mut seen = Sticker::new("h".into(), Origin::Seen);
        seen.last_used = 200;
        seen.media = reference("/new");
        let merged = old.clone().merge(seen.clone());
        assert_eq!(merged.origin, Origin::Seen);
        assert_eq!(merged.last_used, 200);
        assert_eq!(merged.media, reference("/new"));
        assert!(!merged.media_ours);
        assert_eq!(merged.file, Some(PathBuf::from("mine.webp")));
        // An older sighting does not replace a newer reference.
        seen.last_used = 50;
        let merged = old.merge(seen);
        assert_eq!(merged.media, reference("/old"));
        assert_eq!(merged.last_used, 100);
    }

    #[test]
    fn a_chat_message_never_replaces_our_own_reference() {
        // A favorite as the phone synced it.
        let favorite = of_favorite("h", &{
            let mut action = wa::sync_action_value::StickerAction::default();
            action.direct_path = Some("/synced".into());
            action.media_key = Some(vec![1; 32]);
            action.file_enc_sha256 = Some(vec![2; 32]);
            action.is_favorite = Some(true);
            action
        });
        assert!(favorite.media_ours);

        // Anyone in a chat can send a newer message claiming its hash with another reference.
        let mut claim = Sticker::new("h".into(), Origin::Seen);
        claim.last_used = 900;
        claim.media = reference("/claimed");
        claim.seen_in = seen_at("claim", 900);
        let merged = favorite.clone().merge(claim.clone());
        assert_eq!(merged.media, favorite.media, "the synced reference stays");
        assert!(merged.media_ours);
        // It is only another message to recover through.
        assert_eq!(merged.seen_in, seen_at("claim", 900));
        assert_eq!(merged.last_used, 900);

        // Our account's newer word replaces it, and is protected in turn.
        let mut resynced = favorite.clone();
        resynced.media.as_mut().unwrap().direct_path = "/resynced".into();
        let merged = merged.merge(resynced).merge(claim.clone());
        assert_eq!(merged.media.unwrap().direct_path, "/resynced");

        // A sticker first seen in a chat takes the favorites sync's reference over the chat's.
        let mut chat = claim.clone();
        chat.media = reference("/chat");
        let merged = chat.merge(favorite.clone()).merge(claim.clone());
        assert_eq!(merged.media, favorite.media);
        assert!(merged.media_ours);

        // A sticker made here keeps the reference of our own upload.
        let mut made = Sticker::new("h".into(), Origin::Created);
        made.media = reference("/uploaded");
        made.media_ours = true;
        let merged = made.merge(claim.clone());
        assert_eq!(merged.media, reference("/uploaded"));
        assert_eq!(merged.origin, Origin::Created);

        // One with no reference yet takes the chat's, which stays a chat reference.
        let merged = Sticker::new("h".into(), Origin::Favorite).merge(claim);
        assert_eq!(merged.media, reference("/claimed"));
        assert!(!merged.media_ours);
    }

    #[test]
    fn the_newest_sighting_wins_and_a_fresh_one_makes_it_worth_trying_again() {
        let mut stored = Sticker::new("h".into(), Origin::Favorite);
        stored.last_used = 100;
        stored.seen_in = seen_at("old", 100);
        stored.unavailable_ts = 5_000;

        // An older sighting changes nothing, so it stays unavailable.
        let mut older = Sticker::new("h".into(), Origin::Seen);
        older.last_used = 50;
        older.seen_in = seen_at("older", 50);
        let merged = stored.clone().merge(older);
        assert_eq!(merged.seen_in, seen_at("old", 100));
        assert_eq!(merged.unavailable_ts, 5_000);

        // A favorite synced again with the same fields: still unavailable.
        let same = Sticker::new("h".into(), Origin::Favorite);
        assert_eq!(stored.clone().merge(same).unavailable_ts, 5_000);

        // A newer sighting is the first message recovered through now, and is tried.
        let mut newer = Sticker::new("h".into(), Origin::Seen);
        newer.last_used = 200;
        newer.seen_in = seen_at("new", 200);
        let merged = stored.merge(newer);
        assert_eq!(merged.seen_in, seen_at("new", 200));
        assert_eq!(merged.unavailable_ts, 0);
    }

    #[test]
    fn unavailable_stickers_are_hidden_for_a_few_days() {
        let now = 1_800_000_000;
        assert!(!hidden(0, now), "never failed");
        assert!(hidden(now, now));
        assert!(hidden(now - UNAVAILABLE_FOR + 1, now));
        assert!(!hidden(now - UNAVAILABLE_FOR, now), "time to try again");
        assert_eq!(retry_cutoff(now), now - UNAVAILABLE_FOR);
    }

    #[test]
    fn favorites_carry_the_media_fields() {
        let mut sticker = Sticker::new(filehash(b"x"), Origin::Created);
        assert!(
            favorite_value(&sticker, true, 5).is_none(),
            "never uploaded"
        );
        sticker.media = Some(MediaRef::of_upload(&upload(3), MIMETYPE));
        let value = favorite_value(&sticker, true, 5).unwrap();
        let action = value.sticker_action.as_option().unwrap();
        assert_eq!(action.is_favorite, Some(true));
        assert_eq!(action.direct_path.as_deref(), Some("/v/t62/3.enc"));
        assert_eq!(value.timestamp, Some(5));
        let back = of_favorite(&sticker.hash, action);
        assert!(back.favorite);
        assert_eq!(back.media, sticker.media);
    }
}
