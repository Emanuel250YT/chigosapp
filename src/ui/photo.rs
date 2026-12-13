//! A profile photo full size over the window, like the phone's: the name above, "Save as…" and a
//! close mark; Esc or a click beside the photo closes it.

use egui::{Align2, Color32, Key, Pos2, Rect, Sense, Ui, vec2};

use crate::app::App;
use crate::theme::{self, glyph};
use crate::ui::chat::picture_size;
use crate::ui::{bytes_uri, icon_button};

const BAR: f32 = 60.0;

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(photo) = app.photo.as_ref() else {
        return;
    };
    let title = photo.title.clone();
    let bytes = photo.bytes.clone();
    let mut close = ctx.input(|i| i.key_pressed(Key::Escape));
    let mut save = false;
    egui::Area::new(egui::Id::unique("profile-photo"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_rgb(11, 13, 16));
            // Clicks beside the photo close it.
            if ui.allocate_rect(screen, Sense::click()).clicked() {
                close = true;
            }
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), BAR));
            ui.painter().text(
                bar.left_center() + vec2(24.0, 0.0),
                Align2::LEFT_CENTER,
                &title,
                theme::bold(16.0),
                theme::BRIGHT,
            );
            close |= bar_button(ui, bar, 0, glyph::CLOSE, t!("Close"));
            save |= bar_button(ui, bar, 1, glyph::DOWNLOAD, t!("Save as…"));

            let room = Rect::from_min_max(
                screen.min + vec2(40.0, BAR + 12.0),
                screen.max - vec2(40.0, 40.0),
            );
            let natural =
                picture_size(&bytes).map_or(vec2(640.0, 640.0), |(w, h)| vec2(w as f32, h as f32));
            // Small pictures grow to a comfortable size; big ones shrink to fit.
            let scale = (room.width() / natural.x)
                .min(room.height() / natural.y)
                .min(2.0f32.max(480.0 / natural.x));
            let rect = Rect::from_center_size(room.center(), natural * scale);
            let uri = bytes_uri("profile-photo", &bytes);
            app.loaded_uris.insert(uri.clone());
            egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
                .show_loading_spinner(false)
                .paint_at(ui, rect);
            // The photo itself does not close the view.
            ui.allocate_rect(rect, Sense::click());
        });
    if save {
        save_photo(&title, &bytes);
    }
    if close {
        app.photo = None;
    }
}

/// A button in the top bar, counted from the right. Returns whether it was clicked.
fn bar_button(ui: &mut Ui, bar: Rect, from_right: usize, icon: &str, tip: &str) -> bool {
    let center = bar.right_center() - vec2(36.0 + 46.0 * from_right as f32, 0.0);
    let rect = Rect::from_center_size(center, vec2(40.0, 40.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    icon_button(&mut child, icon, tip, 40.0).clicked()
}

fn save_photo(title: &str, bytes: &[u8]) {
    let name: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim();
    let name = if name.is_empty() {
        t!("Profile photo")
    } else {
        name
    };
    if let Some(path) = rfd::FileDialog::new()
        .set_title(t!("Save photo"))
        .set_file_name(format!("{name}.jpg"))
        .add_filter("JPEG", &["jpg"])
        .save_file()
        && let Err(error) = std::fs::write(&path, bytes)
    {
        crate::paths::debug_log(&format!("save photo: {error}"));
    }
}
