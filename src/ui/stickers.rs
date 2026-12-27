//! Stickers: the tab of the composer's expressions panel (favorites, recent and created
//! stickers; a click sends one), the sticker maker, and sound stickers in chats (a speaker badge,
//! and the sound played once on a click).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use egui::{
    Align, Align2, Color32, CornerRadius, Key, Modifiers, Rect, RichText, Sense, Stroke, TextEdit,
    Ui, pos2, vec2,
};

use crate::app::{App, VoiceNote};
use crate::db::{Db, Section};
use crate::model::{Body, ChatId, Message};
use crate::playback::picture;
use crate::playback::voice::Voice;
use crate::session::{Command, preview_path};
use crate::stickers::caption::Place;
use crate::stickers::make::{self, Framing, Options, Picture};
use crate::stickers::sound::{self as clip_sound, Decoded};
use crate::stickers::{self, Origin, Sound, Sticker};
use crate::theme::{self, glyph};
use crate::ui::attach::{caption, modal, muted, small_button, title};
use crate::ui::icon_button;

const CELL: f32 = 78.0;
const GAP: f32 = 4.0;
/// Recent shows at most this many stickers (chats hold thousands); favorites and the ones made
/// here show all, up to a bound no one reaches by hand.
const RECENT_LIMIT: usize = 60;
const KEPT_LIMIT: usize = 2_000;
/// The previews the tab draws (written next to each sticker file).
const PREVIEW_SIDE: u32 = 160;
/// Stickers the tab downloads at once. Each expired one asks the phone for a new upload, so a
/// tab full of them is worked through a few at a time, only for the tiles on screen.
const FETCHES_AT_ONCE: usize = 4;
/// Pictures the maker opens.
const PICTURES: [&str; 6] = ["png", "jpg", "jpeg", "webp", "bmp", "gif"];
/// Sounds the maker takes.
const SOUNDS: [&str; 6] = ["mp3", "m4a", "wav", "ogg", "opus", "aac"];
/// The pack WhatsApp shows in a made sticker's details.
const PACK_ID: &str = "chigosapp.created";
const PACK_NAME: &str = "Chigosapp";

/// The tab's lists, the sounds of chat stickers and the maker.
#[derive(Default)]
pub struct StickerPanel {
    lists: Option<Rc<Lists>>,
    /// Stickers whose download was asked for this run, the ones still on their way, and the ones
    /// that failed (left out of the tab for the rest of the run; the store keeps the ones that
    /// failed for good out for a few days).
    requested: HashSet<String>,
    fetching: HashSet<String>,
    failed: HashSet<String>,
    /// Sounds of sound stickers in chats.
    sounds: HashMap<(ChatId, String), SoundFile>,
    /// A sticker sound to play as soon as its download ends.
    play_when_ready: Option<(ChatId, String)>,
    maker: Option<Maker>,
}

#[derive(Default)]
struct Lists {
    favorites: Vec<Sticker>,
    recent: Vec<Sticker>,
    created: Vec<Sticker>,
}

impl Lists {
    fn read(db: &Db) -> Self {
        let read = |section| {
            let limit = if section == Section::Recent {
                RECENT_LIMIT
            } else {
                KEPT_LIMIT
            };
            db.stickers(section, limit)
                .unwrap_or_default()
                .into_iter()
                // Nothing to draw or send: not here, and no way to download it.
                .filter(|s| s.local_file().is_some() || s.media.is_some() || s.seen_in.is_some())
                .collect()
        };
        Self {
            favorites: read(Section::Favorites),
            recent: read(Section::Recent),
            created: read(Section::Created),
        }
    }
}

enum SoundFile {
    Downloading,
    Ready(PathBuf),
    Failed,
}

impl StickerPanel {
    /// The store changed: the tab reads it again.
    pub fn changed(&mut self) {
        self.lists = None;
    }

    /// A [`Command::FetchSticker`] ended.
    pub fn file_arrived(&mut self, hash: String, ok: bool) {
        self.fetching.remove(&hash);
        if ok {
            self.lists = None;
        } else {
            self.failed.insert(hash);
        }
    }

    /// Whether a sticker's download may be asked for now: once per run, and only while fewer than
    /// [`FETCHES_AT_ONCE`] are on their way. Notes it as asked for when it may.
    fn may_fetch(&mut self, hash: &str) -> bool {
        if self.fetching.len() >= FETCHES_AT_ONCE || !self.requested.insert(hash.to_owned()) {
            return false;
        }
        self.fetching.insert(hash.to_owned());
        true
    }

    /// The maker is open: a pasted picture goes to it.
    pub fn maker_open(&self) -> bool {
        self.maker.is_some()
    }

    fn lists(&mut self, db: &Db) -> Rc<Lists> {
        self.lists
            .get_or_insert_with(|| Rc::new(Lists::read(db)))
            .clone()
    }
}

// ---- The tab ---------------------------------------------------------------------------------

/// The stickers tab: a "Create" tile, then favorites, recent and created stickers. A click sends
/// the sticker to `chat_id`; a right click adds it to the favorites (or deletes one made here).
pub fn tab(app: &mut App, ui: &mut Ui, chat_id: &str) {
    let lists = app.stickers.lists(&app.db);
    egui::ScrollArea::vertical()
        .id_salt(("stickers-tab", chat_id))
        .auto_shrink([false, false])
        .max_height(ui.available_height())
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(GAP, GAP);
            let per_row = (((ui.available_width() + GAP) / (CELL + GAP)).floor() as usize).max(1);
            ui.horizontal(|ui| {
                if create_tile(ui).clicked() {
                    open_maker(app, chat_id);
                }
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(18.0);
                    ui.label(
                        RichText::new(t!("Create a sticker"))
                            .font(theme::bold(14.0))
                            .color(theme::BRIGHT),
                    );
                    muted(
                        ui,
                        t!("From a picture or a GIF, with a caption and a sound if you like."),
                    );
                });
            });
            let sections = [
                (
                    Section::Favorites,
                    t!("Favorites"),
                    &lists.favorites,
                    t!("Right-click a sticker to add it to your favorites."),
                ),
                (
                    Section::Recent,
                    t!("Recent"),
                    &lists.recent,
                    t!("Stickers you send or get show up here."),
                ),
                (
                    Section::Created,
                    t!("Created"),
                    &lists.created,
                    t!("Stickers you make show up here."),
                ),
            ];
            for (section, name, list, empty) in sections {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(name)
                        .font(theme::bold(12.5))
                        .color(theme::MUTED),
                );
                // Ones that could not be downloaded leave no empty tile behind.
                let shown: Vec<&Sticker> = list
                    .iter()
                    .filter(|s| !app.stickers.failed.contains(&s.hash))
                    .collect();
                if shown.is_empty() {
                    ui.label(RichText::new(empty).size(12.5).color(theme::FAINT));
                    continue;
                }
                for row in shown.chunks(per_row) {
                    ui.horizontal(|ui| {
                        for sticker in row {
                            cell(app, ui, sticker, chat_id, section);
                        }
                    });
                }
            }
            ui.add_space(6.0);
        });
}

/// The tile that opens the maker.
fn create_tile(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(CELL, CELL), Sense::click());
    let lit = response.hovered();
    let inner = rect.shrink(6.0);
    ui.painter().rect_filled(
        inner,
        12.0,
        if lit { theme::SELECTED } else { theme::HOVER },
    );
    ui.painter().rect_stroke(
        inner,
        12.0,
        Stroke::new(1.0, theme::LINE),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        inner.center() - vec2(0.0, 8.0),
        Align2::CENTER_CENTER,
        glyph::ADD,
        theme::icon(20.0),
        if lit { theme::BRIGHT } else { theme::ACCENT },
    );
    // Cut with an ellipsis when a language's word is wider than the tile.
    let mut job = egui::text::LayoutJob::simple_singleline(
        t!("Create").to_owned(),
        egui::FontId::proportional(12.0),
        theme::TEXT,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(inner.width() - 6.0);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(
        inner.center() + vec2(0.0, 16.0) - galley.size() / 2.0,
        galley,
        theme::TEXT,
    );
    response
}

fn cell(app: &mut App, ui: &mut Ui, sticker: &Sticker, chat_id: &str, section: Section) {
    let (rect, response) = ui.allocate_exact_size(vec2(CELL, CELL), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 10.0, theme::HOVER);
    }
    let inner = rect.shrink(5.0);
    match sticker.local_file() {
        Some(file) => paint_sticker(app, ui, sticker, file, inner, hovered),
        None => {
            // Not on this computer yet: download it, once per run and a few at a time (a tile
            // waiting for its turn asks once one of those ends).
            if !app.demo && app.stickers.may_fetch(&sticker.hash) {
                app.send(Command::FetchSticker(sticker.hash.clone()));
            }
            ui.painter()
                .rect_filled(inner.shrink(6.0), 10.0, theme::SELECTED);
            ui.painter().text(
                inner.center(),
                Align2::CENTER_CENTER,
                "…",
                theme::bold(16.0),
                theme::FAINT,
            );
        }
    }
    if sticker.sound.is_some() {
        badge(
            ui,
            inner.right_bottom() - vec2(10.0, 10.0),
            9.0,
            theme::BRIGHT,
        );
    }
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        send(app, chat_id, &sticker.hash);
    }
    response.context_menu(|ui| {
        if ui.button(t!("Send")).clicked() {
            send(app, chat_id, &sticker.hash);
            ui.close();
        }
        if ui.button(favorite_label(ui, sticker.favorite)).clicked() {
            set_favorite(app, &sticker.hash, !sticker.favorite);
            ui.close();
        }
        if sticker.origin == Origin::Created && section == Section::Created {
            ui.separator();
            let text =
                crate::ui::icon_text(ui, glyph::DELETE, t!("Delete"), Some(theme::RED), true);
            if ui.button(text).clicked() {
                delete(app, sticker);
                ui.close();
            }
        }
    });
}

/// A sticker in a cell: its preview, moving while the pointer is over an animated one.
fn paint_sticker(
    app: &mut App,
    ui: &Ui,
    sticker: &Sticker,
    file: &Path,
    rect: Rect,
    hovered: bool,
) {
    // Whether it moves is read from its file (see `crate::playback::sticker`).
    if hovered {
        let key = ("stickers-tab".to_owned(), sticker.hash.clone());
        if let Some(texture) = app.playback.sticker(ui.ctx(), &key, file) {
            let size = picture::contain(texture.size, rect.size(), f32::INFINITY);
            egui::Image::from_texture(texture)
                .paint_at(ui, Rect::from_center_size(rect.center(), size));
            return;
        }
    }
    let preview = preview_path(file);
    let uri = crate::paths::file_uri(if preview.exists() { &preview } else { file });
    app.loaded_uris.insert(uri.clone());
    picture::paint_whole(
        ui,
        &egui::Image::from_uri(uri),
        rect,
        egui::CornerRadius::ZERO,
    );
}

/// The speaker of a sticker with sound.
fn badge(ui: &Ui, center: egui::Pos2, radius: f32, color: Color32) {
    ui.painter()
        .circle_filled(center, radius, Color32::from_black_alpha(170));
    ui.painter().text(
        center,
        Align2::CENTER_CENTER,
        glyph::VOLUME,
        theme::icon(radius * 1.1),
        color,
    );
}

/// The speaker of a sticker whose sound is not playing: crossed out, like a muted speaker.
fn silent_badge(ui: &Ui, center: egui::Pos2, radius: f32) {
    badge(ui, center, radius, Color32::WHITE);
    let reach = radius * 0.62;
    let (from, to) = (center + vec2(-reach, -reach), center + vec2(reach, reach));
    // A dark edge first, so the line reads apart from the speaker under it.
    ui.painter()
        .line_segment([from, to], Stroke::new(3.6, Color32::from_black_alpha(200)));
    ui.painter()
        .line_segment([from, to], Stroke::new(1.6, Color32::WHITE));
}

fn send(app: &mut App, chat_id: &str, hash: &str) {
    if app.demo {
        app.notify(t!("Demo: stickers are not sent"));
        return;
    }
    let quote = app
        .reply_to
        .take()
        .filter(|m| m.chat == chat_id)
        .map(|m| m.id);
    app.send(Command::SendSticker {
        chat: chat_id.to_owned(),
        hash: hash.to_owned(),
        quote,
    });
    app.scroll_to_bottom = 3;
}

fn set_favorite(app: &mut App, hash: &str, favorite: bool) {
    if app.demo {
        let _ = app
            .db
            .write(|b| b.set_sticker_favorite(hash, favorite, crate::paths::now_secs()));
        app.stickers.changed();
        return;
    }
    app.send(Command::FavoriteSticker {
        hash: hash.to_owned(),
        favorite,
    });
}

fn delete(app: &mut App, sticker: &Sticker) {
    if app.demo {
        crate::session::delete_sticker_files(sticker);
        let _ = app.db.write(|b| b.delete_sticker(&sticker.hash));
        app.stickers.changed();
        return;
    }
    app.send(Command::DeleteSticker(sticker.hash.clone()));
}

// ---- Sound stickers in chats -----------------------------------------------------------------

/// The speaker badge on a sound sticker's bubble: green while its sound plays, crossed out
/// while it is silent.
pub fn sound_badge(app: &App, ui: &Ui, m: &Message, rect: Rect) {
    let key = (m.chat.clone(), m.id.clone());
    let playing = app
        .voice
        .as_ref()
        .is_some_and(|v| v.chat == key.0 && v.id == key.1 && v.player.playing());
    let downloading = matches!(app.stickers.sounds.get(&key), Some(SoundFile::Downloading));
    let center = pos2(rect.left() + 15.0, rect.bottom() - 15.0);
    if downloading {
        ui.painter()
            .circle_filled(center, 13.0, Color32::from_black_alpha(170));
        ui.painter().text(
            center,
            Align2::CENTER_CENTER,
            "…",
            theme::bold(14.0),
            Color32::WHITE,
        );
    } else if playing {
        badge(ui, center, 13.0, theme::ACCENT);
    } else {
        silent_badge(ui, center, 13.0);
    }
    if playing {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }
}

/// A click on a sound sticker: plays its sound once (downloading it first), or stops it.
pub fn play_sound(app: &mut App, ctx: &egui::Context, m: &Message) {
    let key = (m.chat.clone(), m.id.clone());
    if let Some(voice) = app
        .voice
        .as_ref()
        .filter(|v| v.chat == key.0 && v.id == key.1)
        && voice.player.playing()
    {
        voice.player.pause();
        return;
    }
    match app.stickers.sounds.get(&key) {
        Some(SoundFile::Ready(path)) if path.exists() => {
            let path = path.clone();
            play(app, ctx, &key, &path);
        }
        Some(SoundFile::Downloading) => app.stickers.play_when_ready = Some(key),
        _ if app.demo => app.notify(t!("Demo: this sticker's sound is not downloaded")),
        _ => {
            app.stickers
                .sounds
                .insert(key.clone(), SoundFile::Downloading);
            app.stickers.play_when_ready = Some(key.clone());
            app.send(Command::StickerSound {
                chat: key.0,
                id: key.1,
            });
        }
    }
}

/// A sticker sound downloaded (or not): plays it when the click is waiting for it.
pub fn sound_arrived(
    app: &mut App,
    ctx: &egui::Context,
    chat: ChatId,
    id: String,
    result: Result<PathBuf, String>,
) {
    let key = (chat, id);
    match result {
        Ok(path) => {
            if app.stickers.play_when_ready.as_ref() == Some(&key) {
                app.stickers.play_when_ready = None;
                play(app, ctx, &key, &path);
            }
            app.stickers.sounds.insert(key, SoundFile::Ready(path));
        }
        Err(_) => {
            app.notify(t!("This sticker's sound could not be downloaded"));
            app.stickers.sounds.insert(key, SoundFile::Failed);
        }
    }
}

fn play(app: &mut App, ctx: &egui::Context, key: &(ChatId, String), path: &Path) {
    app.voice = Some(VoiceNote {
        chat: key.0.clone(),
        id: key.1.clone(),
        player: Voice::open(ctx, path),
    });
}

/// The sticker bubble's menu entry: adds the sticker to the favorites, or takes it out.
pub fn menu_entry(app: &mut App, ui: &mut Ui, m: &Message) {
    if !matches!(m.body, Body::Sticker { .. }) {
        return;
    }
    let Some(found) = app
        .db
        .raw(&m.chat, &m.id)
        .ok()
        .flatten()
        .and_then(|raw| stickers::of_message(&raw))
        .filter(|s| !s.lottie)
    else {
        return;
    };
    let stored = app.db.sticker(&found.hash).ok().flatten();
    let favorite = stored.as_ref().is_some_and(|s| s.favorite);
    if ui.button(favorite_label(ui, favorite)).clicked() {
        // The store files every sticker it stores a message of; one from before it did may
        // be missing.
        if stored.is_none() {
            let mut found = found.clone();
            found.seen_in = Some(stickers::Seen {
                chat: m.chat.clone(),
                id: m.id.clone(),
                ts: m.ts,
                from_me: m.from_me,
            });
            let _ = app.db.write(|b| b.add_sticker(found));
        }
        set_favorite(app, &found.hash, !favorite);
        ui.close();
    }
}

/// The menu entry that adds a sticker to the favorites or takes it out, with its star.
fn favorite_label(ui: &Ui, favorite: bool) -> egui::text::LayoutJob {
    if favorite {
        crate::ui::icon_text(
            ui,
            glyph::STAR_FILLED,
            t!("Remove from favorites"),
            None,
            true,
        )
    } else {
        crate::ui::icon_text(ui, glyph::STAR, t!("Add to favorites"), None, true)
    }
}

// ---- The maker -------------------------------------------------------------------------------

/// The sticker maker's dialog.
pub struct Maker {
    chat: ChatId,
    picture: Option<Arc<Picture>>,
    /// The first frame, small: the preview is drawn from it as the options change.
    preview_source: Option<image::RgbaImage>,
    /// What the picture came from, under the preview.
    source: String,
    options: Options,
    preview: Option<(egui::TextureHandle, Options)>,
    sound: Option<SoundClip>,
    loading_picture: Option<Receiver<Result<(String, Picture), String>>>,
    loading_sound: Option<Receiver<Result<(String, Decoded), String>>>,
    saving: Option<Receiver<Result<Saved, String>>>,
    saved: Option<Saved>,
    error: Option<String>,
}

struct SoundClip {
    name: String,
    decoded: Arc<Decoded>,
    start: f32,
    length: f32,
    preview: Option<Voice>,
}

#[derive(Clone)]
struct Saved {
    hash: String,
    bytes: usize,
    animated: bool,
    sound: bool,
}

impl Maker {
    fn new(chat: ChatId) -> Self {
        Self {
            chat,
            picture: None,
            preview_source: None,
            source: String::new(),
            options: Options::default(),
            preview: None,
            sound: None,
            loading_picture: None,
            loading_sound: None,
            saving: None,
            saved: None,
            error: None,
        }
    }

    fn set_picture(&mut self, source: String, picture: Picture) {
        let first = picture.frames.first().cloned();
        // Small enough to redraw at every keystroke, big enough for a 512 px preview.
        self.preview_source = first.map(|frame| {
            let (w, h) = frame.dimensions();
            let scale = (f32::from(512u16) / w.min(h).max(1) as f32).min(1.0);
            if scale < 1.0 {
                image::imageops::resize(
                    &frame,
                    ((w as f32 * scale).round() as u32).max(1),
                    ((h as f32 * scale).round() as u32).max(1),
                    image::imageops::FilterType::Triangle,
                )
            } else {
                frame
            }
        });
        self.source = source;
        self.picture = Some(Arc::new(picture));
        self.preview = None;
        self.saved = None;
        self.error = None;
    }

    /// Opens a picture file in the background (a GIF's frames take a moment).
    fn load_picture(&mut self, path: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = file_name(&path);
        std::thread::spawn(move || {
            let result = Picture::open(&path).map_err(|e| {
                crate::paths::debug_log(&format!("sticker maker: picture: {e:#}"));
                t!("This picture cannot be opened").to_owned()
            });
            let _ = tx.send(result.map(|picture| (name, picture)));
        });
        self.loading_picture = Some(rx);
        self.error = None;
    }

    fn load_sound(&mut self, path: PathBuf) {
        let (tx, rx) = std::sync::mpsc::channel();
        let name = file_name(&path);
        std::thread::spawn(move || {
            let result = Decoded::open(&path).map_err(|e| {
                crate::paths::debug_log(&format!("sticker maker: sound: {e:#}"));
                t!("This sound cannot be opened").to_owned()
            });
            let _ = tx.send(result.map(|decoded| (name, decoded)));
        });
        self.loading_sound = Some(rx);
        self.error = None;
    }

    fn busy(&self) -> bool {
        self.loading_picture.is_some() || self.loading_sound.is_some() || self.saving.is_some()
    }

    /// Takes what the background work finished; `true` when a sticker was saved.
    fn poll(&mut self, ctx: &egui::Context) -> bool {
        let mut saved = false;
        if let Some(rx) = &self.loading_picture {
            match rx.try_recv() {
                Ok(Ok((name, picture))) => {
                    self.loading_picture = None;
                    self.set_picture(name, picture);
                }
                Ok(Err(error)) => {
                    self.loading_picture = None;
                    self.error = Some(error);
                }
                Err(TryRecvError::Disconnected) => self.loading_picture = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.loading_sound {
            match rx.try_recv() {
                Ok(Ok((name, decoded))) => {
                    self.loading_sound = None;
                    let length = decoded.seconds().min(clip_sound::MAX_SECONDS);
                    self.sound = Some(SoundClip {
                        name,
                        decoded: Arc::new(decoded),
                        start: 0.0,
                        length,
                        preview: None,
                    });
                    self.saved = None;
                }
                Ok(Err(error)) => {
                    self.loading_sound = None;
                    self.error = Some(error);
                }
                Err(TryRecvError::Disconnected) => self.loading_sound = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(rx) = &self.saving {
            match rx.try_recv() {
                Ok(Ok(done)) => {
                    self.saving = None;
                    self.saved = Some(done);
                    saved = true;
                }
                Ok(Err(error)) => {
                    self.saving = None;
                    self.error = Some(error);
                }
                Err(TryRecvError::Disconnected) => self.saving = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        saved
    }

    /// The preview texture, drawn again when the options changed.
    fn preview(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let source = self.preview_source.as_ref()?;
        let current = self
            .preview
            .as_ref()
            .is_some_and(|(_, drawn)| *drawn == self.options);
        if !current {
            let canvas = make::render(source, &self.options);
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [canvas.width() as usize, canvas.height() as usize],
                canvas.as_raw(),
            );
            let texture = ctx.load_texture("sticker-maker", image, egui::TextureOptions::LINEAR);
            self.preview = Some((texture, self.options.clone()));
        }
        self.preview.as_ref().map(|(texture, _)| texture.clone())
    }

    /// Makes the sticker in the background: the WebP, its sound, the files and the store row.
    fn save(&mut self, db: Arc<Db>) {
        let Some(picture) = self.picture.clone() else {
            return;
        };
        let options = self.options.clone();
        let clip = self
            .sound
            .as_ref()
            .map(|s| s.decoded.clip(s.start, s.length));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = save_sticker(&db, &picture, &options, clip).map_err(|e| {
                crate::paths::debug_log(&format!("sticker maker: {e:#}"));
                match e.downcast_ref::<make::TooHeavy>() {
                    Some(make::TooHeavy::Still) => {
                        t!("The sticker could not be made: the picture does not fit in 100 KB")
                            .to_owned()
                    }
                    Some(make::TooHeavy::Animation) => {
                        t!("The sticker could not be made: the animation does not fit in 500 KB")
                            .to_owned()
                    }
                    None => t!("The sticker could not be made: {error}", error = e),
                }
            });
            let _ = tx.send(result);
        });
        self.saving = Some(rx);
        self.error = None;
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The maker's work: the WebP (an animation when it has a sound), the Ogg Opus sound, the files
/// in the stickers folder and the sticker in the store, as one made here.
fn save_sticker(
    db: &Db,
    picture: &Picture,
    options: &Options,
    clip: Option<Vec<i16>>,
) -> anyhow::Result<Saved> {
    let exif = make::sticker_exif(PACK_ID, PACK_NAME, PACK_NAME);
    let made = make::make(picture, options, clip.is_some(), &exif)?;
    let hash = stickers::filehash(&made.webp);
    let path = stickers::file_path(&hash);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, &made.webp)?;
    crate::session::write_preview(&made.webp, PREVIEW_SIDE, &preview_path(&path))?;
    let sound = match clip {
        Some(samples) => {
            let encoded = clip_sound::encode(&samples)?;
            let sound_path = stickers::sound_path(&hash);
            std::fs::write(&sound_path, &encoded.ogg)?;
            Some(Sound {
                media: None,
                sha256: stickers::sha256(&encoded.ogg),
                seconds: encoded.seconds,
                waveform: encoded.waveform,
                file: Some(sound_path),
            })
        }
        None => None,
    };
    let now = crate::paths::now_secs();
    let has_sound = sound.is_some();
    db.write(|b| {
        let mut sticker = b
            .sticker(&hash)?
            .unwrap_or_else(|| Sticker::new(hash.clone(), Origin::Created));
        sticker.origin = Origin::Created;
        sticker.created_ts = now;
        sticker.width = stickers::SIDE;
        sticker.height = stickers::SIDE;
        sticker.animated = made.animated;
        sticker.file = Some(path.clone());
        sticker.sound = sound;
        b.put_sticker(&sticker)
    })?;
    Ok(Saved {
        hash,
        bytes: made.webp.len(),
        animated: made.animated,
        sound: has_sound,
    })
}

fn open_maker(app: &mut App, chat_id: &str) {
    app.stickers.maker = Some(Maker::new(chat_id.to_owned()));
}

/// A picture pasted while the maker is open goes into it.
pub fn pasted(app: &mut App, path: Option<PathBuf>) {
    let Some(maker) = app.stickers.maker.as_mut() else {
        return;
    };
    match path {
        Some(path) if is_picture(&path) => maker.load_picture(path),
        Some(_) => maker.error = Some(t!("That is not a picture").to_owned()),
        None => {}
    }
}

fn is_picture(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|e| PICTURES.contains(&e.as_str()))
}

/// The maker's dialog, over the chat. Drawn before the rest of the chat, so Escape closes it (or
/// the temporary host) first.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let open = app.open.clone();
    if app
        .stickers
        .maker
        .as_ref()
        .is_some_and(|m| Some(&m.chat) != open.as_ref())
    {
        app.stickers.maker = None;
    }
    if app.stickers.maker.is_some()
        && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.stickers.maker = None;
        app.focus_composer = true;
    }
    if app.stickers.maker.is_none() {
        return;
    }
    let chat_title = app
        .stickers
        .maker
        .as_ref()
        .map(|maker| app.chat_title_for(&maker.chat))
        .unwrap_or_default();
    let (action, saved) = {
        let maker = app.stickers.maker.as_mut().expect("checked above");
        let saved = maker.poll(ctx);
        let mut action = MakerAction::None;
        modal(ctx, "sticker-maker", 600.0, |ui| {
            action = maker_dialog(ui, maker, &chat_title);
        });
        (action, saved)
    };
    match action {
        MakerAction::None => {}
        MakerAction::Close => app.stickers.maker = None,
        MakerAction::Save => {
            let db = app.db.clone();
            if let Some(maker) = app.stickers.maker.as_mut() {
                maker.save(db);
            }
        }
        MakerAction::Send(hash) => {
            let chat = app.stickers.maker.take().map(|m| m.chat);
            if let Some(chat) = chat {
                send(app, &chat, &hash);
            }
        }
        MakerAction::Another => {
            if let Some(maker) = app.stickers.maker.as_mut() {
                *maker = Maker::new(maker.chat.clone());
            }
        }
        MakerAction::Paste => pasted(app, crate::clipboard::picture()),
    }
    if saved {
        app.stickers.changed();
    }
}

enum MakerAction {
    None,
    Close,
    Save,
    Send(String),
    Another,
    Paste,
}

fn maker_dialog(ui: &mut Ui, maker: &mut Maker, chat_title: &str) -> MakerAction {
    let mut action = MakerAction::None;
    if title(ui, t!("Create a sticker")) {
        return MakerAction::Close;
    }
    ui.add_space(10.0);
    ui.horizontal_top(|ui| {
        // The preview, on a checkerboard so transparency shows.
        ui.vertical(|ui| {
            let side = 260.0;
            let (rect, response) = ui.allocate_exact_size(vec2(side, side), Sense::click());
            checkerboard(ui, rect);
            match maker.preview(ui.ctx()) {
                Some(texture) => {
                    egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                        .paint_at(ui, rect);
                }
                None => {
                    let busy = maker.loading_picture.is_some();
                    ui.painter().text(
                        rect.center() - vec2(0.0, 10.0),
                        Align2::CENTER_CENTER,
                        if busy { "…" } else { glyph::PHOTOS },
                        if busy {
                            theme::bold(22.0)
                        } else {
                            theme::icon(26.0)
                        },
                        theme::MUTED,
                    );
                    if !busy {
                        // Wrapped under the icon when a language says it longer.
                        let mut job = egui::text::LayoutJob::simple(
                            t!("Choose a picture or paste one").to_owned(),
                            egui::FontId::proportional(12.5),
                            theme::MUTED,
                            side - 24.0,
                        );
                        job.halign = Align::Center;
                        let galley = ui.painter().layout_job(job);
                        let first_line = galley.rows.first().map_or(0.0, |row| row.height());
                        ui.painter().galley(
                            pos2(rect.center().x, rect.center().y + 22.0 - first_line / 2.0),
                            galley,
                            theme::MUTED,
                        );
                    }
                    if response.clicked() {
                        pick_picture(maker);
                    }
                }
            }
            ui.add_space(4.0);
            let detail = match &maker.picture {
                Some(picture) if picture.animated() => tn!(
                    "{name} · {n} frame, {seconds} s|{name} · {n} frames, {seconds} s",
                    n = picture.frames.len(),
                    name = maker.source,
                    seconds = format!("{:.1}", picture.duration().as_secs_f32()),
                ),
                Some(_) => maker.source.clone(),
                None => t!("512 × 512 WebP, like WhatsApp's").to_owned(),
            };
            ui.set_max_width(side);
            ui.add(
                egui::Label::new(RichText::new(detail).size(12.0).color(theme::MUTED)).truncate(),
            );
        });
        ui.add_space(16.0);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            if let Some(saved) = maker.saved.clone() {
                action = saved_view(ui, &saved, chat_title);
            } else {
                action = options_view(ui, maker);
            }
        });
    });
    action
}

fn pick_picture(maker: &mut Maker) {
    if let Some(path) = rfd::FileDialog::new()
        .add_filter(t!("Pictures and GIFs"), &PICTURES)
        .pick_file()
    {
        maker.load_picture(path);
    }
}

fn options_view(ui: &mut Ui, maker: &mut Maker) -> MakerAction {
    let mut action = MakerAction::None;
    let enabled = !maker.busy();
    caption(ui, t!("Picture"));
    ui.horizontal_wrapped(|ui| {
        if small_button(ui, t!("Choose…")).clicked() {
            pick_picture(maker);
        }
        if small_button(ui, t!("Paste")).clicked() {
            action = MakerAction::Paste;
        }
    });
    ui.add_space(8.0);
    caption(ui, t!("Framing"));
    ui.horizontal_wrapped(|ui| {
        if choice(ui, maker.options.framing == Framing::Fit, t!("Fit")).clicked() {
            maker.options.framing = Framing::Fit;
        }
        if choice(ui, maker.options.framing == Framing::Fill, t!("Fill")).clicked() {
            maker.options.framing = Framing::Fill;
        }
    });
    ui.add_space(8.0);
    caption(ui, t!("Caption"));
    egui::Frame::new()
        .fill(theme::INPUT)
        .corner_radius(8.0)
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.add(
                TextEdit::singleline(&mut maker.options.caption)
                    .hint_text(t!("Text on the sticker"))
                    .frame(egui::Frame::NONE)
                    .char_limit(80)
                    .desired_width(ui.available_width()),
            );
        });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if choice(ui, maker.options.place == Place::Top, t!("Top")).clicked() {
            maker.options.place = Place::Top;
        }
        if choice(ui, maker.options.place == Place::Bottom, t!("Bottom")).clicked() {
            maker.options.place = Place::Bottom;
        }
    });
    ui.add_space(8.0);
    caption(ui, t!("Sound"));
    sound_view(ui, maker);
    ui.add_space(12.0);
    if let Some(error) = &maker.error {
        ui.label(RichText::new(error).size(12.5).color(theme::RED));
        ui.add_space(4.0);
    }
    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
        let ready = maker.picture.is_some() && enabled;
        let label = if maker.saving.is_some() {
            t!("Making…")
        } else {
            t!("Save")
        };
        let save = ui.add_enabled(
            ready,
            egui::Button::new(
                RichText::new(label)
                    .font(theme::bold(14.5))
                    .color(theme::CHAT),
            )
            .fill(theme::ACCENT)
            .corner_radius(16.0)
            .min_size(vec2(96.0, 32.0)),
        );
        if save.clicked() {
            action = MakerAction::Save;
        }
    });
    action
}

fn sound_view(ui: &mut Ui, maker: &mut Maker) {
    if maker.loading_sound.is_some() {
        muted(ui, t!("Opening the sound…"));
        return;
    }
    let Some(clip) = maker.sound.as_mut() else {
        if small_button(ui, t!("Add sound…")).clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter(t!("Sounds"), &SOUNDS)
                .pick_file()
        {
            maker.load_sound(path);
        }
        muted(
            ui,
            t!("MP3, M4A, WAV or Ogg; up to 10 seconds, played on a tap"),
        );
        return;
    };
    let mut remove = false;
    ui.horizontal(|ui| {
        let playing = clip.preview.as_ref().is_some_and(Voice::playing);
        let icon = if playing { glyph::PAUSE } else { glyph::PLAY };
        if icon_button(ui, icon, t!("Listen"), 28.0).clicked() {
            if playing {
                if let Some(preview) = &clip.preview {
                    preview.pause();
                }
            } else {
                clip.preview = listen(ui.ctx(), clip);
            }
        }
        if playing {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        ui.add(
            egui::Label::new(RichText::new(&clip.name).size(13.0).color(theme::TEXT)).truncate(),
        );
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            remove = icon_button(ui, glyph::CLOSE, t!("Remove the sound"), 26.0).clicked();
        });
    });
    let total = clip.decoded.seconds();
    let longest = total.min(clip_sound::MAX_SECONDS);
    let shortest = clip_sound::MIN_SECONDS.min(longest);
    // Room for the value and the label at the slider's right; a label longer than the English
    // "length" (other languages) takes its extra width from the slider.
    let label_width = |text: &str| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        ui.painter()
            .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
            .size()
            .x
    };
    let longer =
        (label_width(t!("length")).max(label_width(t!("start"))) - label_width("length")).max(0.0);
    ui.spacing_mut().slider_width = (ui.available_width() - 110.0 - longer).max(80.0);
    let mut changed = ui
        .add(
            egui::Slider::new(&mut clip.length, shortest..=longest)
                .text(t!("length"))
                .fixed_decimals(1)
                .suffix(" s"),
        )
        .changed();
    let latest = (total - clip.length).max(0.0);
    clip.start = clip.start.min(latest);
    changed |= ui
        .add_enabled(
            latest > 0.0,
            egui::Slider::new(&mut clip.start, 0.0..=latest.max(0.01))
                .text(t!("start"))
                .fixed_decimals(1)
                .suffix(" s"),
        )
        .changed();
    if changed {
        clip.preview = None;
    }
    if remove {
        maker.sound = None;
    }
}

/// Plays the clip as it will be sent (encoded the same way).
fn listen(ctx: &egui::Context, clip: &SoundClip) -> Option<Voice> {
    let samples = clip.decoded.clip(clip.start, clip.length);
    let encoded = clip_sound::encode(&samples).ok()?;
    let path = std::env::temp_dir().join("chigosapp-sticker-sound.ogg");
    std::fs::write(&path, &encoded.ogg).ok()?;
    Some(Voice::open(ctx, &path))
}

fn saved_view(ui: &mut Ui, saved: &Saved, chat_title: &str) -> MakerAction {
    let mut action = MakerAction::None;
    ui.add_space(30.0);
    // The tick from the icon font: the text fonts lack it.
    let mut heading = egui::text::LayoutJob::default();
    let format = |font_id: egui::FontId| egui::TextFormat {
        font_id,
        color: theme::BRIGHT,
        valign: egui::Align::Center,
        ..Default::default()
    };
    heading.append(glyph::CHECK, 0.0, format(theme::icon(15.0)));
    heading.append(t!("Saved to Created"), 10.0, format(theme::bold(16.0)));
    ui.label(heading);
    let size = (saved.bytes as f32 / 1024.0).ceil();
    let detail = match (saved.animated, saved.sound) {
        (_, true) => t!("{size} KB · animated, with sound", size = size),
        (true, false) => t!("{size} KB · animated", size = size),
        (false, false) => t!("{size} KB · still", size = size),
    };
    muted(ui, &detail);
    ui.add_space(14.0);
    let to = if chat_title.is_empty() {
        t!("Send it to this chat?").to_owned()
    } else {
        t!("Send it to {chat}?", chat = chat_title)
    };
    ui.label(RichText::new(to).size(13.5).color(theme::TEXT));
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        if crate::ui::attach::send_button(ui, true).clicked() {
            action = MakerAction::Send(saved.hash.clone());
        }
        if small_button(ui, t!("Make another")).clicked() {
            action = MakerAction::Another;
        }
        if small_button(ui, t!("Done")).clicked() {
            action = MakerAction::Close;
        }
    });
    action
}

/// A pill that is lit when chosen.
fn choice(ui: &mut Ui, selected: bool, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(13.0).color(if selected {
            theme::CHAT
        } else {
            theme::TEXT
        }))
        .fill(if selected { theme::ACCENT } else { theme::BAR })
        .stroke(Stroke::new(
            1.0,
            if selected { theme::ACCENT } else { theme::LINE },
        ))
        .corner_radius(14.0)
        .min_size(vec2(64.0, 28.0)),
    )
}

/// Grey squares under a transparent picture.
fn checkerboard(ui: &Ui, rect: Rect) {
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), Color32::from_gray(58));
    let square = 13.0;
    let columns = (rect.width() / square).ceil() as i32;
    let rows = (rect.height() / square).ceil() as i32;
    for row in 0..rows {
        for column in 0..columns {
            if (row + column) % 2 == 0 {
                continue;
            }
            let min = rect.min + vec2(column as f32 * square, row as f32 * square);
            painter.rect_filled(
                Rect::from_min_size(min, vec2(square, square)).intersect(rect),
                0.0,
                Color32::from_gray(84),
            );
        }
    }
}

// ---- Demo scenes -----------------------------------------------------------------------------

/// `--demo-chat stickers`: the smiley panel open on its stickers tab. `--demo-chat sticker-maker`: the
/// maker with a picture, a caption and a sound.
pub fn demo(app: &mut App, scene: &str) {
    let Some(chat) = app.open.clone() else {
        return;
    };
    match scene {
        "stickers" => {
            if let Some((key, sound)) = crate::demo::stickers::fill(app) {
                app.stickers.sounds.insert(key, SoundFile::Ready(sound));
            }
            app.expressions
                .open(chat, crate::ui::expressions::Tab::Stickers);
            app.stickers.changed();
        }
        "sticker-maker" => {
            let mut maker = Maker::new(chat);
            maker.set_picture(
                "beach-sunset.png".to_owned(),
                crate::demo::stickers::maker_picture(),
            );
            maker.options.caption = "when the build passes".to_owned();
            maker.options.place = Place::Bottom;
            maker.sound = Some(SoundClip {
                name: "applause.mp3".to_owned(),
                decoded: Arc::new(crate::demo::stickers::maker_sound()),
                start: 1.5,
                length: 6.0,
                preview: None,
            });
            app.stickers.maker = Some(maker);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tab_downloads_a_few_stickers_at_a_time_and_drops_failed_ones() {
        let mut panel = StickerPanel::default();
        let hashes: Vec<String> = (0..FETCHES_AT_ONCE + 2).map(|n| n.to_string()).collect();
        for hash in &hashes[..FETCHES_AT_ONCE] {
            assert!(panel.may_fetch(hash));
        }
        // The rest wait for a turn.
        assert!(!panel.may_fetch(&hashes[FETCHES_AT_ONCE]));
        panel.file_arrived(hashes[0].clone(), true);
        panel.file_arrived(hashes[1].clone(), false);
        assert!(panel.failed.contains(&hashes[1]));
        assert!(!panel.failed.contains(&hashes[0]));
        assert!(panel.may_fetch(&hashes[FETCHES_AT_ONCE]));
        assert!(panel.may_fetch(&hashes[FETCHES_AT_ONCE + 1]));
        // Each is asked for once per run, failed or not.
        assert!(!panel.may_fetch(&hashes[1]));
        panel.file_arrived(hashes[2].clone(), true);
        assert!(!panel.may_fetch(&hashes[1]));
    }

    #[test]
    fn the_maker_saves_a_sound_sticker_to_created() {
        let db = Db::memory().unwrap();
        let picture = Picture::still(image::RgbaImage::from_pixel(
            300,
            200,
            image::Rgba([200, 60, 90, 255]),
        ));
        let options = Options {
            caption: "test".to_owned(),
            ..Options::default()
        };
        let clip: Vec<i16> = (0..crate::playback::voice::RATE as usize * 2)
            .map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16)
            .collect();
        let saved = save_sticker(&db, &picture, &options, Some(clip)).unwrap();
        assert!(saved.animated && saved.sound);
        let created = db.stickers(Section::Created, 10).unwrap();
        assert_eq!(created.len(), 1);
        let sticker = &created[0];
        assert_eq!(sticker.hash, saved.hash);
        assert_eq!(sticker.origin, Origin::Created);
        let file = sticker.local_file().expect("the WebP is kept");
        assert_eq!(
            stickers::filehash(&std::fs::read(file).unwrap()),
            saved.hash
        );
        assert!(preview_path(file).exists());
        let sound = sticker.sound.as_ref().expect("with its sound");
        assert_eq!(sound.seconds, 2);
        assert!(sound.local_file().is_some());
        crate::session::delete_sticker_files(sticker);
        assert!(!file.exists());
    }
}
