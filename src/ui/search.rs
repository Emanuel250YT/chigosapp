//! The "Search messages" panel beside the open chat: a field, then the chat's messages that
//! hold what is typed, newest first, each with its date, its sender and the line around the
//! match. A click shows the message in the chat. The search itself is `crate::search`.

use std::ops::Range;

use egui::text::{ByteIndex, LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, FontId, Key, Modifiers, Rect, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use crate::app::App;
use crate::model::{Chat, ChatKind};
use crate::search::{MessageSearch, result_snippet};
use crate::theme::{self, glyph};
use crate::ui::{icon_button, list_time, paint_text, search_field};

const SIDE: f32 = 16.0;

pub fn panel(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    let Some(mut search) = app.message_search.take() else {
        return;
    };
    let full = ui.max_rect();
    ui.painter()
        .vline(full.left(), full.y_range(), Stroke::new(1.0, theme::LINE));
    let mut close = top_bar(ui);
    // Esc closes the panel, unless something over the chat takes it.
    if app.viewer.is_none()
        && app.photo.is_none()
        && !app.confirm_logout
        && app.confirm_chat.is_none()
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        close = true;
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(SIDE - 8.0);
        let width = ui.available_width() - (SIDE - 8.0);
        let id = egui::Id::unique(("message-search", &search.chat));
        let response = search_field(ui, &mut search.typed, id, t!("Search"), width);
        if std::mem::take(&mut search.focus) {
            response.request_focus();
        }
        if response.changed() {
            search.edited();
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            search.search_now();
        }
    });
    ui.add_space(8.0);
    ui.painter().hline(
        full.x_range(),
        ui.cursor().top() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let mut jump = None;
    egui::ScrollArea::vertical()
        .id_salt(("message-search-results", &search.chat))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if search.query.is_empty() {
                note(ui, &invitation(chat, title));
                return;
            }
            if search.results.is_empty() {
                if search.busy {
                    spinner(ui);
                } else {
                    note(ui, t!("No messages found"));
                }
                return;
            }
            for index in 0..search.results.len() {
                if result(app, ui, &search, index) {
                    jump = Some(search.results[index].id.clone());
                }
            }
            if search.more {
                let width = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
                if ui.is_rect_visible(rect) {
                    egui::Spinner::new()
                        .color(theme::MUTED)
                        .paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
                    search.load_more();
                }
            }
            ui.add_space(12.0);
        });
    if let Some(id) = &jump {
        search.selected = Some(id.clone());
    }
    if !close {
        app.message_search = Some(search);
    }
    if let Some(id) = jump {
        app.jump_to(&id);
    }
}

/// The panel's bar: a close button and its name. Returns whether it was closed.
fn top_bar(ui: &mut Ui) -> bool {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(UiBuilder::new().max_rect(button));
    let closed = icon_button(&mut button_ui, glyph::CLOSE, t!("Close (Esc)"), 34.0).clicked();
    paint_text(
        ui,
        pos2(bar.left() + 62.0, bar.center().y),
        t!("Search messages"),
        theme::bold(16.0),
        theme::BRIGHT,
        width - 80.0,
    );
    closed
}

fn invitation(chat: &Chat, title: &str) -> String {
    match chat.kind {
        ChatKind::Group | ChatKind::Channel => {
            t!("Search for messages in {title}", title = title)
        }
        _ => t!("Search for messages with {title}", title = title),
    }
}

fn note(ui: &mut Ui, text: &str) {
    ui.add_space(36.0);
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width() - 2.0 * SIDE);
        ui.add(egui::Label::new(egui::RichText::new(text).size(13.5).color(theme::MUTED)).wrap());
    });
}

fn spinner(ui: &mut Ui) {
    ui.add_space(36.0);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    egui::Spinner::new()
        .color(theme::MUTED)
        .paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
}

/// One result: who sent it and when, then the line around the match, the match in the accent
/// color. Returns whether it was clicked.
fn result(app: &App, ui: &mut Ui, search: &MessageSearch, index: usize) -> bool {
    let message = &search.results[index];
    let width = ui.available_width();
    let inner = width - 2.0 * SIDE;
    let snippet = result_snippet(&message.body, message.link.as_deref(), &search.query);
    let who = if message.from_me {
        t!("You").to_owned()
    } else {
        app.person_name(&message.sender)
    };
    let mut job = LayoutJob::default();
    job.append(
        &snippet.text,
        0.0,
        TextFormat::simple(FontId::proportional(14.0), theme::TEXT),
    );
    mark_job(&mut job, &snippet.marks, |format| {
        format.color = theme::ACCENT
    });
    job.wrap = TextWrapping {
        max_width: inner,
        max_rows: 2,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    let galley = ui.painter().layout_job(job);
    let height = 12.0 + 18.0 + galley.size().y + 12.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return false;
    }
    let response = ui.interact(
        rect,
        egui::Id::unique(("search-result", &message.chat, &message.id)),
        Sense::click(),
    );
    let selected = search.selected.as_deref() == Some(message.id.as_str());
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    // Who sent it at the left, when at the right.
    let date = ui.painter().text(
        pos2(rect.right() - SIDE, rect.top() + 12.0),
        Align2::RIGHT_TOP,
        list_time(message.ts),
        FontId::proportional(12.0),
        theme::MUTED,
    );
    paint_text(
        ui,
        pos2(rect.left() + SIDE, rect.top() + 19.0),
        &who,
        FontId::proportional(12.5),
        if message.from_me {
            theme::MUTED
        } else {
            theme::name_color(&message.sender)
        },
        date.left() - 12.0 - (rect.left() + SIDE),
    );
    ui.painter().galley(
        pos2(rect.left() + SIDE, rect.top() + 30.0),
        galley,
        theme::TEXT,
    );
    ui.painter().hline(
        rect.left() + SIDE..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
    response.clicked()
}

/// Splits a layout's sections where `marks` (byte ranges of its text) start and end, and
/// restyles the marked parts with `paint`.
pub fn mark_job(job: &mut LayoutJob, marks: &[Range<usize>], paint: impl Fn(&mut TextFormat)) {
    if marks.is_empty() {
        return;
    }
    let mut sections = Vec::with_capacity(job.sections.len() + 2 * marks.len());
    for section in job.sections.drain(..) {
        let range = section.byte_range.start.0..section.byte_range.end.0;
        let mut cuts: Vec<usize> = marks
            .iter()
            .flat_map(|m| [m.start, m.end])
            .filter(|&cut| cut > range.start && cut < range.end)
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        cuts.push(range.end);
        let mut start = range.start;
        for (n, cut) in cuts.into_iter().enumerate() {
            let mut piece = section.clone();
            piece.byte_range = ByteIndex(start)..ByteIndex(cut);
            if n > 0 {
                piece.leading_space = 0.0;
            }
            if marks
                .iter()
                .any(|m| m.start <= start && cut <= m.end && start < cut)
            {
                paint(&mut piece.format);
            }
            sections.push(piece);
            start = cut;
        }
    }
    job.sections = sections;
}

#[cfg(test)]
mod tests {
    use egui::text::{LayoutJob, TextFormat};
    use egui::{Color32, FontId};

    use crate::ui::search::mark_job;

    #[test]
    fn marks_split_sections_and_keep_the_rest() {
        let mut job = LayoutJob::default();
        let plain = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        // Sections of the same look come merged.
        job.append("Te mando ", 0.0, plain.clone());
        job.append("la Canción", 0.0, plain);
        let at = job.text.find("Canción").unwrap();
        let mark = at..at + "Canción".len();
        mark_job(&mut job, std::slice::from_ref(&mark), |f| {
            f.color = Color32::RED;
        });
        let pieces: Vec<(&str, bool)> = job
            .sections
            .iter()
            .map(|s| {
                (
                    &job.text[s.byte_range.start.0..s.byte_range.end.0],
                    s.format.color == Color32::RED,
                )
            })
            .collect();
        assert_eq!(pieces, [("Te mando la ", false), ("Canción", true)]);
        // A mark across two sections marks both parts.
        let mut job = LayoutJob::default();
        let plain = TextFormat::simple(FontId::proportional(14.0), Color32::WHITE);
        job.append("ab", 0.0, plain.clone());
        job.append("cd", 0.0, plain);
        let marks = vec![1..3, 3..3];
        mark_job(&mut job, &marks, |f| f.color = Color32::RED);
        let marked: String = job
            .sections
            .iter()
            .filter(|s| s.format.color == Color32::RED)
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(marked, "bc");
    }
}
