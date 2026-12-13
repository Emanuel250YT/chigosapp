//! Pinned messages on the wire: pins arriving live and in history sync go into the store's pin
//! table next to the messages themselves, the messages stored before pins were tracked are looked
//! through once, and pinning or unpinning here sends a `pinInChatMessage` (the library's
//! `pin_message`), stored like the phone's own.

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::convert::{self, Parsed};
use crate::db::{Batch, Db, Stored};
use crate::model::{ChatKind, Status, bare_jid};
use crate::paths;
use crate::pins::{By, PinChange, PinFor};
use crate::session::{Event, Ingest, Out, me};

impl Ingest {
    /// Notes the pin a live message carries, if any (the message itself is stored as usual).
    pub(super) fn track_pin(&self, chat: &str, sender: &str, ts: i64, message: &wa::Message) {
        let Some(change) = crate::pins::of_message(message, ts * 1000) else {
            return;
        };
        match self.db.write(|b| b.apply_pin(chat, sender, &change)) {
            Ok(true) => {
                paths::debug_log(if change.pinned {
                    "pins: a message was pinned"
                } else {
                    "pins: a message was unpinned"
                });
                self.out.send(Event::Pins(Some(chat.to_owned())));
            }
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("pins: not stored: {error:#}")),
        }
    }

    /// Pins a message of a chat for everyone for `pin`'s time, or with `None` unpins it.
    pub(super) async fn pin_command(
        &self,
        client: &Client,
        chat: &str,
        target: &str,
        pin: Option<PinFor>,
    ) -> Result<()> {
        let what = if pin.is_some() {
            said!("Could not pin the message")
        } else {
            said!("Could not unpin the message")
        };
        self.run_pin(client, chat, target, pin).await.context(what)
    }

    async fn run_pin(
        &self,
        client: &Client,
        chat: &str,
        target: &str,
        pin: Option<PinFor>,
    ) -> Result<()> {
        let stored = self
            .db
            .message(chat, target)?
            .context(said!("the message is not here"))?;
        let jid: Jid = chat.parse().context("chat id")?;
        let sender: Option<Jid> = if stored.from_me || ChatKind::of(chat) != ChatKind::Group {
            None
        } else {
            Some(stored.sender.parse().context("sender id")?)
        };
        let id = MessageId::new(&stored.id)?;
        let reference = MessageRef::new(&jid, id, sender.as_ref(), stored.from_me)?;
        let sent = match pin {
            Some(pin) => client.pin_message(&reference, pin.wire()).await?,
            None => client.unpin_message(&reference).await?,
        };
        let me = me(client);
        let now_ms = chrono::Utc::now().timestamp_millis();
        let now = now_ms / 1000;
        let message: &wa::Message = &sent.message;
        // Dated by our own clock, and the newest change of the message as we make it.
        let change = PinChange::ours(target, pin, now_ms);
        let id = sent.message_id.to_string();
        // Kept like the phone's own pins: the chat says who pinned what.
        let shown = matches!(convert::parse(message), Parsed::Content { .. });
        let inserted = self.db.write(|b| {
            b.apply_own_pin(chat, &me, &change)?;
            if !shown {
                return Ok(false);
            }
            b.insert_message(&Stored {
                chat,
                id: &id,
                sender: &me,
                push_name: None,
                from_me: true,
                ts: now,
                status: Status::Sent,
                raw: Some(message),
                notice: None,
            })
        })?;
        paths::debug_log(if pin.is_some() {
            "pins: pinned a message"
        } else {
            "pins: unpinned a message"
        });
        if inserted && let Some(message) = self.db.message(chat, &id)? {
            self.out.send(Event::Message(Box::new(message)));
        }
        self.out.send(Event::Pins(Some(chat.to_owned())));
        self.out.send(Event::ChatChanged);
        Ok(())
    }
}

/// Files the pins one history sync message describes under its chat. `sender` is the history
/// message's sender as stored, `me` our own JID.
pub(super) fn store_history_pins(
    b: &Batch,
    chat: &str,
    sender: &str,
    me: &str,
    info: &wa::WebMessageInfo,
) -> Result<()> {
    for (change, by) in crate::pins::of_history(info) {
        let pinner = match by {
            By::Sender => sender.to_owned(),
            By::Me => me.to_owned(),
            By::Other(jid) => bare_jid(&jid),
        };
        b.apply_pin(chat, &pinner, &change)?;
    }
    Ok(())
}

/// Looks for pins among the messages stored before pins were tracked, a chunk at a time so the
/// store stays free for everything else. Done once per store.
pub(super) fn scan_stored(db: &Db, out: &Out) {
    let mut found = 0;
    let mut busy = 0;
    loop {
        match db.scan_pins_chunk(5_000) {
            Ok(Some(count)) => found += count,
            Ok(None) => break,
            Err(error) if busy < 30 && format!("{error:#}").contains("database is locked") => {
                busy += 1;
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(error) => {
                paths::debug_log(&format!(
                    "pins: looking through stored messages failed: {error:#}"
                ));
                return;
            }
        }
    }
    if found > 0 {
        paths::debug_log(&format!("pins: found {found} pins among stored messages"));
        out.send(Event::Pins(None));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_pins_are_filed_under_who_did_them() {
        let db = Db::memory().unwrap();
        let chat = "1@g.us";
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id: "T",
                sender: "2@s.whatsapp.net",
                push_name: None,
                from_me: false,
                ts: 1,
                status: Status::None,
                raw: Some(&{
                    let mut m = wa::Message::default();
                    m.conversation = Some("pinned".to_owned());
                    m
                }),
                notice: None,
            })
        })
        .unwrap();
        let mut info = wa::WebMessageInfo::default();
        info.message_timestamp = Some(5);
        info.pin_in_chat = MessageField::some({
            let mut p = wa::PinInChat::default();
            p.r#type = Some(wa::pin_in_chat::Type::PIN_FOR_ALL);
            p.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("T".to_owned());
                key
            });
            p
        });
        db.write(|b| store_history_pins(b, chat, "3@s.whatsapp.net", "me@s.whatsapp.net", &info))
            .unwrap();
        let pins = db.pins(chat, 0).unwrap();
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].pinner, "3@s.whatsapp.net");
        assert_eq!(pins[0].expires, 5 + crate::pins::DEFAULT_SECONDS);
    }
}
