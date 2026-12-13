//! The media of every chat (the rail's Media section): photos and videos, documents and links
//! of all chats from the store, page by page on a thread of its own, newest or oldest first,
//! narrowed by what is typed (captions, file names, addresses, chat and sender names). While
//! it is open, messages stored before they were sorted into media, docs and links are sorted,
//! the lists growing as they are. Select mode picks items to forward, delete for me or save.
//! Drawn by `crate::ui::gallery`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use crate::app::{App, Media, Section};
use crate::db::{Cursor, Db, GalleryFilter, Order};
use crate::model::{ChatId, Message, Shared};
use crate::paths;
use crate::session::{Command, MessageCommand};

/// Items asked for at once; more come as a list scrolls.
pub const PAGE: usize = 90;
/// Messages sorted at a time while the gallery is open.
const SORT_CHUNK: usize = 2000;
/// While old messages are being sorted, the lists refresh this often.
const REFRESH: Duration = Duration::from_millis(900);
/// Typing in the search field settles this long before the store is asked.
const SETTLE: Duration = Duration::from_millis(220);

/// The gallery's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Media,
    Docs,
    Links,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Media, Tab::Docs, Tab::Links];

    fn slot(self) -> usize {
        self as usize
    }

    fn kind(self) -> Shared {
        match self {
            Tab::Media => Shared::Media,
            Tab::Docs => Shared::Doc,
            Tab::Links => Shared::Link,
        }
    }
}

/// One tab's list: the items loaded so far for the search and the order.
#[derive(Default)]
pub struct List {
    pub items: Vec<Message>,
    /// More items exist past the last one.
    pub more: bool,
    /// A page is on its way.
    pub busy: bool,
    /// Asked for at least once (for the current search and order).
    pub asked: bool,
    /// How many items it held before the hidden window let them go: asked for again at once,
    /// so the list comes back as far as it was scrolled.
    kept: usize,
    cursor: Option<Cursor>,
    generation: u64,
}

enum Request {
    Page {
        tab: Tab,
        generation: u64,
        filter: GalleryFilter,
        order: Order,
        after: Option<Cursor>,
        limit: usize,
    },
}

enum Reply {
    Page {
        tab: Tab,
        generation: u64,
        items: Vec<Message>,
        cursor: Option<Cursor>,
        more: bool,
        append: bool,
    },
    /// More older messages were sorted, so the lists may have grown; `true` once all are.
    Sorted(bool),
}

/// A message picked in select mode.
pub type Picked = (ChatId, String);

/// The gallery's state while the Media section is shown.
pub struct Gallery {
    pub tab: Tab,
    pub order: Order,
    /// What is typed in the search field.
    pub typed: String,
    /// The folded text the lists are for.
    pub query: String,
    changed: Option<Instant>,
    pub lists: [List; 3],
    /// Older messages are still being sorted: the lists can still grow.
    pub sorting: bool,
    /// Select mode, and what is picked in it (in the order picked).
    pub selecting: bool,
    pub picked: Vec<Picked>,
    /// The chats to forward the picked messages to, while that dialog is open.
    pub forward: Option<Forward>,
    /// "Delete for me?" is asked.
    pub confirm_delete: bool,
    /// Files waiting for their download before they are saved into a folder.
    pub saving: Vec<(Message, PathBuf)>,
    /// The frame the gallery was last drawn in: shown again after a while away, it reads its
    /// lists again.
    pub last_frame: u64,
    requests: Option<Sender<Request>>,
    replies: Option<Receiver<Reply>>,
}

/// The forward dialog: the chats picked to send to, and the search over them.
#[derive(Default)]
pub struct Forward {
    pub chosen: Vec<ChatId>,
    pub search: String,
}

impl Gallery {
    fn new() -> Self {
        Self {
            tab: Tab::Media,
            order: Order::NewestFirst,
            typed: String::new(),
            query: String::new(),
            changed: None,
            lists: Default::default(),
            sorting: false,
            selecting: false,
            picked: Vec::new(),
            forward: None,
            confirm_delete: false,
            saving: Vec::new(),
            last_frame: 0,
            requests: None,
            replies: None,
        }
    }

    pub fn list(&self) -> &List {
        &self.lists[self.tab.slot()]
    }

    /// Finds one of the listed messages (the viewer opens media from here too).
    pub fn message(&self, chat: &str, id: &str) -> Option<&Message> {
        self.lists
            .iter()
            .flat_map(|list| &list.items)
            .find(|m| m.chat == chat && m.id == id)
    }

    /// The search field changed: ask again once typing settles.
    pub fn edited(&mut self) {
        self.changed = Some(Instant::now());
    }

    /// Typing has not settled yet: the lists are for what was typed before.
    pub fn settling(&self) -> bool {
        self.changed.is_some()
    }

    /// Every list asks again (a new order, a new search, or back after a while).
    pub fn restart(&mut self) {
        for list in &mut self.lists {
            list.asked = false;
            list.generation += 1;
        }
    }

    /// One list asks again (its tab was opened: older messages sorted meanwhile may show).
    pub fn reask(&mut self, tab: Tab) {
        let list = &mut self.lists[tab.slot()];
        list.asked = false;
        list.generation += 1;
    }

    pub fn is_picked(&self, message: &Message) -> bool {
        self.picked
            .iter()
            .any(|(chat, id)| *chat == message.chat && *id == message.id)
    }

    pub fn toggle_pick(&mut self, message: &Message) {
        let key = (message.chat.clone(), message.id.clone());
        if let Some(at) = self.picked.iter().position(|p| *p == key) {
            self.picked.remove(at);
        } else {
            self.picked.push(key);
        }
    }

    pub fn stop_selecting(&mut self) {
        self.selecting = false;
        self.picked.clear();
        self.forward = None;
        self.confirm_delete = false;
    }

    /// The picked messages, as loaded.
    pub fn picked_messages(&self) -> Vec<Message> {
        self.picked
            .iter()
            .filter_map(|(chat, id)| self.message(chat, id).cloned())
            .collect()
    }

    /// The window hid: the lists' messages leave memory. Shown again, the gallery reads them
    /// again (as many as there were). Not in select mode, where the picks point into them.
    pub fn let_go(&mut self) {
        if self.selecting || !self.saving.is_empty() {
            return;
        }
        for list in &mut self.lists {
            list.kept = list.kept.max(list.items.len());
            list.items = Vec::new();
            list.cursor = None;
            list.more = false;
            list.busy = false;
            list.asked = false;
            list.generation += 1;
        }
    }

    /// Takes messages deleted for me out of the lists and the picks.
    pub fn forget(&mut self, chat: &str, ids: &[String]) {
        for list in &mut self.lists {
            list.items
                .retain(|m| m.chat != chat || !ids.contains(&m.id));
        }
        self.picked.retain(|(c, id)| c != chat || !ids.contains(id));
    }

    fn ask(&self, request: Request) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }
}

impl App {
    /// The gallery, made (with its thread) the first time it is shown.
    pub fn gallery_state(&mut self, ctx: &egui::Context) -> &mut Gallery {
        if self.gallery.is_none() {
            let mut gallery = Gallery::new();
            let (requests, inbox) = channel();
            let (outbox, replies) = channel();
            let db = self.side_db();
            // Demo chats are sorted as they are stored.
            let sort = !self.demo;
            let repaint = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("gallery".into())
                .spawn(move || worker(&db, sort, &inbox, &outbox, &repaint));
            if let Err(error) = spawned {
                paths::debug_log(&format!("gallery: no thread: {error}"));
            }
            gallery.requests = Some(requests);
            gallery.replies = Some(replies);
            gallery.sorting = sort;
            self.gallery = Some(gallery);
        }
        self.gallery.as_mut().expect("made above")
    }

    /// Closes the gallery for good (its X): its thread ends.
    pub fn close_gallery(&mut self) {
        self.gallery = None;
        crate::ui::rail::go(self, Section::Chats);
    }

    /// Takes what the gallery's thread answered, asks for the tab on screen, searches once
    /// typing settles, and saves the files whose download finished.
    pub fn poll_gallery(&mut self, ctx: &egui::Context) {
        let Some(mut gallery) = self.gallery.take() else {
            return;
        };
        let mut refresh = false;
        if let Some(replies) = &gallery.replies {
            loop {
                match replies.try_recv() {
                    Ok(Reply::Page {
                        tab,
                        generation,
                        items,
                        cursor,
                        more,
                        append,
                    }) => {
                        let list = &mut gallery.lists[tab.slot()];
                        if generation != list.generation {
                            continue;
                        }
                        if append {
                            let known: HashSet<(String, String)> = list
                                .items
                                .iter()
                                .map(|m| (m.chat.clone(), m.id.clone()))
                                .collect();
                            list.items.extend(
                                items
                                    .into_iter()
                                    .filter(|m| !known.contains(&(m.chat.clone(), m.id.clone()))),
                            );
                        } else {
                            list.items = items;
                            list.kept = 0;
                        }
                        list.cursor = cursor;
                        list.more = more;
                        list.busy = false;
                    }
                    Ok(Reply::Sorted(done)) => {
                        if done {
                            gallery.sorting = false;
                        }
                        refresh = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        gallery.sorting = false;
                        break;
                    }
                }
            }
        }
        let settled = gallery
            .changed
            .is_some_and(|changed| changed.elapsed() >= SETTLE);
        if settled {
            gallery.changed = None;
            gallery.query = crate::search::query(&gallery.typed);
            gallery.restart();
        } else if let Some(changed) = gallery.changed {
            ctx.request_repaint_after(SETTLE.saturating_sub(changed.elapsed()));
        }
        let tab = gallery.tab;
        let list = &gallery.lists[tab.slot()];
        if !list.asked || (refresh && !list.busy) {
            let limit = list.items.len().max(list.kept).max(PAGE);
            self.ask_page(&mut gallery, tab, None, limit);
        }
        self.save_downloaded(&mut gallery);
        self.gallery = Some(gallery);
    }

    /// Asks for the tab's next page, when there is one and none is on its way.
    pub fn more_gallery(&mut self) {
        let Some(mut gallery) = self.gallery.take() else {
            return;
        };
        let tab = gallery.tab;
        let list = &gallery.lists[tab.slot()];
        if list.more && !list.busy && gallery.changed.is_none() && list.cursor.is_some() {
            let after = list.cursor;
            self.ask_page(&mut gallery, tab, after, PAGE);
        }
        self.gallery = Some(gallery);
    }

    fn ask_page(&self, gallery: &mut Gallery, tab: Tab, after: Option<Cursor>, limit: usize) {
        let filter = self.gallery_filter(&gallery.query);
        let order = gallery.order;
        let list = &mut gallery.lists[tab.slot()];
        list.asked = true;
        list.busy = true;
        let generation = list.generation;
        gallery.ask(Request::Page {
            tab,
            generation,
            filter,
            order,
            after,
            limit,
        });
    }

    /// What the search asks of the store: the text, and the chats and senders whose name holds
    /// it.
    fn gallery_filter(&self, query: &str) -> GalleryFilter {
        if query.is_empty() {
            return GalleryFilter::default();
        }
        let holds = |name: &str| crate::search::fold(name).contains(query);
        let chats: Vec<String> = self
            .chats
            .iter()
            .filter(|chat| holds(&self.chat_title(chat)))
            .map(|chat| chat.id.clone())
            .collect();
        let mut senders: Vec<String> = self
            .names
            .saved
            .iter()
            .chain(&self.names.pushed)
            .filter(|(_, name)| holds(name))
            .map(|(jid, _)| jid.clone())
            .collect();
        // People named by their LID are found by their number's name too.
        let lids: Vec<String> = self
            .names
            .aliases
            .iter()
            .filter(|(_, pn)| senders.contains(pn))
            .map(|(lid, _)| lid.clone())
            .collect();
        senders.extend(lids);
        senders.sort();
        senders.dedup();
        let mine =
            holds(t!("You")) || holds("You") || (!self.my_name.is_empty() && holds(&self.my_name));
        GalleryFilter {
            text: query.to_owned(),
            chats,
            senders,
            mine,
        }
    }

    /// Saves the picked messages' files into a folder the person picks; the ones still to
    /// download are saved once they arrive.
    pub fn save_picked(&mut self) {
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };
        // Links have no file to save.
        let messages: Vec<Message> = gallery
            .picked_messages()
            .into_iter()
            .filter(|m| m.body.has_media())
            .collect();
        if messages.is_empty() {
            return;
        }
        let Some(folder) = rfd::FileDialog::new()
            .set_title(t!("Save to"))
            .pick_folder()
        else {
            return;
        };
        let mut waiting = Vec::new();
        for message in messages {
            self.download(&message);
            waiting.push((message, folder.clone()));
        }
        if let Some(gallery) = self.gallery.as_mut() {
            gallery.saving.extend(waiting);
            gallery.stop_selecting();
        }
    }

    /// Copies the files of `gallery.saving` whose download finished; says how it went once
    /// none is left.
    fn save_downloaded(&mut self, gallery: &mut Gallery) {
        if gallery.saving.is_empty() {
            return;
        }
        let mut saved = 0;
        let mut failed = 0;
        gallery.saving.retain(|(message, folder)| {
            let key = (message.chat.clone(), message.id.clone());
            match self.media.get(&key) {
                Some(Media::Ready(path)) => {
                    if copy_into(path, folder).is_ok() {
                        saved += 1;
                    } else {
                        failed += 1;
                    }
                    false
                }
                Some(Media::Failed(_)) => {
                    failed += 1;
                    false
                }
                _ => true,
            }
        });
        if saved + failed > 0 {
            paths::debug_log(&format!("gallery: {saved} files saved, {failed} not"));
        }
        if failed > 0 {
            self.notify(tn!(
                "{n} file could not be saved|{n} files could not be saved",
                n = failed
            ));
        } else if saved > 0 && gallery.saving.is_empty() {
            self.notify(t!("Saved"));
        }
    }

    /// Deletes the picked messages for me, here and on the phone.
    pub fn delete_picked(&mut self) {
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };
        let mut by_chat: Vec<(ChatId, Vec<String>)> = Vec::new();
        for (chat, id) in std::mem::take(&mut gallery.picked) {
            match by_chat.iter_mut().find(|(c, _)| *c == chat) {
                Some((_, ids)) => ids.push(id),
                None => by_chat.push((chat, vec![id])),
            }
        }
        gallery.stop_selecting();
        for (chat, ids) in by_chat {
            if self.demo {
                match self.db.write(|b| b.delete_for_me(&chat, &ids)) {
                    Ok(gone) => self.deleted_for_me(&chat, &gone),
                    Err(error) => paths::debug_log(&format!("gallery: {error:#}")),
                }
                continue;
            }
            self.send(Command::Messages(MessageCommand::DeleteForMe { chat, ids }));
        }
    }

    /// Forwards the picked messages to the chats chosen in the forward dialog.
    pub fn forward_picked(&mut self) {
        let Some(gallery) = self.gallery.as_mut() else {
            return;
        };
        let Some(forward) = gallery.forward.take() else {
            return;
        };
        let items = std::mem::take(&mut gallery.picked);
        gallery.stop_selecting();
        if forward.chosen.is_empty() || items.is_empty() {
            return;
        }
        self.send(Command::Messages(MessageCommand::Forward {
            targets: forward.chosen,
            items,
        }));
        self.notify(t!("Forwarding…"));
    }
}

/// Copies a downloaded file into `folder` under its own name, or "name (2).ext" when that is
/// taken.
fn copy_into(path: &std::path::Path, folder: &std::path::Path) -> std::io::Result<PathBuf> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let target = free_name(folder, &name);
    std::fs::copy(path, &target)?;
    // Windows copies the mark of the web along with the file (an alternate stream); macOS' copy
    // is not promised to keep extended attributes, so the copy is quarantined itself.
    if cfg!(target_os = "macos") {
        crate::session::mark_from_internet(&target);
    }
    Ok(target)
}

/// `folder\name`, or the first "name (n).ext" not taken there.
fn free_name(folder: &std::path::Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (2..10_000)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !path.exists())
        .unwrap_or(first)
}

/// The gallery's thread: sorts the messages stored before they were sorted (when `sort`),
/// newest first, while it answers the gallery, saying every [`REFRESH`] and at the end that
/// the lists may have grown. Ends when the gallery closes.
fn worker(
    db: &Db,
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
    let started = Instant::now();
    let mut sorting = sort;
    let mut handed = Instant::now();
    let mut total = 0;
    loop {
        // Answer what is asked first: the gallery waits on it.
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
            if !send(serve(db, request)) {
                return;
            }
        }
        match db.sort_unsorted_chunk(SORT_CHUNK) {
            Ok(0) => {
                sorting = false;
                if total > 0 {
                    paths::debug_log(&format!(
                        "gallery: sorted {total} messages in {:?}",
                        started.elapsed()
                    ));
                }
                if !send(Reply::Sorted(true)) {
                    return;
                }
            }
            Ok(sorted) => {
                total += sorted;
                if handed.elapsed() >= REFRESH {
                    handed = Instant::now();
                    if !send(Reply::Sorted(false)) {
                        return;
                    }
                }
            }
            Err(error) => {
                paths::debug_log(&format!("gallery: {error:#}"));
                sorting = false;
                if !send(Reply::Sorted(true)) {
                    return;
                }
            }
        }
    }
}

fn serve(db: &Db, request: Request) -> Reply {
    let Request::Page {
        tab,
        generation,
        filter,
        order,
        after,
        limit,
    } = request;
    let (items, cursor) = db
        .gallery_page(tab.kind(), &filter, order, after, limit)
        .unwrap_or_else(|error| {
            paths::debug_log(&format!("gallery: {error:#}"));
            (Vec::new(), None)
        });
    let more = cursor.is_some();
    Reply::Page {
        tab,
        generation,
        items,
        cursor,
        more,
        append: after.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::free_name;

    #[test]
    fn saved_files_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("chigosapp-gallery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(free_name(&dir, "a.jpg"), dir.join("a.jpg"));
        std::fs::write(dir.join("a.jpg"), b"x").unwrap();
        assert_eq!(free_name(&dir, "a.jpg"), dir.join("a (2).jpg"));
        std::fs::write(dir.join("a (2).jpg"), b"x").unwrap();
        assert_eq!(free_name(&dir, "a.jpg"), dir.join("a (3).jpg"));
        std::fs::write(dir.join("notes"), b"x").unwrap();
        assert_eq!(free_name(&dir, "notes"), dir.join("notes (2)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_hidden_window_lets_go_of_the_lists_and_reads_them_again() {
        use crate::ui::tests::Window;
        let mut window = Window::demo();
        crate::ui::rail::go(&mut window.app, crate::app::Section::Media);
        let loaded = |window: &Window| {
            window
                .app
                .gallery
                .as_ref()
                .map_or(0, |g| g.lists[0].items.len())
        };
        let frames_until = |window: &mut Window, done: &dyn Fn(&Window) -> bool| {
            let started = std::time::Instant::now();
            while !done(window) {
                assert!(started.elapsed().as_secs() < 10, "the list never came");
                window.frame(Vec::new());
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        frames_until(&mut window, &|w| loaded(w) > 0);
        let shown = loaded(&window);
        window.app.gallery.as_mut().unwrap().let_go();
        assert_eq!(loaded(&window), 0);
        // Shown again: as many as before, at once.
        frames_until(&mut window, &|w| loaded(w) == shown);
    }
}
