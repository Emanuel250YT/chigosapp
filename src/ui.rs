//! Drawing: the link screen, the chat list and the open chat.

use chrono::{Datelike, Local, TimeZone};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke,
    TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::app::{App, Auth, Connection, Filter, LinkMode, avatar_uri};
use crate::model::{Chat, ChatKind, Status, resolve_people};
use crate::session::{Activity, Command};
use crate::theme::{self, glyph};

mod chat;
mod player;

/// The widest and tallest texture (see Chigocord): keeps egui's font atlas from growing huge.
pub const MAX_TEXTURE_SIDE: usize = 2048;

/// The `file://` address egui's loader reads `path` from. On Windows it must be
/// `file:///C:/…`: egui_extras takes `file://C:\…` for a network path (`\\C:\…`) and fails.
pub fn file_uri(path: &std::path::Path) -> String {
    let path = path.display().to_string();
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        raw_input.max_texture_side = Some(
            raw_input
                .max_texture_side
                .map_or(MAX_TEXTURE_SIDE, |side| side.min(MAX_TEXTURE_SIDE)),
        );
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.screenshot_tick(&ui.ctx().clone());
        match self.auth {
            Auth::LoggedIn => main_view(self, ui),
            Auth::LoggedOut => login_view(self, ui),
            Auth::Unknown => splash(self, ui),
        }
        confirm_logout(self, &ui.ctx().clone());
        notice(self, ui);
        // GIFs, stickers and the viewer's video that were not drawn this frame stop here.
        self.playback.end_frame();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.send(Command::Shutdown);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(theme::BAR).to_array()
    }
}

// ---- Shared helpers ------------------------------------------------------------------------

fn fill(color: Color32) -> Frame {
    Frame::new().fill(color)
}

/// Text cut with an ellipsis to fit `max_width`, painted at `pos` (left, vertically centered).
fn paint_text(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) -> Rect {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    let galley = ui.painter().layout_job(job);
    let top_left = pos2(pos.x, pos.y - galley.size().y / 2.0);
    let rect = Rect::from_min_size(top_left, galley.size());
    ui.painter().galley(top_left, galley, color);
    rect
}

/// A round profile picture, or initials on a color picked from the JID while there is none.
pub fn avatar(app: &mut App, ui: &Ui, rect: Rect, jid: &str, title: &str) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let bytes = if app.demo { None } else { app.avatar(jid) };
    match bytes {
        Some(bytes) => {
            ui.painter()
                .circle_filled(rect.center(), rect.width() / 2.0, theme::SELECTED);
            egui::Image::from_bytes(avatar_uri(jid), egui::load::Bytes::Shared(bytes))
                .corner_radius(rect.width() / 2.0)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => {
            let color = theme::name_color(jid);
            ui.painter().circle_filled(
                rect.center(),
                rect.width() / 2.0,
                color.gamma_multiply(0.28),
            );
            let kind = ChatKind::of(jid);
            if kind == ChatKind::Group {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    glyph::PEOPLE,
                    theme::icon(rect.width() * 0.42),
                    color,
                );
            } else {
                let initials = initials(title);
                let size = rect.width()
                    * if initials.chars().count() > 1 {
                        0.36
                    } else {
                        0.42
                    };
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    initials,
                    theme::bold(size),
                    color,
                );
            }
        }
    }
}

fn initials(title: &str) -> String {
    let words: Vec<&str> = title
        .trim_start_matches('~')
        .split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .collect();
    match words.as_slice() {
        [] => title
            .chars()
            .find(|c| c.is_ascii_digit())
            .map(String::from)
            .unwrap_or_else(|| "?".to_owned()),
        [one] => one
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default(),
        [first, .., last] => {
            let mut text = String::new();
            text.extend(first.chars().next().map(|c| c.to_uppercase().to_string()));
            text.extend(last.chars().next().map(|c| c.to_uppercase().to_string()));
            text
        }
    }
}

/// `14:05` today, `Yesterday`, a weekday this week, else the date.
pub fn list_time(ts: i64) -> String {
    if ts <= 0 {
        return String::new();
    }
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let today = Local::now().date_naive();
    let date = time.date_naive();
    let days = (today - date).num_days();
    if days == 0 {
        time.format("%H:%M").to_string()
    } else if days == 1 {
        "Yesterday".to_owned()
    } else if (2..7).contains(&days) {
        time.format("%A").to_string()
    } else if date.year() == today.year() {
        time.format("%d/%m").to_string()
    } else {
        time.format("%d/%m/%y").to_string()
    }
}

/// Delivery ticks painted right-aligned ending at `right`; returns their width.
pub fn ticks(ui: &Ui, right: f32, y: f32, status: Status, size: f32) -> f32 {
    let (text, color) = match status {
        Status::None => return 0.0,
        Status::Pending => (glyph::CLOCK, theme::MUTED),
        Status::Sent => (glyph::CHECK, theme::MUTED),
        Status::Delivered => ("", theme::MUTED),
        Status::Read | Status::Played => ("", theme::READ),
        Status::Failed => (glyph::ERROR, theme::RED),
    };
    if text.is_empty() {
        // Two checks, slightly overlapped.
        let font = theme::icon(size);
        ui.painter().text(
            pos2(right, y),
            Align2::RIGHT_CENTER,
            glyph::CHECK,
            font.clone(),
            color,
        );
        ui.painter().text(
            pos2(right - size * 0.38, y),
            Align2::RIGHT_CENTER,
            glyph::CHECK,
            font,
            color,
        );
        return size * 1.4;
    }
    ui.painter().text(
        pos2(right, y),
        Align2::RIGHT_CENTER,
        text,
        theme::icon(size * 0.95),
        color,
    );
    size
}

fn icon_button(ui: &mut Ui, glyph: &str, tooltip: &str, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let color = if response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), size / 2.0, theme::HOVER);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph,
        theme::icon(size * 0.5),
        color,
    );
    response.on_hover_text(tooltip)
}

fn notice(app: &mut App, ui: &mut Ui) {
    let Some((text, since)) = app.notice.clone() else {
        return;
    };
    if since.elapsed().as_secs() >= 5 {
        app.notice = None;
        return;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(500));
    let screen = ui.ctx().content_rect();
    egui::Area::new(egui::Id::unique("notice"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -90.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(theme::SELECTED)
                .corner_radius(8.0)
                .inner_margin(Margin::symmetric(14, 9))
                .show(ui, |ui| {
                    ui.set_max_width(screen.width() * 0.6);
                    ui.label(RichText::new(text).color(theme::BRIGHT));
                });
        });
}

fn splash(app: &App, ui: &mut Ui) {
    let _ = app;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::BAR);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "Chigosapp",
        theme::bold(28.0),
        theme::ACCENT,
    );
    ui.painter().text(
        rect.center() + vec2(0.0, 30.0),
        Align2::CENTER_CENTER,
        "Connecting…",
        FontId::proportional(14.0),
        theme::MUTED,
    );
}

// ---- Linking -------------------------------------------------------------------------------

fn login_view(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::BAR);
    let card = Rect::from_center_size(
        full.center(),
        vec2(
            860.0f32.min(full.width() - 40.0),
            520.0f32.min(full.height() - 40.0),
        ),
    );
    ui.painter().rect_filled(card, 16.0, theme::LIST);
    let inner = card.shrink2(vec2(48.0, 44.0));
    let qr_side = 264.0;
    let text_rect = Rect::from_min_max(
        inner.min,
        pos2(inner.right() - qr_side - 48.0, inner.bottom()),
    );
    let qr_rect = Rect::from_min_size(
        pos2(inner.right() - qr_side, inner.top() + 8.0),
        vec2(qr_side, qr_side),
    );

    let mut text_ui = ui.new_child(egui::UiBuilder::new().max_rect(text_rect));
    text_ui.label(
        RichText::new("Use Chigosapp on your computer")
            .font(theme::bold(26.0))
            .color(theme::BRIGHT),
    );
    text_ui.add_space(22.0);
    let steps: &[&str] = match app.link_mode {
        LinkMode::Qr => &[
            "Open WhatsApp on your phone",
            "Tap Menu or Settings and select Linked devices",
            "Tap Link a device",
            "Point your phone at this screen to scan the code",
        ],
        LinkMode::Phone => &[
            "Type your phone number with the country code",
            "On your phone: Linked devices > Link a device",
            "Tap Link with phone number instead",
            "Enter the 8-character code shown here",
        ],
    };
    for (i, step) in steps.iter().enumerate() {
        text_ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{}.", i + 1))
                    .font(theme::bold(16.0))
                    .color(theme::ACCENT),
            );
            ui.label(RichText::new(*step).size(16.0).color(theme::TEXT));
        });
        text_ui.add_space(8.0);
    }
    text_ui.add_space(18.0);
    let switch = match app.link_mode {
        LinkMode::Qr => "Link with phone number instead",
        LinkMode::Phone => "Link with a QR code instead",
    };
    if text_ui
        .link(RichText::new(switch).size(15.0).color(theme::ACCENT))
        .clicked()
    {
        app.link_mode = if app.link_mode == LinkMode::Qr {
            LinkMode::Phone
        } else {
            LinkMode::Qr
        };
        app.pair_error = None;
    }
    let foot = pos2(text_rect.left(), inner.bottom() - 8.0);
    ui.painter().text(
        foot,
        Align2::LEFT_BOTTOM,
        "Unofficial client, not affiliated with WhatsApp or Meta. Messages stay end-to-end encrypted.",
        FontId::proportional(12.0),
        theme::FAINT,
    );

    match app.link_mode {
        LinkMode::Qr => qr_panel(app, ui, qr_rect),
        LinkMode::Phone => phone_panel(
            app,
            ui,
            Rect::from_min_size(qr_rect.min, vec2(qr_side, qr_side + 80.0)),
        ),
    }
}

fn qr_panel(app: &mut App, ui: &mut Ui, rect: Rect) {
    ui.painter().rect_filled(rect, 12.0, Color32::WHITE);
    let Some(code) = app.qr.clone() else {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Getting a code…",
            FontId::proportional(14.0),
            Color32::DARK_GRAY,
        );
        return;
    };
    let texture = match &app.qr_texture {
        Some((for_code, texture)) if *for_code == code => texture.clone(),
        _ => {
            let Some(image) = qr_image(&code) else { return };
            let texture = ui
                .ctx()
                .load_texture("qr", image, egui::TextureOptions::NEAREST);
            app.qr_texture = Some((code, texture.clone()));
            texture
        }
    };
    egui::Image::new(&texture).paint_at(ui, rect.shrink(10.0));
}

fn qr_image(code: &str) -> Option<egui::ColorImage> {
    let qr = qrcode::QrCode::new(code.as_bytes()).ok()?;
    let width = qr.width();
    let quiet = 2;
    let side = width + quiet * 2;
    let mut pixels = vec![Color32::WHITE; side * side];
    for (index, color) in qr.to_colors().into_iter().enumerate() {
        if color == qrcode::Color::Dark {
            let (x, y) = (index % width + quiet, index / width + quiet);
            pixels[y * side + x] = Color32::from_rgb(0x0d, 0x11, 0x14);
        }
    }
    Some(egui::ColorImage::new([side, side], pixels))
}

fn phone_panel(app: &mut App, ui: &mut Ui, rect: Rect) {
    let mut panel = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    panel.label(RichText::new("Phone number").color(theme::MUTED));
    panel.add_space(4.0);
    let response = panel.add(
        TextEdit::singleline(&mut app.phone_input)
            .hint_text("+54 9 11 1234 5678")
            .desired_width(rect.width())
            .margin(Margin::symmetric(10, 8))
            .font(FontId::proportional(16.0)),
    );
    let digits = app.phone_input.chars().filter(char::is_ascii_digit).count();
    panel.add_space(10.0);
    let enter = response.lost_focus() && panel.input(|i| i.key_pressed(Key::Enter));
    let button = panel.add_enabled(
        digits >= 8,
        egui::Button::new(
            RichText::new("Get code")
                .font(theme::bold(15.0))
                .color(theme::CHAT),
        )
        .fill(theme::ACCENT)
        .min_size(vec2(rect.width(), 38.0))
        .corner_radius(19.0),
    );
    if (button.clicked() || enter) && digits >= 8 {
        app.pair_code = None;
        app.pair_error = None;
        app.send(Command::PairPhone(app.phone_input.clone()));
    }
    panel.add_space(18.0);
    if let Some(code) = &app.pair_code {
        let shown = if code.len() == 8 {
            format!("{}-{}", &code[..4], &code[4..])
        } else {
            code.clone()
        };
        panel.label(RichText::new("Enter this code on your phone").color(theme::MUTED));
        panel.label(
            RichText::new(shown)
                .font(FontId::monospace(34.0))
                .color(theme::BRIGHT),
        );
    }
    if let Some(error) = &app.pair_error {
        panel.label(RichText::new(error).color(theme::RED));
    }
}

// ---- Main view -----------------------------------------------------------------------------

fn main_view(app: &mut App, ui: &mut Ui) {
    let width = (ui.max_rect().width() * 0.32).clamp(300.0, 420.0);
    egui::Panel::left("chats")
        .exact_size(width)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::LIST))
        .show(ui, |ui| chat_list(app, ui));
    egui::CentralPanel::no_frame()
        .frame(fill(theme::CHAT))
        .show(ui, |ui| chat::view(app, ui));
}

fn chat_list(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );

    // Header: our picture, title, status and menu.
    let (header, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(header, 0.0, theme::BAR);
    let me = app.me.clone().unwrap_or_default();
    let my_name = if app.my_name.is_empty() {
        "You".to_owned()
    } else {
        app.my_name.clone()
    };
    avatar(
        app,
        ui,
        Rect::from_center_size(
            pos2(header.left() + 34.0, header.center().y),
            vec2(38.0, 38.0),
        ),
        &me,
        &my_name,
    );
    ui.painter().text(
        pos2(header.left() + 64.0, header.center().y - 8.0),
        Align2::LEFT_CENTER,
        "Chats",
        theme::bold(19.0),
        theme::BRIGHT,
    );
    let (status, color) = match (&app.connection, app.syncing) {
        (Connection::Online, Some(progress)) => {
            (format!("Syncing history… {progress}%"), theme::ACCENT)
        }
        (Connection::Online, None) => (my_name, theme::MUTED),
        (Connection::Connecting, _) => ("Connecting…".to_owned(), theme::YELLOW),
        (Connection::Reconnecting(_), _) => ("Reconnecting…".to_owned(), theme::YELLOW),
    };
    paint_text(
        ui,
        pos2(header.left() + 64.0, header.center().y + 11.0),
        &status,
        FontId::proportional(12.0),
        color,
        full.width() - 120.0,
    );
    let menu_rect = Rect::from_center_size(
        pos2(header.right() - 28.0, header.center().y),
        vec2(34.0, 34.0),
    );
    let mut menu_ui = ui.new_child(egui::UiBuilder::new().max_rect(menu_rect));
    if icon_button(&mut menu_ui, glyph::SIGN_OUT, "Log out", 34.0).clicked() {
        app.confirm_logout = true;
    }

    // Search.
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let mut frame = Frame::new()
            .fill(theme::INPUT)
            .corner_radius(18.0)
            .inner_margin(Margin {
                left: 12,
                right: 12,
                top: 6,
                bottom: 6,
            });
        frame = frame.stroke(Stroke::NONE);
        frame.show(ui, |ui| {
            ui.set_width(full.width() - 48.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(glyph::SEARCH)
                        .font(theme::icon(13.0))
                        .color(theme::MUTED),
                );
                let response = ui.add(
                    TextEdit::singleline(&mut app.search)
                        .hint_text("Search")
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    app.search.clear();
                }
            });
        });
    });

    // Filters.
    ui.add_space(8.0);
    let archived = app.chats.iter().filter(|c| c.archived).count();
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        for (filter, label) in [
            (Filter::All, "All"),
            (Filter::Unread, "Unread"),
            (Filter::Groups, "Groups"),
            (Filter::Archived, "Archived"),
        ] {
            if filter == Filter::Archived && archived == 0 {
                continue;
            }
            let selected = app.filter == filter;
            let text = RichText::new(label).size(13.5).color(if selected {
                theme::CHAT
            } else {
                theme::MUTED
            });
            let button = egui::Button::new(text)
                .fill(if selected {
                    theme::ACCENT
                } else {
                    theme::INPUT
                })
                .corner_radius(14.0)
                .min_size(vec2(0.0, 28.0));
            if ui.add(button).clicked() {
                app.filter = filter;
            }
        }
    });
    ui.add_space(6.0);

    let query = app.search.trim().to_lowercase();
    let now = crate::paths::now_secs();
    let mut rows: Vec<(usize, String)> = app
        .chats
        .iter()
        .enumerate()
        .filter(|(_, chat)| match app.filter {
            Filter::All => !chat.archived,
            Filter::Unread => !chat.archived && chat.unread > 0,
            Filter::Groups => !chat.archived && chat.kind == ChatKind::Group,
            Filter::Archived => chat.archived,
        })
        .map(|(index, chat)| (index, app.chat_title(chat)))
        .filter(|(_, title)| query.is_empty() || title.to_lowercase().contains(&query))
        .collect();
    // Pinned first, then newest.
    rows.sort_by(|(a, _), (b, _)| {
        let (a, b) = (&app.chats[*a], &app.chats[*b]);
        b.pinned.cmp(&a.pinned).then(b.last_ts.cmp(&a.last_ts))
    });

    if rows.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            let text = if app.chats.is_empty() {
                "Your chats appear here as your phone sends them"
            } else {
                "No chats"
            };
            ui.label(RichText::new(text).color(theme::MUTED));
        });
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, 72.0, rows.len(), |ui, range| {
            for (index, title) in rows[range].iter().cloned() {
                let chat = app.chats[index].clone();
                chat_row(app, ui, &chat, &title, now);
            }
        });
}

fn chat_row(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str, now: i64) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
    let selected = app.open.as_deref() == Some(chat.id.as_str());
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(48.0, 48.0));
    avatar(app, ui, picture, &chat.id, title);

    let left = rect.left() + 74.0;
    let right = rect.right() - 16.0;
    let top_y = rect.center().y - 11.0;
    let bottom_y = rect.center().y + 12.0;
    let time = list_time(chat.last_ts);
    let unread = chat.unread > 0;
    let time_color = if unread { theme::ACCENT } else { theme::MUTED };
    let time_rect = ui.painter().text(
        pos2(right, top_y),
        Align2::RIGHT_CENTER,
        &time,
        FontId::proportional(12.0),
        time_color,
    );
    paint_text(
        ui,
        pos2(left, top_y),
        title,
        theme::bold(15.5),
        theme::BRIGHT,
        time_rect.left() - left - 8.0,
    );

    // Second line: badges on the right, then typing or the last message.
    let mut x = right;
    if unread {
        let text = if chat.unread > 999 {
            "999+".to_owned()
        } else {
            chat.unread.to_string()
        };
        let width = 20.0f32.max(10.0 + 7.0 * text.len() as f32);
        let badge = Rect::from_center_size(pos2(x - width / 2.0, bottom_y), vec2(width, 20.0));
        ui.painter().rect_filled(badge, 10.0, theme::ACCENT);
        ui.painter().text(
            badge.center(),
            Align2::CENTER_CENTER,
            text,
            theme::bold(11.5),
            theme::CHAT,
        );
        x = badge.left() - 6.0;
    }
    if chat.is_muted(now) {
        ui.painter().text(
            pos2(x, bottom_y),
            Align2::RIGHT_CENTER,
            glyph::MUTE,
            theme::icon(13.0),
            theme::FAINT,
        );
        x -= 20.0;
    }
    if chat.pinned {
        ui.painter().text(
            pos2(x, bottom_y),
            Align2::RIGHT_CENTER,
            glyph::PIN,
            theme::icon(13.0),
            theme::FAINT,
        );
        x -= 20.0;
    }
    let mut text_left = left;
    if let Some((who, activity, _)) = app.typing.get(&chat.id) {
        let doing = if *activity == Activity::Recording {
            "recording audio…"
        } else {
            "typing…"
        };
        let text = if chat.kind == ChatKind::Group {
            format!("{} is {doing}", app.person_name(who))
        } else {
            doing.to_owned()
        };
        paint_text(
            ui,
            pos2(text_left, bottom_y),
            &text,
            FontId::proportional(13.5),
            theme::ACCENT,
            x - text_left - 6.0,
        );
    } else {
        if chat.preview_from_me && chat.preview_status != Status::None {
            let width = ticks(ui, text_left + 18.0, bottom_y, chat.preview_status, 13.0);
            text_left += width + 6.0;
        }
        let preview = resolve_people(&chat.preview, |jid| app.person_name(jid));
        paint_text(
            ui,
            pos2(text_left, bottom_y),
            &preview,
            FontId::proportional(13.5),
            theme::MUTED,
            x - text_left - 6.0,
        );
    }
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );

    if response.clicked() {
        let ctx = ui.ctx().clone();
        app.open_chat(&ctx, chat.id.clone());
    }
}

fn confirm_logout(app: &mut App, ctx: &egui::Context) {
    if !app.confirm_logout {
        return;
    }
    egui::Area::new(egui::Id::unique("logout-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    egui::Area::new(egui::Id::unique("logout"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new().fill(theme::BAR).corner_radius(CornerRadius::same(12)).inner_margin(Margin::same(24)).show(ui, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Log out?").font(theme::bold(18.0)).color(theme::BRIGHT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new("This unlinks Chigosapp from your phone and deletes the chats stored on this computer.")
                        .color(theme::TEXT),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new("Log out").color(Color32::WHITE)).fill(theme::RED).corner_radius(16.0).min_size(vec2(96.0, 32.0))).clicked() {
                        app.confirm_logout = false;
                        app.send(Command::Logout);
                    }
                    if ui.add(egui::Button::new("Cancel").corner_radius(16.0).min_size(vec2(96.0, 32.0))).clicked()
                        || ui.input(|i| i.key_pressed(Key::Escape))
                    {
                        app.confirm_logout = false;
                    }
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Ana Pérez"), "AP");
        assert_eq!(initials("~leo"), "L");
        assert_eq!(initials("+5491112345678"), "5");
        assert_eq!(initials("Fútbol de los jueves"), "FJ");
    }

    #[test]
    fn file_uris_name_local_files() {
        let windows = std::path::Path::new(r"C:\Users\ana\media\photo.jpg");
        assert_eq!(file_uri(windows), r"file:///C:\Users\ana\media\photo.jpg");
        let unix = std::path::Path::new("/home/ana/photo.jpg");
        assert_eq!(file_uri(unix), "file:///home/ana/photo.jpg");
    }
}
