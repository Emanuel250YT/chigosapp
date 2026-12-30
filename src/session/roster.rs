//! A group's members with who admins it, and removing one of them when we do.

use anyhow::{Context as _, Result};
use whatsapp_rust::GroupMetadata;
use whatsapp_rust::prelude::*;

use crate::model::{ChatId, Member};
use crate::paths;
use crate::session::message_actions::{address_in, plain, we_admin};
use crate::session::{Event, Ingest};

impl Ingest {
    /// Tells the window who is in a group and who admins it, asking WhatsApp.
    pub(super) async fn roster(&self, client: &Client, chat: ChatId) {
        let Ok(jid) = chat.parse::<Jid>() else {
            return;
        };
        match client.groups().fetch_metadata(&jid).await {
            Ok(mut group) => {
                client
                    .groups()
                    .resolve_participant_addresses(&mut group)
                    .await;
                let members = self.members_of(client, &group).await;
                self.send_roster(chat, &group, &members);
            }
            Err(_) => paths::debug_log("groups: a group's members could not be read"),
        }
    }

    /// Hands the window a group's members. A community's announcements group goes without: being
    /// removed from it is being removed from the whole community, which is not offered here.
    pub(super) fn send_roster(&self, chat: ChatId, group: &GroupMetadata, members: &[Member]) {
        let members = if group.is_default_sub_group {
            Vec::new()
        } else {
            members.to_vec()
        };
        self.out.send(Event::Roster { chat, members });
    }

    /// A group's members as chats are named.
    pub(super) async fn members_of(&self, client: &Client, group: &GroupMetadata) -> Vec<Member> {
        let mut members = Vec::with_capacity(group.participants.len());
        for participant in &group.participants {
            let jid = match &participant.phone_number {
                Some(pn) => pn.to_non_ad_string(),
                None => self.chat_key(client, &participant.jid).await,
            };
            members.push(Member {
                jid,
                admin: participant.is_admin(),
                owner: participant.is_super_admin(),
            });
        }
        members
    }

    /// Removes someone from a group we admin, named as the group addresses its members. The
    /// notice in the chat comes with WhatsApp's own notification.
    pub(super) async fn remove_member(
        &self,
        client: &Client,
        chat: ChatId,
        person: String,
    ) -> Result<()> {
        let failed = || plain(said!("Could not remove this person from the group"));
        let jid: Jid = chat.parse().context("chat id")?;
        let mut group = client
            .groups()
            .fetch_metadata(&jid)
            .await
            .map_err(|_| failed())?;
        if !we_admin(client, &group) {
            return Err(plain(said!("Only group admins can remove people")));
        }
        client
            .groups()
            .resolve_participant_addresses(&mut group)
            .await;
        let Some(member) = self.member_in(client, &group, &person).await else {
            paths::debug_log("groups: the person to remove is not in the group");
            return Err(failed());
        };
        // The library's errors may name people or chats: the log gets the codes only.
        let answer = client
            .groups()
            .remove_participants(&jid, &[member])
            .await
            .map_err(|_| {
                paths::debug_log("groups: a removal was not taken");
                failed()
            })?;
        if let Some(code) = answer.iter().find_map(|person| person.error.as_deref()) {
            paths::debug_log(&format!("groups: a removal was refused: {code}"));
            return Err(failed());
        }
        paths::debug_log("groups: a member was removed");
        self.out.send(Event::MemberRemoved { chat, person });
        Ok(())
    }

    /// The address a group knows one of its members by. Someone whose number only our own store
    /// ties to their LID is found by it.
    async fn member_in(&self, client: &Client, group: &GroupMetadata, person: &str) -> Option<Jid> {
        if let Some(jid) = address_in(group, person) {
            return Some(jid);
        }
        for member in &group.participants {
            if self.chat_key(client, &member.jid).await == person {
                return Some(member.jid.to_non_ad());
            }
        }
        None
    }
}
