//! The quick replies page: each shortcut and its message, adding, editing and deleting them
//! (kept on the phone too), and the editor and delete dialogs.

use egui::{FontId, Key, RichText, Sense, TextEdit, Ui, vec2};

use crate::app::App;
use crate::business::{QUICK_MESSAGE_LIMIT, QuickEditor, QuickReply, SHORTCUT_LIMIT};
use crate::paths;
use crate::theme::{self, glyph};
use crate::ui::business::{Bar, bar, column, dialog, input, link, middle, note, primary};

pub fn page(app: &mut App, ui: &mut Ui) {
    if bar(ui, t!("Quick replies"), false, false) == Bar::Close {
        app.business.page = None;
        return;
    }
    let mut edit = None;
    let mut delete = None;
    let mut new = false;
    egui::ScrollArea::vertical()
        .id_salt("business-quick-replies")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(22.0);
            column(ui, |ui| {
                note(
                    ui,
                    t!("Type / in a chat to pick one: its message goes in the box, ready to send. Quick replies are kept on your phone too."),
                );
                ui.add_space(14.0);
                if link(ui, glyph::ADD, t!("New quick reply")).clicked() {
                    new = true;
                }
                ui.add_space(10.0);
                let replies = app.business.quick_replies.clone();
                if replies.is_empty() {
                    middle(ui, false, t!("No quick replies yet"));
                }
                for reply in &replies {
                    let (row, edit_it, delete_it) = reply_row(ui, reply);
                    if row || edit_it {
                        edit = Some(reply.clone());
                    }
                    if delete_it {
                        delete = Some(reply.clone());
                    }
                }
            });
            ui.add_space(24.0);
        });
    if new {
        app.business.editor = Some(QuickEditor::new());
    }
    if let Some(reply) = edit {
        app.business.editor = Some(QuickEditor::edit(&reply));
    }
    if let Some(reply) = delete {
        app.business.confirm_delete = Some(reply);
    }
}

/// A quick reply: its shortcut, its message's first lines and keywords; the pencil and the bin
/// show while hovered. Returns (clicked, edit, delete).
fn reply_row(ui: &mut Ui, reply: &QuickReply) -> (bool, bool, bool) {
    let width = ui.available_width();
    let top = ui.cursor().top();
    // The hover fill goes under the text: its place is kept before the text is drawn.
    let background = ui.painter().add(egui::Shape::Noop);
    let inner = ui.vertical(|ui| {
        ui.set_width(width);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(format!("/{}", reply.shortcut))
                    .font(theme::bold(15.0))
                    .color(theme::ACCENT),
            );
        });
        ui.add_space(2.0);
        ui.horizontal_top(|ui| {
            ui.add_space(12.0);
            // In its own column, so the wrapped lines keep the indent.
            ui.vertical(|ui| {
                ui.set_max_width(width - 90.0);
                let shown: String = reply.message.chars().take(240).collect();
                ui.add(egui::Label::new(RichText::new(shown).size(14.5).color(theme::TEXT)).wrap());
            });
        });
        if !reply.keywords.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(t!("Keywords: {words}", words = reply.keywords.join(", ")))
                        .size(12.5)
                        .color(theme::FAINT),
                );
            });
        }
        ui.add_space(10.0);
    });
    let rect = egui::Rect::from_min_max(
        egui::pos2(inner.response.rect.left(), top),
        inner.response.rect.max,
    );
    let response = ui
        .interact(
            rect,
            egui::Id::unique(("quick-reply-row", &reply.id)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = ui.rect_contains_pointer(rect);
    if hovered {
        ui.painter().set(
            background,
            egui::Shape::rect_filled(rect, 8.0, theme::HOVER),
        );
    }
    let (mut edit, mut delete) = (false, false);
    if hovered {
        let size = 30.0;
        let y = rect.top() + 24.0;
        let bin =
            egui::Rect::from_center_size(egui::pos2(rect.right() - 22.0, y), vec2(size, size));
        let pencil =
            egui::Rect::from_center_size(egui::pos2(rect.right() - 56.0, y), vec2(size, size));
        let mut bin_ui = ui.new_child(egui::UiBuilder::new().max_rect(bin));
        delete = crate::ui::icon_button(&mut bin_ui, glyph::DELETE, t!("Delete"), size).clicked();
        let mut pencil_ui = ui.new_child(egui::UiBuilder::new().max_rect(pencil));
        edit = crate::ui::icon_button(&mut pencil_ui, glyph::EDIT, t!("Edit"), size).clicked();
    }
    (response.clicked() && !edit && !delete, edit, delete)
}

pub fn editor(app: &mut App, ctx: &egui::Context) {
    let Some(mut editor) = app.business.editor.take() else {
        return;
    };
    let mut close = false;
    let mut save = false;
    let problem = editor.problem(&app.business.quick_replies);
    let heading = if editor.editing.is_some() {
        t!("Edit quick reply")
    } else {
        t!("New quick reply")
    };
    dialog(ctx, "quick-reply-editor", 440.0, |ui| {
        ui.label(
            RichText::new(heading)
                .font(theme::bold(18.0))
                .color(theme::BRIGHT),
        );
        ui.add_space(14.0);
        ui.label(RichText::new(t!("Shortcut")).size(12.5).color(theme::MUTED));
        ui.add_space(4.0);
        let shortcut = input(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.label(RichText::new("/").size(15.0).color(theme::ACCENT));
                ui.add(
                    TextEdit::singleline(&mut editor.shortcut)
                        .id(egui::Id::unique("quick-reply-shortcut"))
                        .hint_text(t!("thanks"))
                        .char_limit(SHORTCUT_LIMIT)
                        .frame(egui::Frame::NONE)
                        .font(FontId::proportional(15.0))
                        .desired_width(ui.available_width()),
                )
            })
            .inner
        });
        if editor.focus {
            shortcut.request_focus();
            editor.focus = false;
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("Message")).size(12.5).color(theme::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(
                        (QUICK_MESSAGE_LIMIT.saturating_sub(editor.message.chars().count()))
                            .to_string(),
                    )
                    .size(12.0)
                    .color(theme::FAINT),
                );
            });
        });
        ui.add_space(4.0);
        input(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("quick-reply-message")
                .max_height(180.0)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut editor.message)
                            .id(egui::Id::unique("quick-reply-message-text"))
                            .hint_text(t!("Thanks for your order! We will send it today."))
                            .char_limit(QUICK_MESSAGE_LIMIT)
                            .desired_rows(4)
                            .frame(egui::Frame::NONE)
                            .font(FontId::proportional(15.0))
                            .desired_width(ui.available_width()),
                    );
                });
        });
        ui.add_space(12.0);
        ui.label(
            RichText::new(t!("Keywords (optional, separated by commas)"))
                .size(12.5)
                .color(theme::MUTED),
        );
        ui.add_space(4.0);
        input(ui, |ui| {
            ui.add(
                TextEdit::singleline(&mut editor.keywords)
                    .id(egui::Id::unique("quick-reply-keywords"))
                    .hint_text(t!("order, delivery"))
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional(15.0))
                    .desired_width(ui.available_width()),
            );
        });
        ui.add_space(8.0);
        // Only a taken shortcut is worth saying before Save; empty fields just keep it off.
        let taken = problem == Some(t!("Another quick reply has this shortcut"));
        ui.label(
            RichText::new(if taken {
                problem.unwrap_or_default()
            } else {
                " "
            })
            .size(12.5)
            .color(theme::RED),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary(ui, t!("Save"), problem.is_none()).clicked() {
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
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    }
    if save && problem.is_none() {
        let reply = editor.reply(&app.business.quick_replies, paths::now_secs());
        app.save_quick_reply(reply);
        return;
    }
    if !close {
        app.business.editor = Some(editor);
    }
}

pub fn confirm_delete(app: &mut App, ctx: &egui::Context) {
    let Some(reply) = app.business.confirm_delete.clone() else {
        return;
    };
    dialog(ctx, "quick-reply-delete", 380.0, |ui| {
        ui.label(
            RichText::new(t!("Delete this quick reply?"))
                .font(theme::bold(18.0))
                .color(theme::BRIGHT),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(t!(
                "\"/{shortcut}\" is deleted on this computer and on your phone.",
                shortcut = reply.shortcut
            ))
            .color(theme::TEXT),
        );
        ui.add_space(18.0);
        ui.horizontal(|ui| {
            let go = egui::Button::new(RichText::new(t!("Delete")).color(egui::Color32::WHITE))
                .fill(theme::RED)
                .corner_radius(16.0)
                .min_size(vec2(96.0, 32.0));
            if ui.add(go).clicked() {
                app.business.confirm_delete = None;
                app.delete_quick_reply(&reply.id);
            }
            let cancel = egui::Button::new(t!("Cancel"))
                .corner_radius(16.0)
                .min_size(vec2(96.0, 32.0));
            if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                app.business.confirm_delete = None;
            }
        });
    });
}
