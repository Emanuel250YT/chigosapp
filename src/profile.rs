//! The contact and group info panel's state: what WhatsApp answered about the chat, and its
//! media, docs and links from the store. Also our own profile's settings and the full-size
//! profile photo.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use crate::app::App;
use crate::db::Db;
use crate::model::{ChatId, ChatKind, Message, MyProfile, ProfileInfo, Shared};
use crate::paths;
use crate::session::{Command, ProfileEdit};

/// How many of each the panel lists; older ones stay in the chat.
const MEDIA_LIMIT: usize = 300;
const DOCS_LIMIT: usize = 200;
const LINKS_LIMIT: usize = 200;
/// While old messages are being sorted, the lists refresh this often.
const REFRESH: Duration = Duration::from_millis(700);

/// The media, docs and links as the store has them so far.
pub struct Shelf {
    pub media: Vec<Message>,
    pub docs: Vec<Message>,
    pub links: Vec<Message>,
    pub count: usize,
}

impl Shelf {
    fn load(db: &Db, chat: &str) -> Self {
        let read = |kind, limit| {
            db.shared(chat, kind, limit).unwrap_or_else(|error| {
                paths::debug_log(&format!("profile: {error:#}"));
                Vec::new()
            })
        };
        Self {
            media: read(Shared::Media, MEDIA_LIMIT),
            docs: read(Shared::Doc, DOCS_LIMIT),
            links: read(Shared::Link, LINKS_LIMIT),
            count: db.shared_count(chat).unwrap_or(0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileTab {
    Overview,
    Media,
    Docs,
    Links,
}

/// The info panel beside the open chat.
pub struct ProfileView {
    pub chat: ChatId,
    pub tab: ProfileTab,
    /// `None` until WhatsApp answers (never, while offline).
    pub info: Option<ProfileInfo>,
    /// Lists from the thread that sorts the chat's older messages, newest first; `true` once it
    /// is done.
    shelves: Option<Receiver<(Shelf, bool)>>,
    pub media: Vec<Message>,
    pub docs: Vec<Message>,
    pub links: Vec<Message>,
    pub shared_count: usize,
    /// The lists above are loaded.
    pub loaded: bool,
    /// Older messages are still being sorted: the lists can still grow.
    pub sorting: bool,
}

impl ProfileView {
    pub fn new(chat: ChatId) -> Self {
        Self {
            chat,
            tab: ProfileTab::Overview,
            info: None,
            shelves: None,
            media: Vec::new(),
            docs: Vec::new(),
            links: Vec::new(),
            shared_count: 0,
            loaded: false,
            sorting: false,
        }
    }

    fn shelve(&mut self, shelf: Shelf) {
        self.media = shelf.media;
        self.docs = shelf.docs;
        self.links = shelf.links;
        self.shared_count = shelf.count;
        self.loaded = true;
    }

    /// Finds one of the listed messages (the viewer opens media from here too).
    pub fn message(&self, chat: &str, id: &str) -> Option<&Message> {
        if self.chat != chat {
            return None;
        }
        self.media
            .iter()
            .chain(&self.docs)
            .chain(&self.links)
            .find(|m| m.id == id)
    }
}

impl App {
    /// Opens the info panel for the open chat, or closes it when it is already open.
    pub fn toggle_profile(&mut self) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        if self.profile.as_ref().is_some_and(|p| p.chat == chat) {
            self.profile = None;
            return;
        }
        let mut view = ProfileView::new(chat.clone());
        if self.demo {
            view.shelve(Shelf::load(&self.db, &chat));
        } else {
            let (tx, rx) = channel();
            let db = self.db.clone();
            let sorted = chat.clone();
            std::thread::spawn(move || {
                sort_and_shelve(&db, &sorted, |shelf, done| tx.send((shelf, done)).is_ok())
            });
            view.shelves = Some(rx);
            view.sorting = true;
            if matches!(ChatKind::of(&chat), ChatKind::Direct | ChatKind::Group) {
                self.send(Command::Profile(chat.clone()));
            }
            if ChatKind::of(&chat) == ChatKind::Direct {
                self.send(Command::Subscribe(chat));
            }
        }
        self.profile = Some(view);
    }

    /// Takes the lists the sorting thread loaded.
    pub fn poll_profile(&mut self, ctx: &egui::Context) {
        let Some(view) = self.profile.as_mut() else {
            return;
        };
        let Some(shelves) = &view.shelves else {
            return;
        };
        let mut latest = None;
        let mut finished = false;
        loop {
            match shelves.try_recv() {
                Ok((shelf, done)) => {
                    latest = Some(shelf);
                    finished |= done;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if let Some(shelf) = latest {
            view.shelve(shelf);
        }
        if finished {
            view.shelves = None;
            view.sorting = false;
            view.loaded = true;
        } else {
            ctx.request_repaint_after(Duration::from_millis(150));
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
            .set_title("Profile photo")
            .add_filter("Pictures", &["jpg", "jpeg", "png", "webp", "gif", "bmp"])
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
        match result {
            Ok(()) => {
                self.notice = Some((format!("{what} updated"), Instant::now()));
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
                self.notice = Some((format!("{what} not changed: {error}"), Instant::now()));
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

/// Sorts a chat's unsorted messages newest first, handing over the lists at the start, every
/// [`REFRESH`] and at the end. Stops early once nobody listens (the panel closed).
fn sort_and_shelve(db: &Db, chat: &str, mut hand: impl FnMut(Shelf, bool) -> bool) {
    if !hand(Shelf::load(db, chat), false) {
        return;
    }
    let started = Instant::now();
    let mut handed = Instant::now();
    let mut before = i64::MAX;
    let mut total = 0;
    loop {
        match db.classify_shared_chunk(chat, before) {
            Ok((0, _)) => break,
            Ok((sorted, next)) => {
                total += sorted;
                before = next;
            }
            Err(error) => {
                paths::debug_log(&format!("profile: {error:#}"));
                break;
            }
        }
        if handed.elapsed() >= REFRESH {
            if !hand(Shelf::load(db, chat), false) {
                return;
            }
            handed = Instant::now();
        }
    }
    if total > 0 {
        paths::debug_log(&format!(
            "profile: sorted {total} messages in {:?}",
            started.elapsed()
        ));
    }
    hand(Shelf::load(db, chat), true);
}

#[cfg(test)]
mod tests {
    use crate::db::{Db, Stored};
    use crate::model::Status;
    use whatsapp_rust::prelude::MessageBuilderExt;
    use whatsapp_rust::waproto::whatsapp as wa;

    #[test]
    fn sorting_hands_over_lists_until_it_is_done() {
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
        let mut handed = Vec::new();
        super::sort_and_shelve(&db, chat, |shelf, done| {
            handed.push((shelf.links.len(), shelf.count, done));
            true
        });
        assert_eq!(handed.first(), Some(&(0, 0, false)), "nothing sorted yet");
        assert_eq!(
            handed.last(),
            Some(&(200, 500, true)),
            "all sorted at the end"
        );

        // A closed panel stops the work.
        db.lock_for_tests()
            .execute("UPDATE messages SET shared = NULL", [])
            .unwrap();
        let mut calls = 0;
        super::sort_and_shelve(&db, chat, |_, _| {
            calls += 1;
            false
        });
        assert_eq!(calls, 1);
    }
}
