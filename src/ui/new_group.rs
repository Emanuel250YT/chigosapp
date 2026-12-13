//! New groups and communities. A group: its people (searched and ticked), then its name, picture
//! and disappearing messages. A community: its name, description and picture, then existing
//! groups to add to it; the same picker adds groups to a community later. Nothing is created
//! until the last page's button.

use std::path::PathBuf;
use std::sync::Arc;

use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::model::{ChatId, ChatKind};
use crate::session::{Command, CommunitySpec, GroupSpec, GroupsCommand};
use crate::theme::{self, glyph};
use crate::ui::new_chat::{
    Flow, LETTER, Listed, Page, PeopleCache, ROW, chat_row, error_line, field, header, heading,
    listed, padded, pill, rows,
};

/// WhatsApp's longest group or community name, and description.
pub const NAME_LIMIT: usize = 100;
pub const DESCRIPTION_LIMIT: usize = 2048;

/// Disappearing messages a new group can start with: off, 24 hours, 7 days, 90 days.
pub const EPHEMERAL: [u32; 4] = [0, 86_400, 604_800, 7_776_000];

fn ephemeral_label(seconds: u32) -> &'static str {
    match seconds {
        86_400 => t!("24 hours"),
        604_800 => t!("7 days"),
        7_776_000 => t!("90 days"),
        _ => t!("Off"),
    }
}

/// A picture picked for a new group or community, shown before it is sent.
#[derive(Clone)]
pub struct Picked {
    pub path: PathBuf,
    pub bytes: Arc<[u8]>,
}

/// Asks for a picture file; big files are refused (the phone's own limit is far below).
fn pick_picture(app: &mut App) -> Option<Picked> {
    let path = rfd::FileDialog::new()
        .set_title(t!("Group icon"))
        .add_filter(
            t!("Pictures"),
            &["jpg", "jpeg", "png", "webp", "gif", "bmp"],
        )
        .pick_file()?;
    match std::fs::metadata(&path) {
        Ok(meta) if meta.len() <= 30 * 1024 * 1024 => {}
        _ => {
            app.notify(t!("That picture is too big"));
            return None;
        }
    }
    match std::fs::read(&path) {
        Ok(bytes) => Some(Picked {
            path,
            bytes: Arc::from(bytes),
        }),
        Err(error) => {
            crate::paths::debug_log(&format!("groups: picture not read: {}", error.kind()));
            app.notify(t!("That picture could not be read"));
            None
        }
    }
}

/// The picture slot of a form: the picked picture, or a camera on a faint disc; `round` for a
/// group, a rounded square for a community. Returns whether it was clicked.
fn picture_slot(ui: &mut Ui, picked: &Option<Picked>, round: bool, label: &str) -> bool {
    const SIDE: f32 = 112.0;
    let width = ui.available_width();
    let (slot, _) = ui.allocate_exact_size(vec2(width, SIDE + 8.0), Sense::hover());
    let rect = Rect::from_center_size(slot.center(), vec2(SIDE, SIDE));
    let radius = if round { SIDE / 2.0 } else { 24.0 };
    let response = ui
        .interact(rect, egui::Id::unique("tools-picture"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label);
    match picked {
        Some(picked) => {
            ui.painter().rect_filled(rect, radius, theme::SELECTED);
            let uri = crate::ui::bytes_uri("new-group-picture", &picked.bytes);
            egui::Image::from_bytes(uri, egui::load::Bytes::Shared(picked.bytes.clone()))
                .corner_radius(radius)
                .show_loading_spinner(false)
                .fit_to_exact_size(rect.size())
                .paint_at(ui, rect);
            if response.hovered() {
                ui.painter()
                    .rect_filled(rect, radius, Color32::from_black_alpha(140));
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    glyph::CAMERA,
                    theme::icon(24.0),
                    theme::BRIGHT,
                );
            }
        }
        None => {
            let fill = if response.hovered() {
                theme::SELECTED
            } else {
                theme::INPUT
            };
            ui.painter().rect_filled(rect, radius, fill);
            ui.painter().text(
                rect.center() - vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                glyph::CAMERA,
                theme::icon(24.0),
                theme::MUTED,
            );
            let galley = ui.painter().layout(
                label.to_owned(),
                FontId::proportional(11.5),
                theme::MUTED,
                SIDE - 16.0,
            );
            let size = galley.size();
            ui.painter().galley(
                pos2(rect.center().x - size.x / 2.0, rect.center().y + 6.0),
                galley,
                theme::MUTED,
            );
        }
    }
    response.clicked()
}

// ---- A new group's people -------------------------------------------------------------------

#[derive(Default)]
pub struct Members {
    pub search: String,
    /// The people picked, in the order they were.
    pub chosen: Vec<String>,
    people: PeopleCache,
}

impl Members {
    pub fn toggle(&mut self, jid: &str) {
        if let Some(at) = self.chosen.iter().position(|c| c == jid) {
            self.chosen.remove(at);
        } else {
            self.chosen.push(jid.to_owned());
        }
    }
}

pub fn members_page(app: &mut App, ui: &mut Ui, page: &mut Members) -> Flow {
    if header(ui, t!("Add group members")) {
        return Flow::Back;
    }
    let width = ui.available_width();
    let people = page.people.get(app);
    if !page.chosen.is_empty() {
        ui.add_space(10.0);
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_space(12.0);
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for jid in &page.chosen {
                let name = people
                    .iter()
                    .find(|p| &p.jid == jid)
                    .map_or_else(|| app.person_name(jid), |p| p.name.clone());
                if chip(app, ui, jid, &name) {
                    remove = Some(jid.clone());
                }
            }
        });
        if let Some(jid) = remove {
            page.toggle(&jid);
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        crate::ui::search_field(
            ui,
            &mut page.search,
            egui::Id::unique("new-group-search"),
            t!("Search name or number"),
            width - 24.0,
        );
    });
    ui.add_space(6.0);
    let found = listed(&people, &page.search);
    let heights: Vec<f32> = found
        .iter()
        .map(|l| match l {
            Listed::Letter(_) => LETTER,
            Listed::Person(_) => ROW,
        })
        .collect();
    let mut toggled = None;
    let chosen = page.chosen.clone();
    rows(
        ui,
        "new-group-people",
        &heights,
        ui.available_height() - 64.0,
        |ui, index, rect| match found[index] {
            Listed::Letter(letter) => heading(ui, rect, &letter.to_string(), theme::ACCENT),
            Listed::Person(i) => {
                let person = &people[i];
                let on = chosen.contains(&person.jid);
                if chat_row(
                    app,
                    ui,
                    rect,
                    &person.jid,
                    &person.name,
                    &person.number,
                    Some(on),
                )
                .clicked()
                {
                    toggled = Some(person.jid.clone());
                }
            }
        },
    );
    if found.is_empty() {
        ui.label(RichText::new(t!("No contacts found")).color(theme::MUTED));
    }
    if let Some(jid) = toggled {
        page.toggle(&jid);
    }
    let mut next = false;
    bottom_bar(ui, |ui| {
        let count = if page.chosen.is_empty() {
            String::new()
        } else {
            tn!("{n} selected|{n} selected", n = page.chosen.len())
        };
        ui.label(RichText::new(count).color(theme::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            next = pill(ui, t!("Next"), !page.chosen.is_empty(), false).clicked();
        });
    });
    if next {
        return Flow::Push(Page::Group(GroupForm::new(page.chosen.clone())));
    }
    Flow::Stay
}

/// A picked person above the search: their picture, name and a cross. Returns whether the
/// cross (or the chip) was clicked.
fn chip(app: &mut App, ui: &mut Ui, jid: &str, name: &str) -> bool {
    let font = FontId::proportional(13.0);
    let galley = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font, theme::TEXT);
    let text_width = galley.size().x.min(140.0);
    let size = vec2(4.0 + 24.0 + 6.0 + text_width + 6.0 + 14.0 + 8.0, 30.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let fill = if response.hovered() {
        theme::SELECTED
    } else {
        theme::INPUT
    };
    ui.painter().rect_filled(rect, 15.0, fill);
    let picture =
        Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(24.0, 24.0));
    crate::ui::avatar(app, ui, picture, jid, name);
    crate::ui::paint_text(
        ui,
        pos2(picture.right() + 6.0, rect.center().y),
        name,
        FontId::proportional(13.0),
        theme::TEXT,
        text_width,
    );
    ui.painter().text(
        pos2(rect.right() - 14.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::CLOSE,
        theme::icon(9.0),
        if response.hovered() {
            theme::BRIGHT
        } else {
            theme::MUTED
        },
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t!("Remove"))
        .clicked()
}

/// A bar at the panel's foot, a faint line over it.
fn bottom_bar(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    let (bar, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().hline(
        bar.x_range(),
        bar.top() + 0.5,
        Stroke::new(1.0, theme::LINE),
    );
    let inner = bar.shrink2(vec2(20.0, 0.0));
    let mut bar_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add(&mut bar_ui);
}

// ---- A new group's name ---------------------------------------------------------------------

pub struct GroupForm {
    pub members: Vec<String>,
    pub name: String,
    /// Disappearing messages, in seconds (0: off).
    pub ephemeral: u32,
    pub picture: Option<Picked>,
    pub creating: bool,
    pub error: Option<String>,
    focus: bool,
}

impl GroupForm {
    pub fn new(members: Vec<String>) -> Self {
        Self {
            members,
            name: String::new(),
            ephemeral: 0,
            picture: None,
            creating: false,
            error: None,
            focus: true,
        }
    }

    pub fn spec(&self) -> GroupSpec {
        GroupSpec {
            name: self.name.trim().to_owned(),
            members: self.members.clone(),
            ephemeral: self.ephemeral,
            picture: self.picture.as_ref().map(|p| p.path.clone()),
        }
    }
}

pub fn group_page(app: &mut App, ui: &mut Ui, form: &mut GroupForm) -> Flow {
    if header(ui, t!("New group")) {
        return Flow::Back;
    }
    let mut create = false;
    let mut pick = false;
    egui::ScrollArea::vertical()
        .id_salt("new-group-form")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(24.0);
            pick = picture_slot(ui, &form.picture, true, t!("Add group icon"));
            ui.add_space(20.0);
            padded(ui, |ui| {
                let name = field(
                    ui,
                    t!("Group name"),
                    &mut form.name,
                    "group-name",
                    t!("Group subject"),
                    NAME_LIMIT,
                    1,
                );
                if form.focus {
                    name.request_focus();
                    form.focus = false;
                }
                ui.label(
                    RichText::new(t!("Disappearing messages"))
                        .size(12.5)
                        .color(theme::MUTED),
                );
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for seconds in EPHEMERAL {
                        if crate::ui::lists::chip(ui, ephemeral_label(seconds), form.ephemeral == seconds)
                            .clicked()
                        {
                            form.ephemeral = seconds;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(t!(
                        "New messages in the group disappear after this time. Anyone in the group can change it."
                    ))
                    .size(12.5)
                    .color(theme::FAINT),
                );
                ui.add_space(18.0);
                ui.label(
                    RichText::new(tn!(
                        "Members: you and {n} more|Members: you and {n} more",
                        n = form.members.len()
                    ))
                    .size(13.5)
                    .color(theme::MUTED),
                );
                ui.add_space(4.0);
                member_faces(app, ui, &form.members);
                ui.add_space(20.0);
                error_line(ui, &form.error);
                create = pill(
                    ui,
                    t!("Create group"),
                    !form.name.trim().is_empty(),
                    form.creating,
                )
                .clicked();
            });
            ui.add_space(20.0);
        });
    if pick && let Some(picked) = pick_picture(app) {
        form.picture = Some(picked);
    }
    if create {
        form.creating = true;
        form.error = None;
        app.send(Command::Groups(GroupsCommand::CreateGroup(form.spec())));
    }
    Flow::Stay
}

/// The members' pictures in a row, as many as fit.
fn member_faces(app: &mut App, ui: &mut Ui, members: &[String]) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
    let fits = ((width / 30.0) as usize).max(1);
    for (index, jid) in members.iter().take(fits).enumerate() {
        let center = pos2(rect.left() + 16.0 + index as f32 * 30.0, rect.center().y);
        ui.painter().circle_filled(center, 16.0, theme::LIST);
        let name = app.person_name(jid);
        crate::ui::avatar(
            app,
            ui,
            Rect::from_center_size(center, vec2(30.0, 30.0)),
            jid,
            &name,
        );
    }
}

// ---- A new community ------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct CommunityForm {
    pub name: String,
    pub description: String,
    pub picture: Option<Picked>,
    focused: bool,
}

pub fn community_page(app: &mut App, ui: &mut Ui, form: &mut CommunityForm) -> Flow {
    if header(ui, t!("New community")) {
        return Flow::Back;
    }
    let mut next = false;
    let mut pick = false;
    egui::ScrollArea::vertical()
        .id_salt("new-community-form")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(24.0);
            pick = picture_slot(ui, &form.picture, false, t!("Add community icon"));
            ui.add_space(20.0);
            padded(ui, |ui| {
                let name = field(
                    ui,
                    t!("Community name"),
                    &mut form.name,
                    "community-name",
                    "",
                    NAME_LIMIT,
                    1,
                );
                if !form.focused {
                    name.request_focus();
                    form.focused = true;
                }
                field(
                    ui,
                    t!("Description"),
                    &mut form.description,
                    "community-description",
                    t!("What is this community about? Add rules, links or how to join."),
                    DESCRIPTION_LIMIT,
                    4,
                );
                ui.label(
                    RichText::new(t!(
                        "Communities bring members together in topic-based groups. Its announcements group reaches everyone in it."
                    ))
                    .size(12.5)
                    .color(theme::FAINT),
                );
                ui.add_space(20.0);
                next = pill(ui, t!("Next"), !form.name.trim().is_empty(), false).clicked();
            });
            ui.add_space(20.0);
        });
    if pick && let Some(picked) = pick_picture(app) {
        form.picture = Some(picked);
    }
    if next {
        return Flow::Push(Page::LinkGroups(GroupPicker::new(LinkTarget::New(
            form.clone(),
        ))));
    }
    Flow::Stay
}

// ---- Existing groups for a community --------------------------------------------------------

/// Where the picked groups go.
pub enum LinkTarget {
    /// A community still to create, with its form.
    New(CommunityForm),
    /// A community that exists.
    Existing(ChatId),
}

pub struct GroupPicker {
    pub target: LinkTarget,
    pub search: String,
    pub chosen: Vec<ChatId>,
    pub busy: bool,
    pub error: Option<String>,
}

impl GroupPicker {
    pub fn new(target: LinkTarget) -> Self {
        Self {
            target,
            search: String::new(),
            chosen: Vec::new(),
            busy: false,
            error: None,
        }
    }
}

/// The groups that can go into a community: ours, still joined, in no community yet, newest
/// first.
pub fn linkable(app: &App) -> Vec<(ChatId, String)> {
    let mut groups: Vec<&crate::model::Chat> = app
        .chats
        .iter()
        .filter(|c| c.kind == ChatKind::Group && !c.left && c.community.is_none())
        .filter(|c| !app.communities.contains_key(&c.id))
        .collect();
    groups.sort_by_key(|c| std::cmp::Reverse(c.last_ts));
    groups
        .into_iter()
        .map(|c| (c.id.clone(), app.chat_title(c)))
        .collect()
}

pub fn link_page(app: &mut App, ui: &mut Ui, page: &mut GroupPicker) -> Flow {
    if header(ui, t!("Add existing groups")) {
        return Flow::Back;
    }
    let width = ui.available_width();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        crate::ui::search_field(
            ui,
            &mut page.search,
            egui::Id::unique("link-groups-search"),
            t!("Search groups"),
            width - 24.0,
        );
    });
    ui.add_space(6.0);
    let query = crate::search::fold(page.search.trim());
    let groups: Vec<(ChatId, String)> = linkable(app)
        .into_iter()
        .filter(|(_, title)| query.is_empty() || crate::search::fold(title).contains(&query))
        .collect();
    let mut heights = vec![48.0];
    heights.extend(groups.iter().map(|_| ROW));
    let mut toggled = None;
    let chosen = page.chosen.clone();
    let footer = if page.error.is_some() { 96.0 } else { 64.0 };
    rows(
        ui,
        "link-groups",
        &heights,
        ui.available_height() - footer,
        |ui, index, rect| {
            if index == 0 {
                crate::ui::new_chat::note(
                    ui,
                    rect,
                    t!("Only groups you admin can be added; the others ask their admins."),
                );
                return;
            }
            let (jid, title) = &groups[index - 1];
            if chat_row(app, ui, rect, jid, title, "", Some(chosen.contains(jid))).clicked() {
                toggled = Some(jid.clone());
            }
        },
    );
    if let Some(jid) = toggled {
        if let Some(at) = page.chosen.iter().position(|c| *c == jid) {
            page.chosen.remove(at);
        } else {
            page.chosen.push(jid);
        }
    }
    if page.error.is_some() {
        ui.add_space(6.0);
        padded(ui, |ui| error_line(ui, &page.error));
    }
    let mut go = false;
    let new = matches!(page.target, LinkTarget::New(_));
    bottom_bar(ui, |ui| {
        let count = if page.chosen.is_empty() {
            String::new()
        } else {
            tn!("{n} selected|{n} selected", n = page.chosen.len())
        };
        ui.label(RichText::new(count).color(theme::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (label, ready) = if new {
                (t!("Create community"), true)
            } else {
                (t!("Add groups"), !page.chosen.is_empty())
            };
            go = pill(ui, label, ready, page.busy).clicked();
        });
    });
    if go {
        page.busy = true;
        page.error = None;
        let command = match &page.target {
            LinkTarget::New(form) => GroupsCommand::CreateCommunity(CommunitySpec {
                name: form.name.trim().to_owned(),
                description: form.description.trim().to_owned(),
                picture: form.picture.as_ref().map(|p| p.path.clone()),
                groups: page.chosen.clone(),
            }),
            LinkTarget::Existing(community) => GroupsCommand::LinkGroups {
                community: community.clone(),
                groups: page.chosen.clone(),
            },
        };
        app.send(Command::Groups(command));
    }
    Flow::Stay
}

/// Demo scenes: `new-group` (two people picked), `new-group-details` (named, 7 days),
/// `new-community` (named and described) and `new-community-groups` (two groups picked).
pub fn demo(app: &mut App, ctx: &egui::Context, scene: &str) {
    use crate::ui::new_chat::open;
    let people = crate::ui::new_chat::people(app);
    let picked: Vec<String> = people
        .iter()
        .filter(|p| ["Ana Pérez", "Nico Gómez", "Sofi"].contains(&p.name.as_str()))
        .map(|p| p.jid.clone())
        .collect();
    match scene {
        "new-group" => {
            app.close_chat(ctx);
            let mut members = Members::default();
            for jid in picked.iter().take(2) {
                members.toggle(jid);
            }
            open(app, Page::Members(members));
        }
        "new-group-details" => {
            app.close_chat(ctx);
            let mut form = GroupForm::new(picked);
            form.name = "Asado del sábado 🔥".to_owned();
            form.ephemeral = 604_800;
            form.focus = false;
            open(app, Page::Group(form));
        }
        "new-community" | "new-community-groups" => {
            app.close_chat(ctx);
            let form = CommunityForm {
                name: "Vecinos de Palermo".to_owned(),
                description: "Avisos del barrio, ferias y seguridad. Sin spam, por favor 🙏"
                    .to_owned(),
                picture: None,
                focused: true,
            };
            if scene == "new-community" {
                open(app, Page::Community(form));
            } else {
                let mut picker = GroupPicker::new(LinkTarget::New(form));
                picker.chosen = linkable(app)
                    .into_iter()
                    .take(2)
                    .map(|(id, _)| id)
                    .collect();
                open(app, Page::LinkGroups(picker));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_free_groups_go_into_a_community() {
        let window = crate::ui::tests::Window::demo();
        let groups = linkable(&window.app);
        let names: Vec<&str> = groups.iter().map(|(_, n)| n.as_str()).collect();
        assert!(names.contains(&"Fútbol de los jueves"), "{names:?}");
        // The community's own groups are in one already.
        assert!(
            !names.iter().any(|n| n.starts_with("Devs del Norte")),
            "{names:?}"
        );
        assert!(
            groups
                .iter()
                .all(|(id, _)| ChatKind::of(id) == ChatKind::Group)
        );
    }

    #[test]
    fn a_group_starts_with_its_people_and_settings() {
        let mut members = Members::default();
        members.toggle("1@s.whatsapp.net");
        members.toggle("2@s.whatsapp.net");
        members.toggle("1@s.whatsapp.net");
        assert_eq!(members.chosen, ["2@s.whatsapp.net"]);
        let mut form = GroupForm::new(members.chosen.clone());
        form.name = "  Asado  ".to_owned();
        form.ephemeral = EPHEMERAL[2];
        let spec = form.spec();
        assert_eq!(spec.name, "Asado");
        assert_eq!(spec.members, ["2@s.whatsapp.net"]);
        assert_eq!(spec.ephemeral, 604_800);
        assert_eq!(ephemeral_label(spec.ephemeral), "7 days");
    }
}
