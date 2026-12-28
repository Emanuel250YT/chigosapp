//! The business tools in the store (see `crate::business`): whether the account is a business
//! account, its quick replies as the account's app state gives them, and which stored messages
//! are orders. Orders are found by looking through the messages once, then only through those
//! stored since (a watermark on the messages' rowid).

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::business::{Order, QuickReply};
use crate::db::{Batch, Db};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS business (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS quick_replies (
    -- WhatsApp's id: the app-state index key.
    id TEXT PRIMARY KEY,
    shortcut TEXT NOT NULL,
    message TEXT NOT NULL,
    -- One keyword per line.
    keywords TEXT NOT NULL DEFAULT '',
    count INTEGER NOT NULL DEFAULT 0,
    -- Unix seconds of the change kept; an older one arriving later is ignored.
    ts INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS orders (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (chat, id)
) WITHOUT ROWID;
";

pub(super) const WIPE: &str =
    "DELETE FROM business; DELETE FROM quick_replies; DELETE FROM orders;";

/// Rowids looked through at a time while finding orders, so other work gets the store between.
const ORDER_CHUNK: i64 = 20_000;

impl Db {
    /// Whether the account is a business account, as last asked; `None` before that.
    pub fn business_account(&self) -> Result<Option<bool>> {
        let conn = self.lock();
        let value: Option<String> = conn
            .query_row(
                "SELECT value FROM business WHERE key = 'account'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.map(|v| v == "business"))
    }

    /// Every quick reply, by shortcut.
    pub fn quick_replies(&self) -> Result<Vec<QuickReply>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, shortcut, message, keywords, count FROM quick_replies
             ORDER BY shortcut COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |row| {
            let keywords: String = row.get(3)?;
            Ok(QuickReply {
                id: row.get(0)?,
                shortcut: row.get(1)?,
                message: row.get(2)?,
                keywords: keywords
                    .lines()
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned)
                    .collect(),
                count: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The order messages in the store, newest first, but for the chats locked on the phone:
    /// messages stored since the last look are looked through first.
    pub fn orders(&self) -> Result<Vec<Order>> {
        self.find_orders()?;
        let rows: Vec<(String, String, i64, bool, Vec<u8>)> = {
            let conn = self.lock();
            // A chat filed under a LID moves to its number once that is known.
            let mut stmt = conn.prepare(
                "SELECT m.chat, m.id, m.ts, m.from_me, m.raw FROM orders o
                 JOIN messages m ON m.id = o.id
                   AND m.chat IN (o.chat, (SELECT pn FROM aliases WHERE lid = o.chat))
                 WHERE m.raw IS NOT NULL AND m.deleted = 0
                   AND m.chat NOT IN (SELECT id FROM chats WHERE locked = 1)
                 ORDER BY m.ts DESC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get::<_, i64>(3)? != 0,
                    row.get(4)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        Ok(rows
            .into_iter()
            .filter_map(|(chat, id, ts, from_me, raw)| {
                let message = wa::Message::decode_from_slice(&raw).ok()?;
                crate::business::order_of(&chat, &id, ts, from_me, &message)
            })
            .collect())
    }

    /// Looks through the messages stored since the last look for orders.
    fn find_orders(&self) -> Result<usize> {
        let (mut above, newest) = {
            let conn = self.lock();
            let above: i64 = conn
                .query_row(
                    "SELECT value FROM business WHERE key = 'orders_scanned'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()?
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let newest: i64 =
                conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages", [], |row| {
                    row.get(0)
                })?;
            (above, newest)
        };
        let mut found = 0;
        while above < newest {
            let upto = above.saturating_add(ORDER_CHUNK).min(newest);
            // An `orderMessage` is field 38 of a message, so its tag is the bytes 0xB2 0x02:
            // only rows that hold them are decoded.
            let rows: Vec<(String, String, Vec<u8>)> = {
                let conn = self.lock();
                let mut stmt = conn.prepare_cached(
                    "SELECT chat, id, raw FROM messages
                     WHERE rowid > ?1 AND rowid <= ?2 AND raw IS NOT NULL
                       AND instr(raw, X'B202') > 0",
                )?;
                let rows = stmt.query_map(params![above, upto], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?;
                rows.collect::<rusqlite::Result<_>>()?
            };
            let orders: Vec<(String, String)> = rows
                .into_iter()
                .filter(|(_, _, raw)| {
                    wa::Message::decode_from_slice(raw)
                        .ok()
                        .is_some_and(|m| crate::business::order_in(&m).is_some())
                })
                .map(|(chat, id, _)| (chat, id))
                .collect();
            found += orders.len();
            self.batch(|b| {
                for (chat, id) in &orders {
                    b.conn.execute(
                        "INSERT OR IGNORE INTO orders (chat, id) VALUES (?1, ?2)",
                        params![chat, id],
                    )?;
                }
                b.set_business_value("orders_scanned", &upto.to_string())
            })?;
            above = upto;
        }
        Ok(found)
    }
}

impl Batch<'_> {
    fn set_business_value(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO business (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn set_business_account(&self, business: bool) -> Result<()> {
        self.set_business_value("account", if business { "business" } else { "personal" })
    }

    /// Keeps a quick reply, unless a newer change of it is kept already.
    pub fn upsert_quick_reply(&self, reply: &QuickReply, ts: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO quick_replies (id, shortcut, message, keywords, count, ts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
                 shortcut = excluded.shortcut, message = excluded.message,
                 keywords = excluded.keywords, count = excluded.count, ts = excluded.ts
             WHERE excluded.ts >= quick_replies.ts",
            params![
                reply.id,
                reply.shortcut,
                reply.message,
                reply.keywords.join("\n"),
                reply.count,
                ts
            ],
        )?;
        Ok(())
    }

    /// Forgets a quick reply, unless it changed after `ts`.
    pub fn delete_quick_reply(&self, id: &str, ts: i64) -> Result<()> {
        self.conn.execute(
            "DELETE FROM quick_replies WHERE id = ?1 AND ts <= ?2",
            params![id, ts],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};
    use whatsapp_rust::waproto::whatsapp as wa;

    use crate::business::QuickReply;
    use crate::db::{Db, Stored};
    use crate::model::Status;

    fn store(db: &Db, chat: &str, id: &str, ts: i64, message: &wa::Message) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: chat,
                push_name: None,
                from_me: false,
                ts,
                status: Status::None,
                raw: Some(message),
                notice: None,
            })?;
            Ok(())
        })
        .unwrap();
    }

    fn order(items: i32) -> wa::Message {
        let mut message = wa::Message::default();
        message.order_message = MessageField::some({
            let mut order = wa::message::OrderMessage::default();
            order.order_id = Some(format!("order-{items}"));
            order.item_count = Some(items);
            order
        });
        message
    }

    #[test]
    fn orders_are_found_once_and_then_only_in_new_messages() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        store(&db, chat, "A", 1, &wa::Message::text("hello"));
        store(&db, chat, "B", 2, &order(2));
        let found = db.orders().unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "B");
        // Later messages are looked through on the next look; older ones are not again.
        store(&db, "2@s.whatsapp.net", "C", 3, &order(5));
        store(&db, chat, "D", 4, &wa::Message::text("thanks"));
        let found = db.orders().unwrap();
        let ids: Vec<&str> = found.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, vec!["C", "B"], "newest first");
        assert_eq!(found[0].items, 5);
    }

    #[test]
    fn the_orders_of_a_locked_chat_are_left_out() {
        use crate::db::ChatFlag;
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        store(&db, chat, "A", 1, &order(2));
        let lock = |on| {
            db.write(|b| b.set_chat_flag(chat, ChatFlag::Locked, on))
                .unwrap()
        };
        lock(1);
        assert!(db.orders().unwrap().is_empty());
        lock(0);
        assert_eq!(db.orders().unwrap().len(), 1);
    }

    #[test]
    fn quick_replies_keep_the_newest_change() {
        let db = Db::memory().unwrap();
        let reply = |message: &str| QuickReply {
            id: "1".to_owned(),
            shortcut: "hi".to_owned(),
            message: message.to_owned(),
            keywords: vec!["hello".to_owned(), "hey".to_owned()],
            count: 1,
        };
        db.write(|b| b.upsert_quick_reply(&reply("new"), 20))
            .unwrap();
        db.write(|b| b.upsert_quick_reply(&reply("old"), 10))
            .unwrap();
        let kept = db.quick_replies().unwrap();
        assert_eq!(kept, vec![reply("new")]);
        db.write(|b| b.delete_quick_reply("1", 15)).unwrap();
        assert_eq!(db.quick_replies().unwrap().len(), 1, "an older delete");
        db.write(|b| b.delete_quick_reply("1", 25)).unwrap();
        assert!(db.quick_replies().unwrap().is_empty());
        assert_eq!(db.business_account().unwrap(), None);
        db.write(|b| b.set_business_account(true)).unwrap();
        assert_eq!(db.business_account().unwrap(), Some(true));
        db.wipe().unwrap();
        assert_eq!(db.business_account().unwrap(), None);
    }
}
