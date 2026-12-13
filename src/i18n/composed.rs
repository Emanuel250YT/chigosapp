//! Texts the app composes and keeps: a group notice in `messages.notice`, a chat's preview in
//! `chats.preview`, a quote's summary. They are kept in no language, as phrases (their English,
//! the key the translations use) with their values, and put into words in the interface's
//! language each time they are drawn ([`shown`]).
//!
//! Kept, a composed text is plain text when it holds no phrase (what someone wrote stays as it
//! is), else [`MARK`] and the parts in JSON. What people write never starts with [`MARK`]
//! ([`literal`] takes it off), so it is never read as a phrase.
//!
//! The English of a phrase is its key in the store too: rewording one leaves texts kept before
//! in the old English. Keep the English of `say!` texts as it is.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::model::PERSON;

/// Starts a kept text that holds phrases (an invisible character no one types).
pub const MARK: char = '\u{2062}';

/// A text made of what people wrote and of phrases to put into words when it is drawn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Composed(Vec<Part>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum Part {
    /// Text shown as it is: a name, a caption, a person's token (`crate::model::person`).
    Text(String),
    /// A phrase by its English (`"{who} added {people}"`, a plural's forms split by `|`).
    Phrase {
        #[serde(rename = "t")]
        key: String,
        #[serde(rename = "a", default, skip_serializing_if = "Vec::is_empty")]
        values: Vec<(String, Value)>,
    },
}

/// What fills a phrase's blank.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    /// A count: it also picks a plural's form.
    Count(u64),
    Text(Composed),
}

impl Value {
    /// Whether it is just the token of the person using the app (`crate::model::person`).
    fn is_me(&self, is_me: &dyn Fn(&str) -> bool) -> bool {
        let Value::Text(Composed(parts)) = self else {
            return false;
        };
        let [Part::Text(text)] = parts.as_slice() else {
            return false;
        };
        text.strip_prefix(PERSON)
            .and_then(|rest| rest.strip_suffix(PERSON))
            .is_some_and(|jid| !jid.contains(PERSON) && is_me(jid))
    }
}

/// Phrases said another way when one of their blanks is the person using the app, as most
/// languages need ("Tú añadió a Ana" is wrong where "You added Ana" is right): the phrase, the
/// blank, and what is said instead.
const FOR_YOU: [(&str, &str, &str); 28] = [
    (
        "{who} created this group",
        "who",
        key!("You created this group"),
    ),
    (
        "{who} created group \"{name}\"",
        "who",
        key!("You created group \"{name}\""),
    ),
    (
        "{who} changed the group name to \"{name}\"",
        "who",
        key!("You changed the group name to \"{name}\""),
    ),
    (
        "{who} changed the group description",
        "who",
        key!("You changed the group description"),
    ),
    (
        "{who} changed this group's icon",
        "who",
        key!("You changed this group's icon"),
    ),
    ("{people} joined", "people", key!("You joined")),
    ("{who} added {people}", "who", key!("You added {people}")),
    ("{who} added {people}", "people", key!("{who} added you")),
    (
        "{people} joined using an invite link",
        "people",
        key!("You joined using an invite link"),
    ),
    ("{people} left", "people", key!("You left")),
    (
        "{who} removed {people}",
        "who",
        key!("You removed {people}"),
    ),
    (
        "{who} removed {people}",
        "people",
        key!("{who} removed you"),
    ),
    (
        "{people} is now an admin",
        "people",
        key!("You're now an admin"),
    ),
    (
        "{people} is no longer an admin",
        "people",
        key!("You're no longer an admin"),
    ),
    (
        "{who} pinned a message",
        "who",
        key!("You pinned a message"),
    ),
    (
        "{who} unpinned a message",
        "who",
        key!("You unpinned a message"),
    ),
    (
        "{who} changed this group's settings to allow only admins to send messages",
        "who",
        key!("You changed this group's settings to allow only admins to send messages"),
    ),
    (
        "{who} changed this group's settings to allow all members to send messages",
        "who",
        key!("You changed this group's settings to allow all members to send messages"),
    ),
    (
        "{who} changed this group's settings to allow only admins to edit this group's info",
        "who",
        key!("You changed this group's settings to allow only admins to edit this group's info"),
    ),
    (
        "{who} changed this group's settings to allow all members to edit this group's info",
        "who",
        key!("You changed this group's settings to allow all members to edit this group's info"),
    ),
    (
        "{who} turned off disappearing messages",
        "who",
        key!("You turned off disappearing messages"),
    ),
    (
        "{who} turned on disappearing messages: new messages disappear after {time}",
        "who",
        key!("You turned on disappearing messages: new messages disappear after {time}"),
    ),
    (
        "{who} turned on admin approval to join this group",
        "who",
        key!("You turned on admin approval to join this group"),
    ),
    (
        "{who} turned off admin approval to join this group",
        "who",
        key!("You turned off admin approval to join this group"),
    ),
    (
        "{who} reset this group's invite link",
        "who",
        key!("You reset this group's invite link"),
    ),
    (
        "{who} changed their phone number",
        "who",
        key!("You changed your phone number"),
    ),
    (
        "{who} shared {n} recent message with {with}|{who} shared {n} recent messages with {with}",
        "who",
        key!(
            "You shared {n} recent message with {with}|You shared {n} recent messages with {with}"
        ),
    ),
    (
        "{who} shared recent messages with {with}",
        "who",
        key!("You shared recent messages with {with}"),
    ),
];

impl From<Composed> for Value {
    fn from(text: Composed) -> Self {
        Value::Text(text)
    }
}

impl From<String> for Value {
    fn from(text: String) -> Self {
        Value::Text(Composed::text(text))
    }
}

impl From<&String> for Value {
    fn from(text: &String) -> Self {
        Value::Text(Composed::text(text.as_str()))
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Self {
        Value::Text(Composed::text(text))
    }
}

impl Composed {
    /// Text shown as it is.
    pub fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        if text.is_empty() {
            Self::default()
        } else {
            Self(vec![Part::Text(text)])
        }
    }

    /// A phrase and its values (`say!` and `say_n!` make these).
    pub fn phrase(key: &str, values: Vec<(&str, Value)>) -> Self {
        Self(vec![Part::Phrase {
            key: key.to_owned(),
            values: values
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        }])
    }

    /// `self`, then `more`.
    pub fn and(mut self, more: Composed) -> Self {
        for part in more.0 {
            match (self.0.last_mut(), part) {
                (Some(Part::Text(last)), Part::Text(text)) => last.push_str(&text),
                (_, part) => self.0.push(part),
            }
        }
        self
    }

    /// `self`, then `text` as it is.
    pub fn and_text(self, text: &str) -> Self {
        self.and(Composed::text(text))
    }

    /// The text to keep: plain when it holds no phrase.
    pub fn encode(&self) -> String {
        if let Some(plain) = self.plain() {
            return plain;
        }
        let json = serde_json::to_string(&self.0).unwrap_or_default();
        format!("{MARK}{json}")
    }

    /// A kept text read back; plain text (or anything that does not read) is text as it is.
    pub fn decode(kept: &str) -> Self {
        kept.strip_prefix(MARK)
            .and_then(|json| serde_json::from_str::<Vec<Part>>(json).ok())
            .map(Self)
            .unwrap_or_else(|| Self::text(kept))
    }

    /// The whole text when it holds no phrase.
    fn plain(&self) -> Option<String> {
        self.0
            .iter()
            .map(|part| match part {
                Part::Text(text) => Some(text.as_str()),
                Part::Phrase { .. } => None,
            })
            .collect()
    }

    /// The text in the interface's language.
    pub fn render(&self) -> String {
        self.render_for(&|_| false)
    }

    /// [`Self::render`], with the person using the app (`is_me` of a JID) as "you" where a
    /// phrase names them: "You created this group", "{who} added you" (see [`FOR_YOU`]).
    pub fn render_for(&self, is_me: &dyn Fn(&str) -> bool) -> String {
        let mut out = String::new();
        self.render_into(&mut out, is_me);
        out
    }

    fn render_into(&self, out: &mut String, is_me: &dyn Fn(&str) -> bool) {
        for part in &self.0 {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Phrase { key, values } => {
                    let key = FOR_YOU
                        .iter()
                        .find(|(phrase, blank, _)| {
                            phrase == key
                                && values
                                    .iter()
                                    .any(|(name, value)| name == blank && value.is_me(is_me))
                        })
                        .map_or(key.as_str(), |(_, _, for_you)| for_you);
                    let template = super::translate(key);
                    let count = values.iter().find_map(|(name, value)| match value {
                        Value::Count(n) if name == "n" => Some(*n),
                        _ => None,
                    });
                    let template = super::form(template, count.unwrap_or(2));
                    let filled: Vec<(&str, String)> = values
                        .iter()
                        .map(|(name, value)| {
                            let value = match value {
                                Value::Count(n) => n.to_string(),
                                Value::Text(text) => text.render_for(is_me),
                            };
                            (name.as_str(), value)
                        })
                        .collect();
                    let values: Vec<(&str, &dyn std::fmt::Display)> = filled
                        .iter()
                        .map(|(name, value)| (*name, value as &dyn std::fmt::Display))
                        .collect();
                    out.push_str(&super::fill(template, &values));
                }
            }
        }
    }

    /// The first line, at most `chars` characters of what people wrote (phrases are kept
    /// whole): what a chat's preview shows of a longer text.
    pub fn first_line(&self, chars: usize) -> Self {
        let mut left = chars;
        let mut parts = Vec::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => {
                    let line = text.split('\n').next().unwrap_or_default();
                    let cut: String = line.chars().take(left).collect();
                    left -= cut.chars().count();
                    let ended = line.len() < text.len() || left == 0;
                    if !cut.is_empty() {
                        parts.push(Part::Text(cut));
                    }
                    if ended {
                        break;
                    }
                }
                phrase => parts.push(phrase.clone()),
            }
        }
        Self(parts)
    }

    /// Only what people wrote (names, captions), without the phrases: what a message is found
    /// by in a search, the same in every language.
    pub fn written(&self) -> String {
        let mut out = String::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Phrase { values, .. } => {
                    for (_, value) in values {
                        if let Value::Text(text) = value {
                            let written = text.written();
                            if !written.is_empty() {
                                out.push(' ');
                                out.push_str(&written);
                            }
                        }
                    }
                }
            }
        }
        out.trim().to_owned()
    }
}

/// A kept text (a notice, a preview, a quote's summary) as the interface's language says it.
pub fn shown(kept: &str) -> Cow<'_, str> {
    shown_for(kept, &|_| false)
}

/// [`shown`], saying "you" for the person using the app (`is_me` of a JID, see
/// [`Composed::render_for`]).
pub fn shown_for<'a>(kept: &'a str, is_me: &dyn Fn(&str) -> bool) -> Cow<'a, str> {
    if kept.starts_with(MARK) {
        Cow::Owned(Composed::decode(kept).render_for(is_me))
    } else {
        Cow::Borrowed(kept)
    }
}

/// Only what people wrote in a kept text (see [`Composed::written`]): what a message is found by
/// and its links are looked for in.
pub fn written(kept: &str) -> Cow<'_, str> {
    if kept.starts_with(MARK) {
        Cow::Owned(Composed::decode(kept).written())
    } else {
        Cow::Borrowed(kept)
    }
}

/// What someone wrote, never read as a phrase: without a leading [`MARK`].
pub fn literal(text: &str) -> &str {
    text.trim_start_matches(MARK)
}

#[cfg(test)]
mod tests {
    use crate::i18n::{Composed, Language, MARK, literal, set_for_test, shown};

    #[test]
    fn plain_text_stays_plain() {
        let text = Composed::text("hola")
            .and_text(" ")
            .and(Composed::text("mundo"));
        assert_eq!(text.encode(), "hola mundo");
        assert_eq!(Composed::decode("hola mundo"), text);
        assert_eq!(shown("hola"), "hola");
        assert_eq!(literal("\u{2062}\u{2062}[\"x\"]"), "[\"x\"]");
    }

    #[test]
    fn phrases_are_kept_in_no_language_and_shown_in_the_current_one() {
        let who = Composed::text("\u{2063}1@s.whatsapp.net\u{2063}");
        let kept = say!("{who} added {people}", who = who, people = say!("someone")).encode();
        assert!(kept.starts_with(MARK));
        set_for_test(Language::English);
        assert_eq!(
            shown(&kept),
            "\u{2063}1@s.whatsapp.net\u{2063} added someone"
        );
        set_for_test(Language::Spanish);
        assert_eq!(
            shown(&kept),
            "\u{2063}1@s.whatsapp.net\u{2063} añadió a alguien"
        );
        set_for_test(Language::English);
        let shared = say_n!(
            "{who} shared {n} recent message with {with}|{who} shared {n} recent messages with {with}",
            n = 25,
            who = "Ana",
            with = say!("new members"),
        );
        assert_eq!(
            Composed::decode(&shared.encode()).render(),
            "Ana shared 25 recent messages with new members"
        );
        // Something that is not a kept phrase shows as it is.
        assert_eq!(shown("\u{2062}not json"), "\u{2062}not json");
    }

    #[test]
    fn the_person_using_the_app_is_you() {
        use crate::i18n::shown_for;
        use crate::model::person;
        let (me, ana) = (person("1@s.whatsapp.net"), person("2@s.whatsapp.net"));
        let is_me = |jid: &str| jid == "1@s.whatsapp.net";
        let added = |who: &str, people: &str| {
            say!("{who} added {people}", who = who, people = people).encode()
        };
        set_for_test(Language::English);
        assert_eq!(
            shown_for(&added(&me, &ana), &is_me),
            format!("You added {ana}")
        );
        assert_eq!(
            shown_for(&added(&ana, &me), &is_me),
            format!("{ana} added you")
        );
        assert_eq!(
            shown_for(&added(&ana, &ana), &is_me),
            format!("{ana} added {ana}")
        );
        // Without knowing who we are, the phrase is said as it is.
        assert_eq!(shown(&added(&me, &ana)), format!("{me} added {ana}"));
        // Among several people, "you" is one of the names.
        let several = format!("{me}, {ana}");
        assert_eq!(
            shown_for(&added(&ana, &several), &is_me),
            format!("{ana} added {several}")
        );
        set_for_test(Language::Spanish);
        let left = say!("{people} left", people = me.as_str()).encode();
        assert_eq!(shown_for(&left, &is_me), "Saliste del grupo");
        set_for_test(Language::English);
    }

    #[test]
    fn every_phrase_said_for_you_is_one_the_app_says() {
        let texts = crate::i18n::tests::texts_in_code();
        for (phrase, blank, for_you) in super::FOR_YOU {
            assert!(texts.contains(phrase), "{phrase}");
            assert!(phrase.contains(&format!("{{{blank}}}")), "{phrase}");
            assert!(!for_you.contains(&format!("{{{blank}}}")), "{for_you}");
        }
    }

    #[test]
    fn first_lines_and_search_text() {
        let event = Composed::text("📅 Asado")
            .and_text(" ")
            .and(say!("(canceled)"))
            .and_text("\nSábado\nen casa");
        set_for_test(Language::English);
        assert_eq!(event.first_line(120).render(), "📅 Asado (canceled)");
        assert_eq!(Composed::text("abcdef").first_line(3).render(), "abc");
        assert_eq!(event.written(), "📅 Asado \nSábado\nen casa");
        let caption = say!("Photo").and_text(" · playa");
        assert_eq!(caption.written(), "· playa");
    }
}
