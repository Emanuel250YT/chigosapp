//! Starred messages in the window: which of the open chat's messages are starred (the star in
//! their bubble's time line and "Star" / "Unstar" in their menu), and the "Starred messages"
//! list in place of the chat list, of every chat or of one. Drawn by `crate::ui::starred`.

use std::collections::HashSet;

use crate::app::{App, Section};
use crate::db::Db;
use crate::model::{ChatId, Message};
use crate::paths;
use crate::session::{Command, MessageCommand};

/// The window's starred messages.
#[derive(Default)]
pub struct Starred {
    /// The chat whose starred ids are read, and them.
    chat: Option<ChatId>,
    ids: HashSet<String>,
    stale: bool,
    /// The "Starred messages" list, while it is open.
    pub view: Option<StarredView>,
}

/// The "Starred messages" list.
pub struct StarredView {
    /// Only this chat's, or `None` for every chat's.
    pub chat: Option<ChatId>,
    /// Newest first.
    pub items: Vec<Message>,
    stale: bool,
}

impl StarredView {
    fn new(chat: Option<ChatId>) -> Self {
        Self {
            chat,
            items: Vec::new(),
            stale: true,
        }
    }
}

impl Starred {
    /// A star changed in `chat` (`None`: in any chat): read again what shows it.
    pub fn changed(&mut self, chat: Option<&str>) {
        if chat.is_none() || self.chat.as_deref() == chat {
            self.stale = true;
        }
        if let Some(view) = self.view.as_mut() {
            view.stale = true;
        }
    }

    /// Whether a message of `chat` is starred, reading the chat's stars when they may have
    /// changed (another chat, or a star synced).
    pub fn is_starred(&mut self, db: &Db, chat: &str, id: &str) -> bool {
        if self.chat.as_deref() != Some(chat) || self.stale {
            self.ids = db.starred_ids(chat).unwrap_or_else(|error| {
                paths::debug_log(&format!("starred: {error:#}"));
                HashSet::new()
            });
            self.chat = Some(chat.to_owned());
            self.stale = false;
        }
        self.ids.contains(id)
    }

    /// Reads the list again when it is open and something changed.
    pub fn refresh(&mut self, db: &Db) {
        let Some(view) = self.view.as_mut().filter(|view| view.stale) else {
            return;
        };
        view.stale = false;
        match db.starred(view.chat.as_deref()) {
            Ok(items) => view.items = items,
            Err(error) => paths::debug_log(&format!("starred: {error:#}")),
        }
    }

    /// Takes messages deleted for me out of what is shown.
    pub fn forget(&mut self, chat: &str, ids: &[String]) {
        if self.chat.as_deref() == Some(chat) {
            self.ids.retain(|id| !ids.contains(id));
        }
        if let Some(view) = self.view.as_mut() {
            view.items
                .retain(|m| m.chat != chat || !ids.contains(&m.id));
        }
    }
}

impl App {
    /// Shows every chat's starred messages in place of the chat list (the chats' menu's
    /// "Starred messages").
    pub fn open_starred(&mut self) {
        self.show_starred(None);
    }

    /// Shows one chat's starred messages in place of the chat list (from its info panel).
    pub fn open_starred_in(&mut self, chat: &str) {
        self.show_starred(Some(chat.to_owned()));
    }

    fn show_starred(&mut self, chat: Option<ChatId>) {
        if !matches!(self.section, Section::Chats | Section::Archived) {
            crate::ui::rail::go(self, Section::Chats);
        }
        self.starred.view = Some(StarredView::new(chat));
    }

    pub fn close_starred(&mut self) {
        self.starred.view = None;
    }

    /// Stars or unstars a message, here and on the phone; the demo writes its own store.
    pub fn star(&mut self, message: &Message, star: bool) {
        if self.demo {
            let at = chrono::Utc::now().timestamp_millis();
            if let Err(error) = self
                .db
                .write(|b| b.set_star(&message.chat, &message.id, star, at))
            {
                paths::debug_log(&format!("starred: {error:#}"));
            }
            self.starred.changed(Some(&message.chat));
            return;
        }
        self.send(Command::Messages(MessageCommand::Star {
            chat: message.chat.clone(),
            target: message.id.clone(),
            star,
        }));
    }

    /// Shows a starred message in its chat: opens the chat and scrolls to the message.
    pub fn show_in_chat(&mut self, ctx: &egui::Context, chat: &str, id: &str) {
        if !matches!(self.section, Section::Chats | Section::Archived) {
            let starred = self.starred.view.take();
            crate::ui::rail::go(self, Section::Chats);
            self.starred.view = starred;
        }
        self.open_chat(ctx, chat.to_owned());
        self.jump_to(id);
    }

    /// Messages of `chat` were deleted for me: out of the open chat, the lists and the viewer.
    pub fn deleted_for_me(&mut self, chat: &str, ids: &[String]) {
        if self.open.as_deref() == Some(chat) {
            self.messages.retain(|m| !ids.contains(&m.id));
        }
        for id in ids {
            self.edits_follow(chat, id, true);
        }
        if self
            .viewer
            .as_ref()
            .is_some_and(|(c, id)| c == chat && ids.contains(id))
        {
            self.viewer = None;
            self.playback.close_viewer();
        }
        self.starred.forget(chat, ids);
        if let Some(gallery) = self.gallery.as_mut() {
            gallery.forget(chat, ids);
        }
        self.pins.changed(Some(chat));
    }
}
