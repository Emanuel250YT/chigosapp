//! Drawing: the link screen, the chat list and the open chat.

use chrono::{Datelike, Local, TimeZone};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke,
    TextEdit, Ui, Vec2, pos2, vec2,
};

use std::collections::{HashMap, HashSet};

use crate::app::{App, Auth, Filter, LinkMode, Section, avatar_uri};
use crate::model::{Chat, ChatKind, Status};
use crate::session::{Activity, Command};
use crate::theme::{self, glyph};

pub mod attach;
mod block;
mod business;
mod call;
mod calls;
mod channels;
mod chat;
pub mod chat_menu;
mod chats_header;
pub mod communities;
mod docview;
pub mod edits;
pub mod expressions;
mod formatting;
pub mod forward;
mod gallery;
mod listening;
pub mod lists;
mod me;
mod mentions;
pub mod new_chat;
pub mod new_group;
mod photo;
mod pins;
mod player;
mod profile;
pub mod rail;
mod reading;
mod search;
pub mod select;
pub mod settings;
mod starred;
pub mod start;
mod status;
pub mod stickers;
pub mod updates;
mod voice;

/// The widest and tallest texture (see Chigocord): keeps egui's font atlas from growing huge.
pub const MAX_TEXTURE_SIDE: usize = 2048;
/// The same while the hidden window lets go of its memory: the change makes egui start its font
/// atlas over, so the glyphs drawn so far (every emoji the panel showed) leave memory, and
/// showing the window starts it over once more, small.
const HIDDEN_TEXTURE_SIDE: usize = 1024;

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.background(ctx);
        crate::memory::MemoryLog::tick(self, ctx);
        crate::app_lock::tick(self, ctx);
        crate::notify::tick(self, ctx);
        crate::shortcuts::before(self, ctx);
        self.zoom_input(ctx);
        self.pump(ctx);
        self.poll_profile(ctx);
        self.poll_search(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        crate::app_lock::saw_input(self, raw_input);
        status::take_keys(self, raw_input);
        crate::clipboard::translate(self, ctx, raw_input);
        let most = if self.released {
            HIDDEN_TEXTURE_SIDE
        } else {
            MAX_TEXTURE_SIDE
        };
        raw_input.max_texture_side = Some(
            raw_input
                .max_texture_side
                .map_or(most, |side| side.min(most)),
        );
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // Hidden, with its memory let go: this pass only frees textures (see
        // `App::let_go_hidden`), and drawing would load the pictures again.
        if self.released {
            return;
        }
        self.screenshot_tick(&ui.ctx().clone());
        // Locked: the unlock screen alone (and the way out, logging out).
        if self.lock.locked {
            settings::lock::screen(self, ui);
            confirm_logout(self, &ui.ctx().clone());
            notice(self, ui);
            self.playback.end_frame();
            self.documents.end_frame();
            return;
        }
        match self.auth {
            Auth::LoggedIn => {
                // Before the content: it takes the Escape that closes it.
                forward::dialog(self, &ui.ctx().clone());
                main_view(self, ui);
            }
            Auth::LoggedOut => login_view(self, ui),
            Auth::Unknown => splash(self, ui),
        }
        confirm_logout(self, &ui.ctx().clone());
        chat_menu::confirm(self, &ui.ctx().clone());
        select::confirm(self, &ui.ctx().clone());
        edits::delete_dialog(self, &ui.ctx().clone());
        start::dialog(self, &ui.ctx().clone());
        lists::dialogs(self, &ui.ctx().clone());
        business::dialogs(self, &ui.ctx().clone());
        call::show(self, &ui.ctx().clone());
        photo::show(self, &ui.ctx().clone());
        status::viewer(self, &ui.ctx().clone());
        updates::toast(self, &ui.ctx().clone());
        voice::show(self, &ui.ctx().clone());
        notice(self, ui);
        hand_over_clickables(ui.ctx());
        // GIFs, stickers and the viewer's video that were not drawn this frame stop here, and so
        // does a document no longer shown.
        self.playback.end_frame();
        self.documents.end_frame();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        crate::instance::mark_quitting();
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
/// What keeps a list over the message box working while the box itself lost the keyboard: a
/// press on the list and Esc both take it away before the list is drawn.
#[derive(Clone, Copy, Default)]
pub(crate) struct OverBox {
    /// Shown last frame.
    shown: bool,
    /// The mouse is pressed on it: the click is not over.
    held: bool,
}

impl OverBox {
    /// Whether the list still answers this frame, for the message box `composer`.
    pub fn answers(self, ctx: &egui::Context, composer: egui::Id) -> bool {
        self.held
            || ctx.memory(|m| m.has_focus(composer))
            || (self.shown && ctx.input(|i| i.key_pressed(Key::Escape)))
    }

    /// The list was drawn on `rect`. Returns what to keep for the next frame, and whether the
    /// box needs the keyboard back (a click on the list ended).
    pub fn drawn(self, ctx: &egui::Context, rect: Rect) -> (Self, bool) {
        let held = ctx.input(|i| {
            i.pointer.any_down() && i.pointer.press_origin().is_some_and(|at| rect.contains(at))
        });
        (Self { shown: true, held }, self.held && !held)
    }
}

pub(crate) fn paint_text(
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
/// A `bytes://` address for these picture bytes: a new picture gets a new address, so egui never
/// shows the old one from its cache.
pub fn bytes_uri(kind: &str, bytes: &std::sync::Arc<[u8]>) -> String {
    format!("bytes://{kind}/{:p}-{}.jpg", bytes.as_ptr(), bytes.len())
}

pub fn avatar(app: &mut App, ui: &Ui, rect: Rect, jid: &str, title: &str) {
    avatar_shaped(app, ui, rect, jid, title, rect.width() / 2.0);
}

/// A profile picture with rounded corners: communities are rounded squares, like on the phone.
pub fn avatar_shaped(app: &mut App, ui: &Ui, rect: Rect, jid: &str, title: &str, radius: f32) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let bytes = if app.demo { None } else { app.avatar(jid) };
    match bytes {
        Some(bytes) => {
            ui.painter().rect_filled(rect, radius, theme::SELECTED);
            egui::Image::from_bytes(avatar_uri(jid), egui::load::Bytes::Shared(bytes))
                .corner_radius(radius)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => {
            let color = theme::name_color(jid);
            ui.painter()
                .rect_filled(rect, radius, color.gamma_multiply(0.28));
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
        t!("Yesterday").to_owned()
    } else if (2..7).contains(&days) {
        crate::i18n::weekday(&date).to_owned()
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

/// A rounded search field with a magnifier, `width` wide.
pub(crate) fn search_field(
    ui: &mut Ui,
    text: &mut String,
    id: egui::Id,
    hint: &str,
    width: f32,
) -> egui::Response {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(18.0)
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(glyph::SEARCH)
                        .font(theme::icon(13.0))
                        .color(theme::MUTED),
                );
                ui.add(
                    TextEdit::singleline(text)
                        .id(id)
                        .hint_text(hint)
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                )
            })
            .inner
        })
        .inner
}

/// Whether a link was clicked open: with the left button, or with the wheel (the middle
/// button), which opens links in browsers too.
pub(crate) fn link_opened(response: &egui::Response) -> bool {
    response.clicked() || response.middle_clicked()
}

/// The pointing hand over whatever the pointer would click, as in browsers: buttons, menu
/// entries, rows, icons and tiles. Not over what a click only selects or drags (a message's
/// text, a slider), not over a backdrop that closes what is on it, and never in place of a
/// cursor a widget picked this frame (a text field's I-beam).
fn hand_over_clickables(ctx: &egui::Context) {
    if ctx.output(|o| o.cursor_icon) != egui::CursorIcon::Default {
        return;
    }
    let Some(pointer) = ctx.pointer_hover_pos() else {
        return;
    };
    let Some(hit) = ctx.viewport(|viewport| viewport.hits.click) else {
        return;
    };
    if !hit.enabled || !hit.sense.senses_click() || hit.sense.senses_drag() {
        return;
    }
    let screen = ctx.content_rect();
    let rect = ctx
        .layer_transform_to_global(hit.layer_id)
        .unwrap_or_default()
        * hit.interact_rect;
    let backdrop = rect.width() >= screen.width() * 0.9 && rect.height() >= screen.height() * 0.9;
    // The hit test also takes a widget a few points away: only one under the pointer counts.
    if !backdrop && rect.contains(pointer) {
        ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

pub(crate) fn icon_button(ui: &mut Ui, glyph: &str, tooltip: &str, size: f32) -> egui::Response {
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

/// While the session starts: the logo alone.
fn splash(app: &App, ui: &mut Ui) {
    let _ = app;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::BAR);
    let logo = logo(ui.ctx());
    egui::Image::new(&logo).paint_at(
        ui,
        Rect::from_center_size(rect.center(), vec2(120.0, 120.0)),
    );
}

/// The app's icon (white lines on transparency) as a texture, made once.
fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::unique("chigosapp-logo");
    if let Some(texture) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return texture;
    }
    let icon = crate::icon();
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    let texture = ctx.load_texture("chigosapp-logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    texture
}

// ---- Linking -------------------------------------------------------------------------------

fn login_view(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::BAR);
    // No card around it: the steps and the code sit on the window itself.
    let inner = Rect::from_center_size(
        full.center() - vec2(0.0, 24.0),
        vec2(
            780.0f32.min(full.width() - 80.0),
            340.0f32.min(full.height() - 120.0),
        ),
    );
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
        RichText::new(t!("Use Chigosapp on your computer"))
            .font(theme::bold(26.0))
            .color(theme::BRIGHT),
    );
    text_ui.add_space(22.0);
    let steps: [&str; 4] = match app.link_mode {
        LinkMode::Qr => [
            t!("Open WhatsApp on your phone"),
            t!("Tap Menu or Settings and select Linked devices"),
            t!("Tap Link a device"),
            t!("Point your phone at this screen to scan the code"),
        ],
        LinkMode::Phone => [
            t!("Type your phone number with the country code"),
            t!("On your phone: Linked devices > Link a device"),
            t!("Tap Link with phone number instead"),
            t!("Enter the 8-character code shown here"),
        ],
    };
    for (i, step) in steps.iter().enumerate() {
        // Longer languages wrap under the step instead of running into the code.
        text_ui.horizontal_top(|ui| {
            ui.label(
                RichText::new(format!("{}.", i + 1))
                    .font(theme::bold(16.0))
                    .color(theme::ACCENT),
            );
            ui.add(egui::Label::new(RichText::new(*step).size(16.0).color(theme::TEXT)).wrap());
        });
        text_ui.add_space(8.0);
    }
    text_ui.add_space(18.0);
    let switch = match app.link_mode {
        LinkMode::Qr => t!("Link with phone number instead"),
        LinkMode::Phone => t!("Link with a QR code instead"),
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
    // At the foot of the window, centred, growing upwards when a longer language wraps it.
    let foot = ui.painter().layout(
        t!("Unofficial client, not affiliated with WhatsApp or Meta. Messages stay end-to-end encrypted.").to_owned(),
        FontId::proportional(12.0),
        theme::FAINT,
        inner.width(),
    );
    let foot_pos = pos2(
        full.center().x - foot.size().x / 2.0,
        full.bottom() - 28.0 - foot.size().y,
    );
    ui.painter().galley(foot_pos, foot, theme::FAINT);

    language_corner(app, ui, full);
    match app.link_mode {
        LinkMode::Qr => qr_panel(app, ui, qr_rect),
        LinkMode::Phone => phone_panel(
            app,
            ui,
            Rect::from_min_size(qr_rect.min, vec2(qr_side, qr_side + 80.0)),
        ),
    }
}

/// The interface's language at the top right of the link screen: a globe, the language and a
/// chevron, framed only while hovered; a menu with Windows' language and each language.
fn language_corner(app: &mut App, ui: &mut Ui, full: Rect) {
    use crate::i18n::Language;
    let hover_id = egui::Id::unique("link-language");
    let hovered = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(hover_id))
        .unwrap_or(false);
    let color = if hovered { theme::BRIGHT } else { theme::MUTED };
    let name = ui.painter().layout_no_wrap(
        crate::i18n::current().name().to_owned(),
        FontId::proportional(14.0),
        color,
    );
    let (pad, gap, globe, chevron) = (14.0, 8.0, 16.0, 10.0);
    let width = pad + globe + gap + name.size().x + gap + chevron + pad;
    let rect = Rect::from_min_size(
        pos2(full.right() - 24.0 - width, full.top() + 18.0),
        vec2(width, 36.0),
    );
    let response = ui
        .interact(rect, hover_id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.ctx()
        .data_mut(|d| d.insert_temp(hover_id, response.hovered()));
    if response.hovered() {
        ui.painter().rect_filled(rect, 18.0, theme::HOVER);
    }
    let mut x = rect.left() + pad;
    ui.painter().text(
        pos2(x + globe / 2.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::GLOBE,
        theme::icon(globe),
        color,
    );
    x += globe + gap;
    let name_size = name.size();
    ui.painter()
        .galley(pos2(x, rect.center().y - name_size.y / 2.0), name, color);
    x += name_size.x + gap;
    ui.painter().text(
        pos2(x + chevron / 2.0, rect.center().y + 1.0),
        Align2::CENTER_CENTER,
        glyph::CHEVRON_DOWN,
        theme::icon(chevron),
        color,
    );
    let mut chosen = app.language;
    let mut popup = egui::Popup::menu(&response);
    // `--demo-login language` shows the menu open.
    let demo_open = egui::Id::unique("demo-language-open");
    if ui
        .ctx()
        .data_mut(|d| d.remove_temp::<bool>(demo_open))
        .unwrap_or(false)
    {
        popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
    }
    popup.show(|ui| {
        ui.set_min_width(rect.width().max(220.0));
        ui.spacing_mut().button_padding = vec2(12.0, 7.0);
        ui.spacing_mut().item_spacing.y = 2.0;
        let automatic = Language::automatic_label();
        if ui.selectable_label(chosen.is_none(), automatic).clicked() {
            chosen = None;
        }
        for language in Language::ALL {
            if ui
                .selectable_label(chosen == Some(language), language.name())
                .clicked()
            {
                chosen = Some(language);
            }
        }
    });
    me::set_language(app, chosen);
}

/// The link screen's main button: full width, its label centred with room on every side (a
/// longer language wraps inside it instead of touching the edges), dimmed while it cannot be used.
fn primary_button(ui: &mut Ui, text: &str, enabled: bool, width: f32) -> egui::Response {
    let (pad_x, pad_y) = (20.0, 12.0);
    let color = if enabled { theme::CHAT } else { theme::FAINT };
    let galley = ui.painter().layout(
        text.to_owned(),
        theme::bold(15.0),
        color,
        width - pad_x * 2.0,
    );
    let height = (galley.size().y + pad_y * 2.0).max(44.0);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let fill = if !enabled {
        theme::INPUT
    } else if response.is_pointer_button_down_on() {
        Color32::from_rgb(0x33, 0xbb, 0x8b)
    } else if response.hovered() {
        Color32::from_rgb(0x58, 0xe0, 0xb0)
    } else {
        theme::ACCENT
    };
    ui.painter().rect_filled(rect, 10.0, fill);
    let size = galley.size();
    ui.painter()
        .galley(rect.center() - size / 2.0, galley, color);
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    }
}

fn qr_panel(app: &mut App, ui: &mut Ui, rect: Rect) {
    let Some(code) = app.qr.clone() else {
        // No empty white square while it comes: a spinner on the window itself.
        egui::Spinner::new()
            .size(32.0)
            .color(theme::MUTED)
            .paint_at(ui, Rect::from_center_size(rect.center(), vec2(32.0, 32.0)));
        ui.painter().text(
            rect.center() + vec2(0.0, 36.0),
            Align2::CENTER_TOP,
            t!("Getting a code…"),
            FontId::proportional(14.0),
            theme::MUTED,
        );
        return;
    };
    // The code keeps its white ground: phones read it far better dark on light.
    ui.painter().rect_filled(rect, 12.0, Color32::WHITE);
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
    panel.label(RichText::new(t!("Phone number")).color(theme::MUTED));
    panel.add_space(4.0);
    let response = panel.add(
        TextEdit::singleline(&mut app.phone_input)
            .hint_text("+54 9 11 1234 5678")
            .desired_width(rect.width())
            .margin(Margin::symmetric(14, 12))
            .font(FontId::proportional(16.0)),
    );
    let digits = app.phone_input.chars().filter(char::is_ascii_digit).count();
    panel.add_space(10.0);
    let enter = response.lost_focus() && panel.input(|i| i.key_pressed(Key::Enter));
    let button = primary_button(&mut panel, t!("Get code"), digits >= 8, rect.width());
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
        panel.label(RichText::new(t!("Enter this code on your phone")).color(theme::MUTED));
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
    egui::Panel::left("rail")
        .exact_size(rail::WIDTH)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::BAR))
        .show(ui, |ui| rail::show(app, ui));
    listening::bar(app, ui);
    // The media of every chat takes the whole width beside the rail.
    if app.section == Section::Media {
        egui::CentralPanel::no_frame()
            .frame(fill(theme::CHAT))
            .show(ui, |ui| gallery::view(app, ui));
        return;
    }
    let width = (ui.max_rect().width() * 0.32).clamp(300.0, 420.0);
    egui::Panel::left("chats")
        .exact_size(width)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::LIST))
        .show(ui, |ui| {
            // New chat, group, community and contact pages cover the section they opened in.
            if new_chat::shown(app) {
                return new_chat::show(app, ui);
            }
            match app.section {
                Section::Chats | Section::Archived if app.starred.view.is_some() => {
                    starred::pane(app, ui)
                }
                Section::Chats | Section::Archived => chat_list(app, ui),
                Section::Status => status::pane(app, ui),
                Section::Profile => me::view(app, ui),
                Section::Calls => calls::pane(app, ui),
                Section::Channels => channels::pane(app, ui),
                Section::Communities => communities::pane(app, ui),
                Section::Business => business::pane(app, ui),
                // The media of every chat takes the whole width (above).
                Section::Media => {}
                Section::Settings => settings::pane(app, ui),
            }
        });
    egui::CentralPanel::no_frame()
        .frame(fill(theme::CHAT))
        .show(ui, |ui| {
            if app.open.is_some() {
                return chat::view(app, ui);
            }
            match app.section {
                Section::Calls => calls::empty(app, ui),
                Section::Channels => channels::empty(app, ui),
                Section::Communities => communities::empty(app, ui),
                Section::Business => business::empty(app, ui),
                Section::Media => {}
                Section::Settings => settings::empty(app, ui),
                Section::Chats | Section::Archived | Section::Status | Section::Profile => {
                    chat::view(app, ui)
                }
            }
        });
}

/// A menu entry's text: `icon` from the icon font (the text fonts do not fall back to it, so a
/// glyph inside plain text draws as a box), then `label`. `color` paints both, else the menu's
/// text colour; with `icon_shown` off the icon keeps its room but is not drawn, so entries with
/// and without one line up.
pub(crate) fn icon_text(
    ui: &Ui,
    icon: &str,
    label: &str,
    color: Option<Color32>,
    icon_shown: bool,
) -> LayoutJob {
    let color = color.unwrap_or(Color32::PLACEHOLDER);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let format = |font_id: FontId, color: Color32| egui::TextFormat {
        font_id,
        color,
        valign: egui::Align::Center,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    let icon_color = if icon_shown {
        color
    } else {
        Color32::TRANSPARENT
    };
    job.append(icon, 0.0, format(theme::icon(font.size * 0.95), icon_color));
    job.append(label, 10.0, format(font, color));
    job
}

/// A section's header on the left side: its title, as the chat list's, and the line that parts
/// the left side from the right.
pub(crate) fn pane_header(ui: &mut Ui, title: &str) -> Rect {
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );
    let (header, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(header, 0.0, theme::BAR);
    paint_text(
        ui,
        pos2(header.left() + 20.0, header.center().y),
        title,
        theme::bold(19.0),
        theme::BRIGHT,
        full.width() - 40.0,
    );
    header
}

/// The right side of a section while nothing is open in it: its icon, a title and a line of
/// text, and the encryption note at the foot.
pub(crate) fn empty_pane(ui: &mut Ui, icon: &str, title: &str, text: &str) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::CHAT);
    let c = rect.center();
    ui.painter().text(
        c - vec2(0.0, 64.0),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(44.0),
        theme::FAINT,
    );
    ui.painter().text(
        c - vec2(0.0, 12.0),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(26.0),
        theme::BRIGHT,
    );
    let wrap = (rect.width() - 80.0).clamp(120.0, 520.0);
    let mut job = LayoutJob::simple(
        text.to_owned(),
        FontId::proportional(14.0),
        theme::MUTED,
        wrap,
    );
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(pos2(c.x, c.y + 18.0), galley, theme::MUTED);
    ui.painter().text(
        pos2(c.x, rect.bottom() - 36.0),
        Align2::CENTER_CENTER,
        t!("🔒 Your personal messages are end-to-end encrypted"),
        FontId::proportional(12.5),
        theme::FAINT,
    );
}

fn chat_list(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );

    // Header: "Chats" with its buttons, select mode's count, or the archived chats' own.
    let archived = app.section == Section::Archived;
    let selecting = select::active(app);
    if selecting {
        select::header(app, ui);
        select::bar(app, ui);
    } else if archived {
        chats_header::archived(app, ui);
    } else {
        chats_header::chats(app, ui);
    }
    if archived {
        chats_header::archived_note(ui);
    } else {
        search_and_filters(app, ui, full);
    }
    chat_rows(app, ui, archived, selecting);
}

/// The chats' search field and filter chips.
fn search_and_filters(app: &mut App, ui: &mut Ui, full: Rect) {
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
                        .id(egui::Id::unique("chat-search"))
                        .hint_text(t!("Search"))
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                // With a chat open, Ctrl+F searches its messages instead.
                if app.open.is_none()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F))
                {
                    response.request_focus();
                }
                if response.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    app.search.clear();
                }
            });
        });
    });

    // Filters, with favorites and the chat lists (crate::ui::lists).
    ui.add_space(8.0);
    lists::filter_row(app, ui);
    ui.add_space(6.0);
}

/// The chats the filter and the search let through; the archived ones under Archived.
fn chat_rows(app: &mut App, ui: &mut Ui, archived: bool, selecting: bool) {
    let filter = if archived {
        Filter::Archived
    } else {
        app.filter
    };
    let query = if archived {
        String::new()
    } else {
        app.search.trim().to_lowercase()
    };
    let now = crate::paths::now_secs();
    // "yo", "me", your name or your number: your own chat, to send yourself messages.
    let me_searched = !query.is_empty() && app.search_means_me(&query);
    let mut rows: Vec<(usize, String)> = app
        .chats
        .iter()
        .enumerate()
        // Channels have a section of their own.
        .filter(|(_, chat)| chat.kind != ChatKind::Channel)
        .filter(|(_, chat)| match filter {
            Filter::All => !chat.archived,
            Filter::Unread => !chat.archived && chat.unread > 0,
            Filter::Groups => !chat.archived && chat.kind == ChatKind::Group,
            Filter::Archived => chat.archived,
            Filter::Favorites | Filter::List(_) => lists::admits(app, filter, chat),
        })
        .map(|(index, chat)| (index, app.chat_title(chat)))
        .filter(|(index, title)| {
            query.is_empty()
                || title.to_lowercase().contains(&query)
                || (me_searched && app.is_me(&app.chats[*index].id))
        })
        .collect();
    // Pinned first, then newest.
    rows.sort_by(|(a, _), (b, _)| {
        let (a, b) = (&app.chats[*a], &app.chats[*b]);
        b.pinned.cmp(&a.pinned).then(b.last_ts.cmp(&a.last_ts))
    });

    // Searched for, but never written to: a row that starts it.
    let new_me_chat = (me_searched
        && !archived
        && !selecting
        && filter == Filter::All
        && !rows
            .iter()
            .any(|(index, _)| app.is_me(&app.chats[*index].id)))
    .then(|| app.me.clone())
    .flatten()
    .map(|me| {
        let mut chat = Chat::new(me);
        chat.preview = t!("Message yourself").to_owned();
        let title = app.chat_title(&chat);
        (chat, title)
    });
    if rows.is_empty() && new_me_chat.is_none() && !archived && lists::empty_filter(app, ui) {
        return;
    }
    if rows.is_empty() && new_me_chat.is_none() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            let text = if archived {
                t!("No archived chats")
            } else if app.chats.is_empty() {
                t!("Your chats appear here as your phone sends them")
            } else {
                t!("No chats")
            };
            ui.label(RichText::new(text).color(theme::MUTED));
        });
        return;
    }
    // Searching and the Unread and Archived lists stay flat, so nothing hides in a folder.
    // In select mode too: each group is ticked on its own.
    let folders = query.is_empty() && !selecting && matches!(filter, Filter::All | Filter::Groups);
    let mut items = if folders {
        fold_communities(app, rows)
    } else {
        rows.into_iter()
            .map(|(index, title)| Item::Chat(index, title, false))
            .collect()
    };
    if let Some((chat, title)) = new_me_chat {
        items.push(Item::NewChat(Box::new(chat), title));
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, 72.0, items.len(), |ui, range| {
            for item in &items[range] {
                match item {
                    Item::Chat(index, title, inside) => {
                        let chat = app.chats[*index].clone();
                        chat_row(app, ui, &chat, title, now, *inside);
                    }
                    Item::Folder(folder) => folder_row(app, ui, folder, now),
                    Item::NewChat(chat, title) => chat_row(app, ui, chat, title, now, false),
                }
            }
        });
}

/// One row of the chat list.
enum Item {
    /// A chat (its index in `app.chats` and its title); `true` when it sits inside a community.
    Chat(usize, String, bool),
    Folder(Folder),
    /// A chat not started yet (your own, searched for) and its title.
    NewChat(Box<Chat>, String),
}

/// A community, listed like a folder holding its groups.
struct Folder {
    jid: String,
    name: String,
    /// The newest group first: (index in `app.chats`, title).
    groups: Vec<(usize, String)>,
    open: bool,
}

/// Puts each community's groups under one folder row, where its newest group would be, and lists
/// them under it while it is open.
fn fold_communities(app: &App, rows: Vec<(usize, String)>) -> Vec<Item> {
    let mut groups: HashMap<&str, Vec<(usize, String)>> = HashMap::new();
    for (index, title) in &rows {
        if let Some(community) = app.chats[*index].community.as_deref() {
            groups
                .entry(community)
                .or_default()
                .push((*index, title.clone()));
        }
    }
    let mut placed: HashSet<&str> = HashSet::new();
    let mut items = Vec::with_capacity(rows.len());
    for (index, title) in rows {
        let Some(community) = app.chats[index].community.as_deref() else {
            items.push(Item::Chat(index, title, false));
            continue;
        };
        if !placed.insert(community) {
            continue;
        }
        let groups = groups.remove(community).unwrap_or_default();
        let open = app.expanded.contains(community);
        let inside: Vec<Item> = if open {
            groups
                .iter()
                .map(|(index, title)| Item::Chat(*index, title.clone(), true))
                .collect()
        } else {
            Vec::new()
        };
        items.push(Item::Folder(Folder {
            jid: community.to_owned(),
            name: app
                .communities
                .get(community)
                .cloned()
                .unwrap_or_else(|| t!("Community").to_owned()),
            groups,
            open,
        }));
        items.extend(inside);
    }
    items
}

fn folder_row(app: &mut App, ui: &mut Ui, folder: &Folder, now: i64) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(48.0, 48.0));
    let picture_jid = community_picture(app, &folder.jid);
    avatar_shaped(app, ui, picture, &picture_jid, &folder.name, 12.0);
    response.context_menu(|ui| folder_menu(app, ui, folder));

    let left = rect.left() + 74.0;
    let right = rect.right() - 16.0;
    let top_y = rect.center().y - 11.0;
    let bottom_y = rect.center().y + 12.0;
    let newest = folder.groups.first().map(|(index, _)| &app.chats[*index]);
    let unread: u32 = folder
        .groups
        .iter()
        .map(|(index, _)| &app.chats[*index])
        .filter(|chat| !chat.is_muted(now))
        .map(|chat| chat.unread)
        .sum();
    let time = newest
        .map(|chat| list_time(chat.last_ts))
        .unwrap_or_default();
    let time_rect = ui.painter().text(
        pos2(right, top_y),
        Align2::RIGHT_CENTER,
        &time,
        FontId::proportional(12.0),
        if unread > 0 {
            theme::ACCENT
        } else {
            theme::MUTED
        },
    );
    paint_text(
        ui,
        pos2(left, top_y),
        &folder.name,
        theme::bold(15.5),
        theme::BRIGHT,
        time_rect.left() - left - 8.0,
    );

    let mut x = right;
    let chevron = if folder.open {
        glyph::CHEVRON_DOWN
    } else {
        glyph::CHEVRON_RIGHT
    };
    let chevron_rect = ui.painter().text(
        pos2(x, bottom_y),
        Align2::RIGHT_CENTER,
        chevron,
        theme::icon(12.0),
        theme::MUTED,
    );
    x = chevron_rect.left() - 8.0;
    if unread > 0 {
        let text = if unread > 999 {
            "999+".to_owned()
        } else {
            unread.to_string()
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
    if chat_menu::community_muted(&app.chats, &folder.jid, now) {
        ui.painter().text(
            pos2(x, bottom_y),
            Align2::RIGHT_CENTER,
            glyph::MUTE,
            theme::icon(13.0),
            theme::FAINT,
        );
        x -= 20.0;
    }
    // Closed, it says where the latest message is; open, how many groups it holds.
    let summary = match (folder.open, newest) {
        (false, Some(chat)) => {
            let group = &folder.groups[0].1;
            let preview = app.kept_text(&chat.preview);
            let preview = crate::markup::plain(&app.with_mentions(&preview, &[]));
            format!("{group}: {preview}")
        }
        _ => tn!("{n} group|{n} groups", n = folder.groups.len()),
    };
    paint_text(
        ui,
        pos2(left, bottom_y),
        &summary,
        FontId::proportional(13.5),
        theme::MUTED,
        x - left - 6.0,
    );
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
    if response.clicked() && !app.expanded.remove(&folder.jid) {
        app.expanded.insert(folder.jid.clone());
    }
}

/// The picture shown for a community: its own; without one, that of the group picked for it,
/// else of its busiest group, where most of the talk happens.
pub(crate) fn community_picture(app: &mut App, community: &str) -> String {
    if app.avatar(community).is_some() {
        return community.to_owned();
    }
    let groups = app
        .community_pictures
        .get(community)
        .cloned()
        .unwrap_or_default();
    groups
        .into_iter()
        .find(|group| app.avatar(group).is_some())
        .unwrap_or_else(|| community.to_owned())
}

/// Right-click on a community: muting it and, without a picture of its own, which group's
/// picture its folder shows.
fn folder_menu(app: &mut App, ui: &mut Ui, folder: &Folder) {
    chat_menu::community_menu(app, ui, &folder.jid);
    if app.avatar(&folder.jid).is_some() {
        return;
    }
    ui.separator();
    ui.label(
        RichText::new(t!("Folder picture from"))
            .size(12.5)
            .color(theme::MUTED),
    );
    let picked = app.db.community_picture_from(&folder.jid).ok().flatten();
    if ui
        .selectable_label(picked.is_none(), t!("The group with the most messages"))
        .clicked()
    {
        app.pick_community_picture(&folder.jid, None);
        ui.close();
    }
    for (index, title) in &folder.groups {
        let id = app.chats[*index].id.clone();
        if ui
            .selectable_label(picked.as_deref() == Some(id.as_str()), title)
            .clicked()
        {
            app.pick_community_picture(&folder.jid, Some(&id));
            ui.close();
        }
    }
}

fn chat_row(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str, now: i64, inside: bool) {
    let (full, _) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::hover());
    let response = ui.interact(
        full,
        egui::Id::unique(("chat-row", &chat.id)),
        Sense::click(),
    );
    // In select mode each row has its tick at the left, and a click ticks it.
    let tick = select::ticked(app, &chat.id);
    let selected = tick.unwrap_or(app.open.as_deref() == Some(chat.id.as_str()));
    let background = if selected {
        theme::SELECTED
    } else if response.hovered() {
        theme::HOVER
    } else {
        theme::LIST
    };
    if background != theme::LIST {
        ui.painter().rect_filled(full, 0.0, background);
    }
    if let Some(on) = tick {
        select::paint_row_tick(ui, full, on);
    }
    // A community's groups sit a step in, behind a faint guide line.
    let indent = if inside { 22.0 } else { 0.0 } + if tick.is_some() { 40.0 } else { 0.0 };
    if inside {
        ui.painter().vline(
            full.left() + 38.0,
            full.y_range(),
            Stroke::new(2.0, theme::LINE),
        );
    }
    let rect = Rect::from_min_max(pos2(full.left() + indent, full.top()), full.max);
    let side = if inside { 42.0 } else { 48.0 };
    let center = pos2(rect.left() + 38.0, rect.center().y);
    // A contact with statuses up gets the ring of the Status pane around their picture; a click
    // on it opens them, as on the phone.
    let statuses = if chat.kind == ChatKind::Direct {
        crate::status::ring_of(&app.statuses.updates, &chat.id, now)
    } else {
        Vec::new()
    };
    // Out of its folder, a community's group says which community it is in: the community's
    // name above its own and its picture behind the group's.
    let community = chat.community.as_deref().filter(|_| !inside).map(|jid| {
        let name = app
            .communities
            .get(jid)
            .cloned()
            .unwrap_or_else(|| t!("Community").to_owned());
        (jid.to_owned(), name)
    });
    let picture = if let Some((jid, name)) = &community {
        let area = Rect::from_center_size(center, vec2(side, side));
        let behind = Rect::from_min_size(area.min, vec2(34.0, 34.0));
        let shown = community_picture(app, jid);
        avatar_shaped(app, ui, behind, &shown, name, 9.0);
        let front = Rect::from_min_size(area.max - vec2(32.0, 32.0), vec2(32.0, 32.0));
        ui.painter()
            .circle_filled(front.center(), front.width() / 2.0 + 2.5, background);
        front
    } else if statuses.is_empty() {
        Rect::from_center_size(center, vec2(side, side))
    } else {
        status::ring(ui.painter(), center, side / 2.0 + 1.0, &statuses);
        Rect::from_center_size(center, vec2(side - 8.0, side - 8.0))
    };
    avatar(app, ui, picture, &chat.id, title);
    let picture_clicked = !statuses.is_empty()
        && tick.is_none()
        && response.clicked()
        && response
            .interact_pointer_pos()
            .is_some_and(|p| picture.expand(4.0).contains(p));

    // Right-click: pin, archive, mute, clear, delete or exit, as on the phone.
    if tick.is_some() {
        // Select mode has its own bar for these.
    } else if !app.chats.iter().any(|c| c.id == chat.id) {
        // A chat not started yet (your own, searched for) has nothing to pin or archive.
    } else if app.demo_chat_menu.as_deref() == Some(chat.id.as_str()) {
        egui::Popup::menu(&response)
            .open(true)
            .at_position(pos2(full.left() + 150.0, full.center().y))
            .show(|ui| chat_menu::menu(app, ui, chat, title));
    } else {
        response.context_menu(|ui| chat_menu::menu(app, ui, chat, title));
    }

    let left = rect.left() + 74.0;
    let right = rect.right() - 16.0;
    let (top_y, bottom_y) = if community.is_some() {
        (rect.center().y - 2.0, rect.center().y + 18.0)
    } else {
        (rect.center().y - 11.0, rect.center().y + 12.0)
    };
    if let Some((_, name)) = &community {
        paint_text(
            ui,
            pos2(left, rect.center().y - 21.0),
            name,
            FontId::proportional(12.0),
            theme::MUTED,
            right - left,
        );
    }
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
        let recording = *activity == Activity::Recording;
        let text = match (chat.kind == ChatKind::Group, recording) {
            (true, true) => t!("{name} is recording audio…", name = app.person_name(who)),
            (true, false) => t!("{name} is typing…", name = app.person_name(who)),
            (false, true) => t!("recording audio…").to_owned(),
            (false, false) => t!("typing…").to_owned(),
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
        let preview = app.kept_text(&chat.preview);
        let preview = crate::markup::plain(&app.with_mentions(&preview, &[]));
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

    if tick.is_some() {
        if response.clicked() {
            select::toggle(app, &chat.id);
        }
    } else if picture_clicked {
        app.open_status(&chat.id);
    } else if response.clicked() {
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
                ui.label(RichText::new(t!("Log out?")).font(theme::bold(18.0)).color(theme::BRIGHT));
                ui.add_space(8.0);
                ui.label(
                    RichText::new(t!("This unlinks Chigosapp from your phone and deletes the chats stored on this computer."))
                        .color(theme::TEXT),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(RichText::new(t!("Log out")).color(Color32::WHITE)).fill(theme::RED).corner_radius(16.0).min_size(vec2(96.0, 32.0))).clicked() {
                        app.confirm_logout = false;
                        app.send(Command::Logout);
                    }
                    if ui.add(egui::Button::new(t!("Cancel")).corner_radius(16.0).min_size(vec2(96.0, 32.0))).clicked()
                        || ui.input(|i| i.key_pressed(Key::Escape))
                    {
                        app.confirm_logout = false;
                    }
                });
            });
        });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Draws the demo window frame by frame and feeds it pointer and keyboard events.
    pub(crate) struct Window {
        pub ctx: egui::Context,
        pub app: App,
        /// Seconds since the first frame: scrolling animates, so the clock has to move.
        time: f64,
    }

    impl Window {
        pub fn demo() -> Self {
            let db = std::sync::Arc::new(crate::db::Db::memory().unwrap());
            crate::demo::fill(&db);
            let (commands, _) = tokio::sync::mpsc::unbounded_channel();
            let (_, events) = std::sync::mpsc::channel();
            let mut app = App::new(commands, events, db);
            let ctx = egui::Context::default();
            theme::install(&ctx);
            crate::demo::enter(&mut app, &ctx, None);
            let mut window = Self {
                ctx,
                app,
                time: 0.0,
            };
            for _ in 0..30 {
                window.frame(Vec::new());
            }
            window
        }

        pub fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 1.0 / 30.0;
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 820.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            // What eframe's raw input hook does in the real window.
            crate::clipboard::translate(&mut self.app, &self.ctx, &mut input);
            // What `logic` does before each frame: answers from the panels' threads.
            self.app.poll_profile(&self.ctx);
            self.app.poll_search(&self.ctx);
            let app = &mut self.app;
            let mut output = self.ctx.run_ui(input, |ui| {
                main_view(app, ui);
                chat_menu::confirm(app, &ui.ctx().clone());
                hand_over_clickables(ui.ctx());
            });
            // No renderer here to hand the textures to.
            output.textures_delta.clear();
            output
        }

        pub fn press(&mut self, at: Pos2, pressed: bool) {
            self.frame(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }

    impl Window {
        /// Clicks at `at` with `button`, then lets what it opens show.
        pub fn click(&mut self, at: Pos2, button: egui::PointerButton) {
            for pressed in [true, false] {
                self.frame(vec![
                    egui::Event::PointerMoved(at),
                    egui::Event::PointerButton {
                        pos: at,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            for _ in 0..3 {
                self.frame(Vec::new());
            }
        }

        /// Where a text (or one ending in it, after its icon) is drawn last, if it is.
        pub fn find(&mut self, text: &str) -> Option<Pos2> {
            fn look(shape: &egui::Shape, text: &str, found: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| look(s, text, found)),
                    egui::Shape::Text(t) if t.galley.text().ends_with(text) => {
                        *found = Some(t.visual_bounding_rect().center());
                    }
                    _ => {}
                }
            }
            let mut found = None;
            for clipped in &self.frame(Vec::new()).shapes {
                look(&clipped.shape, text, &mut found);
            }
            found
        }

        fn escape(&mut self) {
            self.frame(vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            self.frame(Vec::new());
        }
    }

    const RIGHT: egui::PointerButton = egui::PointerButton::Secondary;
    const LEFT: egui::PointerButton = egui::PointerButton::Primary;

    #[test]
    fn a_right_click_in_the_viewer_opens_the_messages_menu() {
        let mut window = Window::demo();
        // A photo message of our own making in the open chat.
        let mut photo = window.app.messages.last().cloned().expect("a message");
        photo.id = "PHOTO".to_owned();
        photo.body = crate::model::Body::Image {
            caption: None,
            width: 400,
            height: 300,
            thumb: None,
        };
        let key = (photo.chat.clone(), photo.id.clone());
        window.app.messages.push(photo);
        window
            .app
            .media
            .insert(key.clone(), crate::app::Media::Ready("missing.jpg".into()));
        window.app.viewer = Some(key);
        for _ in 0..3 {
            window.frame(Vec::new());
        }
        let middle = pos2(640.0, 410.0);
        window.click(middle, RIGHT);
        for entry in ["Copy image", "Save as…", "Forward", "Reply"] {
            assert!(window.find(entry).is_some(), "{entry}");
        }
        // Escape closes the menu, and only then the viewer.
        window.escape();
        assert!(window.app.viewer.is_some());
        assert!(window.find("Copy image").is_none());
        // So does a click outside.
        window.click(middle, RIGHT);
        window.click(pos2(15.0, 780.0), LEFT);
        assert!(window.app.viewer.is_some());
        assert!(window.find("Copy image").is_none());
        // A reply is written in the chat: the viewer makes way.
        window.click(middle, RIGHT);
        let reply = window.find("Reply").expect("Reply is offered");
        window.click(reply, LEFT);
        assert!(window.app.viewer.is_none());
        assert_eq!(window.app.reply_to.as_ref().unwrap().id, "PHOTO");
    }

    #[test]
    fn media_has_its_messages_menu_out_of_the_chat_too() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        window.app.close_chat(&ctx);
        rail::go(&mut window.app, crate::app::Section::Media);
        window.until(|app| {
            app.gallery
                .as_ref()
                .is_some_and(|g| !g.list().items.is_empty())
        });
        for _ in 0..3 {
            window.frame(Vec::new());
        }
        let gallery = window.app.gallery.as_ref().unwrap();
        let (message, tile) = gallery
            .list()
            .items
            .iter()
            .filter(|m| !crate::channels::is_channel(&m.chat))
            .find_map(|m| {
                let id = egui::Id::unique(("profile-thumb", &m.chat, &m.id));
                Some((m.clone(), window.ctx.read_response(id)?.rect.center()))
            })
            .expect("a picture");
        window.click(tile, RIGHT);
        for entry in [
            "Show in chat",
            "Select",
            "Reply",
            "Forward",
            "Pin",
            "Star",
            "Delete",
        ] {
            assert!(window.find(entry).is_some(), "{entry}");
        }
        // Deleting asks what the chat's menu asks.
        let delete = window.find("Delete").expect("deleting is offered");
        window.click(delete, LEFT);
        let asked = window.app.edits.delete.take().expect("it asks first");
        assert_eq!(asked.message.id, message.id);
        // The viewer over the section has the same; a reply is written in the chat.
        window.app.viewer = Some((message.chat.clone(), message.id.clone()));
        for _ in 0..3 {
            window.frame(Vec::new());
        }
        window.click(pos2(640.0, 410.0), RIGHT);
        assert!(window.find("Show in chat").is_some());
        let reply = window.find("Reply").expect("Reply is offered");
        window.click(reply, LEFT);
        assert!(window.app.viewer.is_none());
        assert_eq!(window.app.open.as_deref(), Some(message.chat.as_str()));
        assert_eq!(window.app.reply_to.as_ref().unwrap().id, message.id);
        // And so do the pictures in the info panel.
        window.app.toggle_profile(&ctx);
        window.until(|app| app.profile.as_ref().is_some_and(|p| p.loaded));
        for _ in 0..3 {
            window.frame(Vec::new());
        }
        let (shown, tile) = window
            .app
            .profile
            .as_ref()
            .unwrap()
            .strip
            .iter()
            .find_map(|m| {
                let id = egui::Id::unique(("profile-thumb", &m.chat, &m.id));
                Some((m.id.clone(), window.ctx.read_response(id)?.rect.center()))
            })
            .expect("a picture in the panel");
        window.click(tile, RIGHT);
        assert!(window.find("Reply").is_some());
        let show = window.find("Show in chat").expect("offered");
        window.click(show, LEFT);
        assert_eq!(window.app.flash.as_ref().unwrap().1, shown);
    }

    #[test]
    fn a_right_click_on_a_community_mutes_it() {
        let mut window = Window::demo();
        let row = window.find("Devs del Norte").expect("the folder is listed");
        window.click(row, RIGHT);
        let mute = window.find("Mute community").expect("muting is offered");
        window.click(mute, LEFT);
        assert!(window.find("8 hours").is_some());
    }

    #[test]
    fn the_communities_section_mutes_communities_and_their_groups() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        window.app.close_chat(&ctx);
        rail::go(&mut window.app, crate::app::Section::Communities);
        for _ in 0..5 {
            window.frame(Vec::new());
        }
        let community = window.find("Devs del Norte").expect("the community");
        window.click(community, RIGHT);
        assert!(window.find("Mute community").is_some());
        window.escape();
        let group = window.find("Announcements").expect("its announcements");
        window.click(group, RIGHT);
        assert!(window.find("Mute notifications").is_some());
    }

    #[test]
    fn a_right_click_on_someone_in_a_group_blocks_them() {
        let mut window = Window::demo();
        let group = window
            .app
            .chats
            .iter()
            .find(|c| c.kind == ChatKind::Group && c.community.is_none())
            .map(|c| c.id.clone())
            .expect("a group");
        let ctx = window.ctx.clone();
        window.app.open_chat(&ctx, group);
        for _ in 0..30 {
            window.frame(Vec::new());
        }
        let (sender, name) = window
            .app
            .messages
            .iter()
            .rev()
            .find_map(|m| {
                let id = egui::Id::unique(("sender-name", &m.chat, &m.id));
                let spot = window.ctx.read_response(id)?.rect.center();
                (spot.y > 80.0 && spot.y < 700.0).then(|| (m.sender.clone(), spot))
            })
            .expect("a name over a message");
        window.click(name, RIGHT);
        assert!(
            window.find("Reply").is_none(),
            "the person's menu, not the message's"
        );
        // Everything their chat's own menu offers, on a left click too.
        window.escape();
        assert!(window.find("Open chat").is_none());
        window.click(name, LEFT);
        for entry in [
            "Open chat",
            "Contact info",
            "Mute notifications",
            "Archive chat",
        ] {
            assert!(window.find(entry).is_some(), "{entry}");
        }
        window.click(name, LEFT);
        assert!(
            window.find("Open chat").is_none(),
            "a second click closes it"
        );
        window.click(name, LEFT);
        let block = window.find("Block").expect("blocking is offered");
        window.click(block, LEFT);
        let asked = window.app.confirm_chat.clone().expect("it asks first");
        assert_eq!(asked.chat, sender);
        assert!(window.app.blocked.is_empty());
        let yes = window.find("Block").expect("the button");
        window.click(yes, LEFT);
        window.click(name, RIGHT);
        assert!(window.find("Unblock").is_some());
    }

    #[test]
    fn a_group_admin_removes_someone_from_their_menu() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::enter(&mut window.app, &ctx, Some("group-info"));
        for _ in 0..30 {
            window.frame(Vec::new());
        }
        let (group, members) = {
            let info = window.app.profile.as_ref().and_then(|p| p.info.as_ref());
            let info = info.expect("the group's info");
            (info.chat.clone(), info.members.clone())
        };
        let (sender, name) = window
            .app
            .messages
            .iter()
            .rev()
            .filter(|m| members.iter().any(|who| who.jid == m.sender && !who.owner))
            .find_map(|m| {
                let id = egui::Id::unique(("sender-name", &m.chat, &m.id));
                let spot = window.ctx.read_response(id)?.rect.center();
                (spot.y > 80.0 && spot.y < 700.0).then(|| (m.sender.clone(), spot))
            })
            .expect("a member's name over a message");
        window.click(name, LEFT);
        let remove = window.find("Remove from group").expect("we admin it");
        window.click(remove, LEFT);
        let asked = window.app.confirm_chat.clone().expect("it asks first");
        assert_eq!(asked.chat, group);
        assert!(window.app.can_remove(&group, &sender), "nothing done yet");
        let yes = window.find("Remove from group").expect("the button");
        window.click(yes, LEFT);
        assert!(window.app.confirm_chat.is_none());
        let info = window.app.profile.as_ref().and_then(|p| p.info.as_ref());
        let info = info.expect("still open");
        assert_eq!(info.member_count, Some(5));
        assert!(info.members.iter().all(|m| m.jid != sender));
        // Out of the group, their messages' menu no longer offers it.
        window.click(name, LEFT);
        assert!(window.find("Open chat").is_some());
        assert!(window.find("Remove from group").is_none());
    }

    #[test]
    fn a_click_on_a_mention_opens_that_persons_menu() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::mentions(&mut window.app, &ctx, "");
        for _ in 0..30 {
            window.frame(Vec::new());
        }
        let leo = window
            .app
            .names
            .saved
            .iter()
            .find(|(_, name)| name.starts_with("Leo"))
            .map(|(jid, _)| jid.clone())
            .expect("Leo is a contact");
        let message = window
            .app
            .messages
            .iter()
            .find(|m| m.mentions.contains(&leo))
            .cloned()
            .expect("someone mentions Leo");
        let bubble = window
            .drawn(egui::Id::unique(("bubble", &message.chat, &message.id)))
            .expect("in view");
        // Under the sender's name, the text starts with the mention.
        let name = pos2(bubble.left() + 24.0, bubble.bottom() - 16.0);
        assert_eq!(cursor_at(&mut window, name), egui::CursorIcon::PointingHand);
        window.click(name, LEFT);
        assert!(window.find("Contact info").is_some());
        assert!(window.find("Reply").is_none());
        let open = window.find("Open chat").expect("their chat");
        window.click(open, LEFT);
        assert_eq!(window.app.open, Some(leo));
        // Beside it the text is only text.
        window.app.open_chat(&ctx, message.chat.clone());
        for _ in 0..30 {
            window.frame(Vec::new());
        }
        window.click(pos2(bubble.right() - 70.0, name.y), LEFT);
        assert!(window.find("Contact info").is_none());
    }

    #[test]
    fn dragging_over_messages_and_ctrl_c_copies_their_text() {
        let mut window = Window::demo();
        let bubble = |window: &Window, index: usize| {
            let m = &window.app.messages[index];
            window
                .ctx
                .read_response(egui::Id::unique(("bubble", &m.chat, &m.id)))
                .expect("bubble drawn")
                .rect
        };
        let count = window.app.messages.len();
        // From the end of Ana's last message up to the start of the one three before it.
        let from = bubble(&window, count - 1).right_center() - vec2(70.0, 4.0);
        let to = bubble(&window, count - 3).left_top() + vec2(12.0, 12.0);
        window.press(from, true);
        for step in 1..=6 {
            window.frame(vec![egui::Event::PointerMoved(
                from.lerp(to, step as f32 / 6.0),
            )]);
        }
        window.press(to, false);
        // Ctrl+C as the keyboard sends it.
        let output = window.frame(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            egui::Event::Key {
                key: egui::Key::C,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            },
        ]);
        let copied = output
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
            .expect("Ctrl+C copied nothing");
        assert!(copied.contains("Te dejo el link"), "{copied}");
        assert!(copied.contains("Salimos a las 10"), "{copied}");
    }

    /// The cursor shown with the pointer at `at`.
    fn cursor_at(window: &mut Window, at: Pos2) -> egui::CursorIcon {
        window.frame(vec![egui::Event::PointerMoved(at)]);
        // Hits are found from the frame before: the second one shows the cursor.
        window
            .frame(vec![egui::Event::PointerMoved(at)])
            .platform_output
            .cursor_icon
    }

    #[test]
    fn the_hand_shows_over_what_a_click_opens_and_nowhere_else() {
        let mut window = Window::demo();
        // The chat header's search button (an icon button), and the menu next to "Chats".
        assert_eq!(
            cursor_at(&mut window, pos2(1170.0, 31.0)),
            egui::CursorIcon::PointingHand
        );
        assert_eq!(
            cursor_at(&mut window, pos2(446.0, 31.0)),
            egui::CursorIcon::PointingHand
        );
        // A chat in the list.
        assert_eq!(
            cursor_at(&mut window, pos2(300.0, 270.0)),
            egui::CursorIcon::PointingHand
        );
        // The "Chats" title is only text; the message box keeps its I-beam.
        assert_eq!(
            cursor_at(&mut window, pos2(108.0, 31.0)),
            egui::CursorIcon::Default
        );
        assert_eq!(
            cursor_at(&mut window, pos2(880.0, 790.0)),
            egui::CursorIcon::Text
        );
    }

    #[test]
    fn a_link_in_a_message_shows_the_hand_and_opens_with_the_wheel() {
        let mut window = Window::demo();
        let message = window
            .app
            .messages
            .iter()
            .find(|m| matches!(&m.body, crate::model::Body::Text(text) if text.contains("maps.example.com")))
            .expect("the demo's link message")
            .clone();
        let bubble = window
            .ctx
            .read_response(egui::Id::unique(("bubble", &message.chat, &message.id)))
            .expect("bubble drawn")
            .rect;
        // Along the text's line: plain text first, then the link.
        let y = bubble.top() + 15.0;
        let mut text = None;
        let mut link = None;
        let mut x = bubble.left() + 12.0;
        while x < bubble.right() - 60.0 && link.is_none() {
            match cursor_at(&mut window, pos2(x, y)) {
                egui::CursorIcon::Text => text = text.or(Some(x)),
                egui::CursorIcon::PointingHand => link = Some(x),
                _ => {}
            }
            x += 8.0;
        }
        assert!(text.is_some(), "the plain text shows the I-beam");
        let link = pos2(link.expect("the link shows the hand"), y);
        let mut opened = Vec::new();
        for pressed in [true, false] {
            let output = window.frame(vec![
                egui::Event::PointerMoved(link),
                egui::Event::PointerButton {
                    pos: link,
                    button: egui::PointerButton::Middle,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            opened.extend(
                output
                    .platform_output
                    .commands
                    .into_iter()
                    .filter_map(|command| match command {
                        egui::OutputCommand::OpenUrl(open) => Some(open.url),
                        _ => None,
                    }),
            );
        }
        assert_eq!(opened, vec!["https://maps.example.com/costa".to_owned()]);
    }

    #[test]
    fn searching_me_or_my_name_offers_my_own_chat() {
        let me = crate::demo::ME;
        let mut window = Window::demo();
        assert!(
            window.app.chats.iter().all(|c| c.id != me),
            "never written to"
        );
        let own_row = |window: &mut Window, query: &str| {
            window.app.search = query.to_owned();
            window.frame(Vec::new());
            window.frame(Vec::new());
            window
                .ctx
                .read_response(egui::Id::unique(("chat-row", me)))
                .map(|r| r.rect)
        };
        crate::i18n::set_for_test(crate::i18n::Language::Spanish);
        for query in ["yo", "Yo", "me", "Alex", "alex", "envíate", "1100000"] {
            assert!(own_row(&mut window, query).is_some(), "{query}");
        }
        crate::i18n::set_for_test(crate::i18n::Language::English);
        for query in ["ana", "x", "yoga", "123", "y", "m"] {
            assert!(own_row(&mut window, query).is_none(), "{query}");
        }
        // A click opens it, ready to write to.
        let row = own_row(&mut window, "me").expect("offered");
        window.press(row.center(), true);
        window.press(row.center(), false);
        assert_eq!(window.app.open.as_deref(), Some(me));
    }

    fn key(key: Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    impl Window {
        /// Draws frames until `done` holds (the search and the info panel answer from threads).
        fn until(&mut self, done: impl Fn(&App) -> bool) {
            let give_up = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !done(&self.app) {
                assert!(std::time::Instant::now() < give_up, "timed out");
                std::thread::sleep(std::time::Duration::from_millis(15));
                self.frame(Vec::new());
            }
        }

        fn drawn(&self, id: egui::Id) -> Option<Rect> {
            self.ctx.read_response(id).map(|r| r.rect)
        }
    }

    #[test]
    fn ctrl_f_searches_the_open_chat_and_a_result_shows_its_message() {
        let mut window = Window::demo();
        window.frame(vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            key(Key::F, egui::Modifiers::COMMAND),
        ]);
        window.frame(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        assert!(
            window.app.message_search.is_some(),
            "Ctrl+F opened the search"
        );
        window.frame(vec![egui::Event::Text("CANCION".into())]);
        assert!(
            window.app.search.is_empty(),
            "the chat list's field kept out of it"
        );
        window.until(|app| {
            app.message_search
                .as_ref()
                .is_some_and(|s| !s.busy && s.results.len() >= 3)
        });
        let results: Vec<(String, String)> = window
            .app
            .message_search
            .as_ref()
            .unwrap()
            .results
            .iter()
            .map(|m| (m.id.clone(), m.body.summary()))
            .collect();
        // Newest first; accents and case do not matter.
        assert_eq!(results.len(), 3, "{results:?}");
        assert!(results[0].1.contains("canción que te dije"), "{results:?}");
        assert!(results[1].1.contains("Ensayando"), "{results:?}");
        assert!(results[2].1.contains("canción del verano"), "{results:?}");
        // Bubbles mark what is searched while the panel is open.
        assert_eq!(window.app.search_highlight(), Some("cancion"));
        // The oldest result, a month back, is out of view until it is clicked.
        let (oldest, _) = &results[2];
        let chat = window.app.open.clone().unwrap();
        let bubble = egui::Id::unique(("bubble", &chat, oldest));
        assert!(window.drawn(bubble).is_none(), "already in view");
        window.frame(Vec::new());
        let row = window
            .drawn(egui::Id::unique(("search-result", &chat, oldest)))
            .expect("result drawn");
        window.press(row.center(), true);
        window.press(row.center(), false);
        assert!(
            window
                .app
                .flash
                .as_ref()
                .is_some_and(|(_, id, _)| id == oldest),
            "it flashes"
        );
        for _ in 0..20 {
            window.frame(Vec::new());
        }
        let shown = window.drawn(bubble).expect("the message came into view");
        assert!(shown.top() >= 60.0 && shown.bottom() <= 820.0, "{shown:?}");
        // Esc closes the panel.
        window.frame(vec![key(Key::Escape, egui::Modifiers::NONE)]);
        assert!(window.app.message_search.is_none());
        assert_eq!(window.app.search_highlight(), None);
    }

    #[test]
    fn the_links_tab_searches_the_store() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        window.app.toggle_profile(&ctx);
        if let Some(view) = window.app.profile.as_mut() {
            view.tab = crate::profile::ProfileTab::Links;
        }
        window.until(|app| {
            app.profile
                .as_ref()
                .is_some_and(|v| v.lists[2].asked && !v.lists[2].busy)
        });
        let all = window.app.profile.as_ref().unwrap().lists[2].items.len();
        assert_eq!(all, 5, "every link of the chat");
        if let Some(view) = window.app.profile.as_mut() {
            view.lists[2].typed = "COSTA".to_owned();
            view.lists[2].edited();
        }
        window.until(|app| {
            app.profile.as_ref().is_some_and(|v| {
                let list = &v.lists[2];
                !list.settling() && !list.busy && list.query == "costa"
            })
        });
        let found: Vec<String> = window.app.profile.as_ref().unwrap().lists[2]
            .items
            .iter()
            .map(|m| m.body.summary())
            .collect();
        // By address, by the preview's title, and by the text.
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].contains("maps.example.com/costa"), "{found:?}");
        assert!(found.iter().any(|t| t.contains("cabanas")), "{found:?}");
        assert!(found.iter().any(|t| t.contains("guia-costa")), "{found:?}");
    }

    #[test]
    fn community_groups_fold_into_one_row_until_opened() {
        let mut window = Window::demo();
        let rows = |app: &App| {
            let rows: Vec<(usize, String)> = app
                .chats
                .iter()
                .enumerate()
                .filter(|(_, chat)| !chat.archived)
                .map(|(index, chat)| (index, app.chat_title(chat)))
                .collect();
            fold_communities(app, rows)
        };
        let folders = |items: &[Item]| {
            items
                .iter()
                .filter(|item| matches!(item, Item::Folder(_)))
                .count()
        };
        let inside = |items: &[Item]| {
            items
                .iter()
                .filter(|item| matches!(item, Item::Chat(_, _, true)))
                .count()
        };
        let closed = rows(&window.app);
        assert_eq!(folders(&closed), 1);
        assert_eq!(inside(&closed), 0);
        let Some(Item::Folder(folder)) = closed.iter().find(|i| matches!(i, Item::Folder(_)))
        else {
            unreachable!()
        };
        assert_eq!(folder.name, "Devs del Norte");
        assert_eq!(folder.groups.len(), 3);
        window.app.expanded.insert(folder.jid.clone());
        let open = rows(&window.app);
        assert_eq!(inside(&open), 3);
        assert_eq!(open.len(), closed.len() + 3);
    }

    #[test]
    fn initials_from_names() {
        assert_eq!(initials("Ana Pérez"), "AP");
        assert_eq!(initials("~leo"), "L");
        assert_eq!(initials("+5491112345678"), "5");
        assert_eq!(initials("Fútbol de los jueves"), "FJ");
    }

    #[test]
    fn a_groups_message_is_answered_in_its_authors_chat() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::mentions(&mut window.app, &ctx, "");
        let group = window.app.open.clone().expect("the group is open");
        let message = window
            .app
            .messages
            .iter()
            .rfind(|m| window.app.private_chat_of(m).is_some())
            .cloned()
            .expect("someone wrote");
        let ours = window.app.messages.iter().find(|m| m.from_me).cloned();
        if let Some(ours) = ours {
            assert_eq!(window.app.private_chat_of(&ours), None);
        }
        window.app.reply_in_private(&ctx, &message);
        window.frame(Vec::new());
        let open = window.app.open.clone().expect("their chat is open");
        assert_eq!(open, message.sender);
        let answered = window.app.reply_to.clone().expect("the message is quoted");
        assert_eq!((answered.chat, answered.id), (group.clone(), message.id));
        // The bar over the message box says which group it is from.
        let name = window.app.chat_title_for(&group);
        assert!(window.find(&format!("· {name}")).is_some());
        // In a chat with one person there is nobody else to take it to.
        let theirs = window.app.messages.iter().find(|m| !m.from_me).cloned();
        if let Some(theirs) = theirs {
            assert_eq!(window.app.private_chat_of(&theirs), None);
        }
    }

    #[test]
    fn a_chat_locked_on_the_phone_is_not_here() {
        use crate::db::ChatFlag;
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        let chat = window
            .app
            .chats
            .iter()
            .find(|c| c.kind == ChatKind::Direct && window.app.open.as_deref() != Some(&c.id))
            .expect("a chat")
            .id
            .clone();
        let open = window.app.open.clone();
        window
            .app
            .db
            .write(|b| b.set_chat_flag(&chat, ChatFlag::Locked, 1))
            .unwrap();
        window.app.reload();
        assert!(!window.app.chats.iter().any(|c| c.id == chat));
        window.app.open_chat(&ctx, chat.clone());
        assert_eq!(window.app.open, open, "it opens on the phone only");
        window
            .app
            .db
            .write(|b| b.set_chat_flag(&chat, ChatFlag::Locked, 0))
            .unwrap();
        window.app.reload();
        assert!(window.app.chats.iter().any(|c| c.id == chat));
    }
}
