//! Colors, fonts and text sizes.

use std::sync::Arc;

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};

/// The window behind everything and the header bars.
pub const BAR: Color32 = Color32::from_rgb(0x1a, 0x1e, 0x23);
/// The chat list.
pub const LIST: Color32 = Color32::from_rgb(0x13, 0x17, 0x1b);
/// Behind the messages.
pub const CHAT: Color32 = Color32::from_rgb(0x0d, 0x11, 0x14);
pub const INPUT: Color32 = Color32::from_rgb(0x24, 0x2a, 0x30);
pub const HOVER: Color32 = Color32::from_rgb(0x1f, 0x25, 0x2b);
pub const SELECTED: Color32 = Color32::from_rgb(0x27, 0x2e, 0x35);
pub const LINE: Color32 = Color32::from_rgb(0x25, 0x2b, 0x31);
pub const BUBBLE_IN: Color32 = Color32::from_rgb(0x20, 0x26, 0x2c);
pub const BUBBLE_OUT: Color32 = Color32::from_rgb(0x14, 0x4d, 0x45);
pub const QUOTE_IN: Color32 = Color32::from_rgb(0x18, 0x1d, 0x22);
pub const QUOTE_OUT: Color32 = Color32::from_rgb(0x10, 0x3d, 0x37);
pub const TEXT: Color32 = Color32::from_rgb(0xe3, 0xe7, 0xea);
pub const BRIGHT: Color32 = Color32::from_rgb(0xf5, 0xf7, 0xf8);
pub const MUTED: Color32 = Color32::from_rgb(0x8d, 0x99, 0xa3);
pub const FAINT: Color32 = Color32::from_rgb(0x5f, 0x6b, 0x75);
/// Mint: the client's own accent.
pub const ACCENT: Color32 = Color32::from_rgb(0x3d, 0xd6, 0x9f);
pub const LINK: Color32 = Color32::from_rgb(0x5e, 0xc8, 0xf0);
pub const READ: Color32 = Color32::from_rgb(0x55, 0xc2, 0xf5);
pub const RED: Color32 = Color32::from_rgb(0xf1, 0x5c, 0x5c);
pub const YELLOW: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x3c);

/// Sender names in groups: picked per person from the JID.
pub const NAME_COLORS: [Color32; 10] = [
    Color32::from_rgb(0xf5, 0x9e, 0x6b),
    Color32::from_rgb(0x7b, 0xc8, 0xf6),
    Color32::from_rgb(0xc5, 0x9b, 0xf5),
    Color32::from_rgb(0x6d, 0xd8, 0xa8),
    Color32::from_rgb(0xf2, 0x82, 0xa9),
    Color32::from_rgb(0xe8, 0xc8, 0x5a),
    Color32::from_rgb(0x8e, 0xa8, 0xf9),
    Color32::from_rgb(0x5c, 0xd2, 0xd2),
    Color32::from_rgb(0xf0, 0x8a, 0x7a),
    Color32::from_rgb(0xa9, 0xd8, 0x6e),
];

pub fn name_color(jid: &str) -> Color32 {
    let hash = jid
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
    NAME_COLORS[hash as usize % NAME_COLORS.len()]
}

pub const BOLD: &str = "bold";

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub const ICONS: &str = "icons";

/// Segoe Fluent Icons glyphs (Windows 11; Segoe MDL2 Assets on Windows 10). Elsewhere the same
/// code points draw from `assets/fonts/icons.ttf`, built by `assets/fonts/build_icons.py`: an
/// icon added here needs its Fluent UI System Icons twin there too (a test checks).
pub mod glyph {
    pub const SEARCH: &str = "\u{E721}";
    pub const BACK: &str = "\u{E72B}";
    pub const CHEVRON_RIGHT: &str = "\u{E76C}";
    pub const CHEVRON_LEFT: &str = "\u{E76B}";
    pub const CHEVRON_DOWN: &str = "\u{E70D}";
    pub const GLOBE: &str = "\u{E774}";
    // The navigation rail and the sections behind it (checked in Segoe Fluent Icons).
    pub const CHATS: &str = "\u{E8BD}";
    pub const CHANNELS: &str = "\u{E789}";
    pub const ARCHIVE: &str = "\u{E7B8}";
    pub const BUSINESS: &str = "\u{E821}";
    pub const GALLERY: &str = "\u{E91B}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const ATTACH: &str = "\u{E723}";
    pub const SEND: &str = "\u{E724}";
    pub const CLOSE: &str = "\u{E711}";
    pub const REPLY: &str = "\u{E97A}";
    pub const FORWARD: &str = "\u{EE35}";
    pub const PIN: &str = "\u{E718}";
    pub const MUTE: &str = "\u{E74F}";
    pub const DOCUMENT: &str = "\u{E8A5}";
    /// The document viewer's bar and cards.
    pub const ZOOM_IN: &str = "\u{E8A3}";
    pub const ZOOM_OUT: &str = "\u{E71F}";
    pub const FIT_WIDTH: &str = "\u{E9A6}";
    pub const FOLDER: &str = "\u{E8B7}";
    pub const LOCK: &str = "\u{E72E}";
    /// Log out (the Settings list).
    pub const SIGN_OUT: &str = "\u{F3B1}";
    pub const KEYBOARD: &str = "\u{E765}";
    pub const HELP: &str = "\u{E9CE}";
    pub const KEY: &str = "\u{E8D7}";
    pub const LAPTOP: &str = "\u{E7F8}";
    pub const BELL: &str = "\u{EA8F}";
    pub const SHIELD: &str = "\u{E705}";
    pub const INFO: &str = "\u{E946}";
    pub const SYNC: &str = "\u{E895}";
    pub const MAIL: &str = "\u{E715}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const REPLAY: &str = "\u{E72C}";
    pub const VOLUME: &str = "\u{E767}";
    pub const OPEN_OUTSIDE: &str = "\u{E8A7}";
    pub const MIC: &str = "\u{E720}";
    pub const PHONE: &str = "\u{E717}";
    pub const HANG_UP: &str = "\u{E778}";
    pub const SCREEN: &str = "\u{E7F4}";
    /// A video camera: video calls and the camera button.
    pub const VIDEO: &str = "\u{E714}";
    pub const DOWNLOAD: &str = "\u{E896}";
    pub const LOCATION: &str = "\u{E81D}";
    /// The paperclip's menu: photos and videos, a contact card, a map pin.
    pub const PHOTOS: &str = "\u{E8B9}";
    pub const CONTACT: &str = "\u{E8D4}";
    pub const MAP_PIN: &str = "\u{ECAF}";
    pub const PEOPLE: &str = "\u{E716}";
    pub const PERSON: &str = "\u{E77B}";
    // The chat list's header, new chat, groups and communities, and select mode (checked in
    // Segoe Fluent Icons).
    pub const NEW_CHAT: &str = "\u{E932}";
    pub const DIAL_PAD: &str = "\u{E75F}";
    pub const BACKSPACE: &str = "\u{E750}";
    pub const ADD_PERSON: &str = "\u{E8FA}";
    pub const COMMUNITY: &str = "\u{E902}";
    pub const MEGAPHONE: &str = "\u{E789}";
    pub const LINK: &str = "\u{E71B}";
    pub const SHARE: &str = "\u{E72D}";
    pub const UNPIN: &str = "\u{E77A}";
    pub const MARK_READ: &str = "\u{E8C3}";
    pub const MARK_UNREAD: &str = "\u{E715}";
    pub const CHECK: &str = "\u{E73E}";
    pub const CLOCK: &str = "\u{E823}";
    pub const ERROR: &str = "\u{E783}";
    pub const EDIT: &str = "\u{E70F}";
    pub const CAMERA: &str = "\u{E722}";
    pub const STAR: &str = "\u{E734}";
    pub const STAR_FILLED: &str = "\u{E735}";
    pub const ADD: &str = "\u{E710}";
    pub const DELETE: &str = "\u{E74D}";
    /// The composer's expressions button and the emoji tab.
    pub const SMILE: &str = "\u{E76E}";
    /// The emoji picker's groups (the Windows emoji panel's own icons where it has them).
    pub const LEAF: &str = "\u{EC0A}";
    pub const PIZZA: &str = "\u{ED56}";
    pub const GAME: &str = "\u{E7FC}";
    pub const CAR: &str = "\u{ED57}";
    pub const BULB: &str = "\u{EA80}";
    pub const SYMBOLS: &str = "\u{ED58}";
    pub const FLAG: &str = "\u{E7C1}";
    /// The Calls section's actions (checked in Segoe Fluent Icons; `LINK`, `DIAL_PAD`, `SHARE`
    /// and `BACKSPACE` are with the chat list's above).
    pub const CALENDAR: &str = "\u{E787}";
    pub const COPY: &str = "\u{E8C8}";
    // The business tools (checked in Segoe Fluent Icons).
    pub const STORE: &str = "\u{E719}";
    pub const TAG: &str = "\u{E8EC}";
    pub const ORDERS: &str = "\u{EADF}";
    pub const LIST: &str = "\u{E8FD}";
    pub const BROADCAST: &str = "\u{E95A}";
    pub const LIGHTNING: &str = "\u{E945}";
}

pub fn icon(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

/// Color emoji before anything else: Segoe UI draws a few emoji characters (♥, ☺) as plain
/// symbols, which the emoji picker and big emoji messages must not show.
pub const EMOJI: &str = "emoji-first";

pub fn emoji(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(EMOJI.into()))
}

/// Which of the system's fonts were found and put in the font definitions, under the names
/// [`install`] builds the families from.
struct Loaded {
    regular: bool,
    semibold: bool,
    mono: bool,
    emoji: bool,
    symbols: bool,
    icons: bool,
}

/// Windows' own fonts: Segoe UI, Consolas, Segoe UI Emoji and Symbol, and Segoe Fluent Icons for
/// every [`glyph`].
#[cfg(windows)]
fn load_system_fonts(fonts: &mut FontDefinitions) -> Loaded {
    let windows_fonts = std::path::Path::new("C:\\Windows\\Fonts");
    let mut load = |name: &str, file: &str| -> bool {
        match map_font(&windows_fonts.join(file)) {
            Some(bytes) => {
                fonts
                    .font_data
                    .insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
                true
            }
            None => false,
        }
    };
    let regular = load(TEXT_FONT, "segoeui.ttf");
    let semibold = load(BOLD_FONT, "seguisb.ttf") || load(BOLD_FONT, "segoeuib.ttf");
    let mono = load(MONO_FONT, "consola.ttf");
    // Fallbacks for characters Segoe UI lacks: color emoji, then symbols.
    let emoji = load(EMOJI_FONT, "seguiemj.ttf");
    let symbols = load(SYMBOLS_FONT, "seguisym.ttf");
    let icons = load(ICONS, "SegoeIcons.ttf") || load(ICONS, "segmdl2.ttf");
    Loaded {
        regular,
        semibold,
        mono,
        emoji,
        symbols,
        icons,
    }
}

/// Elsewhere: the system's text and emoji fonts (`crate::system_fonts`), and the icon font built
/// into the program (`assets/fonts/icons.ttf`, Fluent UI System Icons at Segoe Fluent Icons' code
/// points), since Segoe Fluent Icons comes only with Windows.
#[cfg(not(windows))]
fn load_system_fonts(fonts: &mut FontDefinitions) -> Loaded {
    use crate::system_fonts::{Face, REGULAR, SEMIBOLD};

    let found = crate::system_fonts::interface();
    let mut load = |name: &str, face: Option<&Face>, weight: Option<f32>| -> bool {
        let Some(face) = face else {
            return false;
        };
        let Some(bytes) = map_font(&face.path) else {
            return false;
        };
        let mut data = FontData::from_static(bytes);
        data.index = face.index;
        // A variable font is drawn at the weight asked for; a static one as it is.
        if let Some(weight) = weight
            && let Some(axis) = data
                .variation_axes()
                .into_iter()
                .find(|axis| axis.tag.to_be_bytes() == *b"wght")
        {
            data.tweak.coords = egui::epaint::text::VariationCoords::new([(
                b"wght",
                weight.clamp(axis.range.min, axis.range.max),
            )]);
        }
        fonts.font_data.insert(name.to_owned(), Arc::new(data));
        true
    };
    let regular = load(TEXT_FONT, found.regular.as_ref(), Some(REGULAR));
    let semibold = load(BOLD_FONT, found.bold.as_ref(), Some(SEMIBOLD));
    let mono = load(MONO_FONT, found.mono.as_ref(), Some(REGULAR));
    let emoji = load(EMOJI_FONT, found.emoji.as_ref(), None);
    let symbols = load(SYMBOLS_FONT, found.symbols.as_ref(), None);
    fonts.font_data.insert(
        ICONS.to_owned(),
        Arc::new(FontData::from_static(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/fonts/icons.ttf"
        )))),
    );
    Loaded {
        regular,
        semibold,
        mono,
        emoji,
        symbols,
        icons: true,
    }
}

/// The names the fonts are kept under in egui's font definitions.
const TEXT_FONT: &str = "text";
const BOLD_FONT: &str = "text-bold";
const MONO_FONT: &str = "mono";
const EMOJI_FONT: &str = "emoji";
const SYMBOLS_FONT: &str = "symbols";

pub fn install(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let Loaded {
        regular,
        semibold,
        mono,
        emoji,
        symbols,
        icons,
    } = load_system_fonts(&mut fonts);
    let fallbacks: Vec<String> = [(emoji, EMOJI_FONT), (symbols, SYMBOLS_FONT)]
        .iter()
        .filter(|(ok, _)| *ok)
        .map(|(_, name)| (*name).to_owned())
        .collect();
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .extend(fallbacks.iter().cloned());
    }
    let proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if regular {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, TEXT_FONT.to_owned());
    }
    let mut bold_family = proportional.clone();
    if semibold {
        bold_family.insert(0, BOLD_FONT.to_owned());
    } else if regular {
        bold_family.insert(0, TEXT_FONT.to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(BOLD.into()), bold_family);
    if mono {
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, MONO_FONT.to_owned());
    }
    let mut emoji_family = fallbacks.clone();
    emoji_family.extend(
        proportional
            .iter()
            .filter(|f| !fallbacks.contains(f))
            .cloned(),
    );
    if regular {
        emoji_family.insert(fallbacks.len(), TEXT_FONT.to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name(EMOJI.into()), emoji_family);
    let mut icon_family: Vec<String> = icons.then(|| ICONS.to_owned()).into_iter().collect();
    icon_family.extend(proportional);
    fonts
        .families
        .insert(FontFamily::Name(ICONS.into()), icon_family);
    ctx.set_fonts(fonts);

    ctx.global_style_mut(|style| {
        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(20.0, FontFamily::Name(BOLD.into())),
            ),
            (TextStyle::Body, FontId::new(14.5, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.5, FontFamily::Monospace),
            ),
        ]
        .into();
        let visuals = &mut style.visuals;
        visuals.dark_mode = true;
        visuals.override_text_color = Some(TEXT);
        visuals.panel_fill = CHAT;
        visuals.window_fill = BAR;
        visuals.extreme_bg_color = INPUT;
        visuals.hyperlink_color = LINK;
        visuals.selection.bg_fill = ACCENT.gamma_multiply(0.45);
        visuals.selection.stroke.color = ACCENT;
        visuals.widgets.noninteractive.bg_stroke.color = LINE;
        visuals.widgets.inactive.weak_bg_fill = INPUT;
        visuals.widgets.inactive.bg_fill = INPUT;
        visuals.widgets.hovered.weak_bg_fill = SELECTED;
        visuals.widgets.active.weak_bg_fill = SELECTED;
        visuals.window_stroke.color = LINE;
        style.spacing.item_spacing = egui::vec2(8.0, 4.0);
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
    });
}

/// Maps a system font instead of copying it: the pages stay shared with the system's file cache
/// and only the glyphs actually drawn are read (the emoji font alone is about 13 MB).
fn map_font(path: &std::path::Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: system fonts are not modified while the app runs; the map lives until exit.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    Some(&map[..])
}

#[cfg(test)]
mod tests {
    /// Every icon the code draws (a string of one private-use code point, `"\u{E721}"`) is in
    /// the icon font built in for Linux and macOS, so none shows as a box there.
    #[test]
    fn the_built_in_icon_font_has_every_icon() {
        use ab_glyph::Font as _;

        let font = ab_glyph::FontRef::try_from_slice(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/fonts/icons.ttf"
        )))
        .expect("the icon font parses");
        let mut used = std::collections::BTreeSet::new();
        let mut stack = vec![std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src"
        ))];
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(std::fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let code = std::fs::read_to_string(&path).unwrap();
            for piece in code.split("\"\\u{").skip(1) {
                let Some((hex, rest)) = piece.split_once('}') else {
                    continue;
                };
                if !rest.starts_with('"') {
                    continue;
                }
                if let Some(c) = u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    && ('\u{E000}'..='\u{F8FF}').contains(&c)
                {
                    used.insert(c);
                }
            }
        }
        assert!(used.len() > 80, "found only {} icons", used.len());
        let missing: Vec<String> = used
            .iter()
            .filter(|c| font.glyph_id(**c).0 == 0)
            .map(|c| format!("U+{:04X}", u32::from(*c)))
            .collect();
        assert!(
            missing.is_empty(),
            "not in assets/fonts/icons.ttf (add them to assets/fonts/build_icons.py): {missing:?}"
        );
    }
}
