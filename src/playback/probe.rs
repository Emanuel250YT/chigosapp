//! What WhatsApp wants to know about a video sent as one: its length, its size as shown and a
//! small JPEG of an early frame, read with Media Foundation. Only H.264 pictures (with AAC sound,
//! or none) play on every phone; anything else is refused here and goes as a document.

use std::path::Path;

use anyhow::Result;

/// The longest side of the picture sent with a video, shown until it downloads.
// Video thumbnails are made with Media Foundation (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
const THUMBNAIL_SIDE: u32 = 160;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoFacts {
    pub seconds: u32,
    /// As shown, after turning (phones record sideways and say so).
    pub width: u32,
    pub height: u32,
    /// A JPEG of an early frame.
    pub thumbnail: Vec<u8>,
}

/// Reads a video's facts; fails when it cannot play as a WhatsApp video.
pub fn video_facts(path: &Path) -> Result<VideoFacts> {
    #[cfg(windows)]
    {
        windows_facts(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        anyhow::bail!("reading videos needs Windows")
    }
}

/// A still of a video's (or a GIF's) pictures a moment in, at most `side` pixels on its longer
/// side: lists show it for videos that came without a thumbnail. Any format Windows decodes,
/// unlike [`video_facts`].
pub fn poster(path: &Path, side: u32) -> Result<egui::ColorImage> {
    #[cfg(windows)]
    {
        use crate::playback::mf::{Decoder, Runtime};

        let _runtime = Runtime::start()?;
        let mut decoder = Decoder::open(path, [side, side], None)?;
        anyhow::ensure!(decoder.has_video(), "no pictures in this file");
        early_frame(&mut decoder)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, side);
        anyhow::bail!("reading videos needs Windows")
    }
}

/// A frame a moment in (the very first one is often black).
#[cfg(windows)]
fn early_frame(decoder: &mut crate::playback::mf::Decoder) -> Result<egui::ColorImage> {
    use anyhow::Context as _;

    let at = (decoder.duration() / 4.0).min(1.0);
    if at > 0.0 {
        decoder.seek(at)?;
    }
    let mut frame = None;
    // Seeking lands on the key frame before; a few seconds of small frames at most.
    for _ in 0..600 {
        let Some(sample) = decoder.read_video()? else {
            break;
        };
        let reached = sample.pts + 0.02 >= at;
        frame = Some(sample);
        if reached {
            break;
        }
    }
    frame.context("no frames in this video")?.picture()
}

#[cfg(windows)]
fn windows_facts(path: &Path) -> Result<VideoFacts> {
    use crate::playback::mf::{Decoder, Runtime};

    let _runtime = Runtime::start()?;
    let [width, height] = playable_size(path)?;
    let mut decoder = Decoder::open(path, [THUMBNAIL_SIDE, THUMBNAIL_SIDE], None)?;
    anyhow::ensure!(decoder.has_video(), "no pictures in this video");
    let duration = decoder.duration();
    let picture = early_frame(&mut decoder)?;
    Ok(VideoFacts {
        seconds: if duration > 0.0 {
            duration.round().max(1.0) as u32
        } else {
            0
        },
        width,
        height,
        thumbnail: jpeg(&picture)?,
    })
}

/// The file's own formats: H.264 pictures and AAC sound (or none) pass, and give the pictures'
/// size as shown.
#[cfg(windows)]
fn playable_size(path: &Path) -> Result<[u32; 2]> {
    use anyhow::{Context as _, ensure};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::core::HSTRING;

    use crate::playback::mf::{SOUND, VIDEO, aperture, unpack};

    // SAFETY: Media Foundation calls on interfaces made here, on this thread, which started it.
    unsafe {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 0)?;
        let attributes = attributes.context("attributes")?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)
            .context("open the video")?;
        let video = reader
            .GetNativeMediaType(VIDEO, 0)
            .context("no pictures in this file")?;
        ensure!(
            video.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_H264,
            "the pictures are not H.264"
        );
        if let Ok(sound) = reader.GetNativeMediaType(SOUND, 0) {
            ensure!(
                sound.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_AAC,
                "the sound is not AAC"
            );
        }
        let [stored_w, stored_h] = unpack(video.GetUINT64(&MF_MT_FRAME_SIZE)?);
        let [_, _, w, h] = aperture(&video, stored_w as usize, stored_h as usize);
        let turn = video.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0) % 360;
        let (w, h) = (w as u32, h as u32);
        Ok(if turn % 180 == 90 { [h, w] } else { [w, h] })
    }
}

#[cfg(windows)]
fn jpeg(picture: &egui::ColorImage) -> Result<Vec<u8>> {
    use anyhow::Context as _;

    let [w, h] = picture.resolution();
    let rgb: Vec<u8> = picture
        .pixels()
        .iter()
        .flat_map(|p| [p.r(), p.g(), p.b()])
        .collect();
    let image = image::RgbImage::from_raw(w as u32, h as u32, rgb).context("thumbnail")?;
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70).encode_image(&image)?;
    Ok(out.into_inner())
}

#[cfg(all(test, windows))]
mod tests {
    use std::path::PathBuf;

    use crate::playback::probe::video_facts;

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    #[test]
    fn an_h264_video_gives_its_length_size_and_a_thumbnail() {
        let facts = video_facts(&fixture("tone.mp4")).unwrap();
        assert_eq!(facts.seconds, 1);
        // Stored 160×96 (whole macroblocks); 160×90 is what is meant to be seen.
        assert_eq!((facts.width, facts.height), (160, 90));
        let thumbnail = image::load_from_memory(&facts.thumbnail).unwrap().to_rgb8();
        assert!(thumbnail.width() <= 160 && thumbnail.height() <= 160);
        assert_eq!(thumbnail.width() * 9, thumbnail.height() * 16, "same shape");
        // Red on the left, blue on the right.
        let y = thumbnail.height() / 2;
        let left = thumbnail.get_pixel(thumbnail.width() / 8, y);
        let right = thumbnail.get_pixel(thumbnail.width() * 7 / 8, y);
        assert!(left[0] > 180 && left[2] < 80, "{left:?}");
        assert!(right[2] > 180 && right[0] < 80, "{right:?}");
    }

    #[test]
    fn sideways_videos_report_their_upright_size() {
        let facts = video_facts(&fixture("turned.mp4")).unwrap();
        assert_eq!((facts.width, facts.height), (90, 160));
    }

    #[test]
    fn a_poster_is_a_small_still() {
        let still = super::poster(&fixture("tone.mp4"), 64).unwrap();
        let [w, h] = still.resolution();
        assert!(w <= 64 && h <= 64 && w > h, "{w}x{h}");
        assert!(super::poster(&fixture("voice.ogg"), 64).is_err());
    }

    #[test]
    fn what_is_not_a_video_is_refused() {
        assert!(video_facts(&fixture("voice.ogg")).is_err());
        assert!(video_facts(&fixture("missing.mp4")).is_err());
    }
}
