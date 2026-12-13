//! The business tools: the business profile, the catalog, orders, quick replies, labels and lists,
//! and the links the desktop app sends to Meta's own pages (ads, broadcasts, help).

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::pane_header(ui, t!("Business tools"));
}

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::empty_pane(ui, glyph::BUSINESS, t!("Business tools"), "");
}
