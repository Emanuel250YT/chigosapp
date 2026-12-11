//! The stickers store: one row per sticker file (keyed by its file hash) with what downloads it
//! again, whether it is a favorite, when it was last sent or received, and its files here.

use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Batch, Db};
use crate::stickers::{MediaRef, Origin, Sound, Sticker};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS stickers (
    hash TEXT PRIMARY KEY,
    direct_path TEXT,
    media_key BLOB,
    file_enc_sha256 BLOB,
    file_length INTEGER NOT NULL DEFAULT 0,
    mimetype TEXT,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    animated INTEGER NOT NULL DEFAULT 0,
    lottie INTEGER NOT NULL DEFAULT 0,
    origin INTEGER NOT NULL DEFAULT 0,
    favorite INTEGER NOT NULL DEFAULT 0,
    favorite_ts INTEGER NOT NULL DEFAULT 0,
    last_used INTEGER NOT NULL DEFAULT 0,
    created_ts INTEGER NOT NULL DEFAULT 0,
    file TEXT,
    sound_direct_path TEXT,
    sound_media_key BLOB,
    sound_file_enc_sha256 BLOB,
    sound_file_length INTEGER,
    sound_mimetype TEXT,
    sound_sha256 BLOB,
    sound_seconds INTEGER,
    sound_waveform BLOB,
    sound_file TEXT,
    has_sound INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS stickers_recent ON stickers (last_used) WHERE last_used > 0;
";

const COLUMNS: &str = "hash, direct_path, media_key, file_enc_sha256, file_length, mimetype, \
    width, height, animated, lottie, origin, favorite, favorite_ts, last_used, created_ts, file, \
    sound_direct_path, sound_media_key, sound_file_enc_sha256, sound_file_length, sound_mimetype, \
    sound_sha256, sound_seconds, sound_waveform, sound_file, has_sound";

/// The tab's sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Favorites,
    /// Sent or received in chats, newest first.
    Recent,
    Created,
}

fn media(
    direct_path: Option<String>,
    media_key: Option<Vec<u8>>,
    file_enc_sha256: Option<Vec<u8>>,
    file_length: Option<i64>,
    mimetype: Option<String>,
) -> Option<MediaRef> {
    Some(MediaRef {
        direct_path: direct_path?,
        media_key: media_key?,
        file_enc_sha256: file_enc_sha256?,
        file_length: file_length.unwrap_or(0).max(0) as u64,
        mimetype: mimetype.unwrap_or_default(),
    })
}

fn read(row: &Row<'_>) -> rusqlite::Result<Sticker> {
    let path = |value: Option<String>| value.map(PathBuf::from);
    let sound = if row.get::<_, i64>(25)? != 0 {
        Some(Sound {
            media: media(
                row.get(16)?,
                row.get(17)?,
                row.get(18)?,
                row.get(19)?,
                row.get(20)?,
            ),
            sha256: row.get::<_, Option<Vec<u8>>>(21)?.unwrap_or_default(),
            seconds: row.get::<_, Option<i64>>(22)?.unwrap_or(0).max(0) as u32,
            waveform: row.get::<_, Option<Vec<u8>>>(23)?.unwrap_or_default(),
            file: path(row.get(24)?),
        })
    } else {
        None
    };
    Ok(Sticker {
        hash: row.get(0)?,
        media: media(
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ),
        width: row.get::<_, i64>(6)?.max(0) as u32,
        height: row.get::<_, i64>(7)?.max(0) as u32,
        animated: row.get::<_, i64>(8)? != 0,
        lottie: row.get::<_, i64>(9)? != 0,
        origin: Origin::from_code(row.get(10)?),
        favorite: row.get::<_, i64>(11)? != 0,
        favorite_ts: row.get(12)?,
        last_used: row.get(13)?,
        created_ts: row.get(14)?,
        file: path(row.get(15)?),
        sound,
    })
}

fn get(conn: &Connection, hash: &str) -> Result<Option<Sticker>> {
    Ok(conn
        .prepare_cached(&format!("SELECT {COLUMNS} FROM stickers WHERE hash = ?1"))?
        .query_row([hash], read)
        .optional()?)
}

fn put(conn: &Connection, s: &Sticker) -> Result<()> {
    let m = s.media.as_ref();
    let sound = s.sound.as_ref();
    let sm = sound.and_then(|sound| sound.media.as_ref());
    let text = |path: Option<&PathBuf>| path.map(|p| p.to_string_lossy().into_owned());
    conn.prepare_cached(&format!(
        "INSERT OR REPLACE INTO stickers ({COLUMNS}) VALUES
         (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19,
          ?20, ?21, ?22, ?23, ?24, ?25, ?26)"
    ))?
    .execute(params![
        s.hash,
        m.map(|m| &m.direct_path),
        m.map(|m| &m.media_key),
        m.map(|m| &m.file_enc_sha256),
        m.map_or(0, |m| m.file_length as i64),
        m.map(|m| &m.mimetype),
        s.width,
        s.height,
        s.animated as i64,
        s.lottie as i64,
        s.origin.code(),
        s.favorite as i64,
        s.favorite_ts,
        s.last_used,
        s.created_ts,
        text(s.file.as_ref()),
        sm.map(|m| &m.direct_path),
        sm.map(|m| &m.media_key),
        sm.map(|m| &m.file_enc_sha256),
        sm.map(|m| m.file_length as i64),
        sm.map(|m| &m.mimetype),
        sound.map(|sound| &sound.sha256),
        sound.map(|sound| sound.seconds),
        sound.map(|sound| &sound.waveform),
        text(sound.and_then(|sound| sound.file.as_ref())),
        sound.is_some() as i64,
    ])?;
    Ok(())
}

/// Merges a sticker into the store (see [`Sticker::merge`]); returns what is stored now.
fn add(conn: &Connection, sticker: Sticker) -> Result<Sticker> {
    let merged = match get(conn, &sticker.hash)? {
        Some(stored) => stored.merge(sticker),
        None => sticker,
    };
    put(conn, &merged)?;
    Ok(merged)
}

/// Every sticker the stored messages hold, once: stores written before the stickers table
/// existed get their recent stickers. Only rows that can hold a sticker are decoded (the
/// sticker field's tag, 0xD2 0x01, is somewhere in the bytes).
pub(super) fn backfill(conn: &Connection) -> Result<usize> {
    let rows: Vec<(i64, Vec<u8>)> = {
        let mut stmt = conn.prepare(
            "SELECT ts, raw FROM messages
             WHERE deleted = 0 AND raw IS NOT NULL AND instr(raw, X'D201') > 0",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.flatten().collect()
    };
    let mut count = 0;
    for (ts, raw) in rows {
        let Ok(message) = wa::Message::decode_from_slice(&raw) else {
            continue;
        };
        if let Some(mut sticker) = crate::stickers::of_message(&message) {
            sticker.last_used = ts;
            add(conn, sticker)?;
            count += 1;
        }
    }
    Ok(count)
}

impl Db {
    /// One section of the stickers tab, at most `limit` of them. Lottie stickers are left out:
    /// they cannot be drawn or sent here.
    pub fn stickers(&self, section: Section, limit: usize) -> Result<Vec<Sticker>> {
        let filter = match section {
            Section::Favorites => "favorite = 1 ORDER BY favorite_ts DESC, rowid DESC",
            Section::Recent => "last_used > 0 ORDER BY last_used DESC, rowid DESC",
            Section::Created => "origin = 2 ORDER BY created_ts DESC, rowid DESC",
        };
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {COLUMNS} FROM stickers WHERE lottie = 0 AND {filter} LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit as i64], read)?;
        Ok(rows.flatten().collect())
    }

    pub fn sticker(&self, hash: &str) -> Result<Option<Sticker>> {
        get(&self.lock(), hash)
    }
}

impl Batch<'_> {
    pub fn sticker(&self, hash: &str) -> Result<Option<Sticker>> {
        get(self.conn, hash)
    }

    /// Adds a sticker, or merges what is new about it into the stored one.
    pub fn add_sticker(&self, sticker: Sticker) -> Result<Sticker> {
        add(self.conn, sticker)
    }

    /// Replaces a sticker as it is.
    pub fn put_sticker(&self, sticker: &Sticker) -> Result<()> {
        put(self.conn, sticker)
    }

    /// Records the sticker a stored message carries as a recent one.
    pub(super) fn note_sticker(&self, raw: &wa::Message, ts: i64) -> Result<()> {
        if let Some(mut sticker) = crate::stickers::of_message(raw) {
            sticker.last_used = ts;
            add(self.conn, sticker)?;
        }
        Ok(())
    }

    pub fn set_sticker_favorite(&self, hash: &str, favorite: bool, ts: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE stickers SET favorite = ?2, favorite_ts = ?3 WHERE hash = ?1",
            params![hash, favorite as i64, ts],
        )? > 0)
    }

    pub fn set_sticker_file(&self, hash: &str, file: &Path) -> Result<()> {
        self.conn.execute(
            "UPDATE stickers SET file = ?2 WHERE hash = ?1",
            params![hash, file.to_string_lossy()],
        )?;
        Ok(())
    }

    pub fn set_sticker_sound_file(&self, hash: &str, file: &Path) -> Result<()> {
        self.conn.execute(
            "UPDATE stickers SET sound_file = ?2 WHERE hash = ?1 AND has_sound = 1",
            params![hash, file.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Takes a sticker off the recent ones (the phone removed it there). `sent_before` is the
    /// phone's last-sent time in milliseconds: a newer use here keeps it.
    pub fn forget_recent_sticker(&self, hash: &str, sent_before: Option<i64>) -> Result<()> {
        let limit = sent_before.map_or(i64::MAX, |ms| ms / 1000);
        self.conn.execute(
            "UPDATE stickers SET last_used = 0 WHERE hash = ?1 AND last_used <= ?2",
            params![hash, limit],
        )?;
        Ok(())
    }

    pub fn delete_sticker(&self, hash: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM stickers WHERE hash = ?1", [hash])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Stored;
    use crate::model::Status;
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    fn sticker_message(seed: u8, sound: bool) -> wa::Message {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.file_sha256 = Some(vec![seed; 32]);
        sticker.direct_path = Some(format!("/v/{seed}"));
        sticker.media_key = Some(vec![1; 32]);
        sticker.file_enc_sha256 = Some(vec![2; 32]);
        sticker.file_length = Some(100);
        sticker.is_animated = Some(sound);
        if sound {
            let mut audio = wa::message::AudioMessage::default();
            audio.direct_path = Some("/a".into());
            audio.media_key = Some(vec![3; 32]);
            audio.file_enc_sha256 = Some(vec![4; 32]);
            audio.file_sha256 = Some(vec![5; 32]);
            audio.seconds = Some(3);
            sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
                audio,
            )));
        }
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(sticker);
        message
    }

    fn store(db: &Db, id: &str, ts: i64, message: &wa::Message) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat: "1@s.whatsapp.net",
                id,
                sender: "1@s.whatsapp.net",
                push_name: None,
                from_me: false,
                ts,
                status: Status::Delivered,
                raw: Some(message),
                notice: None,
            })
        })
        .unwrap();
    }

    #[test]
    fn stickers_in_messages_become_recent_newest_first_once() {
        let db = Db::memory().unwrap();
        store(&db, "a", 100, &sticker_message(7, false));
        store(&db, "b", 300, &sticker_message(8, true));
        store(&db, "c", 200, &sticker_message(7, false));
        store(&db, "d", 400, &wa::Message::text("not a sticker"));
        let recent = db.stickers(Section::Recent, 10).unwrap();
        let hashes: Vec<String> = recent.iter().map(|s| s.hash.clone()).collect();
        assert_eq!(
            hashes,
            vec![
                crate::stickers::hash_of_sha(&[8; 32]).unwrap(),
                crate::stickers::hash_of_sha(&[7; 32]).unwrap(),
            ]
        );
        assert_eq!(recent[1].last_used, 200);
        let sound = recent[0]
            .sound
            .as_ref()
            .expect("the sound sticker keeps its sound");
        assert_eq!(sound.seconds, 3);
        assert_eq!(sound.media.as_ref().unwrap().direct_path, "/a");
        assert!(recent[1].sound.is_none());
        assert!(db.stickers(Section::Favorites, 10).unwrap().is_empty());
    }

    #[test]
    fn favorites_and_created_stickers() {
        let db = Db::memory().unwrap();
        let mut made = Sticker::new("made".into(), Origin::Created);
        made.created_ts = 50;
        made.file = Some(PathBuf::from("made.webp"));
        db.write(|b| b.add_sticker(made.clone())).unwrap();
        let favorite = crate::stickers::of_favorite("fav", &{
            let mut action = wa::sync_action_value::StickerAction::default();
            action.direct_path = Some("/f".into());
            action.media_key = Some(vec![1; 32]);
            action.file_enc_sha256 = Some(vec![2; 32]);
            action.is_favorite = Some(true);
            action
        });
        db.write(|b| {
            b.add_sticker(favorite)?;
            b.set_sticker_favorite("fav", true, 70)?;
            b.set_sticker_favorite("made", true, 60)
        })
        .unwrap();
        let favorites = db.stickers(Section::Favorites, 10).unwrap();
        assert_eq!(favorites.len(), 2);
        assert_eq!(favorites[0].hash, "fav");
        assert_eq!(favorites[0].origin, Origin::Favorite);
        let created = db.stickers(Section::Created, 10).unwrap();
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].file, made.file);
        assert!(created[0].favorite);

        db.write(|b| b.set_sticker_favorite("fav", false, 80))
            .unwrap();
        assert_eq!(db.stickers(Section::Favorites, 10).unwrap().len(), 1);
        db.write(|b| b.delete_sticker("made")).unwrap();
        assert!(db.stickers(Section::Created, 10).unwrap().is_empty());
        assert!(db.stickers(Section::Favorites, 10).unwrap().is_empty());
    }

    #[test]
    fn the_phone_can_drop_a_recent_sticker() {
        let db = Db::memory().unwrap();
        store(&db, "a", 100, &sticker_message(7, false));
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        // Removed on the phone before it was used here again: it stays.
        db.write(|b| b.forget_recent_sticker(&hash, Some(50_000)))
            .unwrap();
        assert_eq!(db.stickers(Section::Recent, 10).unwrap().len(), 1);
        db.write(|b| b.forget_recent_sticker(&hash, Some(100_000)))
            .unwrap();
        assert!(db.stickers(Section::Recent, 10).unwrap().is_empty());
    }

    #[test]
    fn old_stores_backfill_their_stickers() {
        let db = Db::memory().unwrap();
        store(&db, "a", 100, &sticker_message(9, false));
        let conn = db.lock_for_tests();
        conn.execute_batch("DELETE FROM stickers").unwrap();
        assert_eq!(backfill(&conn).unwrap(), 1);
        drop(conn);
        assert_eq!(db.stickers(Section::Recent, 10).unwrap().len(), 1);
    }
}
