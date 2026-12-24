//! The window's keyboard shortcuts, as WhatsApp's for Windows has them, and their list for
//! Settings > Keyboard shortcuts.
//!
//! Most are taken before the window draws, so no field reacts to them too. Two are left to the
//! message box when it is in use: Ctrl+Shift+M (monospace there) and Ctrl+Backspace (deletes the
//! word before the cursor); with the box empty or not in use they mute and delete the chat.

use egui::{Key, Modifiers};

use crate::app::{App, Section};
use crate::model::ChatKind;
use crate::session::settings::SettingsCommand;
use crate::session::{ChatAction, Command};

const CTRL: Modifiers = Modifiers::COMMAND;
const CTRL_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

/// One shortcut for the list: its keys and what it does.
pub struct Shortcut {
    pub keys: &'static [&'static str],
    pub what: fn() -> &'static str,
}

/// Every shortcut, in the order the Settings page lists them.
pub const LIST: &[Shortcut] = &[
    Shortcut {
        keys: &["Ctrl", "N"],
        what: || t!("New chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "]"],
        what: || t!("Next chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "["],
        what: || t!("Previous chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Tab"],
        what: || t!("Next chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "Tab"],
        what: || t!("Previous chat"),
    },
    Shortcut {
        keys: &["Ctrl", "F"],
        what: || t!("Search"),
    },
    Shortcut {
        keys: &["Ctrl", "E"],
        what: || t!("Archive chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "M"],
        what: || t!("Mute or unmute chat"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "U"],
        what: || t!("Mark as unread"),
    },
    Shortcut {
        keys: &["Ctrl", "Backspace"],
        what: || t!("Delete chat"),
    },
    Shortcut {
        keys: &["Ctrl", "P"],
        what: || t!("Profile"),
    },
    Shortcut {
        keys: &["Ctrl", ","],
        what: || t!("Settings"),
    },
    Shortcut {
        keys: &["Ctrl", "L"],
        what: || t!("Lock app"),
    },
    Shortcut {
        keys: &["Ctrl", "+"],
        what: || t!("Zoom in"),
    },
    Shortcut {
        keys: &["Ctrl", "-"],
        what: || t!("Zoom out"),
    },
    Shortcut {
        keys: &["Ctrl", "0"],
        what: || t!("Reset zoom"),
    },
    Shortcut {
        keys: &["Ctrl", "B"],
        what: || t!("Bold"),
    },
    Shortcut {
        keys: &["Ctrl", "I"],
        what: || t!("Italic"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "X"],
        what: || t!("Strikethrough"),
    },
    Shortcut {
        keys: &["Ctrl", "Shift", "M"],
        what: || t!("Monospace (in the message box)"),
    },
    Shortcut {
        keys: &["Shift", "Enter"],
        what: || t!("New line in the message box"),
    },
    Shortcut {
        keys: &["↑"],
        what: || t!("Edit your last message (in an empty message box)"),
    },
    Shortcut {
        keys: &["Esc"],
        what: || t!("Close the open panel"),
    },
];

/// What a shortcut asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    NewChat,
    Next,
    Previous,
    Archive,
    Mute,
    Unread,
    Delete,
    Profile,
    Settings,
    Lock,
}

/// Whether the open chat's message box has the keyboard and something typed in it.
fn typing(app: &App, ctx: &egui::Context) -> bool {
    let Some(chat) = app.open.as_deref() else {
        return ctx.egui_wants_keyboard_input();
    };
    // The message box's id, as `crate::ui::chat::composer_id` makes it.
    let composer = egui::Id::unique(("composer", chat));
    let focused = ctx.memory(|m| m.focused());
    match focused {
        None => false,
        Some(id) if id == composer => app.drafts.get(chat).is_some_and(|d| !d.is_empty()),
        // Another field (a search): the keys are its own.
        Some(_) => true,
    }
}

/// Takes the shortcuts before the window draws (`App::logic`).
pub fn before(app: &mut App, ctx: &egui::Context) {
    if app.lock.locked || !matches!(app.auth, crate::app::Auth::LoggedIn) {
        return;
    }
    let typing = typing(app, ctx);
    let action = ctx.input_mut(|i| {
        if i.consume_key(CTRL_SHIFT, Key::Tab)
            || i.consume_key(CTRL_SHIFT, Key::OpenBracket)
            || i.consume_key(CTRL_SHIFT, Key::OpenCurlyBracket)
        {
            Some(Action::Previous)
        } else if i.consume_key(CTRL, Key::Tab)
            || i.consume_key(CTRL_SHIFT, Key::CloseBracket)
            || i.consume_key(CTRL_SHIFT, Key::CloseCurlyBracket)
        {
            Some(Action::Next)
        } else if i.consume_key(CTRL, Key::N) {
            Some(Action::NewChat)
        } else if i.consume_key(CTRL_SHIFT, Key::U) {
            Some(Action::Unread)
        } else if i.consume_key(CTRL, Key::E) {
            Some(Action::Archive)
        } else if i.consume_key(CTRL, Key::P) {
            Some(Action::Profile)
        } else if i.consume_key(CTRL, Key::Comma) {
            Some(Action::Settings)
        } else if i.consume_key(CTRL, Key::L) {
            Some(Action::Lock)
        } else if !typing && i.consume_key(CTRL_SHIFT, Key::M) {
            Some(Action::Mute)
        } else if !typing && i.consume_key(CTRL, Key::Backspace) {
            Some(Action::Delete)
        } else {
            None
        }
    });
    if let Some(action) = action {
        run(app, ctx, action);
    }
}

fn run(app: &mut App, ctx: &egui::Context, action: Action) {
    match action {
        Action::Next | Action::Previous => step(app, ctx, action == Action::Next),
        Action::NewChat => {
            crate::ui::rail::go(app, Section::Chats);
            crate::ui::new_chat::open_new_chat(app);
        }
        Action::Profile => crate::ui::rail::go(app, Section::Profile),
        Action::Settings => crate::ui::rail::go(app, Section::Settings),
        Action::Lock => app.lock_now(),
        Action::Archive | Action::Mute | Action::Unread | Action::Delete => {
            let Some(chat) = app.open.clone() else {
                return;
            };
            let Some(listed) = app.chats.iter().find(|c| c.id == chat).cloned() else {
                return;
            };
            let now = crate::paths::now_secs();
            match action {
                Action::Archive => {
                    let archive = !listed.archived;
                    act(app, &chat, ChatAction::Archive(archive));
                    app.notify(if archive {
                        t!("Chat archived")
                    } else {
                        t!("Chat unarchived")
                    });
                }
                Action::Mute => {
                    let muted = listed.is_muted(now);
                    act(
                        app,
                        &chat,
                        if muted {
                            ChatAction::Unmute
                        } else {
                            ChatAction::Mute(None)
                        },
                    );
                    app.notify(if muted {
                        t!("Chat unmuted")
                    } else {
                        t!("Chat muted")
                    });
                }
                Action::Unread => {
                    // Closed first: an open chat is read as it is looked at.
                    app.close_chat(ctx);
                    if !app.demo {
                        app.send(Command::Settings(SettingsCommand::MarkUnread(chat)));
                    }
                }
                Action::Delete => {
                    let title = app.chat_title(&listed);
                    // As the chat menu: a group is exited first, and only then deleted.
                    let action = if listed.kind == ChatKind::Group && !listed.left {
                        ChatAction::Exit
                    } else {
                        ChatAction::Delete
                    };
                    app.confirm_chat = Some(crate::ui::chat_menu::Pending {
                        chat,
                        title,
                        action: crate::ui::chat_menu::Ask::Chat(action),
                    });
                }
                _ => {}
            }
        }
    }
}

fn act(app: &App, chat: &str, action: ChatAction) {
    app.send(Command::ChatAction {
        chat: chat.to_owned(),
        action,
    });
}

/// Opens the chat after (or before) the open one in the list (the first without one open).
fn step(app: &mut App, ctx: &egui::Context, forward: bool) {
    let archived = app.section == Section::Archived;
    let listed: Vec<String> = app
        .chats
        .iter()
        .filter(|c| c.archived == archived)
        .map(|c| c.id.clone())
        .collect();
    if listed.is_empty() {
        return;
    }
    let at = app
        .open
        .as_ref()
        .and_then(|open| listed.iter().position(|c| c == open));
    let next = match (at, forward) {
        (None, true) => 0,
        (None, false) => listed.len() - 1,
        (Some(at), true) => (at + 1) % listed.len(),
        (Some(at), false) => (at + listed.len() - 1) % listed.len(),
    };
    if !matches!(app.section, Section::Chats | Section::Archived) {
        crate::ui::rail::go(app, Section::Chats);
    }
    app.open_chat(ctx, listed[next].clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shortcut_says_what_it_does() {
        for shortcut in LIST {
            assert!(!shortcut.keys.is_empty());
            assert!(!(shortcut.what)().is_empty());
        }
    }
}
