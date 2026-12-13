//! The chat list's panels. "New chat": search by name, number or @username, a dial pad, new
//! group, community and contact, messaging yourself and every contact under its letter.
//! "New contact": a name and a number, saved to the account (and the phone's address book).
//! A panel takes the left side of the section it was opened in, one page over the other, until
//! its back arrow; the group and community pages are in `crate::ui::new_group`, a community's
//! groups in `crate::ui::communities`. Lookups and saves go out only when a button is pressed.

use std::sync::Arc;

use egui::{Align2, FontId, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke, TextEdit, Ui};
use egui::{pos2, vec2};

use crate::app::{App, Section};
use crate::model::{ChatId, ChatKind, phone_label};
use crate::session::{Command, ContactSpec, Found, GroupsCommand, GroupsEvent, Joined};
use crate::theme::{self, glyph};
use crate::ui::new_group::{CommunityForm, GroupForm, GroupPicker, Members};
use crate::ui::{icon_button, paint_text};

/// What the chat list's own tools keep between frames.
#[derive(Default)]
pub struct ChatTools {
    /// The pages over the left side (new chat, group, community, contact, a community's groups).
    pub drawer: Option<Drawer>,
    /// Select chats mode (`crate::ui::select`).
    pub selection: Option<crate::ui::select::Selection>,
    /// The communities section's lists and what the server said about them.
    pub communities: crate::ui::communities::View,
    /// "Send document": the chat to send it to, being picked (`crate::ui::start`).
    pub send_document: Option<crate::ui::start::ChatPicker>,
    /// The demo's menu drawn open: `"chats"` (the header's ⋮) or `"lists"` (the filters' ▾).
    pub demo_menu: Option<&'static str>,
}

/// Pages over the left side of one section: the top one is shown, the back arrow goes to the
/// one under it.
pub struct Drawer {
    pub section: Section,
    pub pages: Vec<Page>,
}

pub enum Page {
    NewChat(NewChat),
    Contact(ContactForm),
    /// A new group's people.
    Members(Members),
    /// A new group's name, picture and disappearing messages.
    Group(GroupForm),
    /// A new community's name, description and picture.
    Community(CommunityForm),
    /// Existing groups for a new community or an existing one.
    LinkGroups(GroupPicker),
    /// All of a community's groups, the ones to join too.
    CommunityGroups(crate::ui::communities::GroupsPage),
}

/// What a page asks for once drawn.
pub enum Flow {
    Stay,
    /// Back to the page under it (or out of the panel).
    Back,
    /// Out of the panel altogether.
    Close,
    /// Another page over this one.
    Push(Page),
}

/// Opens `page` over the left side of the section shown now.
pub fn open(app: &mut App, page: Page) {
    app.tools.selection = None;
    let section = app.section;
    match app.tools.drawer.as_mut() {
        Some(drawer) if drawer.section == section => drawer.pages.push(page),
        _ => {
            app.tools.drawer = Some(Drawer {
                section,
                pages: vec![page],
            })
        }
    }
}

/// Opens the new chat page.
pub fn open_new_chat(app: &mut App) {
    open(
        app,
        Page::NewChat(NewChat {
            focus: true,
            ..Default::default()
        }),
    );
}

/// Whether a panel covers the left side now; a panel of another section is closed.
pub fn shown(app: &mut App) -> bool {
    if app
        .tools
        .drawer
        .as_ref()
        .is_some_and(|d| d.section != app.section || d.pages.is_empty())
    {
        app.tools.drawer = None;
    }
    app.tools.drawer.is_some()
}

/// Draws the panel's top page.
pub fn show(app: &mut App, ui: &mut Ui) {
    let Some(mut page) = app.tools.drawer.as_mut().and_then(|d| d.pages.pop()) else {
        return;
    };
    let flow = match &mut page {
        Page::NewChat(p) => new_chat_page(app, ui, p),
        Page::Contact(p) => contact_page(app, ui, p),
        Page::Members(p) => crate::ui::new_group::members_page(app, ui, p),
        Page::Group(p) => crate::ui::new_group::group_page(app, ui, p),
        Page::Community(p) => crate::ui::new_group::community_page(app, ui, p),
        Page::LinkGroups(p) => crate::ui::new_group::link_page(app, ui, p),
        Page::CommunityGroups(p) => crate::ui::communities::groups_page(app, ui, p),
    };
    // Opening a chat may have closed the panel meanwhile.
    let Some(drawer) = app.tools.drawer.as_mut() else {
        return;
    };
    match flow {
        Flow::Stay => drawer.pages.push(page),
        Flow::Back => {
            if drawer.pages.is_empty() {
                app.tools.drawer = None;
            }
        }
        Flow::Close => app.tools.drawer = None,
        Flow::Push(next) => {
            drawer.pages.push(page);
            drawer.pages.push(next);
        }
    }
}

fn top(app: &mut App) -> Option<&mut Page> {
    app.tools.drawer.as_mut().and_then(|d| d.pages.last_mut())
}

/// Opens a chat picked in a panel, and closes the panel.
pub fn open_chat(app: &mut App, ctx: &egui::Context, chat: ChatId) {
    app.tools.drawer = None;
    app.open_chat(ctx, chat);
}

/// Answers from the session about lookups, new groups, communities and contacts.
pub fn event(app: &mut App, ctx: &egui::Context, event: GroupsEvent) {
    match event {
        GroupsEvent::Found { query, result } => {
            let Some(Page::NewChat(page)) = top(app) else {
                return;
            };
            if page.looking.as_deref() != Some(query.as_str()) {
                return;
            }
            page.looking = None;
            let username = query.starts_with('@');
            match result {
                Ok(Found::Chat(chat)) => open_chat(app, ctx, chat),
                Ok(Found::Nobody) => {
                    page.answer = Some(if username {
                        t!("No one on WhatsApp has this username").to_owned()
                    } else {
                        t!("This phone number isn't on WhatsApp").to_owned()
                    });
                }
                Ok(Found::KeyRequired) => {
                    page.key.get_or_insert_with(String::new);
                    page.answer = Some(
                        t!("This username has a key: ask its owner for it and type it below.")
                            .to_owned(),
                    );
                }
                Err(error) => page.answer = Some(t!("Not found: {error}", error = error)),
            }
        }
        GroupsEvent::Created { community, result } => {
            let busy = match top(app) {
                Some(Page::Group(form)) => Some(&mut form.creating),
                Some(Page::LinkGroups(picker)) => Some(&mut picker.busy),
                _ => None,
            };
            if let Some(busy) = busy {
                *busy = false;
            }
            match result {
                Ok(chat) => {
                    app.notify(if community {
                        t!("Community created")
                    } else {
                        t!("Group created")
                    });
                    app.reload();
                    open_chat(app, ctx, chat);
                }
                Err(error) => match top(app) {
                    Some(Page::Group(form)) => form.error = Some(error),
                    Some(Page::LinkGroups(picker)) => picker.error = Some(error),
                    _ => app.notify(t!("Not created: {error}", error = error)),
                },
            }
        }
        GroupsEvent::Linked { community, result } => {
            if let Some(Page::LinkGroups(picker)) = top(app) {
                picker.busy = false;
                if let Err(error) = &result {
                    picker.error = Some(error.clone());
                } else if let Some(drawer) = app.tools.drawer.as_mut() {
                    drawer.pages.pop();
                }
            }
            match result {
                Ok((added, 0)) => {
                    app.notify(tn!(
                        "{n} group added to the community|{n} groups added to the community",
                        n = added
                    ));
                }
                Ok((_, refused)) => app.notify(tn!(
                    "{n} group could not be added: only its admins can add it|{n} groups could not be added: only their admins can add them",
                    n = refused
                )),
                Err(_) => {}
            }
            app.reload();
            app.tools.communities.subgroups.remove(&community);
        }
        GroupsEvent::Subgroups { community, result } => {
            app.tools.communities.subgroups.insert(community, result);
        }
        GroupsEvent::Joined {
            community,
            group,
            result,
        } => {
            app.tools.communities.joining.remove(&group);
            match result {
                Ok(Joined::Member) => {
                    app.notify(t!("You joined the group"));
                    app.reload();
                }
                Ok(Joined::Requested) => app.notify(t!(
                    "Request sent: the community's admins approve new members"
                )),
                Err(error) => app.notify(t!("Could not join the group: {error}", error = error)),
            }
            app.tools.communities.subgroups.remove(&community);
        }
        GroupsEvent::ContactSaved(result) => {
            let Some(Page::Contact(form)) = top(app) else {
                if let Err(error) = result {
                    app.notify(t!("Contact not saved: {error}", error = error));
                }
                return;
            };
            form.saving = false;
            match result {
                Ok(_) => {
                    if let Some(drawer) = app.tools.drawer.as_mut() {
                        drawer.pages.pop();
                        if drawer.pages.is_empty() {
                            app.tools.drawer = None;
                        }
                    }
                    app.notify(t!("Contact saved"));
                    app.reload();
                }
                Err(error) => form.error = Some(error),
            }
        }
    }
}

// ---- Pieces the panels share ----------------------------------------------------------------

/// A page's header: the back arrow and its title. Returns whether the arrow was clicked.
pub(crate) fn header(ui: &mut Ui, title: &str) -> bool {
    let full = ui.max_rect();
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, theme::LINE),
    );
    let (bar, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
    let back = icon_button(&mut button_ui, glyph::BACK, t!("Back"), 34.0).clicked();
    paint_text(
        ui,
        pos2(bar.left() + 62.0, bar.center().y),
        title,
        theme::bold(17.0),
        theme::BRIGHT,
        bar.width() - 62.0 - 16.0,
    );
    back
}

/// A clickable row the full width of the list.
pub(crate) fn row(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
) -> egui::Response {
    let response = ui
        .interact(rect, egui::Id::unique(("tools-row", id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    response
}

/// A row with a round mint icon: "New group", "New contact"…; a spinner while `busy`.
pub(crate) fn action_row(
    ui: &mut Ui,
    rect: Rect,
    icon: &str,
    label: &str,
    busy: bool,
) -> egui::Response {
    let response = row(ui, rect, ("action", label));
    let center = pos2(rect.left() + 38.0, rect.center().y);
    ui.painter().circle_filled(center, 22.0, theme::ACCENT);
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        icon,
        theme::icon(18.0),
        theme::CHAT,
    );
    let left = rect.left() + 74.0;
    let right = if busy {
        let spinner =
            Rect::from_center_size(pos2(rect.right() - 28.0, rect.center().y), vec2(18.0, 18.0));
        ui.put(spinner, egui::Spinner::new().size(18.0).color(theme::MUTED));
        spinner.left() - 8.0
    } else {
        rect.right() - 16.0
    };
    paint_text(
        ui,
        pos2(left, rect.center().y),
        label,
        FontId::proportional(15.5),
        theme::BRIGHT,
        right - left,
    );
    response
}

/// A person or group: the picture, the name and a second line, and a tick when `tick` says.
pub(crate) fn chat_row(
    app: &mut App,
    ui: &mut Ui,
    rect: Rect,
    jid: &str,
    name: &str,
    detail: &str,
    tick: Option<bool>,
) -> egui::Response {
    let response = row(ui, rect, ("chat", jid));
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(44.0, 44.0));
    crate::ui::avatar(app, ui, picture, jid, name);
    let left = rect.left() + 74.0;
    let right = match tick {
        Some(on) => {
            let center = pos2(rect.right() - 28.0, rect.center().y);
            paint_tick(ui, center, on);
            center.x - 20.0
        }
        None => rect.right() - 16.0,
    };
    let (name_y, detail_y) = if detail.is_empty() {
        (rect.center().y, 0.0)
    } else {
        (rect.center().y - 10.0, rect.center().y + 12.0)
    };
    paint_text(
        ui,
        pos2(left, name_y),
        name,
        FontId::proportional(15.5),
        theme::BRIGHT,
        right - left,
    );
    if !detail.is_empty() {
        paint_text(
            ui,
            pos2(left, detail_y),
            detail,
            FontId::proportional(13.0),
            theme::MUTED,
            right - left,
        );
    }
    ui.painter().hline(
        left..=rect.right(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, theme::LINE.gamma_multiply(0.6)),
    );
    response
}

/// A square tick box: mint with a check when on, an outline when off.
pub(crate) fn paint_tick(ui: &Ui, center: Pos2, on: bool) {
    let tick = Rect::from_center_size(center, vec2(20.0, 20.0));
    if on {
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
}

/// A small heading inside a list ("Contacts on WhatsApp", a letter).
pub(crate) fn heading(ui: &Ui, rect: Rect, text: &str, color: egui::Color32) {
    paint_text(
        ui,
        pos2(rect.left() + 26.0, rect.center().y + 4.0),
        text,
        theme::bold(13.0),
        color,
        rect.width() - 42.0,
    );
}

/// A line of muted text inside a list, wrapped.
pub(crate) fn note(ui: &Ui, rect: Rect, text: &str) {
    let galley = ui.painter().layout(
        text.to_owned(),
        FontId::proportional(13.5),
        theme::MUTED,
        rect.width() - 52.0,
    );
    let size = galley.size();
    ui.painter().galley(
        pos2(rect.left() + 26.0, rect.center().y - size.y / 2.0),
        galley,
        theme::MUTED,
    );
}

/// A list of rows of these heights, of which only those in view are drawn, at most
/// `max_height` tall. `draw` gets each row's index and place.
pub(crate) fn rows(
    ui: &mut Ui,
    id: &str,
    heights: &[f32],
    max_height: f32,
    mut draw: impl FnMut(&mut Ui, usize, Rect),
) {
    let total: f32 = heights.iter().sum();
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(max_height.max(0.0))
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let width = ui.available_width();
            let (area, _) = ui.allocate_exact_size(vec2(width, total), Sense::hover());
            let mut y = 0.0;
            for (index, height) in heights.iter().enumerate() {
                if y > viewport.max.y {
                    break;
                }
                if y + height >= viewport.min.y {
                    let rect = Rect::from_min_size(area.min + vec2(0.0, y), vec2(width, *height));
                    draw(ui, index, rect);
                }
                y += height;
            }
        });
}

/// Contents with room on both sides, as forms have them.
pub(crate) fn padded<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.set_width(width - 48.0);
            add(ui)
        })
        .inner
    })
    .inner
}

/// A form's text field under its label, with how many characters are left of `limit`.
pub(crate) fn field(
    ui: &mut Ui,
    label: &str,
    text: &mut String,
    id: &str,
    hint: &str,
    limit: usize,
    lines: usize,
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.5).color(theme::MUTED));
        if limit > 0 {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let left = limit.saturating_sub(text.chars().count());
                ui.label(
                    RichText::new(left.to_string())
                        .size(12.0)
                        .color(theme::FAINT),
                );
            });
        }
    });
    ui.add_space(2.0);
    let response = Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let edit = if lines > 1 {
                TextEdit::multiline(text).desired_rows(lines)
            } else {
                TextEdit::singleline(text)
            };
            let edit = edit
                .id(egui::Id::unique(("tools-field", id)))
                .hint_text(hint)
                .frame(Frame::NONE)
                .desired_width(ui.available_width());
            let edit = if limit > 0 {
                edit.char_limit(limit)
            } else {
                edit
            };
            ui.add(edit)
        })
        .inner;
    ui.add_space(14.0);
    response
}

/// A mint pill button with its label, dimmed while it cannot be used; a spinner while `busy`.
pub(crate) fn pill(ui: &mut Ui, label: &str, enabled: bool, busy: bool) -> egui::Response {
    let ready = enabled && !busy;
    let color = if ready { theme::CHAT } else { theme::FAINT };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), FontId::proportional(14.5), color);
    let size = vec2((galley.size().x + 40.0).max(110.0), 34.0);
    let sense = if ready {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let fill = match (ready, response.hovered()) {
        (true, true) => theme::ACCENT.gamma_multiply(0.85),
        (true, false) => theme::ACCENT,
        (false, _) => theme::INPUT,
    };
    ui.painter().rect_filled(rect, 17.0, fill);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    let response = if ready {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response
    };
    if busy {
        let spinner = Rect::from_center_size(
            pos2(response.rect.right() + 20.0, response.rect.center().y),
            vec2(16.0, 16.0),
        );
        ui.put(spinner, egui::Spinner::new().size(16.0).color(theme::MUTED));
    }
    response
}

/// A tick and its label, clicked as one.
pub(crate) fn tick_line(ui: &mut Ui, label: &str, on: &mut bool) {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    paint_tick(ui, pos2(rect.left() + 10.0, rect.center().y), *on);
    paint_text(
        ui,
        pos2(rect.left() + 30.0, rect.center().y),
        label,
        FontId::proportional(14.5),
        theme::TEXT,
        width - 30.0,
    );
    if response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *on = !*on;
    }
}

/// Text in red, wrapped, when there is an error to say.
pub(crate) fn error_line(ui: &mut Ui, error: &Option<String>) {
    if let Some(error) = error {
        ui.label(RichText::new(error).size(13.0).color(theme::RED));
        ui.add_space(8.0);
    }
}

// ---- People ---------------------------------------------------------------------------------

/// A saved contact.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub jid: String,
    pub name: String,
    /// The number to show; empty when only their LID is known.
    pub number: String,
    folded: String,
    digits: String,
}

impl Person {
    /// The letter the person is listed under: their name's first letter, else `#`.
    pub fn letter(&self) -> char {
        self.folded
            .chars()
            .next()
            .filter(|c| c.is_alphabetic())
            .map_or('#', |c| c.to_uppercase().next().unwrap_or(c))
    }

    /// Alphabetical, with the names that start with no letter (digits, emoji) last under "#", as
    /// on the phone.
    pub fn order(a: &Person, b: &Person) -> std::cmp::Ordering {
        (a.letter() == '#', &a.folded, &a.jid).cmp(&(b.letter() == '#', &b.folded, &b.jid))
    }

    /// Whether a search finds them: by their name (folded), or by digits of their number.
    pub fn matches(&self, folded_query: &str, digits: &str) -> bool {
        folded_query.is_empty()
            || self.folded.contains(folded_query)
            || (digits.len() >= 3 && self.digits.contains(digits))
    }
}

/// Every saved contact on WhatsApp but us, by name.
pub fn people(app: &App) -> Vec<Person> {
    let mut out: Vec<Person> = app
        .names
        .saved
        .iter()
        .filter(|(jid, _)| ChatKind::of(jid) == ChatKind::Direct)
        .filter(|(jid, _)| {
            jid.ends_with("@s.whatsapp.net")
                // A LID is listed when its number is not known; else under the number.
                || (jid.ends_with("@lid") && !app.names.aliases.contains_key(*jid))
        })
        .filter(|(jid, name)| !name.trim().is_empty() && !app.is_me(jid))
        .map(|(jid, name)| {
            let number = if jid.ends_with("@lid") {
                String::new()
            } else {
                phone_label(jid)
            };
            Person {
                jid: jid.clone(),
                name: name.trim().to_owned(),
                digits: crate::session::phone_digits(&number),
                number,
                folded: crate::search::fold(name.trim()),
            }
        })
        .collect();
    out.sort_by(Person::order);
    out
}

/// The contacts, read again when the names changed.
#[derive(Default)]
pub struct PeopleCache {
    read: Option<(usize, usize, Arc<Vec<Person>>)>,
}

impl PeopleCache {
    pub fn get(&mut self, app: &App) -> Arc<Vec<Person>> {
        let key = (app.names.saved.len(), app.names.aliases.len());
        match &self.read {
            Some((saved, aliases, people)) if (*saved, *aliases) == key => people.clone(),
            _ => {
                let people = Arc::new(people(app));
                self.read = Some((key.0, key.1, people.clone()));
                people
            }
        }
    }
}

/// One line of a list of contacts: a letter, or a contact (by index).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    Letter(char),
    Person(usize),
}

/// The contacts a search finds, each letter before its first one.
pub fn listed(people: &[Person], query: &str) -> Vec<Listed> {
    let folded = crate::search::fold(query.trim());
    let digits = crate::session::phone_digits(query);
    let mut out = Vec::new();
    let mut letter = None;
    for (index, person) in people.iter().enumerate() {
        if !person.matches(&folded, &digits) {
            continue;
        }
        let first = person.letter();
        if letter != Some(first) {
            letter = Some(first);
            out.push(Listed::Letter(first));
        }
        out.push(Listed::Person(index));
    }
    out
}

pub const ROW: f32 = 64.0;
pub const LETTER: f32 = 34.0;

// ---- New chat -------------------------------------------------------------------------------

#[derive(Default)]
pub struct NewChat {
    pub search: String,
    pub dial_pad: bool,
    /// The number or `@username` being looked up, as typed.
    pub looking: Option<String>,
    /// What the last lookup said.
    pub answer: Option<String>,
    /// The username asks for its key: the key typed so far.
    pub key: Option<String>,
    pub focus: bool,
    people: PeopleCache,
    /// The search the answer was for: a new one forgets it.
    answered: String,
}

/// One line of the new chat page.
#[derive(Clone, Debug, PartialEq)]
enum Line {
    NewGroup,
    NewCommunity,
    NewContact,
    /// "Chat with" a typed number.
    Number,
    /// "Search for" a typed @username.
    Username,
    Answer(String),
    Heading,
    Me,
    Listed(Listed),
    Nothing,
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Answer(_) | Line::Nothing => 52.0,
            Line::Heading => 40.0,
            Line::Listed(Listed::Letter(_)) => LETTER,
            _ => ROW,
        }
    }
}

fn new_chat_page(app: &mut App, ui: &mut Ui, page: &mut NewChat) -> Flow {
    if header(ui, t!("New chat")) {
        return Flow::Back;
    }
    let width = ui.available_width();
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let response = crate::ui::search_field(
            ui,
            &mut page.search,
            egui::Id::unique("new-chat-search"),
            t!("Search name, number or @username"),
            width - 24.0 - 42.0,
        );
        if page.focus {
            response.request_focus();
            page.focus = false;
        }
        let pad = icon_button(ui, glyph::DIAL_PAD, t!("Dial pad"), 34.0);
        if page.dial_pad {
            ui.painter()
                .circle_stroke(pad.rect.center(), 16.0, Stroke::new(1.0, theme::ACCENT));
        }
        if pad.clicked() {
            page.dial_pad = !page.dial_pad;
        }
    });
    if page.search != page.answered {
        page.answer = None;
        page.key = None;
        page.answered = page.search.clone();
    }
    if page.dial_pad {
        dial_pad(ui, &mut page.search);
    }
    let mut with_key = false;
    if let Some(key) = page.key.as_mut() {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            let typed = crate::ui::search_field(
                ui,
                key,
                egui::Id::unique("new-chat-username-key"),
                t!("Username key"),
                width - 24.0 - 118.0,
            );
            let ready = !key.trim().is_empty() && page.looking.is_none();
            let go = pill(ui, t!("Search"), ready, page.looking.is_some());
            with_key = ready
                && (go.clicked()
                    || (typed.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))));
        });
    }
    ui.add_space(6.0);

    let query = page.search.trim().to_owned();
    let people = page.people.get(app);
    let found = listed(&people, &query);
    let number = crate::session::looks_like_number(&query);
    let username = query.len() > 1 && query.starts_with('@') && !query.contains(' ');
    let me_too = query.is_empty() || {
        let folded = crate::search::fold(&query);
        crate::search::fold(&app.my_name).contains(&folded)
            || crate::search::fold(t!("Message yourself")).contains(&folded)
    };
    let mut lines = Vec::new();
    if query.is_empty() {
        lines.extend([Line::NewGroup, Line::NewCommunity, Line::NewContact]);
    }
    if number {
        lines.push(Line::Number);
    }
    if username {
        lines.push(Line::Username);
    }
    if let Some(answer) = &page.answer {
        lines.push(Line::Answer(answer.clone()));
    }
    if !found.is_empty() || (me_too && app.me.is_some()) {
        lines.push(Line::Heading);
    }
    if me_too && app.me.is_some() {
        lines.push(Line::Me);
    }
    lines.extend(found.iter().map(|l| Line::Listed(*l)));
    if lines.is_empty() || (found.is_empty() && !query.is_empty() && !number && !username) {
        lines.push(Line::Nothing);
    }
    let heights: Vec<f32> = lines.iter().map(Line::height).collect();
    let mut clicked = None;
    let looking = page.looking.is_some();
    rows(
        ui,
        "new-chat-rows",
        &heights,
        ui.available_height(),
        |ui, index, rect| {
            let line = &lines[index];
            let response = match line {
                Line::NewGroup => Some(action_row(ui, rect, glyph::PEOPLE, t!("New group"), false)),
                Line::NewCommunity => Some(action_row(
                    ui,
                    rect,
                    glyph::COMMUNITY,
                    t!("New community"),
                    false,
                )),
                Line::NewContact => Some(action_row(
                    ui,
                    rect,
                    glyph::ADD_PERSON,
                    t!("New contact"),
                    false,
                )),
                Line::Number => Some(action_row(
                    ui,
                    rect,
                    glyph::PHONE,
                    &t!("Chat with {number}", number = query),
                    looking,
                )),
                Line::Username => Some(action_row(
                    ui,
                    rect,
                    glyph::SEARCH,
                    &t!("Search for {username}", username = query),
                    looking,
                )),
                Line::Answer(text) => {
                    note(ui, rect, text);
                    None
                }
                Line::Nothing => {
                    note(ui, rect, t!("No contacts found"));
                    None
                }
                Line::Heading => {
                    heading(ui, rect, t!("Contacts on WhatsApp"), theme::MUTED);
                    None
                }
                Line::Me => {
                    let me = app.me.clone().unwrap_or_default();
                    let title = app.chat_title(&crate::model::Chat::new(me.clone()));
                    Some(chat_row(
                        app,
                        ui,
                        rect,
                        &me,
                        &title,
                        t!("Message yourself"),
                        None,
                    ))
                }
                Line::Listed(Listed::Letter(letter)) => {
                    heading(ui, rect, &letter.to_string(), theme::ACCENT);
                    None
                }
                Line::Listed(Listed::Person(i)) => {
                    let person = &people[*i];
                    Some(chat_row(
                        app,
                        ui,
                        rect,
                        &person.jid,
                        &person.name,
                        &person.number,
                        None,
                    ))
                }
            };
            if response.is_some_and(|r| r.clicked()) {
                clicked = Some(line.clone());
            }
        },
    );
    let ctx = ui.ctx().clone();
    if with_key && username {
        clicked = Some(Line::Username);
    }
    match clicked {
        Some(Line::NewGroup) => Flow::Push(Page::Members(Members::default())),
        Some(Line::NewCommunity) => Flow::Push(Page::Community(CommunityForm::default())),
        Some(Line::NewContact) => Flow::Push(Page::Contact(ContactForm::with_number(""))),
        Some(Line::Number) if page.looking.is_none() => {
            page.looking = Some(query.clone());
            page.answer = None;
            app.send(Command::Groups(GroupsCommand::FindNumber(query)));
            Flow::Stay
        }
        Some(Line::Username) if page.looking.is_none() => {
            page.looking = Some(query.clone());
            page.answer = None;
            app.send(Command::Groups(GroupsCommand::FindUsername {
                username: query.trim_start_matches('@').to_owned(),
                key: page.key.clone(),
            }));
            Flow::Stay
        }
        Some(Line::Me) => {
            let me = app.me.clone().unwrap_or_default();
            open_chat(app, &ctx, me);
            Flow::Close
        }
        Some(Line::Listed(Listed::Person(i))) => {
            open_chat(app, &ctx, people[i].jid.clone());
            Flow::Close
        }
        _ => Flow::Stay,
    }
}

/// The dial pad under the search: its keys type into it.
fn dial_pad(ui: &mut Ui, text: &mut String) {
    const KEYS: [&str; 12] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "+", "0", "⌫"];
    let width = ui.available_width();
    let (key_w, key_h, gap) = (64.0, 46.0, 10.0);
    let grid_w = key_w * 3.0 + gap * 2.0;
    let (area, _) =
        ui.allocate_exact_size(vec2(width, key_h * 4.0 + gap * 3.0 + 16.0), Sense::hover());
    let left = area.center().x - grid_w / 2.0;
    for (index, key) in KEYS.iter().enumerate() {
        let (col, line) = ((index % 3) as f32, (index / 3) as f32);
        let rect = Rect::from_min_size(
            pos2(
                left + col * (key_w + gap),
                area.top() + 8.0 + line * (key_h + gap),
            ),
            vec2(key_w, key_h),
        );
        let response = ui
            .interact(rect, egui::Id::unique(("dial-pad", index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(rect, key_h / 2.0, theme::HOVER);
        }
        if *key == "⌫" {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                glyph::BACKSPACE,
                theme::icon(18.0),
                theme::MUTED,
            );
        } else {
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                *key,
                FontId::proportional(22.0),
                theme::BRIGHT,
            );
        }
        if response.clicked() {
            if *key == "⌫" {
                text.pop();
            } else if *key != "+" || text.trim().is_empty() {
                text.push_str(key);
            }
        }
    }
}

// ---- New contact ----------------------------------------------------------------------------

pub struct ContactForm {
    pub first: String,
    pub last: String,
    pub number: String,
    /// Saved in the phone's address book too.
    pub to_phone: bool,
    pub saving: bool,
    pub error: Option<String>,
    focus: bool,
}

impl ContactForm {
    pub fn with_number(number: &str) -> Self {
        Self {
            first: String::new(),
            last: String::new(),
            number: number.to_owned(),
            to_phone: true,
            saving: false,
            error: None,
            focus: true,
        }
    }

    fn spec(&self) -> ContactSpec {
        ContactSpec {
            number: crate::session::phone_digits(&self.number),
            first: self.first.trim().to_owned(),
            last: self.last.trim().to_owned(),
            to_phone: self.to_phone,
        }
    }

    /// A name and a whole number.
    pub fn ready(&self) -> bool {
        let spec = self.spec();
        !spec.full_name().is_empty() && crate::session::looks_like_number(&self.number)
    }
}

fn contact_page(app: &mut App, ui: &mut Ui, form: &mut ContactForm) -> Flow {
    if header(ui, t!("New contact")) {
        return Flow::Back;
    }
    ui.add_space(20.0);
    let mut save = false;
    egui::ScrollArea::vertical()
        .id_salt("new-contact")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            padded(ui, |ui| {
                let first = field(
                    ui,
                    t!("First name"),
                    &mut form.first,
                    "contact-first",
                    "",
                    0,
                    1,
                );
                if form.focus {
                    first.request_focus();
                    form.focus = false;
                }
                field(
                    ui,
                    t!("Last name"),
                    &mut form.last,
                    "contact-last",
                    "",
                    0,
                    1,
                );
                field(
                    ui,
                    t!("Phone number"),
                    &mut form.number,
                    "contact-number",
                    t!("With the country code: +54 9 11 5555 0123"),
                    20,
                    1,
                );
                tick_line(ui, t!("Sync contact to phone"), &mut form.to_phone);
                ui.label(
                    RichText::new(t!(
                        "The contact is saved to your WhatsApp account, and to your phone's contacts when this is on."
                    ))
                    .size(12.5)
                    .color(theme::FAINT),
                );
                ui.add_space(18.0);
                error_line(ui, &form.error);
                if pill(ui, t!("Save"), form.ready(), form.saving).clicked() {
                    save = true;
                }
            });
        });
    if save {
        form.saving = true;
        form.error = None;
        app.send(Command::Groups(GroupsCommand::SaveContact(form.spec())));
    }
    Flow::Stay
}

/// Demo scenes of the panels and the chat list's tools.
pub fn demo(app: &mut App, ctx: &egui::Context, scene: &str) {
    match scene {
        "new-chat" => open_new_chat(app),
        "new-chat-dial" => {
            open_new_chat(app);
            if let Some(Page::NewChat(page)) = top(app) {
                page.focus = false;
                page.dial_pad = true;
                page.search = "+54 9 11 5555 0123".to_owned();
                page.answered = page.search.clone();
                page.answer = Some(t!("This phone number isn't on WhatsApp").to_owned());
            }
        }
        "new-contact" => {
            app.close_chat(ctx);
            let mut form = ContactForm::with_number("+54 9 11 5555 0123");
            form.first = "Valen".to_owned();
            form.last = "Ríos".to_owned();
            form.focus = false;
            open(app, Page::Contact(form));
        }
        _ => crate::ui::new_group::demo(app, ctx, scene),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(jid: &str, name: &str) -> Person {
        let number = phone_label(jid);
        Person {
            jid: jid.to_owned(),
            name: name.to_owned(),
            digits: crate::session::phone_digits(&number),
            number,
            folded: crate::search::fold(name),
        }
    }

    #[test]
    fn contacts_sit_under_their_letter_and_a_search_narrows_them() {
        let people = vec![
            person("1@s.whatsapp.net", "Ángela"),
            person("2@s.whatsapp.net", "Ana"),
            person("3@s.whatsapp.net", "Bruno"),
            person("5491155550123@s.whatsapp.net", "🎸 Banda"),
        ];
        let mut people = people;
        people.sort_by(Person::order);
        let all = listed(&people, "");
        assert_eq!(all[0], Listed::Letter('A'));
        assert!(all.contains(&Listed::Letter('A')));
        // Accents fold: "Ángela" is under A, next to Ana.
        let letters: Vec<char> = all
            .iter()
            .filter_map(|l| match l {
                Listed::Letter(c) => Some(*c),
                _ => None,
            })
            .collect();
        assert_eq!(letters, ['A', 'B', '#']);
        let angela = listed(&people, "angel");
        assert_eq!(angela.len(), 2);
        // By the number's digits, however it is typed.
        let by_number = listed(&people, "5555 0123");
        assert_eq!(by_number.len(), 2);
        assert!(listed(&people, "zz").is_empty());
    }

    #[test]
    fn the_demo_lists_its_contacts_without_us() {
        let window = crate::ui::tests::Window::demo();
        let people = people(&window.app);
        assert!(people.iter().any(|p| p.name == "Ana Pérez"));
        assert!(!people.iter().any(|p| window.app.is_me(&p.jid)));
        let names: Vec<&str> = people.iter().map(|p| p.name.as_str()).collect();
        let mut sorted = people.clone();
        sorted.sort_by(Person::order);
        let sorted: Vec<&str> = sorted.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, sorted);
    }

    #[test]
    fn a_contact_needs_a_name_and_a_whole_number() {
        let mut form = ContactForm::with_number("+54 9 11 5555 0123");
        assert!(!form.ready());
        form.first = "Valen".to_owned();
        assert!(form.ready());
        form.number = "123".to_owned();
        assert!(!form.ready());
        form.number = "+54 9 11 5555 0123".to_owned();
        assert_eq!(form.spec().number, "5491155550123");
    }
}
