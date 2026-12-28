//! Mentioning people of a group while writing: `@` and the start of a name offers its members
//! (drawn by `crate::ui::mentions`), the message box shows the picked ones by name, and what is
//! sent names them the way WhatsApp does, `@` and their number with their JIDs beside the text.

use std::collections::HashMap;
use std::ops::Range;

use crate::app::App;
use crate::model::{ChatId, ChatKind, Message, jid_user, mention_tokens};
use crate::search::fold;

/// The longest text after an `@` still read as a name being typed.
const LONGEST_NAME: usize = 40;

/// Mentions on the window's side.
#[derive(Default)]
pub struct Mentions {
    /// The members of the groups asked about, as the account's chats name them.
    pub members: HashMap<ChatId, Vec<String>>,
    /// The people picked for each chat's draft: as the box writes them (`@Name`) and who.
    chosen: HashMap<ChatId, Vec<(String, String)>>,
    pub picker: Picker,
}

/// The open list over the message box.
#[derive(Default)]
pub struct Picker {
    /// The `@` it is for: its chat and where it is in the draft.
    pub at: Option<(ChatId, usize)>,
    pub query: String,
    pub found: Vec<Person>,
    pub selected: usize,
    /// How far the list is scrolled.
    pub offset: f32,
    /// Closed with Esc: stays closed for this `@`.
    pub dismissed: bool,
    /// This `@` has its person: the list stays closed while the name is whole.
    pub picked: bool,
    /// The member list arrived since `found` was worked out.
    pub stale: bool,
    pub(crate) over: crate::ui::OverBox,
}

/// Someone who can be mentioned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub jid: String,
    pub name: String,
    /// Their number under a name, when it is known.
    pub number: Option<String>,
}

/// The `@` being typed before the cursor (`cursor` counts characters): its byte position and
/// the text after it. An `@` glued to a word (an address) is not one.
pub fn typing(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let end = text
        .char_indices()
        .nth(cursor)
        .map_or(text.len(), |(at, _)| at);
    let before = &text[..end];
    let at = before.rfind('@')?;
    if before[..at]
        .chars()
        .next_back()
        .is_some_and(char::is_alphanumeric)
    {
        return None;
    }
    let typed = &before[at + 1..];
    (!typed.contains('\n') && !typed.starts_with(' ') && typed.chars().count() <= LONGEST_NAME)
        .then_some((at, typed))
}

/// How well `query` (folded) names someone, best first: it starts their name, a later word of
/// it, or is part of their number.
fn rank(name: &str, number: Option<&str>, query: &str) -> Option<u8> {
    let name = fold(name);
    let name = name.trim_start_matches('~');
    if name.starts_with(query) {
        return Some(0);
    }
    if name
        .match_indices(query)
        .any(|(at, _)| !name[..at].ends_with(char::is_alphanumeric))
    {
        return Some(1);
    }
    let digits = query.trim_start_matches('+');
    (digits.len() >= 3
        && digits.bytes().all(|b| b.is_ascii_digit())
        && number.is_some_and(|number| number.contains(digits)))
    .then_some(2)
}

/// Where the picked people (`chosen`: what the box says and who) are in `text`: whole names
/// only, the longest that fits at each `@`.
fn written<'a>(text: &str, chosen: &'a [(String, String)]) -> Vec<(Range<usize>, &'a str)> {
    let mut found: Vec<(Range<usize>, &str)> = Vec::new();
    for (at, _) in text.match_indices('@') {
        if found.last().is_some_and(|(range, _)| at < range.end) {
            continue;
        }
        let best = chosen
            .iter()
            .filter(|(label, _)| {
                text[at..]
                    .strip_prefix(label.as_str())
                    .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
            })
            .max_by_key(|(label, _)| label.len());
        if let Some((label, jid)) = best {
            found.push((at..at + label.len(), jid));
        }
    }
    found
}

/// The text as it is sent, with `@number` for each picked person, and their JIDs.
fn for_sending(text: &str, chosen: &[(String, String)]) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut people: Vec<String> = Vec::new();
    let mut last = 0;
    for (range, jid) in written(text, chosen) {
        out.push_str(&text[last..range.start]);
        out.push('@');
        out.push_str(jid_user(jid));
        last = range.end;
        if !people.iter().any(|known| known == jid) {
            people.push(jid.to_owned());
        }
    }
    out.push_str(&text[last..]);
    (out, people)
}

/// Swaps one mentioned person's address for another in a text being sent (a group that knows
/// its members by LID is told their LIDs).
pub fn readdress(text: &str, from: &str, to: &str) -> String {
    let (from, to) = (jid_user(from), jid_user(to));
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (range, digits) in mention_tokens(text) {
        if digits == from {
            out.push_str(&text[last..range.start]);
            out.push('@');
            out.push_str(to);
            last = range.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

impl App {
    /// Whether people can be mentioned in a chat: groups only.
    pub fn can_mention(&self, chat: &str) -> bool {
        ChatKind::of(chat) == ChatKind::Group
    }

    /// The members of `chat` that `typed` could name, best first; those who wrote lately come
    /// before the rest. Until the member list arrives, the people in the messages on screen.
    pub fn people_to_mention(&self, chat: &str, typed: &str) -> Vec<Person> {
        let query = fold(typed);
        let mut recent: Vec<&str> = Vec::new();
        for m in self.messages.iter().rev().filter(|m| m.chat == chat) {
            if !m.from_me && !m.sender.is_empty() && !recent.contains(&m.sender.as_str()) {
                recent.push(&m.sender);
            }
        }
        let members: Vec<&str> = match self.mentions.members.get(chat) {
            Some(members) => members.iter().map(String::as_str).collect(),
            None => recent.clone(),
        };
        let mut found: Vec<((u8, usize, bool, String), Person)> = members
            .into_iter()
            .filter(|jid| !self.is_me(jid))
            .filter_map(|jid| {
                let number = self.number_of(jid);
                let known = self.known_name(jid);
                let name = known.clone().or_else(|| number.clone())?;
                let rank = rank(&name, number.as_deref(), &query)?;
                let recent = recent.iter().position(|r| *r == jid).unwrap_or(usize::MAX);
                // Saved contacts first, then profile names, then bare numbers.
                let unsaved = known.as_ref().is_none_or(|name| name.starts_with('~'));
                Some((
                    (rank, recent, unsaved, fold(&name)),
                    Person {
                        jid: jid.to_owned(),
                        number: number.filter(|_| known.is_some()),
                        name,
                    },
                ))
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        let mut people: Vec<Person> = found.into_iter().map(|(_, person)| person).collect();
        let mut seen = std::collections::HashSet::new();
        people.retain(|person| seen.insert(person.jid.clone()));
        people
    }

    /// `+549…` of someone whose number is known.
    fn number_of(&self, jid: &str) -> Option<String> {
        let jid = self.names.aliases.get(jid).map_or(jid, String::as_str);
        jid.ends_with("@s.whatsapp.net")
            .then(|| crate::model::phone_label(jid))
    }

    /// How the message box writes someone picked for `chat`, remembered for when it is sent.
    /// Two people with the same name are told apart by the end of their number.
    pub fn mention_label(&mut self, chat: &str, jid: &str) -> String {
        let name = self
            .known_name(jid)
            .or_else(|| self.number_of(jid))
            .unwrap_or_else(|| jid_user(jid).to_owned());
        let mut label = format!("@{}", name.trim_start_matches('~').trim());
        let chosen = self.mentions.chosen.entry(chat.to_owned()).or_default();
        if chosen.iter().any(|(l, who)| *l == label && who != jid) {
            let user = jid_user(jid);
            let end = user.len().saturating_sub(4);
            label = format!("{label} {}", user.get(end..).unwrap_or(user));
        }
        if !chosen.iter().any(|(l, _)| *l == label) {
            chosen.push((label.clone(), jid.to_owned()));
        }
        label
    }

    /// The people picked for a chat's draft (see [`ranges`]).
    pub fn mentioned_in(&self, chat: &str) -> Vec<(String, String)> {
        self.mentions.chosen.get(chat).cloned().unwrap_or_default()
    }

    /// Changes the people picked for a chat's draft (another text takes its place in the box);
    /// returns the ones there were.
    pub fn set_picked(
        &mut self,
        chat: &str,
        picked: Vec<(String, String)>,
    ) -> Vec<(String, String)> {
        let before = self.mentions.chosen.remove(chat).unwrap_or_default();
        if !picked.is_empty() {
            self.mentions.chosen.insert(chat.to_owned(), picked);
        }
        before
    }

    /// A draft's text as it is sent and the people it mentions. They are forgotten with it.
    pub fn take_mentions(&mut self, chat: &str, text: &str) -> (String, Vec<String>) {
        match self.mentions.chosen.remove(chat) {
            Some(chosen) => for_sending(text, &chosen),
            None => (text.to_owned(), Vec::new()),
        }
    }

    /// A sent text back in the message box (to edit it): the people it mentions by name.
    pub fn with_mention_labels(&mut self, message: &Message, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for (range, digits) in mention_tokens(text) {
            let Some(jid) = message.mentions.iter().find(|jid| jid_user(jid) == digits) else {
                continue;
            };
            let label = self.mention_label(&message.chat, jid);
            out.push_str(&text[last..range.start]);
            out.push_str(&label);
            last = range.end;
        }
        out.push_str(&text[last..]);
        out
    }
}

/// Whether the `@` at byte `at` already has its person before the cursor, `typed` being what is
/// between them: a picked name, whole. More words may follow it.
pub fn complete(text: &str, at: usize, typed: &str, chosen: &[(String, String)]) -> bool {
    written(text, chosen)
        .iter()
        .any(|(range, _)| range.start == at && range.end <= at + 1 + typed.len())
}

/// The byte ranges of the picked people's names in `text`.
pub fn ranges(text: &str, chosen: &[(String, String)]) -> Vec<Range<usize>> {
    written(text, chosen)
        .into_iter()
        .map(|(range, _)| range)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_at_sign_starts_a_name_only_on_its_own() {
        assert_eq!(typing("hola @so", 8), Some((5, "so")));
        assert_eq!(typing("hola @so", 6), Some((5, "")));
        assert_eq!(typing("@", 1), Some((0, "")));
        assert_eq!(typing("(@ana lu", 8), Some((1, "ana lu")));
        assert_eq!(
            typing("año @ñu", 7),
            Some((5, "ñu")),
            "characters, not bytes"
        );
        assert_eq!(typing("mail@example.com", 16), None);
        assert_eq!(typing("@ana\nhola", 9), None, "another line");
        assert_eq!(typing("@ ana", 5), None);
        assert_eq!(typing("hola", 4), None);
        assert_eq!(typing(&format!("@{}", "a".repeat(60)), 61), None);
    }

    #[test]
    fn names_match_by_any_word_and_numbers_by_their_digits() {
        let number = Some("+5491100000001");
        assert_eq!(rank("Sofía Pérez", number, "sof"), Some(0));
        assert_eq!(rank("Sofía Pérez", number, "perez"), Some(1));
        assert_eq!(rank("Sofía Pérez", number, "ofia"), None);
        assert_eq!(rank("~sofi", number, "sofi"), Some(0), "a profile name");
        assert_eq!(rank("Sofía Pérez", number, "0001"), Some(2));
        assert_eq!(rank("Sofía Pérez", number, "+549"), Some(2));
        assert_eq!(rank("Sofía Pérez", number, "49"), None);
        assert_eq!(rank("Sofía", number, "sofia "), None, "the name is over");
        assert_eq!(rank("Sofía", number, ""), Some(0));
    }

    #[test]
    fn picked_names_go_out_as_numbers() {
        let chosen = vec![
            ("@Ana".to_owned(), "5491100000001@s.whatsapp.net".to_owned()),
            (
                "@Ana Luz".to_owned(),
                "5491100000002@s.whatsapp.net".to_owned(),
            ),
        ];
        let (text, people) = for_sending("hola @Ana Luz, @Ana! y @Anahí @Ana", &chosen);
        assert_eq!(
            text,
            "hola @5491100000002, @5491100000001! y @Anahí @5491100000001"
        );
        assert_eq!(
            people,
            [
                "5491100000002@s.whatsapp.net",
                "5491100000001@s.whatsapp.net"
            ]
        );
        // A name edited since it was picked mentions nobody.
        assert_eq!(for_sending("@An", &chosen), ("@An".to_owned(), vec![]));
    }

    #[test]
    fn a_picked_name_is_complete_up_to_its_last_letter() {
        let chosen = vec![("@Ana".to_owned(), "5491100000001@s.whatsapp.net".to_owned())];
        let complete = |text: &str| {
            let (at, typed) = typing(text, text.chars().count()).expect("an @");
            super::complete(text, at, typed, &chosen)
        };
        assert!(complete("hola @Ana"));
        assert!(complete("hola @Ana "));
        assert!(complete("hola @Ana, vení"));
        assert!(!complete("hola @An"));
        assert!(!complete("hola @Anabel"));
        assert!(!complete("@Ana y @"), "the second one has nobody yet");
        // The cursor inside the name: it is being changed.
        assert!(!super::complete("@Ana", 0, "An", &chosen));
    }

    #[test]
    fn a_lid_group_is_told_lids() {
        let text = "@5491100000001 y @5491100000002";
        assert_eq!(
            readdress(text, "5491100000001@s.whatsapp.net", "100000000000001@lid"),
            "@100000000000001 y @5491100000002"
        );
    }
}
