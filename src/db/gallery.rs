//! The media of every chat in the store: photos and videos, documents and links of all chats,
//! page by page in either order and searchable, the messages stored before they were sorted
//! sorted chunk by chunk, and messages deleted for me.

use anyhow::Result;
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Batch, Db, Row, shared_of};
use crate::model::{Body, Message, Shared};

/// Run once the `shared` column exists. The first index walks each kind in time order across
/// chats; the second holds only the messages not sorted yet, so finding them never reads the
/// whole table (and costs nothing once all are sorted).
pub(super) const SCHEMA: &str = "
CREATE INDEX IF NOT EXISTS messages_shared_by_time ON messages (shared, ts) WHERE shared > 0;
CREATE INDEX IF NOT EXISTS messages_unsorted ON messages (ts) WHERE shared IS NULL;
";

/// What narrows the gallery: folded text found in what the messages say, or in the name of
/// their chat or sender (those chats and senders, as stored), or "You".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GalleryFilter {
    /// Folded (see [`crate::search::query`]); empty lists everything.
    pub text: String,
    /// Chats whose name holds the text.
    pub chats: Vec<String>,
    /// Senders whose name holds the text.
    pub senders: Vec<String>,
    /// Our own messages match too.
    pub mine: bool,
}

/// Which end of time a page starts from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    NewestFirst,
    OldestFirst,
}

/// Where a page ended: the last item's time and row, for the next page.
pub type Cursor = (i64, i64);

impl Db {
    /// One page of every chat's media, docs or links that pass `filter`, in `order`: up to
    /// `limit` after `after` (where the last page ended), and where the next page starts
    /// (`None` when this one was the last).
    pub fn gallery_page(
        &self,
        kind: Shared,
        filter: &GalleryFilter,
        order: Order,
        after: Option<Cursor>,
        limit: usize,
    ) -> Result<(Vec<Message>, Option<Cursor>)> {
        let conn = self.lock();
        let mut sql = String::from(
            "SELECT m.id, m.sender, m.push_name, m.from_me, m.ts, m.status, m.deleted, m.notice,
                    m.raw, m.edit, m.chat, m.rowid
             FROM messages m",
        );
        if !filter.text.is_empty() {
            sql.push_str(" LEFT JOIN search s ON s.chat = m.chat AND s.ts = m.ts AND s.id = m.id");
        }
        // The kind is one of a few codes, written out so the partial index is used.
        sql.push_str(&format!(
            " WHERE m.shared > 0 AND m.shared = {} AND m.deleted = 0
             AND m.chat NOT IN (SELECT id FROM chats WHERE locked = 1)",
            kind.code()
        ));
        let mut values: Vec<Value> = Vec::new();
        let (before, direction) = match order {
            Order::NewestFirst => ("<", "DESC"),
            Order::OldestFirst => (">", "ASC"),
        };
        if let Some((ts, rowid)) = after {
            sql.push_str(&format!(
                " AND (m.ts {before} ? OR (m.ts = ? AND m.rowid {before} ?))"
            ));
            values.extend([ts.into(), ts.into(), rowid.into()]);
        }
        if !filter.text.is_empty() {
            let mut any = vec!["instr(s.text, ?) > 0".to_owned()];
            values.push(filter.text.clone().into());
            for (column, list) in [("m.chat", &filter.chats), ("m.sender", &filter.senders)] {
                if !list.is_empty() {
                    let marks = vec!["?"; list.len()].join(", ");
                    any.push(format!("{column} IN ({marks})"));
                    values.extend(list.iter().map(|s| Value::from(s.clone())));
                }
            }
            if filter.mine {
                any.push("m.from_me = 1".to_owned());
            }
            sql.push_str(&format!(" AND ({})", any.join(" OR ")));
        }
        sql.push_str(&format!(
            " ORDER BY m.ts {direction}, m.rowid {direction} LIMIT ?"
        ));
        values.push((limit as i64).into());
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), |row| {
            Ok((
                Row::read(row)?,
                row.get::<_, String>(10)?,
                row.get::<_, i64>(11)?,
            ))
        })?;
        let mut cursor = None;
        let mut read = 0;
        let mut items = Vec::new();
        for (row, chat, rowid) in rows.flatten() {
            read += 1;
            cursor = Some((row.ts, rowid));
            if let Some(message) = row.into_message(&chat)
                // View-once media is never listed (an older version sorted it as media).
                && !matches!(message.body, Body::ViewOnce { .. })
            {
                items.push(message);
            }
        }
        Ok((items, cursor.filter(|_| read >= limit)))
    }

    /// Sorts up to `chunk` of the messages stored before they were sorted into media, docs and
    /// links, newest first, across chats. Returns how many it sorted (0 once none are left).
    pub fn sort_unsorted_chunk(&self, chunk: usize) -> Result<usize> {
        let rows: Vec<(i64, i64, Option<Vec<u8>>)> = {
            let conn = self.lock();
            let mut stmt = conn.prepare_cached(
                "SELECT rowid, deleted, raw FROM messages WHERE shared IS NULL
                 ORDER BY ts DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map([chunk as i64], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            rows.flatten().collect()
        };
        let kinds: Vec<(i64, i64)> = rows
            .iter()
            .map(|(rowid, deleted, raw)| {
                let kind = match raw.as_deref().filter(|_| *deleted == 0) {
                    Some(raw) => wa::Message::decode_from_slice(raw)
                        .ok()
                        .map_or(Shared::Nothing, |message| shared_of(&message)),
                    None => Shared::Nothing,
                };
                (*rowid, kind.code())
            })
            .collect();
        if kinds.is_empty() {
            return Ok(0);
        }
        self.batch(|b| {
            let mut stmt = b
                .conn
                .prepare_cached("UPDATE messages SET shared = ?2 WHERE rowid = ?1")?;
            for (rowid, kind) in &kinds {
                stmt.execute(params![rowid, kind])?;
            }
            Ok(())
        })?;
        Ok(kinds.len())
    }
}

impl Batch<'_> {
    /// Deletes these messages of `chat` here (deleted for me): with their reactions, receipts,
    /// search text, GIF and sticker sightings, star and pin. The chat's preview shows what is
    /// left. Returns the ids that were stored (their better copies' too), so their files can go
    /// too.
    pub fn delete_for_me(&self, chat: &str, ids: &[String]) -> Result<Vec<String>> {
        let mut gone = Vec::new();
        for id in ids {
            if self.delete_rows(chat, id)? {
                gone.push(id.clone());
                let mut stmt = self.conn.prepare_cached(
                    "DELETE FROM copies WHERE chat = ?1 AND parent = ?2 AND NOT EXISTS
                     (SELECT 1 FROM messages m WHERE m.chat = ?1 AND m.id = copies.id)
                     RETURNING id",
                )?;
                let copies = stmt.query_map(params![chat, id], |row| row.get(0))?;
                gone.extend(copies.collect::<rusqlite::Result<Vec<String>>>()?);
            }
        }
        if !gone.is_empty() {
            self.refresh_preview(chat)?;
        }
        Ok(gone)
    }

    /// Deletes a message's row and everything that hangs on it. Whether it was stored.
    pub(super) fn delete_rows(&self, chat: &str, id: &str) -> Result<bool> {
        for (table, column) in [
            ("reactions", "target"),
            ("receipts", "id"),
            ("search", "id"),
            ("gifs", "id"),
            ("sticker_seen", "id"),
            ("starred", "id"),
            ("pins", "target"),
        ] {
            self.conn.execute(
                &format!("DELETE FROM {table} WHERE chat = ?1 AND {column} = ?2"),
                params![chat, id],
            )?;
        }
        Ok(self.conn.execute(
            "DELETE FROM messages WHERE chat = ?1 AND id = ?2",
            params![chat, id],
        )? > 0)
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::waproto::whatsapp as wa;

    use crate::db::gallery::{GalleryFilter, Order};
    use crate::db::tests::store;
    use crate::db::{Db, Stored};
    use crate::model::{Shared, Status};

    fn photo(db: &Db, chat: &str, id: &str, ts: i64, caption: &str) {
        let mut message = wa::Message::default();
        message.image_message = whatsapp_rust::prelude::MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some(caption.to_owned());
            image.mimetype = Some("image/jpeg".to_owned());
            image
        });
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: chat,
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

    fn ids(page: &[crate::model::Message]) -> Vec<&str> {
        page.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn every_chats_media_pages_in_both_orders_and_filters() {
        let db = Db::memory().unwrap();
        photo(&db, "1@s.whatsapp.net", "P1", 10, "beach");
        photo(&db, "2@g.us", "P2", 20, "mountain");
        photo(&db, "3@s.whatsapp.net", "P3", 30, "beach again");
        store(&db, "1@s.whatsapp.net", "T1", 40, "no media here");
        db.index_search(None).unwrap();
        let all = GalleryFilter::default();
        let (page, cursor) = db
            .gallery_page(Shared::Media, &all, Order::NewestFirst, None, 2)
            .unwrap();
        assert_eq!(ids(&page), ["P3", "P2"]);
        assert!(cursor.is_some(), "a full page says where the next starts");
        let (page, last) = db
            .gallery_page(Shared::Media, &all, Order::NewestFirst, cursor, 2)
            .unwrap();
        assert_eq!(ids(&page), ["P1"]);
        assert_eq!(last, None, "the last page has no next");
        let (page, _) = db
            .gallery_page(Shared::Media, &all, Order::OldestFirst, None, 10)
            .unwrap();
        assert_eq!(ids(&page), ["P1", "P2", "P3"]);
        let beach = GalleryFilter {
            text: "beach".to_owned(),
            ..Default::default()
        };
        let (page, _) = db
            .gallery_page(Shared::Media, &beach, Order::NewestFirst, None, 10)
            .unwrap();
        assert_eq!(ids(&page), ["P3", "P1"]);
        // A chat whose name matches brings its media.
        let by_chat = GalleryFilter {
            text: "zzz".to_owned(),
            chats: vec!["2@g.us".to_owned()],
            ..Default::default()
        };
        let (page, _) = db
            .gallery_page(Shared::Media, &by_chat, Order::NewestFirst, None, 10)
            .unwrap();
        assert_eq!(ids(&page), ["P2"]);
    }

    #[test]
    fn unsorted_messages_are_sorted_across_chats() {
        let db = Db::memory().unwrap();
        photo(&db, "1@s.whatsapp.net", "P1", 10, "one");
        store(&db, "2@g.us", "L1", 20, "see https://example.com");
        db.lock_for_tests()
            .execute("UPDATE messages SET shared = NULL", [])
            .unwrap();
        let all = GalleryFilter::default();
        let (page, _) = db
            .gallery_page(Shared::Media, &all, Order::NewestFirst, None, 10)
            .unwrap();
        assert!(page.is_empty());
        assert_eq!(db.sort_unsorted_chunk(1).unwrap(), 1);
        assert_eq!(db.sort_unsorted_chunk(10).unwrap(), 1);
        assert_eq!(db.sort_unsorted_chunk(10).unwrap(), 0);
        let (page, _) = db
            .gallery_page(Shared::Media, &all, Order::NewestFirst, None, 10)
            .unwrap();
        assert_eq!(ids(&page), ["P1"]);
        let (page, _) = db
            .gallery_page(Shared::Link, &all, Order::NewestFirst, None, 10)
            .unwrap();
        assert_eq!(ids(&page), ["L1"]);
    }

    #[test]
    fn deleting_for_me_takes_the_message_and_what_hangs_on_it() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        store(&db, chat, "A", 10, "older");
        store(&db, chat, "B", 20, "newer");
        db.write(|b| {
            b.set_reaction(chat, "B", chat, "👍")?;
            b.set_star(chat, "B", true, 1)
        })
        .unwrap();
        let gone = db
            .write(|b| b.delete_for_me(chat, &["B".to_owned(), "nope".to_owned()]))
            .unwrap();
        assert_eq!(gone, ["B"]);
        assert!(db.message(chat, "B").unwrap().is_none());
        assert!(db.starred_ids(chat).unwrap().is_empty());
        let row = db.chat(chat).unwrap().unwrap();
        assert!(row.preview.contains("older"), "the preview moves back");
    }
}
