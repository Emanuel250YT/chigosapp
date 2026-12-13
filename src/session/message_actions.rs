//! What the starred view and the media of every chat do to stored messages: starring and
//! unstarring (app state, so the phone follows, and the phone's own stars and history sync's
//! applied here), deleting for me (here and on the phone, both ways) and forwarding (each file
//! uploaded again, never sent by its old media reference).

use std::sync::Arc;

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::{Body, ChatId, ChatKind, Message};
use crate::paths;
use crate::session::{Event, Ingest, Upload, media_dir};

/// What the window asks of stored messages.
#[derive(Debug)]
pub enum MessageCommand {
    /// Stars or unstars a message, here and on the phone.
    Star {
        chat: ChatId,
        target: String,
        star: bool,
    },
    /// Deletes messages of a chat for me: here and on the phone, never for the others.
    DeleteForMe { chat: ChatId, ids: Vec<String> },
    /// Forwards messages (chat, id) to each of `targets`.
    Forward {
        targets: Vec<ChatId>,
        items: Vec<(ChatId, String)>,
    },
}

/// The error a command reports: the app's own words only. The library's errors may name people
/// or chats, and command errors go to the log.
pub(super) fn plain(what: crate::i18n::Said) -> anyhow::Error {
    anyhow::Error::msg(what)
}

/// WhatsApp forwards to at most this many chats at once.
pub const FORWARD_TO_AT_MOST: usize = 5;

impl Ingest {
    pub(super) async fn message_command(
        &self,
        client: &Arc<Client>,
        command: MessageCommand,
    ) -> Result<()> {
        match command {
            MessageCommand::Star { chat, target, star } => {
                let what = if star {
                    said!("Could not star the message")
                } else {
                    said!("Could not unstar the message")
                };
                self.star(client, &chat, &target, star)
                    .await
                    .map_err(|_| plain(what))
            }
            MessageCommand::DeleteForMe { chat, ids } => self
                .delete_for_me(client, &chat, &ids)
                .await
                .map_err(|_| plain(said!("Could not delete the messages"))),
            MessageCommand::Forward { targets, items } => {
                self.forward(client, &targets, &items).await;
                Ok(())
            }
        }
    }

    /// The reference app-state actions name a stored message by: the chat as the phone names
    /// it (its LID once its app state does), and the sender in groups.
    fn reference_parts(&self, chat: &str, stored: &Message) -> Result<(Jid, Option<Jid>)> {
        let jid: Jid = match self.db.sync_jid(chat).ok().flatten() {
            Some(synced) => synced.parse().context("synced chat id")?,
            None => chat.parse().context("chat id")?,
        };
        let sender = if stored.from_me || ChatKind::of(chat) != ChatKind::Group {
            None
        } else {
            Some(stored.sender.parse().context("sender id")?)
        };
        Ok((jid, sender))
    }

    async fn star(&self, client: &Client, chat: &str, target: &str, star: bool) -> Result<()> {
        let stored = self
            .db
            .message(chat, target)?
            .context(said!("the message is not here"))?;
        let (jid, sender) = self.reference_parts(chat, &stored)?;
        let reference = MessageRef::new(
            &jid,
            MessageId::new(&stored.id)?,
            sender.as_ref(),
            stored.from_me,
        )?;
        let actions = client.chat_actions();
        if star {
            actions.star_message(&reference).await?;
        } else {
            actions.unstar_message(&reference).await?;
        }
        let at = chrono::Utc::now().timestamp_millis();
        self.db.write(|b| b.set_star(chat, target, star, at))?;
        paths::debug_log(if star {
            "starred: a message was starred"
        } else {
            "starred: a message was unstarred"
        });
        self.out.send(Event::Starred(Some(chat.to_owned())));
        Ok(())
    }

    /// A star or unstar made on the phone (or another linked device).
    pub(super) async fn star_update(
        &self,
        client: &Client,
        update: &whatsapp_rust::wacore::types::events::StarUpdate,
    ) {
        let chat = self.chat_key(client, &update.chat_jid).await;
        let starred = update.action.starred.unwrap_or(false);
        let at = update
            .action_timestamp
            .unwrap_or(update.timestamp)
            .as_millis();
        let stored = self.db.write(|b| {
            b.set_sync_jid(&chat, &update.chat_jid.to_non_ad_string())?;
            b.set_star(&chat, &update.message_id, starred, at)
        });
        match stored {
            Ok(true) => self.out.send(Event::Starred(Some(chat))),
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("starred: not stored: {error:#}")),
        }
    }

    async fn delete_for_me(&self, client: &Client, chat: &str, ids: &[String]) -> Result<()> {
        let mut done = Vec::new();
        let mut failed = None;
        for id in ids {
            let Some(stored) = self.db.message(chat, id)? else {
                continue;
            };
            let sent = async {
                let (jid, sender) = self.reference_parts(chat, &stored)?;
                let reference = MessageRef::new(
                    &jid,
                    MessageId::new(&stored.id)?,
                    sender.as_ref(),
                    stored.from_me,
                )?;
                client
                    .chat_actions()
                    .delete_message_for_me(&reference, true, Some(stored.ts * 1000))
                    .await?;
                anyhow::Ok(())
            }
            .await;
            match sent {
                Ok(()) => done.push(id.clone()),
                Err(error) => failed = Some(error),
            }
        }
        self.forget(chat, &done)?;
        if !done.is_empty() {
            paths::debug_log(&format!("messages: {} deleted for me", done.len()));
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Takes deleted messages out of the store and their files off the disk, and tells the
    /// window.
    fn forget(&self, chat: &str, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let gone = self.db.write(|b| b.delete_for_me(chat, ids))?;
        crate::session::chat_actions::forget_files(&media_dir(), chat, &gone);
        self.out.send(Event::DeletedForMe {
            chat: chat.to_owned(),
            ids: gone,
        });
        self.out.send(Event::ChatChanged);
        Ok(())
    }

    /// A message deleted for me on the phone (or another linked device).
    pub(super) async fn deleted_for_me_elsewhere(
        &self,
        client: &Client,
        update: &whatsapp_rust::wacore::types::events::DeleteMessageForMeUpdate,
    ) {
        let chat = self.chat_key(client, &update.chat_jid).await;
        if let Err(error) = self.forget(&chat, std::slice::from_ref(&update.message_id)) {
            paths::debug_log(&format!("messages: deletion for me not applied: {error:#}"));
        }
    }

    /// Sends each item to each target as a new message marked forwarded. Files are downloaded
    /// first when needed and uploaded again. Failures are counted in one notice.
    async fn forward(&self, client: &Arc<Client>, targets: &[ChatId], items: &[(ChatId, String)]) {
        let mut failed = 0;
        let mut sent = 0;
        for (chat, id) in items {
            let message = match self.forwardable(client, chat, id).await {
                Ok(message) => message,
                // The error may name the chat: the log gets a fixed line.
                Err(_) => {
                    paths::debug_log("forward: a message could not be prepared");
                    failed += targets.len();
                    continue;
                }
            };
            for target in targets.iter().take(FORWARD_TO_AT_MOST) {
                match self.send(client, target, message.clone()).await {
                    Ok(()) => sent += 1,
                    Err(_) => failed += 1,
                }
            }
        }
        paths::debug_log(&format!("forward: {sent} sent, {failed} failed"));
        if failed > 0 {
            self.out.send(Event::Notice(tn!(
                "{n} message could not be forwarded|{n} messages could not be forwarded",
                n = failed
            )));
        }
    }

    /// The message a forward sends: a file uploaded again (with its caption), or the text with
    /// its link preview, marked forwarded.
    async fn forwardable(&self, client: &Client, chat: &str, id: &str) -> Result<wa::Message> {
        let stored = self
            .db
            .message(chat, id)?
            .context(said!("the message is not here"))?;
        let raw = self
            .db
            .raw(chat, id)?
            .context(said!("the message is not here"))?;
        let mut message = match &stored.body {
            Body::Image { caption, .. }
            | Body::Video { caption, .. }
            | Body::Document { caption, .. } => {
                let path = self.download(client, chat, id).await?;
                let document = matches!(stored.body, Body::Document { .. });
                let caption = caption.clone().unwrap_or_default();
                let how = Upload {
                    document,
                    view_once: false,
                };
                let mut message = self.upload(client, &path, caption, how).await?;
                if matches!(stored.body, Body::Video { gif: true, .. })
                    && let Some(video) = message.video_message.as_option_mut()
                {
                    video.gif_playback = Some(true);
                }
                message
            }
            // An edited text goes as it reads now.
            Body::Text(text) if stored.edited => {
                wa::Message::text(crate::i18n::written(text).into_owned())
            }
            Body::Text(_) => {
                let base = raw.get_base_message();
                match base.extended_text_message.as_option() {
                    Some(text) => {
                        let mut text = text.clone();
                        text.context_info = MessageField::none();
                        let mut message = wa::Message::default();
                        message.extended_text_message = MessageField::some(text);
                        message
                    }
                    None => wa::Message::text(base.conversation.clone().unwrap_or_default()),
                }
            }
            _ => anyhow::bail!(said!("this message cannot be forwarded")),
        };
        let score = raw
            .get_base_message()
            .extended_text_message
            .as_option()
            .and_then(|text| text.context_info.as_option())
            .and_then(|context| context.forwarding_score)
            .unwrap_or(0);
        let mut context = wa::ContextInfo::default();
        context.is_forwarded = Some(true);
        context.forwarding_score = Some(score.saturating_add(1));
        message.set_context_info(context);
        Ok(message)
    }
}

/// A star history sync names: the message is starred unless a change was synced already.
pub(super) fn store_history_star(
    b: &crate::db::Batch,
    chat: &str,
    id: &str,
    info: &wa::WebMessageInfo,
) -> Result<()> {
    if info.starred == Some(true) {
        b.star_from_history(chat, id)?;
    }
    Ok(())
}
