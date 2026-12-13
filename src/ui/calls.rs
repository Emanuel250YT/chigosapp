//! Calls: the call history (synced from the phone and our own calls), favorites with call buttons, a new call,
//! call links, calling a number and scheduling a call.

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::pane_header(ui, t!("Calls"));
}

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::empty_pane(ui, glyph::PHONE, t!("Calls"), "");
}
