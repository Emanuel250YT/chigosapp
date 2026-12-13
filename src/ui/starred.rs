//! Starred messages on screen: "Star" / "Unstar" in a message's menu, the star in its bubble's
//! time line, and the "Starred messages" list in place of the chat list (every chat's, from the
//! chats' menu, or one chat's, from its info panel): who wrote each one and where, when, and
//! the message; a click shows it in its chat.

use egui::text::LayoutJob;
use egui::{Align2, CornerRadius, FontId, Rect, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

use crate::app::App;
use crate::model::{Body, ChatKind, Message};
use crate::theme::{self, glyph};
use crate::ui::{avatar, icon_button, list_time, paint_text};

/// Left and right padding of the list.
const SIDE: f32 = 18.0;

/// "Star" or "Unstar" in a message's right-click menu.
pub fn menu_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if matches!(
        m.body,
        Body::Deleted | Body::Notice(_) | Body::ViewOnce { .. }
    ) {
        return;
    }
    let starred = app.starred.is_starred(&app.db, &m.chat, &m.id);
    let (icon, label) = if starred {
        (glyph::STAR_FILLED, t!("Unstar"))
    } else {
        (glyph::STAR, t!("Star"))
    };
    if menu_button(ui, icon, label, None).clicked() {
        app.star(m, !starred);
        ui.close();
    }
}

/// A menu entry with its icon (from the icon font, which the menu's own font lacks) before its
/// label; `color` paints both, else the menu's text colour.
pub(super) fn menu_button(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    color: Option<egui::Color32>,
) -> egui::Response {
    let color = color.unwrap_or(egui::Color32::PLACEHOLDER);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut job = LayoutJob::default();
    let format = |font_id: FontId| egui::TextFormat {
        font_id,
        color,
        valign: egui::Align::Center,
        ..Default::default()
    };
    job.append(icon, 0.0, format(theme::icon(font.size * 0.95)));
    job.append(label, 10.0, format(font));
    ui.button(job)
}

/// A bubble's time line, with a star in front when the message is starred.
pub fn with_star(app: &mut App, m: &Message, footer: String) -> String {
    if app.starred.is_starred(&app.db, &m.chat, &m.id) {
        format!("★ {footer}")
    } else {
        footer
    }
}

/// The "Starred messages" list, where the chat list is.
pub fn pane(app: &mut App, ui: &mut Ui) {
    app.starred.refresh(&app.db);
    let Some(view) = app.starred.view.as_ref() else {
        return;
    };
    let chat = view.chat.clone();
    let items = view.items.clone();
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );
    let (bar, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let back = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    if icon_button(
        &mut ui.new_child(UiBuilder::new().max_rect(back)),
        glyph::BACK,
        t!("Back"),
        34.0,
    )
    .clicked()
    {
        app.close_starred();
        return;
    }
    let left = bar.left() + 62.0;
    let room = bar.right() - left - 16.0;
    match &chat {
        Some(chat) => {
            paint_text(
                ui,
                pos2(left, bar.center().y - 9.0),
                t!("Starred messages"),
                theme::bold(16.0),
                theme::BRIGHT,
                room,
            );
            paint_text(
                ui,
                pos2(left, bar.center().y + 11.0),
                &app.chat_title_for(chat),
                FontId::proportional(12.5),
                theme::MUTED,
                room,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, bar.center().y),
                t!("Starred messages"),
                theme::bold(16.0),
                theme::BRIGHT,
                room,
            );
        }
    }
    if items.is_empty() {
        empty(ui);
        return;
    }
    let mut open = None;
    let mut unstar = None;
    egui::ScrollArea::vertical()
        .id_salt("starred-list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            for m in &items {
                match item(app, ui, m, chat.is_none()) {
                    Some(Clicked::Open) => open = Some(m.clone()),
                    Some(Clicked::Unstar) => unstar = Some(m.clone()),
                    None => {}
                }
            }
            ui.add_space(12.0);
        });
    if let Some(m) = open {
        let ctx = ui.ctx().clone();
        app.show_in_chat(&ctx, &m.chat, &m.id);
    }
    if let Some(m) = unstar {
        app.star(&m, false);
    }
}

enum Clicked {
    Open,
    Unstar,
}

/// One starred message: who wrote it (and in which chat, when the list has every chat's), its
/// date, and the message in a bubble like the chat's.
fn item(app: &mut App, ui: &mut Ui, m: &Message, every_chat: bool) -> Option<Clicked> {
    let width = ui.available_width();
    let inner = width - 2.0 * SIDE;
    let text = summary(app, m);
    let widest = (inner - 30.0).max(80.0);
    let thumb = has_thumb(m);
    let thumb_width = if thumb { 54.0 } else { 0.0 };
    let mut job = LayoutJob::simple(
        text,
        FontId::proportional(14.0),
        theme::TEXT,
        widest - 24.0 - thumb_width,
    );
    job.wrap.max_rows = 3;
    job.wrap.overflow_character = Some('…');
    let galley = ui.painter().layout_job(job);
    // As wide as what it says, with room for the time.
    let bubble_width = (galley.size().x + 24.0 + thumb_width).clamp(110.0, widest);
    let text_height = galley.size().y.max(if thumb { 44.0 } else { 0.0 });
    let bubble_height = text_height + 32.0;
    let height = 12.0 + 26.0 + 8.0 + bubble_height + 12.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response.clicked().then_some(Clicked::Open);
    }
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let mut clicked = response.clicked().then_some(Clicked::Open);
    response.context_menu(|ui| {
        if menu_button(ui, glyph::CHATS, t!("Show in chat"), None).clicked() {
            clicked = Some(Clicked::Open);
            ui.close();
        }
        if menu_button(ui, glyph::STAR_FILLED, t!("Unstar"), None).clicked() {
            clicked = Some(Clicked::Unstar);
            ui.close();
        }
    });

    // Who, where and when.
    let top = rect.top() + 12.0;
    let picture = Rect::from_min_size(pos2(rect.left() + SIDE, top), vec2(26.0, 26.0));
    let who = if m.from_me {
        t!("You").to_owned()
    } else {
        app.person_name(&m.sender)
    };
    let (sender_jid, initials) = if m.from_me {
        let name = if app.my_name.is_empty() {
            who.clone()
        } else {
            app.my_name.clone()
        };
        (app.me.clone().unwrap_or_default(), name)
    } else {
        (m.sender.clone(), who.clone())
    };
    avatar(app, ui, picture, &sender_jid, &initials);
    let date = ui.painter().text(
        pos2(rect.right() - SIDE, picture.center().y),
        Align2::RIGHT_CENTER,
        list_time(m.ts),
        FontId::proportional(12.0),
        theme::MUTED,
    );
    let place = where_line(app, m, &who, every_chat);
    let left = picture.right() + 10.0;
    paint_text(
        ui,
        pos2(left, picture.center().y),
        &place,
        FontId::proportional(13.5),
        theme::BRIGHT,
        date.left() - left - 10.0,
    );

    // The message, in a bubble on its side.
    let bubble = Rect::from_min_size(
        pos2(
            if m.from_me {
                rect.right() - SIDE - bubble_width
            } else {
                rect.left() + SIDE
            },
            picture.bottom() + 8.0,
        ),
        vec2(bubble_width, bubble_height),
    );
    let fill = if m.from_me {
        theme::BUBBLE_OUT
    } else {
        theme::BUBBLE_IN
    };
    ui.painter()
        .rect_filled(bubble, CornerRadius::same(8), fill);
    let mut text_left = bubble.left() + 12.0;
    if thumb {
        let cell = Rect::from_min_size(
            pos2(bubble.left() + 8.0, bubble.top() + 8.0),
            vec2(44.0, 44.0),
        );
        small_thumbnail(app, ui, m, cell);
        text_left = cell.right() + 10.0;
    }
    ui.painter()
        .galley(pos2(text_left, bubble.top() + 8.0), galley, theme::TEXT);
    let time = chrono::TimeZone::timestamp_opt(&chrono::Local, m.ts, 0)
        .single()
        .map(|t| t.format("%H:%M").to_string())
        .unwrap_or_default();
    ui.painter().text(
        pos2(bubble.right() - 10.0, bubble.bottom() - 10.0),
        Align2::RIGHT_CENTER,
        format!("★ {time}"),
        FontId::proportional(11.0),
        theme::MUTED,
    );
    ui.painter().hline(
        rect.left() + SIDE..=rect.right() - SIDE,
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
    clicked
}

/// "Ana ▸ Family" in a group, "Ana ▸ You" or "You ▸ Ana" in a chat with one person; just the
/// sender when the list is one chat's.
fn where_line(app: &App, m: &Message, who: &str, every_chat: bool) -> String {
    if !every_chat {
        return who.to_owned();
    }
    let chat = app.chat_title_for(&m.chat);
    match ChatKind::of(&m.chat) {
        ChatKind::Group => format!("{who}  ▸  {chat}"),
        _ if m.from_me => format!("{who}  ▸  {chat}"),
        _ => format!("{who}  ▸  {}", t!("You")),
    }
}

/// The message's words as one plain text: what was written, else what it is ("📷 Photo").
fn summary(app: &App, m: &Message) -> String {
    match &m.body {
        Body::Text(text) => {
            let text = app.kept_text(text);
            crate::markup::plain(&app.with_mentions(&text, &m.mentions))
        }
        body => body.summary(),
    }
}

/// The picture the message carries, cropped square.
fn small_thumbnail(app: &mut App, ui: &Ui, m: &Message, cell: Rect) {
    let (Body::Image {
        thumb: Some(bytes), ..
    }
    | Body::Video {
        thumb: Some(bytes), ..
    }) = &m.body
    else {
        return;
    };
    let uri = format!("bytes://thumb/{}/{}.jpg", m.chat, m.id);
    app.loaded_uris.insert(uri.clone());
    let uv = crate::ui::chat::picture_size(bytes).map_or(
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        |(w, h)| crate::ui::profile::square_crop(w, h),
    );
    egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
        .uv(uv)
        .corner_radius(CornerRadius::same(4))
        .show_loading_spinner(false)
        .paint_at(ui, cell);
}

fn has_thumb(m: &Message) -> bool {
    matches!(
        &m.body,
        Body::Image { thumb: Some(_), .. } | Body::Video { thumb: Some(_), .. }
    )
}

fn empty(ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let c = pos2(rect.center().x, rect.top() + rect.height() * 0.38);
    ui.painter().text(
        c - vec2(0.0, 40.0),
        Align2::CENTER_CENTER,
        glyph::STAR,
        theme::icon(40.0),
        theme::FAINT,
    );
    ui.painter().text(
        c + vec2(0.0, 6.0),
        Align2::CENTER_CENTER,
        t!("No starred messages"),
        theme::bold(16.0),
        theme::BRIGHT,
    );
    let mut job = LayoutJob::simple(
        t!("Right-click any message and choose Star to find it here later.").to_owned(),
        FontId::proportional(13.5),
        theme::MUTED,
        (rect.width() - 60.0).max(120.0),
    );
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .galley(pos2(c.x, c.y + 30.0), galley, theme::MUTED);
}

/// The info panel's row that opens the chat's starred messages.
pub fn info_row(app: &mut App, ui: &mut Ui, chat: &str, side: f32) {
    let width = ui.available_width();
    let (band, _) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    ui.painter().rect_filled(band, 0.0, theme::CHAT);
    let (row, response) = ui.allocate_exact_size(vec2(width, 50.0), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().text(
        pos2(row.left() + side + 8.0, row.center().y),
        Align2::CENTER_CENTER,
        glyph::STAR,
        theme::icon(15.0),
        theme::MUTED,
    );
    let chevron = ui.painter().text(
        pos2(row.right() - side, row.center().y),
        Align2::RIGHT_CENTER,
        glyph::CHEVRON_RIGHT,
        theme::icon(11.0),
        theme::MUTED,
    );
    let left = row.left() + side + 30.0;
    paint_text(
        ui,
        pos2(left, row.center().y),
        t!("Starred messages"),
        FontId::proportional(14.5),
        if hovered { theme::BRIGHT } else { theme::TEXT },
        chevron.left() - left - 10.0,
    );
    if response.clicked() {
        app.open_starred_in(chat);
    }
}
