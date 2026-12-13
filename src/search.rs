//! Searching messages: text folded so case and accents do not matter ("cancion" finds
//! "Canción"), which parts of a message are searchable, and where a match sits in the original
//! text so it can be highlighted. The open chat's "Search messages" panel keeps its state here;
//! it is drawn by `crate::ui::search`.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::app::App;
use crate::db::Db;
use crate::model::{Body, ChatId, LinkPreview, Message};
use crate::paths;

/// Lower case, without accents or other combining marks, compatibility forms spelled out
/// (`ﬁ` is `fi`): what the store keeps for searching and what queries are compared in.
pub fn fold(text: &str) -> String {
    folded(text).0
}

/// [`fold`], plus for each byte of the folded text the byte range of the original character it
/// came from.
fn folded(text: &str) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len());
    for (start, c) in text.char_indices() {
        let end = start + c.len_utf8();
        for part in c.to_lowercase().nfkd() {
            if is_combining_mark(part) {
                continue;
            }
            // Compatibility forms can bring capitals back (`Ⅻ` is `XII`).
            for lower in part.to_lowercase() {
                let before = out.len();
                out.push(lower);
                origin.extend(std::iter::repeat_n((start, end), out.len() - before));
            }
        }
    }
    (out, origin)
}

/// A query as typed, folded and trimmed: empty means "nothing to look for".
pub fn query(typed: &str) -> String {
    fold(typed.trim())
}

/// The byte ranges of `text` where `query` (already folded) appears, in order, merged where
/// they touch.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() {
        return Vec::new();
    }
    let (folded, origin) = folded(text);
    let mut found: Vec<Range<usize>> = Vec::new();
    for (at, part) in folded.match_indices(query) {
        let range = origin[at].0..origin[at + part.len() - 1].1;
        match found.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => found.push(range),
        }
    }
    found
}

/// Which part of a message a searchable text is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Text,
    Caption,
    Document,
    Contact,
    Location,
    Poll,
    LinkTitle,
}

impl Field {
    /// What a snippet from this part starts with, so a match in a file name reads as one.
    pub fn prefix(self) -> &'static str {
        match self {
            Field::Text | Field::Caption => "",
            Field::Document => "📄 ",
            Field::Contact => "👤 ",
            Field::Location => "📍 ",
            Field::Poll => "📊 ",
            Field::LinkTitle => "🔗 ",
        }
    }
}

/// The searchable parts of a message, in the order a snippet looks through them: text bodies,
/// captions, document names, contact and location names, poll questions and link titles.
///
/// Only what people wrote is searched: the words the app adds to a text (an event's "canceled",
/// a document's default name) are not, so a search finds the same in every language.
pub fn fields<'a>(body: &'a Body, link: Option<&'a LinkPreview>) -> Vec<(Field, Cow<'a, str>)> {
    use crate::i18n::written;
    let mut out = Vec::new();
    match body {
        Body::Text(text) => out.push((Field::Text, written(text))),
        Body::Image { caption, .. } | Body::Video { caption, .. } => {
            out.extend(
                caption
                    .as_deref()
                    .map(|c| (Field::Caption, Cow::Borrowed(c))),
            );
        }
        Body::Document { name, caption, .. } => {
            out.push((Field::Document, written(name)));
            out.extend(
                caption
                    .as_deref()
                    .map(|c| (Field::Caption, Cow::Borrowed(c))),
            );
        }
        Body::Contact { name } => out.push((Field::Contact, written(name))),
        Body::Location { name, .. } => {
            out.extend(name.as_deref().map(|n| (Field::Location, written(n))))
        }
        Body::Poll { question, .. } => out.push((Field::Poll, Cow::Borrowed(question.as_str()))),
        // A view-once message is never found: nothing of it is kept to find it by.
        Body::Audio { .. }
        | Body::Sticker { .. }
        | Body::ViewOnce { .. }
        | Body::Deleted
        | Body::Notice(_)
        | Body::Unsupported(_) => {}
    }
    if let Some(title) = link.and_then(|l| l.title.as_deref()) {
        out.push((Field::LinkTitle, Cow::Borrowed(title)));
    }
    out.retain(|(_, text)| !text.trim().is_empty());
    out
}

/// What the store keeps to search a message by: its [`fields`] folded, one per line.
pub fn index_text(body: &Body, link: Option<&LinkPreview>) -> String {
    fields(body, link)
        .into_iter()
        .map(|(_, text)| fold(&text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A line of a message around a match, with the match's byte ranges in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub text: String,
    pub marks: Vec<Range<usize>>,
}

/// Characters of context kept before the first match when the text has to be cut.
const LEAD: usize = 18;

/// `text` on one line, cut to start a little before the first match of `query` (with `…`)
/// when the match is further in, and the matches' byte ranges in what is left.
pub fn snippet(text: &str, query: &str) -> Snippet {
    // Same byte lengths: the ranges found below stay valid.
    let line: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let marks = matches(&line, query);
    let Some(first) = marks.first().map(|m| m.start) else {
        return Snippet {
            text: line.trim().to_owned(),
            marks,
        };
    };
    let chars_before = line[..first].chars().count();
    if chars_before <= LEAD {
        return Snippet { text: line, marks };
    }
    // Start LEAD characters back, or at the word start just after that when one is near.
    let mut cut = line
        .char_indices()
        .nth(chars_before - LEAD)
        .map_or(0, |(at, _)| at);
    if let Some(space) = line[cut..first].find(' ')
        && line[cut + space..first].chars().count() > 6
    {
        cut += space + 1;
    }
    const ELLIPSIS: &str = "…";
    let text = format!("{ELLIPSIS}{}", &line[cut..]);
    let shift = |at: usize| at - cut + ELLIPSIS.len();
    let marks = marks
        .into_iter()
        .map(|m| shift(m.start)..shift(m.end))
        .collect();
    Snippet { text, marks }
}

/// The snippet a search result shows: the first searchable part that matches `query`, with
/// its prefix, or the message's first part when none does (a match only the store could see).
pub fn result_snippet(body: &Body, link: Option<&LinkPreview>, query: &str) -> Snippet {
    let fields = fields(body, link);
    let Some((field, text)) = fields
        .iter()
        .find(|(_, text)| !matches(text, query).is_empty())
        .or(fields.first())
        .cloned()
    else {
        return Snippet {
            text: body.summary(),
            marks: Vec::new(),
        };
    };
    let mut snippet = snippet(&text, query);
    let prefix = field.prefix();
    if !prefix.is_empty() {
        snippet.text.insert_str(0, prefix);
        for mark in &mut snippet.marks {
            *mark = mark.start + prefix.len()..mark.end + prefix.len();
        }
    }
    snippet
}

// ---- The open chat's search panel -----------------------------------------------------------

/// Results asked for at once; more come as the list scrolls.
pub const PAGE: usize = 40;
/// Typing settles this long before the store is asked.
const SETTLE: Duration = Duration::from_millis(220);

/// A request to the panel's search thread.
struct Request {
    generation: u64,
    query: String,
    /// The last result already shown: (ts, id); `None` for the first page.
    after: Option<(i64, String)>,
}

/// What the search thread found for one request.
struct Reply {
    generation: u64,
    found: Vec<Message>,
    more: bool,
    /// Appends to the results shown (a further page) instead of replacing them.
    append: bool,
}

/// The "Search messages" panel beside the open chat.
pub struct MessageSearch {
    pub chat: ChatId,
    /// What is typed.
    pub typed: String,
    /// The folded query the results are for.
    pub query: String,
    pub results: Vec<Message>,
    /// More (older) results exist.
    pub more: bool,
    /// A request is on its way.
    pub busy: bool,
    /// The text field takes the keyboard on the next frame.
    pub focus: bool,
    /// The result last clicked, shown selected.
    pub selected: Option<String>,
    /// When the text last changed, until it is searched.
    changed: Option<Instant>,
    generation: u64,
    requests: Sender<Request>,
    replies: Receiver<Reply>,
}

impl MessageSearch {
    fn new(db: Arc<Db>, chat: ChatId, ctx: &egui::Context) -> Self {
        let (requests, inbox) = channel::<Request>();
        let (outbox, replies) = channel();
        let worker_chat = chat.clone();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("search".into())
            .spawn(move || search_thread(&db, &worker_chat, &inbox, &outbox, &ctx));
        if let Err(error) = spawned {
            paths::debug_log(&format!("search: no thread: {error}"));
        }
        Self {
            chat,
            typed: String::new(),
            query: String::new(),
            results: Vec::new(),
            more: false,
            busy: false,
            focus: true,
            selected: None,
            changed: None,
            generation: 0,
            requests,
            replies,
        }
    }

    /// The text field changed: search again once typing settles.
    pub fn edited(&mut self) {
        self.changed = Some(Instant::now());
    }

    /// Asks for the results of what is typed now.
    pub fn search_now(&mut self) {
        self.changed = None;
        let query = query(&self.typed);
        self.generation += 1;
        self.more = false;
        if query.is_empty() {
            self.query = query;
            self.results.clear();
            self.busy = false;
            return;
        }
        self.query = query.clone();
        self.busy = true;
        let _ = self.requests.send(Request {
            generation: self.generation,
            query,
            after: None,
        });
    }

    /// Asks for the next page of older results.
    pub fn load_more(&mut self) {
        if self.busy || !self.more {
            return;
        }
        let Some(last) = self.results.last() else {
            return;
        };
        self.busy = true;
        let _ = self.requests.send(Request {
            generation: self.generation,
            query: self.query.clone(),
            after: Some((last.ts, last.id.clone())),
        });
    }

    /// Takes what the search thread answered; searches when typing settled.
    pub fn poll(&mut self, ctx: &egui::Context) {
        if let Some(changed) = self.changed {
            let left = SETTLE.saturating_sub(changed.elapsed());
            if left.is_zero() {
                self.search_now();
            } else {
                ctx.request_repaint_after(left);
            }
        }
        loop {
            match self.replies.try_recv() {
                Ok(reply) if reply.generation == self.generation => {
                    if reply.append {
                        let known: std::collections::HashSet<String> =
                            self.results.iter().map(|m| m.id.clone()).collect();
                        self.results
                            .extend(reply.found.into_iter().filter(|m| !known.contains(&m.id)));
                    } else {
                        self.results = reply.found;
                    }
                    self.more = reply.more;
                    self.busy = false;
                }
                Ok(_) => {}
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
    }
}

/// The panel's thread: makes sure the chat's older messages can be searched, then answers
/// requests, skipping ones a newer request already replaced. Ends when the panel closes.
fn search_thread(
    db: &Db,
    chat: &str,
    inbox: &Receiver<Request>,
    outbox: &Sender<Reply>,
    ctx: &egui::Context,
) {
    let mut indexed = false;
    while let Ok(mut request) = inbox.recv() {
        // Only the newest request counts.
        while let Ok(newer) = inbox.try_recv() {
            request = newer;
        }
        if !indexed {
            if let Err(error) = db.index_search(Some(chat)) {
                paths::debug_log(&format!("search: indexing failed: {error:#}"));
            }
            indexed = true;
        }
        let after = request.after.as_ref().map(|(ts, id)| (*ts, id.as_str()));
        let found = match db.search(chat, &request.query, after, PAGE) {
            Ok(found) => found,
            Err(error) => {
                paths::debug_log(&format!("search: {error:#}"));
                Vec::new()
            }
        };
        let reply = Reply {
            generation: request.generation,
            more: found.len() == PAGE,
            found,
            append: request.after.is_some(),
        };
        if outbox.send(reply).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

impl App {
    /// Opens the "Search messages" panel for the open chat (it takes the info panel's place),
    /// or puts the keyboard in its field when it is already open.
    pub fn open_search(&mut self, ctx: &egui::Context) {
        let Some(chat) = self.open.clone() else {
            return;
        };
        if let Some(search) = self.message_search.as_mut().filter(|s| s.chat == chat) {
            search.focus = true;
            return;
        }
        self.profile = None;
        self.message_search = Some(MessageSearch::new(self.side_db(), chat, ctx));
    }

    pub fn close_search(&mut self) {
        self.message_search = None;
    }

    /// The folded query to highlight in the open chat's bubbles while its search is open.
    pub fn search_highlight(&self) -> Option<&str> {
        self.message_search
            .as_ref()
            .filter(|s| self.open.as_deref() == Some(s.chat.as_str()) && !s.query.is_empty())
            .map(|s| s.query.as_str())
    }

    pub fn poll_search(&mut self, ctx: &egui::Context) {
        if let Some(search) = self.message_search.as_mut() {
            search.poll(ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_ignores_case_and_accents() {
        assert_eq!(fold("Canción"), "cancion");
        assert_eq!(
            fold("ÁÉÍÓÚ ÀÈÌÒÙ ÂÊÎÔÛ ÄËÏÖÜ Ññ Çç"),
            "aeiou aeiou aeiou aeiou nn cc"
        );
        assert_eq!(fold("São Paulo"), "sao paulo");
        assert_eq!(fold("Ŝtraße"), "straße");
        assert_eq!(fold("ﬁnal ½"), "final 1⁄2");
        // Already decomposed text folds the same as composed text.
        assert_eq!(fold("Cancio\u{301}n"), "cancion");
        assert_eq!(fold("İstanbul"), "istanbul");
        assert_eq!(fold("Ⅻ"), "xii");
        assert_eq!(query("  Canción  "), "cancion");
        assert_eq!(query("   "), "");
    }

    #[test]
    fn matches_point_into_the_original_text() {
        let text = "La Canción del VIAJE, otra canción";
        let found = matches(text, &query("cancion"));
        assert_eq!(found.len(), 2);
        assert_eq!(&text[found[0].clone()], "Canción");
        assert_eq!(&text[found[1].clone()], "canción");
        let found = matches("Ñandú", &query("nandu"));
        assert_eq!(found, vec![0.."Ñandú".len()]);
        assert!(matches("hola", "").is_empty());
        assert!(matches("hola", "chau").is_empty());
        // A match inside a character that folds to two: the whole character is marked.
        let found = matches("ﬁjo", "i");
        assert_eq!(found, vec![0.."ﬁ".len()]);
    }

    #[test]
    fn searchable_parts_of_a_message() {
        let doc = Body::Document {
            name: "Presupuesto.xlsx".into(),
            size: 1,
            caption: Some("Para revisar".into()),
            thumb: None,
            pages: 0,
        };
        assert_eq!(index_text(&doc, None), "presupuesto.xlsx\npara revisar");
        let poll = Body::Poll {
            question: "¿A qué hora?".into(),
            options: vec!["20:00".into()],
        };
        assert_eq!(index_text(&poll, None), "¿a que hora?");
        let link = LinkPreview {
            url: "https://example.com".into(),
            title: Some("Cabañas".into()),
            description: None,
            thumb: None,
        };
        assert_eq!(
            index_text(&Body::Text("mirá https://example.com".into()), Some(&link)),
            "mira https://example.com\ncabanas"
        );
        assert_eq!(index_text(&Body::Deleted, None), "");
        assert_eq!(
            index_text(
                &Body::Sticker {
                    animated: false,
                    sound: false
                },
                None
            ),
            ""
        );
        let place = Body::Location {
            latitude: 0.0,
            longitude: 0.0,
            name: Some("Café Tortoni".into()),
        };
        assert_eq!(index_text(&place, None), "cafe tortoni");
    }

    #[test]
    fn snippets_start_near_the_match() {
        let short = snippet("Te mando la canción", &query("cancion"));
        assert_eq!(short.text, "Te mando la canción");
        assert_eq!(&short.text[short.marks[0].clone()], "canción");
        let long = snippet(
            "Ayer estuvimos hablando un buen rato de todo un poco\ny al final elegimos la Canción",
            &query("cancion"),
        );
        assert!(long.text.starts_with('…'), "{}", long.text);
        assert!(!long.text.contains('\n'));
        assert_eq!(&long.text[long.marks[0].clone()], "Canción");
        assert!(long.text.chars().count() < 40, "{}", long.text);
        let none = snippet("  nada\nque ver ", "zzz");
        assert_eq!(none.text, "nada que ver");
        assert!(none.marks.is_empty());
    }

    #[test]
    fn result_snippets_say_where_the_match_is() {
        let doc = Body::Document {
            name: "Informe anual.pdf".into(),
            size: 1,
            caption: None,
            thumb: None,
            pages: 3,
        };
        let found = result_snippet(&doc, None, &query("informe"));
        assert_eq!(found.text, "📄 Informe anual.pdf");
        assert_eq!(&found.text[found.marks[0].clone()], "Informe");
        let text = Body::Text("nada".into());
        assert_eq!(result_snippet(&text, None, "zzz").text, "nada");
    }
}
