//! The 90 kHz RTP clock every outgoing video source stamps its access units with.
//!
//! One clock for the whole process, not one per source: the call engine drops an access unit
//! whose timestamp is behind the last one it sent (modulo 2^32) and never resets that when a
//! source is replaced, so a camera taking over from a screen share must continue the same clock.

use std::hash::{BuildHasher, Hasher};
use std::sync::OnceLock;
use std::time::Instant;

/// Video RTP clock rate.
pub const VIDEO_CLOCK_RATE: u32 = 90_000;

/// The moment the clock reads its random starting value (RFC 3550 wants a random origin).
fn origin() -> (Instant, u32) {
    static ORIGIN: OnceLock<(Instant, u32)> = OnceLock::new();
    *ORIGIN.get_or_init(|| {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(0x5eed);
        (Instant::now(), hasher.finish() as u32)
    })
}

/// The RTP timestamp of a picture captured at `at`, which may be before the clock first ran (a
/// picture is stamped when its encoder lets it out, a frame or more after it was captured).
pub fn rtp_timestamp(at: Instant) -> u32 {
    let (start, base) = origin();
    let ticks = |span: std::time::Duration| {
        (span.as_nanos() * u128::from(VIDEO_CLOCK_RATE) / 1_000_000_000) as u32
    };
    match at.checked_duration_since(start) {
        Some(after) => base.wrapping_add(ticks(after)),
        None => base.wrapping_sub(ticks(start.duration_since(at))),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::video::clock::rtp_timestamp;

    #[test]
    fn the_clock_runs_at_90_khz_for_every_source() {
        // Started before the instants read below.
        rtp_timestamp(Instant::now());
        let now = Instant::now();
        let a = rtp_timestamp(now);
        let b = rtp_timestamp(now + Duration::from_millis(50));
        assert_eq!(b.wrapping_sub(a), 4500);
    }

    #[test]
    fn pictures_captured_before_the_clock_first_ran_keep_their_order() {
        let earlier = Instant::now() - Duration::from_millis(100);
        let later = earlier + Duration::from_millis(50);
        rtp_timestamp(Instant::now());
        let step = rtp_timestamp(later).wrapping_sub(rtp_timestamp(earlier));
        assert!((4499..=4500).contains(&step), "{step}");
    }
}
