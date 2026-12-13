//! The media of every chat (the rail's Media section), beside the rail: "Media" over "Media
//! from all chats", a search field, the order, select mode and a close button; tabs for
//! photos and videos, documents and links; the items under month headers, each one saying who
//! sent it (and, for documents and links, in which chat). A click opens a photo or video in
//! the viewer, a document in the document viewer and a link in the browser; the right-click
//! menu shows the message in its chat. Select mode forwards, saves or deletes for me what is
//! picked. The state and its thread live in `crate::gallery`.

use egui::{
    Align2, Color32, CornerRadius, FontId, Key, Mesh, Rect, RichText, Sense, Stroke, Ui, UiBuilder,
    Vec2, pos2, vec2,
};

use crate::app::{App, Media};
use crate::db::Order;
use crate::gallery::{Forward, Gallery, Tab};
use crate::model::{Body, ChatKind, Message};
use crate::session::FORWARD_TO_AT_MOST;
use crate::theme::{self, glyph};
use crate::ui::profile::{
    doc_details, doc_tile, link_tile, link_url, list_date, months, thumbnail_tile,
};
use crate::ui::starred::menu_button;
use crate::ui::{icon_button, paint_text, search_field};

/// Glyphs of Segoe Fluent Icons used only here.
const FORWARD: &str = "\u{EE35}";
const SAVE: &str = "\u{E74E}";
const SORT: &str = "\u{E8CB}";
const SELECT: &str = "\u{E762}";

/// Padding at the sides of everything.
const SIDE: f32 = 28.0;
/// The size a media tile aims at; the grid fits as many as the width takes.
const TILE: f32 = 172.0;
const GAP: f32 = 4.0;
/// Messages one forward takes.
const FORWARD_MESSAGES_AT_MOST: usize = 30;

/// What a click asks for, done once drawing let go of the gallery.
enum Action {
    Close,
    Tab(Tab),
    Order(Order),
    Select(Option<Message>),
    StopSelecting,
    Toggle(Message),
    Open(Message),
    ShowInChat(Message),
    Forward(Vec<Message>),
    Save,
    SaveAs(std::path::PathBuf),
    Download(Message),
    Delete(Vec<Message>),
    More,
}

/// The Media section: the whole width beside the rail.
pub fn view(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let frame = ctx.cumulative_frame_nr();
    let gallery = app.gallery_state(&ctx);
    // Shown again after a while away: read the lists again, new messages may have come.
    if gallery.last_frame + 1 < frame {
        gallery.restart();
    }
    gallery.last_frame = frame;
    app.poll_gallery(&ctx);
    let Some(mut gallery) = app.gallery.take() else {
        return;
    };
    let mut actions = Vec::new();
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::CHAT);
    if gallery.selecting {
        selecting_bar(ui, &gallery, &mut actions);
    } else {
        header(ui, &mut gallery, &mut actions);
    }
    tabs(ui, &gallery, &mut actions);
    body(app, ui, &gallery, &mut actions);
    let viewer_open = app.viewer.is_some();
    if gallery.selecting
        && !viewer_open
        && gallery.forward.is_none()
        && !gallery.confirm_delete
        && ui.input(|i| i.key_pressed(Key::Escape))
    {
        actions.push(Action::StopSelecting);
    }
    app.gallery = Some(gallery);
    for action in actions {
        apply(app, &ctx, action);
    }
    forward_dialog(app, &ctx);
    delete_dialog(app, &ctx);
    crate::ui::chat::viewer(app, &ctx);
}

fn apply(app: &mut App, ctx: &egui::Context, action: Action) {
    if let Action::Close = action {
        app.close_gallery();
        return;
    }
    let Some(gallery) = app.gallery.as_mut() else {
        return;
    };
    match action {
        Action::Close => {}
        Action::Tab(tab) => {
            if gallery.tab != tab {
                gallery.tab = tab;
                gallery.reask(tab);
            }
        }
        Action::Order(order) => {
            if gallery.order != order {
                gallery.order = order;
                gallery.restart();
            }
        }
        Action::Select(first) => {
            gallery.selecting = true;
            if let Some(m) = first
                && !gallery.is_picked(&m)
            {
                gallery.toggle_pick(&m);
            }
        }
        Action::StopSelecting => gallery.stop_selecting(),
        Action::Toggle(m) => gallery.toggle_pick(&m),
        Action::Open(m) => match &m.body {
            Body::Text(_) => {
                if let Some(url) = link_url(&m) {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            _ => {
                if matches!(m.body, Body::Video { .. } | Body::Document { .. }) {
                    app.download(&m);
                }
                app.viewer = Some((m.chat.clone(), m.id.clone()));
            }
        },
        Action::ShowInChat(m) => app.show_in_chat(ctx, &m.chat, &m.id),
        Action::Forward(messages) => {
            gallery.picked = messages
                .iter()
                .map(|m| (m.chat.clone(), m.id.clone()))
                .collect();
            gallery.forward = Some(Forward::default());
        }
        Action::Save => app.save_picked(),
        Action::SaveAs(path) => crate::ui::chat::save_as(&path),
        Action::Download(m) => app.download(&m),
        Action::Delete(messages) => {
            gallery.picked = messages
                .iter()
                .map(|m| (m.chat.clone(), m.id.clone()))
                .collect();
            gallery.confirm_delete = true;
        }
        Action::More => app.more_gallery(),
    }
}

/// "Media" over "Media from all chats"; the search field, the order, select mode and close.
fn header(ui: &mut Ui, gallery: &mut Gallery, actions: &mut Vec<Action>) {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 72.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let y = bar.center().y;
    // From the right: close, select, order, then the search field.
    let mut x = bar.right() - SIDE - 18.0;
    let button = |ui: &mut Ui, x: f32, icon: &str, tip: &str| {
        let rect = Rect::from_center_size(pos2(x, y), vec2(36.0, 36.0));
        icon_button(
            &mut ui.new_child(UiBuilder::new().max_rect(rect)),
            icon,
            tip,
            36.0,
        )
    };
    if button(ui, x, glyph::CLOSE, t!("Close")).clicked() {
        actions.push(Action::Close);
    }
    x -= 44.0;
    if button(ui, x, SELECT, t!("Select")).clicked() {
        actions.push(Action::Select(None));
    }
    x -= 44.0;
    let sort = button(ui, x, SORT, t!("Sort"));
    egui::Popup::menu(&sort).show(|ui| {
        ui.set_min_width(170.0);
        ui.spacing_mut().button_padding = vec2(12.0, 7.0);
        for (order, label) in [
            (Order::NewestFirst, t!("Newest first")),
            (Order::OldestFirst, t!("Oldest first")),
        ] {
            let mark = if gallery.order == order {
                glyph::CHECK
            } else {
                " "
            };
            if menu_button(ui, mark, label, None).clicked() {
                actions.push(Action::Order(order));
                ui.close();
            }
        }
    });
    let search_width = ((x - 26.0) - (bar.left() + SIDE + 240.0)).clamp(160.0, 300.0);
    let field = Rect::from_min_size(
        pos2(x - 26.0 - search_width, y - 17.0),
        vec2(search_width, 34.0),
    );
    let mut search_ui = ui.new_child(UiBuilder::new().max_rect(field));
    let response = search_field(
        &mut search_ui,
        &mut gallery.typed,
        egui::Id::unique("gallery-search"),
        t!("Search"),
        search_width,
    );
    if response.changed() {
        gallery.edited();
    }
    let room = field.left() - (bar.left() + SIDE) - 16.0;
    paint_text(
        ui,
        pos2(bar.left() + SIDE, y - 10.0),
        t!("Media"),
        theme::bold(19.0),
        theme::BRIGHT,
        room,
    );
    paint_text(
        ui,
        pos2(bar.left() + SIDE, y + 13.0),
        t!("Media from all chats"),
        FontId::proportional(13.0),
        theme::MUTED,
        room,
    );
}

/// Select mode's bar: how many are picked, and forward, save and delete for me.
fn selecting_bar(ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 72.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let y = bar.center().y;
    let button = |ui: &mut Ui, x: f32, icon: &str, tip: &str, enabled: bool| {
        let rect = Rect::from_center_size(pos2(x, y), vec2(36.0, 36.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        if !enabled {
            child.disable();
        }
        icon_button(&mut child, icon, tip, 36.0)
    };
    if button(
        ui,
        bar.left() + SIDE + 8.0,
        glyph::CLOSE,
        t!("Cancel"),
        true,
    )
    .clicked()
    {
        actions.push(Action::StopSelecting);
    }
    let count = gallery.picked.len();
    let label = if count == 0 {
        t!("Select items").to_owned()
    } else {
        tn!("{n} selected|{n} selected", n = count)
    };
    paint_text(
        ui,
        pos2(bar.left() + SIDE + 40.0, y),
        &label,
        theme::bold(16.0),
        theme::BRIGHT,
        width / 2.0,
    );
    let any = count > 0;
    // Links have no file to save.
    let files = gallery.picked_messages().iter().any(|m| m.body.has_media());
    let mut x = bar.right() - SIDE - 18.0;
    if button(ui, x, glyph::DELETE, t!("Delete for me"), any).clicked() {
        actions.push(Action::Delete(gallery.picked_messages()));
    }
    x -= 44.0;
    if button(ui, x, SAVE, t!("Save to a folder"), files).clicked() {
        actions.push(Action::Save);
    }
    x -= 44.0;
    // Every file goes up again for each chat: a forward takes a few messages at a time.
    let too_many = count > FORWARD_MESSAGES_AT_MOST;
    if button(ui, x, FORWARD, t!("Forward"), any && !too_many).clicked() {
        actions.push(Action::Forward(gallery.picked_messages()));
    }
}

fn tabs(ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(SIDE - 8.0);
        for tab in Tab::ALL {
            let label = match tab {
                Tab::Media => t!("Media"),
                Tab::Docs => t!("Documents"),
                Tab::Links => t!("Links"),
            };
            let selected = gallery.tab == tab;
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
                actions.push(Action::Tab(tab));
            }
        }
    });
    ui.add_space(6.0);
}

fn body(app: &mut App, ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let list = gallery.list();
    if list.items.is_empty() {
        empty_or_loading(ui, gallery);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(("gallery", gallery.tab as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            match gallery.tab {
                Tab::Media => grid(app, ui, gallery, actions),
                Tab::Docs => docs(app, ui, gallery, actions),
                Tab::Links => links(app, ui, gallery, actions),
            }
            list_end(ui, gallery, actions);
        });
}

fn month_header(ui: &mut Ui, label: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 38.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            pos2(rect.left() + SIDE, rect.center().y + 4.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            theme::MUTED,
        );
    }
}

/// Photos and videos in rows of squares, under month headers.
fn grid(app: &mut App, ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let items = &gallery.list().items;
    let width = ui.available_width() - 2.0 * SIDE;
    let columns = (((width + GAP) / (TILE + GAP)).floor() as usize).max(2);
    let side = ((width - GAP * (columns as f32 - 1.0)) / columns as f32).floor();
    let months = months(items);
    for (n, (start, label)) in months.iter().enumerate() {
        let end = months.get(n + 1).map_or(items.len(), |(next, _)| *next);
        month_header(ui, label);
        for row in items[*start..end].chunks(columns) {
            let (strip, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
            if ui.is_rect_visible(strip) {
                for (i, m) in row.iter().enumerate() {
                    let cell = Rect::from_min_size(
                        pos2(strip.left() + SIDE + i as f32 * (side + GAP), strip.top()),
                        vec2(side, side),
                    );
                    tile(app, ui, gallery, m, cell, actions);
                }
            }
            ui.add_space(GAP);
        }
    }
}

/// One photo or video: the picture (with a video's length), who sent it, and in select mode
/// whether it is picked.
fn tile(
    app: &mut App,
    ui: &mut Ui,
    gallery: &Gallery,
    m: &Message,
    cell: Rect,
    actions: &mut Vec<Action>,
) {
    let response = thumbnail_tile(app, ui, m, cell);
    // Who sent it, on a shade at the top so it reads on any picture.
    shade(ui, Rect::from_min_size(cell.min, vec2(cell.width(), 34.0)));
    let who = sender(app, m);
    let room = cell.width() - 16.0 - if gallery.selecting { 26.0 } else { 0.0 };
    paint_text(
        ui,
        pos2(cell.left() + 8.0, cell.top() + 13.0),
        &who,
        FontId::proportional(12.0),
        Color32::WHITE,
        room,
    );
    if gallery.selecting {
        let picked = gallery.is_picked(m);
        let center = pos2(cell.right() - 15.0, cell.top() + 15.0);
        tick(ui, center, picked);
        if picked {
            ui.painter()
                .rect_filled(cell, CornerRadius::same(4), Color32::from_black_alpha(70));
            ui.painter().rect_stroke(
                cell,
                CornerRadius::same(4),
                Stroke::new(2.0, theme::ACCENT),
                egui::StrokeKind::Inside,
            );
            tick(ui, center, true);
        }
    }
    clicks(app, &response, gallery, m, actions);
}

/// A shade from black at the top to clear at the bottom of `rect`.
fn shade(ui: &Ui, rect: Rect) {
    let mut mesh = Mesh::default();
    let top = Color32::from_black_alpha(150);
    let bottom = Color32::TRANSPARENT;
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(mesh);
}

/// Select mode's round tick: an empty ring, or filled with a check when picked.
fn tick(ui: &Ui, center: egui::Pos2, picked: bool) {
    if picked {
        ui.painter().circle_filled(center, 10.0, theme::ACCENT);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            glyph::CHECK,
            theme::icon(11.0),
            theme::CHAT,
        );
    } else {
        ui.painter()
            .circle_filled(center, 10.0, Color32::from_black_alpha(90));
        ui.painter()
            .circle_stroke(center, 10.0, Stroke::new(1.5, Color32::WHITE));
    }
}

/// A tile's or row's clicks: open (or pick, in select mode), and the right-click menu.
fn clicks(
    app: &App,
    response: &egui::Response,
    gallery: &Gallery,
    m: &Message,
    actions: &mut Vec<Action>,
) {
    if response.clicked() {
        actions.push(if gallery.selecting {
            Action::Toggle(m.clone())
        } else {
            Action::Open(m.clone())
        });
    }
    response.context_menu(|ui| {
        ui.spacing_mut().button_padding = vec2(10.0, 6.0);
        if menu_button(ui, glyph::CHATS, t!("Show in chat"), None).clicked() {
            actions.push(Action::ShowInChat(m.clone()));
            ui.close();
        }
        if menu_button(ui, FORWARD, t!("Forward"), None).clicked() {
            actions.push(Action::Forward(vec![m.clone()]));
            ui.close();
        }
        if m.body.has_media() {
            let key = (m.chat.clone(), m.id.clone());
            if let Some(Media::Ready(path)) = app.media.get(&key) {
                if menu_button(ui, SAVE, t!("Save as…"), None).clicked() {
                    actions.push(Action::SaveAs(path.clone()));
                    ui.close();
                }
            } else if menu_button(ui, glyph::DOWNLOAD, t!("Download"), None).clicked() {
                actions.push(Action::Download(m.clone()));
                ui.close();
            }
        }
        if !gallery.selecting && menu_button(ui, SELECT, t!("Select"), None).clicked() {
            actions.push(Action::Select(Some(m.clone())));
            ui.close();
        }
        ui.separator();
        if menu_button(ui, glyph::DELETE, t!("Delete for me"), Some(theme::RED)).clicked() {
            actions.push(Action::Delete(vec![m.clone()]));
            ui.close();
        }
    });
}

/// Who sent a message: "You", the person's name, or their number.
fn sender(app: &App, m: &Message) -> String {
    if m.from_me {
        t!("You").to_owned()
    } else {
        app.person_name(&m.sender)
    }
}

/// "Ana ▸ Family" in a group, "Ana" in a chat with her, "You ▸ Leo" for ours.
fn sender_and_chat(app: &App, m: &Message) -> String {
    let who = sender(app, m);
    if ChatKind::of(&m.chat) == ChatKind::Group || m.from_me {
        format!("{who}  ▸  {}", app.chat_title_for(&m.chat))
    } else {
        who
    }
}

fn docs(app: &mut App, ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let items = &gallery.list().items;
    let months = months(items);
    for (index, m) in items.iter().enumerate() {
        if let Some((_, label)) = months.iter().find(|(start, _)| *start == index) {
            month_header(ui, label);
        }
        let Body::Document {
            name, size, pages, ..
        } = &m.body
        else {
            continue;
        };
        let name = crate::i18n::shown(name);
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, 76.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        row_background(ui, gallery, m, rect, &response);
        let mut left = rect.left() + SIDE;
        if gallery.selecting {
            tick(ui, pos2(left + 10.0, rect.center().y), gallery.is_picked(m));
            left += 34.0;
        }
        let tile = Rect::from_min_size(pos2(left, rect.center().y - 24.0), vec2(42.0, 48.0));
        doc_tile(app, ui, m, tile);
        let left = tile.right() + 16.0;
        let right = rect.right() - SIDE;
        paint_text(
            ui,
            pos2(left, rect.center().y - 18.0),
            &name,
            FontId::proportional(14.5),
            theme::BRIGHT,
            right - left,
        );
        paint_text(
            ui,
            pos2(left, rect.center().y + 1.0),
            &doc_details(&name, *size, *pages, m.ts),
            FontId::proportional(12.5),
            theme::MUTED,
            right - left,
        );
        paint_text(
            ui,
            pos2(left, rect.center().y + 19.0),
            &sender_and_chat(app, m),
            FontId::proportional(12.5),
            theme::MUTED,
            right - left,
        );
        separator(ui, left, rect);
        clicks(app, &response, gallery, m, actions);
    }
}

fn links(app: &mut App, ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let items = &gallery.list().items;
    let months = months(items);
    for (index, m) in items.iter().enumerate() {
        if let Some((_, label)) = months.iter().find(|(start, _)| *start == index) {
            month_header(ui, label);
        }
        let Some(url) = link_url(m) else {
            continue;
        };
        let text = match &m.body {
            Body::Text(text) => crate::i18n::shown(text),
            _ => std::borrow::Cow::Borrowed(""),
        };
        let title = m.link.as_ref().and_then(|l| l.title.clone());
        // The text's first line, unless it says no more than the address.
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .filter(|l| l.trim_end_matches('/') != url.trim_end_matches('/'))
            .unwrap_or("");
        let width = ui.available_width();
        let height = if line.is_empty() { 74.0 } else { 92.0 };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        row_background(ui, gallery, m, rect, &response);
        let mut left = rect.left() + SIDE;
        if gallery.selecting {
            tick(ui, pos2(left + 10.0, rect.center().y), gallery.is_picked(m));
            left += 34.0;
        }
        let tile = Rect::from_min_size(pos2(left, rect.top() + 14.0), vec2(46.0, 46.0));
        link_tile(app, ui, m, &url, tile);
        let left = tile.right() + 16.0;
        let right = rect.right() - SIDE;
        let mut y = rect.top() + 22.0;
        paint_text(
            ui,
            pos2(left, y),
            title.as_deref().unwrap_or(url.as_str()),
            FontId::proportional(14.5),
            theme::BRIGHT,
            right - left,
        );
        y += 19.0;
        paint_text(
            ui,
            pos2(left, y),
            &crate::model::link_domain(&url),
            FontId::proportional(12.5),
            theme::LINK,
            right - left,
        );
        y += 19.0;
        if !line.is_empty() {
            paint_text(
                ui,
                pos2(left, y),
                line,
                FontId::proportional(13.0),
                theme::TEXT,
                right - left,
            );
            y += 18.0;
        }
        paint_text(
            ui,
            pos2(left, y),
            &format!("{} · {}", sender_and_chat(app, m), list_date(m.ts)),
            FontId::proportional(12.0),
            theme::MUTED,
            right - left,
        );
        separator(ui, left, rect);
        clicks(app, &response, gallery, m, actions);
    }
}

/// A row's hover or picked shade.
fn row_background(ui: &Ui, gallery: &Gallery, m: &Message, rect: Rect, response: &egui::Response) {
    if gallery.selecting && gallery.is_picked(m) {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

fn separator(ui: &Ui, left: f32, rect: Rect) {
    ui.painter().hline(
        left..=rect.right() - SIDE,
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
}

fn empty_or_loading(ui: &mut Ui, gallery: &Gallery) {
    let list = gallery.list();
    let loading = !list.asked || list.busy || gallery.settling() || gallery.sorting;
    let (icon, title) = if loading {
        (None, t!("Loading…").to_owned())
    } else if !gallery.query.is_empty() {
        (
            Some(glyph::SEARCH),
            t!("No results for “{query}”", query = gallery.typed.trim()),
        )
    } else {
        let title = match gallery.tab {
            Tab::Media => t!("No media yet"),
            Tab::Docs => t!("No documents yet"),
            Tab::Links => t!("No links yet"),
        };
        (Some(glyph::GALLERY), title.to_owned())
    };
    let rect = ui.available_rect_before_wrap();
    let c = pos2(rect.center().x, rect.top() + rect.height() * 0.4);
    if let Some(icon) = icon {
        ui.painter().text(
            c - vec2(0.0, 44.0),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(40.0),
            theme::FAINT,
        );
    } else {
        egui::Spinner::new().color(theme::MUTED).paint_at(
            ui,
            Rect::from_center_size(c - vec2(0.0, 40.0), vec2(22.0, 22.0)),
        );
    }
    let galley = ui.painter().layout(
        title,
        FontId::proportional(15.0),
        theme::MUTED,
        (rect.width() - 80.0).max(120.0),
    );
    ui.painter()
        .galley(pos2(c.x - galley.size().x / 2.0, c.y), galley, theme::MUTED);
}

/// The end of a list: when more items exist, a spinner that asks for them once in view.
fn list_end(ui: &mut Ui, gallery: &Gallery, actions: &mut Vec<Action>) {
    let list = gallery.list();
    if list.more {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 48.0), Sense::hover());
        if ui.is_rect_visible(rect) {
            egui::Spinner::new()
                .color(theme::MUTED)
                .paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
            if !list.busy {
                actions.push(Action::More);
            }
        }
    }
    ui.add_space(20.0);
}

fn dim(ctx: &egui::Context, id: &str) {
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
}

fn dialog_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::BAR)
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(22))
}

fn round_button(text: RichText, fill: Option<Color32>) -> egui::Button<'static> {
    let button = egui::Button::new(text)
        .corner_radius(16.0)
        .min_size(vec2(96.0, 32.0));
    match fill {
        Some(fill) => button.fill(fill),
        None => button,
    }
}

/// "Forward to…": every chat with a tick, up to five picked, and the button that sends.
fn forward_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(mut forward) = app.gallery.as_mut().and_then(|g| g.forward.take()) else {
        return;
    };
    let count = app.gallery.as_ref().map_or(0, |g| g.picked.len());
    let mut close = false;
    let mut send = false;
    dim(ctx, "gallery-forward-dim");
    egui::Area::new(egui::Id::unique("gallery-forward"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            dialog_frame().show(ui, |ui| {
                ui.set_width(420.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(t!("Forward to…"))
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, glyph::CLOSE, t!("Close"), 32.0).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tn!(
                        "{n} message, to up to 5 chats|{n} messages, to up to 5 chats",
                        n = count
                    ))
                    .size(13.0)
                    .color(theme::MUTED),
                );
                ui.add_space(12.0);
                let width = ui.available_width();
                search_field(
                    ui,
                    &mut forward.search,
                    egui::Id::unique("gallery-forward-search"),
                    t!("Search"),
                    width,
                );
                ui.add_space(8.0);
                chat_picker(app, ui, &mut forward);
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    let label = if forward.chosen.is_empty() {
                        t!("Forward").to_owned()
                    } else {
                        tn!(
                            "Forward to {n} chat|Forward to {n} chats",
                            n = forward.chosen.len()
                        )
                    };
                    let go =
                        round_button(RichText::new(label).color(theme::CHAT), Some(theme::ACCENT));
                    if ui.add_enabled(!forward.chosen.is_empty(), go).clicked() {
                        send = true;
                    }
                    if ui
                        .add(round_button(RichText::new(t!("Cancel")), None))
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
        });
    if ctx.input(|i| i.key_pressed(Key::Escape)) {
        close = true;
    }
    if close {
        // Picked from a menu rather than in select mode: nothing stays picked.
        if let Some(gallery) = app.gallery.as_mut()
            && !gallery.selecting
        {
            gallery.picked.clear();
        }
        return;
    }
    if let Some(gallery) = app.gallery.as_mut() {
        gallery.forward = Some(forward);
    }
    if send {
        app.forward_picked();
    }
}

/// The chats a forward can go to, most recent first, narrowed by the search; a tick on each
/// picked one.
fn chat_picker(app: &mut App, ui: &mut Ui, forward: &mut Forward) {
    let query = crate::search::fold(forward.search.trim());
    let rows: Vec<(String, String)> = app
        .chats
        .iter()
        .filter(|chat| !chat.left && chat.kind != ChatKind::Channel)
        .map(|chat| (chat.id.clone(), app.chat_title(chat)))
        .filter(|(_, title)| query.is_empty() || crate::search::fold(title).contains(&query))
        .collect();
    let full = forward.chosen.len() >= FORWARD_TO_AT_MOST;
    egui::ScrollArea::vertical()
        .id_salt("gallery-forward-chats")
        .max_height(320.0)
        .auto_shrink([false, false])
        .show_rows(ui, 50.0, rows.len(), |ui, range| {
            for (id, title) in &rows[range] {
                let chosen = forward.chosen.contains(id);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
                let blocked = full && !chosen;
                if response.hovered() && !blocked {
                    ui.painter().rect_filled(rect, 8.0, theme::HOVER);
                }
                let picture = Rect::from_center_size(
                    pos2(rect.left() + 24.0, rect.center().y),
                    vec2(36.0, 36.0),
                );
                crate::ui::avatar(app, ui, picture, id, title);
                paint_text(
                    ui,
                    pos2(rect.left() + 52.0, rect.center().y),
                    title,
                    FontId::proportional(14.5),
                    if blocked { theme::FAINT } else { theme::BRIGHT },
                    rect.width() - 52.0 - 44.0,
                );
                let tick = Rect::from_center_size(
                    pos2(rect.right() - 20.0, rect.center().y),
                    vec2(20.0, 20.0),
                );
                if chosen {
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
                if response.clicked() {
                    if chosen {
                        forward.chosen.retain(|c| c != id);
                    } else if !full {
                        forward.chosen.push(id.clone());
                    }
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new(t!("No chats found")).color(theme::MUTED));
    }
}

/// "Delete for me?": the picked messages go from this computer and from the phone; the others
/// in the chat keep them.
fn delete_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(count) = app
        .gallery
        .as_ref()
        .filter(|g| g.confirm_delete)
        .map(|g| g.picked.len())
    else {
        return;
    };
    let mut close = false;
    let mut delete = false;
    dim(ctx, "gallery-delete-dim");
    egui::Area::new(egui::Id::unique("gallery-delete"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            dialog_frame().show(ui, |ui| {
                ui.set_width(400.0);
                ui.label(
                    RichText::new(tn!(
                        "Delete {n} message for me?|Delete {n} messages for me?",
                        n = count
                    ))
                    .font(theme::bold(18.0))
                    .color(theme::BRIGHT),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(t!(
                        "They are deleted from this computer and from your phone. The others in the chat still have them."
                    ))
                    .color(theme::TEXT),
                );
                ui.add_space(18.0);
                ui.horizontal(|ui| {
                    let go = round_button(
                        RichText::new(t!("Delete for me")).color(Color32::WHITE),
                        Some(theme::RED),
                    );
                    if ui.add(go).clicked() {
                        delete = true;
                    }
                    if ui
                        .add(round_button(RichText::new(t!("Cancel")), None))
                        .clicked()
                        || ui.input(|i| i.key_pressed(Key::Escape))
                    {
                        close = true;
                    }
                });
            });
        });
    if delete {
        app.delete_picked();
    } else if close && let Some(gallery) = app.gallery.as_mut() {
        gallery.confirm_delete = false;
        if !gallery.selecting {
            gallery.picked.clear();
        }
    }
}
