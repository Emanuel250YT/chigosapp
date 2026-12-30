//! The menu of a person in a group (on their messages and in the member list): their chat, calls,
//! what the chat list's menu does with it, and for the group's admins removing them from it. And
//! blocking people, there and in the chat list. Removing and blocking ask first (see
//! `chat_menu::confirm`); unblocking does not.

use egui::{Popup, Response, RichText, SetOpenCommand, Ui};

use crate::app::{App, Connection};
use crate::model::{Chat, ChatKind};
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

/// Opens the menu of a person in a group where `response` (their picture, their name, their row
/// in the member list) is clicked, with either button. We have none.
pub fn person_clicks(app: &mut App, response: &Response, group: &str, jid: &str) {
    if state(app, jid).is_none() {
        return;
    }
    let open = Popup::is_id_open(&response.ctx, Popup::default_response_id(response));
    let set = if response.secondary_clicked() {
        Some(SetOpenCommand::Bool(true))
    } else {
        // A second click closes it.
        response.clicked().then_some(SetOpenCommand::Bool(!open))
    };
    Popup::menu(response)
        .open_memory(set)
        .at_pointer_fixed()
        .show(|ui| person_menu(app, ui, group, jid));
}

/// The same menu for someone mentioned in a message: opened when `clicked` says whose name was
/// clicked in the bubble (`response`).
pub fn mention_menu(app: &mut App, response: &Response, group: &str, clicked: Option<String>) {
    let ctx = &response.ctx;
    let id = response.id.with("mention-menu");
    let set = clicked.is_some().then_some(SetOpenCommand::Bool(true));
    if let Some(jid) = clicked {
        ctx.data_mut(|data| data.insert_temp(id, jid));
    } else if !Popup::is_id_open(ctx, id) {
        return;
    }
    let Some(jid) = ctx.data(|data| data.get_temp::<String>(id)) else {
        return;
    };
    Popup::menu(response)
        .id(id)
        .open_memory(set)
        .at_pointer_fixed()
        .show(|ui| person_menu(app, ui, group, &jid));
}

/// The menu of a person in a group: their chat, calling them and their info, then all that the
/// chat list's menu offers for that chat. Without a chat yet, blocking them. Last, for the
/// group's admins, removing them: WhatsApp may answer who admins it with the menu open already,
/// and nothing above may move under the pointer.
fn person_menu(app: &mut App, ui: &mut Ui, group: &str, jid: &str) {
    app.ask_roster(group);
    ui.set_min_width(190.0);
    let ctx = ui.ctx().clone();
    let name = app.person_name(jid);
    // Chats are listed under the number when it is known.
    let id = app
        .names
        .aliases
        .get(jid)
        .cloned()
        .unwrap_or_else(|| jid.to_owned());
    let listed = app.chats.iter().find(|c| c.id == id).cloned();
    if ui.button(t!("Open chat")).clicked() {
        app.open_chat(&ctx, id.clone());
        ui.close();
    }
    let chat = listed.clone().unwrap_or_else(|| Chat::new(id.clone()));
    crate::ui::call::menu_entries(app, ui, &chat);
    if ui.button(t!("Contact info")).clicked() {
        app.show_contact(&ctx, &id);
        ui.close();
    }
    ui.separator();
    match listed {
        Some(chat) => crate::ui::chat_menu::menu(app, ui, &chat, &name),
        None => menu_entry(app, ui, jid, &name),
    }
    if app.can_remove(group, jid) {
        ui.separator();
        let text = RichText::new(t!("Remove from group")).color(theme::RED);
        let online = app.demo || app.connection == Connection::Online;
        if ui.add_enabled(online, egui::Button::new(text)).clicked() {
            app.confirm_chat = Some(Pending {
                chat: group.to_owned(),
                title: app.chat_title_for(group),
                action: Ask::Remove {
                    person: jid.to_owned(),
                    name,
                },
            });
            ui.close();
        }
    }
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
