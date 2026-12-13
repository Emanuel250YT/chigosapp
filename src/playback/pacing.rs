//! Timing for animations and video: the media clock, which frame of an animation shows when, and
//! how far sound may drift from the clock before it is corrected. Pure logic, unit-tested.

use std::time::{Duration, Instant};

/// Media time in seconds that runs with the wall clock while playing. It stops while paused and
/// while held (the decoder has not reached the time it was asked for yet), so the picture never
/// runs ahead of what was decoded.
#[derive(Clone, Debug)]
pub struct Clock {
    /// Media time at `since`, or the frozen time while stopped.
    at: f64,
    /// When the clock last started running; `None` while stopped.
    since: Option<Instant>,
    paused: bool,
    held: bool,
}

impl Clock {
    /// A clock at zero, held until the first frame is decoded.
    pub fn new(paused: bool) -> Self {
        Self {
            at: 0.0,
            since: None,
            paused,
            held: true,
        }
    }

    pub fn position(&self, now: Instant) -> f64 {
        match self.since {
            Some(since) => self.at + now.saturating_duration_since(since).as_secs_f64(),
            None => self.at,
        }
    }

    /// Whether media time is moving.
    pub fn running(&self) -> bool {
        self.since.is_some()
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    #[cfg(all(test, windows))]
    pub fn held(&self) -> bool {
        self.held
    }

    fn settle(&mut self, now: Instant) {
        self.at = self.position(now);
        self.since = (!self.paused && !self.held).then_some(now);
    }

    pub fn play(&mut self, now: Instant) {
        self.paused = false;
        self.settle(now);
    }

    pub fn pause(&mut self, now: Instant) {
        self.paused = true;
        self.settle(now);
    }

    /// Jumps to `to` and waits there until [`Clock::release`].
    pub fn hold_at(&mut self, to: f64, now: Instant) {
        self.settle(now);
        self.at = to;
        self.held = true;
        self.since = None;
    }

    /// The decoder caught up: time moves again (unless paused).
    pub fn release(&mut self, now: Instant) {
        if self.held {
            self.held = false;
            self.settle(now);
        }
    }
}

/// How long an animation frame shows. Like browsers, very short delays play at 10 fps instead of
/// as fast as possible.
pub fn frame_delay(delay: Duration) -> Duration {
    if delay < Duration::from_millis(11) {
        Duration::from_millis(100)
    } else {
        delay
    }
}

/// The frame of a looping animation showing `elapsed` after it started, and how long until the
/// next one (`None` for a single frame, which never changes).
pub fn frame_at(delays: &[Duration], elapsed: Duration) -> (usize, Option<Duration>) {
    let total: Duration = delays.iter().sum();
    if delays.len() < 2 || total.is_zero() {
        return (0, None);
    }
    let mut left = Duration::from_nanos((elapsed.as_nanos() % total.as_nanos()) as u64);
    for (index, delay) in delays.iter().enumerate() {
        if left < *delay {
            return (index, Some(*delay - left));
        }
        left -= *delay;
    }
    (0, Some(delays[0]))
}

/// Sound further than this from the clock is brought back in line (skipped or delayed); closer
/// than this it plays untouched, so small timing noise never clicks.
pub const SOUND_TOLERANCE: f64 = 0.06;

/// What to do with the queued sound before playing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Correction {
    /// In time: play it.
    None,
    /// Behind the clock: drop this many frames first.
    Skip(usize),
    /// Ahead of the clock: play this many frames of silence first.
    Wait(usize),
}

/// `late` is the clock minus the media time of the next queued sample, in seconds.
pub fn correction(late: f64, rate: u32) -> Correction {
    if late > SOUND_TOLERANCE {
        Correction::Skip((late * f64::from(rate)).round() as usize)
    } else if late < -SOUND_TOLERANCE {
        Correction::Wait((-late * f64::from(rate)).round() as usize)
    } else {
        Correction::None
    }
}

/// A video frame that is this late is dropped without converting it, unless nothing was shown for
/// `MAX_FROZEN`: a decoder that cannot keep up still moves the picture a few times a second.
pub const LATE_FRAME: f64 = 0.1;
pub const MAX_FROZEN: f64 = 0.5;

pub fn drop_late_frame(pts: f64, clock: f64, last_shown: f64) -> bool {
    pts < clock - LATE_FRAME && pts - last_shown < MAX_FROZEN
}

/// How far outside a file's length a sample's time may fall (priming, edit lists).
// Media Foundation's samples only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
const TIME_SLACK: f64 = 2.0;
/// The length assumed for a file that states none, and the most any stated length counts for.
// Media Foundation's samples only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
const LONGEST: f64 = 24.0 * 3600.0;

/// Whether a decoded sample's time can be right for a file `duration` seconds long (0: not
/// stated). Received files are not trusted: a sample stamped far away would make the player wait
/// or queue silence for it.
// Media Foundation's samples only (Windows).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn plausible_time(pts: f64, duration: f64) -> bool {
    let length = if duration > 0.0 {
        duration.min(LONGEST)
    } else {
        LONGEST
    };
    pts.is_finite() && (-TIME_SLACK..=length + TIME_SLACK).contains(&pts)
}

/// `m:ss`, or `h:mm:ss` past an hour.
pub fn time_label(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    let (hours, minutes, secs) = (total / 3600, total / 60 % 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::playback::pacing::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn the_clock_waits_for_the_decoder_and_pauses() {
        let start = Instant::now();
        let mut clock = Clock::new(false);
        assert_eq!(clock.position(start + ms(500)), 0.0, "held until released");
        clock.release(start + ms(500));
        assert!(clock.running());
        assert!((clock.position(start + ms(1500)) - 1.0).abs() < 1e-9);
        clock.pause(start + ms(1500));
        assert!((clock.position(start + ms(9000)) - 1.0).abs() < 1e-9);
        clock.play(start + ms(9000));
        assert!((clock.position(start + ms(9250)) - 1.25).abs() < 1e-9);
        clock.hold_at(4.0, start + ms(9300));
        assert!(!clock.running());
        assert_eq!(clock.position(start + ms(9900)), 4.0);
        clock.release(start + ms(10_000));
        assert!((clock.position(start + ms(10_100)) - 4.1).abs() < 1e-9);
    }

    #[test]
    fn a_paused_clock_stays_paused_when_released() {
        let start = Instant::now();
        let mut clock = Clock::new(true);
        clock.release(start);
        assert!(!clock.running());
        assert_eq!(clock.position(start + ms(800)), 0.0);
        clock.play(start + ms(800));
        assert!((clock.position(start + ms(900)) - 0.1).abs() < 1e-9);
    }

    #[test]
    fn animations_loop_through_their_frames() {
        let delays = [ms(100), ms(50), ms(200)];
        assert_eq!(frame_at(&delays, ms(0)), (0, Some(ms(100))));
        assert_eq!(frame_at(&delays, ms(99)), (0, Some(ms(1))));
        assert_eq!(frame_at(&delays, ms(100)), (1, Some(ms(50))));
        assert_eq!(frame_at(&delays, ms(160)), (2, Some(ms(190))));
        assert_eq!(frame_at(&delays, ms(350)), (0, Some(ms(100))), "wraps");
        assert_eq!(frame_at(&delays, ms(350 * 7 + 120)), (1, Some(ms(30))));
        assert_eq!(frame_at(&[ms(80)], ms(5000)), (0, None), "a still");
        assert_eq!(frame_at(&[], ms(5000)), (0, None));
        assert_eq!(frame_delay(ms(0)), ms(100));
        assert_eq!(frame_delay(ms(40)), ms(40));
    }

    #[test]
    fn sound_is_corrected_only_past_the_tolerance() {
        assert_eq!(correction(0.0, 48_000), Correction::None);
        assert_eq!(correction(0.05, 48_000), Correction::None);
        assert_eq!(correction(-0.05, 48_000), Correction::None);
        assert_eq!(correction(0.25, 48_000), Correction::Skip(12_000));
        assert_eq!(correction(-0.5, 44_100), Correction::Wait(22_050));
    }

    #[test]
    fn late_frames_are_dropped_but_the_picture_never_freezes() {
        assert!(!drop_late_frame(1.0, 1.05, 0.96), "on time");
        assert!(drop_late_frame(1.0, 1.3, 0.96), "late, shown recently");
        assert!(
            !drop_late_frame(1.0, 1.3, 0.4),
            "late, but nothing shown for too long"
        );
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(time_label(0.0), "0:00");
        assert_eq!(time_label(5.9), "0:05");
        assert_eq!(time_label(65.0), "1:05");
        assert_eq!(time_label(3725.0), "1:02:05");
        assert_eq!(time_label(-3.0), "0:00");
    }

    #[test]
    fn sample_times_far_outside_the_file_are_not_trusted() {
        assert!(plausible_time(0.0, 10.0));
        assert!(plausible_time(-0.02, 10.0), "priming before the start");
        assert!(plausible_time(11.0, 10.0), "a little past the stated end");
        assert!(!plausible_time(30.0, 10.0));
        assert!(!plausible_time(-5.0, 10.0));
        assert!(!plausible_time(f64::NAN, 10.0));
        assert!(!plausible_time(f64::INFINITY, 0.0));
        // No stated length (or an absurd one): up to a day.
        assert!(plausible_time(3600.0, 0.0));
        assert!(!plausible_time(1e12, 0.0));
        assert!(!plausible_time(1e12, 1e15));
    }
}
