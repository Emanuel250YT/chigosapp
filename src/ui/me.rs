//! Our own profile's settings, in place of the chat list: photo, name, About and number.

use egui::{Align2, Color32, FontId, Frame, Key, Rect, RichText, Sense, Stroke, Ui, vec2};

use crate::app::App;
use crate::model::phone_label;
use crate::profile::{ABOUT_LIMIT, MyProfileView, NAME_LIMIT};
use crate::session::ProfileEdit;
use crate::theme::{self, glyph};
use crate::ui::{avatar, icon_button};

const PICTURE: f32 = 200.0;
const SIDE: f32 = 28.0;

/// What a click on the page asks for, done once drawing let go of the page.
enum Action {
    Close,
    Edit(ProfileEdit),
    PickPicture,
    ViewPhoto,
}

pub fn view(app: &mut App, ui: &mut Ui) {
    let Some(mut view) = app.my_profile.take() else {
        return;
    };
    let mut actions = Vec::new();
    top_bar(ui, &view, &mut actions);
    egui::ScrollArea::vertical()
        .id_salt("my-profile")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            picture(app, ui, &view, &mut actions);
            ui.add_space(28.0);
            let saving = view.saving;
            let name = view.info.as_ref().map(|i| i.name.clone()).unwrap_or_default();
            let name = if name.is_empty() {
                app.my_name.clone()
            } else {
                name
            };
            if let Some(save) = field(
                ui,
                "name",
                t!("Your name"),
                &name,
                &mut view.name,
                NAME_LIMIT,
                saving == Some("Name"),
            ) {
                actions.push(Action::Edit(ProfileEdit::Name(save)));
            }
            note(
                ui,
                t!("This is not your username or PIN. This name will be visible to your WhatsApp contacts."),
            );
            ui.add_space(18.0);
            let about = match &view.info {
                Some(info) => info.about.clone().unwrap_or_default(),
                None => t!("Loading…").to_owned(),
            };
            if let Some(save) = field(
                ui,
                "about",
                t!("About"),
                &about,
                &mut view.about,
                ABOUT_LIMIT,
                saving == Some("About"),
            ) {
                actions.push(Action::Edit(ProfileEdit::About(save)));
            }
            ui.add_space(18.0);
            padded(ui, |ui| {
                label(ui, t!("Phone"));
                let number = app.me.as_deref().map(phone_label).unwrap_or_default();
                ui.label(RichText::new(number).size(15.5).color(theme::BRIGHT));
            });
            if let Some(error) = view.info.as_ref().and_then(|i| i.error.clone()) {
                ui.add_space(14.0);
                note(ui, &t!("Could not load everything: {error}", error = error));
            }
            ui.add_space(18.0);
            padded(ui, |ui| {
                label(ui, t!("Language"));
                language_choice(app, ui);
            });
            ui.add_space(24.0);
            crate::ui::updates::section(app, ui);
        });
    let editing = view.name.is_some() || view.about.is_some();
    if !editing && ui.input(|i| i.key_pressed(Key::Escape)) {
        actions.push(Action::Close);
    }
    app.my_profile = Some(view);
    for action in actions {
        match action {
            Action::Close => app.my_profile = None,
            Action::Edit(edit) => app.edit_my_profile(edit),
            Action::PickPicture => app.pick_my_picture(),
            Action::ViewPhoto => {
                let picture = app
                    .my_profile
                    .as_ref()
                    .and_then(|v| v.info.as_ref())
                    .and_then(|i| i.picture.clone());
                if let Some(bytes) = picture {
                    let title = app.my_name.clone();
                    app.show_photo(&title, bytes);
                }
            }
        }
    }
}

fn top_bar(ui: &mut Ui, view: &MyProfileView, actions: &mut Vec<Action>) {
    let width = ui.max_rect().width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(
        egui::pos2(bar.left() + 30.0, bar.center().y),
        vec2(34.0, 34.0),
    );
    let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
    if icon_button(&mut button_ui, glyph::BACK, t!("Back"), 34.0).clicked() {
        actions.push(Action::Close);
    }
    ui.painter().text(
        egui::pos2(bar.left() + 62.0, bar.center().y),
        Align2::LEFT_CENTER,
        t!("Profile"),
        theme::bold(17.0),
        theme::BRIGHT,
    );
    if view.saving.is_some() {
        let spinner = Rect::from_center_size(
            egui::pos2(bar.right() - 28.0, bar.center().y),
            vec2(18.0, 18.0),
        );
        ui.put(spinner, egui::Spinner::new().size(18.0).color(theme::MUTED));
    }
}

/// The big picture; hovering offers to change it, a click opens the photo's menu.
fn picture(app: &mut App, ui: &mut Ui, view: &MyProfileView, actions: &mut Vec<Action>) {
    let width = ui.available_width();
    ui.add_space(28.0);
    let (slot, _) = ui.allocate_exact_size(vec2(width, PICTURE), Sense::hover());
    let rect = Rect::from_center_size(slot.center(), vec2(PICTURE, PICTURE));
    let response = ui
        .interact(rect, egui::Id::unique("my-picture"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let bytes = view.info.as_ref().and_then(|i| i.picture.clone());
    match &bytes {
        Some(bytes) => {
            let uri = crate::ui::bytes_uri("my-profile", bytes);
            app.loaded_uris.insert(uri.clone());
            ui.painter()
                .circle_filled(rect.center(), PICTURE / 2.0, theme::SELECTED);
            egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes.clone()))
                .corner_radius(PICTURE / 2.0)
                .show_loading_spinner(false)
                .paint_at(ui, rect);
        }
        None => {
            let me = app.me.clone().unwrap_or_default();
            let name = app.my_name.clone();
            avatar(app, ui, rect, &me, &name);
        }
    }
    let saving = view.saving == Some("Profile photo");
    if saving {
        ui.painter()
            .circle_filled(rect.center(), PICTURE / 2.0, Color32::from_black_alpha(150));
        ui.put(
            Rect::from_center_size(rect.center(), vec2(36.0, 36.0)),
            egui::Spinner::new().size(36.0).color(theme::BRIGHT),
        );
        return;
    }
    if response.hovered() {
        ui.painter()
            .circle_filled(rect.center(), PICTURE / 2.0, Color32::from_black_alpha(140));
        ui.painter().text(
            rect.center() - vec2(0.0, 14.0),
            Align2::CENTER_CENTER,
            glyph::CAMERA,
            theme::icon(24.0),
            theme::BRIGHT,
        );
        ui.painter().text(
            rect.center() + vec2(0.0, 18.0),
            Align2::CENTER_CENTER,
            t!("CHANGE PROFILE\nPHOTO"),
            FontId::proportional(12.0),
            theme::BRIGHT,
        );
    }
    if bytes.is_none() {
        if response.clicked() {
            actions.push(Action::PickPicture);
        }
        return;
    }
    egui::Popup::menu(&response).show(|ui| {
        if ui.button(t!("View photo")).clicked() {
            actions.push(Action::ViewPhoto);
        }
        if ui.button(t!("Upload photo")).clicked() {
            actions.push(Action::PickPicture);
        }
        if ui.button(t!("Remove photo")).clicked() {
            actions.push(Action::Edit(ProfileEdit::RemovePicture));
        }
    });
}

/// A value with a pencil; while editing, a text box that saves on Enter or the check mark.
/// Returns the text to save. id names the field whatever the language.
fn field(
    ui: &mut Ui,
    id: &str,
    title: &str,
    value: &str,
    editing: &mut Option<String>,
    limit: usize,
    saving: bool,
) -> Option<String> {
    let mut save = None;
    padded(ui, |ui| {
        label(ui, title);
        let width = ui.available_width();
        match editing {
            Some(text) => {
                let mut done = false;
                let mut cancel = false;
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(text)
                            .id(egui::Id::unique(("my-profile-field", id)))
                            .char_limit(limit)
                            .frame(Frame::NONE)
                            .font(FontId::proportional(15.5))
                            .text_color(theme::BRIGHT)
                            .desired_width(width - 76.0),
                    );
                    if !edit.has_focus() && !edit.lost_focus() {
                        edit.request_focus();
                    }
                    ui.label(
                        RichText::new((limit - text.chars().count()).to_string())
                            .size(12.5)
                            .color(theme::FAINT),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if icon_button(ui, glyph::CHECK, t!("Save"), 30.0).clicked() || enter {
                        done = true;
                    }
                    let line = edit.rect.left_bottom().y + 2.0;
                    ui.painter().hline(
                        edit.rect.left()..=edit.rect.right(),
                        line,
                        Stroke::new(2.0, theme::ACCENT),
                    );
                    cancel = ui.input(|i| i.key_pressed(Key::Escape));
                });
                if cancel {
                    *editing = None;
                } else if done
                    && let Some(text) = editing.take()
                    && text.trim() != value.trim()
                {
                    save = Some(text);
                }
            }
            None => {
                ui.horizontal(|ui| {
                    let shown = if value.is_empty() { " " } else { value };
                    ui.allocate_ui_with_layout(
                        vec2(width - 40.0, 22.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(width - 40.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(shown).size(15.5).color(theme::BRIGHT),
                                )
                                .truncate(),
                            );
                        },
                    );
                    if saving {
                        ui.add(egui::Spinner::new().size(16.0).color(theme::MUTED));
                    } else if icon_button(ui, glyph::EDIT, t!("Edit"), 30.0).clicked() {
                        *editing = Some(value.to_owned());
                    }
                });
            }
        }
    });
    save
}

fn padded(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    Frame::new()
        .inner_margin(egui::Margin::symmetric(SIDE as i8, 0))
        .show(ui, |ui| {
            ui.set_width(width - 2.0 * SIDE);
            add(ui);
        });
}

fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(theme::ACCENT));
    ui.add_space(6.0);
}

fn note(ui: &mut Ui, text: &str) {
    padded(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::FAINT)).wrap());
    });
}

/// The interface's language: Windows' first, then each language in its own name. A pick
/// shows at once and is kept for the next launch (crate::i18n).
pub(crate) fn language_choice(app: &mut App, ui: &mut Ui) {
    use crate::i18n::Language;
    let automatic = t!(
        "Same as Windows ({language})",
        language = Language::of_windows().name()
    );
    let mut chosen = app.language;
    let selected = chosen.map_or_else(|| automatic.clone(), |language| language.name().to_owned());
    egui::ComboBox::from_id_salt("interface-language")
        .width(ui.available_width().min(320.0))
        .height(360.0)
        .selected_text(RichText::new(selected).size(15.5).color(theme::BRIGHT))
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut chosen, None, automatic);
            for language in Language::ALL {
                ui.selectable_value(&mut chosen, Some(language), language.name());
            }
        });
    set_language(app, chosen);
}

/// Shows the interface in `chosen` (`None`: Windows' language) and keeps it for the next launch.
pub(crate) fn set_language(app: &mut App, chosen: Option<crate::i18n::Language>) {
    if chosen != app.language {
        app.language = chosen;
        crate::i18n::choose(chosen);
        if let Some(tray) = &mut app.tray {
            tray.relabel();
        }
    }
}
