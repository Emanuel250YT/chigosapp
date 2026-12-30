//! The open chat: header, message bubbles, composer and the picture viewer (documents go to
//! `crate::ui::docview`).

use chrono::{Datelike, Local, TimeZone};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Galley, Key, Margin, Modifiers, Rect,
    RichText, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};
use std::sync::Arc;

use crate::app::{App, Media, open_file};
use crate::markup;
use crate::model::{Body, Chat, ChatKind, Message, Status, ViewOnceKind, clock};
use crate::playback::picture;
use crate::session::Activity;
use crate::theme::{self, glyph};
use crate::ui::{avatar, fill, icon_button, paint_text, ticks};

const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

pub fn view(app: &mut App, ui: &mut Ui) {
    crate::ui::attach::show(app, &ui.ctx().clone());
    crate::ui::stickers::show(app, &ui.ctx().clone());
    let Some(chat_id) = app.open.clone() else {
        crate::ui::start::empty(app, ui);
        return;
    };
    let chat = app
        .chats
        .iter()
        .find(|c| c.id == chat_id)
        .cloned()
        .unwrap_or_else(|| Chat::new(chat_id.clone()));
    let title = app.chat_title(&chat);

    // Ctrl+F searches the open chat's messages (the chat list takes it when no chat is open).
    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
        app.open_search(ui.ctx());
    }
    // The info panel or the search takes the right side, next to the header and the composer
    // too.
    let side_width = (ui.max_rect().width() * 0.4).clamp(320.0, 420.0);
    if app.profile.as_ref().is_some_and(|p| p.chat == chat_id) {
        egui::Panel::right("profile")
            .exact_size(side_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(fill(theme::LIST))
            .show(ui, |ui| {
                if chat.kind == ChatKind::Channel {
                    crate::ui::channels::info(app, ui, &chat, &title);
                } else {
                    crate::ui::profile::panel(app, ui, &chat, &title);
                }
            });
    } else if app
        .message_search
        .as_ref()
        .is_some_and(|s| s.chat == chat_id)
    {
        egui::Panel::right("message-search")
            .exact_size(side_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(fill(theme::LIST))
            .show(ui, |ui| crate::ui::search::panel(app, ui, &chat, &title));
    }
    egui::Panel::top("chat-header")
        .exact_size(60.0)
        .show_separator_line(false)
        .frame(fill(theme::BAR))
        .show(ui, |ui| header(app, ui, &chat, &title));
    crate::ui::pins::bar(app, ui, &chat);
    egui::Panel::bottom("composer")
        .show_separator_line(false)
        .frame(fill(theme::BAR).inner_margin(Margin {
            left: 12,
            right: 12,
            top: 8,
            bottom: 10,
        }))
        .show(ui, |ui| composer(app, ui, &chat_id));
    crate::ui::expressions::panel(app, ui, &chat_id);
    egui::CentralPanel::no_frame()
        .frame(fill(theme::CHAT))
        .show(ui, |ui| messages(app, ui, &chat));

    let dropped: Vec<std::path::PathBuf> = ui.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .map(|f| f.path().to_path_buf())
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    });
    if !dropped.is_empty() {
        app.attach(dropped);
    }
    if ui.input(|i| !i.raw.hovered_files.is_empty()) {
        let area = ui.max_rect();
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("drop-overlay"),
        ));
        painter.rect_filled(area, 0.0, Color32::from_black_alpha(170));
        let mut job = LayoutJob::simple(
            t!("Drop to attach to {title}", title = title),
            theme::bold(20.0),
            theme::BRIGHT,
            (area.width() - 40.0).max(120.0),
        );
        job.halign = Align::Center;
        let galley = painter.layout_job(job);
        let top = area.center().y - galley.size().y / 2.0;
        painter.galley(pos2(area.center().x, top), galley, theme::BRIGHT);
    }
    viewer(app, &ui.ctx().clone());
}

fn header(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let y = rect.center().y;
    avatar(
        app,
        ui,
        Rect::from_center_size(pos2(rect.left() + 36.0, y), vec2(40.0, 40.0)),
        &chat.id,
        title,
    );
    let left = rect.left() + 68.0;
    let subtitle = subtitle(app, chat);
    match subtitle {
        Some((text, color)) => {
            paint_text(
                ui,
                pos2(left, y - 9.0),
                title,
                theme::bold(16.0),
                theme::BRIGHT,
                rect.width() - 120.0,
            );
            paint_text(
                ui,
                pos2(left, y + 11.0),
                &text,
                FontId::proportional(12.5),
                color,
                rect.width() - 120.0,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, y),
                title,
                theme::bold(16.0),
                theme::BRIGHT,
                rect.width() - 120.0,
            );
        }
    }
    // Buttons from the right: calls, then the search.
    let calls = crate::ui::call::header_buttons(app, chat);
    let buttons_left = rect.right() - 12.0 - 40.0 * (calls + 1) as f32;
    crate::ui::call::cover_title(ui, rect, buttons_left);
    // The picture and the name open the info panel, like on WhatsApp.
    let info = Rect::from_min_max(rect.min, pos2(buttons_left - 4.0, rect.max.y));
    let response = ui
        .interact(info, egui::Id::unique("chat-info"), Sense::click())
        .on_hover_text(t!("Contact info"));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        app.toggle_profile(ui.ctx());
    }
    // The chat list's menu here too: muting a group, blocking a person.
    if matches!(chat.kind, ChatKind::Direct | ChatKind::Group)
        && app.chats.iter().any(|c| c.id == chat.id)
    {
        response.context_menu(|ui| crate::ui::chat_menu::menu(app, ui, chat, title));
    }
    let search = Rect::from_center_size(
        pos2(rect.right() - 30.0 - 40.0 * calls as f32, y),
        vec2(36.0, 36.0),
    );
    let searching = app
        .message_search
        .as_ref()
        .is_some_and(|s| s.chat == chat.id);
    let response = ui
        .interact(
            search,
            egui::Id::unique("chat-search-button"),
            Sense::click(),
        )
        .on_hover_text(t!("Search messages (Ctrl+F)"));
    let color = if searching {
        theme::ACCENT
    } else if response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter().text(
        search.center(),
        Align2::CENTER_CENTER,
        glyph::SEARCH,
        theme::icon(17.0),
        color,
    );
    if response.clicked() {
        if searching {
            app.close_search();
        } else {
            app.open_search(ui.ctx());
        }
    }
    crate::ui::call::header_button(app, ui, chat, rect);
}

fn subtitle(app: &App, chat: &Chat) -> Option<(String, Color32)> {
    if let Some((who, activity, _)) = app.typing.get(&chat.id) {
        let recording = *activity == Activity::Recording;
        let text = match (chat.kind == ChatKind::Group, recording) {
            (true, true) => t!("{name} is recording audio…", name = app.person_name(who)),
            (true, false) => t!("{name} is typing…", name = app.person_name(who)),
            (false, true) => t!("recording audio…").to_owned(),
            (false, false) => t!("typing…").to_owned(),
        };
        return Some((text, theme::ACCENT));
    }
    match chat.kind {
        ChatKind::Group => Some((t!("Group").to_owned(), theme::MUTED)),
        ChatKind::Channel => Some((crate::ui::channels::subtitle(app, &chat.id), theme::MUTED)),
        ChatKind::Broadcast => None,
        ChatKind::Direct if crate::ui::block::state(app, &chat.id) == Some(true) => {
            Some((t!("Blocked").to_owned(), theme::RED))
        }
        ChatKind::Direct => match app.presence.get(&chat.id) {
            Some((true, _)) => Some((t!("online").to_owned(), theme::ACCENT)),
            Some((false, Some(seen))) if *seen > 0 => Some((last_seen_line(*seen), theme::MUTED)),
            // Like WhatsApp: until (or unless) they share it, point at the info panel, which
            // has the number.
            _ => Some((t!("click here for contact info").to_owned(), theme::MUTED)),
        },
    }
}

/// The whole "last seen …" line of a contact: one sentence per case, since languages put the
/// words in other orders.
fn last_seen_line(ts: i64) -> String {
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let days = (Local::now().date_naive() - time.date_naive()).num_days();
    let clock = time.format("%H:%M");
    match days {
        0 => t!("last seen today at {time}", time = clock),
        1 => t!("last seen yesterday at {time}", time = clock),
        _ => t!(
            "last seen {date} at {time}",
            date = time.format("%d/%m/%Y"),
            time = clock
        ),
    }
}

fn day_label(ts: i64) -> String {
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let days = (today - time.date_naive()).num_days();
    match days {
        0 => t!("Today").to_owned(),
        1 => t!("Yesterday").to_owned(),
        2..=6 => crate::i18n::weekday(&time).to_owned(),
        _ if time.year() == today.year() => crate::i18n::day_of_month(&time),
        _ => crate::i18n::date(&time),
    }
}

fn day_of(ts: i64) -> Option<chrono::NaiveDate> {
    Local.timestamp_opt(ts, 0).single().map(|t| t.date_naive())
}

fn messages(app: &mut App, ui: &mut Ui, chat: &Chat) {
    crate::ui::settings::wallpaper::paint(ui);
    let group = chat.kind == ChatKind::Group;
    // Showing an older part of the chat (after a jump to a search result): no sticking to the
    // bottom, which is not the newest message.
    let scroll = egui::ScrollArea::vertical()
        .id_salt(("messages", &chat.id))
        .auto_shrink([false, false])
        .stick_to_bottom(!app.has_newer);
    let to_bottom = app.scroll_to_bottom > 0;
    if to_bottom {
        app.reading.heads_to_end(ui.input(|i| i.time));
        app.scroll_to_bottom -= 1;
        ui.ctx().request_repaint();
    }
    let mut watch = crate::ui::reading::Watch::default();
    let drawn = scroll.show(ui, |ui| {
        ui.add_space(10.0);
        if app.has_older {
            ui.vertical_centered(|ui| {
                let button = egui::Button::new(
                    RichText::new(t!("Load older messages"))
                        .color(theme::MUTED)
                        .size(13.0),
                )
                .fill(theme::BAR)
                .corner_radius(14.0);
                if ui.add(button).clicked() {
                    app.load_older();
                }
            });
            ui.add_space(6.0);
        }
        if app.messages.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(t!("No messages here yet")).color(theme::MUTED));
            });
        }
        let mut previous: Option<(String, i64, bool)> = None;
        for index in 0..app.messages.len() {
            let message = app.messages[index].clone();
            let day = day_of(message.ts);
            if previous.as_ref().map(|(_, ts, _)| day_of(*ts)) != Some(day) {
                day_pill(ui, &day_label(message.ts));
                previous = None;
            }
            if let Body::Notice(text) = &message.body {
                let text = app.kept_text(text);
                let top = ui.cursor().top();
                notice_pill(ui, &text);
                let row = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=ui.cursor().top());
                watch.row(app, ui, &message.id, row);
                previous = None;
                continue;
            }
            let first = match &previous {
                Some((sender, ts, _)) => *sender != message.sender || message.ts - ts > 600,
                None => true,
            };
            ui.add_space(if first { 6.0 } else { 1.0 });
            let row = bubble(app, ui, &message, group, first);
            // Something in the bubble (its quote, its menu) opened another chat or another part
            // of this one: the rest of this list is not there any more.
            if app.messages.get(index).is_none_or(|m| m.id != message.id) {
                ui.ctx().request_repaint();
                return true;
            }
            jumped_to(app, ui, &message, row);
            watch.row(app, ui, &message.id, row);
            previous = Some((message.sender.clone(), message.ts, message.from_me));
        }
        if app.has_newer {
            // Newer messages load as the end comes into view.
            let width = ui.available_width();
            let (rect, _) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
            if ui.is_rect_visible(rect) {
                egui::Spinner::new()
                    .color(theme::MUTED)
                    .paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
                app.load_newer();
                ui.ctx().request_repaint();
            }
        }
        ui.add_space(12.0);
        if to_bottom {
            ui.scroll_to_cursor(Some(Align::BOTTOM));
        }
        false
    });
    let replaced = drawn.inner;
    if replaced {
        return;
    }
    let offset = drawn.state.clamped_offset().y;
    let below = drawn.content_size.y - drawn.inner_rect.height() - offset;
    watch.done(app, ui, drawn.inner_rect, below);
}

/// How long a message flashes after a jump to it.
const FLASH: f32 = 1.6;

/// Brings a message jumped to into view (for a few frames, while the layout settles) and
/// flashes it.
fn jumped_to(app: &mut App, ui: &Ui, message: &Message, row: Rect) {
    if let Some((id, frames)) = app.scroll_to_message.as_mut()
        && *id == message.id
    {
        ui.scroll_to_rect(row, Some(Align::Center));
        *frames = frames.saturating_sub(1);
        if *frames == 0 {
            app.scroll_to_message = None;
        }
        ui.ctx().request_repaint();
    }
    let Some((chat, id, since)) = &app.flash else {
        return;
    };
    if *chat != message.chat || *id != message.id {
        return;
    }
    let age = since.elapsed().as_secs_f32();
    if age >= FLASH {
        app.flash = None;
        return;
    }
    // Holds, then fades.
    let strength = (1.0 - (age - FLASH * 0.4).max(0.0) / (FLASH * 0.6)).clamp(0.0, 1.0);
    ui.painter().rect_filled(
        row.expand2(vec2(0.0, 2.0)),
        0.0,
        theme::ACCENT.gamma_multiply(0.16 * strength),
    );
    ui.ctx().request_repaint();
}

fn day_pill(ui: &mut Ui, text: &str) {
    ui.add_space(10.0);
    centered_pill(ui, text, 12.0);
    ui.add_space(4.0);
}

fn notice_pill(ui: &mut Ui, text: &str) {
    ui.add_space(4.0);
    centered_pill(ui, text, 12.5);
    ui.add_space(4.0);
}

/// A rounded label centered across the chat (dates, group events).
fn centered_pill(ui: &mut Ui, text: &str, size: f32) {
    let width = ui.available_width();
    let mut job = LayoutJob::simple(
        text.to_owned(),
        FontId::proportional(size),
        theme::MUTED,
        (width - 80.0).min(520.0),
    );
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let (row, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 8.0), Sense::hover());
    let pill = Rect::from_center_size(row.center(), galley.size() + vec2(20.0, 8.0));
    ui.painter().rect_filled(pill, 8.0, theme::BAR);
    ui.painter()
        .galley(pos2(row.center().x, pill.top() + 4.0), galley, theme::MUTED);
}

/// A file-like row inside a bubble (document, audio, location, contact).
struct Row {
    glyph: &'static str,
    title: String,
    detail: String,
}

fn single_line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(10.0));
    ui.painter().layout_job(job)
}

/// The box a photo or video gets in its bubble: its own shape, but never too thin for the time
/// and the play button (a very long picture shows whole inside, see [`picture::place`]).
fn fit(width: u32, height: u32, max_w: f32, max_h: f32) -> Vec2 {
    if width == 0 || height == 0 {
        return vec2(max_w.min(280.0), max_w.min(280.0) * 0.75);
    }
    let scale = (max_w / width as f32).min(max_h / height as f32);
    vec2(
        (width as f32 * scale).max(120.0),
        (height as f32 * scale).max(90.0),
    )
}

/// A thumbnail's width and height, read from its header (bubbles ask every frame).
pub(super) fn picture_size(bytes: &[u8]) -> Option<(u32, u32)> {
    picture::dimensions(bytes)
}

/// A photo's width and height: what its message says, else (some apps leave them out) its
/// thumbnail's, which has the same shape.
fn photo_size(width: u32, height: u32, thumb: Option<&[u8]>) -> Option<(u32, u32)> {
    if width > 0 && height > 0 {
        return Some((width, height));
    }
    thumb.and_then(picture_size)
}

pub(super) fn size_label(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / 1024.0 / 1024.0),
    }
}

/// A link's preview inside a text bubble: the picture, title, description and domain the
/// sender's phone sent along. Nothing is fetched.
const LINK_CARD: f32 = 64.0;

/// Draws a message's bubble; returns the row it takes.
fn bubble(app: &mut App, ui: &mut Ui, m: &Message, group: bool, first: bool) -> Rect {
    let outgoing = m.from_me;
    // In groups each run of someone's messages carries their picture beside the first bubble;
    // the rest of the run keeps the same indent.
    let gutter = if group && !outgoing { 38.0 } else { 0.0 };
    let available = ui.available_width();
    let max_w = ((available - gutter) * 0.68).clamp(240.0, 580.0);
    let pad = vec2(9.0, 6.0);
    let inner_max = max_w - pad.x * 2.0;
    let sticker = matches!(m.body, Body::Sticker { .. });

    // ---- Measure ----
    let name = (group && !outgoing && first).then(|| {
        single_line(
            ui,
            &app.person_name(&m.sender),
            theme::bold(13.0),
            theme::name_color(&m.sender),
            inner_max,
        )
    });
    let forwarded = forwarded_label(ui, m, inner_max);
    let quote = m.quote.as_ref().map(|q| {
        let who = q
            .sender
            .as_deref()
            .map(|s| app.person_name(s))
            .unwrap_or_else(|| t!("Message").to_owned());
        let who = quoted_from(app, who, q.chat.as_deref(), &m.chat);
        let color = q
            .sender
            .as_deref()
            .map(theme::name_color)
            .unwrap_or(theme::ACCENT);
        (
            single_line(ui, &who, theme::bold(12.5), color, inner_max - 20.0),
            single_line(
                ui,
                &app.with_mentions(&crate::i18n::shown(&q.summary), &[]),
                FontId::proportional(13.0),
                theme::MUTED,
                inner_max - 20.0,
            ),
            color,
        )
    });
    let media: Option<Vec2> = match &m.body {
        Body::Image {
            width,
            height,
            thumb,
            ..
        } => {
            let (w, h) = photo_size(*width, *height, thumb.as_deref()).unwrap_or((0, 0));
            Some(fit(w, h, inner_max.min(330.0), 330.0))
        }
        Body::Video { thumb, .. } => {
            let (w, h) = thumb.as_deref().and_then(picture_size).unwrap_or((16, 9));
            Some(fit(w, h, inner_max.min(330.0), 300.0))
        }
        Body::Sticker { .. } => Some(vec2(150.0, 150.0)),
        _ => None,
    };
    let row = match &m.body {
        Body::Document {
            name, size, pages, ..
        } => {
            let name = crate::i18n::shown(name).into_owned();
            let kind = std::path::Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_uppercase())
                .unwrap_or_default();
            let pages = match *pages {
                0 => String::new(),
                n => tn!("{n} page|{n} pages", n = n),
            };
            let detail = [pages, kind, size_label(*size)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Some(Row {
                glyph: glyph::DOCUMENT,
                title: name,
                detail,
            })
        }
        Body::Location {
            name,
            latitude,
            longitude,
        } => Some(Row {
            glyph: glyph::LOCATION,
            title: name
                .as_deref()
                .map(|name| crate::i18n::shown(name).into_owned())
                .unwrap_or_else(|| t!("Location").to_owned()),
            detail: format!("{latitude:.5}, {longitude:.5}"),
        }),
        Body::Contact { name } => Some(Row {
            glyph: glyph::PERSON,
            title: crate::i18n::shown(name).into_owned(),
            detail: t!("Contact card").to_owned(),
        }),
        _ => None,
    };
    let (text, text_color, italic) = match &m.body {
        Body::Text(text) => (
            Some(crate::i18n::shown(text).into_owned()),
            theme::TEXT,
            false,
        ),
        Body::Image { caption, .. }
        | Body::Video { caption, .. }
        | Body::Document { caption, .. } => (
            caption.clone().filter(|c| !c.trim().is_empty()),
            theme::TEXT,
            false,
        ),
        Body::Deleted => (
            Some(format!("🚫 {}", t!("This message was deleted"))),
            theme::MUTED,
            true,
        ),
        Body::Unsupported(what) => (
            Some(crate::i18n::shown(what).into_owned()),
            theme::MUTED,
            true,
        ),
        // An audio message's transcript, or how making it goes.
        Body::Audio { .. } => match crate::ui::voice::transcript_text(app, m) {
            Some((text, color, italic)) => (Some(text), color, italic),
            None => (None, theme::TEXT, false),
        },
        Body::Poll { question, options } => {
            let mut text = format!("📊 *{question}*");
            for option in options {
                let votes = crate::ui::channels::poll_votes(app, m, option);
                text.push_str(&format!("\n○ {option}{votes}"));
            }
            (Some(text), theme::TEXT, false)
        }
        _ => (None, theme::TEXT, false),
    };
    // A view-once message says only what it is: its media opens on the phone.
    let view_once = match &m.body {
        Body::ViewOnce { kind } => {
            let (title, detail) = view_once_lines(*kind, outgoing, m.status);
            Some((
                single_line(
                    ui,
                    title,
                    FontId::proportional(14.0),
                    theme::BRIGHT,
                    inner_max - VIEW_ONCE_TEXT,
                ),
                detail.map(|detail| {
                    single_line(
                        ui,
                        detail,
                        FontId::proportional(12.5),
                        theme::MUTED,
                        inner_max - VIEW_ONCE_TEXT,
                    )
                }),
            ))
        }
        _ => None,
    };
    let highlight = app.search_highlight().map(str::to_owned);
    let audio = matches!(m.body, Body::Audio { .. });
    let text_max = if audio {
        inner_max.min(crate::ui::voice::WIDTH)
    } else {
        inner_max
    };
    let mut people = Vec::new();
    let rich = text.as_deref().map(|t| {
        let (t, names, mentioned) = app.mention_marks(t, &m.mentions);
        people = mentioned;
        let mut rich = markup::layout(&t, 14.5, text_color, text_max, &names);
        // One to three emoji alone are drawn big, like on the phone.
        let jumbo = matches!(m.body, Body::Text(_))
            .then(|| crate::emoji::jumbo_size(&t))
            .flatten();
        if let Some(size) = jumbo {
            for section in &mut rich.job.sections {
                section.format.font_id = theme::emoji(size);
            }
        }
        if italic {
            for section in &mut rich.job.sections {
                section.format.italics = true;
            }
        }
        // While the chat's search is open, what it looks for stands out.
        if let Some(query) = &highlight {
            let marks = crate::search::matches(&rich.job.text, query);
            crate::ui::search::mark_job(&mut rich.job, &marks, |format| {
                format.background = theme::YELLOW.gamma_multiply(0.45);
            });
        }
        rich
    });
    let link_card = match (&m.body, &m.link) {
        (Body::Text(_), Some(link)) if link.title.is_some() || link.thumb.is_some() => {
            Some(link.clone())
        }
        _ => None,
    };
    // Quotes and list items move right after layout; quotes get a bar painted behind them.
    let (text_galley, quote_bars) = match &rich {
        Some(r) => {
            let (galley, bars) = markup::shape(ui.painter().layout_job(r.job.clone()), &r.lines);
            (Some(galley), bars)
        }
        None => (None, Vec::new()),
    };
    let time = Local
        .timestamp_opt(m.ts, 0)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let footer_text = if m.edited {
        t!("edited  {time}", time = time)
    } else {
        time
    };
    let footer_text = crate::ui::starred::with_star(app, m, footer_text);
    let footer = single_line(
        ui,
        &footer_text,
        FontId::proportional(11.0),
        theme::MUTED,
        200.0,
    );
    let tick_w = if outgoing { 20.0 } else { 0.0 };
    let footer_w = footer.size().x + tick_w;

    let mut width: f32 = 0.0;
    let mut height = pad.y;
    if let Some(name) = &name {
        width = width.max(name.size().x);
        height += name.size().y + 2.0;
    }
    if let Some(label) = &forwarded {
        width = width.max(label.size().x);
        height += label.size().y + FORWARDED_GAP;
    }
    if let Some((who, summary, _)) = &quote {
        width = width.max(who.size().x.max(summary.size().x) + 20.0);
        height += 46.0 + 4.0;
    }
    if let Some(size) = media {
        width = width.max(size.x);
        height += size.y;
        if text_galley.is_some() {
            height += 6.0;
        }
    }
    // A document's first page over its row, like on the phone.
    let doc_preview = document_preview(app, ui, m)
        .map(|preview| (vec2(inner_max.min(300.0), DOC_PREVIEW_H), preview));
    if let Some((size, _)) = &doc_preview {
        width = width.max(size.x);
        height += size.y + 4.0;
    }
    if row.is_some() {
        width = width.max(inner_max.min(300.0));
        height += 48.0;
    }
    if link_card.is_some() {
        width = width.max(inner_max.min(330.0));
        height += LINK_CARD + 6.0;
    }
    let mut footer_inline = false;
    if audio {
        // The bubble is the player: the time and ticks share its last line.
        width = width.max(inner_max.min(crate::ui::voice::WIDTH));
        height += crate::ui::voice::HEIGHT;
        if text_galley.is_some() {
            height += crate::ui::voice::TRANSCRIPT_GAP;
        } else {
            footer_inline = true;
        }
    }
    if let Some((title, detail)) = &view_once {
        let text_w = title
            .size()
            .x
            .max(detail.as_ref().map_or(0.0, |d| d.size().x));
        width = width.max(VIEW_ONCE_TEXT + text_w);
        height += VIEW_ONCE_ROW;
        // The time sits at the row's bottom right, like a short text's.
        if VIEW_ONCE_TEXT + text_w + 14.0 + footer_w <= inner_max {
            footer_inline = true;
            width = width.max(VIEW_ONCE_TEXT + text_w + 14.0 + footer_w);
        }
    }
    if let Some(galley) = &text_galley {
        width = width.max(galley.size().x);
        height += galley.size().y;
        let last_row = galley.rows.last().map(|r| r.rect().right()).unwrap_or(0.0);
        if last_row + 12.0 + footer_w <= text_max {
            footer_inline = true;
            width = width.max(last_row + 12.0 + footer_w);
        }
    }
    let footer_on_media = text_galley.is_none() && media.is_some();
    if !footer_inline && !footer_on_media {
        width = width.max(footer_w);
        height += footer.size().y + 1.0;
    }
    if footer_inline {
        // The footer shares the last line; keep a hair of room under it.
        height += 2.0;
    }
    height += pad.y;
    width = width.max(60.0);
    let bubble_size = vec2(width + pad.x * 2.0, height);

    let has_reactions = !m.reactions.is_empty() || crate::ui::channels::has_counts(app, m);
    let reactions_h = if has_reactions { 20.0 } else { 0.0 };
    let (row_rect, _) =
        ui.allocate_exact_size(vec2(available, bubble_size.y + reactions_h), Sense::hover());
    if !ui.is_rect_visible(row_rect) {
        return row_rect;
    }
    let x = if outgoing {
        row_rect.right() - 16.0 - bubble_size.x
    } else {
        row_rect.left() + 16.0 + gutter
    };
    let rect = Rect::from_min_size(pos2(x, row_rect.top()), bubble_size);
    if gutter > 0.0 && first {
        let jid = app
            .names
            .aliases
            .get(&m.sender)
            .cloned()
            .unwrap_or_else(|| m.sender.clone());
        let title = app.person_name(&m.sender);
        let picture = Rect::from_min_size(
            pos2(row_rect.left() + 14.0, row_rect.top()),
            vec2(30.0, 30.0),
        );
        avatar(app, ui, picture, &jid, &title);
        let response = ui.interact(
            picture,
            egui::Id::unique(("sender-picture", &m.chat, &m.id)),
            Sense::click(),
        );
        crate::ui::block::person_clicks(app, &response, &m.chat, &m.sender);
    }
    // Dragging selects the text, across bubbles too; Ctrl+C copies it.
    let response = ui.interact(
        rect,
        egui::Id::unique(("bubble", &m.chat, &m.id)),
        Sense::click_and_drag(),
    );

    // ---- Paint ----
    let corner = if first {
        if outgoing {
            CornerRadius {
                nw: 8,
                ne: 2,
                sw: 8,
                se: 8,
            }
        } else {
            CornerRadius {
                nw: 2,
                ne: 8,
                sw: 8,
                se: 8,
            }
        }
    } else {
        CornerRadius::same(8)
    };
    if !sticker {
        let fill = if outgoing {
            theme::BUBBLE_OUT
        } else {
            theme::BUBBLE_IN
        };
        ui.painter().rect_filled(rect, corner, fill);
    }
    let left = rect.left() + pad.x;
    let inner_w = rect.width() - pad.x * 2.0;
    let mut y = rect.top() + pad.y;
    if let Some(name) = name {
        let h = name.size().y;
        // Over the bubble: a click on the name is about the person, not the message.
        let response = ui.interact(
            Rect::from_min_size(pos2(left, y), name.size()),
            egui::Id::unique(("sender-name", &m.chat, &m.id)),
            Sense::click(),
        );
        crate::ui::block::person_clicks(app, &response, &m.chat, &m.sender);
        ui.painter().galley(pos2(left, y), name, theme::TEXT);
        y += h + 2.0;
    }
    if let Some(label) = forwarded {
        let size = label.size();
        if sticker {
            // A sticker has no bubble: the label gets a backdrop of its own over the wallpaper.
            let backdrop = Rect::from_min_size(pos2(left, y), size).expand2(vec2(6.0, 2.0));
            let fill = if outgoing {
                theme::BUBBLE_OUT
            } else {
                theme::BUBBLE_IN
            };
            ui.painter().rect_filled(backdrop, 6.0, fill);
        }
        ui.painter().galley(pos2(left, y), label, theme::MUTED);
        y += size.y + FORWARDED_GAP;
    }
    let mut quote_rect = None;
    if let Some((who, summary, color)) = quote {
        let q = Rect::from_min_size(pos2(left, y), vec2(inner_w, 46.0));
        quote_rect = Some(q);
        ui.painter().rect_filled(
            q,
            6.0,
            if outgoing {
                theme::QUOTE_OUT
            } else {
                theme::QUOTE_IN
            },
        );
        ui.painter().rect_filled(
            Rect::from_min_size(q.min, vec2(4.0, q.height())),
            CornerRadius {
                nw: 6,
                sw: 6,
                ne: 0,
                se: 0,
            },
            color,
        );
        ui.painter()
            .galley(pos2(q.left() + 12.0, q.top() + 6.0), who, theme::TEXT);
        ui.painter()
            .galley(pos2(q.left() + 12.0, q.top() + 25.0), summary, theme::TEXT);
        y += 46.0 + 4.0;
    }
    let mut media_rect = None;
    if let Some(size) = media {
        let r = Rect::from_min_size(
            pos2(
                if sticker {
                    left
                } else {
                    rect.center().x - size.x / 2.0
                },
                y,
            ),
            size,
        );
        paint_media(app, ui, m, r, &response);
        if matches!(m.body, Body::Sticker { sound: true, .. }) {
            crate::ui::stickers::sound_badge(app, ui, m, r);
        }
        media_rect = Some(r);
        y += size.y + if text_galley.is_some() { 6.0 } else { 0.0 };
    }
    let mut player = None;
    if audio {
        let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, crate::ui::voice::HEIGHT));
        player = Some(crate::ui::voice::paint(app, ui, m, r, outgoing));
        y += crate::ui::voice::HEIGHT;
        if text_galley.is_some() {
            y += crate::ui::voice::TRANSCRIPT_GAP;
        }
    }
    if let Some((size, preview)) = doc_preview {
        let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, size.y));
        paint_document_preview(app, ui, m, &preview, r);
        y += size.y + 4.0;
    }
    if let Some(row) = &row {
        let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, 44.0));
        paint_row(app, ui, m, row, r, outgoing);
        // A song or recording sent as a file plays from its row; the rest of the bubble opens
        // the viewer.
        if audio_document(m) {
            let play = ui.interact(
                row_icon(r).expand(4.0),
                egui::Id::unique(("document-play", &m.chat, &m.id)),
                Sense::click(),
            );
            if play.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if play.clicked() {
                app.toggle_audio(&ui.ctx().clone(), m);
            }
        }
        y += 48.0;
    }
    if let Some((title, detail)) = view_once {
        let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, VIEW_ONCE_ROW));
        let opened = outgoing && m.status == Status::Played;
        paint_view_once(ui, r, title, detail, opened);
        y += VIEW_ONCE_ROW;
    }
    let mut card_rect = None;
    if let Some(link) = &link_card {
        let r = Rect::from_min_size(pos2(left, y), vec2(inner_w, LINK_CARD));
        paint_link_card(app, ui, m, link, r, outgoing);
        card_rect = Some((r, link.url.clone()));
        y += LINK_CARD + 6.0;
    }
    if let (Some(galley), Some(rich)) = (text_galley, &rich) {
        let origin = pos2(left, y);
        let h = galley.size().y;
        let byte_at = |pointer: egui::Pos2| {
            let cursor = galley.cursor_from_pos(pointer - origin);
            char_to_byte(&galley.job.text, cursor.index.0)
        };
        // Someone mentioned: a click on their name opens their menu.
        let person_at = |pointer: egui::Pos2| {
            let byte = byte_at(pointer);
            rich.mentions
                .iter()
                .find(|(range, _)| range.contains(&byte))
                .and_then(|(_, index)| people.get(*index))
        };
        let text_rect = Rect::from_min_size(origin, galley.size());
        let person_under = |at: Option<egui::Pos2>| {
            at.filter(|at| text_rect.contains(*at))
                .and_then(person_at)
                .filter(|jid| crate::ui::block::state(app, jid).is_some())
        };
        let over_person = response.hovered() && person_under(response.hover_pos()).is_some();
        let clicked_person = response
            .clicked()
            .then(|| person_under(response.interact_pointer_pos()).cloned())
            .flatten();
        // Links: a click on one (or the wheel) opens it.
        let link_at = |pointer: egui::Pos2| {
            let byte = byte_at(pointer);
            rich.links
                .iter()
                .find(|(range, _)| range.contains(&byte))
                .map(|(_, url)| url.clone())
        };
        if crate::ui::link_opened(&response)
            && !rich.links.is_empty()
            && let Some(pointer) = response.interact_pointer_pos().or(response.hover_pos())
            && let Some(url) = link_at(pointer)
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        let over_link = response.hovered()
            && !rich.links.is_empty()
            && response.hover_pos().and_then(link_at).is_some();
        for bar in &quote_bars {
            ui.painter()
                .rect_filled(bar.translate(origin.to_vec2()), 1.5, theme::FAINT);
        }
        egui::text_selection::LabelSelectionState::label_text_selection(
            ui,
            &response,
            origin,
            galley,
            theme::TEXT,
            Stroke::NONE,
        );
        // After the selection, which shows the text cursor over the whole text.
        if over_link || over_person {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if !rich.mentions.is_empty() {
            crate::ui::block::mention_menu(app, &response, &m.chat, clicked_person);
        }
        y += h;
    }
    let _ = y;
    // Footer: time and ticks at the bottom right.
    let footer_right = rect.right() - pad.x;
    let footer_y = rect.bottom() - pad.y - footer.size().y / 2.0;
    if footer_on_media && let Some(media) = media_rect {
        let pill = Rect::from_min_max(
            pos2(media.right() - footer_w - 14.0, media.bottom() - 22.0),
            media.right_bottom() - vec2(4.0, 4.0),
        );
        ui.painter()
            .rect_filled(pill, 9.0, Color32::from_black_alpha(140));
        let cy = pill.center().y;
        let mut right = pill.right() - 6.0;
        if outgoing {
            ticks(ui, right, cy, m.status, 13.0);
            right -= tick_w;
        }
        ui.painter().galley(
            pos2(right - footer.size().x, cy - footer.size().y / 2.0),
            footer,
            Color32::WHITE,
        );
    } else {
        let mut right = footer_right;
        if outgoing {
            ticks(ui, right, footer_y, m.status, 13.0);
            right -= tick_w;
        }
        ui.painter().galley(
            pos2(right - footer.size().x, footer_y - footer.size().y / 2.0),
            footer,
            theme::MUTED,
        );
    }

    if has_reactions && !crate::ui::channels::counts_pill(app, ui, m, rect, outgoing) {
        reactions_pill(app, ui, m, rect, outgoing);
    }

    // A click on the quote goes to the message it answers.
    let on_quote =
        |at: Option<egui::Pos2>| at.is_some_and(|at| quote_rect.is_some_and(|q| q.contains(at)));
    let quote_clicked = response.clicked() && on_quote(response.interact_pointer_pos());
    if quote_clicked && let Some(quote) = &m.quote {
        app.show_quoted(&ui.ctx().clone(), m, quote);
    }
    if response.hovered() && on_quote(response.hover_pos()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked()
        && let Some(r) = media_rect
        && response
            .interact_pointer_pos()
            .is_some_and(|p| r.contains(p))
    {
        match m.body {
            Body::Image { .. } => app.viewer = Some((m.chat.clone(), m.id.clone())),
            Body::Video { .. } => {
                // Downloads (again, after a failure) and plays in the viewer when it is ready.
                app.download(m);
                app.viewer = Some((m.chat.clone(), m.id.clone()));
            }
            // A sound sticker plays its sound once.
            Body::Sticker { sound: true, .. } => {
                crate::ui::stickers::play_sound(app, &ui.ctx().clone(), m)
            }
            _ => {}
        }
    }
    if response.clicked() && !quote_clicked && row.is_some() {
        match &m.body {
            Body::Location {
                latitude,
                longitude,
                ..
            } => {
                ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                    "https://www.google.com/maps?q={latitude},{longitude}"
                )));
            }
            Body::Document { .. } => {
                // Downloads (again, after a failure) and shows in the document viewer.
                app.download(m);
                app.viewer = Some((m.chat.clone(), m.id.clone()));
            }
            _ => {}
        }
    }
    if let Some((card, url)) = card_rect {
        let over = |p: Option<egui::Pos2>| p.is_some_and(|p| card.contains(p));
        if crate::ui::link_opened(&response)
            && over(response.interact_pointer_pos().or(response.hover_pos()))
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        if response.hovered() && over(response.hover_pos()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }
    if response.hovered() && (row.is_some() || media_rect.is_some()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if app.edits.demo_menu.as_deref() == Some(m.id.as_str()) {
        // The demo's open menu (`--demo-chat message-menu`), up and left of the bubble.
        egui::Popup::menu(&response)
            .open(true)
            .at_position(pos2(rect.left() - 220.0, rect.top() - 230.0))
            .show(|ui| message_menu(app, ui, m));
    } else {
        response.context_menu(|ui| message_menu(app, ui, m));
    }
    if let Some(player) = player {
        player.context_menu(|ui| message_menu(app, ui, m));
    }
    row_rect
}

/// How tall a view-once message's row is, and where its text starts.
const VIEW_ONCE_ROW: f32 = 40.0;
const VIEW_ONCE_TEXT: f32 = 40.0;

/// What a view-once bubble says: what it is, and that it opens on the phone (received) or
/// that it was opened (ours, once its receipt says so).
fn view_once_lines(
    kind: ViewOnceKind,
    outgoing: bool,
    status: Status,
) -> (&'static str, Option<&'static str>) {
    if !outgoing {
        return (kind.label(), Some(t!("Open it on your phone")));
    }
    let opened = status == Status::Played;
    (kind.label(), opened.then(|| t!("Opened")))
}

/// A view-once message's row: its sign, then what it is and the muted line under it.
fn paint_view_once(
    ui: &Ui,
    rect: Rect,
    title: Arc<Galley>,
    detail: Option<Arc<Galley>>,
    opened: bool,
) {
    let center = pos2(rect.left() + 16.0, rect.center().y);
    let color = if opened { theme::MUTED } else { theme::ACCENT };
    view_once_sign(ui.painter(), center, 13.0, color);
    let left = rect.left() + VIEW_ONCE_TEXT;
    match detail {
        Some(detail) => {
            let gap = 2.0;
            let total = title.size().y + gap + detail.size().y;
            let top = rect.center().y - total / 2.0;
            let title_h = title.size().y;
            ui.painter().galley(pos2(left, top), title, theme::BRIGHT);
            ui.painter()
                .galley(pos2(left, top + title_h + gap), detail, theme::MUTED);
        }
        None => {
            let top = rect.center().y - title.size().y / 2.0;
            ui.painter().galley(pos2(left, top), title, theme::BRIGHT);
        }
    }
}

/// WhatsApp's view-once sign: a "1" in a ring whose last quarter is dotted.
fn view_once_sign(painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32) {
    use std::f32::consts::{FRAC_PI_2, TAU};
    let point = |angle: f32| center + vec2(angle.cos(), angle.sin()) * radius;
    // The solid part runs three quarters round, from the top clockwise to the left.
    let start = -FRAC_PI_2;
    let solid: Vec<egui::Pos2> = (0..=36)
        .map(|step| point(start + TAU * 0.75 * step as f32 / 36.0))
        .collect();
    painter.add(egui::Shape::line(solid, Stroke::new(radius * 0.16, color)));
    // The dotted quarter, from the left back to the top.
    for dot in 1..=3 {
        let angle = start + TAU * 0.75 + TAU * 0.25 * dot as f32 / 4.0;
        painter.circle_filled(point(angle), radius * 0.09, color);
    }
    painter.text(
        center,
        Align2::CENTER_CENTER,
        "1",
        theme::bold(radius * 1.05),
        color,
    );
}

/// The preview card of a link inside its bubble: the picture at the left when there is one,
/// then the title, the description and the domain.
fn paint_link_card(
    app: &mut App,
    ui: &Ui,
    m: &Message,
    link: &crate::model::LinkPreview,
    rect: Rect,
    outgoing: bool,
) {
    let fill = if outgoing {
        theme::QUOTE_OUT
    } else {
        theme::QUOTE_IN
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    let mut left = rect.left() + 10.0;
    if let Some(bytes) = link.thumb.clone() {
        let picture = Rect::from_min_size(rect.min, vec2(rect.height(), rect.height()));
        let uri = format!("bytes://link-thumb/{}/{}.jpg", m.chat, m.id);
        app.loaded_uris.insert(uri.clone());
        let uv = picture_size(&bytes).map_or(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            |(w, h)| crate::ui::profile::square_crop(w, h),
        );
        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
            .uv(uv)
            .corner_radius(CornerRadius {
                nw: 6,
                sw: 6,
                ne: 0,
                se: 0,
            })
            .show_loading_spinner(false)
            .paint_at(ui, picture);
        left = picture.right() + 10.0;
    }
    let width = rect.right() - 10.0 - left;
    let domain = crate::model::link_domain(&link.url);
    let mut lines: Vec<(String, FontId, Color32)> = Vec::new();
    if let Some(title) = &link.title {
        lines.push((title.clone(), theme::bold(13.5), theme::BRIGHT));
    }
    if let Some(description) = &link.description {
        lines.push((
            description.clone(),
            FontId::proportional(12.5),
            theme::MUTED,
        ));
    }
    lines.push((domain, FontId::proportional(12.0), theme::FAINT));
    let gap = 18.0;
    let mut y = rect.center().y - gap * (lines.len() as f32 - 1.0) / 2.0;
    for (text, font, color) in lines.into_iter().take(3) {
        paint_text(ui, pos2(left, y), &text, font, color, width);
        y += gap;
    }
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte, _)| byte)
}

fn paint_media(app: &mut App, ui: &Ui, m: &Message, rect: Rect, response: &egui::Response) {
    let key = (m.chat.clone(), m.id.clone());
    let state = app.media.get(&key).cloned();
    let gif = matches!(m.body, Body::Video { gif: true, .. });
    // Photos, stickers and GIFs download by themselves, like on the phone.
    let auto = matches!(m.body, Body::Image { .. } | Body::Sticker { .. }) || gif;
    if auto && state.is_none() && !app.demo {
        app.download(m);
    }
    let radius = CornerRadius::same(6);
    if paint_moving(app, ui, m, &key, state.as_ref(), rect) {
        return;
    }
    let ready_preview = match &state {
        Some(Media::Ready(path)) if auto => Some(crate::session::preview_path(path)),
        _ => None,
    };
    if let Some(preview) = ready_preview.filter(|p| p.exists()) {
        let uri = crate::paths::file_uri(&preview);
        app.loaded_uris.insert(uri.clone());
        if !matches!(m.body, Body::Sticker { .. }) {
            ui.painter().rect_filled(rect, radius, theme::SELECTED);
        }
        picture::paint_whole(ui, &egui::Image::from_uri(uri), rect, radius);
    } else {
        let thumb = match &m.body {
            Body::Image { thumb, .. } | Body::Video { thumb, .. } => thumb.clone(),
            _ => None,
        };
        match thumb {
            Some(bytes) => {
                let uri = format!("bytes://thumb/{}/{}.jpg", m.chat, m.id);
                app.loaded_uris.insert(uri.clone());
                ui.painter().rect_filled(rect, radius, theme::SELECTED);
                let image = egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes));
                picture::paint_whole(ui, &image, rect, radius);
            }
            None if !matches!(m.body, Body::Sticker { .. }) => {
                ui.painter().rect_filled(rect, radius, theme::SELECTED);
            }
            None => {}
        }
        match &state {
            Some(Media::Downloading) if auto => {
                ui.painter()
                    .circle_filled(rect.center(), 20.0, Color32::from_black_alpha(140));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "…",
                    theme::bold(18.0),
                    Color32::WHITE,
                );
            }
            Some(Media::Failed(_)) if auto => {
                ui.painter()
                    .circle_filled(rect.center(), 20.0, Color32::from_black_alpha(140));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    glyph::DOWNLOAD,
                    theme::icon(16.0),
                    Color32::WHITE,
                );
            }
            _ => {}
        }
    }
    if let Body::Video { seconds, gif, .. } = &m.body {
        ui.painter()
            .circle_filled(rect.center(), 24.0, Color32::from_black_alpha(150));
        let glyph = if matches!(state, Some(Media::Downloading)) {
            "…"
        } else {
            glyph::PLAY
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph,
            theme::icon(18.0),
            Color32::WHITE,
        );
        let label = if *gif {
            "GIF".to_owned()
        } else {
            clock(*seconds)
        };
        corner_label(ui, rect, &label);
    }
    let _ = response;
}

/// A small dark label at the media's bottom left ("GIF", a video's length).
fn corner_label(ui: &Ui, rect: Rect, label: &str) {
    let pill = Rect::from_min_size(
        rect.left_bottom() + vec2(6.0, -24.0),
        vec2(14.0 + 7.0 * label.len() as f32, 18.0),
    );
    ui.painter()
        .rect_filled(pill, 9.0, Color32::from_black_alpha(140));
    ui.painter().text(
        pill.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        Color32::WHITE,
    );
}

/// Plays an animated sticker or a GIF in its bubble once downloaded; `false` when there is no
/// frame to show yet (the still preview or the thumbnail is drawn instead).
fn paint_moving(
    app: &mut App,
    ui: &Ui,
    m: &Message,
    key: &(String, String),
    state: Option<&Media>,
    rect: Rect,
) -> bool {
    let Some(Media::Ready(path)) = state else {
        return false;
    };
    let ctx = ui.ctx().clone();
    match &m.body {
        // Whether it moves is read from its file: many senders never mark it animated.
        Body::Sticker { .. } => {
            let Some(texture) = app.playback.sticker(&ctx, key, path) else {
                return false;
            };
            let size = picture::contain(texture.size, rect.size(), f32::INFINITY);
            egui::Image::from_texture(texture)
                .paint_at(ui, Rect::from_center_size(rect.center(), size));
            true
        }
        // Not under the viewer: it covers the chat, and the cap is better spent there.
        Body::Video { gif: true, .. } if app.viewer.is_none() => {
            let scale = ctx.pixels_per_point();
            let pixels = [
                (rect.width() * scale).round() as u32,
                (rect.height() * scale).round() as u32,
            ];
            let Some(texture) = app.playback.gif(&ctx, key, path, pixels) else {
                return false;
            };
            ui.painter().rect_filled(rect, 6.0, theme::SELECTED);
            let (shown, uv) = picture::place(texture.size, rect);
            egui::Image::from_texture(texture)
                .uv(uv)
                .corner_radius(CornerRadius::same(6))
                .paint_at(ui, shown);
            corner_label(ui, rect, "GIF");
            true
        }
        _ => false,
    }
}

/// Room under the "Forwarded" line.
const FORWARDED_GAP: f32 = 3.0;

/// "Forwarded" (or "Forwarded many times") with its arrow, at the top of a forwarded message,
/// as the phone shows it.
fn forwarded_label(ui: &Ui, m: &Message, width: f32) -> Option<Arc<Galley>> {
    if !m.forwarded {
        return None;
    }
    let text = if m.forwarded_many {
        t!("Forwarded many times")
    } else {
        t!("Forwarded")
    };
    let mut job = LayoutJob::default();
    let arrow = egui::TextFormat {
        font_id: theme::icon(12.0),
        color: theme::MUTED,
        valign: Align::Center,
        ..Default::default()
    };
    // Twice the arrow for a long chain, like the phone's double arrow.
    let arrows = if m.forwarded_many {
        format!("{0}{0}", glyph::FORWARD)
    } else {
        glyph::FORWARD.to_owned()
    };
    job.append(&arrows, 0.0, arrow);
    job.append(
        text,
        4.0,
        egui::TextFormat {
            font_id: FontId::proportional(12.5),
            color: theme::MUTED,
            italics: true,
            valign: Align::Center,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping::truncate_at_width(width.max(10.0));
    Some(ui.painter().layout_job(job))
}

/// How tall a document's first page shows over its row (its top, where the title is).
const DOC_PREVIEW_H: f32 = 150.0;

/// What a document bubble shows of its first page.
enum DocPreview {
    /// The PDF on disk, its page drawn here (sharper than the sender's).
    Page(std::path::PathBuf),
    /// The page is being drawn.
    Drawing,
    /// The picture the sender's phone made.
    Sent(Arc<[u8]>),
}

/// A document's first page, when there is one to show: drawn here from the downloaded PDF, or
/// the picture the sender's phone sent with it.
fn document_preview(app: &mut App, ui: &Ui, m: &Message) -> Option<DocPreview> {
    let Body::Document { name, thumb, .. } = &m.body else {
        return None;
    };
    let sent = thumb.clone().map(DocPreview::Sent);
    let pdf = crate::i18n::shown(name)
        .to_ascii_lowercase()
        .ends_with(".pdf");
    if !pdf {
        return sent;
    }
    let key = (m.chat.clone(), m.id.clone());
    let path = match app.media.get(&key) {
        Some(Media::Ready(path)) => Some(path.clone()),
        Some(_) => None,
        None => app.thumbs.stored_file(&app.db, app.demo, m),
    };
    let Some(path) = path else {
        return sent;
    };
    match app
        .thumbs
        .get(ui.ctx(), &path, crate::thumbs::Kind::PagePreview)
    {
        crate::thumbs::Thumb::Ready(page) => Some(DocPreview::Page(page)),
        crate::thumbs::Thumb::Making => sent.or(Some(DocPreview::Drawing)),
        crate::thumbs::Thumb::Failed => sent,
    }
}

fn paint_document_preview(app: &mut App, ui: &Ui, m: &Message, preview: &DocPreview, rect: Rect) {
    use crate::ui::profile::{Crop, paint_file, top_crop};
    let radius = CornerRadius::same(6);
    // Pages are white: the picture is laid on white, which also shows while it loads.
    ui.painter().rect_filled(rect, radius, Color32::WHITE);
    match preview {
        DocPreview::Page(page) => {
            paint_file(app, ui, page, rect, radius, Crop::Top);
        }
        DocPreview::Drawing => {}
        DocPreview::Sent(bytes) => {
            let uri = format!("bytes://docthumb/{}/{}.jpg", m.chat, m.id);
            app.loaded_uris.insert(uri.clone());
            let image = egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()));
            if let Ok(egui::load::TexturePoll::Ready { texture }) =
                image.load_for_size(ui.ctx(), rect.size())
            {
                let uv = top_crop(texture.size.x as u32, texture.size.y as u32, rect.size());
                egui::Image::from_texture(texture)
                    .uv(uv)
                    .corner_radius(radius)
                    .paint_at(ui, rect);
            }
        }
    }
}

/// Whether a message is a song or recording sent as a file (an MP3, an Ogg, a WAV...).
fn audio_document(m: &Message) -> bool {
    let Body::Document { name, .. } = &m.body else {
        return false;
    };
    crate::docview::media_kind(std::path::Path::new(crate::i18n::shown(name).as_ref()))
        == Some(crate::docview::MediaKind::Audio)
}

/// The round icon at the start of a row (a document's, or its play button).
fn row_icon(row: Rect) -> Rect {
    Rect::from_center_size(pos2(row.left() + 24.0, row.center().y), vec2(32.0, 32.0))
}

fn paint_row(app: &App, ui: &Ui, m: &Message, row: &Row, rect: Rect, outgoing: bool) {
    ui.painter().rect_filled(
        rect,
        6.0,
        if outgoing {
            theme::QUOTE_OUT
        } else {
            theme::QUOTE_IN
        },
    );
    let icon = row_icon(rect);
    ui.painter()
        .circle_filled(icon.center(), 16.0, theme::ACCENT.gamma_multiply(0.22));
    let state = app.media.get(&(m.chat.clone(), m.id.clone()));
    // An audio file's own player, once it was started here.
    let player = audio_document(m)
        .then(|| {
            app.voice
                .as_ref()
                .filter(|v| v.chat == m.chat && v.id == m.id)
                .map(|v| &v.player)
        })
        .flatten();
    if player.is_some_and(|p| p.playing()) {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(250));
    }
    let glyph = match (state, player) {
        (Some(Media::Downloading), _) => "…",
        (_, Some(p)) if p.error().is_none() && !p.loaded() => "…",
        (_, Some(p)) if p.playing() => glyph::PAUSE,
        _ if audio_document(m) => glyph::PLAY,
        _ => row.glyph,
    };
    ui.painter().text(
        icon.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon(15.0),
        theme::ACCENT,
    );
    let left = rect.left() + 48.0;
    let width = rect.right() - left - 8.0;
    paint_text(
        ui,
        pos2(left, rect.center().y - 8.0),
        &row.title,
        FontId::proportional(14.0),
        theme::BRIGHT,
        width,
    );
    let detail = match (state, player) {
        (Some(Media::Downloading), _) => t!("Downloading…").to_owned(),
        (Some(Media::Failed(_)), _) => t!("Download failed, click to retry").to_owned(),
        (_, Some(p)) => match p.error() {
            Some(error) => error,
            None if p.loaded() => {
                let (played, total) = p.times();
                format!(
                    "{} / {} · {}",
                    clock(played as u32),
                    clock(total as u32),
                    crate::ui::voice::speed_label(app.voice_speed)
                )
            }
            None => t!("Loading…").to_owned(),
        },
        _ => row.detail.clone(),
    };
    paint_text(
        ui,
        pos2(left, rect.center().y + 10.0),
        &detail,
        FontId::proportional(12.0),
        theme::MUTED,
        width,
    );
}

fn reactions_pill(app: &App, ui: &Ui, m: &Message, bubble: Rect, outgoing: bool) {
    let mut emojis: Vec<&str> = Vec::new();
    for reaction in &m.reactions {
        if !emojis.contains(&reaction.emoji.as_str()) {
            emojis.push(&reaction.emoji);
        }
    }
    emojis.truncate(3);
    let mut text = emojis.concat();
    if m.reactions.len() > 1 {
        text.push_str(&format!(" {}", m.reactions.len()));
    }
    let galley = single_line(ui, &text, FontId::proportional(13.0), theme::TEXT, 200.0);
    let size = galley.size() + vec2(14.0, 6.0);
    let x = if outgoing {
        bubble.right() - size.x - 10.0
    } else {
        bubble.left() + 10.0
    };
    let pill = Rect::from_min_size(pos2(x, bubble.bottom() - 4.0), size);
    ui.painter().rect(
        pill,
        11.0,
        theme::BAR,
        Stroke::new(2.0, theme::CHAT),
        egui::StrokeKind::Outside,
    );
    ui.painter()
        .galley(pill.min + vec2(7.0, 3.0), galley, theme::TEXT);
    let hover = ui.interact(
        pill,
        egui::Id::unique(("reactions", &m.chat, &m.id)),
        Sense::hover(),
    );
    hover.on_hover_ui(|ui| {
        for reaction in &m.reactions {
            ui.label(format!(
                "{} {}",
                reaction.emoji,
                app.person_name(&reaction.sender)
            ));
        }
    });
}

/// Who a quote names: its author, with the group's name when the quoted message is in a group
/// (`from`) other than this chat (a private reply). Only a group in the list is named: whoever
/// sent the reply says which one it is.
fn quoted_from(app: &App, who: String, from: Option<&str>, chat: &str) -> String {
    let group = from
        .filter(|from| *from != chat)
        .and_then(|from| app.chats.iter().find(|c| c.id == from));
    match group {
        Some(group) => format!("{who} · {}", app.chat_title(group)),
        None => who,
    }
}

/// The menu of a photo, video, document or link shown out of its chat (the Media section, the
/// info panel): what [`media_entries`] says.
pub(super) fn media_menu(app: &mut App, response: &egui::Response, m: &Message) {
    response.context_menu(|ui| {
        media_entries(app, ui, m);
    });
}

/// "Show in chat", then everything the message's menu offers in its chat; what is written there
/// (a reply, an edit) opens it. Returns whether it went to the chat.
pub(super) fn media_entries(app: &mut App, ui: &mut Ui, m: &Message) -> bool {
    let mut shown = false;
    let label = crate::ui::icon_text(ui, glyph::CHATS, t!("Show in chat"), None, true);
    if ui.button(label).clicked() {
        app.show_in_chat(&ui.ctx().clone(), &m.chat, &m.id);
        shown = true;
        ui.close();
    }
    ui.separator();
    // The lists of media carry no reactions, and keep a message as it was when they were read.
    let stored = app.db.message(&m.chat, &m.id).ok().flatten();
    message_menu(app, ui, stored.as_ref().unwrap_or(m));
    shown
}

/// A message's menu. Replying, editing and the like open its chat when it is not on screen.
fn message_menu(app: &mut App, ui: &mut Ui, m: &Message) {
    // A channel update takes reactions only (no replies), counted by the channel.
    if !matches!(m.body, Body::Deleted) && !crate::ui::channels::reaction_row(app, ui, m) {
        ui.horizontal(|ui| {
            let mine = m
                .reactions
                .iter()
                .find(|r| app.is_me(&r.sender))
                .map(|r| r.emoji.clone());
            for emoji in QUICK_REACTIONS {
                let selected = mine.as_deref() == Some(emoji);
                let button = egui::Button::new(RichText::new(emoji).size(18.0))
                    .selected(selected)
                    .frame(selected);
                if ui.add(button).clicked() {
                    let emoji = if selected {
                        String::new()
                    } else {
                        emoji.to_owned()
                    };
                    app.send(crate::session::Command::React {
                        chat: m.chat.clone(),
                        target: m.id.clone(),
                        emoji,
                    });
                    ui.close();
                }
            }
        });
        ui.separator();
        let reply = crate::ui::icon_text(ui, glyph::REPLY, t!("Reply"), None, true);
        if ui.button(reply).clicked() {
            app.reply_in_chat(&ui.ctx().clone(), m);
            ui.close();
        }
        if app.private_chat_of(m).is_some() {
            let private = crate::ui::icon_text(ui, glyph::REPLY, t!("Reply privately"), None, true);
            if ui.button(private).clicked() {
                app.reply_in_private(&ui.ctx().clone(), m);
                ui.close();
            }
        }
        crate::ui::edits::edit_entry(app, ui, m);
    }
    // A message still on its way, or one that failed, has nothing to send on yet.
    if m.body.forwardable() && !matches!(m.status, Status::Pending | Status::Failed) {
        let forward = crate::ui::icon_text(ui, glyph::FORWARD, t!("Forward"), None, true);
        if ui.button(forward).clicked() {
            app.start_forward(vec![(m.chat.clone(), m.id.clone())], false);
            ui.close();
        }
    }
    let text = match &m.body {
        Body::Text(text) => Some(crate::i18n::shown(text).into_owned()),
        Body::Image { caption, .. }
        | Body::Video { caption, .. }
        | Body::Document { caption, .. } => caption.clone(),
        _ => None,
    };
    if let Some(text) = text.filter(|t| !t.is_empty())
        && ui.button(t!("Copy text")).clicked()
    {
        ui.ctx().copy_text(text);
        ui.close();
    }
    if m.body.has_media() {
        let key = (m.chat.clone(), m.id.clone());
        if let Some(Media::Ready(path)) = app.media.get(&key).cloned() {
            let open = if crate::app::plays_inside(&m.body) {
                t!("Open in another app")
            } else {
                t!("Open")
            };
            if ui.button(open).clicked() {
                open_file(&path);
                ui.close();
            }
            let picture = matches!(m.body, Body::Image { .. } | Body::Sticker { .. })
                || crate::docview::media_kind(&path) == Some(crate::docview::MediaKind::Picture);
            if picture && ui.button(t!("Copy image")).clicked() {
                // A vector sticker is no picture: its preview is.
                let picture = if is_vector_file(&path) {
                    crate::session::preview_path(&path)
                } else {
                    path.clone()
                };
                copy_image(ui.ctx(), &picture);
                ui.close();
            }
            if ui.button(t!("Save as…")).clicked() {
                save_as(&path);
                ui.close();
            }
        } else if ui.button(t!("Download")).clicked() {
            app.download(m);
            ui.close();
        }
    }
    crate::ui::stickers::menu_entry(app, ui, m);
    // Channel updates cannot be pinned.
    if !crate::channels::is_channel(&m.chat) {
        crate::ui::pins::menu_entry(app, ui, m);
    }
    crate::ui::voice::menu_entry(app, ui, m);
    crate::ui::starred::menu_entry(app, ui, m);
    crate::ui::edits::delete_entry(app, ui, m);
    ui.separator();
    let when = Local
        .timestamp_opt(m.ts, 0)
        .single()
        .map(|t| t.format("%d/%m/%Y %H:%M").to_string())
        .unwrap_or_default();
    ui.label(RichText::new(when).size(11.5).color(theme::FAINT));
}

/// Whether a downloaded sticker is a vector one (Lottie), by its first bytes.
fn is_vector_file(path: &std::path::Path) -> bool {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(64);
    std::fs::File::open(path)
        .and_then(|file| file.take(64).read_to_end(&mut head))
        .is_ok_and(|_| crate::playback::lottie::is_vector(&head))
}

/// Puts a downloaded picture on the clipboard, replacing whatever was copied before.
fn copy_image(ctx: &egui::Context, path: &std::path::Path) {
    let picture = std::fs::read(path)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::playback::picture::decode(&bytes));
    match picture {
        Ok(picture) => {
            let rgba = picture.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            ctx.copy_image(egui::ColorImage::from_rgba_unmultiplied(
                size,
                rgba.as_raw(),
            ));
        }
        Err(error) => crate::paths::debug_log(&format!("copy image: {error}")),
    }
}

pub(super) fn save_as(path: &std::path::Path) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(target) = rfd::FileDialog::new().set_file_name(name).save_file()
        && std::fs::copy(path, &target).is_ok()
        // Windows copies the mark of the web along with the file (an alternate stream); macOS'
        // copy is not promised to keep extended attributes, so the copy is quarantined itself.
        && cfg!(target_os = "macos")
    {
        crate::session::mark_from_internet(&target);
    }
}

/// The composer's text box, which the expressions panel types emoji into.
pub(crate) fn composer_id(chat_id: &str) -> egui::Id {
    egui::Id::unique(("composer", chat_id))
}

/// The scroll area of a message box: as tall as its text up to a third of the window, then it
/// scrolls.
pub(super) fn growing_box<R>(ui: &mut Ui, chat_id: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let most = (ui.ctx().content_rect().height() * 0.35).clamp(100.0, 360.0);
    // Top down: a row's layout would centre the text in all the height it may take.
    ui.vertical(|ui| {
        // The panel around it only has the room its last frame needed: without a minimum as
        // tall as the maximum, the box would stay at one line for ever. Shorter text still
        // shrinks it.
        egui::ScrollArea::vertical()
            .id_salt(("composer-scroll", chat_id))
            .max_height(most)
            .min_scrolled_height(most)
            .stick_to_bottom(true)
            .show(ui, contents)
            .inner
    })
    .inner
}

fn composer(app: &mut App, ui: &mut Ui, chat_id: &str) {
    if crate::ui::channels::footer(app, ui, chat_id) {
        return;
    }
    // Escape closes the expressions panel first, then the edit or the reply, and only then the
    // pending files (the viewer, drawn over everything, takes it before all of them).
    if app.expressions.is_open_in(chat_id)
        && app.viewer.is_none()
        && app.photo.is_none()
        && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.expressions.close();
        app.focus_composer = true;
    }
    // "/" and a shortcut: the quick replies, which take Enter, the arrows and Esc first.
    crate::ui::business::quick_reply_picker(app, ui, chat_id);
    // "@" and a name: the group's members, the same way.
    crate::ui::mentions::picker(app, ui, chat_id);
    let id = composer_id(chat_id);
    // Up arrow in the empty box edits our last message; the bar above says what is edited.
    crate::ui::edits::up_arrow(app, ui, chat_id, id);
    let editing = crate::ui::edits::edit_bar(app, ui, chat_id);
    let replying = app.reply_to.is_some();
    if let Some(reply) = app.reply_to.clone().filter(|_| !editing) {
        let mut close = false;
        Frame::new()
            .fill(theme::INPUT)
            .corner_radius(8.0)
            .inner_margin(Margin {
                left: 12,
                right: 8,
                top: 6,
                bottom: 6,
            })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let who = app.person_name(&reply.sender);
                        let who = quoted_from(app, who, Some(&reply.chat), chat_id);
                        ui.add(
                            egui::Label::new(
                                RichText::new(t!("Replying to {who}", who = who))
                                    .font(theme::bold(12.5))
                                    .color(theme::name_color(&reply.sender)),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(reply.body.summary())
                                    .size(13.0)
                                    .color(theme::MUTED),
                            )
                            .truncate(),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if icon_button(ui, glyph::CLOSE, t!("Cancel reply"), 28.0).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if close || ui.input(|i| i.key_pressed(Key::Escape)) {
            app.reply_to = None;
        }
        ui.add_space(6.0);
    }
    // Files waiting to be sent stay aside while a message is edited.
    if !editing {
        attachments(app, ui, chat_id, replying);
    }
    if crate::ui::voice::recording_bar(app, ui, chat_id) {
        return;
    }
    let mut send = false;
    // Enter, or Ctrl+Enter (Settings > Chats > Enter is send); not while a dialog is open.
    if ui.memory(|m| m.has_focus(id))
        && !crate::ui::edits::dialog_open(app)
        && crate::settings::send_key(ui)
    {
        send = true;
    }
    let mut draft = app.drafts.remove(chat_id).unwrap_or_default();
    let has_files = !editing && app.pending.contains_key(chat_id);
    let mut changed = crate::ui::formatting::shortcuts(ui, id, &mut draft);
    ui.horizontal_top(|ui| {
        // The buttons stay beside the box's last line while it grows, so the box goes first.
        ui.set_min_height(40.0);
        let start = ui.cursor().left();
        let buttons = if editing { 1.0 } else { 2.0 };
        ui.add_space(buttons * (38.0 + ui.spacing().item_spacing.x));
        let send_room = 46.0;
        let text_box = Frame::new()
            .fill(theme::INPUT)
            .corner_radius(20.0)
            .inner_margin(Margin::symmetric(14, 9))
            .show(ui, |ui| {
                let width = ui.available_width() - send_room - 28.0;
                growing_box(ui, chat_id, |ui| {
                    let mut layouter = crate::ui::formatting::layouter(
                        15.0,
                        theme::TEXT,
                        app.mentioned_in(chat_id),
                    );
                    let response = ui.add(
                        TextEdit::multiline(&mut draft)
                            .id(id)
                            .layouter(&mut layouter)
                            .hint_text(if has_files {
                                t!("Add a caption")
                            } else {
                                t!("Type a message")
                            })
                            .desired_rows(1)
                            .desired_width(width)
                            .frame(Frame::NONE)
                            .font(FontId::proportional(15.0)),
                    );
                    changed |= response.changed();
                    response.context_menu(|ui| {
                        changed |= crate::ui::formatting::menu(ui, id, &mut draft);
                    });
                    if app.focus_composer {
                        response.request_focus();
                        app.focus_composer = false;
                    }
                    crate::ui::edits::place_cursor(app, ui.ctx(), id, &draft);
                });
            })
            .response
            .rect;
        let line = text_box.bottom() - 19.0;
        let mut left = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("composer-left")
                .max_rect(Rect::from_min_max(
                    pos2(start, line - 19.0),
                    pos2(text_box.left(), line + 19.0),
                ))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        crate::ui::expressions::button(app, &mut left, chat_id);
        if !editing {
            crate::ui::attach::button(app, &mut left);
        }
        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("composer-right")
                .max_rect(Rect::from_min_size(
                    pos2(text_box.right() + ui.spacing().item_spacing.x, line - 20.0),
                    vec2(40.0, 40.0),
                ))
                .layout(egui::Layout::left_to_right(Align::Center)),
        );
        let ui = &mut right;
        let active = has_files || !draft.trim().is_empty();
        if !active && !editing {
            // Nothing to send: the microphone records a voice message instead.
            crate::ui::voice::mic_button(app, ui, chat_id);
            return;
        }
        let sense = if active {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(40.0, 40.0), sense);
        ui.painter().circle_filled(
            rect.center(),
            20.0,
            if active { theme::ACCENT } else { theme::INPUT },
        );
        // An edit is saved with a tick, as on the phone.
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            if editing { glyph::CHECK } else { glyph::SEND },
            theme::icon(16.0),
            if active { theme::CHAT } else { theme::MUTED },
        );
        let response = if editing {
            response.on_hover_text(t!("Save"))
        } else {
            response
        };
        if response.clicked() {
            send = true;
        }
    });
    if !draft.is_empty() {
        app.drafts.insert(chat_id.to_owned(), draft);
    }
    // An edit says nothing while it is typed.
    if changed && !editing {
        app.typed();
    }
    if send && editing {
        app.save_edit();
    } else if send {
        app.send_draft();
        app.focus_composer = true;
    }
}

const PICTURES: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
/// Bigger pictures show as a file tile: decoding them only for a preview costs too much memory.
const PREVIEW_MAX_BYTES: u64 = 25 * 1024 * 1024;

/// The files waiting to be sent: a tile each (picture or file name) with a remove button.
fn attachments(app: &mut App, ui: &mut Ui, chat_id: &str, replying: bool) {
    let Some(files) = app.pending.get(chat_id).cloned() else {
        return;
    };
    let mut remove = None;
    let mut clear = false;
    ui.horizontal(|ui| {
        let count = files.len();
        ui.label(
            RichText::new(tn!("{n} file to send|{n} files to send", n = count))
                .size(13.0)
                .color(theme::MUTED),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            if icon_button(ui, glyph::CLOSE, t!("Remove all"), 24.0).clicked() {
                clear = true;
            }
        });
    });
    egui::ScrollArea::horizontal()
        .id_salt(("pending", chat_id))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, path) in files.iter().enumerate() {
                    if attachment_tile(app, ui, path).clicked() {
                        remove = Some(index);
                    }
                }
            });
        });
    ui.add_space(6.0);
    if clear || (!replying && ui.input(|i| i.key_pressed(Key::Escape))) {
        app.pending.remove(chat_id);
    } else if let Some(index) = remove {
        app.unattach(chat_id, index);
    }
}

/// One pending file; the response is its remove button.
fn attachment_tile(app: &mut App, ui: &mut Ui, path: &std::path::Path) -> egui::Response {
    let side = 84.0;
    let (rect, tile) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    let radius = CornerRadius::same(8);
    ui.painter().rect_filled(rect, radius, theme::INPUT);
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= PREVIEW_MAX_BYTES);
    let mut drawn = false;
    // Pictures picked as documents show as files: that is how they go.
    let document = app.attach_menu.documents.contains(path);
    if PICTURES.contains(&extension.as_str()) && small && !document {
        let uri = crate::paths::file_uri(path);
        app.loaded_uris.insert(uri.clone());
        let image = egui::Image::from_uri(uri)
            .corner_radius(radius)
            .show_loading_spinner(false);
        // Cover the square tile: crop the longer side.
        if let Ok(poll) = image.load_for_size(ui.ctx(), rect.size())
            && let Some(size) = poll.size()
            && size.x > 0.0
            && size.y > 0.0
        {
            let (w, h) = if size.x > size.y {
                (size.y / size.x, 1.0)
            } else {
                (1.0, size.x / size.y)
            };
            let uv = Rect::from_center_size(egui::pos2(0.5, 0.5), vec2(w, h));
            image.uv(uv).paint_at(ui, rect);
            drawn = true;
        }
    }
    if !drawn {
        ui.painter().text(
            rect.center() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            glyph::DOCUMENT,
            theme::icon(24.0),
            theme::MUTED,
        );
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let galley =
            ui.painter()
                .layout(name, FontId::proportional(11.0), theme::TEXT, side - 10.0);
        let at = egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y + 6.0,
        );
        ui.painter()
            .with_clip_rect(rect.shrink(4.0))
            .galley(at, galley, theme::TEXT);
    }
    tile.on_hover_text(path.display().to_string());
    if !document && crate::ui::attach::can_go_view_once(path) {
        view_once_toggle(app, ui, path, rect);
    }
    // A bare X in the corner, with a soft shadow so it reads over a picture.
    let x = Rect::from_center_size(rect.right_top() + vec2(-13.0, 13.0), vec2(22.0, 22.0));
    let response = ui
        .interact(x, ui.scope_id().with(("unattach", path)), Sense::click())
        .on_hover_text(t!("Remove"));
    let color = if response.hovered() {
        theme::BRIGHT
    } else {
        Color32::WHITE
    };
    ui.painter().text(
        x.center() + vec2(1.0, 1.0),
        Align2::CENTER_CENTER,
        glyph::CLOSE,
        theme::icon(12.0),
        Color32::from_black_alpha(200),
    );
    ui.painter().text(
        x.center(),
        Align2::CENTER_CENTER,
        glyph::CLOSE,
        theme::icon(12.0),
        color,
    );
    response
}

/// The "1" at a waiting photo's or video's bottom right: on, it goes view once (the other side
/// opens it one time, on their phone).
fn view_once_toggle(app: &mut App, ui: &mut Ui, path: &std::path::Path, tile: Rect) {
    let on = app.attach_menu.view_once.contains(path);
    let spot = Rect::from_center_size(tile.right_bottom() + vec2(-17.0, -17.0), vec2(28.0, 28.0));
    let response = ui
        .interact(
            spot,
            ui.scope_id().with(("view once", path)),
            Sense::click(),
        )
        .on_hover_text(if on {
            t!("View once: they can open it one time")
        } else {
            t!("Send view once")
        });
    if response.clicked() {
        if on {
            app.attach_menu.view_once.remove(path);
        } else {
            app.attach_menu.view_once.insert(path.to_owned());
        }
    }
    let on = app.attach_menu.view_once.contains(path);
    let painter = ui.painter();
    if on {
        painter.rect_stroke(
            tile,
            CornerRadius::same(8),
            Stroke::new(2.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
        painter.circle_filled(spot.center(), 13.0, theme::ACCENT);
        view_once_sign(painter, spot.center(), 9.0, theme::CHAT);
    } else {
        let shade = if response.hovered() { 190 } else { 150 };
        painter.circle_filled(spot.center(), 13.0, Color32::from_black_alpha(shade));
        view_once_sign(painter, spot.center(), 9.0, Color32::WHITE);
    }
}

pub(super) fn viewer(app: &mut App, ctx: &egui::Context) {
    let Some((chat, id)) = app.viewer.clone() else {
        return;
    };
    // Opened from the chat, or from the info panel's media.
    let Some(message) = app
        .messages
        .iter()
        .find(|m| m.chat == chat && m.id == id)
        .or_else(|| app.profile.as_ref().and_then(|p| p.message(&chat, &id)))
        .or_else(|| app.gallery.as_ref().and_then(|g| g.message(&chat, &id)))
        .cloned()
    else {
        app.viewer = None;
        return;
    };
    let state = app.media.get(&(chat.clone(), id.clone())).cloned();
    if state.is_none() {
        app.download(&message);
    }
    if matches!(message.body, Body::Document { .. }) {
        crate::ui::docview::show(app, ctx, &message, state.as_ref());
        return;
    }
    let video = matches!(message.body, Body::Video { .. });
    let screen = ctx.content_rect();
    // Escape and a click outside close an open menu first.
    let menu_open = egui::Popup::is_any_open(ctx);
    let mut close = !menu_open && ctx.input(|i| i.key_pressed(Key::Escape));
    egui::Area::new(egui::Id::unique("viewer"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let background = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(225));
            let bar = Rect::from_min_size(screen.min, vec2(screen.width(), 56.0));
            let who = app.person_name(&message.sender);
            paint_text(
                ui,
                pos2(bar.left() + 20.0, bar.center().y),
                &who,
                theme::bold(15.0),
                theme::BRIGHT,
                400.0,
            );
            let controls = if video {
                crate::ui::player::HEIGHT + 16.0
            } else {
                0.0
            };
            let area = Rect::from_min_max(
                pos2(screen.left() + 40.0, bar.bottom() + 10.0),
                screen.max - vec2(40.0, 30.0 + controls),
            );
            // Clicks here do not close the viewer.
            let keep = if video {
                show_video(app, ui, &message, state.as_ref(), area)
            } else {
                vec![show_picture(app, ui, &message, state.as_ref(), area)]
            };
            let mut x = bar.right() - 28.0;
            let mut buttons = ui.new_child(egui::UiBuilder::new().max_rect(
                Rect::from_center_size(pos2(x, bar.center().y), vec2(36.0, 36.0)),
            ));
            if icon_button(&mut buttons, glyph::CLOSE, t!("Close"), 36.0).clicked() {
                close = true;
            }
            if let Some(Media::Ready(path)) = &state {
                x -= 44.0;
                let mut buttons = ui.new_child(egui::UiBuilder::new().max_rect(
                    Rect::from_center_size(pos2(x, bar.center().y), vec2(36.0, 36.0)),
                ));
                if icon_button(&mut buttons, glyph::DOWNLOAD, t!("Save as…"), 36.0).clicked() {
                    save_as(path);
                }
                x -= 44.0;
                let mut buttons = ui.new_child(egui::UiBuilder::new().max_rect(
                    Rect::from_center_size(pos2(x, bar.center().y), vec2(36.0, 36.0)),
                ));
                if icon_button(
                    &mut buttons,
                    glyph::OPEN_OUTSIDE,
                    t!("Open in another app"),
                    36.0,
                )
                .clicked()
                {
                    app.playback.pause_viewer();
                    open_file(path);
                }
            }
            // The message's menu, over the picture and around it; a video takes its own clicks.
            let mut spot = background.clone();
            if video && let Some(player) = ctx.read_response(egui::Id::unique("viewer-video")) {
                spot = spot.union(player);
            }
            if viewer_menu(app, &spot, &message) {
                close = true;
            }
            if background.clicked() && !menu_open {
                let pointer = background.interact_pointer_pos().unwrap_or_default();
                if !keep.iter().any(|rect| rect.contains(pointer)) {
                    close = true;
                }
            }
        });
    if close {
        app.viewer = None;
        // A playing video stops and frees its decoder, frames and speakers now.
        app.playback.close_viewer();
        // The full picture can be tens of megabytes on the graphics card: let it go now.
        if let Some(Media::Ready(path)) = &state
            && !video
        {
            ctx.forget_image(&crate::paths::file_uri(path));
        }
    }
}

/// The message's right-click menu in a viewer; returns whether what was picked goes on outside
/// of it (its chat, a reply, an edit, the forward and delete dialogs).
pub(super) fn viewer_menu(app: &mut App, spot: &egui::Response, m: &Message) -> bool {
    let focus = std::mem::take(&mut app.focus_composer);
    let mut shown = false;
    spot.context_menu(|ui| shown = media_entries(app, ui, m));
    let leaves =
        shown || app.focus_composer || app.forwarding.is_some() || app.edits.delete.is_some();
    app.focus_composer |= focus;
    leaves
}

/// A photo, as big as fits; returns where it is drawn.
fn show_picture(
    app: &mut App,
    ui: &Ui,
    message: &Message,
    state: Option<&Media>,
    area: Rect,
) -> Rect {
    let (declared, thumb) = match &message.body {
        Body::Image {
            width,
            height,
            thumb,
            ..
        } => (
            (*width > 0 && *height > 0).then(|| vec2(*width as f32, *height as f32)),
            thumb.as_ref(),
        ),
        _ => (None, None),
    };
    // Small pictures grow to twice their size at most, big ones never past their own.
    let shown = |size: Vec2| {
        let most = if size.x < 400.0 { 2.0 } else { 1.0 };
        picture::contain(size, area.size(), most)
    };
    // Until the file is decoded: what the message says, else the thumbnail's shape.
    let expected = declared.map(shown).unwrap_or_else(|| {
        let size = thumb
            .and_then(|bytes| picture_size(bytes))
            .map_or(vec2(4.0, 3.0), |(w, h)| vec2(w as f32, h as f32));
        picture::contain(size, area.size(), f32::INFINITY)
    });
    let mut picture = Rect::from_center_size(area.center(), expected);
    let mut drawn = false;
    if let Some(Media::Ready(path)) = state {
        let uri = crate::paths::file_uri(path);
        app.loaded_uris.insert(uri.clone());
        if let Ok(egui::load::TexturePoll::Ready { texture }) =
            egui::Image::from_uri(uri).load_for_size(ui.ctx(), expected)
        {
            // The file's own shape, whatever its message said.
            picture = Rect::from_center_size(area.center(), shown(texture.size));
            egui::Image::from_texture(texture).paint_at(ui, picture);
            drawn = true;
        }
    }
    if !drawn && let Some(bytes) = thumb {
        let uri = format!("bytes://thumb/{}/{}.jpg", message.chat, message.id);
        app.loaded_uris.insert(uri.clone());
        let image = egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()));
        picture::paint_whole(ui, &image, picture, CornerRadius::ZERO);
    }
    if matches!(state, Some(Media::Downloading) | None) {
        ui.painter().text(
            picture.center(),
            Align2::CENTER_CENTER,
            t!("Downloading…"),
            theme::bold(16.0),
            Color32::WHITE,
        );
    }
    picture
}

/// A video (or a GIF, looping and silent) playing in the viewer with its controls under it;
/// returns where they are drawn.
fn show_video(
    app: &mut App,
    ui: &mut Ui,
    message: &Message,
    state: Option<&Media>,
    area: Rect,
) -> Vec<Rect> {
    let Body::Video { thumb, gif, .. } = &message.body else {
        return Vec::new();
    };
    let key = (message.chat.clone(), message.id.clone());
    play_video(app, ui, &key, state, thumb.as_ref(), *gif, area)
}

/// The video of the message `key` (its file's download is `state`) playing in `area`, its
/// controls under it: a video message's, or a video sent as a document. Returns where they are
/// drawn.
pub(super) fn play_video(
    app: &mut App,
    ui: &mut Ui,
    key: &(String, String),
    state: Option<&Media>,
    thumb: Option<&Arc<[u8]>>,
    gif: bool,
    area: Rect,
) -> Vec<Rect> {
    let ctx = ui.ctx().clone();
    let player = match state {
        Some(Media::Ready(path)) => {
            // Never decoded bigger than the screen can show (nor than a texture can hold).
            let limit = crate::ui::MAX_TEXTURE_SIDE as f32;
            let screen = ctx
                .input(|i| i.viewport().monitor_size)
                .map_or(vec2(limit, limit), |size| size * ctx.pixels_per_point());
            let max_size = [
                screen.x.min(limit).max(64.0) as u32,
                screen.y.min(limit).max(64.0) as u32,
            ];
            Some(app.playback.viewer(&ctx, key, path, gif, max_size))
        }
        _ => None,
    };
    let thumb_size = thumb
        .map(|bytes| &bytes[..])
        .and_then(picture_size)
        .map(|(w, h)| vec2(w as f32, h as f32));
    let size = player
        .as_ref()
        .and_then(|p| p.size())
        .or(thumb_size)
        .unwrap_or(vec2(16.0, 9.0));
    let rect = Rect::from_center_size(area.center(), picture::contain(size, area.size(), 3.0));
    match player.as_ref().and_then(|p| p.texture()) {
        Some(texture) => egui::Image::from_texture(texture).paint_at(ui, rect),
        None => match thumb {
            Some(bytes) => {
                let uri = format!("bytes://thumb/{}/{}.jpg", key.0, key.1);
                egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
            }
        },
    }
    let status = match (state, player.as_ref()) {
        (Some(Media::Failed(_)), _) => Some(t!("Download failed")),
        (Some(Media::Ready(_)), Some(p)) if p.error().is_some() => {
            Some(t!("This video can't play here. Try “Open in another app”."))
        }
        (Some(Media::Ready(_)), Some(p)) if p.texture().is_none() => Some(t!("Loading…")),
        (Some(Media::Ready(_)), _) => None,
        _ => Some(t!("Downloading…")),
    };
    if let Some(text) = status {
        // Wraps (lines centered) rather than run off a narrow viewer.
        let mut job = LayoutJob::simple(
            text.to_owned(),
            theme::bold(15.0),
            Color32::WHITE,
            (area.width() - 60.0).max(160.0),
        );
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        let pill = Rect::from_center_size(rect.center(), galley.size() + vec2(28.0, 16.0));
        ui.painter()
            .rect_filled(pill, 10.0, Color32::from_black_alpha(170));
        ui.painter().galley(
            pos2(pill.center().x, pill.top() + 8.0),
            galley,
            Color32::WHITE,
        );
    }
    let mut keep = vec![rect];
    let mut volume = None;
    if let Some(player) = player
        && player.error().is_none()
    {
        let click = ui.interact(rect, egui::Id::unique("viewer-video"), Sense::click());
        if click.clicked() {
            player.toggle();
        }
        if click.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if !player.playing() && player.texture().is_some() {
            ui.painter()
                .circle_filled(rect.center(), 32.0, Color32::from_black_alpha(150));
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                if player.ended() {
                    glyph::REPLAY
                } else {
                    glyph::PLAY
                },
                theme::icon(24.0),
                Color32::WHITE,
            );
        }
        let width = rect.width().max(440.0).min(area.width());
        let bar = Rect::from_center_size(
            pos2(
                area.center().x,
                area.bottom() + 16.0 + crate::ui::player::HEIGHT / 2.0,
            ),
            vec2(width, crate::ui::player::HEIGHT),
        );
        volume = crate::ui::player::controls(ui, bar, player, !gif && player.has_sound());
        keep.push(bar);
    }
    if let Some(volume) = volume {
        app.playback.volume = volume;
    }
    keep
}

#[cfg(test)]
mod tests {
    use crate::ui::chat::*;
    use crate::ui::tests::Window;

    #[test]
    fn the_message_box_grows_with_its_text_up_to_a_limit() {
        let mut window = Window::demo();
        let chat = window.app.open.clone().expect("a chat is open");
        let mut height = |lines: usize| {
            let draft = vec!["line"; lines].join("\n");
            window.app.drafts.insert(chat.clone(), draft);
            for _ in 0..4 {
                window.frame(Vec::new());
            }
            // The part of the text that shows.
            window
                .ctx
                .read_response(composer_id(&chat))
                .expect("the box was drawn")
                .interact_rect
                .height()
        };
        let (one, five, many, more) = (height(1), height(5), height(60), height(90));
        assert!(one < 30.0, "one line: {one}");
        assert!(five > one + 50.0, "{one} -> {five}");
        assert!(many > five, "{five} -> {many}");
        assert_eq!(many, more, "scrolls from there on");
        assert_eq!(height(1), one, "shrinks back");
    }

    #[test]
    fn a_photo_without_its_size_takes_its_thumbnails_shape() {
        let mut thumb = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(54, 96)
            .write_to(&mut thumb, image::ImageFormat::Jpeg)
            .unwrap();
        let thumb = thumb.into_inner();
        assert_eq!(photo_size(0, 0, Some(&thumb)), Some((54, 96)));
        assert_eq!(photo_size(1600, 1200, Some(&thumb)), Some((1600, 1200)));
        assert_eq!(photo_size(0, 0, None), None);
        let box_size = fit(54, 96, 312.0, 330.0);
        assert!((box_size.x / box_size.y - 54.0 / 96.0).abs() < 0.001);
    }
}
