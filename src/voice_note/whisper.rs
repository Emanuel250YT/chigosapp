//! whisper.cpp, the local speech recognizer, through the C shim built by `build/whisper.rs`.
//! Everything runs on this computer: audio never goes anywhere.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, bail};

/// whisper wants 16 kHz mono.
pub const RATE: u32 = 16_000;

type Progress = extern "C" fn(c_int, *mut c_void);
type Abort = extern "C" fn(*mut c_void) -> bool;

unsafe extern "C" {
    fn chigo_whisper_quiet();
    fn chigo_whisper_load(data: *const c_void, size: usize) -> *mut c_void;
    #[allow(clippy::too_many_arguments)]
    fn chigo_whisper_run(
        ctx: *mut c_void,
        samples: *const f32,
        count: c_int,
        threads: c_int,
        language: *const c_char,
        beam_size: c_int,
        progress: Option<Progress>,
        abort: Option<Abort>,
        user: *mut c_void,
    ) -> c_int;
    fn chigo_whisper_segments(ctx: *mut c_void) -> c_int;
    fn chigo_whisper_segment_text(ctx: *mut c_void, segment: c_int) -> *const c_char;
    fn chigo_whisper_language(ctx: *mut c_void) -> *const c_char;
    fn chigo_whisper_free(ctx: *mut c_void);
}

/// What a transcription found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub text: String,
    /// The language whisper detected, as a code like `es`.
    pub language: Option<String>,
}

/// A loaded model (a few hundred MB in memory): load it once, transcribe many times.
pub struct Model {
    ctx: NonNull<c_void>,
}

// The context is used by one thread at a time (`&mut self`), which whisper.cpp allows.
unsafe impl Send for Model {}

impl Model {
    /// Loads a ggml model file. The file is mapped and read during the call: whisper's own
    /// loader would take the path in the ANSI code page, which breaks on non-ASCII user names.
    pub fn load(path: &Path) -> Result<Self> {
        if !cpu_is_supported() {
            bail!("this computer's processor lacks the AVX2 instructions the speech model needs");
        }
        let file = std::fs::File::open(path).context("open the speech model")?;
        // SAFETY: the file is ours (the models folder) and nothing writes it while it is mapped.
        let map = unsafe { memmap2::Mmap::map(&file) }.context("map the speech model")?;
        // SAFETY: plain C call; the shim swallows C++ exceptions.
        unsafe { chigo_whisper_quiet() };
        // SAFETY: the buffer outlives the call, which copies what it needs.
        let ctx = unsafe { chigo_whisper_load(map.as_ptr().cast(), map.len()) };
        NonNull::new(ctx)
            .map(|ctx| Self { ctx })
            .context("the speech model could not be loaded")
    }

    /// Transcribes 16 kHz mono samples in `language` (a code, or `auto` to detect it), with
    /// `beam_size` beams (1: greedy). `progress` gets percentages; setting `cancel` stops it
    /// early with an error.
    pub fn transcribe(
        &mut self,
        samples: &[f32],
        language: &str,
        threads: usize,
        beam_size: u8,
        progress: &mut dyn FnMut(u8),
        cancel: &AtomicBool,
    ) -> Result<Heard> {
        let count = c_int::try_from(samples.len()).context("audio too long")?;
        let language = CString::new(language).context("language code")?;
        let mut call = Call { progress, cancel };
        let user = (&mut call as *mut Call<'_>).cast::<c_void>();
        // SAFETY: the context is valid; `samples`, `language` and `call` live through the call,
        // and the callbacks only run inside it.
        let status = unsafe {
            chigo_whisper_run(
                self.ctx.as_ptr(),
                samples.as_ptr(),
                count,
                c_int::try_from(threads.max(1)).unwrap_or(4),
                language.as_ptr(),
                c_int::from(beam_size),
                Some(on_progress),
                Some(on_abort),
                user,
            )
        };
        if cancel.load(Ordering::Relaxed) {
            bail!("cancelled");
        }
        if status != 0 {
            bail!("the speech model failed (code {status})");
        }
        // SAFETY: the context is valid and holds the results of the run above; the strings are
        // copied before the next call.
        let (text, language) = unsafe {
            let ctx = self.ctx.as_ptr();
            let mut text = String::new();
            for segment in 0..chigo_whisper_segments(ctx) {
                let piece = chigo_whisper_segment_text(ctx, segment);
                if !piece.is_null() {
                    text.push_str(&CStr::from_ptr(piece).to_string_lossy());
                }
            }
            let language = chigo_whisper_language(ctx);
            let language = (!language.is_null())
                .then(|| CStr::from_ptr(language).to_string_lossy().into_owned());
            (text, language)
        };
        Ok(Heard {
            text: tidy(&text),
            language,
        })
    }
}

impl Drop for Model {
    fn drop(&mut self) {
        // SAFETY: the context came from `chigo_whisper_load` and is freed once.
        unsafe { chigo_whisper_free(self.ctx.as_ptr()) };
    }
}

struct Call<'a> {
    progress: &'a mut dyn FnMut(u8),
    cancel: &'a AtomicBool,
}

extern "C" fn on_progress(percent: c_int, user: *mut c_void) {
    // SAFETY: `user` is the `Call` passed to `chigo_whisper_run`, alive during the run.
    let call = unsafe { &mut *user.cast::<Call<'_>>() };
    (call.progress)(percent.clamp(0, 100) as u8);
}

extern "C" fn on_abort(user: *mut c_void) -> bool {
    // SAFETY: as in `on_progress`; only read here.
    let call = unsafe { &*user.cast::<Call<'_>>() };
    call.cancel.load(Ordering::Relaxed)
}

/// The model's instructions are compiled for AVX2 and FMA (see `build/whisper.rs`).
pub fn cpu_is_supported() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("f16c")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// Segments joined into one text: whisper starts each with a space, and marks silence or music
/// with bracketed tags (`[Música]`, `(risas)`), which are dropped when they are all there is.
pub fn tidy(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let only_tags = joined.split_whitespace().all(|word| {
        let word = word.trim_matches(|c: char| c.is_ascii_punctuation());
        word.is_empty()
    }) || is_only_tags(&joined);
    if only_tags { String::new() } else { joined }
}

/// `[BLANK_AUDIO]`, `[Música]`, `(risas)` and the like, with nothing else.
fn is_only_tags(text: &str) -> bool {
    let mut rest = text.trim();
    if rest.is_empty() {
        return true;
    }
    while !rest.is_empty() {
        let close = match rest.chars().next() {
            Some('[') => ']',
            Some('(') => ')',
            Some('*') => '*',
            _ => return false,
        };
        let Some(end) = rest[1..].find(close) else {
            return false;
        };
        rest = rest[end + 2..].trim_start();
    }
    true
}

/// 24 kHz samples (what the app decodes audio to) as whisper's 16 kHz: a windowed-sinc low-pass
/// at about 7.5 kHz, read at every 1.5 input samples.
pub fn to_16k(samples: &[i16], from_rate: u32) -> Vec<f32> {
    if samples.is_empty() || from_rate == 0 {
        return Vec::new();
    }
    let step = f64::from(from_rate) / f64::from(RATE);
    if (step - 1.0).abs() < 1e-9 {
        return samples.iter().map(|s| f32::from(*s) / 32_768.0).collect();
    }
    // Cut-off as a fraction of the input rate, under the output's Nyquist.
    let cutoff = 0.47 * f64::from(RATE.min(from_rate)) / f64::from(from_rate);
    const HALF: isize = 16;
    let count = (samples.len() as f64 / step).floor() as usize;
    let mut out = Vec::with_capacity(count);
    for n in 0..count {
        let t = n as f64 * step;
        let center = t.floor() as isize;
        let mut sum = 0.0f64;
        let mut weight = 0.0f64;
        for k in (center - HALF + 1)..=(center + HALF) {
            let x = t - k as f64;
            let window = 0.5 + 0.5 * (std::f64::consts::PI * x / HALF as f64).cos();
            let arg = 2.0 * cutoff * x;
            let sinc = if arg.abs() < 1e-9 {
                1.0
            } else {
                (std::f64::consts::PI * arg).sin() / (std::f64::consts::PI * arg)
            };
            let h = 2.0 * cutoff * sinc * window;
            weight += h;
            if k >= 0
                && let Some(sample) = samples.get(k as usize)
            {
                sum += f64::from(*sample) * h;
            }
        }
        let value = if weight.abs() > 1e-9 {
            sum / weight
        } else {
            0.0
        };
        out.push((value / 32_768.0).clamp(-1.0, 1.0) as f32);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_alone_are_no_transcript() {
        assert_eq!(tidy(" Hola,  ¿cómo estás?"), "Hola, ¿cómo estás?");
        assert_eq!(tidy(" [Música]"), "");
        assert_eq!(tidy("[BLANK_AUDIO]"), "");
        assert_eq!(tidy(" (risas) [Música]"), "");
        assert_eq!(tidy(" ..."), "");
        assert_eq!(tidy("(risas) qué bueno"), "(risas) qué bueno");
    }

    #[test]
    fn resampling_keeps_length_and_tone() {
        // One second of 440 Hz at 24 kHz.
        let tone: Vec<i16> = (0..24_000)
            .map(|i| {
                ((i as f32 / 24_000.0 * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16
            })
            .collect();
        let out = to_16k(&tone, 24_000);
        assert_eq!(out.len(), 16_000);
        let middle = &out[4_000..12_000];
        let rising = middle
            .windows(2)
            .filter(|w| w[0] < 0.0 && w[1] >= 0.0)
            .count();
        assert!((218..=222).contains(&rising), "{rising}");
        let peak = middle.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 16_000.0 / 32_768.0).abs() < 0.03, "{peak}");

        // A tone above the new Nyquist (10 kHz) is filtered out rather than folded back.
        let high: Vec<i16> = (0..24_000)
            .map(|i| {
                ((i as f32 / 24_000.0 * 10_000.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16
            })
            .collect();
        let out = to_16k(&high, 24_000);
        let peak = out[1_000..15_000]
            .iter()
            .fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(peak < 0.05, "{peak}");
        assert!(to_16k(&[], 24_000).is_empty());
    }

    /// Runs the real model when `CHIGOSAPP_WHISPER_MODEL` names a ggml file and
    /// `CHIGOSAPP_WHISPER_AUDIO` an audio file (`CHIGOSAPP_WHISPER_EXPECT` a word it must hear):
    /// `cargo test transcribes_a_real_file -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a downloaded model"]
    fn transcribes_a_real_file() {
        let model = std::env::var_os("CHIGOSAPP_WHISPER_MODEL").expect("model path");
        let audio = std::env::var_os("CHIGOSAPP_WHISPER_AUDIO").expect("audio path");
        let started = std::time::Instant::now();
        let mut model = Model::load(Path::new(&model)).unwrap();
        let loaded = started.elapsed();
        let pcm = crate::playback::voice::decode(Path::new(&audio)).unwrap();
        let samples = to_16k(&pcm, crate::playback::voice::RATE);
        let cancel = AtomicBool::new(false);
        let mut last = 0;
        let threads = crate::voice_note::transcriber::threads();
        let beam = std::env::var("CHIGOSAPP_WHISPER_BEAM")
            .ok()
            .and_then(|b| b.parse().ok())
            .unwrap_or(crate::voice_note::transcriber::BEAM_SIZE);
        let heard = model
            .transcribe(&samples, "auto", threads, beam, &mut |p| last = p, &cancel)
            .unwrap();
        println!(
            "loaded in {loaded:?}, {:.1} s of audio in {:?} on {threads} threads, beam {beam}, {:?}: {}",
            samples.len() as f32 / RATE as f32,
            started.elapsed() - loaded,
            heard.language,
            heard.text
        );
        if let Some(word) = std::env::var_os("CHIGOSAPP_WHISPER_EXPECT") {
            let word = word.to_string_lossy().to_lowercase();
            assert!(heard.text.to_lowercase().contains(&word), "{}", heard.text);
        }
        assert!(last > 0);
    }
}
