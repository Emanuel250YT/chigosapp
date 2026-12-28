//! Statuses on the wire: updates posted to `status@broadcast` by contacts (and by us from the
//! phone) arrive live and in history sync's `statusV3Messages`; they are stored apart from the
//! chats (`crate::db::status`), taken back when their poster deletes them, and deleted with
//! their downloads a day after they were posted. Viewing one marks it seen and, unless the
//! account turned read receipts off, sends its poster the read receipt WhatsApp's clients send.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
use whatsapp_rust::wacore::types::presence::ReceiptType;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::convert::{self, Parsed};
use crate::db::{Batch, Db, NewStatus};
use crate::i18n::{Said, on_screen};
use crate::model::bare_jid;
use crate::paths;
use crate::session::message_actions::plain;
use crate::session::reupload::{self, Unavailable};
use crate::session::{Event, Ingest, Out, mark_from_internet, me, said_nothing_to_download};
use crate::status::{self as story, Kind};

/// A status asked about that the store no longer has (it expired meanwhile).
fn said_status_not_stored() -> Said {
    said!("status not stored")
}

/// What the window asks about statuses.
#[derive(Debug)]
pub enum StatusCommand {
    /// Download a status's photo or video; answered with [`StatusEvent::Media`].
    Download(String),
    /// The status was shown: mark it seen, and send its view receipt unless read receipts are
    /// off.
    Viewed(String),
    /// Answers a status in its poster's chat, quoting it.
    Reply { id: String, text: String },
    /// Reacts to a status (an empty emoji takes the reaction back).
    React { id: String, emoji: String },
    /// Mutes or unmutes a person's status updates, here and on the phone. `participant` names
    /// them as their updates do.
    Mute {
        sender: String,
        participant: String,
        muted: bool,
    },
}

/// What the session tells the window about statuses.
#[derive(Debug)]
pub enum StatusEvent {
    /// Statuses were stored, seen elsewhere, taken back or expired: read them again.
    Changed,
    /// A [`StatusCommand::Download`] ended.
    Media {
        id: String,
        result: Result<PathBuf, String>,
    },
}

/// The account's read receipts setting as last asked (off or not), and when.
pub(super) type ReceiptsGate = std::sync::Mutex<Option<(Instant, bool)>>;

/// How long an answer about read receipts is believed before asking again.
const PRIVACY_FOR: Duration = Duration::from_secs(5 * 60);

/// How often expired statuses are looked for.
const TIDY_EVERY: Duration = Duration::from_secs(10 * 60);

/// One status message as it arrived.
pub struct Arrived<'a> {
    pub id: &'a str,
    /// The poster as chats are keyed (their number JID when known).
    pub sender: &'a str,
    /// The poster as the update named them.
    pub participant: &'a str,
    pub from_me: bool,
    pub ts: i64,
    /// Seen already (on the phone, before it reached us).
    pub viewed: bool,
}

/// What storing one status message did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Added(Kind),
    /// Its poster took this status back.
    Removed(String),
    Nothing,
}

/// Stores one message posted to `status@broadcast`: a new status, or the deletion of one.
pub fn apply(b: &Batch, arrived: &Arrived, message: &wa::Message, now: i64) -> Result<Outcome> {
    match convert::parse(message) {
        Parsed::Revoke { target } => {
            let removed = b.revoke_status(
                &target,
                arrived.sender,
                arrived.participant,
                arrived.from_me,
            )?;
            Ok(if removed {
                Outcome::Removed(target)
            } else {
                Outcome::Nothing
            })
        }
        // The HD copy of a photo or video status: that one is shown already.
        Parsed::Content { .. } if crate::copies::of(message).is_some() => Ok(Outcome::Nothing),
        Parsed::Content { .. } => {
            let raw = message.get_base_message();
            let Some(content) = story::content_of(raw) else {
                return Ok(Outcome::Nothing);
            };
            let added = b.insert_status(
                &NewStatus {
                    id: arrived.id,
                    sender: arrived.sender,
                    participant: arrived.participant,
                    from_me: arrived.from_me,
                    ts: arrived.ts,
                    content: &content,
                    raw,
                    viewed: arrived.viewed,
                },
                now,
            )?;
            Ok(if added {
                Outcome::Added(content.kind)
            } else {
                Outcome::Nothing
            })
        }
        _ => Ok(Outcome::Nothing),
    }
}

/// The key a poster is filed under: the number for a LID whose number is known.
fn resolved(b: &Batch, jid: &str) -> Result<String> {
    if jid.ends_with("@lid") {
        return Ok(b.alias(jid)?.unwrap_or_else(|| jid.to_owned()));
    }
    Ok(jid.to_owned())
}

/// Stores the statuses of a history sync chunk: its `statusV3Messages` and a `status@broadcast`
/// conversation, if it has one. Returns how many were new.
pub fn store_history(b: &Batch, history: &wa::HistorySync, me: &str, now: i64) -> Result<usize> {
    let conversations = history
        .conversations
        .iter()
        .filter(|conversation| bare_jid(&conversation.id) == story::CHAT)
        .flat_map(|conversation| conversation.messages.iter())
        .filter_map(|item| item.message.as_option());
    let mut count = 0;
    for info in history.status_v3_messages.iter().chain(conversations) {
        if store_web(b, info, me, now)? {
            count += 1;
        }
    }
    Ok(count)
}

/// Stores one status as history sync carries it; true when it was new.
fn store_web(b: &Batch, info: &wa::WebMessageInfo, me: &str, now: i64) -> Result<bool> {
    use wa::web_message_info::Status as Seen;
    let (Some(key), Some(message)) = (info.key.as_option(), info.message.as_option()) else {
        return Ok(false);
    };
    if key
        .remote_jid
        .as_deref()
        .is_some_and(|chat| bare_jid(chat) != story::CHAT)
    {
        return Ok(false);
    }
    let Some(id) = key.id.as_deref() else {
        return Ok(false);
    };
    let from_me = key.from_me.unwrap_or(false);
    let participant = if from_me {
        me.to_owned()
    } else {
        bare_jid(
            key.participant
                .as_deref()
                .or(info.participant.as_deref())
                .unwrap_or_default(),
        )
    };
    if participant.is_empty() {
        return Ok(false);
    }
    let sender = resolved(b, &participant)?;
    if let Some(name) = info.push_name.as_deref().filter(|n| !n.is_empty())
        && !from_me
    {
        b.set_push_name(&sender, name)?;
    }
    let arrived = Arrived {
        id,
        sender: &sender,
        participant: &participant,
        from_me,
        ts: info.message_timestamp.unwrap_or(0) as i64,
        // The phone's own receipt state: read or played once it was viewed there.
        viewed: matches!(info.status, Some(Seen::READ | Seen::PLAYED)),
    };
    Ok(matches!(
        apply(b, &arrived, message, now)?,
        Outcome::Added(_)
    ))
}

/// Deletes expired statuses and their downloads every few minutes, for as long as the session
/// runs. The first round also repairs posters stored under a LID whose number became known and
/// deletes downloads no stored status owns.
pub(super) async fn keep_tidy(db: Arc<Db>, out: Out) {
    let mut first = true;
    loop {
        let (store, sweep) = (db.clone(), first);
        let tidied =
            tokio::task::spawn_blocking(move || tidy(&store, paths::now_secs(), sweep)).await;
        match tidied {
            Ok(Ok(0)) => {}
            Ok(Ok(count)) => {
                paths::debug_log(&format!("status: {count} expired"));
                out.send(Event::Status(StatusEvent::Changed));
            }
            Ok(Err(error)) => paths::debug_log(&format!("status: tidying failed: {error:#}")),
            Err(error) => paths::debug_log(&format!("status: tidying failed: {error}")),
        }
        first = false;
        tokio::time::sleep(TIDY_EVERY).await;
    }
}

/// One round of [`keep_tidy`]: returns how many statuses expired.
fn tidy(db: &Db, now: i64, sweep: bool) -> Result<usize> {
    let gone = db.write(|b| {
        if sweep {
            b.resolve_status_senders()?;
        }
        b.purge_statuses(now)
    })?;
    let dir = story::media_dir();
    for id in &gone {
        story::remove_files(&dir, id);
    }
    if sweep {
        let swept = story::sweep_files(&dir, &db.status_ids()?);
        if swept > 0 {
            paths::debug_log(&format!("status: removed {swept} left-over downloads"));
        }
    }
    Ok(gone.len())
}

impl Ingest {
    /// A message posted to `status@broadcast`, live: a status to store, or the deletion of one.
    pub(super) async fn live_status(
        &self,
        client: &Client,
        message: &wa::Message,
        info: &MessageInfo,
    ) -> Result<()> {
        let source = &info.source;
        // The envelope may tell a LID's number: posters are filed under it, like chats.
        if let Some(alt) = &source.sender_alt
            && source.sender.is_lid()
            && alt.is_pn()
        {
            let _ = self
                .db
                .write(|b| b.set_alias(&source.sender.to_non_ad_string(), &alt.to_non_ad_string()));
        }
        let from_me = source.is_from_me;
        let (participant, sender) = if from_me {
            let mine = me(client);
            (mine.clone(), mine)
        } else {
            (
                source.sender.to_non_ad_string(),
                self.chat_key(client, &source.sender).await,
            )
        };
        if participant.is_empty() {
            return Ok(());
        }
        let id = info.id.to_string();
        let push_name = Some(info.push_name.as_str()).filter(|n| !n.is_empty());
        let arrived = Arrived {
            id: &id,
            sender: &sender,
            participant: &participant,
            from_me,
            ts: info.timestamp.as_secs(),
            viewed: from_me,
        };
        let now = paths::now_secs();
        let outcome = self.db.write(|b| {
            if let Some(name) = push_name
                && !from_me
            {
                b.set_push_name(&sender, name)?;
            }
            apply(b, &arrived, message, now)
        })?;
        match outcome {
            Outcome::Added(_) => self.out.send(Event::Status(StatusEvent::Changed)),
            Outcome::Removed(target) => {
                story::remove_files(&story::media_dir(), &target);
                paths::debug_log("status: one was taken back by its poster");
                self.out.send(Event::Status(StatusEvent::Changed));
            }
            Outcome::Nothing => {}
        }
        Ok(())
    }

    /// A receipt about a status. Our own devices' reads (the phone viewed it) mark it seen here
    /// too; other people's views of our statuses are not shown.
    pub(super) fn status_receipt(&self, receipt: &whatsapp_rust::types::events::Receipt) {
        let ours = match receipt.r#type {
            ReceiptType::ReadSelf | ReceiptType::PlayedSelf => true,
            ReceiptType::Read | ReceiptType::Played => receipt.source.is_from_me,
            _ => false,
        };
        if !ours {
            return;
        }
        let changed = self
            .db
            .write(|b| {
                let mut changed = false;
                for id in &receipt.message_ids {
                    changed |= b.set_status_viewed(id.as_str())?;
                }
                Ok(changed)
            })
            .unwrap_or(false);
        if changed {
            self.out.send(Event::Status(StatusEvent::Changed));
        }
    }

    pub(super) async fn status_command(
        &self,
        client: &Client,
        command: StatusCommand,
    ) -> Result<()> {
        match command {
            StatusCommand::Download(id) => {
                let result = self.download_status(client, &id).await.map_err(|error| {
                    paths::debug_log("status: download failed");
                    on_screen(&error)
                });
                self.out
                    .send(Event::Status(StatusEvent::Media { id, result }));
                Ok(())
            }
            // The library's errors may name the poster: the log gets a fixed line.
            StatusCommand::Viewed(id) => self
                .status_viewed(client, &id)
                .await
                .map_err(|_| anyhow::anyhow!("status view receipt not sent")),
            // The library's errors may name the poster: only the app's words are reported.
            StatusCommand::Reply { id, text } => self
                .status_reply(client, &id, &text)
                .await
                .map_err(|_| plain(said!("Could not send the reply"))),
            StatusCommand::React { id, emoji } => self
                .status_react(client, &id, &emoji)
                .await
                .map_err(|_| plain(said!("Could not send the reaction"))),
            StatusCommand::Mute {
                sender,
                participant,
                muted,
            } => {
                let what = if muted {
                    said!("Could not mute the status updates")
                } else {
                    said!("Could not unmute the status updates")
                };
                self.status_mute(client, &sender, &participant, muted)
                    .await
                    .map_err(|_| plain(what))
            }
        }
    }

    /// Marks a status seen here, then sends its poster the read receipt to `status@broadcast`
    /// (with the poster as participant) unless the account turned read receipts off.
    async fn status_viewed(&self, client: &Client, id: &str) -> Result<()> {
        let Some((participant, from_me)) = self.db.status_envelope(id)? else {
            return Ok(());
        };
        self.db.write(|b| b.set_status_viewed(id))?;
        if from_me {
            return Ok(());
        }
        if self.read_receipts_off(client).await {
            paths::debug_log("status: seen; no view receipt sent, read receipts are off");
            return Ok(());
        }
        let chat: Jid = story::CHAT.parse().context("status chat")?;
        let poster: Jid = participant.parse().context("status poster")?;
        client
            .mark_as_read(&chat, Some(&poster), &[id])
            .await
            .context("status view receipt")?;
        Ok(())
    }

    /// Whether the account's read receipts are off: WhatsApp's privacy setting, asked at most
    /// every few minutes; when the server cannot be asked, what the library learnt when it
    /// connected.
    async fn read_receipts_off(&self, client: &Client) -> bool {
        let known = *self
            .receipts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((at, off)) = known
            && at.elapsed() < PRIVACY_FOR
        {
            return off;
        }
        match client.fetch_privacy_settings().await {
            Ok(settings) => {
                let off = matches!(
                    settings.get_value(&PrivacyCategory::ReadReceipts),
                    Some(PrivacyValue::None)
                );
                *self
                    .receipts
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((Instant::now(), off));
                off
            }
            Err(error) => {
                paths::debug_log(&format!("status: privacy settings not read: {error}"));
                client
                    .persistence_manager()
                    .get_device_snapshot()
                    .read_receipts_disabled
            }
        }
    }

    /// A status's photo or video, downloaded to the status folder (once). When its reference
    /// expired, the phone is asked to upload it again, once.
    async fn download_status(&self, client: &Client, id: &str) -> Result<PathBuf> {
        let raw = self.db.status_raw(id)?.context(said_status_not_stored())?;
        let kind = story::content_of(&raw).map(|c| c.kind).unwrap_or_default();
        let dir = story::media_dir();
        let path = story::file_in(&dir, id, kind).context(said_nothing_to_download())?;
        if path.exists() {
            return Ok(path);
        }
        let (media, label) = reupload::media_of(&raw).context(said_nothing_to_download())?;
        let bytes = match reupload::fetch(client, media).await {
            Ok(bytes) => bytes,
            Err(error) if reupload::expired(&error) => {
                let renewed = self.renew_status(client, id).await;
                match &renewed {
                    Ok(_) => self.note(
                        format!("media: expired status {label} uploaded again by the phone"),
                        "recovered",
                    ),
                    Err(error) => {
                        let why = error
                            .downcast_ref::<Unavailable>()
                            .map_or("failed", |why| why.label());
                        self.note(
                            format!("media: expired status {label} not recovered: {why}"),
                            why,
                        );
                    }
                }
                renewed?
            }
            Err(error) => return Err(error.into()),
        };
        std::fs::create_dir_all(&dir)?;
        tokio::fs::write(&path, &bytes).await?;
        mark_from_internet(&path);
        Ok(path)
    }

    /// Asks the phone to upload a status's media again, keeps the new path with the status and
    /// downloads it once more.
    async fn renew_status(&self, client: &Client, id: &str) -> Result<Vec<u8>> {
        let (participant, from_me) = self
            .db
            .status_envelope(id)?
            .context(said_status_not_stored())?;
        let target = reupload::target_of(story::CHAT, id, &participant, from_me)?;
        let mut raw = self.db.status_raw(id)?.context(said_status_not_stored())?;
        let key = reupload::media_of(&raw)
            .context(said_nothing_to_download())?
            .0
            .media_key()
            .ok_or(Unavailable::CannotAsk)?
            .to_vec();
        let path = {
            let _turn = self.reuploads.acquire().await?;
            reupload::ask_phone(client, &target, &key).await?
        };
        anyhow::ensure!(
            reupload::with_new_path(&mut raw, &path),
            said_nothing_to_download()
        );
        self.db.write(|b| b.set_status_raw(id, &raw))?;
        let (media, _) = reupload::media_of(&raw).context(said_nothing_to_download())?;
        match reupload::fetch(client, media).await {
            Ok(bytes) => Ok(bytes),
            Err(error) if reupload::expired(&error) => Err(Unavailable::PhoneFailed.into()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::prelude::MessageField;

    const ME: &str = "15550000000@s.whatsapp.net";
    const ANA: &str = "15550000001@s.whatsapp.net";
    const ANA_LID: &str = "100000000000001@lid";

    fn now() -> i64 {
        paths::now_secs()
    }

    fn text(body: &str) -> wa::Message {
        let mut message = wa::Message::default();
        message.extended_text_message = MessageField::some({
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(body.into());
            ext.background_argb = Some(0xFF7A_5AF8);
            ext.font = Some(wa::message::extended_text_message::FontType::SYSTEM_BOLD);
            ext
        });
        message
    }

    fn web(id: &str, participant: Option<&str>, from_me: bool, ago: i64) -> wa::WebMessageInfo {
        let mut info = wa::WebMessageInfo::default();
        info.key = MessageField::some({
            let mut key = wa::MessageKey::default();
            key.remote_jid = Some(story::CHAT.into());
            key.id = Some(id.into());
            key.from_me = Some(from_me);
            key.participant = participant.map(str::to_owned);
            key
        });
        info.message = MessageField::some(text("Feliz viernes"));
        info.message_timestamp = Some((now() - ago) as u64);
        info
    }

    #[test]
    fn history_statuses_are_stored_with_their_poster_resolved() {
        let db = Db::memory().unwrap();
        let mut history = wa::HistorySync::default();
        history.phone_number_to_lid_mappings.push({
            let mut mapping = wa::PhoneNumberToLIDMapping::default();
            mapping.lid_jid = Some(ANA_LID.into());
            mapping.pn_jid = Some(ANA.into());
            mapping
        });
        let mut seen = web("SEEN", Some(ANA), false, 600);
        seen.status = Some(wa::web_message_info::Status::READ);
        history.status_v3_messages = vec![
            web("LID", Some("100000000000001:4@lid"), false, 300),
            seen,
            web("MINE", None, true, 100),
            web("OLD", Some(ANA), false, story::LIFETIME + 5),
        ];
        // Some phones put them in a conversation of their own.
        history.conversations.push({
            let mut conversation = wa::Conversation::default();
            conversation.id = story::CHAT.into();
            conversation.messages.push({
                let mut item = wa::HistorySyncMsg::default();
                item.message = MessageField::some(web("CONV", Some(ANA), false, 50));
                item
            });
            conversation
        });
        let stored = crate::session::store_history(&db, &history, ME).unwrap();
        assert_eq!(stored, 0, "no chat messages");
        let statuses = db.statuses(now()).unwrap();
        let ids: Vec<&str> = statuses.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(
            ids,
            ["SEEN", "LID", "MINE", "CONV"],
            "the expired one is left out"
        );
        let lid = &statuses[1];
        assert_eq!(lid.sender, ANA, "the LID is filed under Ana's number");
        assert_eq!(lid.participant, ANA_LID);
        assert_eq!(lid.content.kind, Kind::Text);
        assert_eq!(lid.content.background, Some(0xFF7A_5AF8));
        assert_eq!(lid.content.font, Some(6));
        assert!(!lid.viewed);
        assert!(statuses[0].viewed, "viewed on the phone");
        let mine = &statuses[2];
        assert!(mine.from_me && mine.viewed && mine.sender == ME);
        // Not a chat: the chat list stays empty.
        assert!(db.chats().unwrap().is_empty());
    }

    #[test]
    fn a_poster_takes_their_status_back() {
        let db = Db::memory().unwrap();
        let at = now() - 60;
        let posted = Arrived {
            id: "S1",
            sender: ANA,
            participant: ANA_LID,
            from_me: false,
            ts: at,
            viewed: false,
        };
        let outcome = db
            .write(|b| apply(b, &posted, &text("hola"), now()))
            .unwrap();
        assert_eq!(outcome, Outcome::Added(Kind::Text));
        let mut revoke = wa::Message::default();
        revoke.protocol_message = MessageField::some({
            let mut protocol = wa::message::ProtocolMessage::default();
            protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
            protocol.key = MessageField::some({
                let mut key = wa::MessageKey::default();
                key.id = Some("S1".into());
                key
            });
            protocol
        });
        let stranger = Arrived {
            id: "R1",
            sender: "15550000009@s.whatsapp.net",
            participant: "15550000009@s.whatsapp.net",
            ..posted
        };
        assert_eq!(
            db.write(|b| apply(b, &stranger, &revoke, now())).unwrap(),
            Outcome::Nothing
        );
        let poster = Arrived { id: "R2", ..posted };
        assert_eq!(
            db.write(|b| apply(b, &poster, &revoke, now())).unwrap(),
            Outcome::Removed("S1".into())
        );
        assert!(db.statuses(now()).unwrap().is_empty());
    }
}
