//! Calls, direct and group: ringing, answering, the microphone and speakers, a volume per
//! person, the camera and screen sharing. Runs inside the session, next to the protocol client.

pub mod codec;
pub mod devices;
pub mod mixer;

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use tokio::sync::Mutex;
use whatsapp_rust::voip::{AudioFormat, CallEvent, CallEvents, CallHandle};
use whatsapp_rust::wacore::types::call::{CallAction, IncomingCall};
use whatsapp_rust::{CallError, Client, Jid};

use crate::call::devices::Devices;
use crate::call::mixer::Mixer;
#[cfg(windows)]
use crate::i18n::on_screen;
use crate::model::{ChatId, bare_jid};
use crate::paths;

/// An unanswered call gives up after this long, like WhatsApp's own.
const RING_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum CallCommand {
    /// Ring this chat: the person, or everyone in the group; a video call with our camera on
    /// when `video`.
    Start {
        chat: ChatId,
        group: bool,
        video: bool,
    },
    /// Ring several people at once in one call (two or more, not bound to a group); a video
    /// call with our camera on when `video`. Shown as a group call on `people[0]`'s chat.
    StartWith {
        people: Vec<ChatId>,
        video: bool,
    },
    /// Answer the ringing call; with our camera on when `video` (a video call only).
    Accept {
        video: bool,
    },
    Decline,
    Hangup,
    Mute(bool),
    /// One voice's volume, 0 to [`mixer::MAX_VOLUME`].
    Volume {
        voice: String,
        volume: f32,
    },
    /// Share this screen (an index into `video::capture::monitors()`), or stop with `None`.
    /// Turns the camera off: one picture goes out at a time.
    // Screen sharing and the camera need Windows; elsewhere nothing sends these.
    #[cfg_attr(not(windows), allow(dead_code))]
    Share(Option<usize>),
    /// Turn our camera on or off. Turning it on stops a screen share.
    #[cfg_attr(not(windows), allow(dead_code))]
    Camera(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Participant {
    /// The key of their voice in the mixer.
    pub jid: String,
    /// Their phone number's JID when the roster named them by LID.
    pub pn: Option<String>,
    /// The roster's word for where they are ("connected", "ringing", ...).
    pub state: String,
}

pub enum CallUpdate {
    /// Someone is calling.
    Ringing {
        id: String,
        chat: ChatId,
        caller: String,
        group: bool,
        video: bool,
    },
    /// A call is set up (placed or answered); its voices are in `mixer`, keyed by JID.
    Started {
        id: String,
        chat: ChatId,
        group: bool,
        outgoing: bool,
        mixer: Arc<Mixer>,
    },
    /// Audio flows.
    Connected,
    Participants(Vec<Participant>),
    PeerMuted {
        jid: String,
        muted: bool,
    },
    /// Pictures from the other side (their camera or screen).
    #[cfg(windows)]
    Video(crate::video::call::PeerFrames),
    // Screen sharing needs Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    Sharing(bool),
    /// Our camera went on (with its pictures, for the self-preview) or off.
    #[cfg(windows)]
    Camera(Option<crate::video::call::PeerFrames>),
    /// Something the person should know, shown as a notice.
    Problem(String),
    Ended {
        id: String,
        reason: String,
    },
}

impl fmt::Debug for CallUpdate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            CallUpdate::Ringing { .. } => "Ringing",
            CallUpdate::Started { .. } => "Started",
            CallUpdate::Connected => "Connected",
            CallUpdate::Participants(_) => "Participants",
            CallUpdate::PeerMuted { .. } => "PeerMuted",
            #[cfg(windows)]
            CallUpdate::Video(_) => "Video",
            CallUpdate::Sharing(_) => "Sharing",
            #[cfg(windows)]
            CallUpdate::Camera(_) => "Camera",
            CallUpdate::Problem(_) => "Problem",
            CallUpdate::Ended { .. } => "Ended",
        };
        f.write_str(name)
    }
}

pub type Notify = Arc<dyn Fn(CallUpdate) + Send + Sync>;
pub type Repaint = Arc<dyn Fn() + Send + Sync>;

pub struct Calls {
    notify: Notify,
    // Wakes the window for video pictures, which need Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    repaint: Repaint,
    state: Mutex<State>,
    /// Volumes people were given, kept for their next call while the app runs.
    volumes: std::sync::Mutex<HashMap<String, f32>>,
}

#[derive(Default)]
struct State {
    ringing: Option<Ringing>,
    active: Option<Active>,
}

struct Ringing {
    call: Box<IncomingCall>,
    chat: ChatId,
    group: bool,
}

struct Active {
    id: String,
    group: bool,
    handle: Arc<CallHandle>,
    mixer: Arc<Mixer>,
    muted: Arc<AtomicBool>,
    _devices: Devices,
    /// Our video is attached to the call (to watch the other side's, or to send ours).
    // Video in calls needs Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    video_on: bool,
    /// Keeps an idle picture source open while we only watch.
    _idle_video: Option<async_channel::Sender<Vec<u8>>>,
    /// The picture we send: our screen or our camera.
    #[cfg(windows)]
    sending: Option<Sending>,
}

/// What we send as our picture: one at a time.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outgoing {
    Screen,
    Camera,
}

#[cfg(windows)]
struct Sending {
    what: Outgoing,
    control: crate::video::share::ShareControl,
}

/// The video a call starts with: the other side's pictures, the idle source that keeps our
/// direction open while we only watch, or our camera.
#[cfg(windows)]
struct StartVideo {
    frames: crate::video::call::PeerFrames,
    idle: Option<async_channel::Sender<Vec<u8>>>,
    camera: Option<(
        crate::video::share::ShareControl,
        Option<crate::video::call::PeerFrames>,
    )>,
}

#[cfg(not(windows))]
type StartVideo = ();

/// What a call needs before it is placed or answered.
struct Media {
    mixer: Arc<Mixer>,
    muted: Arc<AtomicBool>,
    devices: Devices,
    mic: async_channel::Receiver<Vec<i16>>,
}

/// Why a call that was set up ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    /// Hung up (by either side), or nothing more specific was said.
    Ended,
    /// It never connected and nothing more specific was said.
    NoAnswer,
    NotConnected,
    ConnectionLost,
}

impl Ending {
    /// In English, for the log.
    fn logged(self) -> &'static str {
        match self {
            Ending::Ended => "Call ended",
            Ending::NoAnswer => "No answer",
            Ending::NotConnected => "Could not connect the call",
            Ending::ConnectionLost => "Connection lost",
        }
    }

    /// As the window says it.
    fn shown(self) -> &'static str {
        match self {
            Ending::Ended => t!("Call ended"),
            Ending::NoAnswer => t!("No answer"),
            Ending::NotConnected => t!("Could not connect the call"),
            Ending::ConnectionLost => t!("Connection lost"),
        }
    }
}

impl Calls {
    pub fn new(notify: Notify, repaint: Repaint) -> Arc<Self> {
        Arc::new(Self {
            notify,
            repaint,
            state: Mutex::new(State::default()),
            volumes: std::sync::Mutex::new(HashMap::new()),
        })
    }

    /// A call stanza from the server. `chat` is the caller's chat (their number, not a LID).
    pub async fn incoming(
        self: &Arc<Self>,
        client: &Arc<Client>,
        call: &IncomingCall,
        chat: ChatId,
    ) {
        let id = call.action.call_id().to_owned();
        match &call.action {
            CallAction::Offer {
                is_video,
                group_jid,
                call_creator,
                ..
            } => {
                let mut state = self.state.lock().await;
                if state.active.is_some() || state.ringing.is_some() {
                    drop(state);
                    // Busy on another call: the caller sees it declined.
                    if let Err(error) = client.voip().reject(call).await {
                        paths::debug_log(&format!("call: busy reject failed: {error}"));
                    }
                    return;
                }
                let group = group_jid.is_some();
                let chat = group_jid
                    .as_ref()
                    .map(|jid| jid.to_string())
                    .unwrap_or(chat);
                state.ringing = Some(Ringing {
                    call: Box::new(call.clone()),
                    chat: chat.clone(),
                    group,
                });
                drop(state);
                paths::debug_log(&format!(
                    "call: ringing ({}, {})",
                    if group { "group" } else { "direct" },
                    if *is_video { "video" } else { "voice" }
                ));
                (self.notify)(CallUpdate::Ringing {
                    id: id.clone(),
                    chat,
                    caller: bare_jid(&call_creator.to_string()),
                    group,
                    video: *is_video,
                });
                // Nobody answered and no cancel came: stop ringing.
                let calls = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(RING_TIMEOUT).await;
                    calls.stop_ringing(&id, t!("Missed call")).await;
                });
            }
            CallAction::Terminate { .. } | CallAction::Reject { .. } => {
                if self.stop_ringing(&id, t!("Missed call")).await {
                    return;
                }
                let state = self.state.lock().await;
                // The library ends the call on its own too; this also closes one answered while
                // the hang-up was on its way. Not for groups: there it can be one person leaving.
                if let Some(active) = state.active.as_ref().filter(|a| a.id == id && !a.group) {
                    let handle = active.handle.clone();
                    drop(state);
                    handle.hangup_local().await;
                }
            }
            CallAction::Accept { .. } => {
                // Answered on the phone or another linked device.
                self.stop_ringing(&id, t!("Answered on another device"))
                    .await;
            }
            _ => {}
        }
    }

    /// Stops the ringing call `id`, saying `reason` (as the window says it).
    async fn stop_ringing(&self, id: &str, reason: &str) -> bool {
        let mut state = self.state.lock().await;
        if state
            .ringing
            .as_ref()
            .is_some_and(|r| r.call.action.call_id() == id)
        {
            state.ringing = None;
            drop(state);
            (self.notify)(CallUpdate::Ended {
                id: id.to_owned(),
                reason: reason.to_owned(),
            });
            return true;
        }
        false
    }

    pub async fn command(
        self: &Arc<Self>,
        client: &Arc<Client>,
        command: CallCommand,
    ) -> Result<()> {
        match command {
            CallCommand::Start { chat, group, video } => {
                let started = self.start(client, chat, group, video, Vec::new()).await;
                if started.is_err() {
                    // The card shown while placing it has no id yet.
                    (self.notify)(CallUpdate::Ended {
                        id: String::new(),
                        reason: t!("Call failed").to_owned(),
                    });
                }
                started
            }
            CallCommand::StartWith { people, video } => {
                let chat = people.first().cloned().unwrap_or_default();
                let group = people.len() > 1;
                let started = self.start(client, chat, group, video, people).await;
                if started.is_err() {
                    // The card shown while placing it has no id yet.
                    (self.notify)(CallUpdate::Ended {
                        id: String::new(),
                        reason: t!("Call failed").to_owned(),
                    });
                }
                started
            }
            CallCommand::Accept { video } => self.accept(client, video).await,
            CallCommand::Decline => {
                let ringing = self.state.lock().await.ringing.take();
                if let Some(ringing) = ringing {
                    let id = ringing.call.action.call_id().to_owned();
                    (self.notify)(CallUpdate::Ended {
                        id,
                        reason: t!("Declined").to_owned(),
                    });
                    client.voip().reject(&ringing.call).await.map_err(|e| {
                        anyhow!(said!("Could not decline the call: {error}", error = e))
                    })?;
                }
                Ok(())
            }
            CallCommand::Hangup => {
                let handle = self.handle().await;
                if let Some(handle) = handle {
                    let outcome = handle.terminate().await;
                    paths::debug_log(&format!("call: hung up: {outcome:?}"));
                }
                Ok(())
            }
            CallCommand::Mute(muted) => {
                let state = self.state.lock().await;
                let Some(active) = state.active.as_ref() else {
                    return Ok(());
                };
                active.muted.store(muted, Ordering::Relaxed);
                let handle = active.handle.clone();
                drop(state);
                handle.set_muted(muted).await.map_err(|e| {
                    anyhow!(said!("Could not change the microphone: {error}", error = e))
                })
            }
            CallCommand::Volume { voice, volume } => {
                self.volumes
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(voice.clone(), volume);
                if let Some(active) = self.state.lock().await.active.as_ref() {
                    active.mixer.set_volume(&voice, volume);
                }
                Ok(())
            }
            #[cfg(windows)]
            CallCommand::Share(Some(monitor)) => self.share(monitor).await,
            #[cfg(windows)]
            CallCommand::Share(None) => self.stop_sending(Outgoing::Screen).await,
            #[cfg(not(windows))]
            CallCommand::Share(_) => Err(anyhow!(said!("Screen sharing needs Windows."))),
            #[cfg(windows)]
            CallCommand::Camera(true) => self.camera_on().await,
            #[cfg(windows)]
            CallCommand::Camera(false) => self.stop_sending(Outgoing::Camera).await,
            #[cfg(not(windows))]
            CallCommand::Camera(_) => Err(anyhow!(said!("The camera needs Windows."))),
        }
    }

    async fn handle(&self) -> Option<Arc<CallHandle>> {
        self.state
            .lock()
            .await
            .active
            .as_ref()
            .map(|a| a.handle.clone())
    }

    /// Opens the microphone and speakers and a mixer seeded with the volumes people were given.
    fn media(&self) -> Result<Media> {
        let mixer = Arc::new(Mixer::default());
        for (voice, volume) in self
            .volumes
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
        {
            mixer.set_volume(voice, *volume);
        }
        let muted = Arc::new(AtomicBool::new(false));
        let (mic_tx, mic) = async_channel::bounded(3);
        let devices = Devices::open(mic_tx, mixer.clone(), muted.clone())
            .context(said!("Could not open the speakers"))?;
        if let Some(problem) = &devices.mic_problem {
            (self.notify)(CallUpdate::Problem(t!(
                "{problem} The others will not hear you.",
                problem = problem
            )));
        }
        Ok(Media {
            mixer,
            muted,
            devices,
            mic,
        })
    }

    /// Places a call to `chat` (a person or a group), or with `people` one call ringing them
    /// all (`chat` is then the first of them, where the card shows the call).
    async fn start(
        self: &Arc<Self>,
        client: &Arc<Client>,
        chat: ChatId,
        group: bool,
        video: bool,
        people: Vec<ChatId>,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.active.is_some() || state.ringing.is_some() {
            return Err(anyhow!(said!("You are already on a call.")));
        }
        let jid: Jid = chat.parse().context("chat id")?;
        let people: Vec<Jid> = people
            .iter()
            .map(|person| person.parse().context("chat id"))
            .collect::<Result<_>>()?;
        let media = self.media()?;
        let voip = client.voip();
        // A video call starts with our camera; without one it is a voice call.
        let slot: Arc<OnceLock<Weak<CallHandle>>> = Arc::default();
        #[cfg(windows)]
        let camera = if video {
            self.open_camera_or_say_why().await
        } else {
            None
        };
        #[cfg(windows)]
        let (endpoints, start_video) = match camera {
            Some(camera) => {
                let (_, sink, frames, _) = self.video_endpoints(slot.clone())?;
                let start_video = StartVideo {
                    frames,
                    idle: None,
                    camera: Some((camera.control(), camera.preview())),
                };
                (Some((camera, sink)), Some(start_video))
            }
            None => (None, None),
        };
        #[cfg(not(windows))]
        let start_video: Option<StartVideo> = {
            let _ = video;
            None
        };
        let started = if people.len() > 1 {
            let (source, sink) = codec::group_bridge(media.mic.clone(), media.mixer.clone())?;
            let builder =
                voip.group_call(&people)
                    .encoded_audio(AudioFormat::MLOW_16KHZ_60MS, source, sink);
            #[cfg(windows)]
            let builder = match endpoints {
                Some((camera, sink)) => builder.video(camera, sink),
                None => builder,
            };
            builder.start().await
        } else if group {
            let (source, sink) = codec::group_bridge(media.mic.clone(), media.mixer.clone())?;
            let builder = voip.group_call_by_id(&jid).encoded_audio(
                AudioFormat::MLOW_16KHZ_60MS,
                source,
                sink,
            );
            #[cfg(windows)]
            let builder = match endpoints {
                Some((camera, sink)) => builder.video(camera, sink),
                None => builder,
            };
            builder.start().await
        } else {
            let speaker = speaker(media.mixer.clone(), chat.clone())?;
            let builder = voip.call(&jid).audio(media.mic.clone(), speaker);
            #[cfg(windows)]
            let builder = match endpoints {
                Some((camera, sink)) => builder.video(camera, sink),
                None => builder,
            };
            builder.start().await
        };
        let handle =
            started.map_err(|e| anyhow!(said!("Could not start the call: {error}", error = e)))?;
        paths::debug_log(&format!(
            "call: placed ({}, {})",
            if group { "group" } else { "direct" },
            if start_video.is_some() {
                "video"
            } else {
                "voice"
            }
        ));
        let handle = self.begin(&mut state, handle, chat, group, true, media, start_video);
        let _ = slot.set(Arc::downgrade(&handle));
        Ok(())
    }

    async fn accept(self: &Arc<Self>, client: &Arc<Client>, video: bool) -> Result<()> {
        let mut state = self.state.lock().await;
        let Some(ringing) = state.ringing.take() else {
            return Ok(());
        };
        let call = &ringing.call;
        let video_offer = matches!(call.action, CallAction::Offer { is_video: true, .. });
        let media = match self.media() {
            Ok(media) => media,
            Err(error) => {
                let _ = client.voip().reject(call).await;
                (self.notify)(CallUpdate::Ended {
                    id: call.action.call_id().to_owned(),
                    reason: t!("Could not answer").to_owned(),
                });
                return Err(error);
            }
        };
        let voip = client.voip();
        // A video call shows the other side's camera; we send our camera when answering with
        // video, else no picture until we turn it on or share.
        let slot: Arc<OnceLock<Weak<CallHandle>>> = Arc::default();
        // A group call gets our camera once it is up (see below).
        #[cfg(windows)]
        let camera = if video_offer && video && !ringing.group {
            self.open_camera_or_say_why().await
        } else {
            None
        };
        // The endpoints go into the call; the pictures and the idle source stay with us.
        #[cfg(windows)]
        let (mut endpoints, start_video) = if video_offer {
            let (idle, sink, frames, idle_tx) = self.video_endpoints(slot.clone())?;
            match camera {
                Some(camera) => {
                    let start_video = StartVideo {
                        frames,
                        idle: None,
                        camera: Some((camera.control(), camera.preview())),
                    };
                    (Some(AnswerVideo::Camera(camera, sink)), Some(start_video))
                }
                None => {
                    let start_video = StartVideo {
                        frames,
                        idle: Some(idle_tx),
                        camera: None,
                    };
                    (Some(AnswerVideo::Idle(idle, sink)), Some(start_video))
                }
            }
        } else {
            (None, None)
        };
        #[cfg(not(windows))]
        let start_video: Option<StartVideo> = None;
        let started = if ringing.group {
            let (source, sink) = codec::group_bridge(media.mic.clone(), media.mixer.clone())?;
            match voip
                .accept(call)
                .encoded_audio(AudioFormat::MLOW_16KHZ_60MS, source, sink)
                .start()
                .await
            {
                // The others chose Opus: take the library's mix instead (no volume per person).
                Err(CallError::EncodedAudioCodecNotNegotiated { .. }) => {
                    paths::debug_log("call: group audio is not MLOW, using the mixed path");
                    let speaker = speaker(media.mixer.clone(), ringing.chat.clone())?;
                    voip.accept(call)
                        .audio(media.mic.clone(), speaker)
                        .start()
                        .await
                }
                other => other,
            }
        } else {
            let speaker = speaker(media.mixer.clone(), ringing.chat.clone())?;
            let builder = voip.accept(call).audio(media.mic.clone(), speaker);
            #[cfg(windows)]
            let builder = match endpoints.take() {
                Some(AnswerVideo::Idle(idle, sink)) => builder.video(idle, sink),
                Some(AnswerVideo::Camera(camera, sink)) => builder.video(camera, sink),
                None => builder,
            };
            builder.start().await
        };
        let handle = match started {
            Ok(handle) => handle,
            Err(error) => {
                (self.notify)(CallUpdate::Ended {
                    id: call.action.call_id().to_owned(),
                    reason: t!("Could not answer").to_owned(),
                });
                return Err(anyhow!(said!(
                    "Could not answer the call: {error}",
                    error = error
                )));
            }
        };
        paths::debug_log(&format!(
            "call: answered ({})",
            if video_offer && video {
                "with video"
            } else {
                "voice"
            }
        ));
        let chat = ringing.chat.clone();
        let group = ringing.group;
        // A group call's camera has no endpoints to ride in the answer: it is added once the
        // call is up, which a group allows without asking.
        let camera_later = video_offer && video && group;
        #[cfg(not(windows))]
        let _ = camera_later;
        let handle = self.begin(&mut state, handle, chat, group, false, media, start_video);
        let _ = slot.set(Arc::downgrade(&handle));
        drop(state);
        #[cfg(windows)]
        if camera_later && let Err(error) = self.camera_on().await {
            (self.notify)(CallUpdate::Problem(on_screen(&error)));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn begin(
        self: &Arc<Self>,
        state: &mut State,
        handle: CallHandle,
        chat: ChatId,
        group: bool,
        outgoing: bool,
        media: Media,
        video: Option<StartVideo>,
    ) -> Arc<CallHandle> {
        let handle = Arc::new(handle);
        let id = handle.call_id().to_owned();
        let events = handle.take_events();
        let connected = Arc::new(AtomicBool::new(false));
        let video_on = video.is_some();
        #[cfg(windows)]
        let (frames, idle, camera) = match video {
            Some(video) => (Some(video.frames), video.idle, video.camera),
            None => (None, None, None),
        };
        #[cfg(not(windows))]
        let idle = {
            let _ = video;
            None
        };
        state.active = Some(Active {
            id: id.clone(),
            group,
            handle: handle.clone(),
            mixer: media.mixer.clone(),
            muted: media.muted,
            _devices: media.devices,
            video_on,
            _idle_video: idle,
            #[cfg(windows)]
            sending: camera.as_ref().map(|(control, _)| Sending {
                what: Outgoing::Camera,
                control: control.clone(),
            }),
        });
        (self.notify)(CallUpdate::Started {
            id: id.clone(),
            chat,
            group,
            outgoing,
            mixer: media.mixer,
        });
        #[cfg(windows)]
        if let Some(frames) = frames {
            (self.notify)(CallUpdate::Video(frames));
        }
        #[cfg(windows)]
        if let Some((control, preview)) = camera {
            (self.notify)(CallUpdate::Camera(preview));
            self.follow(control, Outgoing::Camera);
        }
        let calls = self.clone();
        let watched = handle.clone();
        tokio::spawn(async move { calls.watch(watched, events, id, connected).await });
        handle
    }

    /// Follows one call until it ends, then closes the devices and says so.
    async fn watch(
        self: Arc<Self>,
        handle: Arc<CallHandle>,
        events: Option<CallEvents>,
        id: String,
        connected: Arc<AtomicBool>,
    ) {
        let mut ending = None;
        let pump = async {
            let Some(mut events) = events else {
                return;
            };
            while let Ok(event) = events.recv().await {
                if let Some(why) = self.on_event(&handle, event, &connected).await {
                    ending = Some(why);
                }
            }
        };
        let unanswered = async {
            tokio::time::sleep(RING_TIMEOUT).await;
            if !connected.load(Ordering::Relaxed) {
                paths::debug_log("call: nobody answered");
                handle.terminate().await;
            }
            std::future::pending::<()>().await
        };
        tokio::select! {
            _ = handle.wait_ended() => {}
            _ = pump => handle.wait_ended().await,
            _ = unanswered => {}
        }
        let ending = ending.unwrap_or(if connected.load(Ordering::Relaxed) {
            Ending::Ended
        } else {
            Ending::NoAnswer
        });
        let ended = {
            let mut state = self.state.lock().await;
            if state.active.as_ref().is_some_and(|a| a.id == id) {
                state.active.take()
            } else {
                None
            }
        };
        if let Some(active) = ended {
            #[cfg(windows)]
            if let Some(sending) = &active.sending {
                // The screen capture or the camera stops now (the camera's light goes off).
                sending.control.stop();
            }
            // Closing the devices joins their thread: off the async workers.
            let _ = tokio::task::spawn_blocking(move || drop(active)).await;
        }
        paths::debug_log(&format!("call: ended ({})", ending.logged()));
        (self.notify)(CallUpdate::Ended {
            id,
            reason: ending.shown().to_owned(),
        });
    }

    /// Reacts to one engine event; returns why the call ended when it says so.
    async fn on_event(
        &self,
        handle: &Arc<CallHandle>,
        event: CallEvent,
        connected: &AtomicBool,
    ) -> Option<Ending> {
        match event {
            CallEvent::MediaConnected => {
                connected.store(true, Ordering::Relaxed);
                paths::debug_log("call: media connected");
                (self.notify)(CallUpdate::Connected);
            }
            CallEvent::GroupUpdated(update) => {
                let joined = update
                    .participants
                    .iter()
                    .filter(|p| p.state.as_deref() == Some("connected"))
                    .count();
                paths::debug_log(&format!(
                    "call: roster {} people, {joined} in the call",
                    update.participants.len()
                ));
                let people = update
                    .participants
                    .iter()
                    .map(|p| Participant {
                        jid: bare_jid(&p.jid.to_string()),
                        pn: p.pn.as_ref().map(|pn| bare_jid(&pn.to_string())),
                        state: p.state.clone().unwrap_or_default(),
                    })
                    .collect();
                // A roster change can mean someone is talking through the group's audio now.
                if !connected.swap(true, Ordering::Relaxed) {
                    (self.notify)(CallUpdate::Connected);
                }
                (self.notify)(CallUpdate::Participants(people));
            }
            CallEvent::PeerMuteChanged { participant, muted } => {
                (self.notify)(CallUpdate::PeerMuted {
                    jid: bare_jid(&participant.to_string()),
                    muted,
                });
            }
            #[cfg(windows)]
            CallEvent::PeerVideoStateChanged {
                upgrade_token: Some(token),
                ..
            } => {
                // They turned on their camera or share their screen: watch it.
                if let Err(error) = self.watch_video(handle, token).await {
                    paths::debug_log(&format!("call: could not show their video: {error:#}"));
                }
            }
            #[cfg(windows)]
            CallEvent::VideoKeyframeNeeded => {
                if let Some(control) = self
                    .state
                    .lock()
                    .await
                    .active
                    .as_ref()
                    .and_then(|a| a.sending.as_ref())
                    .map(|s| s.control.clone())
                {
                    control.request_keyframe();
                }
            }
            CallEvent::RelayAllocateFailed(code) => {
                paths::debug_log(&format!("call: relay refused ({code})"));
                return Some(Ending::NotConnected);
            }
            CallEvent::RelayAllocateTimedOut | CallEvent::RelayReconnectTimedOut => {
                paths::debug_log("call: relay timed out");
                return Some(Ending::ConnectionLost);
            }
            CallEvent::MediaSetupFailed(why) => {
                paths::debug_log(&format!("call: media setup failed: {why}"));
                return Some(Ending::NotConnected);
            }
            CallEvent::Closed(why) => {
                paths::debug_log(&format!("call: closed: {why:?}"));
            }
            _ => {}
        }
        let _ = handle;
        None
    }

    /// Hangs up whatever is going on: the session is ending.
    pub async fn end_all(&self) {
        let (ringing, handle) = {
            let mut state = self.state.lock().await;
            (
                state.ringing.take(),
                state.active.as_ref().map(|a| a.handle.clone()),
            )
        };
        if let Some(ringing) = ringing {
            (self.notify)(CallUpdate::Ended {
                id: ringing.call.action.call_id().to_owned(),
                reason: t!("Disconnected").to_owned(),
            });
        }
        if let Some(handle) = handle {
            handle.terminate().await;
        }
    }
}

/// The speaker end of the library's PCM path: what it plays goes into `mixer` as `voice`.
fn speaker(mixer: Arc<Mixer>, voice: String) -> std::io::Result<async_channel::Sender<Vec<i16>>> {
    let (tx, rx) = async_channel::bounded::<Vec<i16>>(8);
    std::thread::Builder::new()
        .name("call-playout".into())
        .spawn(move || {
            while let Ok(pcm) = rx.recv_blocking() {
                mixer.push(&voice, &pcm);
            }
        })?;
    Ok(tx)
}

#[cfg(windows)]
impl Calls {
    /// A picture sink for the call (asks the other side for a keyframe through `handle` when a
    /// picture is lost) and an idle source, for watching without sending.
    #[allow(clippy::type_complexity)]
    fn video_endpoints(
        &self,
        handle: Arc<OnceLock<Weak<CallHandle>>>,
    ) -> Result<(
        async_channel::Receiver<Vec<u8>>,
        crate::video::call::CallVideoSink,
        crate::video::call::PeerFrames,
        async_channel::Sender<Vec<u8>>,
    )> {
        let repaint = self.repaint.clone();
        let sink = crate::video::call::CallVideoSink::new(
            move |urgency| {
                if let Some(handle) = handle.get().and_then(Weak::upgrade) {
                    handle.request_peer_keyframe(urgency);
                }
            },
            move || repaint(),
        )?;
        let frames = sink.frames();
        let (idle_tx, idle_rx) = async_channel::bounded(1);
        Ok((idle_rx, sink, frames, idle_tx))
    }

    async fn watch_video(
        &self,
        handle: &Arc<CallHandle>,
        token: whatsapp_rust::voip::VideoUpgradeToken,
    ) -> Result<()> {
        if self
            .state
            .lock()
            .await
            .active
            .as_ref()
            .is_some_and(|a| a.video_on)
        {
            return Ok(());
        }
        let slot: Arc<OnceLock<Weak<CallHandle>>> = Arc::default();
        let _ = slot.set(Arc::downgrade(handle));
        let (idle, sink, frames, idle_tx) = self.video_endpoints(slot)?;
        handle
            .accept_video(token, idle, sink)
            .await
            .map_err(|e| anyhow!("accept video: {e}"))?;
        if let Some(active) = self.state.lock().await.active.as_mut() {
            active.video_on = true;
            active._idle_video = Some(idle_tx);
        }
        (self.notify)(CallUpdate::Video(frames));
        Ok(())
    }

    async fn share(self: &Arc<Self>, monitor: usize) -> Result<()> {
        use crate::video::call::StreamSource;
        use crate::video::share::ShareSettings;
        let Some(handle) = self.handle().await else {
            return Ok(());
        };
        let screen = crate::video::capture::monitors()
            .into_iter()
            .nth(monitor)
            .ok_or_else(|| anyhow!(said!("That screen is gone.")))?;
        let source = tokio::task::spawn_blocking(move || {
            StreamSource::screen(&screen, ShareSettings::default())
        })
        .await
        .context("screen capture")?
        .context(said!("Could not share the screen"))?;
        self.send_video(&handle, source, Outgoing::Screen)
            .await
            .context(said!("Could not share the screen"))?;
        paths::debug_log("call: sharing the screen");
        Ok(())
    }

    async fn camera_on(self: &Arc<Self>) -> Result<()> {
        let Some(handle) = self.handle().await else {
            return Ok(());
        };
        let source = self
            .open_camera()
            .await
            .context(said!("Could not turn on the camera"))?;
        self.send_video(&handle, source, Outgoing::Camera)
            .await
            .context(said!("Could not send the camera"))?;
        paths::debug_log("call: camera on");
        Ok(())
    }

    /// Turns the camera on (off the async workers: it takes a moment to start). The caller
    /// says it could not, in its own words.
    async fn open_camera(&self) -> Result<crate::video::call::StreamSource> {
        use crate::video::call::StreamSource;
        use crate::video::share::{MAX_FPS, ShareSettings};
        let repaint = self.repaint.clone();
        let settings = ShareSettings {
            fps: MAX_FPS,
            ..ShareSettings::default()
        };
        tokio::task::spawn_blocking(move || {
            // The camera picked in Settings > Video and voice, else Windows' first.
            StreamSource::camera(crate::settings::camera_index(), settings, move || repaint())
        })
        .await
        .context("camera")?
    }

    /// The camera for a call being placed or answered; when it cannot start, the call goes on
    /// without it and the person is told why.
    async fn open_camera_or_say_why(&self) -> Option<crate::video::call::StreamSource> {
        match self.open_camera().await {
            Ok(camera) => Some(camera),
            Err(error) => {
                paths::debug_log(&format!("call: could not turn on the camera: {error:#}"));
                (self.notify)(CallUpdate::Problem(t!(
                    "Could not turn on the camera: {error}. The call goes on without video.",
                    error = on_screen(&error)
                )));
                None
            }
        }
    }

    /// Sends `source` as our picture instead of whatever went before (one goes out at a time).
    async fn send_video(
        self: &Arc<Self>,
        handle: &Arc<CallHandle>,
        source: crate::video::call::StreamSource,
        what: Outgoing,
    ) -> Result<()> {
        let control = source.control();
        let preview = source.preview();
        let slot: Arc<OnceLock<Weak<CallHandle>>> = Arc::default();
        let _ = slot.set(Arc::downgrade(handle));
        let (_, sink, frames, _) = match self.video_endpoints(slot) {
            Ok(endpoints) => endpoints,
            Err(error) => {
                control.stop();
                return Err(error);
            }
        };
        let (previous, group) = {
            let mut state = self.state.lock().await;
            match state.active.as_mut() {
                Some(active) => (active.sending.take(), active.group),
                None => {
                    control.stop();
                    return Ok(());
                }
            }
        };
        if previous
            .as_ref()
            .is_some_and(|p| p.what == Outgoing::Screen)
        {
            let _ = handle.stop_screen_share().await;
        }
        let attached = attach_video(handle, source, sink, group).await;
        if let Some(previous) = &previous {
            previous.control.stop();
            if previous.what != what {
                (self.notify)(match previous.what {
                    Outgoing::Screen => CallUpdate::Sharing(false),
                    Outgoing::Camera => CallUpdate::Camera(None),
                });
            }
        }
        if let Err(error) = attached {
            control.stop();
            if let Some(active) = self.state.lock().await.active.as_mut() {
                active.video_on = false;
            }
            if previous.as_ref().is_some_and(|p| p.what == what) {
                (self.notify)(match what {
                    Outgoing::Screen => CallUpdate::Sharing(false),
                    Outgoing::Camera => CallUpdate::Camera(None),
                });
            }
            return Err(error);
        }
        if what == Outgoing::Screen
            && let Err(error) = handle.start_screen_share(None).await
        {
            paths::debug_log(&format!("call: screen share role: {error}"));
        }
        let current = {
            let mut state = self.state.lock().await;
            match state.active.as_mut() {
                Some(active) => {
                    active.video_on = true;
                    active.sending = Some(Sending {
                        what,
                        control: control.clone(),
                    });
                    true
                }
                None => false,
            }
        };
        if !current {
            // The call ended meanwhile.
            control.stop();
            return Ok(());
        }
        (self.notify)(CallUpdate::Video(frames));
        (self.notify)(match what {
            Outgoing::Screen => CallUpdate::Sharing(true),
            Outgoing::Camera => CallUpdate::Camera(preview),
        });
        self.follow(control, what);
        Ok(())
    }

    /// Stops sending our screen or our camera, if that is what goes out.
    async fn stop_sending(&self, what: Outgoing) -> Result<()> {
        let taken = {
            let mut state = self.state.lock().await;
            let Some(active) = state.active.as_mut() else {
                return Ok(());
            };
            if active.sending.as_ref().is_some_and(|s| s.what == what) {
                active.video_on = false;
                active.sending.take().map(|s| (active.handle.clone(), s))
            } else {
                None
            }
        };
        if let Some((handle, sending)) = taken {
            if what == Outgoing::Screen {
                let _ = handle.stop_screen_share().await;
            }
            // Our direction stops; the other side's picture keeps coming.
            let _ = handle.stop_video().await;
            sending.control.stop();
            paths::debug_log(match what {
                Outgoing::Screen => "call: stopped sharing",
                Outgoing::Camera => "call: camera off",
            });
        }
        (self.notify)(match what {
            Outgoing::Screen => CallUpdate::Sharing(false),
            Outgoing::Camera => CallUpdate::Camera(None),
        });
        Ok(())
    }

    /// Watches what we send: when it stops on its own (the camera was unplugged, the encoder
    /// failed), the call stops sending it and the person is told.
    fn follow(self: &Arc<Self>, control: crate::video::share::ShareControl, what: Outgoing) {
        let calls = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(calls) = calls.upgrade() else {
                    return;
                };
                let still_ours =
                    calls.state.lock().await.active.as_ref().is_some_and(|a| {
                        a.sending.as_ref().is_some_and(|s| s.control.same(&control))
                    });
                if !still_ours {
                    return;
                }
                if control.is_running() {
                    continue;
                }
                let why = control.error();
                match &why {
                    Some(why) => paths::debug_log(&format!("call: our video stopped: {why}")),
                    None => paths::debug_log("call: our video stopped"),
                }
                let _ = calls.stop_sending(what).await;
                (calls.notify)(CallUpdate::Problem(match (what, why) {
                    (Outgoing::Screen, Some(why)) => {
                        t!("Screen sharing stopped: {error}", error = on_screen(&why))
                    }
                    (Outgoing::Screen, None) => t!("Screen sharing stopped").to_owned(),
                    (Outgoing::Camera, Some(why)) => {
                        t!("The camera stopped: {error}", error = on_screen(&why))
                    }
                    (Outgoing::Camera, None) => t!("The camera stopped").to_owned(),
                }));
                return;
            }
        });
    }
}

/// What a call answered with video gets as our picture source.
#[cfg(windows)]
enum AnswerVideo {
    /// We only watch: a source that never sends.
    Idle(
        async_channel::Receiver<Vec<u8>>,
        crate::video::call::CallVideoSink,
    ),
    Camera(
        crate::video::call::StreamSource,
        crate::video::call::CallVideoSink,
    ),
}

/// Attaches a new picture source to the call in whichever way its video state allows: a call
/// that is already video (either way) takes our picture right away, as WhatsApp's clients do
/// when a camera is turned back on; an audio call is asked to become video.
#[cfg(windows)]
async fn attach_video(
    handle: &CallHandle,
    source: crate::video::call::StreamSource,
    sink: crate::video::call::CallVideoSink,
    group: bool,
) -> Result<()> {
    use whatsapp_rust::voip::VideoState;
    let states = || {
        handle
            .video_states()
            .unwrap_or((VideoState::Disabled, VideoState::Disabled))
    };
    if !states().0.is_inactive_for_call_mode() {
        // Something of ours goes out (or waits to): stop it first, the new source replaces it.
        let _ = handle.stop_video().await;
    }
    let (ours, theirs) = states();
    let attached = if group || ours == VideoState::Stopped || !theirs.is_inactive_for_call_mode() {
        handle.resume_video(source, sink).await
    } else {
        handle.start_video(source, sink).await
    };
    attached.map_err(|error| anyhow!("{error}"))
}
