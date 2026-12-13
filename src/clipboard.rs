//! Windows' clipboard keys. Ctrl+X, Ctrl+C and Ctrl+V (and Shift+Delete, Ctrl+Insert,
//! Shift+Insert) work everywhere: in text boxes, on selected message text, and Ctrl+V takes
//! whatever was copied last. Copied files and pictures become attachments of the open chat, text
//! goes where the cursor is.
//!
//! eframe's own translation is turned off (`clipboard_shortcuts` in main.rs) because it only
//! pastes text, or a picture when there is no text, and does nothing for copied files.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::Context as _;
use egui::{Event, Key, Modifiers, RawInput};

use crate::app::{App, Auth};
use crate::paths;

/// Pasted pictures are kept this long, enough to send them.
const KEEP_PASTED: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shortcut {
    Cut,
    Copy,
    Paste,
}

/// What one paste brings, from the latest copy.
#[derive(Debug, PartialEq)]
enum Pasted {
    Files(Vec<PathBuf>),
    /// A copied picture, saved as a PNG file.
    Image(PathBuf),
    Text(String),
    Nothing,
}

fn shortcut(key: Key, modifiers: Modifiers) -> Option<Shortcut> {
    let ctrl_only = modifiers.command_only();
    let shift_only = modifiers.shift && !modifiers.ctrl && !modifiers.alt && !modifiers.command;
    match key {
        Key::Cut => Some(Shortcut::Cut),
        Key::Copy => Some(Shortcut::Copy),
        Key::Paste => Some(Shortcut::Paste),
        Key::X if ctrl_only => Some(Shortcut::Cut),
        Key::C if ctrl_only => Some(Shortcut::Copy),
        Key::V if ctrl_only => Some(Shortcut::Paste),
        Key::Delete if shift_only => Some(Shortcut::Cut),
        Key::Insert if ctrl_only => Some(Shortcut::Copy),
        Key::Insert if shift_only => Some(Shortcut::Paste),
        _ => None,
    }
}

/// Turns the clipboard keys of this frame into egui's clipboard events, reading the clipboard
/// for Ctrl+V.
pub fn translate(app: &mut App, ctx: &egui::Context, raw: &mut RawInput) {
    let events = std::mem::take(&mut raw.events);
    for event in events {
        let found = match &event {
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => shortcut(*key, *modifiers),
            _ => None,
        };
        match found {
            None => raw.events.push(event),
            Some(Shortcut::Cut) => raw.events.push(Event::Cut),
            Some(Shortcut::Copy) => raw.events.push(Event::Copy),
            Some(Shortcut::Paste) => paste(app, ctx, raw),
        }
    }
}

fn paste(app: &mut App, ctx: &egui::Context, raw: &mut RawInput) {
    // The sticker maker takes a pasted picture itself; text still goes to its caption.
    if app.stickers.maker_open() {
        match read(true) {
            Pasted::Files(files) => crate::ui::stickers::pasted(app, files.into_iter().next()),
            Pasted::Image(path) => crate::ui::stickers::pasted(app, Some(path)),
            Pasted::Text(text) => raw.events.push(Event::Paste(text)),
            Pasted::Nothing => {}
        }
        return;
    }
    let chat = app.open.clone().filter(|_| app.auth == Auth::LoggedIn);
    match read(chat.is_some()) {
        Pasted::Files(files) => app.attach(files),
        Pasted::Image(path) => app.attach(vec![path]),
        Pasted::Text(text) => match chat {
            // Nothing has the keyboard: the text goes into the message box, like on WhatsApp.
            Some(chat) if ctx.memory(|m| m.focused().is_none()) => {
                app.drafts.entry(chat).or_default().push_str(&text);
                app.focus_composer = true;
            }
            _ => raw.events.push(Event::Paste(text)),
        },
        Pasted::Nothing => {}
    }
}

/// The clipboard's text, if it holds any (for a field that takes only text).
pub fn text() -> Option<String> {
    match read(false) {
        Pasted::Text(text) => Some(text),
        _ => None,
    }
}

/// The clipboard's content. Windows keeps one copy at a time, in several formats; this picks the
/// one that copy meant: files, then a picture unless real text came with it, then text.
fn read(attachments: bool) -> Pasted {
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(clipboard) => clipboard,
        Err(error) => {
            paths::debug_log(&format!("clipboard: {error}"));
            return Pasted::Nothing;
        }
    };
    if attachments && let Ok(files) = clipboard.get().file_list() {
        let files: Vec<PathBuf> = files.into_iter().filter(|p| p.is_file()).collect();
        if !files.is_empty() {
            return Pasted::Files(files);
        }
    }
    let text = clipboard
        .get_text()
        .ok()
        .map(|text| text.replace("\r\n", "\n"))
        .filter(|text| !text.is_empty());
    if attachments
        && text.as_deref().is_none_or(names_a_picture)
        && let Ok(image) = clipboard.get_image()
    {
        match save_png(image.width, image.height, image.bytes.into_owned()) {
            Ok(path) => return Pasted::Image(path),
            Err(error) => paths::debug_log(&format!("clipboard picture: {error:#}")),
        }
    }
    text.map_or(Pasted::Nothing, Pasted::Text)
}

/// A copied picture for the sticker maker's Paste button: a copied file, or a copied picture
/// saved as a PNG.
pub fn picture() -> Option<PathBuf> {
    match read(true) {
        Pasted::Files(files) => files.into_iter().next(),
        Pasted::Image(path) => Some(path),
        Pasted::Text(_) | Pasted::Nothing => None,
    }
}

/// Browsers put a copied picture's address next to it; that is not text anyone meant to paste.
/// Real text that comes with a picture (cells copied from a spreadsheet) wins over the picture.
fn names_a_picture(text: &str) -> bool {
    let text = text.trim();
    !text.contains(char::is_whitespace)
        && ["http://", "https://", "data:image/", "file:"]
            .iter()
            .any(|prefix| text.starts_with(prefix))
}

fn pasted_dir() -> PathBuf {
    paths::data_dir().join("pasted")
}

/// Saves a copied picture (RGBA rows) where the attachment strip can show it and the send can
/// read it.
fn save_png(width: usize, height: usize, mut rgba: Vec<u8>) -> anyhow::Result<PathBuf> {
    // Some programs copy bitmaps whose alpha is all zero: that means opaque, not invisible.
    if rgba.chunks_exact(4).all(|pixel| pixel[3] == 0) {
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
    }
    let picture = image::RgbaImage::from_raw(width as u32, height as u32, rgba)
        .context("the picture's size does not match its pixels")?;
    let dir = pasted_dir();
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    let mut path = dir.join(format!("Pasted image {stamp}.png"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("Pasted image {stamp} ({n}).png"));
        n += 1;
    }
    picture
        .save_with_format(&path, image::ImageFormat::Png)
        .with_context(|| format!("save {}", path.display()))?;
    Ok(path)
}

/// Deletes pasted pictures older than a week.
pub fn forget_old_pastes() {
    forget_older_than(&pasted_dir(), KEEP_PASTED);
}

fn forget_older_than(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|modified| now.duration_since(modified).unwrap_or_default() > age);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_clipboard_keys() {
        let ctrl = Modifiers::COMMAND;
        assert_eq!(shortcut(Key::C, ctrl), Some(Shortcut::Copy));
        assert_eq!(shortcut(Key::X, ctrl), Some(Shortcut::Cut));
        assert_eq!(shortcut(Key::V, ctrl), Some(Shortcut::Paste));
        assert_eq!(shortcut(Key::Insert, ctrl), Some(Shortcut::Copy));
        assert_eq!(
            shortcut(Key::Insert, Modifiers::SHIFT),
            Some(Shortcut::Paste)
        );
        assert_eq!(shortcut(Key::Delete, Modifiers::SHIFT), Some(Shortcut::Cut));
        assert_eq!(shortcut(Key::V, Modifiers::NONE), None);
        assert_eq!(shortcut(Key::V, ctrl | Modifiers::SHIFT), None);
        assert_eq!(shortcut(Key::A, ctrl), None);
    }

    #[test]
    fn a_picture_address_is_not_text() {
        assert!(names_a_picture("https://example.com/cat.png"));
        assert!(names_a_picture("  data:image/png;base64,AAAA "));
        assert!(!names_a_picture("mirá esto https://example.com"));
        assert!(!names_a_picture("12\t34\n56\t78"));
        assert!(!names_a_picture("hola"));
    }

    #[test]
    fn copied_bitmaps_without_alpha_stay_visible() {
        let path = save_png(2, 1, vec![10, 20, 30, 0, 40, 50, 60, 0]).unwrap();
        let saved = image::open(&path).unwrap().to_rgba8();
        assert_eq!(saved.get_pixel(0, 0).0, [10, 20, 30, 255]);
        assert_eq!(saved.get_pixel(1, 0).0, [40, 50, 60, 255]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn old_pastes_are_forgotten() {
        let dir = std::env::temp_dir().join(format!("chigosapp-pasted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("old.png");
        std::fs::write(&file, b"x").unwrap();
        forget_older_than(&dir, Duration::from_secs(3600));
        assert!(file.exists(), "a fresh file stays");
        forget_older_than(&dir, Duration::ZERO);
        std::thread::sleep(Duration::from_millis(20));
        forget_older_than(&dir, Duration::ZERO);
        assert!(!file.exists(), "an old file goes");
        let _ = std::fs::remove_dir_all(dir);
    }
}
