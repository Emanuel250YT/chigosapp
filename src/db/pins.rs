//! Pinned messages in the store: the newest pin or unpin of each message, who did it and when
//! the pin runs out, filled from live messages, history sync and once from the messages stored
//! before pins were tracked (`Db::scan_pins_chunk`).

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Batch, Db};
use crate::pins::{MOST, PinChange};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS pins (
    chat TEXT NOT NULL,
    -- The pinned message's id.
    target TEXT NOT NULL,
    -- 0 after an unpin: kept so an older pin arriving later stays undone.
    pinned INTEGER NOT NULL,
    pinner TEXT NOT NULL,
    -- Unix milliseconds by the sender's clock; the newest change wins.
    at INTEGER NOT NULL,
    -- Unix seconds when the pin runs out.
    expires INTEGER NOT NULL,
    PRIMARY KEY (chat, target)
) WITHOUT ROWID;
-- How far the one-time look for pins among older stored messages got (`Db::scan_pins_chunk`).
CREATE TABLE IF NOT EXISTS pin_scan (above INTEGER NOT NULL, done INTEGER NOT NULL);
";

pub(super) const WIPE: &str = "DELETE FROM pins; DELETE FROM pin_scan;";

/// A message pinned in a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub target: String,
    /// Who pinned it, as stored senders are named.
    pub pinner: String,
    /// When, Unix milliseconds.
    pub at: i64,
    /// Unix seconds when it runs out.
    pub expires: i64,
}

impl Db {
    /// The chat's pinned messages that have not run out and are still stored (not deleted),
    /// newest first, at most as many as WhatsApp keeps. A chat stored under its number finds pins
    /// filed under its LID too.
    pub fn pins(&self, chat: &str, now: i64) -> Result<Vec<Pin>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT p.target, p.pinner, p.at, p.expires FROM pins p
             JOIN messages m ON m.chat = ?1 AND m.id = p.target AND m.deleted = 0
             WHERE (p.chat = ?1 OR p.chat IN (SELECT lid FROM aliases WHERE pn = ?1))
               AND p.pinned = 1 AND p.expires > ?2
             ORDER BY p.at DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![chat, now, MOST as i64], |row| {
            Ok(Pin {
                target: row.get(0)?,
                pinner: row.get(1)?,
                at: row.get(2)?,
                expires: row.get(3)?,
            })
        })?;
        let mut pins: Vec<Pin> = rows.collect::<rusqlite::Result<_>>()?;
        // The same message filed under both of a chat's ids counts once.
        let mut seen = std::collections::HashSet::new();
        pins.retain(|pin| seen.insert(pin.target.clone()));
        Ok(pins)
    }

    /// Looks for pins among the next `chunk` stored messages (by row), oldest first: the
    /// messages stored before pins were tracked. `None` once every stored message was looked at
    /// (then never again for this store); otherwise how many pins were found. Reads happen outside
    /// the write transaction, so live messages are never kept waiting behind the look.
    pub fn scan_pins_chunk(&self, chunk: i64) -> Result<Option<usize>> {
        let (above, newest) = {
            let conn = self.lock();
            let state: Option<(i64, i64)> = conn
                .query_row("SELECT above, done FROM pin_scan", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            if matches!(state, Some((_, 1))) {
                return Ok(None);
            }
            let newest: i64 =
                conn.query_row("SELECT COALESCE(MAX(rowid), 0) FROM messages", [], |r| {
                    r.get(0)
                })?;
            (state.map_or(0, |(above, _)| above), newest)
        };
        let mark = |above: i64, done: bool| {
            self.batch(|b| {
                b.conn.execute("DELETE FROM pin_scan", [])?;
                b.conn.execute(
                    "INSERT INTO pin_scan (above, done) VALUES (?1, ?2)",
                    params![above, done as i64],
                )?;
                Ok(())
            })
        };
        if above >= newest {
            mark(above, true)?;
            return Ok(None);
        }
        let upto = above.saturating_add(chunk.max(1));
        // A `pinInChatMessage` is field 63 of a message, so its tag is the bytes 0xFA 0x03:
        // only rows that hold them are decoded.
        let rows: Vec<(String, String, i64, Vec<u8>)> = {
            let conn = self.lock();
            let mut stmt = conn.prepare_cached(
                "SELECT chat, sender, ts, raw FROM messages
                 WHERE rowid > ?1 AND rowid <= ?2 AND raw IS NOT NULL
                   AND instr(raw, X'FA03') > 0",
            )?;
            let rows = stmt.query_map(params![above, upto], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let changes: Vec<(String, String, PinChange)> = rows
            .into_iter()
            .filter_map(|(chat, sender, ts, raw)| {
                let message = wa::Message::decode_from_slice(&raw).ok()?;
                let change = crate::pins::of_message(&message, ts * 1000)?;
                Some((chat, sender, change))
            })
            .collect();
        if !changes.is_empty() {
            self.batch(|b| {
                for (chat, sender, change) in &changes {
                    b.apply_pin(chat, sender, change)?;
                }
                Ok(())
            })?;
        }
        mark(upto, false)?;
        Ok(Some(changes.len()))
    }
}

impl Batch<'_> {
    /// Records a pin or an unpin by `pinner`, unless a newer change of the same message is
    /// stored already. Returns whether it changed anything. Changes from others come dated by
    /// `crate::pins` (never far past the server's time); ours go through `apply_own_pin`.
    pub fn apply_pin(&self, chat: &str, pinner: &str, change: &PinChange) -> Result<bool> {
        let changed = self.conn.execute(
            "INSERT INTO pins (chat, target, pinned, pinner, at, expires)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(chat, target) DO UPDATE SET
                 pinned = excluded.pinned, pinner = excluded.pinner, at = excluded.at,
                 expires = excluded.expires
             WHERE excluded.at >= pins.at",
            params![
                chat,
                change.target,
                change.pinned as i64,
                pinner,
                change.at_ms,
                change.expires
            ],
        )?;
        Ok(changed > 0)
    }

    /// Records a pin or an unpin we made here, dated by our own clock. It is the newest change
    /// at the moment we make it: one stored as later (another device's clock running ahead) is
    /// passed by a millisecond, so what the person just did is what shows.
    pub fn apply_own_pin(&self, chat: &str, me: &str, change: &PinChange) -> Result<()> {
        self.conn.execute(
            "INSERT INTO pins (chat, target, pinned, pinner, at, expires)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(chat, target) DO UPDATE SET
                 pinned = excluded.pinned, pinner = excluded.pinner,
                 at = MAX(excluded.at, pins.at + 1), expires = excluded.expires",
            params![
                chat,
                change.target,
                change.pinned as i64,
                me,
                change.at_ms,
                change.expires
            ],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Stored;
    use crate::model::Status;
    use whatsapp_rust::prelude::MessageBuilderExt;

    const CHAT: &str = "1@g.us";

    fn store(db: &Db, id: &str, ts: i64, message: &wa::Message) {
        db.write(|b| {
            b.insert_message(&Stored {
                chat: CHAT,
                id,
                sender: "2@s.whatsapp.net",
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

    fn change(target: &str, pinned: bool, at_ms: i64) -> PinChange {
        PinChange {
            target: target.to_owned(),
            pinned,
            at_ms,
            expires: if pinned { at_ms / 1000 + 100 } else { 0 },
        }
    }

    fn targets(db: &Db, now: i64) -> Vec<String> {
        db.pins(CHAT, now)
            .unwrap()
            .into_iter()
            .map(|p| p.target)
            .collect()
    }

    #[test]
    fn the_newest_change_of_a_message_wins_whatever_the_order() {
        let db = Db::memory().unwrap();
        store(&db, "A", 1, &wa::Message::text("a".to_owned()));
        db.write(|b| b.apply_pin(CHAT, "x", &change("A", false, 5_000)))
            .unwrap();
        // An older pin replayed after the unpin stays undone.
        let changed = db
            .write(|b| b.apply_pin(CHAT, "x", &change("A", true, 4_000)))
            .unwrap();
        assert!(!changed);
        assert!(targets(&db, 0).is_empty());
        db.write(|b| b.apply_pin(CHAT, "y", &change("A", true, 6_000)))
            .unwrap();
        assert_eq!(targets(&db, 0), ["A"]);
        assert_eq!(db.pins(CHAT, 0).unwrap()[0].pinner, "y");
    }

    /// A pin message from someone else as it arrives: dated by its sender, sent at `server_ms`.
    fn remote(target: &str, pinned: bool, sender_ms: i64, server_ms: i64) -> PinChange {
        let mut message = wa::Message::default();
        message.pin_in_chat_message = whatsapp_rust::prelude::MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = whatsapp_rust::prelude::MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some(target.to_owned());
                key
            });
            p.r#type = Some(if pinned {
                wa::message::pin_in_chat_message::Type::PIN_FOR_ALL
            } else {
                wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL
            });
            p.sender_timestamp_ms = Some(sender_ms);
            p
        });
        crate::pins::of_message(&message, server_ms).unwrap()
    }

    #[test]
    fn a_pin_dated_ahead_does_not_outlast_a_later_unpin() {
        let db = Db::memory().unwrap();
        let server = 1_700_000_000_000;
        let year = 365 * 24 * 3600 * 1000;
        store(&db, "A", 1, &wa::Message::text("a".to_owned()));
        let pin = remote("A", true, server + year, server);
        db.write(|b| b.apply_pin(CHAT, "x", &pin)).unwrap();
        let now = server / 1000 + 60;
        assert_eq!(targets(&db, now), ["A"]);
        // It runs out like any pin, not a year from now.
        let pins = db.pins(CHAT, now).unwrap();
        assert!(pins[0].expires <= (server + crate::pins::SKEW_MS) / 1000 + 30 * 24 * 3600);
        // Someone unpins it ten minutes later, by an honest clock: the unpin wins.
        let unpin = remote("A", false, server + 600_000, server + 600_000);
        let changed = db.write(|b| b.apply_pin(CHAT, "y", &unpin)).unwrap();
        assert!(changed);
        assert!(targets(&db, now + 600).is_empty());
    }

    #[test]
    fn our_own_change_wins_over_one_dated_ahead_and_its_replay() {
        let db = Db::memory().unwrap();
        let server = 1_700_000_000_000;
        store(&db, "A", 1, &wa::Message::text("a".to_owned()));
        // Pinned by someone whose time is as far ahead as is believed.
        let pin = remote("A", true, server + 3_600_000, server);
        db.write(|b| b.apply_pin(CHAT, "x", &pin)).unwrap();
        // A minute later, by our clock, we unpin it.
        let ours = change("A", false, server + 60_000);
        db.write(|b| b.apply_own_pin(CHAT, "me", &ours)).unwrap();
        let now = server / 1000 + 120;
        assert!(targets(&db, now).is_empty());
        // The same pin delivered again (a retry, history sync) stays undone.
        let changed = db.write(|b| b.apply_pin(CHAT, "x", &pin)).unwrap();
        assert!(!changed);
        assert!(targets(&db, now).is_empty());
        // A pin made after ours still counts.
        let later = remote("A", true, server + 900_000, server + 900_000);
        assert!(db.write(|b| b.apply_pin(CHAT, "y", &later)).unwrap());
        assert_eq!(targets(&db, now + 900), ["A"]);
    }

    #[test]
    fn pins_run_out_and_only_the_newest_three_show() {
        let db = Db::memory().unwrap();
        for (n, id) in ["A", "B", "C", "D"].iter().enumerate() {
            store(&db, id, n as i64, &wa::Message::text(id.to_string()));
            db.write(|b| b.apply_pin(CHAT, "x", &change(id, true, (n as i64 + 1) * 1_000)))
                .unwrap();
        }
        assert_eq!(targets(&db, 0), ["D", "C", "B"]);
        // A expires at 101, D at 104.
        assert_eq!(targets(&db, 103), ["D"]);
        assert!(targets(&db, 104).is_empty());
    }

    #[test]
    fn pins_of_deleted_or_missing_messages_do_not_show() {
        let db = Db::memory().unwrap();
        store(&db, "A", 1, &wa::Message::text("a".to_owned()));
        db.write(|b| {
            b.apply_pin(CHAT, "x", &change("A", true, 1_000))?;
            b.apply_pin(CHAT, "x", &change("GONE", true, 2_000))
        })
        .unwrap();
        assert_eq!(targets(&db, 0), ["A"]);
        db.write(|b| b.set_deleted(CHAT, "A")).unwrap();
        assert!(targets(&db, 0).is_empty());
    }

    #[test]
    fn pins_filed_under_a_lid_show_in_the_numbers_chat() {
        let db = Db::memory().unwrap();
        let pn = "5491100000001@s.whatsapp.net";
        let lid = "99999@lid";
        db.write(|b| {
            b.insert_message(&Stored {
                chat: pn,
                id: "A",
                sender: pn,
                push_name: None,
                from_me: false,
                ts: 1,
                status: Status::None,
                raw: Some(&wa::Message::text("a".to_owned())),
                notice: None,
            })?;
            b.set_alias(lid, pn)?;
            b.apply_pin(lid, lid, &change("A", true, 1_000))
        })
        .unwrap();
        let pins = db.pins(pn, 0).unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].target, "A");
    }

    #[test]
    fn the_scan_finds_pins_among_stored_messages_once() {
        use whatsapp_rust::prelude::MessageField;
        let db = Db::memory().unwrap();
        store(&db, "A", 10, &wa::Message::text("pin me".to_owned()));
        let mut pin = wa::Message::default();
        pin.pin_in_chat_message = MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("A".to_owned());
                key
            });
            p.r#type = Some(wa::message::pin_in_chat_message::Type::PIN_FOR_ALL);
            p.sender_timestamp_ms = Some(20_000);
            p
        });
        store(&db, "P", 20, &pin);
        for n in 0..5 {
            store(
                &db,
                &format!("T{n}"),
                30 + n,
                &wa::Message::text("x".to_owned()),
            );
        }
        let mut found = 0;
        let mut rounds = 0;
        while let Some(count) = db.scan_pins_chunk(1).unwrap() {
            found += count;
            rounds += 1;
            assert!(rounds < 10, "the scan ends");
        }
        assert_eq!(found, 1);
        assert_eq!(targets(&db, 0), ["A"]);
        assert_eq!(db.pins(CHAT, 0).unwrap()[0].pinner, "2@s.whatsapp.net");
        // Done for good: a later look finds nothing to do.
        assert_eq!(db.scan_pins_chunk(100).unwrap(), None);
    }
}
