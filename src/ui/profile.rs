//! The contact and group info panel beside the open chat: picture, full number, About or
//! description, members, and the chat's media, docs and links, each list with a search field,
//! under month headers and loading more as it scrolls.

use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, pos2, vec2,
};

use crate::app::{App, Media};
use crate::model::{Body, Chat, ChatKind, Message, clock, link_domain, phone_label};
use crate::profile::{ProfileTab, ProfileView, SharedList, month_label, month_of};
use crate::theme::{self, glyph};
use crate::thumbs::{Kind, Thumb};
use crate::ui::chat::{picture_size, size_label};
use crate::ui::docview::type_color;
use crate::ui::{avatar, icon_button, paint_text, search_field};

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
    /// The profile photo, full size.
    Photo(String, std::sync::Arc<[u8]>),
    /// The end of a list came into view: its next page.
    More(ProfileTab),
}

pub fn panel(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    let Some(mut view) = app.profile.take() else {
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
        let tab = view.tab;
        if let Some((slot, _)) = tab.list() {
            filter_field(ui, tab, &mut view.lists[slot]);
            let list = &view.lists[slot];
            let sorting = view.sorting;
            egui::ScrollArea::vertical()
                .id_salt(("profile-shared", tab as u8))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if !empty_or_loading(ui, list, sorting, tab) {
                        return;
                    }
                    match tab {
                        ProfileTab::Media => media_grid(app, ui, list, &mut actions),
                        ProfileTab::Docs => docs(app, ui, list, &mut actions),
                        _ => links(app, ui, list),
                    }
                    list_end(ui, list, tab, &mut actions);
                });
        }
    }
    // A member's menu may have opened their chat, with an info panel of its own.
    if app.profile.is_none() && app.open.as_deref() == Some(view.chat.as_str()) {
        app.profile = Some(view);
    }
    for action in actions {
        match action {
            Action::Close => app.profile = None,
            Action::More(tab) => app.more_shared(tab),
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
        (glyph::CLOSE, t!("Close"))
    } else {
        (glyph::BACK, t!("Back"))
    };
    if icon_button(&mut button_ui, icon, tooltip, 34.0).clicked() {
        actions.push(if overview {
            Action::Close
        } else {
            Action::Tab(ProfileTab::Overview)
        });
    }
    let heading = if !overview {
        t!("Media, links and docs")
    } else {
        match chat.kind {
            ChatKind::Group => t!("Group info"),
            ChatKind::Channel => t!("Channel info"),
            _ => t!("Contact info"),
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
            .on_hover_text(t!("View photo"));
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
                t!("Number hidden").to_owned()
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
                Some((true, _)) => Some((t!("online").to_owned(), theme::ACCENT)),
                Some((false, Some(seen))) if *seen > 0 => {
                    Some((last_seen_line(*seen), theme::MUTED))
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
                .map_or(t!("Group").to_owned(), |n| {
                    tn!("Group · {n} member|Group · {n} members", n = n)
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
            caption(ui, t!("About"));
            match info {
                None => faint(ui, t!("Loading…")),
                Some(info) => {
                    if let Some(business) = &info.business {
                        body(
                            ui,
                            &t!("Business account · {business}", business = business),
                        );
                        ui.add_space(4.0);
                    }
                    match (&info.about, &info.error) {
                        (Some(about), _) => body(ui, about),
                        (None, Some(error)) => {
                            faint(ui, &t!("Could not load: {error}", error = error));
                        }
                        (None, None) => faint(ui, t!("Not shared")),
                    }
                }
            }
        }),
        ChatKind::Group => section(ui, |ui| {
            caption(ui, t!("Description"));
            match info {
                None => faint(ui, t!("Loading…")),
                Some(info) => {
                    match (&info.description, &info.error) {
                        (Some(text), _) => body(ui, text),
                        (None, Some(error)) => {
                            faint(ui, &t!("Could not load: {error}", error = error));
                        }
                        (None, None) => faint(ui, t!("No description")),
                    }
                    if let Some(created) = info.created {
                        let date = list_date(created);
                        let line = match info.creator.as_deref() {
                            Some(jid) => t!(
                                "Created by {name}, {date}",
                                name = app.person_name(jid),
                                date = date
                            ),
                            None => t!("Created, {date}", date = date),
                        };
                        ui.add_space(8.0);
                        faint(ui, &line);
                    }
                    if info.announcement {
                        ui.add_space(4.0);
                        faint(ui, t!("Only admins can send messages"));
                    }
                }
            }
        }),
        _ => {}
    }

    if let Some(community) = &chat.community {
        let part_of = match app.communities.get(community) {
            Some(name) => t!("Part of {name}", name = name),
            None => t!("Part of a community").to_owned(),
        };
        section(ui, |ui| {
            caption(ui, t!("Community"));
            body(ui, &part_of);
        });
    }

    shared_preview(app, ui, view, actions);
    crate::ui::starred::info_row(app, ui, &chat.id, SIDE);

    if let Some(info) = info.filter(|i| !i.members.is_empty()) {
        section(ui, |ui| {
            let count = info.member_count.unwrap_or(info.members.len() as u32);
            caption(ui, &tn!("{n} member|{n} members", n = count));
            ui.add_space(4.0);
            for member in &info.members {
                member_row(app, ui, &chat.id, &member.jid, member.admin);
            }
            if (info.members.len() as u32) < count {
                ui.add_space(6.0);
                faint(
                    ui,
                    &tn!(
                        "{n} more not listed by WhatsApp|{n} more not listed by WhatsApp",
                        n = count - info.members.len() as u32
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
        // Older messages still being sorted can add to the count.
        let count = match (view.loaded, view.sorting) {
            (false, _) => "…".to_owned(),
            (true, true) => format!("{}…", view.count),
            (true, false) => view.count.to_string(),
        };
        let chevron = ui.painter().text(
            pos2(row.right(), row.center().y),
            Align2::RIGHT_CENTER,
            glyph::CHEVRON_RIGHT,
            theme::icon(11.0),
            theme::MUTED,
        );
        let count = ui.painter().text(
            pos2(chevron.left() - 8.0, row.center().y),
            Align2::RIGHT_CENTER,
            count,
            FontId::proportional(13.5),
            theme::MUTED,
        );
        // Cut short before the count when the language says it at length.
        paint_text(
            ui,
            pos2(row.left(), row.center().y),
            t!("Media, links and docs"),
            FontId::proportional(13.5),
            if hovered { theme::TEXT } else { theme::MUTED },
            count.left() - 12.0 - row.left(),
        );
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            actions.push(Action::Tab(ProfileTab::Media));
        }
        if !view.loaded {
            ui.add_space(8.0);
            faint(ui, t!("Loading…"));
            return;
        }
        if view.strip.is_empty() {
            return;
        }
        ui.add_space(10.0);
        let side = ((width - GAP * 3.0) / 4.0).floor();
        let (strip, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
        for (i, message) in view.strip.iter().take(4).enumerate() {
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

fn member_row(app: &mut App, ui: &mut Ui, group: &str, jid: &str, admin: bool) {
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
        let label = t!("Group admin");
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
    crate::ui::block::person_clicks(app, &response, group, jid);
}

fn tabs(ui: &mut Ui, view: &ProfileView, actions: &mut Vec<Action>) {
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(SIDE - 8.0);
        for (tab, label) in [
            (ProfileTab::Media, t!("Media")),
            (ProfileTab::Docs, t!("Docs")),
            (ProfileTab::Links, t!("Links")),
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

/// The tab's search field, under the tabs: what is typed narrows the list (on the store, not
/// only what is loaded) once typing settles.
fn filter_field(ui: &mut Ui, tab: ProfileTab, list: &mut SharedList) {
    let hint = match tab {
        ProfileTab::Media => t!("Search by caption or sender"),
        ProfileTab::Docs => t!("Search by file name or caption"),
        _ => t!("Search by address, title or text"),
    };
    ui.horizontal(|ui| {
        ui.add_space(SIDE - 8.0);
        let width = ui.available_width() - (SIDE - 8.0);
        let id = egui::Id::unique(("profile-filter", tab as u8));
        let response = search_field(ui, &mut list.typed, id, hint, width);
        if response.changed() {
            list.edited();
        }
        if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            list.typed.clear();
            list.edited();
        }
    });
    ui.add_space(8.0);
}

/// Items under a header per month ("This month", "November", "December 2025"): the index of
/// each month's first item and its header.
pub(super) fn months(items: &[Message]) -> Vec<(usize, String)> {
    let today = chrono::Local::now().date_naive();
    let mut out: Vec<(usize, String)> = Vec::new();
    let mut last = None;
    for (index, message) in items.iter().enumerate() {
        let month = month_of(message.ts);
        if month != last {
            last = month;
            out.push((index, month_label(message.ts, today)));
        }
    }
    out
}

fn month_header(ui: &mut Ui, label: &str) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().text(
            pos2(rect.left() + SIDE, rect.center().y + 3.0),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.0),
            theme::MUTED,
        );
    }
}

fn media_grid(app: &mut App, ui: &mut Ui, list: &SharedList, actions: &mut Vec<Action>) {
    let width = ui.available_width() - 2.0 * (SIDE - 12.0);
    let side = ((width - GAP * (COLUMNS as f32 - 1.0)) / COLUMNS as f32).floor();
    let months = months(&list.items);
    for (n, (start, label)) in months.iter().enumerate() {
        let end = months
            .get(n + 1)
            .map_or(list.items.len(), |(next, _)| *next);
        month_header(ui, label);
        for row in list.items[*start..end].chunks(COLUMNS) {
            let (strip, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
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
    }
}

/// One square picture, cropped from the middle like the phone's grid: the message's own
/// thumbnail, else the downloaded file (its still preview, or a frame of a video), else the
/// download on its way. Photos and GIFs download by themselves once in view. Returns whether
/// it was clicked.
fn thumbnail(app: &mut App, ui: &mut Ui, message: &Message, cell: Rect) -> bool {
    let response = thumbnail_tile(app, ui, message, cell);
    crate::ui::chat::media_menu(app, &response, message);
    response.clicked()
}

/// [`thumbnail`], answering with the tile's response (for its right-click menu).
pub(super) fn thumbnail_tile(
    app: &mut App,
    ui: &mut Ui,
    message: &Message,
    cell: Rect,
) -> egui::Response {
    let response = ui.interact(
        cell,
        egui::Id::unique(("profile-thumb", &message.chat, &message.id)),
        Sense::click(),
    );
    if !ui.is_rect_visible(cell) {
        return response;
    }
    let radius = CornerRadius::same(4);
    ui.painter().rect_filled(cell, radius, theme::SELECTED);
    let thumb = match &message.body {
        Body::Image { thumb, .. } | Body::Video { thumb, .. } => thumb.clone(),
        _ => None,
    };
    let video = matches!(message.body, Body::Video { .. });
    let gif = matches!(message.body, Body::Video { gif: true, .. });
    let mut waiting = false;
    let mut failed = false;
    let mut state_broken = false;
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
    } else {
        let key = (message.chat.clone(), message.id.clone());
        let mut state = app.media.get(&key).cloned();
        if state.is_none()
            && video
            && let Some(path) = app.thumbs.stored_file(&app.db, app.demo, message)
        {
            state = Some(Media::Ready(path));
        }
        // Photos and GIFs download by themselves, like the chat's.
        let auto = matches!(message.body, Body::Image { .. }) || gif;
        if auto && state.is_none() && !app.demo {
            app.download(message);
            state = Some(Media::Downloading);
        }
        match &state {
            Some(Media::Ready(path)) if video => {
                match app.thumbs.get(ui.ctx(), path, Kind::Poster) {
                    Thumb::Ready(poster) => {
                        waiting = paint_file(app, ui, &poster, cell, radius, Crop::Middle)
                            == Painted::Loading;
                    }
                    Thumb::Making => waiting = true,
                    Thumb::Failed => {}
                }
            }
            Some(Media::Ready(path)) => {
                let preview = crate::session::preview_path(path);
                let shown = if preview.is_file() {
                    preview
                } else {
                    path.clone()
                };
                match paint_file(app, ui, &shown, cell, radius, Crop::Middle) {
                    Painted::Yes => {}
                    Painted::Loading => waiting = true,
                    // Not a picture after all: the stand-in below.
                    Painted::Broken => state_broken = true,
                }
            }
            Some(Media::Downloading) => waiting = true,
            Some(Media::Failed(_)) => failed = true,
            None => {}
        }
        let painted = matches!(state, Some(Media::Ready(_))) && !video && !state_broken;
        if !waiting && !failed && !video && !painted {
            ui.painter().text(
                cell.center(),
                Align2::CENTER_CENTER,
                glyph::PHOTOS,
                theme::icon(20.0),
                theme::FAINT,
            );
        }
    }
    if waiting {
        ui.painter()
            .circle_filled(cell.center(), 18.0, Color32::from_black_alpha(140));
        let spinner = Rect::from_center_size(cell.center(), vec2(20.0, 20.0));
        egui::Spinner::new()
            .color(Color32::WHITE)
            .paint_at(ui, spinner);
    } else if failed {
        ui.painter()
            .circle_filled(cell.center(), 16.0, Color32::from_black_alpha(140));
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            glyph::DOWNLOAD,
            theme::icon(14.0),
            Color32::WHITE,
        );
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
    response
}

/// Which square of a picture a tile shows.
#[derive(Clone, Copy)]
pub(super) enum Crop {
    /// The middle, like the phone's media grid.
    Middle,
    /// The top, where a page's title is.
    Top,
}

/// What came of painting a picture file.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Painted {
    Yes,
    Loading,
    /// Not a picture egui can read: the caller draws its stand-in.
    Broken,
}

/// Paints a picture file into `cell`, cropped to its shape.
pub(super) fn paint_file(
    app: &mut App,
    ui: &Ui,
    path: &std::path::Path,
    cell: Rect,
    radius: CornerRadius,
    crop: Crop,
) -> Painted {
    let uri = crate::paths::file_uri(path);
    app.loaded_uris.insert(uri.clone());
    let image = egui::Image::from_uri(uri);
    match image.load_for_size(ui.ctx(), cell.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            let [w, h] = [texture.size.x as u32, texture.size.y as u32];
            let uv = match crop {
                Crop::Middle => square_crop(w, h),
                Crop::Top => top_crop(w, h, cell.size()),
            };
            egui::Image::from_texture(texture)
                .uv(uv)
                .corner_radius(radius)
                .paint_at(ui, cell);
            Painted::Yes
        }
        Ok(egui::load::TexturePoll::Pending { .. }) => Painted::Loading,
        Err(_) => Painted::Broken,
    }
}

/// The texture coordinates of the middle square of a `w` x `h` picture.
pub(super) fn square_crop(w: u32, h: u32) -> Rect {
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

/// The texture coordinates of the top part of a `w` x `h` picture shaped like `cell`: a page
/// shows its title, not its middle.
pub(super) fn top_crop(w: u32, h: u32, cell: egui::Vec2) -> Rect {
    if w == 0 || h == 0 || cell.x <= 0.0 || cell.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let picture = w as f32 / h as f32;
    let wanted = cell.x / cell.y;
    if picture > wanted {
        // Wider than the cell: keep the middle columns.
        let part = wanted / picture;
        let left = (1.0 - part) / 2.0;
        Rect::from_min_max(pos2(left, 0.0), pos2(left + part, 1.0))
    } else {
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, picture / wanted))
    }
}

/// The lower-case extension of a file name, or "".
fn extension_of(name: &str) -> String {
    std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// "3 pages · PDF · 1.2 MB · 04/12/2026": what the docs list says under a file's name.
pub(super) fn doc_details(name: &str, size: u64, pages: u32, ts: i64) -> String {
    let extension = extension_of(name).to_ascii_uppercase();
    let pages = match pages {
        0 => String::new(),
        n => tn!("{n} page|{n} pages", n = n),
    };
    [
        pages,
        if extension.is_empty() {
            t!("File").to_owned()
        } else {
            extension
        },
        size_label(size),
        list_date(ts),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

/// A document's tile: the first page the sender's phone drew, else the first page of the
/// downloaded PDF, else a badge in the file type's color with its extension.
pub(super) fn doc_tile(app: &mut App, ui: &Ui, message: &Message, tile: Rect) {
    let Body::Document { name, thumb, .. } = &message.body else {
        return;
    };
    let name = crate::i18n::shown(name);
    let radius = CornerRadius::same(6);
    if let Some(bytes) = thumb {
        let uri = format!("bytes://doc-thumb/{}/{}.jpg", message.chat, message.id);
        app.loaded_uris.insert(uri.clone());
        let uv = picture_size(bytes).map_or(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            |(w, h)| top_crop(w, h, tile.size()),
        );
        ui.painter().rect_filled(tile, radius, Color32::WHITE);
        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
            .uv(uv)
            .corner_radius(radius)
            .show_loading_spinner(false)
            .paint_at(ui, tile);
        return;
    }
    let extension = extension_of(&name);
    if extension == "pdf" {
        let key = (message.chat.clone(), message.id.clone());
        let path = match app.media.get(&key) {
            Some(Media::Ready(path)) => Some(path.clone()),
            _ => app.thumbs.stored_file(&app.db, app.demo, message),
        };
        if let Some(path) = path
            && let Thumb::Ready(page) = app.thumbs.get(ui.ctx(), &path, Kind::FirstPage)
        {
            ui.painter().rect_filled(tile, radius, Color32::WHITE);
            if paint_file(app, ui, &page, tile, radius, Crop::Top) == Painted::Yes {
                return;
            }
        }
    }
    let color = type_color(&extension);
    ui.painter().rect_filled(tile, radius, color);
    let label: String = if extension.is_empty() {
        t!("FILE").to_owned()
    } else {
        extension.to_ascii_uppercase().chars().take(4).collect()
    };
    let mut size = if label.chars().count() > 3 {
        10.5
    } else {
        12.0
    };
    // A longer word for "FILE" shrinks to fit the tile.
    let room = tile.width() - 6.0;
    let wide = ui
        .painter()
        .layout_no_wrap(label.clone(), theme::bold(size), Color32::WHITE)
        .size()
        .x;
    if wide > room {
        size = (size * room / wide).max(7.0);
    }
    ui.painter().text(
        tile.center(),
        Align2::CENTER_CENTER,
        label,
        theme::bold(size),
        Color32::WHITE,
    );
}

fn docs(app: &mut App, ui: &mut Ui, list: &SharedList, actions: &mut Vec<Action>) {
    let months = months(&list.items);
    for (index, message) in list.items.iter().enumerate() {
        if let Some((_, label)) = months.iter().find(|(start, _)| *start == index) {
            month_header(ui, label);
        }
        let Body::Document {
            name, size, pages, ..
        } = &message.body
        else {
            continue;
        };
        let name = crate::i18n::shown(name);
        let name = name.as_ref();
        let width = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(width, 64.0), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, theme::HOVER);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let tile = Rect::from_center_size(
            pos2(rect.left() + SIDE + 20.0, rect.center().y),
            vec2(40.0, 44.0),
        );
        doc_tile(app, ui, message, tile);
        let left = tile.right() + 14.0;
        let right = rect.right() - SIDE;
        paint_text(
            ui,
            pos2(left, rect.center().y - 9.0),
            name,
            FontId::proportional(14.5),
            theme::BRIGHT,
            right - left,
        );
        paint_text(
            ui,
            pos2(left, rect.center().y + 11.0),
            &doc_details(name, *size, *pages, message.ts),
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
        crate::ui::chat::media_menu(app, &response, message);
    }
}

/// A link's tile: the preview picture the sender's phone made, else the domain's first letter.
/// Nothing is ever fetched from the address.
pub(super) fn link_tile(app: &mut App, ui: &Ui, message: &Message, url: &str, tile: Rect) {
    let radius = CornerRadius::same(6);
    if let Some(bytes) = message.link.as_ref().and_then(|l| l.thumb.clone()) {
        let uri = format!("bytes://link-thumb/{}/{}.jpg", message.chat, message.id);
        app.loaded_uris.insert(uri.clone());
        let uv = picture_size(&bytes).map_or(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            |(w, h)| square_crop(w, h),
        );
        ui.painter().rect_filled(tile, radius, theme::SELECTED);
        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
            .uv(uv)
            .corner_radius(radius)
            .show_loading_spinner(false)
            .paint_at(ui, tile);
        return;
    }
    ui.painter().rect_filled(tile, radius, theme::INPUT);
    let letter: String = link_domain(url)
        .chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect());
    ui.painter().text(
        tile.center(),
        Align2::CENTER_CENTER,
        letter,
        theme::bold(18.0),
        theme::LINK,
    );
}

/// The address a links-list item opens: the preview's, else the first one in the text.
pub(super) fn link_url(message: &Message) -> Option<String> {
    if let Some(link) = &message.link {
        return Some(link.url.clone());
    }
    let Body::Text(text) = &message.body else {
        return None;
    };
    // Links are only looked for in what people wrote.
    crate::markup::links(&crate::i18n::written(text))
        .into_iter()
        .next()
        .map(|(_, url)| url)
}

fn links(app: &mut App, ui: &mut Ui, list: &SharedList) {
    let months = months(&list.items);
    for (index, message) in list.items.iter().enumerate() {
        if let Some((_, label)) = months.iter().find(|(start, _)| *start == index) {
            month_header(ui, label);
        }
        let Some(url) = link_url(message) else {
            continue;
        };
        let text = match &message.body {
            Body::Text(text) => crate::i18n::shown(text),
            _ => std::borrow::Cow::Borrowed(""),
        };
        let title = message.link.as_ref().and_then(|l| l.title.clone());
        // The text's first line, unless it says no more than the address.
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .filter(|l| l.trim_end_matches('/') != url.trim_end_matches('/'))
            .unwrap_or("");
        let width = ui.available_width();
        let height = if line.is_empty() { 70.0 } else { 88.0 };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, theme::HOVER);
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let tile = Rect::from_min_size(
            pos2(rect.left() + SIDE, rect.top() + 12.0),
            vec2(46.0, 46.0),
        );
        link_tile(app, ui, message, &url, tile);
        let left = tile.right() + 14.0;
        let right = rect.right() - SIDE;
        let mut y = rect.top() + 20.0;
        let heading = title.as_deref().unwrap_or(url.as_str());
        paint_text(
            ui,
            pos2(left, y),
            heading,
            FontId::proportional(14.5),
            theme::BRIGHT,
            right - left,
        );
        y += 19.0;
        paint_text(
            ui,
            pos2(left, y),
            &link_domain(&url),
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
        let who = if message.from_me {
            t!("You").to_owned()
        } else {
            app.person_name(&message.sender)
        };
        paint_text(
            ui,
            pos2(left, y),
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
        if crate::ui::link_opened(&response) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
        crate::ui::chat::media_menu(app, &response, message);
    }
}

/// Draws the loading or empty note; returns whether there is a list to draw.
fn empty_or_loading(ui: &mut Ui, list: &SharedList, sorting: bool, tab: ProfileTab) -> bool {
    if !list.items.is_empty() {
        return true;
    }
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        let text = if !list.asked || list.busy || list.settling() {
            t!("Loading…").to_owned()
        } else if !list.query.is_empty() {
            t!("No results for “{query}”", query = list.typed.trim())
        } else if sorting {
            t!("Loading…").to_owned()
        } else {
            match tab {
                ProfileTab::Media => t!("No media yet"),
                ProfileTab::Docs => t!("No documents yet"),
                _ => t!("No links yet"),
            }
            .to_owned()
        };
        ui.set_max_width(ui.available_width() - 2.0 * SIDE);
        ui.add(egui::Label::new(RichText::new(text).color(theme::MUTED)).wrap());
    });
    false
}

/// The end of a list: when more items exist, a spinner that asks for them once it comes into
/// view.
fn list_end(ui: &mut Ui, list: &SharedList, tab: ProfileTab, actions: &mut Vec<Action>) {
    if list.more {
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
        if ui.is_rect_visible(rect) {
            egui::Spinner::new()
                .color(theme::MUTED)
                .paint_at(ui, Rect::from_center_size(rect.center(), vec2(20.0, 20.0)));
            if !list.busy {
                actions.push(Action::More(tab));
            }
        }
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
pub(super) fn list_date(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    match (Local::now().date_naive() - time.date_naive()).num_days() {
        0 => t!("Today").to_owned(),
        1 => t!("Yesterday").to_owned(),
        _ => time.format("%d/%m/%Y").to_string(),
    }
}

/// "last seen today at 14:05", "last seen yesterday at …" or "last seen 04/12/2026 at …": one
/// whole sentence per case, since languages put the words in other orders.
fn last_seen_line(ts: i64) -> String {
    use chrono::{Local, TimeZone};
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let clock = time.format("%H:%M").to_string();
    match (Local::now().date_naive() - time.date_naive()).num_days() {
        0 => t!("last seen today at {time}", time = clock),
        1 => t!("last seen yesterday at {time}", time = clock),
        _ => t!(
            "last seen {date} at {time}",
            date = time.format("%d/%m/%Y"),
            time = clock
        ),
    }
}
