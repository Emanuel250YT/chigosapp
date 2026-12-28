//! Where each chat was left. Coming back to a chat shows it where it was, not at its end, until
//! its newest message has been seen. Kept while the app runs.

use std::collections::HashMap;

use crate::app::App;
use crate::model::{ChatId, ChatKind, Message, Quote};

/// A spot in a chat: the first message in view and how far under the view's top it starts (less
/// than zero when its beginning is above it).
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub id: String,
    pub under_top: f32,
}

/// Frames a chat is held at a spot while its layout settles.
const SETTLING: u8 = 4;

/// What the window keeps about reading chats.
#[derive(Debug)]
pub struct Reading {
    /// The chats not left at their end.
    places: HashMap<ChatId, Place>,
    /// The spot the open chat is being brought back to, and for how many frames more.
    returning: Option<(Place, u8)>,
    /// The open chat's newest message is in view.
    at_end: bool,
    /// Scrolling to the end, which takes until about this time.
    heading: Option<f64>,
}

/// How long scrolling to the end may take, in seconds.
const HEADING: f64 = 0.5;

impl Default for Reading {
    fn default() -> Self {
        Self {
            places: HashMap::new(),
            returning: None,
            at_end: true,
            heading: None,
        }
    }
}

impl Reading {
    pub fn at_end(&self) -> bool {
        self.at_end
    }

    /// The spot the open chat goes back to, if `id` is its message; counts the frame.
    pub fn returning_to(&mut self, id: &str) -> Option<Place> {
        let (place, frames) = self.returning.as_mut()?;
        if place.id != id {
            return None;
        }
        let place = place.clone();
        *frames -= 1;
        if *frames == 0 {
            self.returning = None;
        }
        Some(place)
    }

    /// The open chat goes somewhere else than where it was left.
    pub fn go_elsewhere(&mut self) {
        self.returning = None;
        self.heading = None;
    }

    /// The open chat starts scrolling to its end at `now`.
    pub fn heads_to_end(&mut self, now: f64) {
        self.heading = Some(now + HEADING);
    }

    /// A chat's spot, when it was not left at its end.
    #[cfg(test)]
    pub fn place(&self, chat: &str) -> Option<&Place> {
        self.places.get(chat)
    }

    /// Leaves a chat at a spot, for the demo.
    pub fn leave_at(&mut self, chat: &str, id: &str, under_top: f32) {
        let id = id.to_owned();
        self.places.insert(chat.to_owned(), Place { id, under_top });
    }
}

impl App {
    /// Brings a chat that was just opened back to where it was left. One left at its end (or
    /// whose message is gone) stays at its end.
    pub(crate) fn return_to_place(&mut self) {
        self.reading.go_elsewhere();
        self.reading.at_end = true;
        let Some(chat) = self.open.clone() else {
            return;
        };
        let Some(place) = self.reading.places.get(&chat).cloned() else {
            return;
        };
        if !self.load_around(&place.id) {
            self.reading.places.remove(&chat);
            return;
        }
        self.scroll_to_bottom = 0;
        self.reading.at_end = false;
        self.reading.returning = Some((place, SETTLING));
    }

    /// The open chat was drawn with `first` at the top of the view, and its end in view or not.
    /// Reaching the end reads what waited there. Returns whether it is still on its way to the
    /// end.
    pub(crate) fn chat_drawn(&mut self, first: Option<Place>, at_end: bool, now: f64) -> bool {
        // On its way somewhere: what is in view now is not where it stays.
        if self.scroll_to_bottom > 0
            || self.scroll_to_message.is_some()
            || self.reading.returning.is_some()
        {
            return false;
        }
        if !at_end && self.reading.heading.is_some_and(|until| now < until) {
            return true;
        }
        self.reading.heading = None;
        let Some(chat) = self.open.clone() else {
            return false;
        };
        let reached = at_end && !self.reading.at_end;
        self.reading.at_end = at_end;
        if at_end {
            self.reading.places.remove(&chat);
        } else if let Some(place) = first {
            self.reading.places.insert(chat, place);
        }
        if reached {
            self.mark_open_chat_read();
        }
        false
    }

    /// Goes to the open chat's newest message.
    pub fn go_to_newest(&mut self) {
        if self.has_newer {
            self.reload_open_chat();
        }
        self.scroll_to_message = None;
        self.reading.go_elsewhere();
        self.scroll_to_bottom = 3;
    }

    /// Goes to the message a quote answers: in its own chat, or in the group it was answered
    /// from in private.
    pub fn show_quoted(&mut self, ctx: &egui::Context, message: &Message, quote: &Quote) {
        // The sender says which group it is: only one of ours is opened.
        let chat = quote
            .chat
            .as_deref()
            .filter(|chat| ChatKind::of(chat) == ChatKind::Group)
            .filter(|chat| self.chats.iter().any(|c| c.id == *chat))
            .unwrap_or(&message.chat)
            .to_owned();
        // Quoting a photo may name its other copy (the HD one), which is not shown by itself.
        let id = match self.db.copied(&chat, &quote.id) {
            Ok(Some(shown)) => shown,
            _ => quote.id.clone(),
        };
        if !matches!(self.db.message(&chat, &id), Ok(Some(_))) {
            self.notify(t!("The quoted message is not on this computer"));
            return;
        }
        if self.open.as_deref() == Some(chat.as_str()) {
            self.jump_to(&id);
        } else {
            self.show_in_chat(ctx, &chat, &id);
        }
    }

    /// Opens a message's chat when it is not the one on screen (the Media section shows every
    /// chat's); returns whether it is on screen now: a locked one does not open.
    pub fn bring_chat(&mut self, ctx: &egui::Context, chat: &str) -> bool {
        use crate::app::Section;
        if self.open.as_deref() != Some(chat) || self.section == Section::Media {
            crate::ui::rail::go(self, Section::Chats);
            self.open_chat(ctx, chat.to_owned());
        }
        self.open.as_deref() == Some(chat)
    }

    /// Quotes a message in its chat's message box.
    pub fn reply_in_chat(&mut self, ctx: &egui::Context, message: &Message) {
        if !self.bring_chat(ctx, &message.chat) {
            return;
        }
        // A reply is not an edit: an edit going on ends, its draft back in the box.
        self.end_edit();
        self.reply_to = Some(message.clone());
        self.focus_composer = true;
    }
}
