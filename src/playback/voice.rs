//! Voice notes and audio files, played inside their bubble. The file is decoded whole in the
//! background (WhatsApp's voice notes are Ogg Opus, decoded with libopus; other audio goes
//! through Media Foundation on Windows, symphonia's decoders elsewhere), then played through the
//! speakers.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::paths;

/// Decoded audio is kept at 24 kHz mono: plenty for voices, small in memory.
pub const RATE: u32 = 24_000;
/// Audio longer than this is cut (30 minutes, about 86 MB decoded).
const MAX_SAMPLES: usize = RATE as usize * 60 * 30;
/// Bigger files are not decoded for playing inside the app.
const MAX_FILE: u64 = 200 * 1024 * 1024;
/// An Ogg packet larger than this is not audio: drop it rather than keep growing it.
const MAX_PACKET: usize = 1024 * 1024;

#[derive(Default)]
struct State {
    pcm: Vec<i16>,
    loaded: bool,
    error: Option<String>,
    /// In samples of `pcm`, with a fraction for resampling.
    position: f64,
    playing: bool,
}

/// One audio message being played (or ready to).
pub struct Voice {
    shared: Arc<Mutex<State>>,
    _stream: Option<cpal::Stream>,
}

fn lock(shared: &Mutex<State>) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

impl Voice {
    /// Starts decoding `path` and plays it as soon as it is ready.
    pub fn open(ctx: &egui::Context, path: &Path) -> Self {
        let shared: Arc<Mutex<State>> = Arc::new(Mutex::new(State {
            playing: true,
            ..State::default()
        }));
        let spawned = {
            let (shared, path, ctx) = (shared.clone(), path.to_owned(), ctx.clone());
            std::thread::Builder::new()
                .name("voice-decode".into())
                .spawn(move || {
                    let decoded = decode(&path);
                    let mut state = lock(&shared);
                    match decoded {
                        Ok(pcm) => {
                            state.pcm = pcm;
                            state.loaded = true;
                        }
                        Err(error) => {
                            paths::debug_log(&format!("voice: {error:#}"));
                            state.error = Some(t!("This audio cannot be played.").to_owned());
                            state.playing = false;
                        }
                    }
                    drop(state);
                    ctx.request_repaint();
                })
        };
        if spawned.is_err() {
            lock(&shared).error = Some(t!("This audio cannot be played.").to_owned());
        }
        let stream = speakers(ctx.clone(), shared.clone())
            .inspect_err(|e| paths::debug_log(&format!("voice: speakers: {e}")))
            .ok();
        if stream.is_none() {
            lock(&shared).error = Some(t!("No speakers or headphones were found.").to_owned());
        }
        Self {
            shared,
            _stream: stream,
        }
    }

    pub fn toggle(&self) {
        let mut state = lock(&self.shared);
        if state.playing {
            state.playing = false;
        } else {
            if state.position as usize + 1 >= state.pcm.len() {
                state.position = 0.0;
            }
            state.playing = true;
        }
    }

    pub fn pause(&self) {
        lock(&self.shared).playing = false;
    }

    /// Jumps to `fraction` (0 to 1) of the audio.
    pub fn seek(&self, fraction: f32) {
        let mut state = lock(&self.shared);
        let len = state.pcm.len() as f64;
        state.position = (f64::from(fraction.clamp(0.0, 1.0)) * len).min(len);
    }

    pub fn playing(&self) -> bool {
        lock(&self.shared).playing
    }

    pub fn loaded(&self) -> bool {
        lock(&self.shared).loaded
    }

    pub fn error(&self) -> Option<String> {
        lock(&self.shared).error.clone()
    }

    /// How far it played, 0 to 1.
    pub fn progress(&self) -> f32 {
        let state = lock(&self.shared);
        if state.pcm.is_empty() {
            0.0
        } else {
            (state.position / state.pcm.len() as f64).clamp(0.0, 1.0) as f32
        }
    }

    /// Seconds played and in total.
    pub fn times(&self) -> (f64, f64) {
        let state = lock(&self.shared);
        let rate = f64::from(RATE);
        (state.position / rate, state.pcm.len() as f64 / rate)
    }
}

/// Plays `shared` on the default speakers, resampled to their rate.
fn speakers(ctx: egui::Context, shared: Arc<Mutex<State>>) -> Result<cpal::Stream, String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("no output device")?;
    let supported = device.default_output_config().map_err(|e| e.to_string())?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = usize::from(config.channels.max(1));
    let step = f64::from(RATE) / f64::from(config.sample_rate.max(1));
    let fill = move |out: &mut dyn FnMut(usize, f32), frames: usize| {
        let mut state = lock(&shared);
        for frame in 0..frames {
            let mut value = 0.0;
            if state.playing && state.loaded {
                let index = state.position as usize;
                if index + 1 < state.pcm.len() {
                    let fraction = (state.position - index as f64) as f32;
                    let (a, b) = (f32::from(state.pcm[index]), f32::from(state.pcm[index + 1]));
                    value = (a + (b - a) * fraction) / 32_768.0;
                    state.position += step;
                } else {
                    // The end: back to the start, paused, like on the phone.
                    state.playing = false;
                    state.position = 0.0;
                    ctx.request_repaint();
                }
            }
            out(frame, value);
        }
    };
    let error = |e: cpal::Error| paths::debug_log(&format!("voice: speaker error: {e}"));
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                fill(
                    &mut |frame, v| data[frame * channels..(frame + 1) * channels].fill(v),
                    frames,
                );
            },
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                let frames = data.len() / channels;
                fill(
                    &mut |frame, v| {
                        data[frame * channels..(frame + 1) * channels]
                            .fill((v.clamp(-1.0, 1.0) * 32_767.0) as i16)
                    },
                    frames,
                );
            },
            error,
            None,
        ),
        other => return Err(format!("speaker format {other:?} is not supported")),
    }
    .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Any audio file as [`RATE`] mono samples: Ogg Opus here, the rest in [`other_audio`].
pub(crate) fn decode(path: &Path) -> Result<Vec<i16>> {
    let size = std::fs::metadata(path).context("audio file")?.len();
    if size > MAX_FILE {
        bail!("audio file too big ({size} bytes)");
    }
    let mut magic = [0u8; 4];
    {
        use std::io::Read;
        let mut file = std::fs::File::open(path).context("open audio")?;
        let _ = file.read(&mut magic);
    }
    if &magic == b"OggS" {
        ogg_opus(&std::fs::read(path).context("read audio")?)
    } else {
        other_audio(path)
    }
}

/// Any other audio (MP3, AAC/M4A, WAV...): Windows' own decoders there, symphonia's elsewhere.
fn other_audio(path: &Path) -> Result<Vec<i16>> {
    #[cfg(windows)]
    {
        media_foundation(path)
    }
    #[cfg(not(windows))]
    {
        symphonia(path)
    }
}

/// Decodes the first Opus stream of an Ogg file to [`RATE`] mono.
pub(crate) fn ogg_opus(data: &[u8]) -> Result<Vec<i16>> {
    let mut packets = OggPackets::new(data);
    let head = packets.next().context("empty audio file")?;
    if !head.starts_with(b"OpusHead") || head.len() < 19 {
        bail!("not an Opus stream");
    }
    // Encoder delay to drop, counted at 48 kHz.
    let pre_skip = usize::from(u16::from_le_bytes([head[10], head[11]])) * RATE as usize / 48_000;
    let _tags = packets.next();
    let mut decoder = opus::Decoder::new(RATE, opus::Channels::Mono).context("opus decoder")?;
    let mut frame = vec![0i16; RATE as usize * 120 / 1000];
    let mut pcm = Vec::new();
    for packet in packets {
        if packet.is_empty() {
            continue;
        }
        // A damaged packet costs its own few milliseconds, not the whole note.
        if let Ok(count) = decoder.decode(&packet, &mut frame, false) {
            pcm.extend_from_slice(&frame[..count.min(frame.len())]);
        }
        if pcm.len() >= MAX_SAMPLES {
            pcm.truncate(MAX_SAMPLES);
            break;
        }
    }
    pcm.drain(..pre_skip.min(pcm.len()));
    Ok(pcm)
}

/// The packets of an Ogg file's first logical stream.
struct OggPackets<'a> {
    data: &'a [u8],
    at: usize,
    serial: Option<u32>,
    partial: Vec<u8>,
    ready: VecDeque<Vec<u8>>,
}

impl<'a> OggPackets<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            serial: None,
            partial: Vec::new(),
            ready: VecDeque::new(),
        }
    }

    /// Reads one page into `ready`; false at the end of the data.
    fn page(&mut self) -> bool {
        let data = self.data;
        // Find the next page start (skipping junk between pages).
        let Some(offset) = data
            .get(self.at..)
            .and_then(|rest| rest.windows(4).position(|w| w == b"OggS"))
        else {
            return false;
        };
        let start = self.at + offset;
        let Some(header) = data.get(start..start + 27) else {
            return false;
        };
        let continued = header[5] & 1 != 0;
        let serial = u32::from_le_bytes([header[14], header[15], header[16], header[17]]);
        let segments = usize::from(header[26]);
        let Some(table) = data.get(start + 27..start + 27 + segments) else {
            return false;
        };
        let body_start = start + 27 + segments;
        let body_len: usize = table.iter().map(|s| usize::from(*s)).sum();
        let Some(body) = data.get(body_start..body_start + body_len) else {
            return false;
        };
        self.at = body_start + body_len;
        if *self.serial.get_or_insert(serial) != serial {
            return true;
        }
        if !continued {
            // A packet whose rest never came is dropped.
            self.partial.clear();
        }
        let mut offset = 0;
        for &lacing in table {
            let lacing = usize::from(lacing);
            if self.partial.len() + lacing <= MAX_PACKET {
                self.partial
                    .extend_from_slice(&body[offset..offset + lacing]);
            } else {
                self.partial.clear();
            }
            offset += lacing;
            if lacing < 255 {
                self.ready.push_back(std::mem::take(&mut self.partial));
            }
        }
        true
    }
}

impl Iterator for OggPackets<'_> {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        loop {
            if let Some(packet) = self.ready.pop_front() {
                return Some(packet);
            }
            if !self.page() {
                return None;
            }
        }
    }
}

/// Any other audio (MP3, AAC/M4A, WAV...) through Windows' own decoders, mixed to mono.
#[cfg(windows)]
fn media_foundation(path: &Path) -> Result<Vec<i16>> {
    let _runtime = crate::playback::mf::Runtime::start()?;
    let mut decoder = crate::playback::mf::Decoder::open(path, [16, 16], Some(RATE))?;
    let format = decoder.sound().context("no sound in this file")?;
    let channels = format.channels.max(1);
    let mut mono = Vec::new();
    while let Some((_, samples)) = decoder.read_sound()? {
        for frame in samples.chunks(channels) {
            let value = frame.iter().sum::<f32>() / frame.len() as f32;
            mono.push(value);
        }
        if mono.len() >= MAX_SAMPLES {
            mono.truncate(MAX_SAMPLES);
            break;
        }
    }
    // The decoder was asked for RATE; convert if it gave something else.
    let mono = if format.rate == RATE || format.rate == 0 {
        mono
    } else {
        let step = f64::from(format.rate) / f64::from(RATE);
        let count = ((mono.len() as f64) / step) as usize;
        (0..count.min(MAX_SAMPLES))
            .map(|i| mono[((i as f64 * step) as usize).min(mono.len() - 1)])
            .collect()
    };
    Ok(mono
        .into_iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0) as i16)
        .collect())
}

/// MP3, AAC (also in M4A and MP4 files) and WAV with symphonia's pure-Rust decoders, mixed to
/// mono and brought to [`RATE`].
#[cfg(not(windows))]
fn symphonia(path: &Path) -> Result<Vec<i16>> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let file = std::fs::File::open(path).context("open audio")?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(extension);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .context("unknown audio format")?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .context("no sound in this file")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("no decoder for this audio")?;
    let mut rate = track.codec_params.sample_rate.unwrap_or(RATE).max(1);
    let mut mono: Vec<f32> = Vec::new();
    let mut buffer: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // The end of the file.
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                break;
            }
            Err(Error::ResetRequired) => break,
            Err(error) => return Err(error).context("read audio"),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet is skipped, as players do.
            Err(Error::DecodeError(_)) => continue,
            Err(error) => return Err(error).context("decode audio"),
        };
        let spec = *decoded.spec();
        rate = spec.rate.max(1);
        let channels = spec.channels.count().max(1);
        let needed = decoded.capacity() * channels;
        let samples = match &mut buffer {
            Some(samples) if samples.capacity() >= needed => samples,
            _ => buffer.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks(channels) {
            mono.push(frame.iter().sum::<f32>() / frame.len() as f32);
        }
        // As long as MAX_SAMPLES at RATE.
        let most = (MAX_SAMPLES as u64 * u64::from(rate) / u64::from(RATE)) as usize;
        if mono.len() >= most {
            mono.truncate(most);
            break;
        }
    }
    if mono.is_empty() {
        bail!("no sound in this file");
    }
    // To RATE, between neighbouring samples.
    let step = f64::from(rate) / f64::from(RATE);
    let count = ((mono.len() as f64 / step) as usize).min(MAX_SAMPLES);
    Ok((0..count)
        .map(|i| {
            let at = i as f64 * step;
            let index = at as usize;
            let next = mono[(index + 1).min(mono.len() - 1)];
            let value = mono[index] + (next - mono[index]) * (at - index as f64) as f32;
            (value.clamp(-1.0, 1.0) * 32_767.0) as i16
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use crate::playback::voice::*;

    /// An Ogg page holding `packets` (each under 255 bytes) for stream `serial`.
    fn page(serial: u32, continued: bool, packets: &[&[u8]]) -> Vec<u8> {
        let mut out = b"OggS".to_vec();
        out.push(0);
        out.push(u8::from(continued));
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&serial.to_le_bytes());
        out.extend_from_slice(&[0; 8]);
        out.push(packets.len() as u8);
        for packet in packets {
            out.push(packet.len() as u8);
        }
        for packet in packets {
            out.extend_from_slice(packet);
        }
        out
    }

    #[test]
    fn ogg_packets_come_out_of_one_stream() {
        let mut file = page(7, false, &[b"OpusHead....", b"OpusTags"]);
        file.extend(page(9, false, &[b"other stream"]));
        file.extend(b"junk");
        file.extend(page(7, false, &[b"audio"]));
        let packets: Vec<Vec<u8>> = OggPackets::new(&file).collect();
        assert_eq!(
            packets,
            vec![
                b"OpusHead....".to_vec(),
                b"OpusTags".to_vec(),
                b"audio".to_vec()
            ]
        );
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn a_voice_note_made_by_ffmpeg_decodes() {
        // One second of a 440 Hz tone, Ogg Opus mono like WhatsApp's voice notes.
        let pcm = decode(&fixture("voice.ogg")).unwrap();
        let seconds = pcm.len() as f64 / f64::from(RATE);
        assert!((seconds - 1.0).abs() < 0.03, "{seconds}");
        // 220 rising zero crossings in the middle half second: it is the 440 Hz tone.
        let middle = &pcm[RATE as usize / 4..RATE as usize * 3 / 4];
        let rising = middle.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
        assert!((215..=225).contains(&rising), "{rising}");
    }

    /// AAC in an MP4 file: Media Foundation on Windows, symphonia elsewhere.
    #[test]
    fn other_audio_goes_through_media_foundation() {
        let pcm = decode(&fixture("tone.mp4")).unwrap();
        let seconds = pcm.len() as f64 / f64::from(RATE);
        assert!((seconds - 1.0).abs() < 0.1, "{seconds}");
        assert!(pcm.iter().any(|s| s.unsigned_abs() > 1_000));
    }

    #[test]
    fn truncated_ogg_files_end_cleanly() {
        let mut file = page(1, false, &[b"OpusHead"]);
        file.truncate(file.len() - 3);
        assert_eq!(OggPackets::new(&file).count(), 0);
        assert!(ogg_opus(b"OggS").is_err());
        assert!(ogg_opus(b"").is_err());
    }

    #[test]
    fn a_real_opus_stream_decodes() {
        // Encode a short tone with libopus and wrap it as WhatsApp does.
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let tone: Vec<i16> = (0..960)
            .map(|i| ((i as f32 * 0.1).sin() * 8_000.0) as i16)
            .collect();
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, 1, 0x38, 0x01, 0x80, 0xbb, 0, 0, 0, 0, 0]);
        let mut packets: Vec<Vec<u8>> = vec![head, b"OpusTags".to_vec()];
        for _ in 0..50 {
            let mut packet = vec![0u8; 250];
            let len = encoder.encode(&tone, &mut packet).unwrap();
            packet.truncate(len);
            packets.push(packet);
        }
        let refs: Vec<&[u8]> = packets.iter().map(Vec::as_slice).collect();
        let file = page(3, false, &refs);
        let pcm = ogg_opus(&file).unwrap();
        // 50 packets of 20 ms = 1 s, minus the 312-sample (48 kHz) pre-skip.
        assert_eq!(pcm.len(), RATE as usize - 312 / 2);
        assert!(pcm.iter().any(|s| s.unsigned_abs() > 1_000));
    }
}
