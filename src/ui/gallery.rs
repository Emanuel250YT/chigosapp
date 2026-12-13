//! The media of every chat: photos and videos, documents and links, searchable.

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::pane_header(ui, t!("Media"));
}

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::empty_pane(ui, glyph::GALLERY, t!("Media"), "");
}
