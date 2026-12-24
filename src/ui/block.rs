//! Blocking people with a right-click: in the chat list, on someone's messages in a group and in
//! a group's member list. Blocking asks first (see `chat_menu::confirm`); unblocking does not.

use egui::{RichText, Ui};

use crate::app::{App, Connection};
use crate::model::ChatKind;
use crate::session::Command;
use crate::session::settings::{Blocked, SettingsCommand};
use crate::theme;
use crate::ui::chat_menu::{Ask, Pending};

/// The account's entry for this person in the blocked list, under their number or their LID.
fn entry_of<'a>(app: &'a App, jid: &str) -> Option<&'a Blocked> {
    let number = |jid: &str| {
        app.names
            .aliases
            .get(jid)
            .cloned()
            .unwrap_or_else(|| jid.to_owned())
    };
    let wanted = number(jid);
    app.blocked
        .iter()
        .find(|b| number(&b.chat) == wanted || number(&b.jid) == wanted)
}

/// Whether this person is blocked; `None` for what cannot be: ourselves, groups, channels.
pub fn state(app: &App, jid: &str) -> Option<bool> {
    if ChatKind::of(jid) != ChatKind::Direct || app.is_me(jid) {
        return None;
    }
    Some(entry_of(app, jid).is_some())
}

/// "Block" (or "Unblock") in a menu, while connected.
pub fn menu_entry(app: &mut App, ui: &mut Ui, jid: &str, name: &str) {
    let Some(blocked) = state(app, jid) else {
        return;
    };
    let text = if blocked {
        RichText::new(t!("Unblock"))
    } else {
        RichText::new(t!("Block")).color(theme::RED)
    };
    let online = app.demo || app.connection == Connection::Online;
    if ui.add_enabled(online, egui::Button::new(text)).clicked() {
        if blocked {
            unblock(app, jid);
        } else {
            app.confirm_chat = Some(Pending {
                chat: jid.to_owned(),
                title: name.to_owned(),
                action: Ask::Block,
            });
        }
        ui.close();
    }
}

/// The menu of a person in a group: their chat, and blocking them.
pub fn person_menu(app: &mut App, ui: &mut Ui, jid: &str) {
    if state(app, jid).is_none() {
        ui.close();
        return;
    }
    ui.set_min_width(150.0);
    let name = app.person_name(jid);
    if ui.button(t!("Open chat")).clicked() {
        // Chats are listed under the number when it is known.
        let chat = app
            .names
            .aliases
            .get(jid)
            .cloned()
            .unwrap_or_else(|| jid.to_owned());
        let ctx = ui.ctx().clone();
        app.open_chat(&ctx, chat);
        ui.close();
    }
    menu_entry(app, ui, jid, &name);
}

/// Blocks someone, once they said yes. The list shows it when WhatsApp confirms it.
pub fn block(app: &mut App, jid: &str) {
    if app.demo {
        app.blocked.push(Blocked {
            chat: jid.to_owned(),
            jid: jid.to_owned(),
        });
        app.notify(t!("Contact blocked"));
        return;
    }
    app.send(Command::Settings(SettingsCommand::Block(jid.to_owned())));
}

fn unblock(app: &mut App, jid: &str) {
    let Some(entry) = entry_of(app, jid).cloned() else {
        return;
    };
    if app.demo {
        app.blocked.retain(|b| *b != entry);
        app.notify(t!("Contact unblocked"));
        return;
    }
    app.send(Command::Settings(SettingsCommand::Unblock(entry.jid)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::Window;

    #[test]
    fn people_are_blocked_under_either_of_their_ids() {
        let mut app = Window::demo().app;
        let (lid, number) = ("77@lid", "5491100000077@s.whatsapp.net");
        app.names.aliases.insert(lid.to_owned(), number.to_owned());
        assert_eq!(state(&app, number), Some(false));
        app.blocked = vec![Blocked {
            chat: lid.to_owned(),
            jid: lid.to_owned(),
        }];
        assert_eq!(state(&app, number), Some(true));
        assert_eq!(state(&app, lid), Some(true));
        unblock(&mut app, number);
        assert_eq!(state(&app, lid), Some(false));
        assert_eq!(state(&app, "1@g.us"), None, "groups are not blocked");
        let me = app.me.clone().expect("the demo has an account");
        assert_eq!(state(&app, &me), None);
    }
}
