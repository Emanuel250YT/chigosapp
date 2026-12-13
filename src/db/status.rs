//! The statuses store: one row per status update (contacts' and our own), apart from the
//! messages so statuses never show in the chat list or in searches. Each keeps its decrypted
//! protocol bytes for downloading, and whether it was seen. Rows older than a day are hidden and
//! deleted (see [`Batch::purge_statuses`]).

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use whatsapp_rust::prelude::ProtoMessage;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Batch, Db};
use crate::status::{Content, Kind, LIFETIME, Update};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS statuses (
    id TEXT PRIMARY KEY,
    sender TEXT NOT NULL,
    participant TEXT NOT NULL,
    from_me INTEGER NOT NULL DEFAULT 0,
    ts INTEGER NOT NULL,
    kind INTEGER NOT NULL DEFAULT 0,
    text TEXT,
    background INTEGER,
    text_color INTEGER,
    font INTEGER,
    raw BLOB NOT NULL,
    viewed INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS statuses_by_time ON statuses (ts);
-- People whose status updates are muted (here or on the phone), as chats are keyed; the newest
-- change wins.
CREATE TABLE IF NOT EXISTS status_mutes (
    jid TEXT PRIMARY KEY,
    muted INTEGER NOT NULL,
    -- Unix milliseconds of the change.
    at INTEGER NOT NULL
);
";

pub(super) const WIPE: &str = "DELETE FROM status_mutes;";

/// One status to store.
pub struct NewStatus<'a> {
    pub id: &'a str,
    /// The poster as chats are keyed: their number JID when known.
    pub sender: &'a str,
    /// The poster as the update named them, for the view receipt.
    pub participant: &'a str,
    pub from_me: bool,
    pub ts: i64,
    pub content: &'a Content,
    pub raw: &'a wa::Message,
    pub viewed: bool,
}

impl Db {
    /// The statuses still up at `now`, oldest first.
    pub fn statuses(&self, now: i64) -> Result<Vec<Update>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, sender, participant, from_me, ts, kind, text, background, text_color,
                    font, raw, viewed,
                    EXISTS (SELECT 1 FROM status_mutes m WHERE m.jid = statuses.sender
                            AND m.muted = 1)
             FROM statuses WHERE ts > ?1 ORDER BY ts, rowid",
        )?;
        let rows = stmt.query_map([now - LIFETIME], |row| {
            let update = Update {
                id: row.get(0)?,
                sender: row.get(1)?,
                participant: row.get(2)?,
                from_me: row.get::<_, i64>(3)? != 0,
                ts: row.get(4)?,
                content: Content {
                    kind: Kind::from_code(row.get(5)?),
                    text: row.get(6)?,
                    background: row.get::<_, Option<i64>>(7)?.map(|c| c as u32),
                    text_color: row.get::<_, Option<i64>>(8)?.map(|c| c as u32),
                    font: row.get::<_, Option<i64>>(9)?.map(|f| f as i32),
                },
                viewed: row.get::<_, i64>(11)? != 0,
                muted: row.get::<_, i64>(12)? != 0,
                ..Default::default()
            };
            Ok((update, row.get::<_, Vec<u8>>(10)?))
        })?;
        Ok(rows
            .flatten()
            .map(|(update, raw)| match wa::Message::decode_from_slice(&raw) {
                Ok(message) => update.with_media_facts(&message),
                Err(_) => update,
            })
            .collect())
    }

    /// A status's decrypted protocol message, for its download.
    pub fn status_raw(&self, id: &str) -> Result<Option<wa::Message>> {
        let raw: Option<Vec<u8>> = self
            .lock()
            .query_row("SELECT raw FROM statuses WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        Ok(raw.and_then(|bytes| wa::Message::decode_from_slice(&bytes).ok()))
    }

    /// Who posted a status as it named them, and whether we did: what its view receipt and a
    /// request to the phone for its media need.
    pub fn status_envelope(&self, id: &str) -> Result<Option<(String, bool)>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT participant, from_me FROM statuses WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .optional()?)
    }

    /// Every stored status's id, expired or not: their downloads stay, the rest go.
    pub fn status_ids(&self) -> Result<HashSet<String>> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT id FROM statuses")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.flatten().collect())
    }
}

impl Batch<'_> {
    /// Stores a status; false when it was there already or expired at `now`.
    pub fn insert_status(&self, s: &NewStatus<'_>, now: i64) -> Result<bool> {
        if s.ts <= now - LIFETIME || s.id.is_empty() {
            return Ok(false);
        }
        let c = s.content;
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO statuses
                (id, sender, participant, from_me, ts, kind, text, background, text_color, font,
                 raw, viewed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                s.id,
                s.sender,
                s.participant,
                s.from_me as i64,
                s.ts,
                c.kind.code(),
                c.text,
                c.background.map(i64::from),
                c.text_color.map(i64::from),
                c.font.map(i64::from),
                s.raw.encode_to_vec(),
                (s.viewed || s.from_me) as i64,
            ],
        )? > 0)
    }

    /// Mutes or unmutes a person's status updates, unless a newer change is stored. Returns
    /// whether anything changed.
    pub fn set_status_mute(&self, jid: &str, muted: bool, at: i64) -> Result<bool> {
        Ok(self.conn.execute(
            "INSERT INTO status_mutes (jid, muted, at) VALUES (?1, ?2, ?3)
             ON CONFLICT (jid) DO UPDATE SET muted = excluded.muted, at = excluded.at
             WHERE excluded.at >= status_mutes.at AND excluded.muted <> status_mutes.muted",
            params![jid, muted as i64, at],
        )? > 0)
    }

    /// Marks statuses seen; returns how many changed.
    pub fn set_status_viewed(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE statuses SET viewed = 1 WHERE id = ?1 AND viewed = 0",
            [id],
        )? > 0)
    }

    /// Deletes a status its poster took back. Only whoever posted it may (any of our devices
    /// for ours); `sender` and `participant` name who asked, as the deletion arrived. Returns
    /// whether it was there.
    pub fn revoke_status(
        &self,
        target: &str,
        sender: &str,
        participant: &str,
        from_me: bool,
    ) -> Result<bool> {
        let owner: Option<(String, String, bool)> = self
            .conn
            .query_row(
                "SELECT sender, participant, from_me FROM statuses WHERE id = ?1",
                [target],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
            )
            .optional()?;
        let Some((owner, owner_participant, owner_is_me)) = owner else {
            return Ok(false);
        };
        let allowed = if from_me || owner_is_me {
            from_me && owner_is_me
        } else {
            self.same_person(&owner, sender)?
                || self.same_person(&owner_participant, participant)?
        };
        if !allowed {
            return Ok(false);
        }
        Ok(self
            .conn
            .execute("DELETE FROM statuses WHERE id = ?1", [target])?
            > 0)
    }

    /// Points a status's media at the copy the phone uploaded again.
    pub fn set_status_raw(&self, id: &str, raw: &wa::Message) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE statuses SET raw = ?2 WHERE id = ?1",
            params![id, raw.encode_to_vec()],
        )? > 0)
    }

    /// Deletes the statuses posted a day or more before `now`; returns their ids, so their
    /// downloads go too.
    pub fn purge_statuses(&self, now: i64) -> Result<Vec<String>> {
        let ids: Vec<String> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM statuses WHERE ts <= ?1")?;
            stmt.query_map([now - LIFETIME], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        };
        self.conn
            .execute("DELETE FROM statuses WHERE ts <= ?1", [now - LIFETIME])?;
        Ok(ids)
    }

    /// Files statuses stored under a LID under the number it turned out to be, as chats move.
    pub(super) fn move_status_sender(&self, lid: &str, pn: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE statuses SET sender = ?2 WHERE sender = ?1",
            params![lid, pn],
        )?;
        // A mute under the number already: the newer change of the two wins.
        self.conn.execute(
            "INSERT INTO status_mutes (jid, muted, at)
             SELECT ?2, muted, at FROM status_mutes WHERE jid = ?1
             ON CONFLICT(jid) DO UPDATE SET muted = excluded.muted, at = excluded.at
             WHERE excluded.at > status_mutes.at",
            params![lid, pn],
        )?;
        self.conn
            .execute("DELETE FROM status_mutes WHERE jid = ?1", params![lid])?;
        Ok(())
    }

    /// Files every status stored under a LID whose number is known under that number.
    pub fn resolve_status_senders(&self) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE statuses SET sender = (SELECT pn FROM aliases WHERE lid = statuses.sender)
             WHERE sender IN (SELECT lid FROM aliases)",
            [],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::MessageField;

    const NOW: i64 = 1_800_000_000;
    const ANA: &str = "15550000001@s.whatsapp.net";
    const ANA_LID: &str = "100000000000001@lid";
    const LEO: &str = "15550000002@s.whatsapp.net";

    fn photo(caption: &str) -> wa::Message {
        let mut message = wa::Message::default();
        message.image_message = MessageField::some({
            let mut image = wa::message::ImageMessage::default();
            image.caption = Some(caption.into());
            image.jpeg_thumbnail = Some(vec![1, 2, 3]);
            image
        });
        message
    }

    fn put(db: &Db, id: &str, sender: &str, ts: i64) -> bool {
        let raw = photo("caption");
        let content = crate::status::content_of(&raw).unwrap();
        db.write(|b| {
            b.insert_status(
                &NewStatus {
                    id,
                    sender,
                    participant: sender,
                    from_me: false,
                    ts,
                    content: &content,
                    raw: &raw,
                    viewed: false,
                },
                NOW,
            )
        })
        .unwrap()
    }

    #[test]
    fn statuses_are_stored_apart_from_chats() {
        let db = Db::memory().unwrap();
        assert!(put(&db, "S1", ANA, NOW - 60));
        assert!(!put(&db, "S1", ANA, NOW - 60), "stored once");
        let stored = db.statuses(NOW).unwrap();
        assert_eq!(stored.len(), 1);
        let status = &stored[0];
        assert_eq!(status.sender, ANA);
        assert_eq!(status.content.kind, Kind::Image);
        assert_eq!(status.content.text.as_deref(), Some("caption"));
        assert_eq!(status.thumb.as_deref(), Some(&[1u8, 2, 3][..]));
        assert!(!status.viewed);
        assert!(db.status_raw("S1").unwrap().is_some());
        assert_eq!(
            db.status_envelope("S1").unwrap(),
            Some((ANA.to_owned(), false))
        );
        // Not a chat, not a message, not found by searches.
        assert!(db.chats().unwrap().is_empty());
        assert!(db.message("status@broadcast", "S1").unwrap().is_none());
        assert!(
            db.search("status@broadcast", "caption", None, 10)
                .unwrap()
                .is_empty()
        );
        db.wipe().unwrap();
        assert!(db.statuses(NOW).unwrap().is_empty());
    }

    #[test]
    fn statuses_expire_after_a_day() {
        let db = Db::memory().unwrap();
        assert!(
            !put(&db, "OLD", ANA, NOW - LIFETIME),
            "already expired: not stored"
        );
        assert!(put(&db, "S1", ANA, NOW - LIFETIME + 10));
        assert!(put(&db, "S2", LEO, NOW - 10));
        assert_eq!(db.statuses(NOW).unwrap().len(), 2);
        // Twenty seconds later the first one is hidden, then deleted.
        let later = NOW + 20;
        let shown: Vec<String> = db
            .statuses(later)
            .unwrap()
            .into_iter()
            .map(|u| u.id)
            .collect();
        assert_eq!(shown, ["S2"]);
        assert_eq!(db.write(|b| b.purge_statuses(later)).unwrap(), ["S1"]);
        assert!(db.status_raw("S1").unwrap().is_none());
        assert_eq!(db.status_ids().unwrap(), HashSet::from(["S2".to_owned()]));
    }

    #[test]
    fn only_the_poster_takes_a_status_back() {
        let db = Db::memory().unwrap();
        put(&db, "S1", ANA, NOW - 60);
        assert!(
            !db.write(|b| b.revoke_status("S1", LEO, LEO, false))
                .unwrap(),
            "someone else cannot"
        );
        assert!(
            !db.write(|b| b.revoke_status("S1", ANA, ANA, true)).unwrap(),
            "our devices only take back ours"
        );
        assert_eq!(db.statuses(NOW).unwrap().len(), 1);
        // Ana, by her LID once it is known to be her number.
        db.write(|b| b.set_alias(ANA_LID, ANA)).unwrap();
        assert!(
            db.write(|b| b.revoke_status("S1", ANA_LID, ANA_LID, false))
                .unwrap()
        );
        assert!(db.statuses(NOW).unwrap().is_empty());
        assert!(
            !db.write(|b| b.revoke_status("S1", ANA, ANA, false))
                .unwrap()
        );
    }

    #[test]
    fn a_status_is_seen_once() {
        let db = Db::memory().unwrap();
        put(&db, "S1", ANA, NOW - 60);
        assert!(db.write(|b| b.set_status_viewed("S1")).unwrap());
        assert!(!db.write(|b| b.set_status_viewed("S1")).unwrap());
        assert!(db.statuses(NOW).unwrap()[0].viewed);
    }

    #[test]
    fn muting_a_poster_marks_their_statuses_and_the_newest_change_wins() {
        let db = Db::memory().unwrap();
        put(&db, "S1", ANA, NOW - 60);
        put(&db, "S2", LEO, NOW - 30);
        assert!(db.write(|b| b.set_status_mute(ANA, true, 2_000)).unwrap());
        assert!(
            !db.write(|b| b.set_status_mute(ANA, true, 2_500)).unwrap(),
            "no change"
        );
        assert!(
            !db.write(|b| b.set_status_mute(ANA, false, 1_000)).unwrap(),
            "an older unmute loses"
        );
        let muted = |id: &str| {
            db.statuses(NOW)
                .unwrap()
                .into_iter()
                .find(|s| s.id == id)
                .unwrap()
                .muted
        };
        assert!(muted("S1"));
        assert!(!muted("S2"));
        assert!(db.write(|b| b.set_status_mute(ANA, false, 3_000)).unwrap());
        assert!(!muted("S1"));
        // A mute filed under a LID follows the person to their number.
        db.write(|b| b.set_status_mute(ANA_LID, true, 4_000))
            .unwrap();
        put(&db, "S3", ANA_LID, NOW - 10);
        db.write(|b| b.set_alias(ANA_LID, ANA)).unwrap();
        assert!(muted("S3"));
    }

    #[test]
    fn a_lid_poster_is_filed_under_their_number() {
        let db = Db::memory().unwrap();
        put(&db, "S1", ANA_LID, NOW - 60);
        assert_eq!(db.statuses(NOW).unwrap()[0].sender, ANA_LID);
        // The number becomes known later: the status follows, as chats do.
        db.write(|b| b.set_alias(ANA_LID, ANA)).unwrap();
        let status = &db.statuses(NOW).unwrap()[0];
        assert_eq!(status.sender, ANA);
        assert_eq!(
            status.participant, ANA_LID,
            "the receipt still names the LID"
        );
        // Stored under the LID although the number is known: repaired in one go.
        put(&db, "S2", ANA_LID, NOW - 30);
        assert_eq!(db.write(|b| b.resolve_status_senders()).unwrap(), 1);
        assert!(db.statuses(NOW).unwrap().iter().all(|s| s.sender == ANA));
    }
}
