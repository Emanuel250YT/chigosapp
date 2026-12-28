//! The call history in the store: one row per call id, filled from the phone's records (app
//! state and history sync) and from the calls placed or received here. The phone's record of a
//! call wins over ours; a call taken out of the history stays as a tombstone so a later sync does
//! not bring it back.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::calls::{CallRecord, Outcome};
use crate::db::{Batch, Db};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS calls (
    -- WhatsApp's call id.
    id TEXT PRIMARY KEY,
    -- The person's chat (by number when known) or the group's.
    chat TEXT NOT NULL,
    from_me INTEGER NOT NULL,
    video INTEGER NOT NULL,
    -- crate::calls::Outcome::code.
    outcome INTEGER NOT NULL,
    -- Unix seconds when it started.
    ts INTEGER NOT NULL,
    -- Seconds connected.
    duration INTEGER NOT NULL DEFAULT 0,
    link INTEGER NOT NULL DEFAULT 0,
    -- 1: the phone's record; 0: ours.
    synced INTEGER NOT NULL DEFAULT 0,
    -- 0: a missed call the Calls section has not shown yet.
    seen INTEGER NOT NULL DEFAULT 1,
    -- 1: taken out of the history here.
    deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS calls_by_time ON calls (ts);
";

pub(super) const WIPE: &str = "DELETE FROM calls;";

fn record(row: &rusqlite::Row<'_>) -> rusqlite::Result<CallRecord> {
    Ok(CallRecord {
        id: row.get(0)?,
        chat: row.get(1)?,
        from_me: row.get::<_, i64>(2)? != 0,
        video: row.get::<_, i64>(3)? != 0,
        outcome: Outcome::from_code(row.get(4)?),
        ts: row.get(5)?,
        duration: row.get(6)?,
        link: row.get::<_, i64>(7)? != 0,
        synced: row.get::<_, i64>(8)? != 0,
        seen: row.get::<_, i64>(9)? != 0,
    })
}

const COLUMNS: &str = "id, chat, from_me, video, outcome, ts, duration, link, synced, seen";

impl Db {
    /// The newest `limit` calls, newest first; a person's calls filed under their LID and under
    /// their number show under the number. Those of the chats locked on the phone are left out.
    pub fn call_history(&self, limit: usize) -> Result<Vec<CallRecord>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM calls WHERE deleted = 0
               AND COALESCE((SELECT pn FROM aliases WHERE lid = calls.chat), calls.chat)
                   NOT IN (SELECT id FROM chats WHERE locked = 1)
             ORDER BY ts DESC, id LIMIT ?1"
        ))?;
        let rows = stmt.query_map([limit as i64], record)?;
        let mut history: Vec<CallRecord> = rows.collect::<rusqlite::Result<_>>()?;
        let mut aliases = conn.prepare_cached("SELECT pn FROM aliases WHERE lid = ?1")?;
        for call in history.iter_mut().filter(|c| c.chat.ends_with("@lid")) {
            if let Some(pn) = aliases
                .query_row([&call.chat], |row| row.get::<_, String>(0))
                .optional()?
            {
                call.chat = pn;
            }
        }
        Ok(history)
    }
}

impl Batch<'_> {
    /// Files a call. The phone's record replaces ours, never the other way round; a call taken
    /// out of the history stays out; a missed call once seen stays seen. Returns whether the
    /// history changed.
    pub fn put_call(&self, call: &CallRecord) -> Result<bool> {
        let known: Option<(bool, bool, bool)> = self
            .conn
            .query_row(
                "SELECT synced, seen, deleted FROM calls WHERE id = ?1",
                [&call.id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)? != 0,
                        row.get::<_, i64>(1)? != 0,
                        row.get::<_, i64>(2)? != 0,
                    ))
                },
            )
            .optional()?;
        let seen = match known {
            Some((_, _, true)) => return Ok(false),
            Some((true, _, _)) if !call.synced => return Ok(false),
            Some((_, seen, _)) => seen || call.seen,
            None => call.seen,
        };
        let changed = self.conn.execute(
            "INSERT INTO calls (id, chat, from_me, video, outcome, ts, duration, link, synced, seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (id) DO UPDATE SET chat = excluded.chat, from_me = excluded.from_me,
                 video = excluded.video, outcome = excluded.outcome, ts = excluded.ts,
                 duration = excluded.duration, link = excluded.link, synced = excluded.synced,
                 seen = excluded.seen
             WHERE (chat, from_me, video, outcome, ts, duration, link, synced, seen)
                 IS NOT (excluded.chat, excluded.from_me, excluded.video, excluded.outcome,
                         excluded.ts, excluded.duration, excluded.link, excluded.synced,
                         excluded.seen)",
            params![
                call.id,
                call.chat,
                call.from_me as i64,
                call.video as i64,
                call.outcome.code(),
                call.ts,
                call.duration,
                call.link as i64,
                call.synced as i64,
                seen as i64,
            ],
        )?;
        Ok(changed > 0)
    }

    /// Takes these calls out of the history.
    pub fn delete_calls(&self, ids: &[String]) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare_cached("UPDATE calls SET deleted = 1 WHERE id = ?1")?;
        for id in ids {
            stmt.execute([id])?;
        }
        Ok(())
    }

    /// Every missed call is seen now. Returns how many were not.
    pub fn mark_calls_seen(&self) -> Result<usize> {
        Ok(self
            .conn
            .execute("UPDATE calls SET seen = 1 WHERE seen = 0", [])?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: &str, synced: bool, outcome: Outcome) -> CallRecord {
        CallRecord {
            id: id.to_owned(),
            chat: "5491155550123@s.whatsapp.net".to_owned(),
            from_me: false,
            video: false,
            outcome,
            ts: 1_700_000_000,
            duration: 0,
            link: false,
            synced,
            seen: false,
        }
    }

    #[test]
    fn the_phones_record_wins_and_deleted_calls_stay_out() {
        let db = Db::memory().unwrap();
        // Ours first: missed here.
        assert!(
            db.write(|b| b.put_call(&call("A", false, Outcome::Missed)))
                .unwrap()
        );
        // The phone says it was answered there: its record wins.
        let mut phone = call("A", true, Outcome::Answered);
        phone.duration = 42;
        assert!(db.write(|b| b.put_call(&phone)).unwrap());
        // Ours again (a replay) changes nothing.
        assert!(
            !db.write(|b| b.put_call(&call("A", false, Outcome::Missed)))
                .unwrap()
        );
        let history = db.call_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].outcome, Outcome::Answered);
        assert_eq!(history[0].duration, 42);
        // The same record again is no change.
        assert!(!db.write(|b| b.put_call(&phone)).unwrap());
        // Deleted, a sync does not bring it back.
        db.write(|b| b.delete_calls(&["A".to_owned()])).unwrap();
        assert!(!db.write(|b| b.put_call(&phone)).unwrap());
        assert!(db.call_history(10).unwrap().is_empty());
    }

    #[test]
    fn missed_calls_stay_seen_once_seen() {
        let db = Db::memory().unwrap();
        db.write(|b| b.put_call(&call("B", false, Outcome::Missed)))
            .unwrap();
        assert!(db.call_history(10).unwrap()[0].unseen());
        assert_eq!(db.write(|b| b.mark_calls_seen()).unwrap(), 1);
        // The phone's copy of the same missed call does not make it new again.
        db.write(|b| b.put_call(&call("B", true, Outcome::Missed)))
            .unwrap();
        let history = db.call_history(10).unwrap();
        assert!(history[0].synced);
        assert!(!history[0].unseen());
    }

    #[test]
    fn the_calls_of_a_locked_chat_are_left_out() {
        use crate::db::ChatFlag;
        let db = Db::memory().unwrap();
        let mut lid = call("D", true, Outcome::Missed);
        lid.chat = "100000000000001@lid".to_owned();
        let number = call("E", true, Outcome::Missed);
        let mut other = call("F", true, Outcome::Missed);
        other.chat = "5491155550124@s.whatsapp.net".to_owned();
        let lock = |on| {
            db.write(|b| b.set_chat_flag(&number.chat, ChatFlag::Locked, on))
                .unwrap()
        };
        db.write(|b| {
            b.set_alias(&lid.chat, &number.chat)?;
            b.put_call(&lid)?;
            b.put_call(&number)?;
            b.put_call(&other)
        })
        .unwrap();
        lock(1);
        let history = db.call_history(10).unwrap();
        assert_eq!(history.len(), 1, "by number and by LID");
        assert_eq!(history[0].id, "F");
        lock(0);
        assert_eq!(db.call_history(10).unwrap().len(), 3);
    }

    #[test]
    fn calls_filed_under_a_lid_show_under_the_number() {
        let db = Db::memory().unwrap();
        let mut lid = call("C", true, Outcome::Answered);
        lid.chat = "100000000000001@lid".to_owned();
        db.write(|b| {
            b.set_alias("100000000000001@lid", "5491155550123@s.whatsapp.net")?;
            b.put_call(&lid)
        })
        .unwrap();
        assert_eq!(
            db.call_history(10).unwrap()[0].chat,
            "5491155550123@s.whatsapp.net"
        );
    }
}
