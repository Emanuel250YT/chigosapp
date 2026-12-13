//! The system's own fonts on Linux and macOS, for the interface's text and sticker captions.
//! Windows keeps its fonts in one known folder, and the modules that draw text name them there.
//!
//! Linux asks fontconfig (`fc-match`, as other Linux apps find their fonts) and falls back to the
//! usual paths of the common distributions; macOS has its fonts at fixed paths. Whatever is not
//! found is left to egui's built-in fonts.
#![cfg(not(windows))]

use std::path::{Path, PathBuf};

/// One face in a font file (a collection such as `.ttc` holds several).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Face {
    pub path: PathBuf,
    pub index: u32,
}

impl Face {
    fn at(path: &str, index: u32) -> Option<Face> {
        Path::new(path).is_file().then(|| Face {
            path: PathBuf::from(path),
            index,
        })
    }
}

/// The weight asked of a variable font for regular text.
pub const REGULAR: f32 = 400.0;
/// The weight asked of a variable font for the bold family: semibold, like Segoe UI's.
pub const SEMIBOLD: f32 = 600.0;
/// The weight asked of a variable font for sticker captions.
pub const BOLD: f32 = 700.0;

/// The fonts the interface draws with.
#[derive(Debug, Default)]
pub struct Interface {
    pub regular: Option<Face>,
    /// May be the regular font's file when it is a variable font: it is then drawn at
    /// [`SEMIBOLD`].
    pub bold: Option<Face>,
    pub mono: Option<Face>,
    pub emoji: Option<Face>,
    /// Characters the text font lacks: arrows, shapes, math.
    pub symbols: Option<Face>,
}

/// The first of `candidates` that exists.
fn first(candidates: &[&str]) -> Option<Face> {
    candidates.iter().find_map(|path| Face::at(path, 0))
}

#[cfg(target_os = "macos")]
pub fn interface() -> Interface {
    Interface {
        // San Francisco is a variable font: the bold family asks it for weight 600.
        regular: first(&[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
        ]),
        bold: first(&[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        ]),
        mono: first(&[
            "/System/Library/Fonts/SFNSMono.ttf",
            "/System/Library/Fonts/Menlo.ttc",
        ]),
        emoji: first(&["/System/Library/Fonts/Apple Color Emoji.ttc"]),
        symbols: first(&["/System/Library/Fonts/Apple Symbols.ttf"]),
    }
}

/// Bold fonts for sticker captions, the meme font first.
#[cfg(target_os = "macos")]
pub fn caption() -> Vec<Face> {
    [
        "/System/Library/Fonts/Supplemental/Impact.ttf",
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
        "/System/Library/Fonts/SFNS.ttf",
    ]
    .iter()
    .filter_map(|path| Face::at(path, 0))
    .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn interface() -> Interface {
    let (regular, bold) = text_fonts();
    let regular = regular.or_else(|| {
        first(&[
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        ])
    });
    let bold = bold.or_else(|| {
        first(&[
            "/usr/share/fonts/truetype/noto/NotoSans-SemiBold.ttf",
            "/usr/share/fonts/noto/NotoSans-SemiBold.ttf",
            "/usr/share/fonts/google-noto/NotoSans-SemiBold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
        ])
    });
    let mono = matched("monospace", None).or_else(|| {
        first(&[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
        ])
    });
    let emoji = matched("emoji", Some("emoji")).or_else(|| {
        first(&[
            "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/noto/NotoColorEmoji.ttf",
            "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
        ])
    });
    // DejaVu Sans draws most symbols; no need for it twice when it is the text font already.
    let symbols = matched("DejaVu Sans", Some("dejavu sans")).filter(|face| {
        regular
            .as_ref()
            .is_none_or(|regular| regular.path != face.path)
    });
    Interface {
        regular,
        bold,
        mono,
        emoji,
        symbols,
    }
}

/// The text font, regular and semibold. Text is drawn with the first font that has a character,
/// so a text font with emoji of its own (DejaVu Sans, often the default, has the emoticons in
/// black and white) would keep the color emoji font from drawing them: then a common font
/// without emoji is taken instead, when one is installed.
#[cfg(all(unix, not(target_os = "macos")))]
fn text_fonts() -> (Option<Face>, Option<Face>) {
    const WITHOUT_EMOJI: [&str; 6] = [
        "Noto Sans",
        "Ubuntu Sans",
        "Ubuntu",
        "Adwaita Sans",
        "Cantarell",
        "Liberation Sans",
    ];
    let mut with_emoji = None;
    let families = std::iter::once(None).chain(WITHOUT_EMOJI.into_iter().map(Some));
    for family in families {
        let (pattern, wanted) = match family {
            None => ("sans-serif".to_owned(), None),
            Some(family) => (family.to_owned(), Some(family.to_lowercase())),
        };
        let Some(regular) = matched(&format!("{pattern}:weight=regular"), wanted.as_deref()) else {
            continue;
        };
        let bold = matched(&format!("{pattern}:weight=semibold"), wanted.as_deref());
        if !draws_emoji(&regular) {
            return (Some(regular), bold);
        }
        with_emoji.get_or_insert((Some(regular), bold));
    }
    with_emoji.unwrap_or_default()
}

/// Whether a font has the emoticons (😀) itself.
#[cfg(all(unix, not(target_os = "macos")))]
fn draws_emoji(face: &Face) -> bool {
    use ab_glyph::Font as _;

    std::fs::read(&face.path)
        .ok()
        .and_then(|bytes| ab_glyph::FontVec::try_from_vec_and_index(bytes, face.index).ok())
        .is_some_and(|font| font.glyph_id('\u{1F600}').0 != 0)
}

/// Bold fonts for sticker captions, the meme font first.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn caption() -> Vec<Face> {
    let mut faces: Vec<Face> = [
        matched("Impact", Some("impact")),
        matched("Anton", Some("anton")),
        matched("sans-serif:weight=bold", None),
        first(&[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
        ]),
    ]
    .into_iter()
    .flatten()
    .collect();
    faces.dedup();
    faces
}

/// The face fontconfig picks for `pattern`, when its family contains `family` (fontconfig
/// always answers with something, the default font when nothing matches).
#[cfg(all(unix, not(target_os = "macos")))]
fn matched(pattern: &str, family: Option<&str>) -> Option<Face> {
    let output = std::process::Command::new("fc-match")
        .args(["--format", "%{file}\n%{index}\n%{family}\n", pattern])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    parse_match(&String::from_utf8_lossy(&output.stdout), family)
}

/// Reads `fc-match`'s answer: the file, the index and the family names, one per line.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn parse_match(answer: &str, family: Option<&str>) -> Option<Face> {
    let mut lines = answer.lines();
    let path = PathBuf::from(lines.next()?.trim());
    // The upper 16 bits name an instance of a variable font; the face is the lower ones.
    let index = lines.next()?.trim().parse::<u32>().ok()? & 0xFFFF;
    let families = lines.next().unwrap_or_default().to_lowercase();
    if family.is_some_and(|family| !families.contains(family)) {
        return None;
    }
    let font = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["ttf", "otf", "ttc", "otc"].contains(&e.to_ascii_lowercase().as_str()));
    (font && path.is_absolute() && path.is_file()).then_some(Face { path, index })
}

/// A caption font for `ab_glyph`, drawn bold when it is a variable font.
pub fn caption_font(face: &Face) -> Option<ab_glyph::FontVec> {
    use ab_glyph::VariableFont as _;

    let bytes = std::fs::read(&face.path).ok()?;
    let mut font = ab_glyph::FontVec::try_from_vec_and_index(bytes, face.index).ok()?;
    font.set_variation(b"wght", BOLD);
    Some(font)
}

#[cfg(test)]
mod tests {
    use crate::system_fonts::parse_match;

    #[test]
    fn fontconfig_answers_are_read() {
        let dir = std::env::temp_dir().join(format!("chigosapp-test-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Sans.ttf");
        std::fs::write(&file, b"not really a font").unwrap();
        let answer = format!(
            "{}\n327680\nUbuntu Sans,Ubuntu Sans SemiBold\n",
            file.display()
        );
        let face = parse_match(&answer, None).expect("a face");
        assert_eq!(face.path, file);
        assert_eq!(face.index, 0, "the variable font's instance is not a face");
        assert!(
            parse_match(&answer, Some("emoji")).is_none(),
            "another family"
        );
        assert!(parse_match(&answer, Some("ubuntu sans")).is_some());
        assert!(parse_match("relative.ttf\n0\nX\n", None).is_none());
        assert!(parse_match("", None).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
