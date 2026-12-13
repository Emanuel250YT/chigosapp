//! The sticker maker's output: a picture or a GIF framed on a 512×512 canvas, a caption on it,
//! and the lossy WebP WhatsApp takes (a still at most 100 KB, an animation at most 500 KB), with
//! the sticker-pack EXIF phones read.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use image::imageops::FilterType;
use image::{AnimationDecoder as _, ImageDecoder as _, RgbaImage};

use crate::playback::picture::limits;

use crate::stickers::SIDE;
use crate::stickers::caption::{self, Place};

/// WhatsApp refuses still stickers over 100 KB.
pub const STILL_LIMIT: usize = 100 * 1024;
/// And animated ones over 500 KB.
pub const ANIMATED_LIMIT: usize = 500 * 1024;
/// Animations are cut to 10 seconds, like WhatsApp's own.
const MAX_ANIMATION: Duration = Duration::from_secs(10);
/// Frames shorter than this are merged into the one before: GIFs at 50 fps would only weigh more.
const MIN_FRAME: Duration = Duration::from_millis(70);
/// A picture's longest side is kept at most this big while it is edited.
const MAX_SOURCE: u32 = 2048;
/// Bigger files than this are not opened.
const MAX_FILE: u64 = 64 * 1024 * 1024;

/// How the picture fills the square.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Framing {
    /// All of it, on a transparent background.
    #[default]
    Fit,
    /// The middle of it, cropped to the square.
    Fill,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub framing: Framing,
    pub caption: String,
    pub place: Place,
}

/// The picture being made into a sticker: one frame, or a GIF's (or animated WebP's) frames.
#[derive(Clone)]
pub struct Picture {
    pub frames: Vec<RgbaImage>,
    /// How long each frame shows; empty for a still.
    pub delays: Vec<Duration>,
}

impl Picture {
    pub fn still(image: RgbaImage) -> Self {
        Self {
            frames: vec![shrink(image, MAX_SOURCE)],
            delays: Vec::new(),
        }
    }

    /// Opens a PNG, JPEG, WebP, BMP or GIF. Animated GIFs and WebPs keep their frames. It may
    /// be someone else's picture, so it decodes under [`crate::playback::picture::limits`].
    pub fn open(path: &Path) -> Result<Self> {
        let size = std::fs::metadata(path).context("picture file")?.len();
        if size > MAX_FILE {
            bail!("the picture is too big ({} MB)", size / 1024 / 1024);
        }
        let bytes = std::fs::read(path).context("read picture")?;
        let format = image::guess_format(&bytes).context("not a picture")?;
        let animation = match format {
            image::ImageFormat::Gif => {
                let mut decoder = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(&bytes))
                    .context("decode GIF")?;
                decoder.set_limits(limits()).map_err(too_big)?;
                fits(&decoder)?;
                Some(frames(decoder.into_frames())?)
            }
            image::ImageFormat::WebP => {
                let mut decoder =
                    image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&bytes))
                        .context("decode WebP")?;
                decoder.set_limits(limits()).map_err(too_big)?;
                fits(&decoder)?;
                if decoder.has_animation() {
                    Some(frames(decoder.into_frames())?)
                } else {
                    None
                }
            }
            _ => None,
        };
        match animation {
            Some(picture) if picture.frames.len() > 1 => Ok(picture),
            Some(picture) => Ok(Self::still(
                picture.frames.into_iter().next().context("no frames")?,
            )),
            None => {
                let image = crate::playback::picture::decode(&bytes)?;
                Ok(Self::still(image.to_rgba8()))
            }
        }
    }

    pub fn animated(&self) -> bool {
        self.frames.len() > 1
    }

    pub fn duration(&self) -> Duration {
        self.delays.iter().sum()
    }
}

/// Refuses an animation whose canvas alone is over the limits: every frame is decoded at the
/// canvas's size before it is shrunk, whatever the decoder's own limits check.
fn fits(decoder: &impl image::ImageDecoder) -> Result<()> {
    use crate::playback::picture::{MAX_ALLOC, MAX_SIDE, TooBig};
    let (w, h) = decoder.dimensions();
    // Two canvases live at once while a frame is composed over the previous one.
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) * 4 * 2 > MAX_ALLOC {
        return Err(anyhow::Error::new(TooBig));
    }
    Ok(())
}

/// A decoder's refusal of a picture over the limits, as [`crate::playback::picture::TooBig`].
fn too_big(error: image::ImageError) -> anyhow::Error {
    match error {
        image::ImageError::Limits(_) => anyhow::Error::new(crate::playback::picture::TooBig),
        other => anyhow::Error::new(other).context("decode picture"),
    }
}

/// An animation's frames, short ones merged, cut at [`MAX_ANIMATION`], each shrunk to the
/// sticker's size (GIFs are small; this bounds the memory a big one takes).
fn frames(frames: image::Frames<'_>) -> Result<Picture> {
    let mut out = Picture {
        frames: Vec::new(),
        delays: Vec::new(),
    };
    let mut total = Duration::ZERO;
    for frame in frames {
        let frame = frame.context("decode frame")?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay = crate::playback::pacing::frame_delay(Duration::from_millis(u64::from(
            numer / denom.max(1),
        )));
        // A short frame stretches the previous one instead.
        if let Some(last) = out.delays.last_mut()
            && *last < MIN_FRAME
        {
            *last += delay;
            total += delay;
        } else {
            out.frames.push(shrink(frame.into_buffer(), SIDE));
            out.delays.push(delay);
            total += delay;
        }
        if total >= MAX_ANIMATION {
            break;
        }
    }
    if out.frames.is_empty() {
        bail!("the animation has no frames");
    }
    Ok(out)
}

/// The image scaled down so its longest side is at most `side`.
fn shrink(image: RgbaImage, side: u32) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w <= side && h <= side {
        return image;
    }
    let scale = side as f32 / w.max(h) as f32;
    let (nw, nh) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    image::imageops::resize(&image, nw, nh, FilterType::Triangle)
}

/// One frame on the sticker's square, captioned.
pub fn render(frame: &RgbaImage, options: &Options) -> RgbaImage {
    let mut canvas = RgbaImage::new(SIDE, SIDE);
    let (w, h) = frame.dimensions();
    if w > 0 && h > 0 {
        let side = SIDE as f32;
        let scale = match options.framing {
            Framing::Fit => side / w.max(h) as f32,
            Framing::Fill => side / w.min(h) as f32,
        };
        let (nw, nh) = (
            ((w as f32 * scale).round() as u32).max(1),
            ((h as f32 * scale).round() as u32).max(1),
        );
        let scaled = image::imageops::resize(frame, nw, nh, FilterType::CatmullRom);
        let x = (i64::from(SIDE) - i64::from(nw)) / 2;
        let y = (i64::from(SIDE) - i64::from(nh)) / 2;
        image::imageops::overlay(&mut canvas, &scaled, x, y);
    }
    caption::draw(&mut canvas, &options.caption, options.place);
    canvas
}

/// A finished sticker file.
#[derive(Clone, Debug)]
pub struct Made {
    pub webp: Vec<u8>,
    pub animated: bool,
}

/// Makes the sticker's WebP. A still with `animate` set (one that carries a sound) becomes a
/// two-frame animation of the same picture: WhatsApp's sound stickers are animated ones.
pub fn make(picture: &Picture, options: &Options, animate: bool, exif: &[u8]) -> Result<Made> {
    let first = picture.frames.first().context("no picture")?;
    if !picture.animated() && !animate {
        let canvas = render(first, options);
        let limit = STILL_LIMIT.saturating_sub(exif.len() + 64);
        let (_, webp) =
            fit(limit, 20, 90, |quality| encode_still(&canvas, quality))?.ok_or(TooHeavy::Still)?;
        return Ok(Made {
            webp: with_exif(&webp, exif, SIDE, SIDE)?,
            animated: false,
        });
    }

    let (canvases, delays) = if picture.animated() {
        let canvases: Vec<RgbaImage> = picture.frames.iter().map(|f| render(f, options)).collect();
        (canvases, picture.delays.clone())
    } else {
        let canvas = render(first, options);
        let mut second = canvas.clone();
        // WebP's animation encoder merges identical frames, and a one-frame animation is saved
        // as a still: one corner pixel differs, invisibly, so both frames stay.
        let corner = second.get_pixel_mut(0, 0);
        corner[3] = if corner[3] == 0 { 1 } else { corner[3] - 1 };
        let delay = Duration::from_millis(1000);
        (vec![canvas, second], vec![delay, delay])
    };
    let limit = ANIMATED_LIMIT.saturating_sub(exif.len() + 64);
    // Fewer frames (each shown longer) when even a low quality does not fit.
    for step in [1usize, 2, 3, 4, 6, 8] {
        let (frames, durations) = every(&canvases, &delays, step);
        if frames.len() < 2 && canvases.len() >= 2 {
            break;
        }
        if let Some((_, webp)) = fit(limit, 15, 80, |quality| {
            encode_animation(&frames, &durations, quality)
        })? {
            return Ok(Made {
                webp: with_exif(&webp, exif, SIDE, SIDE)?,
                animated: true,
            });
        }
    }
    Err(TooHeavy::Animation.into())
}

/// A sticker over WhatsApp's size limit at every quality tried: the maker says so in the
/// interface's language (this English is the log's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooHeavy {
    /// A still over [`STILL_LIMIT`].
    Still,
    /// An animation over [`ANIMATED_LIMIT`].
    Animation,
}

impl std::fmt::Display for TooHeavy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TooHeavy::Still => "the picture does not fit in 100 KB",
            TooHeavy::Animation => "the animation does not fit in 500 KB",
        })
    }
}

impl std::error::Error for TooHeavy {}

/// Every `step`th frame, each lasting as long as the ones it stands for.
fn every<'a>(
    frames: &'a [RgbaImage],
    delays: &[Duration],
    step: usize,
) -> (Vec<&'a RgbaImage>, Vec<Duration>) {
    let mut kept = Vec::new();
    let mut durations = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let delay = delays.get(index).copied().unwrap_or(MIN_FRAME);
        if index % step == 0 {
            kept.push(frame);
            durations.push(delay);
        } else if let Some(last) = durations.last_mut() {
            *last += delay;
        }
    }
    (kept, durations)
}

/// The best quality (from `low` to `high`) whose output fits in `limit` bytes, found with few
/// encodes: the top first, then the bottom, then halving the range down to 4 quality points.
/// `None` when even `low` is too big.
pub fn fit(
    limit: usize,
    low: u8,
    high: u8,
    mut encode: impl FnMut(f32) -> Result<Vec<u8>>,
) -> Result<Option<(u8, Vec<u8>)>> {
    let top = encode(f32::from(high))?;
    if top.len() <= limit {
        return Ok(Some((high, top)));
    }
    let bottom = encode(f32::from(low))?;
    if bottom.len() > limit {
        return Ok(None);
    }
    let (mut fits, mut too_big) = (low, high);
    let mut best = bottom;
    while too_big - fits > 4 {
        let middle = fits + (too_big - fits) / 2;
        let out = encode(f32::from(middle))?;
        if out.len() <= limit {
            fits = middle;
            best = out;
        } else {
            too_big = middle;
        }
    }
    Ok(Some((fits, best)))
}

fn encode_still(canvas: &RgbaImage, quality: f32) -> Result<Vec<u8>> {
    let mut config = webp::WebPConfig::new().map_err(|()| anyhow::anyhow!("webp config"))?;
    config.lossless = 0;
    config.quality = quality;
    config.method = 4;
    // Transparent stickers keep clean edges.
    config.alpha_quality = 90;
    let memory = webp::Encoder::from_rgba(canvas.as_raw(), canvas.width(), canvas.height())
        .encode_advanced(&config)
        .map_err(|e| anyhow::anyhow!("webp encode: {e:?}"))?;
    Ok(memory.to_vec())
}

fn encode_animation(frames: &[&RgbaImage], delays: &[Duration], quality: f32) -> Result<Vec<u8>> {
    let mut config = webp::WebPConfig::new().map_err(|()| anyhow::anyhow!("webp config"))?;
    config.lossless = 0;
    config.quality = quality;
    config.method = 3;
    config.alpha_quality = 80;
    let mut encoder = webp::AnimEncoder::new(SIDE, SIDE, &config);
    encoder.set_loop_count(0);
    let mut at = 0i32;
    for (frame, delay) in frames.iter().zip(delays) {
        encoder.add_frame(webp::AnimFrame::from_rgba(frame.as_raw(), SIDE, SIDE, at));
        at = at.saturating_add(delay.as_millis().min(60_000) as i32);
    }
    let memory = encoder
        .try_encode()
        .map_err(|e| anyhow::anyhow!("webp animation: {e:?}"))?;
    Ok(memory.to_vec())
}

/// The EXIF WhatsApp reads a sticker's pack from: a little-endian TIFF header with one tag
/// (0x5741, undefined bytes) holding the pack's JSON.
pub fn sticker_exif(pack_id: &str, pack_name: &str, publisher: &str) -> Vec<u8> {
    let json = serde_json::json!({
        "sticker-pack-id": pack_id,
        "sticker-pack-name": pack_name,
        "sticker-pack-publisher": publisher,
        "emojis": [],
    })
    .to_string()
    .into_bytes();
    let mut exif = vec![
        0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x41, 0x57, 0x07, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x16, 0x00, 0x00, 0x00,
    ];
    exif[14..18].copy_from_slice(&(json.len() as u32).to_le_bytes());
    exif.extend_from_slice(&json);
    exif
}

const VP8X_EXIF: u8 = 0x08;
const VP8X_ALPHA: u8 = 0x10;

/// The WebP with an EXIF chunk. A simple file (only `VP8 ` or `VP8L`) is turned into the
/// extended format first, which is the one that can carry metadata. An empty `exif` leaves it.
pub fn with_exif(webp: &[u8], exif: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    if exif.is_empty() {
        return Ok(webp.to_vec());
    }
    if webp.len() < 20 || &webp[0..4] != b"RIFF" || &webp[8..12] != b"WEBP" {
        bail!("not a WebP file");
    }
    let mut chunks: Vec<([u8; 4], &[u8])> = Vec::new();
    let mut at = 12;
    while at + 8 <= webp.len() {
        let mut id = [0u8; 4];
        id.copy_from_slice(&webp[at..at + 4]);
        let len =
            u32::from_le_bytes([webp[at + 4], webp[at + 5], webp[at + 6], webp[at + 7]]) as usize;
        let data = webp
            .get(at + 8..at + 8 + len)
            .context("truncated WebP chunk")?;
        chunks.push((id, data));
        at += 8 + len + (len & 1);
    }
    let mut body = Vec::with_capacity(webp.len() + exif.len() + 32);
    let push = |body: &mut Vec<u8>, id: &[u8; 4], data: &[u8]| {
        body.extend_from_slice(id);
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        if data.len() & 1 == 1 {
            body.push(0);
        }
    };
    match chunks.first() {
        Some((id, data)) if id == b"VP8X" && data.len() >= 10 => {
            let mut header = data.to_vec();
            header[0] |= VP8X_EXIF;
            push(&mut body, b"VP8X", &header);
        }
        Some((id, _)) if id == b"VP8 " || id == b"VP8L" => {
            let mut header = [0u8; 10];
            // A lossless image may have transparency; say so rather than lose it.
            header[0] = VP8X_EXIF | if id == b"VP8L" { VP8X_ALPHA } else { 0 };
            header[4..7].copy_from_slice(&(width - 1).to_le_bytes()[..3]);
            header[7..10].copy_from_slice(&(height - 1).to_le_bytes()[..3]);
            push(&mut body, b"VP8X", &header);
            let (id, data) = chunks[0];
            push(&mut body, &id, data);
        }
        _ => bail!("unexpected WebP layout"),
    }
    for (id, data) in chunks.iter().skip(1) {
        if id != b"EXIF" {
            push(&mut body, id, data);
        }
    }
    push(&mut body, b"EXIF", exif);
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Ok(out)
}

/// The JSON inside a sticker's EXIF, if it has one.
#[cfg(test)]
fn exif_json(webp: &[u8]) -> Option<serde_json::Value> {
    let at = webp.windows(4).position(|w| w == b"EXIF")?;
    let len = u32::from_le_bytes(webp.get(at + 4..at + 8)?.try_into().ok()?) as usize;
    let exif = webp.get(at + 8..at + 8 + len)?;
    let json_len = u32::from_le_bytes(exif.get(14..18)?.try_into().ok()?) as usize;
    serde_json::from_slice(exif.get(22..22 + json_len)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A busy picture: noise compresses badly, so the quality search has work to do.
    fn noisy(width: u32, height: u32, opaque: bool) -> RgbaImage {
        let mut state = 0x2545_F491u32;
        RgbaImage::from_fn(width, height, |x, y| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let [a, b, c, _] = state.to_le_bytes();
            let alpha = if opaque || (x + y) % 97 > 10 { 255 } else { 0 };
            image::Rgba([a, b.wrapping_add(x as u8), c.wrapping_add(y as u8), alpha])
        })
    }

    fn decoded_size(webp: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory_with_format(webp, image::ImageFormat::WebP).unwrap();
        (image.width(), image.height())
    }

    #[test]
    fn the_quality_search_takes_the_best_that_fits() {
        // A fake encoder whose size grows with the quality.
        let mut calls = 0;
        let found = fit(50_000, 20, 90, |q| {
            calls += 1;
            Ok(vec![0; (q * 1000.0) as usize])
        })
        .unwrap()
        .unwrap();
        assert!(found.0 <= 50 && found.0 >= 46, "quality {}", found.0);
        assert!(found.1.len() <= 50_000);
        assert!(calls <= 8, "{calls} encodes");
        // Everything fits: one encode at the top.
        let mut calls = 0;
        let found = fit(1_000_000, 20, 90, |q| {
            calls += 1;
            Ok(vec![0; (q * 1000.0) as usize])
        })
        .unwrap()
        .unwrap();
        assert_eq!((found.0, calls), (90, 1));
        // Nothing fits.
        assert!(
            fit(10, 20, 90, |q| Ok(vec![0; q as usize * 10]))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_still_sticker_is_512_and_under_100_kb() {
        let picture = Picture::still(noisy(900, 600, true));
        let exif = sticker_exif("pack", "Chigosapp", "Me");
        let made = make(&picture, &Options::default(), false, &exif).unwrap();
        assert!(!made.animated);
        assert!(made.webp.len() <= STILL_LIMIT, "{} bytes", made.webp.len());
        assert_eq!(decoded_size(&made.webp), (512, 512));
        let json = exif_json(&made.webp).expect("the pack's EXIF");
        assert_eq!(json["sticker-pack-name"], "Chigosapp");
        assert_eq!(json["sticker-pack-publisher"], "Me");
    }

    #[test]
    fn a_still_with_sound_becomes_an_animation() {
        let picture = Picture::still(noisy(300, 300, false));
        let made = make(&picture, &Options::default(), true, &[]).unwrap();
        assert!(made.animated);
        assert!(made.webp.len() <= ANIMATED_LIMIT);
        let decoder =
            image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(&made.webp)).unwrap();
        assert!(
            decoder.has_animation(),
            "two frames, not merged into a still"
        );
        let frames = decoder.into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 2);
    }

    #[test]
    fn an_animation_fits_500_kb() {
        let frames: Vec<RgbaImage> = (0..24).map(|_| noisy(512, 512, true)).collect();
        let picture = Picture {
            delays: vec![Duration::from_millis(100); frames.len()],
            frames,
        };
        let exif = sticker_exif("pack", "Chigosapp", "Me");
        let made = make(&picture, &Options::default(), false, &exif).unwrap();
        assert!(made.animated);
        assert!(
            made.webp.len() <= ANIMATED_LIMIT,
            "{} bytes",
            made.webp.len()
        );
        assert_eq!(decoded_size(&made.webp), (512, 512));
        assert!(exif_json(&made.webp).is_some());
    }

    #[test]
    fn fit_and_fill_frame_the_picture() {
        let wide = RgbaImage::from_pixel(200, 100, image::Rgba([255, 0, 0, 255]));
        let fit = render(&wide, &Options::default());
        // Fit: transparent above and below.
        assert_eq!(fit.get_pixel(256, 10)[3], 0);
        assert_eq!(fit.get_pixel(256, 256)[3], 255);
        let fill = render(
            &wide,
            &Options {
                framing: Framing::Fill,
                ..Options::default()
            },
        );
        assert_eq!(fill.get_pixel(256, 2)[3], 255);
        assert_eq!(fill.get_pixel(2, 256)[3], 255);
    }

    #[test]
    fn exif_goes_into_a_simple_webp() {
        let canvas = noisy(512, 512, true);
        let plain = encode_still(&canvas, 50.0).unwrap();
        assert_eq!(
            &plain[12..16],
            b"VP8 ",
            "an opaque picture is a simple file"
        );
        let exif = sticker_exif("id", "name", "who");
        let out = with_exif(&plain, &exif, 512, 512).unwrap();
        assert_eq!(&out[12..16], b"VP8X");
        assert_eq!(out[20] & VP8X_EXIF, VP8X_EXIF);
        assert_eq!(
            u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize,
            out.len() - 8
        );
        assert_eq!(decoded_size(&out), (512, 512));
        assert_eq!(exif_json(&out).unwrap()["sticker-pack-id"], "id");
        // Twice replaces, not duplicates.
        let again = with_exif(&out, &exif, 512, 512).unwrap();
        assert_eq!(again.len(), out.len());
    }

    #[test]
    fn gifs_keep_their_frames() {
        use image::codecs::gif::{GifEncoder, Repeat};
        let dir = std::env::temp_dir().join("chigosapp-test-stickers");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("anim.gif");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut encoder = GifEncoder::new(file);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for shade in [0u8, 80, 160, 240] {
                let frame = image::Frame::from_parts(
                    RgbaImage::from_pixel(64, 48, image::Rgba([shade, 0, 0, 255])),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(100, 1),
                );
                encoder.encode_frame(frame).unwrap();
            }
        }
        let picture = Picture::open(&path).unwrap();
        assert!(picture.animated());
        assert_eq!(picture.frames.len(), 4);
        assert_eq!(picture.duration(), Duration::from_millis(400));
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod canvas_tests {
    use super::*;

    #[test]
    fn an_animation_with_a_huge_canvas_is_refused() {
        // A real one-pixel GIF whose logical screen claims 16000 × 16000 (in the side limit, far over the memory one).
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&16_000u16.to_le_bytes());
        gif.extend_from_slice(&16_000u16.to_le_bytes());
        gif.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 0xff, 0xff, 0xff]);
        gif.extend_from_slice(&[b',', 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, b';']);
        let path = std::env::temp_dir().join(format!("chigosapp-huge-{}.gif", std::process::id()));
        std::fs::write(&path, &gif).unwrap();
        let error = Picture::open(&path).err().expect("refused");
        let _ = std::fs::remove_file(&path);
        assert!(
            error
                .downcast_ref::<crate::playback::picture::TooBig>()
                .is_some(),
            "{error:#}"
        );
    }
}
