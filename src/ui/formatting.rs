//! The composer's formatting, as in WhatsApp Desktop: Ctrl+B bold, Ctrl+I italic, Ctrl+Shift+X
//! strikethrough and Ctrl+Shift+M monospace wrap the selection in WhatsApp's markers (or put a
//! pair at the cursor), the right-click menu does the same, and the text shows formatted while it
//! is typed.

use std::sync::Arc;

use egui::text::{CCursor, CCursorRange, CharIndex};
use egui::{Color32, Galley, Id, Key, Modifiers, TextBuffer, Ui};

use crate::markup;
use crate::theme;

struct Format {
    /// Its name in the menu, in the interface's language.
    label: fn() -> &'static str,
    marker: &'static str,
    modifiers: Modifiers,
    key: Key,
    shortcut: &'static str,
}

const SHIFT_COMMAND: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

const FORMATS: [Format; 4] = [
    Format {
        label: || t!("Bold"),
        marker: "*",
        modifiers: Modifiers::COMMAND,
        key: Key::B,
        shortcut: "Ctrl+B",
    },
    Format {
        label: || t!("Italic"),
        marker: "_",
        modifiers: Modifiers::COMMAND,
        key: Key::I,
        shortcut: "Ctrl+I",
    },
    Format {
        label: || t!("Strikethrough"),
        marker: "~",
        modifiers: SHIFT_COMMAND,
        key: Key::X,
        shortcut: "Ctrl+Shift+X",
    },
    Format {
        label: || t!("Monospace"),
        marker: "```",
        modifiers: SHIFT_COMMAND,
        key: Key::M,
        shortcut: "Ctrl+Shift+M",
    },
];

/// Applies a formatting shortcut pressed in the composer `id`. Returns whether the text changed.
pub fn shortcuts(ui: &Ui, id: Id, draft: &mut String) -> bool {
    if !ui.memory(|m| m.has_focus(id)) {
        return false;
    }
    for format in &FORMATS {
        if ui.input_mut(|i| i.consume_key(format.modifiers, format.key)) {
            wrap(ui, id, draft, format.marker);
            return true;
        }
    }
    false
}

/// The composer's right-click menu: the formats, for the selection. Returns whether the text
/// changed.
pub fn menu(ui: &mut Ui, id: Id, draft: &mut String) -> bool {
    let mut changed = false;
    for format in &FORMATS {
        if ui
            .add(egui::Button::new((format.label)()).shortcut_text(format.shortcut))
            .clicked()
        {
            wrap(ui, id, draft, format.marker);
            changed = true;
            ui.close();
        }
    }
    changed
}

/// Lays the composer's text out formatted, markers and all, with the names of the people it
/// mentions (`mentioned`, see [`crate::mentions::ranges`]) in the mention color.
pub fn layouter(
    size: f32,
    color: Color32,
    mentioned: Vec<(String, String)>,
) -> impl FnMut(&Ui, &dyn TextBuffer, f32) -> Arc<Galley> {
    move |ui, text, wrap| {
        let text = text.as_str();
        let mut job = markup::layout_editing(text, size, color, wrap);
        if !mentioned.is_empty() {
            markup::tint(
                &mut job,
                &crate::mentions::ranges(text, &mentioned),
                theme::LINK,
            );
        }
        ui.fonts_mut(|f| f.layout_job(job))
    }
}

/// Puts `marker` on both sides of the selection and keeps the words selected; with nothing
/// selected, puts a pair at the cursor with the cursor between them.
fn wrap(ui: &Ui, id: Id, draft: &mut String, marker: &str) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    let [start, end] = selection(state.cursor.char_range(), draft);
    let width = marker.chars().count();
    draft.insert_text(marker, CharIndex(end));
    draft.insert_text(marker, CharIndex(start));
    state.cursor.set_char_range(Some(CCursorRange::two(
        CCursor::new(start + width),
        CCursor::new(end + width),
    )));
    state.store(ui.ctx(), id);
    ui.memory_mut(|m| m.request_focus(id));
}

/// The selected characters, start first; the end of the text when there is no cursor yet.
fn selection(range: Option<CCursorRange>, text: &str) -> [usize; 2] {
    let len = text.chars().count();
    range.map_or([len, len], |range| {
        let [a, b] = range.sorted_cursors();
        [a.index.0.min(len), b.index.0.min(len)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrapped(text: &str, range: Option<(usize, usize)>, marker: &str) -> String {
        let mut text = text.to_owned();
        let range = range.map(|(a, b)| CCursorRange::two(CCursor::new(a), CCursor::new(b)));
        let [start, end] = selection(range, &text);
        text.insert_text(marker, CharIndex(end));
        text.insert_text(marker, CharIndex(start));
        text
    }

    #[test]
    fn wraps_the_selection_or_the_cursor() {
        assert_eq!(wrapped("hola che", Some((5, 8)), "*"), "hola *che*");
        assert_eq!(wrapped("hola che", Some((8, 5)), "_"), "hola _che_");
        assert_eq!(wrapped("año", Some((0, 3)), "~"), "~año~");
        assert_eq!(wrapped("x", None, "```"), "x``````");
        assert_eq!(wrapped("ab", Some((1, 1)), "*"), "a**b");
    }
}
