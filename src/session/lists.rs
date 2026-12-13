//! Favorites and chat lists on the wire (see `crate::lists`). Lists are labels in the account's
//! `regular` app-state collection; the library keeps its own copy of them, which is read at each
//! connection, and their changes arrive as events. Favorites are one `favorites` action in
//! `regular_high` that the library does not keep, so that collection is replayed once to fetch
//! favorites made before this version. Changes made here go out as app-state mutations, so the
//! phone and other linked devices follow.

use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{
    AppStateResyncMode, ChatLabel, ChatLabelChange, ChatLabelsSyncState, WAPatchName, schemas,
};

use crate::lists::{ChatList, ListCommand};
use crate::paths;
use crate::session::{Event, Ingest};

use whatsapp_rust::prelude::Event as Wire;

fn marker() -> PathBuf {
    paths::data_dir().join("lists-synced")
}

pub(super) fn synced() -> bool {
    marker().exists()
}

pub(super) fn mark_synced() {
    let _ = std::fs::create_dir_all(paths::data_dir());
    let _ = std::fs::write(marker(), b"");
}

/// A list's definition as a label edit carries it.
fn of_action(id: &str, action: &wa::sync_action_value::LabelEditAction) -> ChatList {
    ChatList {
        key: 0,
        id: id.to_owned(),
        name: action.name.clone().unwrap_or_default(),
        kind: action.r#type.map(|kind| kind as i32),
        predefined: action.predefined_id,
        position: action.order_index,
        color: action.color,
        active: action.is_active,
        immutable: action.is_immutable,
        mute_end_ms: action.mute_end_time_ms,
    }
}

fn of_label(label: &ChatLabel) -> ChatList {
    ChatList {
        key: 0,
        id: label.id.clone(),
        name: label.name.clone(),
        kind: label.list_type,
        predefined: label.predefined_id,
        position: label.order_index,
        color: label.color,
        active: label.is_active,
        immutable: label.is_immutable,
        mute_end_ms: label.mute_end_time_ms,
    }
}

/// The full definition to write back, every field as the account had it.
fn to_label(list: &ChatList) -> ChatLabel {
    let mut label = ChatLabel::custom(list.id.clone(), list.name.clone());
    label.list_type = list.kind;
    label.predefined_id = list.predefined;
    label.order_index = list.position;
    label.color = list.color;
    label.is_active = list.active;
    label.is_immutable = list.immutable;
    label.mute_end_time_ms = list.mute_end_ms;
    label
}

/// The favorites action: the whole list, in order, each chat by the JID the phone knows it by.
pub(super) fn favorites_value(jids: &[&str], now_ms: i64) -> wa::SyncActionValue {
    let mut value = wa::SyncActionValue::default();
    value.favorites_action = MessageField::some({
        let mut action = wa::sync_action_value::FavoritesAction::default();
        action.favorites = jids
            .iter()
            .map(|jid| {
                let mut favorite = wa::sync_action_value::favorites_action::Favorite::default();
                favorite.id = Some((*jid).to_owned());
                favorite
            })
            .collect();
        action
    });
    value.timestamp = Some(now_ms);
    value
}

/// One membership change for a label batch, the chat by the JID the phone knows it by.
struct Change {
    list: String,
    jid: Jid,
    add: bool,
}

impl Ingest {
    /// A list, a chat in a list or the favorites changed on another device (or a replay of
    /// them arrived).
    pub(super) async fn list_event(&self, client: &Client, event: &Wire) {
        let result = match event {
            Wire::LabelEditUpdate(update) => {
                let action = &update.action;
                if action.deleted == Some(true) {
                    self.db.write(|b| b.delete_list(&update.label_id))
                } else {
                    let list = of_action(&update.label_id, action);
                    self.db.write(|b| b.upsert_list(&list))
                }
            }
            Wire::LabelAssociationUpdate(update) => {
                let chat = self.chat_key(client, &update.chat_jid).await;
                let jid = update.chat_jid.to_string();
                let member = update.action.labeled.unwrap_or(false);
                self.db
                    .write(|b| b.set_list_member(&update.label_id, &chat, &jid, member))
            }
            Wire::FavoritesUpdate(update) => {
                let mut favorites = Vec::new();
                for favorite in &update.action.favorites {
                    let Some(id) = favorite.id.as_deref() else {
                        continue;
                    };
                    let Ok(jid) = id.parse::<Jid>() else {
                        continue;
                    };
                    let chat = self.chat_key(client, &jid).await;
                    favorites.push((chat, id.to_owned()));
                }
                paths::debug_log(&format!(
                    "lists: {} favorites from the phone",
                    favorites.len()
                ));
                self.db.write(|b| b.set_favorites(&favorites))
            }
            _ => return,
        };
        match result {
            Ok(()) => self.out.send(Event::Lists),
            Err(error) => paths::debug_log(&format!("lists: not stored: {error:#}")),
        }
    }

    /// Takes the account's lists as the library keeps them (rebuilding that copy once if it
    /// predates it), and replays the favorites' collection once. Run at each connection.
    pub(super) async fn sync_lists(&self, client: &Client) {
        if !synced() {
            match client
                .resync_app_state([WAPatchName::RegularHigh], AppStateResyncMode::Snapshot)
                .await
            {
                Ok(report) if report.all_synced() => {
                    paths::debug_log("lists: favorites replayed from the server snapshot");
                    mark_synced();
                }
                Ok(report) => paths::debug_log(&format!(
                    "lists: favorites replay incomplete: {:?}",
                    report.unsynced().collect::<Vec<_>>()
                )),
                Err(error) => paths::debug_log(&format!("lists: favorites replay failed: {error}")),
            }
        }
        let guard = match client.labels().guard() {
            Ok(guard) => guard,
            Err(error) => {
                paths::debug_log(&format!("lists: not read: {error}"));
                return;
            }
        };
        let view = match guard.view_all().await {
            Ok(view) if view.sync_state == ChatLabelsSyncState::Uninitialized => {
                match guard.rebuild_if_uninitialized().await {
                    Ok(rebuild) if rebuild.is_complete() => rebuild.view,
                    Ok(_) => {
                        paths::debug_log("lists: the account's lists are not complete yet");
                        return;
                    }
                    Err(error) => {
                        paths::debug_log(&format!("lists: rebuild failed: {error}"));
                        return;
                    }
                }
            }
            Ok(view) => view,
            Err(error) => {
                paths::debug_log(&format!("lists: not read: {error}"));
                return;
            }
        };
        if !view.is_synced() {
            paths::debug_log("lists: the account's lists are still syncing");
            return;
        }
        let lists: Vec<ChatList> = view.labels.iter().map(of_label).collect();
        let mut members = Vec::with_capacity(view.memberships.len());
        for membership in &view.memberships {
            let chat = self.chat_key(client, &membership.chat_jid).await;
            members.push((
                membership.label_id.clone(),
                chat,
                membership.chat_jid.to_string(),
            ));
        }
        match self.db.write(|b| b.replace_lists(&lists, &members)) {
            Ok(()) => {
                paths::debug_log(&format!(
                    "lists: {} lists, {} chats in them, from the account",
                    lists.len(),
                    members.len()
                ));
                self.out.send(Event::Lists);
            }
            Err(error) => paths::debug_log(&format!("lists: not stored: {error:#}")),
        }
    }

    pub(super) async fn list_command(&self, client: &Client, command: ListCommand) {
        match self.run_list_command(client, &command).await {
            Ok(()) => {
                paths::debug_log(&format!("lists: {} done", command.kind()));
                self.out.send(Event::Lists);
            }
            Err(error) => {
                paths::debug_log(&format!("lists: {} failed: {error:#}", command.kind()));
                self.out.send(Event::Notice(format!(
                    "Could not {}: {error}",
                    command.label()
                )));
            }
        }
    }

    /// The JID the phone names a chat by: the one its app state last used, else the store's.
    fn phone_jid(&self, chat: &str) -> String {
        self.db
            .sync_jid(chat)
            .ok()
            .flatten()
            .unwrap_or_else(|| chat.to_owned())
    }

    async fn run_list_command(&self, client: &Client, command: &ListCommand) -> Result<()> {
        let guard = client.labels().guard()?;
        let jid_of = |chat: &str| self.phone_jid(chat);
        let mut changes: Vec<Change> = Vec::new();
        let mut new_id = String::new();
        let mut position = None;
        match command {
            ListCommand::Create { name, chats } => {
                let account: Vec<ChatList> = guard
                    .view_all()
                    .await?
                    .labels
                    .iter()
                    .map(of_label)
                    .collect();
                let stored = self.db.lists()?;
                new_id = crate::lists::next_id(
                    account.iter().chain(&stored).map(|list| list.id.as_str()),
                );
                position = crate::lists::next_position(account.iter().chain(&stored));
                let list = ChatList::custom(&new_id, name, position);
                let outcome = guard.write_label(&to_label(&list)).await?;
                paths::debug_log(&format!("lists: created, {outcome:?}"));
                for chat in chats {
                    changes.push(Change {
                        list: new_id.clone(),
                        jid: jid_of(chat).parse().context("chat id")?,
                        add: true,
                    });
                }
            }
            ListCommand::Edit {
                list,
                name,
                add,
                remove,
            } => {
                if let Some(name) = name {
                    // The account's own definition, so nothing else of it is lost.
                    let account = guard.view_all().await?.label(list).cloned();
                    let mut label = match account {
                        Some(label) => label,
                        None => {
                            let stored = self.db.lists()?.into_iter().find(|l| l.id == *list);
                            to_label(&stored.ok_or_else(|| anyhow!("the list is gone"))?)
                        }
                    };
                    label.name = name.clone();
                    let outcome = guard.write_label(&label).await?;
                    paths::debug_log(&format!("lists: renamed, {outcome:?}"));
                }
                for chat in add {
                    changes.push(Change {
                        list: list.clone(),
                        jid: jid_of(chat).parse().context("chat id")?,
                        add: true,
                    });
                }
                for chat in remove {
                    // Named as the membership named it.
                    let jid = self
                        .db
                        .list_member_jid(list, chat)?
                        .unwrap_or_else(|| jid_of(chat));
                    changes.push(Change {
                        list: list.clone(),
                        jid: jid.parse().context("chat id")?,
                        add: false,
                    });
                }
            }
            ListCommand::Delete { list } => {
                let outcome = guard.delete_label(list).await?;
                paths::debug_log(&format!("lists: deleted, {outcome:?}"));
            }
            ListCommand::Favorites { add, remove } => {
                let current = self.db.favorites()?;
                let favorites = crate::lists::changed_favorites(&current, add, remove, &jid_of);
                let jids: Vec<&str> = favorites.iter().map(|(_, jid)| jid.as_str()).collect();
                let value = favorites_value(&jids, chrono::Utc::now().timestamp_millis());
                client
                    .send_app_state_action(&schemas::FAVORITES, &[], &value)
                    .await?;
                // A chat on the phone's Favorites list by association leaves it too.
                for list in self.db.write(|b| b.favorite_lists())? {
                    for chat in remove {
                        if let Some(jid) = self.db.list_member_jid(&list, chat)? {
                            changes.push(Change {
                                list: list.clone(),
                                jid: jid.parse().context("chat id")?,
                                add: false,
                            });
                        }
                    }
                }
            }
        }
        // One patch for every chat that comes or goes; a chat named twice goes once.
        let mut seen = std::collections::HashSet::new();
        changes.retain(|c| seen.insert((c.list.clone(), c.jid.to_string())));
        if !changes.is_empty() {
            let batch: Vec<ChatLabelChange<'_>> = changes
                .iter()
                .map(|c| {
                    if c.add {
                        ChatLabelChange::Add {
                            label_id: &c.list,
                            chat_jid: &c.jid,
                        }
                    } else {
                        ChatLabelChange::Remove {
                            label_id: &c.list,
                            chat_jid: &c.jid,
                        }
                    }
                })
                .collect();
            let outcome = guard.apply_chat_labels(&batch).await?;
            paths::debug_log(&format!(
                "lists: {} chats changed, {outcome:?}",
                batch.len()
            ));
        }
        self.db
            .write(|b| crate::lists::store(b, command, &new_id, position, &jid_of))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_edits_become_list_definitions_and_back() {
        let mut action = wa::sync_action_value::LabelEditAction::default();
        action.name = Some("Work".to_owned());
        action.r#type = Some(wa::sync_action_value::label_edit_action::ListType::CUSTOM);
        action.order_index = Some(2);
        action.is_active = Some(true);
        let list = of_action("12", &action);
        assert_eq!(list.id, "12");
        assert_eq!(list.kind, Some(crate::lists::KIND_CUSTOM));
        assert!(list.is_shown());
        let label = to_label(&list);
        assert_eq!(label.name, "Work");
        assert_eq!(label.order_index, Some(2));
        assert_eq!(of_label(&label), list);
        // The phone's Favorites list keeps its type when written back.
        let mut favorites = list.clone();
        favorites.kind = Some(crate::lists::KIND_FAVORITES);
        assert_eq!(
            to_label(&favorites).list_type,
            Some(crate::lists::KIND_FAVORITES)
        );
    }

    #[test]
    fn the_favorites_action_carries_the_whole_list_in_order() {
        let value = favorites_value(&["b@s.whatsapp.net", "a@g.us"], 42);
        let ids: Vec<&str> = value
            .favorites_action
            .as_option()
            .unwrap()
            .favorites
            .iter()
            .filter_map(|f| f.id.as_deref())
            .collect();
        assert_eq!(ids, ["b@s.whatsapp.net", "a@g.us"]);
        assert_eq!(value.timestamp, Some(42));
        // No favorites left is a list with nothing in it, not a missing action.
        assert!(
            favorites_value(&[], 1)
                .favorites_action
                .as_option()
                .is_some()
        );
    }
}
