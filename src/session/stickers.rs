//! Stickers on the wire: sending one from the store (its file uploaded again, never an old media
//! reference forwarded), favorites to and from the phone, downloads for the stickers tab and the
//! sounds of sound stickers.

use std::path::PathBuf;

use anyhow::{Context as _, Result, bail};
use whatsapp_rust::download::DownloadLimits;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::{AppStateResyncMode, WAPatchName};

use crate::paths;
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

impl Ingest {
    /// A sticker's WebP on this computer, downloaded (and checked against its hash) when needed.
    async fn sticker_file(&self, client: &Client, sticker: &Sticker) -> Result<PathBuf> {
        if let Some(path) = sticker.local_file() {
            if !preview_path(path).exists() {
                let (bytes, preview) = (std::fs::read(path)?, preview_path(path));
                tokio::task::spawn_blocking(move || write_preview(&bytes, PREVIEW_SIDE, &preview))
                    .await??;
            }
            return Ok(path.to_owned());
        }
        let message =
            stickers::downloadable(sticker).context("this sticker cannot be downloaded")?;
        let bytes = client
            .download(&message, DownloadLimits::default())
            .await
            .context("download sticker")?;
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
        Ok(path)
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

    /// Downloads a sticker of the store for the stickers tab.
    pub(super) async fn fetch_sticker(&self, client: &Client, hash: &str) -> Result<()> {
        let sticker = self.db.sticker(hash)?.context("this sticker is gone")?;
        let result = self.sticker_file(client, &sticker).await;
        if let Err(error) = &result {
            paths::debug_log(&format!("stickers: download failed: {error:#}"));
        }
        self.out.send(Event::StickerFile {
            hash: hash.to_owned(),
            ok: result.is_ok(),
        });
        Ok(())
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
