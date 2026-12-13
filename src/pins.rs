//! Pinned messages: what a `pinInChatMessage` says (which message, pinned or unpinned, when and
//! for how long), the durations the phone offers, and the open chat's pins for the bar above its
//! messages (`crate::ui::pins`).

use whatsapp_rust::prelude::MessageExt;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::{Db, Pin};
use crate::model::{ChatId, Message};

/// A pin without a duration lasts as long as the phone's default: 7 days.
pub const DEFAULT_SECONDS: i64 = 7 * 24 * 3600;

/// WhatsApp keeps at most this many messages pinned in a chat; a newer pin pushes out the oldest.
pub const MOST: usize = 3;

/// How long a pin lasts, as the phone offers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinFor {
    Day,
    Week,
    Month,
}

impl PinFor {
    pub const ALL: [PinFor; 3] = [PinFor::Day, PinFor::Week, PinFor::Month];

    pub fn label(self) -> &'static str {
        match self {
            PinFor::Day => "24 hours",
            PinFor::Week => "7 days",
            PinFor::Month => "30 days",
        }
    }

    pub fn seconds(self) -> i64 {
        match self {
            PinFor::Day => 24 * 3600,
            PinFor::Week => 7 * 24 * 3600,
            PinFor::Month => 30 * 24 * 3600,
        }
    }

    pub fn wire(self) -> whatsapp_rust::PinDuration {
        match self {
            PinFor::Day => whatsapp_rust::PinDuration::Hours24,
            PinFor::Week => whatsapp_rust::PinDuration::Days7,
            PinFor::Month => whatsapp_rust::PinDuration::Days30,
        }
    }
}

/// A pin or an unpin of one message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinChange {
    /// The pinned (or unpinned) message's id.
    pub target: String,
    pub pinned: bool,
    /// When it was done, Unix milliseconds by the sender's clock: the newest change of a message
    /// wins, whatever order they arrive in.
    pub at_ms: i64,
    /// Unix seconds when the pin runs out; 0 for an unpin.
    pub expires: i64,
}

impl PinChange {
    fn new(target: &str, pinned: bool, at_ms: i64, seconds: Option<u32>) -> Option<Self> {
        if target.is_empty() {
            return None;
        }
        let seconds = seconds
            .filter(|s| *s > 0)
            .map_or(DEFAULT_SECONDS, i64::from);
        Some(Self {
            target: target.to_owned(),
            pinned,
            at_ms,
            expires: if pinned { at_ms / 1000 + seconds } else { 0 },
        })
    }
}

/// The pin a message carries, if it is a `pinInChatMessage`. `sent_ms` stands in for a missing
/// sender timestamp (the message's own time).
pub fn of_message(message: &wa::Message, sent_ms: i64) -> Option<PinChange> {
    let base = message.get_base_message();
    let pin = base.pin_in_chat_message.as_option()?;
    let target = pin.key.as_option()?.id.as_deref()?;
    use wa::message::pin_in_chat_message::Type;
    let pinned = match pin.r#type? {
        Type::PIN_FOR_ALL => true,
        Type::UNPIN_FOR_ALL => false,
        _ => return None,
    };
    // The duration rides in the message's context info, on the wrapper or on the message itself.
    let seconds = [base, message].into_iter().find_map(|m| {
        m.message_context_info
            .as_option()
            .and_then(|c| c.message_add_on_duration_in_secs)
    });
    let at_ms = pin
        .sender_timestamp_ms
        .filter(|t| *t > 0)
        .unwrap_or(sent_ms);
    PinChange::new(target, pinned, at_ms, seconds)
}

/// Who did a pin history sync describes, as the message keys name people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum By {
    /// The history message's own sender.
    Sender,
    Me,
    /// Someone else, by the JID the key names them by.
    Other(String),
}

/// The pins one history sync message describes: a `pinInChatMessage` it carries, the "pinned a
/// message" record WhatsApp keeps instead (`pinInChat`), and pins attached to the pinned message
/// itself as add-ons.
pub fn of_history(info: &wa::WebMessageInfo) -> Vec<(PinChange, By)> {
    let sent_ms = info.message_timestamp.unwrap_or(0) as i64 * 1000;
    let mut found = Vec::new();
    if let Some(change) = info
        .message
        .as_option()
        .and_then(|m| of_message(m, sent_ms))
    {
        found.push((change, By::Sender));
    }
    if let Some(pin) = info.pin_in_chat.as_option()
        && let Some(target) = pin.key.as_option().and_then(|k| k.id.as_deref())
    {
        use wa::pin_in_chat::Type;
        let pinned = match pin.r#type {
            Some(Type::PIN_FOR_ALL) => Some(true),
            Some(Type::UNPIN_FOR_ALL) => Some(false),
            _ => None,
        };
        let seconds = pin
            .message_add_on_context_info
            .as_option()
            .and_then(|c| c.message_add_on_duration_in_secs);
        let at_ms = pin
            .sender_timestamp_ms
            .or(pin.server_timestamp_ms)
            .filter(|t| *t > 0)
            .unwrap_or(sent_ms);
        if let Some(change) = pinned.and_then(|p| PinChange::new(target, p, at_ms, seconds)) {
            found.push((change, By::Sender));
        }
    }
    for addon in &info.message_add_ons {
        use wa::message_add_on::MessageAddOnType;
        if addon.message_add_on_type != Some(MessageAddOnType::PIN_IN_CHAT) {
            continue;
        }
        let Some(message) = addon.message_add_on.as_option() else {
            continue;
        };
        let at_ms = addon
            .sender_timestamp_ms
            .or(addon.server_timestamp_ms)
            .filter(|t| *t > 0)
            .unwrap_or(sent_ms);
        let Some(mut change) = of_message(message, at_ms) else {
            continue;
        };
        if change.pinned
            && let Some(seconds) = addon
                .add_on_context_info
                .as_option()
                .and_then(|c| c.message_add_on_duration_in_secs)
                .filter(|s| *s > 0)
        {
            change.expires = change.at_ms / 1000 + i64::from(seconds);
        }
        let by = match addon.message_add_on_key.as_option() {
            Some(key) if key.from_me == Some(true) => By::Me,
            Some(key) => match key.participant.as_deref().or(key.remote_jid.as_deref()) {
                Some(jid) if !jid.is_empty() => By::Other(jid.to_owned()),
                _ => By::Sender,
            },
            None => By::Sender,
        };
        found.push((change, by));
    }
    found
}

/// A pinned message of the open chat, for its bar.
#[derive(Clone, Debug)]
pub struct Pinned {
    pub pin: Pin,
    pub message: Message,
}

/// How often the bar reads its pins again anyway: pins that came with history sync, pinned
/// messages edited or deleted.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(15);

/// The open chat's pins, newest first, read again when the chat changes, a pin arrives or one
/// runs out.
#[derive(Default)]
pub struct PinBar {
    chat: Option<ChatId>,
    stale: bool,
    checked: Option<std::time::Instant>,
    /// When the next pin runs out (Unix seconds), or 0.
    next_expiry: i64,
    pub pins: Vec<Pinned>,
    /// The pin the bar shows; a click shows the next one.
    pub shown: usize,
}

impl PinBar {
    /// A pin changed in `chat` (`None`: in any chat): read the pins again when it is the open
    /// one.
    pub fn changed(&mut self, chat: Option<&str>) {
        if chat.is_none() || self.chat.as_deref() == chat {
            self.stale = true;
        }
    }

    /// Reads the pins of `chat` when they may have changed since the last look.
    pub fn refresh(&mut self, db: &Db, chat: &str, now: i64) {
        let expired = self.next_expiry > 0 && now >= self.next_expiry;
        let old = self.checked.is_none_or(|at| at.elapsed() >= RECHECK);
        if self.chat.as_deref() == Some(chat) && !self.stale && !expired && !old {
            return;
        }
        self.checked = Some(std::time::Instant::now());
        let same_chat = self.chat.as_deref() == Some(chat);
        self.chat = Some(chat.to_owned());
        self.stale = false;
        let pins = match db.pins(chat, now) {
            Ok(pins) => pins,
            Err(error) => {
                crate::paths::debug_log(&format!("pins: {error:#}"));
                Vec::new()
            }
        };
        self.next_expiry = pins.iter().map(|p| p.expires).min().unwrap_or(0);
        let shown_id = same_chat
            .then(|| self.pins.get(self.shown).map(|p| p.pin.target.clone()))
            .flatten();
        self.pins = pins
            .into_iter()
            .filter_map(|pin| {
                let message = db.message(chat, &pin.target).ok().flatten()?;
                Some(Pinned { pin, message })
            })
            .collect();
        // The bar keeps showing the same pin while others come and go.
        self.shown = shown_id
            .and_then(|id| self.pins.iter().position(|p| p.pin.target == id))
            .unwrap_or(0);
    }

    pub fn is_pinned(&self, chat: &str, id: &str) -> bool {
        self.chat.as_deref() == Some(chat) && self.pins.iter().any(|p| p.pin.target == id)
    }

    /// Moves the bar to the next (older) pin, back to the newest after the oldest.
    pub fn advance(&mut self) {
        if !self.pins.is_empty() {
            self.shown = (self.shown + 1) % self.pins.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    fn pin_message(
        target: &str,
        pin: bool,
        at_ms: Option<i64>,
        seconds: Option<u32>,
    ) -> wa::Message {
        let mut message = wa::Message::default();
        message.pin_in_chat_message = MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some(target.to_owned());
                key
            });
            p.r#type = Some(if pin {
                wa::message::pin_in_chat_message::Type::PIN_FOR_ALL
            } else {
                wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL
            });
            p.sender_timestamp_ms = at_ms;
            p
        });
        if let Some(seconds) = seconds {
            message.message_context_info = MessageField::some({
                let mut c = wa::MessageContextInfo::default();
                c.message_add_on_duration_in_secs = Some(seconds);
                c
            });
        }
        message
    }

    #[test]
    fn a_pin_runs_out_after_its_duration() {
        let change =
            of_message(&pin_message("A", true, Some(1_000_000), Some(86_400)), 5).expect("a pin");
        assert_eq!(
            change,
            PinChange {
                target: "A".to_owned(),
                pinned: true,
                at_ms: 1_000_000,
                expires: 1_000 + 86_400,
            }
        );
    }

    #[test]
    fn a_pin_without_duration_lasts_a_week_and_falls_back_to_the_message_time() {
        let change = of_message(&pin_message("A", true, None, None), 2_000_000).unwrap();
        assert_eq!(change.at_ms, 2_000_000);
        assert_eq!(change.expires, 2_000 + DEFAULT_SECONDS);
    }

    #[test]
    fn an_unpin_never_expires_and_other_messages_are_no_pins() {
        let change = of_message(&pin_message("A", false, Some(7_000), None), 0).unwrap();
        assert!(!change.pinned);
        assert_eq!(change.expires, 0);
        assert_eq!(of_message(&wa::Message::text("hi".to_owned()), 0), None);
        // A pin naming no message says nothing.
        assert_eq!(of_message(&pin_message("", true, Some(1), None), 0), None);
    }

    #[test]
    fn pins_inside_a_device_sent_wrapper_keep_the_wrappers_duration() {
        let inner = pin_message("A", true, Some(10_000), None);
        let mut outer = wa::Message::default();
        outer.device_sent_message = MessageField::some({
            let mut d = wa::message::DeviceSentMessage::default();
            d.message = MessageField::some(inner);
            d
        });
        outer.message_context_info = MessageField::some({
            let mut c = wa::MessageContextInfo::default();
            c.message_add_on_duration_in_secs = Some(2_592_000);
            c
        });
        let change = of_message(&outer, 0).unwrap();
        assert_eq!(change.expires, 10 + 2_592_000);
    }

    #[test]
    fn history_reads_pin_records_and_add_ons() {
        let mut info = wa::WebMessageInfo::default();
        info.message_timestamp = Some(50);
        info.pin_in_chat = MessageField::some({
            let mut p = wa::PinInChat::default();
            p.r#type = Some(wa::pin_in_chat::Type::PIN_FOR_ALL);
            p.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("T".to_owned());
                key
            });
            p.sender_timestamp_ms = Some(40_000);
            p.message_add_on_context_info = MessageField::some({
                let mut c = wa::MessageAddOnContextInfo::default();
                c.message_add_on_duration_in_secs = Some(86_400);
                c
            });
            p
        });
        info.message_add_ons.push({
            let mut addon = wa::MessageAddOn::default();
            addon.message_add_on_type = Some(wa::message_add_on::MessageAddOnType::PIN_IN_CHAT);
            addon.message_add_on = MessageField::some(pin_message("U", true, None, None));
            addon.sender_timestamp_ms = Some(60_000);
            addon.message_add_on_key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.from_me = Some(false);
                key.participant = Some("5491100000001@s.whatsapp.net".to_owned());
                key
            });
            addon
        });
        let found = of_history(&info);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0.target, "T");
        assert_eq!(found[0].0.expires, 40 + 86_400);
        assert_eq!(found[0].1, By::Sender);
        assert_eq!(found[1].0.target, "U");
        assert_eq!(found[1].0.at_ms, 60_000);
        assert_eq!(
            found[1].1,
            By::Other("5491100000001@s.whatsapp.net".to_owned())
        );
    }

    #[test]
    fn durations_match_the_phones_choices() {
        assert_eq!(PinFor::Day.seconds(), 86_400);
        assert_eq!(PinFor::Week.seconds(), DEFAULT_SECONDS);
        assert_eq!(PinFor::Month.seconds(), 2_592_000);
        assert_eq!(
            PinFor::ALL.map(PinFor::label),
            ["24 hours", "7 days", "30 days"]
        );
    }
}
