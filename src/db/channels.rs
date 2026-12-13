//! Channels in the store (see `crate::channels`): the channels the account follows and the ones
//! seen in the directory, and what each stored update has beyond its message (the server's id,
//! reaction counts, poll tallies, our own reaction). The updates themselves are messages of the
//! chat named by the channel's JID.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::channels::{Channel, Counts, Role};
use crate::db::{Batch, Db};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS channels (
    jid TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT,
    followers INTEGER NOT NULL DEFAULT 0,
    verified INTEGER NOT NULL DEFAULT 0,
    picture TEXT,
    invite TEXT,
    role INTEGER NOT NULL DEFAULT 0,
    muted INTEGER NOT NULL DEFAULT 0,
    followed INTEGER NOT NULL DEFAULT 0,
    created INTEGER
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS channel_updates (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    server_id INTEGER NOT NULL,
    -- JSON: [[emoji, count], ...] and [[option hash, votes], ...].
    reactions TEXT NOT NULL DEFAULT '[]',
    votes TEXT NOT NULL DEFAULT '[]',
    mine TEXT,
    PRIMARY KEY (chat, id)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS channel_updates_by_server ON channel_updates (chat, server_id);
";

pub(super) const WIPE: &str = "DELETE FROM channels; DELETE FROM channel_updates;";

/// Reaction counts or poll tallies: an emoji or option hash, and how many.
type Tally = [(String, u64)];

const COLUMNS: &str =
    "jid, name, description, followers, verified, picture, invite, role, muted, followed, created";

fn read_channel(row: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    Ok(Channel {
        jid: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        followers: row.get::<_, i64>(3)?.max(0) as u64,
        verified: row.get::<_, i64>(4)? != 0,
        picture: row.get(5)?,
        invite: row.get(6)?,
        role: Role::from_code(row.get(7)?),
        muted: row.get::<_, i64>(8)? != 0,
        followed: row.get::<_, i64>(9)? != 0,
        created: row.get(10)?,
    })
}

fn encode(pairs: &[(String, u64)]) -> String {
    serde_json::to_string(pairs).unwrap_or_else(|_| "[]".to_owned())
}

fn decode(text: &str) -> Vec<(String, u64)> {
    serde_json::from_str(text).unwrap_or_default()
}

impl Db {
    /// Every channel the store knows, followed first, then by name.
    pub fn channels(&self) -> Result<Vec<Channel>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM channels ORDER BY followed DESC, name COLLATE NOCASE"
        ))?;
        let rows = stmt.query_map([], read_channel)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn channel(&self, jid: &str) -> Result<Option<Channel>> {
        Ok(self
            .lock()
            .query_row(
                &format!("SELECT {COLUMNS} FROM channels WHERE jid = ?1"),
                [jid],
                read_channel,
            )
            .optional()?)
    }

    /// The counts of a channel's stored updates, by message id.
    pub fn channel_counts(&self, chat: &str) -> Result<HashMap<String, Counts>> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT id, server_id, reactions, votes, mine FROM channel_updates WHERE chat = ?1",
        )?;
        let rows = stmt.query_map([chat], |row| {
            Ok((
                row.get::<_, String>(0)?,
                Counts {
                    server_id: row.get::<_, i64>(1)?.max(0) as u64,
                    reactions: decode(&row.get::<_, String>(2)?),
                    votes: decode(&row.get::<_, String>(3)?),
                    mine: row.get(4)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The server's id of a stored update, which reactions name.
    pub fn channel_server_id(&self, chat: &str, id: &str) -> Result<Option<u64>> {
        Ok(self
            .lock()
            .query_row(
                "SELECT server_id FROM channel_updates WHERE chat = ?1 AND id = ?2",
                [chat, id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .map(|id| id.max(0) as u64))
    }

    /// When the newest stored update of a channel was posted (Unix seconds).
    pub fn channel_newest(&self, chat: &str) -> Result<Option<i64>> {
        Ok(self.lock().query_row(
            "SELECT MAX(ts) FROM messages WHERE chat = ?1",
            [chat],
            |row| row.get(0),
        )?)
    }
}

impl Batch<'_> {
    /// Stores what the server says of a channel. `followed` keeps the stored answer when `None`
    /// (a directory listing does not say).
    pub fn upsert_channel(&self, channel: &Channel, followed: Option<bool>) -> Result<()> {
        self.conn.execute(
            "INSERT INTO channels (jid, name, description, followers, verified, picture, invite,
                                   role, muted, followed, created)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, COALESCE(?10, 0), ?11)
             ON CONFLICT(jid) DO UPDATE SET
                name = CASE WHEN excluded.name = '' THEN channels.name ELSE excluded.name END,
                description = COALESCE(excluded.description, channels.description),
                followers = CASE WHEN excluded.followers = 0 THEN channels.followers
                                 ELSE excluded.followers END,
                verified = excluded.verified,
                picture = COALESCE(excluded.picture, channels.picture),
                invite = COALESCE(excluded.invite, channels.invite),
                role = CASE WHEN ?10 IS NULL AND excluded.role = 0 THEN channels.role
                            ELSE excluded.role END,
                muted = CASE WHEN ?10 IS NULL THEN channels.muted ELSE excluded.muted END,
                followed = COALESCE(?10, channels.followed),
                created = COALESCE(excluded.created, channels.created)",
            params![
                channel.jid,
                channel.name,
                channel.description,
                channel.followers.min(i64::MAX as u64) as i64,
                channel.verified as i64,
                channel.picture,
                channel.invite,
                channel.role.code(),
                channel.muted as i64,
                followed.map(i64::from),
                channel.created,
            ],
        )?;
        if !channel.name.is_empty() {
            self.set_chat_name(&channel.jid, &channel.name)?;
        }
        Ok(())
    }

    /// The server's whole list of followed channels: the others are not followed any more.
    pub fn set_followed_channels(&self, followed: &[Channel]) -> Result<()> {
        self.conn
            .execute("UPDATE channels SET followed = 0 WHERE followed = 1", [])?;
        for channel in followed {
            self.upsert_channel(channel, Some(true))?;
        }
        Ok(())
    }

    pub fn set_channel_followed(&self, jid: &str, followed: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE channels SET followed = ?2,
                role = CASE WHEN ?2 = 0 THEN 0 WHEN role = 0 THEN 1 ELSE role END,
                muted = CASE WHEN ?2 = 0 THEN 0 ELSE muted END
             WHERE jid = ?1",
            params![jid, followed as i64],
        )?;
        Ok(())
    }

    pub fn set_channel_muted(&self, jid: &str, muted: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE channels SET muted = ?2 WHERE jid = ?1",
            params![jid, muted as i64],
        )?;
        Ok(())
    }

    /// Notes the server's id of a stored update, and its counts when the server sent them.
    pub fn set_channel_update(
        &self,
        chat: &str,
        id: &str,
        server_id: u64,
        counts: Option<(&Tally, &Tally)>,
    ) -> Result<()> {
        let server_id = server_id.min(i64::MAX as u64) as i64;
        match counts {
            Some((reactions, votes)) => self.conn.execute(
                "INSERT INTO channel_updates (chat, id, server_id, reactions, votes)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(chat, id) DO UPDATE SET server_id = excluded.server_id,
                    reactions = excluded.reactions, votes = excluded.votes",
                params![chat, id, server_id, encode(reactions), encode(votes)],
            )?,
            None => self.conn.execute(
                "INSERT INTO channel_updates (chat, id, server_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT(chat, id) DO UPDATE SET server_id = excluded.server_id",
                params![chat, id, server_id],
            )?,
        };
        Ok(())
    }

    /// New counts for the update the server knows by `server_id`; false when none is stored.
    pub fn set_channel_counts(
        &self,
        chat: &str,
        server_id: u64,
        reactions: &[(String, u64)],
        votes: Option<&[(String, u64)]>,
    ) -> Result<bool> {
        let server_id = server_id.min(i64::MAX as u64) as i64;
        let changed = match votes {
            Some(votes) => self.conn.execute(
                "UPDATE channel_updates SET reactions = ?3, votes = ?4
                 WHERE chat = ?1 AND server_id = ?2",
                params![chat, server_id, encode(reactions), encode(votes)],
            )?,
            None => self.conn.execute(
                "UPDATE channel_updates SET reactions = ?3 WHERE chat = ?1 AND server_id = ?2",
                params![chat, server_id, encode(reactions)],
            )?,
        };
        Ok(changed > 0)
    }

    /// Our own reaction on the update the server knows by `server_id`.
    pub fn set_channel_mine(&self, chat: &str, server_id: u64, emoji: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE channel_updates SET mine = ?3 WHERE chat = ?1 AND server_id = ?2",
            params![chat, server_id.min(i64::MAX as u64) as i64, emoji],
        )?;
        Ok(())
    }

    /// Our reaction on an update, with its counts moved to match.
    pub fn react_in_channel(&self, chat: &str, id: &str, emoji: &str) -> Result<()> {
        let row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT reactions, mine FROM channel_updates WHERE chat = ?1 AND id = ?2",
                [chat, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((reactions, mine)) = row else {
            return Ok(());
        };
        let mut counts = Counts {
            reactions: decode(&reactions),
            mine,
            ..Default::default()
        };
        counts.react(emoji);
        self.conn.execute(
            "UPDATE channel_updates SET reactions = ?3, mine = ?4 WHERE chat = ?1 AND id = ?2",
            params![chat, id, encode(&counts.reactions), counts.mine],
        )?;
        Ok(())
    }

    /// Forgets a channel's stored updates (one looked at without following it, or unfollowed).
    pub fn forget_channel_updates(&self, chat: &str) -> Result<()> {
        self.delete_chat(chat, None)?;
        self.conn
            .execute("DELETE FROM channel_updates WHERE chat = ?1", [chat])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::channels::{Channel, Role};
    use crate::db::{Db, Stored};
    use crate::model::Status;
    use whatsapp_rust::prelude::MessageBuilderExt;
    use whatsapp_rust::waproto::whatsapp as wa;

    const NEWS: &str = "120363000000000100@newsletter";
    const FOOD: &str = "120363000000000101@newsletter";

    fn channel(jid: &str, name: &str) -> Channel {
        Channel {
            jid: jid.to_owned(),
            name: name.to_owned(),
            followers: 1200,
            picture: Some("/v/t61/a.jpg".to_owned()),
            role: Role::Follower,
            ..Default::default()
        }
    }

    #[test]
    fn the_servers_list_says_what_is_followed() {
        let db = Db::memory().unwrap();
        db.write(|b| {
            b.set_followed_channels(&[channel(NEWS, "News"), channel(FOOD, "Food")])?;
            // A directory listing names a channel without saying whether it is followed.
            b.upsert_channel(
                &Channel {
                    followers: 0,
                    picture: None,
                    role: Role::Guest,
                    ..channel(NEWS, "News again")
                },
                None,
            )
        })
        .unwrap();
        let news = db.channel(NEWS).unwrap().unwrap();
        assert!(news.followed);
        assert_eq!(news.role, Role::Follower);
        assert_eq!(news.name, "News again");
        assert_eq!(news.followers, 1200, "a missing count keeps the known one");
        assert_eq!(news.picture.as_deref(), Some("/v/t61/a.jpg"));
        db.write(|b| b.set_followed_channels(&[channel(FOOD, "Food")]))
            .unwrap();
        assert!(!db.channel(NEWS).unwrap().unwrap().followed);
        let all = db.channels().unwrap();
        assert_eq!(all[0].jid, FOOD, "followed first");
        db.write(|b| b.set_channel_followed(FOOD, false)).unwrap();
        let food = db.channel(FOOD).unwrap().unwrap();
        assert!(!food.followed);
        assert_eq!(food.role, Role::Guest);
    }

    #[test]
    fn counts_follow_the_server_and_our_reactions() {
        let db = Db::memory().unwrap();
        let reactions = vec![("👍".to_owned(), 5u64)];
        db.write(|b| {
            b.set_channel_update(NEWS, "A1", 101, Some((&reactions, &[])))?;
            b.set_channel_update(NEWS, "A2", 102, None)
        })
        .unwrap();
        assert_eq!(db.channel_server_id(NEWS, "A2").unwrap(), Some(102));
        assert_eq!(db.channel_server_id(NEWS, "B").unwrap(), None);
        db.write(|b| b.react_in_channel(NEWS, "A1", "👍")).unwrap();
        let counts = db.channel_counts(NEWS).unwrap();
        assert_eq!(counts["A1"].reactions, vec![("👍".to_owned(), 6)]);
        assert_eq!(counts["A1"].mine.as_deref(), Some("👍"));
        let live = vec![("❤️".to_owned(), 9u64)];
        assert!(
            db.write(|b| b.set_channel_counts(NEWS, 102, &live, None))
                .unwrap()
        );
        assert!(
            !db.write(|b| b.set_channel_counts(NEWS, 999, &live, None))
                .unwrap()
        );
        assert_eq!(db.channel_counts(NEWS).unwrap()["A2"].reactions, live);
    }

    #[test]
    fn forgetting_a_channel_takes_its_updates() {
        let db = Db::memory().unwrap();
        let message = wa::Message::text("Hello");
        db.write(|b| {
            b.insert_message(&Stored {
                chat: NEWS,
                id: "A1",
                sender: NEWS,
                push_name: None,
                from_me: false,
                ts: 100,
                status: Status::None,
                raw: Some(&message),
                notice: None,
            })?;
            b.set_channel_update(NEWS, "A1", 1, None)
        })
        .unwrap();
        assert_eq!(db.channel_newest(NEWS).unwrap(), Some(100));
        db.write(|b| b.forget_channel_updates(NEWS)).unwrap();
        assert_eq!(db.channel_newest(NEWS).unwrap(), None);
        assert!(db.channel_counts(NEWS).unwrap().is_empty());
        assert!(db.chat(NEWS).unwrap().is_none());
    }
}
