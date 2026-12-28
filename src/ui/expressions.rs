//! The composer's expressions panel, as in WhatsApp Desktop: emoji, GIFs and stickers in tabs,
//! opened by the smiley button and shown above the composer.
//!
//! Emoji go into the composer at its cursor. GIFs are the ones seen in any chat (each file once,
//! newest first) and go out as fresh uploads; "From file…" sends a .gif or .mp4 from disk. Only
//! the rows on screen are drawn, so the font atlas holds only the emoji in view.

use std::borrow::Cow;
use std::collections::HashMap;

use egui::text::{CCursor, CCursorRange};
use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
};
use egui::{pos2, vec2};

use crate::app::{App, Media};
use crate::emoji::{Catalog, Category, Saved, TONES};
use crate::model::{ChatId, SeenGif};
use crate::playback::picture;
use crate::session::{Command, GifSource};
use crate::theme::{self, glyph};
use crate::ui::fill;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Emoji,
    Gifs,
    Stickers,
}

/// The panel's height when the window has room for it.
const HEIGHT: f32 = 320.0;
/// One emoji's square in the grid, and the emoji's size in it.
const CELL: f32 = 40.0;
const EMOJI_SIZE: f32 = 26.0;
/// A group's title row.
const TITLE: f32 = 28.0;
/// How many seen GIFs the GIF tab lists.
const GIF_LIMIT: usize = 120;
/// A GIF tile's narrowest width, and the gap between tiles.
const TILE_MIN: f32 = 150.0;
const GAP: f32 = 6.0;
/// What the Recent group shows in demo mode, which never reads the data folder.
const DEMO_RECENT: [&str; 10] = ["😂", "❤️", "👍", "🙏", "😭", "🔥", "🥰", "😮", "🎉", "😅"];

#[derive(Default)]
pub struct Expressions {
    /// The chat the panel is open in; `None` while closed.
    open_for: Option<ChatId>,
    pub tab: Tab,
    pub search: String,
    /// Every emoji the fonts draw, built the first time the emoji tab shows.
    catalog: Option<Catalog>,
    /// Recent emoji and the skin tone, read from the data folder on first use.
    saved: Option<Saved>,
    choosing_tone: bool,
    /// A group to scroll to on the next frame.
    jump: Option<Group>,
    /// The emoji grid's scroll position last frame, for the group bar's highlight.
    scrolled: f32,
    /// GIFs seen in any chat, newest first; `None` to read them again.
    gifs: Option<Vec<SeenGif>>,
    /// GIF sends on their way, by token.
    sending: HashMap<u64, Sending>,
    next_token: u64,
}

/// What a GIF send in flight came from.
#[derive(Clone, Debug, PartialEq)]
enum Sending {
    Seen(ChatId, String),
    File,
}

/// A part of the emoji grid the group bar can jump to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Recent,
    Category(Category),
}

impl Expressions {
    pub fn is_open_in(&self, chat: &str) -> bool {
        self.open_for.as_deref() == Some(chat)
    }

    pub fn open(&mut self, chat: ChatId, tab: Tab) {
        self.open_for = Some(chat);
        self.tab = tab;
        self.choosing_tone = false;
    }

    pub fn close(&mut self) {
        self.open_for = None;
        self.search.clear();
        self.choosing_tone = false;
    }

    /// A GIF arrived or older ones were found: read the list again when it shows.
    pub fn gifs_changed(&mut self) {
        self.gifs = None;
    }

    /// A GIF send ended (its outcome is shown elsewhere).
    pub fn sent(&mut self, token: u64) {
        self.sending.remove(&token);
    }

    /// The recent emoji and skin tone; in demo mode a fixed set, never read or written.
    fn saved(&mut self, demo: bool) -> &mut Saved {
        self.saved.get_or_insert_with(|| {
            if demo {
                Saved {
                    recent: DEMO_RECENT.iter().map(|e| (*e).to_owned()).collect(),
                    tone: 0,
                }
            } else {
                Saved::load(&Saved::path())
            }
        })
    }
}

/// The smiley button, left of the paperclip: opens and closes the panel.
pub fn button(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let (_, rect) = ui.allocate_space(vec2(38.0, 38.0));
    let response = ui.interact(rect, button_id(chat_id), Sense::click());
    let open = app.expressions.is_open_in(chat_id);
    let lit = open || response.hovered();
    if lit {
        let fill = if open { theme::SELECTED } else { theme::HOVER };
        ui.painter().circle_filled(rect.center(), 19.0, fill);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        glyph::SMILE,
        theme::icon(19.0),
        if lit { theme::BRIGHT } else { theme::MUTED },
    );
    let response = if open {
        response
    } else {
        response.on_hover_text(t!("Emoji, GIFs and stickers"))
    };
    if response.clicked() {
        if open {
            app.expressions.close();
        } else {
            let tab = app.expressions.tab;
            app.expressions.open(chat_id.to_owned(), tab);
        }
        app.focus_composer = true;
    }
}

fn button_id(chat_id: &str) -> egui::Id {
    egui::Id::unique(("expressions-button", chat_id))
}

/// The emoji grid's clickable area, top to bottom (the part on screen is clipped).
fn grid_id() -> egui::Id {
    egui::Id::unique("emoji-grid-cells")
}

/// The panel, while open in this chat: call it right after the composer's panel, so it sits
/// above the composer.
pub fn panel(app: &mut App, ui: &mut Ui, chat_id: &str) {
    if !app.expressions.is_open_in(chat_id) {
        // Opened in another chat: switching chats closes it.
        if app.expressions.open_for.is_some() {
            app.expressions.close();
        }
        return;
    }
    let height = HEIGHT.min((ui.max_rect().height() * 0.5).max(180.0));
    egui::Panel::bottom("expressions")
        .exact_size(height)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::BAR).inner_margin(Margin {
            left: 12,
            right: 12,
            top: 10,
            bottom: 2,
        }))
        .show(ui, |ui| {
            // A faint line between the messages and the panel.
            let top = ui.max_rect().top() - 10.0;
            ui.painter().hline(
                ui.max_rect().x_range().expand(12.0),
                top + 0.5,
                Stroke::new(1.0, theme::LINE),
            );
            top_bar(app, ui, chat_id);
            ui.add_space(6.0);
            match app.expressions.tab {
                Tab::Emoji => emoji_tab(app, ui, chat_id),
                Tab::Gifs => gif_tab(app, ui, chat_id),
                Tab::Stickers => crate::ui::stickers::tab(app, ui, chat_id),
            }
        });
}

/// The tabs, and at the right what the open tab offers: the emoji search and skin tone, or
/// "From file…" for GIFs.
fn top_bar(app: &mut App, ui: &mut Ui, chat_id: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (tab, label) in [
            (Tab::Emoji, t!("Emoji")),
            (Tab::Gifs, t!("GIFs")),
            (Tab::Stickers, t!("Stickers")),
        ] {
            if pill(ui, label, app.expressions.tab == tab).clicked() {
                app.expressions.tab = tab;
                app.expressions.choosing_tone = false;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            match app.expressions.tab {
                Tab::Emoji => {
                    tone_button(app, ui);
                    search_field(app, ui, chat_id);
                }
                Tab::Gifs => from_file(app, ui, chat_id),
                Tab::Stickers => {}
            }
        });
    });
}

/// A tab: a rounded label, filled while chosen.
fn pill(ui: &mut Ui, text: &str, chosen: bool) -> egui::Response {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), theme::bold(13.5), Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 28.0, 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let fill = if chosen {
        theme::SELECTED
    } else if response.hovered() {
        theme::HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 16.0, fill);
    let color = if chosen || response.hovered() {
        theme::BRIGHT
    } else {
        theme::MUTED
    };
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

/// What a tab says while it has nothing to show: muted, centred in the space left, wrapped when
/// it is wider than the panel.
fn empty_note(ui: &Ui, text: &str) {
    let rect = ui.available_rect_before_wrap();
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        egui::FontId::proportional(14.0),
        theme::MUTED,
        (rect.width() - 24.0).max(1.0),
    );
    job.halign = Align::Center;
    let galley = ui.painter().layout_job(job);
    let top = rect.center().y - galley.size().y / 2.0;
    ui.painter()
        .galley(pos2(rect.center().x, top), galley, theme::MUTED);
}

fn search_field(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let width = (ui.available_width() - 8.0).clamp(120.0, 300.0);
    let mut enter = false;
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(16.0)
        .inner_margin(Margin::symmetric(12, 5))
        .show(ui, |ui| {
            ui.set_width(width - 24.0);
            // Left to right inside the right-aligned bar: the glass first, like the chat list's.
            ui.with_layout(egui::Layout::left_to_right(Align::Center), |ui| {
                ui.label(
                    RichText::new(glyph::SEARCH)
                        .font(theme::icon(13.0))
                        .color(theme::MUTED),
                );
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.expressions.search)
                        .id(egui::Id::unique("emoji-search"))
                        .hint_text(t!("Search emoji"))
                        .frame(Frame::NONE)
                        .desired_width(ui.available_width()),
                );
                enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
        });
    // Enter picks the best match.
    if enter {
        let query = app.expressions.search.clone();
        let first = catalog(app, ui.ctx()).search(&query).first().copied();
        if let Some(index) = first {
            let tone = app.expressions.saved(app.demo).tone;
            let text = catalog(app, ui.ctx()).entries[index].text(tone);
            pick(app, ui.ctx(), chat_id, text);
        }
    }
}

/// The skin tone button: a hand in the chosen tone.
fn tone_button(app: &mut App, ui: &mut Ui) {
    let tone = app.expressions.saved(app.demo).tone;
    let (rect, response) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click());
    let lit = app.expressions.choosing_tone || response.hovered();
    if lit {
        ui.painter()
            .circle_filled(rect.center(), 16.0, theme::SELECTED);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        hand(tone),
        theme::emoji(18.0),
        Color32::WHITE,
    );
    if response.on_hover_text(t!("Skin tone")).clicked() {
        app.expressions.choosing_tone = !app.expressions.choosing_tone;
    }
}

/// A raised hand in skin tone `tone` (an index into [`TONES`]).
fn hand(tone: usize) -> &'static str {
    emojis::get("✋")
        .and_then(|hand| match tone {
            0 => Some(hand),
            _ => hand.with_skin_tone(TONES[tone]),
        })
        .map_or("✋", |e| e.as_str())
}

/// The catalog, built on first use from what the fonts draw.
fn catalog<'a>(app: &'a mut App, ctx: &egui::Context) -> &'a Catalog {
    app.expressions.catalog.get_or_insert_with(|| {
        let font = theme::emoji(EMOJI_SIZE);
        let catalog = ctx.fonts_mut(|fonts| Catalog::build(|text| fonts.has_glyphs(&font, text)));
        crate::paths::debug_log(&format!("emoji: {} in the picker", catalog.entries.len()));
        catalog
    })
}

/// An emoji was picked: into the composer at its cursor, and first among the recent ones.
fn pick(app: &mut App, ctx: &egui::Context, chat_id: &str, text: &str) {
    insert(app, ctx, chat_id, text);
    let demo = app.demo;
    let saved = app.expressions.saved(demo);
    saved.used(text);
    if !demo && let Err(error) = saved.save(&Saved::path()) {
        crate::paths::debug_log(&format!("emoji: recent ones not saved: {error:#}"));
    }
}

/// Puts `text` where the composer's cursor is (over its selection), leaves the cursor after it
/// and gives the composer the keyboard back.
fn insert(app: &mut App, ctx: &egui::Context, chat_id: &str, text: &str) {
    let id = crate::ui::chat::composer_id(chat_id);
    let mut draft = app.drafts.remove(chat_id).unwrap_or_default();
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let selection = state.cursor.char_range().map(|range| {
        let [start, end] = range.sorted_cursors();
        (start.index.0, end.index.0)
    });
    let cursor = splice(&mut draft, selection, text);
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(cursor))));
    state.store(ctx, id);
    app.drafts.insert(chat_id.to_owned(), draft);
    ctx.memory_mut(|m| m.request_focus(id));
    app.typed();
}

/// Replaces the characters in `selection` (character indices; the end of the text when `None`)
/// with `text`, and returns the character index right after it.
fn splice(draft: &mut String, selection: Option<(usize, usize)>, text: &str) -> usize {
    let count = draft.chars().count();
    let (start, end) = selection.map_or((count, count), |(a, b)| (a.min(count), b.min(count)));
    let byte = |index: usize| {
        draft
            .char_indices()
            .nth(index)
            .map_or(draft.len(), |(byte, _)| byte)
    };
    let range = byte(start)..byte(end);
    draft.replace_range(range, text);
    start + text.chars().count()
}

/// A run of emoji in the grid: a group, or the search results.
struct Section {
    group: Option<Group>,
    title: Option<&'static str>,
    /// (emoji as inserted, its name)
    items: Vec<(Cow<'static, str>, &'static str)>,
}

/// One row of the grid, at `y` from its top.
enum Row {
    Title {
        section: usize,
        y: f32,
    },
    Cells {
        section: usize,
        first: usize,
        y: f32,
    },
}

impl Row {
    fn y(&self) -> f32 {
        match self {
            Row::Title { y, .. } | Row::Cells { y, .. } => *y,
        }
    }

    fn height(&self) -> f32 {
        match self {
            Row::Title { .. } => TITLE,
            Row::Cells { .. } => CELL,
        }
    }
}

fn emoji_tab(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let ctx = ui.ctx().clone();
    catalog(app, &ctx);
    let tone = app.expressions.saved(app.demo).tone;
    let recent = app.expressions.saved(app.demo).recent.clone();
    let query = app.expressions.search.trim().to_owned();
    let Some(catalog) = app.expressions.catalog.as_ref() else {
        return;
    };
    let name_of = |text: &str| emojis::get(text).map_or("", |e| e.name());
    let sections: Vec<Section> = if query.is_empty() {
        let mut sections = Vec::new();
        if !recent.is_empty() {
            sections.push(Section {
                group: Some(Group::Recent),
                title: Some(t!("Recent")),
                items: recent
                    .into_iter()
                    .map(|text| {
                        let name = name_of(&text);
                        (Cow::Owned(text), name)
                    })
                    .collect(),
            });
        }
        for (category, range) in &catalog.groups {
            sections.push(Section {
                group: Some(Group::Category(*category)),
                title: Some(category.label()),
                items: catalog.entries[range.clone()]
                    .iter()
                    .map(|e| (Cow::Borrowed(e.text(tone)), e.emoji.name()))
                    .collect(),
            });
        }
        sections
    } else {
        vec![Section {
            group: None,
            title: None,
            items: catalog
                .search(&query)
                .into_iter()
                .map(|i| {
                    let entry = &catalog.entries[i];
                    (Cow::Borrowed(entry.text(tone)), entry.emoji.name())
                })
                .collect(),
        }]
    };

    if app.expressions.choosing_tone {
        tone_row(app, ui);
    } else if query.is_empty() {
        group_bar(app, ui, &sections);
    }
    ui.add_space(4.0);

    if !query.is_empty() && sections[0].items.is_empty() {
        empty_note(ui, t!("No emoji found"));
        return;
    }

    let width = ui.available_width();
    let columns = ((width / CELL).floor() as usize).max(1);
    let cell_width = width / columns as f32;
    let mut rows = Vec::new();
    let mut y = 0.0;
    for (index, section) in sections.iter().enumerate() {
        if section.title.is_some() {
            rows.push(Row::Title { section: index, y });
            y += TITLE;
        }
        for first in (0..section.items.len()).step_by(columns) {
            rows.push(Row::Cells {
                section: index,
                first,
                y,
            });
            y += CELL;
        }
    }
    let total = y + 4.0;

    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("emoji-grid")
        .auto_shrink(false);
    if let Some(group) = app.expressions.jump.take() {
        let target = rows.iter().find_map(|row| match row {
            Row::Title { section, y } if sections[*section].group == Some(group) => Some(*y),
            _ => None,
        });
        scroll = scroll.vertical_scroll_offset(target.unwrap_or(0.0));
    }
    let mut picked = None;
    let output = scroll.show_viewport(ui, |ui, viewport| {
        let (_, area) = ui.allocate_space(vec2(width, total));
        let response = ui.interact(area, grid_id(), Sense::click());
        let origin = area.min;
        let hovered = response.hover_pos().and_then(|pointer| {
            let at = pointer - origin;
            let row = rows
                .iter()
                .find(|row| at.y >= row.y() && at.y < row.y() + row.height())?;
            let Row::Cells { section, first, .. } = row else {
                return None;
            };
            let column = (at.x / cell_width).floor() as usize;
            let item = first + column;
            (column < columns && item < sections[*section].items.len()).then_some((*section, item))
        });
        let painter = ui.painter();
        let font = theme::emoji(EMOJI_SIZE);
        for row in &rows {
            if row.y() + row.height() < viewport.min.y || row.y() > viewport.max.y {
                continue;
            }
            match row {
                Row::Title { section, y } => {
                    painter.text(
                        origin + vec2(4.0, y + TITLE - 7.0),
                        Align2::LEFT_BOTTOM,
                        sections[*section].title.unwrap_or_default(),
                        theme::bold(12.5),
                        theme::MUTED,
                    );
                }
                Row::Cells { section, first, y } => {
                    let items = &sections[*section].items;
                    for column in 0..columns {
                        let Some((text, _)) = items.get(first + column) else {
                            break;
                        };
                        let cell = Rect::from_min_size(
                            origin + vec2(column as f32 * cell_width, *y),
                            vec2(cell_width, CELL),
                        );
                        if hovered == Some((*section, first + column)) {
                            painter.rect_filled(
                                Rect::from_center_size(cell.center(), vec2(CELL - 2.0, CELL - 2.0)),
                                8.0,
                                theme::SELECTED,
                            );
                        }
                        painter.text(
                            cell.center(),
                            Align2::CENTER_CENTER,
                            text.as_ref(),
                            font.clone(),
                            Color32::WHITE,
                        );
                    }
                }
            }
        }
        if let Some((section, item)) = hovered {
            let (text, name) = &sections[section].items[item];
            let response = response.on_hover_text_at_pointer(*name);
            if response.clicked() {
                picked = Some(text.to_string());
            }
        }
    });
    app.expressions.scrolled = output.state.clamped_offset().y;
    if let Some(text) = picked {
        pick(app, &ctx, chat_id, &text);
    }
}

/// The row of group icons; the group in view is lit, a click scrolls to one.
fn group_bar(app: &mut App, ui: &mut Ui, sections: &[Section]) {
    let groups = [
        (Group::Recent, glyph::CLOCK, t!("Recent")),
        (
            Group::Category(Category::Smileys),
            glyph::SMILE,
            Category::Smileys.label(),
        ),
        (
            Group::Category(Category::Animals),
            glyph::LEAF,
            Category::Animals.label(),
        ),
        (
            Group::Category(Category::Food),
            glyph::PIZZA,
            Category::Food.label(),
        ),
        (
            Group::Category(Category::Activity),
            glyph::GAME,
            Category::Activity.label(),
        ),
        (
            Group::Category(Category::Travel),
            glyph::CAR,
            Category::Travel.label(),
        ),
        (
            Group::Category(Category::Objects),
            glyph::BULB,
            Category::Objects.label(),
        ),
        (
            Group::Category(Category::Symbols),
            glyph::SYMBOLS,
            Category::Symbols.label(),
        ),
        (
            Group::Category(Category::Flags),
            glyph::FLAG,
            Category::Flags.label(),
        ),
    ];
    // The group whose rows are at the top of the grid: the last whose title scrolled past.
    let width = ui.available_width();
    let columns = ((width / CELL).floor() as usize).max(1);
    let mut y = 0.0;
    let mut current = None;
    for section in sections {
        if y > app.expressions.scrolled + 1.0 {
            break;
        }
        current = section.group;
        y += TITLE + section.items.len().div_ceil(columns) as f32 * CELL;
    }
    let (bar, _) = ui.allocate_exact_size(vec2(width, 32.0), Sense::hover());
    let slot = bar.width() / groups.len() as f32;
    for (index, (group, icon, label)) in groups.into_iter().enumerate() {
        let rect = Rect::from_min_size(
            pos2(bar.left() + slot * index as f32, bar.top()),
            vec2(slot, bar.height()),
        );
        let response = ui
            .interact(
                rect,
                egui::Id::unique(("emoji-group", index)),
                Sense::click(),
            )
            .on_hover_text(label);
        let lit = current == Some(group);
        let color = if lit {
            theme::ACCENT
        } else if response.hovered() {
            theme::BRIGHT
        } else {
            theme::MUTED
        };
        ui.painter().text(
            rect.center() - vec2(0.0, 2.0),
            Align2::CENTER_CENTER,
            icon,
            theme::icon(17.0),
            color,
        );
        if lit {
            let line = Rect::from_center_size(
                pos2(rect.center().x, rect.bottom() - 1.0),
                vec2(slot.min(44.0) - 12.0, 2.0),
            );
            ui.painter().rect_filled(line, 1.0, theme::ACCENT);
        }
        if response.clicked() {
            app.expressions.jump = Some(group);
        }
    }
}

/// Picking a skin tone, in place of the group bar.
fn tone_row(app: &mut App, ui: &mut Ui) {
    let current = app.expressions.saved(app.demo).tone;
    ui.horizontal(|ui| {
        ui.set_height(32.0);
        ui.label(
            RichText::new(t!("Skin tone"))
                .size(13.0)
                .color(theme::MUTED),
        );
        ui.add_space(6.0);
        for tone in 0..TONES.len() {
            let (rect, response) = ui.allocate_exact_size(vec2(36.0, 32.0), Sense::click());
            if tone == current || response.hovered() {
                ui.painter().rect_filled(
                    rect.shrink(1.0),
                    8.0,
                    if tone == current {
                        theme::SELECTED
                    } else {
                        theme::HOVER
                    },
                );
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                hand(tone),
                theme::emoji(20.0),
                Color32::WHITE,
            );
            if response.clicked() {
                let demo = app.demo;
                let saved = app.expressions.saved(demo);
                saved.tone = tone;
                if !demo && let Err(error) = saved.save(&Saved::path()) {
                    crate::paths::debug_log(&format!("emoji: skin tone not saved: {error:#}"));
                }
                app.expressions.choosing_tone = false;
            }
        }
    });
}

/// "From file…": a .gif or .mp4 from disk, sent as a GIF.
fn from_file(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let busy = app
        .expressions
        .sending
        .values()
        .any(|s| *s == Sending::File);
    let button = egui::Button::new(
        RichText::new(t!("From file…"))
            .size(13.0)
            .color(theme::TEXT),
    )
    .fill(theme::BAR)
    .stroke(Stroke::new(1.0, theme::LINE))
    .corner_radius(16.0)
    .min_size(vec2(0.0, 32.0));
    let clicked = ui
        .add(button)
        .on_hover_text(t!("Send a .gif or .mp4 file as a GIF"))
        .clicked();
    if busy {
        ui.add(egui::Spinner::new().size(16.0).color(theme::MUTED));
    }
    if clicked
        && let Some(path) = rfd::FileDialog::new()
            .set_title(t!("Send a GIF"))
            .add_filter(t!("GIFs"), &["gif", "mp4"])
            .pick_file()
    {
        send_gif(app, chat_id, GifSource::File(path), Sending::File);
    }
}

fn send_gif(app: &mut App, chat_id: &str, source: GifSource, sending: Sending) {
    let token = app.expressions.next_token;
    app.expressions.next_token += 1;
    // The demo sends nothing, so nothing would ever end there.
    if !app.demo {
        app.expressions.sending.insert(token, sending);
    }
    let quote = app.reply_to.take().map(Into::into);
    app.send(Command::SendGif {
        chat: chat_id.to_owned(),
        source,
        caption: String::new(),
        quote,
        token,
    });
    app.scroll_to_bottom = 3;
}

fn gif_tab(app: &mut App, ui: &mut Ui, chat_id: &str) {
    if app.expressions.gifs.is_none() {
        let gifs = app.db.gifs(GIF_LIMIT).unwrap_or_else(|error| {
            crate::paths::debug_log(&format!("GIF list failed: {error:#}"));
            Vec::new()
        });
        app.expressions.gifs = Some(gifs);
    }
    let gifs = app.expressions.gifs.clone().unwrap_or_default();
    if gifs.is_empty() {
        empty_note(ui, t!("GIFs sent and received in your chats show up here"));
        return;
    }
    let width = ui.available_width();
    let columns = (((width + GAP) / (TILE_MIN + GAP)).floor() as usize).max(2);
    let tile_width = (width - GAP * (columns - 1) as f32) / columns as f32;
    let tile_height = (tile_width * 0.7).round();
    let rows = gifs.len().div_ceil(columns);
    ui.spacing_mut().item_spacing = vec2(GAP, GAP);
    egui::ScrollArea::vertical()
        .id_salt("gif-grid")
        .auto_shrink(false)
        .show_rows(ui, tile_height, rows, |ui, visible| {
            for row in visible {
                ui.horizontal(|ui| {
                    for gif in gifs.iter().skip(row * columns).take(columns) {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(tile_width, tile_height), Sense::click());
                        gif_tile(app, ui, gif, rect, &response);
                        if response.clicked() {
                            let source = GifSource::Seen {
                                chat: gif.chat.clone(),
                                id: gif.id.clone(),
                            };
                            let sending = Sending::Seen(gif.chat.clone(), gif.id.clone());
                            send_gif(app, chat_id, source, sending);
                        }
                    }
                });
            }
        });
}

/// One GIF: playing once its file is here (downloaded when it scrolls into view), its
/// thumbnail until then.
fn gif_tile(app: &mut App, ui: &Ui, gif: &SeenGif, rect: Rect, response: &egui::Response) {
    let key = (gif.chat.clone(), gif.id.clone());
    if !app.media.contains_key(&key) && !app.demo {
        let kept = crate::session::video_path(&gif.chat, &gif.id);
        if kept.exists() {
            app.media.insert(key.clone(), Media::Ready(kept));
        } else {
            app.download_quietly(&gif.chat, &gif.id);
        }
    }
    let radius = CornerRadius::same(8);
    ui.painter().rect_filled(rect, radius, theme::SELECTED);
    let ctx = ui.ctx().clone();
    let playing = match app.media.get(&key) {
        // Not under the viewer: it covers the panel.
        Some(Media::Ready(path)) if app.viewer.is_none() => {
            let scale = ctx.pixels_per_point();
            let pixels = [
                (rect.width() * scale).round() as u32,
                (rect.height() * scale).round() as u32,
            ];
            let path = path.clone();
            app.playback.tile(&ctx, &key, &path, pixels)
        }
        _ => None,
    };
    if let Some(texture) = playing {
        egui::Image::from_texture(texture)
            .uv(picture::cover_uv(texture.size, rect.size()))
            .corner_radius(radius)
            .paint_at(ui, rect);
    } else if let Some(thumb) = &gif.thumb {
        let uri = format!("bytes://gif-thumb/{}/{}.jpg", gif.chat, gif.id);
        app.loaded_uris.insert(uri.clone());
        // The thumbnail's own shape: some messages leave the GIF's size out.
        let size =
            picture::dimensions(thumb).map_or(rect.size(), |(w, h)| vec2(w as f32, h as f32));
        egui::Image::from_bytes(uri, egui::load::Bytes::Shared(thumb.clone()))
            .uv(picture::cover_uv(size, rect.size()))
            .corner_radius(radius)
            .show_loading_spinner(false)
            .paint_at(ui, rect);
    }
    let sending = app
        .expressions
        .sending
        .values()
        .any(|s| *s == Sending::Seen(gif.chat.clone(), gif.id.clone()));
    if sending {
        ui.painter()
            .rect_filled(rect, radius, Color32::from_black_alpha(140));
        egui::Spinner::new()
            .size(22.0)
            .color(theme::BRIGHT)
            .paint_at(ui, Rect::from_center_size(rect.center(), vec2(22.0, 22.0)));
    } else if response.hovered() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(2.0, theme::ACCENT),
            egui::StrokeKind::Inside,
        );
    }
}

/// Opens the panel for the demo scenes: `emoji` (with a search typed, unless
/// `CHIGOSAPP_DEMO_SEARCH` is set, empty for the whole grid) and `gifs`.
pub fn demo(app: &mut App, scene: &str) {
    let Some(chat) = app.open.clone() else {
        return;
    };
    match scene {
        "emoji" => {
            app.expressions.open(chat, Tab::Emoji);
            app.expressions.search =
                std::env::var("CHIGOSAPP_DEMO_SEARCH").unwrap_or_else(|_| "heart".to_owned());
        }
        "gifs" => app.expressions.open(chat, Tab::Gifs),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::{CELL, TITLE, button_id, grid_id, splice};
    use crate::ui::tests::Window;
    use egui::{Event, Key, Modifiers, vec2};

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn click(window: &mut Window, at: egui::Pos2) {
        window.press(at, true);
        window.press(at, false);
        for _ in 0..3 {
            window.frame(Vec::new());
        }
    }

    #[test]
    fn a_picked_emoji_lands_at_the_cursor_and_typing_goes_on_after_it() {
        let mut window = Window::demo();
        let chat = window.app.open.clone().unwrap();
        let composer = crate::ui::chat::composer_id(&chat);
        window.frame(vec![Event::Text("hola mundo".to_owned())]);
        for _ in 0.."mundo".len() + 1 {
            window.frame(key(Key::ArrowLeft));
        }
        assert_eq!(window.app.drafts[&chat], "hola mundo");

        let smiley = window.ctx.read_response(button_id(&chat)).unwrap().rect;
        click(&mut window, smiley.center());
        assert!(window.app.expressions.is_open_in(&chat));
        // The demo's first recent emoji, under the "Recent" title.
        let grid = window.ctx.read_response(grid_id()).unwrap().rect;
        click(&mut window, grid.min + vec2(CELL / 2.0, TITLE + CELL / 2.0));
        assert_eq!(window.app.drafts[&chat], "hola😂 mundo");
        assert!(
            window.ctx.memory(|m| m.has_focus(composer)),
            "the composer keeps the keyboard"
        );
        assert!(
            window.app.expressions.is_open_in(&chat),
            "the panel stays open"
        );
        window.frame(vec![Event::Text("!".to_owned())]);
        assert_eq!(window.app.drafts[&chat], "hola😂! mundo");

        // Escape closes the panel and leaves the draft alone; another chat closes it too.
        window.frame(key(Key::Escape));
        assert!(!window.app.expressions.is_open_in(&chat));
        assert_eq!(window.app.drafts[&chat], "hola😂! mundo");
        click(&mut window, smiley.center());
        assert!(window.app.expressions.is_open_in(&chat));
        let other = window
            .app
            .chats
            .iter()
            .map(|c| c.id.clone())
            .find(|id| *id != chat)
            .unwrap();
        let ctx = window.ctx.clone();
        window.app.open_chat(&ctx, other.clone());
        window.frame(Vec::new());
        assert!(!window.app.expressions.is_open_in(&chat));
        assert!(!window.app.expressions.is_open_in(&other));
    }

    #[test]
    fn emoji_go_in_at_the_cursor_over_the_selection() {
        let mut draft = "hola mundo".to_owned();
        assert_eq!(splice(&mut draft, Some((4, 4)), "😀"), 5);
        assert_eq!(draft, "hola😀 mundo");
        // Character indices, not bytes: after the emoji.
        assert_eq!(splice(&mut draft, Some((5, 5)), "👍🏽"), 7);
        assert_eq!(draft, "hola😀👍🏽 mundo");
        // A selection is replaced, whichever way it was made.
        let mut draft = "a big cat".to_owned();
        assert_eq!(splice(&mut draft, Some((2, 5)), "🐈"), 3);
        assert_eq!(draft, "a 🐈 cat");
        // No cursor yet: at the end. A stale cursor past the end: at the end too.
        let mut draft = "ok".to_owned();
        assert_eq!(splice(&mut draft, None, "👌"), 3);
        assert_eq!(splice(&mut draft, Some((40, 50)), "!"), 4);
        assert_eq!(draft, "ok👌!");
        let mut empty = String::new();
        assert_eq!(splice(&mut empty, None, "❤️"), 2);
        assert_eq!(empty, "❤️");
    }
}
