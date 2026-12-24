//! Communities: each community with its picture and name, its announcements group and up to two
//! of its groups (last message, time, unread count, muted and mention marks), and "See all" for
//! every group it has, the ones to join too. Creating one starts from here or from "New chat".
//! Groups are joined only with their "Join" button.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::model::{Chat, ChatId, Status};
use crate::session::{Command, GroupsCommand, Subgroup};
use crate::theme::{self, glyph};
use crate::ui::chat_menu;
use crate::ui::new_chat::{Flow, Page, action_row, header, heading, note, row, rows};
use crate::ui::new_group::{GroupPicker, LinkTarget};
use crate::ui::paint_text;

/// What the section keeps between frames.
#[derive(Default)]
pub struct View {
    /// Each community's announcements group, read from the store now and then.
    announcements: HashMap<String, String>,
    read_at: Option<Instant>,
    /// Whether a group's unread messages mention us, by (newest message time, unread count).
    mentions: HashMap<ChatId, (i64, u32, bool)>,
    /// Every group of a community, as the server listed them (or why it did not).
    pub subgroups: HashMap<ChatId, Result<Vec<Subgroup>, String>>,
    /// Groups whose "Join" was pressed, until the server answers.
    pub joining: HashSet<ChatId>,
}

impl View {
    fn refresh(&mut self, app_db: &crate::db::Db) {
        if self
            .read_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        match app_db.announcement_groups() {
            Ok(groups) => self.announcements = groups,
            Err(error) => crate::paths::debug_log(&format!("communities: {error:#}")),
        }
        self.read_at = Some(Instant::now());
    }
}

/// A community as the section lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Community {
    pub jid: ChatId,
    pub name: String,
    /// Its announcements group (an index in the chats), when we have it.
    pub announcements: Option<usize>,
    /// Its other groups we are in, newest first (indexes in the chats).
    pub groups: Vec<usize>,
    /// When something last happened in any of them.
    pub newest: i64,
}

/// Every community, the busiest first: from their names and the groups filed under them.
pub fn overview(
    chats: &[Chat],
    names: &HashMap<String, String>,
    announcements: &HashMap<String, String>,
) -> Vec<Community> {
    let mut jids: Vec<&str> = names.keys().map(String::as_str).collect();
    for chat in chats {
        if let Some(community) = chat.community.as_deref()
            && !jids.contains(&community)
        {
            jids.push(community);
        }
    }
    let mut out: Vec<Community> = jids
        .into_iter()
        .map(|jid| {
            let mut groups: Vec<usize> = chats
                .iter()
                .enumerate()
                .filter(|(_, c)| c.community.as_deref() == Some(jid) && !c.left)
                .map(|(index, _)| index)
                .collect();
            groups.sort_by_key(|i| std::cmp::Reverse(chats[*i].last_ts));
            let news = announcements.get(jid);
            let announcements = groups
                .iter()
                .position(|i| Some(&chats[*i].id) == news)
                .map(|at| groups.remove(at));
            let newest = announcements
                .iter()
                .chain(&groups)
                .map(|i| chats[*i].last_ts)
                .max()
                .unwrap_or(0);
            Community {
                jid: jid.to_owned(),
                name: names
                    .get(jid)
                    .cloned()
                    .unwrap_or_else(|| t!("Community").to_owned()),
                announcements,
                groups,
                newest,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.newest
            .cmp(&a.newest)
            .then_with(|| crate::search::fold(&a.name).cmp(&crate::search::fold(&b.name)))
    });
    out
}

/// One line of the section.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    New,
    Empty,
    Community(usize),
    /// A group of a community: its index in the chats, and whether it is the announcements one.
    Group(usize, bool),
    SeeAll(usize),
    Gap,
}

impl Line {
    fn height(self) -> f32 {
        match self {
            Line::New => 72.0,
            Line::Empty => 52.0,
            Line::Community(_) => 70.0,
            Line::Group(..) => 64.0,
            Line::SeeAll(_) => 46.0,
            Line::Gap => 14.0,
        }
    }
}

/// The section's left side.
pub fn pane(app: &mut App, ui: &mut Ui) {
    crate::ui::pane_header(ui, t!("Communities"));
    app.tools.communities.refresh(&app.db);
    let list = overview(
        &app.chats,
        &app.communities,
        &app.tools.communities.announcements,
    );
    let mut lines = vec![Line::New];
    if list.is_empty() {
        lines.push(Line::Empty);
    }
    for (index, community) in list.iter().enumerate() {
        lines.push(Line::Gap);
        lines.push(Line::Community(index));
        if let Some(news) = community.announcements {
            lines.push(Line::Group(news, true));
        }
        lines.extend(
            community
                .groups
                .iter()
                .take(2)
                .map(|g| Line::Group(*g, false)),
        );
        lines.push(Line::SeeAll(index));
    }
    let heights: Vec<f32> = lines.iter().map(|l| l.height()).collect();
    let now = crate::paths::now_secs();
    let mut clicked = None;
    rows(
        ui,
        "communities",
        &heights,
        ui.available_height(),
        |ui, index, rect| {
            let line = lines[index];
            let response = match line {
                Line::New => Some(new_row(ui, rect)),
                Line::Empty => {
                    note(ui, rect, t!("The communities you are in appear here"));
                    None
                }
                Line::Gap => {
                    ui.painter().hline(
                        rect.x_range(),
                        rect.center().y,
                        Stroke::new(1.0, theme::LINE),
                    );
                    None
                }
                Line::Community(i) => Some(community_row(app, ui, rect, &list[i], now)),
                Line::Group(chat, news) => {
                    let chat = app.chats[chat].clone();
                    Some(group_row(app, ui, rect, &chat, news, now))
                }
                Line::SeeAll(_) => {
                    let response = row(ui, rect, ("see-all", index));
                    ui.painter().text(
                        pos2(rect.left() + 38.0, rect.center().y),
                        Align2::CENTER_CENTER,
                        glyph::CHEVRON_RIGHT,
                        theme::icon(12.0),
                        theme::MUTED,
                    );
                    paint_text(
                        ui,
                        pos2(rect.left() + 74.0, rect.center().y),
                        t!("See all"),
                        FontId::proportional(14.5),
                        theme::MUTED,
                        rect.width() - 90.0,
                    );
                    Some(response)
                }
            };
            if response.is_some_and(|r| r.clicked()) {
                clicked = Some(line);
            }
        },
    );
    match clicked {
        Some(Line::New) => crate::ui::new_chat::open(
            app,
            Page::Community(crate::ui::new_group::CommunityForm::default()),
        ),
        Some(Line::Community(i) | Line::SeeAll(i)) => {
            let community = list[i].jid.clone();
            open_groups(app, community);
        }
        Some(Line::Group(chat, _)) => {
            let chat = app.chats[chat].id.clone();
            let ctx = ui.ctx().clone();
            app.open_chat(&ctx, chat);
        }
        _ => {}
    }
}

/// Opens a community's page with all its groups.
pub fn open_groups(app: &mut App, community: ChatId) {
    crate::ui::new_chat::open(
        app,
        Page::CommunityGroups(GroupsPage {
            community,
            asked: false,
        }),
    );
}

fn new_row(ui: &mut Ui, rect: Rect) -> egui::Response {
    let response = row(ui, rect, "new-community");
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(48.0, 48.0));
    ui.painter().rect_filled(picture, 12.0, theme::INPUT);
    ui.painter().text(
        picture.center(),
        Align2::CENTER_CENTER,
        glyph::COMMUNITY,
        theme::icon(20.0),
        theme::MUTED,
    );
    let badge = picture.right_bottom() - vec2(3.0, 3.0);
    ui.painter().circle_filled(badge, 10.0, theme::LIST);
    ui.painter().circle_filled(badge, 8.5, theme::ACCENT);
    ui.painter().text(
        badge,
        Align2::CENTER_CENTER,
        glyph::ADD,
        theme::icon(9.0),
        theme::CHAT,
    );
    paint_text(
        ui,
        pos2(rect.left() + 74.0, rect.center().y),
        t!("New community"),
        FontId::proportional(15.5),
        theme::BRIGHT,
        rect.width() - 90.0,
    );
    response
}

fn community_row(
    app: &mut App,
    ui: &mut Ui,
    rect: Rect,
    community: &Community,
    now: i64,
) -> egui::Response {
    let response = row(ui, rect, ("community", &community.jid));
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(48.0, 48.0));
    let shown = crate::ui::community_picture(app, &community.jid);
    crate::ui::avatar_shaped(app, ui, picture, &shown, &community.name, 12.0);
    let mut right = rect.right() - 16.0;
    if chat_menu::community_muted(&app.chats, &community.jid, now) {
        ui.painter().text(
            pos2(right, rect.center().y),
            Align2::RIGHT_CENTER,
            glyph::MUTE,
            theme::icon(13.0),
            theme::FAINT,
        );
        right -= 22.0;
    }
    paint_text(
        ui,
        pos2(rect.left() + 74.0, rect.center().y),
        &community.name,
        theme::bold(16.5),
        theme::BRIGHT,
        right - rect.left() - 74.0,
    );
    if community.announcements.is_some() || !community.groups.is_empty() {
        response.context_menu(|ui| chat_menu::community_menu(app, ui, &community.jid));
    }
    response
}

/// Whether a group's unread messages mention us; worked out again when it changes.
fn mentions_us(app: &mut App, chat: &Chat) -> bool {
    if chat.unread == 0 {
        return false;
    }
    let key = (chat.last_ts, chat.unread);
    if let Some((ts, unread, found)) = app.tools.communities.mentions.get(&chat.id)
        && (*ts, *unread) == key
    {
        return *found;
    }
    let newest = app
        .db
        .messages(&chat.id, None, chat.unread.min(50) as usize)
        .unwrap_or_default();
    let found = newest
        .iter()
        .any(|m| !m.from_me && m.mentions.iter().any(|jid| app.is_me(jid)));
    app.tools
        .communities
        .mentions
        .insert(chat.id.clone(), (key.0, key.1, found));
    found
}

/// A group of a community: its picture (a megaphone for the announcements), name, last message,
/// time, unread count and marks.
fn group_row(
    app: &mut App,
    ui: &mut Ui,
    rect: Rect,
    chat: &Chat,
    news: bool,
    now: i64,
) -> egui::Response {
    let response = row(ui, rect, ("group", &chat.id));
    if app.open.as_deref() == Some(chat.id.as_str()) {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    }
    let center = pos2(rect.left() + 38.0, rect.center().y);
    let title = if news {
        t!("Announcements").to_owned()
    } else {
        app.chat_title(chat)
    };
    if news {
        let square = Rect::from_center_size(center, vec2(42.0, 42.0));
        ui.painter()
            .rect_filled(square, 10.0, theme::ACCENT.gamma_multiply(0.16));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            glyph::MEGAPHONE,
            theme::icon(18.0),
            theme::ACCENT,
        );
    } else {
        crate::ui::avatar(
            app,
            ui,
            Rect::from_center_size(center, vec2(42.0, 42.0)),
            &chat.id,
            &title,
        );
    }
    let left = rect.left() + 74.0;
    let right = rect.right() - 16.0;
    let top_y = rect.center().y - 11.0;
    let bottom_y = rect.center().y + 12.0;
    let unread = chat.unread > 0;
    let time_rect = ui.painter().text(
        pos2(right, top_y),
        Align2::RIGHT_CENTER,
        crate::ui::list_time(chat.last_ts),
        FontId::proportional(12.0),
        if unread { theme::ACCENT } else { theme::MUTED },
    );
    paint_text(
        ui,
        pos2(left, top_y),
        &title,
        theme::bold(15.0),
        theme::BRIGHT,
        time_rect.left() - left - 8.0,
    );
    let mut x = right;
    if unread {
        x = count_badge(ui, x, bottom_y, chat.unread);
    }
    if mentions_us(app, chat) {
        let center = pos2(x - 10.0, bottom_y);
        ui.painter().circle_filled(center, 10.0, theme::ACCENT);
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            "@",
            theme::bold(12.0),
            theme::CHAT,
        );
        x -= 26.0;
    }
    if chat.is_muted(now) {
        ui.painter().text(
            pos2(x, bottom_y),
            Align2::RIGHT_CENTER,
            glyph::MUTE,
            theme::icon(13.0),
            theme::FAINT,
        );
        x -= 20.0;
    }
    let mut text_left = left;
    if chat.preview_from_me && chat.preview_status != Status::None {
        let width = crate::ui::ticks(ui, text_left + 18.0, bottom_y, chat.preview_status, 13.0);
        text_left += width + 6.0;
    }
    let preview = app.kept_text(&chat.preview);
    let preview = crate::markup::plain(&app.with_mentions(&preview, &[]));
    paint_text(
        ui,
        pos2(text_left, bottom_y),
        &preview,
        FontId::proportional(13.5),
        theme::MUTED,
        x - text_left - 6.0,
    );
    response.context_menu(|ui| chat_menu::menu(app, ui, chat, &title));
    response
}

/// An unread count's mint pill ending at `right`; returns where the next mark ends.
fn count_badge(ui: &Ui, right: f32, y: f32, count: u32) -> f32 {
    let text = if count > 999 {
        "999+".to_owned()
    } else {
        count.to_string()
    };
    let width = 20.0f32.max(10.0 + 7.0 * text.len() as f32);
    let badge = Rect::from_center_size(pos2(right - width / 2.0, y), vec2(width, 20.0));
    ui.painter().rect_filled(badge, 10.0, theme::ACCENT);
    ui.painter().text(
        badge.center(),
        Align2::CENTER_CENTER,
        text,
        theme::bold(11.5),
        theme::CHAT,
    );
    badge.left() - 6.0
}

/// The right side while no chat is open: what communities are, and a button to start one.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, theme::CHAT);
    let c = rect.center();
    let square = Rect::from_center_size(c - vec2(0.0, 96.0), vec2(88.0, 88.0));
    ui.painter()
        .rect_filled(square, 24.0, theme::ACCENT.gamma_multiply(0.14));
    ui.painter().text(
        square.center(),
        Align2::CENTER_CENTER,
        glyph::COMMUNITY,
        theme::icon(40.0),
        theme::ACCENT,
    );
    ui.painter().text(
        c - vec2(0.0, 18.0),
        Align2::CENTER_CENTER,
        t!("Create communities"),
        FontId::proportional(26.0),
        theme::BRIGHT,
    );
    let wrap = (rect.width() - 80.0).clamp(120.0, 460.0);
    let mut job = egui::text::LayoutJob::simple(
        t!("Bring members together in topic-based groups, and easily send them admin announcements.")
            .to_owned(),
        FontId::proportional(14.0),
        theme::MUTED,
        wrap,
    );
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    let text_bottom = c.y + 12.0 + galley.size().y;
    ui.painter()
        .galley(pos2(c.x, c.y + 12.0), galley, theme::MUTED);
    let label = t!("Start a community");
    let text = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::bold(14.5), theme::CHAT);
    let size = vec2(text.size().x + 44.0, 40.0);
    let button = Rect::from_center_size(pos2(c.x, text_bottom + 24.0 + size.y / 2.0), size);
    let response = ui
        .interact(button, egui::Id::unique("start-community"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if response.hovered() {
        Color32::from_rgb(0x58, 0xe0, 0xb0)
    } else {
        theme::ACCENT
    };
    ui.painter().rect_filled(button, 20.0, fill);
    let text_size = text.size();
    ui.painter()
        .galley(button.center() - text_size / 2.0, text, theme::CHAT);
    ui.painter().text(
        pos2(c.x, rect.bottom() - 36.0),
        Align2::CENTER_CENTER,
        t!("🔒 Your personal messages are end-to-end encrypted"),
        FontId::proportional(12.5),
        theme::FAINT,
    );
    if response.clicked() {
        crate::ui::new_chat::open(
            app,
            Page::Community(crate::ui::new_group::CommunityForm::default()),
        );
    }
}

// ---- A community's groups -------------------------------------------------------------------

pub struct GroupsPage {
    pub community: ChatId,
    /// The server was asked for the groups.
    pub asked: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Item {
    AddGroups,
    Heading(&'static str),
    Mine(usize, bool),
    Loading,
    Said(String),
    Joinable(usize),
}

impl Item {
    fn height(&self) -> f32 {
        match self {
            Item::Heading(_) => 40.0,
            Item::Loading | Item::Said(_) => 52.0,
            _ => 64.0,
        }
    }
}

pub fn groups_page(app: &mut App, ui: &mut Ui, page: &mut GroupsPage) -> Flow {
    app.tools.communities.refresh(&app.db);
    let list = overview(
        &app.chats,
        &app.communities,
        &app.tools.communities.announcements,
    );
    let community = list
        .iter()
        .find(|c| c.jid == page.community)
        .cloned()
        .unwrap_or_else(|| Community {
            jid: page.community.clone(),
            name: t!("Community").to_owned(),
            announcements: None,
            groups: Vec::new(),
            newest: 0,
        });
    if header(ui, &community.name) {
        return Flow::Back;
    }
    if !page.asked
        && !app
            .tools
            .communities
            .subgroups
            .contains_key(&page.community)
    {
        page.asked = true;
        app.send(Command::Groups(GroupsCommand::Subgroups(
            page.community.clone(),
        )));
    }
    if app
        .tools
        .communities
        .subgroups
        .contains_key(&page.community)
    {
        page.asked = false;
    }
    let mine: HashSet<&str> = app
        .chats
        .iter()
        .filter(|c| !c.left)
        .map(|c| c.id.as_str())
        .collect();
    let listed = app
        .tools
        .communities
        .subgroups
        .get(&page.community)
        .cloned();
    let joinable: Vec<Subgroup> = match &listed {
        Some(Ok(groups)) => groups
            .iter()
            .filter(|g| !g.announcements && !mine.contains(g.jid.as_str()))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let mut items = vec![Item::AddGroups, Item::Heading(t!("Groups you're in"))];
    if let Some(news) = community.announcements {
        items.push(Item::Mine(news, true));
    }
    items.extend(community.groups.iter().map(|g| Item::Mine(*g, false)));
    items.push(Item::Heading(t!("Groups you can join")));
    match &listed {
        None => items.push(Item::Loading),
        Some(Err(error)) => items.push(Item::Said(t!(
            "The community's groups could not be listed: {error}",
            error = error
        ))),
        Some(Ok(_)) if joinable.is_empty() => items.push(Item::Said(
            t!("You are in every group of this community").to_owned(),
        )),
        Some(Ok(_)) => items.extend((0..joinable.len()).map(Item::Joinable)),
    }
    let heights: Vec<f32> = items.iter().map(Item::height).collect();
    let now = crate::paths::now_secs();
    let mut open_chat = None;
    let mut join = None;
    let mut add = false;
    rows(
        ui,
        "community-groups",
        &heights,
        ui.available_height(),
        |ui, index, rect| match &items[index] {
            Item::AddGroups => {
                add = action_row(ui, rect, glyph::LINK, t!("Add existing groups"), false).clicked();
            }
            Item::Heading(text) => heading(ui, rect, text, theme::MUTED),
            Item::Mine(chat, news) => {
                let chat = app.chats[*chat].clone();
                if group_row(app, ui, rect, &chat, *news, now).clicked() {
                    open_chat = Some(chat.id.clone());
                }
            }
            Item::Loading => {
                let spinner = Rect::from_center_size(
                    pos2(rect.left() + 38.0, rect.center().y),
                    vec2(18.0, 18.0),
                );
                ui.put(spinner, egui::Spinner::new().size(18.0).color(theme::MUTED));
                paint_text(
                    ui,
                    pos2(rect.left() + 74.0, rect.center().y),
                    t!("Loading the community's groups…"),
                    FontId::proportional(13.5),
                    theme::MUTED,
                    rect.width() - 90.0,
                );
            }
            Item::Said(text) => note(ui, rect, text),
            Item::Joinable(i) => {
                let group = &joinable[*i];
                let joining = app.tools.communities.joining.contains(&group.jid);
                if joinable_row(app, ui, rect, group, joining) {
                    join = Some(group.jid.clone());
                }
            }
        },
    );
    if let Some(chat) = open_chat {
        let ctx = ui.ctx().clone();
        app.open_chat(&ctx, chat);
    }
    if let Some(group) = join {
        app.tools.communities.joining.insert(group.clone());
        app.send(Command::Groups(GroupsCommand::JoinSubgroup {
            community: page.community.clone(),
            group,
        }));
    }
    if add {
        return Flow::Push(Page::LinkGroups(GroupPicker::new(LinkTarget::Existing(
            page.community.clone(),
        ))));
    }
    Flow::Stay
}

/// A group we are not in: its picture, name, member count and "Join". Returns whether "Join"
/// was clicked.
fn joinable_row(app: &mut App, ui: &mut Ui, rect: Rect, group: &Subgroup, joining: bool) -> bool {
    let picture =
        Rect::from_center_size(pos2(rect.left() + 38.0, rect.center().y), vec2(42.0, 42.0));
    crate::ui::avatar(app, ui, picture, &group.jid, &group.name);
    let label = t!("Join");
    let text = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::bold(13.5), theme::ACCENT);
    let button = Rect::from_center_size(
        pos2(
            rect.right() - 16.0 - (text.size().x + 28.0) / 2.0,
            rect.center().y,
        ),
        vec2(text.size().x + 28.0, 30.0),
    );
    let mut clicked = false;
    if joining {
        ui.put(
            Rect::from_center_size(button.center(), vec2(18.0, 18.0)),
            egui::Spinner::new().size(18.0).color(theme::MUTED),
        );
    } else {
        let response = ui
            .interact(
                button,
                egui::Id::unique(("join-group", &group.jid)),
                Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter()
                .rect_filled(button, 15.0, theme::ACCENT.gamma_multiply(0.16));
        }
        ui.painter().rect_stroke(
            button,
            15.0,
            Stroke::new(1.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
        let size = text.size();
        ui.painter()
            .galley(button.center() - size / 2.0, text, theme::ACCENT);
        clicked = response.clicked();
    }
    let left = rect.left() + 74.0;
    let width = button.left() - 10.0 - left;
    let detail = group
        .members
        .map(|n| tn!("{n} member|{n} members", n = n))
        .unwrap_or_default();
    let (name_y, detail_y) = if detail.is_empty() {
        (rect.center().y, 0.0)
    } else {
        (rect.center().y - 10.0, rect.center().y + 12.0)
    };
    paint_text(
        ui,
        pos2(left, name_y),
        &group.name,
        FontId::proportional(15.5),
        theme::BRIGHT,
        width,
    );
    if !detail.is_empty() {
        paint_text(
            ui,
            pos2(left, detail_y),
            &detail,
            FontId::proportional(13.0),
            theme::MUTED,
            width,
        );
    }
    clicked
}

/// Demo: the made-up groups of a community the account is not in.
pub fn demo_subgroups(app: &mut App, community: &str, groups: Vec<Subgroup>) {
    app.tools
        .communities
        .subgroups
        .insert(community.to_owned(), Ok(groups));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, community: Option<&str>, last_ts: i64) -> Chat {
        let mut chat = Chat::new(id.to_owned());
        chat.community = community.map(str::to_owned);
        chat.last_ts = last_ts;
        chat
    }

    #[test]
    fn communities_list_their_announcements_apart_and_the_busiest_first() {
        let chats = vec![
            chat("10@g.us", Some("1@g.us"), 50),
            chat("11@g.us", Some("1@g.us"), 70),
            chat("12@g.us", Some("1@g.us"), 60),
            chat("20@g.us", Some("2@g.us"), 90),
            chat("30@g.us", None, 99),
        ];
        let names: HashMap<String, String> = [
            ("1@g.us".to_owned(), "Devs".to_owned()),
            ("3@g.us".to_owned(), "Quiet".to_owned()),
        ]
        .into();
        let news: HashMap<String, String> = [("1@g.us".to_owned(), "10@g.us".to_owned())].into();
        let list = overview(&chats, &names, &news);
        let jids: Vec<&str> = list.iter().map(|c| c.jid.as_str()).collect();
        // The unnamed one still shows, by its groups; the one with no groups goes last.
        assert_eq!(jids, ["2@g.us", "1@g.us", "3@g.us"]);
        let devs = &list[1];
        assert_eq!(devs.name, "Devs");
        assert_eq!(devs.announcements, Some(0));
        assert_eq!(devs.groups, [1, 2], "newest first, the announcements apart");
        assert_eq!(devs.newest, 70);
        assert_eq!(list[0].name, "Community");
    }

    #[test]
    fn groups_we_left_are_not_listed() {
        let mut left = chat("11@g.us", Some("1@g.us"), 70);
        left.left = true;
        let list = overview(&[left], &HashMap::new(), &HashMap::new());
        assert!(list[0].groups.is_empty());
    }
}
