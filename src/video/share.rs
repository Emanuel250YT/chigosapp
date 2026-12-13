//! Outgoing call video: pictures from a [`Pictures`] source (a monitor, a camera) encoded on their
//! own thread in WhatsApp's format (Constrained Baseline, at most 1280x720, 15-20 fps), at a
//! bitrate that can change while it runs. Access units come out with their RTP timestamps through
//! any [`FrameOutput`].

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::i18n::Said;
use crate::video::capture::{Capturer, Monitor};
use crate::video::clock::rtp_timestamp;
use crate::video::encoder::{EncoderChoice, EncoderSettings, H264Encoder};

/// WhatsApp's frame rates: its low-bandwidth mode and its best.
pub const MIN_FPS: u32 = 15;
pub const MAX_FPS: u32 = 20;
/// Bitrates a share accepts, in bits per second (WhatsApp tops out around 2 Mbps).
pub const MIN_BITRATE: u32 = 150_000;
pub const MAX_BITRATE: u32 = 2_500_000;
/// Seconds between scheduled keyframes; the peer asks for more when it needs them.
const KEYFRAME_SECONDS: u32 = 4;

/// How to send a stream (a screen share or a camera).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShareSettings {
    /// The picture fits in this size, keeping the source's aspect ratio (at most 1280x720).
    pub max_width: u32,
    pub max_height: u32,
    /// Frames per second, 15 to 20.
    pub fps: u32,
    /// Starting bitrate in bits per second; `ShareControl::set_bitrate` changes it later.
    pub bitrate: u32,
    pub encoder: EncoderChoice,
}

impl Default for ShareSettings {
    fn default() -> Self {
        Self {
            max_width: 1280,
            max_height: 720,
            fps: MIN_FPS,
            bitrate: 1_000_000,
            encoder: EncoderChoice::Automatic,
        }
    }
}

impl ShareSettings {
    /// The same settings within WhatsApp's limits.
    pub fn clamped(self) -> Self {
        Self {
            max_width: self.max_width.clamp(16, 1280),
            max_height: self.max_height.clamp(16, 720),
            fps: self.fps.clamp(MIN_FPS, MAX_FPS),
            bitrate: self.bitrate.clamp(MIN_BITRATE, MAX_BITRATE),
            encoder: self.encoder,
        }
    }
}

/// What a running stream uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareInfo {
    /// The encoder's name ("NVIDIA H.264 Encoder MFT", "Microsoft H.264 Encoder").
    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// One encoded access unit of a stream.
#[derive(Clone, Debug)]
pub struct EncodedFrame {
    /// Annex-B; a keyframe starts with SPS and PPS.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// Capture time on the 90 kHz RTP clock shared by every source (`clock::rtp_timestamp`).
    pub timestamp: u32,
    /// When the picture was captured, on whatsapp-rust's monotonic clock.
    pub captured_at: whatsapp_rust::time::Instant,
}

/// What became of a frame handed to a [`FrameOutput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Sent,
    /// The consumer was full: the frame is gone, so the next one is made a keyframe.
    Dropped,
    /// The consumer is gone: the stream stops.
    Closed,
}

/// Where a stream's access units go.
pub trait FrameOutput: Send + 'static {
    /// False when the consumer is behind: the stream skips this frame (before encoding, so every
    /// frame that is sent still decodes).
    fn ready(&self) -> bool;
    fn deliver(&mut self, frame: EncodedFrame) -> Delivery;
}

impl FrameOutput for async_channel::Sender<EncodedFrame> {
    fn ready(&self) -> bool {
        !self.is_full()
    }

    fn deliver(&mut self, frame: EncodedFrame) -> Delivery {
        match self.try_send(frame) {
            Ok(()) => Delivery::Sent,
            Err(async_channel::TrySendError::Full(_)) => Delivery::Dropped,
            Err(async_channel::TrySendError::Closed(_)) => Delivery::Closed,
        }
    }
}

/// Where a stream's pictures come from: a screen capture or a camera. Opened and used on the
/// stream's own thread.
pub trait Pictures {
    /// The size of every picture: even, at most 1280x720.
    fn size(&self) -> (u32, u32);
    /// The newest picture, NV12 of [`size`](Self::size); asked for once per frame interval. An
    /// error ends the stream.
    fn picture(&mut self) -> anyhow::Result<&[u8]>;
}

impl Pictures for Capturer {
    fn size(&self) -> (u32, u32) {
        Capturer::size(self)
    }

    fn picture(&mut self) -> anyhow::Result<&[u8]> {
        Ok(self.frame())
    }
}

/// State shared between a stream's thread and its handles.
struct Shared {
    stop: AtomicBool,
    keyframe: AtomicBool,
    bitrate: AtomicU32,
    running: AtomicBool,
    error: Mutex<Option<Said>>,
    info: Mutex<Option<ShareInfo>>,
}

/// Steers a running stream from anywhere (cheap to clone).
#[derive(Clone)]
pub struct ShareControl(Arc<Shared>);

impl ShareControl {
    /// The next frame is encoded as an IDR (with SPS and PPS). Call it on
    /// `CallEvent::VideoKeyframeNeeded`.
    pub fn request_keyframe(&self) {
        self.0.keyframe.store(true, Ordering::Relaxed);
    }

    /// Changes the bitrate from the next frame on (clamped to `MIN_BITRATE..=MAX_BITRATE`).
    pub fn set_bitrate(&self, bits: u32) {
        self.0
            .bitrate
            .store(bits.clamp(MIN_BITRATE, MAX_BITRATE), Ordering::Relaxed);
    }

    pub fn bitrate(&self) -> u32 {
        self.0.bitrate.load(Ordering::Relaxed)
    }

    /// False once the stream ended (stopped, or failed: see `error`).
    pub fn is_running(&self) -> bool {
        self.0.running.load(Ordering::Relaxed)
    }

    /// Why the stream stopped on its own, if it did.
    pub fn error(&self) -> Option<Said> {
        self.0.error.lock().ok().and_then(|e| e.clone())
    }

    /// The encoder and size in use (they can change if a hardware encoder fails mid-stream).
    pub fn info(&self) -> Option<ShareInfo> {
        self.0.info.lock().ok().and_then(|i| i.clone())
    }

    /// Asks the stream to stop; its thread ends within a frame and closes its source.
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
    }

    /// Whether both steer the same stream.
    pub fn same(&self, other: &ShareControl) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// A running stream. Dropping it stops the stream (without waiting for the thread), which closes
/// its source.
pub struct VideoStream {
    control: ShareControl,
    info: ShareInfo,
    thread: Option<JoinHandle<()>>,
}

impl VideoStream {
    /// Shares `monitor` into `output`. Blocks while the capture and the encoder open (a fraction
    /// of a second): call it off the UI thread.
    pub fn screen(
        monitor: &Monitor,
        settings: ShareSettings,
        output: impl FrameOutput,
    ) -> anyhow::Result<Self> {
        let settings = settings.clamped();
        let monitor = monitor.clone();
        let max = (settings.max_width, settings.max_height);
        Self::start_with(
            "screen share",
            move || Capturer::new(std::slice::from_ref(&monitor), max),
            settings,
            output,
        )
    }

    /// Starts a stream named `name` (for its thread and the log): `open` makes its picture source
    /// on the stream's thread, and the encoder opens at the source's size. Returns once both are
    /// open, or with why one did not.
    pub fn start_with<P, F>(
        name: &'static str,
        open: F,
        settings: ShareSettings,
        output: impl FrameOutput,
    ) -> anyhow::Result<Self>
    where
        P: Pictures,
        F: FnOnce() -> anyhow::Result<P> + Send + 'static,
    {
        let settings = settings.clamped();
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            keyframe: AtomicBool::new(true),
            bitrate: AtomicU32::new(settings.bitrate),
            running: AtomicBool::new(true),
            error: Mutex::new(None),
            info: Mutex::new(None),
        });
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name(name.into())
                .spawn(move || {
                    produce(name, open, settings, output, &shared, started_tx);
                    shared.running.store(false, Ordering::Relaxed);
                })
                .with_context(|| format!("{name} thread"))?
        };
        let info = match started_rx.recv() {
            Ok(Ok(info)) => info,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                let _ = thread.join();
                anyhow::bail!("the {name} thread ended while starting");
            }
        };
        Ok(Self {
            control: ShareControl(shared),
            info,
            thread: Some(thread),
        })
    }

    /// What the stream started with.
    pub fn info(&self) -> &ShareInfo {
        &self.info
    }

    pub fn control(&self) -> ShareControl {
        self.control.clone()
    }

    pub fn request_keyframe(&self) {
        self.control.request_keyframe();
    }

    pub fn set_bitrate(&self, bits: u32) {
        self.control.set_bitrate(bits);
    }

    /// Stops the stream and waits for its thread (at most about one frame).
    pub fn stop(mut self) {
        self.control.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for VideoStream {
    fn drop(&mut self) {
        self.control.stop();
    }
}

/// Opens the encoder for a stream (`Automatic` falls back to software when no hardware one starts).
fn open_encoder(
    choice: EncoderChoice,
    size: (u32, u32),
    fps: u32,
    bitrate: u32,
) -> anyhow::Result<H264Encoder> {
    H264Encoder::new(
        choice,
        EncoderSettings {
            width: size.0,
            height: size.1,
            fps,
            bitrate,
            keyframe_interval: fps * KEYFRAME_SECONDS,
        },
    )
}

fn info_of(encoder: &H264Encoder, size: (u32, u32), fps: u32) -> ShareInfo {
    ShareInfo {
        encoder: encoder.name().to_owned(),
        hardware: encoder.is_hardware(),
        width: size.0,
        height: size.1,
        fps,
    }
}

/// The stream's thread: a picture every frame interval, encoded and handed to the output. When
/// the output falls behind, pictures are skipped before encoding.
fn produce<P: Pictures>(
    name: &str,
    open: impl FnOnce() -> anyhow::Result<P>,
    settings: ShareSettings,
    mut output: impl FrameOutput,
    shared: &Shared,
    started: std::sync::mpsc::Sender<anyhow::Result<ShareInfo>>,
) {
    let fps = settings.fps;
    let setup = || -> anyhow::Result<(P, H264Encoder)> {
        let source = open()?;
        let encoder = open_encoder(settings.encoder, source.size(), fps, settings.bitrate)?;
        Ok((source, encoder))
    };
    let (mut source, mut encoder) = match setup() {
        Ok(pair) => pair,
        Err(error) => {
            log::warn!("{name} setup: {error:#}");
            let _ = started.send(Err(error));
            return;
        }
    };
    let size = source.size();
    let info = info_of(&encoder, size, fps);
    if let Ok(mut slot) = shared.info.lock() {
        *slot = Some(info.clone());
    }
    let _ = started.send(Ok(info));

    let fail = |error: anyhow::Error| {
        log::warn!("{name}: {error:#}");
        if let Ok(mut slot) = shared.error.lock() {
            *slot = Some(Said::of(&error));
        }
    };
    // Capture times are measured from here on both clocks, read together.
    let begin = Instant::now();
    let begin_wa = whatsapp_rust::time::Instant::now();
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut next = begin;
    let mut bitrate = settings.bitrate;
    while !shared.stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > interval * 4 {
            // Far behind (the computer was busy): start counting again instead of bursting.
            next = now;
        }
        next += interval;
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }

        let wanted = shared.bitrate.load(Ordering::Relaxed);
        if wanted != bitrate {
            if !encoder.set_bitrate(wanted) {
                // This encoder only takes a bitrate when it opens: open it again.
                match open_encoder(settings.encoder, size, fps, wanted) {
                    Ok(fresh) => {
                        encoder = fresh;
                        shared.keyframe.store(true, Ordering::Relaxed);
                    }
                    Err(error) => return fail(error.context("new bitrate")),
                }
            }
            bitrate = wanted;
        }

        if !output.ready() {
            continue;
        }
        let picture = match source.picture() {
            Ok(picture) => picture,
            Err(error) => return fail(error),
        };
        let force = shared.keyframe.swap(false, Ordering::Relaxed);
        let elapsed = begin.elapsed();
        let units = match encoder.encode(picture, force, (elapsed.as_nanos() / 100) as i64) {
            Ok(units) => units,
            Err(error) if encoder.is_hardware() => {
                // A driver can fail mid-stream (a reset, a game taking the encoder): software
                // carries on, from a keyframe.
                log::warn!(
                    "{name}: {} failed ({error:#}); switching to software",
                    encoder.name()
                );
                match open_encoder(EncoderChoice::Software, size, fps, bitrate) {
                    Ok(fresh) => {
                        encoder = fresh;
                        if let Ok(mut slot) = shared.info.lock() {
                            *slot = Some(info_of(&encoder, size, fps));
                        }
                        shared.keyframe.store(true, Ordering::Relaxed);
                        continue;
                    }
                    Err(error) => return fail(error),
                }
            }
            Err(error) => return fail(error),
        };
        for unit in units {
            let since = Duration::from_nanos(unit.time.max(0) as u64 * 100);
            let frame = EncodedFrame {
                data: unit.data,
                keyframe: unit.keyframe,
                timestamp: rtp_timestamp(begin + since),
                captured_at: begin_wa + since,
            };
            match output.deliver(frame) {
                Delivery::Sent => {}
                Delivery::Dropped => shared.keyframe.store(true, Ordering::Relaxed),
                Delivery::Closed => return,
            }
        }
    }
}
