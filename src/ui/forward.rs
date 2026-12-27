//! "Forward to…": every chat with a tick, up to five picked, and the button that sends the
//! messages on. Opened from a message's menu in a chat and from the Media section's select
//! mode; the session uploads each file again and marks every message forwarded
//! (`crate::session::MessageCommand::Forward`).

use egui::{Align2, FontId, Key, Modifiers, Rect, RichText, Sense, Stroke, Ui, Vec2, pos2, vec2};

use crate::app::App;
use crate::model::{ChatId, ChatKind};
use crate::session::{Command, FORWARD_TO_AT_MOST, MessageCommand};
use crate::theme::{self, glyph};
use crate::ui::gallery::{dialog_frame, dim, round_button};
use crate::ui::{icon_button, paint_text, search_field};

/// The forward dialog: the messages it sends, the chats picked and the search over them.
pub struct Forwarding {
    pub items: Vec<(ChatId, String)>,
    pub chosen: Vec<ChatId>,
    pub search: String,
    /// Opened from the Media section's select mode, which ends once they are sent.
    pub from_gallery: bool,
}

impl Forwarding {
    pub fn new(items: Vec<(ChatId, String)>) -> Self {
        Self {
            items,
            chosen: Vec::new(),
            search: String::new(),
            from_gallery: false,
        }
    }
}

impl App {
    /// Opens the forward dialog for these messages (chat, id).
    pub fn start_forward(&mut self, items: Vec<(ChatId, String)>, from_gallery: bool) {
        if items.is_empty() {
            return;
        }
        self.forwarding = Some(Forwarding {
            from_gallery,
            ..Forwarding::new(items)
        });
    }

    /// Sends the dialog's messages to the chats picked in it.
    fn forward_now(&mut self, forwarding: Forwarding) {
        if forwarding.from_gallery
            && let Some(gallery) = self.gallery.as_mut()
        {
            gallery.stop_selecting();
        }
        if forwarding.chosen.is_empty() || forwarding.items.is_empty() {
            return;
        }
        if self.demo {
            self.notify(t!("Demo: messages are not forwarded"));
            return;
        }
        self.send(Command::Messages(MessageCommand::Forward {
            targets: forwarding.chosen,
            items: forwarding.items,
        }));
        self.notify(t!("Forwarding…"));
    }
}

/// The dialog, while it is open. Drawn before the window's content: the Escape that closes it
/// is taken, so nothing under it (the chat, select mode) also reacts to it.
pub fn dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut forwarding) = app.forwarding.take() else {
        return;
    };
    let mut close = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut send = false;
    let count = forwarding.items.len();
    dim(ctx, "forward-dim");
    egui::Area::new(egui::Id::unique("forward-dialog"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            dialog_frame().show(ui, |ui| {
                ui.set_width(420.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("Forward to…"))
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, glyph::CLOSE, t!("Close"), 32.0).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tn!(
                        "{n} message, to up to 5 chats|{n} messages, to up to 5 chats",
                        n = count
                    ))
                    .size(13.0)
                    .color(theme::MUTED),
                );
                ui.add_space(12.0);
                let width = ui.available_width();
                search_field(
                    ui,
                    &mut forwarding.search,
                    egui::Id::unique("forward-search"),
                    t!("Search"),
                    width,
                );
                ui.add_space(8.0);
                chat_picker(app, ui, &mut forwarding);
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let label = if forwarding.chosen.is_empty() {
                        t!("Forward").to_owned()
                    } else {
                        tn!(
                            "Forward to {n} chat|Forward to {n} chats",
                            n = forwarding.chosen.len()
                        )
                    };
                    let go =
                        round_button(RichText::new(label).color(theme::CHAT), Some(theme::ACCENT));
                    if ui.add_enabled(!forwarding.chosen.is_empty(), go).clicked() {
                        send = true;
                    }
                    if ui
                        .add(round_button(RichText::new(t!("Cancel")), None))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        });
    if send {
        app.forward_now(forwarding);
    } else if !close {
        app.forwarding = Some(forwarding);
    }
}

/// The chats a forward can go to, most recent first, narrowed by the search; a tick on each
/// picked one.
fn chat_picker(app: &mut App, ui: &mut Ui, forwarding: &mut Forwarding) {
    let query = crate::search::fold(forwarding.search.trim());
    let rows: Vec<(String, String)> = app
        .chats
        .iter()
        .filter(|chat| !chat.left && chat.kind != ChatKind::Channel)
        .map(|chat| (chat.id.clone(), app.chat_title(chat)))
        .filter(|(_, title)| query.is_empty() || crate::search::fold(title).contains(&query))
        .collect();
    let full = forwarding.chosen.len() >= FORWARD_TO_AT_MOST;
    egui::ScrollArea::vertical()
        .id_salt("forward-chats")
        .max_height(320.0)
        .auto_shrink([false, false])
        .show_rows(ui, 50.0, rows.len(), |ui, range| {
            for (id, title) in &rows[range] {
                let chosen = forwarding.chosen.contains(id);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
                let blocked = full && !chosen;
                if response.hovered() && !blocked {
                    ui.painter().rect_filled(rect, 8.0, theme::HOVER);
                }
                let picture = Rect::from_center_size(
                    pos2(rect.left() + 24.0, rect.center().y),
                    vec2(36.0, 36.0),
                );
                crate::ui::avatar(app, ui, picture, id, title);
                paint_text(
                    ui,
                    pos2(rect.left() + 52.0, rect.center().y),
                    title,
                    FontId::proportional(14.5),
                    if blocked { theme::FAINT } else { theme::BRIGHT },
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
                    if chosen {
                        forwarding.chosen.retain(|c| c != id);
                    } else if !full {
                        forwarding.chosen.push(id.clone());
                    }
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
    }
}
