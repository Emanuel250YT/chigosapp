//! Communities: each community with its announcements group and its groups, and creating one.

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::pane_header(ui, t!("Communities"));
}

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::empty_pane(ui, glyph::PEOPLE, t!("Communities"), "");
}
