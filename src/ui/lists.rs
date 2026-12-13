//! Favorites and chat lists in the window: the filter chips above the chats (Favorites, each
//! list, "▾" for all the lists and a new one; right-click a list to edit or delete it), the list
//! editor, the question before a list is deleted, and the chat menu's "Add to favorites" and
//! "Add to list".

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke,
    TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::app::{App, Filter};
use crate::lists::{ChatList, Editor, ListCommand, Target};
use crate::model::Chat;
use crate::session::Command;
use crate::theme::{self, glyph};

/// Reads the lists again; a filter on a list that is gone goes back to all chats.
pub fn reload(app: &mut App) {
    app.lists.reload(&app.db);
    if let Filter::List(key) = app.filter
        && app.lists.by_key(key).is_none()
    {
        app.filter = Filter::All;
    }
}

/// Whether the Favorites or a list filter lets a chat through (archived chats stay in Archived,
/// as with the other filters).
pub fn admits(app: &App, filter: Filter, chat: &Chat) -> bool {
    !chat.archived
        && match filter {
            Filter::Favorites => app.lists.is_favorite(&chat.id),
            Filter::List(key) => app.lists.holds_key(key, &chat.id),
            _ => false,
        }
}

/// Sends a change to the account; the demo writes it to its own store at once.
pub fn send(app: &mut App, command: ListCommand) {
    if app.demo {
        let lists = app.db.lists().unwrap_or_default();
        let id = crate::lists::next_id(lists.iter().map(|l| l.id.as_str()));
        let position = crate::lists::next_position(&lists);
        let jid_of = |chat: &str| chat.to_owned();
        if let Err(error) = app
            .db
            .write(|b| crate::lists::store(b, &command, &id, position, &jid_of))
        {
            crate::paths::debug_log(&format!("lists: {error:#}"));
        }
        reload(app);
    } else {
        app.send(Command::Lists(command));
    }
}

pub(crate) fn chip(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let text =
        RichText::new(label)
            .size(13.5)
            .color(if selected { theme::CHAT } else { theme::MUTED });
    let button = egui::Button::new(text)
        .fill(if selected {
            theme::ACCENT
        } else {
            theme::INPUT
        })
        .corner_radius(14.0)
        .min_size(vec2(0.0, 28.0));
    ui.add(button)
}

/// The filter chips: All, Unread, Favorites, Groups, each list, and "▾" with every list and a
/// new one (the archived chats have their own section). They scroll sideways when they do not
/// fit.
pub fn filter_row(app: &mut App, ui: &mut Ui) {
    let lists = app.lists.shown.clone();
    // The wheel scrolls the chips sideways too (only here: hence the scope).
    ui.scope(|ui| {
        ui.style_mut().always_scroll_the_only_direction = true;
        egui::ScrollArea::horizontal()
            .id_salt("chat-filters")
            .auto_shrink([false, true])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    for (filter, label) in [
                        (Filter::All, t!("All")),
                        (Filter::Unread, t!("Unread")),
                        (Filter::Favorites, t!("Favorites")),
                        (Filter::Groups, t!("Groups")),
                    ] {
                        let response = chip(ui, label, app.filter == filter);
                        if response.clicked() {
                            app.filter = filter;
                        }
                        if filter == Filter::Favorites {
                            response.context_menu(|ui| {
                                if ui.button(t!("Edit favorites")).clicked() {
                                    edit_favorites(app);
                                    ui.close();
                                }
                            });
                        }
                    }
                    for list in &lists {
                        let filter = Filter::List(list.key);
                        let response = chip(ui, &list.name, app.filter == filter);
                        if response.clicked() {
                            app.filter = filter;
                        }
                        response.context_menu(|ui| list_chip_menu(app, ui, list));
                    }
                    let more = egui::Button::new(
                        RichText::new(glyph::CHEVRON_DOWN)
                            .font(theme::icon(11.0))
                            .color(theme::MUTED),
                    )
                    .fill(theme::INPUT)
                    .corner_radius(14.0)
                    .min_size(vec2(36.0, 28.0));
                    let response = ui.add(more).on_hover_text(t!("Lists"));
                    let mut popup = egui::Popup::menu(&response);
                    if app.tools.demo_menu == Some("lists") {
                        popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
                    }
                    popup.show(|ui| lists_menu(app, ui, &lists));
                    ui.add_space(12.0);
                });
            });
    });
}

/// The "▾" chip's menu: each list (the one shown ticked) and a new one.
fn lists_menu(app: &mut App, ui: &mut Ui, lists: &[ChatList]) {
    ui.set_min_width(190.0);
    ui.spacing_mut().button_padding = vec2(12.0, 7.0);
    for list in lists {
        let filter = Filter::List(list.key);
        if ui
            .selectable_label(app.filter == filter, &list.name)
            .clicked()
        {
            app.filter = filter;
            ui.close();
        }
    }
    if !lists.is_empty() {
        ui.separator();
    }
    if ui.button(t!("New list…")).clicked() {
        app.lists.editor = Some(Editor::new_list(Vec::new()));
        ui.close();
    }
}

fn list_chip_menu(app: &mut App, ui: &mut Ui, list: &ChatList) {
    if ui.button(t!("Edit list")).clicked() {
        edit_list(app, list);
        ui.close();
    }
    if ui
        .button(RichText::new(t!("Delete list")).color(theme::RED))
        .clicked()
    {
        app.lists.confirm_delete = Some(list.clone());
        ui.close();
    }
}

fn edit_list(app: &mut App, list: &ChatList) {
    let members: Vec<String> = app.lists.members(&list.id).cloned().collect();
    app.lists.editor = Some(Editor::for_list(list, members));
}

fn edit_favorites(app: &mut App) {
    let members: Vec<String> = app.lists.favorites().cloned().collect();
    app.lists.editor = Some(Editor::for_favorites(members));
}

/// An empty Favorites or list filter says how to fill it. Returns whether it drew.
pub fn empty_filter(app: &mut App, ui: &mut Ui) -> bool {
    let (text, button) = match app.filter {
        Filter::Favorites => (
            t!("Your favorite chats and groups appear here"),
            t!("Add to favorites"),
        ),
        Filter::List(_) => (t!("No chats in this list yet"), t!("Add people or groups")),
        _ => return false,
    };
    if !app.search.trim().is_empty() {
        return false;
    }
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).color(theme::MUTED));
        ui.add_space(12.0);
        let add = egui::Button::new(RichText::new(button).color(theme::CHAT))
            .fill(theme::ACCENT)
            .corner_radius(16.0)
            .min_size(vec2(0.0, 32.0));
        if ui.add(add).clicked() {
            match app.filter {
                Filter::List(key) => {
                    if let Some(list) = app.lists.by_key(key).cloned() {
                        edit_list(app, &list);
                    }
                }
                _ => edit_favorites(app),
            }
        }
    });
    true
}

/// The chat menu's "Add to favorites" or "Remove from favorites".
pub fn set_favorite(app: &mut App, chat: &str, favorite: bool) {
    let (add, remove) = if favorite {
        (vec![chat.to_owned()], Vec::new())
    } else {
        (Vec::new(), vec![chat.to_owned()])
    };
    send(app, ListCommand::Favorites { add, remove });
}

/// The chat menu's "Add to list": each list, ticked when it holds the chat (a click puts the chat
/// in or takes it out), and "New list…" with the chat in it.
pub fn list_menu(app: &mut App, ui: &mut Ui, chat: &Chat) {
    ui.set_min_width(170.0);
    let lists = app.lists.shown.clone();
    for list in &lists {
        let held = app.lists.holds(&list.id, &chat.id);
        let label = if held {
            format!("{}  {}", glyph::CHECK, list.name)
        } else {
            format!("      {}", list.name)
        };
        if ui.button(label).clicked() {
            let (add, remove) = if held {
                (Vec::new(), vec![chat.id.clone()])
            } else {
                (vec![chat.id.clone()], Vec::new())
            };
            send(
                app,
                ListCommand::Edit {
                    list: list.id.clone(),
                    name: None,
                    add,
                    remove,
                },
            );
            ui.close();
        }
    }
    if !lists.is_empty() {
        ui.separator();
    }
    if ui.button(t!("New list…")).clicked() {
        app.lists.editor = Some(Editor::new_list([chat.id.clone()]));
        ui.close();
    }
}

/// The list editor and the question before deleting a list, over everything while open.
pub fn dialogs(app: &mut App, ctx: &egui::Context) {
    if app.lists.editor.is_some() {
        editor(app, ctx);
    }
    if app.lists.confirm_delete.is_some() {
        confirm_delete(app, ctx);
    }
}

fn dim(ctx: &egui::Context, id: &str) {
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
}

fn dialog_frame() -> Frame {
    Frame::new()
        .fill(theme::BAR)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(22))
}

fn editor(app: &mut App, ctx: &egui::Context) {
    let Some(mut editor) = app.lists.editor.take() else {
        return;
    };
    let mut close = false;
    let mut save = false;
    let mut delete = None;
    dim(ctx, "list-editor-dim");
    egui::Area::new(egui::Id::unique("list-editor"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            dialog_frame().show(ui, |ui| {
                ui.set_width(400.0);
                let heading = match editor.target {
                    Target::New => t!("New list"),
                    Target::List(_) => t!("Edit list"),
                    Target::Favorites => t!("Edit favorites"),
                };
                ui.label(
                    RichText::new(heading)
                        .font(theme::bold(18.0))
                        .color(theme::BRIGHT),
                );
                ui.add_space(14.0);
                if editor.target != Target::Favorites {
                    ui.label(
                        RichText::new(t!("List name"))
                            .size(12.5)
                            .color(theme::MUTED),
                    );
                    ui.add_space(4.0);
                    let name = input(ui, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut editor.name)
                                .id(egui::Id::unique("list-editor-name"))
                                .hint_text(t!("Work, family, friends…"))
                                .char_limit(25)
                                .frame(Frame::NONE)
                                .desired_width(ui.available_width()),
                        )
                    });
                    if editor.focus {
                        name.request_focus();
                        editor.focus = false;
                    }
                    ui.add_space(14.0);
                }
                let count = editor.chosen.len();
                ui.label(
                    RichText::new(match count {
                        0 => t!("Chats").to_owned(),
                        n => tn!("Chats · {n} chosen|Chats · {n} chosen", n = n),
                    })
                    .size(12.5)
                    .color(theme::MUTED),
                );
                ui.add_space(4.0);
                input(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(glyph::SEARCH)
                                .font(theme::icon(12.0))
                                .color(theme::MUTED),
                        );
                        ui.add(
                            TextEdit::singleline(&mut editor.search)
                                .id(egui::Id::unique("list-editor-search"))
                                .hint_text(t!("Search chats"))
                                .frame(Frame::NONE)
                                .desired_width(ui.available_width()),
                        )
                    })
                    .inner
                });
                ui.add_space(6.0);
                chat_picker(app, ui, &mut editor);
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if let Target::List(id) = &editor.target {
                        let remove =
                            egui::Button::new(RichText::new(t!("Delete list")).color(theme::RED))
                                .frame(false);
                        if ui.add(remove).clicked() {
                            delete = app.lists.by_id(id).cloned();
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ready = editor.can_save();
                        let go = egui::Button::new(RichText::new(t!("Save")).color(if ready {
                            theme::CHAT
                        } else {
                            theme::FAINT
                        }))
                        .fill(if ready { theme::ACCENT } else { theme::INPUT })
                        .corner_radius(16.0)
                        .min_size(vec2(88.0, 32.0));
                        if ui.add_enabled(ready, go).clicked() {
                            save = true;
                        }
                        let cancel = egui::Button::new(t!("Cancel"))
                            .corner_radius(16.0)
                            .min_size(vec2(88.0, 32.0));
                        if ui.add(cancel).clicked() {
                            close = true;
                        }
                    });
                });
            });
        });
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    }
    if save {
        if let Some(command) = editor.command() {
            send(app, command);
        }
        return;
    }
    if let Some(list) = delete {
        app.lists.confirm_delete = Some(list);
        return;
    }
    if !close {
        app.lists.editor = Some(editor);
    }
}

/// A rounded field like the chat search.
fn input<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 7))
        .stroke(Stroke::NONE)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Every chat with a tick to put it in the list: the ones picked when the editor opened first
/// (they stay put while ticks change), then by recency.
fn chat_picker(app: &mut App, ui: &mut Ui, editor: &mut Editor) {
    let query = editor.search.trim().to_lowercase();
    let mut rows: Vec<(Chat, String)> = app
        .chats
        .iter()
        .filter(|chat| !chat.left || editor.first.contains(&chat.id))
        .map(|chat| (chat.clone(), app.chat_title(chat)))
        .filter(|(_, title)| query.is_empty() || title.to_lowercase().contains(&query))
        .collect();
    rows.sort_by(|(a, _), (b, _)| {
        let first = |chat: &Chat| editor.first.contains(&chat.id);
        first(b).cmp(&first(a)).then(b.last_ts.cmp(&a.last_ts))
    });
    egui::ScrollArea::vertical()
        .id_salt("list-editor-chats")
        .max_height(300.0)
        .auto_shrink([false, false])
        .show_rows(ui, 50.0, rows.len(), |ui, range| {
            for (chat, title) in &rows[range] {
                let chosen = editor.chosen.contains(&chat.id);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 8.0, theme::HOVER);
                }
                let picture = Rect::from_center_size(
                    pos2(rect.left() + 24.0, rect.center().y),
                    vec2(36.0, 36.0),
                );
                crate::ui::avatar(app, ui, picture, &chat.id, title);
                crate::ui::paint_text(
                    ui,
                    pos2(rect.left() + 52.0, rect.center().y),
                    title,
                    FontId::proportional(14.5),
                    theme::BRIGHT,
                    rect.width() - 52.0 - 44.0,
                );
                let tick = Rect::from_center_size(
                    pos2(rect.right() - 20.0, rect.center().y),
                    vec2(20.0, 20.0),
                );
                if chosen {
                    ui.painter().rect_filled(tick, 5.0, theme::ACCENT);
                    ui.painter().text(
                        tick.center(),
                        Align2::CENTER_CENTER,
                        glyph::CHECK,
                        theme::icon(11.0),
                        theme::CHAT,
                    );
                } else {
                    ui.painter().rect_stroke(
                        tick,
                        5.0,
                        Stroke::new(1.5, theme::FAINT),
                        egui::StrokeKind::Inside,
                    );
                }
                if response.clicked() {
                    editor.toggle(&chat.id);
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
    }
}

fn confirm_delete(app: &mut App, ctx: &egui::Context) {
    let Some(list) = app.lists.confirm_delete.clone() else {
        return;
    };
    dim(ctx, "list-delete-dim");
    egui::Area::new(egui::Id::unique("list-delete"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            dialog_frame().show(ui, |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new(t!("Delete this list?"))
                        .font(theme::bold(18.0))
                        .color(theme::BRIGHT),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(t!(
                        "\"{name}\" is deleted on this computer and on your phone. The chats in it stay.",
                        name = list.name
                    ))
                    .color(theme::TEXT),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let go = egui::Button::new(RichText::new(t!("Delete list")).color(Color32::WHITE))
                        .fill(theme::RED)
                        .corner_radius(16.0)
                        .min_size(vec2(96.0, 32.0));
                    if ui.add(go).clicked() {
                        app.lists.confirm_delete = None;
                        app.lists.editor = None;
                        if app.filter == Filter::List(list.key) {
                            app.filter = Filter::All;
                        }
                        send(app, ListCommand::Delete { list: list.id.clone() });
                    }
                    let cancel = egui::Button::new(t!("Cancel"))
                        .corner_radius(16.0)
                        .min_size(vec2(96.0, 32.0));
                    if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        app.lists.confirm_delete = None;
                    }
                });
            });
        });
}

/// Demo scenes: `lists` shows the Favorites filter, `list` the "Work" list, `list-editor` the
/// editor making a new list with two chats picked.
pub fn demo(app: &mut App, scene: &str) {
    match scene {
        "lists" => app.filter = Filter::Favorites,
        "list" => {
            if let Some(list) = app.lists.shown.first() {
                app.filter = Filter::List(list.key);
            }
        }
        "list-editor" => {
            let picked: Vec<String> = app
                .chats
                .iter()
                .filter(|c| c.kind == crate::model::ChatKind::Group)
                .take(2)
                .map(|c| c.id.clone())
                .collect();
            let mut editor = Editor::new_list(picked);
            editor.name = "Fútbol y viajes".to_owned();
            editor.focus = false;
            app.lists.editor = Some(editor);
        }
        _ => {}
    }
}
