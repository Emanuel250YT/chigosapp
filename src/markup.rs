//! WhatsApp's text formatting: *bold*, _italic_, ~strike~, ```monospace``` and `inline code`,
//! plus clickable links.

use std::ops::Range;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId, Stroke};

use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
    mono: bool,
}

/// A piece of text with one style.
#[derive(Debug, PartialEq)]
struct Span {
    text: String,
    style: Style,
}

/// Splits text into styled spans. A marker counts only when it opens before a non-space and
/// closes after one, at word boundaries, like WhatsApp does.
fn spans(text: &str) -> Vec<Span> {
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
                let inner: String = chars[i + width..end].iter().collect();
                out.push(Span {
                    text: inner,
                    style: Style {
                        mono: true,
                        ..style
                    },
                });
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

/// The laid-out text and where its links are (byte ranges in the job's text).
pub struct Rich {
    pub job: LayoutJob,
    pub links: Vec<(Range<usize>, String)>,
}

/// `mentions` are `@Name` strings to color wherever they appear.
pub fn layout(text: &str, size: f32, color: Color32, wrap: f32, mentions: &[String]) -> Rich {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;
    let mut plain = String::new();
    for span in spans(text) {
        let font = if span.style.mono {
            FontId::new(size - 1.0, FontFamily::Monospace)
        } else if span.style.bold {
            theme::bold(size)
        } else {
            FontId::proportional(size)
        };
        let format = TextFormat {
            font_id: font,
            color,
            italics: span.style.italic,
            strikethrough: if span.style.strike {
                Stroke::new(1.0, color)
            } else {
                Stroke::NONE
            },
            ..Default::default()
        };
        plain.push_str(&span.text);
        job.append(&span.text, 0.0, format);
    }
    // Color links and mentions in place (sections are split where one starts or ends).
    let found = links(&plain);
    let mut tagged: Vec<std::ops::Range<usize>> = Vec::new();
    for name in mentions.iter().filter(|n| !n.is_empty()) {
        tagged.extend(
            plain
                .match_indices(name.as_str())
                .map(|(at, n)| at..at + n.len()),
        );
    }
    if !found.is_empty() || !tagged.is_empty() {
        let mut sections = Vec::new();
        for section in job.sections.drain(..) {
            let (start, end) = (section.byte_range.start.0, section.byte_range.end.0);
            let mut cuts: Vec<usize> = vec![start, end];
            for range in found.iter().map(|(r, _)| r).chain(&tagged) {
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
                if found
                    .iter()
                    .any(|(range, _)| range.start <= pair[0] && pair[1] <= range.end)
                {
                    piece.format.color = theme::LINK;
                    piece.format.underline = Stroke::new(1.0, theme::LINK.gamma_multiply(0.6));
                } else if tagged
                    .iter()
                    .any(|range| range.start <= pair[0] && pair[1] <= range.end)
                {
                    piece.format.color = theme::LINK;
                }
                sections.push(piece);
            }
        }
        job.sections = sections;
    }
    Rich { job, links: found }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(text: &str) -> Vec<(String, bool, bool, bool, bool)> {
        spans(text)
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
    fn finds_links() {
        let text = "mirá https://example.com/a?b=1, y www.test.org.";
        let found = links(text);
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].0.clone()], "https://example.com/a?b=1");
        assert_eq!(found[1].1, "https://www.test.org");
    }
}
