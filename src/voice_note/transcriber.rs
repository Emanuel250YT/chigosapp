//! The transcription worker: one thread that loads the speech model when there is work, runs one
//! job at a time and lets the model go after a while without work (it takes a few hundred MB).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};

use crate::model::ChatId;
use crate::paths;
use crate::voice_note::whisper::{self, Heard, Model};

/// A message's audio, by chat and message id.
pub type Key = (ChatId, String);

/// Beams whisper searches. One (greedy): on a Spanish test clip it wrote the same words as five
/// beams in a quarter of the time (13 s against 54 s for 10 s of speech, 8 threads).
pub const BEAM_SIZE: u8 = 1;

/// The model is let go after this long without work.
const IDLE: Duration = Duration::from_secs(120);

/// How many threads whisper uses: all cores but one (the window keeps drawing), at most eight.
pub fn threads() -> usize {
    std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .saturating_sub(1)
        .clamp(1, 8)
}

/// One finished job.
pub struct Done {
    pub key: Key,
    pub result: Result<Heard, String>,
}

struct Job {
    key: Key,
    audio: PathBuf,
}

/// The worker's handle: jobs go in, results come out, and the running one's progress is shared.
pub struct Transcriber {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    /// The job running now and its progress (0 to 100).
    running: Arc<Mutex<Option<Key>>>,
    progress: Arc<AtomicU8>,
    cancel: Arc<AtomicBool>,
}

impl Transcriber {
    /// Starts the worker with the model at `model`; `wake` runs when a job ends or moves on.
    pub fn start(model: PathBuf, wake: impl Fn() + Send + 'static) -> Result<Self> {
        let (jobs, job_rx) = channel::<Job>();
        let (done_tx, done) = channel();
        let running: Arc<Mutex<Option<Key>>> = Arc::default();
        let progress = Arc::new(AtomicU8::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let (running, progress, cancel) = (running.clone(), progress.clone(), cancel.clone());
            std::thread::Builder::new()
                .name("transcribe".into())
                .spawn(move || {
                    work(model, job_rx, done_tx, running, progress, cancel, wake);
                })
                .context("transcription thread")?;
        }
        Ok(Self {
            jobs,
            done,
            running,
            progress,
            cancel,
        })
    }

    /// Queues a message's downloaded audio file.
    pub fn push(&self, key: Key, audio: PathBuf) -> bool {
        self.jobs.send(Job { key, audio }).is_ok()
    }

    /// Finished jobs since the last call.
    pub fn finished(&self) -> Vec<Done> {
        self.done.try_iter().collect()
    }

    /// The job running now and how far it is (0 to 100).
    pub fn running(&self) -> Option<(Key, u8)> {
        let key = self
            .running
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()?;
        Some((key, self.progress.load(Ordering::Relaxed)))
    }
}

impl Drop for Transcriber {
    fn drop(&mut self) {
        // The queue closes with the sender; the job running now stops at its next step.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn work(
    model_path: PathBuf,
    jobs: Receiver<Job>,
    done: Sender<Done>,
    running: Arc<Mutex<Option<Key>>>,
    progress: Arc<AtomicU8>,
    cancel: Arc<AtomicBool>,
    wake: impl Fn(),
) {
    let mut model: Option<Model> = None;
    loop {
        let job = match jobs.recv_timeout(IDLE) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => {
                if model.take().is_some() {
                    paths::debug_log("transcribe: speech model let go after a while idle");
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        *running.lock().unwrap_or_else(|p| p.into_inner()) = Some(job.key.clone());
        progress.store(0, Ordering::Relaxed);
        wake();
        let started = Instant::now();
        let result = run(&mut model, &model_path, &job, &progress, &cancel, &wake);
        match &result {
            Ok(heard) => paths::debug_log(&format!(
                "transcribe: done in {:.1} s ({})",
                started.elapsed().as_secs_f32(),
                heard.language.as_deref().unwrap_or("language unknown")
            )),
            Err(error) => paths::debug_log(&format!("transcribe: failed: {error:#}")),
        }
        *running.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let result = result.map_err(|error| reason(&error));
        if done
            .send(Done {
                key: job.key,
                result,
            })
            .is_err()
        {
            break;
        }
        wake();
    }
}

fn run(
    model: &mut Option<Model>,
    model_path: &std::path::Path,
    job: &Job,
    progress: &AtomicU8,
    cancel: &AtomicBool,
    wake: &impl Fn(),
) -> Result<Heard> {
    let pcm = crate::playback::voice::decode(&job.audio).context("decode the audio")?;
    let samples = whisper::to_16k(&pcm, crate::playback::voice::RATE);
    drop(pcm);
    anyhow::ensure!(!samples.is_empty(), "no sound in this audio");
    if model.is_none() {
        let started = Instant::now();
        *model = Some(Model::load(model_path)?);
        paths::debug_log(&format!(
            "transcribe: speech model loaded in {:.1} s",
            started.elapsed().as_secs_f32()
        ));
    }
    let model = model.as_mut().context("no model")?;
    let mut last = 0;
    model.transcribe(
        &samples,
        "auto",
        threads(),
        BEAM_SIZE,
        &mut |percent| {
            if percent != last {
                last = percent;
                progress.store(percent, Ordering::Relaxed);
                wake();
            }
        },
        cancel,
    )
}

/// What a failure says on screen (the error itself stays in English, for the log).
fn reason(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let shown = if text.contains("AVX2") {
        t!("This computer's processor cannot run the speech model.")
    } else if text.contains("decode") || text.contains("no sound") {
        t!("This audio cannot be transcribed.")
    } else if text.contains("could not be loaded") || text.contains("speech model") {
        t!("The speech model could not be loaded.")
    } else {
        t!("Transcription failed.")
    };
    shown.to_owned()
}
