//! What the chat list's menu does to the store: clearing and deleting chats, and which groups
//! the account has left.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::db::{Batch, ChatFlag, Db};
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
    /// The chat's newest message as the phone counts them: a photo's better copy is one too.
    pub fn newest_message(&self, chat: &str) -> Result<Option<Newest>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT * FROM (SELECT id, sender, from_me, ts FROM messages WHERE chat = ?1
                                ORDER BY ts DESC, rowid DESC LIMIT 1)
                 UNION ALL
                 SELECT * FROM (SELECT id, sender, from_me, ts FROM copies WHERE chat = ?1
                                ORDER BY ts DESC LIMIT 1)
                 ORDER BY ts DESC LIMIT 1",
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

    /// The time of the newest of these messages stored in a chat.
    pub fn newest_of(&self, chat: &str, ids: &[String]) -> Result<Option<i64>> {
        let conn = self.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT ts FROM messages WHERE chat = ?1 AND id = ?2
             UNION ALL SELECT ts FROM copies WHERE chat = ?1 AND id = ?2",
        )?;
        let mut newest = None;
        for id in ids {
            let ts: Option<i64> = stmt
                .query_row(params![chat, id], |row| row.get(0))
                .optional()?;
            newest = newest.max(ts);
        }
        Ok(newest)
    }

    /// The key a chat is stored by when it may not be `chat`: one whose number was learnt after
    /// it was filed under its LID, or that the account's app state names by another address.
    pub fn stored_chat(&self, chat: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT id FROM chats
                 WHERE id = ?1 OR sync_jid = ?1 OR id IN (SELECT lid FROM aliases WHERE pn = ?1)
                 ORDER BY id = ?1 DESC, last_ts DESC LIMIT 1",
                [chat],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// The time our next message to a chat gets: now, by the server's clock, but never before
    /// what the chat already shows (someone else's, stamped by the server a moment ago).
    pub fn next_time(&self, chat: &str, now: i64) -> Result<i64> {
        /// A message further ahead than this has a wrong clock: it is not waited for.
        const AHEAD: i64 = 60;
        let newest: Option<i64> = self.lock().query_row(
            "SELECT MAX(ts) FROM messages WHERE chat = ?1 AND ts <= ?2",
            params![chat, now + AHEAD],
            |row| row.get(0),
        )?;
        Ok(newest.map_or(now, |newest| newest.max(now)))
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

/// How late this computer's clock may have stamped our own messages (the phone goes by the
/// server's): one this close after a chat's deletion was deleted with it.
const OUR_CLOCK: i64 = 10;

/// The messages (or copies) of a chat (?1) a removal up to ?2 covers.
const COVERED: &str = "chat = ?1 AND (ts <= ?2 OR (from_me = 1 AND ts <= ?3))";

impl Batch<'_> {
    /// Removes a chat's messages up to `up_to` (Unix seconds, inclusive; `None`: all of them)
    /// with what hangs on them: reactions, receipts, search text, GIFs and sticker sightings.
    /// The chat stays in the list, empty. Returns the ids removed, so their files can go too.
    pub fn clear_chat(&self, chat: &str, up_to: Option<i64>) -> Result<Vec<String>> {
        let bound = up_to.unwrap_or(i64::MAX);
        let ours = bound.saturating_add(OUR_CLOCK);
        let mut ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare(&format!("SELECT id FROM messages WHERE {COVERED}"))?;
            let rows = stmt.query_map(params![chat, bound, ours], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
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
                 (SELECT id FROM messages WHERE {COVERED})"
            );
            self.conn.execute(&sql, params![chat, bound, ours])?;
        }
        self.conn.execute(
            &format!("DELETE FROM messages WHERE {COVERED}"),
            params![chat, bound, ours],
        )?;
        // The better copies go with the photos they are of, also one a moment newer; one whose
        // photo is not known goes by its own time.
        let copies: Vec<String> = {
            let mut stmt = self.conn.prepare(&format!(
                "DELETE FROM copies WHERE chat = ?1 AND CASE parent WHEN '' THEN {COVERED}
                 ELSE NOT EXISTS (SELECT 1 FROM messages m WHERE m.chat = ?1
                                  AND (m.id = copies.parent OR m.id = copies.id)) END
                 RETURNING id"
            ))?;
            let rows = stmt.query_map(params![chat, bound, ours], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        ids.extend(copies);
        if ids.is_empty() {
            return Ok(ids);
        }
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
    /// newer than `up_to` are left (they arrived after the deletion). A notice is not one: this
    /// computer writes some the phone never had.
    pub fn delete_chat(&self, chat: &str, up_to: Option<i64>) -> Result<Vec<String>> {
        let mut ids = self.clear_chat(chat, up_to)?;
        let left: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM messages WHERE chat = ?1 AND notice IS NULL LIMIT 1",
                [chat],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if !left {
            ids.extend(self.clear_chat(chat, None)?);
            // A locked chat stays locked: its next message must not list it.
            self.conn
                .execute("DELETE FROM chats WHERE id = ?1 AND locked = 0", [chat])?;
            self.conn.execute(
                "UPDATE chats SET last_ts = 0, pinned = 0, archived = 0 WHERE id = ?1",
                [chat],
            )?;
        }
        Ok(ids)
    }

    /// Moves a message of ours to the time the server took it at, as the phone shows it.
    /// Whether it moved.
    pub fn set_time(&self, chat: &str, id: &str, ts: i64) -> Result<bool> {
        // The search text is filed by time too.
        self.conn.execute(
            "UPDATE OR REPLACE search SET ts = ?3 WHERE chat = ?1 AND id = ?2
             AND ts = (SELECT ts FROM messages WHERE chat = ?1 AND id = ?2 AND from_me = 1)",
            params![chat, id, ts],
        )?;
        let moved = self.conn.execute(
            "UPDATE messages SET ts = ?3 WHERE chat = ?1 AND id = ?2 AND ts != ?3 AND from_me = 1",
            params![chat, id, ts],
        )? > 0;
        if moved {
            self.conn.execute(
                "UPDATE chats SET last_ts = (SELECT MAX(ts) FROM messages WHERE chat = ?1)
                 WHERE id = ?1",
                [chat],
            )?;
            self.refresh_preview(chat)?;
        }
        Ok(moved)
    }

    /// Mutes a whole community until `until` (0: not muted, -1: always).
    pub fn mute_community(&self, community: &str, until: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO communities (jid, muted_until) VALUES (?1, ?2)
             ON CONFLICT(jid) DO UPDATE SET muted_until = excluded.muted_until",
            params![community, until],
        )?;
        Ok(())
    }

    /// Unmutes one chat. A group of a muted community: the others stay muted, each on its own.
    pub fn unmute(&self, chat: &str) -> Result<()> {
        let community: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT p.jid, p.muted_until FROM chats c JOIN communities p ON p.jid = c.community
                 WHERE c.id = ?1 AND p.muted_until != 0",
                [chat],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((community, until)) = community {
            self.conn.execute(
                "UPDATE chats SET muted_until = ?2
                 WHERE community = ?1 AND muted_until != -1 AND (?2 = -1 OR muted_until < ?2)",
                params![community, until],
            )?;
            self.mute_community(&community, 0)?;
        }
        self.set_chat_flag(chat, ChatFlag::MutedUntil, 0)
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
    use crate::db::tests::store;
    use crate::db::{Db, Stored};
    use crate::model::Status;

    /// A text of ours.
    fn ours(db: &Db, chat: &str, id: &str, ts: i64) {
        use whatsapp_rust::prelude::MessageBuilderExt;
        let message = whatsapp_rust::waproto::whatsapp::Message::text("ours");
        put(db, chat, id, ts, true, Some(&message), None);
    }

    fn notice(db: &Db, chat: &str, id: &str, ts: i64) {
        put(
            db,
            chat,
            id,
            ts,
            false,
            None,
            Some("Disappearing messages are on"),
        );
    }

    fn put(
        db: &Db,
        chat: &str,
        id: &str,
        ts: i64,
        from_me: bool,
        raw: Option<&whatsapp_rust::waproto::whatsapp::Message>,
        notice: Option<&str>,
    ) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: chat,
                push_name: None,
                from_me,
                ts,
                status: Status::None,
                raw,
                notice,
            })
        })
        .unwrap();
    }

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
    fn a_deletion_takes_what_only_this_computer_dates_later() {
        let db = Db::memory().unwrap();
        let chat = "222@s.whatsapp.net";
        store(&db, chat, "A", 100, "theirs");
        // Ours, stamped three seconds late by this computer's clock.
        ours(&db, chat, "B", 103);
        notice(&db, chat, "C", 400);
        let ids = db.write(|b| b.delete_chat(chat, Some(100))).unwrap();
        assert_eq!(ids.len(), 3, "a notice alone does not keep a chat");
        assert!(db.chat(chat).unwrap().is_none());

        ours(&db, chat, "D", 200);
        db.write(|b| b.delete_chat(chat, Some(100))).unwrap();
        assert!(
            db.chat(chat).unwrap().is_some(),
            "written after the deletion"
        );
    }

    #[test]
    fn a_locked_chat_is_kept_out_of_what_shows_every_chat() {
        use crate::db::ChatFlag;
        use crate::db::gallery::{GalleryFilter, Order};
        use crate::model::Shared;
        let db = Db::memory().unwrap();
        let chat = "222@s.whatsapp.net";
        // The account may say it before the chat's first message is here.
        db.write(|b| b.set_chat_flag(chat, ChatFlag::Locked, 1))
            .unwrap();
        assert!(db.chat(chat).unwrap().is_none(), "nothing to list yet");
        store(&db, chat, "A", 100, "https://example.com");
        assert!(db.chat(chat).unwrap().unwrap().locked);
        let links = |db: &Db| {
            let filter = GalleryFilter::default();
            db.gallery_page(Shared::Link, &filter, Order::NewestFirst, None, 10)
                .unwrap()
                .0
                .len()
        };
        assert_eq!(links(&db), 0);
        // History never unlocks one: the account says that on its own.
        db.write(|b| {
            b.upsert_chat(&crate::db::ChatMeta {
                id: chat.to_owned(),
                last_ts: 100,
                ..Default::default()
            })
        })
        .unwrap();
        assert!(db.chat(chat).unwrap().unwrap().locked);
        db.write(|b| b.delete_chat(chat, None)).unwrap();
        assert!(db.chat(chat).unwrap().is_none());
        store(&db, chat, "B", 200, "https://example.com");
        assert!(db.chat(chat).unwrap().unwrap().locked, "still locked");
        db.write(|b| b.set_chat_flag(chat, ChatFlag::Locked, 0))
            .unwrap();
        assert_eq!(links(&db), 1);
    }

    #[test]
    fn a_quote_never_shows_what_another_chat_says() {
        use whatsapp_rust::prelude::{MessageBuilderExt, MessageExt};
        use whatsapp_rust::waproto::whatsapp as wa;
        let db = Db::memory().unwrap();
        let (group, chat) = ("120363000000000099@g.us", "222@s.whatsapp.net");
        store(&db, group, "SECRET", 100, "the surprise is on Friday");
        store(&db, chat, "HERE", 101, "see you there");
        // Whoever writes names any message and says nothing of what it says.
        let quoting = |id: &str, from: Option<&str>| {
            let mut context = wa::ContextInfo::default();
            context.stanza_id = Some(id.to_owned());
            context.participant = Some(chat.to_owned());
            context.remote_jid = from.map(str::to_owned);
            let mut message = wa::Message::text("look");
            message.set_context_info(context);
            message
        };
        for (ts, id, message) in [
            (102, "ACROSS", quoting("SECRET", Some(group))),
            (103, "ITS_OWN", quoting("HERE", None)),
        ] {
            db.write(|b| {
                b.insert_message(&crate::db::Stored {
                    chat,
                    id,
                    sender: chat,
                    push_name: None,
                    from_me: false,
                    ts,
                    status: crate::model::Status::None,
                    raw: Some(&message),
                    notice: None,
                })
            })
            .unwrap();
        }
        let shown = |id: &str| {
            let message = db.message(chat, id).unwrap().expect("stored");
            message.quote.expect("a quote").summary
        };
        assert!(!shown("ACROSS").contains("surprise"), "{}", shown("ACROSS"));
        assert!(shown("ITS_OWN").contains("see you there"));
    }

    #[test]
    fn a_muted_community_mutes_its_groups_the_new_ones_too() {
        use crate::db::ChatFlag;
        let db = Db::memory().unwrap();
        let (community, now) = ("1@g.us", 1_000);
        let join = |id: &str| {
            store(&db, id, "A", 100, "hi");
            db.write(|b| b.set_community(id, Some(community))).unwrap();
        };
        let muted = |id: &str| db.chat(id).unwrap().unwrap().is_muted(now);
        join("10@g.us");
        db.write(|b| b.set_chat_flag("10@g.us", ChatFlag::MutedUntil, 5_000))
            .unwrap();
        db.write(|b| b.mute_community(community, 9_000)).unwrap();
        join("11@g.us");
        join("12@g.us");
        store(&db, "13@g.us", "A", 100, "another community's");
        assert!(muted("10@g.us") && muted("11@g.us") && muted("12@g.us"));
        assert!(!muted("13@g.us"));
        assert!(!db.chat("11@g.us").unwrap().unwrap().is_muted(9_500));
        // One of them unmuted: the others stay as they were.
        db.write(|b| b.unmute("11@g.us")).unwrap();
        assert!(!muted("11@g.us"));
        assert!(muted("10@g.us") && muted("12@g.us"));
        assert_eq!(db.chat("10@g.us").unwrap().unwrap().muted_until, 9_000);
    }

    #[test]
    fn our_messages_go_by_the_servers_time() {
        let db = Db::memory().unwrap();
        let chat = "222@s.whatsapp.net";
        store(&db, chat, "A", 100, "theirs");
        // A clock behind the server's: ours still goes after what is on screen.
        assert_eq!(db.next_time(chat, 98).unwrap(), 100);
        assert_eq!(db.next_time(chat, 105).unwrap(), 105);
        store(&db, chat, "WRONG", 9_000, "from a phone with a wrong clock");
        assert_eq!(db.next_time(chat, 105).unwrap(), 105);

        // A clock ahead: theirs came while ours was on its way, and the server says which first.
        let db = Db::memory().unwrap();
        ours(&db, chat, "MINE", 106);
        store(&db, chat, "THEIRS", 104, "sent before");
        let order = |db: &Db| -> Vec<String> {
            let messages = db.messages(chat, None, 10).unwrap();
            messages.into_iter().map(|m| m.id).collect()
        };
        assert_eq!(order(&db), ["THEIRS", "MINE"]);
        assert!(db.write(|b| b.set_time(chat, "MINE", 103)).unwrap());
        assert_eq!(order(&db), ["MINE", "THEIRS"]);
        let row = db.chat(chat).unwrap().unwrap();
        assert_eq!((row.last_ts, row.preview.as_str()), (104, "sent before"));
        assert_eq!(db.search(chat, "ours", None, 10).unwrap().len(), 1);
        assert!(
            !db.write(|b| b.set_time(chat, "THEIRS", 1)).unwrap(),
            "only ours"
        );
        assert_eq!(db.search(chat, "before", None, 10).unwrap().len(), 1);
    }

    #[test]
    fn a_chat_filed_by_another_address_is_found() {
        let db = Db::memory().unwrap();
        let (pn, lid) = ("222@s.whatsapp.net", "999@lid");
        store(&db, pn, "A", 100, "hi");
        assert_eq!(db.stored_chat(lid).unwrap(), None);
        db.write(|b| b.set_sync_jid(pn, lid)).unwrap();
        assert_eq!(db.stored_chat(lid).unwrap().as_deref(), Some(pn));
        assert_eq!(db.stored_chat(pn).unwrap().as_deref(), Some(pn));
        assert_eq!(
            db.newest_of(pn, &["A".to_owned(), "?".to_owned()]).unwrap(),
            Some(100)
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
