//! A video's sound: decoded samples wait in a short queue that the speakers drain in step with
//! the media clock (`cpal` on the Windows default output device).

use std::collections::VecDeque;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::playback::pacing::{Correction, correction};

/// Sample rates a sound track may state; anything else comes from a broken (or hostile) file.
pub const RATES: std::ops::RangeInclusive<u32> = 4_000..=384_000;
/// The most channels a sound track may state (7.1).
pub const MAX_CHANNELS: usize = 8;
/// The longest silence put in to bridge a gap between two blocks, in seconds (as much as the
/// player keeps queued). A bigger jump starts the queue over at the new block.
const MAX_GAP: f64 = 0.5;
/// The most sound one block may hold, in seconds: decoders hand over a few milliseconds at a
/// time, so anything longer is cut.
const MAX_BLOCK: u32 = 1;

/// Whether a sound track's stated format is one the player can take.
// Media Foundation's sound only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn plausible_format(rate: u32, channels: usize) -> bool {
    RATES.contains(&rate) && (1..=MAX_CHANNELS).contains(&channels)
}

/// Stereo samples (left, right, left, …) at the speakers' rate, stamped with the media time of
/// the first one.
pub struct SoundQueue {
    /// Bumped by every seek; samples decoded for an older position are not taken.
    pub generation: u64,
    samples: VecDeque<f32>,
    /// Media time of the first queued sample, in seconds.
    start: f64,
    rate: u32,
}

impl SoundQueue {
    pub fn new(rate: u32) -> Self {
        Self {
            generation: 0,
            samples: VecDeque::new(),
            start: 0.0,
            rate: rate.max(1),
        }
    }

    pub fn set_rate(&mut self, rate: u32) {
        self.rate = rate.max(1);
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    fn frames(&self) -> usize {
        self.samples.len() / 2
    }

    /// Seconds of sound waiting.
    pub fn buffered(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate)
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Empties the queue for a jump to `at`.
    pub fn reset(&mut self, generation: u64, at: f64) {
        self.generation = generation;
        self.samples.clear();
        self.samples.shrink_to(self.rate as usize);
        self.start = at;
    }

    /// Adds stereo samples starting at media time `at`. Small gaps are filled with silence and
    /// overlaps trimmed, so the queue stays one continuous stretch of time; a jump past
    /// [`MAX_GAP`] starts it over at `at` (a file's times are not trusted to be sane).
    pub fn push(&mut self, at: f64, stereo: &[f32]) {
        if !at.is_finite() {
            return;
        }
        let stereo = &stereo[..stereo.len() / 2 * 2];
        let rate = f64::from(self.rate);
        let end = self.start + self.buffered();
        // In frames; kept a float so that no time, however far, overflows.
        let gap = ((at - end) * rate).round();
        if self.samples.is_empty() || gap > MAX_GAP * rate {
            self.samples.clear();
            self.start = at;
            self.samples.extend(stereo);
        } else if gap > 0.0 {
            self.samples
                .extend(std::iter::repeat_n(0.0, gap as usize * 2));
            self.samples.extend(stereo);
        } else {
            let overlap = (-gap).min((stereo.len() / 2) as f64) as usize * 2;
            self.samples.extend(&stereo[overlap..]);
        }
    }

    /// Fills `out` (`channels` interleaved) with what should sound now, at clock time `position`
    /// (`None` while paused or waiting: silence). Returns the frames taken from the queue.
    pub fn render(
        &mut self,
        position: Option<f64>,
        volume: f32,
        out: &mut [f32],
        channels: usize,
    ) -> usize {
        out.fill(0.0);
        let channels = channels.max(1);
        let Some(position) = position else {
            return 0;
        };
        let wanted = out.len() / channels;
        let mut first = 0;
        match correction(position - self.start, self.rate) {
            Correction::Skip(frames) => {
                let frames = frames.min(self.frames());
                self.samples.drain(..frames * 2);
                self.start += frames as f64 / f64::from(self.rate);
            }
            Correction::Wait(frames) => first = frames.min(wanted),
            Correction::None => {}
        }
        let count = (wanted - first).min(self.frames());
        for frame in out.chunks_mut(channels).skip(first).take(count) {
            let left = self.samples.pop_front().unwrap_or(0.0) * volume;
            let right = self.samples.pop_front().unwrap_or(0.0) * volume;
            match frame {
                [mono] => *mono = (left + right) / 2.0,
                [l, r, ..] => {
                    *l = left;
                    *r = right;
                }
                [] => {}
            }
        }
        self.start += count as f64 / f64::from(self.rate);
        count
    }
}

/// Turns decoded sound (any channel count and rate) into stereo at the speakers' rate. Media
/// Foundation normally delivers exactly that already; this covers files it cannot convert.
pub struct Converter {
    channels: usize,
    from: u32,
    to: u32,
    /// Position of the next output frame, in input frames after `last`.
    phase: f64,
    /// The input frame before the current block (for interpolating across blocks).
    last: [f32; 2],
}

impl Converter {
    /// Rates and channels outside [`RATES`] and [`MAX_CHANNELS`] are clamped into them (callers
    /// check [`plausible_format`] first), which keeps every block's output bounded.
    pub fn new(channels: usize, from: u32, to: u32) -> Self {
        let rate = |r: u32| r.clamp(*RATES.start(), *RATES.end());
        Self {
            channels: channels.clamp(1, MAX_CHANNELS),
            from: rate(from),
            to: rate(to),
            phase: 1.0,
            last: [0.0; 2],
        }
    }

    pub fn reset(&mut self) {
        self.phase = 1.0;
        self.last = [0.0; 2];
    }

    pub fn convert(&self, interleaved: &[f32]) -> Vec<f32> {
        let mut stereo = Vec::with_capacity(interleaved.len() / self.channels * 2);
        for frame in interleaved.chunks_exact(self.channels) {
            match frame {
                [mono] => stereo.extend([*mono, *mono]),
                [left, right, ..] => stereo.extend([*left, *right]),
                [] => {}
            }
        }
        stereo
    }

    /// Stereo at the output rate. Straight lines between samples: fine for the rare file Media
    /// Foundation could not resample itself. Takes at most [`MAX_BLOCK`] seconds of input, so it
    /// returns at most that much (plus a frame) at the output rate.
    pub fn process(&mut self, interleaved: &[f32]) -> Vec<f32> {
        let most = (self.from * MAX_BLOCK) as usize * self.channels;
        let stereo = self.convert(&interleaved[..interleaved.len().min(most)]);
        if self.from == self.to {
            return stereo;
        }
        let frames = stereo.len() / 2;
        let step = f64::from(self.from) / f64::from(self.to);
        // Bounded: at most MAX_BLOCK seconds at `to` (both rates are clamped into RATES).
        let mut out = Vec::with_capacity((frames as f64 / step) as usize * 2 + 4);
        // Input frame `i` is `stereo[i]`; frame `-1` is `last`.
        let at = |i: isize| -> [f32; 2] {
            if i < 0 {
                self.last
            } else {
                [stereo[i as usize * 2], stereo[i as usize * 2 + 1]]
            }
        };
        let mut position = self.phase - 1.0;
        while position < frames as f64 - 1.0 {
            let base = position.floor();
            let t = (position - base) as f32;
            let (a, b) = (at(base as isize), at(base as isize + 1));
            out.push(a[0] + (b[0] - a[0]) * t);
            out.push(a[1] + (b[1] - a[1]) * t);
            position += step;
        }
        if frames > 0 {
            self.last = at(frames as isize - 1);
            self.phase = position - (frames as f64 - 1.0);
        }
        out
    }
}

/// The default output device and the format it plays.
pub struct Speakers {
    device: cpal::Device,
    config: cpal::StreamConfig,
    format: cpal::SampleFormat,
}

impl Speakers {
    pub fn find() -> Option<Self> {
        let device = cpal::default_host().default_output_device()?;
        let supported = device.default_output_config().ok()?;
        Some(Self {
            format: supported.sample_format(),
            config: supported.config(),
            device,
        })
    }

    pub fn rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Starts playing; `fill(out, channels)` writes each block of interleaved samples. The
    /// stream plays until dropped (on the thread that made it).
    pub fn start(
        self,
        mut fill: impl FnMut(&mut [f32], usize) + Send + 'static,
    ) -> Result<cpal::Stream, String> {
        let channels = usize::from(self.config.channels);
        let error = |_: cpal::Error| {};
        let stream = match self.format {
            cpal::SampleFormat::F32 => self.device.build_output_stream::<f32, _, _>(
                self.config,
                move |data: &mut [f32], _: &cpal::OutputCallbackInfo| fill(data, channels),
                error,
                None,
            ),
            cpal::SampleFormat::I16 => {
                let mut scratch = Vec::new();
                self.device.build_output_stream::<i16, _, _>(
                    self.config,
                    move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        scratch.resize(data.len(), 0.0);
                        fill(&mut scratch, channels);
                        for (out, sample) in data.iter_mut().zip(&scratch) {
                            *out = (sample.clamp(-1.0, 1.0) * 32_767.0) as i16;
                        }
                    },
                    error,
                    None,
                )
            }
            other => return Err(format!("speaker format {other:?} is not supported")),
        }
        .map_err(|e| format!("speakers: {e}"))?;
        stream.play().map_err(|e| format!("speakers: {e}"))?;
        Ok(stream)
    }
}

#[cfg(test)]
mod tests {
    use crate::playback::sound::*;

    fn ramp(frames: usize, from: f32) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| [from + i as f32, -(from + i as f32)])
            .collect()
    }

    #[test]
    fn sound_plays_in_step_with_the_clock() {
        let mut queue = SoundQueue::new(100);
        queue.push(1.0, &ramp(50, 0.0));
        assert!((queue.buffered() - 0.5).abs() < 1e-9);
        let mut out = vec![9.0; 20];
        // Paused: silence, nothing taken.
        assert_eq!(queue.render(None, 1.0, &mut out, 2), 0);
        assert!(out.iter().all(|s| *s == 0.0));
        // In time: plays from the start, at the volume.
        assert_eq!(queue.render(Some(1.02), 0.5, &mut out, 2), 10);
        assert_eq!(&out[..4], &[0.0, 0.0, 0.5, -0.5]);
        // 0.3 s behind (the clock is at 1.4, the queue at 1.1): skips ahead.
        assert_eq!(queue.render(Some(1.4), 1.0, &mut out, 2), 10);
        assert_eq!(out[0], 40.0);
        assert!((queue.start - 1.5).abs() < 1e-9);
    }

    #[test]
    fn early_sound_waits_with_silence() {
        let mut queue = SoundQueue::new(100);
        queue.push(2.0, &ramp(10, 1.0));
        let mut out = vec![0.0; 40];
        // The clock is 0.1 s before the first sample: 10 frames of silence, then the sound.
        assert_eq!(queue.render(Some(1.9), 1.0, &mut out, 2), 10);
        assert!(out[..20].iter().all(|s| *s == 0.0));
        assert_eq!(&out[20..22], &[1.0, -1.0]);
    }

    #[test]
    fn speakers_with_one_or_many_channels() {
        let mut queue = SoundQueue::new(100);
        queue.push(0.0, &[0.2, 0.4, 0.6, 0.8]);
        let mut mono = vec![0.0; 2];
        queue.render(Some(0.0), 1.0, &mut mono, 1);
        assert!((mono[0] - 0.3).abs() < 1e-6 && (mono[1] - 0.7).abs() < 1e-6);
        queue.push(0.02, &[0.1, 0.2]);
        let mut surround = vec![9.0; 6];
        queue.render(Some(0.02), 1.0, &mut surround, 6);
        assert_eq!(surround, [0.1, 0.2, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_queue_stays_continuous() {
        let mut queue = SoundQueue::new(100);
        queue.push(0.0, &ramp(10, 0.0));
        // 5 frames of gap: filled with silence.
        queue.push(0.15, &ramp(10, 100.0));
        assert_eq!(queue.frames(), 25);
        // 5 frames of overlap: trimmed.
        queue.push(0.2, &ramp(10, 200.0));
        assert_eq!(queue.frames(), 30);
        queue.reset(3, 7.0);
        assert!(queue.is_empty());
        assert_eq!(queue.generation, 3);
        assert_eq!(queue.start, 7.0);
    }

    #[test]
    fn far_away_times_never_queue_much_silence() {
        let mut queue = SoundQueue::new(48_000);
        queue.push(0.0, &ramp(10, 0.0));
        // A block stamped ~31 years later: the queue starts over there instead of padding.
        queue.push(1e9, &ramp(10, 100.0));
        assert_eq!(queue.frames(), 10);
        assert_eq!(queue.start, 1e9);
        // Broken times are dropped; far in the past only trims; nothing overflows.
        queue.push(f64::NAN, &ramp(10, 0.0));
        queue.push(f64::INFINITY, &ramp(10, 0.0));
        queue.push(-1e300, &ramp(10, 0.0));
        assert_eq!(queue.frames(), 10);
        // A gap up to half a second is still bridged with silence; a longer one is not.
        let mut queue = SoundQueue::new(48_000);
        queue.push(0.0, &ramp(48, 0.0));
        queue.push(0.501, &ramp(10, 0.0));
        assert_eq!(queue.frames(), 48 + 24_000 + 10);
        queue.push(2.0, &ramp(10, 0.0));
        assert_eq!(queue.frames(), 10);
    }

    #[test]
    fn absurd_sound_formats_are_refused() {
        assert!(plausible_format(48_000, 2));
        assert!(plausible_format(8_000, 1));
        assert!(plausible_format(192_000, 8));
        assert!(!plausible_format(1, 2), "1 Hz");
        assert!(!plausible_format(0, 2));
        assert!(!plausible_format(10_000_000, 2));
        assert!(!plausible_format(48_000, 0));
        assert!(!plausible_format(48_000, 9));
    }

    #[test]
    fn one_block_never_turns_into_much_sound() {
        // Even unchecked, a 1 Hz track is taken as 4 kHz: a second of input gives about a
        // second of output (not 48,000 times the block).
        let mut converter = Converter::new(2, 1, 48_000);
        let out = converter.process(&ramp(48_000, 0.0));
        assert!(out.len() / 2 <= 48_001, "{}", out.len() / 2);
        // A huge block is cut to a second of sound.
        let mut converter = Converter::new(2, 48_000, 44_100);
        let out = converter.process(&ramp(480_000, 0.0));
        assert!(out.len() / 2 <= 44_101, "{}", out.len() / 2);
        let mut same = Converter::new(1, 48_000, 48_000);
        assert_eq!(same.process(&vec![0.0; 480_000]).len(), 2 * 48_000);
    }

    #[test]
    fn mono_and_surround_become_stereo() {
        let converter = Converter::new(1, 48_000, 48_000);
        assert_eq!(converter.convert(&[0.5, -0.5]), [0.5, 0.5, -0.5, -0.5]);
        let converter = Converter::new(6, 48_000, 48_000);
        let frame = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6];
        assert_eq!(converter.convert(&frame), [0.1, 0.2]);
    }

    #[test]
    fn resampling_keeps_the_rate_and_the_shape() {
        let mut converter = Converter::new(2, 44_100, 48_000);
        let mut out = Vec::new();
        // One second of a slow ramp, in uneven blocks.
        let input: Vec<f32> = (0..44_100).flat_map(|i| [i as f32, 0.0]).collect();
        for block in input.chunks(2 * 441 + 2 * 37) {
            out.extend(converter.process(block));
        }
        let frames = out.len() / 2;
        assert!((47_990..=48_000).contains(&frames), "{frames}");
        // Output frame k sits at input position k * 44100 / 48000.
        for k in [10, 1000, 30_000, 47_000] {
            let expected = k as f32 * 44_100.0 / 48_000.0;
            assert!((out[k * 2] - expected).abs() < 0.01, "{k}: {}", out[k * 2]);
        }
    }
}
