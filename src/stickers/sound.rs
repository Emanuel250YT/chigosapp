//! A sticker's sound: a clip of any audio file encoded as Ogg Opus, the format WhatsApp's own
//! sound stickers and voice notes use (mono, 20 ms packets), with the waveform it draws.

use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};

use crate::playback::voice::RATE;

/// The longest sound a sticker gets: WhatsApp's own editor trims sounds to 10 seconds.
pub const MAX_SECONDS: f32 = 10.0;
/// The shortest clip worth sending.
pub const MIN_SECONDS: f32 = 0.5;
/// Opus bitrate: speech and short music bits stay clear, and 10 seconds weigh about 40 KB.
const BITRATE: i32 = 32_000;
/// Voice messages: tuned for speech, about 180 KB a minute (WhatsApp's own are smaller still).
const VOICE_BITRATE: i32 = 24_000;
/// 20 ms packets at [`RATE`].
const FRAME: usize = RATE as usize / 50;
/// Opus counts granule positions and the pre-skip at 48 kHz, whatever the input rate.
const OPUS_RATE: u64 = 48_000;
/// How many bars the waveform has, as WhatsApp sends them.
pub const WAVEFORM_BARS: usize = 64;

/// A whole audio file, decoded once so the clip can be moved around it.
#[derive(Clone)]
pub struct Decoded {
    /// [`RATE`] mono samples.
    pub samples: Vec<i16>,
}

impl Decoded {
    /// Decodes any audio file the app plays: Ogg Opus here, MP3/M4A/WAV through Windows.
    pub fn open(path: &Path) -> Result<Self> {
        let samples = crate::playback::voice::decode(path)?;
        if samples.is_empty() {
            bail!("no sound in this file");
        }
        Ok(Self { samples })
    }

    pub fn seconds(&self) -> f32 {
        self.samples.len() as f32 / RATE as f32
    }

    /// The samples from `start` for `length` seconds, faded in and out over a few milliseconds so
    /// the cut does not click.
    pub fn clip(&self, start: f32, length: f32) -> Vec<i16> {
        let length = length.clamp(MIN_SECONDS, MAX_SECONDS);
        let from = ((start.max(0.0) * RATE as f32) as usize).min(self.samples.len());
        let to = (from + (length * RATE as f32) as usize).min(self.samples.len());
        let mut clip = self.samples[from..to].to_vec();
        let fade = (RATE as usize / 100).min(clip.len() / 2);
        let len = clip.len();
        for i in 0..fade {
            let gain = i as f32 / fade as f32;
            clip[i] = (f32::from(clip[i]) * gain) as i16;
            clip[len - 1 - i] = (f32::from(clip[len - 1 - i]) * gain) as i16;
        }
        clip
    }
}

/// A sound ready to upload.
#[derive(Clone, Debug, PartialEq)]
pub struct Encoded {
    pub ogg: Vec<u8>,
    /// Whole seconds, at least 1, as the audio message carries them.
    pub seconds: u32,
    pub waveform: Vec<u8>,
}

/// Encodes [`RATE`] mono samples as an Ogg Opus file.
pub fn encode(samples: &[i16]) -> Result<Encoded> {
    encode_as(samples, opus::Application::Audio, BITRATE)
}

/// Encodes a recorded voice message ([`RATE`] mono samples) as Ogg Opus, tuned for speech.
pub fn encode_voice(samples: &[i16]) -> Result<Encoded> {
    encode_as(samples, opus::Application::Voip, VOICE_BITRATE)
}

fn encode_as(samples: &[i16], application: opus::Application, bitrate: i32) -> Result<Encoded> {
    ensure!(!samples.is_empty(), "the sound is empty");
    let mut encoder =
        opus::Encoder::new(RATE, opus::Channels::Mono, application).context("opus encoder")?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(bitrate))
        .context("opus bitrate")?;
    let lookahead = encoder.get_lookahead().unwrap_or(0).max(0) as usize;
    let pre_skip = lookahead as u64 * OPUS_RATE / u64::from(RATE);

    // The encoder hands each sample out `lookahead` samples late: keep feeding silence until the
    // last real one is out.
    let needed = samples.len() + lookahead;
    let frames = needed.div_ceil(FRAME);
    let mut packets = Vec::with_capacity(frames);
    let mut frame = vec![0i16; FRAME];
    for index in 0..frames {
        frame.fill(0);
        let from = (index * FRAME).min(samples.len());
        let to = ((index + 1) * FRAME).min(samples.len());
        frame[..to - from].copy_from_slice(&samples[from..to]);
        packets.push(encoder.encode_vec(&frame, 4000).context("opus encode")?);
    }

    let mut ogg = OggWriter::new(0x5354_4b52);
    ogg.page(&[&opus_head(pre_skip as u16)], 0, HEADER_BOS);
    ogg.page(&[&opus_tags()], 0, 0);
    // The last page's position marks where the real sound ends, so players trim the padding.
    let end = pre_skip + samples.len() as u64 * OPUS_RATE / u64::from(RATE);
    let per_packet = FRAME as u64 * OPUS_RATE / u64::from(RATE);
    let mut granule = 0u64;
    // About one second per page.
    let chunks: Vec<&[Vec<u8>]> = packets.chunks(50).collect();
    for (index, chunk) in chunks.iter().enumerate() {
        granule += per_packet * chunk.len() as u64;
        let last = index + 1 == chunks.len();
        let slices: Vec<&[u8]> = chunk.iter().map(Vec::as_slice).collect();
        let position = if last { end.min(granule) } else { granule };
        ogg.page(&slices, position, if last { HEADER_EOS } else { 0 });
    }
    let seconds = (samples.len() as f32 / RATE as f32).round().max(1.0) as u32;
    Ok(Encoded {
        ogg: ogg.finish(),
        seconds,
        waveform: waveform(samples),
    })
}

/// The identification header (RFC 7845 section 5.1): one channel, no gain, mapping family 0.
fn opus_head(pre_skip: u16) -> Vec<u8> {
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1);
    head.push(1);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes());
    head.push(0);
    head
}

/// The comment header: who made it, and no tags.
fn opus_tags() -> Vec<u8> {
    let vendor = b"chigosapp";
    let mut tags = Vec::new();
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    tags.extend_from_slice(vendor);
    tags.extend_from_slice(&0u32.to_le_bytes());
    tags
}

const HEADER_BOS: u8 = 0x02;
const HEADER_EOS: u8 = 0x04;

/// Writes one logical Ogg stream, page by page (RFC 3533).
struct OggWriter {
    serial: u32,
    sequence: u32,
    out: Vec<u8>,
}

impl OggWriter {
    fn new(serial: u32) -> Self {
        Self {
            serial,
            sequence: 0,
            out: Vec::new(),
        }
    }

    /// A page holding these whole packets. Each packet is laced in 255-byte segments; a page has
    /// at most 255 segments, which 50 Opus packets of this bitrate never reach.
    fn page(&mut self, packets: &[&[u8]], granule: u64, flags: u8) {
        let mut lacing = Vec::new();
        for packet in packets {
            let mut left = packet.len();
            while left >= 255 {
                lacing.push(255u8);
                left -= 255;
            }
            lacing.push(left as u8);
        }
        debug_assert!(lacing.len() <= 255, "too many segments for one page");
        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0);
        self.out.push(flags);
        self.out.extend_from_slice(&granule.to_le_bytes());
        self.out.extend_from_slice(&self.serial.to_le_bytes());
        self.out.extend_from_slice(&self.sequence.to_le_bytes());
        self.out.extend_from_slice(&[0; 4]);
        self.out.push(lacing.len() as u8);
        self.out.extend_from_slice(&lacing);
        for packet in packets {
            self.out.extend_from_slice(packet);
        }
        let crc = ogg_crc(&self.out[start..]);
        self.out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
        self.sequence += 1;
    }

    fn finish(self) -> Vec<u8> {
        self.out
    }
}

/// Ogg's page checksum: CRC-32 with polynomial 0x04C11DB7, no reflection, starting from 0.
fn ogg_crc(data: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &byte in data {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = if crc & 0x8000_0000 != 0 {
                (crc << 1) ^ 0x04C1_1DB7
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// 64 levels from 0 to 100 (the loudest part is 100), as WhatsApp draws a voice note.
pub fn waveform(samples: &[i16]) -> Vec<u8> {
    if samples.is_empty() {
        return vec![0; WAVEFORM_BARS];
    }
    let levels: Vec<f32> = (0..WAVEFORM_BARS)
        .map(|bar| {
            let from = bar * samples.len() / WAVEFORM_BARS;
            let to = ((bar + 1) * samples.len() / WAVEFORM_BARS).max(from + 1);
            let part = &samples[from..to.min(samples.len())];
            let sum: f64 = part.iter().map(|s| f64::from(*s).powi(2)).sum();
            (sum / part.len().max(1) as f64).sqrt() as f32
        })
        .collect();
    let loudest = levels.iter().copied().fold(0.0f32, f32::max);
    levels
        .iter()
        .map(|level| {
            if loudest <= 0.0 {
                0
            } else {
                (level / loudest * 100.0).round().clamp(0.0, 100.0) as u8
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f32) -> Vec<i16> {
        let count = (seconds * RATE as f32) as usize;
        (0..count)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                ((t * 440.0 * std::f32::consts::TAU).sin() * 12_000.0) as i16
            })
            .collect()
    }

    #[test]
    fn the_ogg_crc_matches_the_reference() {
        // The CRC of the ASCII digits "123456789" with Ogg's parameters (CRC-32/MPEG-2 without
        // the initial value and final inversion: the "CRC-32/OGG" check value).
        assert_eq!(ogg_crc(b"123456789"), 0x89A1_897F);
    }

    #[test]
    fn an_encoded_clip_decodes_back_to_its_length() {
        let samples = tone(2.3);
        let encoded = encode(&samples).unwrap();
        assert!(encoded.ogg.starts_with(b"OggS"));
        assert_eq!(encoded.seconds, 2);
        assert_eq!(encoded.waveform.len(), WAVEFORM_BARS);
        assert_eq!(encoded.waveform.iter().copied().max(), Some(100));
        // 32 kbit/s for 2.3 s, plus the headers.
        assert!(encoded.ogg.len() < 16 * 1024, "{} bytes", encoded.ogg.len());

        let decoded = crate::playback::voice::ogg_opus(&encoded.ogg).unwrap();
        // The decoder drops the pre-skip; the padding after the end is at most one packet.
        let diff = decoded.len().abs_diff(samples.len());
        assert!(
            diff <= FRAME,
            "{} decoded vs {}",
            decoded.len(),
            samples.len()
        );
        // And it is the same tone, not silence.
        let energy: f64 =
            decoded.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / decoded.len() as f64;
        assert!(energy.sqrt() > 4000.0, "rms {}", energy.sqrt());
    }

    #[test]
    fn pages_are_well_formed() {
        let encoded = encode(&tone(3.0)).unwrap();
        let data = &encoded.ogg;
        let mut at = 0;
        let mut sequence = 0;
        let mut flags = Vec::new();
        while at < data.len() {
            assert_eq!(&data[at..at + 4], b"OggS");
            let segments = usize::from(data[at + 26]);
            let body: usize = data[at + 27..at + 27 + segments]
                .iter()
                .map(|s| usize::from(*s))
                .sum();
            let end = at + 27 + segments + body;
            let mut page = data[at..end].to_vec();
            let stored = u32::from_le_bytes([page[22], page[23], page[24], page[25]]);
            page[22..26].fill(0);
            assert_eq!(ogg_crc(&page), stored, "page {sequence} checksum");
            assert_eq!(
                u32::from_le_bytes([data[at + 18], data[at + 19], data[at + 20], data[at + 21]]),
                sequence
            );
            flags.push(data[at + 5]);
            sequence += 1;
            at = end;
        }
        assert_eq!(flags.first(), Some(&HEADER_BOS));
        assert_eq!(flags.last(), Some(&HEADER_EOS));
        assert!(sequence >= 4, "headers on their own pages, then the audio");
    }

    #[test]
    fn clips_are_capped_and_faded() {
        let decoded = Decoded {
            samples: vec![10_000; RATE as usize * 30],
        };
        let clip = decoded.clip(5.0, 25.0);
        assert_eq!(clip.len(), (MAX_SECONDS * RATE as f32) as usize);
        assert_eq!(clip[0], 0);
        assert_eq!(*clip.last().unwrap(), 0);
        assert_eq!(clip[clip.len() / 2], 10_000);
        // A start past the end leaves what is there.
        assert!(decoded.clip(29.8, 5.0).len() <= RATE as usize / 4);
    }

    #[test]
    fn silence_has_a_flat_waveform() {
        assert_eq!(waveform(&[0; 1000]), vec![0; WAVEFORM_BARS]);
        assert_eq!(waveform(&[]), vec![0; WAVEFORM_BARS]);
    }
}
