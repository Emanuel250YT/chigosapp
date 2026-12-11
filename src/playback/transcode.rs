//! GIF files into what WhatsApp sends as a GIF: a silent H.264 MP4 that the apps loop. Windows'
//! own encoder does it (Media Foundation's Sink Writer, software H.264, Baseline profile), frame by
//! frame as the GIF decodes, each frame lasting its GIF delay (on a constant frame rate).

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use image::codecs::gif::GifDecoder;
use image::{AnimationDecoder, Delay, ImageDecoder, RgbaImage};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::HSTRING;

/// The longest side of a converted GIF, as WhatsApp's own apps send them.
pub const MAX_SIDE: u32 = 640;
/// Tiny GIFs are scaled up by whole steps (staying sharp) until their long side reaches this.
const MIN_SIDE: u32 = 160;
/// A GIF is cut after this long.
pub const MAX_SECONDS: u32 = 60;
/// Browsers show a frame with no delay, or one under 20 ms, for 100 ms; so does this.
const SHORTEST_MS: u32 = 20;
const DEFAULT_MS: u32 = 100;
/// A still GIF becomes a video this long.
const STILL_MS: u32 = 1000;

/// Whether a GIF file moves: it has a second frame.
pub fn is_animated(path: &Path) -> Result<bool> {
    let decoder = GifDecoder::new(BufReader::new(File::open(path)?))?;
    Ok(decoder.into_frames().take(2).filter(Result::is_ok).count() > 1)
}

/// The video size for a `width` x `height` GIF: the long side at most [`MAX_SIDE`], tiny ones
/// scaled up, both sides even (H.264 wants that).
pub fn video_size(width: u32, height: u32) -> [u32; 2] {
    let (width, height) = (width.max(1), height.max(1));
    let long = width.max(height);
    let (w, h) = if long > MAX_SIDE {
        let scale = f64::from(MAX_SIDE) / f64::from(long);
        let side = |n: u32| (f64::from(n) * scale).round() as u32;
        (side(width), side(height))
    } else {
        let step = (MIN_SIDE / long).max(1);
        (width * step, height * step)
    };
    let even = |n: u32| (n & !1).max(2);
    [even(w), even(h)]
}

/// How long a GIF frame shows, in milliseconds.
fn frame_ms(delay: Delay) -> u32 {
    let (numer, denom) = delay.numer_denom_ms();
    let ms = numer.checked_div(denom).unwrap_or(0);
    if ms < SHORTEST_MS { DEFAULT_MS } else { ms }
}

/// The frame laid on white (videos have no transparency) at the video's size.
fn fitted(frame: RgbaImage, [width, height]: [u32; 2]) -> RgbaImage {
    let mut frame = frame;
    for pixel in frame.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel.0[..3] {
                *channel = ((u32::from(*channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
            }
            pixel[3] = 255;
        }
    }
    if frame.dimensions() == (width, height) {
        return frame;
    }
    let filter = if width > frame.width() {
        image::imageops::FilterType::Nearest
    } else {
        image::imageops::FilterType::Triangle
    };
    image::imageops::resize(&frame, width, height, filter)
}

/// What a conversion made.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Converted {
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
}

/// Converts the GIF at `gif` into an MP4 at `mp4` (replaced if it exists).
pub fn gif_to_mp4(gif: &Path, mp4: &Path) -> Result<Converted> {
    let file = File::open(gif).context("open the GIF")?;
    let decoder = GifDecoder::new(BufReader::new(file)).context("read the GIF")?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        bail!("the GIF has no picture");
    }
    let size = video_size(width, height);
    let mut frames = decoder.into_frames();
    let first = frames
        .next()
        .context("the GIF has no frames")?
        .context("read the GIF")?;
    // The video runs at a constant rate, one frame every `tick`: decoders that time frames by
    // the rate instead of each frame's own time (Windows' does) still play it right. The first
    // delay sets it, so the usual GIF of equal delays maps frame for frame; a GIF frame lasts
    // as many ticks as start within it.
    let tick = frame_ms(first.delay()).clamp(SHORTEST_MS, DEFAULT_MS);
    let fps = 1000.0 / f64::from(tick);
    // GIFs are flat colours: a fifth of a bit per pixel and frame is plenty.
    let bitrate = (f64::from(size[0] * size[1]) * fps * 0.2) as u32;
    let bitrate = bitrate.clamp(250_000, 2_500_000);

    let _ = std::fs::remove_file(mp4);
    let _runtime = crate::playback::mf::Runtime::start()?;
    let writer = Writer::open(mp4, size, tick, bitrate)?;
    let limit = MAX_SECONDS * 1000;
    // Where the current GIF frame starts, and the next video frame's time.
    let mut at = 0u32;
    let mut written = 0u32;
    let mut count = 0usize;
    let mut next = Some(Ok(first));
    while let Some(frame) = next.take() {
        let frame = match frame {
            Ok(frame) => frame,
            // A broken or cut GIF keeps the frames before the damage.
            Err(error) if count > 0 => {
                crate::paths::debug_log(&format!(
                    "GIF conversion: frames after {count} unreadable: {error}"
                ));
                break;
            }
            Err(error) => return Err(error).context("read the GIF"),
        };
        let ms = frame_ms(frame.delay());
        let picture = fitted(frame.into_buffer(), size);
        let nv12 = crate::video::color::rgba_to_nv12(picture.as_raw(), size[0], size[1]);
        count += 1;
        next = frames.next();
        // A GIF of one frame still needs to last a moment.
        let ms = if count == 1 && next.is_none() {
            STILL_MS
        } else {
            ms
        };
        let end = (at + ms).min(limit);
        while written < end {
            writer.write(&nv12, written, tick)?;
            written += tick;
        }
        at = end;
        if at >= limit {
            break;
        }
    }
    writer.finish()?;
    Ok(Converted {
        seconds: f64::from(written) / 1000.0,
        width: size[0],
        height: size[1],
    })
}

/// An MP4 file being written: one H.264 stream fed NV12 pictures.
struct Writer {
    writer: IMFSinkWriter,
    stream: u32,
    length: u32,
}

/// Media Foundation counts time in 100-nanosecond units.
const UNITS_PER_MS: i64 = 10_000;

impl Writer {
    /// A writer for pictures of `width` x `height`, one every `tick` milliseconds.
    fn open(path: &Path, [width, height]: [u32; 2], tick: u32, bitrate: u32) -> Result<Self> {
        let size = (u64::from(width) << 32) | u64::from(height);
        let rate = (1000u64 << 32) | u64::from(tick);
        // SAFETY: plain Media Foundation calls on interfaces this function owns; the runtime is
        // started by the caller on this thread.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.context("attributes")?;
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            attributes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            // The index stays at the end: asking the MP4 sink to move it first
            // (MF_MPEG4SINK_MOOV_BEFORE_MDAT) left the samples' offsets wrong. Phones download
            // a GIF whole before playing it anyway.
            let writer = MFCreateSinkWriterFromURL(
                &HSTRING::from(path),
                None::<&IMFByteStream>,
                &attributes,
            )
            .context("create the MP4")?;

            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            output.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            output.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            output.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            output.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Base.0 as u32)?;
            let stream = writer.AddStream(&output).context("H.264 stream")?;

            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, width)?;
            writer
                .SetInputMediaType(stream, &input, None::<&IMFAttributes>)
                .context("no H.264 encoder for this size")?;
            writer.BeginWriting().context("start the MP4")?;
            Ok(Self {
                writer,
                stream,
                length: crate::video::color::nv12_len(width, height) as u32,
            })
        }
    }

    /// Adds a picture shown from `at` for `ms` milliseconds.
    fn write(&self, nv12: &[u8], at: u32, ms: u32) -> Result<()> {
        anyhow::ensure!(nv12.len() == self.length as usize, "picture size");
        // SAFETY: the buffer is locked for the copy and holds `length` bytes.
        unsafe {
            let buffer = MFCreateMemoryBuffer(self.length)?;
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), target, nv12.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(self.length)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(i64::from(at) * UNITS_PER_MS)?;
            sample.SetSampleDuration(i64::from(ms) * UNITS_PER_MS)?;
            self.writer
                .WriteSample(self.stream, &sample)
                .context("encode a frame")?;
        }
        Ok(())
    }

    fn finish(self) -> Result<()> {
        // SAFETY: ends the writing begun in `open`.
        unsafe { self.writer.Finalize() }.context("finish the MP4")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Frame, Rgba};

    /// A GIF of solid frames, each (colour, milliseconds).
    fn write_gif(path: &Path, size: (u32, u32), frames: &[([u8; 3], u32)]) {
        let file = File::create(path).unwrap();
        let mut encoder = GifEncoder::new(file);
        encoder.set_repeat(Repeat::Infinite).unwrap();
        for (colour, ms) in frames {
            let [r, g, b] = *colour;
            let picture = RgbaImage::from_pixel(size.0, size.1, Rgba([r, g, b, 255]));
            let delay = Delay::from_numer_denom_ms(*ms, 1);
            encoder
                .encode_frame(Frame::from_parts(picture, 0, 0, delay))
                .unwrap();
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("chigosapp-transcode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn sizes_stay_within_whatsapps_and_even() {
        assert_eq!(video_size(1000, 500), [640, 320]);
        assert_eq!(video_size(500, 1000), [320, 640]);
        assert_eq!(video_size(480, 270), [480, 270]);
        assert_eq!(video_size(301, 201), [300, 200]);
        assert_eq!(
            video_size(64, 48),
            [128, 96],
            "tiny ones scale up by whole steps"
        );
        assert_eq!(video_size(1, 1), [160, 160]);
        assert_eq!(video_size(0, 0), [160, 160]);
        assert_eq!(video_size(4000, 3), [640, 2]);
    }

    #[test]
    fn delays_too_short_to_be_real_play_at_a_tenth_of_a_second() {
        assert_eq!(frame_ms(Delay::from_numer_denom_ms(0, 1)), 100);
        assert_eq!(frame_ms(Delay::from_numer_denom_ms(10, 1)), 100);
        assert_eq!(frame_ms(Delay::from_numer_denom_ms(20, 1)), 20);
        assert_eq!(frame_ms(Delay::from_numer_denom_ms(70, 1)), 70);
    }

    #[test]
    fn transparency_turns_white() {
        let mut picture = RgbaImage::from_pixel(2, 2, Rgba([0, 0, 0, 0]));
        picture.put_pixel(1, 1, Rgba([255, 0, 0, 255]));
        let flat = fitted(picture, [2, 2]);
        assert_eq!(flat.get_pixel(0, 0), &Rgba([255, 255, 255, 255]));
        assert_eq!(flat.get_pixel(1, 1), &Rgba([255, 0, 0, 255]));
    }

    #[test]
    fn a_gif_becomes_an_h264_mp4_with_its_timing() {
        let gif = scratch("three.gif");
        let mp4 = scratch("three.mp4");
        write_gif(
            &gif,
            (300, 201),
            &[([255, 0, 0], 300), ([0, 255, 0], 400), ([0, 0, 255], 1300)],
        );
        assert!(is_animated(&gif).unwrap());
        let made = gif_to_mp4(&gif, &mp4).unwrap();
        assert_eq!(
            made,
            Converted {
                seconds: 2.0,
                width: 300,
                height: 200
            }
        );
        // The probe the sender uses: H.264, no sound, the length and size kept.
        let facts = crate::playback::video_facts(&mp4).unwrap();
        assert_eq!(facts.seconds, 2);
        assert_eq!((facts.width, facts.height), (300, 200));
        // Its thumbnail is the frame at half a second: green.
        let thumb = image::load_from_memory(&facts.thumbnail).unwrap().to_rgb8();
        let [r, g, b] = thumb.get_pixel(thumb.width() / 2, thumb.height() / 2).0;
        assert!(g > 200 && r < 60 && b < 60, "{r} {g} {b}");
        let _runtime = crate::playback::mf::Runtime::start().unwrap();
        let mut decoder = crate::playback::mf::Decoder::open(&mp4, [64, 64], None).unwrap();
        // Ten frames a second (the first delay): three red, four green, thirteen blue.
        let mut colours = Vec::new();
        while let Some(frame) = decoder.read_video().unwrap() {
            let picture = frame.picture().unwrap();
            let pixels = picture.pixels();
            let [r, g, b, _] = pixels[pixels.len() / 2].to_array();
            let colour = if r > 200 {
                'r'
            } else if g > 200 {
                'g'
            } else if b > 200 {
                'b'
            } else {
                '?'
            };
            colours.push(((frame.pts * 10.0).round() as u32, colour));
        }
        let expected: Vec<(u32, char)> = (0..20)
            .map(|n| {
                (
                    n,
                    if n < 3 {
                        'r'
                    } else if n < 7 {
                        'g'
                    } else {
                        'b'
                    },
                )
            })
            .collect();
        assert_eq!(colours, expected);
        drop(decoder);
        let _ = std::fs::remove_file(gif);
        let _ = std::fs::remove_file(mp4);
    }

    #[test]
    fn a_still_gif_lasts_a_second_and_a_long_one_is_cut() {
        let gif = scratch("still.gif");
        let mp4 = scratch("still.mp4");
        write_gif(&gif, (40, 30), &[([10, 20, 30], 0)]);
        assert!(!is_animated(&gif).unwrap());
        let made = gif_to_mp4(&gif, &mp4).unwrap();
        assert_eq!(
            made,
            Converted {
                seconds: 1.0,
                width: 160,
                height: 120
            }
        );

        let long = scratch("long.gif");
        let frames: Vec<([u8; 3], u32)> = (0..70).map(|n| ([n as u8 * 3, 0, 0], 1000)).collect();
        write_gif(&long, (16, 16), &frames);
        let made = gif_to_mp4(&long, &mp4).unwrap();
        assert_eq!(made.seconds, f64::from(MAX_SECONDS));
        for path in [gif, long, mp4] {
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_file_that_is_not_a_gif_is_refused() {
        let path = scratch("fake.gif");
        std::fs::write(&path, b"not a gif").unwrap();
        assert!(gif_to_mp4(&path, &scratch("fake.mp4")).is_err());
        assert!(is_animated(&path).is_err());
        let _ = std::fs::remove_file(path);
    }
}
