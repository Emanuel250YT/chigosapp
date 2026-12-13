//! The computer's microphone and speakers during a call, converted to and from the call's
//! 16 kHz mono.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use cpal::traits::{DeviceTrait, StreamTrait};

use crate::call::mixer::{Mixer, RATE};
use crate::paths;

/// One microphone frame: 60 ms at 16 kHz, what the call engine takes.
pub const FRAME: usize = 960;

/// The open devices; dropping this closes them.
pub struct Devices {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Why the microphone could not be opened, as the window says it (the call goes on, sending
    /// silence).
    pub mic_problem: Option<String>,
}

/// A microphone or speakers that did not open: what the log says (English) and what the window
/// says (in the interface's language).
#[derive(Clone, Debug)]
pub(crate) struct DeviceError {
    pub log: String,
    pub shown: String,
}

impl DeviceError {
    pub(crate) fn no_microphone() -> Self {
        Self {
            log: "no microphone found".to_owned(),
            shown: t!("No microphone was found.").to_owned(),
        }
    }

    fn no_speakers() -> Self {
        Self {
            log: "no speakers or headphones found".to_owned(),
            shown: t!("No speakers or headphones were found.").to_owned(),
        }
    }

    /// The microphone failed with the library's `error`.
    fn microphone(error: impl std::fmt::Display) -> Self {
        Self {
            log: format!("microphone: {error}"),
            shown: t!("Microphone: {error}", error = error),
        }
    }

    /// The speakers failed with the library's `error`.
    fn speakers(error: impl std::fmt::Display) -> Self {
        Self {
            log: format!("speakers: {error}"),
            shown: t!("Speakers: {error}", error = error),
        }
    }
}

impl Devices {
    /// Opens the default microphone and speakers. The microphone goes to `mic` in [`FRAME`]
    /// chunks (silence while `muted`); the speakers play what `mixer` mixes.
    pub fn open(
        mic: async_channel::Sender<Vec<i16>>,
        mixer: Arc<Mixer>,
        muted: Arc<AtomicBool>,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("call-audio".into())
            .spawn({
                let stop = stop.clone();
                // cpal streams must stay on the thread that made them.
                move || run(mic, mixer, muted, stop, ready_tx)
            })
            .context("audio thread")?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(mic_problem)) => Ok(Self {
                stop,
                thread: Some(thread),
                mic_problem,
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                paths::debug_log(&format!("call: {}", error.log));
                Err(anyhow!(error.shown))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                paths::debug_log("call: the speakers did not open in time");
                Err(anyhow!(said!("the speakers did not open in time")))
            }
        }
    }
}

impl Drop for Devices {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The microphone's problem as the window says it, or why the speakers did not open.
type Ready = std::sync::mpsc::Sender<Result<Option<String>, DeviceError>>;

fn run(
    mic: async_channel::Sender<Vec<i16>>,
    mixer: Arc<Mixer>,
    muted: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    ready: Ready,
) {
    let host = cpal::default_host();
    // The speakers and microphone picked in Settings > Video and voice, else Windows' defaults.
    let speakers = match crate::settings::output_device(&host)
        .ok_or_else(DeviceError::no_speakers)
        .and_then(|device| output_stream(&device, mixer))
    {
        Ok(stream) => stream,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let captured: Arc<Mutex<Vec<f32>>> = Arc::default();
    let mut capture_rate = RATE;
    let microphone = crate::settings::input_device(&host)
        .ok_or_else(DeviceError::no_microphone)
        .and_then(|device| {
            let captured = captured.clone();
            input_stream(&device, move |mono| {
                let mut buffer = captured.lock().unwrap_or_else(|p| p.into_inner());
                // A stalled reader must not grow this without bound: keep the last second.
                if buffer.len() > 48_000 * 2 {
                    buffer.clear();
                }
                buffer.extend_from_slice(mono);
            })
        });
    let (microphone, mic_problem) = match microphone {
        Ok((stream, rate)) => {
            capture_rate = rate;
            (Some(stream), None)
        }
        Err(error) => {
            paths::debug_log(&format!("call: {}", error.log));
            (None, Some(error.shown))
        }
    };
    let _ = ready.send(Ok(mic_problem));

    let mut down = Linear::new(capture_rate, RATE);
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME * 2);
    let mut block = Vec::new();
    let started = Instant::now();
    let mut silent_frames = 0u64;
    while !stop.load(Ordering::Relaxed) && !mic.is_closed() {
        std::thread::sleep(Duration::from_millis(20));
        if microphone.is_some() {
            block.clear();
            block.append(&mut captured.lock().unwrap_or_else(|p| p.into_inner()));
            down.process(&block, &mut pending);
        } else {
            // No microphone: keep the call fed with silence at the real pace.
            let due = (started.elapsed().as_millis() / 60) as u64;
            while silent_frames < due {
                pending.extend(std::iter::repeat_n(0.0, FRAME));
                silent_frames += 1;
            }
        }
        while pending.len() >= FRAME {
            let frame: Vec<i16> = if muted.load(Ordering::Relaxed) {
                vec![0; FRAME]
            } else {
                pending[..FRAME]
                    .iter()
                    .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0) as i16)
                    .collect()
            };
            pending.drain(..FRAME);
            // The engine is behind: drop this frame rather than add delay.
            let _ = mic.try_send(frame);
        }
    }
    drop(microphone);
    drop(speakers);
}

/// Linear resampling: plenty for speech, and no added delay. Voice messages record through it too.
pub(crate) struct Linear {
    step: f64,
    position: f64,
    last: f32,
}

impl Linear {
    pub(crate) fn new(from: u32, to: u32) -> Self {
        Self {
            step: f64::from(from.max(1)) / f64::from(to.max(1)),
            position: 1.0,
            last: 0.0,
        }
    }

    pub(crate) fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let Some(&tail) = input.last() else {
            return;
        };
        // Index 0 is the previous block's last sample, so blocks join without a seam.
        let at = |i: usize| if i == 0 { self.last } else { input[i - 1] };
        let len = input.len() as f64;
        while self.position < len {
            let index = self.position as usize;
            let fraction = (self.position - index as f64) as f32;
            let (a, b) = (at(index), at(index + 1));
            out.push(a + (b - a) * fraction);
            self.position += self.step;
        }
        self.position -= len;
        self.last = tail;
    }
}

/// Opens a microphone; `on_mono` gets each captured block as one channel. Returns the stream
/// and its sample rate. Voice messages record through it too.
pub(crate) fn input_stream(
    device: &cpal::Device,
    mut on_mono: impl FnMut(&[f32]) + Send + 'static,
) -> Result<(cpal::Stream, u32), DeviceError> {
    let supported = device
        .default_input_config()
        .map_err(DeviceError::microphone)?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate;
    let mut mono = Vec::new();
    let mut on_samples = move |samples: &mut dyn Iterator<Item = f32>| {
        mono.clear();
        let mut sum = 0.0;
        for (index, sample) in samples.enumerate() {
            sum += sample;
            if index % channels == channels - 1 {
                mono.push(sum / channels as f32);
                sum = 0.0;
            }
        }
        on_mono(&mono);
    };
    let error = |e: cpal::Error| paths::debug_log(&format!("call: microphone error: {e}"));
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| on_samples(&mut data.iter().copied()),
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                on_samples(&mut data.iter().map(|s| f32::from(*s) / 32_768.0))
            },
            error,
            None,
        ),
        cpal::SampleFormat::I32 => device.build_input_stream::<i32, _, _>(
            config,
            move |data: &[i32], _: &cpal::InputCallbackInfo| {
                on_samples(&mut data.iter().map(|s| *s as f32 / 2_147_483_648.0))
            },
            error,
            None,
        ),
        cpal::SampleFormat::U16 => device.build_input_stream::<u16, _, _>(
            config,
            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                on_samples(&mut data.iter().map(|s| (f32::from(*s) - 32_768.0) / 32_768.0))
            },
            error,
            None,
        ),
        other => {
            return Err(DeviceError {
                log: format!("microphone format {other:?} is not supported"),
                shown: t!(
                    "Microphone format {format} is not supported.",
                    format = format!("{other:?}")
                ),
            });
        }
    }
    .map_err(DeviceError::microphone)?;
    stream.play().map_err(DeviceError::microphone)?;
    Ok((stream, rate))
}

/// Opens the speakers, playing what `mixer` mixes on every channel.
fn output_stream(device: &cpal::Device, mixer: Arc<Mixer>) -> Result<cpal::Stream, DeviceError> {
    let supported = device
        .default_output_config()
        .map_err(DeviceError::speakers)?;
    let format = supported.sample_format();
    let config = supported.config();
    let channels = usize::from(config.channels.max(1));
    let mut up = Linear::new(RATE, config.sample_rate);
    let mut ready: VecDeque<f32> = VecDeque::with_capacity(4_096);
    let mut block = vec![0.0f32; RATE as usize / 100];
    let mut converted = Vec::with_capacity(1_024);
    let mut next = move || -> f32 {
        while ready.is_empty() {
            mixer.mix(&mut block);
            converted.clear();
            up.process(&block, &mut converted);
            ready.extend(converted.iter().copied());
        }
        ready.pop_front().unwrap_or(0.0)
    };
    let error = |e: cpal::Error| paths::debug_log(&format!("call: speaker error: {e}"));
    let stream = match format {
        cpal::SampleFormat::F32 => device.build_output_stream::<f32, _, _>(
            config,
            move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    frame.fill(next());
                }
            },
            error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_output_stream::<i16, _, _>(
            config,
            move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                for frame in data.chunks_mut(channels) {
                    frame.fill((next().clamp(-1.0, 1.0) * 32_767.0) as i16);
                }
            },
            error,
            None,
        ),
        other => {
            return Err(DeviceError {
                log: format!("speaker format {other:?} is not supported"),
                shown: t!(
                    "Speaker format {format} is not supported.",
                    format = format!("{other:?}")
                ),
            });
        }
    }
    .map_err(DeviceError::speakers)?;
    stream.play().map_err(DeviceError::speakers)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use crate::call::devices::*;

    #[test]
    fn resampling_keeps_the_pace_across_blocks() {
        let mut down = Linear::new(48_000, 16_000);
        let mut out = Vec::new();
        for _ in 0..100 {
            down.process(&[0.25; 480], &mut out);
        }
        // One second in, one second out (give or take a sample at the edges).
        assert!((out.len() as i64 - 16_000).abs() <= 1, "{}", out.len());
        assert!(out[10..].iter().all(|s| (*s - 0.25).abs() < 1e-6));

        let mut up = Linear::new(16_000, 44_100);
        let mut out = Vec::new();
        for _ in 0..100 {
            up.process(&[0.5; 160], &mut out);
        }
        assert!((out.len() as i64 - 44_100).abs() <= 2, "{}", out.len());
    }
}
