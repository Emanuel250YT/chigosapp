//! A video player. Media Foundation decodes on a background thread; a few frames wait in a queue
//! and the window shows each one when the media clock reaches it, rewriting a single texture.
//! The sound goes to the speakers from a short queue that follows the same clock.
//!
//! Memory stays small: at most `Options::queue` decoded frames, about half a second of sound and
//! one texture. Dropping the player stops the thread, which frees the decoder and the speakers.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::load::SizedTexture;
use egui::{ColorImage, TextureHandle, TextureOptions, Vec2};

use crate::playback::pacing::{Clock, drop_late_frame};
use crate::playback::sound::SoundQueue;

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Starts over at the end (GIFs).
    pub looped: bool,
    /// Plays the sound track.
    pub sound: bool,
    /// Starts playing as soon as the first frame is ready.
    pub autoplay: bool,
    /// Frames are decoded at most this big as shown, in pixels; never enlarged.
    pub max_size: [u32; 2],
    /// Decoded frames waiting for their turn.
    pub queue: usize,
    pub volume: f32,
}

/// Sound kept decoded ahead of the speakers.
const SOUND_AHEAD: f64 = 0.5;

struct Frame {
    pts: f64,
    image: Arc<ColorImage>,
}

struct VideoQueue {
    /// Bumped by every seek; frames decoded for an older position are not taken.
    generation: u64,
    frames: VecDeque<Frame>,
}

/// The clock and the seek it belongs to, locked together.
struct Timeline {
    clock: Clock,
    generation: u64,
}

#[derive(Default)]
struct Info {
    opened: bool,
    duration: f64,
    has_sound: bool,
    /// The decoder has nothing more until a seek (end of a file that does not loop).
    done: bool,
    error: Option<String>,
}

/// Counters for checking playback (`CHIGOSAPP_PLAYER_STATS`).
#[derive(Default)]
pub struct Stats {
    pub decoded: AtomicU64,
    pub dropped: AtomicU64,
    pub shown: AtomicU64,
    pub sound_frames: AtomicU64,
}

struct Shared {
    timeline: Mutex<Timeline>,
    video: Mutex<VideoQueue>,
    sound: Mutex<SoundQueue>,
    info: Mutex<Info>,
    /// `f32` bits.
    volume: AtomicU32,
    stats: Stats,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take playback down with it.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum Command {
    Seek {
        to: f64,
        generation: u64,
    },
    /// Room was made in the frame queue.
    Wake,
}

pub struct Player {
    shared: Arc<Shared>,
    commands: Sender<Command>,
    options: Options,
    texture: Option<TextureHandle>,
    /// The size of the texture's picture.
    size: Option<Vec2>,
    ended: bool,
    path: PathBuf,
}

impl Player {
    pub fn open(ctx: &egui::Context, path: &Path, options: Options) -> Self {
        let shared = Arc::new(Shared {
            timeline: Mutex::new(Timeline {
                clock: Clock::new(!options.autoplay),
                generation: 0,
            }),
            video: Mutex::new(VideoQueue {
                generation: 0,
                frames: VecDeque::new(),
            }),
            sound: Mutex::new(SoundQueue::new(48_000)),
            info: Mutex::new(Info::default()),
            volume: AtomicU32::new(options.volume.to_bits()),
            stats: Stats::default(),
        });
        let (commands, receiver) = channel();
        let thread_shared = shared.clone();
        let thread_ctx = ctx.clone();
        let file = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("video".into())
            .spawn(move || {
                let result = decode(&file, options, &thread_shared, &receiver, &thread_ctx);
                if let Err(error) = result {
                    lock(&thread_shared.info).error = Some(format!("{error:#}"));
                    crate::paths::debug_log(&format!("video: {error:#}"));
                    thread_ctx.request_repaint();
                }
            });
        if let Err(error) = spawned {
            lock(&shared.info).error = Some(error.to_string());
        }
        Self {
            shared,
            commands,
            options,
            texture: None,
            size: None,
            ended: false,
            path: path.to_path_buf(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Shows the frame due now; call once per frame while the player is drawn.
    pub fn update(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let position = lock(&self.shared.timeline).clock.position(now);
        let mut newest = None;
        let next_due;
        {
            let mut video = lock(&self.shared.video);
            while video
                .frames
                .front()
                .is_some_and(|frame| frame.pts <= position + 0.002)
            {
                newest = video.frames.pop_front();
            }
            next_due = video.frames.front().map(|frame| frame.pts - position);
        }
        if let Some(frame) = newest {
            self.show(ctx, frame);
            let _ = self.commands.send(Command::Wake);
        }
        let running = lock(&self.shared.timeline).clock.running();
        let done = lock(&self.shared.info).done && !self.options.looped;
        if running && done && next_due.is_none() && lock(&self.shared.sound).is_empty() {
            // Played to the end: stop there.
            lock(&self.shared.timeline).clock.pause(now);
            self.ended = true;
        }
        if running && !self.ended {
            let wait = next_due.unwrap_or(0.1).clamp(0.0, 0.1);
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        }
    }

    fn show(&mut self, ctx: &egui::Context, frame: Frame) {
        let [w, h] = frame.image.resolution();
        self.size = Some(Vec2::new(w as f32, h as f32));
        match &mut self.texture {
            Some(texture) => texture.set(frame.image, TextureOptions::LINEAR),
            None => {
                self.texture = Some(ctx.load_texture("video", frame.image, TextureOptions::LINEAR));
            }
        }
        self.shared.stats.shown.fetch_add(1, Ordering::Relaxed);
    }

    /// The current frame, once one was decoded.
    pub fn texture(&self) -> Option<SizedTexture> {
        let texture = self.texture.as_ref()?;
        Some(SizedTexture::new(texture.id(), self.size?))
    }

    /// The size of the frames as shown, in pixels.
    pub fn size(&self) -> Option<Vec2> {
        self.size
    }

    pub fn position(&self) -> f64 {
        let position = lock(&self.shared.timeline).clock.position(Instant::now());
        let duration = self.duration();
        if self.options.looped && duration > 0.0 {
            position % duration
        } else if duration > 0.0 {
            position.min(duration)
        } else {
            position
        }
    }

    /// Seconds, or 0 while unknown.
    pub fn duration(&self) -> f64 {
        lock(&self.shared.info).duration
    }

    #[cfg(all(test, windows))]
    pub fn opened(&self) -> bool {
        lock(&self.shared.info).opened
    }

    pub fn has_sound(&self) -> bool {
        lock(&self.shared.info).has_sound
    }

    pub fn error(&self) -> Option<String> {
        lock(&self.shared.info).error.clone()
    }

    /// Waiting for the decoder (opening, or after a seek).
    #[cfg(all(test, windows))]
    pub fn buffering(&self) -> bool {
        lock(&self.shared.timeline).clock.held()
    }

    pub fn playing(&self) -> bool {
        !lock(&self.shared.timeline).clock.paused() && !self.ended
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn play(&mut self) {
        if self.ended {
            self.seek(0.0);
        }
        lock(&self.shared.timeline).clock.play(Instant::now());
    }

    pub fn pause(&mut self) {
        lock(&self.shared.timeline).clock.pause(Instant::now());
    }

    pub fn toggle(&mut self) {
        if self.playing() {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Jumps to `to` seconds; the picture waits there until the decoder catches up.
    pub fn seek(&mut self, to: f64) {
        let duration = self.duration();
        let to = if duration > 0.0 {
            to.clamp(0.0, duration)
        } else {
            to.max(0.0)
        };
        let generation = {
            let mut timeline = lock(&self.shared.timeline);
            timeline.generation += 1;
            timeline.clock.hold_at(to, Instant::now());
            timeline.generation
        };
        {
            let mut video = lock(&self.shared.video);
            video.generation = generation;
            video.frames.clear();
        }
        lock(&self.shared.sound).reset(generation, to);
        lock(&self.shared.info).done = false;
        self.ended = false;
        let _ = self.commands.send(Command::Seek { to, generation });
    }

    pub fn volume(&self) -> f32 {
        f32::from_bits(self.shared.volume.load(Ordering::Relaxed))
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared
            .volume
            .store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    #[cfg(all(test, windows))]
    pub fn stats(&self) -> &Stats {
        &self.shared.stats
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // The thread ends when it finds the command channel closed.
        if std::env::var_os("CHIGOSAPP_PLAYER_STATS").is_some() {
            let stats = &self.shared.stats;
            eprintln!(
                "player stats: {} frames decoded, {} dropped late, {} shown, {} sound frames played, error: {:?}",
                stats.decoded.load(Ordering::Relaxed),
                stats.dropped.load(Ordering::Relaxed),
                stats.shown.load(Ordering::Relaxed),
                stats.sound_frames.load(Ordering::Relaxed),
                lock(&self.shared.info).error,
            );
        }
    }
}

/// Pushes a frame unless a seek made it stale; `true` when the queue was empty before.
fn push_frame(shared: &Shared, generation: u64, pts: f64, image: ColorImage) -> bool {
    let mut video = lock(&shared.video);
    if video.generation != generation {
        return false;
    }
    let was_empty = video.frames.is_empty();
    video.frames.push_back(Frame {
        pts,
        image: Arc::new(image),
    });
    was_empty
}

/// Lets the clock run once the frame (or sound) at the seek target is ready.
fn release(shared: &Shared, generation: u64, ctx: &egui::Context) {
    let mut timeline = lock(&shared.timeline);
    if timeline.generation == generation {
        timeline.clock.release(Instant::now());
    }
    drop(timeline);
    ctx.request_repaint();
}

/// The decoding thread: fills the frame and sound queues and follows seeks until the player is
/// dropped.
fn decode(
    path: &Path,
    options: Options,
    shared: &Arc<Shared>,
    commands: &Receiver<Command>,
    ctx: &egui::Context,
) -> anyhow::Result<()> {
    // Made first and dropped last: everything below lives inside it.
    let _runtime = crate::playback::mf::Runtime::start()?;
    let speakers = if options.sound {
        crate::playback::sound::Speakers::find()
    } else {
        None
    };
    let output_rate = speakers
        .as_ref()
        .map(crate::playback::sound::Speakers::rate);
    let mut decoder = crate::playback::mf::Decoder::open(path, options.max_size, output_rate)?;
    let has_video = decoder.has_video();
    let sound_format = decoder.sound();
    let mut converter = None;
    let mut _stream = None;
    if let (Some(format), Some(speakers), Some(rate)) = (sound_format, speakers, output_rate) {
        lock(&shared.sound).set_rate(rate);
        converter = Some(crate::playback::sound::Converter::new(
            format.channels,
            format.rate,
            rate,
        ));
        let speaker_shared = shared.clone();
        let fill = move |out: &mut [f32], channels: usize| {
            let position = {
                let timeline = lock(&speaker_shared.timeline);
                timeline
                    .clock
                    .running()
                    .then(|| timeline.clock.position(Instant::now()))
            };
            let volume = f32::from_bits(speaker_shared.volume.load(Ordering::Relaxed));
            let played = lock(&speaker_shared.sound).render(position, volume, out, channels);
            speaker_shared
                .stats
                .sound_frames
                .fetch_add(played as u64, Ordering::Relaxed);
        };
        match speakers.start(fill) {
            Ok(stream) => _stream = Some(stream),
            Err(error) => {
                crate::paths::debug_log(&format!("video sound: {error}"));
                converter = None;
            }
        }
    }
    let has_sound = converter.is_some();
    let duration = decoder.duration();
    {
        let mut info = lock(&shared.info);
        info.opened = true;
        info.duration = duration;
        info.has_sound = has_sound;
    }
    ctx.request_repaint();

    let mut generation = 0u64;
    // Added to every time: the loops played so far.
    let mut offset = 0.0;
    let mut video_done = !has_video;
    let mut sound_done = !has_sound;
    // Where the clock waits until the first frame there is decoded.
    let mut target = Some(0.0);
    // While catching up to `target`: the last frame before it, not converted yet.
    let mut before: Option<crate::playback::mf::VideoSample> = None;
    let mut last_pts = 0.0f64;
    let mut last_shown = f64::NEG_INFINITY;
    let mut idle = false;
    loop {
        let command = if idle {
            match commands.recv_timeout(Duration::from_millis(20)) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            }
        } else {
            match commands.try_recv() {
                Ok(command) => Some(command),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        };
        idle = false;
        if let Some(Command::Seek { to, generation: g }) = command {
            decoder.seek(to)?;
            generation = g;
            offset = 0.0;
            video_done = !has_video;
            sound_done = !has_sound;
            target = Some(to);
            before = None;
            last_shown = f64::NEG_INFINITY;
            if let Some(converter) = &mut converter {
                converter.reset();
            }
            continue;
        }

        let sound_low = !sound_done && lock(&shared.sound).buffered() < SOUND_AHEAD;
        if sound_low && let Some(converter) = &mut converter {
            match decoder.read_sound()? {
                Some((pts, block)) => {
                    let pts = pts + offset;
                    let mut stereo = converter.process(&block);
                    let mut at = pts;
                    if let Some(target) = target {
                        // Sound before the seek target is cut.
                        let rate = f64::from(lock(&shared.sound).rate());
                        let cut = ((target - pts) * rate)
                            .round()
                            .clamp(0.0, (stereo.len() / 2) as f64)
                            as usize
                            * 2;
                        stereo.drain(..cut);
                        at = pts.max(target);
                    }
                    let mut sound = lock(&shared.sound);
                    if sound.generation == generation && !stereo.is_empty() {
                        sound.push(at, &stereo);
                    }
                    drop(sound);
                    if !has_video && target.is_some() {
                        target = None;
                        release(shared, generation, ctx);
                    }
                }
                None => sound_done = true,
            }
            continue;
        }

        let video_room = lock(&shared.video).frames.len() < options.queue.max(1);
        if !video_done && video_room {
            match decoder.read_video()? {
                Some(sample) => {
                    shared.stats.decoded.fetch_add(1, Ordering::Relaxed);
                    last_pts = last_pts.max(sample.pts);
                    let pts = sample.pts + offset;
                    if let Some(goal) = target {
                        if pts < goal - 0.001 {
                            before = Some(sample);
                            continue;
                        }
                        // The frame showing at the target is the last one before it, unless
                        // this one starts right there.
                        if pts > goal + 0.001
                            && let Some(previous) = before.take()
                        {
                            push_frame(shared, generation, goal, previous.picture()?);
                        }
                        push_frame(shared, generation, pts, sample.picture()?);
                        last_shown = pts;
                        target = None;
                        release(shared, generation, ctx);
                        continue;
                    }
                    let clock = lock(&shared.timeline).clock.position(Instant::now());
                    if drop_late_frame(pts, clock, last_shown) {
                        shared.stats.dropped.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    if push_frame(shared, generation, pts, sample.picture()?) {
                        ctx.request_repaint();
                    }
                    last_shown = pts;
                }
                None => {
                    video_done = true;
                    // Asked for a time past the last frame: show the last one.
                    if let (Some(goal), Some(previous)) = (target, before.take()) {
                        push_frame(shared, generation, goal, previous.picture()?);
                    }
                    if target.take().is_some() {
                        release(shared, generation, ctx);
                    }
                }
            }
            continue;
        }

        if video_done && sound_done {
            if options.looped {
                // Plays on from the start; times keep growing so the clock never jumps back.
                let length = if duration > last_pts {
                    duration
                } else {
                    last_pts + 0.04
                };
                decoder.seek(0.0)?;
                offset += length;
                last_pts = 0.0;
                video_done = !has_video;
                sound_done = !has_sound;
                continue;
            }
            let mut info = lock(&shared.info);
            if !info.done {
                info.done = true;
                ctx.request_repaint();
            }
        }
        idle = true;
    }
}

// The player decodes with Media Foundation: elsewhere it only reports that it cannot.
#[cfg(all(test, windows))]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use crate::playback::video::{Options, Player};

    fn fixture(name: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(name)
    }

    fn options(looped: bool) -> Options {
        Options {
            looped,
            sound: false,
            autoplay: true,
            max_size: [2048, 2048],
            queue: 3,
            volume: 0.0,
        }
    }

    /// Runs the player like the window does, at about 60 frames a second.
    fn run(player: &mut Player, ctx: &egui::Context, seconds: f64) {
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end {
            player.update(ctx);
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    /// Runs until the first frame shows (opening takes a moment, more so in debug builds).
    fn first_frame(player: &mut Player, ctx: &egui::Context) {
        let end = Instant::now() + Duration::from_secs(10);
        while player.texture().is_none() && player.error().is_none() && Instant::now() < end {
            player.update(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(player.error().is_none(), "{:?}", player.error());
        assert!(player.texture().is_some(), "no frame within 10 s");
    }

    fn shown(player: &Player) -> u64 {
        player
            .stats()
            .shown
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn plays_frames_in_time_and_stops_at_the_end() {
        let ctx = egui::Context::default();
        let mut player = Player::open(&ctx, &fixture("tone.mp4"), options(false));
        first_frame(&mut player, &ctx);
        assert!(player.opened());
        assert_eq!(player.size(), Some(egui::vec2(160.0, 90.0)));
        let start = player.position();
        run(&mut player, &ctx, 0.4);
        let moved = player.position() - start;
        assert!(
            (0.3..0.5).contains(&moved),
            "the clock follows real time: {moved}"
        );
        run(&mut player, &ctx, 1.0);
        assert!(player.ended(), "played to the end");
        assert!(!player.playing());
        assert!((player.position() - player.duration()).abs() < 0.1);
        assert!(shown(&player) >= 18, "{} frames shown", shown(&player));

        // Playing at the end starts over.
        player.play();
        assert!(player.playing());
        first_frame(&mut player, &ctx);
        run(&mut player, &ctx, 0.2);
        assert!(player.position() < 0.5, "{}", player.position());
    }

    #[test]
    fn a_seek_waits_for_the_frame_there() {
        let ctx = egui::Context::default();
        let mut player = Player::open(&ctx, &fixture("tone.mp4"), options(false));
        first_frame(&mut player, &ctx);
        player.pause();
        player.seek(0.7);
        assert!(player.buffering());
        let end = Instant::now() + Duration::from_secs(10);
        while player.buffering() && Instant::now() < end {
            run(&mut player, &ctx, 0.02);
        }
        assert!(!player.buffering());
        run(&mut player, &ctx, 0.2);
        assert!(
            (player.position() - 0.7).abs() < 0.01,
            "paused at the target: {}",
            player.position()
        );
    }

    #[test]
    fn gifs_loop_without_end() {
        let ctx = egui::Context::default();
        let mut player = Player::open(&ctx, &fixture("tone.mp4"), options(true));
        first_frame(&mut player, &ctx);
        let before = shown(&player);
        // 1.5 s of a 1 s clip at 25 frames a second.
        run(&mut player, &ctx, 1.5);
        assert!(player.playing());
        assert!(!player.ended());
        let played = shown(&player) - before;
        assert!(played >= 30, "kept showing frames past the end: {played}");
    }
}
