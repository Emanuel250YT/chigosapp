//! Voice messages in the chat: the composer's microphone and its recording bar, the player an
//! audio message's bubble is (play button, a waveform that seeks, the time), transcripts under
//! it, and the question before the speech model is downloaded.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Modifiers, Rect, RichText, Sense,
    Ui, pos2, vec2,
};

use crate::app::{App, Auth, Media};
use crate::model::{Body, Message, Status, clock};
use crate::playback::voice::RATE;
use crate::session::{Command, Samples, VoiceCommand};
use crate::theme::{self, glyph};
use crate::ui::{icon_button, paint_text};
use crate::voice_note::record::{MIN_SECONDS, Recorder};
use crate::voice_note::{self, Key as MessageKey, Recording, Transcription, model};

/// How wide the player is inside its bubble, and how tall: the play button and the waveform,
/// then a line with the duration (the time and ticks share it on the right).
pub const WIDTH: f32 = 272.0;
const PLAYER_H: f32 = 40.0;
const META_H: f32 = 16.0;
pub const HEIGHT: f32 = PLAYER_H + META_H;
/// The gap between the player and a transcript under it.
pub const TRANSCRIPT_GAP: f32 = 4.0;

/// Waveform bars: width, gap, tallest.
const BAR: f32 = 2.5;
const GAP: f32 = 1.5;
const BAR_MAX: f32 = 24.0;
const BAR_MIN: f32 = 3.0;

/// "Recording audio…" fades on the other side unless it is said again.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(10);

fn key_of(m: &Message) -> MessageKey {
    (m.chat.clone(), m.id.clone())
}

fn waker(ctx: &egui::Context) -> impl Fn() + Send + Clone + 'static {
    let ctx = ctx.clone();
    move || ctx.request_repaint()
}

/// Every frame: takes in finished background work, drops a recording whose chat closed, keeps
/// "recording audio…" showing on the other side, and asks about the speech model when needed.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let pumped = app.voice_notes.pump(&app.db, &app.media, waker(ctx));
    for notice in pumped.notices {
        app.notify(notice);
    }
    for key in pumped.download {
        app.media.insert(key.clone(), Media::Downloading);
        app.send(Command::Download {
            chat: key.0,
            id: key.1,
        });
    }
    if let Some(recording) = &app.voice_notes.recording {
        let chat_closed = app.open.as_deref() != Some(recording.chat.as_str())
            || !matches!(app.auth, Auth::LoggedIn);
        if chat_closed {
            finish(app, false);
            app.notify(t!("Voice message discarded"));
        } else if !recording.recorder.is_demo() && recording.announced.elapsed() > ANNOUNCE_EVERY {
            let chat = recording.chat.clone();
            if let Some(recording) = &mut app.voice_notes.recording {
                recording.announced = Instant::now();
            }
            app.send(Command::Voice(VoiceCommand::Recording { chat, on: true }));
        }
    }
    if app.voice_notes.asking.is_some() {
        model_question(app, ctx);
    }
}

// ---- Recording ----

/// The composer's microphone, in place of the send button while there is nothing to send.
pub fn mic_button(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
    let hovered = response.hovered();
    ui.painter().circle_filled(
        rect.center(),
        20.0,
        if hovered { theme::HOVER } else { theme::INPUT },
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph::MIC,
        theme::icon(17.0),
        if hovered { theme::BRIGHT } else { theme::MUTED },
    );
    if response
        .on_hover_text(t!("Record a voice message"))
        .clicked()
    {
        start(app, chat_id);
    }
}

fn start(app: &mut App, chat_id: &str) {
    if app.demo {
        app.notify(t!("The demo does not record"));
        return;
    }
    // What plays would end up in the recording.
    if let Some(voice) = &app.voice {
        voice.player.pause();
    }
    match Recorder::start() {
        Ok(recorder) => {
            app.voice_notes.recording = Some(Recording {
                chat: chat_id.to_owned(),
                recorder,
                announced: Instant::now(),
            });
            app.send(Command::Voice(VoiceCommand::Recording {
                chat: chat_id.to_owned(),
                on: true,
            }));
        }
        Err(error) => app.notify(format!("{error}")),
    }
}

/// Stops the recording and sends it (`send`) or throws it away.
fn finish(app: &mut App, send: bool) {
    let Some(Recording { chat, recorder, .. }) = app.voice_notes.recording.take() else {
        return;
    };
    app.send(Command::Voice(VoiceCommand::Recording {
        chat: chat.clone(),
        on: false,
    }));
    if !send {
        return;
    }
    let samples = recorder.finish();
    if (samples.len() as f32) < MIN_SECONDS * RATE as f32 {
        app.notify(t!("Too short to send: record at least a second"));
        return;
    }
    let quote = app.reply_to.take().map(Into::into);
    app.scroll_to_bottom = 3;
    app.send(Command::Voice(VoiceCommand::Send {
        chat,
        samples: Samples(samples),
        quote,
    }));
}

/// The composer while recording: discard, the time and the live waveform, send. Returns
/// whether it took the composer's place.
pub fn recording_bar(app: &mut App, ui: &mut Ui, chat_id: &str) -> bool {
    let Some(recording) = app
        .voice_notes
        .recording
        .as_ref()
        .filter(|r| r.chat == chat_id)
    else {
        return false;
    };
    let elapsed = recording.recorder.elapsed();
    let full = recording.recorder.full();
    let demo = recording.recorder.is_demo();
    if !demo {
        ui.ctx().request_repaint_after(Duration::from_millis(50));
    }
    let mut discard = false;
    let mut send = false;
    ui.horizontal(|ui| {
        if icon_button(ui, glyph::DELETE, t!("Discard"), 40.0).clicked() {
            discard = true;
        }
        let send_room = 46.0;
        Frame::new()
            .fill(theme::INPUT)
            .corner_radius(20.0)
            .inner_margin(Margin::symmetric(16, 9))
            .show(ui, |ui| {
                let width = ui.available_width() - send_room - 32.0;
                let (rect, _) = ui.allocate_exact_size(vec2(width.max(80.0), 22.0), Sense::hover());
                let y = rect.center().y;
                // A red dot that breathes while it records.
                let pulse = if demo || full {
                    1.0
                } else {
                    let t = ui.input(|i| i.time) as f32;
                    0.55 + 0.45 * (t * 3.5).sin().abs()
                };
                ui.painter().circle_filled(
                    pos2(rect.left() + 5.0, y),
                    5.0,
                    theme::RED.gamma_multiply(pulse),
                );
                let time = paint_text(
                    ui,
                    pos2(rect.left() + 18.0, y),
                    &clock(elapsed.as_secs() as u32),
                    FontId::proportional(15.0),
                    if full { theme::RED } else { theme::BRIGHT },
                    60.0,
                );
                let wave =
                    Rect::from_min_max(pos2(time.right() + 14.0, rect.top()), rect.right_bottom());
                live_wave(app, ui, wave);
            });
        let (rect, response) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
        ui.painter()
            .circle_filled(rect.center(), 20.0, theme::ACCENT);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph::SEND,
            theme::icon(16.0),
            theme::CHAT,
        );
        if response.on_hover_text(t!("Send")).clicked() {
            send = true;
        }
    });
    ui.input_mut(|i| {
        if i.consume_key(Modifiers::NONE, Key::Escape) {
            discard = true;
        }
        if i.consume_key(Modifiers::NONE, Key::Enter) {
            send = true;
        }
    });
    if send {
        finish(app, true);
    } else if discard {
        finish(app, false);
    }
    true
}

/// The levels the microphone heard, newest on the right once they fill the space.
fn live_wave(app: &App, ui: &Ui, rect: Rect) {
    let Some(recording) = &app.voice_notes.recording else {
        return;
    };
    let count = ((rect.width() + GAP) / (BAR + GAP)).floor().max(0.0) as usize;
    let levels = recording.recorder.levels(count);
    let y = rect.center().y;
    for (i, level) in levels.iter().enumerate() {
        let x = rect.left() + i as f32 * (BAR + GAP) + BAR / 2.0;
        let h = BAR_MIN + level * (rect.height() - BAR_MIN);
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(x, y), vec2(BAR, h)),
            CornerRadius::same(1),
            theme::MUTED,
        );
    }
    // Where the next sounds go: a faint dotted line.
    let mut x = rect.left() + levels.len() as f32 * (BAR + GAP) + BAR / 2.0;
    while x < rect.right() {
        ui.painter()
            .circle_filled(pos2(x, y), 1.0, theme::FAINT.gamma_multiply(0.6));
        x += (BAR + GAP) * 2.0;
    }
}

// ---- The player in a bubble ----

/// The levels to draw: the message's own, or worked out from its file.
fn levels(app: &mut App, ui: &Ui, m: &Message) -> Option<Arc<[u8]>> {
    if let Body::Audio {
        waveform: Some(levels),
        ..
    } = &m.body
    {
        return Some(levels.clone());
    }
    let key = key_of(m);
    let file = match app.media.get(&key) {
        Some(Media::Ready(path)) => Some(path.clone()),
        _ => None,
    };
    app.voice_notes
        .waveform(&app.db, &key, file.as_deref(), waker(ui.ctx()))
}

/// Does the seek asked for before the audio playing was decoded, once it is.
pub(super) fn seek_when_ready(app: &mut App) {
    if let Some(((chat, id), fraction)) = app.voice_notes.pending_seek.clone()
        && let Some(note) = app.voice.as_ref().filter(|v| v.chat == chat && v.id == id)
        && (note.player.loaded() || note.player.error().is_some())
    {
        note.player.seek(fraction);
        app.voice_notes.pending_seek = None;
    }
}

/// Paints an audio message's player in `rect` (`HEIGHT` tall). Returns the response of its
/// controls, which take clicks and drags before the bubble does.
pub fn paint(app: &mut App, ui: &Ui, m: &Message, rect: Rect, outgoing: bool) -> egui::Response {
    let key = key_of(m);
    let state = app.media.get(&key).cloned();
    let (seconds, voice) = match m.body {
        Body::Audio { seconds, voice, .. } => (seconds, voice),
        _ => (0, false),
    };
    // Voice notes download by themselves, like on the phone.
    if voice && state.is_none() && !app.demo {
        app.download(m);
    }
    seek_when_ready(app);
    let current = app
        .voice
        .as_ref()
        .filter(|v| v.chat == m.chat && v.id == m.id)
        .map(|v| &v.player);
    let started = current.is_some();
    let playing = current.is_some_and(|p| p.playing());
    let loaded = current.is_some_and(|p| p.loaded());
    let mut progress = current.map_or(0.0, |p| p.progress());
    let times = current.map(|p| p.times());
    let error = current.and_then(|p| p.error());
    let loading = current.is_some_and(|p| !p.loaded() && p.error().is_none())
        || app.play_when_ready.as_ref() == Some(&key);
    if playing {
        ui.ctx().request_repaint_after(Duration::from_millis(60));
    }

    // Controls first: a later widget would take their clicks.
    let button_center = pos2(rect.left() + 20.0, rect.top() + PLAYER_H / 2.0);
    let button = ui.interact(
        Rect::from_center_size(button_center, vec2(40.0, 40.0)),
        egui::Id::unique(("voice-play", &m.chat, &m.id)),
        Sense::click(),
    );
    let wave = Rect::from_min_max(
        pos2(rect.left() + 48.0, rect.top() + 4.0),
        pos2(rect.right() - 6.0, rect.top() + PLAYER_H - 4.0),
    );
    let seek = ui.interact(
        wave.expand2(vec2(6.0, 4.0)),
        egui::Id::unique(("voice-seek", &m.chat, &m.id)),
        Sense::click_and_drag(),
    );
    let at = |x: f32| ((x - wave.left()) / wave.width()).clamp(0.0, 1.0);
    // While the thumb is dragged it follows the pointer; the audio jumps when it is let go.
    if seek.dragged()
        && let Some(pointer) = seek.interact_pointer_pos()
    {
        progress = at(pointer.x);
    }
    let released = seek.drag_stopped() || seek.clicked();
    if released && let Some(pointer) = seek.interact_pointer_pos() {
        let fraction = at(pointer.x);
        progress = fraction;
        match current {
            Some(player) if loaded => player.seek(fraction),
            _ => {
                // Not playing yet: it starts there.
                app.voice_notes.pending_seek = Some((key.clone(), fraction));
                if current.is_none() {
                    app.toggle_audio(ui.ctx(), m);
                }
            }
        }
    }
    // How fast it plays, under the play button once it was started: 1×, 1.5×, 2×, around.
    let speed_pill =
        Rect::from_center_size(pos2(button_center.x, rect.bottom() - 4.5), vec2(34.0, 16.0));
    let speed = started.then(|| {
        ui.interact(
            speed_pill,
            egui::Id::unique(("voice-speed", &m.chat, &m.id)),
            Sense::click(),
        )
    });
    if button.clicked() {
        app.toggle_audio(ui.ctx(), m);
    }
    if let Some(speed) = &speed {
        if speed.clicked() {
            app.set_voice_speed(next_speed(app.voice_speed));
        }
        if speed.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if button.hovered() || seek.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    // The play button.
    let fill = if button.hovered() {
        theme::ACCENT.gamma_multiply(0.32)
    } else {
        theme::ACCENT.gamma_multiply(0.22)
    };
    ui.painter().circle_filled(button_center, 18.0, fill);
    let busy = loading || matches!(state, Some(Media::Downloading));
    if busy {
        spinner(ui, button_center, 8.0);
    } else {
        let glyph = if playing { glyph::PAUSE } else { glyph::PLAY };
        ui.painter().text(
            button_center,
            Align2::CENTER_CENTER,
            glyph,
            theme::icon(15.0),
            theme::ACCENT,
        );
    }

    if voice {
        played_mark(ui, button_center + vec2(14.0, 13.0), m, outgoing);
    }
    if let Some(response) = &speed {
        let fill = if response.hovered() {
            theme::ACCENT.gamma_multiply(0.32)
        } else {
            theme::ACCENT.gamma_multiply(0.18)
        };
        ui.painter().rect_filled(speed_pill, 8.0, fill);
        ui.painter().text(
            speed_pill.center(),
            Align2::CENTER_CENTER,
            speed_label(app.voice_speed),
            theme::bold(11.0),
            theme::ACCENT,
        );
    }

    // The waveform: what played in the accent colour, the rest faint, and the thumb.
    let levels = levels(app, ui, m);
    let count = ((wave.width() + GAP) / (BAR + GAP)).floor().max(1.0) as usize;
    let bars = voice_note::waveform::bars(levels.as_deref().unwrap_or(&[]), count);
    let step = if count > 1 {
        (wave.width() - BAR) / (count - 1) as f32
    } else {
        0.0
    };
    let mid = wave.center().y;
    let thumb_x = wave.left() + progress * wave.width();
    let unplayed = if outgoing {
        Color32::from_rgb(0x7f, 0xa8, 0xa0)
    } else {
        theme::MUTED.gamma_multiply(0.75)
    };
    for (i, level) in bars.iter().enumerate() {
        let x = wave.left() + BAR / 2.0 + i as f32 * step;
        let h = BAR_MIN + level * (BAR_MAX - BAR_MIN);
        let color = if x <= thumb_x && progress > 0.0 {
            theme::ACCENT
        } else {
            unplayed
        };
        ui.painter().rect_filled(
            Rect::from_center_size(pos2(x, mid), vec2(BAR, h)),
            CornerRadius::same(1),
            color,
        );
    }
    let thumb_r = if seek.hovered() || seek.dragged() {
        7.0
    } else {
        6.0
    };
    ui.painter().circle_filled(
        pos2(thumb_x.max(wave.left() + 3.0), mid),
        thumb_r,
        theme::ACCENT,
    );

    // The line under it: the time played or the length, or what the download is doing; then
    // "Transcribe" while there is no transcript.
    let detail = match (&state, &error, times) {
        (_, Some(error), _) => error.clone(),
        (Some(Media::Downloading), ..) => t!("Downloading…").to_owned(),
        (Some(Media::Failed(_)), ..) => t!("Download failed").to_owned(),
        (_, _, Some((played, _))) if playing || progress > 0.0 => clock(played as u32),
        _ if progress > 0.0 => clock((progress * seconds as f32) as u32),
        _ => clock(seconds),
    };
    let line_y = rect.bottom() - 4.5;
    let shown = paint_text(
        ui,
        pos2(wave.left(), line_y),
        &detail,
        FontId::proportional(11.5),
        theme::MUTED,
        wave.width() * 0.6,
    );
    let mut controls = button.union(seek);
    if let Some(speed) = speed {
        controls = controls.union(speed);
    }
    let transcribing = app.voice_notes.transcription(&app.db, &key);
    // Not while the line says what went wrong: the two would not fit beside the time.
    let trouble = error.is_some() || matches!(state, Some(Media::Failed(_)));
    let offer = !trouble && matches!(transcribing, None | Some(Transcription::Failed(_)));
    let link = offer.then(|| {
        let label = if transcribing.is_some() {
            t!("Try again")
        } else {
            t!("Transcribe")
        };
        let galley =
            ui.painter()
                .layout_no_wrap(label.to_owned(), FontId::proportional(11.5), theme::MUTED);
        let link = Rect::from_min_size(
            pos2(shown.right() + 12.0, line_y - galley.size().y / 2.0),
            galley.size(),
        );
        (link, galley)
    });
    // A longer word (another language) beside a long line would run out of the player: the
    // message's menu still offers "Transcribe" then.
    if let Some((link, galley)) = link.filter(|(link, _)| link.right() <= wave.right()) {
        let response = ui.interact(
            link.expand(3.0),
            egui::Id::unique(("voice-transcribe", &m.chat, &m.id)),
            Sense::click(),
        );
        let color = if response.hovered() {
            theme::ACCENT
        } else {
            theme::MUTED
        };
        ui.painter().galley(link.min, galley, color);
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let clicked = response.clicked();
        controls = controls
            .union(response.on_hover_text(t!("Turn the speech into text, on this computer")));
        if clicked {
            transcribe(app, m);
        }
    }
    controls
}

/// A ring with a gap that turns: something is on its way.
/// The speeds audio plays at, in the order a click goes through them.
const SPEEDS: [f32; 3] = [1.0, 1.5, 2.0];

pub(super) fn next_speed(speed: f32) -> f32 {
    let at = SPEEDS.iter().position(|s| *s == speed).unwrap_or(0);
    SPEEDS[(at + 1) % SPEEDS.len()]
}

pub(super) fn speed_label(speed: f32) -> &'static str {
    if speed >= 2.0 {
        "2×"
    } else if speed > 1.0 {
        "1.5×"
    } else {
        "1×"
    }
}

/// The microphone on a voice message's play button: blue once it was listened to (by them, for
/// ours; here or on the phone, for theirs), green on theirs not listened to yet, grey on ours
/// not listened to yet.
fn played_mark(ui: &Ui, center: egui::Pos2, m: &Message, outgoing: bool) {
    let played = m.status == Status::Played;
    let color = match (outgoing, played) {
        (_, true) => theme::READ,
        (false, false) => theme::ACCENT,
        (true, false) => theme::MUTED,
    };
    let behind = if outgoing {
        theme::BUBBLE_OUT
    } else {
        theme::BUBBLE_IN
    };
    ui.painter().circle_filled(center, 8.0, behind);
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph::MIC,
        theme::icon(11.0),
        color,
    );
}

pub(super) fn spinner(ui: &Ui, center: egui::Pos2, radius: f32) {
    let t = ui.input(|i| i.time) as f32;
    let start = t * 5.0;
    let points: Vec<egui::Pos2> = (0..=24)
        .map(|i| {
            let a = start + i as f32 / 24.0 * std::f32::consts::TAU * 0.75;
            center + vec2(a.cos(), a.sin()) * radius
        })
        .collect();
    ui.painter().add(egui::Shape::line(
        points,
        egui::Stroke::new(2.0, theme::ACCENT),
    ));
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

// ---- Transcripts ----

/// What shows under an audio message's player: its transcript, or how making it goes.
/// `(text, colour, italic)`; `None` when there is nothing to show.
pub fn transcript_text(app: &mut App, m: &Message) -> Option<(String, Color32, bool)> {
    if !matches!(m.body, Body::Audio { .. }) {
        return None;
    }
    let key = key_of(m);
    let state = app.voice_notes.transcription(&app.db, &key)?;
    Some(match state {
        Transcription::Done(transcript) if !transcript.text.is_empty() => {
            (transcript.text, theme::TEXT, false)
        }
        Transcription::Done(_) => (t!("No speech found").to_owned(), theme::MUTED, true),
        Transcription::Failed(reason) => (reason, theme::MUTED, true),
        Transcription::Waiting | Transcription::Queued => {
            let text = if let Some(progress) = app.voice_notes.model_progress(&key) {
                t!(
                    "Downloading the speech model… {percent}%",
                    percent = format!("{:.0}", progress * 100.0)
                )
            } else {
                match app.voice_notes.progress(&key) {
                    Some(percent) if percent > 0 => {
                        t!("Transcribing… {percent}%", percent = percent)
                    }
                    _ => t!("Transcribing…").to_owned(),
                }
            };
            (text, theme::MUTED, true)
        }
    })
}

/// "Transcribe" on a message: asks about the model first when it is not here yet.
fn transcribe(app: &mut App, m: &Message) {
    let key = key_of(m);
    // The demo never downloads the model (nor looks for it in the real data folder).
    if app.demo {
        app.voice_notes.asking = Some(key);
        return;
    }
    let audio = app.media.get(&key).cloned();
    if app.voice_notes.transcribe(key, audio.as_ref()) {
        app.download(m);
    }
}

/// The message menu's entries for audio: transcribe, or copy the transcript.
pub fn menu_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if !matches!(m.body, Body::Audio { .. }) {
        return;
    }
    match app.voice_notes.transcription(&app.db, &key_of(m)) {
        Some(Transcription::Done(transcript)) => {
            if !transcript.text.is_empty() && ui.button(t!("Copy transcript")).clicked() {
                ui.ctx().copy_text(transcript.text);
                ui.close();
            }
        }
        Some(Transcription::Waiting | Transcription::Queued) => {}
        None | Some(Transcription::Failed(_)) => {
            if ui.button(t!("Transcribe")).clicked() {
                transcribe(app, m);
                ui.close();
            }
        }
    }
}

/// Before the first transcript: the model is downloaded only when the person says so.
fn model_question(app: &mut App, ctx: &egui::Context) {
    egui::Area::new(egui::Id::unique("speech-model-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    let size = model::size_label();
    let mut answer = None;
    egui::Area::new(egui::Id::unique("speech-model"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(420.0);
                    ui.label(
                        RichText::new(t!("Transcribe voice messages"))
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t!(
                            "Transcripts are made on this computer: the audio never leaves it."
                        ))
                        .color(theme::TEXT),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(t!(
                            "The first time, a speech model is downloaded ({size}, from Hugging \
                             Face) and kept for next time. It understands Spanish, English and \
                             many other languages.",
                            size = size
                        ))
                        .color(theme::MUTED),
                    );
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let go = egui::Button::new(
                            RichText::new(t!("Download ({size})", size = size)).color(theme::CHAT),
                        )
                        .fill(theme::ACCENT)
                        .corner_radius(16.0)
                        .min_size(vec2(96.0, 32.0));
                        if ui.add(go).clicked() {
                            answer = Some(true);
                        }
                        let cancel = egui::Button::new(t!("Not now"))
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            answer = Some(false);
                        }
                    });
                });
        });
    match answer {
        Some(true) if app.demo => {
            app.voice_notes.decline_model();
            app.notify(t!("The demo does not download the speech model"));
        }
        Some(true) => app.voice_notes.download_model(waker(ctx)),
        Some(false) => app.voice_notes.decline_model(),
        None => {}
    }
}
