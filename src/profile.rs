//! The contact and group info panel's state: what WhatsApp answered about the chat, and its
//! media, docs and links from the store, page by page and filtered by what is typed in each
//! tab. Also our own profile's settings and the full-size profile photo.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, TimeZone};

use crate::app::App;
use crate::db::{Db, SharedFilter};
use crate::model::{ChatId, ChatKind, Message, MyProfile, ProfileInfo, Shared};
use crate::paths;
use crate::session::{Command, ProfileEdit};

/// Items asked for at once; more come as a list scrolls.
pub const PAGE: usize = 60;
/// Pictures in the overview's strip.
const STRIP: usize = 4;
/// While old messages are being sorted, the lists refresh this often.
const REFRESH: Duration = Duration::from_millis(700);
/// Typing in a tab's search field settles this long before the store is asked.
const SETTLE: Duration = Duration::from_millis(220);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileTab {
    Overview,
    Media,
    Docs,
    Links,
}

impl ProfileTab {
    /// The tab's slot in [`ProfileView::lists`] and what it lists.
    pub fn list(self) -> Option<(usize, Shared)> {
        match self {
            ProfileTab::Overview => None,
            ProfileTab::Media => Some((0, Shared::Media)),
            ProfileTab::Docs => Some((1, Shared::Doc)),
            ProfileTab::Links => Some((2, Shared::Link)),
        }
    }
}

/// One tab's list: the items loaded so far for what is typed in its search field.
#[derive(Default)]
pub struct SharedList {
    pub items: Vec<Message>,
    /// What is typed in the tab's search field.
    pub typed: String,
    /// The folded filter the items are for.
    pub query: String,
    /// More (older) items exist.
    pub more: bool,
    /// A page is on its way.
    pub busy: bool,
    /// Asked for at least once.
    pub asked: bool,
    /// When the search field last changed, until it is asked for.
    changed: Option<Instant>,
    generation: u64,
}

impl SharedList {
    /// The search field changed: ask again once typing settles.
    pub fn edited(&mut self) {
        self.changed = Some(Instant::now());
    }

    /// Typing has not settled yet: the items are for what was typed before.
    pub fn settling(&self) -> bool {
        self.changed.is_some()
    }
}

enum Request {
    /// The count, the overview's newest pictures and who sent media.
    Overview,
    Page {
        kind: Shared,
        generation: u64,
        filter: SharedFilter,
        /// The last item shown (time, id), for a further page.
        after: Option<(i64, String)>,
        limit: usize,
    },
}

enum Reply {
    Overview {
        count: usize,
        strip: Vec<Message>,
        senders: Vec<(String, bool)>,
    },
    Page {
        kind: Shared,
        generation: u64,
        items: Vec<Message>,
        more: bool,
        append: bool,
    },
    /// More older messages were sorted, so the lists may have grown; `true` once all are.
    Sorted(bool),
}

/// The info panel beside the open chat.
pub struct ProfileView {
    pub chat: ChatId,
    pub tab: ProfileTab,
    /// `None` until WhatsApp answers (never, while offline).
    pub info: Option<ProfileInfo>,
    /// How many media, docs and links the chat holds.
    pub count: usize,
    /// The newest pictures, for the overview.
    pub strip: Vec<Message>,
    /// Media, docs and links (see [`ProfileTab::list`]).
    pub lists: [SharedList; 3],
    /// Who sent the chat's media (and whether it is us), to find media by sender.
    senders: Vec<(String, bool)>,
    /// The count and the strip are loaded.
    pub loaded: bool,
    /// Older messages are still being sorted: the lists can still grow.
    pub sorting: bool,
    requests: Option<Sender<Request>>,
    replies: Option<Receiver<Reply>>,
}

impl ProfileView {
    pub fn new(chat: ChatId) -> Self {
        Self {
            chat,
            tab: ProfileTab::Overview,
            info: None,
            count: 0,
            strip: Vec::new(),
            lists: Default::default(),
            senders: Vec::new(),
            loaded: false,
            sorting: false,
            requests: None,
            replies: None,
        }
    }

    /// Finds one of the listed messages (the viewer opens media from here too).
    pub fn message(&self, chat: &str, id: &str) -> Option<&Message> {
        if self.chat != chat {
            return None;
        }
        self.strip
            .iter()
            .chain(self.lists.iter().flat_map(|list| &list.items))
            .find(|m| m.id == id)
    }

    /// Takes deleted messages out of the strip and the lists.
    pub fn forget(&mut self, chat: &str, ids: &[String]) {
        if self.chat != chat {
            return;
        }
        self.strip.retain(|m| !ids.contains(&m.id));
        for list in &mut self.lists {
            list.items.retain(|m| !ids.contains(&m.id));
        }
    }

    fn ask(&self, request: Request) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    /// Asks for the first page of a list again (for what is typed now), at least as long as
    /// what it shows, so a refresh does not take away what was scrolled to.
    fn reload(&mut self, slot: usize, kind: Shared, filter: SharedFilter) {
        let list = &mut self.lists[slot];
        list.generation += 1;
        list.query = filter.text.clone();
        list.asked = true;
        list.busy = true;
        list.changed = None;
        let request = Request::Page {
            kind,
            generation: list.generation,
            filter,
            after: None,
            limit: list.items.len().max(PAGE),
        };
        self.ask(request);
    }
}

impl App {
    /// Opens a person's chat with their info beside it.
    pub fn show_contact(&mut self, ctx: &egui::Context, chat: &str) {
        self.open_chat(ctx, chat.to_owned());
        if self.open.as_deref() == Some(chat)
            && self.profile.as_ref().is_none_or(|p| p.chat != chat)
        {
            self.toggle_profile(ctx);
        }
    }

    /// Opens the info panel for the open chat (it takes the search panel's place), or closes
    /// it when it is already open.
    pub fn toggle_profile(&mut self, ctx: &egui::Context) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        if self.profile.as_ref().is_some_and(|p| p.chat == chat) {
            self.profile = None;
            return;
        }
        self.message_search = None;
        let mut view = ProfileView::new(chat.clone());
        let (requests, inbox) = channel();
        let (outbox, replies) = channel();
        let db = self.side_db();
        let worker_chat = chat.clone();
        // Demo chats are sorted as they are stored.
        let sort = !self.demo;
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("shared".into())
            .spawn(move || shelf_thread(&db, &worker_chat, sort, &inbox, &outbox, &ctx));
        if let Err(error) = spawned {
            paths::debug_log(&format!("profile: no thread: {error}"));
        }
        view.requests = Some(requests);
        view.replies = Some(replies);
        view.sorting = sort;
        view.ask(Request::Overview);
        if !self.demo {
            if matches!(ChatKind::of(&chat), ChatKind::Direct | ChatKind::Group) {
                self.send(Command::Profile(chat.clone()));
            }
            if ChatKind::of(&chat) == ChatKind::Direct {
                self.send(Command::Subscribe(chat));
            }
        }
        self.profile = Some(view);
    }

    /// Takes what the panel's thread answered, asks for the tab on screen, and filters once
    /// typing settles.
    pub fn poll_profile(&mut self, ctx: &egui::Context) {
        let Some(mut view) = self.profile.take() else {
            return;
        };
        let mut refresh = false;
        if let Some(replies) = &view.replies {
            loop {
                match replies.try_recv() {
                    Ok(Reply::Overview {
                        count,
                        strip,
                        senders,
                    }) => {
                        view.count = count;
                        view.strip = strip;
                        view.senders = senders;
                        view.loaded = true;
                    }
                    Ok(Reply::Page {
                        kind,
                        generation,
                        items,
                        more,
                        append,
                    }) => {
                        let Some(list) = view
                            .lists
                            .iter_mut()
                            .zip([Shared::Media, Shared::Doc, Shared::Link])
                            .find(|(_, k)| *k == kind)
                            .map(|(list, _)| list)
                        else {
                            continue;
                        };
                        if generation != list.generation {
                            continue;
                        }
                        if append {
                            let known: std::collections::HashSet<String> =
                                list.items.iter().map(|m| m.id.clone()).collect();
                            list.items
                                .extend(items.into_iter().filter(|m| !known.contains(&m.id)));
                        } else {
                            list.items = items;
                        }
                        list.more = more;
                        list.busy = false;
                    }
                    Ok(Reply::Sorted(done)) => {
                        if done {
                            view.sorting = false;
                        }
                        refresh = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        view.sorting = false;
                        break;
                    }
                }
            }
        }
        if refresh {
            view.ask(Request::Overview);
        }
        for tab in [ProfileTab::Media, ProfileTab::Docs, ProfileTab::Links] {
            let Some((slot, kind)) = tab.list() else {
                continue;
            };
            let list = &view.lists[slot];
            let settled = list
                .changed
                .is_some_and(|changed| changed.elapsed() >= SETTLE);
            let first_look = view.tab == tab && !list.asked;
            if settled || first_look || (refresh && list.asked) {
                let filter = self.filter_for(&view, kind, &list.typed);
                view.reload(slot, kind, filter);
            } else if let Some(changed) = list.changed {
                ctx.request_repaint_after(SETTLE.saturating_sub(changed.elapsed()));
            }
        }
        self.profile = Some(view);
    }

    /// Asks for a list's next page, when there is one and none is on its way.
    pub fn more_shared(&mut self, tab: ProfileTab) {
        let Some((slot, kind)) = tab.list() else {
            return;
        };
        let Some(mut view) = self.profile.take() else {
            return;
        };
        let list = &view.lists[slot];
        if list.more && !list.busy && list.changed.is_none() {
            let filter = self.filter_for(&view, kind, &list.typed);
            let after = list.items.last().map(|m| (m.ts, m.id.clone()));
            let generation = list.generation;
            view.lists[slot].busy = true;
            view.ask(Request::Page {
                kind,
                generation,
                filter,
                after,
                limit: PAGE,
            });
        }
        self.profile = Some(view);
    }

    /// What a tab's search field asks of the store: the text, and for media the senders whose
    /// name holds it.
    fn filter_for(&self, view: &ProfileView, kind: Shared, typed: &str) -> SharedFilter {
        let text = crate::search::query(typed);
        if text.is_empty() || kind != Shared::Media {
            return SharedFilter {
                text,
                ..Default::default()
            };
        }
        let holds = |name: &str| crate::search::fold(name).contains(&text);
        let mut senders = Vec::new();
        let mut mine =
            holds(t!("You")) || holds("You") || (!self.my_name.is_empty() && holds(&self.my_name));
        for (sender, from_me) in &view.senders {
            if *from_me || self.is_me(sender) {
                continue;
            }
            if holds(&self.person_name(sender)) {
                senders.push(sender.clone());
            }
        }
        mine &= view.senders.iter().any(|(_, from_me)| *from_me);
        SharedFilter {
            text,
            senders,
            mine,
        }
    }

    pub fn profile_arrived(&mut self, mut info: ProfileInfo) {
        // You first, then admins, then everyone by name, like the phone.
        info.members.sort_by_cached_key(|m| {
            (
                !self.is_me(&m.jid),
                !m.admin,
                self.person_name(&m.jid).to_lowercase(),
            )
        });
        if let Some(view) = self.profile.as_mut().filter(|view| view.chat == info.chat) {
            view.info = Some(info);
        }
    }
}

/// "This month", the month's name this year ("November"), or the month and year before
/// ("December 2025"): the headers of the media, docs and links lists.
pub fn month_label(ts: i64, today: NaiveDate) -> String {
    let Some(time) = Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let date = time.date_naive();
    if (date.year(), date.month()) == (today.year(), today.month()) {
        t!("This month").to_owned()
    } else if date.year() == today.year() {
        crate::i18n::month(date.month0()).to_owned()
    } else {
        crate::i18n::month_and_year(&date)
    }
}

/// The month a message belongs to, for grouping lists under [`month_label`]s.
pub fn month_of(ts: i64) -> Option<(i32, u32)> {
    let date = Local.timestamp_opt(ts, 0).single()?.date_naive();
    Some((date.year(), date.month()))
}

/// Our own profile's settings page, in place of the chat list.
#[derive(Default)]
pub struct MyProfileView {
    /// What WhatsApp answered; `None` while asking.
    pub info: Option<MyProfile>,
    /// The name being typed, while editing it.
    pub name: Option<String>,
    /// The About being typed, while editing it.
    pub about: Option<String>,
    /// What is being saved right now.
    pub saving: Option<&'static str>,
}

/// A profile photo shown full size over the window.
pub struct PhotoView {
    pub title: String,
    pub bytes: Arc<[u8]>,
}

/// The longest name and About WhatsApp takes.
pub const NAME_LIMIT: usize = 25;
pub const ABOUT_LIMIT: usize = 139;

impl App {
    pub fn open_my_profile(&mut self) {
        let mut view = MyProfileView::default();
        if self.demo {
            view.info = Some(MyProfile {
                name: self.my_name.clone(),
                about: Some("Hey there! I am using WhatsApp.".to_owned()),
                picture: None,
                loaded: true,
                error: None,
            });
        } else {
            self.send(Command::MyProfile);
        }
        self.my_profile = Some(view);
    }

    /// Saves a change to our profile; the answer comes back as [`App::profile_edited`].
    pub fn edit_my_profile(&mut self, edit: ProfileEdit) {
        let Some(view) = self.my_profile.as_mut() else {
            return;
        };
        view.saving = Some(edit.label());
        if self.demo {
            let info = view.info.get_or_insert_with(MyProfile::default);
            match &edit {
                ProfileEdit::Name(name) => {
                    info.name = name.trim().to_owned();
                    self.my_name = info.name.clone();
                }
                ProfileEdit::About(about) => info.about = Some(about.trim().to_owned()),
                ProfileEdit::Picture(_) | ProfileEdit::RemovePicture => {}
            }
            view.saving = None;
            return;
        }
        if let ProfileEdit::Name(name) = &edit {
            // Shown at once; WhatsApp rarely refuses a name.
            self.my_name = name.trim().to_owned();
        }
        self.send(Command::EditProfile(edit));
    }

    /// Picks a picture file for our profile photo.
    pub fn pick_my_picture(&mut self) {
        let picked: Option<PathBuf> = rfd::FileDialog::new()
            .set_title(t!("Profile photo"))
            .add_filter(
                t!("Pictures"),
                &["jpg", "jpeg", "png", "webp", "gif", "bmp"],
            )
            .pick_file();
        if let Some(path) = picked {
            self.edit_my_profile(ProfileEdit::Picture(path));
        }
    }

    pub fn my_profile_arrived(&mut self, mine: MyProfile) {
        if !mine.name.is_empty() {
            self.my_name = mine.name.clone();
        }
        if let Some(view) = self.my_profile.as_mut() {
            view.info = Some(mine);
        }
    }

    pub fn profile_edited(&mut self, what: &'static str, result: Result<(), String>) {
        if let Some(view) = self.my_profile.as_mut() {
            view.saving = None;
        }
        // `what` is a `ProfileEdit::label()` value, kept English (it is compared): each one maps
        // to its whole sentence.
        match result {
            Ok(()) => {
                let text = match what {
                    "Name" => t!("Name updated"),
                    "About" => t!("About updated"),
                    _ => t!("Profile photo updated"),
                };
                self.notice = Some((text.to_owned(), Instant::now()));
                // The chat list's small copy: ask for it again, even if there was none before.
                if what == "Profile photo"
                    && let Some(me) = self.me.clone()
                {
                    self.avatars.remove(&me);
                }
                // Read it back: the picture WhatsApp keeps, the About it took.
                if self.my_profile.is_some() {
                    self.send(Command::MyProfile);
                }
            }
            Err(error) => {
                let text = match what {
                    "Name" => t!("Name not changed: {error}", error = error),
                    "About" => t!("About not changed: {error}", error = error),
                    _ => t!("Profile photo not changed: {error}", error = error),
                };
                self.notice = Some((text, Instant::now()));
            }
        }
    }

    /// Shows a profile photo full size.
    pub fn show_photo(&mut self, title: &str, bytes: Arc<[u8]>) {
        self.photo = Some(PhotoView {
            title: title.to_owned(),
            bytes,
        });
    }
}

/// The panel's thread: makes the chat's older messages searchable, then answers the panel
/// while it sorts them into media, docs and links (when `sort`), newest first, saying every
/// [`REFRESH`] and at the end that the lists may have grown. Ends when the panel closes.
fn shelf_thread(
    db: &Db,
    chat: &str,
    sort: bool,
    inbox: &Receiver<Request>,
    outbox: &Sender<Reply>,
    ctx: &egui::Context,
) {
    let send = |reply: Reply| {
        let sent = outbox.send(reply).is_ok();
        ctx.request_repaint();
        sent
    };
    if let Err(error) = db.index_search(Some(chat)) {
        paths::debug_log(&format!("profile: search text: {error:#}"));
    }
    let started = Instant::now();
    let mut sorting = sort;
    let mut handed = Instant::now();
    let mut before = i64::MAX;
    let mut total = 0;
    loop {
        // Answer what is asked first: the panel waits on it.
        loop {
            let request = if sorting {
                match inbox.try_recv() {
                    Ok(request) => request,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            } else {
                match inbox.recv() {
                    Ok(request) => request,
                    Err(_) => return,
                }
            };
            if !send(serve(db, chat, request)) {
                return;
            }
        }
        match db.classify_shared_chunk(chat, before) {
            Ok((0, _)) => {
                sorting = false;
                if total > 0 {
                    paths::debug_log(&format!(
                        "profile: sorted {total} messages in {:?}",
                        started.elapsed()
                    ));
                }
                if !send(Reply::Sorted(true)) {
                    return;
                }
            }
            Ok((sorted, next)) => {
                total += sorted;
                before = next;
                if handed.elapsed() >= REFRESH {
                    handed = Instant::now();
                    if !send(Reply::Sorted(false)) {
                        return;
                    }
                }
            }
            Err(error) => {
                paths::debug_log(&format!("profile: {error:#}"));
                sorting = false;
                if !send(Reply::Sorted(true)) {
                    return;
                }
            }
        }
    }
}

fn serve(db: &Db, chat: &str, request: Request) -> Reply {
    let failed = |error: anyhow::Error| {
        paths::debug_log(&format!("profile: {error:#}"));
    };
    match request {
        Request::Overview => Reply::Overview {
            count: db.shared_count(chat).unwrap_or_else(|error| {
                failed(error);
                0
            }),
            strip: db
                .shared(chat, Shared::Media, STRIP)
                .unwrap_or_else(|error| {
                    failed(error);
                    Vec::new()
                }),
            senders: db
                .shared_senders(chat, Shared::Media)
                .unwrap_or_else(|error| {
                    failed(error);
                    Vec::new()
                }),
        },
        Request::Page {
            kind,
            generation,
            filter,
            after,
            limit,
        } => {
            let page = db.shared_page(
                chat,
                kind,
                &filter,
                after.as_ref().map(|(ts, id)| (*ts, id.as_str())),
                limit,
            );
            let items = page.unwrap_or_else(|error| {
                failed(error);
                Vec::new()
            });
            Reply::Page {
                kind,
                generation,
                more: items.len() == limit,
                items,
                append: after.is_some(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use chrono::{Local, NaiveDate, TimeZone};
    use whatsapp_rust::prelude::MessageBuilderExt;
    use whatsapp_rust::waproto::whatsapp as wa;

    use crate::db::{Db, SharedFilter, Stored};
    use crate::model::{Shared, Status};
    use crate::profile::{Reply, Request, month_label, shelf_thread};

    #[test]
    fn the_thread_sorts_while_it_answers_and_stops_when_the_panel_closes() {
        let db = Db::memory().unwrap();
        let chat = "1@s.whatsapp.net";
        db.write(|b| {
            for i in 0..5000 {
                let text = if i % 10 == 0 {
                    format!("link https://example.com/{i}")
                } else {
                    format!("text {i}")
                };
                let id = format!("M{i}");
                b.insert_message(&Stored {
                    chat,
                    id: &id,
                    sender: chat,
                    push_name: None,
                    from_me: false,
                    ts: i,
                    status: Status::None,
                    raw: Some(&wa::Message::text(&text)),
                    notice: None,
                })?;
            }
            Ok(())
        })
        .unwrap();
        db.lock_for_tests()
            .execute("UPDATE messages SET shared = NULL", [])
            .unwrap();
        let (requests, inbox) = channel();
        let (outbox, replies) = channel();
        let filter = SharedFilter {
            text: "example.com/4990".to_owned(),
            ..Default::default()
        };
        requests.send(Request::Overview).unwrap();
        // Asked again once everything is sorted (the panel does that on `Sorted`).
        let ctx = egui::Context::default();
        let worker = std::thread::spawn(move || {
            shelf_thread(&db, chat, true, &inbox, &outbox, &ctx);
        });
        let mut sorted = false;
        let mut first_count = None;
        while !sorted {
            match replies.recv().unwrap() {
                Reply::Overview { count, .. } => {
                    first_count.get_or_insert(count);
                }
                Reply::Sorted(done) => sorted = done,
                Reply::Page { .. } => {}
            }
        }
        assert_eq!(first_count, Some(0), "nothing sorted yet");
        requests.send(Request::Overview).unwrap();
        requests
            .send(Request::Page {
                kind: Shared::Link,
                generation: 7,
                filter,
                after: None,
                limit: 10,
            })
            .unwrap();
        let Reply::Overview { count, .. } = replies.recv().unwrap() else {
            panic!("overview first")
        };
        assert_eq!(count, 500, "all sorted at the end");
        let Reply::Page {
            generation, items, ..
        } = replies.recv().unwrap()
        else {
            panic!("a page")
        };
        assert_eq!(generation, 7);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "M4990");
        // A closed panel stops the thread.
        drop(requests);
        worker.join().unwrap();
    }

    #[test]
    fn months_read_like_the_phone() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let at = |y, m, d| {
            Local
                .from_local_datetime(
                    &NaiveDate::from_ymd_opt(y, m, d)
                        .unwrap()
                        .and_hms_opt(12, 0, 0)
                        .unwrap(),
                )
                .single()
                .unwrap()
                .timestamp()
        };
        assert_eq!(month_label(at(2026, 12, 1), today), "This month");
        assert_eq!(month_label(at(2026, 11, 30), today), "November");
        assert_eq!(month_label(at(2025, 12, 24), today), "December 2025");
    }
}
