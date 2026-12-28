//! The navigation rail at the window's left edge, as the official desktop app has it: the
//! sections on top (chats, calls, status, channels, communities, then archived chats and the
//! business tools), the media of every chat, the settings and our own picture at the bottom.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Filter, Section};
use crate::paths;
use crate::theme::{self, glyph};

pub const WIDTH: f32 = 64.0;

/// What a rail button shows.
enum Icon {
    Glyph(&'static str),
    /// The status ring (`crate::ui::status::mark`).
    Status,
    /// Our own picture.
    Me,
}

/// What a rail button carries at its top right.
enum Badge {
    None,
    /// A number (99+ past 99).
    Count(u32),
    /// Something new, uncounted.
    Dot,
}

/// Opens `section`: the status pane and the profile page keep their own state, the archived
/// chats are the chat list's archived filter.
pub fn go(app: &mut App, section: Section) {
    app.starred.view = None;
    match section {
        Section::Status => app.open_status_pane(),
        Section::Profile => {
            app.close_status_pane();
            if app.my_profile.is_none() {
                app.open_my_profile();
            }
        }
        _ => {
            app.close_status_pane();
            app.my_profile = None;
        }
    }
    if section == Section::Archived {
        app.filter = Filter::Archived;
    } else if app.section == Section::Archived {
        app.filter = Filter::All;
    }
    app.section = section;
}

/// Keeps `app.section` in step with the panes other places open or close (a chat's status ring
/// opens the status pane, the chat list's header the profile page, their back buttons close
/// them).
pub fn sync(app: &mut App) {
    if app.statuses.pane {
        app.section = Section::Status;
    } else if app.section == Section::Status {
        app.section = Section::Chats;
    }
    if app.my_profile.is_some() {
        app.section = Section::Profile;
    } else if app.section == Section::Profile {
        app.section = Section::Chats;
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    sync(app);
    crate::calls::refresh(app);
    crate::ui::channels::follow_section(app, ui.ctx());
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );
    let now = paths::now_secs();
    // Chats with unread messages, as the official app counts them on its Chats button; muted
    // ones stay quiet here as they do on the taskbar.
    let unread_chats = app
        .chats
        .iter()
        .filter(|c| {
            !c.archived && c.unread > 0 && !c.is_muted(now) && !crate::channels::is_channel(&c.id)
        })
        .count() as u32;
    let unread_archived = app
        .chats
        .iter()
        .filter(|c| c.archived && c.unread > 0)
        .count() as u32;
    let new_statuses = crate::status::has_unviewed(&app.statuses.updates, now);
    let x = full.center().x;
    let step = 48.0;
    let mut y = full.top() + 32.0;
    let top = [
        (
            Section::Chats,
            Icon::Glyph(glyph::CHATS),
            t!("Chats"),
            count(unread_chats),
        ),
        (
            Section::Calls,
            Icon::Glyph(glyph::PHONE),
            t!("Calls"),
            count(app.calls.unseen),
        ),
        (
            Section::Status,
            Icon::Status,
            t!("Status"),
            if new_statuses {
                Badge::Dot
            } else {
                Badge::None
            },
        ),
        (
            Section::Channels,
            Icon::Glyph(glyph::CHANNELS),
            t!("Channels"),
            if crate::ui::channels::has_news(app) {
                Badge::Dot
            } else {
                Badge::None
            },
        ),
        (
            Section::Communities,
            Icon::Glyph(glyph::PEOPLE),
            t!("Communities"),
            Badge::None,
        ),
    ];
    for (section, icon, label, badge) in top {
        button(app, ui, pos2(x, y), section, icon, label, badge);
        y += step;
    }
    // A faint line between the sections and the rest, as the official app has it.
    ui.painter().hline(
        (x - 16.0)..=(x + 16.0),
        y - step / 2.0 + 2.0,
        Stroke::new(1.0, theme::LINE),
    );
    y += 6.0;
    let middle = [
        (
            Section::Archived,
            Icon::Glyph(glyph::ARCHIVE),
            t!("Archived"),
            count(unread_archived),
        ),
        (
            Section::Business,
            Icon::Glyph(glyph::BUSINESS),
            t!("Business tools"),
            Badge::None,
        ),
    ];
    for (section, icon, label, badge) in middle {
        // Business tools only for a business account (`crate::business`).
        if section == Section::Business && !app.business.shown() {
            continue;
        }
        button(app, ui, pos2(x, y), section, icon, label, badge);
        y += step;
    }
    let mut y = full.bottom() - 32.0;
    let bottom = [
        (Section::Profile, Icon::Me, t!("Profile"), Badge::None),
        (
            Section::Settings,
            Icon::Glyph(glyph::SETTINGS),
            t!("Settings"),
            Badge::None,
        ),
        (
            Section::Media,
            Icon::Glyph(glyph::GALLERY),
            t!("Media"),
            Badge::None,
        ),
    ];
    for (section, icon, label, badge) in bottom {
        button(app, ui, pos2(x, y), section, icon, label, badge);
        y -= step;
    }
}

fn count(n: u32) -> Badge {
    if n == 0 { Badge::None } else { Badge::Count(n) }
}

fn button(
    app: &mut App,
    ui: &mut Ui,
    center: Pos2,
    section: Section,
    icon: Icon,
    label: &str,
    badge: Badge,
) {
    let rect = Rect::from_center_size(center, vec2(40.0, 40.0));
    let response = ui
        .interact(
            rect,
            egui::Id::unique(("rail", section as u8)),
            Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label);
    let selected = app.section == section;
    if selected {
        ui.painter().circle_filled(center, 20.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().circle_filled(center, 20.0, theme::HOVER);
    }
    let color = if selected || response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    match icon {
        Icon::Glyph(glyph) => {
            ui.painter().text(
                center,
                Align2::CENTER_CENTER,
                glyph,
                theme::icon(19.0),
                color,
            );
        }
        Icon::Status => crate::ui::status::mark(ui.painter(), center, color),
        Icon::Me => {
            let me = app.me.clone().unwrap_or_default();
            let name = app.my_name.clone();
            crate::ui::avatar(
                app,
                ui,
                Rect::from_center_size(center, vec2(30.0, 30.0)),
                &me,
                &name,
            );
            if selected {
                ui.painter()
                    .circle_stroke(center, 17.0, Stroke::new(1.5, theme::ACCENT));
            }
        }
    }
    match badge {
        Badge::None => {}
        Badge::Dot => {
            let dot = center + vec2(11.0, -11.0);
            ui.painter().circle_filled(dot, 5.0, theme::BAR);
            ui.painter().circle_filled(dot, 3.6, theme::ACCENT);
        }
        Badge::Count(n) => {
            let text = if n > 99 {
                "99+".to_owned()
            } else {
                n.to_string()
            };
            let galley = ui.painter().layout_no_wrap(
                text,
                theme::bold(10.5),
                Color32::from_rgb(0x0b, 0x14, 0x1a),
            );
            let size = vec2(galley.size().x.max(galley.size().y) + 8.0, 17.0);
            let pill = Rect::from_center_size(center + vec2(12.0, -12.0), size);
            ui.painter().rect_filled(pill.expand(1.5), 9.0, theme::BAR);
            ui.painter().rect_filled(pill, 8.5, theme::ACCENT);
            let galley_size = galley.size();
            ui.painter().galley(
                pill.center() - galley_size / 2.0,
                galley,
                Color32::from_rgb(0x0b, 0x14, 0x1a),
            );
        }
    }
    if response.clicked() {
        go(app, section);
    }
}
