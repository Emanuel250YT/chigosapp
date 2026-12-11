//! The video ports of a whatsapp-rust call: a screen share or a camera as the `VideoSource`, and a
//! `VideoSink` that decodes every peer's stream and keeps its latest picture for the UI.
//!
//! Wiring, for the call code:
//! - `CallHandle::start_video(source, sink)` / `accept_video(token, source, sink)`.
//! - `CallEvent::VideoKeyframeNeeded` → `ShareControl::request_keyframe()`.
//! - The sink's `on_keyframe_needed` → `CallHandle::request_peer_keyframe(urgency)`.
//! - The sink's `on_frame` → `egui::Context::request_repaint()`; the UI reads `PeerFrames`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use whatsapp_rust::Jid;
use whatsapp_rust::voip::{KeyframeUrgency, TimedVideoFrame, VideoFrame, VideoSink, VideoSource};

use crate::video::camera::{Camera, Preview};
use crate::video::capture::Monitor;
use crate::video::clock::VIDEO_CLOCK_RATE;
use crate::video::decoder::H264Decoder;
use crate::video::share::{
    Delivery, EncodedFrame, FrameOutput, ShareControl, ShareInfo, ShareSettings, VideoStream,
};

/// Access units waiting for the call's drive loop: a few frames, so a late one is skipped at the
/// source instead of queued.
const SOURCE_QUEUE: usize = 4;
/// Peer access units waiting for the decoder: whatsapp-rust drops what does not fit (and the
/// decoder then asks for a keyframe), so a few seconds' worth.
const SINK_QUEUE: usize = 64;
/// A peer whose video stopped this long ago gives its decoder back (its last picture stays).
const IDLE_DECODER: Duration = Duration::from_secs(10);

/// Feeds a stream's access units into the call's capture-timestamped input.
struct TimedOutput(async_channel::Sender<TimedVideoFrame>);

impl FrameOutput for TimedOutput {
    fn ready(&self) -> bool {
        !self.0.is_full()
    }

    fn deliver(&mut self, frame: EncodedFrame) -> Delivery {
        let timed = TimedVideoFrame::builder()
            .data(frame.data)
            .timestamp(frame.timestamp)
            .captured_at(frame.captured_at)
            .build();
        match self.0.try_send(timed) {
            Ok(()) => Delivery::Sent,
            Err(async_channel::TrySendError::Full(_)) => Delivery::Dropped,
            Err(async_channel::TrySendError::Closed(_)) => Delivery::Closed,
        }
    }
}

/// Our picture for a call: a screen share or a camera, as the call's video source. It runs while
/// whatsapp-rust holds the source: replacing or detaching it (or ending the call) stops it, and a
/// camera is released then.
pub struct StreamSource {
    stream: VideoStream,
    frames: async_channel::Receiver<TimedVideoFrame>,
    /// The untimed path is never used (the timed one is), but the trait wants a channel.
    untimed: async_channel::Receiver<Vec<u8>>,
    /// A camera's own picture, for the self-preview.
    preview: Option<PeerFrames>,
}

impl StreamSource {
    /// Starts sharing `monitor`. Blocks while the capture and encoder open (a fraction of a
    /// second): call it off the UI thread.
    pub fn screen(monitor: &Monitor, settings: ShareSettings) -> anyhow::Result<Self> {
        let (tx, frames) = async_channel::bounded(SOURCE_QUEUE);
        let stream = VideoStream::screen(monitor, settings, TimedOutput(tx))?;
        Ok(Self::from_stream(stream, frames, None))
    }

    /// Starts the camera (`device` indexes [`camera::cameras`](crate::video::camera::cameras),
    /// `None` takes the first). Its picture also goes to [`preview`](Self::preview), and
    /// `on_preview` runs when a new one is there. Blocks while the camera starts (up to a few
    /// seconds): call it off the UI thread.
    pub fn camera(
        device: Option<usize>,
        settings: ShareSettings,
        on_preview: impl Fn() + Send + 'static,
    ) -> anyhow::Result<Self> {
        let settings = settings.clamped();
        let max = (settings.max_width, settings.max_height);
        let preview = PeerFrames::default();
        let feed = Preview {
            frames: preview.clone(),
            on_frame: Box::new(on_preview),
        };
        let (tx, frames) = async_channel::bounded(SOURCE_QUEUE);
        let stream = VideoStream::start_with(
            "camera",
            move || Camera::open(device, max, Some(feed)),
            settings,
            TimedOutput(tx),
        )?;
        Ok(Self::from_stream(stream, frames, Some(preview)))
    }

    fn from_stream(
        stream: VideoStream,
        frames: async_channel::Receiver<TimedVideoFrame>,
        preview: Option<PeerFrames>,
    ) -> Self {
        let (_, untimed) = async_channel::bounded(1);
        Self {
            stream,
            frames,
            untimed,
            preview,
        }
    }

    /// Keyframe requests, bitrate and status, usable after the source is handed to the call.
    pub fn control(&self) -> ShareControl {
        self.stream.control()
    }

    pub fn info(&self) -> &ShareInfo {
        self.stream.info()
    }

    /// The camera's newest picture (under `None`), for the self-preview; `None` for a screen.
    pub fn preview(&self) -> Option<PeerFrames> {
        self.preview.clone()
    }
}

impl VideoSource for StreamSource {
    fn frames(&self) -> async_channel::Receiver<Vec<u8>> {
        self.untimed.clone()
    }

    fn timed_frames(&self) -> Option<async_channel::Receiver<TimedVideoFrame>> {
        Some(self.frames.clone())
    }

    fn rtp_timestamp_stride(&self) -> u32 {
        VIDEO_CLOCK_RATE / self.stream.info().fps.max(1)
    }
}

/// Which peer a picture is from: the sending device in a group call, `None` in a 1:1 call.
pub type PeerKey = Option<Jid>;

/// A peer's latest picture: tightly packed RGBA, ready to upload as a texture.
#[derive(Debug)]
pub struct PeerFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Quarter turns (0..=3) the peer reported for this picture; the UI rotates it to show it
    /// upright.
    pub orientation: u8,
    /// Grows with every picture published for any peer: compare to skip re-uploading.
    pub serial: u64,
}

/// The latest picture of each peer, shared between the decoder thread and the UI.
#[derive(Clone, Default)]
pub struct PeerFrames {
    frames: Arc<Mutex<HashMap<PeerKey, Arc<PeerFrame>>>>,
    serial: Arc<AtomicU64>,
}

impl PeerFrames {
    pub fn latest(&self, peer: &PeerKey) -> Option<Arc<PeerFrame>> {
        self.frames.lock().ok()?.get(peer).cloned()
    }

    /// Every peer's latest picture.
    pub fn all(&self) -> Vec<(PeerKey, Arc<PeerFrame>)> {
        self.frames
            .lock()
            .map(|frames| {
                frames
                    .iter()
                    .map(|(peer, frame)| (peer.clone(), frame.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The serial of the newest picture of any peer (0 before the first).
    pub fn serial(&self) -> u64 {
        self.serial.load(Ordering::Relaxed)
    }

    /// Forgets a peer's picture (their video went off, or they left).
    pub fn remove(&self, peer: &PeerKey) {
        if let Ok(mut frames) = self.frames.lock() {
            frames.remove(peer);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut frames) = self.frames.lock() {
            frames.clear();
        }
    }

    /// Makes `rgba` (tightly packed, `width` x `height`) the newest picture of `peer`.
    pub fn publish(&self, peer: PeerKey, width: u32, height: u32, rgba: Vec<u8>, orientation: u8) {
        let serial = self.serial.fetch_add(1, Ordering::Relaxed) + 1;
        let frame = Arc::new(PeerFrame {
            width,
            height,
            rgba,
            orientation,
            serial,
        });
        if let Ok(mut frames) = self.frames.lock() {
            frames.insert(peer, frame);
        }
    }
}

/// A call's video sink: decodes every peer's access units on its own thread and publishes their
/// latest pictures in [`PeerFrames`]. The thread ends when whatsapp-rust lets go of the sink.
pub struct CallVideoSink {
    tx: async_channel::Sender<VideoFrame>,
    frames: PeerFrames,
}

type KeyframeHook = Box<dyn Fn(KeyframeUrgency) + Send>;
type FrameHook = Box<dyn Fn() + Send>;

impl CallVideoSink {
    /// `on_keyframe_needed` runs whenever a peer's decoder lost or discarded an access unit and
    /// waits for an IDR (pass it to `CallHandle::request_peer_keyframe`; the engine throttles).
    /// `on_frame` runs after new pictures were published (request a repaint there).
    pub fn new(
        on_keyframe_needed: impl Fn(KeyframeUrgency) + Send + 'static,
        on_frame: impl Fn() + Send + 'static,
    ) -> anyhow::Result<Self> {
        let (tx, rx) = async_channel::bounded(SINK_QUEUE);
        let frames = PeerFrames::default();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        {
            let frames = frames.clone();
            let hooks: (KeyframeHook, FrameHook) =
                (Box::new(on_keyframe_needed), Box::new(on_frame));
            std::thread::Builder::new()
                .name("call-video-decode".into())
                .spawn(move || {
                    // Media Foundation and COM start on this thread, not the caller's.
                    match crate::video::mf::start() {
                        Ok(_) => {
                            let _ = ready_tx.send(Ok(()));
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error));
                            return;
                        }
                    }
                    decode_loop(rx, frames, hooks);
                })
                .context("video decoder thread")?;
        }
        ready_rx
            .recv()
            .context("the video decoder thread ended while starting")??;
        Ok(Self { tx, frames })
    }

    /// The pictures, for the UI (cheap to clone; keep it after handing the sink to the call).
    pub fn frames(&self) -> PeerFrames {
        self.frames.clone()
    }
}

impl VideoSink for CallVideoSink {
    fn playout(&self) -> async_channel::Sender<VideoFrame> {
        self.tx.clone()
    }
}

/// One peer's decoder.
struct Peer {
    decoder: H264Decoder,
    orientation: u8,
    seen: Instant,
}

fn decode_loop(
    rx: async_channel::Receiver<VideoFrame>,
    frames: PeerFrames,
    (on_keyframe_needed, on_frame): (KeyframeHook, FrameHook),
) {
    let mut peers: HashMap<PeerKey, Peer> = HashMap::new();
    let mut broken = false;
    while let Ok(first) = rx.recv_blocking() {
        // Decode the whole backlog, but convert only each peer's newest picture.
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }
        let mut updated: Vec<PeerKey> = Vec::new();
        for frame in batch {
            let key: PeerKey = frame.device.clone().or_else(|| frame.sender.clone());
            if !peers.contains_key(&key) {
                match H264Decoder::new() {
                    Ok(decoder) => {
                        let peer = Peer {
                            decoder,
                            orientation: 0,
                            seen: Instant::now(),
                        };
                        peers.insert(key.clone(), peer);
                    }
                    Err(error) => {
                        if !std::mem::replace(&mut broken, true) {
                            log::warn!("call video: no decoder: {error:#}");
                        }
                        continue;
                    }
                }
            }
            let Some(peer) = peers.get_mut(&key) else {
                continue;
            };
            peer.seen = Instant::now();
            let was_waiting = peer.decoder.needs_keyframe();
            if peer.decoder.push(&frame.data) {
                peer.orientation = frame.orientation;
                if !updated.contains(&key) {
                    updated.push(key.clone());
                }
            }
            if peer.decoder.needs_keyframe() {
                // A fresh loss skips the engine's request throttle; waiting on only re-asks.
                on_keyframe_needed(if was_waiting {
                    KeyframeUrgency::Coalesced
                } else {
                    KeyframeUrgency::Immediate
                });
            }
        }
        let mut published = false;
        for key in updated {
            let Some(peer) = peers.get_mut(&key) else {
                continue;
            };
            if let Some(picture) = peer.decoder.take_rgba() {
                frames.publish(
                    key,
                    picture.width,
                    picture.height,
                    picture.rgba,
                    peer.orientation,
                );
                published = true;
            }
        }
        if published {
            on_frame();
        }
        peers.retain(|_, peer| peer.seen.elapsed() < IDLE_DECODER);
    }
}
