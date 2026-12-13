//! The interface's languages. The English text in the code is the key: `t!("Archive chat")`, or
//! `t!("{name} is typing…", name = name)` with named blanks, since word order changes between
//! languages. `tn!("{n} message|{n} messages", n = count)` is a text with a plural: its forms
//! split by `|` (English has two; each language has as many as it needs, see
//! [`Language::forms`]) and the one the count asks for is shown.
//!
//! Each other language is a JSON file of English to translation in `locales/`, built into the
//! program; only the language in use is read, once, and English reads nothing at all. A text
//! missing from a file shows in English.
//!
//! Texts the app composes and keeps (group notices, chats' previews, quotes) are kept in no
//! language: see [`Composed`] and `say!`. They are put into words when they are drawn, so
//! changing the language changes them too.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// The interface's text in the language in use, from its English.
macro_rules! t {
    ($text:literal) => {
        $crate::i18n::text($text)
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::text($text),
            &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+],
        )
    };
}

/// A text with a plural (`"{n} message|{n} messages"`), in the form the count `n` asks for.
macro_rules! tn {
    ($text:literal, n = $n:expr $(, $name:ident = $value:expr)* $(,)?) => {{
        let n = $n;
        $crate::i18n::fill(
            $crate::i18n::form($crate::i18n::text($text), n as u64),
            &[("n", &n as &dyn std::fmt::Display) $(, (stringify!($name), &$value as &dyn std::fmt::Display))*],
        )
    }};
}

/// A text to keep in no language (a [`Composed`]): its English and its values, which are texts
/// (`String`, `&str`) or other composed texts.
macro_rules! say {
    ($text:literal) => {
        $crate::i18n::Composed::phrase($text, Vec::new())
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::i18n::Composed::phrase(
            $text,
            vec![$((stringify!($name), $crate::i18n::Value::from($value))),+],
        )
    };
}

/// [`say!`] for a text with a plural, like [`tn!`].
macro_rules! say_n {
    ($text:literal, n = $n:expr $(, $name:ident = $value:expr)* $(,)?) => {
        $crate::i18n::Composed::phrase(
            $text,
            vec![("n", $crate::i18n::Value::Count($n as u64)) $(, (stringify!($name), $crate::i18n::Value::from($value)))*],
        )
    };
}

/// An error in the app's own words (a [`Said`]): its English for the log, its translation for
/// the window (see [`on_screen`]).
macro_rules! said {
    ($text:literal) => {
        $crate::i18n::Said::new($text, $crate::i18n::text($text))
    };
    ($text:literal, $($name:ident = $value:expr),+ $(,)?) => {{
        let values: &[(&str, &dyn std::fmt::Display)] =
            &[$((stringify!($name), &$value as &dyn std::fmt::Display)),+];
        $crate::i18n::Said::new(
            $crate::i18n::fill($text, values),
            $crate::i18n::fill($crate::i18n::text($text), values),
        )
    }};
}

/// The English of a text translated later, through [`text`] (a table of keys): written this way,
/// the translations test finds it.
macro_rules! key {
    ($text:literal) => {
        $text
    };
}

// After the macros, so the modules have them.
mod composed;
mod said;

pub use composed::{Composed, MARK, Value, literal, shown, shown_for, written};
pub use said::{Said, on_screen, said};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Language {
    #[default]
    English,
    Spanish,
    Portuguese,
    French,
    German,
    Italian,
    Polish,
    Russian,
    Turkish,
}

impl Language {
    pub const ALL: [Language; 9] = [
        Language::English,
        Language::Spanish,
        Language::Portuguese,
        Language::French,
        Language::German,
        Language::Italian,
        Language::Polish,
        Language::Russian,
        Language::Turkish,
    ];

    /// Its name in itself, as language lists show it.
    pub fn name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::Spanish => "Español",
            Language::Portuguese => "Português (Brasil)",
            Language::French => "Français",
            Language::German => "Deutsch",
            Language::Italian => "Italiano",
            Language::Polish => "Polski",
            Language::Russian => "Русский",
            Language::Turkish => "Türkçe",
        }
    }

    /// Its code, as `language.txt` and `CHIGOSAPP_LANG` hold it.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::Spanish => "es",
            Language::Portuguese => "pt-BR",
            Language::French => "fr",
            Language::German => "de",
            Language::Italian => "it",
            Language::Polish => "pl",
            Language::Russian => "ru",
            Language::Turkish => "tr",
        }
    }

    /// A code such as `es`, `es-AR`, `pt` or `PT-br`.
    pub fn of_code(code: &str) -> Option<Language> {
        let code = code.trim().replace('_', "-");
        Language::ALL.into_iter().find(|l| {
            l.code().eq_ignore_ascii_case(&code)
                || l.code().split('-').next().is_some_and(|primary| {
                    code.split('-')
                        .next()
                        .is_some_and(|c| c.eq_ignore_ascii_case(primary))
                })
        })
    }

    /// Its translations: English to this language.
    fn source(self) -> &'static str {
        match self {
            Language::English => "{}",
            Language::Spanish => include_str!("../locales/es.json"),
            Language::Portuguese => include_str!("../locales/pt-BR.json"),
            Language::French => include_str!("../locales/fr.json"),
            Language::German => include_str!("../locales/de.json"),
            Language::Italian => include_str!("../locales/it.json"),
            Language::Polish => include_str!("../locales/pl.json"),
            Language::Russian => include_str!("../locales/ru.json"),
            Language::Turkish => include_str!("../locales/tr.json"),
        }
    }

    /// The language the system shows its own interface in (Windows' display language; elsewhere
    /// the first of the preferred languages Chigosapp has), else English.
    pub fn of_system() -> Language {
        #[cfg(windows)]
        {
            // SAFETY: no arguments; it reads the user's setting.
            let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
            Language::of_primary(id & 0x3FF)
        }
        #[cfg(not(windows))]
        {
            // "es-AR", or "es_AR.UTF-8" from Linux's locale variables: the part before the dot.
            sys_locale::get_locales()
                .find_map(|code| Language::of_code(code.split('.').next().unwrap_or_default()))
                .unwrap_or_default()
        }
    }

    /// The language menu's first choice: the system's language, named.
    pub fn automatic_label() -> String {
        let language = Language::of_system().name();
        #[cfg(windows)]
        let label = t!("Same as Windows ({language})", language = language);
        #[cfg(not(windows))]
        let label = t!("Same as the system ({language})", language = language);
        label
    }

    /// From a Windows primary language id.
    #[cfg(windows)]
    fn of_primary(primary: u16) -> Language {
        match primary {
            0x0A => Language::Spanish,
            0x16 => Language::Portuguese,
            0x0C => Language::French,
            0x07 => Language::German,
            0x10 => Language::Italian,
            0x15 => Language::Polish,
            0x19 => Language::Russian,
            0x1F => Language::Turkish,
            _ => Language::English,
        }
    }

    /// How many forms its plural texts have, in the order [`Language::plural`] numbers them:
    /// one and other in most; one, few and many in Polish and Russian.
    pub fn forms(self) -> usize {
        match self {
            Language::Polish | Language::Russian => 3,
            _ => 2,
        }
    }

    /// Which of its plural forms a count takes.
    fn plural(self, n: u64) -> usize {
        let (ten, hundred) = (n % 10, n % 100);
        let few = (2..=4).contains(&ten) && !(12..=14).contains(&hundred);
        match self {
            Language::Russian if ten == 1 && hundred != 11 => 0,
            Language::Russian | Language::Polish if few => 1,
            Language::Russian | Language::Polish if n == 1 => 0,
            Language::Russian | Language::Polish => 2,
            // French says "0 message" like "1 message".
            Language::French if n <= 1 => 0,
            _ if n == 1 => 0,
            _ => 1,
        }
    }

    fn index(self) -> usize {
        Language::ALL.iter().position(|l| *l == self).unwrap_or(0)
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);
static TABLES: [OnceLock<HashMap<Box<str>, &'static str>>; Language::ALL.len()] =
    [const { OnceLock::new() }; Language::ALL.len()];

#[cfg(test)]
thread_local! {
    /// Tests set the language for their own thread only: they run side by side.
    static TEST_LANGUAGE: std::cell::Cell<Option<Language>> = const { std::cell::Cell::new(None) };
}

/// Shows the interface in `language` from the next frame on.
pub fn set(language: Language) {
    CURRENT.store(language.index() as u8, Ordering::Relaxed);
}

/// Sets the language of this test's thread (see `TEST_LANGUAGE`).
#[cfg(test)]
pub fn set_for_test(language: Language) {
    TEST_LANGUAGE.with(|current| current.set(Some(language)));
}

pub fn current() -> Language {
    #[cfg(test)]
    if let Some(language) = TEST_LANGUAGE.with(std::cell::Cell::get) {
        return language;
    }
    Language::ALL
        .get(CURRENT.load(Ordering::Relaxed) as usize)
        .copied()
        .unwrap_or_default()
}

/// `english` in the language in use (`t!` calls this).
pub fn text(english: &'static str) -> &'static str {
    translate(english)
}

/// `english` in the language in use, for texts known only at run time (the phrases of a
/// [`Composed`]); itself when the language has no translation of it.
pub fn translate(english: &str) -> &str {
    let language = current();
    if language == Language::English {
        return english;
    }
    table(language).get(english).copied().unwrap_or(english)
}

/// The language's translations, read the first time they are needed. The texts stay for the
/// whole run, so they are handed out as `'static`.
fn table(language: Language) -> &'static HashMap<Box<str>, &'static str> {
    TABLES[language.index()].get_or_init(|| {
        let read: HashMap<String, String> =
            serde_json::from_str(language.source()).unwrap_or_default();
        read.into_iter()
            .filter(|(_, text)| !text.is_empty())
            .map(|(english, text)| (english.into_boxed_str(), &*Box::leak(text.into_boxed_str())))
            .collect()
    })
}

/// The form of a plural text (its forms split by `|`) that `n` takes in the language in use. A
/// text with as many forms as English has is read the English way (an untranslated one).
pub fn form(text: &str, n: u64) -> &str {
    if !text.contains('|') {
        return text;
    }
    let forms: Vec<&str> = text.split('|').collect();
    let language = current();
    let index = if forms.len() == language.forms() {
        language.plural(n)
    } else {
        Language::English.plural(n)
    };
    forms[index.min(forms.len() - 1)]
}

/// Puts the values in their blanks (`{name}`); `{{` and `}}` are braces.
pub fn fill(template: &str, values: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(at) = rest.find(['{', '}']) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            out.push_str(&rest[..1]);
            rest = &rest[2..];
        } else if let Some(end) = rest.find('}').filter(|_| rest.starts_with('{'))
            && let Some((_, value)) = values.iter().find(|(name, _)| *name == &rest[1..end])
        {
            out.push_str(&value.to_string());
            rest = &rest[end + 1..];
        } else {
            out.push_str(&rest[..1]);
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// `language.txt` in the data folder: the language picked on the profile page. None there
/// means Windows' language.
fn choice_file() -> PathBuf {
    crate::paths::data_dir().join("language.txt")
}

/// The language picked on the profile page, if one was.
pub fn chosen() -> Option<Language> {
    if crate::paths::demo_run() {
        return None;
    }
    std::fs::read_to_string(choice_file())
        .ok()
        .and_then(|code| Language::of_code(&code))
}

/// The language to start in: `CHIGOSAPP_LANG` when set (the demo's screenshots), else the one
/// picked on the profile page, else Windows'. The demo starts in English, like its screenshots.
pub fn start() {
    let forced = std::env::var("CHIGOSAPP_LANG")
        .ok()
        .and_then(|code| Language::of_code(&code));
    let language = forced.unwrap_or_else(|| {
        if crate::paths::demo_run() {
            Language::English
        } else {
            chosen().unwrap_or_else(Language::of_system)
        }
    });
    set(language);
}

/// Picks the interface's language (`None`: Windows') and keeps the choice for the next launch,
/// except in the demo, which saves nothing.
pub fn choose(language: Option<Language>) {
    set(language.unwrap_or_else(Language::of_system));
    if crate::paths::demo_run() {
        return;
    }
    let result = match language {
        Some(language) => std::fs::create_dir_all(crate::paths::data_dir())
            .and_then(|()| std::fs::write(choice_file(), language.code())),
        None => match std::fs::remove_file(choice_file()) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    if let Err(error) = result {
        crate::paths::debug_log(&format!("language: not saved: {error}"));
    }
}

/// A month's name on its own, as a heading shows it ("December").
pub fn month(month0: u32) -> &'static str {
    let months = [
        t!("January"),
        t!("February"),
        t!("March"),
        t!("April"),
        t!("May"),
        t!("June"),
        t!("July"),
        t!("August"),
        t!("September"),
        t!("October"),
        t!("November"),
        t!("December"),
    ];
    months[month0 as usize % 12]
}

/// A day of a month as the language writes it ("December 5").
pub fn day_of_month(day: &impl chrono::Datelike) -> String {
    let template = match day.month0() {
        0 => t!("January {day}"),
        1 => t!("February {day}"),
        2 => t!("March {day}"),
        3 => t!("April {day}"),
        4 => t!("May {day}"),
        5 => t!("June {day}"),
        6 => t!("July {day}"),
        7 => t!("August {day}"),
        8 => t!("September {day}"),
        9 => t!("October {day}"),
        10 => t!("November {day}"),
        _ => t!("December {day}"),
    };
    fill(template, &[("day", &day.day())])
}

/// A whole date as the language writes it ("December 5, 2026").
pub fn date(day: &impl chrono::Datelike) -> String {
    t!(
        "{date}, {year}",
        date = day_of_month(day),
        year = day.year()
    )
}

/// A month and its year, as a heading shows them ("December 2026").
pub fn month_and_year(day: &impl chrono::Datelike) -> String {
    t!(
        "{month} {year}",
        month = month(day.month0()),
        year = day.year()
    )
}

/// The English of [`weekday`]'s and [`day_of_month`]'s texts, for [`Composed`] dates (a test
/// checks they say the same).
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const DAYS_OF_MONTH: [&str; 12] = [
    "January {day}",
    "February {day}",
    "March {day}",
    "April {day}",
    "May {day}",
    "June {day}",
    "July {day}",
    "August {day}",
    "September {day}",
    "October {day}",
    "November {day}",
    "December {day}",
];

/// [`weekday`] kept in no language.
pub fn composed_weekday(day: &impl chrono::Datelike) -> Composed {
    let index = day.weekday().num_days_from_monday() as usize % 7;
    Composed::phrase(WEEKDAYS[index], Vec::new())
}

/// [`date`] kept in no language.
pub fn composed_date(day: &impl chrono::Datelike) -> Composed {
    let of_month = Composed::phrase(
        DAYS_OF_MONTH[day.month0() as usize % 12],
        vec![("day", Value::Count(u64::from(day.day())))],
    );
    Composed::phrase(
        "{date}, {year}",
        vec![
            ("date", Value::Text(of_month)),
            ("year", Value::Count(day.year().max(0) as u64)),
        ],
    )
}

/// The day of the week's name.
pub fn weekday(day: &impl chrono::Datelike) -> &'static str {
    let days = [
        t!("Monday"),
        t!("Tuesday"),
        t!("Wednesday"),
        t!("Thursday"),
        t!("Friday"),
        t!("Saturday"),
        t!("Sunday"),
    ];
    days[day.weekday().num_days_from_monday() as usize % 7]
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use crate::i18n::*;

    #[test]
    fn blanks_are_filled_by_name() {
        let name = "Ana";
        assert_eq!(
            fill("{name} is typing", &[("name", &name)]),
            "Ana is typing"
        );
        assert_eq!(
            fill("{b} then {a}, {{a}} {missing}", &[("a", &1), ("b", &"two")]),
            "two then 1, {a} {missing}"
        );
    }

    #[test]
    fn windows_languages_map_to_ours() {
        #[cfg(windows)]
        {
            assert_eq!(Language::of_primary(0x0A), Language::Spanish);
            assert_eq!(Language::of_primary(0x16), Language::Portuguese);
            assert_eq!(Language::of_primary(0x11), Language::English);
        }
        assert_eq!(Language::of_code("pt"), Some(Language::Portuguese));
        assert_eq!(Language::of_code("PT-br"), Some(Language::Portuguese));
        assert_eq!(Language::of_code("es_AR"), Some(Language::Spanish));
        assert_eq!(Language::of_code(" es\n"), Some(Language::Spanish));
        assert_eq!(Language::of_code("xx"), None);
        assert_eq!(Language::of_code(""), None);
    }

    #[test]
    fn plurals_take_each_languages_form() {
        let forms = |language: Language, ns: &[u64]| -> Vec<usize> {
            ns.iter().map(|n| language.plural(*n)).collect()
        };
        assert_eq!(forms(Language::English, &[0, 1, 2, 11]), [1, 0, 1, 1]);
        assert_eq!(forms(Language::French, &[0, 1, 2]), [0, 0, 1]);
        assert_eq!(
            forms(Language::Russian, &[1, 2, 5, 11, 12, 21, 22, 25, 111]),
            [0, 1, 2, 2, 2, 0, 1, 2, 2]
        );
        assert_eq!(
            forms(Language::Polish, &[1, 2, 5, 12, 21, 22, 25]),
            [0, 1, 2, 2, 2, 1, 2]
        );
        set_for_test(Language::Russian);
        assert_eq!(form("{n} а|{n} б|{n} в", 22), "{n} б");
        // An English text in a Russian run: the English way.
        assert_eq!(form("{n} message|{n} messages", 22), "{n} messages");
        set_for_test(Language::English);
        let english = |n: u64| fill(form("{n} message|{n} messages", n), &[("n", &n)]);
        assert_eq!(english(1), "1 message");
        assert_eq!(english(3), "3 messages");
    }

    #[test]
    fn dates_read_in_the_language() {
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 5).unwrap();
        set_for_test(Language::English);
        assert_eq!(date(&day), "December 5, 2026");
        assert_eq!(weekday(&day), "Saturday");
        assert_eq!(month_and_year(&day), "December 2026");
        set_for_test(Language::Spanish);
        assert_eq!(date(&day), "5 de diciembre de 2026");
        assert_eq!(weekday(&day), "Sábado");
        // Dates kept in no language say the same as the ones drawn at once, in every language.
        for language in Language::ALL {
            set_for_test(language);
            for offset in 0..400 {
                let day = day + chrono::Days::new(offset);
                assert_eq!(composed_date(&day).render(), date(&day), "{language:?}");
                assert_eq!(
                    composed_weekday(&day).render(),
                    weekday(&day),
                    "{language:?}"
                );
            }
        }
    }

    /// The macros whose first argument is a text to translate.
    const MACROS: [&str; 6] = ["t", "tn", "say", "say_n", "said", "key"];

    /// Every text in the code given to `t!`, `tn!`, `say!`, `say_n!`, `said!` or `key!`, unescaped (comment lines
    /// left out).
    pub(super) fn texts_in_code() -> BTreeSet<String> {
        let mut texts = BTreeSet::new();
        let mut stack = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(
                    std::fs::read_dir(&path)
                        .unwrap()
                        .map(|entry| entry.unwrap().path()),
                );
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let code = std::fs::read_to_string(&path).unwrap();
            let mut rest = code.as_str();
            while let Some(at) = rest.find("!(") {
                let before = &rest[..at];
                let name_start = before
                    .rfind(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .map_or(0, |i| i + 1);
                let name = &before[name_start..];
                let line = &before[before.rfind('\n').map_or(0, |n| n + 1)..];
                rest = rest[at + 2..].trim_start();
                if !MACROS.contains(&name) || line.trim_start().starts_with("//") {
                    continue;
                }
                let Some(literal) = rest.strip_prefix('"') else {
                    continue;
                };
                rest = literal;
                let mut text = String::new();
                let mut chars = rest.char_indices().peekable();
                while let Some((i, c)) = chars.next() {
                    match c {
                        '"' => {
                            rest = &rest[i..];
                            break;
                        }
                        '\\' => match chars.next().map(|(_, e)| e) {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('r') => text.push('\r'),
                            Some('0') => text.push('\0'),
                            // A line ending in a backslash goes on without its break and indent.
                            Some('\r' | '\n') => {
                                while chars.next_if(|(_, c)| c.is_whitespace()).is_some() {}
                            }
                            Some('u') => {
                                let hex: String = chars
                                    .by_ref()
                                    .map(|(_, c)| c)
                                    .take_while(|c| *c != '}')
                                    .filter(char::is_ascii_hexdigit)
                                    .collect();
                                text.extend(
                                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32),
                                );
                            }
                            Some(other) => text.push(other),
                            None => {}
                        },
                        c => text.push(c),
                    }
                }
                texts.insert(text);
            }
        }
        texts
    }

    /// For translators: writes `target/i18n/texts.json` (every text, English to English) and, per
    /// language, `target/i18n/<code>.missing.json` (the texts it lacks, English to English).
    /// `cargo test texts_to_translate -- --ignored`
    #[test]
    #[ignore]
    fn texts_to_translate() {
        let code = texts_in_code();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/i18n");
        std::fs::create_dir_all(&dir).unwrap();
        let all: BTreeMap<&String, &String> = code.iter().map(|text| (text, text)).collect();
        std::fs::write(
            dir.join("texts.json"),
            serde_json::to_string_pretty(&all).unwrap(),
        )
        .unwrap();
        for language in Language::ALL.into_iter().skip(1) {
            let table: BTreeMap<String, String> =
                serde_json::from_str(language.source()).unwrap_or_default();
            let missing: BTreeMap<&String, &String> = code
                .iter()
                .filter(|text| !table.contains_key(*text))
                .map(|text| (text, text))
                .collect();
            std::fs::write(
                dir.join(format!("{}.missing.json", language.code())),
                serde_json::to_string_pretty(&missing).unwrap(),
            )
            .unwrap();
        }
    }

    fn blanks(text: &str) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let mut rest = text.replace("{{", "").replace("}}", "");
        while let (Some(open), Some(close)) = (rest.find('{'), rest.find('}')) {
            if close > open {
                found.insert(rest[open + 1..close].to_owned());
            }
            rest = rest[close + 1..].to_owned();
        }
        found
    }

    #[test]
    fn every_language_has_every_text_with_its_blanks() {
        let code = texts_in_code();
        assert!(code.len() > 300, "the scan found only {} texts", code.len());
        for text in code.iter().filter(|text| text.contains('|')) {
            assert_eq!(
                text.split('|').count(),
                2,
                "{text:?}: English has two forms"
            );
        }
        for language in Language::ALL.into_iter().skip(1) {
            let table: BTreeMap<String, String> = serde_json::from_str(language.source())
                .unwrap_or_else(|e| panic!("{language:?}: {e}"));
            let missing: Vec<&String> = code
                .iter()
                .filter(|text| !table.contains_key(*text))
                .collect();
            assert!(
                missing.is_empty(),
                "{language:?} lacks {} texts, such as {:?}",
                missing.len(),
                &missing[..missing.len().min(5)]
            );
            let stale: Vec<&String> = table.keys().filter(|text| !code.contains(*text)).collect();
            assert!(
                stale.is_empty(),
                "{language:?} has texts the code no longer uses: {:?}",
                &stale[..stale.len().min(5)]
            );
            for (english, translated) in &table {
                assert!(
                    !translated.trim().is_empty(),
                    "{language:?} leaves {english:?} empty"
                );
                if english.contains('|') {
                    let forms: Vec<&str> = translated.split('|').collect();
                    assert_eq!(
                        forms.len(),
                        language.forms(),
                        "{language:?} needs {} forms for {english:?}: {translated:?}",
                        language.forms()
                    );
                    for form in forms {
                        assert!(
                            !form.trim().is_empty(),
                            "{language:?}: an empty form in {translated:?}"
                        );
                        assert_eq!(
                            blanks(english.split('|').next_back().unwrap_or_default()),
                            blanks(form),
                            "{language:?} changes the blanks of {english:?}: {translated:?}"
                        );
                    }
                } else {
                    assert_eq!(
                        blanks(english),
                        blanks(translated),
                        "{language:?} changes the blanks of {english:?}: {translated:?}"
                    );
                }
            }
        }
    }
}
