//! Contacts and places to send: who the contact picker offers, their vCards, positions read from
//! a pasted map link or coordinates, and the protocol messages that carry them. Pure logic; nothing
//! here goes online.

use std::collections::BTreeSet;

use whatsapp_rust::prelude::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::db::Names;
use crate::model::{Chat, ChatKind, bare_jid, is_masked_number, jid_user};

/// A person sent as a contact card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// The name on the card.
    pub name: String,
    /// The phone number with its country code, digits only.
    pub digits: String,
}

/// Someone the contact picker lists: a person whose phone number is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub jid: String,
    /// The name as the chat list shows it (`~Name` for a name they gave themselves).
    pub shown: String,
    pub card: Card,
}

/// The people the contact picker offers: direct chats and saved contacts with a phone number,
/// named like the chat list names them, by name (the ones known only by number last). LID-only
/// entries carry no number and are left out; so is anyone whose number WhatsApp masks (they keep
/// it private) unless they are a saved contact, and so are we.
pub fn people(chats: &[Chat], names: &Names, me: Option<&str>) -> Vec<Person> {
    let mut jids: BTreeSet<&str> = chats
        .iter()
        .filter(|chat| chat.kind == ChatKind::Direct)
        .map(|chat| chat.id.as_str())
        .collect();
    jids.extend(names.saved.keys().map(String::as_str));
    let me = me.map(bare_jid);
    let mut people: Vec<Person> = jids
        .into_iter()
        .filter(|jid| me.as_deref() != Some(*jid))
        .filter_map(|jid| person(jid, chats, names))
        .collect();
    people.sort_by_cached_key(|p| {
        let numbered = p.shown.starts_with('+');
        (numbered, fold(p.shown.trim_start_matches('~')))
    });
    people
}

fn person(jid: &str, chats: &[Chat], names: &Names) -> Option<Person> {
    let digits = jid.strip_suffix("@s.whatsapp.net")?;
    if !(6..=15).contains(&digits.len()) || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let usable = |name: &&String| !name.trim().is_empty() && !is_masked_number(name);
    let chat_name = chats
        .iter()
        .find(|chat| chat.id == jid)
        .and_then(|chat| chat.name.as_ref());
    let (shown, name) = if let Some(saved) = names.saved.get(jid).filter(usable) {
        (saved.clone(), saved.clone())
    } else if chat_name.is_some_and(|name| is_masked_number(name)) {
        return None;
    } else if let Some(name) = chat_name.filter(usable) {
        (name.clone(), name.clone())
    } else if let Some(pushed) = names.pushed.get(jid).filter(usable) {
        (format!("~{pushed}"), pushed.clone())
    } else {
        (format!("+{digits}"), international(digits))
    };
    Some(Person {
        jid: jid.to_owned(),
        shown,
        card: Card {
            name: name.trim().to_owned(),
            digits: digits.to_owned(),
        },
    })
}

/// Whether `person` matches the picker's search: part of the name (accents and case aside), or
/// part of the number when only digits were typed.
pub fn matches(person: &Person, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() {
        return true;
    }
    let compact: String = query
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '+' | '-' | '(' | ')'))
        .collect();
    if !compact.is_empty() && compact.chars().all(|c| c.is_ascii_digit()) {
        return person.card.digits.contains(&compact);
    }
    fold(&person.shown).contains(&fold(query))
}

/// Lowercase without the accents Spanish and Portuguese names carry, for searching.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// The person's vCard 3.0, as WhatsApp writes them: the `waid` parameter carries the WhatsApp
/// number, so phones offer "Message" for it.
pub fn vcard(card: &Card) -> String {
    let name = escape(&card.name);
    format!(
        "BEGIN:VCARD\nVERSION:3.0\nN:;{name};;;\nFN:{name}\nTEL;type=CELL;waid={digits}:{number}\nEND:VCARD",
        digits = card.digits,
        number = international(&card.digits),
    )
}

/// Text for a vCard value: backslashes, commas and semicolons escaped, line breaks as `\n`.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// A number in international form, the country code apart: `+54 91112345678`. Grouping the rest
/// needs each country's numbering plan, which the phone applies itself.
pub fn international(digits: &str) -> String {
    let code = country_code_len(digits);
    if digits.len() <= code {
        return format!("+{digits}");
    }
    format!("+{} {}", &digits[..code], &digits[code..])
}

/// How many digits the country calling code takes (ITU E.164: the codes are prefix-free, so the
/// first digits tell).
fn country_code_len(digits: &str) -> usize {
    const TWO_DIGITS: [&str; 44] = [
        "20", "27", "30", "31", "32", "33", "34", "36", "39", "40", "41", "43", "44", "45", "46",
        "47", "48", "49", "51", "52", "53", "54", "55", "56", "57", "58", "60", "61", "62", "63",
        "64", "65", "66", "81", "82", "84", "86", "90", "91", "92", "93", "94", "95", "98",
    ];
    if digits.starts_with('1') || digits.starts_with('7') {
        1
    } else if digits.get(..2).is_some_and(|two| TWO_DIGITS.contains(&two)) {
        2
    } else {
        3
    }
}

/// One person as a contact message, several as a contacts array.
pub fn contacts_message(cards: &[Card]) -> wa::Message {
    let contact = |card: &Card| {
        let mut contact = wa::message::ContactMessage::default();
        contact.display_name = Some(card.name.clone());
        contact.vcard = Some(vcard(card));
        contact
    };
    let mut message = wa::Message::default();
    match cards {
        [one] => message.contact_message = MessageField::some(contact(one)),
        _ => {
            message.contacts_array_message = MessageField::some({
                let mut array = wa::message::ContactsArrayMessage::default();
                array.display_name = Some(contacts_title(cards));
                array.contacts = cards.iter().map(contact).collect();
                array
            });
        }
    }
    message
}

/// "Ana and 2 other contacts", what the bubble of several contacts says (on both sides: it
/// goes in the message, in the sender's language, as phones send it).
fn contacts_title(cards: &[Card]) -> String {
    let first = cards
        .first()
        .map_or(t!("Contacts"), |card| card.name.as_str());
    match cards.len() {
        0 | 1 => first.to_owned(),
        n => tn!(
            "{first} and {n} other contact|{first} and {n} other contacts",
            n = n - 1,
            first = first
        ),
    }
}

/// A position to send, with the name and address the person typed for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub latitude: f64,
    pub longitude: f64,
    pub name: Option<String>,
    pub address: Option<String>,
}

pub fn location_message(place: &Place) -> wa::Message {
    let text = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let mut message = wa::Message::default();
    message.location_message = MessageField::some({
        let mut location = wa::message::LocationMessage::default();
        location.degrees_latitude = Some(place.latitude);
        location.degrees_longitude = Some(place.longitude);
        location.name = text(&place.name);
        location.address = text(&place.address);
        location
    });
    message
}

/// Where "View on map" goes, the same page a received location opens.
pub fn map_link(latitude: f64, longitude: f64) -> String {
    format!("https://www.google.com/maps?q={latitude},{longitude}")
}

/// A position read from pasted text, with the place's name when the link carries one.
#[derive(Clone, Debug, PartialEq)]
pub struct Pasted {
    pub latitude: f64,
    pub longitude: f64,
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteError {
    /// `goo.gl` and `maps.app.goo.gl` links only say where they lead once opened online.
    ShortLink,
    /// A map link without coordinates (a search or a place by name).
    NoCoordinates,
    NotRecognized,
}

impl PasteError {
    pub fn message(self) -> &'static str {
        match self {
            PasteError::ShortLink => t!(
                "Short links (goo.gl) only say where they lead online, and nothing here goes \
                 online. Open it in your browser and paste the long link from the address bar, or \
                 the coordinates."
            ),
            PasteError::NoCoordinates => t!(
                "This link has no coordinates in it. Open it in your browser, right-click the \
                 place and copy its coordinates."
            ),
            PasteError::NotRecognized => {
                t!("Paste a Google Maps link or coordinates like -34.6037, -58.3816.")
            }
        }
    }
}

/// Reads a position from a pasted map link (Google Maps, Apple Maps, OpenStreetMap, `geo:`) or
/// from coordinates (`-34.6037, -58.3816`, `34.6037 S, 58.3816 W`, `34°36'13.3"S 58°22'53.8"W`).
pub fn read_position(text: &str) -> Result<Pasted, PasteError> {
    let text = text.trim();
    match Link::parse(text) {
        Some(link) => link.position(),
        None => coordinates(text)
            .map(|(latitude, longitude)| Pasted {
                latitude,
                longitude,
                name: None,
            })
            .ok_or(PasteError::NotRecognized),
    }
}

/// A link taken apart: no URL library, just what map links need.
struct Link {
    host: String,
    /// Percent-decoded, `+` read as a space.
    path: String,
    query: Vec<(String, String)>,
    fragment: String,
}

impl Link {
    fn parse(text: &str) -> Option<Link> {
        if let Some(rest) = strip_prefix_ignoring_case(text, "geo:") {
            // geo:lat,lng[,alt][;u=uncertainty][?q=...]
            let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
            let path = path.split(';').next().unwrap_or_default();
            return Some(Link {
                host: "geo".to_owned(),
                path: decode(path, false),
                query: query_pairs(query),
                fragment: String::new(),
            });
        }
        let rest = ["https://", "http://"]
            .iter()
            .find_map(|scheme| strip_prefix_ignoring_case(text, scheme))
            .or_else(|| looks_like_host(text).then_some(text))?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let host = rest[..end].to_ascii_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
        let (rest, fragment) = rest[end..].split_once('#').unwrap_or((&rest[end..], ""));
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        Some(Link {
            host,
            path: decode(path, true),
            query: query_pairs(query),
            fragment: decode(fragment, false),
        })
    }

    fn position(&self) -> Result<Pasted, PasteError> {
        let short = ["goo.gl", "goo.gle", "g.co", "g.page"];
        if short
            .iter()
            .any(|s| self.host == *s || self.host.ends_with(&format!(".{s}")))
        {
            return Err(PasteError::ShortLink);
        }
        let segments: Vec<&str> = self
            .path
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        // /maps/place/<name>/@lat,lng,zoom: the place's name, unless the "name" is coordinates.
        let mut name = segments
            .iter()
            .position(|s| *s == "place")
            .and_then(|i| segments.get(i + 1))
            .filter(|s| !s.starts_with('@') && coordinates(s).is_none())
            .map(|s| (*s).to_owned());
        let mut search_text = None;
        let mut found = pinned(&self.path);
        for key in [
            "q",
            "query",
            "ll",
            "center",
            "destination",
            "daddr",
            "sll",
            "cbll",
            "cp",
        ] {
            let Some(value) = self.value(key) else {
                continue;
            };
            // q=-34.6,-58.3 (Label), q=loc:-34.6,-58.3; Bing writes cp=lat~lng.
            let (value, label) = match value.split_once('(') {
                Some((before, after)) => (before, after.split(')').next()),
                None => (value, None),
            };
            let value = value.trim().trim_start_matches("loc:").replace('~', ",");
            match coordinates(&value) {
                Some(point) if found.is_none() => {
                    found = Some(point);
                    if let Some(label) = label.map(str::trim).filter(|l| !l.is_empty()) {
                        name = Some(label.to_owned());
                    }
                }
                Some(_) => {}
                None if matches!(key, "q" | "query") && !value.is_empty() => {
                    search_text = Some(value);
                }
                None => {}
            }
        }
        let found = found
            .or_else(|| self.pair_of("mlat", "mlon"))
            .or_else(|| {
                // /@lat,lng,zoom: where the map is centered.
                segments.iter().find_map(|s| {
                    let mut parts = s.strip_prefix('@')?.split(',');
                    coordinates(&format!("{},{}", parts.next()?, parts.next()?))
                })
            })
            .or_else(|| {
                // /maps/search/lat,+lng and /maps/place/lat,lng.
                segments
                    .windows(2)
                    .filter(|w| matches!(w[0], "place" | "search"))
                    .find_map(|w| coordinates(w[1]))
            })
            .or_else(|| {
                // OpenStreetMap: #map=zoom/lat/lng.
                let mut parts = self.fragment.strip_prefix("map=")?.split('/').skip(1);
                coordinates(&format!("{},{}", parts.next()?, parts.next()?))
            })
            .or_else(|| {
                (self.host == "geo").then(|| {
                    let mut parts = self.path.split(',');
                    coordinates(&format!("{},{}", parts.next()?, parts.next()?))
                })?
            });
        let Some((latitude, longitude)) = found else {
            return Err(PasteError::NoCoordinates);
        };
        // Apple Maps: ll=lat,lng&q=Name.
        let name = name.or(search_text).filter(|n| !n.trim().is_empty());
        Ok(Pasted {
            latitude,
            longitude,
            name,
        })
    }

    fn value(&self, key: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    fn pair_of(&self, latitude: &str, longitude: &str) -> Option<(f64, f64)> {
        coordinates(&format!(
            "{},{}",
            self.value(latitude)?,
            self.value(longitude)?
        ))
    }
}

/// Google's place links end in `!3d<lat>!4d<lng>`: the pin itself, not where the map is centered.
fn pinned(path: &str) -> Option<(f64, f64)> {
    let after = |marker: &str, text: &str| -> Option<String> {
        let start = text.rfind(marker)? + marker.len();
        Some(
            text[start..]
                .chars()
                .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-'))
                .collect(),
        )
    };
    let latitude = after("!3d", path)?;
    let longitude = after("!4d", path)?;
    coordinates(&format!("{latitude},{longitude}"))
}

fn strip_prefix_ignoring_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &text[prefix.len()..])
}

/// `maps.google.com/...` pasted without `https://`.
fn looks_like_host(text: &str) -> bool {
    let host = text.split(['/', '?', '#']).next().unwrap_or_default();
    let top = host.rsplit('.').next().unwrap_or_default();
    host.contains('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
        && top.len() >= 2
        && top.chars().all(|c| c.is_ascii_alphabetic())
}

fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key, true), decode(value, true))
        })
        .collect()
}

/// Percent-decoding; `+` means a space in queries and in Google's paths.
fn decode(text: &str, plus_is_space: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
                continue;
            }
            (b'+', _) if plus_is_space => out.push(b' '),
            (byte, _) => out.push(byte),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Which coordinate a hemisphere letter belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    Latitude,
    Longitude,
}

/// Latitude and longitude from text: decimal degrees or degrees, minutes and seconds, signed or
/// with hemisphere letters, separated by a comma, a semicolon or a space.
fn coordinates(text: &str) -> Option<(f64, f64)> {
    let (first, second) = pair(text.trim())?;
    let (a, a_axis) = component(&first)?;
    let (b, b_axis) = component(&second)?;
    use Axis::{Latitude, Longitude};
    let (latitude, longitude) = match (a_axis, b_axis) {
        (Some(Longitude), Some(Latitude) | None) | (None, Some(Latitude)) => (b, a),
        (Some(x), Some(y)) if x == y => return None,
        _ => (a, b),
    };
    ((-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude))
        .then_some((latitude, longitude))
}

/// The two halves of a coordinate pair.
fn pair(text: &str) -> Option<(String, String)> {
    let separators = text.matches([',', ';']).count();
    if separators == 1 {
        let (a, b) = text.split_once([',', ';'])?;
        return Some((a.trim().to_owned(), b.trim().to_owned()));
    }
    // Words; a hemisphere letter standing alone joins the number before it ("34.6 S").
    let mut words: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        match words.last_mut() {
            Some(last) if axis_of(word).is_some() && word.chars().count() == 1 => {
                last.push_str(word)
            }
            _ => words.push(word.to_owned()),
        }
    }
    let [a, b] = <[String; 2]>::try_from(words).ok()?;
    match separators {
        0 => Some((a, b)),
        // Decimal commas: "-34,6037 -58,3816".
        2 if !text.contains('.') && a.matches(',').count() == 1 && b.matches(',').count() == 1 => {
            Some((a.replace(',', "."), b.replace(',', ".")))
        }
        _ => None,
    }
}

fn axis_of(letter: &str) -> Option<(Axis, bool)> {
    match letter {
        "N" | "n" => Some((Axis::Latitude, false)),
        "S" | "s" => Some((Axis::Latitude, true)),
        "E" | "e" => Some((Axis::Longitude, false)),
        "W" | "w" => Some((Axis::Longitude, true)),
        _ => None,
    }
}

/// One coordinate: `-34.6037`, `34.6037° S`, `S 34.6037`, `34°36'13.3"S`.
fn component(text: &str) -> Option<(f64, Option<Axis>)> {
    let mut text = text.trim();
    let mut side = None;
    let last = text.get(text.len().saturating_sub(1)..).and_then(axis_of);
    let first = text.get(..1).and_then(axis_of);
    if let Some(found) = last {
        side = Some(found);
        text = text[..text.len() - 1].trim_end();
    } else if let Some(found) = first {
        side = Some(found);
        text = text[1..].trim_start();
    }
    let parts: Vec<&str> = text
        .split(|c: char| matches!(c, '°' | 'º' | '\'' | '′' | '"' | '″') || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut magnitude = number(parts[0])?.abs();
    for (part, per_degree) in parts[1..].iter().zip([60.0, 3600.0]) {
        let value = number(part)?;
        if !(0.0..60.0).contains(&value) || part.starts_with(['-', '+']) {
            return None;
        }
        magnitude += value / per_degree;
    }
    let negative = parts[0].starts_with('-');
    let value = match side {
        Some((_, true)) if negative => return None,
        Some((_, true)) => -magnitude,
        _ if negative => -magnitude,
        _ => magnitude,
    };
    Some((value, side.map(|(axis, _)| axis)))
}

/// A plain decimal number (no exponents, no `inf`).
fn number(text: &str) -> Option<f64> {
    let plain = text.chars().any(|c| c.is_ascii_digit())
        && text
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+'));
    plain
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|n| n.is_finite())
}

/// The phone number part of a JID, for showing under a name.
pub fn number_label(person: &Person) -> String {
    international(jid_user(&person.jid))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(text: &str) -> (f64, f64, Option<String>) {
        let pasted = read_position(text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
        (pasted.latitude, pasted.longitude, pasted.name)
    }

    fn close(found: (f64, f64, Option<String>), latitude: f64, longitude: f64) -> Option<String> {
        assert!(
            (found.0 - latitude).abs() < 1e-6 && (found.1 - longitude).abs() < 1e-6,
            "{found:?} is not {latitude}, {longitude}"
        );
        found.2
    }

    #[test]
    fn vcards_escape_names_and_format_numbers() {
        let card = Card {
            name: "Pérez; Ana, \"Jr\" \\ dev\nsecond line".to_owned(),
            digits: "5491112345678".to_owned(),
        };
        let vcard = vcard(&card);
        let lines: Vec<&str> = vcard.lines().collect();
        assert_eq!(lines[0], "BEGIN:VCARD");
        assert_eq!(lines[1], "VERSION:3.0");
        assert_eq!(
            lines[2],
            "N:;Pérez\\; Ana\\, \"Jr\" \\\\ dev\\nsecond line;;;"
        );
        assert_eq!(lines[3], "FN:Pérez\\; Ana\\, \"Jr\" \\\\ dev\\nsecond line");
        assert_eq!(lines[4], "TEL;type=CELL;waid=5491112345678:+54 91112345678");
        assert_eq!(lines[5], "END:VCARD");
        assert_eq!(lines.len(), 6);
    }

    #[test]
    fn numbers_keep_their_country_code_apart() {
        assert_eq!(international("14155550123"), "+1 4155550123");
        assert_eq!(international("79161234567"), "+7 9161234567");
        assert_eq!(international("447911123456"), "+44 7911123456");
        assert_eq!(international("5491112345678"), "+54 91112345678");
        assert_eq!(international("8613800138000"), "+86 13800138000");
        assert_eq!(international("59171234567"), "+591 71234567");
        assert_eq!(international("351912345678"), "+351 912345678");
        assert_eq!(international("971501234567"), "+971 501234567");
        assert_eq!(international("54"), "+54");
    }

    #[test]
    fn one_contact_or_an_array() {
        let ana = Card {
            name: "Ana".to_owned(),
            digits: "5491111111111".to_owned(),
        };
        let leo = Card {
            name: "Leo".to_owned(),
            digits: "5491122222222".to_owned(),
        };
        let single = contacts_message(std::slice::from_ref(&ana));
        let contact = single.contact_message.as_option().expect("a contact");
        assert_eq!(contact.display_name.as_deref(), Some("Ana"));
        assert!(
            contact
                .vcard
                .as_deref()
                .unwrap()
                .contains("waid=5491111111111")
        );
        assert!(single.contacts_array_message.as_option().is_none());

        let both = contacts_message(&[ana, leo]);
        let array = both.contacts_array_message.as_option().expect("an array");
        assert_eq!(
            array.display_name.as_deref(),
            Some("Ana and 1 other contact")
        );
        assert_eq!(array.contacts.len(), 2);
        assert_eq!(array.contacts[1].display_name.as_deref(), Some("Leo"));
        // Drawn like a received one.
        assert_eq!(
            crate::convert::body_of(&both),
            crate::model::Body::Contact {
                name: "Ana and 1 other contact".to_owned()
            }
        );
    }

    #[test]
    fn locations_carry_name_and_address_only_when_typed() {
        let message = location_message(&Place {
            latitude: -34.6037,
            longitude: -58.3816,
            name: Some("  Obelisco ".to_owned()),
            address: Some("   ".to_owned()),
        });
        let location = message.location_message.as_option().unwrap();
        assert_eq!(location.degrees_latitude, Some(-34.6037));
        assert_eq!(location.degrees_longitude, Some(-58.3816));
        assert_eq!(location.name.as_deref(), Some("Obelisco"));
        assert_eq!(location.address, None);
    }

    #[test]
    fn coordinates_as_people_paste_them() {
        for text in [
            "-34.6037, -58.3816",
            "-34.6037,-58.3816",
            " -34.6037 -58.3816 ",
            "-34.6037; -58.3816",
            "34.6037 S, 58.3816 W",
            "34.6037S 58.3816W",
            "34.6037° S, 58.3816° W",
            "S 34.6037, W 58.3816",
            "58.3816 W, 34.6037 S",
            "-34,6037 -58,3816",
        ] {
            close(place(text), -34.6037, -58.3816);
        }
        // Degrees, minutes and seconds, as Google Maps shows a dropped pin.
        close(place("34°36'13.3\"S 58°22'53.8\"W"), -34.603694, -58.381611);
        close(
            place("34° 36′ 13.3″ S, 58° 22′ 53.8″ W"),
            -34.603694,
            -58.381611,
        );
        for text in [
            "hello",
            "91, 10",
            "10, 181",
            "-34.6, -58.3, 4",
            "34.6 N, 58.3 S",
            "-34.6 S, 58.3",
            "1e2, 3",
            "inf, 3",
            "",
        ] {
            assert_eq!(
                read_position(text),
                Err(PasteError::NotRecognized),
                "{text}"
            );
        }
    }

    #[test]
    fn google_maps_links() {
        close(
            place("https://maps.google.com/?q=-34.6037,-58.3816"),
            -34.6037,
            -58.3816,
        );
        close(
            place("https://www.google.com/maps?q=-34.6037,-58.3816"),
            -34.6037,
            -58.3816,
        );
        close(
            place("maps.google.com/maps?q=loc:-34.6037,-58.3816"),
            -34.6037,
            -58.3816,
        );
        close(
            place("https://www.google.com/maps/search/?api=1&query=-34.6037%2C-58.3816"),
            -34.6037,
            -58.3816,
        );
        close(
            place("https://www.google.com/maps/@-34.6037,-58.3816,15z?entry=ttu"),
            -34.6037,
            -58.3816,
        );
        close(
            place("https://www.google.com/maps/search/-34.6037,+-58.3816?entry=ttu"),
            -34.6037,
            -58.3816,
        );
        // A place link: the pin (!3d!4d), not the map's center (@), and the place's name.
        let name = close(
            place(
                "https://www.google.com/maps/place/Obelisco+de+Buenos+Aires/@-34.6040,-58.3830,17z/\
                 data=!3m1!4b1!4m6!3m5!1s0x95bccacb9f8ff113:0x22d11c5e2f6d1b2!8m2!3d-34.6037389!\
                 4d-58.3815704!16s%2Fm%2F02qhxh",
            ),
            -34.6037389,
            -58.3815704,
        );
        assert_eq!(name.as_deref(), Some("Obelisco de Buenos Aires"));
        // A place link without the pin: where the map is centered.
        let name = close(
            place("https://www.google.com/maps/place/Caf%C3%A9+Tortoni/@-34.6087,-58.3786,17z"),
            -34.6087,
            -58.3786,
        );
        assert_eq!(name.as_deref(), Some("Café Tortoni"));
        let name = close(
            place("https://maps.google.com/maps?q=-34.6037,-58.3816+(Meeting+point)"),
            -34.6037,
            -58.3816,
        );
        assert_eq!(name.as_deref(), Some("Meeting point"));
    }

    #[test]
    fn other_map_links() {
        let name = close(
            place("https://maps.apple.com/?ll=-34.6037,-58.3816&q=Obelisco"),
            -34.6037,
            -58.3816,
        );
        assert_eq!(name.as_deref(), Some("Obelisco"));
        close(
            place("https://www.openstreetmap.org/?mlat=-34.6037&mlon=-58.3816#map=17/-34.6/-58.3"),
            -34.6037,
            -58.3816,
        );
        close(
            place("https://www.openstreetmap.org/#map=17/-34.6037/-58.3816"),
            -34.6037,
            -58.3816,
        );
        close(place("geo:-34.6037,-58.3816?z=15"), -34.6037, -58.3816);
        let name = close(
            place("geo:0,0?q=-34.6037,-58.3816(Obelisco)"),
            -34.6037,
            -58.3816,
        );
        assert_eq!(name.as_deref(), Some("Obelisco"));
    }

    #[test]
    fn links_without_coordinates_say_why() {
        for short in [
            "https://maps.app.goo.gl/AbCdEf123",
            "https://goo.gl/maps/AbCdEf123",
            "maps.app.goo.gl/AbCdEf123",
        ] {
            assert_eq!(read_position(short), Err(PasteError::ShortLink), "{short}");
        }
        for link in [
            "https://www.google.com/maps/place/Obelisco",
            "https://maps.google.com/?q=Obelisco+Buenos+Aires",
            "https://example.com/somewhere",
        ] {
            assert_eq!(
                read_position(link),
                Err(PasteError::NoCoordinates),
                "{link}"
            );
        }
    }

    #[test]
    fn the_picker_lists_people_with_a_number() {
        let chat = |id: &str, name: Option<&str>| {
            let mut chat = Chat::new(id.to_owned());
            chat.name = name.map(str::to_owned);
            chat
        };
        let chats = vec![
            chat("5491111111111@s.whatsapp.net", None),
            // Known only by the name they gave themselves.
            chat("5491122222222@s.whatsapp.net", None),
            // Known only by number.
            chat("5491133333333@s.whatsapp.net", None),
            // Their number is private: left out.
            chat("5491144444444@s.whatsapp.net", Some("+54∙∙∙∙∙∙∙∙∙44")),
            // Private number, but a saved contact: listed by the saved name.
            chat("5491155555555@s.whatsapp.net", Some("+54∙∙∙∙∙∙∙∙∙55")),
            chat("120363000000000001@g.us", Some("Group")),
            chat("123456789012345@lid", Some("Someone")),
            chat("5491100000000@s.whatsapp.net", Some("Me")),
        ];
        let mut names = Names::default();
        names
            .saved
            .insert("5491111111111@s.whatsapp.net".into(), "Ánibal".into());
        names
            .saved
            .insert("5491155555555@s.whatsapp.net".into(), "Bea".into());
        // A saved contact with no chat yet.
        names
            .saved
            .insert("5491166666666@s.whatsapp.net".into(), "Ceci".into());
        names
            .saved
            .insert("123456789012345@lid".into(), "Lid only".into());
        names
            .saved
            .insert("120363000000000001@g.us".into(), "Group".into());
        names
            .pushed
            .insert("5491122222222@s.whatsapp.net".into(), "zoe".into());
        let people = people(&chats, &names, Some("5491100000000:4@s.whatsapp.net"));
        let shown: Vec<&str> = people.iter().map(|p| p.shown.as_str()).collect();
        assert_eq!(
            shown,
            ["Ánibal", "Bea", "Ceci", "~zoe", "+5491133333333"],
            "{people:#?}"
        );
        assert_eq!(people[3].card.name, "zoe");
        assert_eq!(people[4].card.name, "+54 91133333333");
        assert_eq!(people[0].card.digits, "5491111111111");

        let found = |query: &str| -> Vec<&str> {
            people
                .iter()
                .filter(|p| matches(p, query))
                .map(|p| p.shown.as_str())
                .collect()
        };
        assert_eq!(found("anib"), ["Ánibal"]);
        assert_eq!(found("ZOE"), ["~zoe"]);
        assert_eq!(found("+54 9 11 3333"), ["+5491133333333"]);
        assert_eq!(found("66666"), ["Ceci"]);
        assert_eq!(found("  ").len(), 5);
        assert!(found("nobody").is_empty());
        assert_eq!(number_label(&people[1]), "+54 91155555555");
    }
}
