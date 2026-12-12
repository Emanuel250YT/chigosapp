//! Stickers on the wire: sending one from the store (its file uploaded again, never an old media
//! reference forwarded), favorites to and from the phone, downloads for the stickers tab and the
//! sounds of sound stickers.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use whatsapp_rust::download::DownloadLimits;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{AppStateResyncMode, WAPatchName};

use crate::db::Sighting;
use crate::paths;
use crate::session::reupload::{self, Unavailable};
use crate::session::{Event, Ingest, media_dir, preview_path, write_preview};
use crate::stickers::{self, MediaRef, Sticker, Uploaded};

/// The stickers tab draws its cells from this small picture.
const PREVIEW_SIDE: u32 = 160;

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
    /// From the newest stored message carrying it, whose reference still worked.
    Sighting,
    /// The phone uploaded it again for that message.
    Renewed,
}

/// The stored message a sticker is recovered through: of the sightings (newest first), the
/// first one that still holds this very sticker with a key to download it, and that the phone
/// can be asked about. A favorite synced from the phone has only its own media fields; this is
/// how it finds a message to ask through.
fn recovery_message<'a>(hash: &str, sightings: &'a [Sighting]) -> Option<&'a Sighting> {
    sightings.iter().find(|sighting| {
        !sighting.deleted
            && sighting
                .message
                .as_ref()
                .is_some_and(|message| holds(message, hash))
            && reupload::target_of(
                &sighting.chat,
                &sighting.id,
                &sighting.sender,
                sighting.from_me,
            )
            .is_ok()
    })
}

/// Whether a message carries the sticker with this file hash, downloadable.
fn holds(message: &wa::Message, hash: &str) -> bool {
    let Some(sticker) = message.get_base_message().sticker_message.as_option() else {
        return false;
    };
    sticker
        .file_sha256
        .as_deref()
        .and_then(stickers::hash_of_sha)
        .is_some_and(|found| found == hash)
        && sticker
            .media_key
            .as_ref()
            .is_some_and(|key| key.len() == 32)
        && sticker
            .direct_path
            .as_deref()
            .is_some_and(|path| !path.is_empty())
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

/// Whether a sticker's fetch failed for good: the phone cannot help, or the file behind every
/// reference does not match it. Waiting for the phone or the network is not for good.
fn lasting(error: &anyhow::Error) -> bool {
    if let Some(why) = error.downcast_ref::<Unavailable>() {
        return why.lasting();
    }
    error
        .downcast_ref::<whatsapp_rust::download::ClientDownloadError>()
        .is_some_and(reupload::bad_file)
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
        let (bytes, got) = self.sticker_bytes(client, sticker).await?;
        if stickers::filehash(&bytes) != sticker.hash {
            bail!("the downloaded sticker is not the one asked for");
        }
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

    /// A sticker's file from WhatsApp's servers: from its own reference, else through the newest
    /// stored message carrying it (that message's reference, then the phone's new upload).
    async fn sticker_bytes(&self, client: &Client, sticker: &Sticker) -> Result<(Vec<u8>, Got)> {
        let mut failed_path = None;
        if let Some(message) = stickers::downloadable(sticker) {
            match client.download(&message, DownloadLimits::default()).await {
                Ok(bytes) => return Ok((bytes, Got::Direct)),
                // Expired, or not this file: a stored message may know better.
                Err(error) if reupload::expired(&error) || reupload::bad_file(&error) => {
                    failed_path = message.direct_path.clone();
                }
                Err(error) => return Err(anyhow::Error::new(error).context("download sticker")),
            }
        }
        let sightings = self.db.sticker_sightings(sticker)?;
        let sighting = recovery_message(&sticker.hash, &sightings).ok_or(Unavailable::NoMessage)?;
        let media = sighting
            .message
            .as_ref()
            .and_then(|message| message.get_base_message().sticker_message.as_option())
            .context("this sticker cannot be downloaded")?;
        // A recent sticker's own reference is its newest sighting's: already tried.
        if media.direct_path != failed_path {
            match reupload::fetch(client, media).await {
                Ok(bytes) => return Ok((bytes, Got::Sighting)),
                Err(error) if reupload::expired(&error) => {}
                Err(error) => return Err(anyhow::Error::new(error).context("download sticker")),
            }
        }
        let bytes = self.renew(client, &sighting.chat, &sighting.id).await?;
        Ok((bytes, Got::Renewed))
    }

    /// A sticker's sound on this computer, downloaded when needed.
    async fn sticker_sound_file(&self, client: &Client, sticker: &Sticker) -> Result<PathBuf> {
        let sound = sticker
            .sound
            .as_ref()
            .context("this sticker has no sound")?;
        if let Some(path) = sound.local_file() {
            return Ok(path.to_owned());
        }
        let message =
            stickers::downloadable_sound(sound).context("this sound cannot be downloaded")?;
        let bytes = client
            .download(&message, DownloadLimits::default())
            .await
            .context("download sound")?;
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
        quote: Option<String>,
    ) -> Result<()> {
        let sticker = self.db.sticker(hash)?.context("this sticker is gone")?;
        if sticker.lottie {
            bail!("this kind of sticker cannot be sent from here");
        }
        let path = self.sticker_file(client, &sticker).await?;
        let data = tokio::fs::read(&path).await.context("read sticker")?;
        let upload = client
            .upload(data, MediaType::Sticker, Default::default())
            .await
            .context("upload")?;
        let sent_ms = chrono::Utc::now().timestamp_millis();
        let mut message = stickers::sticker_message(&Uploaded::from(&upload), &sticker, sent_ms);
        if let Some(quote) = quote {
            message = self.quoting(chat, &quote, message)?;
        }
        if let Some(sound) = &sticker.sound {
            let sound_path = self.sticker_sound_file(client, &sticker).await?;
            let ogg = tokio::fs::read(&sound_path).await.context("read sound")?;
            let upload = client
                .upload(ogg, MediaType::Audio, Default::default())
                .await
                .context("upload sound")?;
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
        let mut sticker = self.db.sticker(hash)?.context("this sticker is gone")?;
        sticker.favorite = favorite;
        sticker.favorite_ts = paths::now_secs();
        self.db.write(|b| b.put_sticker(&sticker))?;
        self.out.send(Event::Stickers);

        // The phone downloads a new favorite from its reference: upload it again so the
        // reference is fresh (a sticker made here has none yet).
        if favorite {
            match self.sticker_file(client, &sticker).await {
                Ok(path) => {
                    let data = tokio::fs::read(&path).await.context("read sticker")?;
                    let upload = client
                        .upload(data, MediaType::Sticker, Default::default())
                        .await
                        .context("upload")?;
                    sticker.media = Some(MediaRef::of_upload(
                        &Uploaded::from(&upload),
                        stickers::MIMETYPE,
                    ));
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
            bail!("Saved here, but the phone did not get the change");
        }
        Ok(())
    }

    /// Downloads a sticker of the store for the stickers tab, recovering an expired one through
    /// a stored message. One that cannot be had for good is marked unavailable, so the tab
    /// leaves it out for [`stickers::UNAVAILABLE_FOR`]. Always answers with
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
                let why = error.downcast_ref::<Unavailable>();
                let label = why.map_or("download failed", |why| why.label());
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
        let raw = self.db.raw(chat, id)?.context("message not stored")?;
        let found = stickers::of_message(&raw).context("not a sticker")?;
        let base = raw.get_base_message();
        let audio = base
            .sticker_message
            .as_option()
            .and_then(stickers::sound_of)
            .context("this sticker has no sound")?;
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
            .context("download sound")?;
        let verified =
            <sha2::Sha256 as sha2::Digest>::digest(&bytes).as_slice() == wanted.as_slice();
        let dir = media_dir();
        std::fs::create_dir_all(&dir)?;
        let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let extension = stickers::sound_extension(audio.mimetype.as_deref().unwrap_or_default());
        let path = dir.join(format!("{safe}.sound.{extension}"));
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
    use whatsapp_rust::prelude::MessageField;

    const GROUP: &str = "120363000000000001@g.us";
    const MEMBER: &str = "15550000003@s.whatsapp.net";

    fn sighting(id: &str, seed: u8) -> Sighting {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(vec![seed; 32]);
        sticker.direct_path = Some(format!("/v/{id}"));
        sticker.media_key = Some(vec![1; 32]);
        sticker.file_enc_sha256 = Some(vec![2; 32]);
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(sticker);
        Sighting {
            chat: GROUP.into(),
            id: id.into(),
            sender: MEMBER.into(),
            from_me: false,
            deleted: false,
            message: Some(message),
        }
    }

    #[test]
    fn a_favorite_is_recovered_through_the_newest_usable_message() {
        let hash = stickers::hash_of_sha(&[7; 32]).unwrap();
        let usable = sighting("usable", 7);
        let older = sighting("older", 7);

        // Deleted for everyone: the phone dropped its file.
        let mut deleted = sighting("deleted", 7);
        deleted.deleted = true;
        // Another sticker.
        let other = sighting("other", 8);
        // No key to ask with.
        let mut keyless = sighting("keyless", 7);
        if let Some(message) = keyless.message.as_mut()
            && let Some(sticker) = message.sticker_message.as_option_mut()
        {
            sticker.media_key = None;
        }
        // Someone else's group message without its sender cannot be asked about.
        let mut nameless = sighting("nameless", 7);
        nameless.sender = String::new();
        // The message itself is gone from the store.
        let mut gone = sighting("gone", 7);
        gone.message = None;

        let sightings = [deleted, other, keyless, nameless, gone, usable, older];
        let chosen = recovery_message(&hash, &sightings).expect("a message to ask through");
        assert_eq!(chosen.id, "usable");
        assert!(recovery_message(&hash, &sightings[..5]).is_none());
        assert!(recovery_message(&hash, &[]).is_none());

        // Our own message in a group needs no sender.
        let mut mine = sighting("mine", 7);
        mine.from_me = true;
        mine.sender = String::new();
        assert_eq!(recovery_message(&hash, &[mine]).unwrap().id, "mine");
    }

    #[test]
    fn only_failures_the_phone_cannot_fix_are_for_good() {
        assert!(lasting(&anyhow::Error::new(Unavailable::NotOnPhone)));
        assert!(lasting(&anyhow::Error::new(Unavailable::NoMessage)));
        assert!(!lasting(&anyhow::Error::new(Unavailable::NoAnswer)));
        assert!(!lasting(&anyhow::anyhow!("connection reset")));
        // Context added on the way keeps it recognisable.
        assert!(lasting(
            &anyhow::Error::new(Unavailable::PhoneFailed).context("download sticker")
        ));
    }
}
