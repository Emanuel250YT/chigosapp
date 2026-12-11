//! The contact and group info panel beside the open chat: picture, full number, About or
//! description, members, and the chat's media, docs and links.

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};

use crate::app::App;
use crate::model::{Body, Chat, ChatKind, Message, clock, phone_label};
use crate::profile::{ProfileTab, ProfileView};
use crate::theme::{self, glyph};
use crate::ui::chat::{last_seen, picture_size, size_label};
use crate::ui::{avatar, icon_button, paint_text};

const PICTURE: f32 = 200.0;
const SIDE: f32 = 24.0;
/// Media squares across the grid.
const COLUMNS: usize = 3;
const GAP: f32 = 4.0;
const MEMBER_ROW: f32 = 62.0;

/// What a click in the panel asks for, done once drawing let go of the panel.
enum Action {
    Close,
    Tab(ProfileTab),
    View(Message),
    OpenDoc(Message),
    OpenChat(String),
    /// The profile photo, full size.
    Photo(String, std::sync::Arc<[u8]>),
}

pub fn panel(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    let Some(view) = app.profile.take() else {
        return;
    };
    let mut actions = Vec::new();
    let full = ui.max_rect();
    ui.painter()
        .vline(full.left(), full.y_range(), Stroke::new(1.0, theme::LINE));
    top_bar(ui, chat, &view, &mut actions);
    if view.tab == ProfileTab::Overview {
        egui::ScrollArea::vertical()
            .id_salt("profile-overview")
            .auto_shrink([false, false])
            .show(ui, |ui| overview(app, ui, chat, title, &view, &mut actions));
    } else {
        tabs(ui, &view, &mut actions);
        egui::ScrollArea::vertical()
            .id_salt(("profile-shared", view.tab as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| match view.tab {
                ProfileTab::Media => media_grid(app, ui, &view, &mut actions),
                ProfileTab::Docs => docs(ui, &view, &mut actions),
                _ => links(app, ui, &view),
            });
    }
    app.profile = Some(view);
    let ctx = ui.ctx().clone();
    for action in actions {
        match action {
            Action::Close => app.profile = None,
            Action::Tab(tab) => {
                if let Some(view) = app.profile.as_mut() {
                    view.tab = tab;
                }
            }
            Action::View(message) => {
                if matches!(message.body, Body::Video { .. }) {
                    app.download(&message);
                }
                app.viewer = Some((message.chat.clone(), message.id.clone()));
            }
            Action::OpenDoc(message) => {
                app.download(&message);
                app.viewer = Some((message.chat.clone(), message.id.clone()));
            }
            Action::OpenChat(jid) => app.open_chat(&ctx, jid),
            Action::Photo(title, bytes) => app.show_photo(&title, bytes),
        }
    }
}

fn top_bar(ui: &mut Ui, chat: &Chat, view: &ProfileView, actions: &mut Vec<Action>) {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    ui.painter().hline(
        bar.x_range(),
        bar.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let overview = view.tab == ProfileTab::Overview;
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(UiBuilder::new().max_rect(button));
    let (icon, tooltip) = if overview {
        (glyph::CLOSE, "Close")
    } else {
        (glyph::BACK, "Back")
    };
    if icon_button(&mut button_ui, icon, tooltip, 34.0).clicked() {
        actions.push(if overview {
            Action::Close
        } else {
            Action::Tab(ProfileTab::Overview)
        });
    }
    let heading = if !overview {
        "Media, links and docs"
    } else {
        match chat.kind {
            ChatKind::Group => "Group info",
            ChatKind::Channel => "Channel info",
            _ => "Contact info",
        }
    };
    paint_text(
        ui,
        pos2(bar.left() + 62.0, bar.center().y),
        heading,
        theme::bold(16.0),
        theme::BRIGHT,
        width - 80.0,
    );
}

fn overview(
    app: &mut App,
    ui: &mut Ui,
    chat: &Chat,
    title: &str,
    view: &ProfileView,
    actions: &mut Vec<Action>,
) {
    let info = view.info.as_ref();
    let width = ui.available_width();
    ui.add_space(28.0);
    let (slot, _) = ui.allocate_exact_size(vec2(width, PICTURE), Sense::hover());
    let picture = Rect::from_center_size(slot.center(), vec2(PICTURE, PICTURE));
    // The big picture when WhatsApp sent it, else the small one the chat list has.
    let full = info
        .and_then(|i| i.picture.clone())
        .or_else(|| app.avatars.get(&chat.id).cloned().flatten());
    if let Some(bytes) = full {
        let click = ui
            .interact(
                picture,
                egui::Id::unique(("profile-photo", &chat.id)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("View photo");
        if click.clicked() {
            actions.push(Action::Photo(title.to_owned(), bytes));
        }
    }
    match info.and_then(|i| i.picture.clone()) {
        Some(bytes) => {
            let uri = format!("bytes://profile/{}.jpg", chat.id);
            app.loaded_uris.insert(uri.clone());
            ui.painter()
                .circle_filled(picture.center(), PICTURE / 2.0, theme::SELECTED);
            egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
                .corner_radius(PICTURE / 2.0)
                .show_loading_spinner(false)
                .paint_at(ui, picture);
        }
        None => avatar(app, ui, picture, &chat.id, title),
    }
    ui.add_space(16.0);
    centered(ui, title, theme::bold(22.0), theme::BRIGHT);

    match chat.kind {
        ChatKind::Direct => {
            let pn = app
                .names
                .aliases
                .get(&chat.id)
                .cloned()
                .unwrap_or_else(|| chat.id.clone());
            let number = if pn.ends_with("@s.whatsapp.net") {
                phone_label(&pn)
            } else {
                "Number hidden".to_owned()
            };
            if number != title {
                ui.add_space(4.0);
                centered(ui, &number, FontId::proportional(16.0), theme::TEXT);
            }
            if let Some(pushed) = app.names.pushed.get(&chat.id)
                && !title.contains(pushed.as_str())
            {
                ui.add_space(2.0);
                centered(
                    ui,
                    &format!("~{pushed}"),
                    FontId::proportional(14.0),
                    theme::MUTED,
                );
            }
            let presence = match app.presence.get(&chat.id) {
                Some((true, _)) => Some(("online".to_owned(), theme::ACCENT)),
                Some((false, Some(seen))) if *seen > 0 => {
                    Some((format!("last seen {}", last_seen(*seen)), theme::MUTED))
                }
                _ => None,
            };
            if let Some((text, color)) = presence {
                ui.add_space(4.0);
                centered(ui, &text, FontId::proportional(13.5), color);
            }
        }
        ChatKind::Group => {
            let members = info
                .and_then(|i| i.member_count)
                .map_or("Group".to_owned(), |n| {
                    format!("Group · {n} member{}", if n == 1 { "" } else { "s" })
                });
            ui.add_space(4.0);
            centered(ui, &members, FontId::proportional(14.5), theme::MUTED);
        }
        _ => {}
    }
    ui.add_space(22.0);

    // About, or the group's description.
    match chat.kind {
        ChatKind::Direct => section(ui, |ui| {
            caption(ui, "About");
            match info {
                None => faint(ui, "Loading…"),
                Some(info) => {
                    if let Some(business) = &info.business {
                        body(ui, &format!("Business account · {business}"));
                        ui.add_space(4.0);
                    }
                    match (&info.about, &info.error) {
                        (Some(about), _) => body(ui, about),
                        (None, Some(error)) => faint(ui, &format!("Could not load: {error}")),
                        (None, None) => faint(ui, "Not shared"),
                    }
                }
            }
        }),
        ChatKind::Group => section(ui, |ui| {
            caption(ui, "Description");
            match info {
                None => faint(ui, "Loading…"),
                Some(info) => {
                    match (&info.description, &info.error) {
                        (Some(text), _) => body(ui, text),
                        (None, Some(error)) => faint(ui, &format!("Could not load: {error}")),
                        (None, None) => faint(ui, "No description"),
                    }
                    if let Some(created) = info.created {
                        let by = info
                            .creator
                            .as_deref()
                            .map(|jid| format!(" by {}", app.person_name(jid)))
                            .unwrap_or_default();
                        ui.add_space(8.0);
                        faint(ui, &format!("Created{by}, {}", list_date(created)));
                    }
                    if info.announcement {
                        ui.add_space(4.0);
                        faint(ui, "Only admins can send messages");
                    }
                }
            }
        }),
        _ => {}
    }

    if let Some(community) = &chat.community {
        let name = app
            .communities
            .get(community)
            .cloned()
            .unwrap_or_else(|| "a community".to_owned());
        section(ui, |ui| {
            caption(ui, "Community");
            body(ui, &format!("Part of {name}"));
        });
    }

    shared_preview(app, ui, view, actions);

    if let Some(info) = info.filter(|i| !i.members.is_empty()) {
        section(ui, |ui| {
            let count = info.member_count.unwrap_or(info.members.len() as u32);
            caption(ui, &format!("{count} members"));
            ui.add_space(4.0);
            for member in &info.members {
                member_row(app, ui, &member.jid, member.admin, actions);
            }
            if (info.members.len() as u32) < count {
                ui.add_space(6.0);
                faint(
                    ui,
                    &format!(
                        "{} more not listed by WhatsApp",
                        count - info.members.len() as u32
                    ),
                );
            }
        });
    }
    ui.add_space(24.0);
}

/// "Media, links and docs" with its count and the newest few pictures.
fn shared_preview(app: &mut App, ui: &mut Ui, view: &ProfileView, actions: &mut Vec<Action>) {
    section(ui, |ui| {
        let width = ui.available_width();
        let (row, response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click());
        let hovered = response.hovered();
        ui.painter().text(
            pos2(row.left(), row.center().y),
            Align2::LEFT_CENTER,
            "Media, links and docs",
            FontId::proportional(13.5),
            if hovered { theme::TEXT } else { theme::MUTED },
        );
        // Older messages still being sorted can add to the count.
        let count = match (view.loaded, view.sorting) {
            (false, _) => "…".to_owned(),
            (true, true) => format!("{}…", view.shared_count),
            (true, false) => view.shared_count.to_string(),
        };
        let chevron = ui.painter().text(
            pos2(row.right(), row.center().y),
            Align2::RIGHT_CENTER,
            glyph::CHEVRON_RIGHT,
            theme::icon(11.0),
            theme::MUTED,
        );
        ui.painter().text(
            pos2(chevron.left() - 8.0, row.center().y),
            Align2::RIGHT_CENTER,
            count,
            FontId::proportional(13.5),
            theme::MUTED,
        );
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            actions.push(Action::Tab(ProfileTab::Media));
        }
        if !view.loaded {
            ui.add_space(8.0);
            faint(ui, "Loading…");
            return;
        }
        if view.media.is_empty() {
            return;
        }
        ui.add_space(10.0);
        let side = ((width - GAP * 3.0) / 4.0).floor();
        let (strip, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
        for (i, message) in view.media.iter().take(4).enumerate() {
            let cell = Rect::from_min_size(
                pos2(strip.left() + i as f32 * (side + GAP), strip.top()),
                vec2(side, side),
            );
            if thumbnail(app, ui, message, cell) {
                actions.push(Action::View(message.clone()));
            }
        }
    });
}

fn member_row(app: &mut App, ui: &mut Ui, jid: &str, admin: bool, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, MEMBER_ROW), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let me = app.is_me(jid);
    if response.hovered() && !me {
        ui.painter()
            .rect_filled(rect.expand2(vec2(8.0, 0.0)), 6.0, theme::HOVER);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let name = app.person_name(jid);
    let picture =
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(40.0, 40.0));
    avatar(app, ui, picture, jid, &name);
    let left = rect.left() + 54.0;
    let mut right = rect.right();
    if admin {
        let label = "Group admin";
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            FontId::proportional(11.5),
            theme::ACCENT,
        );
        let pill = Rect::from_min_size(
            pos2(right - galley.size().x - 16.0, rect.center().y - 10.0),
            vec2(galley.size().x + 16.0, 20.0),
        );
        ui.painter()
            .rect_filled(pill, 10.0, theme::ACCENT.gamma_multiply(0.15));
        ui.painter()
            .galley(pill.center() - galley.size() / 2.0, galley, theme::ACCENT);
        right = pill.left() - 8.0;
    }
    // The full number under the name, unless the name already is the number.
    let number = if jid.ends_with("@s.whatsapp.net") {
        Some(phone_label(jid)).filter(|n| *n != name)
    } else {
        None
    };
    match number {
        Some(number) => {
            paint_text(
                ui,
                pos2(left, rect.center().y - 9.0),
                &name,
                FontId::proportional(15.0),
                theme::BRIGHT,
                right - left,
            );
            paint_text(
                ui,
                pos2(left, rect.center().y + 11.0),
                &number,
                FontId::proportional(12.5),
                theme::MUTED,
                right - left,
            );
        }
        None => {
            paint_text(
                ui,
                pos2(left, rect.center().y),
                &name,
                FontId::proportional(15.0),
                theme::BRIGHT,
                right - left,
            );
        }
    }
    if response.clicked() && !me {
        actions.push(Action::OpenChat(jid.to_owned()));
    }
}

fn tabs(ui: &mut Ui, view: &ProfileView, actions: &mut Vec<Action>) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(SIDE - 8.0);
        for (tab, label) in [
            (ProfileTab::Media, "Media"),
            (ProfileTab::Docs, "Docs"),
            (ProfileTab::Links, "Links"),
        ] {
            let selected = view.tab == tab;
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
    ui.add_space(10.0);
}

fn media_grid(app: &mut App, ui: &mut Ui, view: &ProfileView, actions: &mut Vec<Action>) {
    if !empty_or_loading(ui, view, view.media.is_empty(), "No media yet") {
        return;
    }
    let width = ui.available_width() - 2.0 * (SIDE - 12.0);
    let side = ((width - GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32).floor();
    for row in view.media.chunks(COLUMNS) {
        let (strip, _) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
        if ui.is_rect_visible(strip) {
            for (i, message) in row.iter().enumerate() {
                let cell = Rect::from_min_size(
                    pos2(
                        strip.left() + (SIDE - 12.0) + i as f32 * (side + GAP),
                        strip.top(),
                    ),
                    vec2(side, side),
                );
                if thumbnail(app, ui, message, cell) {
                    actions.push(Action::View(message.clone()));
                }
            }
        }
        ui.add_space(GAP);
    }
    more_in_chat(ui, view.media.len(), view.shared_count);
}

/// One square picture, cropped from the middle like the phone's grid. Returns whether it was
/// clicked.
fn thumbnail(app: &mut App, ui: &mut Ui, message: &Message, cell: Rect) -> bool {
    let response = ui.interact(
        cell,
        egui::Id::unique(("profile-thumb", &message.chat, &message.id)),
        Sense::click(),
    );
    if !ui.is_rect_visible(cell) {
        return false;
    }
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(cell, radius, theme::SELECTED);
    let thumb = match &message.body {
        Body::Image { thumb, .. } | Body::Video { thumb, .. } => thumb.clone(),
        _ => None,
    };
    if let Some(bytes) = thumb {
        let uri = format!("bytes://thumb/{}/{}.jpg", message.chat, message.id);
        app.loaded_uris.insert(uri.clone());
        let uv = picture_size(&bytes).map_or(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            |(w, h)| square_crop(w, h),
        );
        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
            .uv(uv)
            .corner_radius(radius)
            .show_loading_spinner(false)
            .paint_at(ui, cell);
    }
    if let Body::Video { seconds, gif, .. } = &message.body {
        let label = if *gif {
            "GIF".to_owned()
        } else {
            format!("▶ {}", clock(*seconds))
        };
        let galley = ui
            .painter()
            .layout_no_wrap(label, FontId::proportional(11.0), Color32::WHITE);
        let tag = Rect::from_min_size(
            pos2(cell.left() + 5.0, cell.bottom() - galley.size().y - 9.0),
            galley.size() + vec2(8.0, 4.0),
        );
        ui.painter()
            .rect_filled(tag, 4.0, Color32::from_black_alpha(150));
        ui.painter()
            .galley(tag.min + vec2(4.0, 2.0), galley, Color32::WHITE);
    }
    if response.hovered() {
        ui.painter()
            .rect_filled(cell, radius, Color32::from_white_alpha(18));
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

/// The texture coordinates of the middle square of a `w` x `h` picture.
fn square_crop(w: u32, h: u32) -> Rect {
    if w == 0 || h == 0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let (w, h) = (w as f32, h as f32);
    if w > h {
        let part = h / w;
        let left = (1.0 - part) / 2.0;
        Rect::from_min_max(pos2(left, 0.0), pos2(left + part, 1.0))
    } else {
        let part = w / h;
        let top = (1.0 - part) / 2.0;
        Rect::from_min_max(pos2(0.0, top), pos2(1.0, top + part))
    }
}

fn docs(ui: &mut Ui, view: &ProfileView, actions: &mut Vec<Action>) {
    if !empty_or_loading(ui, view, view.docs.is_empty(), "No documents yet") {
        return;
    }
    for message in &view.docs {
        let Body::Document { name, size, .. } = &message.body else {
            continue;
        };
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, theme::HOVER);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let icon = Rect::from_center_size(
            pos2(rect.left() + SIDE + 20.0, rect.center().y),
            vec2(40.0, 40.0),
        );
        ui.painter().rect_filled(icon, 8.0, theme::INPUT);
        ui.painter().text(
            icon.center(),
            Align2::CENTER_CENTER,
            glyph::DOCUMENT,
            theme::icon(18.0),
            theme::MUTED,
        );
        let left = icon.right() + 14.0;
        let right = rect.right() - SIDE;
        paint_text(
            ui,
            pos2(left, rect.center().y - 9.0),
            name,
            FontId::proportional(14.5),
            theme::BRIGHT,
            right - left,
        );
        let details = [size_label(*size), list_date(message.ts)]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        paint_text(
            ui,
            pos2(left, rect.center().y + 11.0),
            &details,
            FontId::proportional(12.5),
            theme::MUTED,
            right - left,
        );
        ui.painter().hline(
            left..=rect.right(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
        );
        if response.clicked() {
            actions.push(Action::OpenDoc(message.clone()));
        }
    }
    more_in_chat(ui, view.docs.len(), view.shared_count);
}

fn links(app: &App, ui: &mut Ui, view: &ProfileView) {
    if !empty_or_loading(ui, view, view.links.is_empty(), "No links yet") {
        return;
    }
    for message in &view.links {
        let Body::Text(text) = &message.body else {
            continue;
        };
        let Some((_, url)) = crate::markup::links(text).into_iter().next() else {
            continue;
        };
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, 72.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, theme::HOVER);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let icon = Rect::from_center_size(
            pos2(rect.left() + SIDE + 20.0, rect.center().y),
            vec2(40.0, 40.0),
        );
        ui.painter().rect_filled(icon, 8.0, theme::INPUT);
        ui.painter().text(
            icon.center(),
            Align2::CENTER_CENTER,
            glyph::LINK,
            theme::icon(18.0),
            theme::LINK,
        );
        let left = icon.right() + 14.0;
        let right = rect.right() - SIDE;
        let who = app.person_name(&message.sender);
        paint_text(
            ui,
            pos2(left, rect.center().y - 18.0),
            &url,
            FontId::proportional(14.0),
            theme::LINK,
            right - left,
        );
        let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        paint_text(
            ui,
            pos2(left, rect.center().y + 1.0),
            line,
            FontId::proportional(13.0),
            theme::TEXT,
            right - left,
        );
        paint_text(
            ui,
            pos2(left, rect.center().y + 19.0),
            &format!("{who} · {}", list_date(message.ts)),
            FontId::proportional(12.0),
            theme::MUTED,
            right - left,
        );
        ui.painter().hline(
            left..=rect.right(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
        );
        if response.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
    more_in_chat(ui, view.links.len(), view.shared_count);
}

/// Draws the loading or empty note; returns whether there is a list to draw.
fn empty_or_loading(ui: &mut Ui, view: &ProfileView, empty: bool, nothing: &str) -> bool {
    if view.loaded && !empty {
        return true;
    }
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        let text = if view.loaded && !view.sorting {
            nothing
        } else {
            "Loading…"
        };
        ui.label(RichText::new(text).color(theme::MUTED));
    });
    false
}

/// The panel lists the newest few hundred; say so when there are more.
fn more_in_chat(ui: &mut Ui, shown: usize, total: usize) {
    if shown >= 200 && total > shown {
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("Older ones are in the chat")
                    .size(12.5)
                    .color(theme::FAINT),
            );
        });
    }
    ui.add_space(16.0);
}

fn section(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let (band, _) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    ui.painter().rect_filled(band, 0.0, theme::CHAT);
    Frame::new()
        .inner_margin(Margin {
            left: SIDE as i8,
            right: SIDE as i8,
            top: 14,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(width - 2.0 * SIDE);
            add(ui);
        });
}

fn centered(ui: &mut Ui, text: &str, font: FontId, color: Color32) {
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width() - 2.0 * SIDE);
        ui.add(egui::Label::new(RichText::new(text).font(font).color(color)).wrap());
    });
}

fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(theme::MUTED));
    ui.add_space(4.0);
}

fn body(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(14.5).color(theme::TEXT)).wrap());
}

fn faint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::FAINT)).wrap());
}

/// "Today", "Yesterday" or the date: list times show the hour for today, which reads oddly here.
fn list_date(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    match (Local::now().date_naive() - time.date_naive()).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => time.format("%d/%m/%Y").to_string(),
    }
}
