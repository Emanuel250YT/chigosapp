//! The chat wallpaper (Settings > Chats): dark colours, faint patterns or a picture of the
//! person's own, drawn behind the open chat's messages.

use egui::{Align2, Color32, Pos2, Rect, Ui, pos2, vec2};

use crate::settings::Wallpaper;
use crate::theme::{self, glyph};

/// The colour under each wallpaper.
pub fn base(wallpaper: Wallpaper) -> Color32 {
    match wallpaper {
        Wallpaper::Plain | Wallpaper::Doodles | Wallpaper::Dots | Wallpaper::Picture => theme::CHAT,
        Wallpaper::Night => Color32::from_rgb(0x0b, 0x13, 0x22),
        Wallpaper::Forest => Color32::from_rgb(0x0b, 0x19, 0x14),
        Wallpaper::Plum => Color32::from_rgb(0x19, 0x0f, 0x1b),
        Wallpaper::Graphite => Color32::from_rgb(0x18, 0x1a, 0x1d),
    }
}

/// The name the Chats page gives it.
pub fn name(wallpaper: Wallpaper) -> &'static str {
    match wallpaper {
        Wallpaper::Plain => t!("Default"),
        Wallpaper::Doodles => t!("Doodles"),
        Wallpaper::Dots => t!("Dots"),
        Wallpaper::Night => t!("Night"),
        Wallpaper::Forest => t!("Forest"),
        Wallpaper::Plum => t!("Plum"),
        Wallpaper::Graphite => t!("Graphite"),
        Wallpaper::Picture => t!("Your picture"),
    }
}

/// The doodles' glyphs, picked per cell.
const DOODLES: [&str; 10] = [
    glyph::CHATS,
    glyph::CAMERA,
    glyph::STAR,
    glyph::SMILE,
    glyph::PHONE,
    glyph::MIC,
    glyph::MAP_PIN,
    glyph::PIZZA,
    glyph::GAME,
    glyph::LEAF,
];

/// A small hash of a cell, for patterns that look scattered but stay put.
fn cell_hash(x: i32, y: i32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^ (h >> 12)
}

/// Paints `wallpaper` over `rect` (a preview tile, or behind the messages).
pub fn paint_in(ui: &Ui, rect: Rect, wallpaper: Wallpaper, picture: Option<&std::path::Path>) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 0.0, base(wallpaper));
    match wallpaper {
        Wallpaper::Doodles => {
            let step = 84.0;
            let color = Color32::from_white_alpha(10);
            let (x0, y0) = (rect.left(), rect.top());
            let columns = (rect.width() / step).ceil() as i32 + 1;
            let rows = (rect.height() / step).ceil() as i32 + 1;
            for row in 0..rows {
                for column in 0..columns {
                    let h = cell_hash(column, row);
                    let jitter = vec2((h % 31) as f32 - 15.0, ((h >> 5) % 31) as f32 - 15.0);
                    let at: Pos2 = pos2(
                        x0 + column as f32 * step + step / 2.0,
                        y0 + row as f32 * step + step / 2.0,
                    ) + jitter;
                    let size = 18.0 + ((h >> 10) % 10) as f32;
                    painter.text(
                        at,
                        Align2::CENTER_CENTER,
                        DOODLES[(h >> 14) as usize % DOODLES.len()],
                        theme::icon(size),
                        color,
                    );
                }
            }
        }
        Wallpaper::Dots => {
            let step = 22.0;
            let color = Color32::from_white_alpha(9);
            let columns = (rect.width() / step).ceil() as i32 + 1;
            let rows = (rect.height() / step).ceil() as i32 + 1;
            for row in 0..rows {
                for column in 0..columns {
                    let shift = if row % 2 == 0 { 0.0 } else { step / 2.0 };
                    painter.circle_filled(
                        pos2(
                            rect.left() + column as f32 * step + shift,
                            rect.top() + row as f32 * step,
                        ),
                        1.6,
                        color,
                    );
                }
            }
        }
        Wallpaper::Picture => {
            if let Some(path) = picture {
                picture_cover(ui, &painter, rect, path);
            }
        }
        Wallpaper::Plain
        | Wallpaper::Night
        | Wallpaper::Forest
        | Wallpaper::Plum
        | Wallpaper::Graphite => {}
    }
}

/// The picture scaled to cover `rect`, darkened so the bubbles stay readable.
fn picture_cover(ui: &Ui, painter: &egui::Painter, rect: Rect, path: &std::path::Path) {
    let uri = crate::paths::file_uri(path);
    // Decoded as big as the area it covers, not at the photo's own size (a phone's photo is
    // tens of megabytes of pixels).
    let pixels = rect.size() * ui.ctx().pixels_per_point();
    let poll = ui.ctx().try_load_texture(
        &uri,
        egui::TextureOptions::LINEAR,
        egui::SizeHint::Size {
            width: pixels.x.ceil().max(1.0) as u32,
            height: pixels.y.ceil().max(1.0) as u32,
            maintain_aspect_ratio: true,
        },
    );
    let Ok(egui::load::TexturePoll::Ready { texture }) = poll else {
        return;
    };
    let size = texture.size;
    if size.x <= 0.0 || size.y <= 0.0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    // Cover: crop the picture's longer side to the area's shape.
    let picture_ratio = size.x / size.y;
    let area_ratio = rect.width() / rect.height();
    let uv = if picture_ratio > area_ratio {
        let w = area_ratio / picture_ratio;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = picture_ratio / area_ratio;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    };
    painter.image(texture.id, rect, uv, Color32::WHITE);
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
}

/// Paints the picked wallpaper behind the open chat's messages (`crate::ui::chat`).
pub fn paint(ui: &Ui) {
    let (wallpaper, picture) =
        crate::settings::with(|s| (s.wallpaper, s.wallpaper_picture.clone()));
    if wallpaper == Wallpaper::Plain {
        return;
    }
    paint_in(ui, ui.max_rect(), wallpaper, picture.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_stay_put() {
        assert_eq!(cell_hash(3, 7), cell_hash(3, 7));
        assert_ne!(cell_hash(3, 7), cell_hash(7, 3));
    }

    #[test]
    fn every_wallpaper_has_a_name() {
        for wallpaper in Wallpaper::ALL {
            assert!(!name(wallpaper).is_empty());
        }
    }
}
