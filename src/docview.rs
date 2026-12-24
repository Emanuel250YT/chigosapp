//! The document viewer's content: what kind of file a received document is, its text when it is
//! text, and a PDF's pages (rendered by Windows on a thread of their own, see `pdf`). Nothing in
//! a document is ever run: viewing inside the window is safe for every kind of file. The drawing
//! is in `crate::ui::docview`.

pub mod pages;
pub mod pdf;
pub mod text;

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::playback::Key;

/// How much of a file is read to tell what it is.
const SNIFF: usize = 8 * 1024;

/// Text-like files shown as text whatever their first bytes look like (an empty or odd file
/// still opens as text). Markup (HTML, XML, SVG) is shown as its source.
const TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "text",
    "md",
    "markdown",
    "rst",
    "csv",
    "tsv",
    "json",
    "jsonl",
    "ndjson",
    "geojson",
    "xml",
    "html",
    "htm",
    "xhtml",
    "svg",
    "log",
    "ini",
    "cfg",
    "conf",
    "properties",
    "env",
    "yaml",
    "yml",
    "toml",
    "lock",
    "sql",
    "srt",
    "vtt",
    "tex",
    "diff",
    "patch",
    "reg",
    "nfo",
    "rs",
    "py",
    "pyw",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "c",
    "h",
    "cc",
    "cpp",
    "cxx",
    "hpp",
    "cs",
    "java",
    "kt",
    "kts",
    "go",
    "rb",
    "php",
    "swift",
    "m",
    "mm",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "psm1",
    "bat",
    "cmd",
    "vbs",
    "lua",
    "r",
    "pl",
    "dart",
    "scala",
    "gradle",
    "groovy",
    "css",
    "scss",
    "sass",
    "less",
    "vue",
    "svelte",
    "asm",
    "s",
    "vb",
    "fs",
    "hs",
    "ex",
    "exs",
    "erl",
    "clj",
    "lisp",
    "el",
    "zig",
    "nim",
    "proto",
    "graphql",
    "gql",
    "cmake",
    "mk",
];

/// Text files known by their whole name (lower case, without a leading dot).
const TEXT_NAMES: &[&str] = &[
    "readme",
    "license",
    "licence",
    "changelog",
    "authors",
    "notice",
    "dockerfile",
    "makefile",
    "gitignore",
    "gitattributes",
    "editorconfig",
    "env",
];

/// How the viewer shows a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Pages rendered by Windows.
    Pdf,
    /// A scrollable monospace view.
    Text,
    /// A card with the file's name, size and type, and ways to open it elsewhere.
    Other,
}

/// What `path` is, from its first bytes (`head`) and its extension: PDFs by their signature or
/// their extension, text by its extension or, for unknown kinds, by bytes that read as text.
pub fn kind_of(path: &Path, head: &[u8]) -> Kind {
    let extension = extension(path);
    if is_pdf(head) || extension == "pdf" {
        return Kind::Pdf;
    }
    if TEXT_EXTENSIONS.contains(&extension.as_str()) || text_name(path) {
        return Kind::Text;
    }
    if !known_binary(&extension) && looks_like_text(head) {
        return Kind::Text;
    }
    Kind::Other
}

/// Documents that are really media: played or shown inside the viewer rather than as a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaKind {
    Video,
    Audio,
    Picture,
}

/// Whether a document is a video, a song or recording, or a picture, by its extension.
pub fn media_kind(path: &Path) -> Option<MediaKind> {
    match extension(path).as_str() {
        "mp4" | "m4v" | "mov" | "3gp" | "3gpp" | "webm" | "mkv" | "avi" | "wmv" => {
            Some(MediaKind::Video)
        }
        "mp3" | "m4a" | "aac" | "wav" | "ogg" | "oga" | "opus" | "flac" | "wma" | "amr" => {
            Some(MediaKind::Audio)
        }
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" => Some(MediaKind::Picture),
        _ => None,
    }
}

/// The extension in lower case; empty when there is none.
fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// Extension-less text files such as `README`, `Dockerfile` or `.gitignore`.
fn text_name(path: &Path) -> bool {
    if path.extension().is_some() {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    TEXT_NAMES.contains(&name.trim_start_matches('.'))
}

/// A PDF starts with `%PDF-`, possibly after some junk (readers look in the first kilobyte).
fn is_pdf(head: &[u8]) -> bool {
    head.windows(5).take(1024).any(|w| w == b"%PDF-")
}

/// Kinds that are never text, even when their first bytes happen to read as text.
fn known_binary(extension: &str) -> bool {
    !matches!(type_family(extension), Family::Generic | Family::Text) || extension == "bin"
}

/// Bytes that read as text: UTF-16 with its byte order mark, or UTF-8 (a character cut at the
/// end of the sample is fine) without NUL bytes and with almost no other control characters.
pub fn looks_like_text(head: &[u8]) -> bool {
    if head.starts_with(&[0xFF, 0xFE]) || head.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let valid = match std::str::from_utf8(head) {
        Ok(_) => true,
        // Only an incomplete character at the very end, where the sample was cut.
        Err(error) => error.error_len().is_none(),
    };
    if !valid || head.contains(&0) {
        return false;
    }
    let controls = head
        .iter()
        .filter(|&&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r' | 0x0C | 0x1B))
        .count();
    controls * 100 <= head.len()
}

/// Families of file types: they pick the card's color and its description.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Word,
    Excel,
    PowerPoint,
    Pdf,
    Archive,
    Android,
    Program,
    Text,
    Generic,
}

/// The family of a lower-case extension.
pub fn type_family(extension: &str) -> Family {
    match extension {
        "doc" | "docx" | "docm" | "dot" | "dotx" | "odt" | "rtf" | "pages" => Family::Word,
        "xls" | "xlsx" | "xlsm" | "xlsb" | "ods" | "numbers" => Family::Excel,
        "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "odp" | "key" => Family::PowerPoint,
        "pdf" => Family::Pdf,
        "zip" | "rar" | "7z" | "gz" | "tgz" | "tar" | "bz2" | "xz" | "zst" | "cab" | "iso" => {
            Family::Archive
        }
        "apk" | "apks" | "xapk" | "aab" => Family::Android,
        "exe" | "msi" | "msix" | "appx" | "bat" | "cmd" | "com" | "scr" | "ps1" | "vbs" | "jar"
        | "lnk" | "dll" => Family::Program,
        e if TEXT_EXTENSIONS.contains(&e) => Family::Text,
        _ => Family::Generic,
    }
}

/// A short description of a file's type for the card: "Word document", "ZIP archive".
pub fn type_label(path: &Path) -> String {
    let extension = extension(path);
    let upper = extension.to_ascii_uppercase();
    let label = match extension.as_str() {
        "docx" | "doc" | "docm" => t!("Word document"),
        "xlsx" | "xls" | "xlsm" | "xlsb" => t!("Excel spreadsheet"),
        "pptx" | "ppt" | "pptm" | "ppsx" | "pps" => t!("PowerPoint presentation"),
        "odt" => t!("OpenDocument text"),
        "ods" => t!("OpenDocument spreadsheet"),
        "odp" => t!("OpenDocument presentation"),
        "rtf" => t!("Rich text document"),
        "pdf" => t!("PDF document"),
        "txt" | "text" => t!("Text file"),
        "md" | "markdown" => t!("Markdown text"),
        "csv" => t!("CSV table"),
        "tsv" => t!("TSV table"),
        "json" | "jsonl" | "ndjson" => t!("JSON data"),
        "html" | "htm" | "xhtml" => t!("HTML page"),
        "log" => t!("Log file"),
        "apk" | "apks" | "xapk" | "aab" => t!("Android app"),
        "exe" | "msi" | "msix" | "appx" | "com" | "scr" => t!("Windows program"),
        "bat" | "cmd" | "ps1" | "vbs" => t!("Script"),
        "lnk" => t!("Shortcut"),
        "" => return t!("File").to_owned(),
        _ => match type_family(&extension) {
            Family::Archive => return t!("{kind} archive", kind = upper),
            Family::Text => return t!("{kind} text file", kind = upper),
            _ => return t!("{kind} file", kind = upper),
        },
    };
    label.to_owned()
}

/// A document open in the viewer.
pub struct DocView {
    /// The message it came from.
    pub key: Key,
    pub path: PathBuf,
    /// Bytes on disk.
    pub size: u64,
    pub content: Content,
}

pub enum Content {
    Pdf(pdf::PdfView),
    Text(text::TextDoc),
    /// No way to show it here: the viewer draws a card.
    Other,
    /// The file could not be read at all.
    Unreadable(String),
}

impl DocView {
    /// Reads enough of `path` to know its kind; text is loaded now (a few megabytes at most),
    /// a PDF starts rendering on its own thread.
    pub fn open(ctx: &egui::Context, key: &Key, path: &Path) -> Self {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let content = match read_head(path) {
            Err(error) => Content::Unreadable(error.to_string()),
            Ok(head) => match kind_of(path, &head) {
                Kind::Pdf => Content::Pdf(pdf::PdfView::open(ctx, path)),
                Kind::Text => match text::TextDoc::load(path) {
                    Ok(doc) => Content::Text(doc),
                    Err(error) => Content::Unreadable(error.to_string()),
                },
                Kind::Other => Content::Other,
            },
        };
        Self {
            key: key.clone(),
            path: path.to_path_buf(),
            size,
            content,
        }
    }
}

fn read_head(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(SNIFF);
    std::fs::File::open(path)?
        .take(SNIFF as u64)
        .read_to_end(&mut head)?;
    Ok(head)
}

/// The document shown in the viewer. It lives while the viewer draws it: a frame without it
/// (closed, another chat, logged out) frees its pages and stops its renderer.
#[derive(Default)]
pub struct Documents {
    open: Option<DocView>,
    drawn: bool,
}

impl Documents {
    /// The view of `path` for the message `key`, opened on first use; another document replaces
    /// it. The second value is true when it was opened just now.
    pub fn view(&mut self, ctx: &egui::Context, key: &Key, path: &Path) -> (&mut DocView, bool) {
        let current = self
            .open
            .as_ref()
            .is_some_and(|doc| doc.key == *key && doc.path == path);
        if !current {
            self.open = Some(DocView::open(ctx, key, path));
        }
        self.drawn = true;
        (self.open.as_mut().expect("document view"), !current)
    }

    /// A PDF is open: it takes Ctrl + wheel and Ctrl + plus/minus for its pages (text and cards
    /// leave them to the whole interface's zoom).
    pub fn takes_zoom(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|doc| matches!(doc.content, Content::Pdf(_)))
    }

    /// Ends a frame: a document the viewer did not draw is closed.
    pub fn end_frame(&mut self) {
        if !std::mem::take(&mut self.drawn) {
            self.open = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::docview::{Family, Kind, kind_of, looks_like_text, type_family, type_label};

    #[test]
    fn pdfs_by_signature_or_extension() {
        assert_eq!(kind_of(Path::new("a/Report.PDF"), b""), Kind::Pdf);
        assert_eq!(
            kind_of(Path::new("scan"), b"%PDF-1.7\n%\xE2\xE3"),
            Kind::Pdf
        );
        // Junk before the signature, as some generators write.
        assert_eq!(
            kind_of(Path::new("x.bin"), b"\x00\x01junk%PDF-1.4"),
            Kind::Pdf
        );
    }

    #[test]
    fn text_by_extension_and_by_content() {
        for name in [
            "notes.txt",
            "data.CSV",
            "a.json",
            "page.html",
            "main.rs",
            "Dockerfile",
        ] {
            assert_eq!(kind_of(Path::new(name), b"\x00\x01"), Kind::Text, "{name}");
        }
        assert_eq!(kind_of(Path::new("README"), b"Hello\nworld\n"), Kind::Text);
        assert_eq!(
            kind_of(Path::new("notes.weird"), "año ñandú".as_bytes()),
            Kind::Text
        );
        // Office files and archives are never sniffed as text.
        assert_eq!(kind_of(Path::new("a.docx"), b"PK\x03\x04"), Kind::Other);
        assert_eq!(kind_of(Path::new("a.zip"), b"plain looking"), Kind::Other);
        assert_eq!(
            kind_of(Path::new("blob"), b"\x7FELF\x02\x01\x01\x00"),
            Kind::Other
        );
    }

    #[test]
    fn sniffing_text() {
        assert!(looks_like_text(b""));
        assert!(looks_like_text(b"a,b,c\r\n1,2,3\r\n"));
        assert!(looks_like_text(b"\xFF\xFEh\x00i\x00"));
        // A UTF-8 character cut at the end of the sample.
        assert!(looks_like_text(&"ñ".as_bytes()[..1]));
        assert!(!looks_like_text(b"\xC3\x28 invalid"));
        assert!(!looks_like_text(b"nul\x00inside"));
        assert!(!looks_like_text(&[1, 2, 3, 4, 5, 6, 7, 8, b'a']));
    }

    #[test]
    fn families_and_labels() {
        assert_eq!(type_family("xlsx"), Family::Excel);
        assert_eq!(type_family("apk"), Family::Android);
        assert_eq!(type_family("7z"), Family::Archive);
        assert_eq!(type_family("rs"), Family::Text);
        assert_eq!(type_family("blend"), Family::Generic);
        assert_eq!(
            type_label(Path::new("Presupuesto.xlsx")),
            "Excel spreadsheet"
        );
        assert_eq!(type_label(Path::new("fotos.zip")), "ZIP archive");
        assert_eq!(type_label(Path::new("scene.blend")), "BLEND file");
        assert_eq!(type_label(Path::new("notas.md")), "Markdown text");
        assert_eq!(type_label(Path::new("main.rs")), "RS text file");
        assert_eq!(type_label(Path::new("noext")), "File");
    }
}
