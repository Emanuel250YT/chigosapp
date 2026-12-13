//! Channels on the wire (see `crate::channels`): the followed channels, their updates, the
//! directory and what the person does to a channel.
//!
//! Only reads go out on their own, and only when the section or a channel is opened (the list
//! of followed channels, their details, their newest updates, the directory). Following,
//! unfollowing, muting, reacting and creating happen only when the person clicks for them.

use anyhow::{Context as _, Result};
use serde_json::Value;
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::types::message::EditAttribute;
use whatsapp_rust::{
    NewsletterMessage, NewsletterMetadata, NewsletterRole, NewsletterVerification,
};

use crate::channels::{Channel, ChannelCommand, ChannelEvent, Directory, Role};
use crate::convert::{self, Parsed};
use crate::db::Stored;
use crate::model::Status;
use crate::paths;
use crate::session::{Event, Ingest, autodownload, avatar_dir, avatar_file};

/// How many updates a channel's first page holds.
const PAGE: u32 = 50;
/// How many newest updates the section asks of each followed channel when it opens.
const NEWEST: u32 = 10;
/// At most this many followed channels are brought up to date at once.
const AT_ONCE: usize = 40;
/// How many channels a directory list or a search shows.
const DIRECTORY: i64 = 30;
/// How many suggestions the left pane shows.
const SUGGESTED: i64 = 12;
/// Where channel pictures are served from: the server names them by their path.
const CDN: &str = "https://mmg.whatsapp.net";

impl Ingest {
    pub(super) async fn channel_command(
        &self,
        client: &Client,
        command: ChannelCommand,
    ) -> Result<()> {
        match command {
            ChannelCommand::Refresh => {
                self.refresh_channels(client).await;
                Ok(())
            }
            ChannelCommand::Explore { view, query } => {
                let result = self
                    .explore(client, view, &query)
                    .await
                    .map_err(|error| failure("explore", &error));
                self.out.send(Event::Channels(ChannelEvent::Explored {
                    view,
                    query,
                    result,
                }));
                Ok(())
            }
            ChannelCommand::Open(jid) => {
                if let Err(error) = self.open_channel(client, &jid).await {
                    paths::debug_log(&format!("channels: open failed: {error:#}"));
                }
                Ok(())
            }
            ChannelCommand::Live(jid) => {
                let parsed: Jid = jid.parse().context("channel id")?;
                match client.newsletter().subscribe_live_updates(parsed).await {
                    Ok(seconds) => {
                        self.out
                            .send(Event::Channels(ChannelEvent::Live { jid, seconds }));
                    }
                    Err(error) => paths::debug_log(&format!("channels: no live counts: {error}")),
                }
                Ok(())
            }
            ChannelCommand::Follow(jid) => {
                let result = self.follow(client, &jid).await.map(|()| true);
                self.followed(jid, result);
                Ok(())
            }
            ChannelCommand::Unfollow(jid) => {
                let result = self.unfollow(client, &jid).await.map(|()| false);
                self.followed(jid, result);
                Ok(())
            }
            ChannelCommand::Mute { jid, muted } => {
                let parsed: Jid = jid.parse().context("channel id")?;
                client.newsletter().set_admin_mute(&parsed, muted).await?;
                self.db.write(|b| b.set_channel_muted(&jid, muted))?;
                paths::debug_log(if muted {
                    "channels: muted"
                } else {
                    "channels: unmuted"
                });
                self.out.send(Event::Channels(ChannelEvent::Changed));
                Ok(())
            }
            ChannelCommand::React { jid, id, emoji } => {
                let result = self.react(client, &jid, &id, &emoji).await;
                // Back to what the store holds, ours included when it went out.
                self.out.send(Event::Channels(ChannelEvent::Updates(jid)));
                result
            }
            ChannelCommand::Create {
                name,
                description,
                picture,
            } => {
                let result = self
                    .create(client, &name, &description, picture.as_deref())
                    .await
                    .map_err(|error| failure("create", &error));
                if result.is_ok() {
                    self.out.send(Event::Channels(ChannelEvent::Changed));
                }
                self.out
                    .send(Event::Channels(ChannelEvent::Created(result)));
                Ok(())
            }
            ChannelCommand::Lookup(text) => {
                let result = self
                    .lookup(client, &text)
                    .await
                    .map_err(|error| failure("lookup", &error));
                self.out.send(Event::Channels(ChannelEvent::Found(result)));
                Ok(())
            }
        }
    }

    /// The followed channels, their newest updates, and suggestions.
    async fn refresh_channels(&self, client: &Client) {
        match client.newsletter().list_subscribed().await {
            Ok(list) => {
                let channels: Vec<Channel> = list
                    .iter()
                    .map(|meta| of_metadata(meta, Some(true)))
                    .collect();
                for channel in &channels {
                    self.picture_may_have_changed(channel);
                }
                match self.db.write(|b| b.set_followed_channels(&channels)) {
                    Ok(()) => paths::debug_log(&format!("channels: {} followed", channels.len())),
                    Err(error) => paths::debug_log(&format!("channels: not stored: {error:#}")),
                }
                self.out.send(Event::Channels(ChannelEvent::Changed));
                let mut stored = 0;
                for channel in channels.iter().take(AT_ONCE) {
                    match self.fetch_updates(client, &channel.jid, NEWEST, true).await {
                        Ok(n) => stored += n,
                        Err(error) => {
                            paths::debug_log(&format!("channels: updates not read: {error}"));
                        }
                    }
                }
                if stored > 0 {
                    paths::debug_log(&format!("channels: {stored} new updates"));
                    self.out.send(Event::ChatChanged);
                }
                self.out.send(Event::Channels(ChannelEvent::Changed));
            }
            Err(error) => paths::debug_log(&format!("channels: list failed: {error}")),
        }
        let suggested = self
            .suggested(client)
            .await
            .map_err(|error| failure("suggestions", &error));
        self.out
            .send(Event::Channels(ChannelEvent::Suggested(suggested)));
    }

    /// A channel's details, its newest updates and our reactions on them.
    async fn open_channel(&self, client: &Client, jid: &str) -> Result<()> {
        let parsed: Jid = jid.parse().context("channel id")?;
        let meta = client.newsletter().get_metadata(&parsed).await?;
        let followed = meta
            .role
            .as_ref()
            .map(|role| *role != NewsletterRole::Guest);
        let channel = of_metadata(&meta, followed);
        self.picture_may_have_changed(&channel);
        self.db.write(|b| b.upsert_channel(&channel, followed))?;
        self.out.send(Event::Channels(ChannelEvent::Changed));
        let stored = self
            .fetch_updates(client, jid, PAGE, followed == Some(true))
            .await?;
        paths::debug_log(&format!("channels: opened, {stored} new updates"));
        match client.newsletter().get_my_addons(&parsed, PAGE).await {
            Ok(addons) => {
                let _ = self.db.write(|b| {
                    for addon in &addons {
                        let mine = addon.reaction.as_ref().map(|r| r.code.as_str());
                        b.set_channel_mine(jid, addon.server_id, mine.filter(|m| !m.is_empty()))?;
                    }
                    Ok(())
                });
            }
            Err(error) => paths::debug_log(&format!("channels: own reactions not read: {error}")),
        }
        self.out.send(Event::ChatChanged);
        self.out
            .send(Event::Channels(ChannelEvent::Updates(jid.to_owned())));
        Ok(())
    }

    /// Stores a channel's newest `count` updates with their counts. Updates newer than the
    /// newest stored one count as unread when `unread` (a followed channel seen before).
    async fn fetch_updates(
        &self,
        client: &Client,
        jid: &str,
        count: u32,
        unread: bool,
    ) -> Result<usize> {
        let parsed: Jid = jid.parse().context("channel id")?;
        let newest = self.db.channel_newest(jid)?;
        let messages = client
            .newsletter()
            .get_messages(parsed, count, None)
            .await?;
        let mut stored = 0;
        let mut downloads = Vec::new();
        self.db.write(|b| {
            for message in &messages {
                if store_update(b, jid, message, newest.filter(|_| unread))? {
                    stored += 1;
                    if let Some(raw) = &message.message
                        && let Some(kind) = autodownload::kind_of(raw)
                    {
                        downloads.push((update_id(message), kind));
                    }
                }
            }
            Ok(())
        })?;
        // Photos are kept like a chat's, for the channel being looked at.
        if count == PAGE {
            for (id, kind) in downloads {
                self.downloads.queue(jid, &id, kind);
            }
        }
        Ok(stored)
    }

    async fn follow(&self, client: &Client, jid: &str) -> Result<()> {
        let parsed: Jid = jid.parse().context("channel id")?;
        let meta = client.newsletter().join(&parsed).await?;
        let channel = Channel {
            role: Role::Follower,
            ..of_metadata(&meta, Some(true))
        };
        self.db.write(|b| b.upsert_channel(&channel, Some(true)))?;
        paths::debug_log("channels: followed one");
        Ok(())
    }

    async fn unfollow(&self, client: &Client, jid: &str) -> Result<()> {
        let parsed: Jid = jid.parse().context("channel id")?;
        client.newsletter().leave(&parsed).await?;
        self.db.write(|b| b.set_channel_followed(jid, false))?;
        paths::debug_log("channels: unfollowed one");
        Ok(())
    }

    fn followed(&self, jid: String, result: Result<bool>) {
        let result = result.map_err(|error| failure("follow", &error));
        if result.is_ok() {
            self.out.send(Event::Channels(ChannelEvent::Changed));
            self.out.send(Event::ChatChanged);
        }
        self.out
            .send(Event::Channels(ChannelEvent::Followed { jid, result }));
    }

    async fn react(&self, client: &Client, jid: &str, id: &str, emoji: &str) -> Result<()> {
        let server_id = self
            .db
            .channel_server_id(jid, id)?
            .context(said!("this update cannot take reactions yet"))?;
        let parsed: Jid = jid.parse().context("channel id")?;
        client
            .newsletter()
            .send_reaction_raw(&parsed, server_id, emoji)
            .await?;
        self.db.write(|b| b.react_in_channel(jid, id, emoji))?;
        paths::debug_log(if emoji.is_empty() {
            "channels: reaction taken back"
        } else {
            "channels: reacted"
        });
        Ok(())
    }

    async fn create(
        &self,
        client: &Client,
        name: &str,
        description: &str,
        picture: Option<&std::path::Path>,
    ) -> Result<String> {
        let description = Some(description.trim()).filter(|d| !d.is_empty());
        let mut meta = client.newsletter().create(name.trim(), description).await?;
        if let Some(path) = picture {
            let jpeg = std::fs::read(path)
                .context("read the picture")
                .and_then(|data| super::profile_jpeg(&data));
            match jpeg {
                Ok(jpeg) => match client.newsletter().set_picture(&meta.jid, &jpeg).await {
                    Ok(updated) => meta = updated,
                    Err(error) => paths::debug_log(&format!("channels: picture not set: {error}")),
                },
                Err(error) => paths::debug_log(&format!("channels: picture not read: {error:#}")),
            }
        }
        let channel = Channel {
            role: Role::Owner,
            ..of_metadata(&meta, Some(true))
        };
        self.db.write(|b| b.upsert_channel(&channel, Some(true)))?;
        paths::debug_log("channels: created one");
        Ok(channel.jid)
    }

    async fn lookup(&self, client: &Client, text: &str) -> Result<Channel> {
        let code = crate::channels::invite_code(text).context(said!("not a channel link"))?;
        let meta = client.newsletter().get_metadata_by_invite(&code).await?;
        let followed = meta
            .role
            .as_ref()
            .map(|role| *role != NewsletterRole::Guest);
        let channel = of_metadata(&meta, followed);
        self.db.write(|b| b.upsert_channel(&channel, followed))?;
        Ok(self.db.channel(&channel.jid)?.unwrap_or(channel))
    }

    /// The channels WhatsApp recommends, or its directory's recommended list when that fails.
    async fn suggested(&self, client: &Client) -> Result<Vec<Channel>> {
        let request = whatsapp_rust::mex_operation!(
            whatsapp_rust::wacore::iq::mex_operations::fetch_recommended_newsletters
        )
        .raw_request(serde_json::json!({
            "fetch_status_metadata": false,
            "input": { "limit": SUGGESTED },
        }));
        let recommended = match client.mex().execute(request).await {
            Ok(response) => response
                .data
                .as_ref()
                .map(|data| directory_results(&data["xwa2_newsletters_recommended"]))
                .unwrap_or_default(),
            Err(error) => {
                paths::debug_log(&format!("channels: recommendations failed: {error}"));
                Vec::new()
            }
        };
        let channels = if recommended.is_empty() {
            self.directory(client, Directory::Recommended, SUGGESTED)
                .await?
        } else {
            recommended
        };
        self.keep_seen(&channels)
    }

    async fn explore(&self, client: &Client, view: Directory, query: &str) -> Result<Vec<Channel>> {
        let query = query.trim();
        let channels = if query.is_empty() {
            self.directory(client, view, DIRECTORY).await?
        } else {
            let request = whatsapp_rust::mex_operation!(
            whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_directory_search_results
        )
            .raw_request(serde_json::json!({
                "fetch_status_metadata": false,
                "input": { "search_text": query, "limit": DIRECTORY },
            }));
            let response = client.mex().execute(request).await?;
            let data = response.data.context("no data")?;
            directory_results(&data["xwa2_newsletters_directory_search"])
        };
        paths::debug_log(&format!("channels: directory gave {}", channels.len()));
        self.keep_seen(&channels)
    }

    async fn directory(
        &self,
        client: &Client,
        view: Directory,
        limit: i64,
    ) -> Result<Vec<Channel>> {
        let request = whatsapp_rust::mex_operation!(
            whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_directory_list
        )
        .raw_request(serde_json::json!({
            "fetch_status_metadata": false,
            "input": { "view": view.wire(), "limit": limit },
        }));
        let response = client.mex().execute(request).await?;
        let data = response.data.context("no data")?;
        Ok(directory_results(&data["xwa2_newsletters_directory_list"]))
    }

    /// Keeps directory channels in the store (their pictures are found there) and answers
    /// them as stored, with what the store knows (followed, muted).
    fn keep_seen(&self, channels: &[Channel]) -> Result<Vec<Channel>> {
        self.db.write(|b| {
            for channel in channels {
                b.upsert_channel(channel, None)?;
            }
            Ok(())
        })?;
        Ok(channels
            .iter()
            .map(|c| {
                self.db
                    .channel(&c.jid)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| c.clone())
            })
            .collect())
    }

    /// A picture other than the stored one: the kept copy goes and the window asks again.
    fn picture_may_have_changed(&self, channel: &Channel) {
        let Ok(Some(known)) = self.db.channel(&channel.jid) else {
            return;
        };
        if channel.picture.is_some() && known.picture != channel.picture {
            let _ = std::fs::remove_file(avatar_dir().join(avatar_file(&channel.jid)));
            self.out.send(Event::Avatar {
                jid: channel.jid.clone(),
                bytes: None,
            });
        }
    }

    /// Where a channel's picture is: the server named its path when it listed the channel.
    pub(super) fn channel_picture_url(&self, chat: &str) -> Result<Option<String>> {
        let channel = self.db.channel(chat)?.context("channel not listed yet")?;
        Ok(channel.picture.map(|path| picture_url(&path)))
    }

    /// Notes the server's id of a live channel update: reactions name it.
    pub(super) fn note_channel_update(&self, chat: &str, id: &str, server_id: u64) {
        if let Err(error) = self
            .db
            .write(|b| b.set_channel_update(chat, id, server_id, None))
        {
            paths::debug_log(&format!("channels: update not noted: {error:#}"));
        }
    }

    /// New reaction counts and poll tallies of a channel's updates.
    pub(super) fn channel_counts(
        &self,
        update: &whatsapp_rust::types::events::NewsletterLiveUpdate,
    ) {
        let chat = update.newsletter_jid.to_non_ad_string();
        let mut changed = 0;
        let result = self.db.write(|b| {
            for message in &update.messages {
                let reactions: Vec<(String, u64)> = message
                    .reactions
                    .iter()
                    .map(|r| (r.code.clone(), r.count))
                    .collect();
                let votes: Vec<(String, u64)> = message
                    .votes
                    .iter()
                    .map(|v| (hex(&v.option_hash), v.count))
                    .collect();
                let votes = (!votes.is_empty()).then_some(votes.as_slice());
                if b.set_channel_counts(&chat, message.server_id, &reactions, votes)? {
                    changed += 1;
                }
            }
            Ok(())
        });
        match result {
            Ok(()) if changed > 0 => {
                self.out.send(Event::Channels(ChannelEvent::Updates(chat)));
            }
            Ok(()) => {}
            Err(error) => paths::debug_log(&format!("channels: counts not stored: {error:#}")),
        }
    }
}

/// Stores one update from a channel's history; true when it was new. `unread_after`: updates
/// newer than this count as unread.
fn store_update(
    b: &crate::db::Batch<'_>,
    chat: &str,
    message: &NewsletterMessage,
    unread_after: Option<i64>,
) -> Result<bool> {
    let id = update_id(message);
    let reactions: Vec<(String, u64)> = message
        .reactions
        .iter()
        .map(|r| (r.code.clone(), r.count))
        .collect();
    let votes: Vec<(String, u64)> = message
        .votes
        .iter()
        .map(|v| (hex(&v.option_hash), v.count))
        .collect();
    let ts = message.timestamp.min(i64::MAX as u64) as i64;
    let Some(raw) = &message.message else {
        // A revoked update keeps its envelope and loses its body.
        if message.edit == EditAttribute::AdminRevoke {
            b.set_deleted(chat, &id)?;
        }
        return Ok(false);
    };
    if !matches!(convert::parse(raw), Parsed::Content { .. }) {
        return Ok(false);
    }
    let inserted = b.insert_message(&Stored {
        chat,
        id: &id,
        sender: chat,
        push_name: None,
        from_me: message.is_sender,
        ts,
        status: if message.is_sender {
            Status::Sent
        } else {
            Status::None
        },
        raw: Some(raw),
        notice: None,
    })?;
    b.set_channel_update(chat, &id, message.server_id, Some((&reactions, &votes)))?;
    if inserted && !message.is_sender && unread_after.is_some_and(|newest| ts > newest) {
        b.bump_unread(chat)?;
    }
    Ok(inserted)
}

/// The id an update is stored by: its message id, as live updates arrive with, or the server's.
fn update_id(message: &NewsletterMessage) -> String {
    message
        .message_id
        .as_ref()
        .map(|id| id.to_string())
        .unwrap_or_else(|| format!("server-{}", message.server_id))
}

fn of_metadata(meta: &NewsletterMetadata, followed: Option<bool>) -> Channel {
    let role = match meta.role {
        Some(NewsletterRole::Owner) => Role::Owner,
        Some(NewsletterRole::Admin) => Role::Admin,
        Some(NewsletterRole::Subscriber) => Role::Follower,
        // A guest, or a role this version does not know.
        _ => Role::Guest,
    };
    Channel {
        jid: meta.jid.to_non_ad_string(),
        name: meta.name.clone(),
        description: meta.description.clone(),
        followers: meta.subscriber_count,
        verified: meta.verification == NewsletterVerification::Verified,
        picture: meta
            .preview_url
            .clone()
            .or_else(|| meta.picture_url.clone()),
        invite: meta.invite_code.clone(),
        role,
        muted: meta.muted.unwrap_or(false),
        followed: followed.unwrap_or(false),
        created: meta.creation_time.map(|t| t.min(i64::MAX as u64) as i64),
    }
}

/// The channels of a directory answer (`{result: [{id, thread_metadata}]}`).
fn directory_results(list: &Value) -> Vec<Channel> {
    let Some(results) = list["result"].as_array() else {
        return Vec::new();
    };
    results.iter().filter_map(directory_channel).collect()
}

fn directory_channel(value: &Value) -> Option<Channel> {
    let jid: Jid = value["id"].as_str()?.parse().ok()?;
    if jid.server != whatsapp_rust::Server::Newsletter {
        return None;
    }
    let thread = &value["thread_metadata"];
    let text = |field: &str| {
        thread[field]["text"]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let number = |value: &Value| {
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
    };
    Some(Channel {
        jid: jid.to_non_ad_string(),
        name: text("name").unwrap_or_default(),
        description: text("description"),
        followers: number(&thread["subscribers_count"]).unwrap_or(0),
        verified: thread["verification"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("verified")),
        picture: thread["preview"]["direct_path"]
            .as_str()
            .or_else(|| thread["picture"]["direct_path"].as_str())
            .map(str::to_owned),
        invite: thread["invite"].as_str().map(str::to_owned),
        created: number(&thread["creation_time"]).map(|t| t.min(i64::MAX as u64) as i64),
        ..Default::default()
    })
}

fn picture_url(path: &str) -> String {
    if path.starts_with("https://") {
        path.to_owned()
    } else {
        format!("{CDN}{path}")
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What failed, for the window; the log keeps only the step.
fn failure(step: &str, error: &anyhow::Error) -> String {
    paths::debug_log(&format!("channels: {step} failed"));
    crate::i18n::on_screen(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_answers_become_channels() {
        let answer = serde_json::json!({
            "result": [
                {
                    "id": "120363000000000100@newsletter",
                    "thread_metadata": {
                        "name": { "text": "Daily News" },
                        "description": { "text": "  " },
                        "subscribers_count": "110400",
                        "verification": "VERIFIED",
                        "picture": { "direct_path": "/v/t61/big.jpg" },
                        "preview": { "direct_path": "/v/t61/small.jpg" },
                        "invite": "0029VaABCDEFghijklmnop12"
                    }
                },
                { "id": "12345@s.whatsapp.net", "thread_metadata": {} },
                {
                    "id": "120363000000000101@newsletter",
                    "thread_metadata": { "name": { "text": "Food" }, "subscribers_count": 950 }
                }
            ]
        });
        let channels = directory_results(&answer);
        assert_eq!(channels.len(), 2, "not a channel: left out");
        let news = &channels[0];
        assert_eq!(news.name, "Daily News");
        assert_eq!(news.description, None);
        assert_eq!(news.followers, 110_400);
        assert!(news.verified);
        assert_eq!(news.picture.as_deref(), Some("/v/t61/small.jpg"));
        assert_eq!(news.invite.as_deref(), Some("0029VaABCDEFghijklmnop12"));
        assert!(!news.followed);
        assert_eq!(channels[1].followers, 950);
        assert!(!channels[1].verified);
        assert!(directory_results(&serde_json::json!(null)).is_empty());
    }

    #[test]
    fn picture_paths_become_addresses() {
        assert_eq!(
            picture_url("/v/t61.24694-24/a.jpg?ccb=1"),
            "https://mmg.whatsapp.net/v/t61.24694-24/a.jpg?ccb=1"
        );
        assert_eq!(
            picture_url("https://pps.whatsapp.net/x.jpg"),
            "https://pps.whatsapp.net/x.jpg"
        );
    }
}
