//! The business profile page: cover photo, profile photo, name, description, category,
//! address with a map link, business hours, email and websites. Edits stay on the page until
//! Save sends the fields that changed; the photos change at once, when asked.

use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::business::{
    ADDRESS_LIMIT, DESCRIPTION_LIMIT, Day, DayMode, EMAIL_LIMIT, Profile, WEBSITE_LIMIT,
    always_open, day_name, day_summary, is_always_open, map_url, parse_time, time_label,
    website_url,
};
use crate::session::{Command, ProfileEdit};
use crate::theme::{self, glyph};
use crate::ui::business::{
    Bar, bar, column, field, label, link, middle, note, picture, primary, secondary,
};

const COVER_HEIGHT: f32 = 190.0;
const PHOTO: f32 = 104.0;
/// The most opening ranges a day takes here.
const RANGES: usize = 3;

/// What a click on the page asks for, done once drawing let go of the page.
enum Action {
    PickCover,
    RemoveCover,
    PickPhoto,
    RemovePhoto,
    Save,
    Discard,
    Retry,
    Open(String),
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let busy = app.business.saving;
    if bar(ui, t!("Business profile"), false, busy) == Bar::Close {
        app.business.page = None;
        return;
    }
    let Some(read) = app.business.profile.clone() else {
        match app.business.profile_error.clone() {
            Some(error) => {
                middle(
                    ui,
                    false,
                    &t!(
                        "Could not load your business profile: {error}",
                        error = error
                    ),
                );
                ui.add_space(14.0);
                ui.vertical_centered(|ui| {
                    if secondary(ui, t!("Try again")).clicked() {
                        app.reload_business_profile();
                    }
                });
            }
            None => middle(ui, true, t!("Loading…")),
        }
        return;
    };
    let mut actions = Vec::new();
    egui::ScrollArea::vertical()
        .id_salt("business-profile")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(22.0);
            column(ui, |ui| {
                photos(app, ui, &read, &mut actions);
                ui.add_space(26.0);
                fields(app, ui, &read, &mut actions);
                ui.add_space(30.0);
            });
        });
    for action in actions {
        match action {
            Action::PickCover => app.pick_cover_photo(),
            Action::RemoveCover => app.remove_cover_photo(),
            Action::PickPhoto => change_photo(app),
            Action::RemovePhoto => app.send(Command::EditProfile(ProfileEdit::RemovePicture)),
            Action::Save => app.save_business_profile(),
            Action::Discard => {
                app.business.draft = read.clone();
                app.business.time_fields.clear();
                app.business.editing_hours = false;
            }
            Action::Retry => app.reload_business_profile(),
            Action::Open(url) => ui.ctx().open_url(egui::OpenUrl::new_tab(url)),
        }
    }
}

/// The profile photo is the account's own: it changes as on the profile page.
fn change_photo(app: &mut App) {
    let picked = rfd::FileDialog::new()
        .set_title(t!("Profile photo"))
        .add_filter(
            t!("Pictures"),
            &["jpg", "jpeg", "png", "webp", "gif", "bmp"],
        )
        .pick_file();
    if let Some(path) = picked {
        app.send(Command::EditProfile(ProfileEdit::Picture(path)));
    }
}

/// The cover photo across the top, the profile photo over its lower left corner, and the
/// business's name beside it.
fn photos(app: &mut App, ui: &mut Ui, read: &Profile, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    let (cover, _) = ui.allocate_exact_size(vec2(width, COVER_HEIGHT), Sense::hover());
    let response = ui
        .interact(cover, egui::Id::unique("business-cover"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let mut drawn = false;
    if let Some(bytes) = read.cover.clone() {
        let uri = crate::ui::bytes_uri("business-cover", &bytes);
        drawn = picture(app, ui, cover, uri, bytes, 12.0);
    }
    if !drawn {
        ui.painter().rect_filled(cover, 12.0, theme::INPUT);
    }
    let saving = app.business.saving;
    if !drawn || response.hovered() {
        if drawn {
            ui.painter()
                .rect_filled(cover, 12.0, Color32::from_black_alpha(120));
        }
        ui.painter().text(
            cover.center() - vec2(0.0, 12.0),
            Align2::CENTER_CENTER,
            glyph::CAMERA,
            theme::icon(22.0),
            theme::BRIGHT,
        );
        ui.painter().text(
            cover.center() + vec2(0.0, 16.0),
            Align2::CENTER_CENTER,
            if drawn || read.cover_id.is_some() {
                t!("Change cover photo")
            } else {
                t!("Add cover photo")
            },
            FontId::proportional(13.5),
            theme::BRIGHT,
        );
    }
    if !saving {
        if read.cover_id.is_some() {
            egui::Popup::menu(&response).show(|ui| {
                if ui.button(t!("Change cover photo")).clicked() {
                    actions.push(Action::PickCover);
                }
                if ui.button(t!("Remove cover photo")).clicked() {
                    actions.push(Action::RemoveCover);
                }
            });
        } else if response.clicked() {
            actions.push(Action::PickCover);
        }
    }
    // The profile photo, ringed in the page's colour so it parts from the cover.
    let center = pos2(cover.left() + 24.0 + PHOTO / 2.0, cover.bottom());
    ui.painter()
        .circle_filled(center, PHOTO / 2.0 + 4.0, theme::CHAT);
    let photo = Rect::from_center_size(center, vec2(PHOTO, PHOTO));
    let me = app.me.clone().unwrap_or_default();
    let name = if read.name.is_empty() {
        app.my_name.clone()
    } else {
        read.name.clone()
    };
    crate::ui::avatar(app, ui, photo, &me, &name);
    let photo_response = ui
        .interact(photo, egui::Id::unique("business-photo"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if photo_response.hovered() {
        ui.painter()
            .circle_filled(center, PHOTO / 2.0, Color32::from_black_alpha(140));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            glyph::CAMERA,
            theme::icon(20.0),
            theme::BRIGHT,
        );
    }
    egui::Popup::menu(&photo_response).show(|ui| {
        if ui.button(t!("Change profile photo")).clicked() {
            actions.push(Action::PickPhoto);
        }
        if ui.button(t!("Remove profile photo")).clicked() {
            actions.push(Action::RemovePhoto);
        }
    });
    // The name, beside the photo, under the cover.
    let (below, _) = ui.allocate_exact_size(vec2(width, PHOTO / 2.0 + 8.0), Sense::hover());
    let left = photo.right() + 18.0;
    crate::ui::paint_text(
        ui,
        pos2(left, below.top() + 22.0),
        &name,
        theme::bold(21.0),
        theme::BRIGHT,
        below.right() - left,
    );
    crate::ui::paint_text(
        ui,
        pos2(left, below.top() + 46.0),
        t!("Your business name changes on your phone"),
        FontId::proportional(12.5),
        theme::FAINT,
        below.right() - left,
    );
}

fn fields(app: &mut App, ui: &mut Ui, read: &Profile, actions: &mut Vec<Action>) {
    let business = &mut app.business;
    let draft = &mut business.draft;
    label(ui, t!("Description"));
    field(
        ui,
        "description",
        &mut draft.description,
        DESCRIPTION_LIMIT,
        t!("Tell customers about your business"),
        true,
    );
    ui.add_space(14.0);

    label(ui, t!("Category"));
    let categories = if read.categories.is_empty() {
        t!("No category").to_owned()
    } else {
        read.categories.join(", ")
    };
    ui.label(RichText::new(categories).size(15.0).color(theme::BRIGHT));
    ui.add_space(2.0);
    note(ui, t!("Categories change on your phone."));
    ui.add_space(18.0);

    label(ui, t!("Address"));
    field(
        ui,
        "address",
        &mut draft.address,
        ADDRESS_LIMIT,
        t!("Business address"),
        false,
    );
    if let Some(url) = map_url(draft) {
        if crate::ui::link_opened(&link(ui, glyph::MAP_PIN, t!("Open in map"))) {
            actions.push(Action::Open(url));
        }
        ui.add_space(4.0);
    }
    note(
        ui,
        t!(
            "The service area and the location notes change on your phone: this app cannot read them yet."
        ),
    );
    ui.add_space(18.0);

    if std::mem::take(&mut business.show_hours) {
        ui.scroll_to_cursor(Some(egui::Align::TOP));
    }
    label(ui, t!("Business hours"));
    hours(
        ui,
        draft,
        &mut business.editing_hours,
        &mut business.time_fields,
    );
    ui.add_space(18.0);

    label(ui, t!("Email"));
    field(
        ui,
        "email",
        &mut draft.email,
        EMAIL_LIMIT,
        t!("Email address"),
        false,
    );
    ui.add_space(14.0);

    label(ui, t!("Websites"));
    while draft.websites.len() < 2 {
        draft.websites.push(String::new());
    }
    for (index, site) in draft.websites.iter_mut().enumerate().take(2) {
        ui.horizontal(|ui| {
            let room = ui.available_width() - 34.0;
            ui.vertical(|ui| {
                ui.set_width(room);
                field(
                    ui,
                    ("website", index),
                    site,
                    WEBSITE_LIMIT,
                    if index == 0 {
                        t!("Website")
                    } else {
                        t!("Another website")
                    },
                    false,
                );
            });
            if !site.trim().is_empty()
                && crate::ui::link_opened(&crate::ui::icon_button(
                    ui,
                    glyph::OPEN_OUTSIDE,
                    t!("Open in your browser"),
                    28.0,
                ))
            {
                actions.push(Action::Open(website_url(site)));
            }
        });
    }
    ui.add_space(22.0);

    let changed = business.profile_changed();
    let saving = business.saving;
    ui.horizontal(|ui| {
        if primary(ui, t!("Save"), changed && !saving).clicked() {
            actions.push(Action::Save);
        }
        if changed && !saving && secondary(ui, t!("Discard changes")).clicked() {
            actions.push(Action::Discard);
        }
        if saving {
            ui.add(egui::Spinner::new().size(18.0).color(theme::MUTED));
        }
    });
    ui.add_space(10.0);
    if secondary_link(ui) {
        actions.push(Action::Retry);
    }
}

/// "Read again" under Save: the profile as WhatsApp has it now.
fn secondary_link(ui: &mut Ui) -> bool {
    link(ui, glyph::REPLAY, t!("Reload the profile")).clicked()
}

/// The hours: a line per day, and while editing, how the business opens: hours not shown,
/// always open, or chosen per day.
fn hours(
    ui: &mut Ui,
    draft: &mut Profile,
    editing: &mut bool,
    texts: &mut std::collections::HashMap<(usize, usize, bool), String>,
) {
    if !*editing {
        match &draft.hours {
            None => {
                ui.label(
                    RichText::new(t!("Hours not shown"))
                        .size(15.0)
                        .color(theme::BRIGHT),
                );
            }
            Some(week) if is_always_open(week) => {
                ui.label(
                    RichText::new(t!("Always open"))
                        .size(15.0)
                        .color(theme::BRIGHT),
                );
            }
            Some(week) => {
                egui::Grid::new("business-hours")
                    .num_columns(2)
                    .spacing(vec2(28.0, 6.0))
                    .show(ui, |ui| {
                        for (index, day) in week.iter().enumerate() {
                            ui.label(RichText::new(day_name(index)).size(14.5).color(theme::TEXT));
                            ui.label(RichText::new(day_summary(day)).size(14.5).color(
                                if day.mode == DayMode::Closed {
                                    theme::MUTED
                                } else {
                                    theme::BRIGHT
                                },
                            ));
                            ui.end_row();
                        }
                    });
            }
        }
        ui.add_space(6.0);
        if link(ui, glyph::EDIT, t!("Edit hours")).clicked() {
            *editing = true;
        }
        return;
    }
    #[derive(PartialEq)]
    enum Kind {
        Hidden,
        Always,
        Chosen,
    }
    let kind = match &draft.hours {
        None => Kind::Hidden,
        Some(week) if is_always_open(week) => Kind::Always,
        Some(_) => Kind::Chosen,
    };
    let mut picked = None;
    ui.horizontal(|ui| {
        for (choice, text) in [
            (Kind::Hidden, t!("Hours not shown")),
            (Kind::Always, t!("Always open")),
            (Kind::Chosen, t!("Selected hours")),
        ] {
            if ui
                .radio(kind == choice, RichText::new(text).size(14.5))
                .clicked()
            {
                picked = Some(choice);
            }
            ui.add_space(10.0);
        }
    });
    match picked {
        Some(Kind::Hidden) => draft.hours = None,
        Some(Kind::Always) => draft.hours = Some(always_open()),
        Some(Kind::Chosen) if kind != Kind::Chosen => {
            // Weekdays from nine to six to start from.
            draft.hours = Some(std::array::from_fn(|index| {
                if index < 5 {
                    Day {
                        mode: DayMode::Hours,
                        ranges: vec![(9 * 60, 18 * 60)],
                    }
                } else {
                    Day::closed()
                }
            }));
            texts.clear();
        }
        _ => {}
    }
    ui.add_space(8.0);
    if let Some(week) = draft.hours.as_mut()
        && !is_always_open(week)
    {
        for (index, day) in week.iter_mut().enumerate() {
            day_row(ui, index, day, texts);
        }
    }
    ui.add_space(6.0);
    if link(ui, glyph::CHECK, t!("Done")).clicked() {
        *editing = false;
    }
}

/// One day while editing: its name, how it opens, and its ranges' times.
fn day_row(
    ui: &mut Ui,
    index: usize,
    day: &mut Day,
    texts: &mut std::collections::HashMap<(usize, usize, bool), String>,
) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(110.0, 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(110.0);
                ui.label(RichText::new(day_name(index)).size(14.5).color(theme::TEXT));
            },
        );
        let modes = [
            (DayMode::Closed, t!("Closed")),
            (DayMode::Open24, t!("Open 24 hours")),
            (DayMode::Appointment, t!("By appointment only")),
            (DayMode::Hours, t!("Selected hours")),
        ];
        let shown = modes
            .iter()
            .find(|(mode, _)| *mode == day.mode)
            .map_or("", |(_, text)| *text);
        let mut mode = day.mode.clone();
        egui::ComboBox::from_id_salt(("business-day", index))
            .width(180.0)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                for (choice, text) in &modes {
                    ui.selectable_value(&mut mode, choice.clone(), *text);
                }
            });
        if mode != day.mode {
            if mode == DayMode::Hours && day.ranges.is_empty() {
                day.ranges.push((9 * 60, 18 * 60));
            }
            if mode != DayMode::Hours {
                day.ranges.clear();
            }
            day.mode = mode;
            texts.retain(|(d, _, _), _| *d != index);
        }
        if day.mode != DayMode::Hours {
            return;
        }
        let mut remove = None;
        let count = day.ranges.len();
        for (range, (open, close)) in day.ranges.iter_mut().enumerate() {
            ui.add_space(8.0);
            time_field(ui, (index, range, false), open, texts);
            ui.label(RichText::new("–").color(theme::MUTED));
            time_field(ui, (index, range, true), close, texts);
            if count > 1
                && crate::ui::icon_button(ui, glyph::CLOSE, t!("Remove these hours"), 24.0)
                    .clicked()
            {
                remove = Some(range);
            }
        }
        if let Some(range) = remove {
            day.ranges.remove(range);
            texts.retain(|(d, _, _), _| *d != index);
        }
        if count < RANGES && crate::ui::icon_button(ui, glyph::ADD, t!("Add hours"), 24.0).clicked()
        {
            let from = day
                .ranges
                .last()
                .map_or(9 * 60, |(_, close)| (*close + 60).min(23 * 60));
            day.ranges.push((from, (from + 120).min(23 * 60 + 59)));
        }
    });
}

/// A time as typed (`9:30`, `0930`); it is kept as soon as it reads as a time, and shown as
/// `09:30` once the field lets go.
fn time_field(
    ui: &mut Ui,
    key: (usize, usize, bool),
    minutes: &mut u32,
    texts: &mut std::collections::HashMap<(usize, usize, bool), String>,
) {
    let text = texts.entry(key).or_insert_with(|| time_label(*minutes));
    let response = ui.add(
        egui::TextEdit::singleline(text)
            .id(egui::Id::unique(("business-time", key)))
            .char_limit(5)
            .desired_width(46.0)
            .frame(egui::Frame::NONE)
            .font(FontId::proportional(14.5))
            .text_color(theme::BRIGHT)
            .align(egui::Align2::CENTER_CENTER),
    );
    let valid = parse_time(text);
    if let Some(value) = valid {
        *minutes = value;
    }
    ui.painter().hline(
        response.rect.x_range(),
        response.rect.bottom() + 2.0,
        Stroke::new(
            if response.has_focus() { 2.0 } else { 1.0 },
            match (response.has_focus(), valid.is_some()) {
                (_, false) => theme::RED,
                (true, true) => theme::ACCENT,
                (false, true) => theme::LINE,
            },
        ),
    );
    if response.lost_focus() && valid.is_some() {
        texts.remove(&key);
    }
}
