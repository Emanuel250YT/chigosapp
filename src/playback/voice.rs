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
    pcm: Arc<[i16]>,
    loaded: bool,
    error: Option<String>,
    /// In samples of `pcm`, with a fraction for resampling, whatever the speed.
    position: f64,
    playing: bool,
    /// It played to its end, and was not started again.
    ended: bool,
    /// How fast it plays (1, 1.5 or 2; 0 counts as 1).
    speed: f32,
    /// `pcm` stretched to a speed at the same pitch, once made (see `crate::playback::stretch`):
    /// until then it plays at its own speed.
    fast: Option<(f32, Vec<i16>)>,
    /// The speed being stretched to, on a thread of its own.
    stretching: Option<f32>,
}

impl State {
    fn speed(&self) -> f32 {
        if self.speed > 1.0 { self.speed } else { 1.0 }
    }

    /// The stretched samples for the speed asked for, when they are ready.
    fn fast(&self) -> Option<(f32, &[i16])> {
        self.fast
            .as_ref()
            .filter(|(speed, _)| *speed == self.speed())
            .map(|(speed, pcm)| (*speed, pcm.as_slice()))
    }

    /// Keeps `pcm`, just stretched to `speed`, unless the audio for the speed asked for now is
    /// already here: a stretch for an earlier speed may finish after it.
    fn stretched(&mut self, speed: f32, pcm: Vec<i16>) {
        if self.stretching == Some(speed) {
            self.stretching = None;
        }
        if self.fast().is_none() {
            self.fast = Some((speed, pcm));
        }
    }
}

/// Starts stretching the audio to the speed asked for, unless it is ready or on its way.
fn stretch_for_speed(shared: &Arc<Mutex<State>>) {
    let mut state = lock(shared);
    let speed = state.speed();
    if !state.loaded || speed <= 1.0 || state.fast().is_some() || state.stretching == Some(speed) {
        return;
    }
    state.stretching = Some(speed);
    let pcm = state.pcm.clone();
    drop(state);
    let shared_for_thread = shared.clone();
    let spawned = std::thread::Builder::new()
        .name("voice-stretch".into())
        .spawn(move || {
            let fast = crate::playback::stretch::stretch(&pcm, speed);
            lock(&shared_for_thread).stretched(speed, fast);
        });
    if spawned.is_err() {
        lock(shared).stretching = None;
    }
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
    /// `seconds` of silence, decoded and playing, that no speaker takes: its position stays.
    #[cfg(test)]
    pub fn silent(seconds: u32) -> Self {
        Self {
            shared: Arc::new(Mutex::new(State {
                pcm: vec![0; (RATE * seconds) as usize].into(),
                loaded: true,
                playing: true,
                ..State::default()
            })),
            _stream: None,
        }
    }

    /// As when the speakers reach the end.
    #[cfg(test)]
    pub fn finish(&self) {
        let mut state = lock(&self.shared);
        state.playing = false;
        state.ended = true;
        state.position = 0.0;
    }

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
                            state.pcm = pcm.into();
                            state.loaded = true;
                        }
                        Err(error) => {
                            paths::debug_log(&format!("voice: {error:#}"));
                            state.error = Some(t!("This audio cannot be played.").to_owned());
                            state.playing = false;
                        }
                    }
                    drop(state);
                    // A speed picked before it was decoded.
                    stretch_for_speed(&shared);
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
            state.ended = false;
        }
    }

    pub fn pause(&self) {
        lock(&self.shared).playing = false;
    }

    /// Plays at `speed` (1, 1.5 or 2) from now on, at the same pitch: the faster audio is made
    /// in the background, and it goes on at the old speed until that is ready.
    pub fn set_speed(&self, speed: f32) {
        lock(&self.shared).speed = speed;
        stretch_for_speed(&self.shared);
    }

    /// Jumps to `fraction` (0 to 1) of the audio.
    pub fn seek(&self, fraction: f32) {
        let mut state = lock(&self.shared);
        let len = state.pcm.len() as f64;
        state.position = (f64::from(fraction.clamp(0.0, 1.0)) * len).min(len);
        state.ended = false;
    }

    pub fn playing(&self) -> bool {
        lock(&self.shared).playing
    }

    /// Whether it played to its end.
    pub fn ended(&self) -> bool {
        lock(&self.shared).ended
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
                // Faster audio is read where the position falls in it; the position stays in
                // the original's samples, so seeking and the time shown never change.
                let (speed, sample) = {
                    let (speed, samples): (f64, &[i16]) = match state.fast() {
                        Some((speed, fast)) => (f64::from(speed), fast),
                        None => (1.0, &state.pcm),
                    };
                    let at = state.position / speed;
                    let index = at as usize;
                    let sample = (index + 1 < samples.len()).then(|| {
                        let fraction = (at - index as f64) as f32;
                        let (a, b) = (f32::from(samples[index]), f32::from(samples[index + 1]));
                        (a + (b - a) * fraction) / 32_768.0
                    });
                    (speed, sample)
                };
                if let Some(sample) = sample {
                    value = sample;
                    state.position += step * speed;
                } else {
                    // The end: back to the start, paused, like on the phone.
                    state.playing = false;
                    state.ended = true;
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
        // Voice notes are Opus; an Ogg file sent as a document may be Vorbis, which only the
        // other decoders might read.
        ogg_opus(&std::fs::read(path).context("read audio")?)
            .or_else(|opus| other_audio(path).map_err(|_| opus))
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
/// mono and brought to [`RATE`] as they decode, so what is kept never depends on the rate the
/// file states.
#[cfg(not(windows))]
fn symphonia(path: &Path) -> Result<Vec<i16>> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
    use symphonia::core::errors::Error;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    use crate::playback::sound::{MAX_CHANNELS, RATES, plausible_format};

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
    // A rate or channel count no recording uses comes from a broken or hostile header: refuse
    // it before decoding anything (every decoded block is checked again below).
    let params = &track.codec_params;
    if params
        .sample_rate
        .is_some_and(|rate| !RATES.contains(&rate))
    {
        bail!("unsupported audio sample rate");
    }
    if params
        .channels
        .is_some_and(|channels| channels.count() > MAX_CHANNELS)
    {
        bail!("too many audio channels");
    }
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .context("no decoder for this audio")?;
    let mut output: Option<ToRate> = None;
    let mut buffer: Option<SampleBuffer<f32>> = None;
    // The output has a fixed ceiling (MAX_SAMPLES at RATE), checked before every block.
    while !output.as_ref().is_some_and(ToRate::full) {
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
        let channels = spec.channels.count();
        if !plausible_format(spec.rate, channels) {
            bail!("unsupported audio format");
        }
        let to_rate = output.get_or_insert_with(|| ToRate::new(spec.rate));
        // A stream switching rate midway is damaged: keep what came before.
        if to_rate.from != spec.rate {
            break;
        }
        let needed = decoded.capacity() * channels;
        let samples = match &mut buffer {
            Some(samples) if samples.capacity() >= needed => samples,
            _ => buffer.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
        };
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks(channels) {
            to_rate.push(frame.iter().sum::<f32>() / frame.len() as f32);
        }
    }
    match output {
        Some(output) if !output.pcm.is_empty() => Ok(output.pcm),
        _ => bail!("no sound in this file"),
    }
}

/// Brings mono samples at `from` Hz to [`RATE`], between neighbouring samples, one sample at a
/// time; it keeps at most [`MAX_SAMPLES`], whatever `from` is.
#[cfg(not(windows))]
struct ToRate {
    from: u32,
    /// Input samples per output sample.
    step: f64,
    /// How many input samples came so far.
    taken: u64,
    /// The input sample before the next one.
    last: f32,
    pcm: Vec<i16>,
}

#[cfg(not(windows))]
impl ToRate {
    fn new(from: u32) -> Self {
        Self {
            from,
            step: f64::from(from) / f64::from(RATE),
            taken: 0,
            last: 0.0,
            pcm: Vec::new(),
        }
    }

    fn full(&self) -> bool {
        self.pcm.len() >= MAX_SAMPLES
    }

    fn push(&mut self, sample: f32) {
        let index = self.taken as f64;
        // The first sample stands alone; any other is joined to the one before it.
        let last = if self.taken == 0 { sample } else { self.last };
        loop {
            // Computed from the count (not summed) so the position does not drift.
            let at = self.pcm.len() as f64 * self.step;
            if at > index || self.full() {
                break;
            }
            // Earlier output samples took every position up to the previous input sample, so
            // `at` lies between it (index - 1) and this one.
            let along = (at - (index - 1.0)) as f32;
            let value = last + (sample - last) * along;
            self.pcm.push((value.clamp(-1.0, 1.0) * 32_767.0) as i16);
        }
        self.last = sample;
        self.taken += 1;
    }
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
    fn a_late_stretch_does_not_replace_the_current_speed() {
        // 1x, 1.5x, 2x in quick clicks; 2x is ready first.
        let mut state = State {
            speed: 2.0,
            stretching: Some(2.0),
            ..State::default()
        };
        state.stretched(2.0, vec![2]);
        state.stretched(1.5, vec![1]);
        assert_eq!(state.fast(), Some((2.0, &[2i16][..])));
        // In the other order the current speed still arrives.
        let mut state = State {
            speed: 2.0,
            stretching: Some(2.0),
            ..State::default()
        };
        state.stretched(1.5, vec![1]);
        assert_eq!(state.fast(), None);
        assert_eq!(state.stretching, Some(2.0));
        state.stretched(2.0, vec![2]);
        assert_eq!(state.fast(), Some((2.0, &[2i16][..])));
        assert_eq!(state.stretching, None);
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

    /// A 16-bit PCM WAV file whose header states `rate` and `channels`, holding `frames` frames
    /// of a tone.
    #[cfg(not(windows))]
    fn wav(rate: u32, channels: u16, frames: u32) -> Vec<u8> {
        let data_len = frames * u32::from(channels) * 2;
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&rate.wrapping_mul(u32::from(channels) * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames * u32::from(channels) {
            let value = ((i as f32 * 0.05).sin() * 8_000.0) as i16;
            out.extend_from_slice(&value.to_le_bytes());
        }
        out
    }

    #[cfg(not(windows))]
    #[test]
    fn hostile_audio_headers_are_refused_before_decoding() {
        let dir = std::env::temp_dir().join(format!("chigosapp-voice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, bytes: Vec<u8>| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        // A sane file decodes: one second at 48 kHz stereo is one second at RATE.
        let pcm = decode(&file("fine.wav", wav(48_000, 2, 48_000))).unwrap();
        assert_eq!(pcm.len(), RATE as usize);
        // A huge stated rate used to lift the length cap with it.
        let error = decode(&file("fast.wav", wav(4_000_000_000, 1, 1_000))).unwrap_err();
        assert!(error.to_string().contains("sample rate"), "{error}");
        // 1 Hz used to stretch a few bytes into the longest output.
        let error = decode(&file("slow.wav", wav(1, 1, 1_000))).unwrap_err();
        assert!(error.to_string().contains("sample rate"), "{error}");
        // More channels than any layout the player knows (symphonia itself takes up to 26).
        let error = decode(&file("wide.wav", wav(48_000, 16, 100))).unwrap_err();
        assert!(error.to_string().contains("channels"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn audio_is_brought_to_the_rate_between_neighbours() {
        let mut down = ToRate::new(48_000);
        for _ in 0..48_000 {
            down.push(0.5);
        }
        assert_eq!(down.pcm.len(), RATE as usize);
        // 8 kHz is a third of RATE: two samples give the first, two in between and the second.
        let mut up = ToRate::new(8_000);
        up.push(0.0);
        up.push(0.3);
        let expected = [0.0, 0.1, 0.2, 0.3].map(|v: f32| (v * 32_767.0) as i16);
        assert_eq!(up.pcm.len(), expected.len());
        for (got, want) in up.pcm.iter().zip(expected) {
            assert!(got.abs_diff(want) <= 1, "{got} vs {want}");
        }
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
