//! Settings: general, account, privacy, chats, video and voice, notifications, keyboard shortcuts,
//! help, and logging out.

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::pane_header(ui, t!("Settings"));
}

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let _ = app;
    crate::ui::empty_pane(ui, glyph::SETTINGS, t!("Settings"), "");
}
