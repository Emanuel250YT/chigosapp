//! The account's settings on WhatsApp's servers, for the Settings section: privacy (last seen and
//! online, profile photo, About, groups, read receipts, calls from unknown numbers), blocked
//! contacts, the default message timer and link previews; and what the settings change in the
//! session: marking a chat unread, the notice when a contact's security code changes, and
//! reactions for notifications.
//!
//! Every change here is sent only when the person makes it, on the settings pages or in a menu;
//! reading them happens when a page opens, and the blocked list also on connecting.

use std::time::Instant;

use anyhow::{Context as _, Result};
use whatsapp_rust::features::BlockingError;
use whatsapp_rust::prelude::*;
use whatsapp_rust::usync::{
    UsyncContext, UsyncMode, UsyncProtocol, UsyncProtocolKind, UsyncProtocolResult, UsyncQuery,
    UsyncUser,
};
use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
use whatsapp_rust::wacore::types::events::IdentityChange;

use crate::db::Stored;
use crate::model::{ChatId, ChatKind, Status, person};
use crate::paths;
use crate::session::{Event, Ingest, me};

/// A privacy setting the Privacy page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Setting {
    LastSeen,
    Online,
    Photo,
    About,
    Groups,
    ReadReceipts,
    /// Silence calls from unknown numbers.
    Calls,
}

impl Setting {
    pub const ALL: [Setting; 7] = [
        Setting::LastSeen,
        Setting::Online,
        Setting::Photo,
        Setting::About,
        Setting::Groups,
        Setting::ReadReceipts,
        Setting::Calls,
    ];

    fn category(self) -> PrivacyCategory {
        match self {
            Setting::LastSeen => PrivacyCategory::Last,
            Setting::Online => PrivacyCategory::Online,
            Setting::Photo => PrivacyCategory::Profile,
            // The protocol still calls About "status".
            Setting::About => PrivacyCategory::Status,
            Setting::Groups => PrivacyCategory::GroupAdd,
            Setting::ReadReceipts => PrivacyCategory::ReadReceipts,
            Setting::Calls => PrivacyCategory::CallAdd,
        }
    }

    /// The choices the page offers (the "except…" one only shows when it is the current value:
    /// its list is edited on the phone).
    pub fn choices(self) -> &'static [Audience] {
        match self {
            Setting::LastSeen | Setting::Photo | Setting::About => &[
                Audience::Everyone,
                Audience::Contacts,
                Audience::ContactsExcept,
                Audience::Nobody,
            ],
            Setting::Groups => &[
                Audience::Everyone,
                Audience::Contacts,
                Audience::ContactsExcept,
            ],
            Setting::Online => &[Audience::Everyone, Audience::SameAsLastSeen],
            // A switch: on and off.
            Setting::ReadReceipts => &[Audience::Everyone, Audience::Nobody],
            Setting::Calls => &[Audience::Everyone, Audience::Known],
        }
    }
}

/// Who a privacy setting lets in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    Everyone,
    Contacts,
    /// My contacts except a list (kept on the phone).
    ContactsExcept,
    Nobody,
    /// Online: the same people as last seen.
    SameAsLastSeen,
    /// Calls: only people known to the account ring (silence unknown callers).
    Known,
    /// A value this version does not know.
    Other,
}

impl Audience {
    fn of(value: &PrivacyValue) -> Self {
        match value {
            PrivacyValue::All => Audience::Everyone,
            PrivacyValue::Contacts => Audience::Contacts,
            PrivacyValue::ContactBlacklist => Audience::ContactsExcept,
            PrivacyValue::None => Audience::Nobody,
            PrivacyValue::MatchLastSeen => Audience::SameAsLastSeen,
            PrivacyValue::Known => Audience::Known,
            _ => Audience::Other,
        }
    }

    fn value(self) -> Option<PrivacyValue> {
        Some(match self {
            Audience::Everyone => PrivacyValue::All,
            Audience::Contacts => PrivacyValue::Contacts,
            Audience::Nobody => PrivacyValue::None,
            Audience::SameAsLastSeen => PrivacyValue::MatchLastSeen,
            Audience::Known => PrivacyValue::Known,
            // The list behind "except…" is the phone's to edit.
            Audience::ContactsExcept | Audience::Other => return None,
        })
    }
}

/// Who sees our status updates, as the phone last set it (read only here).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusAudience {
    Contacts,
    ContactsExcept,
    OnlyShareWith,
    CloseFriends,
    CustomList,
}

/// A blocked contact: the chat key to show, and the JID the server listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocked {
    pub chat: ChatId,
    pub jid: String,
}

/// What the Privacy page reads when it opens.
#[derive(Clone, Debug, Default)]
pub struct Privacy {
    pub values: Vec<(Setting, Audience)>,
    pub status: Option<StatusAudience>,
    /// The default message timer, in seconds (0: off); `None` when it could not be read.
    pub timer: Option<u32>,
    pub blocked: Vec<Blocked>,
    /// Why something could not be read.
    pub error: Option<String>,
}

impl Privacy {
    pub fn get(&self, setting: Setting) -> Option<Audience> {
        self.values
            .iter()
            .find(|(s, _)| *s == setting)
            .map(|(_, audience)| *audience)
    }

    pub fn set(&mut self, setting: Setting, audience: Audience) {
        match self.values.iter_mut().find(|(s, _)| *s == setting) {
            Some(slot) => slot.1 = audience,
            None => self.values.push((setting, audience)),
        }
    }
}

/// A request from the settings pages.
#[derive(Clone, Debug)]
pub enum SettingsCommand {
    /// Reads the privacy settings, the status audience, the default timer and the blocked list.
    LoadPrivacy,
    /// Reads the blocked list alone, for the menus.
    LoadBlocked,
    /// Changes a privacy setting (only on the person's click).
    SetPrivacy(Setting, Audience),
    Block(ChatId),
    /// Unblocks by the JID the server listed.
    Unblock(String),
    /// The default timer for new chats, in seconds (0: off).
    DefaultTimer(u32),
    /// Sends link previews (`true`) or not, for the whole account.
    LinkPreviews(bool),
    /// Marks a chat unread, here and on the phone.
    MarkUnread(ChatId),
}

/// What the session answers.
#[derive(Clone, Debug)]
pub enum SettingsEvent {
    Privacy(Box<Privacy>),
    /// A change was made (`Ok`) or refused; the page shows the value again either way.
    Saved {
        what: Saved,
        result: Result<(), String>,
    },
    Blocked(Vec<Blocked>),
    /// The account's link previews changed on another device (the settings have it already).
    LinkPreviews,
    /// Someone reacted to a message (for notifications).
    Reacted {
        chat: ChatId,
        target: String,
        who: String,
        emoji: String,
    },
}

/// What a [`SettingsEvent::Saved`] is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    Privacy(Setting, Audience),
    Timer(u32),
    LinkPreviews(bool),
    Block,
    Unblock,
}

impl Ingest {
    pub(super) async fn settings_command(&self, client: &Client, command: SettingsCommand) {
        match command {
            SettingsCommand::LoadPrivacy => {
                let privacy = self.read_privacy(client).await;
                self.out
                    .send(Event::Settings(SettingsEvent::Privacy(Box::new(privacy))));
            }
            SettingsCommand::LoadBlocked => self.send_blocklist(client).await,
            SettingsCommand::SetPrivacy(setting, audience) => {
                let result = match audience.value() {
                    Some(value) => client
                        .set_privacy_setting(setting.category(), value)
                        .await
                        .map(|_| ())
                        .map_err(|error| error.to_string()),
                    None => Err("that choice is made on the phone".to_owned()),
                };
                if result.is_ok() && setting == Setting::ReadReceipts {
                    // Status view receipts follow at once (see `status::ReceiptsGate`).
                    *self
                        .receipts
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        Some((Instant::now(), audience == Audience::Nobody));
                }
                self.saved(Saved::Privacy(setting, audience), result);
            }
            SettingsCommand::DefaultTimer(seconds) => {
                let result = client
                    .set_default_disappearing_mode(seconds)
                    .await
                    .map_err(|error| error.to_string());
                self.saved(Saved::Timer(seconds), result);
            }
            SettingsCommand::LinkPreviews(on) => {
                let result = client
                    .app_state_settings()
                    .set_link_previews_disabled(!on)
                    .await
                    .map_err(|error| error.to_string());
                if result.is_ok() {
                    crate::settings::change(|s| s.link_previews = on);
                }
                self.saved(Saved::LinkPreviews(on), result);
            }
            SettingsCommand::Block(chat) => {
                let result = self.block(client, &chat, true).await;
                self.saved(Saved::Block, result);
                self.send_blocklist(client).await;
            }
            SettingsCommand::Unblock(jid) => {
                let result = self.block(client, &jid, false).await;
                self.saved(Saved::Unblock, result);
                self.send_blocklist(client).await;
            }
            SettingsCommand::MarkUnread(chat) => {
                if let Err(error) = self.mark_unread(client, &chat).await {
                    paths::debug_log(&format!("chats: mark unread failed: {error:#}"));
                    self.out.send(Event::Notice(t!(
                        "Could not mark the chat as unread: {error}",
                        error = format!("{error:#}")
                    )));
                }
            }
        }
    }

    fn saved(&self, what: Saved, result: Result<(), String>) {
        match &result {
            Ok(()) => paths::debug_log(&format!("settings: {} saved", saved_kind(what))),
            Err(error) => paths::debug_log(&format!(
                "settings: {} not saved: {error}",
                saved_kind(what)
            )),
        }
        self.out
            .send(Event::Settings(SettingsEvent::Saved { what, result }));
    }

    async fn read_privacy(&self, client: &Client) -> Privacy {
        let mut privacy = Privacy::default();
        match client.fetch_privacy_settings().await {
            Ok(settings) => {
                for setting in Setting::ALL {
                    if let Some(value) = settings.get_value(&setting.category()) {
                        privacy.values.push((setting, Audience::of(value)));
                    }
                }
            }
            Err(error) => {
                paths::debug_log(&format!("settings: privacy not read: {error}"));
                privacy.error = Some(error.to_string());
            }
        }
        privacy.status = client.status().audience().and_then(|action| {
            use whatsapp_rust::waproto::whatsapp::sync_action_value::status_privacy_action::StatusDistributionMode as Mode;
            Some(match action.mode?.as_known()? {
                Mode::CONTACTS => StatusAudience::Contacts,
                Mode::DENY_LIST => StatusAudience::ContactsExcept,
                Mode::ALLOW_LIST => StatusAudience::OnlyShareWith,
                Mode::CLOSE_FRIENDS => StatusAudience::CloseFriends,
                Mode::CUSTOM_LIST => StatusAudience::CustomList,
                _ => return None,
            })
        });
        privacy.timer = self.default_timer(client).await;
        privacy.blocked = self.blocklist(client).await.unwrap_or_default();
        privacy
    }

    /// Our default message timer, asked the way WhatsApp's clients ask for anyone's.
    async fn default_timer(&self, client: &Client) -> Option<u32> {
        let me = client.pn()?;
        let query = UsyncQuery::new(
            UsyncMode::Query,
            UsyncContext::Interactive,
            vec![UsyncProtocol::DisappearingMode],
            vec![UsyncUser::from_jid(me.to_non_ad())],
        )
        .ok()?;
        match client.query_usync(query).await {
            Ok(response) => response.users.iter().find_map(|user| {
                match user.protocol(UsyncProtocolKind::DisappearingMode)? {
                    UsyncProtocolResult::DisappearingMode(outcome) => {
                        outcome.value().map(|mode| mode.duration_seconds)
                    }
                    _ => None,
                }
            }),
            Err(error) => {
                paths::debug_log(&format!("settings: default timer not read: {error}"));
                None
            }
        }
    }

    /// `None` when it could not be read.
    async fn blocklist(&self, client: &Client) -> Option<Vec<Blocked>> {
        match client.blocking().get_blocklist().await {
            Ok(entries) => {
                let mut blocked = Vec::with_capacity(entries.len());
                for entry in entries {
                    let chat = self.chat_key(client, &entry.jid).await;
                    blocked.push(Blocked {
                        chat,
                        jid: entry.jid.to_non_ad_string(),
                    });
                }
                Some(blocked)
            }
            Err(error) => {
                paths::debug_log(&format!("settings: blocked contacts not read: {error}"));
                None
            }
        }
    }

    async fn send_blocklist(&self, client: &Client) {
        // Not read, what the window shows stays: an empty list would say nobody is blocked.
        if let Some(blocked) = self.blocklist(client).await {
            self.out
                .send(Event::Settings(SettingsEvent::Blocked(blocked)));
        }
    }

    async fn block(&self, client: &Client, jid: &str, block: bool) -> Result<(), String> {
        let jid: Jid = jid.parse().map_err(|_| "not a contact".to_owned())?;
        let blocking = client.blocking();
        if block {
            match blocking.block(&jid).await {
                // It takes both of the person's ids; asking about them learns the missing one.
                Err(BlockingError::InvalidJid(_)) if jid.is_pn() || jid.is_lid() => {
                    client
                        .contacts()
                        .get_user_info(std::slice::from_ref(&jid))
                        .await
                        .map_err(|error| error.to_string())?;
                    blocking.block(&jid).await
                }
                result => result,
            }
        } else {
            blocking.unblock(&jid).await
        }
        .map_err(|error| error.to_string())
    }

    async fn mark_unread(&self, client: &Client, chat: &str) -> Result<()> {
        // Named as the phone names it, like the chat menu's actions.
        let jid: Jid = match self.db.sync_jid(chat).ok().flatten() {
            Some(synced) => synced.parse().context("synced chat id")?,
            None => chat.parse().context("chat id")?,
        };
        let range = self.range(chat, &jid);
        client
            .chat_actions()
            .mark_chat_as_read(&jid, false, range)
            .await?;
        let unread = self.db.chat(chat)?.map_or(0, |c| c.unread);
        if unread == 0 {
            self.db.write(|b| b.bump_unread(chat))?;
        }
        paths::debug_log("chats: marked unread");
        self.out.send(Event::ChatChanged);
        Ok(())
    }

    /// A contact's security code changed: a notice in their chat, when the person asked for
    /// them (Settings > Account) and the chat is there.
    pub(super) async fn identity_changed(&self, client: &Client, change: &IdentityChange) {
        // A key seen for the first time while decrypting is no change.
        if !crate::settings::with(|s| s.security_notifications)
            || (change.implicit && change.previous_identity_key.is_none())
        {
            return;
        }
        let chat = self.chat_key(client, &change.user).await;
        if ChatKind::of(&chat) != ChatKind::Direct
            || chat == me(client)
            || !matches!(self.db.chat(&chat), Ok(Some(_)))
        {
            return;
        }
        let ts = paths::now_secs();
        // The server's notice and the new key found while decrypting may both come for one
        // change: one notice a minute.
        let id = format!("security-{}", ts / 60);
        let text = say!(
            "Your security code with {who} changed.",
            who = person(&chat)
        )
        .encode();
        let inserted = self.db.write(|b| {
            b.insert_message(&Stored {
                chat: &chat,
                id: &id,
                sender: &chat,
                push_name: None,
                from_me: false,
                ts,
                status: Status::None,
                raw: None,
                notice: Some(&text),
            })
        });
        match inserted {
            Ok(true) => {
                paths::debug_log("settings: a security code change was shown");
                if let Ok(Some(stored)) = self.db.message(&chat, &id) {
                    self.out.send(Event::Message(Box::new(stored)));
                }
                self.out.send(Event::ChatChanged);
            }
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("settings: notice not stored: {error:#}")),
        }
    }

    /// The account's link previews changed on another device.
    pub(super) fn link_previews_synced(&self, disabled: bool) {
        crate::settings::change(|s| s.link_previews = !disabled);
        self.out.send(Event::Settings(SettingsEvent::LinkPreviews));
    }

    /// Someone reacted to a message; the window decides whether it notifies.
    pub(super) fn reacted(&self, chat: &str, target: &str, who: &str, emoji: &str) {
        self.out.send(Event::Settings(SettingsEvent::Reacted {
            chat: chat.to_owned(),
            target: target.to_owned(),
            who: who.to_owned(),
            emoji: emoji.to_owned(),
        }));
    }
}

/// What the log says a change was about: never who or which value.
fn saved_kind(what: Saved) -> &'static str {
    match what {
        Saved::Privacy(..) => "privacy setting",
        Saved::Timer(_) => "default message timer",
        Saved::LinkPreviews(_) => "link previews",
        Saved::Block => "block",
        Saved::Unblock => "unblock",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audiences_map_both_ways() {
        for audience in [
            Audience::Everyone,
            Audience::Contacts,
            Audience::Nobody,
            Audience::SameAsLastSeen,
            Audience::Known,
        ] {
            let value = audience.value().expect("settable");
            assert_eq!(Audience::of(&value), audience);
        }
        assert_eq!(Audience::ContactsExcept.value(), None);
        assert_eq!(
            Audience::of(&PrivacyValue::ContactBlacklist),
            Audience::ContactsExcept
        );
        assert_eq!(
            Audience::of(&PrivacyValue::Other("x".into())),
            Audience::Other
        );
    }

    #[test]
    fn every_choice_is_valid_for_its_category() {
        for setting in Setting::ALL {
            for choice in setting.choices() {
                if let Some(value) = choice.value() {
                    assert!(
                        setting.category().is_valid_value(&value),
                        "{setting:?} {choice:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_page_keeps_one_value_per_setting() {
        let mut privacy = Privacy::default();
        privacy.set(Setting::LastSeen, Audience::Contacts);
        privacy.set(Setting::LastSeen, Audience::Nobody);
        assert_eq!(privacy.get(Setting::LastSeen), Some(Audience::Nobody));
        assert_eq!(privacy.values.len(), 1);
        assert_eq!(privacy.get(Setting::Photo), None);
    }
}
