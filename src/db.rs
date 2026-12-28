//! The message store: chats, messages, reactions and names, in SQLite next to the session.
//!
//! WhatsApp keeps no history on its servers for linked devices beyond the first sync, so this
//! file is the client's memory. Each message keeps its decrypted protocol bytes, so media can be
//! downloaded later and better renderers apply to old messages too.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Result;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use whatsapp_rust::prelude::{MessageExt, ProtoMessage};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::convert::{Parsed, body_of, for_sender, link_of, parse};
use crate::i18n::Composed;

mod audio;
mod business;
mod calls;
mod channels;
mod chats;
mod copies;
mod gallery;
mod lists;
mod pins;
mod starred;
mod status;
mod stickers;
use crate::model::{
    Body, Chat, ChatKind, LinkPreview, Message, Reaction, ReceiptCounts, SeenGif, Shared, Status,
    bare_jid, is_masked_number,
};
pub use audio::Transcript;
pub use gallery::{Cursor, GalleryFilter, Order};
pub use pins::Pin;
pub use status::NewStatus;
pub use stickers::{Section, Sighting};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
CREATE TABLE IF NOT EXISTS chats (
    id TEXT PRIMARY KEY,
    name TEXT,
    kind INTEGER NOT NULL DEFAULT 0,
    last_ts INTEGER NOT NULL DEFAULT 0,
    unread INTEGER NOT NULL DEFAULT 0,
    pinned INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    muted_until INTEGER NOT NULL DEFAULT 0,
    preview TEXT NOT NULL DEFAULT '',
    preview_from_me INTEGER NOT NULL DEFAULT 0,
    preview_id TEXT
);
CREATE TABLE IF NOT EXISTS messages (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    sender TEXT NOT NULL,
    push_name TEXT,
    from_me INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    status INTEGER NOT NULL DEFAULT 0,
    deleted INTEGER NOT NULL DEFAULT 0,
    notice TEXT,
    raw BLOB,
    edit BLOB,
    PRIMARY KEY (chat, id)
);
CREATE INDEX IF NOT EXISTS messages_by_time ON messages (chat, ts);
CREATE TABLE IF NOT EXISTS reactions (
    chat TEXT NOT NULL,
    target TEXT NOT NULL,
    sender TEXT NOT NULL,
    emoji TEXT NOT NULL,
    PRIMARY KEY (chat, target, sender)
);
CREATE TABLE IF NOT EXISTS contacts (
    jid TEXT PRIMARY KEY,
    name TEXT,
    push_name TEXT
);
CREATE TABLE IF NOT EXISTS aliases (
    lid TEXT PRIMARY KEY,
    pn TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS communities (
    jid TEXT PRIMARY KEY,
    name TEXT
);
CREATE TABLE IF NOT EXISTS receipts (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    reader TEXT NOT NULL,
    status INTEGER NOT NULL,
    PRIMARY KEY (chat, id, reader)
) WITHOUT ROWID;
-- What each message can be found by, folded (crate::search::fold), kept apart from the messages
-- so a search reads only this compact table, newest first along its key.
CREATE TABLE IF NOT EXISTS search (
    chat TEXT NOT NULL,
    ts INTEGER NOT NULL,
    id TEXT NOT NULL,
    text TEXT NOT NULL,
    PRIMARY KEY (chat, ts, id)
) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS search_drop AFTER DELETE ON messages BEGIN
    DELETE FROM search WHERE chat = old.chat AND ts = old.ts AND id = old.id;
END;
CREATE TRIGGER IF NOT EXISTS search_move AFTER UPDATE OF chat ON messages BEGIN
    UPDATE OR REPLACE search SET chat = new.chat
    WHERE chat = old.chat AND ts = old.ts AND id = old.id;
END;
";

/// Columns added after the first release, and data written before a rule changed.
fn migrate(conn: &Connection) -> Result<()> {
    let has = |table: &str, column: &str| -> Result<bool> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
        Ok(names.flatten().any(|name| name == column))
    };
    // The stickers table came later: a store from before gets the stickers its messages hold.
    let new_stickers = !has("stickers", "hash")?;
    conn.execute_batch(stickers::SCHEMA)?;
    stickers::upgrade(conn)?;
    conn.execute_batch(status::SCHEMA)?;
    conn.execute_batch(lists::SCHEMA)?;
    conn.execute_batch(pins::SCHEMA)?;
    conn.execute_batch(audio::SCHEMA)?;
    conn.execute_batch(calls::SCHEMA)?;
    conn.execute_batch(business::SCHEMA)?;
    conn.execute_batch(channels::SCHEMA)?;
    conn.execute_batch(starred::SCHEMA)?;
    conn.execute_batch(copies::SCHEMA)?;
    if new_stickers {
        stickers::backfill(conn)?;
    }
    if !has("chats", "sync_jid")? {
        // The JID the phone's app state names a chat by (its number's or its LID), so changes
        // made here name it the same way.
        conn.execute_batch("ALTER TABLE chats ADD COLUMN sync_jid TEXT")?;
    }
    if !has("chats", "left_group")? {
        // Groups the account is no longer in: the chat list offers deleting them, not exiting.
        conn.execute_batch("ALTER TABLE chats ADD COLUMN left_group INTEGER NOT NULL DEFAULT 0")?;
    }
    if !has("chats", "locked")? {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN locked INTEGER NOT NULL DEFAULT 0")?;
    }
    if !has("communities", "muted_until")? {
        // A whole community's mute, over its groups' own: a group joined later is muted too.
        conn.execute_batch(
            "ALTER TABLE communities ADD COLUMN muted_until INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    if !has("chats", "community")? {
        conn.execute_batch("ALTER TABLE chats ADD COLUMN community TEXT")?;
    }
    if !has("communities", "announcements")? {
        // The community's announcements group: its picture stands in for the community's.
        conn.execute_batch("ALTER TABLE communities ADD COLUMN announcements TEXT")?;
    }
    if !has("communities", "picture_from")? {
        // The group whose picture the community's folder shows when it has none of its own,
        // picked by hand; NULL means the group with the most messages.
        conn.execute_batch("ALTER TABLE communities ADD COLUMN picture_from TEXT")?;
    }
    if !has("messages", "shared")? {
        // NULL until a profile panel sorts the message into media, docs or links.
        conn.execute_batch("ALTER TABLE messages ADD COLUMN shared INTEGER")?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS messages_shared ON messages (chat, shared, ts) WHERE shared > 0",
    )?;
    conn.execute_batch(gallery::SCHEMA)?;
    let has_table = |table: &str| -> Result<bool> {
        Ok(conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    };
    if !has_table("gifs")? {
        // Every GIF message by its file's SHA-256, for the GIF panel. New messages are added as
        // they are stored; `gif_scan` says how far back the older ones still need a look
        // ([`Db::index_gifs_chunk`]).
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE gifs (
                 chat TEXT NOT NULL,
                 id TEXT NOT NULL,
                 sha256 BLOB NOT NULL,
                 ts INTEGER NOT NULL,
                 PRIMARY KEY (chat, id)
             ) WITHOUT ROWID;
             CREATE INDEX gifs_by_file ON gifs (sha256, ts);
             CREATE TABLE gif_scan (below INTEGER NOT NULL);
             INSERT INTO gif_scan SELECT COALESCE(MAX(rowid), 0) + 1 FROM messages;
             COMMIT;",
        )?;
    }
    // Masked numbers are not names; drop the ones stored before they were recognised.
    let masked: Vec<String> = {
        let mut stmt = conn.prepare("SELECT id, name FROM chats WHERE name LIKE '+%'")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.flatten()
            .filter(|(_, name)| is_masked_number(name))
            .map(|(id, _)| id)
            .collect()
    };
    for id in masked {
        conn.execute("UPDATE chats SET name = NULL WHERE id = ?1", [id])?;
    }
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < 1 {
        texts_in_no_language(conn)?;
    }
    Ok(())
}

/// Notices earlier versions kept that name no one; [`Batch::drop_nameless_notices`] drops them.
const NAMELESS: [&str; 6] = [
    "Someone was added",
    "Someone was removed",
    "Someone left",
    "Someone is now an admin",
    "Someone is no longer an admin",
    "Messages are end-to-end encrypted",
];

/// Versions before the interface had languages kept group notices and chats' previews in
/// English. They are kept in no language now ([`Composed`]) and drawn in the one in use, so this
/// moves the old ones once: notices worded as before become their phrases
/// ([`crate::convert::legacy_notice`]), and every preview is made again from its message. Done
/// when `user_version` is 1.
fn texts_in_no_language(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let notices: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT rowid, notice FROM messages WHERE notice IS NOT NULL")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut moved = 0;
    for (rowid, notice) in notices {
        if NAMELESS.contains(&notice.as_str()) {
            continue;
        }
        if let Some(now) = crate::convert::legacy_notice(&notice) {
            tx.execute(
                "UPDATE messages SET notice = ?2 WHERE rowid = ?1",
                params![rowid, now],
            )?;
            moved += 1;
        }
    }
    let previews: Vec<(String, String)> = {
        let mut stmt =
            tx.prepare("SELECT id, preview_id FROM chats WHERE preview_id IS NOT NULL")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut remade = 0;
    for (chat, id) in previews {
        type Shown = (i64, String, Option<String>, Option<Vec<u8>>);
        let found: Option<Shown> = tx
            .query_row(
                "SELECT deleted, sender, notice, raw FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let preview = match found {
            Some((deleted, ..)) if deleted != 0 => Body::Deleted.stored_summary(),
            Some((_, _, Some(notice), _)) => notice,
            Some((_, sender, None, Some(raw))) => {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                match parse(&message) {
                    Parsed::Content { body, .. } => for_sender(body, &sender).stored_summary(),
                    _ => continue,
                }
            }
            _ => continue,
        };
        tx.execute(
            "UPDATE chats SET preview = ?2 WHERE id = ?1",
            params![chat, preview],
        )?;
        remade += 1;
    }
    tx.execute_batch("PRAGMA user_version = 1")?;
    tx.commit()?;
    if moved + remade > 0 {
        crate::paths::debug_log(&format!(
            "store: {moved} notices and {remade} previews now kept in no language"
        ));
    }
    Ok(())
}

/// One message as stored: the envelope plus the decrypted protocol message (or a notice).
pub struct Stored<'a> {
    pub chat: &'a str,
    pub id: &'a str,
    pub sender: &'a str,
    pub push_name: Option<&'a str>,
    pub from_me: bool,
    pub ts: i64,
    pub status: Status,
    pub raw: Option<&'a wa::Message>,
    pub notice: Option<&'a str>,
}

/// History sync's view of a chat.
#[derive(Default)]
pub struct ChatMeta {
    pub id: String,
    pub name: Option<String>,
    pub last_ts: i64,
    pub unread: u32,
    pub pinned: bool,
    pub archived: bool,
    pub muted_until: i64,
    /// Only locks: unlocking is told on its own.
    pub locked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Names {
    /// Saved contact names and group subjects.
    pub saved: HashMap<String, String>,
    /// Names people gave themselves.
    pub pushed: HashMap<String, String>,
    /// LID -> phone JID.
    pub aliases: HashMap<String, String>,
}

pub struct Db {
    conn: Mutex<Connection>,
    /// The file, for opening more connections to it; `None` in memory.
    path: Option<PathBuf>,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: Some(path.to_path_buf()),
        })
    }

    /// A store that lives only in memory (demo mode and tests).
    pub fn memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            path: None,
        })
    }

    /// Another connection to the same file, for work on threads of its own (searches, sorting
    /// media, filling in search text): the window's reads never wait behind it. `None` for a
    /// store in memory, which has only the one connection.
    pub fn another(&self) -> Result<Option<Db>> {
        self.path.as_deref().map(Db::open).transpose()
    }

    /// The connection itself, for tests that set up odd states.
    #[cfg(test)]
    pub fn lock_for_tests(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.lock()
    }

    /// Lets go of the connection's cached pages (the hidden window reads nothing); they are
    /// read again from the file when needed. Waits for nobody: a busy connection keeps them.
    pub fn release_memory(&self) {
        if let Ok(conn) = self.conn.try_lock() {
            let _ = conn.execute_batch("PRAGMA shrink_memory");
        }
    }

    /// Whether another thread holds the connection right now (the hang watchdog asks).
    // Only the Windows hang watchdog asks.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn busy(&self) -> bool {
        matches!(
            self.conn.try_lock(),
            Err(std::sync::TryLockError::WouldBlock)
        )
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Runs several writes as one transaction (a history sync chunk holds thousands of messages).
    pub fn batch<T>(&self, work: impl FnOnce(&Batch<'_>) -> Result<T>) -> Result<T> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let result = work(&Batch { conn: &tx })?;
        tx.commit()?;
        Ok(result)
    }

    pub fn chats(&self) -> Result<Vec<Chat>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT c.id, c.name, c.kind, c.last_ts, c.unread, c.pinned, c.archived, c.muted_until,
                    c.preview, c.preview_from_me, m.status, c.community, c.left_group,
                    c.locked, COALESCE(p.muted_until, 0)
             FROM chats c LEFT JOIN messages m ON m.chat = c.id AND m.id = c.preview_id
             LEFT JOIN communities p ON p.jid = c.community
             WHERE c.last_ts > 0
             ORDER BY c.last_ts DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Chat {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: ChatKind::from_code(row.get(2)?),
                last_ts: row.get(3)?,
                unread: row.get::<_, i64>(4)?.max(0) as u32,
                pinned: row.get::<_, i64>(5)? != 0,
                archived: row.get::<_, i64>(6)? != 0,
                muted_until: longest_mute(row.get(7)?, row.get(14)?),
                preview: row.get(8)?,
                preview_from_me: row.get::<_, i64>(9)? != 0,
                preview_status: Status::from_code(row.get::<_, Option<i64>>(10)?.unwrap_or(0)),
                community: row.get(11)?,
                left: row.get::<_, i64>(12)? != 0,
                locked: row.get::<_, i64>(13)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn chat(&self, id: &str) -> Result<Option<Chat>> {
        Ok(self.chats()?.into_iter().find(|c| c.id == id))
    }

    /// Up to `limit` messages of a chat older than `before` (Unix seconds), oldest first.
    pub fn messages(&self, chat: &str, before: Option<i64>, limit: usize) -> Result<Vec<Message>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, sender, push_name, from_me, ts, status, deleted, notice, raw, edit
             FROM messages WHERE chat = ?1 AND ts < ?2 ORDER BY ts DESC, rowid DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![chat, before.unwrap_or(i64::MAX), limit as i64],
            Row::read,
        )?;
        let mut messages: Vec<Message> = rows
            .filter_map(|row| row.ok())
            .filter_map(|row| row.into_message(chat))
            .collect();
        messages.reverse();
        add_reactions(&conn, chat, &mut messages)?;
        fill_quotes(&conn, chat, &mut messages)?;
        Ok(messages)
    }

    /// Up to `limit` messages of a chat from `from` (Unix seconds, inclusive) on, oldest first.
    pub fn messages_from(&self, chat: &str, from: i64, limit: usize) -> Result<Vec<Message>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, sender, push_name, from_me, ts, status, deleted, notice, raw, edit
             FROM messages WHERE chat = ?1 AND ts >= ?2 ORDER BY ts, rowid LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![chat, from, limit as i64], Row::read)?;
        let mut messages: Vec<Message> = rows
            .filter_map(|row| row.ok())
            .filter_map(|row| row.into_message(chat))
            .collect();
        add_reactions(&conn, chat, &mut messages)?;
        fill_quotes(&conn, chat, &mut messages)?;
        Ok(messages)
    }

    /// The messages around one of them, to jump to it: up to `half` older ones, then it and up
    /// to `half` newer ones, oldest first; and whether older and newer ones are left out.
    /// `None` when the message is not stored.
    pub fn messages_around(
        &self,
        chat: &str,
        id: &str,
        half: usize,
    ) -> Result<Option<(Vec<Message>, bool, bool)>> {
        let ts: Option<i64> = self
            .lock()
            .query_row(
                "SELECT ts FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(ts) = ts else { return Ok(None) };
        let mut around = self.messages(chat, Some(ts), half)?;
        let has_older = around.len() == half;
        let mut newer = self.messages_from(chat, ts, half + 1)?;
        let has_newer = newer.len() > half;
        newer.truncate(half);
        if !newer.iter().any(|m| m.id == id)
            && let Some(target) = self.message(chat, id)?
        {
            newer.insert(0, target);
        }
        around.extend(newer);
        Ok(Some((around, has_older, has_newer)))
    }

    pub fn message(&self, chat: &str, id: &str) -> Result<Option<Message>> {
        let ts: Option<i64> = self
            .lock()
            .query_row(
                "SELECT ts FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(ts) = ts else { return Ok(None) };
        // The page ending right after it holds it and its reactions; pick it out.
        Ok(self
            .messages(chat, Some(ts + 1), 50)?
            .into_iter()
            .rev()
            .find(|m| m.id == id))
    }

    /// Who sent a stored message, and whether we did: what asking the phone for its media again
    /// needs.
    pub fn envelope(&self, chat: &str, id: &str) -> Result<Option<(String, bool)>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT sender, from_me FROM messages WHERE chat = ?1 AND id = ?2
                 UNION ALL SELECT sender, from_me FROM copies WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .optional()?)
    }

    /// The decrypted protocol message (or a better copy's, by its own id), for media downloads.
    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<wa::Message>> {
        let raw: Option<Vec<u8>> = self
            .lock()
            .query_row(
                "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2
                 UNION ALL SELECT raw FROM copies WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(raw.and_then(|bytes| wa::Message::decode_from_slice(&bytes).ok()))
    }

    pub fn names(&self) -> Result<Names> {
        let conn = self.lock();
        let mut names = Names::default();
        let mut stmt = conn.prepare("SELECT jid, name, push_name FROM contacts")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        for (jid, name, pushed) in rows.flatten() {
            if let Some(name) = name.filter(|n| !n.is_empty()) {
                names.saved.insert(jid.clone(), name);
            }
            if let Some(pushed) = pushed.filter(|n| !n.is_empty()) {
                names.pushed.insert(jid, pushed);
            }
        }
        let mut stmt = conn.prepare("SELECT lid, pn FROM aliases")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        names.aliases.extend(rows.flatten());
        // A name filed under one of a person's two ids counts for the other one too.
        for (lid, pn) in &names.aliases {
            for map in [&mut names.saved, &mut names.pushed] {
                match (map.get(lid).cloned(), map.get(pn).cloned()) {
                    (Some(name), None) => {
                        map.insert(pn.clone(), name);
                    }
                    (None, Some(name)) => {
                        map.insert(lid.clone(), name);
                    }
                    _ => {}
                }
            }
        }
        Ok(names)
    }

    /// Our own number as stored with the messages we sent, known before the connection is back.
    pub fn my_jid(&self) -> Option<String> {
        self.lock()
            .query_row(
                "SELECT sender FROM messages WHERE from_me = 1 AND sender <> '' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn alias(&self, lid: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT pn FROM aliases WHERE lid = ?1", [lid], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// Community names by the community's JID.
    pub fn communities(&self) -> Result<HashMap<String, String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT jid, name FROM communities WHERE name IS NOT NULL")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.flatten().collect())
    }

    /// Each community's groups in the order its folder looks for a picture when the community
    /// has none: the one picked by hand first, then by how many messages they hold.
    pub fn community_picture_groups(&self) -> Result<HashMap<String, Vec<String>>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT c.community, c.id FROM chats c
             LEFT JOIN communities p ON p.jid = c.community
             WHERE c.community IS NOT NULL
             ORDER BY c.community,
                      c.id IS p.picture_from DESC,
                      (SELECT COUNT(*) FROM messages m WHERE m.chat = c.id) DESC,
                      c.id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for (community, group) in rows.flatten() {
            out.entry(community).or_default().push(group);
        }
        Ok(out)
    }

    /// The group picked by hand for a community's folder picture, if any.
    pub fn community_picture_from(&self, community: &str) -> Result<Option<String>> {
        let conn = self.lock();
        let picked = conn
            .query_row(
                "SELECT picture_from FROM communities WHERE jid = ?1",
                params![community],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(picked.flatten())
    }

    /// Whether `jid` is a community: the parent of other groups, whose picture is asked for
    /// another way than a group's.
    pub fn is_community(&self, jid: &str) -> Result<bool> {
        let conn = self.lock();
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM communities WHERE jid = ?1)
                 OR EXISTS(SELECT 1 FROM chats WHERE community = ?1)",
            params![jid],
            |row| row.get(0),
        )?)
    }

    /// Each community's announcements group, by the community's JID.
    pub fn announcement_groups(&self) -> Result<HashMap<String, String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT jid, announcements FROM communities WHERE announcements IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.flatten().collect())
    }

    /// Every community known, by JID.
    pub fn community_jids(&self) -> Result<Vec<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT jid FROM communities
             UNION SELECT community FROM chats WHERE community IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.flatten().collect())
    }

    /// Sorts a chat's messages that were stored before the `shared` column into media, docs and
    /// links, all of them. Returns how many it sorted. The panel sorts chunk by chunk instead.
    #[cfg(test)]
    pub fn classify_shared(&self, chat: &str) -> Result<usize> {
        let mut before = i64::MAX;
        let mut total = 0;
        loop {
            let (sorted, next) = self.classify_shared_chunk(chat, before)?;
            if sorted == 0 {
                return Ok(total);
            }
            total += sorted;
            before = next;
        }
    }

    /// Sorts one chunk of a chat's unsorted messages, newest first, from `before` (Unix seconds,
    /// inclusive) back. Returns how many it sorted (0 once none are left) and where to go on.
    /// Big groups hold hundreds of thousands of messages: the walk follows the time index, so
    /// each chunk starts where the last one ended instead of passing over sorted rows again.
    pub fn classify_shared_chunk(&self, chat: &str, before: i64) -> Result<(usize, i64)> {
        const CHUNK: i64 = 2000;
        let rows: Vec<(i64, i64, i64, Option<Vec<u8>>)> = {
            let conn = self.lock();
            let mut stmt = conn.prepare_cached(
                "SELECT rowid, ts, deleted, raw FROM messages
                 WHERE chat = ?1 AND ts <= ?2 AND shared IS NULL
                 ORDER BY ts DESC LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![chat, before, CHUNK], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.flatten().collect()
        };
        let Some(next) = rows.last().map(|(_, ts, _, _)| *ts) else {
            return Ok((0, before));
        };
        let kinds: Vec<(i64, i64)> = rows
            .iter()
            .map(|(rowid, _, deleted, raw)| {
                let kind = match raw.as_deref().filter(|_| *deleted == 0) {
                    Some(raw) => wa::Message::decode_from_slice(raw)
                        .ok()
                        .map_or(Shared::Nothing, |message| shared_of(&message)),
                    None => Shared::Nothing,
                };
                (*rowid, kind.code())
            })
            .collect();
        self.batch(|b| {
            let mut stmt = b
                .conn
                .prepare_cached("UPDATE messages SET shared = ?2 WHERE rowid = ?1")?;
            for (rowid, kind) in &kinds {
                stmt.execute(params![rowid, kind])?;
            }
            Ok(())
        })?;
        Ok((kinds.len(), next))
    }

    /// A chat's newest `limit` media, docs or links, newest first.
    pub fn shared(&self, chat: &str, kind: Shared, limit: usize) -> Result<Vec<Message>> {
        self.shared_page(chat, kind, &SharedFilter::default(), None, limit)
    }

    /// One page of a chat's media, docs or links that pass `filter`, newest first: up to
    /// `limit` older than `after` (the last one shown: its time and id), or the newest ones.
    pub fn shared_page(
        &self,
        chat: &str,
        kind: Shared,
        filter: &SharedFilter,
        after: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let view_once = |m: &Message| matches!(m.body, Body::ViewOnce { .. });
        // An older version sorted view-once photos into the media: such a row leaves the lists
        // the first time a page meets it, and the page is read again so it stays full.
        let mut tries = 0;
        loop {
            let page = self.read_shared_page(chat, kind, filter, after, limit)?;
            let stale: Vec<&str> = page
                .iter()
                .filter(|m| view_once(m))
                .map(|m| m.id.as_str())
                .collect();
            if stale.is_empty() || tries == 2 {
                return Ok(page.into_iter().filter(|m| !view_once(m)).collect());
            }
            self.batch(|b| {
                let mut stmt = b.conn.prepare_cached(
                    "UPDATE messages SET shared = ?3 WHERE chat = ?1 AND id = ?2",
                )?;
                for id in &stale {
                    stmt.execute(params![chat, id, Shared::Nothing.code()])?;
                }
                Ok(())
            })?;
            tries += 1;
        }
    }

    fn read_shared_page(
        &self,
        chat: &str,
        kind: Shared,
        filter: &SharedFilter,
        after: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT m.id, m.sender, m.push_name, m.from_me, m.ts, m.status, m.deleted, m.notice,
                    m.raw, m.edit
             FROM messages m",
        );
        if !filter.text.is_empty() {
            sql.push_str(" LEFT JOIN search s ON s.chat = m.chat AND s.ts = m.ts AND s.id = m.id");
        }
        sql.push_str(" WHERE m.chat = ? AND m.shared = ? AND m.deleted = 0");
        let mut values: Vec<Value> = vec![chat.to_owned().into(), kind.code().into()];
        if let Some((ts, id)) = after {
            let rowid: Option<i64> = conn
                .query_row(
                    "SELECT rowid FROM messages WHERE chat = ?1 AND id = ?2",
                    params![chat, id],
                    |r| r.get(0),
                )
                .optional()?;
            match rowid {
                Some(rowid) => {
                    sql.push_str(" AND (m.ts < ? OR (m.ts = ? AND m.rowid < ?))");
                    values.extend([ts.into(), ts.into(), rowid.into()]);
                }
                None => {
                    sql.push_str(" AND m.ts < ?");
                    values.push(ts.into());
                }
            }
        }
        if !filter.text.is_empty() {
            let mut any = vec!["instr(s.text, ?) > 0".to_owned()];
            values.push(filter.text.clone().into());
            if !filter.senders.is_empty() {
                let marks = vec!["?"; filter.senders.len()].join(", ");
                any.push(format!("m.sender IN ({marks})"));
                values.extend(filter.senders.iter().map(|s| Value::from(s.clone())));
            }
            if filter.mine {
                any.push("m.from_me = 1".to_owned());
            }
            sql.push_str(&format!(" AND ({})", any.join(" OR ")));
        }
        sql.push_str(" ORDER BY m.ts DESC, m.rowid DESC LIMIT ?");
        values.push((limit as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), Row::read)?;
        Ok(rows
            .filter_map(|row| row.ok())
            .filter_map(|row| row.into_message(chat))
            .collect())
    }

    /// Who sent a chat's media, docs or links (each sender once, with whether it is us), for
    /// finding them by name.
    pub fn shared_senders(&self, chat: &str, kind: Shared) -> Result<Vec<(String, bool)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT sender, from_me FROM messages
             WHERE chat = ?1 AND shared = ?2 AND deleted = 0",
        )?;
        let rows = stmt.query_map(params![chat, kind.code()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? != 0))
        })?;
        Ok(rows.flatten().collect())
    }

    /// A chat's messages that hold `query` (folded, see [`crate::search::query`]) in their
    /// text, caption, file, contact or place name, poll question or link title: up to `limit`,
    /// newest first, older than `after` (the last one shown: its time and id) when given.
    /// Messages stored before search existed are only found once [`Db::index_search`] ran.
    pub fn search(
        &self,
        chat: &str,
        query: &str,
        after: Option<(i64, &str)>,
        limit: usize,
    ) -> Result<Vec<Message>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock();
        let (ts, id) = after.unwrap_or((i64::MAX, ""));
        let ids: Vec<String> = {
            let mut stmt = conn.prepare_cached(
                "SELECT id FROM search
                 WHERE chat = ?1 AND (ts < ?2 OR (ts = ?2 AND id < ?3)) AND instr(text, ?4) > 0
                 ORDER BY ts DESC, id DESC LIMIT ?5",
            )?;
            stmt.query_map(params![chat, ts, id, query, limit as i64], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let mut stmt = conn.prepare_cached(
            "SELECT id, sender, push_name, from_me, ts, status, deleted, notice, raw, edit
             FROM messages WHERE chat = ?1 AND id = ?2",
        )?;
        let mut found = Vec::with_capacity(ids.len());
        for id in &ids {
            let row = stmt.query_row(params![chat, id], Row::read).optional()?;
            // View-once messages are never found: an older version kept their caption's text.
            if let Some(message) = row.and_then(|row| row.into_message(chat))
                && !matches!(
                    message.body,
                    Body::Deleted | Body::Notice(_) | Body::ViewOnce { .. }
                )
            {
                found.push(message);
            }
        }
        Ok(found)
    }

    /// Fills in the search text of messages stored without it (by a version before search,
    /// or one that did not keep it), of one chat or of all. Works in chunks, decoding outside
    /// the lock; returns how many it filled in.
    pub fn index_search(&self, chat: Option<&str>) -> Result<usize> {
        const CHUNK: i64 = 1000;
        let mut total = 0;
        // All chats walk the table in rowid order; one chat walks its time index. Either way
        // the walk only goes forward.
        let mut cursor = (i64::MIN, i64::MIN);
        loop {
            type Unsearched = (
                i64,
                String,
                String,
                i64,
                i64,
                Option<Vec<u8>>,
                Option<Vec<u8>>,
            );
            let rows: Vec<Unsearched> = {
                let conn = self.lock();
                let read = |row: &rusqlite::Row<'_>| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                };
                let missing = "NOT EXISTS (SELECT 1 FROM search s
                                WHERE s.chat = m.chat AND s.ts = m.ts AND s.id = m.id)";
                match chat {
                    Some(chat) => {
                        let mut stmt = conn.prepare_cached(&format!(
                            "SELECT m.rowid, m.chat, m.id, m.ts, m.deleted, m.raw, m.edit
                             FROM messages m
                             WHERE m.chat = ?1 AND (m.ts > ?2 OR (m.ts = ?2 AND m.rowid > ?3))
                                AND {missing}
                             ORDER BY m.ts, m.rowid LIMIT ?4"
                        ))?;
                        stmt.query_map(params![chat, cursor.0, cursor.1, CHUNK], read)?
                            .collect::<rusqlite::Result<_>>()?
                    }
                    None => {
                        let mut stmt = conn.prepare_cached(&format!(
                            "SELECT m.rowid, m.chat, m.id, m.ts, m.deleted, m.raw, m.edit
                             FROM messages m WHERE m.rowid > ?1 AND {missing}
                             ORDER BY m.rowid LIMIT ?2"
                        ))?;
                        stmt.query_map(params![cursor.1, CHUNK], read)?
                            .collect::<rusqlite::Result<_>>()?
                    }
                }
            };
            let Some(last) = rows.last() else {
                return Ok(total);
            };
            cursor = (last.3, last.0);
            let texts: Vec<(String, i64, String, String)> = rows
                .into_iter()
                .map(|(_, chat, id, ts, deleted, raw, edit)| {
                    let text = if deleted != 0 {
                        String::new()
                    } else {
                        search_text(raw.as_deref(), edit.as_deref())
                    };
                    (chat, ts, id, text)
                })
                .collect();
            self.batch(|b| {
                // A message changed (edited, deleted) meanwhile keeps the text that change wrote.
                let mut stmt = b.conn.prepare_cached(
                    "INSERT OR IGNORE INTO search (chat, ts, id, text)
                     SELECT ?1, ?2, ?3, ?4
                     WHERE EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?3)",
                )?;
                for (chat, ts, id, text) in &texts {
                    stmt.execute(params![chat, ts, id, text])?;
                }
                Ok(())
            })?;
            total += texts.len();
        }
    }

    /// Whether every stored message has its search text: a quick count, so the walk of
    /// [`Db::index_search`] only runs when something is missing. Drops search rows whose
    /// message is gone, if any.
    pub fn search_is_complete(&self) -> Result<bool> {
        let conn = self.lock();
        let (messages, searchable): (i64, i64) = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM messages), (SELECT COUNT(*) FROM search)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if searchable > messages {
            conn.execute(
                "DELETE FROM search WHERE NOT EXISTS
                    (SELECT 1 FROM messages m WHERE m.chat = search.chat AND m.id = search.id)",
                [],
            )?;
            return Ok(false);
        }
        Ok(searchable == messages)
    }

    /// How many media, docs and links a chat holds (after [`Db::classify_shared`]).
    pub fn shared_count(&self, chat: &str) -> Result<usize> {
        Ok(self.lock().query_row(
            "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND shared > 0 AND deleted = 0",
            [chat],
            |row| row.get::<_, i64>(0),
        )? as usize)
    }

    /// GIFs seen in any chat, each file once (by its SHA-256) as its newest message, newest
    /// first.
    pub fn gifs(&self, limit: usize) -> Result<Vec<SeenGif>> {
        let conn = self.lock();
        // With one max(), SQLite takes the other columns from the row that holds it.
        let mut stmt = conn.prepare(
            "SELECT g.chat, g.id, MAX(g.ts) AS newest, m.raw FROM gifs g
             JOIN messages m ON m.chat = g.chat AND m.id = g.id
             WHERE m.deleted = 0 AND g.chat NOT IN (SELECT id FROM chats WHERE locked = 1)
             GROUP BY g.sha256 ORDER BY newest DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })?;
        Ok(rows
            .flatten()
            .map(|(chat, id, ts, raw)| {
                let video = raw
                    .and_then(|raw| wa::Message::decode_from_slice(&raw).ok())
                    .and_then(|m| m.get_base_message().video_message.as_option().cloned());
                SeenGif {
                    chat,
                    id,
                    ts,
                    thumb: video
                        .as_ref()
                        .and_then(|v| v.jpeg_thumbnail.clone())
                        .filter(|t| !t.is_empty())
                        .map(Into::into),
                    width: video.as_ref().and_then(|v| v.width).unwrap_or(0),
                    height: video.as_ref().and_then(|v| v.height).unwrap_or(0),
                }
            })
            .collect())
    }

    /// Every message that carried the same GIF file as this one (itself included), newest first.
    pub fn gif_copies(&self, chat: &str, id: &str) -> Result<Vec<(String, String)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT other.chat, other.id FROM gifs this
             JOIN gifs other ON other.sha256 = this.sha256
             JOIN messages m ON m.chat = other.chat AND m.id = other.id
             WHERE this.chat = ?1 AND this.id = ?2 AND m.deleted = 0
             ORDER BY other.ts DESC",
        )?;
        let rows = stmt.query_map(params![chat, id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The messages since `since` (Unix seconds) that are not deleted and keep their protocol
    /// message, newest first, as row ids: what the background pass for photos and stickers looks
    /// through (`crate::session::autodownload`).
    pub fn rows_since(&self, since: i64) -> Result<Vec<i64>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT rowid FROM messages WHERE ts >= ?1 AND deleted = 0 AND raw IS NOT NULL
             ORDER BY ts DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([since], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The chat, id, time and protocol message of each of these rows that is still there, in
    /// the order given. A photo with a better copy gives the copy's id and content: that is the
    /// one shown.
    pub fn rows_raw(&self, rows: &[i64]) -> Result<Vec<RawRow>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT m.chat, COALESCE(c.id, m.id), m.ts, COALESCE(c.raw, m.raw)
             FROM messages m
             LEFT JOIN copies c ON c.chat = m.chat AND c.parent = m.id AND c.better = 1 AND {}
             WHERE m.rowid = ?1 AND m.deleted = 0 AND m.raw IS NOT NULL",
            copies::same_author("m", "c")
        ))?;
        let mut found = Vec::with_capacity(rows.len());
        for rowid in rows {
            let row = stmt
                .query_row([rowid], |r| {
                    Ok(RawRow {
                        chat: r.get(0)?,
                        id: r.get(1)?,
                        ts: r.get(2)?,
                        raw: r.get(3)?,
                    })
                })
                .optional()?;
            found.extend(row);
        }
        Ok(found)
    }

    /// Looks for GIFs among messages stored before the GIF list existed, `chunk` rows at a time
    /// from the newest back. Returns how many it found, or `None` once all were looked at.
    pub fn index_gifs_chunk(&self, chunk: i64) -> Result<Option<usize>> {
        self.batch(|b| {
            let below: Option<i64> = b
                .conn
                .query_row("SELECT below FROM gif_scan", [], |r| r.get(0))
                .optional()?;
            let Some(below) = below.filter(|below| *below > 1) else {
                b.conn.execute("DELETE FROM gif_scan", [])?;
                return Ok(None);
            };
            let from = (below - chunk).max(1);
            // A GIF's `gifPlayback = true` is encoded as the bytes 0x40 0x01: only rows that
            // hold them are decoded.
            let rows: Vec<(String, String, i64, Vec<u8>)> = {
                let mut stmt = b.conn.prepare_cached(
                    "SELECT chat, id, ts, raw FROM messages
                     WHERE rowid >= ?1 AND rowid < ?2 AND deleted = 0 AND raw IS NOT NULL
                       AND instr(raw, X'4001') > 0",
                )?;
                let rows = stmt.query_map(params![from, below], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?;
                rows.flatten().collect()
            };
            let mut found = 0;
            for (chat, id, ts, raw) in rows {
                let Some(sha) = wa::Message::decode_from_slice(&raw)
                    .ok()
                    .and_then(|m| gif_file(&m))
                else {
                    continue;
                };
                found += b.conn.execute(
                    "INSERT OR IGNORE INTO gifs (chat, id, sha256, ts) VALUES (?1, ?2, ?3, ?4)",
                    params![chat, id, sha, ts],
                )?;
            }
            b.conn.execute("UPDATE gif_scan SET below = ?1", [from])?;
            Ok(Some(found))
        })
    }

    /// Forgets everything: used when the phone unlinks this device.
    pub fn wipe(&self) -> Result<()> {
        self.lock().execute_batch(
            "DELETE FROM search; DELETE FROM chats; DELETE FROM messages; DELETE FROM reactions; DELETE FROM contacts; DELETE FROM aliases; DELETE FROM receipts; DELETE FROM communities; DELETE FROM stickers; DELETE FROM gifs; DELETE FROM gif_scan; DELETE FROM statuses;",
        )?;
        self.lock().execute_batch(&format!(
            "{}{}{}{}{}{}{}{}",
            lists::WIPE,
            pins::WIPE,
            calls::WIPE,
            business::WIPE,
            channels::WIPE,
            starred::WIPE,
            copies::WIPE,
            status::WIPE
        ))?;
        Ok(())
    }

    pub fn write<T>(&self, work: impl FnOnce(&Batch<'_>) -> Result<T>) -> Result<T> {
        self.batch(work)
    }
}

struct Row {
    id: String,
    sender: String,
    push_name: Option<String>,
    from_me: bool,
    ts: i64,
    status: Status,
    deleted: bool,
    notice: Option<String>,
    raw: Option<Vec<u8>>,
    edit: Option<Vec<u8>>,
}

impl Row {
    /// Reads the columns `id, sender, push_name, from_me, ts, status, deleted, notice, raw,
    /// edit`, in that order.
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Row {
            id: row.get(0)?,
            sender: row.get(1)?,
            push_name: row.get(2)?,
            from_me: row.get::<_, i64>(3)? != 0,
            ts: row.get(4)?,
            status: Status::from_code(row.get(5)?),
            deleted: row.get::<_, i64>(6)? != 0,
            notice: row.get(7)?,
            raw: row.get(8)?,
            edit: row.get(9)?,
        })
    }

    fn into_message(self, chat: &str) -> Option<Message> {
        let mut quote = None;
        let mut mentions = Vec::new();
        let mut link = None;
        let mut forwarded = false;
        let mut forwarded_many = false;
        let body = if self.deleted {
            Body::Deleted
        } else if let Some(notice) = self.notice {
            Body::Notice(notice)
        } else {
            let raw = wa::Message::decode_from_slice(self.raw.as_deref()?).ok()?;
            link = link_of(&raw);
            forwarded = raw.is_forwarded();
            forwarded_many = forwarded
                && raw
                    .context_info()
                    .and_then(|context| context.forwarding_score)
                    .is_some_and(|score| score >= crate::model::FORWARDED_MANY);
            match parse(&raw) {
                Parsed::Content {
                    body,
                    quote: q,
                    mentions: m,
                } => {
                    quote = q;
                    mentions = m;
                    for_sender(body, &self.sender)
                }
                _ => return None,
            }
        };
        let edited = self.edit.is_some() && !self.deleted;
        let body = match self
            .edit
            .as_deref()
            .and_then(|e| wa::Message::decode_from_slice(e).ok())
        {
            Some(edit) if !self.deleted => {
                // An edit carries the whole new text, with its own preview if it has one.
                link = link_of(&edit);
                if let Some(context) = edit.context_info() {
                    mentions.clone_from(&context.mentioned_jid);
                }
                apply_edit(body, body_of(&edit))
            }
            _ => body,
        };
        Some(Message {
            chat: chat.to_owned(),
            id: self.id,
            sender: self.sender,
            push_name: self.push_name,
            from_me: self.from_me,
            ts: self.ts,
            body,
            status: self.status,
            quote,
            reactions: Vec::new(),
            edited,
            forwarded,
            forwarded_many,
            mentions,
            link: link.map(std::sync::Arc::new),
        })
    }
}

/// The longer of two mutes, as `Chat::muted_until` counts them (-1: always).
fn longest_mute(a: i64, b: i64) -> i64 {
    if a == -1 || b == -1 { -1 } else { a.max(b) }
}

/// Fills in what a quote shows when the message did not carry it (a comment names only the
/// message it is on): the quoted message's summary, from the store. Only from this chat: whoever
/// wrote the message says which one it quotes, and another chat's words (a locked one's, even)
/// have no place here.
fn fill_quotes(conn: &Connection, chat: &str, messages: &mut [Message]) -> Result<()> {
    let mut stmt = conn
        .prepare_cached("SELECT sender, notice, raw FROM messages WHERE chat = ?1 AND id = ?2")?;
    for message in messages.iter_mut() {
        let Some(quote) = message.quote.as_mut().filter(|q| q.summary.is_empty()) else {
            continue;
        };
        let here = quote.chat.as_deref().is_none_or(|from| from == chat);
        let found: Option<(String, Option<String>, Option<Vec<u8>>)> = if here {
            stmt.query_row(params![chat, quote.id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?
        } else {
            None
        };
        let summary = found.and_then(|(sender, notice, raw)| {
            if quote.sender.is_none() {
                quote.sender = Some(sender.clone());
            }
            match (notice, raw) {
                (Some(notice), _) => Some(notice),
                (None, Some(raw)) => match parse(&wa::Message::decode_from_slice(&raw).ok()?) {
                    Parsed::Content { body, .. } => {
                        Some(for_sender(body, &sender).stored_summary())
                    }
                    _ => None,
                },
                _ => None,
            }
        });
        quote.summary =
            summary.unwrap_or_else(|| Composed::text("💬 ").and(say!("Comment")).encode());
    }
    Ok(())
}

/// Attaches their reactions to `messages` (one chat's, oldest first).
fn add_reactions(conn: &Connection, chat: &str, messages: &mut [Message]) -> Result<()> {
    let (Some(oldest), Some(newest)) = (messages.first(), messages.last()) else {
        return Ok(());
    };
    let (oldest, newest) = (oldest.ts, newest.ts);
    let mut stmt = conn.prepare_cached(
        "SELECT r.target, r.sender, r.emoji FROM reactions r
         JOIN messages m ON m.chat = r.chat AND m.id = r.target
         WHERE r.chat = ?1 AND m.ts >= ?2 AND m.ts <= ?3",
    )?;
    let mut by_target: HashMap<String, Vec<Reaction>> = HashMap::new();
    let rows = stmt.query_map(params![chat, oldest, newest], |row| {
        Ok((
            row.get::<_, String>(0)?,
            Reaction {
                sender: row.get(1)?,
                emoji: row.get(2)?,
            },
        ))
    })?;
    for (target, reaction) in rows.flatten() {
        by_target.entry(target).or_default().push(reaction);
    }
    for message in messages {
        if let Some(reactions) = by_target.remove(&message.id) {
            message.reactions = reactions;
        }
    }
    Ok(())
}

/// What narrows a list of media, docs or links: folded text found in what the messages say,
/// and (for media) the senders whose name matches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SharedFilter {
    /// Folded (see [`crate::search::query`]); empty lists everything.
    pub text: String,
    /// Senders, as stored, whose name holds the text.
    pub senders: Vec<String>,
    /// Our own messages match too (the text is in "You" or our name).
    pub mine: bool,
}

/// The folded text a stored message is searched by (see [`crate::search::index_text`]), with
/// its edit applied: an edit carries the whole new text.
fn search_text(raw: Option<&[u8]>, edit: Option<&[u8]>) -> String {
    let Some(raw) = raw.and_then(|raw| wa::Message::decode_from_slice(raw).ok()) else {
        return String::new();
    };
    let Parsed::Content { body, .. } = parse(&raw) else {
        return String::new();
    };
    match edit.and_then(|edit| wa::Message::decode_from_slice(edit).ok()) {
        Some(edit) => {
            crate::search::index_text(&apply_edit(body, body_of(&edit)), link_of(&edit).as_ref())
        }
        None => crate::search::index_text(&body, link_of(&raw).as_ref()),
    }
}

/// An edit carries the new text; media keeps its file and takes it as caption. A caption's edit
/// may carry the photo or video again (as this app sends them): only its caption is new.
fn apply_edit(original: Body, edit: Body) -> Body {
    let caption = match edit {
        Body::Text(text) => Some(text),
        Body::Image { caption, .. } if matches!(original, Body::Image { .. }) => caption,
        Body::Video { caption, .. } if matches!(original, Body::Video { .. }) => caption,
        Body::Document { caption, .. } if matches!(original, Body::Document { .. }) => caption,
        edit => return edit,
    };
    match original {
        Body::Image {
            thumb,
            width,
            height,
            ..
        } => Body::Image {
            caption,
            thumb,
            width,
            height,
        },
        Body::Video {
            thumb,
            seconds,
            gif,
            ..
        } => Body::Video {
            caption,
            thumb,
            seconds,
            gif,
        },
        Body::Document {
            name,
            size,
            thumb,
            pages,
            ..
        } => Body::Document {
            name,
            size,
            caption,
            thumb,
            pages,
        },
        _ => Body::Text(caption.unwrap_or_default()),
    }
}

/// The chat list's line for a stored message, its edit applied.
fn stored_preview(raw: Option<&[u8]>, edit: Option<&[u8]>, sender: &str) -> Option<String> {
    let raw = wa::Message::decode_from_slice(raw?).ok()?;
    let Parsed::Content { body, .. } = parse(&raw) else {
        return None;
    };
    let body = for_sender(body, sender);
    let body = match edit.and_then(|edit| wa::Message::decode_from_slice(edit).ok()) {
        Some(edit) => apply_edit(body, body_of(&edit)),
        None => body,
    };
    Some(body.stored_summary())
}

/// The file's SHA-256 when a message is a GIF (a video sent to play as one).
pub fn gif_file(message: &wa::Message) -> Option<Vec<u8>> {
    if message.is_view_once() {
        return None;
    }
    message
        .get_base_message()
        .video_message
        .as_option()
        .filter(|video| video.gif_playback == Some(true))
        .and_then(|video| video.file_sha256.clone())
        .filter(|sha| !sha.is_empty())
}

/// Where a stored protocol message belongs in "Media, links and docs".
fn shared_of(message: &wa::Message) -> Shared {
    match parse(message) {
        Parsed::Content { body, .. } => Shared::of(&body),
        _ => Shared::Nothing,
    }
}

/// A stored message as its protocol bytes, with where and when it was sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawRow {
    pub chat: String,
    pub id: String,
    pub ts: i64,
    pub raw: Vec<u8>,
}

/// Writes inside one transaction.
pub struct Batch<'a> {
    conn: &'a Connection,
}

impl Batch<'_> {
    /// Stores a message; returns false when it was already there.
    pub fn insert_message(&self, m: &Stored<'_>) -> Result<bool> {
        // The id of someone else's copy is taken, as a message's own is: files go by it.
        if self.takes_a_copys_id(m)? {
            return Ok(false);
        }
        // A view-once message keeps only what it was, never a way to its media, whoever
        // stores it (a sync, a live message, our own send).
        let safe = m.raw.and_then(crate::view_once::sanitized);
        let message = safe.as_ref().or(m.raw);
        let raw = message.map(|raw| raw.encode_to_vec());
        let body = match message.map(parse) {
            Some(Parsed::Content { body, .. }) if m.notice.is_none() => Some(body),
            _ => None,
        };
        let shared = body.as_ref().map_or(Shared::Nothing, Shared::of);
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO messages (chat, id, sender, push_name, from_me, ts, status, notice, raw, shared)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![m.chat, m.id, m.sender, m.push_name, m.from_me as i64, m.ts, m.status.code(), m.notice, raw, shared.code()],
        )? > 0;
        if inserted && let Some(sha) = message.and_then(gif_file) {
            self.conn.execute(
                "INSERT OR IGNORE INTO gifs (chat, id, sha256, ts) VALUES (?1, ?2, ?3, ?4)",
                params![m.chat, m.id, sha, m.ts],
            )?;
        }
        if inserted {
            if let Some(raw) = message {
                let seen = crate::stickers::Seen {
                    chat: m.chat.to_owned(),
                    id: m.id.to_owned(),
                    ts: m.ts,
                    from_me: m.from_me,
                };
                self.note_sticker(raw, seen)?;
            }
            let link: Option<LinkPreview> = message.and_then(link_of);
            let text = body.as_ref().map_or_else(String::new, |body| {
                crate::search::index_text(body, link.as_ref())
            });
            self.conn.execute(
                "INSERT OR REPLACE INTO search (chat, ts, id, text) VALUES (?1, ?2, ?3, ?4)",
                params![m.chat, m.ts, m.id, text],
            )?;
            let preview = match (m.notice, &body) {
                (Some(notice), _) => notice.to_owned(),
                (None, Some(body)) => for_sender(body.clone(), m.sender).stored_summary(),
                _ => String::new(),
            };
            self.touch_chat(m.chat, m.ts, &preview, m.from_me, m.id)?;
            if matches!(body, Some(Body::Image { .. } | Body::Video { .. })) {
                self.adopt_copies(m.chat, m.id)?;
            }
        }
        Ok(inserted)
    }

    /// Makes sure the chat exists and moves its preview to this message when it is the newest.
    fn touch_chat(
        &self,
        chat: &str,
        ts: i64,
        preview: &str,
        from_me: bool,
        id: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO chats (id, kind) VALUES (?1, ?2) ON CONFLICT(id) DO NOTHING",
            params![chat, ChatKind::of(chat).code()],
        )?;
        self.conn.execute(
            "UPDATE chats SET last_ts = ?2, preview = ?3, preview_from_me = ?4, preview_id = ?5
             WHERE id = ?1 AND last_ts <= ?2",
            params![chat, ts, preview, from_me as i64, id],
        )?;
        Ok(())
    }

    pub fn bump_unread(&self, chat: &str) -> Result<()> {
        self.conn
            .execute("UPDATE chats SET unread = unread + 1 WHERE id = ?1", [chat])?;
        Ok(())
    }

    pub fn clear_unread(&self, chat: &str) -> Result<()> {
        self.conn
            .execute("UPDATE chats SET unread = 0 WHERE id = ?1", [chat])?;
        Ok(())
    }

    pub fn upsert_chat(&self, meta: &ChatMeta) -> Result<()> {
        let name = meta.name.as_deref().filter(|n| !is_masked_number(n));
        self.conn.execute(
            "INSERT INTO chats (id, name, kind, last_ts, unread, pinned, archived, muted_until, locked)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                name = COALESCE(excluded.name, chats.name),
                last_ts = MAX(chats.last_ts, excluded.last_ts),
                unread = excluded.unread,
                pinned = excluded.pinned,
                archived = excluded.archived,
                muted_until = excluded.muted_until,
                locked = MAX(chats.locked, excluded.locked)",
            params![
                meta.id,
                name,
                ChatKind::of(&meta.id).code(),
                meta.last_ts,
                meta.unread,
                meta.pinned as i64,
                meta.archived as i64,
                meta.muted_until,
                meta.locked as i64
            ],
        )?;
        Ok(())
    }

    pub fn set_chat_name(&self, chat: &str, name: &str) -> Result<()> {
        if is_masked_number(name) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO chats (id, name, kind) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET name = excluded.name",
            params![chat, name, ChatKind::of(chat).code()],
        )?;
        Ok(())
    }

    pub fn set_chat_flag(&self, chat: &str, flag: ChatFlag, value: i64) -> Result<()> {
        let column = match flag {
            ChatFlag::Pinned => "pinned",
            ChatFlag::Archived => "archived",
            ChatFlag::MutedUntil => "muted_until",
            ChatFlag::Locked => "locked",
        };
        // The account may say it before the chat's first message is here: kept for then.
        self.conn.execute(
            &format!(
                "INSERT INTO chats (id, kind, {column}) VALUES (?1, ?3, ?2)
                 ON CONFLICT(id) DO UPDATE SET {column} = excluded.{column}"
            ),
            params![chat, value, ChatKind::of(chat).code()],
        )?;
        Ok(())
    }

    /// Files a group under its community, or takes it out with `None`.
    pub fn set_community(&self, group: &str, community: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET community = ?2 WHERE id = ?1",
            params![group, community],
        )?;
        Ok(())
    }

    pub fn set_community_name(&self, community: &str, name: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO communities (jid, name) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET name = COALESCE(excluded.name, communities.name)",
            params![community, name],
        )?;
        Ok(())
    }

    /// Picks the group whose picture a community's folder shows; `None` goes back to the group
    /// with the most messages.
    pub fn set_community_picture(&self, community: &str, group: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO communities (jid, picture_from) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET picture_from = excluded.picture_from",
            params![community, group],
        )?;
        Ok(())
    }

    pub fn set_announcement_group(&self, community: &str, group: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO communities (jid, announcements) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET announcements = excluded.announcements",
            params![community, group],
        )?;
        Ok(())
    }

    /// Raises a message's delivery state; receipts can arrive out of order.
    pub fn raise_status(&self, chat: &str, id: &str, status: Status) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND status < ?3",
            params![chat, id, status.code()],
        )? > 0)
    }

    /// Keeps the furthest receipt one group member sent for one of our messages, and says how
    /// many members got, read and played it so far. Receipts for messages that are not ours
    /// (or not stored) are not kept: the server cannot fill the store with made-up ids.
    pub fn member_receipt(
        &self,
        chat: &str,
        id: &str,
        reader: &str,
        status: Status,
    ) -> Result<ReceiptCounts> {
        self.conn.execute(
            "INSERT INTO receipts (chat, id, reader, status)
             SELECT ?1, ?2, ?3, ?4
             WHERE EXISTS (SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2 AND from_me = 1)
             ON CONFLICT (chat, id, reader) DO UPDATE SET status = max(status, excluded.status)",
            params![chat, id, reader, status.code()],
        )?;
        Ok(self.conn.query_row(
            "SELECT COALESCE(SUM(status >= ?3), 0), COALESCE(SUM(status >= ?4), 0),
                    COALESCE(SUM(status >= ?5), 0)
             FROM receipts WHERE chat = ?1 AND id = ?2",
            params![
                chat,
                id,
                Status::Delivered.code(),
                Status::Read.code(),
                Status::Played.code()
            ],
            |row| {
                Ok(ReceiptCounts {
                    delivered: row.get::<_, i64>(0)? as usize,
                    read: row.get::<_, i64>(1)? as usize,
                    played: row.get::<_, i64>(2)? as usize,
                })
            },
        )?)
    }

    pub fn set_reaction(&self, chat: &str, target: &str, sender: &str, emoji: &str) -> Result<()> {
        if emoji.is_empty() {
            self.conn.execute(
                "DELETE FROM reactions WHERE chat = ?1 AND target = ?2 AND sender = ?3",
                params![chat, target, sender],
            )?;
        } else {
            self.conn.execute(
                "INSERT INTO reactions (chat, target, sender, emoji) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(chat, target, sender) DO UPDATE SET emoji = excluded.emoji",
                params![chat, target, sender, emoji],
            )?;
        }
        Ok(())
    }

    /// Whether an edit or deletion of `target` sent by `sender` may be applied: only whoever sent
    /// the message may change it (any of our devices for ours). Deletions by group admins are not
    /// verified, so they are not applied either.
    pub fn may_change(
        &self,
        chat: &str,
        target: &str,
        sender: &str,
        from_me: bool,
    ) -> Result<bool> {
        let owner: Option<(String, bool)> = self
            .conn
            .query_row(
                "SELECT sender, from_me FROM messages WHERE chat = ?1 AND id = ?2",
                params![chat, target],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .optional()?;
        let Some((owner, owner_is_me)) = owner else {
            return Ok(false);
        };
        if from_me || owner_is_me {
            return Ok(from_me && owner_is_me);
        }
        self.same_person(&owner, sender)
    }

    /// Two JIDs name the same person when they match by number or through a LID alias.
    fn same_person(&self, a: &str, b: &str) -> Result<bool> {
        let (a, b) = (bare_jid(a), bare_jid(b));
        if a.is_empty() || b.is_empty() {
            return Ok(false);
        }
        if a == b {
            return Ok(true);
        }
        let a = self.alias(&a)?.unwrap_or(a);
        let b = self.alias(&b)?.unwrap_or(b);
        Ok(a == b)
    }

    /// Replaces a stored message's protocol bytes with the same message changed (its media's
    /// download reference renewed). What it is found and listed by stays as it is.
    pub fn set_raw(&self, chat: &str, id: &str, raw: &wa::Message) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE messages SET raw = ?3 WHERE chat = ?1 AND id = ?2 AND raw IS NOT NULL",
            params![chat, id, raw.encode_to_vec()],
        )? > 0
            || self.conn.execute(
                "UPDATE copies SET raw = ?3 WHERE chat = ?1 AND id = ?2",
                params![chat, id, raw.encode_to_vec()],
            )? > 0)
    }

    pub fn set_edit(&self, chat: &str, target: &str, edit: &wa::Message) -> Result<bool> {
        let edit = edit.encode_to_vec();
        let changed = self.conn.execute(
            "UPDATE messages SET edit = ?3 WHERE chat = ?1 AND id = ?2",
            params![chat, target, edit],
        )? > 0;
        if changed {
            // The new text is what the message is found by now, and what the chat list shows
            // when it is the chat's last message.
            let (ts, deleted, raw, sender): (i64, i64, Option<Vec<u8>>, String) =
                self.conn.query_row(
                    "SELECT ts, deleted, raw, sender FROM messages WHERE chat = ?1 AND id = ?2",
                    params![chat, target],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )?;
            let text = if deleted != 0 {
                String::new()
            } else {
                search_text(raw.as_deref(), Some(&edit))
            };
            self.conn.execute(
                "INSERT OR REPLACE INTO search (chat, ts, id, text) VALUES (?1, ?2, ?3, ?4)",
                params![chat, ts, target, text],
            )?;
            if deleted == 0
                && let Some(preview) = stored_preview(raw.as_deref(), Some(&edit), &sender)
            {
                self.conn.execute(
                    "UPDATE chats SET preview = ?3 WHERE id = ?1 AND preview_id = ?2",
                    params![chat, target, preview],
                )?;
            }
        }
        Ok(changed)
    }

    pub fn set_deleted(&self, chat: &str, target: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE messages SET deleted = 1 WHERE chat = ?1 AND id = ?2",
            params![chat, target],
        )? > 0;
        if changed {
            // Deleted for everyone: not found any more.
            self.conn.execute(
                "UPDATE search SET text = '' WHERE chat = ?1 AND id = ?2
                 AND ts = (SELECT ts FROM messages WHERE chat = ?1 AND id = ?2)",
                params![chat, target],
            )?;
            self.conn.execute(
                "UPDATE chats SET preview = ?3 WHERE id = ?1 AND preview_id = ?2",
                params![chat, target, Body::Deleted.stored_summary()],
            )?;
        }
        Ok(changed)
    }

    pub fn set_saved_name(&self, jid: &str, name: &str) -> Result<()> {
        if is_masked_number(name) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO contacts (jid, name) VALUES (?1, ?2) ON CONFLICT(jid) DO UPDATE SET name = excluded.name",
            params![jid, name],
        )?;
        Ok(())
    }

    pub fn set_push_name(&self, jid: &str, name: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO contacts (jid, push_name) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET push_name = excluded.push_name",
            params![jid, name],
        )?;
        Ok(())
    }

    /// Records that a LID is a phone number, and moves a chat stored under the LID to the number.
    pub fn has_messages(&self, chat: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row(
                "SELECT 1 FROM messages WHERE chat = ?1 LIMIT 1",
                [chat],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn alias(&self, lid: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT pn FROM aliases WHERE lid = ?1", [lid], |r| r.get(0))
            .optional()?)
    }

    /// Notices earlier versions stored that say nothing: group events that named no one
    /// ("Someone was added") and the encryption notice history sync puts in a conversation for
    /// every contact, which made each contact show up as a chat. A chat left with no messages
    /// leaves the list.
    pub fn drop_nameless_notices(&self) -> Result<usize> {
        let nameless = format!("('{}')", NAMELESS.join("', '"));
        let chats: Vec<String> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT DISTINCT chat FROM messages WHERE raw IS NULL AND notice IN {nameless}"
            ))?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let dropped = self.conn.execute(
            &format!("DELETE FROM messages WHERE raw IS NULL AND notice IN {nameless}"),
            [],
        )?;
        for chat in &chats {
            self.refresh_preview(chat)?;
        }
        Ok(dropped)
    }

    /// Moves chats stored under a LID into their number's chat once the number is known. A
    /// history chunk can name the pair after (or in another chunk than) the chat itself.
    pub fn merge_known_aliases(&self) -> Result<usize> {
        let pairs: Vec<(String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT a.lid, a.pn FROM aliases a JOIN chats c ON c.id = a.lid")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?
        };
        for (lid, pn) in &pairs {
            self.set_alias(lid, pn)?;
        }
        Ok(pairs.len())
    }

    pub fn set_alias(&self, lid: &str, pn: &str) -> Result<()> {
        if lid == pn {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO aliases (lid, pn) VALUES (?1, ?2) ON CONFLICT(lid) DO UPDATE SET pn = excluded.pn",
            params![lid, pn],
        )?;
        // Statuses are filed under the person like chats, whether or not a chat moves.
        self.move_status_sender(lid, pn)?;
        let moved: bool = self
            .conn
            .query_row("SELECT 1 FROM chats WHERE id = ?1", [lid], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if moved {
            self.conn.execute(
                "UPDATE OR IGNORE messages SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            self.conn
                .execute("DELETE FROM messages WHERE chat = ?1", [lid])?;
            self.conn.execute(
                "UPDATE OR IGNORE reactions SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            self.conn
                .execute("DELETE FROM reactions WHERE chat = ?1", [lid])?;
            self.conn.execute(
                "UPDATE OR IGNORE gifs SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            self.conn
                .execute("DELETE FROM gifs WHERE chat = ?1", [lid])?;
            // Sticker sightings follow their messages.
            self.conn.execute(
                "UPDATE OR IGNORE sticker_seen SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            self.conn
                .execute("DELETE FROM sticker_seen WHERE chat = ?1", [lid])?;
            self.conn.execute(
                "UPDATE OR REPLACE copies SET chat = ?2 WHERE chat = ?1",
                params![lid, pn],
            )?;
            let exists: bool = self
                .conn
                .query_row("SELECT 1 FROM chats WHERE id = ?1", [pn], |_| Ok(true))
                .optional()?
                .unwrap_or(false);
            if exists {
                self.conn.execute(
                    "UPDATE chats SET
                        unread = unread + (SELECT unread FROM chats WHERE id = ?1),
                        name = COALESCE(name, (SELECT name FROM chats WHERE id = ?1)),
                        last_ts = MAX(last_ts, (SELECT last_ts FROM chats WHERE id = ?1)),
                        pinned = MAX(pinned, (SELECT pinned FROM chats WHERE id = ?1)),
                        archived = MAX(archived, (SELECT archived FROM chats WHERE id = ?1)),
                        locked = MAX(locked, (SELECT locked FROM chats WHERE id = ?1)),
                        muted_until = CASE
                            WHEN muted_until = -1 THEN -1
                            WHEN (SELECT muted_until FROM chats WHERE id = ?1) = -1 THEN -1
                            ELSE MAX(muted_until, (SELECT muted_until FROM chats WHERE id = ?1))
                        END
                     WHERE id = ?2",
                    params![lid, pn],
                )?;
                self.conn
                    .execute("DELETE FROM chats WHERE id = ?1", [lid])?;
                self.refresh_preview(pn)?;
            } else {
                self.conn
                    .execute("UPDATE chats SET id = ?2 WHERE id = ?1", params![lid, pn])?;
            }
        }
        Ok(())
    }

    /// Points the chat's preview at its newest message that shows (hidden kinds, like an
    /// album's header or a vote, are passed over).
    pub(crate) fn refresh_preview(&self, chat: &str) -> Result<()> {
        type Newest = (
            String,
            i64,
            i64,
            i64,
            String,
            Option<String>,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
        );
        let rows: Vec<Newest> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, ts, from_me, deleted, sender, notice, raw, edit FROM messages
                 WHERE chat = ?1 ORDER BY ts DESC, rowid DESC LIMIT 30",
            )?;
            let rows = stmt.query_map([chat], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(newest_ts) = rows.first().map(|r| r.1) else {
            // Nothing left to show: a person's chat leaves the list (groups stay, like WhatsApp).
            self.conn.execute(
                "UPDATE chats SET last_ts = 0, preview = '', preview_id = NULL WHERE id = ?1 AND kind <> ?2",
                params![chat, ChatKind::Group.code()],
            )?;
            return Ok(());
        };
        let shown = rows
            .iter()
            .find_map(|(id, _, from_me, deleted, sender, notice, raw, edit)| {
                let preview = if *deleted != 0 {
                    Body::Deleted.stored_summary()
                } else if let Some(notice) = notice {
                    notice.clone()
                } else {
                    stored_preview(raw.as_deref(), edit.as_deref(), sender)?
                };
                Some((id.clone(), *from_me, preview))
            });
        let (id, from_me, preview) =
            shown.unwrap_or_else(|| (rows[0].0.clone(), rows[0].2, String::new()));
        self.conn.execute(
            "UPDATE chats SET last_ts = ?2, preview_id = ?3, preview_from_me = ?4, preview = ?5 WHERE id = ?1",
            params![chat, newest_ts, id, from_me, preview],
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ChatFlag {
    Pinned,
    Archived,
    MutedUntil,
    Locked,
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::MessageBuilderExt;

    pub(super) fn store(db: &Db, chat: &str, id: &str, ts: i64, text: &str) {
        let raw = wa::Message::text(text);
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: "1@s.whatsapp.net",
                push_name: Some("Ana"),
                from_me: false,
                ts,
                status: Status::None,
                raw: Some(&raw),
                notice: None,
            })
        })
        .unwrap();
    }

    fn store_raw(db: &Db, chat: &str, id: &str, ts: i64, raw: &wa::Message) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: "1@s.whatsapp.net",
                push_name: None,
                from_me: false,
                ts,
                status: Status::None,
                raw: Some(raw),
                notice: None,
            })
        })
        .unwrap();
    }

    fn gif(sha: u8, thumb: u8) -> wa::Message {
        use whatsapp_rust::prelude::MessageField;
        let mut message = wa::Message::default();
        message.video_message = MessageField::some({
            let mut video = wa::message::VideoMessage::default();
            video.gif_playback = Some(true);
            video.file_sha256 = Some(vec![sha; 32]);
            video.jpeg_thumbnail = Some(vec![thumb]);
            video.width = Some(320);
            video.height = Some(240);
            video
        });
        message
    }

    #[test]
    fn gifs_are_listed_once_per_file_newest_first() {
        let db = Db::memory().unwrap();
        let (ana, group) = ("1@s.whatsapp.net", "2@g.us");
        store_raw(&db, ana, "A", 10, &gif(1, 10));
        store_raw(&db, group, "B", 20, &gif(2, 20));
        // The first file again, later and in another chat: listed once, as the newer message.
        store_raw(&db, group, "C", 30, &gif(1, 30));
        // A video that is not a GIF, and a text.
        let mut video = gif(3, 40);
        video.video_message.as_option_mut().unwrap().gif_playback = Some(false);
        store_raw(&db, ana, "V", 40, &video);
        store(&db, ana, "T", 50, "hola");
        let listed: Vec<(String, String, Option<u8>)> = db
            .gifs(10)
            .unwrap()
            .into_iter()
            .map(|g| (g.chat, g.id, g.thumb.map(|t| t[0])))
            .collect();
        assert_eq!(
            listed,
            [
                (group.to_owned(), "C".to_owned(), Some(30)),
                (group.to_owned(), "B".to_owned(), Some(20)),
            ]
        );
        assert_eq!(db.gifs(10).unwrap()[0].width, 320);
        assert_eq!(
            db.gif_copies(ana, "A").unwrap(),
            [
                (group.to_owned(), "C".to_owned()),
                (ana.to_owned(), "A".to_owned())
            ]
        );
        // A deleted message no longer stands for its file.
        db.write(|b| b.set_deleted(group, "C")).unwrap();
        assert_eq!(db.gifs(10).unwrap()[1].id, "A");
        assert_eq!(db.gifs(1).unwrap().len(), 1);
        db.wipe().unwrap();
        assert!(db.gifs(10).unwrap().is_empty());
    }

    #[test]
    fn gifs_stored_before_the_list_existed_are_found_in_chunks() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        for n in 0..25u8 {
            if n % 5 == 0 {
                store_raw(&db, chat, &format!("G{n}"), i64::from(n), &gif(n, n));
            } else {
                store(&db, chat, &format!("T{n}"), i64::from(n), "texto");
            }
        }
        // As a store written before the list: no GIFs known, everything still to look at.
        db.lock()
            .execute_batch(
                "DELETE FROM gifs; DELETE FROM gif_scan;
                 INSERT INTO gif_scan SELECT MAX(rowid) + 1 FROM messages;",
            )
            .unwrap();
        assert!(db.gifs(10).unwrap().is_empty());
        let mut found = 0;
        let mut chunks = 0;
        while let Some(count) = db.index_gifs_chunk(10).unwrap() {
            found += count;
            chunks += 1;
        }
        assert_eq!((found, chunks), (5, 3));
        assert_eq!(db.gifs(10).unwrap().len(), 5);
        assert_eq!(db.index_gifs_chunk(10).unwrap(), None, "done for good");
        // New messages are listed as they are stored.
        store_raw(&db, chat, "NEW", 99, &gif(200, 1));
        assert_eq!(db.gifs(10).unwrap()[0].id, "NEW");
    }

    #[test]
    fn media_links_and_docs_are_sorted_and_listed_newest_first() {
        use whatsapp_rust::prelude::MessageField;
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some(wa::message::ImageMessage::default());
        let mut doc = wa::Message::default();
        doc.document_message = MessageField::some({
            let mut doc = wa::message::DocumentMessage::default();
            doc.file_name = Some("plan.pdf".to_owned());
            doc
        });
        store_raw(&db, chat, "P1", 10, &photo);
        store_raw(&db, chat, "P2", 30, &photo);
        store_raw(&db, chat, "D1", 20, &doc);
        store(&db, chat, "L1", 40, "mirá https://example.com/x");
        store(&db, chat, "T1", 50, "sin enlaces");
        // Messages stored before the column existed have no kind yet.
        db.lock()
            .execute(
                "UPDATE messages SET shared = NULL WHERE id IN ('P1', 'L1')",
                [],
            )
            .unwrap();
        assert_eq!(db.shared(chat, Shared::Media, 10).unwrap().len(), 1);
        assert_eq!(db.classify_shared(chat).unwrap(), 2);
        assert_eq!(db.classify_shared(chat).unwrap(), 0, "sorted once");
        let media: Vec<String> = db
            .shared(chat, Shared::Media, 10)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(media, ["P2", "P1"]);
        assert_eq!(db.shared(chat, Shared::Doc, 10).unwrap()[0].id, "D1");
        assert_eq!(db.shared(chat, Shared::Link, 10).unwrap()[0].id, "L1");
        assert_eq!(db.shared_count(chat).unwrap(), 4);
        db.write(|b| b.set_deleted(chat, "P2")).unwrap();
        assert_eq!(db.shared(chat, Shared::Media, 10).unwrap().len(), 1);
    }

    #[test]
    fn masked_numbers_are_never_names() {
        let db = Db::memory().unwrap();
        let chat = "5491111111122@s.whatsapp.net";
        store(&db, chat, "A", 10, "hola");
        db.write(|b| {
            b.upsert_chat(&ChatMeta {
                id: chat.to_owned(),
                name: Some("+54∙∙∙∙∙∙∙∙∙22".to_owned()),
                ..Default::default()
            })?;
            b.set_chat_name(chat, "+54∙∙∙∙∙∙∙∙∙22")?;
            b.set_saved_name(chat, "+54∙∙∙∙∙∙∙∙∙22")
        })
        .unwrap();
        assert_eq!(db.chat(chat).unwrap().unwrap().name, None);
        assert!(db.names().unwrap().saved.is_empty());
        // One stored before the rule is dropped when the store opens.
        db.lock()
            .execute("UPDATE chats SET name = '+54∙∙∙∙∙∙∙∙∙22'", [])
            .unwrap();
        migrate(&db.lock()).unwrap();
        assert_eq!(db.chat(chat).unwrap().unwrap().name, None);
    }

    #[test]
    fn groups_are_filed_under_their_community() {
        let db = Db::memory().unwrap();
        store(&db, "10@g.us", "A", 10, "hola");
        db.write(|b| {
            b.set_community_name("1@g.us", Some("Devs"))?;
            b.set_community_name("1@g.us", None)?;
            b.set_community("10@g.us", Some("1@g.us"))?;
            b.set_announcement_group("1@g.us", "10@g.us")
        })
        .unwrap();
        assert!(db.is_community("1@g.us").unwrap());
        assert!(!db.is_community("10@g.us").unwrap());
        assert_eq!(
            db.chat("10@g.us").unwrap().unwrap().community.as_deref(),
            Some("1@g.us")
        );
        assert_eq!(
            db.communities().unwrap().get("1@g.us").map(String::as_str),
            Some("Devs"),
            "a later unnamed sighting keeps the name"
        );
        assert_eq!(
            db.announcement_groups()
                .unwrap()
                .get("1@g.us")
                .map(String::as_str),
            Some("10@g.us")
        );
        db.write(|b| b.set_community("10@g.us", None)).unwrap();
        assert_eq!(db.chat("10@g.us").unwrap().unwrap().community, None);
        db.wipe().unwrap();
        assert!(db.communities().unwrap().is_empty());
    }

    #[test]
    fn community_folders_take_the_picture_of_the_busiest_group_unless_one_is_picked() {
        let db = Db::memory().unwrap();
        for (group, messages) in [("10@g.us", 1), ("11@g.us", 3), ("12@g.us", 2)] {
            for i in 0..messages {
                store(&db, group, &format!("M{i}"), 10 + i, "hola");
            }
        }
        db.write(|b| {
            for group in ["10@g.us", "11@g.us", "12@g.us"] {
                b.set_community(group, Some("1@g.us"))?;
            }
            Ok(())
        })
        .unwrap();
        let order = |db: &Db| db.community_picture_groups().unwrap()["1@g.us"].clone();
        assert_eq!(order(&db), ["11@g.us", "12@g.us", "10@g.us"]);
        db.write(|b| b.set_community_picture("1@g.us", Some("10@g.us")))
            .unwrap();
        assert_eq!(order(&db), ["10@g.us", "11@g.us", "12@g.us"]);
        assert_eq!(
            db.community_picture_from("1@g.us").unwrap().as_deref(),
            Some("10@g.us")
        );
        db.write(|b| b.set_community_picture("1@g.us", None))
            .unwrap();
        assert_eq!(order(&db), ["11@g.us", "12@g.us", "10@g.us"]);
        assert_eq!(db.community_jids().unwrap(), ["1@g.us"]);
    }

    #[test]
    fn member_receipts_keep_the_furthest_state_per_member() {
        let db = Db::memory().unwrap();
        let (group, id) = ("1@g.us", "A");
        for (id, from_me) in [("A", true), ("B", true), ("THEIRS", false)] {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat: group,
                    id,
                    sender: "9@s.whatsapp.net",
                    push_name: None,
                    from_me,
                    ts: 1,
                    status: Status::Sent,
                    raw: Some(&wa::Message::text("hola")),
                    notice: None,
                })
            })
            .unwrap();
        }
        let counts = db
            .write(|b| {
                b.member_receipt(group, id, "2@s.whatsapp.net", Status::Read)?;
                // A late "delivered" does not take Ana's "read" back.
                b.member_receipt(group, id, "2@s.whatsapp.net", Status::Delivered)?;
                b.member_receipt(group, id, "3@s.whatsapp.net", Status::Delivered)?;
                b.member_receipt(group, id, "4@s.whatsapp.net", Status::Played)
            })
            .unwrap();
        assert_eq!(
            counts,
            ReceiptCounts {
                delivered: 3,
                read: 2,
                played: 1
            }
        );
        let other = db
            .write(|b| b.member_receipt(group, "B", "2@s.whatsapp.net", Status::Delivered))
            .unwrap();
        assert_eq!(other.delivered, 1);
        assert_eq!(other.read, 0);
        // Not ours, or not there at all: nothing is kept.
        for id in ["THEIRS", "MADE-UP"] {
            let counts = db
                .write(|b| b.member_receipt(group, id, "2@s.whatsapp.net", Status::Read))
                .unwrap();
            assert_eq!(counts, ReceiptCounts::default(), "{id}");
        }
        let kept: i64 = db
            .write(|b| {
                Ok(b.conn
                    .query_row("SELECT COUNT(*) FROM receipts", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(kept, 4);
        db.wipe().unwrap();
        let left: i64 = db
            .write(|b| {
                Ok(b.conn
                    .query_row("SELECT COUNT(*) FROM receipts", [], |row| row.get(0))?)
            })
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn messages_round_trip_with_reactions_edits_and_deletes() {
        let db = Db::memory().unwrap();
        store(&db, "1@s.whatsapp.net", "A", 10, "hola");
        store(&db, "1@s.whatsapp.net", "B", 20, "chau");
        db.write(|b| {
            b.set_reaction("1@s.whatsapp.net", "A", "2@s.whatsapp.net", "👍")?;
            b.set_edit("1@s.whatsapp.net", "B", &wa::Message::text("chau!"))?;
            Ok(())
        })
        .unwrap();
        let messages = db.messages("1@s.whatsapp.net", None, 10).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].id, "A");
        assert_eq!(messages[0].reactions.len(), 1);
        assert_eq!(messages[1].body, Body::Text("chau!".into()));
        assert!(messages[1].edited);
        // The chat list shows the edited text, then and after its preview is made again.
        let chats = db.chats().unwrap();
        assert_eq!(chats[0].preview, "chau!");
        db.write(|b| b.refresh_preview("1@s.whatsapp.net")).unwrap();
        assert_eq!(db.chats().unwrap()[0].preview, "chau!");
        db.write(|b| b.set_deleted("1@s.whatsapp.net", "B"))
            .unwrap();
        assert_eq!(
            db.message("1@s.whatsapp.net", "B").unwrap().unwrap().body,
            Body::Deleted
        );
        assert_eq!(
            crate::i18n::shown(&db.chats().unwrap()[0].preview),
            "This message was deleted"
        );
    }

    #[test]
    fn lid_chat_moves_to_phone_number() {
        let db = Db::memory().unwrap();
        store(&db, "99@lid", "A", 10, "from lid");
        store(&db, "1@s.whatsapp.net", "B", 20, "from pn");
        db.write(|b| b.set_alias("99@lid", "1@s.whatsapp.net"))
            .unwrap();
        let chats = db.chats().unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, "1@s.whatsapp.net");
        assert_eq!(chats[0].last_ts, 20);
        assert_eq!(db.messages("1@s.whatsapp.net", None, 10).unwrap().len(), 2);
    }

    #[test]
    fn chats_stored_after_their_alias_are_merged() {
        let db = Db::memory().unwrap();
        // The pair arrives first; the LID chat is stored afterwards, as history sync does.
        db.write(|b| b.set_alias("99@lid", "1@s.whatsapp.net"))
            .unwrap();
        store(&db, "1@s.whatsapp.net", "B", 20, "from pn");
        store(&db, "99@lid", "A", 30, "from lid");
        assert_eq!(db.chats().unwrap().len(), 2);
        assert_eq!(db.write(|b| b.merge_known_aliases()).unwrap(), 1);
        let chats = db.chats().unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].id, "1@s.whatsapp.net");
        assert_eq!(chats[0].last_ts, 30);
        assert_eq!(chats[0].preview, "from lid");
        assert_eq!(db.messages("1@s.whatsapp.net", None, 10).unwrap().len(), 2);
    }

    #[test]
    fn chats_holding_only_the_encryption_notice_leave_the_list() {
        let db = Db::memory().unwrap();
        for chat in ["5@s.whatsapp.net", "g@g.us"] {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat,
                    id: "E2E",
                    sender: chat,
                    push_name: None,
                    from_me: false,
                    ts: 5,
                    status: Status::None,
                    raw: None,
                    notice: Some("Messages are end-to-end encrypted"),
                })
                .map(|_| ())
            })
            .unwrap();
        }
        store(&db, "6@s.whatsapp.net", "A", 9, "hola");
        assert_eq!(db.chats().unwrap().len(), 3);
        assert_eq!(db.write(|b| b.drop_nameless_notices()).unwrap(), 2);
        let ids: Vec<String> = db.chats().unwrap().into_iter().map(|c| c.id).collect();
        assert_eq!(ids, vec!["6@s.whatsapp.net", "g@g.us"]);
    }

    #[test]
    fn english_notices_and_previews_move_to_no_language_once() {
        use crate::i18n::{Language, MARK, set_for_test, shown};
        use crate::model::person;
        use whatsapp_rust::prelude::MessageField;
        set_for_test(Language::English);
        let db = Db::memory().unwrap();
        let (group, direct) = ("g@g.us", "5@s.whatsapp.net");
        let insert = |chat: &str, id: &str, ts: i64, raw: Option<&wa::Message>, notice| {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat,
                    id,
                    sender: "1@s.whatsapp.net",
                    push_name: None,
                    from_me: false,
                    ts,
                    status: Status::None,
                    raw,
                    notice,
                })
                .map(|_| ())
            })
            .unwrap();
        };
        // What an earlier version kept: notices and previews in English.
        let left = format!("{} left", person("2@s.whatsapp.net"));
        store(&db, group, "A", 10, "hola");
        insert(group, "B", 20, None, Some(left.as_str()));
        insert(
            group,
            "C",
            5,
            None,
            Some("Messages are end-to-end encrypted"),
        );
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some("playa".into());
            image
        });
        insert(direct, "D", 30, Some(&photo), None);
        {
            let conn = db.lock_for_tests();
            conn.execute(
                "UPDATE chats SET preview = '📷 Photo · playa' WHERE id = ?1",
                [direct],
            )
            .unwrap();
            conn.execute(
                "UPDATE chats SET preview = ?2 WHERE id = ?1",
                params![group, left],
            )
            .unwrap();
            conn.execute(
                "UPDATE messages SET notice = ?2 WHERE id = ?1",
                params!["B", left],
            )
            .unwrap();
            conn.execute_batch("PRAGMA user_version = 0").unwrap();
            migrate(&conn).unwrap();
        }
        let chats = db.chats().unwrap();
        let preview = |id: &str| chats.iter().find(|c| c.id == id).unwrap().preview.clone();
        for id in [group, direct] {
            assert!(preview(id).starts_with(MARK), "{id}: {}", preview(id));
        }
        assert_eq!(shown(&preview(group)), left);
        assert_eq!(shown(&preview(direct)), "📷 Photo · playa");
        let messages = db.messages(group, None, 10).unwrap();
        let notice = |id: &str| match &messages.iter().find(|m| m.id == id).unwrap().body {
            Body::Notice(text) => text.clone(),
            other => panic!("{other:?}"),
        };
        assert!(notice("B").starts_with(MARK));
        // Nameless ones are left for drop_nameless_notices, which looks for their English.
        assert_eq!(notice("C"), "Messages are end-to-end encrypted");
        set_for_test(Language::Spanish);
        assert_eq!(shown(&preview(direct)), "📷 Foto · playa");
        assert_eq!(
            shown(&notice("B")),
            format!("{} salió del grupo", person("2@s.whatsapp.net"))
        );
        set_for_test(Language::English);
        // Once: a store already moved is left alone.
        let version: i64 = db
            .lock_for_tests()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 1);
    }

    #[test]
    fn only_the_sender_may_edit_or_delete() {
        let db = Db::memory().unwrap();
        store(&db, "g@g.us", "M1", 1, "hola");
        db.write(|b| b.set_alias("77@lid", "1@s.whatsapp.net"))
            .unwrap();
        let may = |sender: &str, from_me: bool| {
            db.write(|b| b.may_change("g@g.us", "M1", sender, from_me))
                .unwrap()
        };
        assert!(may("1@s.whatsapp.net", false));
        assert!(may("1:3@s.whatsapp.net", false));
        assert!(may("77@lid", false));
        assert!(!may("2@s.whatsapp.net", false));
        assert!(!may("1@s.whatsapp.net", true));
        assert!(
            !db.write(|b| b.may_change("g@g.us", "missing", "1@s.whatsapp.net", false))
                .unwrap()
        );
    }

    fn document(name: &str, caption: Option<&str>) -> wa::Message {
        use whatsapp_rust::prelude::MessageField;
        let mut message = wa::Message::default();
        message.document_message = MessageField::some({
            let mut doc = wa::message::DocumentMessage::default();
            doc.file_name = Some(name.to_owned());
            doc.caption = caption.map(str::to_owned);
            doc
        });
        message
    }

    fn ids(messages: &[Message]) -> Vec<&str> {
        messages.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn search_ignores_case_and_accents_newest_first() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        store(&db, chat, "A", 10, "Te mando la Canción");
        store(&db, chat, "B", 20, "otra cancion más");
        store(&db, chat, "C", 30, "nada que ver");
        store(&db, "2@s.whatsapp.net", "D", 40, "canción en otro chat");
        store_raw(&db, chat, "E", 50, &document("Canciones.pdf", None));
        let q = crate::search::query("CANCIÓN");
        let found = db.search(chat, &q, None, 10).unwrap();
        assert_eq!(ids(&found), ["E", "B", "A"]);
        // Pages: older than the last one shown.
        let first = db.search(chat, &q, None, 2).unwrap();
        assert_eq!(ids(&first), ["E", "B"]);
        let last = first.last().unwrap();
        let rest = db
            .search(chat, &q, Some((last.ts, last.id.as_str())), 2)
            .unwrap();
        assert_eq!(ids(&rest), ["A"]);
        assert!(db.search(chat, "", None, 10).unwrap().is_empty());
        // Edits are found by their new text; deleted messages are not found.
        db.write(|b| b.set_edit(chat, "C", &wa::Message::text("la canción, editado")))
            .unwrap();
        db.write(|b| b.set_deleted(chat, "A")).unwrap();
        assert_eq!(
            ids(&db.search(chat, &q, None, 10).unwrap()),
            ["E", "C", "B"]
        );
        assert!(db.search(chat, "nada", None, 10).unwrap().is_empty());
    }

    #[test]
    fn a_caption_edit_keeps_the_photo_and_shows_the_new_caption_everywhere() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        let mut photo = wa::Message::default();
        let image = photo.image_message.get_or_insert_default();
        image.caption = Some("la vista vieja".to_owned());
        image.width = Some(640);
        image.height = Some(480);
        image.media_key = Some(vec![7; 32]);
        store_raw(&db, chat, "P", 10, &photo);
        // As this app sends it: the photo again with its new caption.
        let edit = crate::edits::edit_content(&photo, "la vista nueva");
        assert!(db.write(|b| b.set_edit(chat, "P", &edit)).unwrap());
        let message = db.message(chat, "P").unwrap().unwrap();
        assert!(message.edited);
        match message.body {
            Body::Image {
                caption,
                width,
                height,
                ..
            } => {
                assert_eq!(caption.as_deref(), Some("la vista nueva"));
                assert_eq!((width, height), (640, 480));
            }
            other => panic!("{other:?}"),
        }
        let preview = crate::i18n::shown(&db.chats().unwrap()[0].preview).into_owned();
        assert!(preview.contains("la vista nueva"), "{preview}");
        let found = db
            .search(chat, &crate::search::query("nueva"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["P"]);
        assert!(
            db.search(chat, &crate::search::query("vieja"), None, 10)
                .unwrap()
                .is_empty()
        );
        // The phone's form, the new caption as text, reads the same.
        db.write(|b| b.set_edit(chat, "P", &wa::Message::text("otra")))
            .unwrap();
        match db.message(chat, "P").unwrap().unwrap().body {
            Body::Image { caption, width, .. } => {
                assert_eq!(caption.as_deref(), Some("otra"));
                assert_eq!(width, 640);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn messages_stored_before_search_are_filled_in() {
        let db = Db::memory().unwrap();
        for i in 0..2500 {
            store(
                &db,
                "1@s.whatsapp.net",
                &format!("M{i}"),
                i,
                &format!("número {i}"),
            );
        }
        store(&db, "2@s.whatsapp.net", "X", 5, "Árbol");
        assert!(db.search_is_complete().unwrap());
        // As an older version left them: no search text at all.
        db.lock().execute("DELETE FROM search", []).unwrap();
        assert!(!db.search_is_complete().unwrap());
        assert!(
            db.search("2@s.whatsapp.net", "arbol", None, 5)
                .unwrap()
                .is_empty()
        );
        assert_eq!(db.index_search(Some("2@s.whatsapp.net")).unwrap(), 1);
        assert_eq!(
            db.search("2@s.whatsapp.net", "arbol", None, 5)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(db.index_search(None).unwrap(), 2500);
        assert_eq!(db.index_search(None).unwrap(), 0, "filled in once");
        assert!(db.search_is_complete().unwrap());
        let found = db
            .search("1@s.whatsapp.net", "numero 2499", None, 5)
            .unwrap();
        assert_eq!(ids(&found), ["M2499"]);
        // A search row left without its message is dropped.
        db.lock()
            .execute("INSERT INTO search VALUES ('9@g.us', 1, 'GONE', 'x')", [])
            .unwrap();
        assert!(!db.search_is_complete().unwrap());
        assert!(db.search_is_complete().unwrap());
    }

    #[test]
    fn search_text_follows_its_message() {
        let db = Db::memory().unwrap();
        store(&db, "99@lid", "A", 10, "Mañana");
        db.write(|b| b.set_alias("99@lid", "1@s.whatsapp.net"))
            .unwrap();
        assert_eq!(
            db.search("1@s.whatsapp.net", "manana", None, 5)
                .unwrap()
                .len(),
            1
        );
        assert!(db.search("99@lid", "manana", None, 5).unwrap().is_empty());
        db.wipe().unwrap();
        let left: i64 = db
            .lock()
            .query_row("SELECT COUNT(*) FROM search", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }

    #[test]
    fn shared_lists_page_and_filter() {
        use whatsapp_rust::prelude::MessageField;
        let db = Db::memory().unwrap();
        let chat = "g@g.us";
        let ana = "1@s.whatsapp.net";
        store_raw(
            &db,
            chat,
            "D1",
            10,
            &document("Presupuesto 2027.xlsx", None),
        );
        store_raw(
            &db,
            chat,
            "D2",
            20,
            &document("informe.pdf", Some("Versión final")),
        );
        store_raw(&db, chat, "D3", 30, &document("Roadmap.pdf", None));
        store(&db, chat, "L1", 40, "mirá https://example.com/cabanas");
        store(&db, chat, "L2", 50, "https://maps.example.com/costa");
        let mut photo = wa::Message::default();
        photo.image_message = MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some("La Playa".into());
            image
        });
        store_raw(&db, chat, "P1", 60, &photo);
        let mut mine = wa::Message::default();
        mine.image_message = MessageField::some(wa::message::ImageMessage::default());
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id: "P2",
                sender: "me@s.whatsapp.net",
                push_name: None,
                from_me: true,
                ts: 70,
                status: Status::Read,
                raw: Some(&mine),
                notice: None,
            })
        })
        .unwrap();
        let all = SharedFilter::default();
        let first = db.shared_page(chat, Shared::Doc, &all, None, 2).unwrap();
        assert_eq!(ids(&first), ["D3", "D2"]);
        let last = first.last().unwrap();
        let next = db
            .shared_page(chat, Shared::Doc, &all, Some((last.ts, &last.id)), 2)
            .unwrap();
        assert_eq!(ids(&next), ["D1"]);
        let text = |t: &str| SharedFilter {
            text: crate::search::query(t),
            ..Default::default()
        };
        // Docs by file name and caption.
        let found = db
            .shared_page(chat, Shared::Doc, &text("PDF"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["D3", "D2"]);
        let found = db
            .shared_page(chat, Shared::Doc, &text("version"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["D2"]);
        // Links by address and text.
        let found = db
            .shared_page(chat, Shared::Link, &text("costa"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["L2"]);
        let found = db
            .shared_page(chat, Shared::Link, &text("mira"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["L1"]);
        // Media by caption, by sender, and ours.
        let found = db
            .shared_page(chat, Shared::Media, &text("playa"), None, 10)
            .unwrap();
        assert_eq!(ids(&found), ["P1"]);
        let by_ana = SharedFilter {
            text: crate::search::query("ana"),
            senders: vec![ana.to_owned()],
            mine: false,
        };
        assert_eq!(
            ids(&db
                .shared_page(chat, Shared::Media, &by_ana, None, 10)
                .unwrap()),
            ["P1"]
        );
        let mine = SharedFilter {
            text: crate::search::query("you"),
            senders: Vec::new(),
            mine: true,
        };
        assert_eq!(
            ids(&db
                .shared_page(chat, Shared::Media, &mine, None, 10)
                .unwrap()),
            ["P2"]
        );
        let mut senders = db.shared_senders(chat, Shared::Media).unwrap();
        senders.sort();
        assert_eq!(
            senders,
            [
                (ana.to_owned(), false),
                ("me@s.whatsapp.net".to_owned(), true)
            ]
        );
    }

    #[test]
    fn jumping_loads_the_messages_around_one() {
        let db = Db::memory().unwrap();
        for i in 0..100 {
            store(&db, "g@g.us", &format!("M{i}"), i, "x");
        }
        let (around, older, newer) = db.messages_around("g@g.us", "M50", 5).unwrap().unwrap();
        assert_eq!(
            around.iter().map(|m| m.ts).collect::<Vec<_>>(),
            (45..=54).collect::<Vec<_>>()
        );
        assert!(older && newer);
        let (around, older, newer) = db.messages_around("g@g.us", "M98", 5).unwrap().unwrap();
        assert_eq!(around.last().unwrap().id, "M99");
        assert!(older && !newer);
        assert!(db.messages_around("g@g.us", "NOPE", 5).unwrap().is_none());
        let after = db.messages_from("g@g.us", 97, 10).unwrap();
        assert_eq!(ids(&after), ["M97", "M98", "M99"]);
    }

    #[test]
    fn pages_go_backwards() {
        let db = Db::memory().unwrap();
        for i in 0..10 {
            store(&db, "g@g.us", &format!("M{i}"), i, "x");
        }
        let last = db.messages("g@g.us", None, 4).unwrap();
        assert_eq!(
            last.iter().map(|m| m.ts).collect::<Vec<_>>(),
            vec![6, 7, 8, 9]
        );
        let before = db.messages("g@g.us", Some(6), 4).unwrap();
        assert_eq!(
            before.iter().map(|m| m.ts).collect::<Vec<_>>(),
            vec![2, 3, 4, 5]
        );
    }
}
