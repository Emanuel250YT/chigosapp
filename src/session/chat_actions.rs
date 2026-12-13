//! The chat list's menu: pin, archive, mute, mark as read, clear, delete and exit a group. Each
//! goes to the account's app state (so the phone and other linked devices follow) and is
//! applied to the store here. Clearing and deleting chats the phone did arrive here too.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::{ClearChatOptions, MediaDeletion, SyncActionMessageRange, message_range};

use crate::db::ChatFlag;
use crate::model::ChatKind;
use crate::paths;
use crate::session::{Event, Ingest, media_dir, media_name};

/// Mutes last this long, as on the phone.
pub const EIGHT_HOURS: i64 = 8 * 3600;
pub const ONE_WEEK: i64 = 7 * 24 * 3600;

/// What the chat list's menu asks for one chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatAction {
    Pin(bool),
    Archive(bool),
    /// Muted for this many seconds; `None`: until unmuted.
    Mute(Option<i64>),
    Unmute,
    MarkRead,
    /// Marks the chat unread, as the phone's "Mark as unread" does.
    MarkUnread,
    /// Deletes the messages, on this computer and the phone; the chat stays listed.
    Clear,
    Delete,
    /// Leaves a group.
    Exit,
}

impl ChatAction {
    /// What the notice says when it fails, with the library's error.
    fn failure(self, error: &dyn std::fmt::Display) -> String {
        match self {
            Self::Pin(true) => t!("Could not pin the chat: {error}", error = error),
            Self::Pin(false) => t!("Could not unpin the chat: {error}", error = error),
            Self::Archive(true) => t!("Could not archive the chat: {error}", error = error),
            Self::Archive(false) => t!("Could not unarchive the chat: {error}", error = error),
            Self::Mute(_) => t!("Could not mute the chat: {error}", error = error),
            Self::Unmute => t!("Could not unmute the chat: {error}", error = error),
            Self::MarkRead => t!("Could not mark the chat as read: {error}", error = error),
            Self::MarkUnread => t!("Could not mark the chat as unread: {error}", error = error),
            Self::Clear => t!("Could not clear the chat: {error}", error = error),
            Self::Delete => t!("Could not delete the chat: {error}", error = error),
            Self::Exit => t!("Could not exit the group: {error}", error = error),
        }
    }
}

/// Read receipts a "mark as read" sends at most: the newest messages others sent.
const READ_AT_MOST: usize = 50;

impl Ingest {
    pub(super) async fn chat_action(&self, client: &Client, chat: &str, action: ChatAction) {
        match self.run_chat_action(client, chat, action).await {
            Ok(()) => {
                paths::debug_log(&format!("chats: {:?} done", kind_of(action)));
                self.out.send(Event::ChatChanged);
            }
            Err(error) => {
                paths::debug_log(&format!("chats: {:?} failed: {error:#}", kind_of(action)));
                self.out.send(Event::Notice(action.failure(&error)));
            }
        }
    }

    async fn run_chat_action(&self, client: &Client, chat: &str, action: ChatAction) -> Result<()> {
        // Named as the phone names it: by the LID once its app state does.
        let jid: Jid = match self.db.sync_jid(chat).ok().flatten() {
            Some(synced) => synced.parse().context("synced chat id")?,
            None => chat.parse().context("chat id")?,
        };
        paths::debug_log(&format!(
            "chats: {} keyed by {}",
            kind_of(action),
            if jid.is_lid() {
                "lid"
            } else if ChatKind::of(chat) == ChatKind::Group {
                "group"
            } else {
                "number"
            }
        ));
        let actions = client.chat_actions();
        let range = self.range(chat, &jid);
        let now = paths::now_secs();
        match action {
            ChatAction::Pin(pin) => {
                if pin {
                    actions.pin_chat(&jid).await?;
                } else {
                    actions.unpin_chat(&jid).await?;
                }
                self.db
                    .write(|b| b.set_chat_flag(chat, ChatFlag::Pinned, pin as i64))?;
            }
            ChatAction::Archive(archive) => {
                if archive {
                    actions.archive_chat(&jid, range).await?;
                } else {
                    actions.unarchive_chat(&jid, range).await?;
                }
                self.db
                    .write(|b| b.set_chat_flag(chat, ChatFlag::Archived, archive as i64))?;
            }
            ChatAction::Mute(Some(seconds)) => {
                let until = now + seconds;
                actions.mute_chat_until(&jid, until * 1000).await?;
                self.db
                    .write(|b| b.set_chat_flag(chat, ChatFlag::MutedUntil, until))?;
            }
            ChatAction::Mute(None) => {
                actions.mute_chat(&jid).await?;
                self.db
                    .write(|b| b.set_chat_flag(chat, ChatFlag::MutedUntil, -1))?;
            }
            ChatAction::Unmute => {
                actions.unmute_chat(&jid).await?;
                self.db
                    .write(|b| b.set_chat_flag(chat, ChatFlag::MutedUntil, 0))?;
            }
            ChatAction::MarkRead => {
                actions.mark_chat_as_read(&jid, true, range).await?;
                let unread = self.db.chat(chat)?.map_or(0, |c| c.unread as usize);
                self.db.write(|b| b.clear_unread(chat))?;
                // The senders see blue ticks, as when the chat is opened.
                let newest = self
                    .db
                    .newest_incoming(chat, unread.clamp(1, READ_AT_MOST))?;
                // Receipts go to the chat as messages are sent to it, like opening it does.
                let to: Jid = chat.parse().context("chat id")?;
                let group = ChatKind::of(chat) == ChatKind::Group;
                let mut by_sender: std::collections::BTreeMap<String, Vec<String>> =
                    Default::default();
                for (id, sender) in newest.into_iter().take(unread) {
                    by_sender
                        .entry(if group { sender } else { String::new() })
                        .or_default()
                        .push(id);
                }
                for (sender, ids) in by_sender {
                    let sender: Option<Jid> = if group { sender.parse().ok() } else { None };
                    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    client
                        .mark_as_read(&to, sender.as_ref(), &ids)
                        .await
                        .context("read receipt")?;
                }
            }
            ChatAction::MarkUnread => {
                actions.mark_chat_as_read(&jid, false, range).await?;
                // A chat marked unread with nothing new counts one, as on the phone.
                if self.db.chat(chat)?.is_some_and(|c| c.unread == 0) {
                    self.db.write(|b| b.bump_unread(chat))?;
                }
            }
            ChatAction::Clear => {
                // The phone keeps the pictures it saved to its gallery, as its own default.
                let options = ClearChatOptions::default().with_media(MediaDeletion::Keep);
                actions
                    .clear_chat_with_options(&jid, options, range)
                    .await?;
                let ids = self.db.write(|b| b.clear_chat(chat, None))?;
                forget_files(&media_dir(), chat, &ids);
                self.out.send(Event::ChatRemoved(chat.to_owned()));
            }
            ChatAction::Delete => {
                actions.delete_chat(&jid, false, range).await?;
                let ids = self.db.write(|b| b.delete_chat(chat, None))?;
                forget_files(&media_dir(), chat, &ids);
                self.out.send(Event::ChatRemoved(chat.to_owned()));
            }
            ChatAction::Exit => {
                client.groups().leave(jid.clone()).await?;
                self.db.write(|b| b.set_left(chat, true))?;
                self.out
                    .send(Event::Notice(t!("You left the group").to_owned()));
            }
        }
        Ok(())
    }

    /// The messages a chat action covers, named by the chat's newest one: the phone applies
    /// it to exactly those, not to anything newer it has that this computer has not seen.
    pub(super) fn range(&self, chat: &str, jid: &Jid) -> Option<SyncActionMessageRange> {
        let newest = self.db.newest_message(chat).ok()??;
        let sender: Option<Jid> = if newest.from_me || ChatKind::of(chat) != ChatKind::Group {
            None
        } else {
            Some(newest.sender.parse().ok()?)
        };
        let id = MessageId::new(&newest.id).ok()?;
        let reference = MessageRef::new(jid, id, sender.as_ref(), newest.from_me).ok()?;
        Some(message_range(newest.ts, None, [(reference, newest.ts)]))
    }

    /// The phone (or another linked device) deleted or cleared a chat: the same here, for the
    /// messages its range covers.
    pub(super) async fn chat_removed(
        &self,
        client: &Client,
        jid: &Jid,
        range: Option<&SyncActionMessageRange>,
        delete: bool,
        from_full_sync: bool,
    ) {
        // Seconds, as WhatsApp sends them; a value in milliseconds would cover everything, even
        // what came after the deletion, so it is read as milliseconds.
        let up_to = range
            .and_then(|r| r.last_message_timestamp)
            .map(|t| if t > 100_000_000_000 { t / 1000 } else { t });
        // A snapshot replayed long after cannot say what "everything" meant then.
        if up_to.is_none() && from_full_sync {
            return;
        }
        let chat = self.chat_key(client, jid).await;
        let result = self.db.write(|b| {
            if delete {
                b.delete_chat(&chat, up_to)
            } else {
                b.clear_chat(&chat, up_to)
            }
        });
        match result {
            Ok(ids) => {
                forget_files(&media_dir(), &chat, &ids);
                paths::debug_log(&format!(
                    "chats: {} on another device, {} messages",
                    if delete { "deleted" } else { "cleared" },
                    ids.len()
                ));
                self.out.send(Event::ChatRemoved(chat));
            }
            Err(error) => paths::debug_log(&format!("chats: removing failed: {error:#}")),
        }
    }
}

/// The action's kind without its details, for the log.
fn kind_of(action: ChatAction) -> &'static str {
    match action {
        ChatAction::Pin(_) => "pin",
        ChatAction::Archive(_) => "archive",
        ChatAction::Mute(_) | ChatAction::Unmute => "mute",
        ChatAction::MarkRead => "mark read",
        ChatAction::MarkUnread => "mark unread",
        ChatAction::Clear => "clear",
        ChatAction::Delete => "delete",
        ChatAction::Exit => "exit",
    }
}

/// Deletes the files downloaded for these messages of `chat` from `dir`: each one's file, its
/// preview, a half-written one, and a document's folder. A sticker's sound stays: the sticker
/// (a favorite, say) keeps playing it. Returns how many went.
pub fn forget_files(dir: &Path, chat: &str, ids: &[String]) -> usize {
    if ids.is_empty() {
        return 0;
    }
    let names: HashSet<String> = ids.iter().map(|id| media_name(chat, id)).collect();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let stem = name.split('.').next().unwrap_or_default();
        if !names.contains(stem) || name.contains(".sound.") {
            continue;
        }
        let gone = if path.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        removed += gone as usize;
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chats_own_files_go() {
        let dir = std::env::temp_dir().join(format!("chigosapp-chat-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mine = media_name("1@s.whatsapp.net", "A");
        let other_chat = media_name("2@s.whatsapp.net", "A");
        for file in [
            format!("{mine}.jpg"),
            format!("{mine}.preview.png"),
            format!("{mine}.sound.ogg"),
            format!("{other_chat}.jpg"),
        ] {
            std::fs::write(dir.join(file), b"x").unwrap();
        }
        std::fs::create_dir_all(dir.join(&mine).join("x")).unwrap();
        let removed = forget_files(&dir, "1@s.whatsapp.net", &["A".to_owned()]);
        assert_eq!(removed, 3);
        assert!(
            dir.join(format!("{other_chat}.jpg")).exists(),
            "the same id in another chat stays"
        );
        assert!(
            dir.join(format!("{mine}.sound.ogg")).exists(),
            "sticker sounds stay"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_read_as_sentences() {
        assert_eq!(
            ChatAction::Exit.failure(&"offline"),
            "Could not exit the group: offline"
        );
        assert_eq!(
            ChatAction::Mute(Some(EIGHT_HOURS)).failure(&"offline"),
            "Could not mute the chat: offline"
        );
    }
}
