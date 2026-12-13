//! Settings > Chats: theme, wallpaper, what Enter does, link previews and media auto-download.

use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::session::Command;
use crate::session::settings::SettingsCommand;
use crate::settings::Wallpaper;
use crate::theme::{self, glyph};
use crate::ui::settings::{wallpaper, widgets};

/// A wallpaper tile's size.
const TILE: egui::Vec2 = vec2(92.0, 120.0);

pub fn show(app: &mut App, ui: &mut Ui) {
    widgets::page(ui, "chats", t!("Chats"), |ui| {
        widgets::heading(ui, t!("Display"));
        widgets::value(
            ui,
            t!("Theme"),
            t!("Dark. Chigosapp is made for a dark screen."),
        );
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new(t!("Wallpaper"))
                .size(15.0)
                .color(theme::BRIGHT),
        );
        ui.add_space(8.0);
        wallpapers(app, ui);
        widgets::separator(ui);

        widgets::heading(ui, t!("Chat settings"));
        let enter_sends = crate::settings::with(|s| s.enter_sends);
        if let Some(on) = widgets::toggle(
            ui,
            "enter-sends",
            t!("Enter is send"),
            Some(if enter_sends {
                t!("Enter sends your message; Shift + Enter starts a new line.")
            } else {
                t!("Enter starts a new line; Ctrl + Enter sends your message.")
            }),
            enter_sends,
            true,
        ) {
            crate::settings::change(|s| s.enter_sends = on);
        }
        let previews = crate::settings::with(|s| s.link_previews);
        if let Some(on) = widgets::toggle(
            ui,
            "link-previews",
            t!("Link previews"),
            Some(t!(
                "Send previews of the links you share. This setting is for your whole account, so it changes on your phone too."
            )),
            previews,
            true,
        ) {
            crate::settings::change(|s| s.link_previews = on);
            if !app.demo {
                app.send(Command::Settings(SettingsCommand::LinkPreviews(on)));
            }
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Media auto-download"));
        widgets::note(
            ui,
            t!(
                "Kept on this computer as they arrive, so they open at once. Voice messages, videos and documents download when you open them."
            ),
        );
        ui.add_space(4.0);
        let photos = crate::settings::with(|s| s.download_photos);
        if let Some(on) = widgets::toggle(ui, "download-photos", t!("Photos"), None, photos, true) {
            crate::settings::change(|s| s.download_photos = on);
        }
        let stickers = crate::settings::with(|s| s.download_stickers);
        if let Some(on) = widgets::toggle(
            ui,
            "download-stickers",
            t!("Stickers"),
            None,
            stickers,
            true,
        ) {
            crate::settings::change(|s| s.download_stickers = on);
        }
    });
}

/// The wallpaper tiles, wrapping, and the one for a picture of the person's own.
fn wallpapers(app: &mut App, ui: &mut Ui) {
    let (current, picture) = crate::settings::with(|s| (s.wallpaper, s.wallpaper_picture.clone()));
    let mut picked = None;
    let mut choose_picture = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(12.0, 12.0);
        for choice in Wallpaper::ALL {
            let (rect, response) = ui.allocate_exact_size(TILE, Sense::click());
            let response = response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(wallpaper::name(choice));
            let swatch = Rect::from_min_size(rect.min, vec2(TILE.x, TILE.y - 24.0));
            let shown_picture = if choice == Wallpaper::Picture {
                picture.as_deref()
            } else {
                None
            };
            wallpaper::paint_in(ui, swatch, choice, shown_picture);
            if choice == Wallpaper::Picture && picture.is_none() {
                ui.painter().text(
                    swatch.center(),
                    Align2::CENTER_CENTER,
                    glyph::ADD,
                    theme::icon(20.0),
                    theme::MUTED,
                );
            }
            let selected = choice == current;
            let ring = if selected {
                Stroke::new(2.0, theme::ACCENT)
            } else if response.hovered() {
                Stroke::new(1.0, theme::MUTED)
            } else {
                Stroke::new(1.0, theme::LINE)
            };
            ui.painter()
                .rect_stroke(swatch, 8.0, ring, egui::StrokeKind::Outside);
            crate::ui::paint_text(
                ui,
                pos2(rect.left(), rect.bottom() - 9.0),
                wallpaper::name(choice),
                egui::FontId::proportional(12.5),
                if selected {
                    theme::BRIGHT
                } else {
                    theme::MUTED
                },
                TILE.x,
            );
            if response.clicked() {
                if choice == Wallpaper::Picture {
                    choose_picture = picture.is_none() || current == Wallpaper::Picture;
                    if !choose_picture {
                        picked = Some(choice);
                    }
                } else {
                    picked = Some(choice);
                }
            }
        }
    });
    if current == Wallpaper::Picture {
        ui.add_space(8.0);
        if widgets::button(ui, t!("Choose another picture…")).clicked() {
            choose_picture = true;
        }
    }
    if let Some(choice) = picked {
        crate::settings::change(|s| s.wallpaper = choice);
    }
    if choose_picture && let Some(path) = pick_picture(app) {
        crate::settings::change(|s| {
            s.wallpaper = Wallpaper::Picture;
            s.wallpaper_picture = Some(path);
        });
    }
}

/// Asks for a picture and keeps a copy in the data folder (the demo uses it where it is).
fn pick_picture(app: &App) -> Option<std::path::PathBuf> {
    let picked = rfd::FileDialog::new()
        .set_title(t!("Wallpaper"))
        .add_filter(
            t!("Pictures"),
            &["jpg", "jpeg", "png", "webp", "bmp", "gif"],
        )
        .pick_file()?;
    if app.demo {
        return Some(picked);
    }
    let extension = picked
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    let folder = crate::paths::data_dir();
    // A new name each time: the window caches pictures by their address.
    let copy = folder.join(format!(
        "wallpaper-{}.{extension}",
        crate::paths::now_secs()
    ));
    let old: Vec<std::path::PathBuf> = std::fs::read_dir(&folder)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("wallpaper-"))
        })
        .collect();
    match std::fs::copy(&picked, &copy) {
        Ok(_) => {
            for path in old {
                let _ = std::fs::remove_file(path);
            }
            crate::paths::debug_log("settings: wallpaper picture kept");
            Some(copy)
        }
        Err(error) => {
            crate::paths::debug_log(&format!("settings: wallpaper picture not copied: {error}"));
            None
        }
    }
}
