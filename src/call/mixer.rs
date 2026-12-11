//! Mixes a call's voices into the speakers, each at its own volume, and tells who is talking.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Calls carry 16 kHz mono audio.
pub const RATE: u32 = 16_000;
/// A voice starts playing (and starts again after running dry) once this much is queued: 120 ms
/// of cushion against packets that arrive unevenly.
const PRIME: usize = RATE as usize * 120 / 1000;
/// More than this queued means a voice fell behind: the oldest audio goes, so the delay stays
/// short.
const MAX_QUEUE: usize = RATE as usize / 2;
/// Loudness (RMS, 0 to 1) from which a voice counts as speaking.
const SPEAKING: f32 = 0.015;
/// How long a voice keeps showing as speaking after its last loud moment.
const SPEAKING_HOLD: Duration = Duration::from_millis(400);
/// The loudest a person can be turned up to (200%).
pub const MAX_VOLUME: f32 = 2.0;

#[derive(Default)]
struct Track {
    queue: VecDeque<i16>,
    playing: bool,
    loud_at: Option<Instant>,
}

#[derive(Default)]
struct Inner {
    tracks: HashMap<String, Track>,
    volumes: HashMap<String, f32>,
}

/// One queue per voice (a person in a group call, the other side in a direct one), pulled at the
/// speakers' pace.
#[derive(Default)]
pub struct Mixer {
    inner: Mutex<Inner>,
}

impl Mixer {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Queues decoded audio (16 kHz mono) from `voice`.
    pub fn push(&self, voice: &str, pcm: &[i16]) {
        let mut inner = self.lock();
        let track = inner.tracks.entry(voice.to_owned()).or_default();
        track.queue.extend(pcm);
        if track.queue.len() > MAX_QUEUE {
            let late = track.queue.len() - PRIME;
            track.queue.drain(..late);
        }
    }

    /// Fills `out` with the next samples of every voice, each at its volume, from -1 to 1.
    pub fn mix(&self, out: &mut [f32]) {
        out.fill(0.0);
        let now = Instant::now();
        let mut inner = self.lock();
        let Inner { tracks, volumes } = &mut *inner;
        for (voice, track) in tracks.iter_mut() {
            if !track.playing && track.queue.len() >= PRIME {
                track.playing = true;
            }
            if !track.playing {
                continue;
            }
            let volume = volumes.get(voice).copied().unwrap_or(1.0);
            let mut energy = 0.0f32;
            let mut taken = 0usize;
            for slot in out.iter_mut() {
                let Some(sample) = track.queue.pop_front() else {
                    // Ran dry: wait for a cushion again instead of stuttering.
                    track.playing = false;
                    break;
                };
                let value = f32::from(sample) / 32_768.0;
                energy += value * value;
                taken += 1;
                *slot += value * volume;
            }
            if taken > 0 && (energy / taken as f32).sqrt() >= SPEAKING {
                track.loud_at = Some(now);
            }
        }
        for sample in out.iter_mut() {
            *sample = soft_clip(*sample);
        }
    }

    /// Whether `voice` was heard talking a moment ago.
    pub fn speaking(&self, voice: &str) -> bool {
        self.lock()
            .tracks
            .get(voice)
            .and_then(|track| track.loud_at)
            .is_some_and(|at| at.elapsed() < SPEAKING_HOLD)
    }

    /// `volume` is 0 (silent) to [`MAX_VOLUME`]; 1 is as received.
    pub fn set_volume(&self, voice: &str, volume: f32) {
        let volume = if volume.is_finite() {
            volume.clamp(0.0, MAX_VOLUME)
        } else {
            1.0
        };
        self.lock().volumes.insert(voice.to_owned(), volume);
    }

    pub fn volume(&self, voice: &str) -> f32 {
        self.lock().volumes.get(voice).copied().unwrap_or(1.0)
    }
}

/// Keeps loud mixes (several people at once, or a voice turned up) from clipping harshly.
fn soft_clip(sample: f32) -> f32 {
    if sample.abs() <= 0.8 {
        sample
    } else {
        sample.signum() * (0.8 + 0.2 * ((sample.abs() - 0.8) / 0.2).tanh())
    }
}

#[cfg(test)]
mod tests {
    use crate::call::mixer::*;

    fn tone(len: usize, amplitude: i16) -> Vec<i16> {
        (0..len)
            .map(|i| if i % 2 == 0 { amplitude } else { -amplitude })
            .collect()
    }

    #[test]
    fn a_voice_waits_for_a_cushion_then_plays() {
        let mixer = Mixer::default();
        let mut out = vec![0.0; 160];
        mixer.push("ana", &tone(PRIME - 1, 8_000));
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.0), "too little queued to start");
        mixer.push("ana", &tone(1, 8_000));
        mixer.mix(&mut out);
        assert!(out.iter().any(|s| *s != 0.0));
        assert!(mixer.speaking("ana"));
        assert!(!mixer.speaking("leo"));
    }

    #[test]
    fn each_voice_has_its_own_volume() {
        let mixer = Mixer::default();
        mixer.set_volume("leo", 0.0);
        mixer.push("leo", &tone(PRIME, 8_000));
        let mut out = vec![0.0; 160];
        mixer.mix(&mut out);
        assert!(out.iter().all(|s| *s == 0.0), "muted by volume");
        assert!(mixer.speaking("leo"), "still shown as talking");

        mixer.set_volume("ana", 2.0);
        mixer.push("ana", &tone(PRIME, 4_000));
        mixer.mix(&mut out);
        let expected = 4_000.0 / 32_768.0 * 2.0;
        assert!((out[0].abs() - expected).abs() < 1e-3);
        assert_eq!(mixer.volume("nobody"), 1.0);
        mixer.set_volume("ana", f32::NAN);
        assert_eq!(mixer.volume("ana"), 1.0);
    }

    #[test]
    fn a_voice_that_falls_behind_drops_old_audio() {
        let mixer = Mixer::default();
        mixer.push("ana", &tone(MAX_QUEUE + 1_000, 1_000));
        let queued = mixer.lock().tracks["ana"].queue.len();
        assert_eq!(queued, PRIME);
    }

    #[test]
    fn loud_mixes_stay_in_range() {
        assert!(soft_clip(3.0) <= 1.0);
        assert!(soft_clip(-3.0) >= -1.0);
        assert_eq!(soft_clip(0.5), 0.5);
    }
}
