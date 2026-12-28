//! The better copies of photos and videos in the store, apart from the messages: each with the
//! message it belongs to (see `crate::copies`). A copy that arrives before its message is a
//! message of its own until that one comes. Copies earlier versions stored as messages are
//! sorted once ([`Db::sort_stored_copies`]).
//!
//! What names a message is written by whoever sent the copy, so a copy only ever counts for a
//! message of the same author: in a group, anyone could name someone else's photo to show theirs
//! under that person's name, or reuse its id to take it away. Nor can an author change what they
//! already sent: a copy has to look like its message (`crate::copies::belongs`), the first one
//! stays, and only a photo or video sent as a copy ever leaves the chat.

use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::copies::{APART, BEFORE, CopyOf, Look};
use crate::db::{Batch, Db, Stored};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS copies (
    chat TEXT NOT NULL,
    -- The copy's own message id: what its file is named by and asked from the phone with.
    id TEXT NOT NULL,
    -- The message it belongs to; empty when it is one of several and which is not known.
    parent TEXT NOT NULL,
    -- 1 when it is shown instead of its message's own media.
    better INTEGER NOT NULL,
    sender TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    raw BLOB NOT NULL,
    PRIMARY KEY (chat, id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS copies_of ON copies (chat, parent);
CREATE TABLE IF NOT EXISTS copy_scan (done INTEGER NOT NULL);
";

pub(super) const WIPE: &str = "DELETE FROM copies; DELETE FROM copy_scan;";

/// SQL: whether two rows (aliases of `messages` or `copies`) have the same author, known by
/// number or by LID.
pub(super) fn same_author(one: &str, other: &str) -> String {
    let person = |row: &str| {
        format!("COALESCE((SELECT pn FROM aliases WHERE lid = {row}.sender), {row}.sender)")
    };
    format!(
        "({one}.from_me = {other}.from_me AND ({one}.from_me = 1 OR {} = {}))",
        person(one),
        person(other)
    )
}

impl Db {
    /// The better copy of a message's photo or video, when it has one.
    pub fn better_copy(&self, chat: &str, id: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .prepare_cached(&format!(
                "SELECT c.id FROM copies c JOIN messages p ON p.chat = c.chat AND p.id = c.parent
                 WHERE c.chat = ?1 AND c.parent = ?2 AND c.better = 1 AND {}
                 ORDER BY c.ts DESC LIMIT 1",
                same_author("p", "c")
            ))?
            .query_row(params![chat, id], |row| row.get(0))
            .optional()?)
    }

    /// The message a copy belongs to.
    pub fn copied(&self, chat: &str, copy: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .query_row(
                &format!(
                    "SELECT c.parent FROM copies c
                     JOIN messages p ON p.chat = c.chat AND p.id = c.parent
                     WHERE c.chat = ?1 AND c.id = ?2 AND {}",
                    same_author("p", "c")
                ),
                params![chat, copy],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Whether the copies stored as messages by earlier versions still have to be sorted.
    pub fn copies_unsorted(&self) -> Result<bool> {
        Ok(self
            .lock()
            .query_row("SELECT 1 FROM copy_scan", [], |_| Ok(()))
            .optional()?
            .is_none())
    }

    /// Sorts the copies stored as messages (once per store): each becomes its message's, or
    /// leaves the chat when it is one of several's. `preview` gives a downloaded picture's small
    /// one by chat and id. Returns how many found their message and how many are only hidden.
    /// Reads happen in chunks and outside the write, so live messages are not kept waiting.
    pub fn sort_stored_copies(
        &self,
        preview: impl Fn(&str, &str) -> Option<Vec<u8>>,
    ) -> Result<(usize, usize)> {
        const CHUNK: i64 = 5_000;
        type Sent = (String, String, bool);
        let newest: i64 =
            self.lock()
                .query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages", [], |r| {
                    r.get(0)
                })?;
        // What each person sent to each chat, one of a pair or its copy.
        let mut sent: HashMap<Sent, Vec<Look>> = HashMap::new();
        let mut above = 0;
        while above < newest {
            // `paired_media_type` is field 59 of a context, so its tag is the bytes 0xD8 0x03:
            // only rows that hold them are decoded.
            type Found = (String, String, String, bool, i64, bool, Vec<u8>);
            let rows: Vec<Found> = {
                let conn = self.lock();
                let mut stmt = conn.prepare_cached(
                    "SELECT chat, id, sender, from_me, ts, deleted, raw FROM messages
                     WHERE rowid > ?1 AND rowid <= ?2 AND raw IS NOT NULL
                       AND instr(raw, X'D803') > 0",
                )?;
                let rows = stmt.query_map(params![above, above + CHUNK], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get::<_, i64>(3)? != 0,
                        row.get(4)?,
                        row.get::<_, i64>(5)? != 0,
                        row.get(6)?,
                    ))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            above += CHUNK;
            for (chat, id, sender, from_me, ts, deleted, raw) in rows {
                let Ok(message) = wa::Message::decode_from_slice(&raw) else {
                    continue;
                };
                let Some(look) = Look::of(&id, ts, &message, || preview(&chat, &id)) else {
                    continue;
                };
                // A deleted copy shows as deleted: it stays.
                if !(deleted && look.is_copy()) {
                    sent.entry((chat, sender, from_me)).or_default().push(look);
                }
            }
        }
        let (mut matched, mut unknown) = (0, 0);
        for ((chat, _, _), mut looks) in sent {
            looks.sort_by_key(|look| look.ts);
            let sorted = crate::copies::sort(&looks);
            self.batch(|b| {
                for (copy, parent) in &sorted.matched {
                    matched += b.make_copy(&chat, copy, parent)? as usize;
                }
                for copy in &sorted.unknown {
                    unknown += b.make_copy(&chat, copy, "")? as usize;
                }
                Ok(())
            })?;
        }
        self.batch(|b| {
            b.conn.execute("DELETE FROM copy_scan", [])?;
            b.conn
                .execute("INSERT INTO copy_scan (done) VALUES (1)", [])?;
            Ok(())
        })?;
        Ok((matched, unknown))
    }
}

impl Batch<'_> {
    /// Files a copy that arrived under the message it belongs to. False when that one is not
    /// stored: the copy is then a message of its own, until it comes (see
    /// [`Batch::adopt_copies`]). False too for one that names or takes the id of someone else's
    /// message, or that is not what its message shows: it stays a message, under its real author.
    pub fn add_copy(&self, m: &Stored<'_>, copy: &CopyOf) -> Result<bool> {
        if self.someone_elses(m, m.id)? {
            return Ok(false);
        }
        if let Some(parent) = &copy.parent
            && (parent == m.id || self.someone_elses(m, parent)?)
        {
            return Ok(false);
        }
        // Filed before (history repeats what arrived live): it stays as it was, unless only now
        // it says which message it belongs to.
        let known: Option<String> = self
            .conn
            .query_row(
                "SELECT parent FROM copies WHERE chat = ?1 AND id = ?2",
                params![m.chat, m.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(known) = &known
            && (!known.is_empty() || copy.parent.is_none())
        {
            return Ok(known.is_empty() || self.stored(m.chat, known)?);
        }
        let hidden = known.is_some();
        let parent = match &copy.parent {
            Some(parent) => Some(parent.clone()),
            None => self.guess_parent(m)?,
        };
        let (Some(parent), Some(raw)) = (parent, m.raw) else {
            return Ok(hidden);
        };
        // A message already here (an earlier version stored copies so) goes as it was stored,
        // and only when it was a copy then too.
        let (raw, ts) = match self.sent(m.chat, m.id)? {
            None => (Cow::Borrowed(raw), m.ts),
            Some((Some(raw), ts)) if crate::copies::marked(&raw).is_some() => (Cow::Owned(raw), ts),
            Some(_) => return Ok(false),
        };
        if let Some((message, sent)) = self.sent(m.chat, &parent)?
            && !message.is_some_and(|message| {
                crate::copies::belongs(copy.kind.better(), (&raw, ts), (&message, sent))
            })
        {
            return Ok(hidden);
        }
        // Nothing that reaches a view-once message's media is kept, copies neither.
        let safe = crate::view_once::sanitized(&raw);
        let better =
            copy.kind.better() && safe.is_none() && !self.has_better(m.chat, &parent, m.id)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO copies (chat, id, parent, better, sender, from_me, ts, raw)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                m.chat,
                m.id,
                parent,
                better as i64,
                m.sender,
                m.from_me as i64,
                ts,
                safe.as_ref().unwrap_or(&raw).encode_to_vec()
            ],
        )?;
        if !self.stored(m.chat, &parent)? {
            return Ok(false);
        }
        self.remove_as_message(m.chat, m.id, &parent)?;
        Ok(true)
    }

    /// Whether `id` is already a message, or a copy, of someone other than `m`'s author.
    fn someone_elses(&self, m: &Stored<'_>, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT 1 FROM (SELECT sender, from_me FROM messages WHERE chat = ?1 AND id = ?2
                                UNION ALL
                                SELECT sender, from_me FROM copies WHERE chat = ?1 AND id = ?2) known,
                              (SELECT ?3 AS sender, ?4 AS from_me) this
                 WHERE NOT {}",
                same_author("known", "this")
            ))?
            .exists(params![m.chat, id, m.sender, m.from_me as i64])?)
    }

    /// Whether `m` comes with the id of a copy of someone else's.
    pub(super) fn takes_a_copys_id(&self, m: &Stored<'_>) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(&format!(
                "SELECT 1 FROM copies c, (SELECT ?3 AS sender, ?4 AS from_me) this
                 WHERE c.chat = ?1 AND c.id = ?2 AND NOT {}",
                same_author("c", "this")
            ))?
            .exists(params![m.chat, m.id, m.sender, m.from_me as i64])?)
    }

    /// The copies of a message that just arrived, stored as messages while it had not: they are
    /// its copies now. Those that named it and are not its author's stay messages.
    pub(super) fn adopt_copies(&self, chat: &str, id: &str) -> Result<()> {
        self.conn
            .prepare_cached(&format!(
                "DELETE FROM copies AS c WHERE c.chat = ?1 AND c.parent = ?2 AND NOT EXISTS (
                     SELECT 1 FROM messages p WHERE p.chat = c.chat AND p.id = c.parent AND {})",
                same_author("p", "c")
            ))?
            .execute(params![chat, id])?;
        let waiting: Vec<(String, i64, Vec<u8>, bool)> = {
            let mut stmt = self.conn.prepare_cached(
                "SELECT c.id, c.ts, c.raw, c.better FROM copies c
                 JOIN messages m ON m.chat = c.chat AND m.id = c.id
                 WHERE c.chat = ?1 AND c.parent = ?2",
            )?;
            let rows = stmt.query_map(params![chat, id], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, i64>(3)? != 0,
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        if waiting.is_empty() {
            return Ok(());
        }
        let Some((Some(message), sent)) = self.sent(chat, id)? else {
            return Ok(());
        };
        for (copy, ts, raw, better) in waiting {
            let belongs = wa::Message::decode_from_slice(&raw)
                .is_ok_and(|raw| crate::copies::belongs(better, (&raw, ts), (&message, sent)));
            if belongs {
                self.remove_as_message(chat, &copy, id)?;
            } else {
                // Not what the message shows: it stays a message.
                self.conn.execute(
                    "DELETE FROM copies WHERE chat = ?1 AND id = ?2",
                    params![chat, copy],
                )?;
            }
        }
        Ok(())
    }

    /// A stored message as it was sent (nothing for a notice), and when.
    fn sent(&self, chat: &str, id: &str) -> Result<Option<(Option<wa::Message>, i64)>> {
        let row: Option<(Option<Vec<u8>>, i64)> = self
            .conn
            .prepare_cached("SELECT raw, ts FROM messages WHERE chat = ?1 AND id = ?2")?
            .query_row(params![chat, id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        Ok(row.map(|(raw, ts)| {
            let raw = raw.and_then(|raw| wa::Message::decode_from_slice(&raw).ok());
            (raw, ts)
        }))
    }

    /// Whether a message has a better copy other than `copy`.
    fn has_better(&self, chat: &str, id: &str, copy: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT 1 FROM copies WHERE chat = ?1 AND parent = ?2 AND better = 1 AND id != ?3",
            )?
            .exists(params![chat, id, copy])?)
    }

    /// Turns a stored message into the copy of another. A starred one of an unknown message
    /// stays: its star would be lost.
    fn make_copy(&self, chat: &str, copy: &str, parent: &str) -> Result<bool> {
        let row: Option<(String, i64, i64, Vec<u8>)> = self
            .conn
            .query_row(
                "SELECT sender, from_me, ts, raw FROM messages m
                 WHERE chat = ?1 AND id = ?2 AND raw IS NOT NULL
                   AND (?3 != '' OR NOT EXISTS (
                       SELECT 1 FROM starred s WHERE s.id = m.id AND s.starred = 1))",
                params![chat, copy, parent],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((sender, from_me, ts, raw)) = row else {
            return Ok(false);
        };
        let better = !parent.is_empty()
            && wa::Message::decode_from_slice(&raw)
                .ok()
                .as_ref()
                .and_then(crate::copies::marked)
                .is_some_and(crate::copies::Kind::better);
        self.conn.execute(
            "INSERT OR REPLACE INTO copies (chat, id, parent, better, sender, from_me, ts, raw)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![chat, copy, parent, better as i64, sender, from_me, ts, raw],
        )?;
        self.remove_as_message(chat, copy, parent)?;
        Ok(true)
    }

    /// Takes a copy's row out of the messages; what hangs on it goes to its message.
    fn remove_as_message(&self, chat: &str, copy: &str, parent: &str) -> Result<()> {
        if !self.stored(chat, copy)? {
            return Ok(());
        }
        if !parent.is_empty() {
            for (table, column) in [
                ("reactions", "target"),
                ("starred", "id"),
                ("pins", "target"),
            ] {
                self.conn.execute(
                    &format!(
                        "UPDATE OR IGNORE {table} SET {column} = ?3 WHERE chat = ?1 AND {column} = ?2"
                    ),
                    params![chat, copy, parent],
                )?;
            }
        }
        self.delete_rows(chat, copy)?;
        self.refresh_preview(chat)
    }

    fn stored(&self, chat: &str, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT 1 FROM messages WHERE chat = ?1 AND id = ?2")?
            .exists(params![chat, id])?)
    }

    /// The message a copy that does not name it belongs to, if one sent right before it is
    /// surely that.
    fn guess_parent(&self, m: &Stored<'_>) -> Result<Option<String>> {
        let Some(copy) = m.raw.and_then(|raw| Look::of(m.id, m.ts, raw, || None)) else {
            return Ok(None);
        };
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, ts, raw FROM messages s
             WHERE chat = ?1 AND ts BETWEEN ?2 AND ?3 AND from_me = ?4 AND sender = ?5
               AND raw IS NOT NULL AND instr(raw, X'D803') > 0
               AND NOT EXISTS (SELECT 1 FROM copies c
                               WHERE c.chat = s.chat AND c.parent = s.id AND c.better = 1)",
        )?;
        let rows = stmt.query_map(
            params![
                m.chat,
                m.ts - APART,
                m.ts + BEFORE,
                m.from_me as i64,
                m.sender
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            },
        )?;
        let looks: Vec<Look> = rows
            .flatten()
            .filter_map(|(id, ts, raw)| {
                let message = wa::Message::decode_from_slice(&raw).ok()?;
                Look::of(&id, ts, &message, || None)
            })
            .collect();
        let parents: Vec<&Look> = looks
            .iter()
            .filter(|look| !look.is_copy() && copy.may_belong_to(look))
            .collect();
        Ok(crate::copies::likeliest(&copy, &parents).map(|parent| parent.id.clone()))
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::whatsapp as wa;

    use wa::context_info::PairedMediaType as Paired;
    use wa::message_association::AssociationType as Tie;

    use crate::copies::tests::{jpeg, photo, tied};
    use crate::db::{Db, Stored};
    use crate::model::Status;

    const CHAT: &str = "5491100000001@s.whatsapp.net";

    fn arrive(db: &Db, id: &str, ts: i64, message: &wa::Message) -> bool {
        arrive_from(db, CHAT, id, ts, message)
    }

    /// Stores `message` as the session does: a copy goes to its message when it can.
    fn arrive_from(db: &Db, sender: &str, id: &str, ts: i64, message: &wa::Message) -> bool {
        let raw = crate::view_once::storable(message);
        db.write(|b| {
            let stored = Stored {
                chat: CHAT,
                id,
                sender,
                push_name: None,
                from_me: false,
                ts,
                status: Status::None,
                raw: Some(&*raw),
                notice: None,
            };
            if let Some(copy) = crate::copies::of(message)
                && b.add_copy(&stored, &copy)?
            {
                return Ok(false);
            }
            b.insert_message(&stored)
        })
        .unwrap()
    }

    fn ids(db: &Db) -> Vec<String> {
        db.messages(CHAT, None, 50)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    fn sd(seed: u32) -> wa::Message {
        photo(Paired::SD_IMAGE_PARENT, (900, 1200), Some(jpeg(seed, 48)))
    }

    fn hd(seed: Option<u32>) -> wa::Message {
        photo(
            Paired::HD_IMAGE_CHILD,
            (3000, 4000),
            seed.map(|seed| jpeg(seed, 48)),
        )
    }

    #[test]
    fn an_hd_photo_is_one_message() {
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "SD", 100, &sd(1)));
        let copy = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(!arrive(&db, "HD", 101, &copy), "not a message of its own");
        assert_eq!(ids(&db), ["SD"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap().as_deref(), Some("HD"));
        assert_eq!(db.copied(CHAT, "HD").unwrap().as_deref(), Some("SD"));
        // Its media downloads under its own id.
        let raw = db.raw(CHAT, "HD").unwrap().expect("the copy's media");
        assert_eq!(raw.image_message.width, Some(3000));
        assert_eq!(
            db.envelope(CHAT, "HD").unwrap(),
            Some((CHAT.to_owned(), false))
        );
        // History brings both again.
        assert!(!arrive(&db, "HD", 101, &copy));
        assert!(!arrive(&db, "SD", 100, &sd(1)));
        assert_eq!(ids(&db), ["SD"]);
        // Deleting the message takes its copy along.
        let gone = db
            .write(|b| b.delete_for_me(CHAT, &["SD".to_owned()]))
            .unwrap();
        assert_eq!(gone, ["SD", "HD"]);
        assert_eq!(db.raw(CHAT, "HD").unwrap(), None);
    }

    #[test]
    fn a_copy_never_stands_for_someone_elses_photo() {
        let (ana, eva) = (
            "5491100000001@s.whatsapp.net",
            "5491100000002@s.whatsapp.net",
        );
        let forged = tied(hd(Some(9)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        // Eva names Ana's photo: hers stays a message of Eva's.
        let db = Db::memory().unwrap();
        assert!(arrive_from(&db, ana, "SD", 100, &sd(1)));
        assert!(arrive_from(&db, eva, "FORGED", 101, &forged));
        assert_eq!(ids(&db), ["SD", "FORGED"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        assert_eq!(db.copied(CHAT, "FORGED").unwrap(), None);
        // Nor by coming before it.
        let db = Db::memory().unwrap();
        assert!(arrive_from(&db, eva, "FORGED", 99, &forged));
        assert!(arrive_from(&db, ana, "SD", 100, &sd(1)));
        assert_eq!(ids(&db), ["FORGED", "SD"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        assert_eq!(db.copied(CHAT, "FORGED").unwrap(), None);
        // Nor does it take Ana's message away by coming with its id.
        let db = Db::memory().unwrap();
        assert!(arrive_from(&db, ana, "HERS", 100, &sd(1)));
        assert!(arrive_from(&db, eva, "SD", 101, &sd(9)));
        arrive_from(&db, eva, "HERS", 102, &forged);
        assert_eq!(ids(&db), ["HERS", "SD"]);
        assert_eq!(db.messages(CHAT, None, 9).unwrap()[0].sender, ana);
        // Or over the copy Ana's photo already has.
        let db = Db::memory().unwrap();
        arrive_from(&db, ana, "SD", 100, &sd(1));
        let hers = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(!arrive_from(&db, ana, "HD", 101, &hers));
        arrive_from(
            &db,
            eva,
            "HD",
            102,
            &tied(hd(Some(9)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD"),
        );
        assert!(!arrive_from(&db, eva, "HD", 102, &sd(9)), "a plain photo");
        assert_eq!(
            db.envelope(CHAT, "HD").unwrap(),
            Some((ana.to_owned(), false))
        );
        let shown = db.raw(CHAT, "HD").unwrap().expect("Ana's copy");
        assert_eq!(shown.image_message.jpeg_thumbnail, Some(jpeg(1, 48)));
        // One that names itself is an ordinary message.
        let itself = tied(hd(None), Tie::HD_IMAGE_DUAL_UPLOAD, "SELF");
        assert!(arrive_from(&db, eva, "SELF", 103, &itself));
        assert!(ids(&db).contains(&"SELF".to_owned()));
    }

    #[test]
    fn an_author_cannot_change_what_they_sent_with_a_copy() {
        let other = |seed| tied(hd(Some(seed)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        // Another picture, before or after its message.
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "SD", 100, &sd(1)));
        assert!(arrive(&db, "OTHER", 101, &other(5)));
        assert_eq!(ids(&db), ["SD", "OTHER"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "OTHER", 99, &other(5)));
        assert!(arrive(&db, "SD", 100, &sd(1)));
        assert_eq!(ids(&db), ["OTHER", "SD"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        // The same picture in other proportions, or long after; and one that shows nothing to
        // compare, or something that is no picture, or says no size.
        let wide = photo(Paired::HD_IMAGE_CHILD, (4000, 3000), Some(jpeg(1, 48)));
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "SD", 100, &sd(1)));
        let wide = tied(wide, Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(arrive(&db, "WIDE", 101, &wide));
        let late = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(arrive(&db, "LATE", 100 + crate::copies::APART + 1, &late));
        for (id, size, thumb) in [
            ("BARE", (3000, 4000), None),
            ("BROKEN", (3000, 4000), Some(vec![1, 2, 3])),
            ("SIZELESS", (0, 0), Some(jpeg(1, 48))),
        ] {
            let copy = photo(Paired::HD_IMAGE_CHILD, size, thumb);
            let copy = tied(copy, Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
            assert!(arrive(&db, id, 101, &copy), "{id}");
        }
        // Not even one that would only be hidden.
        let original = photo(
            Paired::ORIGINAL_IMAGE_CHILD,
            (3000, 4000),
            Some(jpeg(5, 48)),
        );
        let original = tied(original, Tie::ORIGINAL_IMAGE_DUAL_UPLOAD, "SD");
        assert!(arrive(&db, "ORIGINAL", 102, &original));
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        // Neither has a small picture (as history brings them): they are one.
        let db = Db::memory().unwrap();
        let bare = photo(Paired::SD_IMAGE_PARENT, (900, 1200), None);
        assert!(arrive(&db, "SD", 100, &bare));
        let copy = tied(hd(None), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(!arrive(&db, "HD", 101, &copy));
        // The first copy stays, whether another comes with its id or with one of its own.
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "SD", 100, &sd(1)));
        assert!(!arrive(&db, "HD", 101, &other(1)));
        assert!(!arrive(&db, "HD", 102, &late));
        let shown = db.raw(CHAT, "HD").unwrap().expect("the copy");
        assert_eq!(shown.image_message.jpeg_thumbnail, Some(jpeg(1, 48)));
        assert!(!arrive(&db, "AGAIN", 103, &late));
        assert_eq!(db.better_copy(CHAT, "SD").unwrap().as_deref(), Some("HD"));
        // A message already read does not vanish: not a text, nor a photo of its own.
        let db = Db::memory().unwrap();
        let mut text = wa::Message::default();
        text.conversation = Some("a promise".to_owned());
        assert!(arrive(&db, "SD", 100, &sd(1)));
        assert!(arrive(&db, "TEXT", 101, &text));
        assert!(arrive(&db, "PHOTO", 102, &sd(5)));
        arrive(&db, "TEXT", 103, &late);
        arrive(&db, "PHOTO", 104, &late);
        assert_eq!(ids(&db), ["SD", "TEXT", "PHOTO"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap(), None);
        // Nor does a text go for a copy, whatever it says it is.
        let said = tied(text, Tie::ORIGINAL_IMAGE_DUAL_UPLOAD, "SD");
        assert!(arrive(&db, "SAID", 105, &said));
        assert_eq!(ids(&db), ["SD", "TEXT", "PHOTO", "SAID"]);
    }

    #[test]
    fn a_copy_an_earlier_version_stored_joins_its_message_when_history_names_it() {
        let db = Db::memory().unwrap();
        assert!(arrive(&db, "SD", 100, &sd(1)));
        db.write(|b| {
            b.insert_message(&Stored {
                chat: CHAT,
                id: "HD",
                sender: CHAT,
                push_name: None,
                from_me: false,
                ts: 101,
                status: Status::None,
                raw: Some(&hd(Some(1))),
                notice: None,
            })
        })
        .unwrap();
        assert_eq!(ids(&db), ["SD", "HD"]);
        let copy = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(!arrive(&db, "HD", 101, &copy));
        assert_eq!(ids(&db), ["SD"]);
        assert_eq!(db.better_copy(CHAT, "SD").unwrap().as_deref(), Some("HD"));
    }

    #[test]
    fn an_author_known_by_number_and_by_lid_is_one() {
        let db = Db::memory().unwrap();
        db.write(|b| b.set_alias("999@lid", CHAT)).unwrap();
        assert!(arrive_from(&db, "999@lid", "SD", 100, &sd(1)));
        let copy = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(!arrive_from(&db, CHAT, "HD", 101, &copy));
        assert_eq!(db.better_copy(CHAT, "SD").unwrap().as_deref(), Some("HD"));
    }

    #[test]
    fn a_copy_that_comes_first_waits_for_its_message() {
        let db = Db::memory().unwrap();
        let copy = tied(hd(Some(1)), Tie::HD_IMAGE_DUAL_UPLOAD, "SD");
        assert!(arrive(&db, "HD", 101, &copy), "all there is of it so far");
        db.write(|b| b.set_reaction(CHAT, "HD", CHAT, "❤")).unwrap();
        assert_eq!(ids(&db), ["HD"]);
        assert!(arrive(&db, "SD", 100, &sd(1)));
        let messages = db.messages(CHAT, None, 50).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "SD");
        assert_eq!(messages[0].reactions.len(), 1, "the reaction went along");
        assert_eq!(db.better_copy(CHAT, "SD").unwrap().as_deref(), Some("HD"));
        assert_eq!(db.chat(CHAT).unwrap().unwrap().last_ts, 100);
    }

    #[test]
    fn a_copy_of_nobody_knows_which_photo_goes_with_the_chat_up_to_its_time() {
        let db = Db::memory().unwrap();
        // Two photos it could be of, and nothing to tell them apart.
        let bare = photo(Paired::SD_IMAGE_PARENT, (900, 1200), None);
        for (id, ts, message) in [
            ("A", 100, &bare),
            ("B", 101, &bare),
            ("copy", 102, &hd(None)),
            ("later", 500, &sd(1)),
        ] {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat: CHAT,
                    id,
                    sender: CHAT,
                    push_name: None,
                    from_me: false,
                    ts,
                    status: Status::None,
                    raw: Some(message),
                    notice: None,
                })
            })
            .unwrap();
        }
        assert_eq!(db.sort_stored_copies(|_, _| None).unwrap(), (0, 1));
        assert_eq!(ids(&db), ["A", "B", "later"]);
        let clear = |up_to| db.write(|b| b.clear_chat(CHAT, Some(up_to))).unwrap();
        assert_eq!(clear(101), ["A", "B"], "it is newer");
        assert_eq!(clear(200), ["copy"], "its file goes too");
        assert_eq!(db.raw(CHAT, "copy").unwrap(), None);
        assert_eq!(ids(&db), ["later"]);
    }

    #[test]
    fn stored_copies_are_sorted_once() {
        let db = Db::memory().unwrap();
        // As an earlier version stored them: every one a message.
        for (id, ts, message) in [
            ("A", 100, sd(1)),
            ("B", 101, sd(5)),
            ("b", 103, hd(None)),
            ("a", 104, hd(Some(1))),
            ("alone", 9_000, hd(None)),
        ] {
            db.write(|b| {
                b.insert_message(&Stored {
                    chat: CHAT,
                    id,
                    sender: CHAT,
                    push_name: None,
                    from_me: false,
                    ts,
                    status: Status::None,
                    raw: Some(&message),
                    notice: None,
                })
            })
            .unwrap();
        }
        assert!(db.copies_unsorted().unwrap());
        // `b` came without a picture: its downloaded file's preview tells.
        let sorted = db
            .sort_stored_copies(|_, id| (id == "b").then(|| jpeg(5, 64)))
            .unwrap();
        assert_eq!(sorted, (2, 0));
        assert_eq!(ids(&db), ["A", "B", "alone"], "nothing is lost");
        assert_eq!(db.better_copy(CHAT, "A").unwrap().as_deref(), Some("a"));
        assert_eq!(db.better_copy(CHAT, "B").unwrap().as_deref(), Some("b"));
        assert!(!db.copies_unsorted().unwrap());
    }
}
