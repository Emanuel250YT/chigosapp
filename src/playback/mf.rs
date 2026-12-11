//! Decoding with Windows' own Media Foundation (the Source Reader): H.264, AAC and whatever else
//! Windows plays, into RGB frames and float samples. Everything here stays on the thread that
//! made it.

use std::path::Path;

use anyhow::{Context as _, Result, bail};
use egui::ColorImage;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Variant::{VT_I8, VT_UI8};
use windows::core::{GUID, HSTRING, Interface};

use crate::playback::pacing::plausible_time;
use crate::playback::picture::{Layout, bgrx_image, fit_within, step_for};
use crate::playback::sound::plausible_format;

pub(super) const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
pub(super) const SOUND: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
/// Media Foundation counts time in 100-nanosecond units.
const UNITS: f64 = 10_000_000.0;

/// COM and Media Foundation on the calling thread, for as long as this lives. Create it before
/// anything else on the thread and drop it last.
pub struct Runtime {
    com: bool,
}

impl Runtime {
    pub fn start() -> Result<Self> {
        // SAFETY: plain initialization calls, undone in `drop` on the same thread.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                if com {
                    CoUninitialize();
                }
                return Err(error).context("Media Foundation");
            }
            Ok(Self { com })
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: pairs the successful calls in `start`, on the same thread.
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

/// Decoded sound: interleaved 32-bit float.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundFormat {
    pub rate: u32,
    pub channels: usize,
}

#[derive(Clone, Copy, Debug)]
struct VideoFormat {
    width: usize,
    height: usize,
    /// Bytes from one row to the next as the media type states it (negative: bottom-up).
    stride: isize,
    layout: Layout,
}

pub struct Decoder {
    reader: IMFSourceReader,
    video: Option<VideoFormat>,
    sound: Option<SoundFormat>,
    duration: f64,
}

/// One decoded frame, converted to pixels only if it is going to be shown.
pub struct VideoSample {
    pub pts: f64,
    sample: IMFSample,
    format: VideoFormat,
}

fn pack(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}

pub(super) fn unpack(value: u64) -> [u32; 2] {
    [(value >> 32) as u32, value as u32]
}

/// The picture inside a frame that is meant to be seen (frames are often padded to a multiple
/// of 16 rows), as x, y, width, height.
pub(super) unsafe fn aperture(kind: &IMFMediaType, width: usize, height: usize) -> [usize; 4] {
    let mut area = MFVideoArea::default();
    // SAFETY: `MFVideoArea` is plain data and the buffer is exactly its size.
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(
            (&mut area as *mut MFVideoArea).cast::<u8>(),
            std::mem::size_of::<MFVideoArea>(),
        )
    };
    let found = [MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_GEOMETRIC_APERTURE]
        .iter()
        .any(|key| unsafe { kind.GetBlob(key, bytes, None) }.is_ok());
    let (x, y) = (
        area.OffsetX.value.max(0) as usize,
        area.OffsetY.value.max(0) as usize,
    );
    let (w, h) = (area.Area.cx.max(0) as usize, area.Area.cy.max(0) as usize);
    if found && w > 0 && h > 0 && x + w <= width && y + h <= height {
        [x, y, w, h]
    } else {
        [0, 0, width, height]
    }
}

impl Decoder {
    /// Opens `path`. Frames come no bigger than `max_size` (as shown, after turning); sound comes
    /// as stereo at `sound_rate` when asked for (`None` leaves the sound out).
    pub fn open(path: &Path, max_size: [u32; 2], sound_rate: Option<u32>) -> Result<Self> {
        // SAFETY: Media Foundation calls on interfaces created here, on this thread.
        unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1)?;
            let attributes = attributes.context("attributes")?;
            // Color conversion and scaling inside the reader (software, Windows 8 and later).
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)
                .context("open the video")?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            let mut decoder = Self {
                reader,
                video: None,
                sound: None,
                duration: 0.0,
            };
            if let Err(error) = decoder.set_up_video(max_size) {
                let _ = decoder.reader.SetStreamSelection(VIDEO, false);
                decoder.video = None;
                crate::paths::debug_log(&format!("video: {error:#}"));
            }
            if let Some(rate) = sound_rate
                && decoder.set_up_sound(rate).is_err()
            {
                // A selected stream nobody reads would pile up samples.
                let _ = decoder.reader.SetStreamSelection(SOUND, false);
                decoder.sound = None;
            }
            if decoder.video.is_none() && decoder.sound.is_none() {
                bail!("nothing playable in this file");
            }
            decoder.duration = decoder.read_duration().unwrap_or(0.0);
            Ok(decoder)
        }
    }

    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }

    pub fn sound(&self) -> Option<SoundFormat> {
        self.sound
    }

    /// Seconds, or 0 when the file does not say.
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// The size of frames as shown.
    #[cfg(test)]
    pub fn shown_size(&self) -> Option<[usize; 2]> {
        self.video.map(|v| v.layout.shown())
    }

    unsafe fn set_up_video(&mut self, max_size: [u32; 2]) -> Result<()> {
        // SAFETY: see `open`.
        unsafe {
            if self.reader.SetStreamSelection(VIDEO, true).is_err() {
                // No video stream: sound only.
                return Ok(());
            }
            let native = self.reader.GetNativeMediaType(VIDEO, 0)?;
            // Phones record sideways and say how to turn the picture (clockwise, in degrees).
            // The reader's video processing turns the frames itself, so sizes are asked for
            // as shown.
            let turn = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360;
            let [width, height] = unpack(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let [_, _, w, h] = aperture(&native, width as usize, height as usize);
            let shown = if turn % 180 == 90 {
                [h as u32, w as u32]
            } else {
                [w as u32, h as u32]
            };
            let wanted = fit_within(shown, max_size);
            let request = |size: Option<[u32; 2]>| -> windows::core::Result<()> {
                let kind = MFCreateMediaType()?;
                kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
                if let Some([w, h]) = size {
                    kind.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
                    kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
                }
                self.reader.SetCurrentMediaType(VIDEO, None, &kind)
            };
            let scaled = wanted != shown && request(Some(wanted)).is_ok();
            if !scaled {
                request(None).context("video format")?;
            }
            self.read_video_format()
        }
    }

    unsafe fn read_video_format(&mut self) -> Result<()> {
        // SAFETY: see `open`.
        unsafe {
            let kind = self.reader.GetCurrentMediaType(VIDEO)?;
            let [width, height] = unpack(kind.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let (width, height) = (width as usize, height as usize);
            if width == 0 || height == 0 {
                bail!("empty video frames");
            }
            let stride = kind
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map(|s| s as i32 as isize)
                .unwrap_or(width as isize * 4);
            let crop = aperture(&kind, width, height);
            let step = step_for(crop[2], crop[3], crate::ui::MAX_TEXTURE_SIDE);
            // Still there when the reader left the turning to us.
            let rotation = match kind.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360 {
                turn @ (90 | 180 | 270) => turn,
                _ => 0,
            };
            self.video = Some(VideoFormat {
                width,
                height,
                stride,
                layout: Layout {
                    crop,
                    rotation,
                    step,
                },
            });
            Ok(())
        }
    }

    unsafe fn set_up_sound(&mut self, rate: u32) -> Result<()> {
        // SAFETY: see `open`.
        unsafe {
            self.reader.SetStreamSelection(SOUND, true)?;
            // Stereo float at the speakers' rate: the reader resamples (Windows 8 and later).
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
            kind.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
            kind.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
            kind.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 32)?;
            kind.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 8)?;
            kind.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * 8)?;
            if self.reader.SetCurrentMediaType(SOUND, None, &kind).is_err() {
                // Float in the file's own layout; the player converts it.
                let plain = MFCreateMediaType()?;
                plain.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                plain.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float)?;
                self.reader.SetCurrentMediaType(SOUND, None, &plain)?;
            }
            self.read_sound_format()
        }
    }

    unsafe fn read_sound_format(&mut self) -> Result<()> {
        // SAFETY: see `open`.
        unsafe {
            let kind = self.reader.GetCurrentMediaType(SOUND)?;
            if kind.GetGUID(&MF_MT_SUBTYPE)? != MFAudioFormat_Float {
                bail!("sound is not float");
            }
            let rate = kind.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
            let channels = kind.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)? as usize;
            if !plausible_format(rate, channels) {
                bail!("unplayable sound format: {rate} Hz, {channels} channels");
            }
            self.sound = Some(SoundFormat { rate, channels });
            Ok(())
        }
    }

    unsafe fn read_duration(&self) -> Result<f64> {
        // SAFETY: see `open`; the value is a plain integer that needs no clearing.
        unsafe {
            let value = self
                .reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
            let inner = &value.Anonymous.Anonymous;
            if inner.vt != VT_UI8 {
                bail!("no duration");
            }
            Ok(inner.Anonymous.uhVal as f64 / UNITS)
        }
    }

    /// The next sample of `stream`: its flags, time and sample (none at the end or for a gap).
    fn read(&self, stream: u32) -> Result<(u32, f64, Option<IMFSample>)> {
        let mut flags = 0u32;
        let mut time = 0i64;
        let mut sample = None;
        // SAFETY: the out pointers live across the synchronous call.
        unsafe {
            self.reader.ReadSample(
                stream,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
        }
        if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
            bail!("the decoder failed");
        }
        Ok((flags, time as f64 / UNITS, sample))
    }

    /// The next frame, or `None` at the end of the video. Frames stamped far outside the file's
    /// length are skipped.
    pub fn read_video(&mut self) -> Result<Option<VideoSample>> {
        loop {
            let (flags, pts, sample) = self.read(VIDEO)?;
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                // SAFETY: see `open`.
                unsafe { self.read_video_format()? };
            }
            if let (Some(sample), Some(format)) = (sample, self.video)
                && plausible_time(pts, self.duration)
            {
                return Ok(Some(VideoSample {
                    pts,
                    sample,
                    format,
                }));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    /// The next block of sound (interleaved, in [`Decoder::sound`]'s format), or `None` at the
    /// end. Blocks stamped far outside the file's length are skipped.
    pub fn read_sound(&mut self) -> Result<Option<(f64, Vec<f32>)>> {
        loop {
            let (flags, pts, sample) = self.read(SOUND)?;
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                // SAFETY: see `open`.
                unsafe { self.read_sound_format()? };
            }
            if let Some(sample) = sample
                && plausible_time(pts, self.duration)
            {
                return Ok(Some((pts, samples_of(&sample)?)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }

    /// Jumps to `seconds`. Decoding restarts at the key frame before it, so the first frames
    /// that follow can be earlier than asked for.
    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        let mut position = PROPVARIANT::default();
        // SAFETY: an integer PROPVARIANT, which owns nothing.
        unsafe {
            let inner = &mut *position.Anonymous.Anonymous;
            inner.vt = VT_I8;
            inner.Anonymous.hVal = (seconds.max(0.0) * UNITS) as i64;
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &position)
                .context("seek")?;
        }
        Ok(())
    }
}

fn samples_of(sample: &IMFSample) -> Result<Vec<f32>> {
    // SAFETY: the buffer is locked while its bytes are read and unlocked after.
    unsafe {
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut data = std::ptr::null_mut();
        let mut length = 0u32;
        buffer.Lock(&mut data, None, Some(&mut length))?;
        let bytes = std::slice::from_raw_parts(data, length as usize);
        let samples = bytes
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        buffer.Unlock()?;
        Ok(samples)
    }
}

impl VideoSample {
    /// The frame's pixels, cropped and turned as it should be seen.
    pub fn picture(&self) -> Result<ColorImage> {
        let VideoFormat {
            width,
            height,
            stride,
            layout,
        } = self.format;
        let row_bytes = width * 4;
        // SAFETY: the buffer stays locked while its rows are read; every row read lies inside it
        // (checked against its length when it is a plain buffer, as Media Foundation states it
        // for 2D buffers).
        unsafe {
            let buffer = if self.sample.GetBufferCount()? == 1 {
                self.sample.GetBufferByIndex(0)?
            } else {
                self.sample.ConvertToContiguousBuffer()?
            };
            if let Ok(plane) = buffer.cast::<IMF2DBuffer>() {
                let mut first = std::ptr::null_mut();
                let mut pitch = 0i32;
                plane.Lock2D(&mut first, &mut pitch)?;
                let pitch = pitch as isize;
                let image = if pitch.unsigned_abs() >= row_bytes {
                    Some(bgrx_image(&layout, |y| {
                        std::slice::from_raw_parts(first.offset(y as isize * pitch), row_bytes)
                    }))
                } else {
                    None
                };
                plane.Unlock2D()?;
                return image.context("video rows too short");
            }
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let pitch = if stride.unsigned_abs() >= row_bytes {
                stride
            } else {
                row_bytes as isize
            };
            let needed = pitch.unsigned_abs() * (height - 1) + row_bytes;
            let image = if (length as usize) >= needed {
                // Bottom-up frames start with the last row.
                let first = if pitch < 0 {
                    data.add(pitch.unsigned_abs() * (height - 1))
                } else {
                    data
                };
                Some(bgrx_image(&layout, |y| {
                    std::slice::from_raw_parts(first.offset(y as isize * pitch), row_bytes)
                }))
            } else {
                None
            };
            buffer.Unlock()?;
            image.context("video frame too short")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::playback::mf::{Decoder, Runtime};

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    /// Strength of `hz` in a mono signal (Goertzel), relative to its RMS.
    fn tone_strength(samples: &[f32], hz: f32, rate: u32) -> f32 {
        let k = 2.0 * (2.0 * std::f32::consts::PI * hz / rate as f32).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for sample in samples {
            let s0 = sample + k * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        let power = s1 * s1 + s2 * s2 - k * s1 * s2;
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        power.sqrt() / samples.len() as f32 / rms.max(1e-9)
    }

    #[test]
    fn decodes_frames_and_sound_of_an_h264_aac_file() {
        let _runtime = Runtime::start().unwrap();
        let mut decoder = Decoder::open(&fixture("tone.mp4"), [2048, 2048], Some(48_000)).unwrap();
        assert!(
            (decoder.duration() - 1.0).abs() < 0.1,
            "{}",
            decoder.duration()
        );
        // 160×90 is stored as 160×96 (whole macroblocks): the padding is cut.
        assert_eq!(decoder.shown_size(), Some([160, 90]));
        let format = decoder.sound().expect("sound");
        assert_eq!(format.rate, 48_000, "resampled from 44.1 kHz");
        assert_eq!(format.channels, 2);

        let mut frames = Vec::new();
        while let Some(sample) = decoder.read_video().unwrap() {
            frames.push((sample.pts, sample.picture().unwrap()));
        }
        assert!((24..=26).contains(&frames.len()), "{}", frames.len());
        assert!(frames.windows(2).all(|w| w[1].0 > w[0].0), "in order");
        let (_, picture) = &frames[12];
        assert_eq!(picture.resolution(), [160, 90]);
        // Left half red, right half blue (H.264 is not exact about colors).
        let left = picture.pixels()[45 * 160 + 20];
        let right = picture.pixels()[45 * 160 + 140];
        assert!(left.r() > 200 && left.b() < 60, "{left:?}");
        assert!(right.b() > 200 && right.r() < 60, "{right:?}");

        let mut sound = Vec::new();
        while let Some((_, block)) = decoder.read_sound().unwrap() {
            sound.extend(block);
        }
        let left: Vec<f32> = sound.iter().step_by(2).copied().collect();
        assert!(
            (46_000..=50_500).contains(&left.len()),
            "about a second: {}",
            left.len()
        );
        let middle = &left[4_800..43_200];
        assert!(tone_strength(middle, 440.0, 48_000) > 0.6, "a 440 Hz tone");
        assert!(tone_strength(middle, 1000.0, 48_000) < 0.05);
    }

    #[test]
    fn seeking_lands_before_the_target_and_decodes_on() {
        let _runtime = Runtime::start().unwrap();
        let mut decoder = Decoder::open(&fixture("tone.mp4"), [2048, 2048], None).unwrap();
        assert!(decoder.sound().is_none(), "sound left out");
        decoder.seek(0.6).unwrap();
        let first = decoder.read_video().unwrap().expect("a frame");
        assert!(first.pts <= 0.6 + 1e-3, "{}", first.pts);
        let mut last = first.pts;
        while let Some(sample) = decoder.read_video().unwrap() {
            last = sample.pts;
        }
        assert!(last > 0.9, "{last}");
    }

    #[test]
    fn frames_are_scaled_to_fit_and_turned_upright() {
        let _runtime = Runtime::start().unwrap();
        let mut small = Decoder::open(&fixture("tone.mp4"), [80, 80], None).unwrap();
        assert_eq!(small.shown_size(), Some([80, 46]));
        let picture = small.read_video().unwrap().unwrap().picture().unwrap();
        assert_eq!(picture.resolution(), [80, 46]);

        // Stored 160×90 (red left, blue right), marked to be shown turned a quarter
        // counter-clockwise: upright it is 90×160, red at the bottom.
        let mut turned = Decoder::open(&fixture("turned.mp4"), [2048, 2048], None).unwrap();
        assert_eq!(turned.shown_size(), Some([90, 160]));
        let picture = turned.read_video().unwrap().unwrap().picture().unwrap();
        assert_eq!(picture.resolution(), [90, 160]);
        let top = picture.pixels()[20 * 90 + 45];
        let bottom = picture.pixels()[140 * 90 + 45];
        assert!(top.b() > 200 && top.r() < 60, "{top:?}");
        assert!(bottom.r() > 200 && bottom.b() < 60, "{bottom:?}");
    }
}
