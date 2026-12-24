//! The Channels section: the followed channels and suggestions on the left; "Discover
//! channels", "Explore channels" and "Create channel" on the right; and what an open channel
//! adds to the chat view (its info panel, its footer instead of the composer, reaction counts
//! and poll tallies under its updates).

use egui::{
    Align2, Color32, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, RichText, Sense, Stroke,
    TextEdit, Ui, UiBuilder, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::channels::{
    self, Channel, DESCRIPTION_MAX, Directory, Loading, NAME_MAX, Role, invite_code,
};
use crate::model::{Chat, Message};
use crate::theme::{self, glyph};
use crate::ui::{avatar, icon_button, list_time, paint_text, search_field};

/// Segoe Fluent Icons glyphs only this section uses.
const LINK: &str = "\u{E71B}";
const COPY: &str = "\u{E8C8}";

/// The reactions a channel update offers, as WhatsApp's quick row.
const QUICK: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

/// Content columns on the right side are at most this wide.
const COLUMN: f32 = 640.0;

// ---- Left pane --------------------------------------------------------------------------------

pub fn pane(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    dialogs(app, &ctx);
    let header = crate::ui::pane_header(ui, t!("Channels"));
    let plus = Rect::from_center_size(
        pos2(header.right() - 34.0, header.center().y),
        vec2(36.0, 36.0),
    );
    let mut plus_ui = ui.new_child(UiBuilder::new().max_rect(plus));
    let response = icon_button(
        &mut plus_ui,
        glyph::ADD,
        t!("Create or find channels"),
        36.0,
    );
    let mut popup = egui::Popup::menu(&response);
    if app.channels.menu {
        popup = popup.open_memory(egui::SetOpenCommand::Bool(true));
        app.channels.menu = false;
    }
    popup.show(|ui| {
        ui.set_min_width(220.0);
        ui.spacing_mut().button_padding = vec2(12.0, 8.0);
        if ui.button(t!("Create channel")).clicked() {
            app.create_channel_form(&ctx);
            ui.close();
        }
        if ui.button(t!("Find channels")).clicked() {
            app.explore_channels(&ctx, None);
            ui.close();
        }
    });

    ui.add_space(10.0);
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        search_field(
            ui,
            &mut app.channels.search,
            egui::Id::unique("channels-search"),
            t!("Search"),
            width - 24.0,
        );
    });
    ui.add_space(8.0);

    let query = app.channels.search.trim().to_lowercase();
    let link = invite_code(&app.channels.search);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            if link.is_some() {
                let typed = app.channels.search.trim().to_owned();
                if action_row(ui, LINK, t!("Open this channel link")) {
                    app.channels.search.clear();
                    app.explore_channels(&ctx, Some(typed));
                }
            }
            let mut followed: Vec<Channel> = app
                .channels
                .followed()
                .filter(|c| query.is_empty() || c.name.to_lowercase().contains(&query))
                .cloned()
                .collect();
            // Newest update first, as the phone lists them.
            let last = |app: &App, jid: &str| {
                app.chats
                    .iter()
                    .find(|c| c.id == jid)
                    .map_or(0, |c| c.last_ts)
            };
            followed.sort_by_key(|c| std::cmp::Reverse(last(app, &c.jid)));
            if followed.is_empty() && query.is_empty() {
                ui.add_space(4.0);
                note(
                    ui,
                    t!("Stay updated on topics that matter to you. Find channels to follow below."),
                );
            }
            for channel in &followed {
                let chat = app.chats.iter().find(|c| c.id == channel.jid).cloned();
                followed_row(app, ui, channel, chat.as_ref());
            }

            ui.add_space(16.0);
            heading(ui, t!("Find channels to follow"));
            let suggested: Vec<Channel> = app
                .channels
                .to_follow()
                .filter(|c| query.is_empty() || c.name.to_lowercase().contains(&query))
                .take(8)
                .cloned()
                .collect();
            match &app.channels.suggested_loading {
                Loading::Asked if suggested.is_empty() => note(ui, t!("Loading…")),
                Loading::Failed(_) if suggested.is_empty() => {
                    note(ui, t!("Suggestions could not be loaded."));
                }
                _ => {}
            }
            for channel in &suggested {
                suggestion_row(app, ui, channel);
            }
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                if ui.add(soft_pill(t!("Discover more"))).clicked() {
                    app.explore_channels(&ctx, None);
                }
                ui.add_space(4.0);
                if ui.add(soft_pill(t!("Create channel"))).clicked() {
                    app.create_channel_form(&ctx);
                }
            });
            ui.add_space(20.0);
        });
}

/// A followed channel's row: picture, name, last update and its time, unread count.
fn followed_row(app: &mut App, ui: &mut Ui, channel: &Channel, chat: Option<&Chat>) {
    let (full, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
    let selected = app.open.as_deref() == Some(channel.jid.as_str());
    if selected {
        ui.painter().rect_filled(full, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(full, 0.0, theme::HOVER);
    }
    let picture =
        Rect::from_center_size(pos2(full.left() + 38.0, full.center().y), vec2(48.0, 48.0));
    avatar(app, ui, picture, &channel.jid, &channel.name);
    let left = full.left() + 74.0;
    let right = full.right() - 16.0;
    let top_y = full.center().y - 11.0;
    let bottom_y = full.center().y + 12.0;
    let unread = chat.map_or(0, |c| c.unread);
    let time = chat.map(|c| list_time(c.last_ts)).unwrap_or_default();
    let time_color = if unread > 0 && !channel.muted {
        theme::ACCENT
    } else {
        theme::MUTED
    };
    let time_rect = ui.painter().text(
        pos2(right, top_y),
        Align2::RIGHT_CENTER,
        &time,
        FontId::proportional(12.0),
        time_color,
    );
    name_line(
        ui,
        pos2(left, top_y),
        channel,
        theme::bold(15.5),
        time_rect.left() - left - 8.0,
    );
    let mut x = right;
    if unread > 0 {
        let text = if unread > 999 {
            "999+".to_owned()
        } else {
            unread.to_string()
        };
        let width = 20.0f32.max(10.0 + 7.0 * text.len() as f32);
        let badge = Rect::from_center_size(pos2(x - width / 2.0, bottom_y), vec2(width, 20.0));
        let fill = if channel.muted {
            theme::FAINT
        } else {
            theme::ACCENT
        };
        ui.painter().rect_filled(badge, 10.0, fill);
        ui.painter().text(
            badge.center(),
            Align2::CENTER_CENTER,
            text,
            theme::bold(11.5),
            theme::CHAT,
        );
        x = badge.left() - 6.0;
    }
    if channel.muted {
        ui.painter().text(
            pos2(x, bottom_y),
            Align2::RIGHT_CENTER,
            glyph::MUTE,
            theme::icon(13.0),
            theme::FAINT,
        );
        x -= 20.0;
    }
    let preview = match chat.filter(|c| !c.preview.is_empty()) {
        Some(chat) => crate::markup::plain(&app.kept_text(&chat.preview)),
        None => channels::followers(channel.followers),
    };
    paint_text(
        ui,
        pos2(left, bottom_y),
        &preview,
        FontId::proportional(13.5),
        theme::MUTED,
        x - left - 6.0,
    );
    separator(ui, left..=full.right(), full.bottom());
    response.context_menu(|ui| channel_menu(app, ui, channel));
    if response.clicked() {
        let ctx = ui.ctx().clone();
        app.open_channel(&ctx, &channel.jid);
    }
}

/// Right-click on a followed channel: mute, info, unfollow.
fn channel_menu(app: &mut App, ui: &mut Ui, channel: &Channel) {
    ui.set_min_width(200.0);
    let mute = if channel.muted {
        t!("Unmute")
    } else {
        t!("Mute")
    };
    if ui.button(mute).clicked() {
        app.mute_channel(&channel.jid, !channel.muted);
        ui.close();
    }
    if ui.button(t!("Channel info")).clicked() {
        let ctx = ui.ctx().clone();
        app.open_channel(&ctx, &channel.jid);
        app.toggle_profile(&ctx);
        ui.close();
    }
    if channel.role != Role::Owner && ui.button(t!("Unfollow")).clicked() {
        app.channels.confirm_unfollow = Some(channel.clone());
        ui.close();
    }
}

/// A suggested channel: picture, name, followers and a "Follow" button.
fn suggestion_row(app: &mut App, ui: &mut Ui, channel: &Channel) {
    let (full, response) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(full, 0.0, theme::HOVER);
    }
    let picture =
        Rect::from_center_size(pos2(full.left() + 38.0, full.center().y), vec2(44.0, 44.0));
    avatar(app, ui, picture, &channel.jid, &channel.name);
    let left = full.left() + 74.0;
    let button = follow_button_rect(ui, full);
    name_line(
        ui,
        pos2(left, full.center().y - 10.0),
        channel,
        theme::bold(15.0),
        button.left() - left - 10.0,
    );
    paint_text(
        ui,
        pos2(left, full.center().y + 11.0),
        &channels::followers(channel.followers),
        FontId::proportional(13.0),
        theme::MUTED,
        button.left() - left - 10.0,
    );
    let on_button = follow_button(app, ui, channel, button);
    if response.clicked() && !on_button {
        let ctx = ui.ctx().clone();
        app.open_channel(&ctx, &channel.jid);
    }
}

fn follow_button_rect(ui: &Ui, row: Rect) -> Rect {
    let label = ui
        .painter()
        .layout_no_wrap(t!("Follow").to_owned(), theme::bold(13.5), theme::CHAT)
        .size()
        .x;
    let width = (label + 32.0).max(84.0);
    Rect::from_center_size(
        pos2(row.right() - 16.0 - width / 2.0, row.center().y),
        vec2(width, 32.0),
    )
}

/// The pill "Follow" button (a quiet check once followed); true while the pointer is on it.
fn follow_button(app: &mut App, ui: &mut Ui, channel: &Channel, rect: Rect) -> bool {
    let busy = app.channels.busy.contains(&channel.jid);
    let followed = app.channels.is_followed(&channel.jid);
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    let button = if followed {
        egui::Button::new(
            RichText::new(glyph::CHECK)
                .font(theme::icon(14.0))
                .color(theme::ACCENT),
        )
        .fill(theme::INPUT)
    } else {
        // While it works the button keeps its size and turns.
        let label = if busy { "" } else { t!("Follow") };
        egui::Button::new(
            RichText::new(label)
                .font(theme::bold(13.5))
                .color(theme::CHAT),
        )
        .fill(theme::ACCENT)
    };
    let response = child.add_sized(rect.size(), button.corner_radius(16.0));
    if busy && !followed {
        egui::Spinner::new().size(14.0).color(theme::CHAT).paint_at(
            &child,
            Rect::from_center_size(rect.center(), vec2(14.0, 14.0)),
        );
    }
    let response = if followed {
        response.on_hover_text(t!("Following"))
    } else {
        response
    };
    if response.clicked() && !busy && !followed {
        app.follow_channel(&channel.jid);
    }
    response.hovered() || response.clicked()
}

// ---- Right side -------------------------------------------------------------------------------

/// The right side while no channel is open: "Create channel", "Explore channels", or
/// "Discover channels" with both.
pub fn empty(app: &mut App, ui: &mut Ui) {
    if app.channels.create.is_some() {
        return create_view(app, ui);
    }
    if app.channels.explore.is_some() {
        return explore_view(app, ui);
    }
    let ctx = ui.ctx().clone();
    crate::ui::empty_pane(
        ui,
        glyph::CHANNELS,
        t!("Discover channels"),
        t!(
            "Entertainment, sports, news, lifestyle, people and more. Follow the channels that interest you."
        ),
    );
    let rect = ui.max_rect();
    let gap = 12.0;
    let sizes = [
        button_width(ui, t!("Create channel")),
        button_width(ui, t!("Explore channels")),
    ];
    let total = sizes[0] + sizes[1] + gap;
    let top = rect.center().y + 86.0;
    let mut x = rect.center().x - total / 2.0;
    let first = Rect::from_min_size(pos2(x, top), vec2(sizes[0], 36.0));
    x += sizes[0] + gap;
    let second = Rect::from_min_size(pos2(x, top), vec2(sizes[1], 36.0));
    if ui.put(first, soft_pill(t!("Create channel"))).clicked() {
        app.create_channel_form(&ctx);
    }
    if ui
        .put(second, accent_pill(t!("Explore channels")))
        .clicked()
    {
        app.explore_channels(&ctx, None);
    }
}

fn button_width(ui: &Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(14.0), theme::TEXT)
        .size()
        .x
        + 44.0
}

/// A bar at the top of the right side: a bare close button and a title; true when closed.
fn top_bar(ui: &mut Ui, title: &str) -> bool {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(UiBuilder::new().max_rect(button));
    let close = icon_button(&mut button_ui, glyph::CLOSE, t!("Close"), 34.0).clicked();
    paint_text(
        ui,
        pos2(bar.left() + 60.0, bar.center().y),
        title,
        theme::bold(16.5),
        theme::BRIGHT,
        width - 80.0,
    );
    close
}

/// A centred column at most [`COLUMN`] wide below the top bar.
fn column<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let full = ui.available_rect_before_wrap();
    let width = (full.width() - 48.0).clamp(200.0, COLUMN);
    let rect = Rect::from_min_size(
        pos2(full.center().x - width / 2.0, full.top()),
        vec2(width, full.height()),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    add(&mut child)
}

fn explore_view(app: &mut App, ui: &mut Ui) {
    if top_bar(ui, t!("Explore channels")) || escape(ui) {
        app.channels.explore = None;
        return;
    }
    column(ui, |ui| {
        ui.add_space(14.0);
        let Some(explore) = app.channels.explore.as_mut() else {
            return;
        };
        let width = ui.available_width();
        let before = explore.typed.clone();
        let response = search_field(
            ui,
            &mut explore.typed,
            egui::Id::unique("channels-explore-search"),
            t!("Search channels or paste a channel link"),
            width,
        );
        let now = std::time::Instant::now();
        if explore.typed != before {
            explore.search_due = Some(now + std::time::Duration::from_millis(500));
        }
        if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            explore.search_due = Some(now);
        }
        ui.add_space(12.0);
        let searching = !explore.query.is_empty();
        if !searching {
            let mut picked = None;
            ui.horizontal(|ui| {
                for view in Directory::ALL {
                    if chip(ui, view.label(), view == explore.view).clicked()
                        && view != explore.view
                    {
                        picked = Some(view);
                    }
                }
            });
            if let Some(view) = picked {
                explore.view = view;
                explore.search_due = Some(now);
            }
            ui.add_space(8.0);
        }
        let found = explore.found.clone();
        let found_loading = explore.found_loading.clone();
        let loading = explore.loading.clone();
        let results = explore.results.clone();
        let query = explore.query.clone();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                match (&found, &found_loading) {
                    (Some(channel), _) => {
                        heading_bare(ui, t!("Channel from the link"));
                        directory_row(app, ui, channel);
                        ui.add_space(10.0);
                    }
                    (None, Loading::Asked) => note_bare(ui, t!("Looking for the channel…")),
                    (None, Loading::Failed(_)) => {
                        note_bare(ui, t!("No channel was found for this link."));
                    }
                    _ => {}
                }
                if found.is_some() || found_loading != Loading::NotAsked {
                    return;
                }
                if searching {
                    heading_bare(ui, &t!("Results for \"{query}\"", query = query));
                }
                match &loading {
                    Loading::Asked => note_bare(ui, t!("Loading…")),
                    Loading::Failed(_) => {
                        note_bare(ui, t!("The channel directory could not be loaded."));
                        ui.add_space(6.0);
                        if ui.add(soft_pill(t!("Try again"))).clicked() {
                            app.explore_now();
                        }
                    }
                    Loading::Done if results.is_empty() => note_bare(ui, t!("No channels found")),
                    _ => {}
                }
                for channel in &results {
                    directory_row(app, ui, channel);
                }
                ui.add_space(16.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(t!(
                            "Have a channel link? Paste it in the search field to open the channel."
                        ))
                        .size(12.5)
                        .color(theme::FAINT),
                    )
                    .wrap(),
                );
                ui.add_space(20.0);
            });
    });
}

/// A directory channel: picture, name, followers and its description, a "Follow" button.
fn directory_row(app: &mut App, ui: &mut Ui, channel: &Channel) {
    let (full, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(full, 8.0, theme::HOVER);
    }
    let picture =
        Rect::from_center_size(pos2(full.left() + 34.0, full.center().y), vec2(48.0, 48.0));
    avatar(app, ui, picture, &channel.jid, &channel.name);
    let left = full.left() + 70.0;
    let button = follow_button_rect(ui, full);
    name_line(
        ui,
        pos2(left, full.center().y - 11.0),
        channel,
        theme::bold(15.0),
        button.left() - left - 12.0,
    );
    let mut line = channels::followers(channel.followers);
    if let Some(description) = channel.description.as_deref().filter(|d| !d.is_empty()) {
        let first = description.lines().next().unwrap_or_default();
        line = format!("{line} · {first}");
    }
    paint_text(
        ui,
        pos2(left, full.center().y + 12.0),
        &line,
        FontId::proportional(13.0),
        theme::MUTED,
        button.left() - left - 12.0,
    );
    separator(ui, left..=full.right(), full.bottom());
    let on_button = follow_button(app, ui, channel, button);
    if response.clicked() && !on_button {
        let ctx = ui.ctx().clone();
        app.open_channel(&ctx, &channel.jid);
    }
}

fn create_view(app: &mut App, ui: &mut Ui) {
    if top_bar(ui, t!("Create channel")) || escape(ui) {
        app.channels.create = None;
        return;
    }
    let mut send = false;
    column(ui, |ui| {
        let Some(form) = app.channels.create.as_mut() else {
            return;
        };
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.add_space(24.0);
                // The picture: a click picks a file.
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 124.0), Sense::hover());
                let circle = Rect::from_center_size(row.center(), vec2(120.0, 120.0));
                let response = ui
                    .interact(circle, egui::Id::unique("channel-picture"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                match &form.preview {
                    Some(bytes) => {
                        let uri = crate::ui::bytes_uri("channel-picture", bytes);
                        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
                            .corner_radius(60.0)
                            .show_loading_spinner(false)
                            .paint_at(ui, circle);
                    }
                    None => {
                        let fill = if response.hovered() {
                            theme::SELECTED
                        } else {
                            theme::INPUT
                        };
                        ui.painter().circle_filled(circle.center(), 60.0, fill);
                        ui.painter().text(
                            circle.center() - vec2(0.0, 10.0),
                            Align2::CENTER_CENTER,
                            glyph::CAMERA,
                            theme::icon(26.0),
                            theme::MUTED,
                        );
                        // Longer translations wrap to a second line inside the circle.
                        let mut job = egui::text::LayoutJob::simple(
                            t!("Add channel icon").to_owned(),
                            FontId::proportional(12.0),
                            theme::MUTED,
                            96.0,
                        );
                        job.halign = egui::Align::Center;
                        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
                        let top = pos2(circle.center().x, circle.center().y + 14.0);
                        let at = top - vec2(galley.rect.center().x, galley.rect.min.y);
                        ui.painter().galley(at, galley, theme::MUTED);
                    }
                }
                if response.clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter(t!("Pictures"), &["jpg", "jpeg", "png", "webp", "bmp"])
                        .pick_file()
                {
                    form.preview = std::fs::read(&path).ok().map(std::sync::Arc::from);
                    form.picture = Some(path);
                }
                if form.picture.is_some() {
                    ui.vertical_centered(|ui| {
                        let remove = egui::Button::new(
                            RichText::new(t!("Remove picture"))
                                .size(13.0)
                                .color(theme::MUTED),
                        )
                        .frame(false);
                        if ui.add(remove).clicked() {
                            form.picture = None;
                            form.preview = None;
                        }
                    });
                }
                ui.add_space(18.0);
                field_label(ui, t!("Channel name"), form.name.chars().count(), NAME_MAX);
                input(ui, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut form.name)
                            .char_limit(NAME_MAX)
                            .hint_text(t!("Channel name"))
                            .frame(Frame::NONE)
                            .desired_width(f32::INFINITY),
                    )
                });
                ui.add_space(14.0);
                field_label(
                    ui,
                    t!("Description (optional)"),
                    form.description.chars().count(),
                    DESCRIPTION_MAX,
                );
                input(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut form.description)
                            .char_limit(DESCRIPTION_MAX)
                            .hint_text(t!(
                                "Describe your channel. Include information to help people know if they want to follow it."
                            ))
                            .frame(Frame::NONE)
                            .desired_rows(4)
                            .desired_width(f32::INFINITY),
                    )
                });
                ui.add_space(12.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(t!(
                            "Anyone can find your channel, follow it and see its updates. Followers cannot see your phone number."
                        ))
                        .size(12.5)
                        .color(theme::FAINT),
                    )
                    .wrap(),
                );
                if let Some(error) = &form.error {
                    ui.add_space(10.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(t!(
                                "The channel could not be created: {error}",
                                error = error
                            ))
                            .size(13.0)
                            .color(theme::RED),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(18.0);
                let ready = form.can_send();
                let label = if form.sending {
                    t!("Creating…")
                } else {
                    t!("Create channel")
                };
                let go = egui::Button::new(RichText::new(label).size(14.0).color(if ready {
                    theme::CHAT
                } else {
                    theme::FAINT
                }))
                .fill(if ready { theme::ACCENT } else { theme::INPUT })
                .corner_radius(18.0);
                let width = button_width(ui, label).max(140.0);
                let (rect, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
                let mut child = ui.new_child(UiBuilder::new().max_rect(rect).layout(
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                ));
                if child.add_enabled(ready, go).clicked() {
                    send = true;
                }
                ui.add_space(24.0);
            });
    });
    if send {
        app.create_channel();
    }
}

fn field_label(ui: &mut Ui, label: &str, used: usize, max: usize) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(13.0).color(theme::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{used}/{max}"))
                    .size(12.0)
                    .color(theme::FAINT),
            );
        });
    });
    ui.add_space(4.0);
}

fn input<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

// ---- The open channel -------------------------------------------------------------------------

/// The header's second line: "Channel · 110K followers".
pub fn subtitle(app: &App, jid: &str) -> String {
    match app.channels.get(jid).filter(|c| c.followers > 0) {
        Some(channel) => format!(
            "{} · {}",
            t!("Channel"),
            channels::followers(channel.followers)
        ),
        None => t!("Channel").to_owned(),
    }
}

/// The open channel's footer instead of the composer: admins write updates (text only:
/// pictures and videos go from the phone), followers mute, others follow. False when the open
/// chat is not a channel.
pub fn footer(app: &mut App, ui: &mut Ui, chat_id: &str) -> bool {
    if !channels::is_channel(chat_id) {
        return false;
    }
    let channel = app.channels.get(chat_id).cloned().unwrap_or(Channel {
        jid: chat_id.to_owned(),
        ..Default::default()
    });
    if channel.role.can_post() {
        admin_composer(app, ui, chat_id);
        return true;
    }
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, 40.0),
        egui::Layout::top_down(egui::Align::Center),
        |ui| {
            ui.set_width(width);
            if channel.followed {
                let (icon, label) = if channel.muted {
                    (glyph::VOLUME, t!("Unmute"))
                } else {
                    (glyph::MUTE, t!("Mute"))
                };
                if icon_text_button(ui, icon, label).clicked() {
                    app.mute_channel(chat_id, !channel.muted);
                }
            } else {
                let busy = app.channels.busy.contains(chat_id);
                let label = if busy {
                    t!("Following…")
                } else {
                    t!("Follow")
                };
                let button = egui::Button::new(
                    RichText::new(label)
                        .font(theme::bold(14.0))
                        .color(theme::CHAT),
                )
                .fill(theme::ACCENT)
                .corner_radius(18.0)
                .min_size(vec2(160.0, 36.0));
                if ui.add(button).clicked() && !busy {
                    app.follow_channel(chat_id);
                }
            }
        },
    );
    true
}

/// An admin's text box for a new update.
fn admin_composer(app: &mut App, ui: &mut Ui, chat_id: &str) {
    app.pending.remove(chat_id);
    let mut send = false;
    ui.horizontal(|ui| {
        let width = ui.available_width() - 48.0;
        let focus = std::mem::take(&mut app.focus_composer);
        let draft = app.drafts.entry(chat_id.to_owned()).or_default();
        Frame::new()
            .fill(theme::INPUT)
            .corner_radius(10.0)
            .inner_margin(Margin::symmetric(12, 9))
            .show(ui, |ui| {
                ui.set_width(width - 24.0);
                let id = crate::ui::chat::composer_id(chat_id);
                // Enter sends, Shift+Enter starts a new line.
                let enter = ui.memory(|m| m.has_focus(id))
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
                let response = crate::ui::chat::growing_box(ui, chat_id, |ui| {
                    ui.add(
                        TextEdit::multiline(draft)
                            .id(id)
                            .hint_text(t!("Write an update"))
                            .frame(Frame::NONE)
                            .desired_rows(1)
                            .desired_width(f32::INFINITY),
                    )
                });
                if focus {
                    response.request_focus();
                }
                send |= enter;
            });
        let ready = app
            .drafts
            .get(chat_id)
            .is_some_and(|d| !d.trim().is_empty());
        let (rect, response) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::click());
        let color = if ready { theme::ACCENT } else { theme::FAINT };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            glyph::SEND,
            theme::icon(20.0),
            color,
        );
        if response.on_hover_text(t!("Send")).clicked() {
            send = true;
        }
    });
    ui.add_space(2.0);
    ui.label(
        RichText::new(t!(
            "Text updates are posted from here; photos and videos from your phone."
        ))
        .size(11.5)
        .color(theme::FAINT),
    );
    if send {
        app.send_draft();
    }
}

/// The channel info panel, on the open channel's right side.
pub fn info(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    let ctx = ui.ctx().clone();
    dialogs(app, &ctx);
    let channel = app.channels.get(&chat.id).cloned().unwrap_or(Channel {
        jid: chat.id.clone(),
        name: title.to_owned(),
        ..Default::default()
    });
    if top_bar(ui, t!("Channel info")) {
        app.profile = None;
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.add_space(22.0);
            let (row, _) = ui.allocate_exact_size(vec2(width, 124.0), Sense::hover());
            let picture = Rect::from_center_size(row.center(), vec2(120.0, 120.0));
            avatar(app, ui, picture, &channel.jid, title);
            ui.add_space(12.0);
            let (row, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
            let font = theme::bold(20.0);
            let galley = ui
                .painter()
                .layout_no_wrap(title.to_owned(), font.clone(), theme::BRIGHT);
            let badge = if channel.verified { 24.0 } else { 0.0 };
            let name_w = galley.size().x.min(width - 40.0 - badge);
            let start = row.center().x - (name_w + badge) / 2.0;
            let name = paint_text(
                ui,
                pos2(start, row.center().y),
                title,
                font,
                theme::BRIGHT,
                name_w + 1.0,
            );
            if channel.verified {
                verified(ui, pos2(name.right() + 6.0, row.center().y), 17.0);
            }
            ui.add_space(2.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(subtitle(app, &channel.jid))
                        .size(14.0)
                        .color(theme::MUTED),
                );
            });
            ui.add_space(16.0);
            actions(app, ui, &channel);
            ui.add_space(14.0);
            band(ui);
            padded(ui, |ui| {
                let description = channel.description.as_deref().filter(|d| !d.is_empty());
                match description {
                    Some(description) => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(description).size(14.5).color(theme::TEXT),
                            )
                            .wrap(),
                        );
                    }
                    None => {
                        ui.label(
                            RichText::new(t!("No description"))
                                .size(13.5)
                                .color(theme::FAINT),
                        );
                    }
                }
                if let Some(created) = channel.created.filter(|t| *t > 0) {
                    let date = chrono::TimeZone::timestamp_opt(&chrono::Local, created, 0)
                        .single()
                        .map(|t| t.format("%d/%m/%Y").to_string())
                        .unwrap_or_default();
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t!("Created {date}", date = date))
                            .size(13.0)
                            .color(theme::FAINT),
                    );
                }
            });
            if let Some(link) = channel.link() {
                band(ui);
                padded(ui, |ui| {
                    ui.label(
                        RichText::new(t!("Channel link"))
                            .size(13.5)
                            .color(theme::MUTED),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(LINK)
                                .font(theme::icon(14.0))
                                .color(theme::MUTED),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(&link).size(14.0).color(theme::LINK))
                                .truncate(),
                        );
                    });
                });
            }
            if channel.role.can_post() {
                band(ui);
                padded(ui, |ui| {
                    let line = if channel.role == Role::Owner {
                        t!("You own this channel.")
                    } else {
                        t!("You are an admin of this channel.")
                    };
                    ui.label(RichText::new(line).size(13.5).color(theme::MUTED));
                });
            }
            if channel.followed && channel.role != Role::Owner {
                band(ui);
                padded(ui, |ui| {
                    let unfollow = egui::Button::new(
                        RichText::new(t!("Unfollow channel"))
                            .size(14.5)
                            .color(theme::RED),
                    )
                    .frame(false);
                    if ui.add(unfollow).clicked() {
                        app.channels.confirm_unfollow = Some(channel.clone());
                    }
                });
            }
            ui.add_space(20.0);
        });
}

/// What the info panel's round buttons do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Action {
    Unfollow,
    Mute,
    Follow,
    CopyLink,
}

/// Follow or following, mute, copy the link: round icons with a word under each.
fn actions(app: &mut App, ui: &mut Ui, channel: &Channel) {
    let mut items: Vec<(&str, &str, Action)> = Vec::new();
    if channel.followed {
        items.push((glyph::CHECK, t!("Following"), Action::Unfollow));
        items.push(if channel.muted {
            (glyph::VOLUME, t!("Unmute"), Action::Mute)
        } else {
            (glyph::MUTE, t!("Mute"), Action::Mute)
        });
    } else {
        let busy = app.channels.busy.contains(&channel.jid);
        let label = if busy {
            t!("Following…")
        } else {
            t!("Follow")
        };
        items.push((glyph::ADD, label, Action::Follow));
    }
    if channel.link().is_some() {
        items.push((COPY, t!("Copy link"), Action::CopyLink));
    }
    let width = ui.available_width();
    let step = 96.0;
    let (row, _) = ui.allocate_exact_size(vec2(width, 70.0), Sense::hover());
    let mut x = row.center().x - step * items.len() as f32 / 2.0;
    for (icon, label, action) in items {
        let cell = Rect::from_min_size(pos2(x, row.top()), vec2(step, 70.0));
        x += step;
        let response = ui.interact(
            cell,
            egui::Id::unique(("channel-action", action)),
            Sense::click(),
        );
        let circle = pos2(cell.center().x, cell.top() + 20.0);
        let fill = if response.hovered() {
            theme::SELECTED
        } else {
            theme::INPUT
        };
        ui.painter().circle_filled(circle, 20.0, fill);
        let accent = matches!(action, Action::Follow | Action::Unfollow);
        ui.painter().text(
            circle,
            Align2::CENTER_CENTER,
            icon,
            theme::icon(16.0),
            if accent { theme::ACCENT } else { theme::TEXT },
        );
        paint_centered(
            ui,
            pos2(cell.center().x, cell.top() + 56.0),
            label,
            FontId::proportional(12.5),
            theme::MUTED,
            step - 8.0,
        );
        if !response.clicked() {
            continue;
        }
        match action {
            Action::Unfollow if channel.role != Role::Owner => {
                app.channels.confirm_unfollow = Some(channel.clone());
            }
            Action::Unfollow => {}
            Action::Mute => app.mute_channel(&channel.jid, !channel.muted),
            Action::Follow => app.follow_channel(&channel.jid),
            Action::CopyLink => {
                if let Some(link) = channel.link() {
                    ui.ctx().copy_text(link);
                    app.notify(t!("Link copied"));
                }
            }
        }
    }
}

/// The reaction row of an update's menu; false when the message is not a channel update.
pub fn reaction_row(app: &mut App, ui: &mut Ui, m: &Message) -> bool {
    if !channels::is_channel(&m.chat) {
        return false;
    }
    if !app.channels.is_followed(&m.chat) {
        ui.label(
            RichText::new(t!("Follow the channel to react"))
                .size(12.5)
                .color(theme::FAINT),
        );
        ui.separator();
        return true;
    }
    let mine = app.channels.counts.get(&m.id).and_then(|c| c.mine.clone());
    ui.horizontal(|ui| {
        for emoji in QUICK {
            let selected = mine.as_deref() == Some(emoji);
            let button = egui::Button::new(RichText::new(emoji).size(18.0))
                .selected(selected)
                .frame(selected);
            if ui.add(button).clicked() {
                let emoji = if selected { "" } else { emoji };
                app.react_in_channel(&m.chat, &m.id, emoji);
                ui.close();
            }
        }
    });
    ui.separator();
    true
}

/// Whether an update has reaction counts to show under it.
pub fn has_counts(app: &App, m: &Message) -> bool {
    channels::is_channel(&m.chat)
        && app
            .channels
            .counts
            .get(&m.id)
            .is_some_and(|c| c.total() > 0)
}

/// The reaction counts under a channel update ("👍❤️😂 1.2K"); false when it is not one.
pub fn counts_pill(app: &App, ui: &Ui, m: &Message, bubble: Rect, outgoing: bool) -> bool {
    if !channels::is_channel(&m.chat) {
        return false;
    }
    let Some(counts) = app.channels.counts.get(&m.id).filter(|c| c.total() > 0) else {
        return true;
    };
    let emojis: String = counts
        .reactions
        .iter()
        .take(3)
        .map(|(e, _)| e.as_str())
        .collect();
    let text = format!("{emojis} {}", channels::compact(counts.total()));
    let galley = ui
        .painter()
        .layout_no_wrap(text, FontId::proportional(13.0), theme::TEXT);
    let size = galley.size() + vec2(14.0, 6.0);
    let x = if outgoing {
        bubble.right() - size.x - 10.0
    } else {
        bubble.left() + 10.0
    };
    let pill = Rect::from_min_size(pos2(x, bubble.bottom() - 4.0), size);
    let fill = if counts.mine.is_some() {
        theme::SELECTED
    } else {
        theme::BAR
    };
    ui.painter().rect(
        pill,
        11.0,
        fill,
        Stroke::new(2.0, theme::CHAT),
        egui::StrokeKind::Outside,
    );
    ui.painter()
        .galley(pill.min + vec2(7.0, 3.0), galley, theme::TEXT);
    let hover = ui.interact(
        pill,
        egui::Id::unique(("channel-reactions", &m.chat, &m.id)),
        Sense::hover(),
    );
    hover.on_hover_ui(|ui| {
        for (emoji, count) in &counts.reactions {
            ui.label(format!("{emoji}  {}", channels::compact(*count)));
        }
    });
    true
}

/// A poll option's votes in a channel update (" · 7 votes"), or nothing.
pub fn poll_votes(app: &App, m: &Message, option: &str) -> String {
    if !channels::is_channel(&m.chat) {
        return String::new();
    }
    match app
        .channels
        .counts
        .get(&m.id)
        .and_then(|c| c.votes_for(option))
    {
        Some(votes) => format!(" · {}", tn!("{n} vote|{n} votes", n = votes)),
        None => String::new(),
    }
}

/// Keeps the section in step each frame (see [`App::channels_tick`]).
pub fn follow_section(app: &mut App, ctx: &egui::Context) {
    app.channels_tick(ctx);
}

/// The rail's Channels button carries a dot while followed channels have unseen updates.
pub fn has_news(app: &App) -> bool {
    app.channels_have_news()
}

// ---- Dialogs ----------------------------------------------------------------------------------

fn dialogs(app: &mut App, ctx: &egui::Context) {
    let Some(channel) = app.channels.confirm_unfollow.clone() else {
        return;
    };
    egui::Area::new(egui::Id::unique("channel-unfollow-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    egui::Area::new(egui::Id::unique("channel-unfollow"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(12.0)
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(t!("Unfollow {name}?", name = channel.name))
                                .font(theme::bold(18.0))
                                .color(theme::BRIGHT),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(t!(
                                "You will stop getting its updates. You can follow it again at any time."
                            ))
                            .color(theme::TEXT),
                        )
                        .wrap(),
                    );
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let go =
                            egui::Button::new(RichText::new(t!("Unfollow")).color(Color32::WHITE))
                                .fill(theme::RED)
                                .corner_radius(16.0)
                                .min_size(vec2(96.0, 32.0));
                        if ui.add(go).clicked() {
                            app.channels.confirm_unfollow = None;
                            app.unfollow_channel(&channel.jid);
                        }
                        let cancel = egui::Button::new(t!("Cancel"))
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            app.channels.confirm_unfollow = None;
                        }
                    });
                });
        });
}

// ---- Small pieces -----------------------------------------------------------------------------

/// The name, cut to fit, with the verified badge after it.
fn name_line(ui: &Ui, pos: Pos2, channel: &Channel, font: FontId, max_width: f32) {
    let badge = if channel.verified { 20.0 } else { 0.0 };
    let name = if channel.name.is_empty() {
        t!("Channel")
    } else {
        channel.name.as_str()
    };
    let rect = paint_text(ui, pos, name, font, theme::BRIGHT, max_width - badge);
    if channel.verified {
        verified(ui, pos2(rect.right() + 5.0, pos.y), 15.0);
    }
}

/// WhatsApp's verified badge: a check on a green disc, `size` across, its left at `left`.
fn verified(ui: &Ui, left: Pos2, size: f32) {
    let center = pos2(left.x + size / 2.0, left.y);
    ui.painter()
        .circle_filled(center, size / 2.0, theme::ACCENT);
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph::CHECK,
        theme::icon(size * 0.58),
        theme::CHAT,
    );
}

/// Text cut to `max_width`, centred on `center`.
fn paint_centered(ui: &Ui, center: Pos2, text: &str, font: FontId, color: Color32, max_width: f32) {
    let width = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), color)
        .size()
        .x
        .min(max_width);
    paint_text(
        ui,
        pos2(center.x - width / 2.0, center.y),
        text,
        font,
        color,
        max_width,
    );
}

fn separator(ui: &Ui, x: std::ops::RangeInclusive<f32>, bottom: f32) {
    ui.painter().hline(
        x,
        bottom - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
}

fn heading(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(20.0);
        ui.label(RichText::new(text).size(13.5).color(theme::ACCENT));
    });
    ui.add_space(4.0);
}

fn heading_bare(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(theme::ACCENT));
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(20.0);
        ui.set_max_width(ui.available_width() - 20.0);
        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::MUTED)).wrap());
    });
    ui.add_space(6.0);
}

fn note_bare(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.5).color(theme::MUTED)).wrap());
    ui.add_space(6.0);
}

/// A row with an icon and a line; true when clicked.
fn action_row(ui: &mut Ui, icon: &str, text: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 52.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    ui.painter().text(
        pos2(rect.left() + 38.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(18.0),
        theme::ACCENT,
    );
    paint_text(
        ui,
        pos2(rect.left() + 74.0, rect.center().y),
        text,
        FontId::proportional(15.0),
        theme::BRIGHT,
        rect.width() - 90.0,
    );
    response.clicked()
}

fn chip(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let (fill, color) = if selected {
        (theme::ACCENT.gamma_multiply(0.22), theme::ACCENT)
    } else {
        (theme::INPUT, theme::MUTED)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(13.5).color(color))
            .fill(fill)
            .stroke(Stroke::NONE)
            .corner_radius(16.0)
            .min_size(vec2(0.0, 30.0)),
    )
}

/// A quiet pill button: accent text on the input colour.
fn soft_pill(label: &str) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(label.to_owned())
            .size(14.0)
            .color(theme::ACCENT),
    )
    .fill(theme::INPUT)
    .stroke(Stroke::NONE)
    .corner_radius(18.0)
    .min_size(vec2(0.0, 36.0))
}

fn accent_pill(label: &str) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(label.to_owned())
            .size(14.0)
            .color(theme::CHAT),
    )
    .fill(theme::ACCENT)
    .stroke(Stroke::NONE)
    .corner_radius(18.0)
    .min_size(vec2(0.0, 36.0))
}

/// The info panel's dark band between parts, as the contact info's.
fn band(ui: &mut Ui) {
    let width = ui.available_width();
    let (band, _) = ui.allocate_exact_size(vec2(width, 8.0), Sense::hover());
    ui.painter().rect_filled(band, 0.0, theme::CHAT);
}

fn padded(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    Frame::new()
        .inner_margin(Margin {
            left: 24,
            right: 24,
            top: 14,
            bottom: 14,
        })
        .show(ui, |ui| {
            ui.set_width(width - 48.0);
            add(ui);
        });
}

/// An icon and a word in the accent colour, with no frame: the footer's "Mute".
fn icon_text_button(ui: &mut Ui, icon: &str, label: &str) -> egui::Response {
    let text =
        ui.painter()
            .layout_no_wrap(label.to_owned(), FontId::proportional(14.0), theme::ACCENT);
    let size = vec2(text.size().x + 48.0, 36.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 18.0, theme::HOVER);
    }
    let left = rect.left() + 16.0;
    ui.painter().text(
        pos2(left + 7.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(15.0),
        theme::ACCENT,
    );
    ui.painter().galley(
        pos2(left + 22.0, rect.center().y - text.size().y / 2.0),
        text,
        theme::ACCENT,
    );
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn escape(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Escape)) && !ui.ctx().egui_wants_keyboard_input()
}
