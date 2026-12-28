//! Calls on screen: the call buttons in the chat header (voice and video), the ringing card, and
//! the call card (who is in it, who is talking, a volume each, their picture and ours, mute, the
//! camera, screen sharing, hang up).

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
/// The self-preview's width over the other side's picture.
const INSET_WIDTH: f32 = 88.0;

/// The video and voice call buttons at the right end of the chat header.
/// How many call buttons the chat's header has (none where calls are not possible).
pub fn header_buttons(app: &App, chat: &Chat) -> usize {
    if !matches!(chat.kind, ChatKind::Direct | ChatKind::Group) || app.is_me(&chat.id) {
        0
    } else if cfg!(windows) {
        2
    } else {
        1
    }
}

/// The call buttons at the header's right (the chat's header covers the title under them, see
/// [`cover_title`]).
pub fn header_button(app: &mut App, ui: &mut Ui, chat: &Chat, header: Rect) {
    if header_buttons(app, chat) == 0 {
        return;
    }
    let group = chat.kind == ChatKind::Group;
    let busy = app.call.is_some();
    let y = header.center().y;
    // Buttons from the right: voice, then (with a camera to send) video.
    let mut buttons = vec![(
        glyph::PHONE,
        if group {
            t!("Group voice call")
        } else {
            t!("Voice call")
        },
        false,
    )];
    if cfg!(windows) {
        buttons.push((
            glyph::VIDEO,
            if group {
                t!("Group video call")
            } else {
                t!("Video call")
            },
            true,
        ));
    }
    for (index, (icon, tip, video)) in buttons.into_iter().enumerate() {
        let rect = Rect::from_center_size(
            pos2(header.right() - 30.0 - 40.0 * index as f32, y),
            vec2(36.0, 36.0),
        );
        let tip = if busy { t!("You are on a call") } else { tip };
        let response = ui
            .interact(
                rect,
                ui.scope_id().with(("call-button", video)),
                Sense::click(),
            )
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
            icon,
            theme::icon(if video { 19.0 } else { 18.0 }),
            color,
        );
        if response.clicked() && !busy {
            place(app, chat, video);
        }
    }
}

fn place(app: &mut App, chat: &Chat, video: bool) {
    app.send(Command::Call(CallCommand::Start {
        chat: chat.id.clone(),
        group: chat.kind == ChatKind::Group,
        video,
    }));
    app.call_placed(chat, video);
}

/// The calls of a chat's header, in a person's menu.
pub fn menu_entries(app: &mut App, ui: &mut Ui, chat: &Chat) {
    for video in [false, true].into_iter().take(header_buttons(app, chat)) {
        let label = if video {
            t!("Video call")
        } else {
            t!("Voice call")
        };
        let button = egui::Button::new(label);
        if ui.add_enabled(app.call.is_none(), button).clicked() {
            place(app, chat, video);
            ui.close();
        }
    }
}

/// A long chat title runs under the call buttons: fade it out before them.
/// It covers the title from `left` on.
pub fn cover_title(ui: &Ui, header: Rect, left: f32) {
    // Above the header's bottom line, which stays.
    let (top, bottom) = (header.top(), header.bottom() - 1.0);
    let fade = 24.0;
    let solid = Rect::from_min_max(pos2(left, top), pos2(header.right(), bottom));
    ui.painter().rect_filled(solid, 0.0, theme::BAR);
    let mut mesh = egui::Mesh::default();
    let clear = Color32::TRANSPARENT;
    mesh.colored_vertex(pos2(left - fade, top), clear);
    mesh.colored_vertex(pos2(left, top), theme::BAR);
    mesh.colored_vertex(pos2(left, bottom), theme::BAR);
    mesh.colored_vertex(pos2(left - fade, bottom), clear);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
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
    let subtitle = match (group, video, &caller) {
        (true, true, Some(caller)) => {
            t!(
                "Group video call from {name}",
                name = app.person_name(caller)
            )
        }
        (true, false, Some(caller)) => t!("Group call from {name}", name = app.person_name(caller)),
        (true, true, None) => t!("Group video call").to_owned(),
        (true, false, None) => t!("Group call").to_owned(),
        (false, true, _) => t!("Incoming video call").to_owned(),
        (false, false, _) => t!("Incoming voice call").to_owned(),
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
                    // A video call can be answered with the camera on, or with voice only.
                    let with_video = video && cfg!(windows);
                    let (count, gap) = if with_video { (3.0, 36.0) } else { (2.0, 60.0) };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_space((CARD_WIDTH - count * 56.0 - (count - 1.0) * gap) / 2.0);
                        if round_button(ui, glyph::HANG_UP, theme::RED, t!("Decline")).clicked() {
                            answer = Some(Answer::Decline);
                        }
                        ui.add_space(gap);
                        let voice = if with_video {
                            t!("Answer without video")
                        } else {
                            t!("Answer")
                        };
                        if round_button(ui, glyph::PHONE, theme::ACCENT, voice).clicked() {
                            answer = Some(Answer::Voice);
                        }
                        if with_video {
                            ui.add_space(gap);
                            if round_button(
                                ui,
                                glyph::VIDEO,
                                theme::ACCENT,
                                t!("Answer with video"),
                            )
                            .clicked()
                            {
                                answer = Some(Answer::Video);
                            }
                        }
                    });
                });
            });
        });
    match answer {
        Some(Answer::Voice | Answer::Video) => {
            let video = answer == Some(Answer::Video);
            app.send(Command::Call(CallCommand::Accept { video }));
            if let Some(call) = app.call.as_mut() {
                call.phase = CallPhase::Connecting;
            }
        }
        Some(Answer::Decline) => {
            app.send(Command::Call(CallCommand::Decline));
            app.call = None;
        }
        None => {}
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Decline,
    Voice,
    Video,
}

fn card(app: &mut App, ctx: &egui::Context) {
    #[cfg(windows)]
    update_pictures(app, ctx);
    let Some(call) = app.call.as_ref() else {
        return;
    };
    let chat = call.chat.clone();
    let title = app.chat_title_for(&chat);
    let status = match call.phase {
        CallPhase::Calling => t!("Calling…").to_owned(),
        CallPhase::Connecting | CallPhase::Ringing => t!("Connecting…").to_owned(),
        CallPhase::Live => {
            let seconds = call.since.map_or(0, |since| since.elapsed().as_secs());
            let time = clock(seconds as u32);
            if call.sharing {
                t!("{time} · Sharing your screen", time = time)
            } else {
                time
            }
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
    let camera = call.camera;
    let picture = call.picture.as_ref().map(|(_, texture)| texture.clone());
    // Our own picture, while the camera is on.
    let own = call
        .own_picture
        .as_ref()
        .filter(|_| camera)
        .map(|(_, texture)| texture.clone());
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
                        .on_hover_text(t!("Show bigger"));
                    if response.clicked() {
                        toggle_big = true;
                    }
                    if let Some(own) = &own {
                        inset(ui, response.rect, own, INSET_WIDTH);
                    }
                } else if let Some(own) = &own {
                    // Nothing from the other side yet: our camera fills the picture.
                    ui.add_space(8.0);
                    let size = own.resolution_vec2();
                    let height = (CARD_WIDTH * size.y / size.x.max(1.0)).min(200.0);
                    let (rect, _) =
                        ui.allocate_exact_size(vec2(CARD_WIDTH, height), Sense::hover());
                    mirrored(own, 8.0).paint_at(ui, rect);
                }
                ui.add_space(10.0);
                if people.is_empty() {
                    ui.label(
                        egui::RichText::new(t!("Waiting for others to join…"))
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
                                .on_hover_text(t!(
                                    "Volume {percent}%",
                                    percent = format!("{:.0}", volume * 100.0)
                                ));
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
                    let mic = if muted { t!("Unmute") } else { t!("Mute") };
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
                    camera_button(ui, camera, &mut action);
                    share_button(ui, sharing, &mut action);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if round_button(ui, glyph::HANG_UP, theme::RED, t!("Hang up")).clicked() {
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
        t!("Stop sharing")
    } else {
        t!("Share your screen")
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
            let label = t!(
                "Screen {number} · {width}×{height}",
                number = screen.number,
                width = screen.width,
                height = screen.height
            );
            if ui.button(label).clicked() {
                *action = Some(CallCommand::Share(Some(index)));
            }
        }
    });
}

/// Screen sharing captures with Desktop Duplication and encodes with Media Foundation, which
/// only Windows has: the button shows, faint, and says so.
#[cfg(not(windows))]
fn share_button(ui: &mut Ui, _: bool, _: &mut Option<CallCommand>) {
    unavailable_button(ui, glyph::SCREEN, t!("Screen sharing needs Windows."));
}

#[cfg(windows)]
fn camera_button(ui: &mut Ui, on: bool, action: &mut Option<CallCommand>) {
    let (fill, tip) = if on {
        (theme::ACCENT, t!("Turn off camera"))
    } else {
        (theme::INPUT, t!("Turn on camera"))
    };
    if round_button(ui, glyph::VIDEO, fill, tip).clicked() {
        *action = Some(CallCommand::Camera(!on));
    }
}

/// The camera is read and encoded with Media Foundation, which only Windows has.
#[cfg(not(windows))]
fn camera_button(ui: &mut Ui, _: bool, _: &mut Option<CallCommand>) {
    unavailable_button(ui, glyph::VIDEO, t!("The camera needs Windows."));
}

/// A call button that cannot work on this system: faint, not clickable, the reason on hover.
#[cfg(not(windows))]
fn unavailable_button(ui: &mut Ui, glyph: &str, why: &str) {
    let (rect, response) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), 26.0, theme::INPUT.gamma_multiply(0.6));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon(20.0),
        theme::FAINT,
    );
    response.on_hover_text(why);
}

/// Our camera as we see it: mirrored, like a mirror.
fn mirrored(texture: &egui::TextureHandle, corner: f32) -> egui::Image<'_> {
    egui::Image::new(texture)
        .uv(Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0)))
        .corner_radius(corner)
}

/// Our camera, small, in the bottom right corner of the other side's picture at `over`.
fn inset(ui: &Ui, over: Rect, own: &egui::TextureHandle, width: f32) {
    let size = own.resolution_vec2();
    let height = width * size.y / size.x.max(1.0);
    let margin = 8.0;
    let rect = Rect::from_min_size(
        over.right_bottom() - vec2(width + margin, height + margin),
        vec2(width, height),
    );
    ui.painter().rect_filled(rect.expand(1.5), 7.5, theme::BAR);
    mirrored(own, 6.0).paint_at(ui, rect);
}

/// The other side's picture, large, over the chat; a click closes it.
fn big_picture(app: &mut App, ctx: &egui::Context) {
    let Some(call) = app.call.as_ref() else {
        return;
    };
    let (true, Some((_, texture))) = (call.big_picture, call.picture.as_ref()) else {
        return;
    };
    let texture = texture.clone();
    let own = call
        .own_picture
        .as_ref()
        .filter(|_| call.camera)
        .map(|(_, texture)| texture.clone());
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
            if let Some(own) = &own {
                inset(
                    ui,
                    response.rect,
                    own,
                    (response.rect.width() * 0.22).max(120.0),
                );
            }
        });
    if close && let Some(call) = app.call.as_mut() {
        call.big_picture = false;
    }
}

/// Uploads the newest pictures (the other side's, and our camera's) when they changed.
#[cfg(windows)]
fn update_pictures(app: &mut App, ctx: &egui::Context) {
    let Some(call) = app.call.as_mut() else {
        return;
    };
    if let Some(frames) = &call.frames {
        upload(ctx, frames, &mut call.picture, "call-picture");
    }
    if let Some(frames) = &call.own_frames {
        upload(ctx, frames, &mut call.own_picture, "call-own-picture");
    }
}

/// Puts the newest picture in `frames` into `slot`'s texture, unless it is there already.
#[cfg(windows)]
fn upload(
    ctx: &egui::Context,
    frames: &crate::video::call::PeerFrames,
    slot: &mut Option<(u64, egui::TextureHandle)>,
    name: &str,
) {
    let serial = frames.serial();
    if slot.as_ref().is_some_and(|(seen, _)| *seen == serial) {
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
    match slot {
        Some((seen, texture)) => {
            texture.set(image, egui::TextureOptions::LINEAR);
            *seen = serial;
        }
        None => {
            let texture = ctx.load_texture(name, image, egui::TextureOptions::LINEAR);
            *slot = Some((serial, texture));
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
