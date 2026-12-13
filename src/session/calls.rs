//! The Calls section on the wire (see `crate::calls`): the call history from the phone (call log
//! records in the `regular` app-state collection and in history sync), the calls placed and
//! received here as they happen, and what the section asks for: call links, numbers and
//! usernames on WhatsApp, and scheduled calls.
//!
//! Nothing here writes to the account on its own: links, lookups and scheduled calls go out
//! only when the person asks for them, and the history is never sent back.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use whatsapp_rust::prelude::*;
use whatsapp_rust::voip::CallLinkMedia;
use whatsapp_rust::wacore::types::call::CallAction;
use whatsapp_rust::wacore::types::events::{CallLogHistory, CallLogSync};
use whatsapp_rust::waproto::whatsapp as wa;
use whatsapp_rust::{EventCreationParams, UsernameLookup};

use crate::call::{CallCommand, CallUpdate};
use crate::calls::{CallRecord, CallsCommand, CallsEvent, Outcome};
use crate::db::{Db, Stored};
use crate::i18n::on_screen;
use crate::model::{ChatId, Status};
use crate::paths;
use crate::session::{Event, Ingest, Out, me};

/// A call placed or received here, while it lasts.
#[derive(Clone, Debug, Default)]
struct Live {
    chat: ChatId,
    from_me: bool,
    video: bool,
    /// Unix seconds when it started ringing.
    started: i64,
    connected: Option<i64>,
    /// We answered it.
    answered: bool,
    /// We declined it here.
    declined: bool,
    /// Another device of ours answered or declined it.
    elsewhere: Option<Outcome>,
}

/// Follows the calls of this app from their updates and says how each one went when it ends.
#[derive(Debug, Default)]
pub(super) struct Tracker {
    calls: HashMap<String, Live>,
    /// The call on now (set up), for updates that name none.
    active: Option<String>,
}

impl Tracker {
    fn ringing(&mut self, id: &str, chat: &str, video: bool, now: i64) {
        self.calls.insert(
            id.to_owned(),
            Live {
                chat: chat.to_owned(),
                from_me: false,
                video,
                started: now,
                ..Live::default()
            },
        );
    }

    fn started(&mut self, id: &str, chat: &str, outgoing: bool, now: i64) {
        let live = self.calls.entry(id.to_owned()).or_insert_with(|| Live {
            chat: chat.to_owned(),
            from_me: outgoing,
            started: now,
            ..Live::default()
        });
        if !outgoing {
            live.answered = true;
        }
        self.active = Some(id.to_owned());
    }

    fn connected(&mut self, now: i64) {
        if let Some(live) = self
            .active
            .as_ref()
            .and_then(|id| self.calls.get_mut(id))
            .filter(|live| live.connected.is_none())
        {
            live.connected = Some(now);
        }
    }

    /// Pictures flow in the call on now: it is a video call.
    // Video in calls needs Windows.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn video(&mut self) {
        if let Some(live) = self.active.as_ref().and_then(|id| self.calls.get_mut(id)) {
            live.video = true;
        }
    }

    /// We declined the call ringing here (only one rings at a time).
    fn declined(&mut self) {
        for live in self.calls.values_mut() {
            if !live.from_me && !live.answered {
                live.declined = true;
            }
        }
    }

    /// Another device of ours answered (or declined) call `id` while it rang here.
    fn elsewhere(&mut self, id: &str, outcome: Outcome) {
        if let Some(live) = self
            .calls
            .get_mut(id)
            .filter(|live| !live.from_me && !live.answered)
        {
            live.elsewhere = Some(outcome);
        }
    }

    /// Call `id` ended: how it went, for the history.
    fn ended(&mut self, id: &str, now: i64) -> Option<CallRecord> {
        let live = self.calls.remove(id)?;
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        let outcome = if live.connected.is_some() {
            Outcome::Answered
        } else if live.from_me {
            Outcome::NoAnswer
        } else if live.declined {
            Outcome::Declined
        } else if let Some(outcome) = live.elsewhere {
            outcome
        } else if live.answered {
            Outcome::Failed
        } else {
            Outcome::Missed
        };
        let record = CallRecord {
            id: id.to_owned(),
            chat: live.chat,
            from_me: live.from_me,
            video: live.video,
            outcome,
            ts: live.started,
            duration: live.connected.map_or(0, |at| (now - at).max(0)),
            link: false,
            synced: false,
            // A call declined on purpose is no news.
            seen: outcome != Outcome::Missed,
        };
        Some(record)
    }
}

/// Files the calls of this app in the history as they end.
pub(super) struct Recorder {
    db: Arc<Db>,
    out: Out,
    tracker: Mutex<Tracker>,
}

impl Recorder {
    pub(super) fn new(db: Arc<Db>, out: Out) -> Arc<Self> {
        Arc::new(Self {
            db,
            out,
            tracker: Mutex::default(),
        })
    }

    fn tracker(&self) -> std::sync::MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// An update the calls sent the window.
    pub(super) fn update(&self, update: &CallUpdate) {
        let now = paths::now_secs();
        let ended = {
            let mut tracker = self.tracker();
            match update {
                CallUpdate::Ringing {
                    id, chat, video, ..
                } => {
                    tracker.ringing(id, chat, *video, now);
                    None
                }
                CallUpdate::Started {
                    id, chat, outgoing, ..
                } => {
                    tracker.started(id, chat, *outgoing, now);
                    None
                }
                CallUpdate::Connected => {
                    tracker.connected(now);
                    None
                }
                #[cfg(windows)]
                CallUpdate::Video(_) | CallUpdate::Camera(Some(_)) => {
                    tracker.video();
                    None
                }
                CallUpdate::Ended { id, .. } => tracker.ended(id, now),
                _ => None,
            }
        };
        self.file(ended);
    }

    /// A call command from the window, before the calls carry it out.
    pub(super) fn command(&self, command: &CallCommand) {
        if matches!(command, CallCommand::Decline) {
            self.tracker().declined();
        }
    }

    /// A call stanza from the server: another device answering or declining a call ringing here.
    pub(super) fn stanza(&self, action: &CallAction) {
        let outcome = match action {
            CallAction::Accept { .. } => Outcome::Elsewhere,
            CallAction::Reject { .. } => Outcome::Declined,
            _ => return,
        };
        self.tracker().elsewhere(action.call_id(), outcome);
    }

    fn file(&self, record: Option<CallRecord>) {
        let Some(record) = record else {
            return;
        };
        match self.db.write(|b| b.put_call(&record)) {
            Ok(true) => self.out.send(Event::Calls(CallsEvent::Changed)),
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("calls: not filed: {error:#}")),
        }
    }
}

/// The outcome a phone's record names, from our side of the call.
fn outcome_of(record: &wa::CallLogRecord, from_me: bool) -> Outcome {
    use wa::call_log_record::CallResult as R;
    let unanswered = if from_me {
        Outcome::NoAnswer
    } else {
        Outcome::Missed
    };
    match record.call_result {
        Some(R::CONNECTED) => Outcome::Answered,
        Some(R::REJECTED) => Outcome::Declined,
        Some(R::ACCEPTEDELSEWHERE) => Outcome::Elsewhere,
        Some(R::INVALID | R::FAILED) => Outcome::Failed,
        Some(R::ONGOING) => Outcome::Ongoing,
        Some(R::UPCOMING) => Outcome::Upcoming,
        // Cancelled, missed, unavailable, abandoned, and any result newer than this list.
        Some(_) => unanswered,
        None if record.duration.unwrap_or(0) > 0 => Outcome::Answered,
        None => unanswered,
    }
}

/// A record's start time in Unix seconds (some writers use milliseconds).
fn seconds(time: i64) -> i64 {
    if time > 100_000_000_000 {
        time / 1000
    } else {
        time
    }
}

impl Ingest {
    /// A call record the phone wrote to the account's app state.
    pub(super) async fn call_log_synced(&self, client: &Client, sync: &CallLogSync) {
        let fallback = sync.timestamp.as_secs();
        self.file_record(
            client,
            &sync.record,
            Some(sync.call_id.clone()),
            Some(&sync.call_creator_jid),
            Some(sync.from_me),
            fallback,
            !sync.from_full_sync,
        )
        .await;
    }

    /// A call record history sync carried.
    pub(super) async fn call_log_history(&self, client: &Client, history: &CallLogHistory) {
        let fallback = history.timestamp.map_or(0, |t| t.as_secs());
        self.file_record(
            client,
            &history.record,
            None,
            history.call_creator_jid.as_ref(),
            history.from_me,
            fallback,
            false,
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn file_record(
        &self,
        client: &Client,
        record: &wa::CallLogRecord,
        id: Option<String>,
        creator: Option<&Jid>,
        from_me: Option<bool>,
        fallback_ts: i64,
        live: bool,
    ) {
        let Some(id) = id
            .or_else(|| record.call_id.clone())
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let creator = creator.cloned().or_else(|| {
            record
                .call_creator_jid
                .as_deref()
                .and_then(|jid| jid.parse::<Jid>().ok())
        });
        // History records come from the phone, which writes `isIncoming` as it says.
        let Some(from_me) = from_me.or(record.is_incoming.map(|incoming| !incoming)) else {
            return;
        };
        let own = |jid: &Jid| {
            let user = &jid.user;
            client.pn().is_some_and(|pn| pn.user == *user)
                || client.lid().is_some_and(|lid| lid.user == *user)
        };
        let peer: Option<Jid> = match record.group_jid.as_deref() {
            Some(group) => group.parse().ok(),
            None if !from_me => creator,
            None => record
                .participants
                .iter()
                .filter_map(|p| p.user_jid.as_deref())
                .filter_map(|jid| jid.parse::<Jid>().ok())
                .find(|jid| !own(jid)),
        };
        let Some(peer) = peer else {
            return;
        };
        let chat = self.chat_key(client, &peer).await;
        let ts = record
            .start_time
            .map(seconds)
            .filter(|ts| *ts > 0)
            .unwrap_or(fallback_ts);
        let mut call = CallRecord {
            id,
            chat,
            from_me,
            video: record.is_video.unwrap_or(false),
            outcome: outcome_of(record, from_me),
            ts,
            duration: record.duration.unwrap_or(0).max(0),
            link: record.is_call_link.unwrap_or(false),
            synced: true,
            seen: true,
        };
        // Only a missed call arriving now is news; the phone's old ones were seen there.
        call.seen = !(live && call.is_news(paths::now_secs()));
        match self.db.write(|b| b.put_call(&call)) {
            Ok(true) => self.out.send(Event::Calls(CallsEvent::Changed)),
            Ok(false) => {}
            Err(error) => paths::debug_log(&format!("calls: record not filed: {error:#}")),
        }
    }

    /// Carries out what the Calls section asked for and answers it.
    pub(super) async fn calls_command(&self, client: &Client, command: CallsCommand) {
        let answer = match command {
            CallsCommand::CreateLink { video } => {
                let media = if video {
                    CallLinkMedia::Video
                } else {
                    CallLinkMedia::Audio
                };
                let link = client.voip().create_call_link(media).await;
                paths::debug_log(&format!(
                    "calls: link {}",
                    if link.is_ok() { "created" } else { "failed" }
                ));
                CallsEvent::Link(link.map(|link| link.url()).map_err(|error| {
                    paths::debug_log(&format!("calls: link failed: {error}"));
                    t!("Could not create the link: {error}", error = error)
                }))
            }
            CallsCommand::CheckNumber(digits) => {
                let result = check_number(client, &digits).await.map_err(|error| {
                    paths::debug_log(&format!("calls: number check failed: {error:#}"));
                    on_screen(&error)
                });
                paths::debug_log(&format!(
                    "calls: number checked: {}",
                    match &result {
                        Ok(Some(_)) => "on WhatsApp",
                        Ok(None) => "not on WhatsApp",
                        Err(_) => "failed",
                    }
                ));
                CallsEvent::Number { digits, result }
            }
            CallsCommand::FindUsername(name) => {
                let result = match client.contacts().find_by_username(&name, None).await {
                    Ok(UsernameLookup::Found(user)) => {
                        let jid = user.pn_jid.unwrap_or(user.jid);
                        Ok(Some(self.chat_key(client, &jid).await))
                    }
                    Ok(_) => Ok(None),
                    Err(error) => {
                        paths::debug_log(&format!("calls: username lookup failed: {error}"));
                        Err(t!("Could not look it up: {error}", error = error))
                    }
                };
                CallsEvent::Username { name, result }
            }
            CallsCommand::Schedule {
                chat,
                title,
                at,
                video,
            } => {
                let sent = self.schedule(client, &chat, &title, at, video).await;
                paths::debug_log(&format!(
                    "calls: scheduled call {}",
                    if sent.is_ok() { "sent" } else { "failed" }
                ));
                CallsEvent::Scheduled(sent.map_err(|error| {
                    paths::debug_log(&format!("calls: schedule failed: {error:#}"));
                    on_screen(&error)
                }))
            }
        };
        self.out.send(Event::Calls(answer));
    }

    /// A scheduled call, as WhatsApp sends them: a new call link in an event marked as a
    /// scheduled call, kept in the chat like any message we send.
    async fn schedule(
        &self,
        client: &Client,
        chat: &str,
        title: &str,
        at: i64,
        video: bool,
    ) -> Result<()> {
        let jid: Jid = chat
            .parse()
            .map_err(|_| anyhow!(said!("This chat cannot take a call")))?;
        let media = if video {
            CallLinkMedia::Video
        } else {
            CallLinkMedia::Audio
        };
        let link = client
            .voip()
            .create_call_link(media)
            .await
            .map_err(|e| anyhow!(said!("Could not create the link: {error}", error = e)))?;
        let params = EventCreationParams::builder()
            .name(title.trim().to_owned())
            .start_time(at)
            .join_link(link.url())
            .is_scheduled_call(true)
            .build();
        let created = client
            .events()
            .create(jid, params)
            .await
            .map_err(|e| anyhow!(said!("Could not schedule the call: {error}", error = e)))?;
        let result = created.send_result();
        let id = result.message_id.as_str();
        self.db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: &me(client),
                push_name: None,
                from_me: true,
                ts: paths::now_secs(),
                status: Status::Sent,
                raw: Some(&result.message),
                notice: None,
            })
        })?;
        if let Some(stored) = self.db.message(chat, id)? {
            self.out.send(Event::Message(Box::new(stored)));
        }
        self.out.send(Event::ChatChanged);
        Ok(())
    }
}

/// Whether a number is on WhatsApp: the chat to call when it is.
async fn check_number(client: &Client, digits: &str) -> Result<Option<ChatId>> {
    let jid: Jid = format!("{digits}@s.whatsapp.net")
        .parse()
        .map_err(|_| anyhow!(said!("This is not a phone number")))?;
    let found = client
        .contacts()
        .is_on_whatsapp(&[jid])
        .await
        .map_err(|e| anyhow!(said!("Could not check the number: {error}", error = e)))?;
    Ok(found
        .into_iter()
        .find(|result| result.is_registered)
        .map(|result| result.pn_jid.unwrap_or(result.jid).to_non_ad_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missed_call_and_one_answered_elsewhere() {
        let mut tracker = Tracker::default();
        tracker.ringing("A", "ana", false, 100);
        let missed = tracker.ended("A", 160).unwrap();
        assert_eq!(missed.outcome, Outcome::Missed);
        assert!(!missed.from_me && !missed.seen && missed.missed());
        tracker.ringing("B", "ana", true, 200);
        tracker.elsewhere("B", Outcome::Elsewhere);
        let elsewhere = tracker.ended("B", 210).unwrap();
        assert_eq!(elsewhere.outcome, Outcome::Elsewhere);
        assert!(elsewhere.video && elsewhere.seen);
        assert!(tracker.ended("B", 220).is_none(), "filed once");
    }

    #[test]
    fn declined_answered_and_placed_calls() {
        let mut tracker = Tracker::default();
        tracker.ringing("A", "ana", false, 100);
        tracker.declined();
        let declined = tracker.ended("A", 105).unwrap();
        assert_eq!(declined.outcome, Outcome::Declined);
        assert!(declined.seen, "declined on purpose is no news");
        // Answered: connected for 90 seconds.
        tracker.ringing("B", "leo", false, 200);
        tracker.started("B", "leo", false, 205);
        tracker.connected(210);
        let answered = tracker.ended("B", 300).unwrap();
        assert_eq!(answered.outcome, Outcome::Answered);
        assert_eq!((answered.ts, answered.duration), (200, 90));
        // Ours, nobody answered; then ours with video, answered.
        tracker.started("C", "group@g.us", true, 400);
        let unanswered = tracker.ended("C", 460).unwrap();
        assert_eq!(unanswered.outcome, Outcome::NoAnswer);
        assert!(unanswered.from_me);
        tracker.started("D", "leo", true, 500);
        tracker.video();
        tracker.connected(510);
        let video = tracker.ended("D", 520).unwrap();
        assert!(video.video && video.from_me);
        assert_eq!(video.outcome, Outcome::Answered);
        // A call that never got an id (it failed to start) is not filed.
        assert!(tracker.ended("", 600).is_none());
    }

    #[test]
    fn the_phones_results_from_our_side() {
        use wa::call_log_record::CallResult as R;
        let record = |result: Option<R>, duration: i64| {
            let mut record = wa::CallLogRecord::default();
            record.call_result = result;
            record.duration = Some(duration);
            record
        };
        assert_eq!(
            outcome_of(&record(Some(R::MISSED), 0), false),
            Outcome::Missed
        );
        assert_eq!(
            outcome_of(&record(Some(R::MISSED), 0), true),
            Outcome::NoAnswer
        );
        assert_eq!(
            outcome_of(&record(Some(R::CANCELLED), 0), false),
            Outcome::Missed
        );
        assert_eq!(
            outcome_of(&record(Some(R::CONNECTED), 30), true),
            Outcome::Answered
        );
        assert_eq!(
            outcome_of(&record(Some(R::ACCEPTEDELSEWHERE), 0), false),
            Outcome::Elsewhere
        );
        assert_eq!(outcome_of(&record(None, 12), false), Outcome::Answered);
        assert_eq!(seconds(1_700_000_000_000), 1_700_000_000);
        assert_eq!(seconds(1_700_000_000), 1_700_000_000);
    }
}
