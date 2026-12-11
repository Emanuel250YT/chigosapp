//! Calls on screen: the call button in the chat header, the ringing card, and the call card
//! (who is in it, who is talking, a volume each, mute, screen sharing, hang up).

use std::time::Duration;

use egui::{Align2, Color32, FontId, Frame, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, CallPhase};
use crate::call::CallCommand;
use crate::call::mixer::MAX_VOLUME;
use crate::model::{Chat, ChatKind, clock};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::avatar;

const CARD_WIDTH: f32 = 300.0;

/// The phone button at the right end of the chat header.
pub fn header_button(app: &mut App, ui: &mut Ui, chat: &Chat, header: Rect) {
    if !matches!(chat.kind, ChatKind::Direct | ChatKind::Group) || app.is_me(&chat.id) {
        return;
    }
    let rect = Rect::from_center_size(
        pos2(header.right() - 30.0, header.center().y),
        vec2(36.0, 36.0),
    );
    let busy = app.call.is_some();
    let tip = if busy {
        "You are on a call"
    } else if chat.kind == ChatKind::Group {
        "Group voice call"
    } else {
        "Voice call"
    };
    let response = ui
        .interact(rect, ui.scope_id().with("call-button"), Sense::click())
        .on_hover_text(tip);
    let color = if busy {
        theme::FAINT
    } else if response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph::PHONE,
        theme::icon(18.0),
        color,
    );
    if response.clicked() && !busy {
        app.send(Command::Call(CallCommand::Start {
            chat: chat.id.clone(),
            group: chat.kind == ChatKind::Group,
        }));
        app.call_placed(chat);
    }
}

/// The ringing card or the call card, over everything else.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(phase) = app.call.as_ref().map(|c| c.phase) else {
        return;
    };
    // The timer and the talking rings move.
    ctx.request_repaint_after(Duration::from_millis(150));
    if phase == CallPhase::Ringing {
        ringing(app, ctx);
    } else {
        card(app, ctx);
        big_picture(app, ctx);
    }
}

fn ringing(app: &mut App, ctx: &egui::Context) {
    let Some(call) = app.call.as_ref() else {
        return;
    };
    let (chat, caller, group, video) = (
        call.chat.clone(),
        call.caller.clone(),
        call.group,
        call.video,
    );
    let title = app.chat_title_for(&chat);
    let subtitle = match (group, video) {
        (true, _) => match &caller {
            Some(caller) => format!("Group call from {}", app.person_name(caller)),
            None => "Group call".to_owned(),
        },
        (false, true) => "Incoming video call".to_owned(),
        (false, false) => "Incoming voice call".to_owned(),
    };
    let mut answer = None;
    egui::Area::new(egui::Id::unique("call-ringing"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 72.0))
        .show(ctx, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_width(CARD_WIDTH);
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                    avatar(app, ui, rect, &chat, &title);
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(&title)
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.label(egui::RichText::new(subtitle).size(13.0).color(theme::MUTED));
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        ui.add_space((CARD_WIDTH - 2.0 * 56.0 - 60.0) / 2.0);
                        if round_button(ui, glyph::HANG_UP, theme::RED, "Decline").clicked() {
                            answer = Some(false);
                        }
                        ui.add_space(60.0);
                        if round_button(ui, glyph::PHONE, theme::ACCENT, "Answer").clicked() {
                            answer = Some(true);
                        }
                    });
                });
            });
        });
    match answer {
        Some(true) => {
            app.send(Command::Call(CallCommand::Accept));
            if let Some(call) = app.call.as_mut() {
                call.phase = CallPhase::Connecting;
            }
        }
        Some(false) => {
            app.send(Command::Call(CallCommand::Decline));
            app.call = None;
        }
        None => {}
    }
}

fn card(app: &mut App, ctx: &egui::Context) {
    #[cfg(windows)]
    update_picture(app, ctx);
    let Some(call) = app.call.as_ref() else {
        return;
    };
    let chat = call.chat.clone();
    let title = app.chat_title_for(&chat);
    let status = match call.phase {
        CallPhase::Calling => "Calling…".to_owned(),
        CallPhase::Connecting | CallPhase::Ringing => "Connecting…".to_owned(),
        CallPhase::Live => {
            let seconds = call.since.map_or(0, |since| since.elapsed().as_secs());
            let mut text = clock(seconds as u32);
            if call.sharing {
                text.push_str(" · Sharing your screen");
            }
            text
        }
    };
    // (voice key, name)
    let people: Vec<(String, String)> = if call.group {
        // Only who is in the call: the rest of the group is still ringing or never answered.
        call.participants
            .iter()
            .filter(|p| p.state == "connected")
            .filter(|p| !app.is_me(&p.jid) && !p.pn.as_deref().is_some_and(|pn| app.is_me(pn)))
            .map(|p| {
                let name = app.person_name(p.pn.as_deref().unwrap_or(&p.jid));
                (p.jid.clone(), name)
            })
            .collect()
    } else {
        vec![(chat.clone(), title.clone())]
    };
    let mixer = call.mixer.clone();
    let muted = call.muted;
    let sharing = call.sharing;
    let picture = call.picture.as_ref().map(|(_, texture)| texture.clone());
    let peer_muted = call.peer_muted.clone();
    let group = call.group;
    let mut action: Option<CallCommand> = None;
    let mut toggle_big = false;
    egui::Area::new(egui::Id::unique("call-card"))
        .order(egui::Order::Foreground)
        .anchor(Align2::RIGHT_TOP, vec2(-16.0, 72.0))
        .show(ctx, |ui| {
            card_frame().show(ui, |ui| {
                ui.set_width(CARD_WIDTH);
                ui.label(
                    egui::RichText::new(&title)
                        .font(theme::bold(15.0))
                        .color(theme::BRIGHT),
                );
                ui.label(egui::RichText::new(status).size(12.5).color(theme::MUTED));
                if let Some(texture) = &picture {
                    ui.add_space(8.0);
                    let size = texture.resolution_vec2();
                    let height = CARD_WIDTH * size.y / size.x.max(1.0);
                    let response = ui
                        .add(
                            egui::Image::new(texture)
                                .fit_to_exact_size(vec2(CARD_WIDTH, height.min(240.0)))
                                .corner_radius(8.0)
                                .sense(Sense::click()),
                        )
                        .on_hover_text("Show bigger");
                    if response.clicked() {
                        toggle_big = true;
                    }
                }
                ui.add_space(10.0);
                if people.is_empty() {
                    ui.label(
                        egui::RichText::new("Waiting for others to join…")
                            .size(13.0)
                            .color(theme::MUTED),
                    );
                }
                // Volume sliders as wide as the card allows.
                ui.spacing_mut().slider_width = CARD_WIDTH - 48.0;
                for (voice, name) in &people {
                    let talking = mixer.as_ref().is_some_and(|m| m.speaking(voice));
                    let mut volume = mixer.as_ref().map_or(1.0, |m| m.volume(voice));
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
                        avatar(app, ui, rect.shrink(2.0), voice, name);
                        if talking {
                            ui.painter().circle_stroke(
                                rect.center(),
                                16.0,
                                Stroke::new(2.0, theme::ACCENT),
                            );
                        }
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(name).size(13.5).color(theme::TEXT));
                                if peer_muted.contains(voice) {
                                    muted_mic(ui, 12.0, theme::MUTED);
                                }
                            });
                            let slider = ui
                                .add(
                                    egui::Slider::new(&mut volume, 0.0..=MAX_VOLUME)
                                        .show_value(false),
                                )
                                .on_hover_text(format!("Volume {:.0}%", volume * 100.0));
                            if slider.changed() {
                                if let Some(mixer) = &mixer {
                                    mixer.set_volume(voice, volume);
                                }
                                action = Some(CallCommand::Volume {
                                    voice: voice.clone(),
                                    volume,
                                });
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
                if group {
                    ui.add_space(2.0);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let mic = if muted { "Unmute" } else { "Mute" };
                    let response = round_button(ui, glyph::MIC, theme::INPUT, mic);
                    if muted {
                        let r = response.rect;
                        ui.painter().line_segment(
                            [r.center() + vec2(-9.0, -9.0), r.center() + vec2(9.0, 9.0)],
                            Stroke::new(2.0, theme::RED),
                        );
                    }
                    if response.clicked() {
                        action = Some(CallCommand::Mute(!muted));
                    }
                    share_button(ui, sharing, &mut action);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if round_button(ui, glyph::HANG_UP, theme::RED, "Hang up").clicked() {
                            action = Some(CallCommand::Hangup);
                        }
                    });
                });
            });
        });
    if toggle_big && let Some(call) = app.call.as_mut() {
        call.big_picture = !call.big_picture;
    }
    if let Some(action) = action {
        if let (CallCommand::Mute(muted), Some(call)) = (&action, app.call.as_mut()) {
            call.muted = *muted;
        }
        app.send(Command::Call(action));
    }
}

#[cfg(windows)]
fn share_button(ui: &mut Ui, sharing: bool, action: &mut Option<CallCommand>) {
    let tip = if sharing {
        "Stop sharing"
    } else {
        "Share your screen"
    };
    let fill = if sharing { theme::ACCENT } else { theme::INPUT };
    let response = round_button(ui, glyph::SCREEN, fill, tip);
    if sharing {
        if response.clicked() {
            *action = Some(CallCommand::Share(None));
        }
        return;
    }
    let screens = crate::video::capture::monitors();
    if screens.len() == 1 {
        if response.clicked() {
            *action = Some(CallCommand::Share(Some(0)));
        }
        return;
    }
    egui::Popup::menu(&response).show(|ui| {
        for (index, screen) in screens.iter().enumerate() {
            let label = format!("{} · {}×{}", screen.name, screen.width, screen.height);
            if ui.button(label).clicked() {
                *action = Some(CallCommand::Share(Some(index)));
            }
        }
    });
}

#[cfg(not(windows))]
fn share_button(_: &mut Ui, _: bool, _: &mut Option<CallCommand>) {}

/// The other side's picture, large, over the chat; a click closes it.
fn big_picture(app: &mut App, ctx: &egui::Context) {
    let Some(call) = app.call.as_ref() else {
        return;
    };
    let (true, Some((_, texture))) = (call.big_picture, call.picture.as_ref()) else {
        return;
    };
    let texture = texture.clone();
    let screen = ctx.content_rect();
    let size = texture.resolution_vec2();
    let scale = (screen.width() * 0.8 / size.x).min(screen.height() * 0.8 / size.y);
    let mut close = false;
    egui::Area::new(egui::Id::unique("call-picture"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            let response = ui.add(
                egui::Image::new(&texture)
                    .fit_to_exact_size(size * scale)
                    .corner_radius(8.0)
                    .sense(Sense::click()),
            );
            if response.clicked() {
                close = true;
            }
        });
    if close && let Some(call) = app.call.as_mut() {
        call.big_picture = false;
    }
}

/// Uploads the newest picture from the other side when it changed.
#[cfg(windows)]
fn update_picture(app: &mut App, ctx: &egui::Context) {
    let Some(call) = app.call.as_mut() else {
        return;
    };
    let Some(frames) = &call.frames else {
        return;
    };
    let serial = frames.serial();
    if call
        .picture
        .as_ref()
        .is_some_and(|(seen, _)| *seen == serial)
    {
        return;
    }
    let Some((_, frame)) = frames.all().into_iter().max_by_key(|(_, f)| f.serial) else {
        return;
    };
    let (width, height) = (frame.width as usize, frame.height as usize);
    if width == 0 || height == 0 || frame.rgba.len() != width * height * 4 {
        return;
    }
    let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &frame.rgba);
    match &mut call.picture {
        Some((seen, texture)) => {
            texture.set(image, egui::TextureOptions::LINEAR);
            *seen = serial;
        }
        None => {
            let texture = ctx.load_texture("call-picture", image, egui::TextureOptions::LINEAR);
            call.picture = Some((serial, texture));
        }
    }
}

fn card_frame() -> Frame {
    Frame::new()
        .fill(theme::BAR)
        .corner_radius(14.0)
        .stroke(Stroke::new(1.0, theme::LINE))
        .inner_margin(16.0)
        .shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(120),
        })
}

/// A round button with a glyph; `fill` is its colour.
fn round_button(ui: &mut Ui, glyph: &str, fill: Color32, tip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::click());
    let fill = if response.hovered() {
        fill.gamma_multiply(1.15)
    } else {
        fill
    };
    ui.painter().circle_filled(rect.center(), 26.0, fill);
    let color = if fill == theme::INPUT {
        theme::BRIGHT
    } else {
        Color32::WHITE
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon(20.0),
        color,
    );
    response.on_hover_text(tip)
}

/// A small microphone with a slash: that person muted themselves.
fn muted_mic(ui: &mut Ui, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size + 4.0, size + 4.0), Sense::hover());
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph::MIC,
        FontId::new(size, egui::FontFamily::Name(theme::ICONS.into())),
        color,
    );
    ui.painter().line_segment(
        [
            rect.center() + vec2(-size / 2.0, -size / 2.0),
            rect.center() + vec2(size / 2.0, size / 2.0),
        ],
        Stroke::new(1.5, color),
    );
}
