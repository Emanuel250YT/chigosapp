//! Editing and deleting on screen: "Edit" and "Delete" in a message's menu, Up arrow in an empty
//! message box, the bar above the box while it edits a message, and the delete dialog
//! ("Delete for everyone", "Delete for me"). The rules are `crate::edits`'.

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Key, Margin, Modifiers, RichText, Sense, Ui, Vec2,
    vec2,
};

use crate::app::App;
use crate::edits::{DeleteAsk, can_delete, can_edit, can_revoke, last_to_edit};
use crate::model::Message;
use crate::paths;
use crate::theme::{self, glyph};
use crate::ui::icon_button;
use crate::ui::starred::menu_button;

/// "Edit", in the menu of our own text or caption while WhatsApp still allows it.
pub fn edit_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if can_edit(m, paths::now_secs()) && menu_button(ui, glyph::EDIT, t!("Edit"), None).clicked() {
        if app.bring_chat(&ui.ctx().clone(), &m.chat) {
            app.start_edit(m);
        }
        ui.close();
    }
}

/// "Delete", at the end of a message's menu: opens the delete dialog.
pub fn delete_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if !can_delete(m) {
        return;
    }
    ui.separator();
    if menu_button(ui, glyph::DELETE, t!("Delete"), Some(theme::RED)).clicked() {
        app.ask_delete(m);
        ui.close();
    }
}

/// A dialog over the window takes the keys meant for the message box.
pub(crate) fn dialog_open(app: &App) -> bool {
    app.edits.delete.is_some() || app.confirm_chat.is_some() || app.viewer.is_some()
}

/// Up arrow in the empty message box edits our last message, as on WhatsApp's desktop apps.
pub fn up_arrow(app: &mut App, ui: &mut Ui, chat_id: &str, composer: egui::Id) {
    if app.edits.editing.is_some()
        || dialog_open(app)
        || app.has_newer
        || app.pending.contains_key(chat_id)
        || app.drafts.get(chat_id).is_some_and(|d| !d.is_empty())
        || !ui.memory(|m| m.has_focus(composer))
        || !ui.input(|i| i.key_pressed(Key::ArrowUp) && i.modifiers.is_none())
    {
        return;
    }
    let Some(last) = last_to_edit(&app.messages, paths::now_secs()).cloned() else {
        return;
    };
    ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp));
    app.start_edit(&last);
}

/// The bar above the message box while it edits a message: what it said, and a button (or Esc)
/// that cancels. Returns whether this chat's message is still being edited.
pub fn edit_bar(app: &mut App, ui: &mut Ui, chat_id: &str) -> bool {
    let Some(editing) = app.edits.editing.clone().filter(|e| e.chat == chat_id) else {
        return false;
    };
    let mut cancel = false;
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(8.0)
        .inner_margin(Margin {
            left: 12,
            right: 8,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(glyph::EDIT)
                        .font(theme::icon(15.0))
                        .color(theme::ACCENT),
                );
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    let title = if editing.caption {
                        t!("Edit caption")
                    } else {
                        t!("Edit message")
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(title)
                                .font(theme::bold(12.5))
                                .color(theme::ACCENT),
                        )
                        .truncate(),
                    );
                    let before = crate::markup::plain(&editing.original);
                    let before = before.lines().next().unwrap_or_default().to_owned();
                    ui.add(
                        egui::Label::new(RichText::new(before).size(13.0).color(theme::MUTED))
                            .truncate(),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    if icon_button(ui, glyph::CLOSE, t!("Cancel edit"), 28.0).clicked() {
                        cancel = true;
                    }
                });
            });
        });
    if !dialog_open(app) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        cancel = true;
    }
    ui.add_space(6.0);
    if cancel {
        app.end_edit();
        app.focus_composer = true;
    }
    !cancel
}

/// The message box's cursor goes to the end of the text an edit put in it.
pub fn place_cursor(app: &mut App, ctx: &egui::Context, composer: egui::Id, text: &str) {
    if !std::mem::take(&mut app.edits.cursor_to_end) {
        return;
    }
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::TextEdit::load_state(ctx, composer).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(text.chars().count()))));
    state.store(ctx, composer);
}

/// "Delete message?": "Delete for everyone" when WhatsApp still allows it (ours, or a member's
/// in a group we admin), "Delete for me", and "Cancel".
pub fn delete_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(DeleteAsk { message, admin }) = app.edits.delete.clone() else {
        return;
    };
    let now = paths::now_secs();
    let for_everyone = can_revoke(&message, now, admin.unwrap_or(false));
    // A member's group message while WhatsApp says whether we admin the group.
    let asking = admin.is_none();
    let summary = crate::model::resolve_people(&message.body.summary(), |jid| app.person_name(jid));
    let summary = crate::markup::plain(&app.with_mentions(&summary, &message.mentions));
    let mut chosen = None;
    egui::Area::new(egui::Id::unique("message-delete-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    egui::Area::new(egui::Id::unique("message-delete"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(430.0);
                    ui.label(
                        RichText::new(t!("Delete message?"))
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(RichText::new(summary).color(theme::MUTED)).truncate());
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let button = |text: &str, fill: Option<Color32>| {
                            let text = match fill {
                                Some(_) => RichText::new(text).color(Color32::WHITE),
                                None => RichText::new(text),
                            };
                            let button = egui::Button::new(text)
                                .corner_radius(16.0)
                                .min_size(vec2(96.0, 32.0));
                            match fill {
                                Some(fill) => button.fill(fill),
                                None => button,
                            }
                        };
                        if for_everyone || asking {
                            let everyone = ui.add_enabled(
                                !asking,
                                button(t!("Delete for everyone"), Some(theme::RED)),
                            );
                            if everyone.clicked() {
                                chosen = Some(true);
                            }
                        }
                        if ui
                            .add(button(t!("Delete for me"), Some(theme::RED)))
                            .clicked()
                        {
                            chosen = Some(false);
                        }
                        if ui.add(button(t!("Cancel"), None)).clicked()
                            || ui.input(|i| i.key_pressed(Key::Escape))
                        {
                            app.edits.delete = None;
                        }
                    });
                });
        });
    match chosen {
        Some(true) => app.delete_for_everyone(&message),
        Some(false) => app.delete_for_me(&message),
        None => {}
    }
}

/// Demo scenes in Ana's chat: `message-menu` our last message's menu open, `edit` the message box
/// editing it, `delete` the delete dialog for it, `reply` the message box replying to Ana.
pub fn demo(app: &mut App, scene: &str) {
    let now = paths::now_secs();
    let Some(ours) = last_to_edit(&app.messages, now).cloned() else {
        return;
    };
    match scene {
        "message-menu" => app.edits.demo_menu = Some(ours.id.clone()),
        "edit" => {
            app.start_edit(&ours);
            app.drafts.insert(
                ours.chat.clone(),
                "Salimos a las 10:30, ¿te parece?".to_owned(),
            );
        }
        "delete" => app.ask_delete(&ours),
        "reply" => {
            app.reply_to = app
                .messages
                .iter()
                .rev()
                .find(|m| !m.from_me && matches!(m.body, crate::model::Body::Text(_)))
                .cloned();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use crate::model::Body;
    use crate::ui::tests::Window;

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn settle(window: &mut Window) {
        for _ in 0..3 {
            window.frame(Vec::new());
        }
    }

    #[test]
    fn up_arrow_edits_our_last_message_and_enter_saves_it() {
        let mut window = Window::demo();
        let chat = window.app.open.clone().unwrap();
        let composer = crate::ui::chat::composer_id(&chat);
        assert!(window.ctx.memory(|m| m.has_focus(composer)));
        let last = window
            .app
            .messages
            .iter()
            .rev()
            .find(|m| m.from_me)
            .cloned()
            .unwrap();
        assert_eq!(
            last.body,
            Body::Text("Salimos a las 10, ¿te parece?".into())
        );

        window.frame(key(Key::ArrowUp));
        let editing = window.app.edits.editing.clone().expect("editing");
        assert_eq!(editing.id, last.id);
        settle(&mut window);
        assert_eq!(window.app.drafts[&chat], "Salimos a las 10, ¿te parece?");
        // The cursor is at the end: typing goes after the text.
        window.frame(vec![Event::Text(" 🙂".to_owned())]);
        assert_eq!(window.app.drafts[&chat], "Salimos a las 10, ¿te parece? 🙂");

        window.frame(key(Key::Enter));
        settle(&mut window);
        assert!(window.app.edits.editing.is_none());
        assert!(
            !window.app.drafts.contains_key(&chat),
            "the box is empty again"
        );
        let edited = window
            .app
            .messages
            .iter()
            .find(|m| m.id == last.id)
            .unwrap();
        assert!(edited.edited);
        assert_eq!(
            edited.body,
            Body::Text("Salimos a las 10, ¿te parece? 🙂".into())
        );
        let preview = window
            .app
            .chats
            .iter()
            .find(|c| c.id == chat)
            .map(|c| c.preview.clone())
            .unwrap();
        assert_eq!(preview, "Salimos a las 10, ¿te parece? 🙂");
    }

    #[test]
    fn escape_cancels_an_edit_and_the_draft_comes_back() {
        let mut window = Window::demo();
        let chat = window.app.open.clone().unwrap();
        window.frame(vec![Event::Text("borrador".to_owned())]);
        assert_eq!(window.app.drafts[&chat], "borrador");
        // Up arrow does nothing while something is typed.
        window.frame(key(Key::ArrowUp));
        assert!(window.app.edits.editing.is_none());

        let last = window
            .app
            .messages
            .iter()
            .rev()
            .find(|m| m.from_me)
            .cloned()
            .unwrap();
        window.app.reply_to = window.app.messages.first().cloned();
        window.app.start_edit(&last);
        assert!(window.app.reply_to.is_none(), "an edit is not a reply");
        settle(&mut window);
        assert_eq!(window.app.drafts[&chat], "Salimos a las 10, ¿te parece?");
        window.frame(vec![Event::Text("!".to_owned())]);
        window.frame(key(Key::Escape));
        settle(&mut window);
        assert!(window.app.edits.editing.is_none());
        assert_eq!(window.app.drafts[&chat], "borrador");
        let message = window
            .app
            .messages
            .iter()
            .find(|m| m.id == last.id)
            .unwrap();
        assert!(!message.edited, "nothing was saved");
    }

    #[test]
    fn deleting_for_everyone_shows_the_message_as_deleted() {
        let mut window = Window::demo();
        let last = window
            .app
            .messages
            .iter()
            .rev()
            .find(|m| m.from_me)
            .cloned()
            .unwrap();
        window.app.ask_delete(&last);
        let asked = window.app.edits.delete.clone().unwrap();
        assert_eq!(asked.admin, Some(false), "ours needs no admin answer");
        settle(&mut window);
        window.app.delete_for_everyone(&last);
        settle(&mut window);
        assert!(window.app.edits.delete.is_none());
        let message = window
            .app
            .messages
            .iter()
            .find(|m| m.id == last.id)
            .unwrap();
        assert_eq!(message.body, Body::Deleted);

        // "Delete for me" takes another one out of the chat.
        let other = window.app.messages[0].clone();
        window.app.ask_delete(&other);
        window.app.delete_for_me(&other);
        settle(&mut window);
        assert!(!window.app.messages.iter().any(|m| m.id == other.id));
    }
}
