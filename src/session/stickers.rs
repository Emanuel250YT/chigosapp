//! Stickers on the wire: sending one from the store (its file uploaded again, never an old media
//! reference forwarded), favorites to and from the phone, downloads for the stickers tab and the
//! sounds of sound stickers.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{AppStateResyncMode, WAPatchName};

use crate::db::Sighting;
use crate::i18n::{Said, said};
use crate::paths;
use crate::session::reupload::{self, Unavailable};
use crate::session::{
    Event, Ingest, media_dir, preview_path, said_not_stored, said_upload, write_preview,
};
use crate::stickers::{self, MediaRef, Sticker, Uploaded};

/// The stickers tab draws its cells from this small picture.
const PREVIEW_SIDE: u32 = 160;

/// Errors in the app's own words (see [`Said`]) that several steps share.
fn said_no_sound() -> Said {
    said!("this sticker has no sound")
}

fn said_download_sound() -> Said {
    said!("download sound")
}

fn said_gone() -> Said {
    said!("this sticker is gone")
}

fn said_read_sticker() -> Said {
    said!("read sticker")
}

fn marker() -> PathBuf {
    paths::data_dir().join("stickers-synced")
}

pub(super) fn synced() -> bool {
    marker().exists()
}

pub(super) fn mark_synced() {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(marker(), b"");
}

/// Replays the collection favorite stickers live in (`regular_low`) from the server's snapshot,
/// once: favorites made on the phone before this version stored them arrive as events. The same
/// collection carries pins, archives and read marks; replaying them is harmless (they are the
/// current state), and a read mark older than the chat's newest message is skipped (see the
/// `MarkChatAsReadUpdate` handler).
pub(super) async fn sync_favorites(client: &Client) {
    match client
        .resync_app_state([WAPatchName::RegularLow], AppStateResyncMode::Snapshot)
        .await
    {
        Ok(report) if report.all_synced() => {
            paths::debug_log("stickers: favorites replayed from the server snapshot");
            mark_synced();
        }
        Ok(report) => paths::debug_log(&format!(
            "stickers: favorites replay incomplete: {:?}",
            report.unsynced().collect::<Vec<_>>()
        )),
        Err(error) => paths::debug_log(&format!("stickers: favorites replay failed: {error}")),
    }
}

/// How a sticker's file came to this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Got {
    /// It was here already.
    Here,
    /// From its own download reference.
    Direct,
    /// From a stored message carrying it, whose reference still worked.
    Sighting,
    /// The phone uploaded it again for a stored message carrying it.
    Renewed,
}

/// How one way to a sticker's file failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Miss {
    /// The reference expired: asking the phone through its message may help.
    Expired,
    /// A file came, but not this sticker (its MAC or its hash did not match). Anyone can send a
    /// message claiming a sticker's hash with another file, so this is never held against the
    /// sticker: the next way is tried.
    WrongFile,
    /// The phone's answer, or why it could not be asked.
    Phone(Unavailable),
    /// The download failed otherwise (network, server): worth another try later.
    Failed,
}

impl Miss {
    fn of_download(error: &ClientDownloadError) -> Self {
        if reupload::expired(error) {
            Self::Expired
        } else if reupload::bad_file(error) {
            Self::WrongFile
        } else {
            Self::Failed
        }
    }

    /// Of [`Ingest::renew`]: the phone's answer, or the download after it.
    fn of_renewal(error: &anyhow::Error) -> Self {
        if let Some(why) = error.downcast_ref::<Unavailable>() {
            return Self::Phone(*why);
        }
        match error.downcast_ref::<ClientDownloadError>() {
            Some(error) if reupload::bad_file(error) => Self::WrongFile,
            _ => Self::Failed,
        }
    }

    /// An answer asking again soon would not change: the phone no longer has the file, could not
    /// upload it, or there was nothing to ask.
    fn lasting(self) -> bool {
        matches!(self, Self::Phone(why) if why.lasting())
    }

    /// A few words for the debug log.
    fn label(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::WrongFile => "wrong file",
            Self::Phone(why) => why.label(),
            Self::Failed => "download failed",
        }
    }
}

/// Every way to a sticker's file failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Missed {
    /// What decided it, for the log.
    why: Miss,
    /// Every way ended in a lasting answer (see [`Miss::lasting`]), or there was none: the
    /// sticker is marked unavailable for a few days. Otherwise it is left out for this run only.
    lasting: bool,
}

impl Missed {
    /// How each way that was tried ended. One that may go better later (a wrong file, a phone
    /// that did not answer, the network) keeps the sticker from being marked.
    fn of(misses: &[Miss]) -> Self {
        match misses.iter().find(|miss| !miss.lasting()) {
            Some(&why) => Self {
                why,
                lasting: false,
            },
            None => Self {
                why: misses
                    .first()
                    .copied()
                    .unwrap_or(Miss::Phone(Unavailable::NoMessage)),
                lasting: true,
            },
        }
    }
}

impl std::fmt::Display for Missed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.why {
            Miss::Phone(why) => why.fmt(f),
            Miss::WrongFile => f.write_str(said(
                "no file found for this sticker matches it",
                t!("no file found for this sticker matches it"),
            )),
            Miss::Expired | Miss::Failed => f.write_str(said(
                "this sticker could not be downloaded",
                t!("this sticker could not be downloaded"),
            )),
        }
    }
}

impl std::error::Error for Missed {}

/// Whether a sticker's fetch failed for good, so it is marked unavailable.
fn lasting(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<Missed>()
        .is_some_and(|missed| missed.lasting)
}

/// The sticker a sighting's message carries, when it is this one (by its file hash) with a key
/// and a path to download it. A message deleted for everyone is passed over: the phone dropped
/// its file.
fn sticker_in<'a>(sighting: &'a Sighting, hash: &str) -> Option<&'a wa::message::StickerMessage> {
    if sighting.deleted {
        return None;
    }
    let sticker = sighting
        .message
        .as_ref()?
        .get_base_message()
        .sticker_message
        .as_option()?;
    let carries = sticker
        .file_sha256
        .as_deref()
        .and_then(stickers::hash_of_sha)
        .is_some_and(|found| found == hash);
    let keyed = sticker
        .media_key
        .as_ref()
        .is_some_and(|key| key.len() == 32);
    let placed = sticker
        .direct_path
        .as_deref()
        .is_some_and(|path| !path.is_empty());
    (carries && keyed && placed).then_some(sticker)
}

/// What the log calls a sticker.
fn kind(sticker: &Sticker) -> &'static str {
    if sticker.favorite {
        "favorite sticker"
    } else if sticker.last_used > 0 {
        "recent sticker"
    } else {
        "sticker"
    }
}

/// What tells two download references apart: a message may forward the sticker's own.
fn reference_of(
    media: &wa::message::StickerMessage,
) -> (Option<&str>, Option<&[u8]>, Option<&[u8]>) {
    (
        media.direct_path.as_deref(),
        media.media_key.as_deref(),
        media.file_enc_sha256.as_deref(),
    )
}

/// Where the recovery walk gets files: WhatsApp's servers and the phone, or a script in the
/// tests.
trait Source {
    /// Downloads one reference.
    async fn download(&self, media: &wa::message::StickerMessage) -> Result<Vec<u8>, Miss>;
    /// Asks the phone to upload a stored message's file again, then downloads it.
    async fn renew(&self, sighting: &Sighting) -> Result<Vec<u8>, Miss>;
}

/// The walk's source in the app.
struct Live<'a> {
    ingest: &'a Ingest,
    client: &'a Client,
}

impl Source for Live<'_> {
    async fn download(&self, media: &wa::message::StickerMessage) -> Result<Vec<u8>, Miss> {
        reupload::fetch(self.client, media)
            .await
            .map_err(|error| Miss::of_download(&error))
    }

    async fn renew(&self, sighting: &Sighting) -> Result<Vec<u8>, Miss> {
        self.ingest
            .renew(self.client, &sighting.chat, &sighting.id)
            .await
            .map_err(|error| Miss::of_renewal(&error))
    }
}

/// A file that came, when it is the sticker asked for.
fn verified(got: Result<Vec<u8>, Miss>, hash: &str) -> Result<Vec<u8>, Miss> {
    let bytes = got?;
    if stickers::filehash(&bytes) == hash {
        Ok(bytes)
    } else {
        Err(Miss::WrongFile)
    }
}

/// A sticker's file, checked against its hash: from its own reference (`own`), else through each
/// sighting, newest first: that message's reference, then, when it expired, the phone's new
/// upload for that message. Stops at the first file that is this sticker. A wrong file only moves
/// on to the next way. Once the phone did not answer (or we are offline) it is not asked again,
/// but the remaining references are still tried. At most one download per reference and one
/// request per sighting: nothing loops.
async fn recover(
    source: &impl Source,
    hash: &str,
    own: Option<&wa::message::StickerMessage>,
    sightings: &[Sighting],
) -> Result<(Vec<u8>, Got), Missed> {
    let mut tried = Vec::new();
    let mut misses = Vec::new();
    let mut phone_out = None;
    if let Some(own) = own {
        match verified(source.download(own).await, hash) {
            Ok(bytes) => return Ok((bytes, Got::Direct)),
            Err(miss) => {
                tried.push((reference_of(own), miss));
                // Expired is only a reason to look further; the sightings decide.
                if miss != Miss::Expired {
                    misses.push(miss);
                }
            }
        }
    }
    for sighting in sightings {
        let Some(media) = sticker_in(sighting, hash) else {
            misses.push(Miss::Phone(Unavailable::CannotAsk));
            continue;
        };
        let reference = reference_of(media);
        let miss = match tried.iter().find(|(seen, _)| *seen == reference) {
            Some(&(_, miss)) => miss,
            None => match verified(source.download(media).await, hash) {
                Ok(bytes) => return Ok((bytes, Got::Sighting)),
                Err(miss) => {
                    tried.push((reference, miss));
                    miss
                }
            },
        };
        if miss != Miss::Expired {
            misses.push(miss);
            continue;
        }
        if let Some(why) = phone_out {
            misses.push(Miss::Phone(why));
            continue;
        }
        match verified(source.renew(sighting).await, hash) {
            Ok(bytes) => return Ok((bytes, Got::Renewed)),
            Err(miss) => {
                if let Miss::Phone(why @ (Unavailable::NoAnswer | Unavailable::NotConnected)) = miss
                {
                    phone_out = Some(why);
                }
                misses.push(miss);
            }
        }
    }
    Err(Missed::of(&misses))
}

impl Ingest {
    /// A sticker's WebP on this computer, downloaded (and checked against its hash) when needed.
    async fn sticker_file(&self, client: &Client, sticker: &Sticker) -> Result<PathBuf> {
        Ok(self.sticker_file_got(client, sticker).await?.0)
    }

    /// [`Self::sticker_file`], saying how the file came.
    async fn sticker_file_got(&self, client: &Client, sticker: &Sticker) -> Result<(PathBuf, Got)> {
        if let Some(path) = sticker.local_file() {
            if !preview_path(path).exists() {
                let (bytes, preview) = (std::fs::read(path)?, preview_path(path));
                tokio::task::spawn_blocking(move || write_preview(&bytes, PREVIEW_SIDE, &preview))
                    .await??;
            }
            return Ok((path.to_owned(), Got::Here));
        }
        // Checked against the sticker's hash on the way.
        let (bytes, got) = self.sticker_bytes(client, sticker).await?;
        let path = stickers::file_path(&sticker.hash);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        tokio::fs::write(&path, &bytes).await?;
        let preview = preview_path(&path);
        tokio::task::spawn_blocking(move || write_preview(&bytes, PREVIEW_SIDE, &preview))
            .await??;
        self.db
            .write(|b| b.set_sticker_file(&sticker.hash, &path))?;
        Ok((path, got))
    }

    /// A sticker's file from WhatsApp's servers, recovered through its sightings when needed (see
    /// [`recover`]).
    async fn sticker_bytes(&self, client: &Client, sticker: &Sticker) -> Result<(Vec<u8>, Got)> {
        let sightings = self.db.sticker_sightings(&sticker.hash)?;
        let own = stickers::downloadable(sticker);
        let live = Live {
            ingest: self,
            client,
        };
        Ok(recover(&live, &sticker.hash, own.as_ref(), &sightings).await?)
    }

    /// A sticker's sound on this computer, downloaded when needed.
    async fn sticker_sound_file(&self, client: &Client, sticker: &Sticker) -> Result<PathBuf> {
        let sound = sticker.sound.as_ref().context(said_no_sound())?;
        if let Some(path) = sound.local_file() {
            return Ok(path.to_owned());
        }
        let message = stickers::downloadable_sound(sound)
            .context(said!("this sound cannot be downloaded"))?;
        let bytes = client
            .download(&message, DownloadLimits::default())
            .await
            .context(said_download_sound())?;
        let path = stickers::sound_path(&sticker.hash);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        tokio::fs::write(&path, &bytes).await?;
        self.db
            .write(|b| b.set_sticker_sound_file(&sticker.hash, &path))?;
        Ok(path)
    }

    /// Sends a sticker of the store: the file (and its sound) are uploaded again, so it never
    /// depends on a media reference that may have expired.
    pub(super) async fn send_sticker(
        &self,
        client: &Client,
        chat: &str,
        hash: &str,
        quote: Option<crate::model::Quoted>,
    ) -> Result<()> {
        let sticker = self.db.sticker(hash)?.context(said_gone())?;
        if sticker.lottie {
            bail!(said!("this kind of sticker cannot be sent from here"));
        }
        let path = self.sticker_file(client, &sticker).await?;
        let data = tokio::fs::read(&path).await.context(said_read_sticker())?;
        let upload = client
            .upload(data, MediaType::Sticker, Default::default())
            .await
            .context(said_upload())?;
        let sent_ms = chrono::Utc::now().timestamp_millis();
        let mut message = stickers::sticker_message(&Uploaded::from(&upload), &sticker, sent_ms);
        if let Some(quote) = quote {
            message = self.quoting(client, chat, &quote, message).await?;
        }
        if let Some(sound) = &sticker.sound {
            let sound_path = self.sticker_sound_file(client, &sticker).await?;
            let ogg = tokio::fs::read(&sound_path)
                .await
                .context(said!("read sound"))?;
            let upload = client
                .upload(ogg, MediaType::Audio, Default::default())
                .await
                .context(said!("upload sound"))?;
            let audio = stickers::sound_message(&Uploaded::from(&upload), sound);
            message = stickers::with_sound(message, audio);
        }
        // Storing the sent message files the fresh reference and moves it to the recent ones.
        self.send(client, chat, message).await?;
        self.out.send(Event::Stickers);
        Ok(())
    }

    /// Adds a sticker to the favorites, or takes it out, here first and then on the phone.
    pub(super) async fn favorite_sticker(
        &self,
        client: &Client,
        hash: &str,
        favorite: bool,
    ) -> Result<()> {
        let mut sticker = self.db.sticker(hash)?.context(said_gone())?;
        sticker.favorite = favorite;
        sticker.favorite_ts = paths::now_secs();
        self.db.write(|b| b.put_sticker(&sticker))?;
        self.out.send(Event::Stickers);

        // The phone downloads a new favorite from its reference: upload it again so the
        // reference is fresh (a sticker made here has none yet).
        if favorite {
            match self.sticker_file(client, &sticker).await {
                Ok(path) => {
                    let data = tokio::fs::read(&path).await.context(said_read_sticker())?;
                    let upload = client
                        .upload(data, MediaType::Sticker, Default::default())
                        .await
                        .context(said_upload())?;
                    sticker.media = Some(MediaRef::of_upload(
                        &Uploaded::from(&upload),
                        stickers::MIMETYPE,
                    ));
                    sticker.media_ours = true;
                    self.db.write(|b| b.put_sticker(&sticker))?;
                }
                Err(error) if sticker.media.is_some() => {
                    paths::debug_log(&format!("stickers: favorite not uploaded again: {error:#}"));
                }
                Err(error) => return Err(error),
            }
        }
        let Some(value) =
            stickers::favorite_value(&sticker, favorite, chrono::Utc::now().timestamp_millis())
        else {
            // Never uploaded, and taken out of the favorites: the phone never had it.
            return Ok(());
        };
        if let Err(error) = client
            .send_app_state_action(&whatsapp_rust::schemas::FAVORITE_STICKER, &[hash], &value)
            .await
        {
            paths::debug_log(&format!("stickers: favorite not synced: {error}"));
            bail!(said!("Saved here, but the phone did not get the change"));
        }
        Ok(())
    }

    /// Downloads a sticker of the store for the stickers tab, recovering an expired one through
    /// the stored messages carrying it. One that cannot be had for good is marked unavailable, so
    /// the tab leaves it out for [`stickers::UNAVAILABLE_FOR`]; any other failure leaves it out
    /// of the tab until the app starts again. Always answers with
    /// [`Event::StickerFile`]: the tab waits for it before asking for more.
    pub(super) async fn fetch_sticker(&self, client: &Client, hash: &str) -> Result<()> {
        let ok = match self.db.sticker(hash) {
            // Found unavailable lately (the tab's list was read before): not asked again yet.
            Ok(Some(sticker))
                if sticker.local_file().is_none()
                    && stickers::hidden(sticker.unavailable_ts, paths::now_secs()) =>
            {
                false
            }
            Ok(Some(sticker)) => {
                let result = self.sticker_file_got(client, &sticker).await;
                self.sticker_outcome(&sticker, &result);
                result.is_ok()
            }
            Ok(None) => false,
            Err(error) => {
                paths::debug_log(&format!("stickers: store not read: {error:#}"));
                false
            }
        };
        self.out.send(Event::StickerFile {
            hash: hash.to_owned(),
            ok,
        });
        Ok(())
    }

    /// Logs how a sticker's fetch ended, and marks it unavailable when it failed for good.
    fn sticker_outcome(&self, sticker: &Sticker, result: &Result<(PathBuf, Got)>) {
        let kind = kind(sticker);
        match result {
            Ok((_, Got::Here | Got::Direct)) => {}
            Ok((_, Got::Sighting)) => self.note(
                format!("stickers: expired {kind} downloaded through a stored message"),
                "recovered",
            ),
            Ok((_, Got::Renewed)) => self.note(
                format!("stickers: expired {kind} uploaded again by the phone"),
                "recovered",
            ),
            Err(error) => {
                let why = error.downcast_ref::<Missed>().map(|missed| missed.why);
                let label = why.map_or("download failed", Miss::label);
                let reason = why.map_or_else(|| format!("{error:#}"), |why| why.label().to_owned());
                if lasting(error) {
                    let now = paths::now_secs();
                    if let Err(error) = self
                        .db
                        .write(|b| b.mark_sticker_unavailable(&sticker.hash, now))
                    {
                        paths::debug_log(&format!("stickers: not marked unavailable: {error:#}"));
                    }
                    self.note(
                        format!("stickers: {kind} unavailable ({reason}), hidden for a few days"),
                        label,
                    );
                } else {
                    self.note(format!("stickers: {kind} not downloaded: {reason}"), label);
                }
            }
        }
    }

    /// Deletes a sticker made here (its files too), taking it out of the phone's favorites.
    pub(super) async fn delete_sticker(&self, client: &Client, hash: &str) -> Result<()> {
        let Some(sticker) = self.db.sticker(hash)? else {
            return Ok(());
        };
        if sticker.favorite
            && let Some(value) =
                stickers::favorite_value(&sticker, false, chrono::Utc::now().timestamp_millis())
            && let Err(error) = client
                .send_app_state_action(&whatsapp_rust::schemas::FAVORITE_STICKER, &[hash], &value)
                .await
        {
            paths::debug_log(&format!("stickers: unfavorite not synced: {error}"));
        }
        delete_files(&sticker);
        self.db.write(|b| b.delete_sticker(hash))?;
        self.out.send(Event::Stickers);
        Ok(())
    }

    /// Downloads the sound of a sound sticker in a chat.
    pub(super) async fn sticker_sound(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
    ) -> Result<PathBuf> {
        let raw = self.db.raw(chat, id)?.context(said_not_stored())?;
        let found = stickers::of_message(&raw).context(said!("not a sticker"))?;
        let base = raw.get_base_message();
        let audio = base
            .sticker_message
            .as_option()
            .and_then(stickers::sound_of)
            .context(said_no_sound())?;
        // The store's copy counts only when it is this very sound: the same picture can come
        // with another one.
        let wanted = audio.file_sha256.clone().unwrap_or_default();
        let stored = self
            .db
            .sticker(&found.hash)?
            .and_then(|s| s.sound)
            .filter(|s| !wanted.is_empty() && s.sha256 == wanted);
        if let Some(path) = stored
            .as_ref()
            .and_then(|s| s.local_file().map(ToOwned::to_owned))
        {
            return Ok(path);
        }
        let bytes = client
            .download(audio, DownloadLimits::default())
            .await
            .context(said_download_sound())?;
        let verified =
            <sha2::Sha256 as sha2::Digest>::digest(&bytes).as_slice() == wanted.as_slice();
        let dir = media_dir();
        std::fs::create_dir_all(&dir)?;
        let name = crate::session::media_name(chat, id);
        let extension = stickers::sound_extension(audio.mimetype.as_deref().unwrap_or_default());
        let path = dir.join(format!("{name}.sound.{extension}"));
        tokio::fs::write(&path, &bytes).await?;
        if verified && stored.is_some() {
            self.db
                .write(|b| b.set_sticker_sound_file(&found.hash, &path))?;
        }
        Ok(path)
    }
}

/// Removes a sticker's files from the stickers folder (never files elsewhere).
pub fn delete_files(sticker: &Sticker) {
    let dir = paths::stickers_dir();
    let files = [
        sticker.file.clone(),
        sticker.file.as_deref().map(preview_path),
        sticker.sound.as_ref().and_then(|s| s.file.clone()),
    ];
    for file in files.into_iter().flatten() {
        if file.starts_with(&dir) {
            let _ = std::fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use whatsapp_rust::prelude::MessageField;

    const GROUP: &str = "120363000000000001@g.us";
    /// The sticker's file, and another picture.
    const FILE: &[u8] = b"the sticker";
    const OTHER: &[u8] = b"another picture";

    fn carrying(path: &str, sha: Vec<u8>, key: u8) -> wa::message::StickerMessage {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(sha);
        sticker.direct_path = Some(path.into());
        sticker.media_key = Some(vec![key; 32]);
        sticker.file_enc_sha256 = Some(vec![2; 32]);
        sticker
    }

    fn sighting_of(id: &str, sticker: wa::message::StickerMessage) -> Sighting {
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(sticker);
        Sighting {
            chat: GROUP.into(),
            id: id.into(),
            deleted: false,
            message: Some(message),
        }
    }

    /// A message carrying the sticker, with its own reference `/v/{id}`.
    fn sighting(id: &str) -> Sighting {
        sighting_of(id, carrying(&format!("/v/{id}"), stickers::sha256(FILE), 1))
    }

    /// The sticker's own reference, `/v/own`.
    fn own() -> wa::message::StickerMessage {
        carrying("/v/own", stickers::sha256(FILE), 1)
    }

    /// Scripted answers: downloads by direct path, the phone by message id. A download not
    /// scripted expired; a message not scripted is no longer on the phone. Records what was
    /// asked, in order.
    #[derive(Default)]
    struct Script {
        downloads: HashMap<String, Result<Vec<u8>, Miss>>,
        renewals: HashMap<String, Result<Vec<u8>, Miss>>,
        asked: Mutex<Vec<String>>,
    }

    impl Script {
        fn on_download(mut self, path: &str, answer: Result<&[u8], Miss>) -> Self {
            self.downloads
                .insert(path.into(), answer.map(<[u8]>::to_vec));
            self
        }

        fn on_renew(mut self, id: &str, answer: Result<&[u8], Miss>) -> Self {
            self.renewals.insert(id.into(), answer.map(<[u8]>::to_vec));
            self
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Source for Script {
        async fn download(&self, media: &wa::message::StickerMessage) -> Result<Vec<u8>, Miss> {
            let path = media.direct_path.clone().unwrap_or_default();
            self.asked.lock().unwrap().push(format!("download {path}"));
            self.downloads
                .get(&path)
                .cloned()
                .unwrap_or(Err(Miss::Expired))
        }

        async fn renew(&self, sighting: &Sighting) -> Result<Vec<u8>, Miss> {
            self.asked
                .lock()
                .unwrap()
                .push(format!("renew {}", sighting.id));
            self.renewals
                .get(&sighting.id)
                .cloned()
                .unwrap_or(Err(Miss::Phone(Unavailable::NotOnPhone)))
        }
    }

    #[tokio::test]
    async fn a_newer_message_claiming_a_favorite_does_not_hide_it() {
        let hash = stickers::filehash(FILE);
        // The favorite's own reference (from the phone's sync) expired. Someone then sends a
        // newer message claiming its hash, with a reference to another file.
        let spoof = sighting_of("spoof", carrying("/v/spoof", stickers::sha256(FILE), 9));
        let sightings = [spoof, sighting("genuine")];

        // The claimed file is another picture: the older message recovers it.
        let script = Script::default()
            .on_download("/v/spoof", Ok(OTHER))
            .on_renew("genuine", Ok(FILE));
        let (bytes, got) = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap();
        assert_eq!((bytes.as_slice(), got), (FILE, Got::Renewed));
        assert_eq!(
            script.asked(),
            [
                "download /v/own",
                "download /v/spoof",
                "download /v/genuine",
                "renew genuine"
            ],
            "a message whose file is wrong is not asked about"
        );

        // Its key does not open the file (the library's MAC or hash check): the same.
        let script = Script::default()
            .on_download("/v/spoof", Err(Miss::WrongFile))
            .on_download("/v/genuine", Ok(FILE));
        let (_, got) = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap();
        assert_eq!(got, Got::Sighting);

        // Its reference expired, and the phone's new upload for it is another file: the same.
        let script = Script::default()
            .on_renew("spoof", Ok(OTHER))
            .on_renew("genuine", Ok(FILE));
        let (_, got) = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap();
        assert_eq!(got, Got::Renewed);
        assert_eq!(
            script.asked(),
            [
                "download /v/own",
                "download /v/spoof",
                "renew spoof",
                "download /v/genuine",
                "renew genuine"
            ]
        );

        // Even when nothing recovers it now, a wrong file never marks it unavailable: it is left
        // out for this run only, and tried again next time.
        let script = Script::default().on_download("/v/spoof", Ok(OTHER));
        let missed = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap_err();
        assert_eq!(
            missed,
            Missed {
                why: Miss::WrongFile,
                lasting: false
            }
        );
        assert!(!lasting(
            &anyhow::Error::new(missed).context("download sticker")
        ));
    }

    #[tokio::test]
    async fn a_sticker_is_unavailable_only_when_every_way_says_so() {
        let hash = stickers::filehash(FILE);
        let sightings = [sighting("a"), sighting("b")];

        // The phone has no copy for any message carrying it: for good.
        let script = Script::default();
        let missed = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap_err();
        assert_eq!(
            missed,
            Missed {
                why: Miss::Phone(Unavailable::NotOnPhone),
                lasting: true
            }
        );
        assert_eq!(
            script.asked(),
            [
                "download /v/own",
                "download /v/a",
                "renew a",
                "download /v/b",
                "renew b"
            ]
        );

        // Nothing to ask through: for good.
        let missed = recover(&Script::default(), &hash, Some(&own()), &[])
            .await
            .unwrap_err();
        assert_eq!(missed.why, Miss::Phone(Unavailable::NoMessage));
        assert!(missed.lasting);
        let mut deleted = sighting("deleted");
        deleted.deleted = true;
        assert!(
            recover(&Script::default(), &hash, None, &[deleted])
                .await
                .unwrap_err()
                .lasting
        );

        // The phone did not answer: it is not asked again this time, the other references are
        // still tried, and nothing is marked.
        let script = Script::default().on_renew("a", Err(Miss::Phone(Unavailable::NoAnswer)));
        let missed = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap_err();
        assert!(!missed.lasting);
        assert_eq!(
            script.asked(),
            [
                "download /v/own",
                "download /v/a",
                "renew a",
                "download /v/b"
            ]
        );

        // A network failure on the way: not for good either.
        let script = Script::default().on_download("/v/a", Err(Miss::Failed));
        let missed = recover(&script, &hash, Some(&own()), &sightings)
            .await
            .unwrap_err();
        assert_eq!(
            missed,
            Missed {
                why: Miss::Failed,
                lasting: false
            }
        );
    }

    #[tokio::test]
    async fn each_reference_is_downloaded_once() {
        let hash = stickers::filehash(FILE);
        // A recent sticker's own reference is its newest message's: tried once, then the phone.
        let newest = sighting("newest");
        let own = sticker_in(&newest, &hash).unwrap().clone();
        let script = Script::default().on_renew("newest", Ok(FILE));
        let (_, got) = recover(&script, &hash, Some(&own), std::slice::from_ref(&newest))
            .await
            .unwrap();
        assert_eq!(got, Got::Renewed);
        assert_eq!(script.asked(), ["download /v/newest", "renew newest"]);

        // The same path with another key is another reference: someone claiming the sticker
        // with its real path and a wrong key does not shadow the message that has the key.
        let claimed = carrying("/v/real", stickers::sha256(FILE), 9);
        let real = sighting_of("real", carrying("/v/real", stickers::sha256(FILE), 1));
        let script = Script::default().on_download("/v/real", Ok(FILE));
        let wrong = Script::default().on_download("/v/real", Err(Miss::WrongFile));
        // The scripts answer by path; the walk must ask twice for the two keys.
        let _ = recover(&wrong, &hash, Some(&claimed), std::slice::from_ref(&real)).await;
        assert_eq!(wrong.asked(), ["download /v/real", "download /v/real"]);
        let (_, got) = recover(&script, &hash, Some(&claimed), &[real])
            .await
            .unwrap();
        assert_eq!(got, Got::Direct);
    }

    #[test]
    fn only_messages_with_this_very_sticker_are_used() {
        let hash = stickers::filehash(FILE);
        assert!(sticker_in(&sighting("usable"), &hash).is_some());

        // Deleted for everyone: the phone dropped its file.
        let mut deleted = sighting("deleted");
        deleted.deleted = true;
        // Another sticker.
        let other = sighting_of("other", carrying("/v/other", stickers::sha256(OTHER), 1));
        // No key to download or ask with.
        let mut keyless = sighting("keyless");
        if let Some(message) = keyless.message.as_mut()
            && let Some(sticker) = message.sticker_message.as_option_mut()
        {
            sticker.media_key = None;
        }
        // No path.
        let pathless = sighting_of("pathless", carrying("", stickers::sha256(FILE), 1));
        // The message itself is gone from the store.
        let mut gone = sighting("gone");
        gone.message = None;
        for unusable in [deleted, other, keyless, pathless, gone] {
            assert!(sticker_in(&unusable, &hash).is_none(), "{}", unusable.id);
        }
    }

    #[test]
    fn only_lasting_answers_everywhere_are_for_good() {
        use Unavailable::*;
        assert!(Missed::of(&[]).lasting, "nothing to ask");
        assert!(
            Missed::of(&[
                Miss::Phone(NotOnPhone),
                Miss::Phone(PhoneFailed),
                Miss::Phone(CannotAsk)
            ])
            .lasting
        );
        for passing in [
            Miss::WrongFile,
            Miss::Failed,
            Miss::Phone(NoAnswer),
            Miss::Phone(Refused),
            Miss::Phone(NotConnected),
        ] {
            let missed = Missed::of(&[Miss::Phone(NotOnPhone), passing]);
            assert_eq!(
                missed,
                Missed {
                    why: passing,
                    lasting: false
                }
            );
        }
        // Context added on the way keeps it recognisable; other errors are never for good.
        assert!(lasting(
            &anyhow::Error::new(Missed::of(&[Miss::Phone(PhoneFailed)])).context("sticker")
        ));
        assert!(!lasting(&anyhow::anyhow!("connection reset")));
        assert!(!lasting(&anyhow::Error::new(NotOnPhone)));
        assert_eq!(
            Miss::of_renewal(&anyhow::Error::new(NotOnPhone).context("renew")),
            Miss::Phone(NotOnPhone)
        );
        assert_eq!(
            Miss::of_renewal(&anyhow::anyhow!("disk full")),
            Miss::Failed
        );
    }
}
