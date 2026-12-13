//! Voice messages beyond playing them: recording and sending one, the waveform an audio message
//! draws, and transcripts made on this computer with whisper.cpp (the audio never leaves it).
//!
//! [`VoiceNotes`] is what the window keeps of all that; `crate::ui::voice` draws it.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::app::Media;
use crate::db::{Db, Transcript};
use crate::model::ChatId;
use crate::paths;

pub mod model;
pub mod record;
pub mod transcriber;
pub mod waveform;
pub mod whisper;

use record::Recorder;
use transcriber::Transcriber;

/// A message, by chat and id.
pub type Key = (ChatId, String);

/// The recording going on, for the composer of `chat`.
pub struct Recording {
    pub chat: ChatId,
    pub recorder: Recorder,
    /// When the chat was last told "recording audio…" (it fades on the other side unless
    /// repeated).
    pub announced: std::time::Instant,
}

/// A message's transcript, as far as it got.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transcription {
    /// Waiting for its audio to download or for the speech model.
    Waiting,
    /// With the speech recognizer (running or next in line).
    Queued,
    Done(Transcript),
    /// Why, as the window says it (in the interface's language when it failed).
    Failed(String),
}

/// What a message's waveform comes from, when its message carried none.
enum Wave {
    /// Being worked out from the downloaded file.
    Working,
    Ready(Arc<[u8]>),
    /// The file could not be read: flat bars.
    Unknown,
}

type WaveResult = (Key, Option<Vec<u8>>);

/// What the window keeps of voice messages: the recording, waveforms worked out from files,
/// transcripts and the speech model's download.
pub struct VoiceNotes {
    pub recording: Option<Recording>,
    /// Messages whose stored extras were read (`waves` and `transcripts` then hold them).
    looked_up: std::collections::HashSet<Key>,
    waves: HashMap<Key, Wave>,
    wave_tx: Sender<WaveResult>,
    wave_rx: Receiver<WaveResult>,
    transcripts: HashMap<Key, Transcription>,
    transcriber: Option<Transcriber>,
    /// The speech model's download.
    pub download: Option<model::Download>,
    /// The question about downloading the model is open, asked by this message's "Transcribe".
    pub asking: Option<Key>,
    /// Messages to transcribe once the model is here.
    after_model: Vec<Key>,
    /// Messages to transcribe once their audio is downloaded.
    after_audio: Vec<Key>,
    /// A seek asked for before the player had the audio decoded: where to, once it has.
    pub pending_seek: Option<(Key, f32)>,
    /// The demo's transcript shown in progress, and how far.
    pub demo_running: Option<(Key, u8)>,
}

impl Default for VoiceNotes {
    fn default() -> Self {
        let (wave_tx, wave_rx) = channel();
        Self {
            recording: None,
            looked_up: Default::default(),
            waves: HashMap::new(),
            wave_tx,
            wave_rx,
            transcripts: HashMap::new(),
            transcriber: None,
            download: None,
            asking: None,
            after_model: Vec::new(),
            after_audio: Vec::new(),
            pending_seek: None,
            demo_running: None,
        }
    }
}

impl VoiceNotes {
    /// Reads what the store keeps of a message, once.
    fn look_up(&mut self, db: &Db, key: &Key) {
        if !self.looked_up.insert(key.clone()) {
            return;
        }
        let extras = db.audio_extras(&key.0, &key.1).unwrap_or_else(|error| {
            paths::debug_log(&format!("voice: stored extras not read: {error:#}"));
            Default::default()
        });
        if let Some(waveform) = extras.waveform {
            self.waves.insert(key.clone(), Wave::Ready(waveform));
        }
        if let Some(transcript) = extras.transcript {
            self.transcripts
                .insert(key.clone(), Transcription::Done(transcript));
        }
    }

    /// The levels to draw for a message that carried none: kept ones, or worked out from its
    /// downloaded `file` (once, in the background). `None` until known.
    pub fn waveform(
        &mut self,
        db: &Db,
        key: &Key,
        file: Option<&std::path::Path>,
        wake: impl Fn() + Send + 'static,
    ) -> Option<Arc<[u8]>> {
        self.look_up(db, key);
        match self.waves.get(key) {
            Some(Wave::Ready(levels)) => return Some(levels.clone()),
            Some(Wave::Working | Wave::Unknown) => return None,
            None => {}
        }
        let file = file?.to_owned();
        self.waves.insert(key.clone(), Wave::Working);
        let (tx, key) = (self.wave_tx.clone(), key.clone());
        let spawned = std::thread::Builder::new()
            .name("waveform".into())
            .spawn(move || {
                let levels = waveform::of_file(&file)
                    .inspect_err(|error| {
                        paths::debug_log(&format!("voice: waveform not worked out: {error:#}"));
                    })
                    .ok();
                let _ = tx.send((key, levels));
                wake();
            });
        if spawned.is_err() {
            paths::debug_log("voice: waveform thread did not start");
        }
        None
    }

    /// A message's transcript, as far as it got.
    pub fn transcription(&mut self, db: &Db, key: &Key) -> Option<Transcription> {
        self.look_up(db, key);
        self.transcripts.get(key).cloned()
    }

    /// The speech recognizer's progress on this message (0 to 100), while it works on it.
    pub fn progress(&self, key: &Key) -> Option<u8> {
        if let Some((demo, percent)) = &self.demo_running {
            return (demo == key).then_some(*percent);
        }
        let (running, percent) = self.transcriber.as_ref()?.running()?;
        (running == *key).then_some(percent)
    }

    /// The model's download progress (0 to 1), when this message waits for it.
    pub fn model_progress(&self, key: &Key) -> Option<f32> {
        let download = self.download.as_ref()?;
        self.after_model.contains(key).then(|| download.progress())
    }

    /// "Transcribe" on a message. Returns whether its audio must be downloaded first (the
    /// caller asks for it): the transcript starts once it is.
    pub fn transcribe(&mut self, key: Key, audio: Option<&Media>) -> bool {
        if matches!(
            self.transcripts.get(&key),
            Some(Transcription::Waiting | Transcription::Queued | Transcription::Done(_))
        ) {
            return false;
        }
        if !model::ready() {
            if self.download.is_some() {
                self.wait_for_model(key);
            } else {
                self.asking = Some(key);
            }
            return false;
        }
        self.transcripts.insert(key.clone(), Transcription::Waiting);
        self.after_audio.push(key);
        let on_disk = matches!(audio, Some(Media::Ready(path)) if path.exists());
        let coming = matches!(audio, Some(Media::Downloading));
        !on_disk && !coming
    }

    fn wait_for_model(&mut self, key: Key) {
        self.transcripts.insert(key.clone(), Transcription::Waiting);
        if !self.after_model.contains(&key) {
            self.after_model.push(key);
        }
    }

    /// The person agreed to download the speech model.
    pub fn download_model(&mut self, wake: impl Fn() + Send + 'static) {
        if let Some(key) = self.asking.take() {
            self.wait_for_model(key);
        }
        if self.download.is_none() {
            paths::debug_log("transcribe: downloading the speech model");
            self.download = Some(model::Download::start(wake));
        }
    }

    /// The person said no to the download.
    pub fn decline_model(&mut self) {
        self.asking = None;
    }

    /// Takes in finished background work: waveforms, transcripts, the model's download, audio
    /// downloads that transcripts wait for. Returns notices for the screen, and messages whose
    /// audio must be downloaded (after the model arrived).
    pub fn pump(
        &mut self,
        db: &Db,
        media: &HashMap<Key, Media>,
        wake: impl Fn() + Send + Clone + 'static,
    ) -> Pumped {
        let mut pumped = Pumped::default();
        for (key, levels) in self.wave_rx.try_iter() {
            let wave = match levels {
                Some(levels) => {
                    if let Err(error) = db.write(|b| b.set_audio_waveform(&key.0, &key.1, &levels))
                    {
                        paths::debug_log(&format!("voice: waveform not stored: {error:#}"));
                    }
                    Wave::Ready(levels.into())
                }
                None => Wave::Unknown,
            };
            self.waves.insert(key, wave);
        }

        if let Some(outcome) = self.download.as_ref().and_then(model::Download::outcome) {
            self.download = None;
            let waiting = std::mem::take(&mut self.after_model);
            match outcome {
                Ok(()) => {
                    for key in waiting {
                        self.transcripts.remove(&key);
                        let audio = media.get(&key);
                        if self.transcribe(key.clone(), audio) {
                            pumped.download.push(key);
                        }
                    }
                }
                Err(reason) => {
                    for key in waiting {
                        self.transcripts.remove(&key);
                    }
                    pumped.notices.push(reason);
                }
            }
        }

        let mut still = Vec::new();
        for key in std::mem::take(&mut self.after_audio) {
            match media.get(&key) {
                Some(Media::Ready(path)) if path.exists() => {
                    if self.start(key.clone(), path.clone(), wake.clone()) {
                        self.transcripts.insert(key, Transcription::Queued);
                    } else {
                        self.transcripts.insert(
                            key,
                            Transcription::Failed(t!("Transcription could not start.").into()),
                        );
                    }
                }
                Some(Media::Failed(_)) => {
                    self.transcripts.insert(
                        key,
                        Transcription::Failed(t!("The audio could not be downloaded.").into()),
                    );
                }
                _ => still.push(key),
            }
        }
        self.after_audio = still;

        if let Some(transcriber) = &self.transcriber {
            for done in transcriber.finished() {
                let state = match done.result {
                    Ok(heard) => {
                        let transcript = Transcript {
                            text: heard.text,
                            language: heard.language,
                        };
                        if let Err(error) =
                            db.write(|b| b.set_transcript(&done.key.0, &done.key.1, &transcript))
                        {
                            paths::debug_log(&format!("transcribe: not stored: {error:#}"));
                        }
                        Transcription::Done(transcript)
                    }
                    Err(reason) => Transcription::Failed(reason),
                };
                self.transcripts.insert(done.key, state);
            }
        }
        pumped
    }

    /// Hands a downloaded audio file to the speech recognizer, starting it the first time.
    fn start(
        &mut self,
        key: Key,
        audio: std::path::PathBuf,
        wake: impl Fn() + Send + 'static,
    ) -> bool {
        if self.transcriber.is_none() {
            match Transcriber::start(model::path(), wake) {
                Ok(transcriber) => self.transcriber = Some(transcriber),
                Err(error) => {
                    paths::debug_log(&format!("transcribe: worker did not start: {error:#}"));
                    return false;
                }
            }
        }
        self.transcriber
            .as_ref()
            .is_some_and(|transcriber| transcriber.push(key, audio))
    }

    /// Demo scenes: a transcript as if it had been made.
    pub fn demo_transcript(&mut self, key: Key, transcript: Transcript) {
        self.looked_up.insert(key.clone());
        self.transcripts
            .insert(key, Transcription::Done(transcript));
    }

    /// Demo scenes: a transcript shown in progress.
    pub fn demo_in_progress(&mut self, key: Key, percent: u8) {
        self.looked_up.insert(key.clone());
        self.transcripts.insert(key.clone(), Transcription::Queued);
        self.demo_running = Some((key, percent));
    }
}

/// What [`VoiceNotes::pump`] leaves for the window to do.
#[derive(Default)]
pub struct Pumped {
    pub notices: Vec<String>,
    /// Audio to download so its transcript can start.
    pub download: Vec<Key>,
}

#[cfg(test)]
mod tests {
    use crate::voice_note::*;

    fn key(id: &str) -> Key {
        ("5491111111111@s.whatsapp.net".to_owned(), id.to_owned())
    }

    #[test]
    fn transcribing_without_the_model_asks_first() {
        // Tests have no model in their data folder.
        assert!(!model::ready());
        let mut notes = VoiceNotes::default();
        let audio = Media::Ready(std::path::PathBuf::from("voice.ogg"));
        assert!(!notes.transcribe(key("A"), Some(&audio)));
        assert_eq!(notes.asking, Some(key("A")));
        notes.decline_model();
        assert_eq!(notes.asking, None);
        assert_eq!(notes.transcripts.get(&key("A")), None);
    }

    #[test]
    fn waveforms_come_from_the_file_once_and_are_kept() {
        let db = Db::memory().unwrap();
        let mut notes = VoiceNotes::default();
        let file =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/voice.ogg");
        let (done_tx, done_rx) = channel();
        let wake = move || {
            let _ = done_tx.send(());
        };
        // Nothing known and no file: nothing yet, and nothing started.
        assert!(notes.waveform(&db, &key("W"), None, wake.clone()).is_none());
        assert!(
            notes
                .waveform(&db, &key("W"), Some(&file), wake.clone())
                .is_none()
        );
        done_rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        notes.pump(&db, &HashMap::new(), || {});
        let levels = notes.waveform(&db, &key("W"), Some(&file), wake).unwrap();
        assert_eq!(levels.len(), 64);
        // Kept in the store: another window would not decode it again.
        assert_eq!(
            db.audio_extras(&key("W").0, "W").unwrap().waveform,
            Some(levels)
        );
    }

    #[test]
    fn stored_transcripts_show() {
        let db = Db::memory().unwrap();
        let mut notes = VoiceNotes::default();
        let transcript = Transcript {
            text: "Nos vemos a las nueve".into(),
            language: Some("es".into()),
        };
        notes.demo_transcript(key("T"), transcript.clone());
        assert_eq!(
            notes.transcription(&db, &key("T")),
            Some(Transcription::Done(transcript))
        );
        notes.demo_in_progress(key("P"), 40);
        assert_eq!(notes.progress(&key("P")), Some(40));
        assert_eq!(notes.progress(&key("T")), None);
    }
}
