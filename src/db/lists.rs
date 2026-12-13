//! Favorites and chat lists in the store (see `crate::lists`): the lists' definitions as the
//! account's app state gives them, which chats each holds, and the ordered favorites. Chats are
//! filed by the store's key at the time; one filed under a LID is found under its number once
//! that is known. Each membership also keeps the JID the phone named the chat by, so taking it
//! out names it the same way.

use anyhow::Result;
use rusqlite::params;

use crate::db::{Batch, Db};
use crate::lists::{ChatList, KIND_FAVORITES};
use crate::model::ChatId;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS lists (
    -- WhatsApp's label id; the rowid is the window's steady key for the list.
    id TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    kind INTEGER,
    predefined INTEGER,
    position INTEGER,
    color INTEGER,
    active INTEGER,
    immutable INTEGER,
    mute_end INTEGER
);
CREATE TABLE IF NOT EXISTS list_chats (
    list TEXT NOT NULL,
    chat TEXT NOT NULL,
    jid TEXT NOT NULL,
    PRIMARY KEY (list, chat)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS favorites (
    chat TEXT PRIMARY KEY,
    jid TEXT NOT NULL,
    position INTEGER NOT NULL
) WITHOUT ROWID;
";

pub(super) const WIPE: &str = "DELETE FROM lists; DELETE FROM list_chats; DELETE FROM favorites;";

fn read_list(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChatList> {
    Ok(ChatList {
        key: row.get(0)?,
        id: row.get(1)?,
        name: row.get(2)?,
        kind: row.get(3)?,
        predefined: row.get(4)?,
        position: row.get(5)?,
        color: row.get(6)?,
        active: row.get::<_, Option<i64>>(7)?.map(|v| v != 0),
        immutable: row.get::<_, Option<i64>>(8)?.map(|v| v != 0),
        mute_end_ms: row.get(9)?,
    })
}

const LIST_COLUMNS: &str =
    "rowid, id, name, kind, predefined, position, color, active, immutable, mute_end";

fn favorites_of(conn: &rusqlite::Connection) -> Result<Vec<(ChatId, String)>> {
    let mut stmt = conn.prepare(
        "SELECT COALESCE(a.pn, f.chat), f.jid FROM favorites f
         LEFT JOIN aliases a ON a.lid = f.chat ORDER BY f.position",
    )?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Db {
    /// Every list the account defines (the phone's own ones too), in the phone's order.
    pub fn lists(&self) -> Result<Vec<ChatList>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!("SELECT {LIST_COLUMNS} FROM lists"))?;
        let rows = stmt.query_map([], read_list)?;
        let mut lists: Vec<ChatList> = rows.collect::<rusqlite::Result<_>>()?;
        crate::lists::sort(&mut lists);
        Ok(lists)
    }

    /// Which chats each list holds: (list id, chat).
    pub fn list_members(&self) -> Result<Vec<(String, ChatId)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT l.list, COALESCE(a.pn, l.chat) FROM list_chats l
             LEFT JOIN aliases a ON a.lid = l.chat",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The favorites in their order: (chat, the JID the phone knows it by).
    pub fn favorites(&self) -> Result<Vec<(ChatId, String)>> {
        favorites_of(&self.lock())
    }

    /// The JID a list's membership names this chat by, if it holds it.
    pub fn list_member_jid(&self, list: &str, chat: &str) -> Result<Option<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT l.jid FROM list_chats l LEFT JOIN aliases a ON a.lid = l.chat
             WHERE l.list = ?1 AND COALESCE(a.pn, l.chat) = ?2",
        )?;
        let mut rows = stmt.query_map(params![list, chat], |row| row.get(0))?;
        Ok(rows.next().transpose()?)
    }
}

impl Batch<'_> {
    /// Adds a list or replaces its definition, keeping its key.
    pub fn upsert_list(&self, list: &ChatList) -> Result<()> {
        self.conn.execute(
            "INSERT INTO lists (id, name, kind, predefined, position, color, active, immutable,
                                mute_end)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                 name = CASE WHEN excluded.name = '' THEN lists.name ELSE excluded.name END,
                 kind = excluded.kind, predefined = excluded.predefined,
                 position = excluded.position, color = excluded.color, active = excluded.active,
                 immutable = excluded.immutable, mute_end = excluded.mute_end",
            params![
                list.id,
                list.name,
                list.kind,
                list.predefined,
                list.position,
                list.color,
                list.active.map(i64::from),
                list.immutable.map(i64::from),
                list.mute_end_ms,
            ],
        )?;
        Ok(())
    }

    pub fn rename_list(&self, id: &str, name: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE lists SET name = ?2 WHERE id = ?1",
            params![id, name],
        )?;
        Ok(())
    }

    /// Forgets a list and which chats it held (the chats themselves stay).
    pub fn delete_list(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM lists WHERE id = ?1", [id])?;
        self.conn
            .execute("DELETE FROM list_chats WHERE list = ?1", [id])?;
        Ok(())
    }

    /// Puts a chat in a list or takes it out. `jid` is how the phone names the chat.
    pub fn set_list_member(&self, list: &str, chat: &str, jid: &str, member: bool) -> Result<()> {
        if member {
            self.conn.execute(
                "INSERT INTO list_chats (list, chat, jid) VALUES (?1, ?2, ?3)
                 ON CONFLICT(list, chat) DO UPDATE SET jid = excluded.jid",
                params![list, chat, jid],
            )?;
        } else {
            // Filed under the chat's key, under the JID it was named by, or under its LID.
            self.conn.execute(
                "DELETE FROM list_chats WHERE list = ?1 AND (chat = ?2 OR jid = ?3
                    OR chat IN (SELECT lid FROM aliases WHERE pn = ?2))",
                params![list, chat, jid],
            )?;
        }
        Ok(())
    }

    /// Replaces every list and membership with the account's full picture of them. Lists that
    /// stay keep their keys.
    pub fn replace_lists(
        &self,
        lists: &[ChatList],
        members: &[(String, ChatId, String)],
    ) -> Result<()> {
        let keep: std::collections::HashSet<&str> = lists.iter().map(|l| l.id.as_str()).collect();
        let existing: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT id FROM lists")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in existing.iter().filter(|id| !keep.contains(id.as_str())) {
            self.conn.execute("DELETE FROM lists WHERE id = ?1", [id])?;
        }
        for list in lists {
            self.upsert_list(list)?;
        }
        self.conn.execute("DELETE FROM list_chats", [])?;
        for (list, chat, jid) in members {
            self.set_list_member(list, chat, jid, true)?;
        }
        Ok(())
    }

    pub fn favorites(&self) -> Result<Vec<(ChatId, String)>> {
        favorites_of(self.conn)
    }

    /// Replaces the favorites with these, in this order: (chat, JID the phone knows it by).
    pub fn set_favorites(&self, favorites: &[(ChatId, String)]) -> Result<()> {
        self.conn.execute("DELETE FROM favorites", [])?;
        for (position, (chat, jid)) in favorites.iter().enumerate() {
            self.conn.execute(
                "INSERT OR IGNORE INTO favorites (chat, jid, position) VALUES (?1, ?2, ?3)",
                params![chat, jid, position as i64],
            )?;
        }
        Ok(())
    }

    /// The ids of the phone's own Favorites lists.
    pub fn favorite_lists(&self) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM lists WHERE kind = ?1")?;
        let rows = stmt.query_map([KIND_FAVORITES], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lists::KIND_CUSTOM;

    #[test]
    fn a_list_keeps_its_key_through_changes_and_a_full_replace() {
        let db = Db::memory().unwrap();
        db.write(|b| {
            b.upsert_list(&ChatList::custom("2", "Work", Some(1)))?;
            b.upsert_list(&ChatList::custom("3", "Family", Some(0)))
        })
        .unwrap();
        let before = db.lists().unwrap();
        assert_eq!(
            before.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(),
            ["Family", "Work"]
        );
        let work = before.iter().find(|l| l.id == "2").unwrap().key;
        // A definition without a name keeps the old one.
        let mut nameless = ChatList::custom("2", "", Some(1));
        nameless.color = Some(4);
        db.write(|b| b.upsert_list(&nameless)).unwrap();
        let mut renamed = ChatList::custom("2", "Office", Some(1));
        renamed.kind = Some(KIND_CUSTOM);
        db.write(|b| {
            b.replace_lists(
                &[renamed.clone()],
                &[("2".to_owned(), "1@g.us".to_owned(), "1@g.us".to_owned())],
            )
        })
        .unwrap();
        let after = db.lists().unwrap();
        assert_eq!(after.len(), 1, "a list the account no longer has goes");
        assert_eq!(after[0].key, work);
        assert_eq!(after[0].name, "Office");
        assert_eq!(
            db.list_members().unwrap(),
            [("2".to_owned(), "1@g.us".to_owned())]
        );
    }

    #[test]
    fn members_filed_under_a_lid_count_for_the_number() {
        let db = Db::memory().unwrap();
        let (lid, pn) = ("77@lid", "5491100000001@s.whatsapp.net");
        db.write(|b| {
            b.set_list_member("2", lid, lid, true)?;
            b.set_favorites(&[(lid.to_owned(), lid.to_owned())])?;
            b.set_alias(lid, pn)
        })
        .unwrap();
        assert_eq!(
            db.list_members().unwrap(),
            [("2".to_owned(), pn.to_owned())]
        );
        assert_eq!(db.favorites().unwrap(), [(pn.to_owned(), lid.to_owned())]);
        assert_eq!(db.list_member_jid("2", pn).unwrap().as_deref(), Some(lid));
        // Taking the number out takes out the membership filed under the LID.
        db.write(|b| b.set_list_member("2", pn, pn, false)).unwrap();
        assert!(db.list_members().unwrap().is_empty());
    }

    #[test]
    fn favorites_keep_their_order() {
        let db = Db::memory().unwrap();
        let favorites: Vec<(String, String)> = ["c", "a", "b"]
            .iter()
            .map(|c| (c.to_string(), format!("{c}-jid")))
            .collect();
        db.write(|b| b.set_favorites(&favorites)).unwrap();
        assert_eq!(db.favorites().unwrap(), favorites);
        db.write(|b| b.set_favorites(&[])).unwrap();
        assert!(db.favorites().unwrap().is_empty());
    }

    #[test]
    fn deleting_a_list_forgets_its_chats() {
        let db = Db::memory().unwrap();
        db.write(|b| {
            b.upsert_list(&ChatList::custom("2", "Work", None))?;
            b.set_list_member("2", "1@g.us", "1@g.us", true)?;
            b.set_list_member("9", "1@g.us", "1@g.us", true)?;
            b.delete_list("2")
        })
        .unwrap();
        assert!(db.lists().unwrap().is_empty());
        assert_eq!(
            db.list_members().unwrap(),
            [("9".to_owned(), "1@g.us".to_owned())]
        );
    }
}
