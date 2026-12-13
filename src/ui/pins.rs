//! Pinned messages in the open chat: the bar under the header (the newest pin first; a click
//! shows that message and moves the bar to the next pin; marks on its left say which of how many)
//! and "Pin" (24 hours, 7 days or 30 days) / "Unpin" in a message's menu.

use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::model::{Body, Chat, ChatKind, Message};
use crate::paths;
use crate::pins::{PinChange, PinFor};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::{fill, paint_text};

const HEIGHT: f32 = 52.0;

/// The bar, above the messages, while the chat has pins.
pub fn bar(app: &mut App, ui: &mut Ui, chat: &Chat) {
    let db = app.db.clone();
    app.pins.refresh(&db, &chat.id, paths::now_secs());
    if app.pins.pins.is_empty() {
        return;
    }
    if app.pins.pins.iter().any(|p| p.pin.expires > 0) {
        // Gone when the first one runs out, without waiting for something else to happen.
        let next = app
            .pins
            .pins
            .iter()
            .map(|p| p.pin.expires)
            .min()
            .unwrap_or(0);
        let wait = (next - paths::now_secs()).clamp(1, 3600) as u64;
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(wait));
    }
    egui::Panel::top("pinned-bar")
        .exact_size(HEIGHT)
        .show_separator_line(false)
        .frame(fill(theme::BAR))
        .show(ui, |ui| draw(app, ui, chat));
}

fn draw(app: &mut App, ui: &mut Ui, chat: &Chat) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let count = app.pins.pins.len();
    let shown = app.pins.shown.min(count - 1);
    let pinned = app.pins.pins[shown].clone();
    // The newest message of the chat as loaded beats the copy read with the pin: an edit or a
    // deletion shows at once.
    let message = app
        .messages
        .iter()
        .find(|m| m.id == pinned.message.id)
        .cloned()
        .unwrap_or(pinned.message);
    let response = ui
        .interact(rect, egui::Id::unique("pinned-bar"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }

    // Which pin of how many: one mark each, the shown one lit, newest at the top.
    let marks = Rect::from_min_max(
        pos2(rect.left() + 16.0, rect.top() + 9.0),
        pos2(rect.left() + 19.0, rect.bottom() - 9.0),
    );
    if count > 1 {
        let gap = 3.0;
        let each = (marks.height() - gap * (count - 1) as f32) / count as f32;
        for index in 0..count {
            let top = marks.top() + index as f32 * (each + gap);
            let mark = Rect::from_min_size(pos2(marks.left(), top), vec2(marks.width(), each));
            let color = if index == shown {
                theme::ACCENT
            } else {
                theme::FAINT
            };
            ui.painter().rect_filled(mark, 1.5, color);
        }
    } else {
        ui.painter().rect_filled(marks, 1.5, theme::ACCENT);
    }
    ui.painter().text(
        pos2(rect.left() + 36.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::PIN,
        theme::icon(15.0),
        theme::MUTED,
    );

    let left = rect.left() + 54.0;
    let width = rect.right() - left - 16.0;
    let title = if chat.kind == ChatKind::Group {
        if message.from_me {
            t!("You").to_owned()
        } else {
            app.person_name(&message.sender)
        }
    } else if count > 1 {
        t!(
            "Pinned message {index} of {count}",
            index = shown + 1,
            count = count
        )
    } else {
        t!("Pinned message").to_owned()
    };
    let title_color = if chat.kind == ChatKind::Group && !message.from_me {
        theme::name_color(&message.sender)
    } else {
        theme::ACCENT
    };
    paint_text(
        ui,
        pos2(left, rect.center().y - 9.0),
        &title,
        theme::bold(12.5),
        title_color,
        width,
    );
    paint_text(
        ui,
        pos2(left, rect.center().y + 10.0),
        &summary(app, &message),
        FontId::proportional(13.5),
        theme::TEXT,
        width,
    );

    let target = message.id.clone();
    response.context_menu(|ui| {
        if ui.button(t!("Go to message")).clicked() {
            app.jump_to(&target);
            ui.close();
        }
        let text = crate::ui::icon_text(ui, glyph::PIN, t!("Unpin"), None, true);
        if ui.button(text).clicked() {
            pin(app, &message, None);
            ui.close();
        }
    });
    if response.clicked() {
        app.jump_to(&target);
        app.pins.advance();
    }
}

/// One line of what the pinned message says, mentions as names, without formatting marks.
fn summary(app: &App, message: &Message) -> String {
    let text = crate::model::resolve_people(&message.body.summary(), |jid| app.person_name(jid));
    crate::markup::plain(&app.with_mentions(&text, &message.mentions))
}

/// "Pin" with its durations, or "Unpin" for a pinned message, in the message's menu.
pub fn menu_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if matches!(m.body, Body::Deleted | Body::Notice(_)) {
        return;
    }
    if app.pins.is_pinned(&m.chat, &m.id) {
        let text = crate::ui::icon_text(ui, glyph::PIN, t!("Unpin"), None, true);
        if ui.button(text).clicked() {
            pin(app, m, None);
            ui.close();
        }
        return;
    }
    let text = crate::ui::icon_text(ui, glyph::PIN, t!("Pin"), None, true);
    ui.menu_button(text, |ui| {
        ui.set_min_width(110.0);
        for duration in PinFor::ALL {
            if ui.button(duration.label()).clicked() {
                pin(app, m, Some(duration));
                ui.close();
            }
        }
    });
}

/// Pins or unpins for everyone; the demo writes it to its own store at once.
fn pin(app: &mut App, m: &Message, pin: Option<PinFor>) {
    if app.demo {
        let change = PinChange::ours(&m.id, pin, chrono::Utc::now().timestamp_millis());
        let me = app.me.clone().unwrap_or_default();
        if let Err(error) = app.db.write(|b| b.apply_own_pin(&m.chat, &me, &change)) {
            paths::debug_log(&format!("pins: {error:#}"));
        }
        app.pins.changed(Some(&m.chat));
        return;
    }
    app.send(Command::Pin {
        chat: m.chat.clone(),
        target: m.id.clone(),
        pin,
    });
}
