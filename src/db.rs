//! The message store: chats, messages, reactions and names, in SQLite next to the session.
//!
//! WhatsApp keeps no history on its servers for linked devices beyond the first sync, so this
//! file is the client's memory. Each message keeps its decrypted protocol bytes, so media can be
//! downloaded later and better renderers apply to old messages too.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::convert::{Parsed, body_of, parse};

mod stickers;
use crate::model::{
    Body, Chat, ChatKind, Message, Reaction, ReceiptCounts, Shared, Status, bare_jid,
    is_masked_number,
};
pub use stickers::Section;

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
    if new_stickers {
        stickers::backfill(conn)?;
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
        })
    }

    /// A store that lives only in memory (demo mode and tests).
    pub fn memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// The connection itself, for tests that set up odd states.
    #[cfg(test)]
    pub fn lock_for_tests(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.lock()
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
                    c.preview, c.preview_from_me, m.status, c.community
             FROM chats c LEFT JOIN messages m ON m.chat = c.id AND m.id = c.preview_id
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
                muted_until: row.get(7)?,
                preview: row.get(8)?,
                preview_from_me: row.get::<_, i64>(9)? != 0,
                preview_status: Status::from_code(row.get::<_, Option<i64>>(10)?.unwrap_or(0)),
                community: row.get(11)?,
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
            |row| {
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
            },
        )?;
        let mut messages: Vec<Message> = rows
            .filter_map(|row| row.ok())
            .filter_map(|row| row.into_message(chat))
            .collect();
        messages.reverse();
        if let Some(oldest) = messages.first().map(|m| m.ts) {
            let mut stmt = conn.prepare(
                "SELECT r.target, r.sender, r.emoji FROM reactions r
                 JOIN messages m ON m.chat = r.chat AND m.id = r.target
                 WHERE r.chat = ?1 AND m.ts >= ?2 AND m.ts < ?3",
            )?;
            let mut by_target: HashMap<String, Vec<Reaction>> = HashMap::new();
            let rows =
                stmt.query_map(params![chat, oldest, before.unwrap_or(i64::MAX)], |row| {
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
            for message in &mut messages {
                if let Some(reactions) = by_target.remove(&message.id) {
                    message.reactions = reactions;
                }
            }
        }
        Ok(messages)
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

    /// The decrypted protocol message, for media downloads.
    pub fn raw(&self, chat: &str, id: &str) -> Result<Option<wa::Message>> {
        let raw: Option<Vec<u8>> = self
            .lock()
            .query_row(
                "SELECT raw FROM messages WHERE chat = ?1 AND id = ?2",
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
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, sender, push_name, from_me, ts, status, deleted, notice, raw, edit
             FROM messages WHERE chat = ?1 AND shared = ?2 AND deleted = 0
             ORDER BY ts DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![chat, kind.code(), limit as i64], |row| {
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
        })?;
        Ok(rows
            .filter_map(|row| row.ok())
            .filter_map(|row| row.into_message(chat))
            .collect())
    }

    /// How many media, docs and links a chat holds (after [`Db::classify_shared`]).
    pub fn shared_count(&self, chat: &str) -> Result<usize> {
        Ok(self.lock().query_row(
            "SELECT COUNT(*) FROM messages WHERE chat = ?1 AND shared > 0 AND deleted = 0",
            [chat],
            |row| row.get::<_, i64>(0),
        )? as usize)
    }

    /// Forgets everything: used when the phone unlinks this device.
    pub fn wipe(&self) -> Result<()> {
        self.lock().execute_batch(
            "DELETE FROM chats; DELETE FROM messages; DELETE FROM reactions; DELETE FROM contacts; DELETE FROM aliases; DELETE FROM receipts; DELETE FROM communities; DELETE FROM stickers;",
        )?;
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
    fn into_message(self, chat: &str) -> Option<Message> {
        let mut quote = None;
        let mut mentions = Vec::new();
        let body = if self.deleted {
            Body::Deleted
        } else if let Some(notice) = self.notice {
            Body::Notice(notice)
        } else {
            let raw = wa::Message::decode_from_slice(self.raw.as_deref()?).ok()?;
            match parse(&raw) {
                Parsed::Content {
                    body,
                    quote: q,
                    mentions: m,
                } => {
                    quote = q;
                    mentions = m;
                    body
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
            Some(edit) if !self.deleted => apply_edit(body, body_of(&edit)),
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
            mentions,
        })
    }
}

/// An edit carries only the new text; media keeps its file and takes it as caption.
fn apply_edit(original: Body, edit: Body) -> Body {
    let Body::Text(text) = edit else { return edit };
    match original {
        Body::Image {
            thumb,
            width,
            height,
            ..
        } => Body::Image {
            caption: Some(text),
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
            caption: Some(text),
            thumb,
            seconds,
            gif,
        },
        Body::Document { name, size, .. } => Body::Document {
            name,
            size,
            caption: Some(text),
        },
        _ => Body::Text(text),
    }
}

/// Where a stored protocol message belongs in "Media, links and docs".
fn shared_of(message: &wa::Message) -> Shared {
    match parse(message) {
        Parsed::Content { body, .. } => Shared::of(&body),
        _ => Shared::Nothing,
    }
}

/// Writes inside one transaction.
pub struct Batch<'a> {
    conn: &'a Connection,
}

impl Batch<'_> {
    /// Stores a message; returns false when it was already there.
    pub fn insert_message(&self, m: &Stored<'_>) -> Result<bool> {
        let raw = m.raw.map(|raw| raw.encode_to_vec());
        let shared = m.raw.map_or(Shared::Nothing, shared_of);
        let inserted = self.conn.execute(
            "INSERT OR IGNORE INTO messages (chat, id, sender, push_name, from_me, ts, status, notice, raw, shared)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![m.chat, m.id, m.sender, m.push_name, m.from_me as i64, m.ts, m.status.code(), m.notice, raw, shared.code()],
        )? > 0;
        if inserted {
            if let Some(raw) = m.raw {
                self.note_sticker(raw, m.ts)?;
            }
            let preview = match (m.notice, m.raw) {
                (Some(notice), _) => notice.to_owned(),
                (None, Some(raw)) => match parse(raw) {
                    Parsed::Content { body, .. } => body.summary(),
                    _ => String::new(),
                },
                _ => String::new(),
            };
            self.touch_chat(m.chat, m.ts, &preview, m.from_me, m.id)?;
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
            "INSERT INTO chats (id, name, kind, last_ts, unread, pinned, archived, muted_until)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                name = COALESCE(excluded.name, chats.name),
                last_ts = MAX(chats.last_ts, excluded.last_ts),
                unread = excluded.unread,
                pinned = excluded.pinned,
                archived = excluded.archived,
                muted_until = excluded.muted_until",
            params![
                meta.id,
                name,
                ChatKind::of(&meta.id).code(),
                meta.last_ts,
                meta.unread,
                meta.pinned as i64,
                meta.archived as i64,
                meta.muted_until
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
        };
        self.conn.execute(
            &format!("UPDATE chats SET {column} = ?2 WHERE id = ?1"),
            params![chat, value],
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

    pub fn set_edit(&self, chat: &str, target: &str, edit: &wa::Message) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE messages SET edit = ?3 WHERE chat = ?1 AND id = ?2",
            params![chat, target, edit.encode_to_vec()],
        )? > 0)
    }

    pub fn set_deleted(&self, chat: &str, target: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE messages SET deleted = 1 WHERE chat = ?1 AND id = ?2",
            params![chat, target],
        )? > 0;
        if changed {
            self.conn.execute(
                "UPDATE chats SET preview = 'This message was deleted' WHERE id = ?1 AND preview_id = ?2",
                params![chat, target],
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
        const NAMELESS: &str = "('Someone was added', 'Someone was removed', 'Someone left', \
             'Someone is now an admin', 'Someone is no longer an admin', \
             'Messages are end-to-end encrypted')";
        let chats: Vec<String> = {
            let mut stmt = self.conn.prepare(&format!(
                "SELECT DISTINCT chat FROM messages WHERE raw IS NULL AND notice IN {NAMELESS}"
            ))?;
            stmt.query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        let dropped = self.conn.execute(
            &format!("DELETE FROM messages WHERE raw IS NULL AND notice IN {NAMELESS}"),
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
                        archived = MAX(archived, (SELECT archived FROM chats WHERE id = ?1))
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

    /// Points the chat's preview at its newest message.
    fn refresh_preview(&self, chat: &str) -> Result<()> {
        type Newest = (String, i64, i64, i64, Option<String>, Option<Vec<u8>>);
        let newest: Option<Newest> = self
            .conn
            .query_row(
                "SELECT id, ts, from_me, deleted, notice, raw FROM messages WHERE chat = ?1 ORDER BY ts DESC LIMIT 1",
                [chat],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((id, ts, from_me, deleted, notice, raw)) = newest else {
            // Nothing left to show: a person's chat leaves the list (groups stay, like WhatsApp).
            self.conn.execute(
                "UPDATE chats SET last_ts = 0, preview = '', preview_id = NULL WHERE id = ?1 AND kind <> ?2",
                params![chat, ChatKind::Group.code()],
            )?;
            return Ok(());
        };
        let preview = if deleted != 0 {
            Body::Deleted.summary()
        } else if let Some(notice) = notice {
            notice
        } else {
            match raw
                .as_deref()
                .and_then(|r| wa::Message::decode_from_slice(r).ok())
                .map(|m| parse(&m))
            {
                Some(Parsed::Content { body, .. }) => body.summary(),
                _ => String::new(),
            }
        };
        self.conn.execute(
            "UPDATE chats SET last_ts = ?2, preview_id = ?3, preview_from_me = ?4, preview = ?5 WHERE id = ?1",
            params![chat, ts, id, from_me, preview],
        )?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ChatFlag {
    Pinned,
    Archived,
    MutedUntil,
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::MessageBuilderExt;

    fn store(db: &Db, chat: &str, id: &str, ts: i64, text: &str) {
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
        let chats = db.chats().unwrap();
        assert_eq!(chats[0].preview, "chau");
        db.write(|b| b.set_deleted("1@s.whatsapp.net", "B"))
            .unwrap();
        assert_eq!(
            db.message("1@s.whatsapp.net", "B").unwrap().unwrap().body,
            Body::Deleted
        );
        assert_eq!(db.chats().unwrap()[0].preview, "This message was deleted");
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
