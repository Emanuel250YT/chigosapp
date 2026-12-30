//! What the window does to stored messages: starring and unstarring (app state, so the phone
//! follows, and the phone's own stars and history sync's applied here), deleting for me (here and
//! on the phone, both ways), editing ours and deleting for everyone (ours, or a member's in a
//! group we admin), and forwarding (texts, photos, videos, GIFs, audio and voice messages,
//! documents, stickers with their sound, locations and contacts; each file uploaded again, never
//! sent by its old media reference).

use std::sync::Arc;

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::types::message::AddressingMode;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{GroupMetadata, GroupParticipant};

use crate::model::{Body, ChatId, ChatKind, Message};
use crate::paths;
use crate::session::{Event, Ingest, Upload, media_dir, mention};

/// Puts a fresh upload's reference on a media message (photo, audio, sticker...), in place of
/// the one it came with: a forward never sends an old reference, which may have expired.
macro_rules! fresh_reference {
    ($media:expr, $upload:expr) => {{
        let upload = &$upload;
        $media.url = Some(upload.url.clone());
        $media.direct_path = Some(upload.direct_path.clone());
        $media.media_key = Some(upload.media_key.to_vec());
        $media.file_sha256 = Some(upload.file_sha256.to_vec());
        $media.file_enc_sha256 = Some(upload.file_enc_sha256.to_vec());
        $media.file_length = Some(upload.file_length);
        $media.media_key_timestamp = Some(upload.media_key_timestamp);
    }};
}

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
    /// Edits our message: a text's new text, or a photo's or video's new caption.
    Edit {
        chat: ChatId,
        id: String,
        text: String,
        /// The people the new text mentions, as in [`crate::session::Command::SendText`].
        mentions: Vec<String>,
    },
    /// Deletes a message for everyone: ours, or a member's in a group we admin.
    Revoke { chat: ChatId, id: String },
    /// Whether we admin a group, for the delete dialog: answered with [`Event::GroupAdmin`].
    CheckAdmin { chat: ChatId },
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
            MessageCommand::Edit {
                chat,
                id,
                text,
                mentions,
            } => {
                let (text, mentions) = self.addressed(client, &chat, text, mentions).await;
                self.edit(client, &chat, &id, &text, mentions).await
            }
            MessageCommand::Revoke { chat, id } => self.revoke(client, &chat, &id).await,
            MessageCommand::CheckAdmin { chat } => {
                let admin = match chat.parse::<Jid>() {
                    Ok(jid) => match client.groups().fetch_metadata(&jid).await {
                        Ok(group) => we_admin(client, &group),
                        Err(_) => {
                            paths::debug_log("edits: a group's admins could not be read");
                            false
                        }
                    },
                    Err(_) => false,
                };
                self.out.send(Event::GroupAdmin { chat, admin });
                Ok(())
            }
        }
    }

    /// Sends an edit of our message and keeps it, so the message reads "edited" with its new
    /// text here, in the chat list and in searches.
    async fn edit(
        &self,
        client: &Client,
        chat: &str,
        id: &str,
        text: &str,
        mentions: Vec<String>,
    ) -> Result<()> {
        let stored = self
            .db
            .message(chat, id)?
            .context(said!("the message is not here"))?;
        if !crate::edits::may_send_edit(&stored, crate::paths::now_secs()) {
            return Err(plain(said!("This message can no longer be edited")));
        }
        let raw = self
            .db
            .raw(chat, id)?
            .context(said!("the message is not here"))?;
        let mut content = crate::edits::edit_content(&raw, text);
        mention(&mut content, mentions);
        let jid: Jid = chat.parse().context("chat id")?;
        let reference = MessageRef::new(&jid, MessageId::new(id)?, None, true)?;
        let request = whatsapp_rust::EditRequest::new(reference, content.clone());
        if client.edit_message(request).await.is_err() {
            // The library's error may name the chat: the log gets a fixed line.
            paths::debug_log("edits: an edit was not sent");
            return Err(plain(said!("Could not edit the message")));
        }
        self.db.write(|b| b.set_edit(chat, id, &content))?;
        paths::debug_log("edits: a message was edited");
        self.out.send(Event::Changed {
            chat: chat.to_owned(),
            id: id.to_owned(),
        });
        self.out.send(Event::ChatChanged);
        Ok(())
    }

    /// Deletes a message for everyone: ours with a sender revoke, a member's in a group we admin
    /// with an admin revoke naming its author as the group addresses them. It then shows as
    /// deleted here, as revokes that arrive do.
    async fn revoke(&self, client: &Client, chat: &str, id: &str) -> Result<()> {
        let stored = self
            .db
            .message(chat, id)?
            .context(said!("the message is not here"))?;
        let now = crate::paths::now_secs();
        let jid: Jid = chat.parse().context("chat id")?;
        let sent = if stored.from_me {
            if !crate::edits::can_revoke(&stored, now, false) {
                return Err(plain(said!(
                    "This message can no longer be deleted for everyone"
                )));
            }
            let reference = MessageRef::new(&jid, MessageId::new(id)?, None, true)?;
            client.revoke_message(&reference).await.map(|_| ())
        } else {
            let mut group = client
                .groups()
                .fetch_metadata(&jid)
                .await
                .map_err(|_| plain(said!("Could not delete the message for everyone")))?;
            if !we_admin(client, &group) {
                return Err(plain(said!(
                    "Only group admins can delete other people's messages"
                )));
            }
            if !crate::edits::can_revoke(&stored, now, true) {
                return Err(plain(said!(
                    "This message can no longer be deleted for everyone"
                )));
            }
            client
                .groups()
                .resolve_participant_addresses(&mut group)
                .await;
            let author = match address_in(&group, &stored.sender) {
                Some(author) => author,
                None => {
                    self.author_by_lookup(client, &group, &stored.sender)
                        .await?
                }
            };
            client
                .revoke_message_raw(
                    jid.clone(),
                    id.to_owned(),
                    whatsapp_rust::RevokeType::Admin {
                        original_sender: author,
                    },
                )
                .await
                .map(|_| ())
        };
        if sent.is_err() {
            paths::debug_log("edits: a deletion for everyone was not sent");
            return Err(plain(said!("Could not delete the message for everyone")));
        }
        self.db.write(|b| b.set_deleted(chat, id))?;
        paths::debug_log("edits: a message was deleted for everyone");
        self.out.send(Event::Changed {
            chat: chat.to_owned(),
            id: id.to_owned(),
        });
        self.out.send(Event::ChatChanged);
        Ok(())
    }

    /// The author of a message whose sender left the group: their number, or in a group that
    /// addresses people by LID their LID as the library knows it.
    async fn author_by_lookup(
        &self,
        client: &Client,
        group: &GroupMetadata,
        sender: &str,
    ) -> Result<Jid> {
        let jid: Jid = sender.parse().context("sender id")?;
        if group.addressing_mode == AddressingMode::Lid
            && !jid.is_lid()
            && let Ok(Some(entry)) = client.get_lid_pn_entry(&jid).await
        {
            return format!("{}@lid", entry.lid).parse().context("lid");
        }
        Ok(jid)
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

    /// The message a forward sends, marked forwarded: a photo, video or document uploaded again
    /// (with its caption), the text with its link preview, an audio or a sticker uploaded again
    /// as it came (a voice message stays one, a sticker keeps its sound), a location or a
    /// contact as they are.
    async fn forwardable(&self, client: &Client, chat: &str, id: &str) -> Result<wa::Message> {
        let stored = self
            .db
            .message(chat, id)?
            .context(said!("the message is not here"))?;
        let raw = self
            .db
            .raw(chat, id)?
            .context(said!("the message is not here"))?;
        anyhow::ensure!(
            stored.body.forwardable() && !raw.is_view_once(),
            said!("this message cannot be forwarded")
        );
        let base = raw.get_base_message();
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
            Body::Text(_) => match base.extended_text_message.as_option() {
                Some(text) => {
                    let mut text = text.clone();
                    text.context_info = MessageField::none();
                    let mut message = wa::Message::default();
                    message.extended_text_message = MessageField::some(text);
                    message
                }
                None => wa::Message::text(base.conversation.clone().unwrap_or_default()),
            },
            Body::Audio { .. } => {
                let mut audio = base
                    .audio_message
                    .as_option()
                    .context(said!("this message cannot be forwarded"))?
                    .clone();
                let path = self.download(client, chat, id).await?;
                let upload = upload_file(client, &path, MediaType::Audio).await?;
                fresh_reference!(audio, upload);
                audio.streaming_sidecar = upload.streaming_sidecar.clone();
                audio.context_info = MessageField::none();
                let mut message = wa::Message::default();
                message.audio_message = MessageField::some(audio);
                message
            }
            Body::Sticker { sound, .. } => {
                let original = base
                    .sticker_message
                    .as_option()
                    .context(said!("this message cannot be forwarded"))?;
                let path = self.download(client, chat, id).await?;
                let upload = upload_file(client, &path, MediaType::Sticker).await?;
                let mut sticker = original.clone();
                fresh_reference!(sticker, upload);
                sticker.context_info = MessageField::some(forwarded(&raw));
                sticker.audio = None;
                let mut message = wa::Message::default();
                message.sticker_message = MessageField::some(sticker);
                // The sound goes up again too, and the sticker inside its wrapper keeps the
                // forwarded mark (set above: the wrapper has no context of its own).
                if *sound && let Some(original) = crate::stickers::sound_of(original) {
                    let sound_path = self.sticker_sound(client, chat, id).await?;
                    let upload = upload_file(client, &sound_path, MediaType::Audio).await?;
                    let mut audio = original.clone();
                    fresh_reference!(audio, upload);
                    audio.streaming_sidecar = upload.streaming_sidecar.clone();
                    audio.context_info = MessageField::none();
                    message = crate::stickers::with_sound(message, audio);
                }
                return Ok(message);
            }
            Body::Location { .. } => {
                let mut location = match (
                    base.location_message.as_option(),
                    base.live_location_message.as_option(),
                ) {
                    (Some(location), _) => location.clone(),
                    // A live location goes on as where it was last.
                    (None, Some(live)) => {
                        let mut location = wa::message::LocationMessage::default();
                        location.degrees_latitude = live.degrees_latitude;
                        location.degrees_longitude = live.degrees_longitude;
                        location
                    }
                    (None, None) => anyhow::bail!(said!("this message cannot be forwarded")),
                };
                location.context_info = MessageField::none();
                let mut message = wa::Message::default();
                message.location_message = MessageField::some(location);
                message
            }
            Body::Contact { .. } => {
                let mut message = wa::Message::default();
                if let Some(contact) = base.contact_message.as_option() {
                    let mut contact = contact.clone();
                    contact.context_info = MessageField::none();
                    message.contact_message = MessageField::some(contact);
                } else if let Some(contacts) = base.contacts_array_message.as_option() {
                    let mut contacts = contacts.clone();
                    contacts.context_info = MessageField::none();
                    message.contacts_array_message = MessageField::some(contacts);
                } else {
                    anyhow::bail!(said!("this message cannot be forwarded"));
                }
                message
            }
            _ => anyhow::bail!(said!("this message cannot be forwarded")),
        };
        message.set_context_info(forwarded(&raw));
        Ok(message)
    }
}

/// Uploads a downloaded file again, as `kind`.
async fn upload_file(
    client: &Client,
    path: &std::path::Path,
    kind: MediaType,
) -> Result<whatsapp_rust::upload::UploadResponse> {
    let data = tokio::fs::read(path).await.with_context(|| {
        let file = path.display();
        said!("read {file}", file = file)
    })?;
    client
        .upload(data, kind, Default::default())
        .await
        .context(crate::session::said_upload())
}

/// The context a forward carries: marked forwarded, one more time than the message was.
fn forwarded(raw: &wa::Message) -> wa::ContextInfo {
    let score = raw
        .context_info()
        .and_then(|context| context.forwarding_score)
        .unwrap_or(0);
    let mut context = wa::ContextInfo::default();
    context.is_forwarded = Some(true);
    context.forwarding_score = Some(score.saturating_add(1));
    context
}

/// Whether one of a group's members is us, by number or by LID.
fn is_us(member: &GroupParticipant, ours: &[String]) -> bool {
    [
        Some(&member.jid),
        member.phone_number.as_ref(),
        member.lid.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(|jid| ours.iter().any(|user| jid.user == user.as_str()))
}

/// Whether we admin the group (or created it).
pub(super) fn we_admin(client: &Client, group: &GroupMetadata) -> bool {
    let ours: Vec<String> = [client.pn(), client.lid()]
        .into_iter()
        .flatten()
        .map(|jid| jid.user.to_string())
        .collect();
    !ours.is_empty()
        && group
            .participants
            .iter()
            .any(|member| member.is_admin() && is_us(member, &ours))
}

/// One of a group's members as the group addresses them (`addressing_mode`): by LID in a LID
/// group, by number otherwise. An admin revoke names a message's author this way, exactly as the
/// deleted message's key did, and a removal names who goes. `person` is as stored (by number
/// when known).
pub(super) fn address_in(group: &GroupMetadata, person: &str) -> Option<Jid> {
    let user = crate::model::jid_user(person);
    let member = group.participants.iter().find(|member| {
        [
            Some(&member.jid),
            member.phone_number.as_ref(),
            member.lid.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|jid| jid.user == user)
    })?;
    let author = match group.addressing_mode {
        AddressingMode::Lid => member
            .lid
            .clone()
            .or_else(|| member.jid.is_lid().then(|| member.jid.clone())),
        AddressingMode::Pn => member
            .phone_number
            .clone()
            .or_else(|| (!member.jid.is_lid()).then(|| member.jid.clone())),
    }?;
    Some(author.to_non_ad())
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
