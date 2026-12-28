//! Starred messages in the store: the newest star or unstar of each message, apart from the
//! messages so a star synced before its message arrived (app state comes before history) is
//! kept, and an older change arriving later never undoes a newer one.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::params;

use crate::db::{Batch, Db, Row};
use crate::model::Message;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS starred (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    -- 0 after an unstar: kept so an older star arriving later stays undone.
    starred INTEGER NOT NULL,
    -- Unix milliseconds of the change; the newest wins. History sync's stars have 0.
    at INTEGER NOT NULL,
    PRIMARY KEY (chat, id)
) WITHOUT ROWID;
";

pub(super) const WIPE: &str = "DELETE FROM starred;";

/// The chat a star is filed under as chats are stored: a LID's number when it is known.
const STORED_CHAT: &str = "COALESCE((SELECT pn FROM aliases WHERE lid = s.chat), s.chat)";

/// The most starred messages the list reads at once.
pub const MOST: usize = 2000;

impl Db {
    /// The starred messages' ids in a chat (filed under its number or its LID).
    pub fn starred_ids(&self, chat: &str) -> Result<HashSet<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id FROM starred
             WHERE (chat = ?1 OR chat IN (SELECT lid FROM aliases WHERE pn = ?1)) AND starred = 1",
        )?;
        let rows = stmt.query_map([chat], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The starred messages still stored, newest first: every chat's, or `chat`'s alone.
    pub fn starred(&self, chat: Option<&str>) -> Result<Vec<Message>> {
        let conn = self.lock();
        let mut sql = format!(
            "SELECT m.id, m.sender, m.push_name, m.from_me, m.ts, m.status, m.deleted, m.notice,
                    m.raw, m.edit, m.chat
             FROM starred s
             JOIN messages m ON m.chat = {STORED_CHAT} AND m.id = s.id
             WHERE s.starred = 1 AND m.deleted = 0"
        );
        match chat {
            Some(_) => sql.push_str(" AND m.chat = ?1"),
            None => sql.push_str(" AND m.chat NOT IN (SELECT id FROM chats WHERE locked = 1)"),
        }
        sql.push_str(&format!(" ORDER BY m.ts DESC, m.rowid DESC LIMIT {MOST}"));
        let mut stmt = conn.prepare(&sql)?;
        let read = |row: &rusqlite::Row<'_>| Ok((Row::read(row)?, row.get::<_, String>(10)?));
        let rows: Vec<(Row, String)> = match chat {
            Some(chat) => stmt.query_map([chat], read)?.flatten().collect(),
            None => stmt.query_map([], read)?.flatten().collect(),
        };
        let mut seen = HashSet::new();
        Ok(rows
            .into_iter()
            .filter_map(|(row, chat)| row.into_message(&chat))
            // The same message filed under both of a chat's ids counts once.
            .filter(|m| seen.insert((m.chat.clone(), m.id.clone())))
            .collect())
    }
}

impl Batch<'_> {
    /// Stars or unstars a message, unless a newer change is already stored. Returns whether
    /// anything changed.
    pub fn set_star(&self, chat: &str, id: &str, starred: bool, at: i64) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT INTO starred (chat, id, starred, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chat, id) DO UPDATE SET starred = excluded.starred, at = excluded.at
             WHERE excluded.at >= starred.at AND excluded.starred <> starred.starred",
            params![chat, id, starred as i64, at],
        )?;
        Ok(changed > 0)
    }

    /// A star history sync names (its message is starred): kept unless any change is stored.
    pub fn star_from_history(&self, chat: &str, id: &str) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT OR IGNORE INTO starred (chat, id, starred, at) VALUES (?1, ?2, 1, 0)",
            params![chat, id],
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use crate::db::Db;
    use crate::db::tests::store;

    #[test]
    fn the_newest_change_wins_and_lists_newest_first() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        store(&db, chat, "A", 10, "first");
        store(&db, chat, "B", 20, "second");
        store(&db, "2@g.us", "C", 30, "third");
        db.write(|b| {
            assert!(b.set_star(chat, "A", true, 1_000)?);
            assert!(b.set_star(chat, "B", true, 1_000)?);
            assert!(b.set_star("2@g.us", "C", true, 1_000)?);
            // An older unstar arriving later changes nothing.
            assert!(!b.set_star(chat, "A", false, 500)?);
            // The same state again changes nothing either.
            assert!(!b.set_star(chat, "A", true, 2_000)?);
            Ok(())
        })
        .unwrap();
        let ids: Vec<String> = db
            .starred(None)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, ["C", "B", "A"]);
        assert_eq!(db.starred(Some(chat)).unwrap().len(), 2);
        db.write(|b| b.set_star(chat, "B", false, 3_000)).unwrap();
        assert_eq!(
            db.starred_ids(chat).unwrap(),
            std::collections::HashSet::from(["A".to_owned()])
        );
        // History never undoes a change made since, and stars what has none.
        db.write(|b| {
            assert!(!b.star_from_history(chat, "B")?);
            assert!(b.star_from_history(chat, "Z")?);
            Ok(())
        })
        .unwrap();
        assert!(!db.starred_ids(chat).unwrap().contains("B"));
    }

    #[test]
    fn stars_filed_under_a_lid_find_the_chat_stored_under_its_number() {
        let db = Db::memory().unwrap();
        let pn = "1@s.whatsapp.net";
        store(&db, pn, "A", 10, "hello");
        db.write(|b| {
            b.set_alias("99@lid", pn)?;
            b.set_star("99@lid", "A", true, 1)
        })
        .unwrap();
        assert!(db.starred_ids(pn).unwrap().contains("A"));
        let found = db.starred(None).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].chat, pn);
    }
}
