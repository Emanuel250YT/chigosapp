//! The emoji picker's data: every emoji the emoji font draws, in WhatsApp's groups, English search
//! over names and keywords, the recently used ones and the chosen skin tone (kept in the data
//! folder), and spotting messages that are only a few emojis.

use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_segmentation::UnicodeSegmentation;

/// The picker's groups, in WhatsApp's order. The emoji data splits smileys from people; WhatsApp
/// shows them as one group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Smileys,
    Animals,
    Food,
    Activity,
    Travel,
    Objects,
    Symbols,
    Flags,
}

impl Category {
    pub const ALL: [Category; 8] = [
        Category::Smileys,
        Category::Animals,
        Category::Food,
        Category::Activity,
        Category::Travel,
        Category::Objects,
        Category::Symbols,
        Category::Flags,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Smileys => t!("Smileys & People"),
            Category::Animals => t!("Animals & Nature"),
            Category::Food => t!("Food & Drink"),
            Category::Activity => t!("Activity"),
            Category::Travel => t!("Travel & Places"),
            Category::Objects => t!("Objects"),
            Category::Symbols => t!("Symbols"),
            Category::Flags => t!("Flags"),
        }
    }

    fn of(group: emojis::Group) -> Self {
        use emojis::Group;
        match group {
            Group::SmileysAndEmotion | Group::PeopleAndBody => Category::Smileys,
            Group::AnimalsAndNature => Category::Animals,
            Group::FoodAndDrink => Category::Food,
            Group::Activities => Category::Activity,
            Group::TravelAndPlaces => Category::Travel,
            Group::Objects => Category::Objects,
            Group::Symbols => Category::Symbols,
            Group::Flags => Category::Flags,
        }
    }
}

/// Skin tones as the picker offers them: none (the yellow default), then light to dark.
pub const TONES: [emojis::SkinTone; 6] = [
    emojis::SkinTone::Default,
    emojis::SkinTone::Light,
    emojis::SkinTone::MediumLight,
    emojis::SkinTone::Medium,
    emojis::SkinTone::MediumDark,
    emojis::SkinTone::Dark,
];

/// Words people search for that the names and shortcodes miss, after Unicode's CLDR keywords.
const KEYWORDS: &[(&str, &str)] = &[
    ("😂", "laugh lol haha funny"),
    ("🤣", "lol haha funny laugh"),
    ("😆", "haha funny"),
    ("😀", "happy smile"),
    ("😊", "happy blush"),
    ("🙂", "ok fine"),
    ("😍", "love crush"),
    ("🥰", "love adore"),
    ("😘", "kiss love"),
    ("😗", "kiss"),
    ("❤️", "love"),
    ("💕", "love"),
    ("💖", "love"),
    ("😢", "sad tear"),
    ("😭", "sad cry"),
    ("😞", "sad"),
    ("😠", "angry mad"),
    ("😡", "angry mad furious"),
    ("🤬", "angry swear"),
    ("👍", "yes ok like good agree"),
    ("👎", "no dislike bad"),
    ("👌", "ok perfect"),
    ("🙏", "thanks please pray"),
    ("👏", "applause bravo congrats"),
    ("🎉", "party congrats celebrate"),
    ("🥳", "party birthday celebrate"),
    ("🎂", "birthday"),
    ("🎁", "present birthday"),
    ("🔥", "hot lit"),
    ("💯", "perfect hundred"),
    ("🤔", "think hmm"),
    ("😎", "cool"),
    ("🙄", "whatever"),
    ("😴", "tired sleep"),
    ("🥱", "tired bored"),
    ("🤗", "hug"),
    ("😮", "wow surprised"),
    ("😱", "scared shocked"),
    ("🤩", "wow amazing"),
    ("🤦", "facepalm"),
    ("🤷", "shrug dunno"),
    ("💪", "strong"),
    ("✅", "yes done"),
    ("❌", "no wrong"),
    ("👋", "hi hello bye"),
    ("😅", "nervous phew"),
    ("😬", "awkward oops"),
    ("🥺", "please puppy"),
    ("😏", "smug"),
    ("🤝", "deal agree"),
];

/// One emoji in the picker.
pub struct Entry {
    pub emoji: &'static emojis::Emoji,
    /// The five skin tones (light to dark) when the emoji takes them and the font draws them all.
    pub tones: Option<[&'static str; 5]>,
    /// Lowercase words to search, each after a space: name, shortcodes and keywords.
    words: String,
}

impl Entry {
    /// The emoji as picked with this skin tone (an index into [`TONES`]).
    pub fn text(&self, tone: usize) -> &'static str {
        match (tone, &self.tones) {
            (1..=5, Some(tones)) => tones[tone - 1],
            _ => self.emoji.as_str(),
        }
    }
}

/// Every emoji the font draws, in picker order, and where each group starts and ends.
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub groups: Vec<(Category, Range<usize>)>,
}

/// The newest emoji version a font draws, from one emoji each version brought: the first one whose
/// code point the font has. Versions ending in .1 brought only sequences, which only shaping can
/// tell apart, so they count as drawn once the next whole version is.
const VERSION_PROBES: [(u32, char); 6] = [
    (18, '\u{1FAEB}'),
    (17, '\u{1FAEA}'),
    (16, '\u{1FAE9}'),
    (15, '\u{1FAE8}'),
    (14, '\u{1FAE0}'),
    (13, '\u{1F972}'),
];

impl Catalog {
    /// Builds the catalog with `drawable` saying whether the fonts have every character of an
    /// emoji. Emojis newer than the font (it would draw them as separate pictures or boxes) are
    /// left out.
    pub fn build(mut drawable: impl FnMut(&str) -> bool) -> Self {
        let newest = VERSION_PROBES
            .iter()
            .find(|(_, probe)| drawable(&probe.to_string()))
            .map_or(12, |(major, _)| *major);
        let mut shown = |emoji: &emojis::Emoji| {
            let version = emoji.emoji_version();
            let known =
                version.major() < newest || (version.major() == newest && version.minor() == 0);
            known && drawable(emoji.as_str())
        };
        let mut entries = Vec::new();
        let mut groups = Vec::new();
        for category in Category::ALL {
            let start = entries.len();
            let members = emojis::iter().filter(|e| Category::of(e.group()) == category);
            for emoji in members {
                if !shown(emoji) {
                    continue;
                }
                let tones = emoji.skin_tones().and_then(|_| {
                    let mut tones = [""; 5];
                    for (slot, tone) in tones.iter_mut().zip(&TONES[1..]) {
                        let toned = emoji.with_skin_tone(*tone)?;
                        if !shown(toned) {
                            return None;
                        }
                        *slot = toned.as_str();
                    }
                    Some(tones)
                });
                entries.push(Entry {
                    emoji,
                    tones,
                    words: words_of(emoji),
                });
            }
            groups.push((category, start..entries.len()));
        }
        Self { entries, groups }
    }

    /// The entries matching a search, best first: the one whose shortcode is the query
    /// (`heart` is ❤️), those with a whole-word match (shortest names first, so 💔 comes before
    /// 😍), then the rest in picker order. An empty query matches nothing.
    pub fn search(&self, query: &str) -> Vec<usize> {
        // Every query word must start one of the emoji's words; a query word that is a whole
        // word of the emoji ranks it first.
        let starts: Vec<String> = query
            .split(|c: char| c.is_whitespace() || c == '_' || c == ':')
            .filter(|w| !w.is_empty())
            .map(|w| format!(" {}", w.to_lowercase()))
            .collect();
        if starts.is_empty() {
            return Vec::new();
        }
        let wholes: Vec<String> = starts.iter().map(|w| format!("{w} ")).collect();
        let (mut exact, mut rest): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        for (index, entry) in self.entries.iter().enumerate() {
            if !starts.iter().all(|w| entry.words.contains(w.as_str())) {
                continue;
            }
            if wholes.iter().any(|w| entry.words.contains(w.as_str())) {
                exact.push(index);
            } else {
                rest.push(index);
            }
        }
        let code = query
            .trim()
            .to_lowercase()
            .replace(char::is_whitespace, "_");
        exact.sort_by_key(|i| {
            let emoji = self.entries[*i].emoji;
            let named = emoji.shortcodes().any(|c| c == code);
            (!named, emoji.name().split([' ', '-']).count())
        });
        exact.extend(rest);
        exact
    }
}

/// " face with tears of joy joy laugh lol haha funny ": each word after a space, and a space at the
/// end so a whole word can be told from a prefix.
fn words_of(emoji: &emojis::Emoji) -> String {
    let mut words = String::from(" ");
    let mut add = |text: &str| {
        for word in text
            .split(|c: char| !c.is_alphanumeric() && c != '+')
            .filter(|w| !w.is_empty())
        {
            words.push_str(&word.to_lowercase());
            words.push(' ');
        }
    };
    add(emoji.name());
    for code in emoji.shortcodes() {
        add(code);
    }
    if let Some((_, extra)) = KEYWORDS.iter().find(|(e, _)| *e == emoji.as_str()) {
        add(extra);
    }
    words
}

/// What the picker remembers between launches.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// Newest first, as picked (with their skin tone).
    #[serde(default)]
    pub recent: Vec<String>,
    /// An index into [`TONES`].
    #[serde(default)]
    pub tone: usize,
}

/// How many recently used emojis are kept.
pub const RECENT_MAX: usize = 36;

impl Saved {
    pub fn path() -> PathBuf {
        crate::paths::data_dir().join("emoji.json")
    }

    /// The saved state; anything unreadable starts empty, and unknown emojis are dropped.
    pub fn load(path: &Path) -> Self {
        let mut saved: Saved = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        saved.recent.retain(|e| emojis::get(e).is_some());
        saved.recent.truncate(RECENT_MAX);
        if saved.tone >= TONES.len() {
            saved.tone = 0;
        }
        saved
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec(self)?)?;
        Ok(())
    }

    /// Puts an emoji first in the recent ones.
    pub fn used(&mut self, emoji: &str) {
        self.recent.retain(|e| e != emoji);
        self.recent.insert(0, emoji.to_owned());
        self.recent.truncate(RECENT_MAX);
    }
}

/// How big a message of only emojis is drawn (1 to 3 of them, like WhatsApp); `None` for any
/// other text.
pub fn jumbo_size(text: &str) -> Option<f32> {
    let mut count = 0;
    for grapheme in text.trim().graphemes(true) {
        if grapheme.trim().is_empty() {
            continue;
        }
        if !is_emoji(grapheme) {
            return None;
        }
        count += 1;
        if count > 3 {
            return None;
        }
    }
    match count {
        1 => Some(42.0),
        2 => Some(36.0),
        3 => Some(30.0),
        _ => None,
    }
}

/// An emoji as phones send it: a picture, not a letter or a symbol written as text (`©`, `1`).
fn is_emoji(grapheme: &str) -> bool {
    let pictographic = |c: char| matches!(u32::from(c), 0x2600..=0x27BF | 0x1F000..);
    emojis::get(grapheme)
        .is_some_and(|emoji| emoji.as_str() == grapheme || grapheme.chars().any(pictographic))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A catalog as if the font drew everything up to Emoji 15.
    fn catalog() -> Catalog {
        Catalog::build(|text| !text.contains(['\u{1FAE9}', '\u{1FAEA}', '\u{1FAEB}']))
    }

    fn texts(catalog: &Catalog, found: &[usize]) -> Vec<&'static str> {
        found.iter().map(|i| catalog.entries[*i].text(0)).collect()
    }

    #[test]
    fn groups_come_in_whatsapp_order_with_smileys_and_people_together() {
        let catalog = catalog();
        let order: Vec<Category> = catalog.groups.iter().map(|(c, _)| *c).collect();
        assert_eq!(order, Category::ALL);
        let (_, smileys) = &catalog.groups[0];
        let smileys: Vec<&str> = catalog.entries[smileys.clone()]
            .iter()
            .map(|e| e.text(0))
            .collect();
        assert_eq!(smileys[0], "😀");
        assert!(smileys.contains(&"👍"), "people are with the smileys");
        let (_, flags) = &catalog.groups[7];
        assert!(
            catalog.entries[flags.clone()]
                .iter()
                .any(|e| e.text(0) == "🇦🇷")
        );
    }

    #[test]
    fn emojis_newer_than_the_font_are_left_out() {
        let catalog = catalog();
        let has = |emoji: &str| catalog.entries.iter().any(|e| e.text(0) == emoji);
        assert!(has("🫨"), "15.0 is drawn");
        assert!(!has("🐦‍🔥"), "15.1 waits for a font with 16.0");
        assert!(!has("🫩"), "16.0 is not drawn");
        assert!(has("😮‍💨"), "13.1 sequences are drawn");
        let everything = Catalog::build(|_| true);
        assert!(everything.entries.len() > catalog.entries.len());
        assert!(everything.entries.iter().any(|e| e.text(0) == "🐦‍🔥"));
    }

    #[test]
    fn search_matches_names_shortcodes_and_keywords() {
        let catalog = catalog();
        let found = |query: &str| texts(&catalog, &catalog.search(query));
        assert!(found("joy").contains(&"😂"), "a word of the name");
        assert!(found("heart eyes").contains(&"😍"), "two words");
        assert!(found("thumbsup").contains(&"👍"), "a shortcode");
        assert!(found("LAUGH").contains(&"😂"), "a keyword, any case");
        assert!(found("pizz").contains(&"🍕"), "the start of a word");
        assert_eq!(found("heart")[0], "❤️", "the plainest heart first");
        assert!(found("zzzz-nothing").is_empty());
        assert!(found("  ").is_empty());
        // Whole-word matches first: "man" itself before "mango".
        let man = found("man");
        let at = |emoji: &str| man.iter().position(|e| *e == emoji).unwrap();
        assert!(at("👨") < at("🥭"));
    }

    #[test]
    fn skin_tones_apply_to_people_only() {
        let catalog = catalog();
        let entry = |emoji: &str| catalog.entries.iter().find(|e| e.text(0) == emoji).unwrap();
        assert_eq!(entry("👍").text(3), "👍🏽");
        assert_eq!(entry("👍").text(5), "👍🏿");
        assert_eq!(entry("😀").text(3), "😀");
    }

    #[test]
    fn recent_ones_are_newest_first_without_repeats_and_kept() {
        let mut saved = Saved::default();
        for emoji in ["😀", "👍", "😀", "🔥"] {
            saved.used(emoji);
        }
        assert_eq!(saved.recent, ["🔥", "😀", "👍"]);
        for i in 0..100 {
            saved.used(&char::from_u32(0x1F600 + i % 60).unwrap().to_string());
        }
        assert_eq!(saved.recent.len(), RECENT_MAX);

        let dir = std::env::temp_dir().join(format!("chigosapp-emoji-{}", std::process::id()));
        let path = dir.join("emoji.json");
        saved.tone = 4;
        saved.save(&path).unwrap();
        assert_eq!(Saved::load(&path), saved);
        // Junk in the file is dropped, not shown.
        std::fs::write(&path, r#"{"recent":["😀","not an emoji"],"tone":99}"#).unwrap();
        let loaded = Saved::load(&path);
        assert_eq!(loaded.recent, ["😀"]);
        assert_eq!(loaded.tone, 0);
        std::fs::write(&path, "garbage").unwrap();
        assert_eq!(Saved::load(&path), Saved::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn one_to_three_emojis_are_drawn_big() {
        assert_eq!(jumbo_size("😂"), Some(42.0));
        assert_eq!(jumbo_size(" ❤️ 🔥 "), Some(36.0));
        assert_eq!(jumbo_size("👍🏽👨‍👩‍👧🇦🇷"), Some(30.0));
        assert_eq!(jumbo_size("😂😂😂😂"), None);
        assert_eq!(jumbo_size("ok 👍"), None);
        assert_eq!(
            jumbo_size("❤"),
            Some(42.0),
            "a heart without its emoji selector"
        );
        assert_eq!(jumbo_size("©"), None);
        assert_eq!(jumbo_size("™"), None);
        assert_eq!(jumbo_size("1"), None);
        assert_eq!(jumbo_size(""), None);
    }
}
