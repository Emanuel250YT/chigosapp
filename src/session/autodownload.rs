//! Photos and stickers kept on disk without being opened, like the phone keeps them: each one
//! downloads in the background as it arrives, in every chat, and a pass a while after connecting
//! fetches those of the last month that are not on disk yet, newest first. Both go through one
//! small queue that runs two downloads at a time, into the files `Ingest::download` uses, so a
//! chat opened later shows them at once (the window looks on disk, see
//! `crate::session::downloaded_file`).
//!
//! These downloads only use WhatsApp's CDN: when it no longer has a file they give up on it and
//! never ask the phone to upload it again (`reupload`). Nothing here deletes a file, and
//! view-once media is never downloaded. The debug log gets one line of counts per pass: no
//! chats, numbers, ids or text.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot};
use whatsapp_rust::prelude::*;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::RawRow;
use crate::paths;
use crate::session::Ingest;
use crate::session::reupload::{Expired, Recovery};

/// Downloads running at once, live and background together.
pub(super) const AT_ONCE: usize = 2;
/// Jobs waiting in the queue. A live photo that finds it full is left for the next pass.
const QUEUED: usize = 64;
/// How far back the pass looks.
const WINDOW: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long after connecting the pass starts: history sync and the search fill-in go first.
const START_AFTER: Duration = Duration::from_secs(120);
/// A pass that ended is not repeated by a reconnection sooner than this.
const PASS_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Stored messages read (and decoded) at a time while looking for photos and stickers.
const CHUNK: usize = 500;
/// Failed downloads in a row that pause the pass…
const FAILURES_BEFORE_PAUSE: usize = 8;
/// …for this long…
const PAUSE: Duration = Duration::from_secs(120);
/// …and pauses after which it gives up until the next one.
const PAUSES: usize = 3;

/// What background downloads do when the CDN no longer has a file: never ask the phone.
pub(super) const RECOVERY: Recovery = Recovery::CdnOnly;

/// When the last pass ended, across connections.
static LAST_PASS: Mutex<Option<Instant>> = Mutex::new(None);

/// What is kept on disk without being opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Photo,
    Sticker,
}

/// Whether a stored message (as `Db::raw` gives it) is a photo or a sticker to keep on disk.
/// View-once media never is. Vector (Lottie) stickers are kept too: a frame of theirs is their
/// preview (see `crate::session::sticker_preview_png`).
pub fn kind_of(raw: &wa::Message) -> Option<Kind> {
    if raw.is_view_once() {
        return None;
    }
    let base = raw.get_base_message();
    if base.image_message.is_set() {
        return Some(Kind::Photo);
    }
    // The same order as `Ingest::download`: what it would fetch first is what this is.
    if base.video_message.is_set() || base.audio_message.is_set() {
        return None;
    }
    base.sticker_message.as_option().map(|_| Kind::Sticker)
}

/// A photo or sticker for the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub chat: String,
    pub id: String,
    pub ts: i64,
    pub kind: Kind,
}

/// What a pass picks from stored messages.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Picked {
    /// To download, newest first.
    pub queue: Vec<Candidate>,
    /// Photos and stickers already on disk.
    pub on_disk: usize,
}

/// The photos and stickers among `rows` sent at `since` or later and not on disk yet (`on_disk`
/// is asked with their chat, id and kind), newest first.
pub fn pick(rows: Vec<RawRow>, since: i64, on_disk: impl Fn(&str, &str, Kind) -> bool) -> Picked {
    let mut picked = Picked::default();
    for RawRow { chat, id, ts, raw } in rows {
        if ts < since {
            continue;
        }
        let Some(kind) = wa::Message::decode_from_slice(&raw)
            .ok()
            .as_ref()
            .and_then(kind_of)
        else {
            continue;
        };
        if on_disk(&chat, &id, kind) {
            picked.on_disk += 1;
        } else {
            picked.queue.push(Candidate { chat, id, ts, kind });
        }
    }
    picked.queue.sort_by_key(|c| std::cmp::Reverse(c.ts));
    picked
}

/// Whether a pass is due, the last one having ended at `last`.
pub fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= PASS_EVERY)
}

/// How one download went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Downloaded,
    /// On disk already (the window or the other worker got it first).
    OnDisk,
    /// The CDN no longer has it; the phone is not asked.
    Expired,
    /// Over the size limits for pictures from others: not decoded, not kept.
    TooBig,
    Failed,
    /// No longer something to keep (deleted, or not a photo or sticker any more).
    Skipped,
}

/// One download for the queue, answered on `done` when someone waits for it (the pass).
#[derive(Debug)]
pub struct Job {
    chat: String,
    id: String,
    kind: Kind,
    done: Option<oneshot::Sender<Outcome>>,
}

/// The queue's receiving end, shared by the workers.
pub(super) type Jobs = Arc<tokio::sync::Mutex<mpsc::Receiver<Job>>>;

/// A connection's background downloads: the queue, the pass, and the turns that keep two
/// downloads of one message from running at once.
pub(super) struct Downloads {
    jobs: mpsc::Sender<Job>,
    turns: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    pass: Mutex<Option<tokio::task::AbortHandle>>,
}

impl Downloads {
    pub fn new() -> (Self, Jobs) {
        let (jobs, queue) = mpsc::channel(QUEUED);
        let downloads = Self {
            jobs,
            turns: Mutex::default(),
            pass: Mutex::default(),
        };
        (downloads, Arc::new(tokio::sync::Mutex::new(queue)))
    }

    /// Queues a photo or sticker that just arrived. A full queue drops it: the next pass
    /// fetches it.
    pub fn queue(&self, chat: &str, id: &str, kind: Kind) {
        let _ = self.jobs.try_send(Job {
            chat: chat.to_owned(),
            id: id.to_owned(),
            kind,
            done: None,
        });
    }

    /// Waits until no other download of this message runs, and holds the turn until dropped.
    pub async fn turn(&self, chat: &str, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let key = format!("{chat}\n{id}");
        let lock = {
            let mut turns = self.turns.lock().unwrap_or_else(|p| p.into_inner());
            turns.retain(|_, turn| turn.strong_count() > 0);
            match turns.get(&key).and_then(Weak::upgrade) {
                Some(lock) => lock,
                None => {
                    let lock = Arc::new(tokio::sync::Mutex::new(()));
                    turns.insert(key, Arc::downgrade(&lock));
                    lock
                }
            }
        };
        lock.lock_owned().await
    }

    /// Stops this connection's pass (the connection ended).
    pub fn stop(&self) {
        let pass = self.pass.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(pass) = pass {
            pass.abort();
        }
    }
}

/// Starts the pass over the last month's photos and stickers, unless one runs or one ended
/// recently.
pub(super) fn start_backfill(ingest: &Arc<Ingest>, client: &Arc<Client>) {
    let mut pass = ingest
        .downloads
        .pass
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if pass.as_ref().is_some_and(|running| !running.is_finished()) {
        return;
    }
    let last = *LAST_PASS.lock().unwrap_or_else(|p| p.into_inner());
    if !due(last, Instant::now()) {
        return;
    }
    let task = tokio::spawn(backfill(Arc::clone(ingest), Arc::clone(client)));
    *pass = Some(task.abort_handle());
}

/// One worker: takes jobs off the queue until the connection ends.
pub(super) async fn work(ingest: Arc<Ingest>, client: Arc<Client>, jobs: Jobs) {
    loop {
        let job = jobs.lock().await.recv().await;
        let Some(job) = job else {
            return;
        };
        let outcome = ingest.keep(&client, &job).await;
        if let Some(done) = job.done {
            let _ = done.send(outcome);
        }
    }
}

impl Ingest {
    /// Downloads one queued photo or sticker, never asking the phone (see [`RECOVERY`]).
    async fn keep(&self, client: &Client, job: &Job) -> Outcome {
        // Settings > Chats > Media auto-download; what the window asks for still downloads.
        let wanted = crate::settings::with(|s| match job.kind {
            Kind::Photo => s.download_photos,
            Kind::Sticker => s.download_stickers,
        });
        if job.done.is_none() && !wanted {
            return Outcome::Skipped;
        }
        if crate::session::stored_picture(&job.chat, &job.id, job.kind == Kind::Sticker).is_some() {
            return Outcome::OnDisk;
        }
        // A photo that came again in HD: the copy goes in its place, also on screen.
        let copied = self.db.copied(&job.chat, &job.id).ok().flatten();
        match self.db.raw(&job.chat, &job.id) {
            Ok(Some(raw)) if kind_of(&raw) == Some(job.kind) => {}
            Ok(_) => return Outcome::Skipped,
            Err(_) => return Outcome::Failed,
        }
        match self
            .download_with(client, &job.chat, &job.id, RECOVERY)
            .await
        {
            Ok(path) => {
                if let Some(id) = copied {
                    self.out.send(crate::session::Event::Media {
                        chat: job.chat.clone(),
                        id,
                        result: Ok(path),
                    });
                }
                Outcome::Downloaded
            }
            Err(error) if error.is::<Expired>() => Outcome::Expired,
            Err(error) if error.is::<crate::playback::picture::TooBig>() => Outcome::TooBig,
            Err(_) => Outcome::Failed,
        }
    }
}

/// What a pass did, for its log line.
#[derive(Debug, Default)]
struct Tally {
    looked: usize,
    downloaded: usize,
    on_disk: usize,
    expired: usize,
    too_big: usize,
    failed: usize,
    skipped: usize,
    failed_in_a_row: usize,
    pauses: usize,
    gave_up: bool,
}

/// What the pass does after one of its downloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Go,
    /// Waits [`PAUSE`] before the next one.
    Pause,
    GiveUp,
}

impl Tally {
    /// Counts one outcome and says what comes next: failures in a row pause the pass, and
    /// after [`PAUSES`] pauses it gives up.
    fn count(&mut self, outcome: Outcome) -> Next {
        match outcome {
            Outcome::Downloaded => self.downloaded += 1,
            Outcome::OnDisk => self.on_disk += 1,
            Outcome::Expired => self.expired += 1,
            Outcome::TooBig => self.too_big += 1,
            Outcome::Failed => self.failed += 1,
            Outcome::Skipped => self.skipped += 1,
        }
        if outcome != Outcome::Failed {
            self.failed_in_a_row = 0;
            return Next::Go;
        }
        self.failed_in_a_row += 1;
        if self.failed_in_a_row < FAILURES_BEFORE_PAUSE {
            return Next::Go;
        }
        self.failed_in_a_row = 0;
        if self.pauses >= PAUSES {
            return Next::GiveUp;
        }
        self.pauses += 1;
        Next::Pause
    }

    fn line(&self) -> String {
        format!(
            "media: background pass over the last month's photos and stickers: {} to fetch, \
             {} downloaded, {} on disk, {} expired (not asked from the phone), {} too big, \
             {} failed, {} skipped, {} pauses{}",
            self.looked,
            self.downloaded,
            self.on_disk,
            self.expired,
            self.too_big,
            self.failed,
            self.skipped,
            self.pauses,
            if self.gave_up { ", gave up" } else { "" }
        )
    }
}

/// Why a pass stopped before the end.
enum Stop {
    /// The connection ended: the next one starts over.
    Disconnected,
    /// Too many failures: given up until the next pass is due.
    GaveUp,
}

/// The pass over the last month's photos and stickers.
async fn backfill(ingest: Arc<Ingest>, client: Arc<Client>) {
    tokio::time::sleep(START_AFTER).await;
    let since = paths::now_secs() - WINDOW.as_secs() as i64;
    let db = Arc::clone(&ingest.db);
    let rows = match tokio::task::spawn_blocking(move || db.rows_since(since)).await {
        Ok(Ok(rows)) => rows,
        _ => {
            paths::debug_log("media: background pass could not read the store");
            return;
        }
    };
    let mut tally = Tally::default();
    let stopped = feed(&ingest, &client, &rows, since, &mut tally).await;
    if matches!(stopped, Err(Stop::Disconnected)) {
        return;
    }
    tally.gave_up = matches!(stopped, Err(Stop::GaveUp));
    if tally.looked + tally.on_disk > 0 {
        paths::debug_log(&tally.line());
    }
    *LAST_PASS.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
}

/// Picks the pass's photos and stickers chunk by chunk and feeds them to the queue, keeping
/// at most [`AT_ONCE`] of its own in it so live ones never wait long.
async fn feed(
    ingest: &Arc<Ingest>,
    client: &Client,
    rows: &[i64],
    since: i64,
    tally: &mut Tally,
) -> Result<(), Stop> {
    let mut waiting: VecDeque<oneshot::Receiver<Outcome>> = VecDeque::new();
    for chunk in rows.chunks(CHUNK) {
        let db = Arc::clone(&ingest.db);
        let chunk = chunk.to_vec();
        let picked = tokio::task::spawn_blocking(move || {
            db.rows_raw(&chunk).map(|rows| {
                pick(rows, since, |chat, id, kind| {
                    crate::session::stored_picture(chat, id, kind == Kind::Sticker).is_some()
                })
            })
        })
        .await;
        let Ok(Ok(picked)) = picked else {
            return Err(Stop::Disconnected);
        };
        tally.on_disk += picked.on_disk;
        tally.looked += picked.queue.len();
        for candidate in picked.queue {
            while waiting.len() >= AT_ONCE {
                settle(&mut waiting, tally).await?;
            }
            if !client.is_socket_connected() {
                return Err(Stop::Disconnected);
            }
            let (done, outcome) = oneshot::channel();
            let job = Job {
                chat: candidate.chat,
                id: candidate.id,
                kind: candidate.kind,
                done: Some(done),
            };
            if ingest.downloads.jobs.send(job).await.is_err() {
                return Err(Stop::Disconnected);
            }
            waiting.push_back(outcome);
        }
    }
    while !waiting.is_empty() {
        settle(&mut waiting, tally).await?;
    }
    Ok(())
}

/// Waits for the oldest of the pass's jobs, counts it, and pauses or gives up after failures
/// in a row.
async fn settle(
    waiting: &mut VecDeque<oneshot::Receiver<Outcome>>,
    tally: &mut Tally,
) -> Result<(), Stop> {
    let Some(next) = waiting.pop_front() else {
        return Ok(());
    };
    // The workers stopped (the connection ended).
    let outcome = next.await.map_err(|_| Stop::Disconnected)?;
    match tally.count(outcome) {
        Next::Go => Ok(()),
        Next::Pause => {
            tokio::time::sleep(PAUSE).await;
            Ok(())
        }
        Next::GiveUp => Err(Stop::GaveUp),
    }
}

#[cfg(test)]
mod tests {
    use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};

    use super::*;

    const DAY: i64 = 24 * 60 * 60;
    const NOW: i64 = 1_790_000_000;

    fn photo() -> wa::Message {
        let mut image = wa::message::ImageMessage::default();
        image.media_key = Some(vec![1; 32]);
        image.direct_path = Some("/v/t62/photo.enc".into());
        let mut message = wa::Message::default();
        message.image_message = MessageField::some(image);
        message
    }

    fn sticker(lottie: bool) -> wa::Message {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.media_key = Some(vec![1; 32]);
        sticker.mimetype = Some("image/webp".into());
        if lottie {
            sticker.is_lottie = Some(true);
            sticker.mimetype = Some("application/was".into());
        }
        let mut message = wa::Message::default();
        message.sticker_message = MessageField::some(sticker);
        message
    }

    fn video() -> wa::Message {
        let mut message = wa::Message::default();
        message.video_message = MessageField::some(Default::default());
        message
    }

    fn voice() -> wa::Message {
        let mut audio = wa::message::AudioMessage::default();
        audio.ptt = Some(true);
        let mut message = wa::Message::default();
        message.audio_message = MessageField::some(audio);
        message
    }

    fn document() -> wa::Message {
        let mut message = wa::Message::default();
        message.document_message = MessageField::some(Default::default());
        message
    }

    fn row(id: &str, ts: i64, message: &wa::Message) -> RawRow {
        RawRow {
            chat: "5491111111111@s.whatsapp.net".to_owned(),
            id: id.to_owned(),
            ts,
            raw: message.encode_to_vec(),
        }
    }

    #[test]
    fn only_photos_and_stickers_are_kept_and_never_view_once_ones() {
        assert_eq!(kind_of(&photo()), Some(Kind::Photo));
        assert_eq!(kind_of(&sticker(false)), Some(Kind::Sticker));
        // Vector stickers keep a frame as their preview.
        assert_eq!(kind_of(&sticker(true)), Some(Kind::Sticker));
        assert_eq!(kind_of(&video()), None);
        assert_eq!(kind_of(&voice()), None);
        assert_eq!(kind_of(&document()), None);
        assert_eq!(kind_of(&wa::Message::text("hola")), None);
        // View-once photos: flagged, wrapped, or what the store keeps of them.
        let mut flagged = photo();
        if let Some(image) = flagged.image_message.as_option_mut() {
            image.view_once = Some(true);
        }
        assert_eq!(kind_of(&flagged), None);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(photo());
        let mut wrapped = wa::Message::default();
        wrapped.view_once_message_v2 = MessageField::some(wrapper);
        assert_eq!(kind_of(&wrapped), None);
        assert_eq!(kind_of(&crate::view_once::storable(&wrapped)), None);
        assert_eq!(kind_of(&crate::view_once::stub()), None);
    }

    #[test]
    fn the_pass_picks_the_last_month_not_on_disk_newest_first() {
        let since = NOW - 30 * DAY;
        let mut flagged = photo();
        if let Some(image) = flagged.image_message.as_option_mut() {
            image.view_once = Some(true);
        }
        let rows = vec![
            row("OLDPHOTO", NOW - 31 * DAY, &photo()),
            row("EDGE", since, &sticker(false)),
            row("PHOTO", NOW - 2 * DAY, &photo()),
            row("NEWEST", NOW - 60, &photo()),
            row("STICKER", NOW - DAY, &sticker(false)),
            row("ONDISK", NOW - 3 * DAY, &photo()),
            row("VIEWONCE", NOW - 3600, &flagged),
            row("STUB", NOW - 3600, &crate::view_once::stub()),
            row("VIDEO", NOW - 3600, &video()),
            row("VOICE", NOW - 3600, &voice()),
            row("DOC", NOW - 3600, &document()),
            row("LOTTIE", NOW - 3600, &sticker(true)),
            RawRow {
                chat: "chat".into(),
                id: "BROKEN".into(),
                ts: NOW,
                raw: vec![0xFF, 0xFF, 0xFF],
            },
        ];
        let picked = pick(rows, since, |_, id, _| id == "ONDISK");
        let ids: Vec<(&str, Kind)> = picked
            .queue
            .iter()
            .map(|c| (c.id.as_str(), c.kind))
            .collect();
        assert_eq!(
            ids,
            [
                ("NEWEST", Kind::Photo),
                ("LOTTIE", Kind::Sticker),
                ("STICKER", Kind::Sticker),
                ("PHOTO", Kind::Photo),
                ("EDGE", Kind::Sticker),
            ]
        );
        assert_eq!(picked.on_disk, 1);
    }

    #[test]
    fn a_pass_is_not_repeated_soon() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now));
        assert!(!due(Some(now), now + Duration::from_secs(60 * 60)));
        assert!(due(Some(now), now + PASS_EVERY));
    }

    #[test]
    fn background_downloads_never_ask_the_phone() {
        // Every job, live or from the pass, downloads with this; `download_stored` gives up
        // with `Expired` for it before `renew` (the request to the phone) could run.
        assert_eq!(RECOVERY, Recovery::CdnOnly);
        assert!(!RECOVERY.asks_phone());
    }

    #[test]
    fn failures_in_a_row_pause_the_pass_and_then_end_it() {
        let mut tally = Tally::default();
        for _ in 0..FAILURES_BEFORE_PAUSE - 1 {
            assert_eq!(tally.count(Outcome::Failed), Next::Go);
        }
        // Anything else breaks the run: expired or oversized files are an answer, not trouble.
        assert_eq!(tally.count(Outcome::Expired), Next::Go);
        assert_eq!(tally.count(Outcome::TooBig), Next::Go);
        let mut next = Vec::new();
        for _ in 0..(PAUSES + 1) * FAILURES_BEFORE_PAUSE {
            next.push(tally.count(Outcome::Failed));
        }
        let pauses = next.iter().filter(|n| **n == Next::Pause).count();
        assert_eq!(pauses, PAUSES);
        assert_eq!(next.last(), Some(&Next::GiveUp));
        assert_eq!(next[FAILURES_BEFORE_PAUSE - 1], Next::Pause);
        // The log line has counts only.
        let line = tally.line();
        assert!(line.contains(&format!(
            "{} failed",
            FAILURES_BEFORE_PAUSE - 1 + (PAUSES + 1) * FAILURES_BEFORE_PAUSE
        )));
        assert!(line.contains("1 expired"));
        assert!(line.contains("1 too big"));
        assert!(!line.contains('@'));
    }

    #[tokio::test]
    async fn a_queue_that_went_away_ends_the_pass() {
        let (done, outcome) = oneshot::channel::<Outcome>();
        drop(done);
        let mut waiting = VecDeque::from([outcome]);
        assert!(matches!(
            settle(&mut waiting, &mut Tally::default()).await,
            Err(Stop::Disconnected)
        ));
    }

    #[tokio::test]
    async fn one_download_of_a_message_at_a_time() {
        let (downloads, _jobs) = Downloads::new();
        let first = downloads.turn("chat", "A").await;
        // Another message is not held up.
        let other = downloads.turn("chat", "B").await;
        drop(other);
        let waiting = tokio::time::timeout(Duration::from_millis(50), downloads.turn("chat", "A"));
        assert!(waiting.await.is_err());
        drop(first);
        let again = tokio::time::timeout(Duration::from_millis(50), downloads.turn("chat", "A"));
        drop(again.await.expect("free once the first one ended"));
        // Finished turns leave nothing behind.
        let _held = downloads.turn("chat", "C").await;
        assert_eq!(downloads.turns.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_full_queue_drops_live_photos_quietly() {
        let (downloads, _jobs) = Downloads::new();
        for n in 0..QUEUED + 5 {
            downloads.queue("chat", &format!("ID{n}"), Kind::Photo);
        }
        assert_eq!(downloads.jobs.capacity(), 0);
    }
}
