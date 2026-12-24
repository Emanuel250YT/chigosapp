//! Status updates on screen: the button in the chat list's header, the Status pane shown in place
//! of the chat list, and the full-window viewer with its segmented progress bars.

use std::f32::consts::{PI, TAU};

use egui::text::LayoutJob;
use egui::{Align, Align2, Color32, FontId, Key, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Media};
use crate::paths;
use crate::playback::picture;
use crate::status::{self as story, Group, Kind, Step, Update};
use crate::theme::{self, glyph};
use crate::ui::chat::picture_size;
use crate::ui::starred::menu_button;
use crate::ui::{avatar, bytes_uri, icon_button, paint_text};

/// The viewer's background.
const DARK: Color32 = Color32::from_rgb(11, 13, 16);
/// A text status's background when it names none: WhatsApp's default teal.
const TEXT_BACKGROUND: Color32 = Color32::from_rgb(0x00, 0x80, 0x69);

/// WhatsApp's status mark: a ring, its last quarter dashed, around a dot.
pub fn mark(painter: &egui::Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    arc(painter, center, 8.5, -PI / 2.0, PI, stroke);
    for step in 0..3 {
        let from = PI + step as f32 * (PI / 6.0) + 0.12;
        arc(painter, center, 8.5, from, from + PI / 6.0 - 0.24, stroke);
    }
    painter.circle_filled(center, 3.6, color);
}

/// An arc of a circle from angle `from` to `to` (radians, clockwise from three o'clock).
fn arc(painter: &egui::Painter, center: Pos2, radius: f32, from: f32, to: f32, stroke: Stroke) {
    let steps = (((to - from).abs() / TAU) * 64.0).ceil().max(2.0) as usize;
    let points: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let angle = from + (to - from) * i as f32 / steps as f32;
            center + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(egui::Shape::line(points, stroke));
}

/// The ring around a person's picture: one arc per status (oldest first, clockwise from the
/// top), green while unseen, grey once seen.
pub fn ring(painter: &egui::Painter, center: Pos2, radius: f32, unseen: &[bool]) {
    let count = unseen.len().max(1);
    let gap = if count > 1 {
        (0.22f32).min(TAU / count as f32 / 3.0)
    } else {
        0.0
    };
    let each = TAU / count as f32;
    for (i, unseen) in unseen.iter().enumerate() {
        let from = -PI / 2.0 + i as f32 * each + gap / 2.0;
        let color = if *unseen { theme::ACCENT } else { theme::FAINT };
        arc(
            painter,
            center,
            radius,
            from,
            from + each - gap,
            Stroke::new(2.2, color),
        );
    }
}

// ---- Pane ----------------------------------------------------------------------------------

/// The Status pane, in place of the chat list: my status, recent updates, viewed updates.
pub fn pane(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );
    let (bar, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
    if icon_button(&mut button_ui, glyph::BACK, t!("Back"), 34.0).clicked() {
        app.close_status_pane();
    }
    ui.painter().text(
        pos2(bar.left() + 62.0, bar.center().y),
        Align2::LEFT_CENTER,
        t!("Status"),
        theme::bold(17.0),
        theme::BRIGHT,
    );

    let now = paths::now_secs();
    let sections = story::sections(&app.statuses.updates, now);
    let mut open = None;
    let mut mute = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(mine) = &sections.mine {
                heading(ui, t!("My status"));
                if row(app, ui, mine, t!("My status"), now).clicked() {
                    open = Some(mine.sender.clone());
                }
            }
            for (title, groups, muted) in [
                (t!("Recent updates"), &sections.recent, false),
                (t!("Viewed updates"), &sections.viewed, false),
                (t!("Muted updates"), &sections.muted, true),
            ] {
                if groups.is_empty() {
                    continue;
                }
                heading(ui, title);
                for group in groups {
                    let name = app.person_name(&group.sender);
                    let response = row(app, ui, group, &name, now);
                    if response.clicked() {
                        open = Some(group.sender.clone());
                    }
                    // Right-click: mute or unmute their updates, as on the phone.
                    response.context_menu(|ui| {
                        let label = if muted { t!("Unmute") } else { t!("Mute") };
                        if menu_button(ui, glyph::MUTE, label, None).clicked() {
                            mute = Some((group.sender.clone(), !muted));
                            ui.close();
                        }
                    });
                }
            }
            if sections.mine.is_none()
                && sections.recent.is_empty()
                && sections.viewed.is_empty()
                && sections.muted.is_empty()
            {
                empty(ui);
            }
            ui.add_space(12.0);
        });
    if let Some(sender) = open {
        app.open_status(&sender);
    }
    if let Some((sender, muted)) = mute {
        app.mute_status_updates(&sender, muted);
    }
}

fn heading(ui: &mut Ui, title: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 20.0, rect.bottom() - 12.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.5),
        theme::ACCENT,
    );
}

/// One person's row: their picture in its ring, their name and how long ago they posted.
fn row(app: &mut App, ui: &mut Ui, group: &Group, name: &str, now: i64) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let center = pos2(rect.left() + 38.0, rect.center().y);
    let unseen: Vec<bool> = group
        .updates
        .iter()
        .map(|u| u.unviewed() && !u.muted)
        .collect();
    ring(ui.painter(), center, 26.0, &unseen);
    avatar(
        app,
        ui,
        Rect::from_center_size(center, vec2(44.0, 44.0)),
        &group.sender,
        &initials_of(app, &group.sender, name),
    );
    let left = rect.left() + 76.0;
    let width = rect.right() - 16.0 - left;
    paint_text(
        ui,
        pos2(left, rect.center().y - 10.0),
        name,
        theme::bold(15.5),
        theme::BRIGHT,
        width,
    );
    let mut detail = story::ago(group.newest(), now);
    let count = group.updates.len();
    if count > 1 {
        detail = tn!(
            "{ago} · {n} update|{ago} · {n} updates",
            n = count,
            ago = detail
        );
    }
    paint_text(
        ui,
        pos2(left, rect.center().y + 12.0),
        &detail,
        FontId::proportional(13.0),
        theme::MUTED,
        width,
    );
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    response
}

/// The name a picture's initials come from: ours for "My status", else the person's.
fn initials_of(app: &App, sender: &str, name: &str) -> String {
    if app.is_me(sender) && !app.my_name.is_empty() {
        app.my_name.clone()
    } else {
        name.to_owned()
    }
}

fn empty(ui: &mut Ui) {
    ui.add_space(80.0);
    ui.vertical_centered(|ui| {
        ui.label(
            egui::RichText::new(t!("No status updates"))
                .font(theme::bold(16.0))
                .color(theme::TEXT),
        );
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(t!("Updates from your contacts show here for 24 hours."))
                .size(13.0)
                .color(theme::MUTED),
        );
    });
}

// ---- Viewer --------------------------------------------------------------------------------

/// The reply field's id: its focus says whether keys go to it.
const REPLY_FIELD: &str = "status-reply";
/// The height of the reply bar at the foot of someone else's status.
const REPLY_BAR: f32 = 76.0;
/// Room at each side of the window for the arrows to the previous and next person.
const ARROWS: f32 = 76.0;
/// Glyphs of Segoe Fluent Icons used only here.
const CHEVRON_LEFT: &str = "\u{E76B}";
const HEART: &str = "\u{EB51}";
const HEART_FILLED: &str = "\u{EB52}";
/// What the reply field's emoji button offers.
const EMOJI: [&str; 24] = [
    "😀", "😂", "🤣", "😊", "😍", "🥰", "😘", "😎", "😉", "😅", "🤔", "😮", "😢", "😭", "😡", "😴",
    "👍", "🙏", "👏", "🙌", "💪", "🔥", "🎉", "💯",
];
/// How long a reaction just sent shows big.
const BURST: f32 = 0.9;

fn reply_field() -> egui::Id {
    egui::Id::unique(REPLY_FIELD)
}

/// Takes this frame's keys while the viewer is open: Space, the arrows and Esc drive it, and
/// nothing reaches the chat behind it (its message box, Ctrl+V). While the reply field has the
/// keyboard, keys and text go to it, but for Esc (which leaves it) and Ctrl+V (which pastes
/// text only, never a file for the chat behind). Runs before anything else sees the input.
pub fn take_keys(app: &mut App, raw: &mut egui::RawInput) {
    if app.statuses.viewer.is_none() {
        return;
    }
    let typing = app.statuses.typing;
    let keys = &mut app.statuses.keys;
    let mut paste = false;
    raw.events.retain(|event| match event {
        egui::Event::Key {
            key,
            pressed,
            repeat,
            modifiers,
            ..
        } => {
            if typing {
                if *key == Key::Escape {
                    if *pressed && !*repeat {
                        keys.push(Key::Escape);
                    }
                    return false;
                }
                if *key == Key::V && modifiers.ctrl && !modifiers.shift && !modifiers.alt {
                    paste |= *pressed;
                    return false;
                }
                return true;
            }
            if *pressed
                && !*repeat
                && matches!(
                    key,
                    Key::ArrowLeft | Key::ArrowRight | Key::Space | Key::Escape
                )
            {
                keys.push(*key);
            }
            false
        }
        egui::Event::Text(_)
        | egui::Event::Paste(_)
        | egui::Event::Copy
        | egui::Event::Cut
        | egui::Event::Ime(_) => typing,
        _ => true,
    });
    if paste && let Some(text) = crate::clipboard::text() {
        raw.events.push(egui::Event::Paste(text));
    }
}

/// What the viewer was asked to do this frame.
#[derive(Default)]
struct Asked {
    next: bool,
    previous: bool,
    pause: bool,
    close: bool,
    /// On to the next person's updates (`true`) or the previous person's.
    person: Option<bool>,
    /// The video's sound on or off.
    sound: bool,
    /// Mute (`true`) or unmute the poster's updates.
    mute_poster: Option<bool>,
    open_chat: bool,
    reply: bool,
    react: Option<&'static str>,
    /// Out of the reply field.
    leave_field: bool,
}

/// The full-window viewer, over everything, while a status is open.
pub fn viewer(app: &mut App, ctx: &egui::Context) {
    let Some(mut viewer) = app.statuses.viewer.clone() else {
        app.statuses.keys.clear();
        app.statuses.typing = false;
        return;
    };
    let now = paths::now_secs();
    let typing = app.statuses.typing;
    let mut asked = Asked::default();
    for key in std::mem::take(&mut app.statuses.keys) {
        match key {
            Key::ArrowRight => asked.next = true,
            Key::ArrowLeft => asked.previous = true,
            Key::Space => asked.pause = true,
            Key::Escape if typing => asked.leave_field = true,
            Key::Escape => asked.close = true,
            _ => {}
        }
    }
    // A status taken back or expired while open is skipped.
    let current = viewer
        .current()
        .and_then(|id| app.statuses.updates.iter().find(|u| u.id == id))
        .filter(|u| u.live(now))
        .cloned();
    let Some(update) = current else {
        if viewer.next(&app.statuses.updates, now) == Step::Close {
            app.close_status_viewer();
        } else {
            app.statuses.viewer = Some(viewer);
            ctx.request_repaint();
        }
        return;
    };
    // The one shown and the one after it are downloaded; nothing else.
    app.download_status(&update.id);
    if let Some(ahead) = viewer.ahead(&app.statuses.updates, now) {
        app.download_status(&ahead);
    }
    let media = app.statuses.media.get(&update.id).cloned();
    let name = if update.from_me {
        t!("My status").to_owned()
    } else {
        app.person_name(&update.sender)
    };
    let earlier = viewer
        .neighbour(&app.statuses.updates, now, false)
        .is_some();
    let later = viewer.neighbour(&app.statuses.updates, now, true).is_some();
    // Typing a reply holds the status where it is.
    let hold = typing;

    let mut done = false;
    let mut progress = 0.0;
    egui::Area::new(egui::Id::unique("status-viewer"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter().rect_filled(screen, 0.0, DARK);
            // A click on the left half goes back, on the right half forward; while typing, it
            // only leaves the reply field.
            let click = ui.allocate_rect(screen, Sense::click());
            if click.clicked()
                && let Some(at) = click.interact_pointer_pos()
            {
                if typing {
                    asked.leave_field = true;
                } else if at.x < screen.center().x {
                    asked.previous = true;
                } else {
                    asked.next = true;
                }
            }
            let reply_top = if update.from_me {
                screen.bottom()
            } else {
                screen.bottom() - REPLY_BAR
            };
            let column_width = (screen.width() - 2.0 * ARROWS).clamp(240.0, 620.0);
            let column = Rect::from_center_size(
                pos2(screen.center().x, screen.center().y),
                vec2(column_width, screen.height()),
            );
            // The caption goes under the picture: laid out first, so the picture leaves room.
            let caption = update
                .content
                .text
                .as_deref()
                .filter(|_| matches!(update.content.kind, Kind::Image | Kind::Video))
                .map(|caption| caption_galley(ui, &crate::i18n::shown(caption), column));
            let caption_height = caption.as_ref().map_or(0.0, |g| g.size().y + 16.0);
            let stage = Rect::from_min_max(
                pos2(screen.left() + ARROWS, screen.top() + 84.0),
                pos2(
                    screen.right() - ARROWS,
                    (reply_top - 12.0 - caption_height).max(screen.top() + 160.0),
                ),
            );
            let shown = match update.content.kind {
                Kind::Image => show_image(app, ui, &update, media.as_ref(), stage),
                Kind::Video => show_video(
                    app,
                    ui,
                    &update,
                    media.as_ref(),
                    stage,
                    viewer.paused || hold,
                ),
                Kind::Text => {
                    show_text(ui, &update, column.intersect(stage));
                    Shown::Clock
                }
                Kind::Other => {
                    show_other(ui, &update, column.intersect(stage));
                    Shown::Clock
                }
            };
            // Seen once it is on screen: not while it downloads, nor when it cannot be shown.
            if matches!(shown, Shown::Clock | Shown::Video { .. }) {
                app.status_viewed(&update.id);
            }
            if asked.pause {
                viewer.paused = !viewer.paused;
            }
            let dt = ui.input(|i| i.stable_dt).min(0.1);
            let mut sound = false;
            match shown {
                Shown::Clock | Shown::Failed => {
                    let length = update.shown_for();
                    done = viewer.tick(if hold { 0.0 } else { dt }, length);
                    progress = viewer.shown / length;
                    if !viewer.paused && !hold {
                        ctx.request_repaint();
                    }
                }
                Shown::Video {
                    position,
                    length,
                    ended,
                    sound: has_sound,
                } => {
                    done = ended;
                    sound = has_sound;
                    progress = if length > 0.0 { position / length } else { 0.0 };
                }
                Shown::Waiting => {}
            }
            if let Some(galley) = caption {
                ui.painter().galley(
                    pos2(column.center().x, stage.bottom() + 8.0),
                    galley,
                    theme::BRIGHT,
                );
            }
            top(ui, &viewer, &update, &name, progress, column, now, app);
            buttons(app, ui, &viewer, &update, screen, sound, &mut asked);
            let middle = stage.center().y;
            if earlier && arrow(ui, pos2(screen.left() + ARROWS / 2.0, middle), false) {
                asked.person = Some(false);
            }
            if later && arrow(ui, pos2(screen.right() - ARROWS / 2.0, middle), true) {
                asked.person = Some(true);
            }
            if !update.from_me {
                reply_bar(app, ui, &update, column, reply_top, &mut asked);
            }
            burst(app, ui, stage);
        });

    if asked.close {
        app.close_status_viewer();
        return;
    }
    if asked.leave_field {
        ctx.memory_mut(|m| m.surrender_focus(reply_field()));
        app.statuses.typing = false;
    }
    if asked.sound {
        app.playback.volume = if app.playback.volume > 0.0 { 0.0 } else { 1.0 };
    }
    if let Some(muted) = asked.mute_poster {
        app.mute_status_updates(&update.sender, muted);
    }
    if asked.open_chat {
        app.open_poster_chat(ctx, &update.sender);
        return;
    }
    if asked.reply {
        app.reply_to_status(&update.id);
    }
    if let Some(emoji) = asked.react {
        app.react_to_status(&update.id, emoji);
    }
    let before = viewer.current().map(str::to_owned);
    let before_person = viewer.sender.clone();
    let step = if let Some(forward) = asked.person {
        viewer.switch_person(&app.statuses.updates, now, forward);
        Step::Open
    } else if asked.previous {
        viewer.previous();
        Step::Open
    } else if (asked.next || done) && !hold {
        viewer.next(&app.statuses.updates, now)
    } else {
        Step::Open
    };
    if step == Step::Close {
        app.close_status_viewer();
        return;
    }
    if viewer.current().map(str::to_owned) != before || asked.previous {
        // The next one starts from its beginning: a video plays again.
        app.playback.close_viewer();
        viewer.paused = false;
        ctx.request_repaint();
    }
    if viewer.sender != before_person {
        // A reply started to one person is not sent to the next.
        app.statuses.reply.clear();
        app.statuses.reacted = None;
    }
    app.statuses.viewer = Some(viewer);
}

/// The buttons at the top right: close, the menu (others' statuses), pause and a video's
/// sound.
fn buttons(
    app: &App,
    ui: &mut Ui,
    viewer: &story::Viewer,
    update: &Update,
    screen: Rect,
    sound: bool,
    asked: &mut Asked,
) {
    let mut rect = Rect::from_center_size(
        pos2(screen.right() - 36.0, screen.top() + 52.0),
        vec2(40.0, 40.0),
    );
    let mut child = |rect: Rect| ui.new_child(egui::UiBuilder::new().max_rect(rect));
    if icon_button(&mut child(rect), glyph::CLOSE, t!("Close"), 40.0).clicked() {
        asked.close = true;
    }
    if !update.from_me {
        rect = rect.translate(vec2(-46.0, 0.0));
        let response = more_button(&mut child(rect), rect);
        let mut menu = egui::Popup::menu(&response);
        // `--demo-chat status-menu` shows it open.
        let demo_open = egui::Id::unique("demo-status-menu");
        if response
            .ctx
            .data_mut(|d| d.remove_temp::<bool>(demo_open))
            .unwrap_or(false)
        {
            menu = menu.open_memory(egui::SetOpenCommand::Bool(true));
        }
        menu.show(|ui| {
            ui.set_min_width(230.0);
            ui.spacing_mut().button_padding = vec2(12.0, 7.0);
            let label = if update.muted {
                t!("Unmute status updates")
            } else {
                t!("Mute status updates")
            };
            if menu_button(ui, glyph::MUTE, label, None).clicked() {
                asked.mute_poster = Some(!update.muted);
                ui.close();
            }
            if menu_button(ui, glyph::CHATS, t!("Open chat"), None).clicked() {
                asked.open_chat = true;
                ui.close();
            }
        });
    }
    rect = rect.translate(vec2(-46.0, 0.0));
    let (icon, tip) = if viewer.paused {
        (glyph::PLAY, t!("Play"))
    } else {
        (glyph::PAUSE, t!("Pause"))
    };
    if icon_button(&mut child(rect), icon, tip, 40.0).clicked() {
        asked.pause = true;
    }
    if sound {
        rect = rect.translate(vec2(-46.0, 0.0));
        let muted = app.playback.volume <= 0.0;
        let (icon, tip) = if muted {
            (glyph::MUTE, t!("Unmute"))
        } else {
            (glyph::VOLUME, t!("Mute"))
        };
        if icon_button(&mut child(rect), icon, tip, 40.0).clicked() {
            asked.sound = true;
        }
    }
}

/// A round button with three dots stacked: the viewer's menu.
fn more_button(ui: &mut Ui, rect: Rect) -> egui::Response {
    let response = ui
        .allocate_rect(rect, Sense::click())
        .on_hover_text(t!("Menu"));
    let color = if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), rect.width() / 2.0, theme::HOVER);
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    for dy in [-6.0, 0.0, 6.0] {
        ui.painter()
            .circle_filled(rect.center() + vec2(0.0, dy), 2.0, color);
    }
    response
}

/// An arrow at the window's side to the previous or next person; returns whether clicked.
fn arrow(ui: &mut Ui, center: Pos2, forward: bool) -> bool {
    let rect = Rect::from_center_size(center, vec2(48.0, 48.0));
    let (icon, tip) = if forward {
        (glyph::CHEVRON_RIGHT, t!("Next"))
    } else {
        (CHEVRON_LEFT, t!("Previous"))
    };
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    icon_button(&mut child, icon, tip, 48.0).clicked()
}

/// The foot of someone else's status: the reply field with its emoji button, and the quick
/// reactions and the heart, or the send button once something is typed.
fn reply_bar(
    app: &mut App,
    ui: &mut Ui,
    update: &Update,
    column: Rect,
    top: f32,
    asked: &mut Asked,
) {
    let y = top + REPLY_BAR / 2.0;
    let typed = !app.statuses.reply.trim().is_empty();
    let reactions_width = if typed { 48.0 } else { 4.0 * 42.0 + 6.0 };
    let field = Rect::from_min_max(
        pos2(column.left() + 12.0, y - 21.0),
        pos2(column.right() - 12.0 - reactions_width, y + 21.0),
    );
    ui.painter().rect_filled(field, 21.0, theme::INPUT);
    // The emoji button, inside the field on the left.
    let smile = Rect::from_center_size(pos2(field.left() + 22.0, y), vec2(34.0, 34.0));
    let smile = icon_button(
        &mut ui.new_child(egui::UiBuilder::new().max_rect(smile)),
        glyph::SMILE,
        t!("Emoji"),
        34.0,
    );
    let mut picked = None;
    egui::Popup::menu(&smile).show(|ui| {
        egui::Grid::new("status-reply-emoji")
            .spacing(vec2(2.0, 2.0))
            .show(ui, |ui| {
                for (i, emoji) in EMOJI.iter().enumerate() {
                    let button =
                        egui::Button::new(egui::RichText::new(*emoji).font(theme::emoji(22.0)))
                            .frame(false)
                            .min_size(vec2(36.0, 36.0));
                    if ui.add(button).clicked() {
                        picked = Some(*emoji);
                    }
                    if i % 8 == 7 {
                        ui.end_row();
                    }
                }
            });
    });
    if let Some(emoji) = picked {
        app.statuses.reply.push_str(emoji);
        ui.memory_mut(|m| m.request_focus(reply_field()));
    }
    let edit = Rect::from_min_max(
        pos2(field.left() + 44.0, field.top()),
        pos2(field.right() - 16.0, field.bottom()),
    );
    let mut edit_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(edit)
            .layout(egui::Layout::left_to_right(Align::Center)),
    );
    let response = edit_ui.add(
        egui::TextEdit::singleline(&mut app.statuses.reply)
            .id(reply_field())
            .hint_text(t!("Type a reply…"))
            .font(FontId::proportional(15.0))
            .text_color(theme::BRIGHT)
            .frame(egui::Frame::NONE)
            .desired_width(edit.width()),
    );
    app.statuses.typing = response.has_focus();
    if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
        asked.reply = true;
    }
    let mut x = field.right() + 8.0;
    if typed {
        let send = Rect::from_min_size(pos2(x + 4.0, y - 20.0), vec2(40.0, 40.0));
        let response = ui
            .allocate_rect(send, Sense::click())
            .on_hover_text(t!("Send"));
        ui.painter().circle_filled(
            send.center(),
            20.0,
            if response.hovered() {
                Color32::from_rgb(0x58, 0xe0, 0xb0)
            } else {
                theme::ACCENT
            },
        );
        ui.painter().text(
            send.center(),
            Align2::CENTER_CENTER,
            glyph::SEND,
            theme::icon(16.0),
            theme::CHAT,
        );
        if response.clicked() {
            asked.reply = true;
        }
        return;
    }
    let mine = app.statuses.reactions.get(&update.id).map(String::as_str);
    for emoji in story::QUICK_REACTIONS {
        let rect = Rect::from_min_size(pos2(x, y - 20.0), vec2(40.0, 40.0));
        let response = ui.allocate_rect(rect, Sense::click());
        if mine == Some(emoji) {
            ui.painter()
                .circle_filled(rect.center(), 20.0, theme::SELECTED);
        } else if response.hovered() {
            ui.painter()
                .circle_filled(rect.center(), 20.0, theme::HOVER);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            emoji,
            theme::emoji(if response.hovered() { 25.0 } else { 23.0 }),
            Color32::WHITE,
        );
        if response.clicked() {
            asked.react = Some(emoji);
        }
        x += 42.0;
    }
    let liked = mine == Some(story::LIKE);
    let rect = Rect::from_min_size(pos2(x + 4.0, y - 20.0), vec2(40.0, 40.0));
    let response = ui
        .allocate_rect(rect, Sense::click())
        .on_hover_text(if liked { t!("Unlike") } else { t!("Like") });
    if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), 20.0, theme::HOVER);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        if liked { HEART_FILLED } else { HEART },
        theme::icon(20.0),
        if liked {
            theme::RED
        } else if response.hovered() {
            theme::BRIGHT
        } else {
            theme::TEXT
        },
    );
    if response.clicked() {
        asked.react = Some(story::LIKE);
    }
}

/// The reaction just sent, rising big over the status for a moment.
fn burst(app: &mut App, ui: &Ui, stage: Rect) {
    let Some((emoji, at)) = &app.statuses.reacted else {
        return;
    };
    let t = at.elapsed().as_secs_f32() / BURST;
    if t >= 1.0 {
        app.statuses.reacted = None;
        return;
    }
    let alpha = ((1.0 - t) * 255.0) as u8;
    let center = stage.center() - vec2(0.0, 60.0 * t);
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        emoji,
        theme::emoji(64.0 + 24.0 * t),
        Color32::from_white_alpha(alpha),
    );
    ui.ctx().request_repaint();
}

/// How the current status is shown.
enum Shown {
    /// Shown for a while on the viewer's clock (photos, texts).
    Clock,
    /// It could not be downloaded or played: the viewer moves on after a while, and it stays
    /// unseen.
    Failed,
    /// A video: its player keeps the time.
    Video {
        position: f32,
        length: f32,
        ended: bool,
        /// It has sound to turn on or off.
        sound: bool,
    },
    /// Still downloading: the clock waits.
    Waiting,
}

/// The progress bars, the poster's picture and name, and how long ago they posted.
#[allow(clippy::too_many_arguments)]
fn top(
    ui: &Ui,
    viewer: &story::Viewer,
    update: &Update,
    name: &str,
    progress: f32,
    column: Rect,
    now: i64,
    app: &mut App,
) {
    let painter = ui.painter();
    let segments = viewer.segments(progress);
    let gap = 4.0;
    let count = segments.len().max(1) as f32;
    let width = (column.width() - 24.0 - gap * (count - 1.0)) / count;
    for (i, filled) in segments.iter().enumerate() {
        let left = column.left() + 12.0 + i as f32 * (width + gap);
        let track = Rect::from_min_size(pos2(left, column.top() + 14.0), vec2(width, 3.0));
        painter.rect_filled(track, 1.5, Color32::from_white_alpha(70));
        if *filled > 0.0 {
            let fill = Rect::from_min_size(track.min, vec2(width * filled, 3.0));
            painter.rect_filled(fill, 1.5, Color32::WHITE);
        }
    }
    let center = pos2(column.left() + 32.0, column.top() + 50.0);
    avatar(
        app,
        ui,
        Rect::from_center_size(center, vec2(38.0, 38.0)),
        &update.sender,
        &initials_of(app, &update.sender, name),
    );
    let left = column.left() + 60.0;
    let width = column.width() - 72.0;
    paint_text(
        ui,
        pos2(left, center.y - 9.0),
        name,
        theme::bold(15.0),
        theme::BRIGHT,
        width,
    );
    let mut detail = story::ago(update.ts, now);
    if viewer.paused {
        detail = t!("{ago} · Paused", ago = detail);
    }
    paint_text(
        ui,
        pos2(left, center.y + 11.0),
        &detail,
        FontId::proportional(12.5),
        theme::MUTED,
        width,
    );
}

/// A pill over the picture: "Downloading…", "Download failed".
fn pill(ui: &Ui, center: Pos2, text: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::bold(15.0), Color32::WHITE);
    let rect = Rect::from_center_size(center, galley.size() + vec2(28.0, 16.0));
    ui.painter()
        .rect_filled(rect, 10.0, Color32::from_black_alpha(170));
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// The status's own thumbnail in its picture's place, while the file downloads.
fn thumbnail(ui: &Ui, update: &Update, rect: Rect) {
    match &update.thumb {
        Some(bytes) => {
            let image = egui::Image::from_bytes(
                bytes_uri("status-thumb", bytes),
                egui::load::Bytes::Shared(bytes.clone()),
            );
            picture::paint_whole(ui, &image, rect, egui::CornerRadius::ZERO);
        }
        None => {
            ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
        }
    }
}

/// The natural size of a status's picture: as the update said, else its thumbnail's.
fn natural_size(update: &Update) -> egui::Vec2 {
    if update.width > 0 && update.height > 0 {
        return vec2(update.width as f32, update.height as f32);
    }
    update
        .thumb
        .as_deref()
        .and_then(picture_size)
        .map_or(vec2(9.0, 16.0), |(w, h)| vec2(w as f32, h as f32))
}

fn show_image(
    app: &mut App,
    ui: &mut Ui,
    update: &Update,
    media: Option<&Media>,
    stage: Rect,
) -> Shown {
    let mut size = natural_size(update);
    if let Some(Media::Ready(path)) = media {
        let uri = crate::paths::file_uri(path);
        app.loaded_uris.insert(uri.clone());
        let image = egui::Image::from_uri(uri).show_loading_spinner(false);
        if let Ok(poll) = image.load_for_size(ui.ctx(), stage.size())
            && let Some(loaded) = poll.size()
            && loaded.x > 0.0
            && loaded.y > 0.0
        {
            size = loaded;
            let rect =
                Rect::from_center_size(stage.center(), picture::contain(size, stage.size(), 2.0));
            image.paint_at(ui, rect);
            return Shown::Clock;
        }
    }
    let rect = Rect::from_center_size(stage.center(), picture::contain(size, stage.size(), 2.0));
    thumbnail(ui, update, rect);
    let text = match media {
        Some(Media::Failed(_)) => t!("Download failed"),
        Some(Media::Ready(_)) => t!("Loading…"),
        _ => t!("Downloading…"),
    };
    pill(ui, rect.center(), text);
    if matches!(media, Some(Media::Failed(_))) {
        return Shown::Failed;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
    Shown::Waiting
}

fn show_video(
    app: &mut App,
    ui: &mut Ui,
    update: &Update,
    media: Option<&Media>,
    stage: Rect,
    paused: bool,
) -> Shown {
    let ctx = ui.ctx().clone();
    let natural = natural_size(update);
    let Some(Media::Ready(path)) = media else {
        let rect =
            Rect::from_center_size(stage.center(), picture::contain(natural, stage.size(), 2.0));
        thumbnail(ui, update, rect);
        let failed = matches!(media, Some(Media::Failed(_)));
        pill(
            ui,
            rect.center(),
            if failed {
                t!("Download failed")
            } else {
                t!("Downloading…")
            },
        );
        if failed {
            return Shown::Failed;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return Shown::Waiting;
    };
    let limit = crate::ui::MAX_TEXTURE_SIDE as f32;
    let screen = ctx
        .input(|i| i.viewport().monitor_size)
        .map_or(vec2(limit, limit), |size| size * ctx.pixels_per_point());
    let max_size = [
        screen.x.min(limit).max(64.0) as u32,
        screen.y.min(limit).max(64.0) as u32,
    ];
    let key = (story::CHAT.to_owned(), update.id.clone());
    let volume = app.playback.volume;
    let player = app.playback.viewer(&ctx, &key, path, false, max_size);
    if (player.volume() - volume).abs() > f32::EPSILON {
        player.set_volume(volume);
    }
    // Paused before the first frame arrived would leave the picture blank:
    // run until one shows, then hold it.
    let paused = paused && player.texture().is_some();
    if paused && player.playing() {
        player.pause();
    } else if !paused && !player.playing() && !player.ended() {
        player.play();
    }
    let size = player.size().unwrap_or(natural);
    let rect = Rect::from_center_size(stage.center(), picture::contain(size, stage.size(), 2.0));
    match player.texture() {
        Some(texture) => egui::Image::from_texture(texture).paint_at(ui, rect),
        None => thumbnail(ui, update, rect),
    }
    if player.error().is_some() {
        pill(ui, rect.center(), t!("This video can't play here"));
        return Shown::Failed;
    }
    if player.texture().is_none() {
        pill(ui, rect.center(), t!("Loading…"));
        return Shown::Waiting;
    }
    let length = player.duration() as f32;
    let length = if length > 0.0 {
        length
    } else {
        update.seconds as f32
    };
    Shown::Video {
        position: player.position() as f32,
        length,
        ended: player.ended(),
        sound: player.has_sound(),
    }
}

/// A colour from WhatsApp's ARGB.
fn argb(color: u32) -> Color32 {
    let [a, r, g, b] = color.to_be_bytes();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// The font WhatsApp's text status names, as close as the app's fonts come.
fn status_font(font: Option<i32>, size: f32) -> FontId {
    match font {
        // Bold fonts: SYSTEM_BOLD, CALISTOGA_REGULAR, EXO2_EXTRABOLD.
        Some(6) | Some(8) | Some(9) => theme::bold(size),
        // COURIERPRIME_BOLD.
        Some(10) => FontId::monospace(size),
        _ => FontId::proportional(size),
    }
}

/// A text status: its words centred on its background colour.
fn show_text(ui: &Ui, update: &Update, card: Rect) {
    let background = update.content.background.map_or(TEXT_BACKGROUND, argb);
    let color = update.content.text_color.map_or(Color32::WHITE, argb);
    let card = card.shrink2(vec2(0.0, 4.0));
    ui.painter().rect_filled(card, 10.0, background);
    let text = update.content.text.as_deref().unwrap_or_default();
    let text = crate::i18n::shown(text);
    let chars = text.chars().count();
    let size = match chars {
        0..=40 => 34.0,
        41..=120 => 26.0,
        121..=300 => 21.0,
        _ => 17.0,
    };
    centered(
        ui,
        &text,
        status_font(update.content.font, size),
        color,
        card,
    );
}

/// A kind the viewer cannot show (a voice note, a link card): what it is, on a plain card.
fn show_other(ui: &Ui, update: &Update, card: Rect) {
    let card = card.shrink2(vec2(0.0, 4.0));
    ui.painter().rect_filled(card, 10.0, theme::BAR);
    let what = match update.content.text.as_deref() {
        Some(text) => crate::i18n::shown(text),
        None => std::borrow::Cow::Borrowed(t!("Status update")),
    };
    // Two paragraphs: what it is, and where to see it.
    centered(
        ui,
        &format!(
            "{what}\n\n{}",
            t!("Open WhatsApp on your phone to see this update.")
        ),
        FontId::proportional(18.0),
        theme::TEXT,
        card,
    );
}

/// Text wrapped to `rect`'s width, centred in it.
fn centered(ui: &Ui, text: &str, font: FontId, color: Color32, rect: Rect) {
    let mut job = LayoutJob::simple(text.to_owned(), font, color, rect.width() - 64.0);
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter().with_clip_rect(rect).galley(
        pos2(rect.center().x, top.max(rect.top() + 24.0)),
        galley,
        color,
    );
}

/// A photo's or video's caption, laid out to go under it: four lines at most.
fn caption_galley(ui: &Ui, caption: &str, column: Rect) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::simple(
        caption.to_owned(),
        FontId::proportional(16.0),
        theme::BRIGHT,
        column.width() - 48.0,
    );
    job.halign = Align::Center;
    job.wrap.max_rows = 4;
    job.wrap.overflow_character = Some('…');
    ui.painter().layout_job(job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatsapp_colours_are_argb() {
        assert_eq!(argb(0xFF54_C265), Color32::from_rgb(0x54, 0xC2, 0x65));
        assert_eq!(status_font(Some(6), 20.0), theme::bold(20.0));
        assert_eq!(status_font(Some(10), 20.0), FontId::monospace(20.0));
        assert_eq!(status_font(None, 20.0), FontId::proportional(20.0));
    }
}
