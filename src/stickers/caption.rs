//! Meme captions: white text with a dark outline, at the top or the bottom of a sticker, in
//! Impact (or another bold system font when it is missing).

use std::sync::OnceLock;

use ab_glyph::{Font as _, FontVec, GlyphId, PxScale, ScaleFont as _, point};
use image::{Rgba, RgbaImage};

/// Where the caption goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    Top,
    #[default]
    Bottom,
}

/// Fonts tried for each character, in order: the meme font, then fallbacks for letters and
/// emoji it lacks.
#[cfg(windows)]
const FONT_FILES: &[&str] = &["impact.ttf", "arialbd.ttf", "segoeuib.ttf", "seguiemj.ttf"];
const MAX_LINES: usize = 3;
const LARGEST: f32 = 76.0;
const SMALLEST: f32 = 26.0;

fn fonts() -> &'static [FontVec] {
    static FONTS: OnceLock<Vec<FontVec>> = OnceLock::new();
    FONTS.get_or_init(|| {
        #[cfg(windows)]
        {
            let windows = std::env::var_os("WINDIR").map_or_else(
                || std::path::PathBuf::from(r"C:\Windows"),
                std::path::PathBuf::from,
            );
            FONT_FILES
                .iter()
                .filter_map(|name| std::fs::read(windows.join("Fonts").join(name)).ok())
                .filter_map(|bytes| FontVec::try_from_vec(bytes).ok())
                .collect()
        }
        #[cfg(not(windows))]
        {
            crate::system_fonts::caption()
                .iter()
                .filter_map(crate::system_fonts::caption_font)
                .collect()
        }
    })
}

/// One character placed: which font, which glyph, and where its pen starts on the line.
struct Placed {
    font: usize,
    glyph: GlyphId,
    x: f32,
}

/// The first font that has `c`.
fn glyph_for(fonts: &[FontVec], c: char) -> Option<(usize, GlyphId)> {
    fonts.iter().enumerate().find_map(|(index, font)| {
        let id = font.glyph_id(c);
        (id.0 != 0).then_some((index, id))
    })
}

/// A line's glyphs at `size` pixels, and its width.
fn shape(fonts: &[FontVec], text: &str, size: f32) -> (Vec<Placed>, f32) {
    let scale = PxScale::from(size);
    let mut placed = Vec::new();
    let mut x = 0.0f32;
    let mut previous: Option<(usize, GlyphId)> = None;
    for c in text.chars() {
        let Some((font, glyph)) = glyph_for(fonts, c) else {
            continue;
        };
        let scaled = fonts[font].as_scaled(scale);
        if let Some((previous_font, previous_glyph)) = previous
            && previous_font == font
        {
            x += scaled.kern(previous_glyph, glyph);
        }
        placed.push(Placed { font, glyph, x });
        x += scaled.h_advance(glyph);
        previous = Some((font, glyph));
    }
    (placed, x)
}

/// Breaks `text` into lines no wider than `width` at `size`; `None` when it needs more than
/// [`MAX_LINES`] or a single word is wider.
fn wrap(fonts: &[FontVec], text: &str, size: f32, width: f32) -> Option<Vec<String>> {
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if line.is_empty() {
                word.to_owned()
            } else {
                format!("{line} {word}")
            };
            if shape(fonts, &candidate, size).1 <= width {
                line = candidate;
            } else if line.is_empty() {
                return None;
            } else {
                lines.push(std::mem::replace(&mut line, word.to_owned()));
                if shape(fonts, &line, size).1 > width {
                    return None;
                }
            }
        }
        if !line.is_empty() {
            lines.push(line);
        }
    }
    (lines.len() <= MAX_LINES).then_some(lines)
}

/// The biggest size at which the caption fits, and its lines. A caption that never fits is cut
/// to what fits at the smallest size.
fn layout(fonts: &[FontVec], text: &str, width: f32) -> (f32, Vec<String>) {
    let mut size = LARGEST;
    while size > SMALLEST {
        if let Some(lines) = wrap(fonts, text, size, width) {
            return (size, lines);
        }
        size -= 4.0;
    }
    // Too long: fill the lines character by character.
    let mut lines = Vec::new();
    let mut line = String::new();
    for c in text.chars().filter(|c| *c != '\n') {
        line.push(c);
        if shape(fonts, &line, SMALLEST).1 > width {
            line.pop();
            lines.push(std::mem::take(&mut line));
            if lines.len() == MAX_LINES {
                break;
            }
            if !c.is_whitespace() {
                line.push(c);
            }
        }
    }
    if lines.len() < MAX_LINES && !line.trim().is_empty() {
        lines.push(line);
    }
    (SMALLEST, lines)
}

/// Draws `text` on the canvas: white letters, a dark outline around them.
pub fn draw(canvas: &mut RgbaImage, text: &str, place: Place) {
    let text = text.trim();
    let fonts = fonts();
    if text.is_empty() || fonts.is_empty() {
        return;
    }
    let (width, height) = canvas.dimensions();
    let margin = width as f32 * 0.05;
    let (size, lines) = layout(fonts, text, width as f32 - 2.0 * margin);
    if lines.is_empty() {
        return;
    }
    let scale = PxScale::from(size);
    let main = fonts[0].as_scaled(scale);
    let ascent = main.ascent();
    let line_height = (main.ascent() - main.descent()) * 1.02;
    let block = line_height * lines.len() as f32;
    let top = match place {
        Place::Top => margin * 0.6,
        Place::Bottom => height as f32 - margin * 0.6 - block,
    };

    // Coverage of the letters, then the outline grown around it.
    let mut fill = vec![0f32; (width * height) as usize];
    for (row, line) in lines.iter().enumerate() {
        let (placed, line_width) = shape(fonts, line, size);
        let left = (width as f32 - line_width) / 2.0;
        let baseline = top + ascent + line_height * row as f32;
        for glyph in placed {
            let positioned = glyph
                .glyph
                .with_scale_and_position(scale, point(left + glyph.x, baseline));
            let Some(outlined) = fonts[glyph.font].outline_glyph(positioned) else {
                continue;
            };
            let bounds = outlined.px_bounds();
            outlined.draw(|x, y, coverage| {
                let px = bounds.min.x as i64 + i64::from(x);
                let py = bounds.min.y as i64 + i64::from(y);
                if px >= 0 && py >= 0 && px < i64::from(width) && py < i64::from(height) {
                    let at = (py as u32 * width + px as u32) as usize;
                    fill[at] = fill[at].max(coverage.clamp(0.0, 1.0));
                }
            });
        }
    }
    let radius = (size / 11.0).max(2.5);
    let outline = grow(&fill, width, height, radius);
    blend(canvas, &outline, [16, 16, 16]);
    blend(canvas, &fill, [255, 255, 255]);
}

/// `mask` grown by `radius` pixels in every direction, with soft edges.
fn grow(mask: &[f32], width: u32, height: u32, radius: f32) -> Vec<f32> {
    let reach = radius.ceil() as i64 + 1;
    let mut offsets = Vec::new();
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let distance = ((dx * dx + dy * dy) as f32).sqrt();
            let weight = (radius + 0.5 - distance).clamp(0.0, 1.0);
            if weight > 0.0 {
                offsets.push((dx, dy, weight));
            }
        }
    }
    let (w, h) = (i64::from(width), i64::from(height));
    let mut out = vec![0f32; mask.len()];
    for y in 0..h {
        for x in 0..w {
            let coverage = mask[(y * w + x) as usize];
            if coverage <= 0.0 {
                continue;
            }
            for &(dx, dy, weight) in &offsets {
                let (nx, ny) = (x + dx, y + dy);
                if nx >= 0 && ny >= 0 && nx < w && ny < h {
                    let at = (ny * w + nx) as usize;
                    out[at] = out[at].max(coverage * weight);
                }
            }
        }
    }
    out
}

/// Paints `color` over the canvas where `alpha` says, over whatever is there (transparent
/// pixels included).
fn blend(canvas: &mut RgbaImage, alpha: &[f32], color: [u8; 3]) {
    for (pixel, &a) in canvas.pixels_mut().zip(alpha) {
        if a <= 0.0 {
            continue;
        }
        let Rgba([r, g, b, da]) = *pixel;
        let da = f32::from(da) / 255.0;
        let out_a = a + da * (1.0 - a);
        let mix = |src: u8, dst: u8| -> u8 {
            let value = (f32::from(src) * a + f32::from(dst) * da * (1.0 - a)) / out_a.max(1e-6);
            value.round().clamp(0.0, 255.0) as u8
        };
        *pixel = Rgba([
            mix(color[0], r),
            mix(color[1], g),
            mix(color[2], b),
            (out_a * 255.0).round() as u8,
        ]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_paint_white_letters_with_a_dark_outline() {
        if fonts().is_empty() {
            return;
        }
        let mut canvas = RgbaImage::new(512, 512);
        draw(&mut canvas, "hello there", Place::Bottom);
        let painted: Vec<&Rgba<u8>> = canvas.pixels().filter(|p| p[3] > 200).collect();
        assert!(painted.len() > 2000, "{} pixels", painted.len());
        assert!(painted.iter().any(|p| p[0] > 240 && p[1] > 240));
        assert!(painted.iter().any(|p| p[0] < 40));
        // At the bottom: the top half is untouched.
        assert!(canvas.rows().take(256).flatten().all(|p| p[3] == 0));
    }

    #[test]
    fn long_captions_shrink_and_wrap() {
        let fonts = fonts();
        if fonts.is_empty() {
            return;
        }
        let (size, lines) = layout(fonts, "short", 460.0);
        assert_eq!(size, LARGEST);
        assert_eq!(lines, vec!["short".to_owned()]);
        let long = "when the build finally passes after the twentieth try on a friday night";
        let (size, lines) = layout(fonts, long, 460.0);
        assert!(size < LARGEST);
        assert!(lines.len() > 1 && lines.len() <= MAX_LINES);
        for line in &lines {
            assert!(shape(fonts, line, size).1 <= 460.0);
        }
    }
}
