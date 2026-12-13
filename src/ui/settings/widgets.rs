//! The settings pages' parts: the page with its header, section labels, rows with a switch, a
//! dropdown or a link, notes and faint separators. Nothing is framed in a box.

use egui::{Align, Align2, Layout, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::theme::{self, glyph};

/// Room on each side of a page's content.
pub const SIDE: f32 = 36.0;
/// The widest a page's content grows.
const MAX_WIDTH: f32 = 680.0;
/// The widest dropdown.
const COMBO_WIDTH: f32 = 340.0;

/// A page on the right side: its header, then `add` in a scrolling column.
pub fn page(ui: &mut Ui, id: &str, title: &str, add: impl FnOnce(&mut Ui)) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::CHAT);
    let (header, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(header, 0.0, theme::BAR);
    crate::ui::paint_text(
        ui,
        pos2(header.left() + SIDE, header.center().y),
        title,
        theme::bold(18.0),
        theme::BRIGHT,
        header.width() - 2.0 * SIDE,
    );
    let to_end = DEMO_SCROLL.with(|pages| pages.borrow().contains(&id.to_owned()));
    egui::ScrollArea::vertical()
        .id_salt(("settings-page", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let width = (ui.available_width() - 2.0 * SIDE).clamp(200.0, MAX_WIDTH);
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                ui.add_space(SIDE);
                ui.vertical(|ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    add(ui);
                });
            });
            ui.add_space(40.0);
            if to_end {
                ui.scroll_to_cursor(Some(Align::Max));
            }
        });
}

thread_local! {
    /// Pages the demo shows scrolled to their end (`demo_scroll`).
    static DEMO_SCROLL: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Shows page `id` scrolled to its end, for demo screenshots of its lower part.
pub fn demo_scroll(id: &str) {
    DEMO_SCROLL.with(|pages| pages.borrow_mut().push(id.to_owned()));
}

/// A section's label, in the accent colour, with room above it.
pub fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(text).size(13.5).color(theme::ACCENT));
    ui.add_space(8.0);
}

/// A faint line between groups of rows.
pub fn separator(ui: &mut Ui) {
    ui.add_space(12.0);
    let y = ui.cursor().top();
    let rect = ui.max_rect();
    ui.painter()
        .hline(rect.left()..=rect.right(), y, Stroke::new(1.0, theme::LINE));
    ui.add_space(12.0);
}

/// Muted text that wraps.
pub fn note(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::MUTED)).wrap());
}

/// A row's title and, under it, its explanation.
fn texts(ui: &mut Ui, title: &str, subtitle: Option<&str>) {
    ui.add(egui::Label::new(RichText::new(title).size(15.0).color(theme::BRIGHT)).wrap());
    if let Some(subtitle) = subtitle.filter(|s| !s.is_empty()) {
        ui.add_space(2.0);
        note(ui, subtitle);
    }
}

/// A title, an explanation and a switch on the right. Returns the new value when it was
/// switched.
pub fn toggle(
    ui: &mut Ui,
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    on: bool,
    enabled: bool,
) -> Option<bool> {
    let width = ui.available_width();
    let mut switched = None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(width - 72.0, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(width - 72.0);
                texts(ui, title, subtitle);
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if switch(ui, id, on, enabled).clicked() && enabled {
                switched = Some(!on);
            }
        });
    });
    ui.add_space(6.0);
    switched
}

/// The switch itself: a pill with a knob, mint when on.
pub fn switch(ui: &mut Ui, id: &str, on: bool, enabled: bool) -> egui::Response {
    let size = vec2(42.0, 24.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    let t = ui
        .ctx()
        .animate_bool_with_time(egui::Id::unique(("settings-switch", id)), on, 0.12);
    let track = if on {
        theme::ACCENT
    } else if response.hovered() && enabled {
        theme::SELECTED
    } else {
        theme::INPUT
    };
    let fade = if enabled { 1.0 } else { 0.45 };
    ui.painter()
        .rect_filled(rect, size.y / 2.0, track.gamma_multiply(fade));
    if !on {
        ui.painter().rect_stroke(
            rect,
            size.y / 2.0,
            Stroke::new(1.0, theme::FAINT.gamma_multiply(fade)),
            egui::StrokeKind::Inside,
        );
    }
    let x = egui::lerp(rect.left() + 12.0..=rect.right() - 12.0, t);
    let knob = if on { theme::CHAT } else { theme::MUTED };
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 8.0, knob.gamma_multiply(fade));
    response
}

/// A title, an explanation and a dropdown under them. Returns the choice picked, if one was.
/// `current` `None` shows `waiting` (still loading) and the dropdown stays closed.
pub fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    id: &str,
    title: &str,
    subtitle: Option<&str>,
    current: Option<T>,
    choices: &[(T, String)],
    waiting: &str,
) -> Option<T> {
    ui.add_space(6.0);
    texts(ui, title, subtitle);
    ui.add_space(6.0);
    let shown = current
        .and_then(|current| choices.iter().find(|(value, _)| *value == current))
        .map_or_else(|| waiting.to_owned(), |(_, label)| label.clone());
    let mut picked = current;
    ui.add_enabled_ui(current.is_some(), |ui| {
        egui::ComboBox::from_id_salt(("settings-choice", id))
            .width(ui.available_width().min(COMBO_WIDTH))
            .height(360.0)
            .selected_text(RichText::new(shown).size(15.0).color(theme::BRIGHT))
            .show_ui(ui, |ui| {
                for (value, label) in choices {
                    ui.selectable_value(&mut picked, Some(*value), label);
                }
            });
    });
    ui.add_space(6.0);
    picked.filter(|picked| Some(*picked) != current)
}

/// A title with its value under it, nothing to change.
pub fn value(ui: &mut Ui, title: &str, value: &str) {
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(title).size(15.0).color(theme::BRIGHT)).wrap());
    ui.add_space(2.0);
    note(ui, value);
    ui.add_space(6.0);
}

/// A whole-width row with an icon, a title and a subtitle that opens something (a link, a
/// page); `trailing` is drawn at its right (an "open outside" mark, a chevron).
pub fn link(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    subtitle: Option<&str>,
    trailing: &str,
) -> egui::Response {
    let width = ui.available_width();
    let height = if subtitle.is_some() { 60.0 } else { 46.0 };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(title);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect.expand2(vec2(10.0, 0.0)), 8.0, theme::HOVER);
    }
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(18.0),
        theme::MUTED,
    );
    let text_left = rect.left() + 40.0;
    let text_width = rect.right() - text_left - 40.0;
    match subtitle {
        Some(subtitle) => {
            crate::ui::paint_text(
                ui,
                pos2(text_left, rect.center().y - 10.0),
                title,
                egui::FontId::proportional(15.0),
                theme::BRIGHT,
                text_width,
            );
            crate::ui::paint_text(
                ui,
                pos2(text_left, rect.center().y + 11.0),
                subtitle,
                egui::FontId::proportional(13.0),
                theme::MUTED,
                text_width,
            );
        }
        None => {
            crate::ui::paint_text(
                ui,
                pos2(text_left, rect.center().y),
                title,
                egui::FontId::proportional(15.0),
                theme::BRIGHT,
                text_width,
            );
        }
    }
    ui.painter().text(
        pos2(rect.right() - 12.0, rect.center().y),
        Align2::CENTER_CENTER,
        trailing,
        theme::icon(13.0),
        theme::FAINT,
    );
    response
}

/// A rounded button like the profile page's.
pub fn button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(14.0))
            .corner_radius(16.0)
            .min_size(vec2(0.0, 32.0)),
    )
}

/// A mint rounded button, for the page's main action.
pub fn primary_button(ui: &mut Ui, text: &str, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(text).size(14.0).color(theme::CHAT))
            .fill(theme::ACCENT)
            .corner_radius(16.0)
            .min_size(vec2(0.0, 32.0)),
    )
}

/// A keyboard key, drawn as a small rounded chip; returns its width.
pub fn key_chip(ui: &Ui, right: f32, y: f32, text: &str) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        egui::FontId::proportional(12.5),
        theme::TEXT,
    );
    let size = vec2(galley.size().x + 14.0, 24.0);
    let rect = Rect::from_min_size(pos2(right - size.x, y - size.y / 2.0), size);
    ui.painter().rect_filled(rect, 6.0, theme::INPUT);
    ui.painter().rect_stroke(
        rect,
        6.0,
        Stroke::new(1.0, theme::LINE),
        egui::StrokeKind::Inside,
    );
    let galley_size = galley.size();
    ui.painter()
        .galley(rect.center() - galley_size / 2.0, galley, theme::TEXT);
    size.x
}

/// The mark rows end with when they open the browser.
pub const OUTSIDE: &str = glyph::OPEN_OUTSIDE;
