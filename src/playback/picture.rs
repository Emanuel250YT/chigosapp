//! Sizes and pixels: how big to decode, how to fill a box without stretching, and decoded video
//! rows (blue, green, red, unused) into an egui image. Pure logic, unit-tested.

use egui::{Color32, ColorImage, Rect, Vec2, pos2};

/// `size` scaled down (never up) to fit in `bound`, keeping its shape. Sides stay even, which
/// video scalers prefer, and at least 2.
pub fn fit_within(size: [u32; 2], bound: [u32; 2]) -> [u32; 2] {
    if size.contains(&0) {
        return size;
    }
    let scale =
        (f64::from(bound[0]) / f64::from(size[0])).min(f64::from(bound[1]) / f64::from(size[1]));
    if scale >= 1.0 {
        return size;
    }
    let side = |value: u32| (((f64::from(value) * scale) / 2.0).round() as u32 * 2).max(2);
    [side(size[0]), side(size[1])]
}

/// The part of a picture of `size` that fills a box of `target` without stretching it (the
/// middle, cut on the longer side), as texture coordinates.
pub fn cover_uv(size: Vec2, target: Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let picture = size.x / size.y;
    let frame = target.x / target.y;
    if picture > frame {
        // Wider than the box: cut the sides.
        let keep = frame / picture;
        let margin = (1.0 - keep) / 2.0;
        Rect::from_min_max(pos2(margin, 0.0), pos2(1.0 - margin, 1.0))
    } else {
        let keep = picture / frame;
        let margin = (1.0 - keep) / 2.0;
        Rect::from_min_max(pos2(0.0, margin), pos2(1.0, 1.0 - margin))
    }
}

/// The largest size with the picture's shape that fits in `area` (letterboxed).
pub fn contain(size: Vec2, area: Vec2, max_scale: f32) -> Vec2 {
    if size.x <= 0.0 || size.y <= 0.0 {
        return area;
    }
    let scale = (area.x / size.x).min(area.y / size.y).min(max_scale);
    size * scale
}

/// How far a picture's shape may be from its box's and still fill it: a thumbnail's few pixels
/// round the photo's shape, and a thin cut edge looks better than a thin bar.
const SAME_SHAPE: f32 = 0.04;

/// Where a picture of `size` goes in `frame`, never stretched: over all of it when they have
/// (nearly) the same shape, else whole in its middle. Also returns the part of the picture to
/// draw, as texture coordinates.
pub fn place(size: Vec2, frame: Rect) -> (Rect, Rect) {
    let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let target = frame.size();
    if size.x <= 0.0 || size.y <= 0.0 || target.x <= 0.0 || target.y <= 0.0 {
        return (frame, whole);
    }
    let ratio = (size.x / size.y) / (target.x / target.y);
    if (ratio.max(1.0 / ratio) - 1.0) <= SAME_SHAPE {
        return (frame, cover_uv(size, target));
    }
    let shown = contain(size, target, f32::INFINITY);
    (Rect::from_center_size(frame.center(), shown), whole)
}

/// Paints `image` in `frame` without stretching it (see [`place`]); `false` when it is not
/// decoded yet or cannot be.
pub fn paint_whole(
    ui: &egui::Ui,
    image: &egui::Image<'_>,
    frame: Rect,
    radius: egui::CornerRadius,
) -> bool {
    let Ok(egui::load::TexturePoll::Ready { texture }) =
        image.load_for_size(ui.ctx(), frame.size())
    else {
        return false;
    };
    let (rect, uv) = place(texture.size, frame);
    egui::Image::from_texture(texture)
        .uv(uv)
        .corner_radius(radius)
        .paint_at(ui, rect);
    true
}

/// Where the decoded picture is inside its buffer and how to turn it for display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// Media Foundation's pictures only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Layout {
    /// The visible part of the buffer: x, y, width, height in pixels.
    pub crop: [usize; 4],
    /// Clockwise quarter turns to apply for display: 0, 90, 180 or 270.
    pub rotation: u32,
    /// Every `step`th pixel is kept, for pictures too big for a texture.
    pub step: usize,
}

// Media Foundation's pictures only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
impl Layout {
    /// The size of the picture as shown.
    pub fn shown(&self) -> [usize; 2] {
        let w = (self.crop[2] / self.step.max(1)).max(1);
        let h = (self.crop[3] / self.step.max(1)).max(1);
        if self.rotation % 180 == 90 {
            [h, w]
        } else {
            [w, h]
        }
    }
}

/// The smallest whole step that makes a `width`×`height` picture fit in `max_side`.
// Media Foundation's pictures only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn step_for(width: usize, height: usize, max_side: usize) -> usize {
    width.max(height).div_ceil(max_side.max(1)).max(1)
}

/// Converts 32-bit BGRX rows (Media Foundation's RGB32) into an opaque egui image, cropped,
/// thinned out by `layout.step` and turned. `row(y)` gives buffer row `y` (at least
/// `(crop x + width) * 4` bytes).
// Media Foundation's pictures only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn bgrx_image<'a>(layout: &Layout, row: impl Fn(usize) -> &'a [u8]) -> ColorImage {
    let [cx, cy, _, _] = layout.crop;
    let step = layout.step.max(1);
    let w = (layout.crop[2] / step).max(1);
    let h = (layout.crop[3] / step).max(1);
    let [out_w, out_h] = layout.shown();
    let mut pixels = vec![Color32::BLACK; out_w * out_h];
    for y in 0..h {
        let source = row(cy + y * step);
        if layout.rotation == 0 && step == 1 {
            let line = &mut pixels[y * out_w..(y + 1) * out_w];
            for (pixel, bgrx) in line
                .iter_mut()
                .zip(source[cx * 4..(cx + w) * 4].chunks_exact(4))
            {
                *pixel = Color32::from_rgb(bgrx[2], bgrx[1], bgrx[0]);
            }
            continue;
        }
        for x in 0..w {
            let at = (cx + x * step) * 4;
            let color = Color32::from_rgb(source[at + 2], source[at + 1], source[at]);
            let (ox, oy) = match layout.rotation {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            pixels[oy * out_w + ox] = color;
        }
    }
    ColorImage::new([out_w, out_h], pixels)
}

/// Pictures from other people (photos, stickers, what the sticker maker opens) decode at most
/// this wide and tall…
pub const MAX_SIDE: u32 = 16_384;
/// …and with at most this much memory: a header can claim any size, and these decode by
/// themselves as they arrive.
pub const MAX_ALLOC: u64 = 256 << 20;

/// The limits pictures from other people decode under (see [`MAX_SIDE`], [`MAX_ALLOC`]).
pub fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

/// A picture from someone else, turned the way its EXIF says and decoded under [`limits`]: one
/// over them fails with [`TooBig`] instead of taking the memory it claims.
pub fn decode(bytes: &[u8]) -> anyhow::Result<image::DynamicImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| anyhow::anyhow!("read picture: {e}"))?;
    reader.limits(limits());
    upright(reader, limits()).map_err(|error| match error {
        image::ImageError::Limits(_) => anyhow::Error::new(TooBig),
        other => anyhow::Error::new(other).context("decode picture"),
    })
}

/// A picture from this computer, turned the way its EXIF says.
pub fn decode_own(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    upright(
        image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?,
        image::Limits::default(),
    )
}

fn upright(
    reader: image::ImageReader<std::io::Cursor<&[u8]>>,
    mut limits: image::Limits,
) -> image::ImageResult<image::DynamicImage> {
    use image::ImageDecoder;
    let mut decoder = reader.into_decoder()?;
    // `ImageReader::decode` checks these itself; a decoder taken out of it does not.
    let (width, height) = decoder.dimensions();
    limits.check_dimensions(width, height)?;
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    // Unreadable EXIF is no reason to refuse the picture.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    Ok(picture)
}

/// A picture's width and height as it is shown (turned the way its EXIF says), read from its
/// header.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    use image::ImageDecoder;
    use image::metadata::Orientation;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (width, height) = decoder.dimensions();
    let sideways = matches!(
        decoder.orientation(),
        Ok(Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH)
    );
    Some(if sideways {
        (height, width)
    } else {
        (width, height)
    })
}

/// A picture larger than [`limits`] allow: it is not decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooBig;

impl std::fmt::Display for TooBig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the picture is too big to show")
    }
}

impl std::error::Error for TooBig {}

#[cfg(test)]
mod tests {
    use egui::{Color32, Rect, Vec2, pos2, vec2};

    use crate::playback::picture::*;

    /// A tiny PNG claiming `width`×`height` RGBA pixels: its header, an empty compressed
    /// stream (decoders read up to the first data chunk before they look at the size) and its
    /// end.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = out.len();
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let sum = crc(&out[start..]);
            out.extend_from_slice(&sum.to_be_bytes());
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        // 8 bits per channel, RGBA, deflate, standard filters, no interlacing.
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &header);
        chunk(
            &mut png,
            b"IDAT",
            &[0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        );
        chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn huge_pictures_are_refused_before_they_take_memory() {
        let error = decode(&png_header(100_000, 100_000)).expect_err("refused");
        assert!(error.is::<TooBig>(), "{error:#}");
        // Within the sides but over the memory: 16384² RGBA would take 1 GiB.
        let error = decode(&png_header(MAX_SIDE, MAX_SIDE)).expect_err("refused");
        assert!(error.is::<TooBig>(), "{error:#}");
        // An ordinary picture still decodes.
        let mut small = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut small, image::ImageFormat::Png)
            .unwrap();
        let picture = decode(small.get_ref()).unwrap();
        assert_eq!((picture.width(), picture.height()), (3, 2));
        // Not a picture at all is an ordinary failure, not "too big".
        let error = decode(b"not a picture").expect_err("not a picture");
        assert!(!error.is::<TooBig>());
    }

    #[test]
    fn pictures_shrink_to_fit_but_never_grow() {
        assert_eq!(fit_within([1920, 1080], [640, 640]), [640, 360]);
        assert_eq!(fit_within([320, 240], [640, 640]), [320, 240]);
        assert_eq!(fit_within([1080, 1920], [2048, 1024]), [576, 1024]);
        assert_eq!(fit_within([333, 101], [100, 100]), [100, 30], "even sides");
        assert_eq!(fit_within([4000, 2], [100, 100]), [100, 2], "never below 2");
    }

    #[test]
    fn covering_a_box_cuts_the_longer_side() {
        let uv = cover_uv(vec2(200.0, 100.0), vec2(100.0, 100.0));
        assert!((uv.min.x - 0.25).abs() < 1e-6 && (uv.max.x - 0.75).abs() < 1e-6);
        assert_eq!((uv.min.y, uv.max.y), (0.0, 1.0));
        let uv = cover_uv(vec2(100.0, 400.0), vec2(100.0, 200.0));
        assert!((uv.min.y - 0.25).abs() < 1e-6 && (uv.max.y - 0.75).abs() < 1e-6);
        let same = cover_uv(vec2(320.0, 240.0), vec2(160.0, 120.0));
        assert_eq!(
            (same.min.x, same.max.x, same.min.y, same.max.y),
            (0.0, 1.0, 0.0, 1.0)
        );
    }

    #[test]
    fn placed_pictures_are_never_stretched() {
        let frame = Rect::from_min_size(pos2(10.0, 20.0), vec2(300.0, 225.0));
        for size in [
            vec2(1600.0, 1200.0),
            vec2(96.0, 71.0),
            vec2(1080.0, 1920.0),
            vec2(2000.0, 100.0),
            vec2(512.0, 512.0),
        ] {
            let (rect, uv) = place(size, frame);
            assert!(frame.expand(0.01).contains_rect(rect), "{size:?}");
            let drawn = rect.width() / rect.height();
            let part = (size.x * uv.width()) / (size.y * uv.height());
            assert!((drawn / part - 1.0).abs() < 0.001, "{size:?}");
        }
        // The same shape but for a thumbnail's rounding fills the box; another shows whole.
        assert_eq!(place(vec2(96.0, 71.0), frame).0, frame);
        let (tall, uv) = place(vec2(1080.0, 1920.0), frame);
        assert_eq!(tall.height(), 225.0);
        assert_eq!(uv.size(), vec2(1.0, 1.0));
    }

    /// A 40 x 20 JPEG whose EXIF says to turn it a quarter clockwise, as phones save portraits.
    fn sideways_jpeg() -> Vec<u8> {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(40, 20)
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let mut exif = b"\xFF\xE1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0".to_vec();
        exif.extend(b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
        let mut bytes = jpeg.into_inner();
        bytes.splice(2..2, exif);
        bytes
    }

    #[test]
    fn photos_taken_sideways_are_turned() {
        let bytes = sideways_jpeg();
        assert_eq!(dimensions(&bytes), Some((20, 40)));
        let picture = decode(&bytes).unwrap();
        assert_eq!((picture.width(), picture.height()), (20, 40));
        let own = decode_own(&bytes).unwrap();
        assert_eq!((own.width(), own.height()), (20, 40));
        assert_eq!(dimensions(b"not a picture"), None);
    }

    #[test]
    fn contained_pictures_keep_their_shape() {
        assert_eq!(
            contain(vec2(640.0, 360.0), vec2(1200.0, 700.0), 3.0),
            vec2(1200.0, 675.0)
        );
        assert_eq!(
            contain(vec2(100.0, 100.0), vec2(1200.0, 700.0), 2.0),
            vec2(200.0, 200.0)
        );
        assert_eq!(contain(Vec2::ZERO, vec2(10.0, 20.0), 1.0), vec2(10.0, 20.0));
    }

    /// A 3×2 BGRX buffer with one padding pixel per row, holding colors 0..6 as red levels.
    fn buffer() -> Vec<Vec<u8>> {
        (0..2)
            .map(|y| {
                let mut row = Vec::new();
                for x in 0..4u8 {
                    let red = y * 3 + x;
                    row.extend_from_slice(&[7, 9, red, 0]);
                }
                row
            })
            .collect()
    }

    fn reds(image: &egui::ColorImage) -> Vec<u8> {
        image.pixels().iter().map(Color32::r).collect()
    }

    #[test]
    fn rows_become_opaque_rgb_cropped_and_turned() {
        let rows = buffer();
        let layout = Layout {
            crop: [0, 0, 3, 2],
            rotation: 0,
            step: 1,
        };
        let image = bgrx_image(&layout, |y| &rows[y]);
        assert_eq!(image.resolution(), [3, 2]);
        assert_eq!(reds(&image), [0, 1, 2, 3, 4, 5]);
        assert_eq!(image.pixels()[0], Color32::from_rgb(0, 9, 7), "BGRX order");

        // Clockwise: the left column becomes the top row, read bottom to top.
        let turned = bgrx_image(
            &Layout {
                rotation: 90,
                ..layout
            },
            |y| &rows[y],
        );
        assert_eq!(turned.resolution(), [2, 3]);
        assert_eq!(reds(&turned), [3, 0, 4, 1, 5, 2]);
        let upside_down = bgrx_image(
            &Layout {
                rotation: 180,
                ..layout
            },
            |y| &rows[y],
        );
        assert_eq!(reds(&upside_down), [5, 4, 3, 2, 1, 0]);
        let counter = bgrx_image(
            &Layout {
                rotation: 270,
                ..layout
            },
            |y| &rows[y],
        );
        assert_eq!(reds(&counter), [2, 5, 1, 4, 0, 3]);

        let cropped = bgrx_image(
            &Layout {
                crop: [1, 1, 2, 1],
                ..layout
            },
            |y| &rows[y],
        );
        assert_eq!(reds(&cropped), [4, 5]);
        let thinned = bgrx_image(&Layout { step: 2, ..layout }, |y| &rows[y]);
        assert_eq!(thinned.resolution(), [1, 1]);
        assert_eq!(reds(&thinned), [0]);
    }

    #[test]
    fn huge_pictures_are_thinned_to_the_texture_limit() {
        assert_eq!(step_for(1920, 1080, 2048), 1);
        assert_eq!(step_for(3840, 2160, 2048), 2);
        assert_eq!(step_for(8000, 100, 2048), 4);
    }
}
