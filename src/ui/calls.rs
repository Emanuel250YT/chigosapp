//! The Calls section on screen. The left side (here): the "new call" button, a search by name,
//! number or @username, the favorites with their call buttons and the call history. The right
//! side (`panels`): the four actions (start a call, a call link, call a number, schedule a
//! call) and a person's or group's calls.

mod panels;

use chrono::{Local, TimeZone};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::calls::{self, Asked, CallRecord, FAVORITES_SHOWN, Panel};
use crate::model::{ChatId, ChatKind, jid_user, phone_label};
use crate::theme::{self, glyph};
use crate::ui::{avatar, paint_text};

pub use panels::empty;

const ROW: f32 = 72.0;
const PERSON_ROW: f32 = 60.0;

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    calls::flush_demo(app);
    calls::refresh(app);
    // Opening the section shows its missed calls.
    calls::seen(app);
    let full = ui.max_rect();
    let header = crate::ui::pane_header(ui, t!("Calls"));
    let button = Rect::from_center_size(
        pos2(header.right() - 30.0, header.center().y),
        vec2(36.0, 36.0),
    );
    if new_call_button(ui, button).clicked() {
        open(app, ui.ctx(), Panel::Start(Default::default()));
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let response = crate::ui::search_field(
            ui,
            &mut app.calls.search,
            egui::Id::unique("calls-search"),
            t!("Search name, number or @username"),
            full.width() - 24.0,
        );
        if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            app.calls.search.clear();
        }
    });
    ui.add_space(6.0);
    let query = app.calls.search.trim().to_owned();
    egui::ScrollArea::vertical()
        .id_salt("calls-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if query.is_empty() {
                favorites(app, ui);
                history(app, ui);
            } else {
                results(app, ui, &query);
            }
            ui.add_space(12.0);
        });
}

/// Shows `panel` on the right side, closing the chat open there.
fn open(app: &mut App, ctx: &egui::Context, panel: Panel) {
    app.close_chat(ctx);
    app.calls.panel = panel;
}

/// The round "new call" button at the header's right: a phone with a plus.
fn new_call_button(ui: &mut Ui, rect: Rect) -> egui::Response {
    let response = ui
        .interact(rect, egui::Id::unique("calls-new"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t!("New call"));
    let color = if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), rect.width() / 2.0, theme::HOVER);
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter().text(
        rect.center() + vec2(-2.0, 1.0),
        Align2::CENTER_CENTER,
        glyph::PHONE,
        theme::icon(17.0),
        color,
    );
    ui.painter().text(
        rect.center() + vec2(7.0, -7.0),
        Align2::CENTER_CENTER,
        glyph::ADD,
        theme::icon(9.0),
        color,
    );
    response
}

/// A small heading over a part of the list, with an optional link at its right. Returns whether
/// the link was clicked.
fn heading(ui: &mut Ui, title: &str, link: Option<&str>) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    let y = rect.bottom() - 12.0;
    ui.painter().text(
        pos2(rect.left() + 20.0, y),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.5),
        theme::ACCENT,
    );
    let Some(link) = link else {
        return false;
    };
    let galley =
        ui.painter()
            .layout_no_wrap(link.to_owned(), FontId::proportional(13.0), theme::MUTED);
    let size = galley.size();
    let area = Rect::from_min_size(pos2(rect.right() - 20.0 - size.x, y - size.y / 2.0), size)
        .expand2(vec2(6.0, 4.0));
    let response = ui
        .interact(
            area,
            egui::Id::unique(("calls-heading", title)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter()
        .galley(area.min + vec2(6.0, 4.0), galley, color);
    response.clicked()
}

/// What a person row was clicked on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Click {
    None,
    Row,
    Voice,
    Video,
}

/// A round icon button drawn at `rect`; returns whether it was clicked.
fn round_icon(ui: &Ui, rect: Rect, id: egui::Id, icon: &str, tip: &str, size: f32) -> bool {
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    let color = if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), rect.width() / 2.0, theme::SELECTED);
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(size),
        color,
    );
    response.clicked()
}

/// A person or group with their video and voice call buttons.
fn person_row(
    app: &mut App,
    ui: &mut Ui,
    chat: &str,
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
) -> Click {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), PERSON_ROW), Sense::click());
    if !ui.is_rect_visible(rect) {
        return Click::None;
    }
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let center = pos2(rect.left() + 38.0, rect.center().y);
    avatar(
        app,
        ui,
        Rect::from_center_size(center, vec2(42.0, 42.0)),
        chat,
        title,
    );
    let left = rect.left() + 72.0;
    let buttons = if cfg!(windows) { 2.0 } else { 1.0 };
    let width = rect.right() - 16.0 - 40.0 * buttons - left;
    match subtitle {
        Some(subtitle) => {
            paint_text(
                ui,
                pos2(left, rect.center().y - 9.0),
                title,
                theme::bold(15.0),
                theme::BRIGHT,
                width,
            );
            paint_text(
                ui,
                pos2(left, rect.center().y + 11.0),
                subtitle,
                FontId::proportional(12.5),
                theme::MUTED,
                width,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, rect.center().y),
                title,
                theme::bold(15.0),
                theme::BRIGHT,
                width,
            );
        }
    }
    let mut click = if response.clicked() {
        Click::Row
    } else {
        Click::None
    };
    let voice =
        Rect::from_center_size(pos2(rect.right() - 34.0, rect.center().y), vec2(34.0, 34.0));
    if round_icon(
        ui,
        voice,
        egui::Id::unique(("calls-voice", chat)),
        glyph::PHONE,
        t!("Voice call"),
        16.0,
    ) {
        click = Click::Voice;
    }
    if cfg!(windows) {
        let video = voice.translate(vec2(-40.0, 0.0));
        if round_icon(
            ui,
            video,
            egui::Id::unique(("calls-video", chat)),
            glyph::VIDEO,
            t!("Video call"),
            17.0,
        ) {
            click = Click::Video;
        }
    }
    click
}

/// Acts on a person row's click.
fn act(app: &mut App, ctx: &egui::Context, chat: &str, click: Click) {
    match click {
        Click::None => {}
        Click::Row => open(app, ctx, Panel::Info(chat.to_owned())),
        Click::Voice => calls::place(app, chat, false),
        Click::Video => calls::place(app, chat, true),
    }
}

/// The favorites in the phone's order (and any the phone's Favorites list holds besides).
fn favorite_chats(app: &App) -> Vec<ChatId> {
    let mut ordered: Vec<ChatId> = app
        .db
        .favorites()
        .unwrap_or_default()
        .into_iter()
        .map(|(chat, _)| chat)
        .filter(|chat| app.lists.is_favorite(chat))
        .collect();
    let mut rest: Vec<ChatId> = app
        .lists
        .favorites()
        .filter(|chat| !ordered.contains(chat))
        .cloned()
        .collect();
    rest.sort_by_key(|chat| app.chat_title_for(chat).to_lowercase());
    ordered.extend(rest);
    ordered
}

fn favorites(app: &mut App, ui: &mut Ui) {
    let favorites = favorite_chats(app);
    let more = favorites.len() > FAVORITES_SHOWN;
    let link = more.then(|| {
        if app.calls.all_favorites {
            t!("See less")
        } else {
            t!("See all")
        }
    });
    if heading(ui, t!("Favorites"), link) {
        app.calls.all_favorites = !app.calls.all_favorites;
    }
    if favorites.is_empty() {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), PERSON_ROW), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, theme::HOVER);
        }
        let center = pos2(rect.left() + 38.0, rect.center().y);
        ui.painter().circle_filled(center, 21.0, theme::INPUT);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            glyph::ADD,
            theme::icon(15.0),
            theme::ACCENT,
        );
        paint_text(
            ui,
            pos2(rect.left() + 72.0, rect.center().y),
            t!("Add favorite"),
            FontId::proportional(15.0),
            theme::TEXT,
            rect.width() - 90.0,
        );
        if response.clicked() {
            app.lists.editor = Some(crate::lists::Editor::for_favorites(Vec::new()));
        }
        return;
    }
    let shown = if app.calls.all_favorites {
        favorites.len()
    } else {
        FAVORITES_SHOWN
    };
    let ctx = ui.ctx().clone();
    for chat in favorites.iter().take(shown) {
        let title = app.chat_title_for(chat);
        let selected = matches!(&app.calls.panel, Panel::Info(open) if open == chat);
        let click = person_row(app, ui, chat, &title, None, selected);
        act(app, &ctx, chat, click);
    }
}

fn history(app: &mut App, ui: &mut Ui) {
    heading(ui, t!("Recent"), None);
    if app.calls.history.is_empty() {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(t!("Calls you make and get show up here"))
                    .size(13.0)
                    .color(theme::MUTED),
            );
        });
        return;
    }
    let rows = calls::rows(&app.calls.history);
    for (first, count) in rows {
        history_row(app, ui, first, count);
    }
}

/// `↙` for a call that came in, `↗` for one we placed.
fn arrow(painter: &egui::Painter, center: Pos2, incoming: bool, color: Color32) {
    let d = 4.0;
    let (from, to) = if incoming {
        (center + vec2(d, -d), center + vec2(-d, d))
    } else {
        (center + vec2(-d, d), center + vec2(d, -d))
    };
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([from, to], stroke);
    let s = if incoming { 1.0 } else { -1.0 };
    painter.line_segment([to, to + vec2(5.0 * s, 0.0)], stroke);
    painter.line_segment([to, to + vec2(0.0, -5.0 * s)], stroke);
}

/// When a call was: the time today, else the day and the time.
fn when(ts: i64) -> String {
    let time = Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    let day = crate::ui::list_time(ts);
    if day == time {
        time
    } else {
        t!("{day}, {time}", day = day, time = time)
    }
}

/// The word for a call's direction.
fn direction(call: &CallRecord) -> &'static str {
    if call.missed() {
        t!("Missed")
    } else if call.from_me {
        t!("Outgoing")
    } else {
        t!("Incoming")
    }
}

/// One row of the history: the newest of `count` calls alike, from `first`.
fn history_row(app: &mut App, ui: &mut Ui, first: usize, count: usize) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let Some(call) = app.calls.history.get(first).cloned() else {
        return;
    };
    let selected = matches!(&app.calls.panel, Panel::Info(open) if *open == call.chat);
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let title = app.chat_title_for(&call.chat);
    avatar(
        app,
        ui,
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(48.0, 48.0)),
        &call.chat,
        &title,
    );
    let left = rect.left() + 74.0;
    let width = rect.right() - 16.0 - 44.0 - left;
    let missed = call.missed();
    let name = if count > 1 {
        format!("{title} ({count})")
    } else {
        title.clone()
    };
    paint_text(
        ui,
        pos2(left, rect.center().y - 11.0),
        &name,
        theme::bold(15.5),
        if missed { theme::RED } else { theme::BRIGHT },
        width,
    );
    let line_y = rect.center().y + 12.0;
    let tint = if missed { theme::RED } else { theme::ACCENT };
    arrow(ui.painter(), pos2(left + 5.0, line_y), !call.from_me, tint);
    let mut detail = format!("{} · {}", direction(&call), when(call.ts));
    if call.link {
        detail = format!("{detail} · {}", t!("Call link"));
    }
    paint_text(
        ui,
        pos2(left + 16.0, line_y),
        &detail,
        FontId::proportional(13.0),
        if missed { theme::RED } else { theme::MUTED },
        width - 16.0,
    );
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
    // Calls back the way it was: a video call with video.
    let back = Rect::from_center_size(pos2(rect.right() - 34.0, rect.center().y), vec2(36.0, 36.0));
    let video = call.video && cfg!(windows);
    let (icon, tip) = if video {
        (glyph::VIDEO, t!("Video call"))
    } else {
        (glyph::PHONE, t!("Voice call"))
    };
    let called = round_icon(
        ui,
        back,
        egui::Id::unique(("calls-back", &call.id)),
        icon,
        tip,
        if video { 17.0 } else { 16.0 },
    );
    let ids: Vec<String> = app
        .calls
        .history
        .iter()
        .skip(first)
        .take(count)
        .map(|c| c.id.clone())
        .collect();
    let ctx = ui.ctx().clone();
    let mut chosen = None;
    if app.calls.demo_menu.as_deref() == Some(call.id.as_str()) {
        egui::Popup::menu(&response)
            .open(true)
            .at_position(pos2(rect.left() + 150.0, rect.center().y))
            .show(|ui| chosen = menu(ui));
    } else {
        response.context_menu(|ui| chosen = menu(ui));
    }
    if called {
        calls::place(app, &call.chat, video);
    } else if response.clicked() {
        open(app, &ctx, Panel::Info(call.chat.clone()));
    }
    match chosen {
        Some(Choice::Voice) => calls::place(app, &call.chat, false),
        Some(Choice::Video) => calls::place(app, &call.chat, true),
        Some(Choice::Message) => message(app, &ctx, &call.chat),
        Some(Choice::Delete) => calls::delete(app, &ids),
        None => {}
    }
}

/// What a history row's menu picked.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Voice,
    Video,
    Message,
    Delete,
}

fn menu(ui: &mut Ui) -> Option<Choice> {
    let mut chosen = None;
    if ui.button(t!("Voice call")).clicked() {
        chosen = Some(Choice::Voice);
    }
    if cfg!(windows) && ui.button(t!("Video call")).clicked() {
        chosen = Some(Choice::Video);
    }
    if ui.button(t!("Message")).clicked() {
        chosen = Some(Choice::Message);
    }
    ui.separator();
    if ui
        .button(egui::RichText::new(t!("Delete from call history")).color(theme::RED))
        .clicked()
    {
        chosen = Some(Choice::Delete);
    }
    if chosen.is_some() {
        ui.close();
    }
    chosen
}

/// Opens the chat with this person or group, in the Chats section.
fn message(app: &mut App, ctx: &egui::Context, chat: &str) {
    crate::ui::rail::go(app, crate::app::Section::Chats);
    app.open_chat(ctx, chat.to_owned());
}

/// Whether a person or group matches a search, by name or by number.
fn matches(chat: &str, title: &str, query: &str) -> bool {
    let query_digits = calls::digits_of(query);
    title.to_lowercase().contains(&query.to_lowercase())
        || (query_digits.len() >= 3 && jid_user(chat).contains(&query_digits))
}

/// Everyone a call can go to: direct chats and saved contacts, by name.
fn people(app: &App) -> Vec<(ChatId, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut people: Vec<(ChatId, String)> = Vec::new();
    let direct = app
        .chats
        .iter()
        .filter(|c| c.kind == ChatKind::Direct)
        .map(|c| c.id.clone());
    let saved = app
        .names
        .saved
        .keys()
        .filter(|jid| jid.ends_with("@s.whatsapp.net"))
        .cloned();
    for chat in direct.chain(saved) {
        if app.is_me(&chat) || !seen.insert(chat.clone()) {
            continue;
        }
        let title = app.chat_title_for(&chat);
        people.push((chat, title));
    }
    // Named people first, then the ones known only by number.
    people.sort_by_key(|(_, title)| {
        (
            title.starts_with('+') || title.starts_with('~'),
            title.to_lowercase(),
        )
    });
    people
}

/// Groups a call can go to (the ones the account is still in), newest first.
fn groups(app: &App) -> Vec<(ChatId, String)> {
    app.chats
        .iter()
        .filter(|c| c.kind == ChatKind::Group && !c.left)
        .map(|c| (c.id.clone(), app.chat_title(c)))
        .collect()
}

/// The search's results: people and groups by name or number, the number typed, a username.
fn results(app: &mut App, ui: &mut Ui, query: &str) {
    let ctx = ui.ctx().clone();
    let mut found = 0;
    // A number: call it from the dial pad, which checks it first.
    let digits = calls::digits_of(query);
    if calls::looks_like_number(query) && calls::dialable(&digits) {
        found += 1;
        let label = t!("Call {number}", number = format!("+{digits}"));
        if action_row(ui, glyph::DIAL_PAD, &label, None) {
            let form = crate::calls::DialForm {
                typed: format!("+{digits}"),
                ..Default::default()
            };
            open(app, &ctx, Panel::Dial(form));
        }
    }
    if let Some(name) = calls::username_of(query) {
        found += 1;
        username(app, ui, name);
    }
    let people: Vec<(ChatId, String)> = people(app)
        .into_iter()
        .filter(|(chat, title)| matches(chat, title, query))
        .take(100)
        .collect();
    if !people.is_empty() {
        heading(ui, t!("Contacts"), None);
    }
    for (chat, title) in &people {
        found += 1;
        let number = phone_label(chat);
        let subtitle = (number != *title).then_some(number.as_str());
        let selected = matches!(&app.calls.panel, Panel::Info(open) if open == chat);
        let click = person_row(app, ui, chat, title, subtitle, selected);
        act(app, &ctx, chat, click);
    }
    let groups: Vec<(ChatId, String)> = groups(app)
        .into_iter()
        .filter(|(chat, title)| matches(chat, title, query))
        .take(50)
        .collect();
    if !groups.is_empty() {
        heading(ui, t!("Groups"), None);
    }
    for (chat, title) in &groups {
        found += 1;
        let selected = matches!(&app.calls.panel, Panel::Info(open) if open == chat);
        let click = person_row(app, ui, chat, title, None, selected);
        act(app, &ctx, chat, click);
    }
    if found == 0 {
        ui.add_space(32.0);
        ui.vertical_centered(|ui| {
            ui.label(
                egui::RichText::new(t!("No results for \"{query}\"", query = query))
                    .size(13.0)
                    .color(theme::MUTED),
            );
        });
    }
}

/// A row with a round icon and a line of text (a number to call, a username to look up).
/// Returns whether it was clicked.
fn action_row(ui: &mut Ui, icon: &str, text: &str, detail: Option<&str>) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), PERSON_ROW), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let center = pos2(rect.left() + 38.0, rect.center().y);
    ui.painter().circle_filled(center, 21.0, theme::INPUT);
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        icon,
        theme::icon(16.0),
        theme::ACCENT,
    );
    let left = rect.left() + 72.0;
    let width = rect.right() - 16.0 - left;
    match detail {
        Some(detail) => {
            paint_text(
                ui,
                pos2(left, rect.center().y - 9.0),
                text,
                FontId::proportional(15.0),
                theme::TEXT,
                width,
            );
            paint_text(
                ui,
                pos2(left, rect.center().y + 11.0),
                detail,
                FontId::proportional(12.5),
                theme::MUTED,
                width,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, rect.center().y),
                text,
                FontId::proportional(15.0),
                theme::TEXT,
                width,
            );
        }
    }
    response.clicked()
}

/// The search names a username: look it up (only when asked), then offer to call who has it.
fn username(app: &mut App, ui: &mut Ui, name: &str) {
    let state = app
        .calls
        .username
        .as_ref()
        .filter(|(asked, _)| asked == name)
        .map(|(_, state)| state.clone())
        .unwrap_or_default();
    let ctx = ui.ctx().clone();
    match state {
        Asked::Done(Some(chat)) => {
            let title = app.chat_title_for(&chat);
            let handle = format!("@{name}");
            let selected = matches!(&app.calls.panel, Panel::Info(open) if *open == chat);
            let click = person_row(app, ui, &chat, &title, Some(&handle), selected);
            act(app, &ctx, &chat, click);
        }
        Asked::Idle => {
            let label = t!("Look up @{name}", name = name);
            if action_row(
                ui,
                glyph::SEARCH,
                &label,
                Some(t!("Find who has this username")),
            ) {
                app.calls.username = Some((name.to_owned(), Asked::Waiting));
                calls::ask(app, calls::CallsCommand::FindUsername(name.to_owned()));
            }
        }
        Asked::Waiting => {
            action_row(
                ui,
                glyph::SEARCH,
                &format!("@{name}"),
                Some(t!("Looking up…")),
            );
        }
        Asked::Done(None) => {
            action_row(
                ui,
                glyph::SEARCH,
                &format!("@{name}"),
                Some(t!("Nobody has this username")),
            );
        }
        Asked::Failed(error) => {
            if action_row(ui, glyph::SEARCH, &format!("@{name}"), Some(&error)) {
                app.calls.username = Some((name.to_owned(), Asked::Waiting));
                calls::ask(app, calls::CallsCommand::FindUsername(name.to_owned()));
            }
        }
    }
}
