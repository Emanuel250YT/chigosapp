//! Starting chats: looking a number or a username up, new groups and communities, a community's
//! groups (and joining one), adding existing groups to a community, and saving a contact. Each
//! write here comes from a button the person pressed; lookups only read.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::{
    CommunityError, CreateCommunityOptions, GroupCreateOptions, GroupDescription,
    GroupParticipantOptions, UsernameLookup,
};

use crate::db::ChatMeta;
use crate::i18n::on_screen;
use crate::model::ChatId;
use crate::paths;
use crate::session::{Event, Ingest, profile_jpeg};

/// What the chat list's new chat, group, community and contact panels ask for.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupsCommand {
    /// Whether a number (digits with its country code) is on WhatsApp.
    FindNumber(String),
    /// The account behind a username (without its `@`), with the key some accounts ask for.
    FindUsername {
        username: String,
        key: Option<String>,
    },
    CreateGroup(GroupSpec),
    CreateCommunity(CommunitySpec),
    /// Adds existing groups to a community.
    LinkGroups {
        community: ChatId,
        groups: Vec<ChatId>,
    },
    /// A community's groups, the ones we are not in too.
    Subgroups(ChatId),
    JoinSubgroup {
        community: ChatId,
        group: ChatId,
    },
    SaveContact(ContactSpec),
}

/// A group to create.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GroupSpec {
    pub name: String,
    /// The people to add, by their phone JIDs.
    pub members: Vec<ChatId>,
    /// Disappearing messages, in seconds; 0 keeps them.
    pub ephemeral: u32,
    pub picture: Option<PathBuf>,
}

/// A community to create.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommunitySpec {
    pub name: String,
    pub description: String,
    pub picture: Option<PathBuf>,
    /// Existing groups to add to it.
    pub groups: Vec<ChatId>,
}

/// A contact to save.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContactSpec {
    /// Digits only, with the country code.
    pub number: String,
    pub first: String,
    pub last: String,
    /// Saved in the phone's address book too.
    pub to_phone: bool,
}

impl ContactSpec {
    pub fn full_name(&self) -> String {
        format!("{} {}", self.first.trim(), self.last.trim())
            .trim()
            .to_owned()
    }
}

/// One of a community's groups.
#[derive(Clone, Debug, PartialEq)]
pub struct Subgroup {
    pub jid: ChatId,
    pub name: String,
    pub members: Option<u32>,
    /// The community's announcements group.
    pub announcements: bool,
}

/// What a lookup found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// The chat to open.
    Chat(ChatId),
    /// Nobody on WhatsApp answers to it.
    Nobody,
    /// The username exists, but its owner asks for their username key.
    KeyRequired,
}

/// Answers to [`GroupsCommand`]s.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupsEvent {
    /// A number or username lookup ended (`query` as it was asked).
    Found {
        query: String,
        result: Result<Found, String>,
    },
    /// A group or community was created (its JID), or why not.
    Created {
        community: bool,
        result: Result<ChatId, String>,
    },
    /// Existing groups were added to a community: how many, how many were refused.
    Linked {
        community: ChatId,
        result: Result<(usize, usize), String>,
    },
    Subgroups {
        community: ChatId,
        result: Result<Vec<Subgroup>, String>,
    },
    Joined {
        community: ChatId,
        group: ChatId,
        result: Result<Joined, String>,
    },
    /// A contact was saved (their chat's JID), or why not.
    ContactSaved(Result<ChatId, String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joined {
    Member,
    /// The community's admins approve new members first.
    Requested,
}

/// Keeps only the digits of a typed number.
pub fn phone_digits(number: &str) -> String {
    number.chars().filter(char::is_ascii_digit).collect()
}

/// Whether typed text is a phone number: digits with spaces, dashes, dots, brackets and a
/// leading `+`, 7 to 15 digits (E.164's longest).
pub fn looks_like_number(text: &str) -> bool {
    let text = text.trim();
    let count = text.chars().filter(char::is_ascii_digit).count();
    (7..=15).contains(&count)
        && text
            .trim_start_matches('+')
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '.' | '(' | ')'))
}

impl Ingest {
    pub(super) async fn groups_command(&self, client: &Client, command: GroupsCommand) {
        match command {
            GroupsCommand::FindNumber(number) => {
                let result = self.find_number(client, &number).await;
                log_outcome("number lookup", &result);
                self.out.send(Event::Groups(GroupsEvent::Found {
                    query: number,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::FindUsername { username, key } => {
                let result = self.find_username(client, &username, key.as_deref()).await;
                log_outcome("username lookup", &result);
                self.out.send(Event::Groups(GroupsEvent::Found {
                    query: format!("@{username}"),
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::CreateGroup(spec) => {
                let result = self.create_group(client, spec).await;
                log_outcome("group creation", &result);
                self.out.send(Event::Groups(GroupsEvent::Created {
                    community: false,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::CreateCommunity(spec) => {
                let result = self.create_community(client, spec).await;
                log_outcome("community creation", &result);
                self.out.send(Event::Groups(GroupsEvent::Created {
                    community: true,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::LinkGroups { community, groups } => {
                let result = self.link_groups(client, &community, &groups).await;
                log_outcome("adding groups to a community", &result);
                self.out.send(Event::Groups(GroupsEvent::Linked {
                    community,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::Subgroups(community) => {
                let result = self.subgroups(client, &community).await;
                log_outcome("community groups", &result);
                self.out.send(Event::Groups(GroupsEvent::Subgroups {
                    community,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::JoinSubgroup { community, group } => {
                let result = self.join_subgroup(client, &community, &group).await;
                log_outcome("joining a community group", &result);
                self.out.send(Event::Groups(GroupsEvent::Joined {
                    community,
                    group,
                    result: result.map_err(|error| on_screen(&error)),
                }));
            }
            GroupsCommand::SaveContact(spec) => {
                let result = self.save_contact(client, &spec).await;
                log_outcome("saving a contact", &result);
                self.out.send(Event::Groups(GroupsEvent::ContactSaved(
                    result.map_err(|error| on_screen(&error)),
                )));
            }
        }
    }

    async fn find_number(&self, client: &Client, number: &str) -> Result<Found> {
        let digits = phone_digits(number);
        anyhow::ensure!(
            (7..=15).contains(&digits.len()),
            said!("not a phone number")
        );
        let answers = client
            .contacts()
            .is_on_whatsapp(&[Jid::pn(digits.as_str())])
            .await
            .context(said!("number lookup"))?;
        match answers.into_iter().find(|a| a.is_registered) {
            Some(answer) => Ok(Found::Chat(self.chat_key(client, &answer.jid).await)),
            None => Ok(Found::Nobody),
        }
    }

    async fn find_username(
        &self,
        client: &Client,
        username: &str,
        key: Option<&str>,
    ) -> Result<Found> {
        let lookup = client
            .contacts()
            .find_by_username(username, key.filter(|k| !k.trim().is_empty()))
            .await
            .context(said!("username lookup"))?;
        Ok(match lookup {
            UsernameLookup::Found(user) => {
                let jid = user.pn_jid.as_ref().unwrap_or(&user.jid);
                Found::Chat(self.chat_key(client, jid).await)
            }
            UsernameLookup::KeyRequired { .. } => Found::KeyRequired,
            _ => Found::Nobody,
        })
    }

    async fn create_group(&self, client: &Client, spec: GroupSpec) -> Result<ChatId> {
        let name = spec.name.trim().to_owned();
        anyhow::ensure!(!name.is_empty(), said!("the group needs a name"));
        let mut members = Vec::with_capacity(spec.members.len());
        for member in &spec.members {
            let jid: Jid = member.parse().context("member id")?;
            members.push(GroupParticipantOptions::new(jid));
        }
        let wanted = members.len();
        let mut options = GroupCreateOptions::new(name.clone()).with_participants(members);
        if spec.ephemeral > 0 {
            options = options.with_ephemeral_expiration(spec.ephemeral);
        }
        let created = client
            .groups()
            .create_group(options)
            .await
            .context(said!("create group"))?
            .metadata;
        let jid = created.id.to_non_ad_string();
        // Listed at once, at the top, before any message arrives in it.
        self.db.write(|b| {
            b.upsert_chat(&ChatMeta {
                id: jid.clone(),
                name: Some(name.clone()),
                last_ts: paths::now_secs(),
                ..Default::default()
            })
        })?;
        // We are one of the participants the server lists.
        let added = created.participants.len().saturating_sub(1);
        if added < wanted {
            let missing = wanted - added;
            paths::debug_log(&format!("groups: {missing} of {wanted} members not added"));
            self.out.send(Event::Notice(tn!(
                "{n} person could not be added: invite them with the group's link|{n} people could not be added: invite them with the group's link",
                n = missing
            )));
        }
        if let Some(path) = spec.picture {
            self.set_picture(client, &created.id, path).await;
        }
        self.out.send(Event::ChatChanged);
        Ok(jid)
    }

    async fn create_community(&self, client: &Client, spec: CommunitySpec) -> Result<ChatId> {
        let name = spec.name.trim().to_owned();
        let mut options = CreateCommunityOptions::new(name.clone())
            .map_err(anyhow::Error::from)
            .context(said!("create community"))?;
        let description = spec.description.trim();
        if !description.is_empty() {
            let description = GroupDescription::new(description)
                .map_err(|error| anyhow::anyhow!("{error}"))
                .context(said!("create community"))?;
            options = options.with_description(description);
        }
        let jid = match client.community().create(options).await {
            Ok(created) => created.metadata.id,
            // Created, but its description was refused: the community is there all the same.
            Err(CommunityError::ConfigurationFailed {
                created_jid,
                source,
                ..
            }) => {
                paths::debug_log(&format!("communities: description not set: {source}"));
                self.out.send(Event::Notice(t!(
                    "The community was created without its description: {error}",
                    error = source
                )));
                created_jid
            }
            Err(error) => {
                return Err(anyhow::Error::from(error).context(said!("create community")));
            }
        };
        let id = jid.to_non_ad_string();
        self.db
            .write(|b| b.set_community_name(&id, Some(name.as_str())))?;
        if let Some(path) = spec.picture {
            self.set_picture(client, &jid, path).await;
        }
        if !spec.groups.is_empty() {
            match self.link_groups(client, &id, &spec.groups).await {
                Ok((_, 0)) => {}
                Ok((_, refused)) => self.out.send(Event::Notice(tn!(
                    "{n} group could not be added: only its admins can add it|{n} groups could not be added: only their admins can add them",
                    n = refused
                ))),
                Err(error) => self.out.send(Event::Notice(t!(
                    "The groups were not added: {error}",
                    error = on_screen(&error)
                ))),
            }
        }
        // Its announcements group and the general chat come with it.
        self.load_group_names(client).await;
        let announcements = self.db.announcement_groups().unwrap_or_default();
        if let Some(group) = announcements.get(&id) {
            self.db.write(|b| {
                b.upsert_chat(&ChatMeta {
                    id: group.clone(),
                    last_ts: paths::now_secs(),
                    ..Default::default()
                })
            })?;
        }
        self.out.send(Event::Reload { progress: None });
        Ok(announcements.get(&id).cloned().unwrap_or(id))
    }

    /// Adds groups to a community: how many went in, how many were refused.
    async fn link_groups(
        &self,
        client: &Client,
        community: &str,
        groups: &[ChatId],
    ) -> Result<(usize, usize)> {
        let parent: Jid = community.parse().context("community id")?;
        let mut jids = Vec::with_capacity(groups.len());
        for group in groups {
            jids.push(group.parse::<Jid>().context("group id")?);
        }
        let result = client
            .community()
            .link_subgroups(parent, &jids)
            .await
            .context(said!("add groups"))?;
        self.db.write(|b| {
            for jid in &result.linked_jids {
                b.set_community(&jid.to_non_ad_string(), Some(community))?;
            }
            Ok(())
        })?;
        self.out.send(Event::Reload { progress: None });
        Ok((result.linked_jids.len(), result.failed_groups.len()))
    }

    async fn subgroups(&self, client: &Client, community: &str) -> Result<Vec<Subgroup>> {
        let parent: Jid = community.parse().context("community id")?;
        let groups = client
            .community()
            .get_subgroups(&parent)
            .await
            .context(said!("community groups"))?;
        Ok(groups
            .into_iter()
            .map(|group| Subgroup {
                jid: group.id.to_non_ad_string(),
                name: group.subject,
                members: group.participant_count,
                announcements: group.is_default_sub_group,
            })
            .collect())
    }

    async fn join_subgroup(&self, client: &Client, community: &str, group: &str) -> Result<Joined> {
        let parent: Jid = community.parse().context("community id")?;
        let jid: Jid = group.parse().context("group id")?;
        match client.community().join_subgroup(parent, jid).await {
            Ok(metadata) => {
                let id = metadata.id.to_non_ad_string();
                self.db.write(|b| {
                    b.upsert_chat(&ChatMeta {
                        id: id.clone(),
                        name: metadata.subject.clone().filter(|s| !s.is_empty()),
                        last_ts: paths::now_secs(),
                        ..Default::default()
                    })?;
                    b.set_community(&id, Some(community))
                })?;
                self.out.send(Event::Reload { progress: None });
                Ok(Joined::Member)
            }
            Err(CommunityError::MembershipApprovalRequired(_)) => Ok(Joined::Requested),
            Err(error) => Err(anyhow::Error::from(error).context(said!("join group"))),
        }
    }

    async fn save_contact(&self, client: &Client, spec: &ContactSpec) -> Result<ChatId> {
        let name = spec.full_name();
        anyhow::ensure!(!name.is_empty(), said!("the contact needs a name"));
        let chat = match self.find_number(client, &spec.number).await? {
            Found::Chat(chat) => chat,
            _ => anyhow::bail!(said!("this phone number is not on WhatsApp")),
        };
        // Contacts are keyed by their number, never by a LID.
        let jid = Jid::pn(phone_digits(&spec.number).as_str());
        let first = Some(spec.first.trim().to_owned()).filter(|f| !f.is_empty());
        client
            .chat_actions()
            .save_contact(&jid, Some(name.clone()), first, spec.to_phone)
            .await
            .context(said!("save contact"))?;
        let number = jid.to_non_ad_string();
        self.db.write(|b| {
            b.set_saved_name(&number, &name)?;
            if chat != number {
                b.set_saved_name(&chat, &name)?;
            }
            Ok(())
        })?;
        self.out.send(Event::Reload { progress: None });
        Ok(chat)
    }

    /// A new group's or community's picture; a failure is said, the group stays.
    async fn set_picture(&self, client: &Client, jid: &Jid, path: PathBuf) {
        let jpeg = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
            let data = std::fs::read(&path).context(said!("read picture"))?;
            profile_jpeg(&data)
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result);
        let result = match jpeg {
            Ok(jpeg) => client
                .groups()
                .set_profile_picture(jid.clone(), jpeg.clone())
                .await
                .map(|_| jpeg)
                .map_err(anyhow::Error::from),
            Err(error) => Err(error),
        };
        match result {
            // Shown at once: it is the picture the server now has.
            Ok(jpeg) => self.out.send(Event::Avatar {
                jid: jid.to_non_ad_string(),
                bytes: Some(jpeg),
            }),
            Err(error) => {
                paths::debug_log(&format!("groups: picture not set: {error:#}"));
                self.out.send(Event::Notice(t!(
                    "The picture was not set: {error}",
                    error = on_screen(&error)
                )));
            }
        }
    }
}

/// The log line of an outcome: its state only, never names, numbers or ids.
fn log_outcome<T>(what: &str, result: &Result<T>) {
    match result {
        Ok(_) => paths::debug_log(&format!("groups: {what} done")),
        Err(error) => paths::debug_log(&format!("groups: {what} failed: {error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_digits_with_their_usual_marks() {
        assert!(looks_like_number("+54 9 11 5555 0123"));
        assert!(looks_like_number("(011) 5555-0123"));
        assert!(looks_like_number("5491155550123"));
        assert!(!looks_like_number("555"));
        assert!(!looks_like_number("Ana 5491155550123"));
        assert!(!looks_like_number("1234567890123456"));
        assert!(!looks_like_number("@ana"));
        assert_eq!(phone_digits("+54 9 11 5555-0123"), "5491155550123");
    }

    #[test]
    fn a_contacts_name_is_its_two_halves() {
        let spec = ContactSpec {
            first: " Ana ".to_owned(),
            last: "Pérez".to_owned(),
            ..Default::default()
        };
        assert_eq!(spec.full_name(), "Ana Pérez");
        let first_only = ContactSpec {
            first: "Ana".to_owned(),
            ..Default::default()
        };
        assert_eq!(first_only.full_name(), "Ana");
    }
}
