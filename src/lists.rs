//! Favorites and chat lists, like the phone's Lists. WhatsApp keeps both in the account's app
//! state, so they follow the phone both ways: a list is a "label" (`label_edit`) and its chats
//! are label associations (`label_jid`); favorites are one ordered list of chats of their own
//! (`favorites`). This module holds what the window knows of them, the commands it sends, and the
//! list editor's state (`crate::ui::lists` draws it).

use std::collections::{HashMap, HashSet};

use anyhow::Result;

use crate::db::{Batch, Db};
use crate::model::ChatId;

/// `LabelEditAction.ListType` wire values told apart here.
pub const KIND_NONE: i32 = 0;
pub const KIND_FAVORITES: i32 = 3;
pub const KIND_CUSTOM: i32 = 5;

/// The phone's own list for Meta AI chats, never a list the person made.
const META_AI_LIST: &str = "__meta_ai_list__";

/// A list as the account's app state defines it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatList {
    /// The store's own key for the list, steady while it exists: the chat list's filter names
    /// a list by it.
    pub key: i64,
    /// WhatsApp's label id.
    pub id: String,
    pub name: String,
    /// `ListType` wire value; `None` when the definition carried none (older labels).
    pub kind: Option<i32>,
    pub predefined: Option<i32>,
    /// `orderIndex`: where the phone puts it among the lists.
    pub position: Option<i32>,
    pub color: Option<i32>,
    pub active: Option<bool>,
    pub immutable: Option<bool>,
    pub mute_end_ms: Option<i64>,
}

impl ChatList {
    /// A list made here.
    pub fn custom(id: &str, name: &str, position: Option<i32>) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: Some(KIND_CUSTOM),
            position,
            active: Some(true),
            ..Self::default()
        }
    }

    /// A list the person made, as WhatsApp tells them from its predefined and system lists:
    /// the custom type, or an older label with neither a type nor a predefined id.
    pub fn is_custom(&self) -> bool {
        if self.id == META_AI_LIST {
            return false;
        }
        match self.kind {
            Some(KIND_CUSTOM) => true,
            None | Some(KIND_NONE) => self.predefined.is_none(),
            Some(_) => false,
        }
    }

    pub fn is_favorites(&self) -> bool {
        self.kind == Some(KIND_FAVORITES)
    }

    /// Shown as a filter above the chats: the person's own lists that are not switched off.
    pub fn is_shown(&self) -> bool {
        self.is_custom() && self.active != Some(false)
    }
}

/// Orders lists as the phone does: by their position (lists without one last), then numeric ids
/// before others, by number, then by id.
pub fn sort(lists: &mut [ChatList]) {
    lists.sort_by(|a, b| {
        let position = match (a.position, b.position) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        position.then_with(|| match (a.id.parse::<i64>(), b.id.parse::<i64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y).then_with(|| a.id.cmp(&b.id)),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            (Err(_), Err(_)) => a.id.cmp(&b.id),
        })
    });
}

/// The id for a new list: one more than the biggest numeric id in use (WhatsApp's ids are small
/// decimal numbers, and an id is an upsert key: reusing one would replace that list).
pub fn next_id<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    let biggest = ids
        .into_iter()
        .filter_map(|id| id.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    (biggest + 1).to_string()
}

/// The position for a new list: after every other list.
pub fn next_position<'a>(lists: impl IntoIterator<Item = &'a ChatList>) -> Option<i32> {
    lists
        .into_iter()
        .filter_map(|list| list.position)
        .max()
        .map(|p| p.saturating_add(1))
}

/// A change to the lists or the favorites, made here and sent to the account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListCommand {
    Create {
        name: String,
        chats: Vec<ChatId>,
    },
    /// Renames a list (when `name` is set) and adds or takes out chats.
    Edit {
        list: String,
        name: Option<String>,
        add: Vec<ChatId>,
        remove: Vec<ChatId>,
    },
    Delete {
        list: String,
    },
    Favorites {
        add: Vec<ChatId>,
        remove: Vec<ChatId>,
    },
}

impl ListCommand {
    /// What the notice says when it fails, with the library's error.
    pub fn failure(&self, error: &dyn std::fmt::Display) -> String {
        match self {
            ListCommand::Create { .. } => t!("Could not create the list: {error}", error = error),
            ListCommand::Edit { .. } => t!("Could not change the list: {error}", error = error),
            ListCommand::Delete { .. } => t!("Could not delete the list: {error}", error = error),
            ListCommand::Favorites { .. } => {
                t!("Could not change your favorites: {error}", error = error)
            }
        }
    }

    /// The command's kind without names or chats, for the log.
    pub fn kind(&self) -> &'static str {
        match self {
            ListCommand::Create { .. } => "create",
            ListCommand::Edit { .. } => "edit",
            ListCommand::Delete { .. } => "delete",
            ListCommand::Favorites { .. } => "favorites",
        }
    }
}

/// The favorites after a change: the ones kept in their order, then the added ones. Each is
/// (chat, the JID the phone knows it by).
pub fn changed_favorites(
    current: &[(ChatId, String)],
    add: &[ChatId],
    remove: &[ChatId],
    jid_of: &dyn Fn(&str) -> String,
) -> Vec<(ChatId, String)> {
    let mut favorites: Vec<(ChatId, String)> = current
        .iter()
        .filter(|(chat, _)| !remove.contains(chat))
        .cloned()
        .collect();
    for chat in add {
        if !favorites.iter().any(|(c, _)| c == chat) {
            favorites.push((chat.clone(), jid_of(chat)));
        }
    }
    favorites
}

/// Writes what a command did into the store, once the account took it (or at once in the demo).
/// `new_id` names the list `Create` made and `position` where it goes; `jid_of` gives the JID the
/// phone knows a chat by.
pub fn store(
    b: &Batch,
    command: &ListCommand,
    new_id: &str,
    position: Option<i32>,
    jid_of: &dyn Fn(&str) -> String,
) -> Result<()> {
    match command {
        ListCommand::Create { name, chats } => {
            b.upsert_list(&ChatList::custom(new_id, name, position))?;
            for chat in chats {
                b.set_list_member(new_id, chat, &jid_of(chat), true)?;
            }
        }
        ListCommand::Edit {
            list,
            name,
            add,
            remove,
        } => {
            if let Some(name) = name {
                b.rename_list(list, name)?;
            }
            for chat in add {
                b.set_list_member(list, chat, &jid_of(chat), true)?;
            }
            for chat in remove {
                b.set_list_member(list, chat, &jid_of(chat), false)?;
            }
        }
        ListCommand::Delete { list } => b.delete_list(list)?,
        ListCommand::Favorites { add, remove } => {
            let current = b.favorites()?;
            b.set_favorites(&changed_favorites(&current, add, remove, jid_of))?;
            // A chat on the phone's Favorites list by association leaves it too.
            for list in b.favorite_lists()? {
                for chat in remove {
                    b.set_list_member(&list, chat, &jid_of(chat), false)?;
                }
            }
        }
    }
    Ok(())
}

/// What the list editor is changing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    New,
    /// A list, by WhatsApp's id.
    List(String),
    Favorites,
}

/// The list editor: a name and the chats picked for it.
#[derive(Clone, Debug)]
pub struct Editor {
    pub target: Target,
    pub name: String,
    /// The name it had when the editor opened.
    pub old_name: String,
    pub chosen: HashSet<ChatId>,
    /// The chats it held when the editor opened.
    pub before: HashSet<ChatId>,
    /// The chats picked when the editor opened, listed first (it held them, or a new list was
    /// started from a chat's menu).
    pub first: HashSet<ChatId>,
    pub search: String,
    /// Put the cursor in the name field on the next frame.
    pub focus: bool,
}

impl Editor {
    pub fn new_list(chats: impl IntoIterator<Item = ChatId>) -> Self {
        Self::open(Target::New, "", chats)
    }

    pub fn for_list(list: &ChatList, chats: impl IntoIterator<Item = ChatId>) -> Self {
        Self::open(Target::List(list.id.clone()), &list.name, chats)
    }

    pub fn for_favorites(chats: impl IntoIterator<Item = ChatId>) -> Self {
        Self::open(Target::Favorites, "", chats)
    }

    fn open(target: Target, name: &str, chats: impl IntoIterator<Item = ChatId>) -> Self {
        let chosen: HashSet<ChatId> = chats.into_iter().collect();
        let before = if target == Target::New {
            HashSet::new()
        } else {
            chosen.clone()
        };
        Self {
            focus: target != Target::Favorites,
            target,
            name: name.to_owned(),
            old_name: name.to_owned(),
            first: chosen.clone(),
            chosen,
            before,
            search: String::new(),
        }
    }

    pub fn toggle(&mut self, chat: &str) {
        if !self.chosen.remove(chat) {
            self.chosen.insert(chat.to_owned());
        }
    }

    pub fn can_save(&self) -> bool {
        self.target == Target::Favorites || !self.name.trim().is_empty()
    }

    /// What "Save" sends; `None` when nothing changed or the list has no name.
    pub fn command(&self) -> Option<ListCommand> {
        if !self.can_save() {
            return None;
        }
        let mut add: Vec<ChatId> = self.chosen.difference(&self.before).cloned().collect();
        let mut remove: Vec<ChatId> = self.before.difference(&self.chosen).cloned().collect();
        add.sort();
        remove.sort();
        let name = self.name.trim().to_owned();
        match &self.target {
            Target::New => Some(ListCommand::Create { name, chats: add }),
            Target::List(list) => {
                let name = (name != self.old_name.trim()).then_some(name);
                (name.is_some() || !add.is_empty() || !remove.is_empty()).then(|| {
                    ListCommand::Edit {
                        list: list.clone(),
                        name,
                        add,
                        remove,
                    }
                })
            }
            Target::Favorites => (!add.is_empty() || !remove.is_empty())
                .then_some(ListCommand::Favorites { add, remove }),
        }
    }
}

/// The window's lists and favorites, read from the store.
#[derive(Default)]
pub struct Lists {
    /// The person's own lists, in the phone's order: the chat list's filters.
    pub shown: Vec<ChatList>,
    members: HashMap<String, HashSet<ChatId>>,
    favorites: HashSet<ChatId>,
    /// The list editor, while open.
    pub editor: Option<Editor>,
    /// A list waiting for "are you sure?" before it is deleted.
    pub confirm_delete: Option<ChatList>,
}

impl Lists {
    pub fn reload(&mut self, db: &Db) {
        let (lists, members, favorites) = match (db.lists(), db.list_members(), db.favorites()) {
            (Ok(lists), Ok(members), Ok(favorites)) => (lists, members, favorites),
            (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                crate::paths::debug_log(&format!("lists: {error:#}"));
                return;
            }
        };
        self.members.clear();
        for (list, chat) in members {
            self.members.entry(list).or_default().insert(chat);
        }
        self.favorites = favorites.into_iter().map(|(chat, _)| chat).collect();
        // The phone's Favorites list may hold chats by association too.
        for list in lists.iter().filter(|l| l.is_favorites()) {
            if let Some(chats) = self.members.get(&list.id) {
                self.favorites.extend(chats.iter().cloned());
            }
        }
        self.shown = lists.into_iter().filter(ChatList::is_shown).collect();
    }

    pub fn is_favorite(&self, chat: &str) -> bool {
        self.favorites.contains(chat)
    }

    pub fn favorites(&self) -> impl Iterator<Item = &ChatId> {
        self.favorites.iter()
    }

    /// The shown list with this store key.
    pub fn by_key(&self, key: i64) -> Option<&ChatList> {
        self.shown.iter().find(|list| list.key == key)
    }

    pub fn by_id(&self, id: &str) -> Option<&ChatList> {
        self.shown.iter().find(|list| list.id == id)
    }

    /// Whether the list with this WhatsApp id holds the chat.
    pub fn holds(&self, list: &str, chat: &str) -> bool {
        self.members
            .get(list)
            .is_some_and(|chats| chats.contains(chat))
    }

    /// Whether the list with this store key holds the chat.
    pub fn holds_key(&self, key: i64, chat: &str) -> bool {
        self.by_key(key)
            .is_some_and(|list| self.holds(&list.id, chat))
    }

    pub fn members(&self, list: &str) -> impl Iterator<Item = &ChatId> {
        self.members.get(list).into_iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(id: &str, kind: Option<i32>, position: Option<i32>) -> ChatList {
        ChatList {
            id: id.to_owned(),
            name: id.to_owned(),
            kind,
            position,
            ..ChatList::default()
        }
    }

    #[test]
    fn only_the_persons_own_lists_are_filters() {
        assert!(list("1", Some(KIND_CUSTOM), None).is_shown());
        // Older labels without a type are the person's too, unless predefined.
        assert!(list("2", None, None).is_shown());
        let mut predefined = list("3", None, None);
        predefined.predefined = Some(1);
        assert!(!predefined.is_shown());
        assert!(!list("4", Some(KIND_FAVORITES), None).is_shown());
        assert!(list("4", Some(KIND_FAVORITES), None).is_favorites());
        assert!(!list(META_AI_LIST, Some(KIND_CUSTOM), None).is_shown());
        let mut off = list("5", Some(KIND_CUSTOM), None);
        off.active = Some(false);
        assert!(!off.is_shown());
    }

    #[test]
    fn lists_sort_by_position_then_number() {
        let mut lists = vec![
            list("x", None, None),
            list("10", None, None),
            list("2", None, None),
            list("7", None, Some(1)),
            list("9", None, Some(0)),
        ];
        sort(&mut lists);
        let ids: Vec<&str> = lists.iter().map(|l| l.id.as_str()).collect();
        assert_eq!(ids, ["9", "7", "2", "10", "x"]);
    }

    #[test]
    fn new_lists_get_the_next_free_number_and_go_last() {
        assert_eq!(next_id(["1", "5", "__meta_ai_list__", "3"]), "6");
        assert_eq!(next_id([]), "1");
        let lists = [list("1", None, Some(2)), list("2", None, None)];
        assert_eq!(next_position(&lists), Some(3));
        assert_eq!(next_position(&[list("1", None, None)]), None);
    }

    #[test]
    fn favorites_keep_their_order_and_add_at_the_end() {
        let current = vec![
            ("a".to_owned(), "a-jid".to_owned()),
            ("b".to_owned(), "b-jid".to_owned()),
            ("c".to_owned(), "c-jid".to_owned()),
        ];
        let jid_of = |chat: &str| format!("{chat}-new");
        let changed = changed_favorites(
            &current,
            &["d".to_owned(), "a".to_owned()],
            &["b".to_owned()],
            &jid_of,
        );
        assert_eq!(
            changed,
            [
                ("a".to_owned(), "a-jid".to_owned()),
                ("c".to_owned(), "c-jid".to_owned()),
                ("d".to_owned(), "d-new".to_owned()),
            ]
        );
    }

    #[test]
    fn the_editor_sends_only_what_changed() {
        let mut editor = Editor::open(
            Target::List("4".to_owned()),
            "Work",
            ["a".to_owned(), "b".to_owned()],
        );
        assert_eq!(editor.command(), None);
        editor.toggle("b");
        editor.toggle("c");
        assert_eq!(
            editor.command(),
            Some(ListCommand::Edit {
                list: "4".to_owned(),
                name: None,
                add: vec!["c".to_owned()],
                remove: vec!["b".to_owned()],
            })
        );
        editor.name = " Office ".to_owned();
        match editor.command() {
            Some(ListCommand::Edit { name, .. }) => assert_eq!(name.as_deref(), Some("Office")),
            other => panic!("expected an edit, got {other:?}"),
        }
        // A list needs a name.
        editor.name = "  ".to_owned();
        assert_eq!(editor.command(), None);
    }

    #[test]
    fn a_new_list_sends_its_name_and_chats() {
        let mut editor = Editor::new_list(["a".to_owned()]);
        assert!(!editor.can_save());
        // Started from a chat's menu: that chat is picked and listed first, but nothing is
        // held yet.
        assert!(editor.first.contains("a") && editor.before.is_empty());
        editor.name = "Family".to_owned();
        assert_eq!(
            editor.command(),
            Some(ListCommand::Create {
                name: "Family".to_owned(),
                chats: vec!["a".to_owned()],
            })
        );
        let mut favorites = Editor::open(Target::Favorites, "", ["a".to_owned()]);
        assert!(favorites.can_save());
        assert_eq!(favorites.command(), None);
        favorites.toggle("a");
        assert_eq!(
            favorites.command(),
            Some(ListCommand::Favorites {
                add: vec![],
                remove: vec!["a".to_owned()],
            })
        );
    }

    #[test]
    fn the_store_follows_each_command() {
        let db = Db::memory().unwrap();
        let jid_of = |chat: &str| chat.to_owned();
        let create = ListCommand::Create {
            name: "Work".to_owned(),
            chats: vec!["1@g.us".to_owned(), "2@s.whatsapp.net".to_owned()],
        };
        db.write(|b| store(b, &create, "7", Some(1), &jid_of))
            .unwrap();
        let mut lists = Lists::default();
        lists.reload(&db);
        assert_eq!(lists.shown.len(), 1);
        let key = lists.shown[0].key;
        assert!(lists.holds_key(key, "1@g.us"));
        assert!(lists.holds("7", "2@s.whatsapp.net"));

        let edit = ListCommand::Edit {
            list: "7".to_owned(),
            name: Some("Office".to_owned()),
            add: vec![],
            remove: vec!["1@g.us".to_owned()],
        };
        db.write(|b| store(b, &edit, "", None, &jid_of)).unwrap();
        let favorite = ListCommand::Favorites {
            add: vec!["1@g.us".to_owned()],
            remove: vec![],
        };
        db.write(|b| store(b, &favorite, "", None, &jid_of))
            .unwrap();
        lists.reload(&db);
        assert_eq!(lists.shown[0].name, "Office");
        assert_eq!(lists.shown[0].key, key, "the key stays with the list");
        assert!(!lists.holds("7", "1@g.us"));
        assert!(lists.is_favorite("1@g.us"));

        db.write(|b| {
            store(
                b,
                &ListCommand::Delete {
                    list: "7".to_owned(),
                },
                "",
                None,
                &jid_of,
            )
        })
        .unwrap();
        lists.reload(&db);
        assert!(lists.shown.is_empty());
        assert!(!lists.holds("7", "2@s.whatsapp.net"));
    }
}
