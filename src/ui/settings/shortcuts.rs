//! Settings > Keyboard shortcuts: the list of `crate::shortcuts`.

use egui::{Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::theme;
use crate::ui::settings::widgets;

pub fn show(app: &mut App, ui: &mut Ui) {
    let _ = app;
    widgets::page(ui, "shortcuts", t!("Keyboard shortcuts"), |ui| {
        widgets::note(
            ui,
            t!(
                "Ctrl + Shift + M and Ctrl + Backspace act on the chat while nothing is typed in the message box."
            ),
        );
        ui.add_space(10.0);
        for (index, shortcut) in crate::shortcuts::LIST.iter().enumerate() {
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
            if index > 0 {
                ui.painter().hline(
                    rect.left()..=rect.right(),
                    rect.top(),
                    Stroke::new(1.0, theme::LINE),
                );
            }
            // The keys first, right-aligned, so the text knows how much room it has.
            let mut right = rect.right();
            for (n, key) in shortcut.keys.iter().rev().enumerate() {
                if n > 0 {
                    right -= 6.0;
                }
                let label = match *key {
                    "Ctrl" => t!("Ctrl"),
                    "Shift" => t!("Shift"),
                    "Enter" => t!("Enter"),
                    "Backspace" => t!("Backspace"),
                    "Tab" => t!("Tab"),
                    "Esc" => t!("Esc"),
                    other => other,
                };
                right -= widgets::key_chip(ui, right, rect.center().y, label);
            }
            crate::ui::paint_text(
                ui,
                pos2(rect.left(), rect.center().y),
                (shortcut.what)(),
                egui::FontId::proportional(14.5),
                theme::TEXT,
                right - rect.left() - 16.0,
            );
        }
    });
}
