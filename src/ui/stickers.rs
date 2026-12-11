//! The expressions panel's Stickers tab.

use egui::{Align2, Ui};

use crate::app::App;
use crate::theme;

pub fn tab(_app: &mut App, ui: &mut Ui, _chat_id: &str) {
    let rect = ui.available_rect_before_wrap();
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "No stickers yet",
        egui::FontId::proportional(14.0),
        theme::MUTED,
    );
    ui.allocate_rect(rect, egui::Sense::hover());
}
