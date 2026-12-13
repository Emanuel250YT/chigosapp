//! Select chats: ticks on the chat list's rows and a bar under them to archive, mark read or
//! unread, mute, pin or delete them all at once. Each change goes to the account as the chat
//! menu's own do (`crate::session::ChatAction`); deleting asks first.

use std::collections::HashSet;

use egui::{
    Align2, Color32, CornerRadius, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui,
    Vec2, pos2, vec2,
};

use crate::app::{App, Section};
use crate::model::{Chat, ChatId, ChatKind};
use crate::session::{ChatAction, Command, EIGHT_HOURS, ONE_WEEK};
use crate::theme::{self, glyph};
use crate::ui::{icon_button, paint_text};

/// WhatsApp keeps at most three chats pinned.
pub const MAX_PINNED: usize = 3;

/// The chats ticked, in the section select mode started in.
pub struct Selection {
    pub section: Section,
    pub chats: HashSet<ChatId>,
    /// "Delete" waits for its question.
    pub confirm: bool,
}

/// Starts select mode with nothing ticked.
pub fn start(app: &mut App) {
    app.tools.drawer = None;
    app.tools.selection = Some(Selection {
        section: app.section,
        chats: HashSet::new(),
        confirm: false,
    });
}

/// Whether select mode is on here; it ends when the section changes.
pub fn active(app: &mut App) -> bool {
    if app
        .tools
        .selection
        .as_ref()
        .is_some_and(|s| s.section != app.section)
    {
        app.tools.selection = None;
    }
    app.tools.selection.is_some()
}

/// Whether a chat is ticked; `None` outside select mode.
pub fn ticked(app: &App, chat: &str) -> Option<bool> {
    app.tools.selection.as_ref().map(|s| s.chats.contains(chat))
}

pub fn toggle(app: &mut App, chat: &str) {
    if let Some(selection) = app.tools.selection.as_mut()
        && !selection.chats.remove(chat)
    {
        selection.chats.insert(chat.to_owned());
    }
}

/// What the bar offers for the chats ticked: each one's opposite, as the chat menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub archive: bool,
    pub read: bool,
    pub mute: bool,
    pub pin: bool,
}

pub fn offer(chats: &[&Chat], now: i64) -> Offer {
    Offer {
        archive: chats.iter().any(|c| !c.archived),
        read: chats.iter().any(|c| c.unread > 0),
        mute: chats.iter().any(|c| !c.is_muted(now)),
        pin: chats.iter().any(|c| !c.pinned),
    }
}

/// The chats a bulk delete takes: groups still joined stay (they are exited first, one by one,
/// as on the phone).
pub fn deletable<'a>(chats: &[&'a Chat]) -> Vec<&'a Chat> {
    chats
        .iter()
        .filter(|c| c.kind != ChatKind::Group || c.left)
        .copied()
        .collect()
}

/// Select mode's header: a bare cross and how many are ticked.
pub fn header(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    let (bar, _) = ui.allocate_exact_size(vec2(full.width(), 60.0), Sense::hover());
    ui.painter().rect_filled(bar, 0.0, theme::BAR);
    let button = Rect::from_center_size(pos2(bar.left() + 30.0, bar.center().y), vec2(34.0, 34.0));
    let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(button));
    if icon_button(&mut button_ui, glyph::CLOSE, t!("Cancel"), 34.0).clicked()
        || ui.input(|i| i.key_pressed(Key::Escape))
    {
        app.tools.selection = None;
    }
    let count = app.tools.selection.as_ref().map_or(0, |s| s.chats.len());
    let title = if count == 0 {
        t!("Select chats").to_owned()
    } else {
        tn!("{n} selected|{n} selected", n = count)
    };
    paint_text(
        ui,
        pos2(bar.left() + 62.0, bar.center().y),
        &title,
        theme::bold(17.0),
        theme::BRIGHT,
        bar.width() - 78.0,
    );
}

/// The bar under the rows, with its actions; drawn before the rows so they end above it.
pub fn bar(app: &mut App, ui: &mut Ui) {
    let Some(selection) = app.tools.selection.as_ref() else {
        return;
    };
    let now = crate::paths::now_secs();
    let picked: Vec<Chat> = app
        .chats
        .iter()
        .filter(|c| selection.chats.contains(&c.id))
        .cloned()
        .collect();
    let refs: Vec<&Chat> = picked.iter().collect();
    let offer = offer(&refs, now);
    let any = !picked.is_empty();
    let mut action: Option<Bulk> = None;
    egui::Panel::bottom("select-bar")
        .exact_size(58.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().fill(theme::BAR))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            ui.painter().hline(
                rect.x_range(),
                rect.top() + 0.5,
                Stroke::new(1.0, theme::LINE),
            );
            let buttons: [(&str, &str, Bulk); 5] = [
                if offer.archive {
                    (glyph::ARCHIVE, t!("Archive chats"), Bulk::Archive(true))
                } else {
                    (glyph::ARCHIVE, t!("Unarchive chats"), Bulk::Archive(false))
                },
                if offer.read {
                    (glyph::MARK_READ, t!("Mark as read"), Bulk::Read(true))
                } else {
                    (glyph::MARK_UNREAD, t!("Mark as unread"), Bulk::Read(false))
                },
                if offer.mute {
                    (glyph::MUTE, t!("Mute notifications"), Bulk::Mute)
                } else {
                    (glyph::VOLUME, t!("Unmute notifications"), Bulk::Unmute)
                },
                if offer.pin {
                    (glyph::PIN, t!("Pin chats"), Bulk::Pin(true))
                } else {
                    (glyph::UNPIN, t!("Unpin chats"), Bulk::Pin(false))
                },
                (glyph::DELETE, t!("Delete chats"), Bulk::Delete),
            ];
            let step = rect.width() / buttons.len() as f32;
            for (index, (icon, label, bulk)) in buttons.into_iter().enumerate() {
                let center = pos2(
                    rect.left() + step * (index as f32 + 0.5),
                    rect.center().y + 1.0,
                );
                let area = Rect::from_center_size(center, vec2(40.0, 40.0));
                let mut button_ui = ui.new_child(egui::UiBuilder::new().max_rect(area));
                button_ui.add_enabled_ui(any, |ui| {
                    let response = icon_button(ui, icon, label, 40.0);
                    if bulk == Bulk::Mute {
                        egui::Popup::menu(&response).show(|ui| {
                            ui.set_min_width(130.0);
                            for (label, seconds) in [
                                (t!("8 hours"), Some(EIGHT_HOURS)),
                                (t!("1 week"), Some(ONE_WEEK)),
                                (t!("Always"), None),
                            ] {
                                if ui.button(label).clicked() {
                                    action = Some(Bulk::MuteFor(seconds));
                                }
                            }
                        });
                    } else if response.clicked() {
                        action = Some(bulk);
                    }
                });
                if !any {
                    // Dimmed while nothing is ticked.
                    ui.painter()
                        .circle_filled(center, 20.0, theme::BAR.gamma_multiply(0.5));
                }
            }
        });
    if let Some(action) = action {
        run(app, action);
    }
}

/// A bulk action from the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bulk {
    Archive(bool),
    Read(bool),
    Mute,
    MuteFor(Option<i64>),
    Unmute,
    Pin(bool),
    Delete,
}

fn run(app: &mut App, bulk: Bulk) {
    let Some(selection) = app.tools.selection.as_mut() else {
        return;
    };
    if bulk == Bulk::Delete {
        selection.confirm = true;
        return;
    }
    let ids: Vec<ChatId> = selection.chats.iter().cloned().collect();
    let chats: Vec<Chat> = app
        .chats
        .iter()
        .filter(|c| ids.contains(&c.id))
        .cloned()
        .collect();
    let now = crate::paths::now_secs();
    if bulk == Bulk::Pin(true) {
        let pinned = app.chats.iter().filter(|c| c.pinned).count();
        let more = chats.iter().filter(|c| !c.pinned).count();
        if pinned + more > MAX_PINNED {
            app.notify(t!("You can only pin up to 3 chats"));
            return;
        }
    }
    let mut sent = 0;
    for chat in &chats {
        let action = match bulk {
            Bulk::Archive(archive) if chat.archived != archive => ChatAction::Archive(archive),
            Bulk::Read(true) if chat.unread > 0 => ChatAction::MarkRead,
            Bulk::Read(false) if chat.unread == 0 => ChatAction::MarkUnread,
            Bulk::MuteFor(seconds) => ChatAction::Mute(seconds),
            Bulk::Unmute if chat.is_muted(now) => ChatAction::Unmute,
            Bulk::Pin(pin) if chat.pinned != pin => ChatAction::Pin(pin),
            _ => continue,
        };
        app.send(Command::ChatAction {
            chat: chat.id.clone(),
            action,
        });
        sent += 1;
    }
    crate::paths::debug_log(&format!("chats: bulk {bulk:?} on {sent} chats"));
    app.tools.selection = None;
}

/// The question before a bulk delete, over everything.
pub fn confirm(app: &mut App, ctx: &egui::Context) {
    let Some(selection) = app.tools.selection.as_ref().filter(|s| s.confirm) else {
        return;
    };
    let picked: Vec<Chat> = app
        .chats
        .iter()
        .filter(|c| selection.chats.contains(&c.id))
        .cloned()
        .collect();
    let refs: Vec<&Chat> = picked.iter().collect();
    let gone: Vec<ChatId> = deletable(&refs).iter().map(|c| c.id.clone()).collect();
    let kept = picked.len() - gone.len();
    egui::Area::new(egui::Id::unique("select-confirm-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    let mut answer = None;
    egui::Area::new(egui::Id::unique("select-confirm"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.set_width(380.0);
                    ui.label(
                        RichText::new(tn!(
                            "Delete {n} chat?|Delete {n} chats?",
                            n = gone.len()
                        ))
                        .font(theme::bold(18.0))
                        .color(theme::BRIGHT),
                    );
                    ui.add_space(8.0);
                    let body = if gone.is_empty() {
                        t!("Groups you are still in are not deleted: exit them first.").to_owned()
                    } else {
                        tn!(
                            "{n} chat and its messages are deleted on this computer and on your phone.|{n} chats and their messages are deleted on this computer and on your phone.",
                            n = gone.len()
                        )
                    };
                    ui.label(RichText::new(body).color(theme::TEXT));
                    if kept > 0 && !gone.is_empty() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tn!(
                                "{n} group you are still in stays: exit it first.|{n} groups you are still in stay: exit them first.",
                                n = kept
                            ))
                            .size(13.0)
                            .color(theme::MUTED),
                        );
                    }
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        if !gone.is_empty() {
                            let go = egui::Button::new(
                                RichText::new(t!("Delete chats")).color(Color32::WHITE),
                            )
                            .fill(theme::RED)
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                            if ui.add(go).clicked() {
                                answer = Some(true);
                            }
                        }
                        let cancel = egui::Button::new(t!("Cancel"))
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            answer = Some(false);
                        }
                    });
                });
        });
    match answer {
        Some(true) => {
            for chat in &gone {
                app.send(Command::ChatAction {
                    chat: chat.clone(),
                    action: ChatAction::Delete,
                });
            }
            crate::paths::debug_log(&format!("chats: bulk delete of {} chats", gone.len()));
            app.tools.selection = None;
        }
        Some(false) => {
            if let Some(selection) = app.tools.selection.as_mut() {
                selection.confirm = false;
            }
        }
        None => {}
    }
}

/// A row's tick in select mode, left of its picture.
pub fn paint_row_tick(ui: &Ui, rect: Rect, on: bool) {
    crate::ui::new_chat::paint_tick(ui, pos2(rect.left() + 24.0, rect.center().y), on);
}

/// Demo scenes: `select` (three chats ticked) and `select-delete` (the question).
pub fn demo(app: &mut App, scene: &str) {
    start(app);
    let picked: Vec<ChatId> = app
        .chats
        .iter()
        .filter(|c| !c.archived && c.community.is_none())
        .take(3)
        .map(|c| c.id.clone())
        .collect();
    if let Some(selection) = app.tools.selection.as_mut() {
        selection.chats.extend(picked);
        selection.confirm = scene == "select-delete";
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_offers_the_opposite_of_what_the_chats_are() {
        let mut a = Chat::new("1@s.whatsapp.net".to_owned());
        let mut b = Chat::new("2@s.whatsapp.net".to_owned());
        assert_eq!(
            offer(&[&a, &b], 100),
            Offer {
                archive: true,
                read: false,
                mute: true,
                pin: true
            }
        );
        a.pinned = true;
        b.pinned = true;
        a.muted_until = -1;
        b.muted_until = 500;
        a.unread = 3;
        a.archived = true;
        b.archived = true;
        assert_eq!(
            offer(&[&a, &b], 100),
            Offer {
                archive: false,
                read: true,
                mute: false,
                pin: false
            }
        );
    }

    #[test]
    fn groups_still_joined_are_not_deleted_in_bulk() {
        let person = Chat::new("1@s.whatsapp.net".to_owned());
        let joined = Chat::new("10@g.us".to_owned());
        let mut left = Chat::new("11@g.us".to_owned());
        left.left = true;
        let gone: Vec<&str> = deletable(&[&person, &joined, &left])
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(gone, ["1@s.whatsapp.net", "11@g.us"]);
    }
}
