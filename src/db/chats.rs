//! What the chat list's menu does to the store: clearing and deleting chats, and which groups
//! the account has left.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::db::{Batch, Db};
use crate::model::ChatKind;

/// The newest message of a chat, as WhatsApp's chat actions name the messages they cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Newest {
    pub id: String,
    pub sender: String,
    pub from_me: bool,
    pub ts: i64,
}

impl Db {
    pub fn newest_message(&self, chat: &str) -> Result<Option<Newest>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT id, sender, from_me, ts FROM messages WHERE chat = ?1
                 ORDER BY ts DESC, rowid DESC LIMIT 1",
                [chat],
                |row| {
                    Ok(Newest {
                        id: row.get(0)?,
                        sender: row.get(1)?,
                        from_me: row.get::<_, i64>(2)? != 0,
                        ts: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// The JID the phone's app state last named this chat by, if it has.
    pub fn sync_jid(&self, chat: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .query_row("SELECT sync_jid FROM chats WHERE id = ?1", [chat], |row| {
                row.get(0)
            })
            .optional()?
            .flatten())
    }

    /// The newest `limit` messages others sent in a chat, as (id, sender): the ones a "mark as
    /// read" sends read receipts for.
    pub fn newest_incoming(&self, chat: &str, limit: usize) -> Result<Vec<(String, String)>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, sender FROM messages WHERE chat = ?1 AND from_me = 0 AND deleted = 0
             ORDER BY ts DESC, rowid DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![chat, limit as i64], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}

impl Batch<'_> {
    /// Removes a chat's messages up to `up_to` (Unix seconds, inclusive; `None`: all of them)
    /// with what hangs on them: reactions, receipts, search text, GIFs and sticker sightings.
    /// The chat stays in the list, empty. Returns the ids removed, so their files can go too.
    pub fn clear_chat(&self, chat: &str, up_to: Option<i64>) -> Result<Vec<String>> {
        let bound = up_to.unwrap_or(i64::MAX);
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM messages WHERE chat = ?1 AND ts <= ?2")?;
            let rows = stmt.query_map(params![chat, bound], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if ids.is_empty() {
            return Ok(ids);
        }
        // Each table with the column naming the message.
        for (table, column) in [
            ("reactions", "target"),
            ("receipts", "id"),
            ("search", "id"),
            ("gifs", "id"),
            ("sticker_seen", "id"),
        ] {
            let sql = format!(
                "DELETE FROM {table} WHERE chat = ?1 AND {column} IN
                 (SELECT id FROM messages WHERE chat = ?1 AND ts <= ?2)"
            );
            self.conn.execute(&sql, params![chat, bound])?;
        }
        self.conn.execute(
            "DELETE FROM messages WHERE chat = ?1 AND ts <= ?2",
            params![chat, bound],
        )?;
        // The preview shows what is left, if anything.
        let newest: Option<String> = self
            .conn
            .query_row(
                "SELECT id FROM messages WHERE chat = ?1 ORDER BY ts DESC, rowid DESC LIMIT 1",
                [chat],
                |row| row.get(0),
            )
            .optional()?;
        if newest.is_none() {
            self.conn.execute(
                "UPDATE chats SET preview = '', preview_from_me = 0, preview_id = NULL, unread = 0
                 WHERE id = ?1",
                [chat],
            )?;
        } else {
            self.refresh_preview(chat)?;
        }
        Ok(ids)
    }

    /// Clears a chat (see [`Batch::clear_chat`]) and takes it out of the list, unless messages
    /// newer than `up_to` are left (they arrived after the deletion).
    pub fn delete_chat(&self, chat: &str, up_to: Option<i64>) -> Result<Vec<String>> {
        let ids = self.clear_chat(chat, up_to)?;
        let left: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM messages WHERE chat = ?1 LIMIT 1",
                [chat],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !left {
            self.conn
                .execute("DELETE FROM chats WHERE id = ?1", [chat])?;
        }
        Ok(ids)
    }

    /// Redoes the previews earlier versions could not show. Returns how many.
    pub fn repair_previews(&self) -> Result<usize> {
        let chats: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT id FROM chats WHERE preview LIKE 'Message not supported%' OR preview = ?1",
            )?;
            let unsupported = say!("Message not supported yet: open it on your phone").encode();
            let rows = stmt.query_map([unsupported], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for chat in &chats {
            self.refresh_preview(chat)?;
        }
        Ok(chats.len())
    }

    /// Marks the groups the account is no longer in, given the ones it is in (the server's
    /// list): their menu offers deleting the chat instead of exiting.
    pub fn set_left_groups(&self, participating: &HashSet<String>) -> Result<()> {
        let groups: Vec<String> = {
            let mut stmt = self.conn.prepare("SELECT id FROM chats WHERE kind = ?1")?;
            let rows = stmt.query_map([ChatKind::Group.code()], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for group in groups {
            let left = !participating.contains(&group);
            self.set_left(&group, left)?;
        }
        Ok(())
    }

    pub fn set_sync_jid(&self, chat: &str, jid: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET sync_jid = ?2 WHERE id = ?1",
            params![chat, jid],
        )?;
        Ok(())
    }

    pub fn set_left(&self, chat: &str, left: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE chats SET left_group = ?2 WHERE id = ?1",
            params![chat, left as i64],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::db::Db;
    use crate::db::tests::store;

    #[test]
    fn clearing_keeps_the_chat_and_deleting_takes_it_away() {
        let db = Db::memory().unwrap();
        let chat = "111@s.whatsapp.net";
        store(&db, chat, "A", 100, "first");
        store(&db, chat, "B", 200, "second");
        db.write(|b| b.set_reaction(chat, "B", "1@s.whatsapp.net", "👍"))
            .unwrap();
        let ids = db.write(|b| b.clear_chat(chat, None)).unwrap();
        assert_eq!(ids.len(), 2);
        let reactions: i64 = db
            .lock()
            .query_row("SELECT COUNT(*) FROM reactions", [], |row| row.get(0))
            .unwrap();
        assert_eq!(reactions, 0, "reactions go with their messages");
        assert!(db.messages(chat, None, 10).unwrap().is_empty());
        let row = db.chat(chat).unwrap().expect("a cleared chat stays");
        assert_eq!(row.preview, "");
        assert_eq!(row.unread, 0);

        store(&db, chat, "C", 300, "third");
        db.write(|b| b.delete_chat(chat, None)).unwrap();
        assert!(
            db.chat(chat).unwrap().is_none(),
            "a deleted chat leaves the list"
        );
    }

    #[test]
    fn a_deletion_keeps_what_came_after_it() {
        let db = Db::memory().unwrap();
        let chat = "222@s.whatsapp.net";
        store(&db, chat, "A", 100, "before");
        store(&db, chat, "B", 500, "after");
        let ids = db.write(|b| b.delete_chat(chat, Some(300))).unwrap();
        assert_eq!(ids, vec!["A".to_owned()]);
        let left = db.messages(chat, None, 10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].id, "B");
        assert!(
            db.chat(chat).unwrap().is_some(),
            "newer messages keep the chat"
        );
    }

    #[test]
    fn groups_not_in_the_servers_list_are_left() {
        let db = Db::memory().unwrap();
        let (kept, gone) = ("1@g.us", "2@g.us");
        store(&db, kept, "A", 100, "hi");
        store(&db, gone, "B", 100, "bye");
        let participating = [kept.to_owned()].into_iter().collect();
        db.write(|b| b.set_left_groups(&participating)).unwrap();
        assert!(!db.chat(kept).unwrap().unwrap().left);
        assert!(db.chat(gone).unwrap().unwrap().left);
    }

    #[test]
    fn previews_skip_what_does_not_show() {
        use whatsapp_rust::prelude::MessageField;
        use whatsapp_rust::waproto::whatsapp as wa;
        let db = Db::memory().unwrap();
        let chat = "5@g.us";
        store(&db, chat, "A", 100, "hola");
        let mut album = wa::Message::default();
        album.album_message = MessageField::some(Default::default());
        db.write(|b| {
            b.insert_message(&crate::db::Stored {
                chat,
                id: "B",
                sender: "1@s.whatsapp.net",
                push_name: None,
                from_me: false,
                ts: 200,
                status: crate::model::Status::None,
                raw: Some(&album),
                notice: None,
            })
        })
        .unwrap();
        db.write(|b| {
            b.conn.execute(
                "UPDATE chats SET preview = 'Message not supported yet: open it on your phone'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        assert_eq!(db.write(|b| b.repair_previews()).unwrap(), 1);
        assert_eq!(db.chat(chat).unwrap().unwrap().preview, "hola");
        assert_eq!(db.write(|b| b.repair_previews()).unwrap(), 0);
    }

    #[test]
    fn the_phones_name_for_a_chat_is_kept() {
        let db = Db::memory().unwrap();
        let chat = "444@s.whatsapp.net";
        store(&db, chat, "A", 100, "hi");
        assert_eq!(db.sync_jid(chat).unwrap(), None);
        db.write(|b| b.set_sync_jid(chat, "999@lid")).unwrap();
        assert_eq!(db.sync_jid(chat).unwrap().as_deref(), Some("999@lid"));
        assert_eq!(db.sync_jid("nobody@s.whatsapp.net").unwrap(), None);
    }

    #[test]
    fn the_newest_message_names_the_range() {
        let db = Db::memory().unwrap();
        let chat = "333@s.whatsapp.net";
        store(&db, chat, "OLD", 100, "a");
        store(&db, chat, "NEW", 900, "b");
        let newest = db.newest_message(chat).unwrap().unwrap();
        assert_eq!(
            (newest.id.as_str(), newest.ts, newest.from_me),
            ("NEW", 900, false)
        );
        assert_eq!(db.newest_incoming(chat, 1).unwrap()[0].0, "NEW");
    }
}
