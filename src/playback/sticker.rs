//! Animated stickers (animated WebP, and Lottie vector stickers through `lottie`): every frame
//! decoded once, small (stickers are drawn at 150 points), on a background thread; while drawn,
//! one texture gets each frame in turn. Whether a sticker moves is read from its file: many
//! senders never set the message's "animated" flag.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::load::SizedTexture;
use egui::{ColorImage, TextureHandle, TextureOptions, Vec2};
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, ImageDecoder};

use crate::playback::pacing::{frame_at, frame_delay};

/// Frames are decoded at most this wide and tall (the size of sticker previews).
pub const SIDE: u32 = 192;
/// Decoded frames of one sticker stop here; the rest is dropped and it loops early.
const MAX_BYTES: usize = 16 << 20;
/// A vector sticker is drawn less often instead, to fit in this.
const MAX_VECTOR_BYTES: usize = 8 << 20;
/// What a still sticker "fails" with: its preview is drawn instead.
const STILL: &str = "a still sticker";

pub struct Frames {
    pub images: Vec<Arc<ColorImage>>,
    pub delays: Vec<Duration>,
}

/// Every frame of an animated WebP, scaled down to fit in `side`×`side` (a still WebP gives one
/// frame).
pub fn decode_webp(bytes: &[u8], side: u32) -> Result<Frames, String> {
    let error = |e: image::ImageError| e.to_string();
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 << 20);
    let mut decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(error)?;
    decoder.set_limits(limits).map_err(error)?;
    let mut images = Vec::new();
    let mut delays = Vec::new();
    if !decoder.has_animation() {
        let image = image::DynamicImage::from_decoder(decoder)
            .map_err(error)?
            .to_rgba8();
        images.push(color_image(shrink(image, side)));
        delays.push(Duration::from_secs(1));
        return Ok(Frames { images, delays });
    }
    let mut total = 0;
    for frame in decoder.into_frames() {
        let frame = match frame {
            Ok(frame) => frame,
            // A broken frame ends the animation; what decoded so far still plays.
            Err(e) if images.is_empty() => return Err(e.to_string()),
            Err(_) => break,
        };
        let delay = frame_delay(frame.delay().into());
        let image = shrink(frame.into_buffer(), side);
        total += image.as_raw().len();
        if total > MAX_BYTES && !images.is_empty() {
            break;
        }
        images.push(color_image(image));
        delays.push(delay);
    }
    if images.is_empty() {
        return Err("empty animation".into());
    }
    Ok(Frames { images, delays })
}

/// Whether a WebP file is animated: its extended header (`VP8X`) has the animation flag.
pub fn webp_moves(bytes: &[u8]) -> bool {
    bytes.get(0..4) == Some(b"RIFF")
        && bytes.get(8..16) == Some(b"WEBPVP8X")
        && bytes.get(20).is_some_and(|flags| flags & 0x02 != 0)
}

/// The frames of a sticker file that moves, whatever its message says; an error for a still one
/// (its preview is drawn instead).
pub fn decode_moving(bytes: &[u8], side: u32) -> Result<Frames, String> {
    if crate::playback::lottie::is_vector(&bytes[..bytes.len().min(64)]) {
        return crate::playback::lottie::decode(bytes, side, MAX_VECTOR_BYTES);
    }
    if !webp_moves(bytes) {
        return Err(STILL.into());
    }
    decode_webp(bytes, side)
}

fn shrink(image: image::RgbaImage, side: u32) -> image::RgbaImage {
    let [w, h] = crate::playback::picture::fit_within([image.width(), image.height()], [side; 2]);
    if [w, h] == [image.width(), image.height()] {
        return image;
    }
    image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle)
}

fn color_image(image: image::RgbaImage) -> Arc<ColorImage> {
    let size = [image.width() as usize, image.height() as usize];
    Arc::new(ColorImage::from_rgba_unmultiplied(size, image.as_raw()))
}

type Slot = Arc<Mutex<Option<Result<Frames, String>>>>;

pub enum Sticker {
    Decoding(Slot),
    Playing {
        frames: Frames,
        started: Instant,
        shown: usize,
        texture: TextureHandle,
    },
    Failed,
}

impl Sticker {
    /// Starts decoding `path` off the window's thread.
    pub fn open(ctx: &egui::Context, path: &Path) -> Self {
        let slot: Slot = Arc::new(Mutex::new(None));
        let (out, ctx, path): (Slot, egui::Context, PathBuf) =
            (slot.clone(), ctx.clone(), path.to_path_buf());
        let spawned = std::thread::Builder::new()
            .name("sticker".into())
            .spawn(move || {
                let result = std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| decode_moving(&bytes, SIDE));
                *out.lock().unwrap_or_else(|p| p.into_inner()) = Some(result);
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => Sticker::Decoding(slot),
            Err(_) => Sticker::Failed,
        }
    }

    /// The frame to draw now (`None` while decoding or when it failed: draw the still preview).
    pub fn frame(&mut self, ctx: &egui::Context) -> Option<SizedTexture> {
        if let Sticker::Decoding(slot) = self {
            let ready = slot.lock().unwrap_or_else(|p| p.into_inner()).take();
            match ready {
                None => return None,
                Some(Err(_)) => *self = Sticker::Failed,
                Some(Ok(frames)) => {
                    let texture = ctx.load_texture(
                        "sticker",
                        frames.images[0].clone(),
                        TextureOptions::LINEAR,
                    );
                    *self = Sticker::Playing {
                        frames,
                        started: Instant::now(),
                        shown: 0,
                        texture,
                    };
                }
            }
        }
        let Sticker::Playing {
            frames,
            started,
            shown,
            texture,
        } = self
        else {
            return None;
        };
        let (index, next) = frame_at(&frames.delays, started.elapsed());
        if index != *shown {
            texture.set(frames.images[index].clone(), TextureOptions::LINEAR);
            *shown = index;
        }
        if let Some(next) = next {
            ctx.request_repaint_after(next);
        }
        let [w, h] = frames.images[index].resolution();
        Some(SizedTexture::new(
            texture.id(),
            Vec2::new(w as f32, h as f32),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::playback::sticker::decode_webp;

    #[test]
    fn animated_webp_frames_are_decoded_small() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sticker.webp");
        let bytes = std::fs::read(path).unwrap();
        let frames = decode_webp(&bytes, 32).unwrap();
        assert_eq!(frames.images.len(), 3);
        assert_eq!(frames.delays.len(), 3);
        assert!(frames.delays.iter().all(|d| d.as_millis() >= 11));
        assert_eq!(frames.images[0].resolution(), [32, 32], "64×64 shrunk");
        // The frames differ: it moves.
        assert_ne!(frames.images[0].pixels(), frames.images[1].pixels());
        let full = decode_webp(&bytes, 192).unwrap();
        assert_eq!(full.images[0].resolution(), [64, 64], "never enlarged");
    }

    #[test]
    fn whether_a_sticker_moves_is_read_from_its_file() {
        use crate::playback::sticker::{decode_moving, webp_moves};
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sticker.webp");
        let bytes = std::fs::read(path).unwrap();
        assert!(webp_moves(&bytes));
        assert_eq!(decode_moving(&bytes, 32).unwrap().images.len(), 3);
        // A still WebP (lossless, simple header) draws its preview.
        let mut still = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(4, 4)
            .write_to(&mut still, image::ImageFormat::WebP)
            .unwrap();
        let still = still.into_inner();
        assert!(!webp_moves(&still));
        assert!(decode_moving(&still, 32).is_err());
    }

    #[test]
    fn broken_files_are_errors() {
        assert!(decode_webp(b"RIFF\0\0\0\0WEBPVP8 nope", 192).is_err());
        assert!(decode_webp(b"hello", 192).is_err());
    }
}
