//! The paperclip's menu, like WhatsApp Desktop's: documents, photos and videos, contacts and a
//! location. Files wait in the strip above the composer like dropped ones; contacts and places are
//! picked in a dialog of their own and sent from it.

use std::collections::HashSet;
use std::path::PathBuf;

use egui::{
    Align, Align2, Color32, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, RichText, Sense,
    Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::locate::{Fix, Located, Lookup};
use crate::model::ChatId;
use crate::session::Command;
use crate::share::{self, PasteError, Person, Place};
use crate::theme::{self, glyph};
use crate::ui::{avatar, icon_button, paint_text};

/// Pictures the photo picker offers; videos are [`crate::session::VIDEOS`].
const PICTURES: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];
const MENU_WIDTH: f32 = 220.0;

/// Whether a waiting file may go view once: a photo, or a video WhatsApp plays (an MP4). GIFs
/// and documents cannot.
pub fn can_go_view_once(path: &std::path::Path) -> bool {
    let extension = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        extension.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "mp4" | "m4v"
    )
}

/// The menu's entries, each with its glyph, label and colour.
fn entries() -> [(Entry, &'static str, &'static str, Color32); 4] {
    [
        (
            Entry::Document,
            glyph::DOCUMENT,
            t!("Document"),
            theme::NAME_COLORS[2],
        ),
        (
            Entry::Media,
            glyph::PHOTOS,
            t!("Photos & videos"),
            theme::LINK,
        ),
        (
            Entry::Contact,
            glyph::CONTACT,
            t!("Contact"),
            theme::NAME_COLORS[6],
        ),
        (
            Entry::Location,
            glyph::MAP_PIN,
            t!("Location"),
            theme::ACCENT,
        ),
    ]
}

/// Where `--demo-chat location` says we are: made up, Windows is never asked in demos.
const DEMO_SPOT: Located = Located {
    latitude: -38.02747,
    longitude: -57.53122,
    accuracy: 35.0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Document,
    Media,
    Contact,
    Location,
}

/// The menu, its dialogs, and which waiting files go as documents.
#[derive(Default)]
pub struct AttachMenu {
    open: bool,
    /// Where the paperclip was drawn last: the menu opens above it.
    anchor: Option<Rect>,
    /// Files picked through "Document" that wait above the composer: they go as documents, so
    /// pictures and videos arrive untouched.
    pub documents: HashSet<PathBuf>,
    /// Waiting photos and videos the other side may open only once (their "1" is on).
    pub view_once: HashSet<PathBuf>,
    contacts: Option<ContactPicker>,
    location: Option<LocationDialog>,
}

struct ContactPicker {
    chat: ChatId,
    people: Vec<Person>,
    query: String,
    /// JIDs, in the order they were picked.
    picked: Vec<String>,
    focus: bool,
}

struct LocationDialog {
    chat: ChatId,
    lookup: Option<Lookup>,
    fix: Option<Fix>,
    pasted: String,
    name: String,
    address: String,
    /// The place name the pasted link carried, put in the name field for the person.
    named_by_link: Option<String>,
    focus: bool,
}

/// What a click in the location dialog asks for.
enum Action {
    Retry,
    Settings,
    Map(f64, f64),
}

/// The paperclip at the composer's left: opens and closes the menu.
pub fn button(app: &mut App, ui: &mut Ui) {
    let (rect, response) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::click());
    let open = app.attach_menu.open;
    let lit = open || response.hovered();
    if lit {
        let fill = if open { theme::SELECTED } else { theme::HOVER };
        ui.painter().circle_filled(rect.center(), 19.0, fill);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph::ATTACH,
        theme::icon(19.0),
        if lit { theme::BRIGHT } else { theme::MUTED },
    );
    app.attach_menu.anchor = Some(rect);
    let response = if open {
        response
    } else {
        response.on_hover_text(t!("Attach"))
    };
    if response.clicked() {
        app.attach_menu.open = !open;
    }
}

/// The menu and the dialogs. Drawn before the rest of the chat, so Escape closes them before it
/// reaches the reply or the waiting files.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let chat = app.open.clone();
    let state = &mut app.attach_menu;
    // A file stays marked as a document only while it waits to be sent.
    let pending = &app.pending;
    state
        .documents
        .retain(|path| pending.values().any(|files| files.contains(path)));
    state
        .view_once
        .retain(|path| pending.values().any(|files| files.contains(path)));
    // Dialogs belong to the chat they were opened in.
    if state
        .contacts
        .as_ref()
        .is_some_and(|d| Some(&d.chat) != chat.as_ref())
    {
        state.contacts = None;
    }
    if state
        .location
        .as_ref()
        .is_some_and(|d| Some(&d.chat) != chat.as_ref())
    {
        state.location = None;
    }
    if chat.is_none() {
        state.open = false;
    }
    let showing = state.open || state.contacts.is_some() || state.location.is_some();
    if showing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        if state.contacts.take().is_some() || state.location.take().is_some() {
            app.focus_composer = true;
        } else {
            state.open = false;
        }
    }
    let Some(chat) = chat else {
        return;
    };
    if app.attach_menu.open {
        menu(app, ctx, &chat);
    }
    contacts(app, ctx);
    location(app, ctx);
}

/// `--demo-chat attach-menu`, `contact-picker` and `location`: the menu open, the contact picker
/// with two people picked, and the location dialog at a made-up position.
pub fn demo(app: &mut App, scene: &str) {
    let Some(chat) = app.open.clone() else {
        return;
    };
    match scene {
        "attach-menu" => app.attach_menu.open = true,
        "contact-picker" => {
            let mut picker = ContactPicker::new(app, chat);
            picker.picked = picker
                .people
                .iter()
                .filter(|p| matches!(p.shown.as_str(), "Ana Pérez" | "Leo"))
                .map(|p| p.jid.clone())
                .collect();
            app.attach_menu.contacts = Some(picker);
        }
        "location" => {
            let mut dialog = LocationDialog::new(chat, None, Some(Fix::Found(DEMO_SPOT)));
            dialog.name = "Playa Grande".to_owned();
            app.attach_menu.location = Some(dialog);
        }
        _ => {}
    }
}

fn menu(app: &mut App, ctx: &egui::Context, chat: &str) {
    let Some(anchor) = app.attach_menu.anchor else {
        return;
    };
    let mut picked = None;
    let area = egui::Area::new(egui::Id::unique("attach-menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(anchor.left(), anchor.top() - 10.0))
        .pivot(Align2::LEFT_BOTTOM)
        .show(ctx, |ui| {
            let entries = entries();
            // Wider than usual when a language's labels need it.
            let widest = entries
                .iter()
                .map(|(_, _, label, _)| {
                    ui.painter()
                        .layout_no_wrap((*label).to_owned(), menu_font(), Color32::PLACEHOLDER)
                        .size()
                        .x
                })
                .fold(0.0, f32::max);
            card_frame().inner_margin(6.0).show(ui, |ui| {
                ui.set_width(MENU_WIDTH.max(widest + LABEL_LEFT + 16.0));
                ui.spacing_mut().item_spacing.y = 2.0;
                for (entry, icon, label, color) in entries {
                    if menu_row(ui, icon, label, color).clicked() {
                        picked = Some(entry);
                    }
                }
            });
        });
    // A press anywhere else closes it; the paperclip opens and closes it by itself.
    let menu_rect = area.response.rect;
    let elsewhere = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer
                .interact_pos()
                .is_some_and(|p| !menu_rect.contains(p) && !anchor.contains(p))
    });
    if elsewhere {
        app.attach_menu.open = false;
    }
    if let Some(entry) = picked {
        app.attach_menu.open = false;
        run(app, ctx, chat, entry);
    }
}

fn menu_row(ui: &mut Ui, icon: &str, label: &str, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().text(
        pos2(rect.left() + 22.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(18.0),
        color,
    );
    ui.painter().text(
        pos2(rect.left() + LABEL_LEFT, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        menu_font(),
        theme::TEXT,
    );
    response
}

/// Where a menu row's label starts, right of its glyph.
const LABEL_LEFT: f32 = 46.0;

fn menu_font() -> FontId {
    FontId::proportional(14.5)
}

fn run(app: &mut App, ctx: &egui::Context, chat: &str, entry: Entry) {
    match entry {
        Entry::Document => {
            if let Some(files) = rfd::FileDialog::new()
                .set_title(t!("Send documents"))
                .pick_files()
            {
                app.attach_menu.documents.extend(files.iter().cloned());
                for file in &files {
                    app.attach_menu.view_once.remove(file);
                }
                app.attach(files);
            }
        }
        Entry::Media => {
            let kinds: Vec<&str> = PICTURES
                .iter()
                .chain(crate::session::VIDEOS)
                .copied()
                .collect();
            if let Some(files) = rfd::FileDialog::new()
                .set_title(t!("Send photos and videos"))
                .add_filter(t!("Photos and videos"), &kinds)
                .pick_files()
            {
                for file in &files {
                    app.attach_menu.documents.remove(file);
                }
                app.attach(files);
            }
        }
        Entry::Contact => {
            app.attach_menu.contacts = Some(ContactPicker::new(app, chat.to_owned()));
        }
        Entry::Location => {
            // Demos never ask Windows: it could ask the person for permission.
            let dialog = if app.demo {
                LocationDialog::new(chat.to_owned(), None, Some(Fix::Found(DEMO_SPOT)))
            } else {
                LocationDialog::new(chat.to_owned(), Some(Lookup::start(ctx)), None)
            };
            app.attach_menu.location = Some(dialog);
        }
    }
}

impl ContactPicker {
    fn new(app: &App, chat: ChatId) -> Self {
        Self {
            chat,
            people: share::people(&app.chats, &app.names, app.me.as_deref()),
            query: String::new(),
            picked: Vec::new(),
            focus: true,
        }
    }
}

fn contacts(app: &mut App, ctx: &egui::Context) {
    let Some(mut picker) = app.attach_menu.contacts.take() else {
        return;
    };
    let mut close = false;
    let mut send = false;
    let list_height = (ctx.content_rect().height() - 300.0).clamp(150.0, 380.0);
    modal(ctx, "attach-contacts", 400.0, |ui| {
        close = title(ui, t!("Send contacts"));
        ui.add_space(10.0);
        search_field(ui, &mut picker.query, &mut picker.focus);
        ui.add_space(8.0);
        let mut toggled = None;
        egui::ScrollArea::vertical()
            .id_salt("attach-contacts-list")
            .max_height(list_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let shown: Vec<&Person> = picker
                    .people
                    .iter()
                    .filter(|p| share::matches(p, &picker.query))
                    .collect();
                if shown.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        let text = if picker.people.is_empty() {
                            t!("Nobody with a phone number yet")
                        } else {
                            t!("No contacts match")
                        };
                        ui.label(RichText::new(text).color(theme::MUTED));
                    });
                    ui.add_space(24.0);
                }
                for person in shown {
                    let on = picker.picked.contains(&person.jid);
                    if person_row(app, ui, person, on).clicked() {
                        toggled = Some(person.jid.clone());
                    }
                }
            });
        if let Some(jid) = toggled {
            if let Some(index) = picker.picked.iter().position(|p| *p == jid) {
                picker.picked.remove(index);
            } else {
                picker.picked.push(jid);
            }
        }
        ui.add_space(12.0);
        let names: Vec<&str> = picker
            .picked
            .iter()
            .filter_map(|jid| picker.people.iter().find(|p| p.jid == *jid))
            .map(|p| p.card.name.as_str())
            .collect();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                send = send_button(ui, !names.is_empty()).clicked();
                ui.add_space(8.0);
                let summary = if names.is_empty() {
                    t!("Pick one or more people").to_owned()
                } else {
                    names.join(", ")
                };
                ui.add(
                    egui::Label::new(RichText::new(summary).size(13.0).color(theme::MUTED))
                        .truncate(),
                );
            });
        });
    });
    if send && !picker.picked.is_empty() {
        let cards = picker
            .picked
            .iter()
            .filter_map(|jid| picker.people.iter().find(|p| p.jid == *jid))
            .map(|p| p.card.clone())
            .collect();
        let quote = app.reply_to.take().map(Into::into);
        app.send(Command::SendContacts {
            chat: picker.chat.clone(),
            cards,
            quote,
        });
        app.scroll_to_bottom = 3;
        app.focus_composer = true;
        close = true;
    }
    if !close {
        app.attach_menu.contacts = Some(picker);
    }
}

/// One person in the picker: a round check, their picture, name and number.
fn person_row(app: &mut App, ui: &mut Ui, person: &Person, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
    }
    let check = pos2(rect.left() + 18.0, rect.center().y);
    if on {
        ui.painter().circle_filled(check, 10.0, theme::ACCENT);
        ui.painter().text(
            check,
            Align2::CENTER_CENTER,
            glyph::CHECK,
            theme::icon(11.0),
            theme::CHAT,
        );
    } else {
        ui.painter()
            .circle_stroke(check, 9.0, Stroke::new(1.5, theme::FAINT));
    }
    let picture =
        Rect::from_center_size(pos2(rect.left() + 60.0, rect.center().y), vec2(40.0, 40.0));
    avatar(app, ui, picture, &person.jid, &person.shown);
    let left = rect.left() + 92.0;
    let width = rect.right() - left - 8.0;
    paint_text(
        ui,
        pos2(left, rect.center().y - 9.0),
        &person.shown,
        theme::bold(14.5),
        theme::BRIGHT,
        width,
    );
    paint_text(
        ui,
        pos2(left, rect.center().y + 11.0),
        &share::number_label(person),
        FontId::proportional(12.5),
        theme::MUTED,
        width,
    );
    response
}

impl LocationDialog {
    fn new(chat: ChatId, lookup: Option<Lookup>, fix: Option<Fix>) -> Self {
        Self {
            chat,
            lookup,
            fix,
            pasted: String::new(),
            name: String::new(),
            address: String::new(),
            named_by_link: None,
            focus: true,
        }
    }

    /// What the paste field holds, read: `None` while it is empty.
    fn pasted(&self) -> Option<Result<share::Pasted, PasteError>> {
        (!self.pasted.trim().is_empty()).then(|| share::read_position(&self.pasted))
    }

    /// A link's place name fills the name field, unless the person typed a name of their own.
    fn name_from_link(&mut self, pasted: Option<&Result<share::Pasted, PasteError>>) {
        let found = match pasted {
            Some(Ok(pasted)) => pasted.name.clone(),
            _ => None,
        };
        if found == self.named_by_link {
            return;
        }
        if self.name.trim().is_empty() || self.named_by_link.as_deref() == Some(self.name.as_str())
        {
            self.name = found.clone().unwrap_or_default();
        }
        self.named_by_link = found;
    }
}

fn location(app: &mut App, ctx: &egui::Context) {
    let Some(mut dialog) = app.attach_menu.location.take() else {
        return;
    };
    if let Some(fix) = dialog.lookup.as_ref().and_then(Lookup::answer) {
        dialog.fix = Some(fix);
        dialog.lookup = None;
    }
    let pasted = dialog.pasted();
    dialog.name_from_link(pasted.as_ref());
    let position = match &pasted {
        Some(Ok(p)) => Some((p.latitude, p.longitude)),
        Some(Err(_)) => None,
        None => match &dialog.fix {
            Some(Fix::Found(spot)) => Some((spot.latitude, spot.longitude)),
            _ => None,
        },
    };
    let mut close = false;
    let mut send = false;
    let mut action = None;
    modal(ctx, "attach-location", 420.0, |ui| {
        close = title(ui, t!("Send location"));
        ui.add_space(10.0);
        status(ui, &dialog, pasted.as_ref(), &mut action);
        ui.add_space(14.0);
        caption(ui, t!("Or paste a map link or coordinates"));
        let field = ui.add(
            TextEdit::singleline(&mut dialog.pasted)
                .hint_text(t!("maps.google.com/?q=… or -34.6037, -58.3816"))
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7)),
        );
        if std::mem::take(&mut dialog.focus) {
            field.request_focus();
        }
        if let Some(Err(error)) = &pasted {
            ui.add_space(4.0);
            ui.label(
                RichText::new(error.message())
                    .size(12.5)
                    .color(theme::YELLOW),
            );
        }
        ui.add_space(10.0);
        caption(ui, t!("Place name (optional)"));
        ui.add(
            TextEdit::singleline(&mut dialog.name)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7)),
        );
        ui.add_space(8.0);
        caption(ui, t!("Address (optional)"));
        ui.add(
            TextEdit::singleline(&mut dialog.address)
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(10, 7)),
        );
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                send = send_button(ui, position.is_some()).clicked();
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(t!("Only the message leaves this computer"))
                            .size(12.0)
                            .color(theme::FAINT),
                    )
                    .truncate(),
                );
            });
        });
    });
    match action {
        Some(Action::Retry) if app.demo => dialog.fix = Some(Fix::Found(DEMO_SPOT)),
        Some(Action::Retry) => {
            dialog.fix = None;
            dialog.lookup = Some(Lookup::start(ctx));
        }
        Some(Action::Settings) if !app.demo => crate::locate::open_settings(),
        Some(Action::Map(latitude, longitude)) => {
            ctx.open_url(egui::OpenUrl::new_tab(share::map_link(latitude, longitude)));
        }
        _ => {}
    }
    if send && let Some((latitude, longitude)) = position {
        let typed = |text: &str| Some(text.trim().to_owned()).filter(|t| !t.is_empty());
        let place = Place {
            latitude,
            longitude,
            name: typed(&dialog.name),
            address: typed(&dialog.address),
        };
        let quote = app.reply_to.take().map(Into::into);
        app.send(Command::SendLocation {
            chat: dialog.chat.clone(),
            place,
            quote,
        });
        app.scroll_to_bottom = 3;
        app.focus_composer = true;
        close = true;
    }
    if !close {
        app.attach_menu.location = Some(dialog);
    }
}

/// Where the message would point: the pasted position, or ours as Windows tells it (or why it
/// cannot).
fn status(
    ui: &mut Ui,
    dialog: &LocationDialog,
    pasted: Option<&Result<share::Pasted, PasteError>>,
    action: &mut Option<Action>,
) {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| match (pasted, &dialog.fix) {
                (Some(Ok(spot)), _) => {
                    let (latitude, longitude) = (spot.latitude, spot.longitude);
                    status_icon(ui, glyph::MAP_PIN, theme::ACCENT);
                    ui.vertical(|ui| {
                        strong(ui, &coordinates(latitude, longitude));
                        muted(ui, t!("From the pasted link"));
                        ui.add_space(6.0);
                        if small_button(ui, t!("View on map")).clicked() {
                            *action = Some(Action::Map(latitude, longitude));
                        }
                    });
                }
                (_, Some(Fix::Found(spot))) => {
                    status_icon(ui, glyph::MAP_PIN, theme::ACCENT);
                    ui.vertical(|ui| {
                        strong(ui, &coordinates(spot.latitude, spot.longitude));
                        muted(
                            ui,
                            &t!(
                                "Your position, accurate to {distance}",
                                distance = distance(spot.accuracy)
                            ),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if small_button(ui, t!("View on map")).clicked() {
                                *action = Some(Action::Map(spot.latitude, spot.longitude));
                            }
                            if small_button(ui, t!("Update")).clicked() {
                                *action = Some(Action::Retry);
                            }
                        });
                    });
                }
                (_, Some(Fix::Blocked)) => {
                    status_icon(ui, glyph::MAP_PIN, theme::YELLOW);
                    ui.vertical(|ui| {
                        strong(ui, t!("Location is off or not allowed"));
                        muted(
                            ui,
                            t!(
                                "Turn on Location services and “Let desktop apps access your \
                                 location” in Windows settings, then try again. Or paste a link below."
                            ),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if small_button(ui, t!("Open location settings")).clicked() {
                                *action = Some(Action::Settings);
                            }
                            if small_button(ui, t!("Try again")).clicked() {
                                *action = Some(Action::Retry);
                            }
                        });
                    });
                }
                (_, Some(Fix::Unavailable)) => {
                    status_icon(ui, glyph::MAP_PIN, theme::MUTED);
                    ui.vertical(|ui| {
                        strong(ui, t!("Paste a map link or coordinates below"));
                        muted(ui, t!("Finding your position works on Windows only."));
                    });
                }
                (_, Some(Fix::Failed(why))) => {
                    status_icon(ui, glyph::ERROR, theme::YELLOW);
                    ui.vertical(|ui| {
                        strong(ui, why);
                        muted(ui, t!("Try again, or paste a link below."));
                        ui.add_space(6.0);
                        if small_button(ui, t!("Try again")).clicked() {
                            *action = Some(Action::Retry);
                        }
                    });
                }
                (_, None) => {
                    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                    egui::Spinner::new()
                        .size(18.0)
                        .color(theme::ACCENT)
                        .paint_at(ui, Rect::from_center_size(rect.center(), vec2(18.0, 18.0)));
                    ui.vertical(|ui| {
                        strong(ui, t!("Finding your position…"));
                        muted(ui, t!("Windows location services"));
                    });
                }
            });
        });
}

fn status_icon(ui: &mut Ui, icon: &str, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), 18.0, color.gamma_multiply(0.18));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(17.0),
        color,
    );
}

fn coordinates(latitude: f64, longitude: f64) -> String {
    format!("{latitude:.5}, {longitude:.5}")
}

/// "about 35 m", "about 1.2 km".
fn distance(meters: f64) -> String {
    if meters >= 1000.0 {
        t!("about {km} km", km = format!("{:.1}", meters / 1000.0))
    } else {
        t!("about {m} m", m = meters.round().max(1.0) as u32)
    }
}

/// A dialog in the middle of the dimmed window, like the log out confirmation.
pub(crate) fn modal(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut Ui)) {
    egui::Area::new(egui::Id::unique((id, "dim")))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    egui::Area::new(egui::Id::unique(id))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            card_frame()
                .inner_margin(Margin {
                    left: 20,
                    right: 14,
                    top: 14,
                    bottom: 20,
                })
                .show(ui, |ui| {
                    ui.set_width(width);
                    add(ui);
                });
        });
}

/// Like the call card: raised over the chat.
pub(crate) fn card_frame() -> Frame {
    Frame::new()
        .fill(theme::BAR)
        .corner_radius(14.0)
        .stroke(Stroke::new(1.0, theme::LINE))
        .shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 24,
            spread: 0,
            color: Color32::from_black_alpha(120),
        })
}

/// A dialog's title with a bare X at its right; `true` when the X was clicked.
pub(crate) fn title(ui: &mut Ui, text: &str) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(text)
                .font(theme::bold(18.0))
                .color(theme::BRIGHT),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            close = icon_button(ui, glyph::CLOSE, t!("Close"), 30.0).clicked();
        });
    });
    close
}

/// The picker's search box, like the chat list's.
fn search_field(ui: &mut Ui, query: &mut String, focus: &mut bool) {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(18.0)
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(glyph::SEARCH)
                        .font(theme::icon(13.0))
                        .color(theme::MUTED),
                );
                let response = ui.add(
                    TextEdit::singleline(query)
                        .hint_text(t!("Search name or number"))
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                if std::mem::take(focus) {
                    response.request_focus();
                }
            });
        });
}

pub(crate) fn send_button(ui: &mut Ui, enabled: bool) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(
            RichText::new(t!("Send"))
                .font(theme::bold(14.5))
                .color(theme::CHAT),
        )
        .fill(theme::ACCENT)
        .corner_radius(16.0)
        .min_size(vec2(96.0, 32.0)),
    )
}

pub(crate) fn small_button(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(13.0).color(theme::TEXT))
            .fill(theme::BAR)
            .stroke(Stroke::new(1.0, theme::LINE))
            .corner_radius(14.0)
            .min_size(vec2(0.0, 28.0)),
    )
}

pub(crate) fn caption(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(theme::MUTED));
    ui.add_space(2.0);
}

fn strong(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .font(theme::bold(15.0))
            .color(theme::BRIGHT),
    );
}

pub(crate) fn muted(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(theme::MUTED));
}

#[cfg(test)]
mod tests {
    use super::distance;

    #[test]
    fn accuracy_reads_in_meters_or_kilometers() {
        assert_eq!(distance(34.6), "about 35 m");
        assert_eq!(distance(0.2), "about 1 m");
        assert_eq!(distance(1260.0), "about 1.3 km");
    }
}
