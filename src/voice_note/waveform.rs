//! The waveform an audio message draws: the levels its message carried, or worked out once from
//! the downloaded file (and kept in the store), spread over as many bars as fit.

use std::path::Path;

use anyhow::Result;

/// Levels in a message go from 0 to 100.
pub const TOP: u8 = 100;

/// `levels` (0 to 100 each, any count) spread over `bars` bars, 0 to 1 each. Each bar takes the
/// loudest level it covers, so short sounds do not vanish when many levels share a bar.
pub fn bars(levels: &[u8], bars: usize) -> Vec<f32> {
    if bars == 0 {
        return Vec::new();
    }
    if levels.is_empty() {
        return vec![0.0; bars];
    }
    (0..bars)
        .map(|bar| {
            let from = bar * levels.len() / bars;
            let to = ((bar + 1) * levels.len() / bars)
                .max(from + 1)
                .min(levels.len());
            let loudest = levels[from.min(levels.len() - 1)..to]
                .iter()
                .copied()
                .max()
                .unwrap_or(0);
            f32::from(loudest.min(TOP)) / f32::from(TOP)
        })
        .collect()
}

/// The 64 levels WhatsApp sends, worked out from an audio file (decoded whole).
pub fn of_file(path: &Path) -> Result<Vec<u8>> {
    let samples = crate::playback::voice::decode(path)?;
    anyhow::ensure!(!samples.is_empty(), "no sound in this file");
    Ok(crate::stickers::sound::waveform(&samples))
}

/// A made-up waveform that looks like speech, for the demo and for tests.
pub fn speech_like(seed: u32, count: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = (state % 45) as f32;
            // Words come and go: a slow swell under the noise, quieter at the ends.
            let swell = ((i as f32 * 0.45).sin() * 0.5 + 0.5) * 50.0;
            let edges = (i.min(count - 1 - i) as f32 / 4.0).min(1.0);
            ((swell + noise + 5.0) * edges).clamp(4.0, 100.0) as u8
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_spread_over_the_bars() {
        let levels = [0, 100, 50, 25];
        assert_eq!(bars(&levels, 4), vec![0.0, 1.0, 0.5, 0.25]);
        // Fewer bars than levels: each takes its loudest.
        assert_eq!(bars(&levels, 2), vec![1.0, 0.5]);
        // More bars than levels: levels repeat.
        assert_eq!(
            bars(&levels, 8),
            vec![0.0, 0.0, 1.0, 1.0, 0.5, 0.5, 0.25, 0.25]
        );
        // Values past 100 (other clients) are capped; nothing known draws flat.
        assert_eq!(bars(&[255], 2), vec![1.0, 1.0]);
        assert_eq!(bars(&[], 3), vec![0.0, 0.0, 0.0]);
        assert!(bars(&levels, 0).is_empty());
    }

    #[test]
    fn a_voice_note_file_gets_64_levels() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/voice.ogg");
        let levels = of_file(&path).unwrap();
        assert_eq!(levels.len(), 64);
        assert_eq!(levels.iter().copied().max(), Some(100));
    }

    #[test]
    fn made_up_waveforms_stay_in_range() {
        let levels = speech_like(7, 64);
        assert_eq!(levels.len(), 64);
        assert!(levels.iter().all(|l| (4..=100).contains(l)));
        assert_ne!(speech_like(1, 64), speech_like(2, 64));
    }
}
