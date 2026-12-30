//! The chat list's right-click menu (pin, archive, mute, mark as read, favorites and lists,
//! clear, block, delete, exit a group), a community's (mute) and the question asked before what cannot be undone.

use egui::{
    Align2, Color32, CornerRadius, Frame, Key, Margin, Pos2, RichText, Sense, Ui, Vec2, vec2,
};

use crate::app::App;
use crate::model::{Chat, ChatId, ChatKind};
use crate::paths;
use crate::session::{ChatAction, Command, EIGHT_HOURS, ONE_WEEK};
use crate::theme;

/// An action waiting for "are you sure?".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub chat: ChatId,
    pub title: String,
    pub action: Ask,
}

/// What is asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    Chat(ChatAction),
    /// Blocking the person (`crate::ui::block`).
    Block,
    /// Removing someone from the group (`crate::roster`).
    Remove {
        person: String,
        name: String,
    },
}

/// The menu's entries for a chat, top to bottom. `favorite`: the chat is one of the favorites.
pub fn entries(chat: &Chat, now: i64, favorite: bool) -> Vec<(&'static str, Entry)> {
    let mut entries = vec![
        if chat.archived {
            (t!("Unarchive chat"), Entry::Do(ChatAction::Archive(false)))
        } else {
            (t!("Archive chat"), Entry::Do(ChatAction::Archive(true)))
        },
        if chat.is_muted(now) {
            (t!("Unmute notifications"), Entry::Do(ChatAction::Unmute))
        } else {
            (t!("Mute notifications"), Entry::Mute)
        },
        if chat.pinned {
            (t!("Unpin chat"), Entry::Do(ChatAction::Pin(false)))
        } else {
            (t!("Pin chat"), Entry::Do(ChatAction::Pin(true)))
        },
    ];
    if chat.unread > 0 {
        entries.push((t!("Mark as read"), Entry::Do(ChatAction::MarkRead)));
    } else {
        entries.push((t!("Mark as unread"), Entry::Do(ChatAction::MarkUnread)));
    }
    entries.push(if favorite {
        (t!("Remove from favorites"), Entry::Favorite(false))
    } else {
        (t!("Add to favorites"), Entry::Favorite(true))
    });
    entries.push((t!("Add to list"), Entry::Lists));
    entries.push((t!("Clear chat"), Entry::Ask(ChatAction::Clear)));
    if chat.kind == ChatKind::Direct {
        entries.push((t!("Block"), Entry::Block));
    }
    // As on the phone: a group is exited first, and only then deleted.
    if chat.kind == ChatKind::Group && !chat.left {
        entries.push((t!("Exit group"), Entry::Ask(ChatAction::Exit)));
    } else if chat.kind == ChatKind::Group {
        entries.push((t!("Delete group"), Entry::Ask(ChatAction::Delete)));
    } else {
        entries.push((t!("Delete chat"), Entry::Ask(ChatAction::Delete)));
    }
    entries
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    /// Done at once.
    Do(ChatAction),
    /// Asked first.
    Ask(ChatAction),
    /// Opens the mute lengths.
    Mute,
    /// Adds the chat to the favorites (`true`) or takes it out (`crate::ui::lists`).
    Favorite(bool),
    /// Opens the chat lists, to put the chat in one or take it out.
    Lists,
    /// Blocks or unblocks the person (its own label says which).
    Block,
}

/// The menu's contents.
pub fn menu(app: &mut App, ui: &mut Ui, chat: &Chat, title: &str) {
    ui.set_min_width(190.0);
    let now = paths::now_secs();
    let favorite = app.lists.is_favorite(&chat.id);
    for (label, entry) in entries(chat, now, favorite) {
        let danger = matches!(entry, Entry::Ask(ChatAction::Delete | ChatAction::Exit));
        let text = RichText::new(label).color(if danger { theme::RED } else { theme::TEXT });
        match entry {
            Entry::Mute => {
                if let Some(seconds) = mute_lengths(ui, text) {
                    act(app, &chat.id, ChatAction::Mute(seconds));
                }
            }
            Entry::Block => crate::ui::block::menu_entry(app, ui, &chat.id, title),
            Entry::Do(action) => {
                if ui.button(text).clicked() {
                    act(app, &chat.id, action);
                    ui.close();
                }
            }
            Entry::Favorite(add) => {
                if ui.button(text).clicked() {
                    crate::ui::lists::set_favorite(app, &chat.id, add);
                    ui.close();
                }
            }
            Entry::Lists => {
                ui.menu_button(text, |ui| crate::ui::lists::list_menu(app, ui, chat));
            }
            Entry::Ask(action) => {
                if action == ChatAction::Clear || danger {
                    ui.separator();
                }
                if ui.button(text).clicked() {
                    app.confirm_chat = Some(Pending {
                        chat: chat.id.clone(),
                        title: title.to_owned(),
                        action: Ask::Chat(action),
                    });
                    ui.close();
                }
            }
        }
    }
}

/// A "mute" entry opening the lengths; returns the one picked (`Some(None)`: always).
fn mute_lengths(ui: &mut Ui, label: RichText) -> Option<Option<i64>> {
    let mut picked = None;
    ui.menu_button(label, |ui| {
        ui.set_min_width(130.0);
        for (label, seconds) in [
            (t!("8 hours"), Some(EIGHT_HOURS)),
            (t!("1 week"), Some(ONE_WEEK)),
            (t!("Always"), None),
        ] {
            if ui.button(label).clicked() {
                picked = Some(seconds);
                ui.close();
            }
        }
    });
    picked
}

/// The groups of a community we are in, its announcements among them.
fn groups_of<'a>(chats: &'a [Chat], community: &'a str) -> impl Iterator<Item = &'a Chat> {
    chats
        .iter()
        .filter(move |c| c.community.as_deref() == Some(community) && !c.left)
}

/// Whether every group of a community we are in is muted.
pub fn community_muted(chats: &[Chat], community: &str, now: i64) -> bool {
    let mut groups = groups_of(chats, community).peekable();
    groups.peek().is_some() && groups.all(|c| c.is_muted(now))
}

/// The groups that muting a community for `seconds` (`None`: always) changes: not those muted
/// for longer already.
fn groups_to_mute(chats: &[Chat], community: &str, seconds: Option<i64>, now: i64) -> Vec<ChatId> {
    groups_of(chats, community)
        .filter(|c| c.muted_until != -1)
        .filter(|c| seconds.is_none_or(|s| c.muted_until < now + s))
        .map(|c| c.id.clone())
        .collect()
}

/// Muting or unmuting a community. WhatsApp mutes groups one by one, so this does it to each
/// group of it we are in (the phone follows), and keeps the whole community muted here, for the
/// groups joined later.
pub fn community_menu(app: &mut App, ui: &mut Ui, community: &str) {
    ui.set_min_width(190.0);
    let now = paths::now_secs();
    if community_muted(&app.chats, community, now) {
        if ui.button(t!("Unmute community")).clicked() {
            let muted: Vec<ChatId> = groups_of(&app.chats, community)
                .map(|c| c.id.clone())
                .collect();
            mute_community(app, community, 0);
            for chat in muted {
                act(app, &chat, ChatAction::Unmute);
            }
            ui.close();
        }
    } else if let Some(seconds) = mute_lengths(ui, RichText::new(t!("Mute community"))) {
        for chat in groups_to_mute(&app.chats, community, seconds, now) {
            act(app, &chat, ChatAction::Mute(seconds));
        }
        mute_community(app, community, seconds.map_or(-1, |seconds| now + seconds));
    }
}

fn mute_community(app: &mut App, community: &str, until: i64) {
    app.send(Command::MuteCommunity {
        community: community.to_owned(),
        until,
    });
}

fn act(app: &mut App, chat: &str, action: ChatAction) {
    app.send(Command::ChatAction {
        chat: chat.to_owned(),
        action,
    });
}

/// What the question says: (heading, body, button).
fn wording(pending: &Pending) -> (String, String, &'static str) {
    let title = &pending.title;
    let action = match &pending.action {
        Ask::Chat(action) => *action,
        Ask::Remove { name, .. } => {
            return (
                t!(
                    "Remove {name} from \"{group}\"?",
                    name = name,
                    group = title
                ),
                t!(
                    "They can no longer read or send messages in this group. What they already sent stays."
                )
                .to_owned(),
                t!("Remove from group"),
            );
        }
        Ask::Block => {
            return (
                t!("Block {name}?", name = title),
                t!("Blocked contacts can't call you or send you messages.").to_owned(),
                t!("Block"),
            );
        }
    };
    match action {
        ChatAction::Clear => (
            t!("Clear this chat?").to_owned(),
            t!(
                "The messages with {title} are deleted on this computer and on your phone. The chat stays in the list.",
                title = title
            ),
            t!("Clear chat"),
        ),
        ChatAction::Exit => (
            t!("Exit \"{title}\"?", title = title),
            t!("You stop getting this group's messages. The chat stays here until you delete it.")
                .to_owned(),
            t!("Exit group"),
        ),
        _ if ChatKind::of(&pending.chat) == ChatKind::Group => (
            t!("Delete this group?").to_owned(),
            t!(
                "\"{title}\" and its messages are deleted on this computer and on your phone.",
                title = title
            ),
            t!("Delete group"),
        ),
        _ => (
            t!("Delete this chat?").to_owned(),
            t!(
                "The chat with {title} and its messages are deleted on this computer and on your phone.",
                title = title
            ),
            t!("Delete chat"),
        ),
    }
}

/// The question, over everything, while an action waits for it.
pub fn confirm(app: &mut App, ctx: &egui::Context) {
    let Some(pending) = app.confirm_chat.clone() else {
        return;
    };
    let (heading, body, button) = wording(&pending);
    egui::Area::new(egui::Id::unique("chat-confirm-dim"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::ZERO)
        .show(ctx, |ui| {
            let screen = ctx.content_rect();
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_black_alpha(150));
            ui.allocate_rect(screen, Sense::click());
        });
    egui::Area::new(egui::Id::unique("chat-confirm"))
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
                        RichText::new(heading)
                            .font(theme::bold(18.0))
                            .color(theme::BRIGHT),
                    );
                    ui.add_space(8.0);
                    ui.label(RichText::new(body).color(theme::TEXT));
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        let go = egui::Button::new(RichText::new(button).color(Color32::WHITE))
                            .fill(theme::RED)
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add(go).clicked() {
                            app.confirm_chat = None;
                            match &pending.action {
                                Ask::Chat(action) => act(app, &pending.chat, *action),
                                Ask::Block => crate::ui::block::block(app, &pending.chat),
                                Ask::Remove { person, .. } => {
                                    app.remove_member(&pending.chat, person)
                                }
                            }
                        }
                        let cancel = egui::Button::new(t!("Cancel"))
                            .corner_radius(16.0)
                            .min_size(vec2(96.0, 32.0));
                        if ui.add(cancel).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            app.confirm_chat = None;
                        }
                    });
                });
        });
}

/// Demo scenes: `chat-menu` opens the menu on a group, `chat-delete`, `chat-exit`, `chat-block`
/// and `member-remove` (someone removed from a group) ask.
pub fn demo(app: &mut App, scene: &str, chat: &str) {
    let title = app
        .chats
        .iter()
        .find(|c| c.id == chat)
        .map(|c| app.chat_title(c))
        .unwrap_or_default();
    match scene {
        "chat-menu" => app.demo_chat_menu = Some(chat.to_owned()),
        "chat-delete" | "chat-exit" | "chat-block" | "member-remove" => {
            app.confirm_chat = Some(Pending {
                chat: chat.to_owned(),
                title,
                action: match scene {
                    "chat-exit" => Ask::Chat(ChatAction::Exit),
                    "chat-block" => Ask::Block,
                    "member-remove" => Ask::Remove {
                        person: crate::demo::CARO.to_owned(),
                        name: app.person_name(crate::demo::CARO),
                    },
                    _ => Ask::Chat(ChatAction::Delete),
                },
            });
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(chat: &Chat) -> Vec<&'static str> {
        entries(chat, 1_000, false)
            .into_iter()
            .map(|(label, _)| label)
            .collect()
    }

    #[test]
    fn groups_are_exited_before_they_can_be_deleted() {
        let mut group = Chat::new("1@g.us".to_owned());
        assert!(labels(&group).contains(&"Exit group"));
        assert!(!labels(&group).contains(&"Delete group"));
        group.left = true;
        assert!(labels(&group).contains(&"Delete group"));
        assert!(!labels(&group).contains(&"Exit group"));
        let person = Chat::new("1@s.whatsapp.net".to_owned());
        assert!(labels(&person).contains(&"Delete chat"));
        assert!(!labels(&person).contains(&"Exit group"));
    }

    #[test]
    fn the_menu_offers_the_opposite_of_the_chats_state() {
        let mut chat = Chat::new("1@s.whatsapp.net".to_owned());
        assert_eq!(
            labels(&chat)[..3],
            ["Archive chat", "Mute notifications", "Pin chat"]
        );
        assert!(!labels(&chat).contains(&"Mark as read"));
        assert!(labels(&chat).contains(&"Mark as unread"));
        chat.archived = true;
        chat.pinned = true;
        chat.muted_until = -1;
        chat.unread = 2;
        assert_eq!(
            labels(&chat)[..4],
            [
                "Unarchive chat",
                "Unmute notifications",
                "Unpin chat",
                "Mark as read"
            ]
        );
        // A mute that ran out offers muting again.
        chat.muted_until = 500;
        assert!(labels(&chat).contains(&"Mute notifications"));
    }

    #[test]
    fn favorites_and_lists_come_before_clearing() {
        let chat = Chat::new("1@s.whatsapp.net".to_owned());
        let labels = |favorite| -> Vec<&'static str> {
            entries(&chat, 1_000, favorite)
                .into_iter()
                .map(|(label, _)| label)
                .collect()
        };
        let plain = labels(false);
        let clear = plain.iter().position(|l| *l == "Clear chat").unwrap();
        assert_eq!(plain[clear - 2..clear], ["Add to favorites", "Add to list"]);
        assert!(labels(true).contains(&"Remove from favorites"));
        assert!(!labels(true).contains(&"Add to favorites"));
    }

    #[test]
    fn the_questions_name_what_goes() {
        let pending = Pending {
            chat: "1@g.us".to_owned(),
            title: "Fútbol".to_owned(),
            action: Ask::Chat(ChatAction::Delete),
        };
        assert_eq!(wording(&pending).2, "Delete group");
        let exit = Pending {
            action: Ask::Chat(ChatAction::Exit),
            ..pending
        };
        assert!(wording(&exit).0.contains("Fútbol"));
    }

    #[test]
    fn only_people_can_be_blocked() {
        assert!(labels(&Chat::new("1@s.whatsapp.net".to_owned())).contains(&"Block"));
        assert!(!labels(&Chat::new("1@g.us".to_owned())).contains(&"Block"));
    }

    #[test]
    fn muting_a_community_mutes_its_groups_and_never_shortens_a_mute() {
        let group = |id: &str, community: &str, muted_until: i64| {
            let mut chat = Chat::new(id.to_owned());
            chat.community = Some(community.to_owned());
            chat.muted_until = muted_until;
            chat
        };
        let mut left = group("5@g.us", "c", 0);
        left.left = true;
        let mut chats = vec![
            group("1@g.us", "c", 0),
            group("2@g.us", "c", -1),
            group("3@g.us", "c", 9_000),
            group("4@g.us", "other", 0),
            left,
        ];
        let now = 1_000;
        assert_eq!(groups_to_mute(&chats, "c", Some(100), now), ["1@g.us"]);
        assert_eq!(groups_to_mute(&chats, "c", None, now), ["1@g.us", "3@g.us"]);
        assert!(!community_muted(&chats, "c", now), "one still sounds");
        chats[0].muted_until = -1;
        assert!(community_muted(&chats, "c", now));
        assert!(!community_muted(&chats, "c", 9_500), "a mute ran out");
        assert!(!community_muted(&chats, "none", now));
    }
}
