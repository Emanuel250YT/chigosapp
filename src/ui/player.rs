//! The viewer's video controls: play and pause, elapsed and total time, a seek bar and the
//! volume.

use egui::{Align2, Color32, FontId, Rect, Sense, Ui, pos2, vec2};

use crate::playback::{Player, time_label};
use crate::theme::{self, glyph};

/// Height of the controls bar.
pub const HEIGHT: f32 = 48.0;

/// Draws the controls in `bar`. Returns the new volume when it was changed.
pub fn controls(ui: &mut Ui, bar: Rect, player: &mut Player, sound: bool) -> Option<f32> {
    ui.painter()
        .rect_filled(bar, 12.0, Color32::from_black_alpha(170));
    let y = bar.center().y;

    let play = Rect::from_center_size(pos2(bar.left() + 28.0, y), vec2(36.0, 36.0));
    let response = ui.interact(play, egui::Id::unique("video-play"), Sense::click());
    if response.hovered() {
        ui.painter()
            .circle_filled(play.center(), 18.0, Color32::from_white_alpha(24));
    }
    let (icon, tip) = if player.ended() {
        (glyph::REPLAY, t!("Play again"))
    } else if player.playing() {
        (glyph::PAUSE, t!("Pause"))
    } else {
        (glyph::PLAY, t!("Play"))
    };
    ui.painter().text(
        play.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(17.0),
        Color32::WHITE,
    );
    if response.on_hover_text(tip).clicked() {
        player.toggle();
    }

    let duration = player.duration();
    let time = format!(
        "{} / {}",
        time_label(player.position()),
        time_label(duration)
    );
    let galley = ui
        .painter()
        .layout_no_wrap(time, FontId::proportional(13.0), theme::TEXT);
    let time_left = play.right() + 10.0;
    let time_width = galley.size().x;
    ui.painter().galley(
        pos2(time_left, y - galley.size().y / 2.0),
        galley,
        theme::TEXT,
    );

    let mut right = bar.right() - 16.0;
    let mut changed = None;
    if sound {
        let slider = Rect::from_min_max(pos2(right - 90.0, y - 10.0), pos2(right, y + 10.0));
        changed = volume_slider(ui, slider, player);
        let icon = Rect::from_center_size(pos2(slider.left() - 20.0, y), vec2(30.0, 30.0));
        let response = ui.interact(icon, egui::Id::unique("video-mute"), Sense::click());
        let muted = player.volume() <= 0.0;
        ui.painter().text(
            icon.center(),
            Align2::CENTER_CENTER,
            if muted { glyph::MUTE } else { glyph::VOLUME },
            theme::icon(16.0),
            if response.hovered() {
                Color32::WHITE
            } else {
                theme::TEXT
            },
        );
        if response
            .on_hover_text(if muted { t!("Unmute") } else { t!("Mute") })
            .clicked()
        {
            let volume = if muted { 1.0 } else { 0.0 };
            player.set_volume(volume);
            changed = Some(volume);
        }
        right = icon.left() - 12.0;
    }
    let track = Rect::from_min_max(
        pos2(time_left + time_width + 16.0, y - 10.0),
        pos2(right, y + 10.0),
    );
    if track.width() > 20.0 {
        seek_bar(ui, track, player, duration);
    }
    changed
}

/// A thin bar with a knob; the video jumps where it is clicked or where the knob is let go.
fn seek_bar(ui: &mut Ui, rect: Rect, player: &mut Player, duration: f64) {
    let response = ui.interact(
        rect,
        egui::Id::unique("video-seek"),
        Sense::click_and_drag(),
    );
    let fraction_at = |x: f32| ((x - rect.left()) / rect.width()).clamp(0.0, 1.0);
    let mut fraction = if duration > 0.0 {
        (player.position() / duration) as f32
    } else {
        0.0
    };
    let pointer = response.interact_pointer_pos();
    if let Some(pointer) = pointer
        && (response.dragged() || response.drag_stopped() || response.clicked())
    {
        fraction = fraction_at(pointer.x);
    }
    if duration > 0.0 && (response.drag_stopped() || response.clicked()) {
        player.seek(f64::from(fraction) * duration);
    }
    if let Some(hover) = response.hover_pos()
        && duration > 0.0
    {
        let at = f64::from(fraction_at(hover.x)) * duration;
        response.clone().on_hover_text_at_pointer(time_label(at));
    }
    paint_slider(ui, rect, fraction, response.hovered() || response.dragged());
}

fn volume_slider(ui: &mut Ui, rect: Rect, player: &mut Player) -> Option<f32> {
    let response = ui.interact(
        rect,
        egui::Id::unique("video-volume"),
        Sense::click_and_drag(),
    );
    let mut changed = None;
    if let Some(pointer) = response.interact_pointer_pos()
        && (response.dragged() || response.clicked())
    {
        let volume = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        player.set_volume(volume);
        changed = Some(volume);
    }
    paint_slider(
        ui,
        rect,
        player.volume(),
        response.hovered() || response.dragged(),
    );
    changed
}

fn paint_slider(ui: &Ui, rect: Rect, fraction: f32, active: bool) {
    let y = rect.center().y;
    let track = Rect::from_min_max(pos2(rect.left(), y - 2.0), pos2(rect.right(), y + 2.0));
    ui.painter()
        .rect_filled(track, 2.0, Color32::from_white_alpha(60));
    let x = rect.left() + rect.width() * fraction.clamp(0.0, 1.0);
    let filled = Rect::from_min_max(track.min, pos2(x, track.bottom()));
    ui.painter().rect_filled(filled, 2.0, theme::ACCENT);
    ui.painter()
        .circle_filled(pos2(x, y), if active { 7.0 } else { 5.0 }, theme::ACCENT);
}
