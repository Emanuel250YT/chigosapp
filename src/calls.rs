//! The Calls section: the call history (synced from the phone and the calls placed or received
//! here), how each call is told apart, the section's panels and forms, and the commands and
//! answers between the window and the session (`crate::session::calls`).

use chrono::{Duration, Local, NaiveDate, NaiveTime, TimeZone, Timelike};

use crate::app::{App, CallPhase, CallView};
use crate::call::CallCommand;
use crate::model::{ChatId, ChatKind};
use crate::paths;
use crate::session::Command;

/// How many calls the history shows.
pub const HISTORY: usize = 500;
/// Favorites shown before "See all".
pub const FAVORITES_SHOWN: usize = 3;
/// A call holds us and at most 31 more people.
pub const MOST_PEOPLE: usize = 31;
/// A missed call older than this arriving now is not news: it is filed as seen.
const NEWS: i64 = 24 * 3600;

/// How a call went, as the history tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It connected.
    Answered,
    /// An incoming call nobody answered (or whose caller gave up first).
    Missed,
    /// Declined: an incoming one by us, one we placed by them.
    Declined,
    /// An incoming call answered on another device.
    Elsewhere,
    /// A call we placed that nobody answered.
    NoAnswer,
    /// It never connected.
    Failed,
    /// Still going on, as the phone last said.
    Ongoing,
    /// Scheduled for later.
    Upcoming,
}

impl Outcome {
    pub fn code(self) -> i64 {
        match self {
            Outcome::Answered => 0,
            Outcome::Missed => 1,
            Outcome::Declined => 2,
            Outcome::Elsewhere => 3,
            Outcome::NoAnswer => 4,
            Outcome::Failed => 5,
            Outcome::Ongoing => 6,
            Outcome::Upcoming => 7,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Outcome::Missed,
            2 => Outcome::Declined,
            3 => Outcome::Elsewhere,
            4 => Outcome::NoAnswer,
            5 => Outcome::Failed,
            6 => Outcome::Ongoing,
            7 => Outcome::Upcoming,
            _ => Outcome::Answered,
        }
    }
}

/// One call of the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRecord {
    /// WhatsApp's call id: the phone's record and ours of the same call share it.
    pub id: String,
    /// The person's chat (by number when known) or the group's.
    pub chat: ChatId,
    /// We placed it.
    pub from_me: bool,
    pub video: bool,
    pub outcome: Outcome,
    /// Unix seconds when it started ringing.
    pub ts: i64,
    /// Seconds it was connected.
    pub duration: i64,
    /// A call joined through a call link.
    pub link: bool,
    /// The phone's record (app state or history sync) rather than ours.
    pub synced: bool,
    /// A missed call the Calls section has shown (every other call is seen).
    pub seen: bool,
}

impl CallRecord {
    /// Drawn in red: an incoming call that was not answered here or elsewhere.
    pub fn missed(&self) -> bool {
        !self.from_me && matches!(self.outcome, Outcome::Missed | Outcome::Declined)
    }

    /// Counted on the rail's Calls button until the section is opened.
    pub fn unseen(&self) -> bool {
        !self.seen && self.missed()
    }

    /// Whether a missed call arriving `now` is news (else it is filed as seen).
    pub fn is_news(&self, now: i64) -> bool {
        self.outcome == Outcome::Missed && !self.from_me && self.ts > now - NEWS
    }
}

/// The history's rows: runs of calls with the same chat, direction and kind on the same day show
/// as one row with their count, as on the phone. Each row is (index of its newest call, count).
pub fn rows(history: &[CallRecord]) -> Vec<(usize, usize)> {
    let day = |ts: i64| Local.timestamp_opt(ts, 0).single().map(|t| t.date_naive());
    let mut rows: Vec<(usize, usize)> = Vec::new();
    for (index, call) in history.iter().enumerate() {
        if let Some((first, count)) = rows.last_mut() {
            let lead = &history[*first];
            if lead.chat == call.chat
                && lead.from_me == call.from_me
                && lead.missed() == call.missed()
                && lead.video == call.video
                && day(lead.ts) == day(call.ts)
            {
                *count += 1;
                continue;
            }
        }
        rows.push((index, 1));
    }
    rows
}

/// The digits of a typed phone number: spaces, dashes, dots, brackets and the leading `+` go.
pub fn digits_of(typed: &str) -> String {
    typed.chars().filter(char::is_ascii_digit).collect()
}

/// Whether these digits can be a full international number (country code included).
pub fn dialable(digits: &str) -> bool {
    (8..=15).contains(&digits.len()) && !digits.starts_with('0')
}

/// Whether a search reads as a phone number rather than a name.
pub fn looks_like_number(query: &str) -> bool {
    let query = query.trim();
    !query.is_empty()
        && query
            .chars()
            .all(|c| c.is_ascii_digit() || " +-().".contains(c))
        && digits_of(query).len() >= 6
}

/// A search for a username: `@` and the handle.
pub fn username_of(query: &str) -> Option<&str> {
    let handle = query.trim().strip_prefix('@')?;
    (handle.len() >= 3
        && handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_'))
    .then_some(handle)
}

/// Reads `18:30`, `9:05` or `1830` as minutes since midnight.
pub fn parse_time(text: &str) -> Option<u32> {
    let text = text.trim();
    let (hours, minutes) = match text.split_once([':', '.', 'h']) {
        Some((h, m)) => (h.trim(), m.trim()),
        None if text.len() == 4 && text.chars().all(|c| c.is_ascii_digit()) => text.split_at(2),
        None => (text, "0"),
    };
    let hours: u32 = hours.parse().ok()?;
    let minutes: u32 = if minutes.is_empty() {
        0
    } else {
        minutes.parse().ok()?
    };
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

/// `minutes` since midnight as `18:30`.
pub fn time_text(minutes: u32) -> String {
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

/// The first half hour from `now` at least 15 minutes ahead: (days from today, minutes).
pub fn next_slot(now: chrono::NaiveDateTime) -> (i64, u32) {
    let ahead = now + Duration::minutes(15);
    let minutes = ahead.time().hour() * 60 + ahead.time().minute();
    let rounded = minutes.div_ceil(30) * 30;
    let days = (ahead.date() - now.date()).num_days();
    if rounded >= 24 * 60 {
        (days + 1, 0)
    } else {
        (days, rounded)
    }
}

/// Unix seconds for `minutes` past midnight `days` after `today`, in local time.
pub fn slot_time(today: NaiveDate, days: i64, minutes: u32) -> Option<i64> {
    let date = today.checked_add_signed(Duration::days(days))?;
    let time = NaiveTime::from_hms_opt(minutes / 60, minutes % 60, 0)?;
    Local
        .from_local_datetime(&date.and_time(time))
        .earliest()
        .map(|t| t.timestamp())
}

/// What the window asks the session for (answered with [`CallsEvent`]s).
#[derive(Debug)]
pub enum CallsCommand {
    /// A new call link, for a video call or a voice call.
    CreateLink { video: bool },
    /// Whether this number (its digits) is on WhatsApp.
    CheckNumber(String),
    /// The account behind a username (without the `@`).
    FindUsername(String),
    /// Schedules a call in a chat: a call link, sent as the event WhatsApp's scheduled calls are.
    Schedule {
        chat: ChatId,
        title: String,
        /// Unix seconds.
        at: i64,
        video: bool,
    },
}

/// What the session answers.
#[derive(Debug)]
pub enum CallsEvent {
    /// The history changed: read it again.
    Changed,
    /// A link made by [`CallsCommand::CreateLink`], or why there is none.
    Link(Result<String, String>),
    /// The chat of a checked number, `None` when it is not on WhatsApp.
    Number {
        digits: String,
        result: Result<Option<ChatId>, String>,
    },
    /// The chat of a username, `None` when nobody has it.
    Username {
        name: String,
        result: Result<Option<ChatId>, String>,
    },
    /// A scheduled call was sent, or why not.
    Scheduled(Result<(), String>),
}

/// The right side of the section.
#[derive(Debug, Default)]
pub enum Panel {
    /// "Calls and video calls" and the four actions.
    #[default]
    Home,
    Start(StartForm),
    Link(LinkForm),
    Dial(DialForm),
    Schedule(ScheduleForm),
    /// A person's or group's calls.
    Info(ChatId),
}

/// Picking people for a call.
#[derive(Debug, Default)]
pub struct StartForm {
    pub search: String,
    /// In the order they were picked.
    pub chosen: Vec<ChatId>,
}

impl StartForm {
    pub fn toggle(&mut self, chat: &str) {
        if let Some(at) = self.chosen.iter().position(|c| c == chat) {
            self.chosen.remove(at);
        } else if self.chosen.len() < MOST_PEOPLE {
            self.chosen.push(chat.to_owned());
        }
    }
}

/// Something asked of the session and its answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Asked<T> {
    #[default]
    Idle,
    Waiting,
    Done(T),
    Failed(String),
}

/// A new call link.
#[derive(Debug, Default)]
pub struct LinkForm {
    pub video: bool,
    pub link: Asked<String>,
    /// Picking the chat to send it to.
    pub sharing: bool,
    pub search: String,
}

/// Calling a number.
#[derive(Debug, Default)]
pub struct DialForm {
    pub typed: String,
    /// The digits last checked and what came back.
    pub checked: Option<(String, Asked<Option<ChatId>>)>,
    /// Call once the check says yes: with video when `true`.
    pub call_after: Option<bool>,
}

impl DialForm {
    /// What is known of the number now typed.
    pub fn state(&self) -> Asked<Option<ChatId>> {
        let digits = digits_of(&self.typed);
        match &self.checked {
            Some((checked, state)) if *checked == digits => state.clone(),
            _ => Asked::Idle,
        }
    }
}

/// Scheduling a call.
#[derive(Debug)]
pub struct ScheduleForm {
    pub chat: Option<ChatId>,
    pub search: String,
    pub title: String,
    /// Days from today.
    pub day: i64,
    /// Minutes since midnight.
    pub minutes: u32,
    pub time_typed: String,
    pub video: bool,
    pub sent: Asked<()>,
}

impl Default for ScheduleForm {
    fn default() -> Self {
        let (day, minutes) = next_slot(Local::now().naive_local());
        Self {
            chat: None,
            search: String::new(),
            title: String::new(),
            day,
            minutes,
            time_typed: time_text(minutes),
            video: false,
            sent: Asked::Idle,
        }
    }
}

impl ScheduleForm {
    /// Unix seconds of the chosen day and time.
    pub fn at(&self) -> Option<i64> {
        slot_time(Local::now().date_naive(), self.day, self.minutes)
    }

    /// Ready to send: a chat, a title, a time ahead.
    pub fn ready(&self) -> bool {
        self.chat.is_some()
            && !self.title.trim().is_empty()
            && self.at().is_some_and(|at| at > paths::now_secs())
            && self.sent != Asked::Waiting
    }
}

/// The section's state between frames.
#[derive(Debug, Default)]
pub struct CallsState {
    /// The history was read since it last changed.
    loaded: bool,
    /// Newest first.
    pub history: Vec<CallRecord>,
    /// Missed calls not shown yet: the rail's count.
    pub unseen: u32,
    pub search: String,
    pub panel: Panel,
    /// Every favorite shown, not only the first few.
    pub all_favorites: bool,
    /// A username looked up from the search, and its answer.
    pub username: Option<(String, Asked<Option<ChatId>>)>,
    /// The history row whose menu the demo shows open (its newest call's id).
    pub demo_menu: Option<String>,
    /// The demo's made-up answers, applied once the frame's panels are drawn.
    demo_answers: Vec<CallsEvent>,
}

/// Reads the history when it changed.
pub fn refresh(app: &mut App) {
    if app.calls.loaded {
        return;
    }
    app.calls.loaded = true;
    match app.db.call_history(HISTORY) {
        Ok(history) => {
            app.calls.unseen = history.iter().filter(|c| c.unseen()).count() as u32;
            app.calls.history = history;
        }
        Err(error) => paths::debug_log(&format!("calls: history not read: {error:#}")),
    }
}

/// The history changed: read it again before the next frame draws it.
pub fn changed(app: &mut App) {
    app.calls.loaded = false;
}

/// The Calls section is shown: its missed calls are seen.
pub fn seen(app: &mut App) {
    if app.calls.unseen == 0 {
        return;
    }
    match app.db.write(|b| b.mark_calls_seen()) {
        Ok(_) => changed(app),
        Err(error) => paths::debug_log(&format!("calls: not marked seen: {error:#}")),
    }
    app.calls.unseen = 0;
}

/// Takes calls out of the history (on this computer only: WhatsApp has no way to say so).
pub fn delete(app: &mut App, ids: &[String]) {
    if let Err(error) = app.db.write(|b| b.delete_calls(ids)) {
        paths::debug_log(&format!("calls: not deleted: {error:#}"));
    }
    if let Panel::Info(chat) = &app.calls.panel
        && !app
            .calls
            .history
            .iter()
            .any(|c| c.chat == *chat && !ids.contains(&c.id))
    {
        app.calls.panel = Panel::Home;
    }
    changed(app);
}

/// Places a call to a person or a group, showing the call card at once.
pub fn place(app: &mut App, chat: &str, video: bool) {
    if app.call.is_some() {
        app.notify(t!("You are on a call"));
        return;
    }
    let group = ChatKind::of(chat) == ChatKind::Group;
    let video = video && cfg!(windows);
    app.send(Command::Call(CallCommand::Start {
        chat: chat.to_owned(),
        group,
        video,
    }));
    let mut call = CallView::new(String::new(), chat.to_owned(), group, CallPhase::Calling);
    call.video = video;
    app.call = Some(call);
}

/// Places one call to several people (one person: a plain call).
pub fn place_people(app: &mut App, people: &[ChatId], video: bool) {
    match people {
        [] => {}
        [one] => place(app, one, video),
        _ => {
            if app.call.is_some() {
                app.notify(t!("You are on a call"));
                return;
            }
            let video = video && cfg!(windows);
            app.send(Command::Call(CallCommand::StartWith {
                people: people.to_vec(),
                video,
            }));
            let mut call =
                CallView::new(String::new(), people[0].clone(), true, CallPhase::Calling);
            call.video = video;
            app.call = Some(call);
        }
    }
}

/// Applies an answer from the session.
pub fn event(app: &mut App, event: CallsEvent) {
    match event {
        CallsEvent::Changed => changed(app),
        CallsEvent::Link(result) => {
            if let Panel::Link(form) = &mut app.calls.panel {
                form.link = match result {
                    Ok(url) => Asked::Done(url),
                    Err(error) => Asked::Failed(error),
                };
            }
        }
        CallsEvent::Number { digits, result } => {
            let mut call = None;
            if let Panel::Dial(form) = &mut app.calls.panel
                && form
                    .checked
                    .as_ref()
                    .is_some_and(|(checked, _)| *checked == digits)
            {
                let state = match result {
                    Ok(found) => {
                        if let (Some(chat), Some(video)) = (&found, form.call_after) {
                            call = Some((chat.clone(), video));
                        }
                        Asked::Done(found)
                    }
                    Err(error) => Asked::Failed(error),
                };
                form.checked = Some((digits, state));
                form.call_after = None;
            }
            if let Some((chat, video)) = call {
                place(app, &chat, video);
            }
        }
        CallsEvent::Username { name, result } => {
            if let Some((asked, state)) = &mut app.calls.username
                && *asked == name
            {
                *state = match result {
                    Ok(found) => Asked::Done(found),
                    Err(error) => Asked::Failed(error),
                };
            }
        }
        CallsEvent::Scheduled(result) => {
            let done = result.is_ok();
            if let Panel::Schedule(form) = &mut app.calls.panel {
                form.sent = match result {
                    Ok(()) => Asked::Done(()),
                    Err(error) => Asked::Failed(error),
                };
            }
            if done {
                app.notify(t!("Call scheduled"));
            }
        }
    }
}

/// Applies the demo's answers (see [`ask`]).
pub fn flush_demo(app: &mut App) {
    for answer in std::mem::take(&mut app.calls.demo_answers) {
        event(app, answer);
    }
}

/// Asks the session; the demo answers with made-up results after the frame's panels are drawn.
pub fn ask(app: &mut App, command: CallsCommand) {
    if !app.demo {
        app.send(Command::Calls(command));
        return;
    }
    let answer = match command {
        CallsCommand::CreateLink { video } => CallsEvent::Link(Ok(format!(
            "https://call.whatsapp.com/{}/D3moL1nkCh1gosapp0",
            if video { "video" } else { "voice" }
        ))),
        CallsCommand::CheckNumber(digits) => CallsEvent::Number {
            result: Ok(Some(format!("{digits}@s.whatsapp.net"))),
            digits,
        },
        CallsCommand::FindUsername(name) => CallsEvent::Username {
            name,
            result: Ok(None),
        },
        CallsCommand::Schedule { .. } => CallsEvent::Scheduled(Ok(())),
    };
    app.calls.demo_answers.push(answer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(chat: &str, from_me: bool, outcome: Outcome, ts: i64) -> CallRecord {
        CallRecord {
            id: format!("{chat}-{ts}"),
            chat: chat.to_owned(),
            from_me,
            video: false,
            outcome,
            ts,
            duration: 0,
            link: false,
            synced: false,
            seen: false,
        }
    }

    #[test]
    fn missed_calls_are_incoming_ones_not_answered() {
        assert!(call("a", false, Outcome::Missed, 0).missed());
        assert!(call("a", false, Outcome::Declined, 0).missed());
        assert!(!call("a", false, Outcome::Elsewhere, 0).missed());
        assert!(!call("a", false, Outcome::Answered, 0).missed());
        assert!(!call("a", true, Outcome::NoAnswer, 0).missed());
        assert!(!call("a", true, Outcome::Declined, 0).missed());
        for code in 0..8 {
            assert_eq!(Outcome::from_code(code).code(), code);
        }
    }

    #[test]
    fn runs_of_the_same_call_fold_into_one_row() {
        let now = Local::now().timestamp();
        let history = vec![
            call("ana", false, Outcome::Missed, now - 60),
            call("ana", false, Outcome::Missed, now - 120),
            call("ana", false, Outcome::Answered, now - 180),
            call("leo", true, Outcome::Answered, now - 240),
            call("ana", false, Outcome::Missed, now - 300),
        ];
        assert_eq!(rows(&history), vec![(0, 2), (2, 1), (3, 1), (4, 1)]);
    }

    #[test]
    fn numbers_and_usernames_in_searches() {
        assert_eq!(digits_of("+54 9 11 5555-0123"), "5491155550123");
        assert!(dialable("5491155550123"));
        assert!(!dialable("1234567"));
        assert!(!dialable("05491155550123"));
        assert!(looks_like_number("+54 9 11 5555"));
        assert!(!looks_like_number("Ana 5555"));
        assert!(!looks_like_number("123"));
        assert_eq!(username_of("@ana.perez"), Some("ana.perez"));
        assert_eq!(username_of("ana"), None);
        assert_eq!(username_of("@a b"), None);
    }

    #[test]
    fn times_typed_and_slots() {
        assert_eq!(parse_time("18:30"), Some(18 * 60 + 30));
        assert_eq!(parse_time("9:05"), Some(9 * 60 + 5));
        assert_eq!(parse_time("1830"), Some(18 * 60 + 30));
        assert_eq!(parse_time("7"), Some(7 * 60));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("ab"), None);
        assert_eq!(time_text(18 * 60 + 5), "18:05");
        let at = |h, m| {
            NaiveDate::from_ymd_opt(2026, 12, 13)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap()
        };
        assert_eq!(next_slot(at(10, 0)), (0, 10 * 60 + 30));
        assert_eq!(next_slot(at(10, 20)), (0, 11 * 60));
        assert_eq!(next_slot(at(23, 50)), (1, 30));
        assert_eq!(next_slot(at(23, 40)), (1, 0));
    }
}
