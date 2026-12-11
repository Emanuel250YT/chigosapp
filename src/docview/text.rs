//! Text files for the viewer: the first megabytes decoded (UTF-8, UTF-16 with a byte order mark,
//! or Windows-1252 as spreadsheets save CSV), tabs expanded, and split into rows the view draws
//! one by one. Pure logic, unit-tested.

use std::io::Read;
use std::path::Path;

/// Only the start of bigger files is shown.
pub const LIMIT: usize = 2 * 1024 * 1024;
/// Longer lines continue on the next rows, so a minified file still lays out quickly.
const ROW_CHARS: usize = 1000;
const TAB: usize = 4;

/// One drawn row: a line, or a piece of a long one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    /// Byte range in `TextDoc::text`.
    pub start: u32,
    pub end: u32,
    /// The line's number (from 1) on its first row; 0 on the rows that continue it.
    pub line: u32,
}

pub struct TextDoc {
    pub text: String,
    pub rows: Vec<Row>,
    /// Lines in the shown text.
    pub lines: u32,
    /// The longest row, in characters.
    pub widest: usize,
    /// The file is bigger than what is shown: its full size in bytes.
    pub cut: Option<u64>,
}

impl TextDoc {
    /// The first [`LIMIT`] bytes of `path`.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let size = std::fs::metadata(path)?.len();
        let mut bytes = Vec::with_capacity((size as usize).min(LIMIT));
        std::fs::File::open(path)?
            .take(LIMIT as u64)
            .read_to_end(&mut bytes)?;
        let cut = (size > bytes.len() as u64).then_some(size);
        Ok(Self::new(&decode(&bytes), cut))
    }

    pub fn new(text: &str, cut: Option<u64>) -> Self {
        let text = clean(text);
        let mut rows = Vec::new();
        let mut widest = 0;
        let mut lines = 0;
        let mut start = 0;
        for line in text.split('\n') {
            lines += 1;
            let mut first = true;
            let mut row_start = start;
            let mut chars = 0;
            for (offset, _) in line.char_indices() {
                if chars == ROW_CHARS {
                    rows.push(Row {
                        start: row_start as u32,
                        end: (start + offset) as u32,
                        line: if first { lines } else { 0 },
                    });
                    first = false;
                    row_start = start + offset;
                    chars = 0;
                }
                chars += 1;
            }
            widest = widest.max(if first { chars } else { ROW_CHARS });
            rows.push(Row {
                start: row_start as u32,
                end: (start + line.len()) as u32,
                line: if first { lines } else { 0 },
            });
            start += line.len() + 1;
        }
        // A final line break does not start another line.
        if text.ends_with('\n') && rows.len() > 1 {
            rows.pop();
            lines -= 1;
        }
        Self {
            text,
            rows,
            lines,
            widest,
            cut,
        }
    }

    pub fn row(&self, row: &Row) -> &str {
        &self.text[row.start as usize..row.end as usize]
    }
}

/// Bytes as text: UTF-16 by its byte order mark, UTF-8 when valid (a character cut at the end
/// by the size limit is dropped), Windows-1252 otherwise.
pub fn decode(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => bytes.iter().map(|&b| windows_1252(b)).collect(),
    }
}

fn utf16(bytes: &[u8], read: fn([u8; 2]) -> u16) -> String {
    let units = bytes.chunks_exact(2).map(|pair| read([pair[0], pair[1]]));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// One Windows-1252 byte: Latin-1, except for the typographic characters at 0x80–0x9F.
fn windows_1252(byte: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž',
        '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
        '\u{FFFD}', 'ž', 'Ÿ',
    ];
    match byte {
        0x80..=0x9F => HIGH[usize::from(byte - 0x80)],
        _ => char::from(byte),
    }
}

/// Line breaks as `\n`, tabs as spaces up to the next stop, other control characters shown as
/// replacement marks (they have no glyph).
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                    column = 0;
                }
            }
            '\n' => {
                out.push('\n');
                column = 0;
            }
            '\t' => {
                let spaces = TAB - column % TAB;
                out.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            c if c.is_control() => {
                out.push(char::REPLACEMENT_CHARACTER);
                column += 1;
            }
            c => {
                out.push(c);
                column += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::docview::text::{ROW_CHARS, TextDoc, decode};

    fn rows(doc: &TextDoc) -> Vec<(&str, u32)> {
        doc.rows.iter().map(|r| (doc.row(r), r.line)).collect()
    }

    #[test]
    fn lines_and_numbers() {
        let doc = TextDoc::new("one\r\ntwo\n\nfour\n", None);
        assert_eq!(rows(&doc), [("one", 1), ("two", 2), ("", 3), ("four", 4)]);
        assert_eq!(doc.lines, 4);
        assert_eq!(doc.widest, 4);
        let empty = TextDoc::new("", None);
        assert_eq!(rows(&empty), [("", 1)]);
    }

    #[test]
    fn tabs_and_controls() {
        let doc = TextDoc::new("a\tb\n\tc\x07", None);
        assert_eq!(rows(&doc), [("a   b", 1), ("    c\u{FFFD}", 2)]);
    }

    #[test]
    fn long_lines_continue_on_more_rows() {
        let line = "ñ".repeat(ROW_CHARS * 2 + 5);
        let doc = TextDoc::new(&format!("{line}\nend"), None);
        let lines: Vec<u32> = doc.rows.iter().map(|r| r.line).collect();
        assert_eq!(lines, [1, 0, 0, 2]);
        assert_eq!(doc.row(&doc.rows[0]).chars().count(), ROW_CHARS);
        assert_eq!(doc.row(&doc.rows[2]).chars().count(), 5);
        assert_eq!(doc.widest, ROW_CHARS);
    }

    #[test]
    fn decodings() {
        assert_eq!(decode("\u{FEFF}año".as_bytes()), "año");
        assert_eq!(decode(b"\xFF\xFEh\x00\xF1\x00"), "hñ");
        assert_eq!(decode(b"\xFE\xFF\x00h\x00\xF1"), "hñ");
        // Excel's CSV: Windows-1252.
        assert_eq!(decode(b"Se\xF1or;\x80 5"), "Señor;€ 5");
        // The size limit cut a character in half: it is left out.
        assert_eq!(decode(&"añ".as_bytes()[..2]), "a");
    }
}
