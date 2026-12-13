//! Answering statuses from the viewer, as WhatsApp's clients do: a reply is a message in the
//! poster's chat quoting the status, a reaction (the quick emoji and the heart's like) goes to
//! `status@broadcast` and on to the poster's devices. Muting a person's status updates is app
//! state, so the phone follows, and the phone's own mutes are applied here. Nothing is sent
//! but what the person clicked.

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::proto_helpers::build_quote_context_with_info;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::paths;
use crate::session::{Event, Ingest, StatusEvent};
use crate::status as story;

impl Ingest {
    /// Who posted a status as it named them, refusing our own.
    fn poster_of(&self, id: &str) -> Result<Jid> {
        let (participant, from_me) = self
            .db
            .status_envelope(id)?
            .context(said!("status not stored"))?;
        anyhow::ensure!(!from_me, said!("this is your own status"));
        participant.parse().context("status poster")
    }

    /// Sends `text` to the poster's chat as a reply quoting the status.
    pub(super) async fn status_reply(&self, client: &Client, id: &str, text: &str) -> Result<()> {
        let poster = self.poster_of(id)?;
        let status = self
            .db
            .status_raw(id)?
            .context(said!("status not stored"))?;
        let chat = self.chat_key(client, &poster).await;
        let target: Jid = chat.parse().context("chat id")?;
        let status_chat: Jid = story::CHAT.parse().context("status chat")?;
        let context = build_quote_context_with_info(id, &poster, &status_chat, &target, &status);
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(text.to_owned());
            ext.context_info = MessageField::some(context);
            ext
        });
        self.send(client, &chat, message).await?;
        paths::debug_log("status: replied to one");
        Ok(())
    }

    /// Reacts to a status; an empty `emoji` takes the reaction back.
    pub(super) async fn status_react(&self, client: &Client, id: &str, emoji: &str) -> Result<()> {
        let poster = self.poster_of(id)?;
        let status_chat: Jid = story::CHAT.parse().context("status chat")?;
        let reference = MessageRef::new(&status_chat, MessageId::new(id)?, Some(&poster), false)?;
        client.send_reaction(&reference, emoji).await?;
        paths::debug_log(if emoji.is_empty() {
            "status: reaction taken back"
        } else {
            "status: reacted to one"
        });
        Ok(())
    }

    /// Mutes or unmutes a person's status updates on the account, then here.
    pub(super) async fn status_mute(
        &self,
        client: &Client,
        sender: &str,
        participant: &str,
        muted: bool,
    ) -> Result<()> {
        let jid: Jid = participant.parse().context("status poster")?;
        client
            .chat_actions()
            .set_user_status_mute(&jid, muted)
            .await?;
        let at = chrono::Utc::now().timestamp_millis();
        self.db.write(|b| b.set_status_mute(sender, muted, at))?;
        paths::debug_log(if muted {
            "status: a person's updates muted"
        } else {
            "status: a person's updates unmuted"
        });
        self.out.send(Event::Status(StatusEvent::Changed));
        Ok(())
    }

    /// A person's status updates muted or unmuted on the phone (or another linked device).
    pub(super) async fn status_mute_update(
        &self,
        client: &Client,
        update: &whatsapp_rust::wacore::types::events::UserStatusMuteUpdate,
    ) {
        let person = self.chat_key(client, &update.jid).await;
        let at = update
            .action_timestamp
            .unwrap_or(update.timestamp)
            .as_millis();
        match self
            .db
            .write(|b| b.set_status_mute(&person, update.muted, at))
        {
            Ok(true) => self.out.send(Event::Status(StatusEvent::Changed)),
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("status: mute not stored: {error:#}")),
        }
    }
}
