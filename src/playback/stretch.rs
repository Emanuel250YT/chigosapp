//! Audio played faster without the chipmunk voice: the tempo changes and the pitch stays, as on
//! the phone's 1.5× and 2× (WSOLA: overlapping windows of the original, each moved a little so
//! it lines up with what was already laid down, then added together).

/// Window length and how far apart windows are laid in the output, at 24 kHz: 30 ms windows,
/// half overlapping. Voices keep their pitch period well inside one.
const WINDOW: usize = 720;
const HOP: usize = WINDOW / 2;
/// How far a window may move from where the speed puts it to line up (±7.5 ms).
const TOLERANCE: usize = 180;
/// The match is measured on every fourth sample, trying every second offset: plenty for
/// speech, and quick enough for a long voice message.
const MEASURE_STRIDE: usize = 4;
const SEARCH_STRIDE: usize = 2;

/// `input` (mono) played `speed` times faster at the same pitch: about `input.len() / speed`
/// samples. A speed of 1 or less, or a very short input, comes back as it was.
pub fn stretch(input: &[i16], speed: f32) -> Vec<i16> {
    if !speed.is_finite() || speed <= 1.0 || input.len() < WINDOW * 4 {
        return input.to_vec();
    }
    let window: Vec<f32> = (0..WINDOW)
        .map(|i| {
            // Periodic Hann: windows half overlapping add up to exactly one.
            let phase = std::f32::consts::TAU * i as f32 / WINDOW as f32;
            0.5 - 0.5 * phase.cos()
        })
        .collect();
    let analysis_hop = f64::from(speed) * HOP as f64;
    let length = (input.len() as f64 / f64::from(speed)) as usize;
    let mut out = vec![0.0f32; length + WINDOW];
    let mut previous = 0usize;
    let mut frame = 0usize;
    loop {
        let nominal = (frame as f64 * analysis_hop) as usize;
        let at = frame * HOP;
        if at + WINDOW > out.len() || nominal + WINDOW > input.len() {
            break;
        }
        let start = if frame == 0 {
            0
        } else {
            best_start(input, previous + HOP, nominal)
        };
        if start + WINDOW > input.len() {
            break;
        }
        for (i, weight) in window.iter().enumerate() {
            out[at + i] += f32::from(input[start + i]) * weight;
        }
        previous = start;
        frame += 1;
    }
    out.truncate(length);
    out.into_iter()
        .map(|sample| sample.clamp(-32_768.0, 32_767.0) as i16)
        .collect()
}

/// Where near `nominal` a window of `input` best continues the previous one, which would have
/// gone on naturally at `natural`: the overlapping halves compared, the match normalised by the
/// candidate's loudness so a loud stretch is not preferred for being loud.
fn best_start(input: &[i16], natural: usize, nominal: usize) -> usize {
    let overlap = WINDOW - HOP;
    if natural + overlap > input.len() {
        return nominal;
    }
    let target = &input[natural..natural + overlap];
    let lowest = nominal.saturating_sub(TOLERANCE);
    let highest = (nominal + TOLERANCE).min(input.len().saturating_sub(WINDOW));
    let mut best = (f64::MIN, nominal);
    let mut start = lowest;
    while start <= highest {
        let candidate = &input[start..start + overlap];
        let mut dot = 0.0f64;
        let mut energy = 0.0f64;
        for i in (0..overlap).step_by(MEASURE_STRIDE) {
            let c = f64::from(candidate[i]);
            dot += f64::from(target[i]) * c;
            energy += c * c;
        }
        let score = dot / (energy.sqrt() + 1.0);
        if score > best.0 {
            best = (score, start);
        }
        start += SEARCH_STRIDE;
    }
    best.1
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f32 = 24_000.0;

    fn tone(hz: f32, seconds: f32) -> Vec<i16> {
        (0..(RATE * seconds) as usize)
            .map(|i| ((i as f32 * hz * std::f32::consts::TAU / RATE).sin() * 10_000.0) as i16)
            .collect()
    }

    fn rising_crossings(pcm: &[i16]) -> usize {
        pcm.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count()
    }

    #[test]
    fn faster_keeps_the_pitch() {
        let input = tone(220.0, 2.0);
        for speed in [1.5f32, 2.0] {
            let out = stretch(&input, speed);
            let seconds = out.len() as f32 / RATE;
            assert!(
                (seconds - 2.0 / speed).abs() < 0.02,
                "{speed}×: {seconds} s"
            );
            // The middle of it is still a 220 Hz tone: about 220 rising crossings a second.
            let middle = &out[out.len() / 4..out.len() * 3 / 4];
            let per_second = rising_crossings(middle) as f32 / (middle.len() as f32 / RATE);
            assert!(
                (per_second - 220.0).abs() < 6.0,
                "{speed}×: {per_second} Hz"
            );
            // Loud as before: the windows add up to one, no dips between them.
            let peak = middle.iter().map(|s| s.unsigned_abs()).max().unwrap();
            assert!((9_000..=10_500).contains(&peak), "{speed}×: peak {peak}");
        }
    }

    #[test]
    fn normal_speed_and_short_audio_are_left_alone() {
        let input = tone(220.0, 1.0);
        assert_eq!(stretch(&input, 1.0), input);
        let short = tone(220.0, 0.05);
        assert_eq!(stretch(&short, 2.0), short);
        assert_eq!(stretch(&input, f32::NAN), input);
    }
}
