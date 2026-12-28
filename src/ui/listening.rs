//! An audio message goes on playing when its chat is left: a bar at the top of the window, in
//! every section, says who is heard and pauses it, seeks, changes its speed, goes back to the
//! message or stops it. It goes away when the audio ends or its chat is on screen again.

use std::time::Duration;

use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use crate::app::{App, Section};
use crate::model::{Body, ChatKind, Message, clock};
use crate::theme::{self, glyph};
use crate::ui::{fill, icon_button, paint_text};

const HEIGHT: f32 = 48.0;

impl App {
    /// Whether a chat's messages are on screen (the Media section covers them).
    pub fn chat_in_sight(&self, chat: &str) -> bool {
        self.open.as_deref() == Some(chat) && self.section != Section::Media
    }

    /// The chat on screen goes away: an audio message playing goes on (see [`bar`]), a paused
    /// one and a sticker's sound do not.
    pub fn leave_audio(&mut self) {
        if self
            .voice
            .as_ref()
            .is_some_and(|v| v.sticker || !v.player.playing())
        {
            self.voice = None;
        }
    }

    /// Stops the audio whose message is no longer here: deleted, or its chat deleted, cleared
    /// or locked.
    pub fn audio_follows(&mut self) {
        let gone = self.voice.as_ref().is_some_and(|v| {
            self.locked.contains(&v.chat)
                || match self.db.message(&v.chat, &v.id) {
                    Ok(message) => message.is_none_or(|m| matches!(m.body, Body::Deleted)),
                    Err(_) => false,
                }
        });
        if gone {
            self.voice = None;
        }
    }

    /// [`App::audio_follows`], when the message that changed is the one playing.
    pub fn audio_follows_one(&mut self, chat: &str, id: &str) {
        if self
            .voice
            .as_ref()
            .is_some_and(|v| v.chat == chat && v.id == id)
        {
            self.audio_follows();
        }
    }
}

/// The message heard while it is not on screen, if any.
fn out_of_sight(app: &mut App) -> Option<Message> {
    let found = heard(app);
    if found.is_none() {
        app.listening = None;
    }
    found
}

fn heard(app: &mut App) -> Option<Message> {
    let voice = app.voice.as_ref().filter(|v| !v.sticker)?;
    let key = (voice.chat.clone(), voice.id.clone());
    if app.chat_in_sight(&key.0) || app.viewer.as_ref() == Some(&key) {
        return None;
    }
    if let Some(error) = voice.player.error() {
        app.voice = None;
        app.notify(error);
        return None;
    }
    if voice.player.ended() {
        app.voice = None;
        return None;
    }
    if let Some(message) = app
        .listening
        .as_ref()
        .filter(|m| m.chat == key.0 && m.id == key.1)
    {
        return Some(message.clone());
    }
    // Paused before its chat went out of sight (behind the Media section): it waits there.
    if !voice.player.playing() {
        return None;
    }
    let message = app.db.message(&key.0, &key.1).ok().flatten()?;
    app.listening = Some(message.clone());
    Some(message)
}

/// The bar, while there is something to hear.
pub fn bar(app: &mut App, ui: &mut Ui) {
    crate::ui::voice::seek_when_ready(app);
    let Some(message) = out_of_sight(app) else {
        return;
    };
    egui::Panel::top("listening")
        .exact_size(HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::BAR))
        .show(ui, |ui| contents(app, ui, &message));
}

/// Who is heard and, unless their name says it all, where.
fn names(app: &App, m: &Message) -> (String, Option<String>) {
    let who = if m.from_me {
        t!("You").to_owned()
    } else {
        app.person_name(&m.sender)
    };
    let chat = app.chat_title_for(&m.chat);
    let private = ChatKind::of(&m.chat) == ChatKind::Direct && !m.from_me;
    match &m.body {
        // A song sent as a file: what it is, then who sent it.
        Body::Document { name, .. } => (crate::i18n::shown(name).into_owned(), Some(who)),
        _ if private || chat == who => (who, None),
        _ => (who, Some(chat)),
    }
}

fn contents(app: &mut App, ui: &mut Ui, m: &Message) {
    let Some(player) = app.voice.as_ref().map(|v| &v.player) else {
        return;
    };
    let (playing, loaded) = (player.playing(), player.loaded());
    let (mut progress, times) = (player.progress(), player.times());
    if playing {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    let rect = ui.max_rect();
    let y = rect.center().y;
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );

    // From the right: stop, the speed, the time.
    let close = Rect::from_center_size(pos2(rect.right() - 28.0, y), vec2(32.0, 32.0));
    let mut buttons = ui.new_child(UiBuilder::new().max_rect(close));
    let stop = icon_button(&mut buttons, glyph::CLOSE, t!("Close"), 32.0).clicked();
    let speed_pill = Rect::from_center_size(pos2(close.left() - 28.0, y), vec2(38.0, 20.0));
    let speed = ui.interact(
        speed_pill,
        egui::Id::unique("listening-speed"),
        Sense::click(),
    );
    ui.painter().rect_filled(
        speed_pill,
        10.0,
        theme::ACCENT.gamma_multiply(if speed.hovered() { 0.32 } else { 0.18 }),
    );
    ui.painter().text(
        speed_pill.center(),
        Align2::CENTER_CENTER,
        crate::ui::voice::speed_label(app.voice_speed),
        theme::bold(11.5),
        theme::ACCENT,
    );
    let length = match m.body {
        Body::Audio { seconds, .. } if !loaded => seconds,
        _ => times.1 as u32,
    };
    let time = ui.painter().layout_no_wrap(
        format!("{} / {}", clock(times.0 as u32), clock(length)),
        FontId::proportional(12.0),
        theme::MUTED,
    );
    let time_at = pos2(
        speed_pill.left() - 14.0 - time.size().x,
        y - time.size().y / 2.0,
    );

    // From the left: play or pause, and who is heard (a click goes to the message).
    let center = pos2(rect.left() + 32.0, y);
    let play = ui.interact(
        Rect::from_center_size(center, vec2(34.0, 34.0)),
        egui::Id::unique("listening-play"),
        Sense::click(),
    );
    ui.painter().circle_filled(
        center,
        16.0,
        theme::ACCENT.gamma_multiply(if play.hovered() { 0.32 } else { 0.22 }),
    );
    if loaded {
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            if playing { glyph::PAUSE } else { glyph::PLAY },
            theme::icon(14.0),
            theme::ACCENT,
        );
    } else {
        crate::ui::voice::spinner(ui, center, 7.0);
    }
    let left = rect.left() + 60.0;
    let room = ((time_at.x - left) * 0.42).clamp(60.0, 280.0);
    let (who, chat) = names(app, m);
    let title = theme::bold(13.5);
    let first = if chat.is_some() { y - 8.0 } else { y };
    let mut shown = paint_text(ui, pos2(left, first), &who, title, theme::BRIGHT, room);
    if let Some(chat) = chat {
        let small = FontId::proportional(12.0);
        let under = pos2(left, y + 9.0);
        shown = shown.union(paint_text(ui, under, &chat, small, theme::MUTED, room));
    }
    let name = ui
        .interact(
            shown.expand2(vec2(4.0, 3.0)),
            egui::Id::unique("listening-name"),
            Sense::click(),
        )
        .on_hover_text(t!("Show in chat"));

    // Between them: how far it is, which a click or a drag moves.
    let line = Rect::from_min_max(
        pos2(shown.right() + 22.0, y - 2.0),
        pos2(time_at.x - 16.0, y + 2.0),
    );
    let mut seek_to = None;
    if line.width() > 40.0 {
        let seek = ui.interact(
            line.expand2(vec2(6.0, 12.0)),
            egui::Id::unique("listening-seek"),
            Sense::click_and_drag(),
        );
        let at = seek
            .interact_pointer_pos()
            .map(|p| ((p.x - line.left()) / line.width()).clamp(0.0, 1.0));
        if let Some(at) = at.filter(|_| loaded) {
            if seek.dragged() {
                progress = at;
            }
            if seek.drag_stopped() || seek.clicked() {
                progress = at;
                seek_to = Some(at);
            }
        }
        if seek.hovered() || seek.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let x = line.left() + progress * line.width();
        ui.painter().rect_filled(line, 2.0, theme::SELECTED);
        ui.painter().rect_filled(
            Rect::from_min_max(line.min, pos2(x, line.bottom())),
            2.0,
            theme::ACCENT,
        );
        let radius = if seek.hovered() || seek.dragged() {
            6.0
        } else {
            5.0
        };
        ui.painter()
            .circle_filled(pos2(x, y), radius, theme::ACCENT);
    }
    ui.painter().galley(time_at, time, theme::MUTED);

    if let Some(player) = app.voice.as_ref().map(|v| &v.player) {
        if let Some(at) = seek_to {
            player.seek(at);
        }
        if play.clicked() {
            player.toggle();
        }
    }
    if speed.clicked() {
        app.set_voice_speed(crate::ui::voice::next_speed(app.voice_speed));
    }
    if name.clicked() {
        app.show_in_chat(&ui.ctx().clone(), &m.chat, &m.id);
    }
    if stop {
        app.voice = None;
    }
}

#[cfg(test)]
mod tests {
    use egui::{PointerButton, Pos2};

    use super::*;
    use crate::app::VoiceNote;
    use crate::playback::voice::Voice;
    use crate::ui::tests::Window;

    const LEFT: PointerButton = PointerButton::Primary;

    /// The demo with an audio message playing in its chat: the window, the message and another
    /// chat.
    fn playing() -> (Window, Message, String) {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        let chats: Vec<String> = window.app.chats.iter().map(|c| c.id.clone()).collect();
        let message = chats
            .iter()
            .find_map(|chat| {
                let messages = window.app.db.messages(chat, None, 60).unwrap();
                let audio = |m: &Message| matches!(m.body, Body::Audio { .. });
                messages.into_iter().find(audio)
            })
            .expect("a voice message");
        window.app.open_chat(&ctx, message.chat.clone());
        play(&mut window, &message);
        let other = chats.into_iter().find(|c| *c != message.chat);
        (window, message, other.expect("another chat"))
    }

    fn play(window: &mut Window, message: &Message) {
        window.app.voice = Some(VoiceNote {
            chat: message.chat.clone(),
            id: message.id.clone(),
            player: Voice::silent(40),
            sticker: false,
        });
        frames(window);
    }

    fn frames(window: &mut Window) {
        for _ in 0..4 {
            window.frame(Vec::new());
        }
    }

    fn spot(window: &mut Window, part: &str) -> Option<Pos2> {
        window.frame(Vec::new());
        let id = egui::Id::unique(part);
        window.ctx.read_response(id).map(|r| r.rect.center())
    }

    fn sounds(window: &Window) -> bool {
        let voice = window.app.voice.as_ref();
        voice.is_some_and(|v| v.player.playing())
    }

    #[test]
    fn an_audio_goes_on_when_its_chat_is_left() {
        let (mut window, message, other) = playing();
        let ctx = window.ctx.clone();
        assert_eq!(spot(&mut window, "listening-play"), None, "its bubble does");
        window.app.open_chat(&ctx, other.clone());
        frames(&mut window);
        assert!(sounds(&window));
        // The bar pauses it, and keeps it paused.
        let button = spot(&mut window, "listening-play").expect("the bar shows");
        assert!(button.y < 48.0, "at the top: {button:?}");
        window.click(button, LEFT);
        assert!(!sounds(&window));
        window.click(button, LEFT);
        assert!(sounds(&window));
        // It seeks.
        let line = spot(&mut window, "listening-seek").expect("a line to seek in");
        window.click(line, LEFT);
        let progress = window.app.voice.as_ref().unwrap().player.progress();
        assert!((progress - 0.5).abs() < 0.02, "{progress}");
        // With no chat open, and in the Media section over any chat, it is there too.
        window.app.close_chat(&ctx);
        frames(&mut window);
        assert!(sounds(&window) && spot(&mut window, "listening-play").is_some());
        crate::ui::rail::go(&mut window.app, Section::Media);
        frames(&mut window);
        assert!(sounds(&window) && spot(&mut window, "listening-play").is_some());
        // Its name goes to the message, whose bubble takes over.
        let name = spot(&mut window, "listening-name").expect("who is heard");
        window.click(name, LEFT);
        assert_eq!(window.app.open.as_deref(), Some(message.chat.as_str()));
        assert!(window.app.section == Section::Chats && sounds(&window));
        assert_eq!(spot(&mut window, "listening-play"), None);
        assert_eq!(window.app.flash.as_ref().map(|f| &f.1), Some(&message.id));
    }

    #[test]
    fn the_bar_goes_when_the_audio_ends_or_is_closed() {
        let (mut window, message, other) = playing();
        let ctx = window.ctx.clone();
        window.app.open_chat(&ctx, other);
        frames(&mut window);
        window.app.voice.as_ref().unwrap().player.finish();
        frames(&mut window);
        assert!(window.app.voice.is_none());
        assert_eq!(spot(&mut window, "listening-play"), None);
        play(&mut window, &message);
        let speed = spot(&mut window, "listening-speed").expect("the bar is back");
        window.click(speed, LEFT);
        assert_eq!(window.app.voice_speed, 1.5);
        window.click(pos2(1280.0 - 28.0, speed.y), LEFT);
        assert!(window.app.voice.is_none());
    }

    #[test]
    fn what_does_not_go_on_stops_with_its_chat() {
        let (mut window, message, other) = playing();
        let ctx = window.ctx.clone();
        // Paused.
        window.app.voice.as_ref().unwrap().player.pause();
        window.app.open_chat(&ctx, other.clone());
        assert!(window.app.voice.is_none());
        // A sticker's sound.
        window.app.open_chat(&ctx, message.chat.clone());
        play(&mut window, &message);
        window.app.voice.as_mut().unwrap().sticker = true;
        window.app.open_chat(&ctx, other);
        assert!(window.app.voice.is_none());
        // One whose message is deleted, and one whose chat is locked on the phone.
        play(&mut window, &message);
        window.app.audio_follows();
        assert!(sounds(&window));
        let ids = [message.id.clone()];
        let deleted = window
            .app
            .db
            .write(|b| b.delete_for_me(&message.chat, &ids));
        window.app.deleted_for_me(&message.chat, &deleted.unwrap());
        assert!(window.app.voice.is_none());
    }
}
