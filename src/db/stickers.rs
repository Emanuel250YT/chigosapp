//! The stickers store: one row per sticker file (keyed by its file hash) with what downloads it
//! again, whether it is a favorite, when it was last sent or received, and its files here; and
//! the few newest stored messages carrying each one (its sightings), which recover it when its
//! own reference expired.

use std::path::{Path, PathBuf};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Batch, Db};
use crate::stickers::{MediaRef, Origin, Seen, Sound, Sticker};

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
    has_sound INTEGER NOT NULL DEFAULT 0,
    unavailable_ts INTEGER NOT NULL DEFAULT 0,
    media_ours INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS stickers_recent ON stickers (last_used) WHERE last_used > 0;
";

/// The sightings: stored messages carrying a sticker, at most [`SIGHTINGS_KEPT`] per sticker.
/// Created by [`upgrade`], which fills it once for a store from before.
const SIGHTINGS: &str = "
CREATE TABLE sticker_seen (
    hash TEXT NOT NULL,
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    ts INTEGER NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (hash, chat, id)
);
";

/// Sightings kept per sticker. Anyone in a chat can send a message claiming a sticker's hash, so
/// one message must never be the only way back to it.
pub const SIGHTINGS_KEPT: usize = 3;

const COLUMNS: &str = "hash, direct_path, media_key, file_enc_sha256, file_length, mimetype, \
    width, height, animated, lottie, origin, favorite, favorite_ts, last_used, created_ts, file, \
    sound_direct_path, sound_media_key, sound_file_enc_sha256, sound_file_length, sound_mimetype, \
    sound_sha256, sound_seconds, sound_waveform, sound_file, has_sound, unavailable_ts, \
    media_ours";

/// The newest sighting's chat, id, time and whether we sent it, read after [`COLUMNS`].
fn newest_seen() -> String {
    ["chat", "id", "ts", "from_me"]
        .map(|field| {
            format!(
                "(SELECT seen.{field} FROM sticker_seen seen WHERE seen.hash = stickers.hash
                  ORDER BY seen.ts DESC, seen.rowid DESC LIMIT 1)"
            )
        })
        .join(", ")
}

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
        unavailable_ts: row.get(26)?,
        media_ours: row.get::<_, i64>(27)? != 0,
        seen_in: match (
            row.get::<_, Option<String>>(28)?,
            row.get::<_, Option<String>>(29)?,
        ) {
            (Some(chat), Some(id)) => Some(Seen {
                chat,
                id,
                ts: row.get(30)?,
                from_me: row.get::<_, i64>(31)? != 0,
            }),
            _ => None,
        },
    })
}

fn get(conn: &Connection, hash: &str) -> Result<Option<Sticker>> {
    Ok(conn
        .prepare_cached(&format!(
            "SELECT {COLUMNS}, {} FROM stickers WHERE hash = ?1",
            newest_seen()
        ))?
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
          ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)"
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
        s.unavailable_ts,
        s.media_ours as i64,
    ])?;
    Ok(())
}

/// Merges a sticker into the store (see [`Sticker::merge`]), and the message it came with into
/// its sightings; returns what is stored now.
fn add(conn: &Connection, sticker: Sticker) -> Result<Sticker> {
    let seen = sticker.seen_in.clone();
    let merged = match get(conn, &sticker.hash)? {
        Some(stored) => stored.merge(sticker),
        None => sticker,
    };
    put(conn, &merged)?;
    if let Some(seen) = &seen {
        see(conn, &merged.hash, seen)?;
    }
    Ok(merged)
}

/// Adds a sighting, then keeps the [`SIGHTINGS_KEPT`] newest. Our own newest message keeps its
/// place among them even when others are newer: nobody else can have written its reference, so a
/// flood of messages claiming the sticker cannot push out the one we sent.
fn see(conn: &Connection, hash: &str, seen: &Seen) -> Result<()> {
    conn.prepare_cached(
        "INSERT OR IGNORE INTO sticker_seen (hash, chat, id, ts, from_me)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        hash,
        seen.chat,
        seen.id,
        seen.ts,
        seen.from_me as i64
    ])?;
    conn.prepare_cached(
        "DELETE FROM sticker_seen WHERE hash = ?1 AND rowid NOT IN (
             SELECT rowid FROM sticker_seen WHERE hash = ?1
             ORDER BY rowid IS (
                 SELECT rowid FROM sticker_seen WHERE hash = ?1 AND from_me = 1
                 ORDER BY ts DESC, rowid DESC LIMIT 1
             ) DESC, ts DESC, rowid DESC
             LIMIT ?2
         )",
    )?
    .execute(params![hash, SIGHTINGS_KEPT as i64])?;
    Ok(())
}

/// Every sticker the stored messages hold, once: stores written before the stickers table
/// existed get their recent stickers. Only rows that can hold a sticker are decoded (the
/// sticker field's tag, 0xD2 0x01, is somewhere in the bytes).
pub(super) fn backfill(conn: &Connection) -> Result<usize> {
    let mut count = 0;
    for (seen, message) in sticker_messages(conn)? {
        if let Some(mut sticker) = crate::stickers::of_message(&message) {
            sticker.last_used = seen.ts;
            sticker.seen_in = Some(seen);
            add(conn, sticker)?;
            count += 1;
        }
    }
    Ok(count)
}

/// Every stored message that can hold a sticker, oldest first.
fn sticker_messages(conn: &Connection) -> Result<Vec<(Seen, wa::Message)>> {
    let mut stmt = conn.prepare(
        "SELECT chat, id, ts, from_me, raw FROM messages
         WHERE deleted = 0 AND raw IS NOT NULL AND instr(raw, X'D201') > 0 ORDER BY ts",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            Seen {
                chat: row.get(0)?,
                id: row.get(1)?,
                ts: row.get(2)?,
                from_me: row.get::<_, i64>(3)? != 0,
            },
            row.get::<_, Vec<u8>>(4)?,
        ))
    })?;
    Ok(rows
        .flatten()
        .filter_map(|(seen, raw)| Some((seen, wa::Message::decode_from_slice(&raw).ok()?)))
        .collect())
}

/// What was added to the stickers store after it first shipped. A store from before gets its
/// sightings once: from the one sighting per sticker it kept in `seen_chat` and `seen_id` (left
/// unused from then on), or else from its messages.
pub(super) fn upgrade(conn: &Connection) -> Result<()> {
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(stickers)")?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        names.flatten().collect()
    };
    let has = |name: &str| columns.iter().any(|c| c == name);
    if !has("unavailable_ts") {
        conn.execute_batch(
            "ALTER TABLE stickers ADD COLUMN unavailable_ts INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    if !has("media_ours") {
        // Before, favorites kept the reference the phone synced and stickers made here the one
        // of our own upload, unless a fresher chat message replaced it: the best guess there is.
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "ALTER TABLE stickers ADD COLUMN media_ours INTEGER NOT NULL DEFAULT 0;
             UPDATE stickers SET media_ours = 1 WHERE origin IN (1, 2) AND direct_path IS NOT NULL;",
        )?;
        tx.commit()?;
    }
    let sightings: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'sticker_seen'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !sightings {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(SIGHTINGS)?;
        fill_sightings(&tx, has("seen_chat"))?;
        tx.commit()?;
    }
    Ok(())
}

/// Fills the sightings of a store from before them, once: from the one sighting per sticker it
/// kept (`kept`), or else from its messages (stickers without a row are left alone; a store from
/// before the stickers table gets both from [`backfill`]). Returns how many it added.
fn fill_sightings(conn: &Connection, kept: bool) -> Result<usize> {
    let any: bool = conn.query_row("SELECT EXISTS (SELECT 1 FROM stickers)", [], |r| r.get(0))?;
    if !any {
        return Ok(0);
    }
    if kept {
        return Ok(conn.execute(
            "INSERT OR IGNORE INTO sticker_seen (hash, chat, id, ts, from_me)
             SELECT stickers.hash, messages.chat, messages.id, messages.ts, messages.from_me
             FROM stickers JOIN messages
                 ON messages.chat = stickers.seen_chat AND messages.id = stickers.seen_id",
            [],
        )?);
    }
    let mut count = 0;
    let mut known = conn.prepare_cached("SELECT 1 FROM stickers WHERE hash = ?1")?;
    // Oldest first, as they arrived: each keeps the newest.
    for (seen, message) in sticker_messages(conn)? {
        if let Some(sticker) = crate::stickers::of_message(&message)
            && known.exists([&sticker.hash])?
        {
            see(conn, &sticker.hash, &seen)?;
            count += 1;
        }
    }
    Ok(count)
}

impl Db {
    /// One section of the stickers tab, at most `limit` of them. Lottie stickers are left out:
    /// they cannot be drawn or sent here. So are the ones found unavailable lately (see
    /// [`crate::stickers::hidden`]).
    pub fn stickers(&self, section: Section, limit: usize) -> Result<Vec<Sticker>> {
        self.stickers_at(section, limit, crate::paths::now_secs())
    }

    /// [`Self::stickers`] as seen at `now` (Unix seconds).
    pub fn stickers_at(&self, section: Section, limit: usize, now: i64) -> Result<Vec<Sticker>> {
        let filter = match section {
            Section::Favorites => "favorite = 1 ORDER BY favorite_ts DESC, rowid DESC",
            Section::Recent => "last_used > 0 ORDER BY last_used DESC, rowid DESC",
            Section::Created => "origin = 2 ORDER BY created_ts DESC, rowid DESC",
        };
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {COLUMNS}, {} FROM stickers
             WHERE lottie = 0 AND unavailable_ts <= ?2 AND {filter} LIMIT ?1",
            newest_seen()
        ))?;
        let rows = stmt.query_map(
            params![limit as i64, crate::stickers::retry_cutoff(now)],
            read,
        )?;
        Ok(rows.flatten().collect())
    }

    pub fn sticker(&self, hash: &str) -> Result<Option<Sticker>> {
        get(&self.lock(), hash)
    }

    /// The stored messages a sticker can be recovered through (its sightings still stored),
    /// newest first.
    pub fn sticker_sightings(&self, hash: &str) -> Result<Vec<Sighting>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT seen.chat, seen.id, messages.deleted, messages.raw
             FROM sticker_seen seen
             JOIN messages ON messages.chat = seen.chat AND messages.id = seen.id
             WHERE seen.hash = ?1 ORDER BY seen.ts DESC, seen.rowid DESC",
        )?;
        let rows = stmt.query_map([hash], |r| {
            Ok(Sighting {
                chat: r.get(0)?,
                id: r.get(1)?,
                deleted: r.get::<_, i64>(2)? != 0,
                message: r
                    .get::<_, Option<Vec<u8>>>(3)?
                    .and_then(|raw| wa::Message::decode_from_slice(&raw).ok()),
            })
        })?;
        Ok(rows.flatten().collect())
    }
}

/// A stored message carrying a sticker, as the stickers tab may recover the sticker through it
/// (asking the phone about it reads its sender from the store).
#[derive(Clone, Debug)]
pub struct Sighting {
    pub chat: String,
    pub id: String,
    pub deleted: bool,
    pub message: Option<wa::Message>,
}

impl Batch<'_> {
    pub fn sticker(&self, hash: &str) -> Result<Option<Sticker>> {
        get(self.conn, hash)
    }

    /// Adds a sticker, or merges what is new about it into the stored one. The message it came
    /// with ([`Sticker::seen_in`]) joins its sightings: the [`SIGHTINGS_KEPT`] newest are kept.
    pub fn add_sticker(&self, sticker: Sticker) -> Result<Sticker> {
        add(self.conn, sticker)
    }

    /// Replaces a sticker as it is.
    pub fn put_sticker(&self, sticker: &Sticker) -> Result<()> {
        put(self.conn, sticker)
    }

    /// Records the sticker a stored message carries as a recent one, seen in that message.
    pub(super) fn note_sticker(&self, raw: &wa::Message, seen: Seen) -> Result<()> {
        if let Some(mut sticker) = crate::stickers::of_message(raw) {
            sticker.last_used = seen.ts;
            sticker.seen_in = Some(seen);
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

    /// The sticker's file is on this computer now, so it is available again.
    pub fn set_sticker_file(&self, hash: &str, file: &Path) -> Result<()> {
        self.conn.execute(
            "UPDATE stickers SET file = ?2, unavailable_ts = 0 WHERE hash = ?1",
            params![hash, file.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Its download and recovery failed for good at `ts`: the tab leaves it out for a while.
    pub fn mark_sticker_unavailable(&self, hash: &str, ts: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE stickers SET unavailable_ts = ?2 WHERE hash = ?1",
            params![hash, ts.max(1)],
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
        self.conn
            .execute("DELETE FROM sticker_seen WHERE hash = ?1", [hash])?;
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
        conn.execute_batch("DELETE FROM stickers; DELETE FROM sticker_seen")
            .unwrap();
        assert_eq!(backfill(&conn).unwrap(), 1);
        drop(conn);
        let recent = db.stickers(Section::Recent, 10).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].seen_in.as_ref().unwrap().id, "a");
        assert_eq!(db.sticker_sightings(&recent[0].hash).unwrap().len(), 1);
    }

    fn store_from(db: &Db, chat: &str, id: &str, from_me: bool, ts: i64, message: &wa::Message) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: if from_me { "" } else { "2@s.whatsapp.net" },
                push_name: None,
                from_me,
                ts,
                status: Status::Delivered,
                raw: Some(message),
                notice: None,
            })
        })
        .unwrap();
    }

    fn store_in(db: &Db, chat: &str, id: &str, ts: i64, message: &wa::Message) {
        store_from(db, chat, id, false, ts, message);
    }

    fn sightings(db: &Db, hash: &str) -> Vec<String> {
        db.sticker_sightings(hash)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect()
    }

    #[test]
    fn a_sticker_keeps_its_three_newest_sightings() {
        let db = Db::memory().unwrap();
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        let sticker = sticker_message(7, false);
        let direct = "1@s.whatsapp.net";
        store_in(&db, direct, "a", 100, &sticker);
        store_in(&db, "9@g.us", "b", 300, &sticker);
        // Older messages arriving later (history sync) find their place by time.
        store_in(&db, direct, "c", 200, &sticker);
        assert_eq!(sightings(&db, &hash), ["b", "c", "a"]);
        let seen = db.sticker(&hash).unwrap().unwrap().seen_in.unwrap();
        assert_eq!(
            (seen.chat.as_str(), seen.id.as_str(), seen.ts),
            ("9@g.us", "b", 300)
        );
        store_in(&db, direct, "d", 50, &sticker);
        assert_eq!(sightings(&db, &hash), ["b", "c", "a"], "too old to keep");

        // A newer one pushes out the oldest.
        store_in(&db, direct, "e", 400, &sticker);
        assert_eq!(sightings(&db, &hash), ["e", "b", "c"]);
        let found = db.sticker_sightings(&hash).unwrap();
        assert_eq!(found[1].chat, "9@g.us");
        assert!(!found[1].deleted);
        let message = found[1].message.as_ref().unwrap();
        assert_eq!(crate::stickers::of_message(message).unwrap().hash, hash);

        // Our own message keeps its place even when older, so a flood of messages claiming the
        // sticker cannot push it out.
        store_from(&db, direct, "mine", true, 10, &sticker);
        assert_eq!(sightings(&db, &hash), ["e", "b", "mine"]);
        for (id, ts) in [("f", 500), ("g", 600), ("h", 700)] {
            store_in(&db, direct, id, ts, &sticker);
        }
        assert_eq!(sightings(&db, &hash), ["h", "g", "mine"]);
        // A newer one of ours takes its place.
        store_from(&db, direct, "mine2", true, 650, &sticker);
        assert_eq!(sightings(&db, &hash), ["h", "mine2", "g"]);

        // A favorite never seen in a chat has nothing to be recovered through.
        assert!(db.sticker_sightings("fav").unwrap().is_empty());
        // Deleting the sticker drops its sightings.
        db.write(|b| b.delete_sticker(&hash)).unwrap();
        assert!(db.sticker_sightings(&hash).unwrap().is_empty());
    }

    #[test]
    fn a_chat_message_claiming_a_favorite_is_only_another_sighting() {
        let db = Db::memory().unwrap();
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        let favorite = crate::stickers::of_favorite(&hash, &{
            let mut action = wa::sync_action_value::StickerAction::default();
            action.direct_path = Some("/synced".into());
            action.media_key = Some(vec![1; 32]);
            action.file_enc_sha256 = Some(vec![2; 32]);
            action.is_favorite = Some(true);
            action
        });
        db.write(|b| b.add_sticker(favorite)).unwrap();
        store(&db, "claim", 900, &sticker_message(7, false));
        let stored = db.sticker(&hash).unwrap().unwrap();
        assert_eq!(stored.media.unwrap().direct_path, "/synced");
        assert!(stored.media_ours);
        assert_eq!(stored.seen_in.unwrap().id, "claim");
        assert_eq!(sightings(&db, &hash), ["claim"]);

        // A sticker seen only in chats follows the newest message.
        store(&db, "x", 100, &sticker_message(8, false));
        let mut newer = sticker_message(8, false);
        if let Some(sticker) = newer.sticker_message.as_option_mut() {
            sticker.direct_path = Some("/v/newer".into());
        }
        store(&db, "y", 200, &newer);
        let seen = crate::stickers::hash_of_sha(&[8; 32]).unwrap();
        let stored = db.sticker(&seen).unwrap().unwrap();
        assert_eq!(stored.media.unwrap().direct_path, "/v/newer");
        assert!(!stored.media_ours);
    }

    #[test]
    fn unavailable_stickers_stay_out_for_a_few_days() {
        let db = Db::memory().unwrap();
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        store(&db, "a", 100, &sticker_message(7, false));
        let now = 1_800_000_000;
        db.write(|b| b.mark_sticker_unavailable(&hash, now))
            .unwrap();
        assert_eq!(db.sticker(&hash).unwrap().unwrap().unavailable_ts, now);
        assert!(db.stickers_at(Section::Recent, 10, now).unwrap().is_empty());
        assert!(
            db.stickers_at(
                Section::Recent,
                10,
                now + crate::stickers::UNAVAILABLE_FOR - 1
            )
            .unwrap()
            .is_empty()
        );
        // A few days later it is shown, and so tried, again.
        let later = now + crate::stickers::UNAVAILABLE_FOR;
        assert_eq!(db.stickers_at(Section::Recent, 10, later).unwrap().len(), 1);

        // Its file arriving makes it available.
        db.write(|b| b.set_sticker_file(&hash, Path::new("x.webp")))
            .unwrap();
        assert_eq!(db.sticker(&hash).unwrap().unwrap().unavailable_ts, 0);
        assert_eq!(db.stickers_at(Section::Recent, 10, now).unwrap().len(), 1);

        // So does a new sighting with a fresh reference.
        db.write(|b| b.mark_sticker_unavailable(&hash, now))
            .unwrap();
        let mut newer = sticker_message(7, false);
        if let Some(sticker) = newer.sticker_message.as_option_mut() {
            sticker.direct_path = Some("/v/fresh".into());
        }
        store(&db, "d", 400, &newer);
        let sticker = db.sticker(&hash).unwrap().unwrap();
        assert_eq!(sticker.unavailable_ts, 0);
        assert_eq!(sticker.seen_in.unwrap().id, "d");
    }

    /// Puts back the stickers table as an older version had it (`columns` replacing the ones
    /// added since), without the sightings, holding one sticker.
    fn as_before(conn: &Connection, columns: &str, row: &str) {
        let old = SCHEMA.replace(
            ",\n    unavailable_ts INTEGER NOT NULL DEFAULT 0,\n    media_ours INTEGER NOT NULL DEFAULT 0",
            columns,
        );
        assert_ne!(old, SCHEMA);
        conn.execute_batch(&format!(
            "DROP TABLE stickers; DROP TABLE sticker_seen; {old} {row}"
        ))
        .unwrap();
    }

    #[test]
    fn stores_from_before_learn_where_their_stickers_were_seen() {
        let db = Db::memory().unwrap();
        store(&db, "a", 100, &sticker_message(7, false));
        store(&db, "b", 300, &sticker_message(7, false));
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        let conn = db.lock_for_tests();
        // Before sightings, unavailability and the reference's source were kept: a favorite with
        // the reference the phone synced.
        as_before(
            &conn,
            "",
            &format!(
                "INSERT INTO stickers (hash, last_used, origin, favorite, direct_path)
                 VALUES ('{hash}', 300, 1, 1, '/synced');"
            ),
        );
        upgrade(&conn).unwrap();
        upgrade(&conn).unwrap();
        drop(conn);
        let sticker = db.sticker(&hash).unwrap().unwrap();
        assert_eq!(sightings(&db, &hash), ["b", "a"]);
        assert_eq!(sticker.seen_in.unwrap().id, "b");
        assert_eq!(sticker.unavailable_ts, 0);
        assert!(
            sticker.media_ours,
            "a favorite's reference came from the phone"
        );
    }

    #[test]
    fn stores_that_kept_one_sighting_carry_it_over() {
        let db = Db::memory().unwrap();
        store(&db, "a", 100, &sticker_message(7, false));
        store(&db, "b", 300, &sticker_message(7, false));
        let hash = crate::stickers::hash_of_sha(&[7; 32]).unwrap();
        let conn = db.lock_for_tests();
        as_before(
            &conn,
            ",\n    seen_chat TEXT,\n    seen_id TEXT,\n    unavailable_ts INTEGER NOT NULL DEFAULT 0",
            &format!(
                "INSERT INTO stickers (hash, last_used, seen_chat, seen_id, unavailable_ts)
                 VALUES ('{hash}', 300, '1@s.whatsapp.net', 'b', 7);"
            ),
        );
        upgrade(&conn).unwrap();
        upgrade(&conn).unwrap();
        drop(conn);
        // The one it kept, without reading every message again; the next ones come as they
        // arrive.
        assert_eq!(sightings(&db, &hash), ["b"]);
        let sticker = db.sticker(&hash).unwrap().unwrap();
        assert_eq!(sticker.seen_in.unwrap().ts, 300);
        assert_eq!(sticker.unavailable_ts, 7);
        assert!(!sticker.media_ours);
        store(&db, "c", 400, &sticker_message(7, false));
        assert_eq!(sightings(&db, &hash), ["c", "b"]);
    }
}
