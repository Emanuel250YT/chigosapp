//! The right side of the Calls section: "Calls and video calls" with its four actions (start a
//! call, a new call link, call a number, schedule a call), each action's panel, and a person's or
//! group's calls.

use chrono::{Datelike, Duration, Local, TimeZone};
use egui::text::LayoutJob;
use egui::{
    Align2, Color32, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, TextEdit, Ui, UiBuilder,
    pos2, vec2,
};

use crate::app::App;
use crate::calls::{
    self, Asked, CallsCommand, DialForm, LinkForm, MOST_PEOPLE, Outcome, Panel, ScheduleForm,
    StartForm,
};
use crate::model::{ChatId, ChatKind, clock, phone_label};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::calls::{arrow, people};
use crate::ui::{avatar, paint_text};

/// The right side while no chat is open.
pub fn empty(app: &mut App, ui: &mut Ui) {
    calls::refresh(app);
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::CHAT);
    let mut panel = std::mem::take(&mut app.calls.panel);
    let next = match &mut panel {
        Panel::Home => home(ui),
        Panel::Start(form) => start(app, ui, form),
        Panel::Link(form) => link(app, ui, form),
        Panel::Dial(form) => dial(app, ui, form),
        Panel::Schedule(form) => schedule(app, ui, form),
        Panel::Info(chat) => {
            let chat = chat.clone();
            info(app, ui, &chat)
        }
    };
    // The left side may have opened another panel this frame: it stays.
    if matches!(app.calls.panel, Panel::Home) {
        app.calls.panel = next.unwrap_or(panel);
    }
    calls::flush_demo(app);
}

// ---- Pieces --------------------------------------------------------------------------------

/// The bar over a panel: a bare X that closes it, and the panel's title. Returns whether it was
/// closed (the X, or Esc while no dialog is open).
fn top(app: &App, ui: &mut Ui, title: &str) -> bool {
    let full = ui.max_rect();
    let (bar, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(UiBuilder::new().max_rect(button));
    let closed = crate::ui::icon_button(&mut button_ui, glyph::CLOSE, t!("Close"), 34.0).clicked();
    paint_text(
        ui,
        pos2(bar.left() + 62.0, bar.center().y),
        title,
        theme::bold(17.0),
        theme::BRIGHT,
        bar.width() - 80.0,
    );
    let dialog = app.lists.editor.is_some() || app.call.is_some();
    closed || (!dialog && ui.input(|i| i.key_pressed(egui::Key::Escape)))
}

/// A column `width` wide (at most) in the middle of what is left, scrolling when it is taller.
fn column<R>(ui: &mut Ui, id: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let free = ui.available_rect_before_wrap();
    let width = width.min(free.width() - 48.0).max(200.0);
    let rect = Rect::from_min_max(
        pos2(free.center().x - width / 2.0, free.top() + 24.0),
        pos2(free.center().x + width / 2.0, free.bottom()),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.set_width(width);
            let inner = add(ui);
            ui.add_space(24.0);
            inner
        })
        .inner
}

/// An icon and a text, as one line for a button.
fn icon_text(icon: &str, text: &str, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    if !icon.is_empty() {
        job.append(
            icon,
            0.0,
            egui::TextFormat {
                font_id: theme::icon(14.0),
                color,
                valign: egui::Align::Center,
                ..Default::default()
            },
        );
    }
    job.append(
        text,
        if icon.is_empty() { 0.0 } else { 8.0 },
        egui::TextFormat {
            font_id: FontId::proportional(14.0),
            color,
            valign: egui::Align::Center,
            ..Default::default()
        },
    );
    job
}

/// A rounded button: the accent when `primary`, quiet otherwise; faint while not `enabled`.
fn pill(ui: &mut Ui, icon: &str, text: &str, primary: bool, enabled: bool) -> egui::Response {
    let (fill, color) = match (primary, enabled) {
        (_, false) => (theme::INPUT, theme::FAINT),
        (true, true) => (theme::ACCENT, theme::CHAT),
        (false, true) => (theme::INPUT, theme::TEXT),
    };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(18.0, 8.0);
        let button = egui::Button::new(icon_text(icon, text, color))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(18.0)
            .min_size(vec2(120.0, 36.0));
        ui.add_enabled(enabled, button)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    })
    .inner
}

/// A choice between a few (voice or video).
fn chip(ui: &mut Ui, icon: &str, label: &str, selected: bool) -> egui::Response {
    let color = if selected { theme::CHAT } else { theme::MUTED };
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = vec2(14.0, 6.0);
        let button = egui::Button::new(icon_text(icon, label, color))
            .fill(if selected {
                theme::ACCENT
            } else {
                theme::INPUT
            })
            .stroke(Stroke::NONE)
            .corner_radius(15.0)
            .min_size(vec2(0.0, 30.0));
        ui.add(button)
    })
    .inner
}

/// Voice or video, as two chips. Returns the choice.
fn kind_choice(ui: &mut Ui, video: bool) -> bool {
    let mut video = video;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if chip(ui, glyph::PHONE, t!("Voice"), !video).clicked() {
            video = false;
        }
        if cfg!(windows) && chip(ui, glyph::VIDEO, t!("Video"), video).clicked() {
            video = true;
        }
    });
    video
}

/// The small label over a field.
fn label(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(text).size(12.5).color(theme::MUTED));
    ui.add_space(5.0);
}

/// A rounded field, like the chat search.
fn field(
    ui: &mut Ui,
    text: &mut String,
    id: &str,
    hint: &str,
    icon: Option<&str>,
) -> egui::Response {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(icon) = icon {
                    ui.label(
                        RichText::new(icon)
                            .font(theme::icon(12.0))
                            .color(theme::MUTED),
                    );
                }
                ui.add(
                    TextEdit::singleline(text)
                        .id(egui::Id::unique(id))
                        .hint_text(hint)
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                )
            })
            .inner
        })
        .inner
}

/// Text in the middle of the column, wrapped.
fn centered_text(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    let width = ui.available_width();
    let mut job = LayoutJob::simple(text.to_owned(), FontId::proportional(size), color, width);
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y), Sense::hover());
    ui.painter()
        .galley(pos2(rect.center().x, rect.top()), galley, color);
}

/// A row of a list to pick from: picture, name and a line under it; a tick at the right when
/// `tick` says so. Returns whether it was clicked.
fn pick_row(
    app: &mut App,
    ui: &mut Ui,
    chat: &str,
    title: &str,
    detail: Option<&str>,
    tick: Option<bool>,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
    }
    avatar(
        app,
        ui,
        Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), vec2(36.0, 36.0)),
        chat,
        title,
    );
    let left = rect.left() + 54.0;
    let width = rect.right() - left - 44.0;
    match detail {
        Some(detail) => {
            paint_text(
                ui,
                pos2(left, rect.center().y - 8.0),
                title,
                FontId::proportional(14.5),
                theme::BRIGHT,
                width,
            );
            paint_text(
                ui,
                pos2(left, rect.center().y + 10.0),
                detail,
                FontId::proportional(12.0),
                theme::MUTED,
                width,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, rect.center().y),
                title,
                FontId::proportional(14.5),
                theme::BRIGHT,
                width,
            );
        }
    }
    if let Some(on) = tick {
        let tick =
            Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(20.0, 20.0));
        if on {
            ui.painter().rect_filled(tick, 5.0, theme::ACCENT);
            ui.painter().text(
                tick.center(),
                Align2::CENTER_CENTER,
                glyph::CHECK,
                theme::icon(11.0),
                theme::CHAT,
            );
        } else {
            ui.painter().rect_stroke(
                tick,
                5.0,
                Stroke::new(1.5, theme::FAINT),
                egui::StrokeKind::Inside,
            );
        }
    }
    response.clicked()
}

/// The chats a call can be scheduled in or a link sent to, newest first.
fn chats(app: &App) -> Vec<(ChatId, String)> {
    app.chats
        .iter()
        .filter(|c| matches!(c.kind, ChatKind::Direct | ChatKind::Group) && !c.left)
        .filter(|c| !app.is_me(&c.id))
        .map(|c| (c.id.clone(), app.chat_title(c)))
        .collect()
}

/// A list of chats to pick one from, `height` tall at most. Returns the one clicked.
fn chat_list(app: &mut App, ui: &mut Ui, id: &str, query: &str, height: f32) -> Option<ChatId> {
    let rows: Vec<(ChatId, String)> = chats(app)
        .into_iter()
        .filter(|(chat, title)| super::matches(chat, title, query.trim()))
        .collect();
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        .auto_shrink([false, true])
        .show_rows(ui, 52.0, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (chat, title) in &rows[range] {
                let detail = (ChatKind::of(chat) == ChatKind::Group).then(|| t!("Group"));
                if pick_row(app, ui, chat, title, detail, None) {
                    picked = Some(chat.clone());
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
    }
    picked
}

/// A spinner and a line saying what is going on.
fn waiting(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(16.0).color(theme::ACCENT));
        ui.label(RichText::new(text).color(theme::MUTED));
    });
}

// ---- Home ----------------------------------------------------------------------------------

/// "Calls and video calls", the four actions and the encryption note.
fn home(ui: &mut Ui) -> Option<Panel> {
    let rect = ui.max_rect();
    let c = rect.center();
    let painter = ui.painter().clone();
    painter.text(
        c - vec2(0.0, 150.0),
        Align2::CENTER_CENTER,
        glyph::PHONE,
        theme::icon(44.0),
        theme::FAINT,
    );
    painter.text(
        c - vec2(0.0, 92.0),
        Align2::CENTER_CENTER,
        t!("Calls and video calls"),
        FontId::proportional(26.0),
        theme::BRIGHT,
    );
    let wrap = (rect.width() - 80.0).clamp(120.0, 560.0);
    let mut job = LayoutJob::simple(
        t!("Share your screen, react with emojis and more with up to 32 people").to_owned(),
        FontId::proportional(14.0),
        theme::MUTED,
        wrap,
    );
    job.halign = egui::Align::Center;
    let galley = painter.layout_job(job);
    painter.galley(pos2(c.x, c.y - 62.0), galley, theme::MUTED);
    let actions = [
        (glyph::PHONE, t!("Start call")),
        (glyph::LINK, t!("New call link")),
        (glyph::DIAL_PAD, t!("Call a number")),
        (glyph::CALENDAR, t!("Schedule call")),
    ];
    let step = (rect.width() / 4.0).min(120.0);
    let mut next = None;
    for (index, (icon, title)) in actions.into_iter().enumerate() {
        let x = c.x + (index as f32 - 1.5) * step;
        let center = pos2(x, c.y + 26.0);
        let circle = Rect::from_center_size(center, vec2(60.0, 60.0));
        let galley = painter.layout(
            title.to_owned(),
            FontId::proportional(13.0),
            theme::TEXT,
            step - 12.0,
        );
        let text_size = galley.size();
        let area = circle.union(Rect::from_center_size(
            pos2(x, circle.bottom() + 12.0 + text_size.y / 2.0),
            text_size,
        ));
        let response = ui
            .interact(
                area,
                egui::Id::unique(("calls-action", index)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        painter.circle_filled(
            center,
            30.0,
            if response.hovered() {
                theme::SELECTED
            } else {
                theme::INPUT
            },
        );
        painter.text(
            center,
            Align2::CENTER_CENTER,
            icon,
            theme::icon(22.0),
            if response.hovered() {
                theme::BRIGHT
            } else {
                theme::ACCENT
            },
        );
        let mut job = LayoutJob::simple(
            title.to_owned(),
            FontId::proportional(13.0),
            theme::TEXT,
            step - 12.0,
        );
        job.halign = egui::Align::Center;
        let galley = painter.layout_job(job);
        painter.galley(pos2(x, circle.bottom() + 12.0), galley, theme::TEXT);
        if response.clicked() {
            next = Some(match index {
                0 => Panel::Start(Default::default()),
                1 => Panel::Link(Default::default()),
                2 => Panel::Dial(Default::default()),
                _ => Panel::Schedule(Default::default()),
            });
        }
    }
    painter.text(
        pos2(c.x, rect.bottom() - 36.0),
        Align2::CENTER_CENTER,
        t!("🔒 Your personal calls are end-to-end encrypted"),
        FontId::proportional(12.5),
        theme::FAINT,
    );
    next
}

// ---- Start a call --------------------------------------------------------------------------

fn start(app: &mut App, ui: &mut Ui, form: &mut StartForm) -> Option<Panel> {
    if top(app, ui, t!("Start call")) {
        return Some(Panel::Home);
    }
    let mut next = None;
    let free = ui.available_rect_before_wrap();
    column(ui, "calls-start", 520.0, |ui| {
        field(
            ui,
            &mut form.search,
            "calls-start-search",
            t!("Search name or number"),
            Some(glyph::SEARCH),
        );
        ui.add_space(10.0);
        let count = form.chosen.len();
        let line = if count == 0 {
            t!("Pick up to {most} people", most = MOST_PEOPLE)
        } else {
            tn!(
                "{n} of {most} chosen|{n} of {most} chosen",
                n = count,
                most = MOST_PEOPLE
            )
        };
        ui.label(RichText::new(line).size(12.5).color(theme::MUTED));
        ui.add_space(6.0);
        let query = form.search.trim().to_owned();
        let rows: Vec<(ChatId, String)> = people(app)
            .into_iter()
            .filter(|(chat, title)| super::matches(chat, title, &query))
            .collect();
        let height = (free.height() - 210.0).max(160.0);
        egui::ScrollArea::vertical()
            .id_salt("calls-start-people")
            .max_height(height)
            .auto_shrink([false, true])
            .show_rows(ui, 52.0, rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (chat, title) in &rows[range] {
                    let number = phone_label(chat);
                    let detail = (number != *title).then_some(number.as_str());
                    let on = form.chosen.contains(chat);
                    if pick_row(app, ui, chat, title, detail, Some(on)) {
                        form.toggle(chat);
                    }
                }
            });
        if rows.is_empty() {
            ui.label(RichText::new(t!("No contacts found")).color(theme::MUTED));
        }
        ui.add_space(16.0);
        let ready = !form.chosen.is_empty();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if pill(ui, glyph::PHONE, t!("Voice call"), true, ready).clicked() {
                calls::place_people(app, &form.chosen, false);
                next = Some(Panel::Home);
            }
            if cfg!(windows) && pill(ui, glyph::VIDEO, t!("Video call"), true, ready).clicked() {
                calls::place_people(app, &form.chosen, true);
                next = Some(Panel::Home);
            }
        });
    });
    next
}

// ---- A call link ---------------------------------------------------------------------------

fn link(app: &mut App, ui: &mut Ui, form: &mut LinkForm) -> Option<Panel> {
    if top(app, ui, t!("New call link")) {
        return Some(Panel::Home);
    }
    column(ui, "calls-link", 480.0, |ui| {
        ui.label(
            RichText::new(t!(
                "Anyone with WhatsApp can join the call with this link. Share it only with people you trust."
            ))
            .size(13.5)
            .color(theme::MUTED),
        );
        label(ui, t!("Call type"));
        let video = kind_choice(ui, form.video);
        if video != form.video && form.link != Asked::Waiting {
            form.video = video;
            // A link is for one kind of call: the other kind needs a new one.
            form.link = Asked::Idle;
            form.sharing = false;
        }
        ui.add_space(18.0);
        match form.link.clone() {
            Asked::Idle | Asked::Failed(_) => {
                if let Asked::Failed(error) = &form.link {
                    ui.label(RichText::new(error).color(theme::RED));
                    ui.add_space(8.0);
                }
                if pill(ui, glyph::LINK, t!("Create link"), true, true).clicked() {
                    form.link = Asked::Waiting;
                    calls::ask(app, CallsCommand::CreateLink { video: form.video });
                }
            }
            Asked::Waiting => waiting(ui, t!("Creating link…")),
            Asked::Done(url) => made_link(app, ui, form, &url),
        }
    });
    None
}

/// The link made: the address, copy, send in a chat.
fn made_link(app: &mut App, ui: &mut Ui, form: &mut LinkForm, url: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 22.0, theme::INPUT);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph::LINK,
            theme::icon(18.0),
            theme::ACCENT,
        );
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.add_space(2.0);
            ui.label(
                RichText::new(if form.video {
                    t!("Video call link")
                } else {
                    t!("Voice call link")
                })
                .size(12.5)
                .color(theme::MUTED),
            );
            ui.add(
                egui::Label::new(RichText::new(url).size(14.5).color(theme::LINK)).selectable(true),
            );
        });
    });
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if pill(ui, glyph::COPY, t!("Copy link"), true, true).clicked() {
            ui.ctx().copy_text(url.to_owned());
            app.notify(t!("Link copied"));
        }
        if pill(ui, glyph::SHARE, t!("Send in a chat"), false, true).clicked() {
            form.sharing = !form.sharing;
        }
    });
    if form.sharing {
        label(ui, t!("Send to"));
        field(
            ui,
            &mut form.search,
            "calls-link-search",
            t!("Search chats"),
            Some(glyph::SEARCH),
        );
        ui.add_space(6.0);
        let query = form.search.clone();
        if let Some(chat) = chat_list(app, ui, "calls-link-chats", &query, 260.0) {
            app.send(Command::SendText {
                chat: chat.clone(),
                text: url.to_owned(),
                quote: None,
                mentions: Vec::new(),
            });
            app.notify(t!("Link sent to {name}", name = app.chat_title_for(&chat)));
            form.sharing = false;
            form.search.clear();
        }
    }
}

// ---- Call a number -------------------------------------------------------------------------

fn dial(app: &mut App, ui: &mut Ui, form: &mut DialForm) -> Option<Panel> {
    if top(app, ui, t!("Call a number")) {
        return Some(Panel::Home);
    }
    let mut next = None;
    column(ui, "calls-dial", 340.0, |ui| {
        let edit = TextEdit::singleline(&mut form.typed)
            .id(egui::Id::unique("calls-dial-number"))
            .hint_text(t!("Number with country code"))
            .font(FontId::proportional(24.0))
            .align(Align2::CENTER_CENTER)
            .frame(Frame::NONE)
            .desired_width(ui.available_width());
        let response = ui.add(edit);
        if !response.has_focus() && ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
        }
        if response.changed() {
            form.typed
                .retain(|c| c.is_ascii_digit() || " +-().".contains(c));
        }
        let rect = response.rect;
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() + 4.0,
            Stroke::new(1.0, theme::LINE),
        );
        ui.add_space(12.0);
        let digits = calls::digits_of(&form.typed);
        let state = form.state();
        let (status, color) = match &state {
            Asked::Idle if !digits.is_empty() && !calls::dialable(&digits) => (
                t!("Type the whole number with its country code").to_owned(),
                theme::MUTED,
            ),
            Asked::Idle => (String::new(), theme::MUTED),
            Asked::Waiting => (t!("Checking…").to_owned(), theme::MUTED),
            Asked::Done(Some(chat)) => {
                let name = app.chat_title_for(chat);
                let on = t!("On WhatsApp");
                if name.starts_with('+') {
                    (on.to_owned(), theme::ACCENT)
                } else {
                    (format!("{name} · {on}"), theme::ACCENT)
                }
            }
            Asked::Done(None) => (t!("This number is not on WhatsApp").to_owned(), theme::RED),
            Asked::Failed(error) => (error.clone(), theme::RED),
        };
        centered_text(
            ui,
            if status.is_empty() { " " } else { &status },
            13.5,
            color,
        );
        ui.add_space(18.0);
        pad(ui, form);
        ui.add_space(22.0);
        let ready =
            calls::dialable(&digits) && !matches!(state, Asked::Waiting | Asked::Done(None));
        let mut call = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let buttons = if cfg!(windows) { 2.0 } else { 1.0 };
            ui.add_space(((ui.available_width() - buttons * 130.0 - 10.0) / 2.0).max(0.0));
            if pill(ui, glyph::PHONE, t!("Voice call"), true, ready).clicked() {
                call = Some(false);
            }
            if cfg!(windows) && pill(ui, glyph::VIDEO, t!("Video call"), true, ready).clicked() {
                call = Some(true);
            }
        });
        if let Asked::Done(Some(chat)) = &state {
            ui.add_space(10.0);
            ui.vertical_centered(|ui| {
                if pill(ui, glyph::CHATS, t!("Message"), false, true).clicked() {
                    let ctx = ui.ctx().clone();
                    super::message(app, &ctx, chat);
                    next = Some(Panel::Home);
                }
            });
        }
        if let Some(video) = call {
            match state {
                Asked::Done(Some(chat)) => calls::place(app, &chat, video),
                _ => {
                    // Checked first; the call goes out once WhatsApp says the number is there.
                    form.checked = Some((digits.clone(), Asked::Waiting));
                    form.call_after = Some(video);
                    calls::ask(app, CallsCommand::CheckNumber(digits));
                }
            }
        }
    });
    next
}

/// The dial pad: 1 to 9, then +, 0 and a backspace.
fn pad(ui: &mut Ui, form: &mut DialForm) {
    let keys = [
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "+",
        "0",
        glyph::BACKSPACE,
    ];
    let size = 62.0;
    let gap = 22.0;
    let width = 3.0 * size + 2.0 * gap;
    let (area, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), 4.0 * size + 3.0 * gap),
        Sense::hover(),
    );
    let left = area.center().x - width / 2.0;
    for (index, key) in keys.iter().enumerate() {
        let (row, col) = (index / 3, index % 3);
        let center = pos2(
            left + size / 2.0 + col as f32 * (size + gap),
            area.top() + size / 2.0 + row as f32 * (size + gap),
        );
        let rect = Rect::from_center_size(center, vec2(size, size));
        let response = ui
            .interact(rect, egui::Id::unique(("calls-pad", index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let erase = *key == glyph::BACKSPACE;
        if !erase {
            ui.painter().circle_filled(
                center,
                size / 2.0,
                if response.hovered() {
                    theme::SELECTED
                } else {
                    theme::INPUT
                },
            );
        } else if response.hovered() {
            ui.painter().circle_filled(center, size / 2.0, theme::HOVER);
        }
        let font = if erase {
            theme::icon(20.0)
        } else {
            FontId::proportional(24.0)
        };
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            key,
            font,
            if erase { theme::MUTED } else { theme::BRIGHT },
        );
        if response.clicked() {
            if erase {
                form.typed.pop();
            } else if *key != "+" || form.typed.is_empty() {
                form.typed.push_str(key);
            }
        }
    }
}

// ---- Schedule a call -----------------------------------------------------------------------

fn schedule(app: &mut App, ui: &mut Ui, form: &mut ScheduleForm) -> Option<Panel> {
    if top(app, ui, t!("Schedule call")) || form.sent == Asked::Done(()) {
        return Some(Panel::Home);
    }
    column(ui, "calls-schedule", 480.0, |ui| {
        ui.label(
            RichText::new(t!(
                "The chat gets an event with a link to join the call at its time."
            ))
            .size(13.5)
            .color(theme::MUTED),
        );
        label(ui, t!("Chat"));
        match form.chat.clone() {
            Some(chat) => {
                let title = app.chat_title_for(&chat);
                let (rect, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::hover());
                avatar(
                    app,
                    ui,
                    Rect::from_center_size(
                        pos2(rect.left() + 24.0, rect.center().y),
                        vec2(36.0, 36.0),
                    ),
                    &chat,
                    &title,
                );
                paint_text(
                    ui,
                    pos2(rect.left() + 54.0, rect.center().y),
                    &title,
                    FontId::proportional(14.5),
                    theme::BRIGHT,
                    rect.width() - 100.0,
                );
                let change = Rect::from_center_size(
                    pos2(rect.right() - 20.0, rect.center().y),
                    vec2(30.0, 30.0),
                );
                let mut change_ui = ui.new_child(UiBuilder::new().max_rect(change));
                if crate::ui::icon_button(
                    &mut change_ui,
                    glyph::CLOSE,
                    t!("Pick another chat"),
                    30.0,
                )
                .clicked()
                {
                    form.chat = None;
                }
            }
            None => {
                field(
                    ui,
                    &mut form.search,
                    "calls-schedule-search",
                    t!("Search chats"),
                    Some(glyph::SEARCH),
                );
                ui.add_space(6.0);
                let query = form.search.clone();
                if let Some(chat) = chat_list(app, ui, "calls-schedule-chats", &query, 208.0) {
                    form.chat = Some(chat);
                }
            }
        }
        label(ui, t!("Title"));
        field(
            ui,
            &mut form.title,
            "calls-schedule-title",
            t!("What is the call about?"),
            None,
        );
        label(ui, t!("Date and time"));
        when(ui, form);
        label(ui, t!("Call type"));
        form.video = kind_choice(ui, form.video);
        ui.add_space(20.0);
        let late = form.at().is_none_or(|at| at <= crate::paths::now_secs());
        match &form.sent {
            Asked::Waiting => waiting(ui, t!("Sending…")),
            Asked::Failed(error) => {
                ui.label(RichText::new(error).color(theme::RED));
                ui.add_space(8.0);
            }
            _ if late => {
                ui.label(RichText::new(t!("Pick a time that has not passed")).color(theme::RED));
                ui.add_space(8.0);
            }
            _ => {}
        }
        if form.sent != Asked::Waiting
            && pill(ui, glyph::CALENDAR, t!("Schedule call"), true, form.ready()).clicked()
            && let (Some(chat), Some(at)) = (form.chat.clone(), form.at())
        {
            form.sent = Asked::Waiting;
            calls::ask(
                app,
                CallsCommand::Schedule {
                    chat,
                    title: form.title.trim().to_owned(),
                    at,
                    video: form.video,
                },
            );
        }
    });
    None
}

/// The day and the time, each with arrows to step it.
fn when(ui: &mut Ui, form: &mut ScheduleForm) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if step_button(ui, glyph::CHEVRON_LEFT, form.day > 0) {
            form.day -= 1;
        }
        let today = Local::now().date_naive();
        let day = today + Duration::days(form.day);
        let text = match form.day {
            0 => t!("Today").to_owned(),
            1 => t!("Tomorrow").to_owned(),
            _ => format!(
                "{}, {}",
                crate::i18n::weekday(&day),
                crate::i18n::day_of_month(&day)
            ),
        };
        let text = if day.year() != today.year() {
            crate::i18n::date(&day)
        } else {
            text
        };
        let (rect, _) = ui.allocate_exact_size(vec2(170.0, 30.0), Sense::hover());
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(14.5),
            theme::BRIGHT,
        );
        if step_button(ui, glyph::CHEVRON_RIGHT, form.day < 365) {
            form.day += 1;
        }
        ui.add_space(24.0);
        if step_button(ui, glyph::CHEVRON_LEFT, true) {
            form.minutes = (form.minutes + 24 * 60 - 15) % (24 * 60);
            form.time_typed = calls::time_text(form.minutes);
        }
        let edit = Frame::new()
            .fill(theme::INPUT)
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.add(
                    TextEdit::singleline(&mut form.time_typed)
                        .id(egui::Id::unique("calls-time"))
                        .font(FontId::proportional(14.5))
                        .align(Align2::CENTER_CENTER)
                        .char_limit(5)
                        .frame(Frame::NONE)
                        .desired_width(52.0),
                )
            })
            .inner;
        if edit.changed()
            && let Some(minutes) = calls::parse_time(&form.time_typed)
        {
            form.minutes = minutes;
        }
        if edit.lost_focus() {
            form.time_typed = calls::time_text(form.minutes);
        }
        if step_button(ui, glyph::CHEVRON_RIGHT, true) {
            form.minutes = (form.minutes + 15) % (24 * 60);
            form.time_typed = calls::time_text(form.minutes);
        }
    });
}

/// A bare arrow that steps a value; returns whether it was clicked.
fn step_button(ui: &mut Ui, icon: &str, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    let color = if !enabled {
        theme::FAINT.gamma_multiply(0.5)
    } else if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), 15.0, theme::HOVER);
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(12.0),
        color,
    );
    enabled && response.clicked()
}

// ---- A person's calls ----------------------------------------------------------------------

fn info(app: &mut App, ui: &mut Ui, chat: &str) -> Option<Panel> {
    if top(app, ui, t!("Call info")) {
        return Some(Panel::Home);
    }
    let mut next = None;
    let title = app.chat_title_for(chat);
    let group = ChatKind::of(chat) == ChatKind::Group;
    let calls: Vec<calls::CallRecord> = app
        .calls
        .history
        .iter()
        .filter(|c| c.chat == chat)
        .cloned()
        .collect();
    column(ui, "calls-info", 520.0, |ui| {
        ui.vertical_centered(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(88.0, 88.0), Sense::hover());
            avatar(app, ui, rect, chat, &title);
            ui.add_space(10.0);
            ui.label(
                RichText::new(&title)
                    .font(theme::bold(20.0))
                    .color(theme::BRIGHT),
            );
            let detail = if group {
                t!("Group").to_owned()
            } else {
                phone_label(chat)
            };
            if detail != title {
                ui.label(RichText::new(detail).size(13.0).color(theme::MUTED));
            }
        });
        ui.add_space(18.0);
        let mut actions = vec![
            (glyph::CHATS, t!("Message"), 0),
            (glyph::PHONE, t!("Voice call"), 1),
        ];
        if cfg!(windows) {
            actions.push((glyph::VIDEO, t!("Video call"), 2));
        }
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::hover());
        let step = 104.0;
        for (index, (icon, text, what)) in actions.iter().enumerate() {
            let x = row.center().x + (index as f32 - (actions.len() as f32 - 1.0) / 2.0) * step;
            let center = pos2(x, row.top() + 24.0);
            let area = Rect::from_center_size(pos2(x, row.top() + 40.0), vec2(step - 8.0, 80.0));
            let response = ui
                .interact(
                    area,
                    egui::Id::unique(("calls-info-action", what)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            ui.painter().circle_filled(
                center,
                24.0,
                if response.hovered() {
                    theme::SELECTED
                } else {
                    theme::INPUT
                },
            );
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                *icon,
                theme::icon(18.0),
                theme::ACCENT,
            );
            ui.painter().text(
                pos2(x, row.top() + 66.0),
                Align2::CENTER_CENTER,
                *text,
                FontId::proportional(13.0),
                theme::TEXT,
            );
            if response.clicked() {
                match what {
                    0 => {
                        let ctx = ui.ctx().clone();
                        super::message(app, &ctx, chat);
                        next = Some(Panel::Home);
                    }
                    1 => calls::place(app, chat, false),
                    _ => calls::place(app, chat, true),
                }
            }
        }
        ui.add_space(14.0);
        if calls.is_empty() {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(t!("No calls yet"))
                        .size(13.0)
                        .color(theme::MUTED),
                );
            });
            return;
        }
        ui.label(RichText::new(t!("Calls")).size(13.5).color(theme::ACCENT));
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        for call in &calls {
            info_row(ui, call);
        }
        ui.add_space(18.0);
        let delete =
            egui::Button::new(RichText::new(t!("Delete from call history")).color(theme::RED))
                .frame(false);
        if ui.add(delete).clicked() {
            let ids: Vec<String> = calls.iter().map(|c| c.id.clone()).collect();
            calls::delete(app, &ids);
            next = Some(Panel::Home);
        }
    });
    next
}

/// One call in a person's calls: its kind, when, and how long or how it ended.
fn info_row(ui: &mut Ui, call: &calls::CallRecord) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 54.0), Sense::hover());
    let missed = call.missed();
    let tint = if missed { theme::RED } else { theme::ACCENT };
    arrow(
        ui.painter(),
        pos2(rect.left() + 8.0, rect.center().y - 8.0),
        !call.from_me,
        tint,
    );
    let kind = match (call.missed(), call.from_me, call.video) {
        (true, _, false) => t!("Missed voice call"),
        (true, _, true) => t!("Missed video call"),
        (false, true, false) => t!("Outgoing voice call"),
        (false, true, true) => t!("Outgoing video call"),
        (false, false, false) => t!("Incoming voice call"),
        (false, false, true) => t!("Incoming video call"),
    };
    let left = rect.left() + 26.0;
    let detail = match call.outcome {
        Outcome::Answered if call.duration > 0 => clock(call.duration as u32),
        Outcome::Declined => t!("Declined").to_owned(),
        Outcome::NoAnswer => t!("No answer").to_owned(),
        Outcome::Elsewhere => t!("Answered on another device").to_owned(),
        Outcome::Failed => t!("Call failed").to_owned(),
        Outcome::Ongoing => t!("Ongoing").to_owned(),
        Outcome::Upcoming => t!("Scheduled").to_owned(),
        Outcome::Answered | Outcome::Missed => String::new(),
    };
    let detail_width = if detail.is_empty() {
        0.0
    } else {
        ui.painter()
            .text(
                pos2(rect.right() - 4.0, rect.center().y),
                Align2::RIGHT_CENTER,
                &detail,
                FontId::proportional(12.5),
                theme::MUTED,
            )
            .width()
            + 12.0
    };
    let width = rect.right() - left - detail_width;
    paint_text(
        ui,
        pos2(left, rect.center().y - 8.0),
        kind,
        FontId::proportional(14.5),
        if missed { theme::RED } else { theme::TEXT },
        width,
    );
    let when = Local
        .timestamp_opt(call.ts, 0)
        .single()
        .map(|at| {
            t!(
                "{day}, {time}",
                day = crate::i18n::date(&at),
                time = at.format("%H:%M")
            )
        })
        .unwrap_or_default();
    paint_text(
        ui,
        pos2(left, rect.center().y + 11.0),
        &when,
        FontId::proportional(12.5),
        theme::MUTED,
        width,
    );
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
}
