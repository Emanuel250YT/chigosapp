//! The business tools: the business profile, the catalog, orders, quick replies, labels and lists,
//! and the links the desktop app sends to Meta's own pages (ads, broadcasts, help). The left side
//! lists them in groups, as the official app does; a page opens on the right side.

mod catalog;
mod orders;
mod profile;
mod quick_replies;

use egui::text::{CCursor, CCursorRange};
use egui::{
    Align2, Color32, CornerRadius, FontId, Frame, Key, Margin, Modifiers, Pos2, Rect, RichText,
    Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::app::App;
use crate::business::{ADS_URL, BROADCASTS_URL, HELP_URL, PICKER_ROWS, Page};
use crate::lists::Editor;
use crate::theme::{self, glyph};

/// Room at each side of a page's content, and the widest it gets.
const SIDE: f32 = 32.0;
const COLUMN: f32 = 720.0;

/// A row of the left side: a page here, or Meta's page in the browser.
#[derive(Clone, Copy)]
enum Entry {
    Page(Page),
    Web(&'static str),
}

/// A tool on the left side: its icon, name, what it does and where it leads.
type Tool = (&'static str, &'static str, &'static str, Entry);

pub fn pane(app: &mut App, ui: &mut Ui) {
    crate::ui::pane_header(ui, t!("Business tools"));
    let ctx = ui.ctx().clone();
    let current = if app.open.is_none() {
        app.business.page
    } else {
        None
    };
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt("business-tools")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let rows: [(&str, &[Tool]); 3] = [
                (
                    t!("Grow your business"),
                    &[
                        (
                            glyph::STORE,
                            t!("Business profile"),
                            t!("Edit address, hours and website"),
                            Entry::Page(Page::Profile),
                        ),
                        (
                            glyph::TAG,
                            t!("Catalog"),
                            t!("Show your products and services"),
                            Entry::Page(Page::Catalog),
                        ),
                        (
                            glyph::ORDERS,
                            t!("Orders"),
                            t!("Manage orders and payments"),
                            Entry::Page(Page::Orders),
                        ),
                    ],
                ),
                (
                    t!("Reach more customers"),
                    &[
                        (
                            glyph::CHANNELS,
                            t!("Ads"),
                            t!("Create ads that lead to WhatsApp"),
                            Entry::Web(ADS_URL),
                        ),
                        (
                            glyph::BROADCAST,
                            t!("Business broadcasts"),
                            t!("See all broadcasts and audiences"),
                            Entry::Web(BROADCASTS_URL),
                        ),
                    ],
                ),
                (
                    t!("Messaging"),
                    &[
                        (
                            glyph::LIGHTNING,
                            t!("Quick replies"),
                            t!("Reuse frequent messages"),
                            Entry::Page(Page::QuickReplies),
                        ),
                        (
                            glyph::LIST,
                            t!("Lists"),
                            t!("Manage people and groups"),
                            Entry::Page(Page::Lists),
                        ),
                    ],
                ),
            ];
            for (group, entries) in rows {
                ui.add_space(14.0);
                group_title(ui, group);
                for (icon, title, text, entry) in entries {
                    let (selected, web) = match entry {
                        Entry::Page(page) => (current == Some(*page), false),
                        Entry::Web(_) => (false, true),
                    };
                    let response = row(ui, icon, title, text, selected, web);
                    // A web page opens with the wheel too, as links do in browsers.
                    if response.clicked() || (web && response.middle_clicked()) {
                        picked = Some(*entry);
                    }
                }
            }
            ui.add_space(10.0);
            let line = ui.cursor().top();
            let width = ui.max_rect().width();
            ui.painter().hline(
                (ui.max_rect().left() + 24.0)..=(ui.max_rect().left() + width - 24.0),
                line,
                Stroke::new(1.0, theme::LINE),
            );
            ui.add_space(10.0);
            if row(
                ui,
                glyph::HELP,
                t!("Business help center"),
                t!("Get help and contact us"),
                false,
                true,
            )
            .clicked()
            {
                picked = Some(Entry::Web(HELP_URL));
            }
            ui.add_space(16.0);
            Frame::new()
                .inner_margin(Margin::symmetric(24, 0))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(t!(
                                "Ads, business broadcasts and the help center are Meta's own pages: they open in your browser."
                            ))
                            .size(12.5)
                            .color(theme::FAINT),
                        )
                        .wrap(),
                    );
                });
            ui.add_space(20.0);
        });
    match picked {
        Some(Entry::Page(page)) => app.open_business_page(&ctx, page),
        Some(Entry::Web(url)) => ctx.open_url(egui::OpenUrl::new_tab(url)),
        None => {}
    }
}

fn group_title(ui: &mut Ui, text: &str) {
    let width = ui.max_rect().width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
    crate::ui::paint_text(
        ui,
        pos2(rect.left() + 24.0, rect.center().y),
        text,
        FontId::proportional(13.5),
        theme::MUTED,
        width - 48.0,
    );
}

/// A tool: its icon, its name and what it does; Meta's pages carry the "opens outside" mark.
fn row(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    text: &str,
    selected: bool,
    web: bool,
) -> egui::Response {
    let width = ui.max_rect().width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 62.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    ui.painter().text(
        pos2(rect.left() + 38.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(20.0),
        if selected {
            theme::ACCENT
        } else {
            theme::MUTED
        },
    );
    let left = rect.left() + 68.0;
    let room = rect.right() - left - if web { 44.0 } else { 20.0 };
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y - 10.0),
        title,
        FontId::proportional(15.5),
        theme::BRIGHT,
        room,
    );
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y + 11.0),
        text,
        FontId::proportional(13.0),
        theme::MUTED,
        room,
    );
    if web {
        ui.painter().text(
            pos2(rect.right() - 26.0, rect.center().y),
            Align2::CENTER_CENTER,
            glyph::OPEN_OUTSIDE,
            theme::icon(13.0),
            theme::FAINT,
        );
        return response.on_hover_text(t!("Opens in your browser"));
    }
    response
}

/// The right side: the open page, or the section's welcome while none is.
pub fn empty(app: &mut App, ui: &mut Ui) {
    app.poll_orders();
    match app.business.page {
        None => crate::ui::empty_pane(
            ui,
            glyph::STORE,
            t!("Business tools"),
            t!("Manage your business and reach more customers, all in one place."),
        ),
        Some(Page::Profile) => profile::page(app, ui),
        Some(Page::Catalog) => catalog::page(app, ui),
        Some(Page::Orders) => orders::page(app, ui),
        Some(Page::QuickReplies) => quick_replies::page(app, ui),
        Some(Page::Lists) => lists_page(app, ui),
    }
}

/// What a page's bar asks for.
#[derive(PartialEq, Eq)]
enum Bar {
    Stay,
    Back,
    Close,
}

/// A page's bar: its title, a back arrow when a page inside it is open, and a bare X that closes
/// it. Esc goes back, or closes it, while nothing takes the keyboard.
fn bar(ui: &mut Ui, title: &str, back: bool, busy: bool) -> Bar {
    let width = ui.max_rect().width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 60.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::BAR);
    let mut asked = Bar::Stay;
    let mut left = rect.left() + 24.0;
    if back {
        let button =
            Rect::from_center_size(pos2(rect.left() + 30.0, rect.center().y), vec2(34.0, 34.0));
        let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
        if crate::ui::icon_button(&mut button_ui, glyph::BACK, t!("Back"), 34.0).clicked() {
            asked = Bar::Back;
        }
        left = rect.left() + 62.0;
    }
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y),
        title,
        theme::bold(17.0),
        theme::BRIGHT,
        rect.right() - left - 90.0,
    );
    let close =
        Rect::from_center_size(pos2(rect.right() - 30.0, rect.center().y), vec2(34.0, 34.0));
    let mut close_ui = ui.new_child(egui::UiBuilder::new().max_rect(close));
    if crate::ui::icon_button(&mut close_ui, glyph::CLOSE, t!("Close"), 34.0).clicked() {
        asked = Bar::Close;
    }
    if busy {
        let spinner =
            Rect::from_center_size(pos2(rect.right() - 70.0, rect.center().y), vec2(18.0, 18.0));
        ui.put(spinner, egui::Spinner::new().size(18.0).color(theme::MUTED));
    }
    let free = ui.memory(|m| m.focused().is_none()) && !dialog_open(ui.ctx());
    if asked == Bar::Stay && free && ui.input(|i| i.key_pressed(Key::Escape)) {
        asked = if back { Bar::Back } else { Bar::Close };
    }
    asked
}

/// Whether one of the section's dialogs is over the window (Esc is theirs then).
fn dialog_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("business-dialog")))
        .unwrap_or(false)
}

fn set_dialog_open(ctx: &egui::Context, open: bool) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("business-dialog"), open));
}

/// A page's content: centred, at most [`COLUMN`] wide, with room at the sides.
fn column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let full = ui.available_width();
    let width = (full - 2.0 * SIDE).clamp(200.0, COLUMN);
    let margin = ((full - width) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(margin);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui);
        });
    });
}

/// A field's name, in the accent colour as the profile page has them.
fn label(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(13.5).color(theme::ACCENT));
    ui.add_space(4.0);
}

fn note(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme::FAINT)).wrap());
}

/// A text field without a box: the text on a faint line, the accent's while typing, and the
/// characters left at its right while it has the keyboard.
fn field(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    text: &mut String,
    limit: usize,
    hint: &str,
    multiline: bool,
) -> egui::Response {
    let width = ui.available_width();
    let edit = if multiline {
        TextEdit::multiline(text).desired_rows(2)
    } else {
        TextEdit::singleline(text)
    };
    let response = ui.add(
        edit.id(egui::Id::unique(("business-field", id)))
            .char_limit(limit)
            .frame(Frame::NONE)
            .font(FontId::proportional(15.0))
            .text_color(theme::BRIGHT)
            .hint_text(RichText::new(hint).color(theme::FAINT))
            .desired_width(width - 44.0),
    );
    let focused = response.has_focus();
    let y = response.rect.bottom() + 4.0;
    ui.painter().hline(
        response.rect.left()..=(response.rect.left() + width),
        y,
        if focused {
            Stroke::new(2.0, theme::ACCENT)
        } else {
            Stroke::new(1.0, theme::LINE)
        },
    );
    if focused {
        ui.painter().text(
            pos2(response.rect.left() + width, response.rect.top() + 9.0),
            Align2::RIGHT_CENTER,
            (limit.saturating_sub(text.chars().count())).to_string(),
            FontId::proportional(12.0),
            theme::FAINT,
        );
    }
    ui.add_space(8.0);
    response
}

/// The accent button that does a page's main thing.
fn primary(ui: &mut Ui, text: &str, enabled: bool) -> egui::Response {
    let button = egui::Button::new(RichText::new(text).color(if enabled {
        theme::CHAT
    } else {
        theme::FAINT
    }))
    .fill(if enabled { theme::ACCENT } else { theme::INPUT })
    .corner_radius(16.0)
    .min_size(vec2(96.0, 32.0));
    ui.add_enabled(enabled, button)
}

fn secondary(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(text)
            .corner_radius(16.0)
            .min_size(vec2(96.0, 32.0)),
    )
}

/// A link-coloured text with an icon, as a button.
fn link(ui: &mut Ui, icon: &str, text: &str) -> egui::Response {
    let response = ui
        .horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(
                RichText::new(icon)
                    .font(theme::icon(13.0))
                    .color(theme::LINK),
            );
            ui.label(RichText::new(text).size(14.0).color(theme::LINK))
        })
        .response;
    ui.interact(response.rect, response.id.with("link"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A spinner or a message in the middle of a page.
fn middle(ui: &mut Ui, spinner: bool, text: &str) {
    ui.add_space(80.0);
    ui.vertical_centered(|ui| {
        if spinner {
            ui.add(egui::Spinner::new().size(26.0).color(theme::MUTED));
            ui.add_space(12.0);
        }
        ui.add(egui::Label::new(RichText::new(text).size(14.5).color(theme::MUTED)).wrap());
    });
}

/// A picture filling `rect` (cut to its shape), once it is decoded. Returns whether it drew.
fn picture(
    app: &mut App,
    ui: &Ui,
    rect: Rect,
    uri: String,
    bytes: std::sync::Arc<[u8]>,
    radius: f32,
) -> bool {
    app.loaded_uris.insert(uri.clone());
    let image = egui::Image::from_bytes(uri, egui::load::Bytes::Shared(bytes))
        .corner_radius(radius)
        .show_loading_spinner(false);
    match image.load_for_size(ui.ctx(), rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => {
            image
                .uv(crate::playback::picture::cover_uv(
                    texture.size,
                    rect.size(),
                ))
                .paint_at(ui, rect);
            true
        }
        _ => false,
    }
}

// ---- Lists -------------------------------------------------------------------------------------

/// Labels became lists: Favorites and the person's own lists, each opening the list editor.
fn lists_page(app: &mut App, ui: &mut Ui) {
    if bar(ui, t!("Lists"), false, false) == Bar::Close {
        app.business.page = None;
        return;
    }
    let mut edit = None;
    let mut new = false;
    egui::ScrollArea::vertical()
        .id_salt("business-lists")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(22.0);
            column(ui, |ui| {
                note(
                    ui,
                    t!("Sort customers and groups into lists, like new customers or orders to deliver. Lists show above your chats and are kept on your phone too."),
                );
                ui.add_space(14.0);
                if link(ui, glyph::ADD, t!("New list")).clicked() {
                    new = true;
                }
                ui.add_space(10.0);
                let favorites = app.lists.favorites().count();
                if list_row(ui, glyph::STAR, t!("Favorites"), favorites).clicked() {
                    edit = Some(None);
                }
                let lists = app.lists.shown.clone();
                for list in &lists {
                    let count = app.lists.members(&list.id).count();
                    if list_row(ui, glyph::LIST, &list.name, count).clicked() {
                        edit = Some(Some(list.clone()));
                    }
                }
            });
            ui.add_space(24.0);
        });
    if new {
        app.lists.editor = Some(Editor::new_list(Vec::new()));
    }
    match edit {
        Some(Some(list)) => {
            let members: Vec<String> = app.lists.members(&list.id).cloned().collect();
            app.lists.editor = Some(Editor::for_list(&list, members));
        }
        Some(None) => {
            let members: Vec<String> = app.lists.favorites().cloned().collect();
            app.lists.editor = Some(Editor::for_favorites(members));
        }
        None => {}
    }
}

fn list_row(ui: &mut Ui, icon: &str, name: &str, count: usize) -> egui::Response {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, 56.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, 8.0, theme::HOVER);
    }
    ui.painter().text(
        pos2(rect.left() + 20.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(17.0),
        theme::MUTED,
    );
    crate::ui::paint_text(
        ui,
        pos2(rect.left() + 48.0, rect.center().y - 9.0),
        name,
        FontId::proportional(15.0),
        theme::BRIGHT,
        width - 100.0,
    );
    crate::ui::paint_text(
        ui,
        pos2(rect.left() + 48.0, rect.center().y + 11.0),
        &tn!("{n} chat|{n} chats", n = count),
        FontId::proportional(12.5),
        theme::MUTED,
        width - 100.0,
    );
    ui.painter().text(
        pos2(rect.right() - 18.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::EDIT,
        theme::icon(13.0),
        if response.hovered() {
            theme::TEXT
        } else {
            theme::FAINT
        },
    );
    response
}

// ---- Dialogs -----------------------------------------------------------------------------------

/// The section's dialogs, over everything: the quick reply editor, deleting one, and sending a
/// product to a chat.
pub fn dialogs(app: &mut App, ctx: &egui::Context) {
    let open = app.business.editor.is_some()
        || app.business.confirm_delete.is_some()
        || app.business.share.is_some();
    set_dialog_open(ctx, open);
    quick_replies::editor(app, ctx);
    quick_replies::confirm_delete(app, ctx);
    catalog::share_dialog(app, ctx);
}

fn dim(ctx: &egui::Context, id: &str) {
    egui::Area::new(egui::Id::unique(("business-dim", id)))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
}

/// A dialog in the window's middle, over a dimmed window.
fn dialog<R>(ctx: &egui::Context, id: &str, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    dim(ctx, id);
    egui::Area::new(egui::Id::unique(("business-dialog", id)))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.set_width(width);
                    add(ui)
                })
                .inner
        })
        .inner
}

/// A rounded input, like the chat search.
fn input<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(theme::INPUT)
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

// ---- Quick replies in the message box ------------------------------------------------------------

/// The quick replies above the message box while it holds "/" and a shortcut being typed: up and
/// down pick one, Enter or a click puts its message in the box, Esc closes them for that text.
/// Drawn before the box (it takes those keys first), where the box was last frame.
pub fn quick_reply_picker(app: &mut App, ui: &mut Ui, chat_id: &str) {
    if app.business.quick_replies.is_empty() {
        return;
    }
    let ctx = ui.ctx().clone();
    let id = crate::ui::chat::composer_id(chat_id);
    let over = std::mem::take(&mut app.business.picker.over);
    if !over.answers(&ctx, id) {
        return;
    }
    let Some(composer) = ctx.read_response(id).map(|r| r.rect) else {
        return;
    };
    let draft = app.drafts.get(chat_id).cloned().unwrap_or_default();
    if app.business.picker.dismissed.as_deref() == Some(draft.as_str()) {
        return;
    }
    app.business.picker.dismissed = None;
    let found: Vec<crate::business::QuickReply> =
        match crate::business::matching(&app.business.quick_replies, &draft) {
            Some(found) if !found.is_empty() => {
                found.into_iter().take(PICKER_ROWS).cloned().collect()
            }
            _ => return,
        };
    let picker = &mut app.business.picker;
    if picker.draft != draft {
        picker.draft = draft.clone();
        picker.selected = 0;
    }
    let (up, down, enter, escape) = ctx.input_mut(|i| {
        (
            i.consume_key(Modifiers::NONE, Key::ArrowUp),
            i.consume_key(Modifiers::NONE, Key::ArrowDown),
            i.consume_key(Modifiers::NONE, Key::Enter),
            i.consume_key(Modifiers::NONE, Key::Escape),
        )
    });
    let last = found.len() - 1;
    if up {
        picker.selected = picker.selected.checked_sub(1).unwrap_or(last);
    }
    if down {
        picker.selected = if picker.selected >= last {
            0
        } else {
            picker.selected + 1
        };
    }
    picker.selected = picker.selected.min(last);
    if escape {
        picker.dismissed = Some(draft);
        app.focus_composer = true;
        return;
    }
    let mut chosen = enter.then_some(picker.selected);
    let row_height = 50.0;
    let width = composer.width() + 28.0;
    let height = 30.0 + row_height * found.len() as f32 + 12.0;
    let pos = pos2(composer.left() - 14.0, composer.top() - 22.0 - height);
    let area = egui::Area::new(egui::Id::unique(("quick-reply-picker", chat_id)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(&ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .stroke(Stroke::new(1.0, theme::LINE))
                .corner_radius(12.0)
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    ui.set_width(width - 12.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let (title, _) =
                        ui.allocate_exact_size(vec2(width - 12.0, 30.0), Sense::hover());
                    ui.painter().text(
                        pos2(title.left() + 12.0, title.center().y),
                        Align2::LEFT_CENTER,
                        glyph::LIGHTNING,
                        theme::icon(12.0),
                        theme::MUTED,
                    );
                    ui.painter().text(
                        pos2(title.left() + 32.0, title.center().y),
                        Align2::LEFT_CENTER,
                        t!("Quick replies"),
                        FontId::proportional(12.5),
                        theme::MUTED,
                    );
                    for (index, reply) in found.iter().enumerate() {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(width - 12.0, row_height), Sense::click());
                        if response.hovered() && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
                            app.business.picker.selected = index;
                        }
                        if index == app.business.picker.selected {
                            ui.painter().rect_filled(rect, 8.0, theme::SELECTED);
                        }
                        crate::ui::paint_text(
                            ui,
                            pos2(rect.left() + 12.0, rect.center().y - 10.0),
                            &format!("/{}", reply.shortcut),
                            theme::bold(14.0),
                            theme::ACCENT,
                            rect.width() - 24.0,
                        );
                        let first = reply.message.lines().next().unwrap_or_default();
                        crate::ui::paint_text(
                            ui,
                            pos2(rect.left() + 12.0, rect.center().y + 11.0),
                            first,
                            FontId::proportional(13.5),
                            theme::TEXT,
                            rect.width() - 24.0,
                        );
                        if response.clicked() {
                            chosen = Some(index);
                        }
                    }
                });
        });
    let (over, clicked) = over.drawn(&ctx, area.response.rect);
    app.business.picker.over = over;
    app.focus_composer |= clicked;
    if let Some(index) = chosen
        && let Some(reply) = found.get(index)
    {
        let text = reply.message.clone();
        let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(text.chars().count()))));
        state.store(&ctx, id);
        app.drafts.insert(chat_id.to_owned(), text);
        app.business.picker = Default::default();
        ctx.memory_mut(|m| m.request_focus(id));
        app.typed();
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use crate::app::Section;
    use crate::business::Page;
    use crate::ui::tests::Window;

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    #[test]
    fn orders_read_before_their_chat_was_locked_do_not_show() {
        let mut app = Window::demo().app;
        let order = |chat: &str| crate::business::Order {
            chat: chat.to_owned(),
            id: "ORDER1".to_owned(),
            ts: 1,
            from_me: false,
            order_id: String::new(),
            token: None,
            seller: None,
            title: String::new(),
            items: 1,
            status: crate::business::OrderStatus::Inquiry,
            total: None,
            note: String::new(),
            thumb: None,
        };
        let (locked, other) = ("1@s.whatsapp.net", "2@s.whatsapp.net");
        let (tx, rx) = std::sync::mpsc::channel();
        app.business.orders.found = Some(rx);
        tx.send(vec![order(locked), order(other)]).unwrap();
        app.locked.insert(locked.to_owned());
        app.poll_orders();
        let shown: Vec<&str> = app
            .business
            .orders
            .orders
            .iter()
            .map(|o| &*o.chat)
            .collect();
        assert_eq!(shown, [other]);
    }

    #[test]
    fn every_page_draws() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        window.app.business.account = Some(true);
        crate::ui::rail::go(&mut window.app, Section::Business);
        window.frame(Vec::new());
        for page in [
            Page::Profile,
            Page::Catalog,
            Page::Orders,
            Page::QuickReplies,
            Page::Lists,
        ] {
            window.app.open_business_page(&ctx, page);
            assert!(window.app.open.is_none(), "a page closes the open chat");
            window.frame(Vec::new());
            window.frame(Vec::new());
        }
    }

    #[test]
    fn a_slash_in_the_box_offers_quick_replies() {
        let mut window = Window::demo();
        let ctx = window.ctx.clone();
        crate::demo::business::enter(&mut window.app, &ctx, "quick-reply-picker");
        let chat = window.app.open.clone().expect("a chat is open");
        window.frame(Vec::new());
        window.frame(Vec::new());
        let composer = crate::ui::chat::composer_id(&chat);
        assert!(ctx.memory(|m| m.has_focus(composer)));
        window.frame(key(Key::ArrowDown));
        window.frame(key(Key::Enter));
        let draft = window.app.drafts.get(&chat).cloned().unwrap_or_default();
        assert!(
            !draft.starts_with('/'),
            "Enter put a quick reply in: {draft}"
        );
        assert!(
            window
                .app
                .business
                .quick_replies
                .iter()
                .any(|r| r.message == draft)
        );
        // A click picks one too, though pressing it takes the keyboard from the box.
        window.app.drafts.insert(chat.clone(), "/".to_owned());
        window.app.focus_composer = true;
        window.frame(Vec::new());
        window.frame(Vec::new());
        let reply = window.app.business.quick_replies[0].clone();
        let at = window
            .find(&format!("/{}", reply.shortcut))
            .expect("the quick replies are offered");
        window.click(at, egui::PointerButton::Primary);
        assert_eq!(window.app.drafts[&chat], reply.message);
        assert!(ctx.memory(|m| m.has_focus(composer)), "ready to go on");
    }
}
