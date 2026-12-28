//! WhatsApp's text formatting: *bold*, _italic_, ~strike~, ```monospace``` and `inline code`,
//! "> " quotes, "* " / "- " bullets and "1. " numbered lists, plus clickable links.

use std::ops::Range;
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId, Galley, Rect, Stroke, pos2, vec2};

use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    mono: bool,
    /// `inline code`, drawn on a faint background.
    code: bool,
    /// A formatting character itself, kept only while editing.
    marker: bool,
}

/// A piece of text with one style.
#[derive(Debug, PartialEq)]
struct Span {
    text: String,
    style: Style,
}

/// Splits text into styled spans. A marker counts only when it opens before a non-space and
/// closes after one, at word boundaries, like WhatsApp does. With `keep_markers` the markers stay
/// in the text as spans of their own (for the composer, whose text cannot change).
fn spans(text: &str, keep_markers: bool) -> Vec<Span> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<Span> = Vec::new();
    let mut style = Style::default();
    let mut current = String::new();
    let mut i = 0;
    let push = |out: &mut Vec<Span>, current: &mut String, style: Style| {
        if !current.is_empty() {
            out.push(Span {
                text: std::mem::take(current),
                style,
            });
        }
    };
    while i < chars.len() {
        // ```block``` and `code`: no formatting inside.
        if chars[i] == '`' {
            let fence = chars[i..].starts_with(&['`', '`', '`']);
            let width = if fence { 3 } else { 1 };
            if let Some(end) = find_close(&chars, i + width, if fence { "```" } else { "`" }) {
                push(&mut out, &mut current, style);
                let code = Style {
                    mono: true,
                    code: !fence,
                    ..style
                };
                let marker = || Span {
                    text: chars[i..i + width].iter().collect(),
                    style: Style {
                        marker: true,
                        ..code
                    },
                };
                if keep_markers {
                    out.push(marker());
                }
                out.push(Span {
                    text: chars[i + width..end].iter().collect(),
                    style: code,
                });
                if keep_markers {
                    out.push(marker());
                }
                i = end + width;
                continue;
            }
        }
        let c = chars[i];
        let toggle: Option<fn(&mut Style)> = match c {
            '*' => Some(|s| s.bold = !s.bold),
            '_' => Some(|s| s.italic = !s.italic),
            '~' => Some(|s| s.strike = !s.strike),
            _ => None,
        };
        if let Some(toggle) = toggle {
            let before = if i == 0 { None } else { Some(chars[i - 1]) };
            let after = chars.get(i + 1).copied();
            let is_on = match c {
                '*' => style.bold,
                '_' => style.italic,
                _ => style.strike,
            };
            let opens = !is_on
                && before.is_none_or(|b| !b.is_alphanumeric())
                && after.is_some_and(|a| !a.is_whitespace())
                && chars[i + 1..].contains(&c);
            let closes = is_on
                && before.is_some_and(|b| !b.is_whitespace())
                && after.is_none_or(|a| !a.is_alphanumeric());
            if opens || closes {
                push(&mut out, &mut current, style);
                if keep_markers {
                    // A marker takes the style of the words it wraps.
                    let mut shown = style;
                    if opens {
                        toggle(&mut shown);
                    }
                    out.push(Span {
                        text: c.to_string(),
                        style: Style {
                            marker: true,
                            ..shown
                        },
                    });
                }
                toggle(&mut style);
                i += 1;
                continue;
            }
        }
        current.push(c);
        i += 1;
    }
    push(&mut out, &mut current, style);
    // An opener that never closed: show it as typed.
    out
}

fn find_close(chars: &[char], from: usize, marker: &str) -> Option<usize> {
    let marker: Vec<char> = marker.chars().collect();
    (from..chars.len()).find(|&j| j > from && chars[j..].starts_with(&marker))
}

/// Byte ranges of links in `text`.
pub fn links(text: &str) -> Vec<(Range<usize>, String)> {
    let mut found = Vec::new();
    let mut start = 0;
    for (index, _) in text
        .match_indices(|c: char| c.is_whitespace())
        .chain(std::iter::once((text.len(), "")))
    {
        let word = &text[start..index];
        let trimmed = word.trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '"', '\'']);
        let url = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            Some(trimmed.to_owned())
        } else if trimmed.starts_with("www.") && trimmed.len() > 4 {
            Some(format!("https://{trimmed}"))
        } else {
            None
        };
        if let Some(url) = url {
            found.push((start..start + trimmed.len(), url));
        }
        start = index + text[index..].chars().next().map_or(0, char::len_utf8);
    }
    found
}

/// The laid-out text, where its links are (byte ranges in the job's text) and which of its lines
/// are quotes or list items (for [`shape`]).
pub struct Rich {
    pub job: LayoutJob,
    pub links: Vec<(Range<usize>, String)>,
    /// Where the names swapped in are, and which of them.
    pub mentions: Vec<(Range<usize>, usize)>,
    pub lines: Vec<Line>,
}

/// How a line of a message is drawn besides its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// "> text": dimmed, set in behind a bar.
    Quote,
    /// "* text" and "- text" (drawn with a bullet) or "1. text": rows it wraps onto line up after
    /// the marker, which is this many characters long.
    Item { marker: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Line {
    /// Which line of the text, counting from 0.
    pub index: usize,
    pub kind: LineKind,
}

fn line_kind(line: &str) -> Option<(LineKind, &str)> {
    if let Some(rest) = line.strip_prefix("> ") {
        return Some((LineKind::Quote, rest));
    }
    if let Some(rest) = line.strip_prefix("* ").or_else(|| line.strip_prefix("- ")) {
        return Some((LineKind::Item { marker: 2 }, rest));
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    let rest = line[digits..].strip_prefix(". ")?;
    (1..=3)
        .contains(&digits)
        .then_some((LineKind::Item { marker: digits + 2 }, rest))
}

/// Reads the line formats: quote marks come off and bullets become "•". Lines inside a
/// ```block``` are left alone.
fn line_formats(text: &str) -> (String, Vec<Line>) {
    let mut out = String::with_capacity(text.len());
    let mut lines = Vec::new();
    let mut fenced = false;
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        match line_kind(line).filter(|_| !fenced) {
            Some((kind, rest)) => {
                match kind {
                    LineKind::Quote => {}
                    LineKind::Item { .. } if line.starts_with(['*', '-']) => out.push_str("• "),
                    LineKind::Item { marker } => out.push_str(&line[..marker]),
                }
                out.push_str(rest);
                lines.push(Line { index, kind });
            }
            None => out.push_str(line),
        }
        if line.matches("```").count() % 2 == 1 {
            fenced = !fenced;
        }
    }
    (out, lines)
}

/// How far quotes are set in, past their bar.
const QUOTE_INDENT: f32 = 12.0;

/// Moves the rows of quotes and list items right: quotes behind their bar, the rows a list item
/// wraps onto under its first word. Returns the galley and the quote bars (in galley
/// coordinates) to paint behind it. The galley may grow wider than it was laid out for, by the
/// indent.
pub fn shape(galley: Arc<Galley>, lines: &[Line]) -> (Arc<Galley>, Vec<Rect>) {
    if lines.is_empty() {
        return (galley, Vec::new());
    }
    let mut shaped = (*galley).clone();
    let mut bars: Vec<Rect> = Vec::new();
    let mut line = 0;
    let mut first_row = true;
    let mut hang = 0.0;
    for placed in &mut shaped.rows {
        match lines.iter().find(|l| l.index == line).map(|l| l.kind) {
            Some(LineKind::Quote) => {
                placed.pos.x += QUOTE_INDENT;
                let bar =
                    Rect::from_min_size(pos2(1.0, placed.pos.y), vec2(3.0, placed.row.size.y));
                match bars.last_mut() {
                    Some(last) if (last.bottom() - bar.top()).abs() < 1.0 => {
                        *last = last.union(bar)
                    }
                    _ => bars.push(bar),
                }
            }
            Some(LineKind::Item { marker }) => {
                if first_row {
                    hang = placed
                        .row
                        .glyphs
                        .get(marker)
                        .map_or(0.0, |g| g.pos.x.round());
                } else {
                    placed.pos.x += hang;
                }
            }
            None => {}
        }
        first_row = placed.ends_with_newline;
        if placed.ends_with_newline {
            line += 1;
        }
    }
    let right = shaped
        .rows
        .iter()
        .map(|r| r.rect().right())
        .fold(shaped.rect.right(), f32::max);
    shaped.mesh_bounds.max.x += right - shaped.rect.right();
    shaped.rect.max.x = right;
    (Arc::new(shaped), bars)
}

/// The text as it reads once formatted, without the markers (for one-line previews).
pub fn plain(text: &str) -> String {
    let (text, _) = line_formats(text);
    spans(&text, false).into_iter().map(|s| s.text).collect()
}

/// The composer's text: formatting shows as it will be sent, markers and all (faint), so the
/// text stays exactly what was typed.
pub fn layout_editing(text: &str, size: f32, color: Color32, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    for span in spans(text, true) {
        let mut format = text_format(span.style, size, color);
        if span.style.marker {
            format.color = theme::FAINT;
            format.background = Color32::TRANSPARENT;
        }
        job.append(&span.text, 0.0, format);
    }
    job
}

/// Colors parts of a text already laid out (byte ranges), splitting its sections where they
/// start and end.
pub fn tint(job: &mut LayoutJob, ranges: &[Range<usize>], color: Color32) {
    if ranges.is_empty() {
        return;
    }
    let mut sections = Vec::with_capacity(job.sections.len() + 2 * ranges.len());
    for section in job.sections.drain(..) {
        let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
        let mut cuts = vec![start, end];
        cuts.extend(
            ranges
                .iter()
                .flat_map(|range| [range.start, range.end])
                .filter(|edge| *edge > start && *edge < end),
        );
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let mut piece = section.clone();
            piece.byte_range = egui::text::ByteIndex(pair[0])..egui::text::ByteIndex(pair[1]);
            if ranges
                .iter()
                .any(|range| range.start <= pair[0] && pair[1] <= range.end)
            {
                piece.format.color = color;
            }
            sections.push(piece);
        }
    }
    job.sections = sections;
}

fn text_format(style: Style, size: f32, color: Color32) -> TextFormat {
    let font_id = if style.mono {
        FontId::new(size - 1.0, FontFamily::Monospace)
    } else if style.bold {
        theme::bold(size)
    } else {
        FontId::proportional(size)
    };
    TextFormat {
        font_id,
        color,
        italics: style.italic,
        strikethrough: if style.strike {
            Stroke::new(1.0, color)
        } else {
            Stroke::NONE
        },
        background: if style.code {
            Color32::from_white_alpha(20)
        } else {
            Color32::TRANSPARENT
        },
        ..Default::default()
    }
}

const MARK_OPEN: char = '\u{E000}';
const MARK_CLOSE: char = '\u{E001}';

/// Stands in for the `index`th name of [`layout`]'s `names` inside the text (private-use
/// characters, so neither formatting nor link detection reads them).
pub fn placeholder(index: usize) -> String {
    format!("{MARK_OPEN}{index}{MARK_CLOSE}")
}

/// Lays out WhatsApp-formatted text. Placeholders from [`placeholder`] are replaced by `names`
/// after formatting and links were read, drawn in the mention color.
pub fn layout(text: &str, size: f32, color: Color32, wrap: f32, names: &[String]) -> Rich {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let (text, lines) = line_formats(text);
    let mut plain = String::new();
    for span in spans(&text, false) {
        plain.push_str(&span.text);
        job.append(&span.text, 0.0, text_format(span.style, size, color));
    }
    // Color the links in place (sections are split where a link starts or ends). A "link" that
    // runs into a mention placeholder is not one.
    let found: Vec<(Range<usize>, String)> = links(&plain)
        .into_iter()
        .filter(|(_, url)| !url.contains([MARK_OPEN, MARK_CLOSE]))
        .collect();
    // Quotes are dimmed the same way.
    let mut quotes: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    for (index, line) in plain.split('\n').enumerate() {
        if lines
            .iter()
            .any(|l| l.index == index && l.kind == LineKind::Quote)
        {
            quotes.push(at..at + line.len());
        }
        at += line.len() + 1;
    }
    let found_and_quotes = found
        .iter()
        .map(|(range, _)| range.clone())
        .chain(quotes.iter().cloned())
        .collect::<Vec<_>>();
    if !found_and_quotes.is_empty() {
        let mut sections = Vec::new();
        for section in job.sections.drain(..) {
            let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
            let mut cuts: Vec<usize> = vec![start, end];
            for range in &found_and_quotes {
                for edge in [range.start, range.end] {
                    if edge > start && edge < end {
                        cuts.push(edge);
                    }
                }
            }
            cuts.sort_unstable();
            cuts.dedup();
            for pair in cuts.windows(2) {
                let mut piece = section.clone();
                piece.byte_range = egui::text::ByteIndex(pair[0])..egui::text::ByteIndex(pair[1]);
                if quotes
                    .iter()
                    .any(|range| range.start <= pair[0] && pair[1] <= range.end)
                {
                    piece.format.color = theme::MUTED;
                }
                if found
                    .iter()
                    .any(|(range, _)| range.start <= pair[0] && pair[1] <= range.end)
                {
                    piece.format.color = theme::LINK;
                    piece.format.underline = Stroke::new(1.0, theme::LINK.gamma_multiply(0.6));
                }
                sections.push(piece);
            }
        }
        job.sections = sections;
    }
    if names.is_empty() || !job.text.contains(MARK_OPEN) {
        return Rich {
            job,
            links: found,
            mentions: Vec::new(),
            lines,
        };
    }
    let mut rich = swap_in_names(job, found, names);
    rich.lines = lines;
    rich
}

/// Rebuilds the job with every placeholder replaced by its name (mention color, the surrounding
/// font), moving link ranges by the length the names added before them.
fn swap_in_names(job: LayoutJob, found: Vec<(Range<usize>, String)>, names: &[String]) -> Rich {
    let mut out = job.clone();
    out.text.clear();
    out.sections.clear();
    // (position in the old text, length change) for each placeholder, in order.
    let mut shifts: Vec<(usize, isize)> = Vec::new();
    let mut mentions = Vec::new();
    for section in &job.sections {
        let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
        let mut rest = &job.text[start..end];
        let mut at = start;
        while let Some(open) = rest.find(MARK_OPEN) {
            let Some(close) = rest[open..].find(MARK_CLOSE).map(|c| open + c) else {
                break;
            };
            if open > 0 {
                out.append(&rest[..open], 0.0, section.format.clone());
            }
            let after = close + MARK_CLOSE.len_utf8();
            let marker = &rest[open..after];
            let named = rest[open + MARK_OPEN.len_utf8()..close]
                .parse::<usize>()
                .ok()
                .filter(|index| *index < names.len());
            let shown = named.map_or(marker, |index| names[index].as_str());
            if let Some(index) = named {
                let from = out.text.len();
                mentions.push((from..from + shown.len(), index));
            }
            let format = TextFormat {
                font_id: section.format.font_id.clone(),
                color: theme::LINK,
                ..Default::default()
            };
            out.append(shown, 0.0, format);
            shifts.push((at + open, shown.len() as isize - marker.len() as isize));
            at += after;
            rest = &rest[after..];
        }
        if !rest.is_empty() {
            out.append(rest, 0.0, section.format.clone());
        }
    }
    let moved = |position: usize| -> usize {
        let shift: isize = shifts
            .iter()
            .filter(|(at, _)| *at < position)
            .map(|(_, d)| d)
            .sum();
        position.saturating_add_signed(shift)
    };
    let links = found
        .into_iter()
        .map(|(range, url)| (moved(range.start)..moved(range.end), url))
        .collect();
    Rich {
        job: out,
        links,
        mentions,
        lines: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mention_names_are_never_parsed() {
        let names = vec!["@~*www.evil.example*".to_owned()];
        let text = format!("hey {} see https://a.example/x", placeholder(0));
        let rich = layout(&text, 14.0, Color32::WHITE, 300.0, &names);
        assert_eq!(
            rich.job.text,
            "hey @~*www.evil.example* see https://a.example/x"
        );
        // Only the real link is a link, and its range moved with the name.
        assert_eq!(rich.links.len(), 1);
        let (range, url) = &rich.links[0];
        assert_eq!(url, "https://a.example/x");
        assert_eq!(&rich.job.text[range.clone()], "https://a.example/x");
    }

    fn styled(text: &str) -> Vec<(String, bool, bool, bool, bool)> {
        spans(text, false)
            .into_iter()
            .map(|s| {
                (
                    s.text,
                    s.style.bold,
                    s.style.italic,
                    s.style.strike,
                    s.style.mono,
                )
            })
            .collect()
    }

    #[test]
    fn formatting() {
        assert_eq!(
            styled("hola *che* _vos_"),
            vec![
                ("hola ".into(), false, false, false, false),
                ("che".into(), true, false, false, false),
                (" ".into(), false, false, false, false),
                ("vos".into(), false, true, false, false),
            ]
        );
        assert_eq!(styled("2*3*4")[0].0, "2*3*4");
        assert_eq!(styled("snake_case_name")[0].0, "snake_case_name");
        assert_eq!(
            styled("```a *b*```"),
            vec![("a *b*".into(), false, false, false, true)]
        );
        assert_eq!(
            styled("~no~"),
            vec![("no".into(), false, false, true, false)]
        );
    }

    #[test]
    fn the_composer_keeps_every_character() {
        for text in [
            "hola *che* _vos_ ~no~",
            "```a *b*``` y `c`",
            "*sin cerrar",
            "2*3*4 snake_case",
        ] {
            let kept: String = spans(text, true).into_iter().map(|s| s.text).collect();
            assert_eq!(kept, text);
        }
        let markers: Vec<String> = spans("*che*", true)
            .into_iter()
            .filter(|s| s.style.marker)
            .map(|s| s.text)
            .collect();
        assert_eq!(markers, ["*", "*"]);
        let job = layout_editing("`x`", 14.0, Color32::WHITE, 100.0);
        assert_eq!(job.text, "`x`");
    }

    #[test]
    fn inline_code_gets_a_background() {
        let code: Vec<(String, bool)> = spans("a `b` ```c```", false)
            .into_iter()
            .filter(|s| s.style.mono)
            .map(|s| (s.text, s.style.code))
            .collect();
        assert_eq!(code, [("b".to_owned(), true), ("c".to_owned(), false)]);
    }

    #[test]
    fn lists_and_quotes() {
        let (text, lines) = line_formats("> dijo\n* uno\n- dos\n12. doce\n*negrita*\n3.no");
        assert_eq!(text, "dijo\n• uno\n• dos\n12. doce\n*negrita*\n3.no");
        assert_eq!(
            lines,
            [
                Line {
                    index: 0,
                    kind: LineKind::Quote
                },
                Line {
                    index: 1,
                    kind: LineKind::Item { marker: 2 }
                },
                Line {
                    index: 2,
                    kind: LineKind::Item { marker: 2 }
                },
                Line {
                    index: 3,
                    kind: LineKind::Item { marker: 4 }
                },
            ]
        );
        // Inside a block nothing is a list.
        let (text, lines) = line_formats("```\n* a\n```\n* b");
        assert_eq!(text, "```\n* a\n```\n• b");
        assert_eq!(lines.len(), 1);
    }

    #[test]
    fn previews_read_without_markers() {
        assert_eq!(plain("*Para la daily:*"), "Para la daily:");
        assert_eq!(plain("> _ojo_ con `x`"), "ojo con x");
        assert_eq!(plain("- uno"), "• uno");
        assert_eq!(plain("2*3*4"), "2*3*4");
    }

    #[test]
    fn quotes_are_dimmed() {
        let rich = layout("> dijo esto\nyo no", 14.0, Color32::WHITE, 300.0, &[]);
        assert_eq!(rich.job.text, "dijo esto\nyo no");
        let dimmed: String = rich
            .job
            .sections
            .iter()
            .filter(|s| s.format.color == theme::MUTED)
            .map(|s| &rich.job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(dimmed, "dijo esto");
    }

    #[test]
    fn finds_links() {
        let text = "mirá https://example.com/a?b=1, y www.test.org.";
        let found = links(text);
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].0.clone()], "https://example.com/a?b=1");
        assert_eq!(found[1].1, "https://www.test.org");
    }
}
