//! Recording a voice message from the default microphone (through the same capture the calls
//! use), kept as [`RATE`] mono samples, with a level every 50 ms for the live waveform.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};

use crate::call::devices::{DeviceError, Linear, input_stream};
use crate::paths;
use crate::playback::voice::RATE;

/// A level for the live waveform every this many samples (50 ms).
const LEVEL_STEP: usize = RATE as usize / 20;
/// Recording stops by itself here: what the app plays back whole (30 minutes).
pub const MAX_SECONDS: u32 = 30 * 60;
const MAX_SAMPLES: usize = RATE as usize * MAX_SECONDS as usize;
/// Shorter recordings are dropped, like a tap on the phone's microphone.
pub const MIN_SECONDS: f32 = 1.0;

/// What the microphone gave so far.
#[derive(Default)]
struct Capture {
    samples: Vec<i16>,
    /// 0 to 1, one per [`LEVEL_STEP`] samples.
    levels: Vec<f32>,
    sum: f64,
    count: usize,
    /// The 30 minutes are up: nothing more is kept.
    full: bool,
}

impl Capture {
    /// Adds samples already at [`RATE`].
    fn push(&mut self, block: &[f32]) {
        for &sample in block {
            if self.samples.len() >= MAX_SAMPLES {
                self.full = true;
                return;
            }
            let sample = sample.clamp(-1.0, 1.0);
            self.samples.push((sample * 32_767.0) as i16);
            self.sum += f64::from(sample) * f64::from(sample);
            self.count += 1;
            if self.count == LEVEL_STEP {
                self.levels
                    .push(level((self.sum / self.count as f64).sqrt() as f32));
                self.sum = 0.0;
                self.count = 0;
            }
        }
    }
}

/// How loud a stretch of sound looks: -50 dBFS and below is silence, -10 dBFS and up is full.
pub fn level(rms: f32) -> f32 {
    let db = 20.0 * rms.max(1e-6).log10();
    ((db + 50.0) / 40.0).clamp(0.0, 1.0)
}

fn lock(shared: &Mutex<Capture>) -> MutexGuard<'_, Capture> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

/// A recording going on. Dropping it stops the microphone and throws the sound away.
pub struct Recorder {
    shared: Arc<Mutex<Capture>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    started: Instant,
    /// The demo's made-up recording: no microphone, a fixed time.
    demo: Option<Duration>,
}

impl Recorder {
    /// Opens the default microphone and starts keeping what it hears. Fails with a message for
    /// the screen when there is no microphone or it cannot be opened.
    pub fn start() -> Result<Self> {
        let shared: Arc<Mutex<Capture>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("voice-record".into())
            .spawn({
                let (shared, stop) = (shared.clone(), stop.clone());
                // cpal streams must stay on the thread that made them.
                move || run(shared, stop, ready_tx)
            })
            .context("recording thread")?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                shared,
                stop,
                thread: Some(thread),
                started: Instant::now(),
                demo: None,
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(anyhow!(error))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                paths::debug_log("voice: the microphone did not open in time");
                Err(anyhow!(said!("The microphone did not open in time.")))
            }
        }
    }

    /// A recording for the demo: these levels, this long, no microphone.
    pub fn demo(levels: Vec<f32>, elapsed: Duration) -> Self {
        let capture = Capture {
            levels,
            ..Capture::default()
        };
        Self {
            shared: Arc::new(Mutex::new(capture)),
            stop: Arc::new(AtomicBool::new(true)),
            thread: None,
            started: Instant::now(),
            demo: Some(elapsed),
        }
    }

    /// How long it has been recording.
    pub fn elapsed(&self) -> Duration {
        if let Some(fixed) = self.demo {
            return fixed;
        }
        let kept = lock(&self.shared).samples.len() as f64 / f64::from(RATE);
        // The wall clock, unless the microphone stopped short (it was full).
        self.started
            .elapsed()
            .min(Duration::from_secs_f64(kept.max(0.0)) + Duration::from_millis(250))
    }

    /// The newest `count` levels (0 to 1), oldest first.
    pub fn levels(&self, count: usize) -> Vec<f32> {
        let capture = lock(&self.shared);
        let from = capture.levels.len().saturating_sub(count);
        capture.levels[from..].to_vec()
    }

    /// The 30 minutes are up: the microphone keeps nothing more.
    pub fn full(&self) -> bool {
        lock(&self.shared).full
    }

    /// The demo's made-up recording (no microphone behind it).
    pub fn is_demo(&self) -> bool {
        self.demo.is_some()
    }

    /// Stops the microphone and hands over what it recorded.
    pub fn finish(mut self) -> Vec<i16> {
        self.close();
        std::mem::take(&mut lock(&self.shared).samples)
    }

    fn close(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.close();
    }
}

/// Whether the microphone opened, or why not as the window says it.
type Ready = std::sync::mpsc::Sender<Result<(), String>>;

fn run(shared: Arc<Mutex<Capture>>, stop: Arc<AtomicBool>, ready: Ready) {
    let captured: Arc<Mutex<Vec<f32>>> = Arc::default();
    // The microphone picked in Settings > Video and voice, else Windows' default.
    let opened = crate::settings::input_device(&cpal::default_host())
        .ok_or_else(DeviceError::no_microphone)
        .and_then(|device| {
            let captured = captured.clone();
            input_stream(&device, move |mono| {
                let mut buffer = captured.lock().unwrap_or_else(|p| p.into_inner());
                // A stalled reader must not grow this without bound: keep the last few seconds.
                if buffer.len() > 48_000 * 4 {
                    buffer.clear();
                }
                buffer.extend_from_slice(mono);
            })
        });
    let (stream, rate) = match opened {
        Ok(opened) => opened,
        Err(error) => {
            paths::debug_log(&format!("voice: {}", error.log));
            let _ = ready.send(Err(error.shown));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut resample = Linear::new(rate, RATE);
    let mut block = Vec::new();
    let mut converted = Vec::new();
    let mut take = |shared: &Mutex<Capture>| {
        block.clear();
        block.append(&mut captured.lock().unwrap_or_else(|p| p.into_inner()));
        converted.clear();
        resample.process(&block, &mut converted);
        lock(shared).push(&converted);
    };
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(30));
        take(&shared);
    }
    drop(stream);
    // What arrived between the last look and the stop.
    take(&shared);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_follow_loudness() {
        assert_eq!(level(0.0), 0.0);
        assert!(level(0.001) < 0.05);
        assert!((level(0.1) - 0.75).abs() < 0.01);
        assert_eq!(level(1.0), 1.0);
    }

    #[test]
    fn a_capture_keeps_samples_and_a_level_every_50_ms() {
        let mut capture = Capture::default();
        // Half a second of a loud tone, then half a second of silence, in odd-sized blocks.
        let tone: Vec<f32> = (0..RATE as usize / 2)
            .map(|i| (i as f32 * 0.1).sin() * 0.5)
            .collect();
        for chunk in tone.chunks(333) {
            capture.push(chunk);
        }
        capture.push(&vec![0.0; RATE as usize / 2]);
        assert_eq!(capture.samples.len(), RATE as usize);
        assert_eq!(capture.levels.len(), 20);
        assert!(capture.levels[..10].iter().all(|l| *l > 0.8));
        assert!(capture.levels[10..].iter().all(|l| *l == 0.0));
        assert!(!capture.full);
    }

    #[test]
    fn a_capture_stops_at_the_limit() {
        let mut capture = Capture {
            samples: vec![0; MAX_SAMPLES - 10],
            ..Capture::default()
        };
        capture.push(&[0.5; 100]);
        assert_eq!(capture.samples.len(), MAX_SAMPLES);
        assert!(capture.full);
    }

    #[test]
    fn the_demo_recorder_needs_no_microphone() {
        let recorder = Recorder::demo(vec![0.2, 0.9, 0.4], Duration::from_secs(7));
        assert_eq!(recorder.elapsed(), Duration::from_secs(7));
        assert_eq!(recorder.levels(2), vec![0.9, 0.4]);
        assert!(recorder.finish().is_empty());
    }
}
