//! Errors in the app's own words: English in the debug log, the interface's language in the
//! window. `said!("the camera stopped")` makes one; [`on_screen`] prints an error for the window.

use std::cell::Cell;
use std::fmt::Display;

thread_local! {
    /// Set while [`on_screen`] prints an error: [`said`] gives the translation then.
    static ON_SCREEN: Cell<bool> = const { Cell::new(false) };
}

/// Words of the app's own inside an error: `english` for the debug log, `shown` (the same text
/// through `t!`) for the window. Errors print in English, except inside [`on_screen`].
pub fn said<'a>(english: &'a str, shown: &'a str) -> &'a str {
    if ON_SCREEN.with(Cell::get) {
        shown
    } else {
        english
    }
}

/// An error, or an error's context, in the app's own words (see [`said`]); `said!` makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    english: String,
    shown: String,
}

impl Said {
    pub fn new(english: impl Into<String>, shown: impl Into<String>) -> Self {
        Self {
            english: english.into(),
            shown: shown.into(),
        }
    }

    /// An error kept as text for later, in both its words.
    // Used by Windows-only paths (Media Foundation).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn of(error: &anyhow::Error) -> Self {
        Self {
            english: format!("{error:#}"),
            shown: on_screen(error),
        }
    }
}

impl Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(said(&self.english, &self.shown))
    }
}

impl std::error::Error for Said {}

/// An error as the window shows it: the app's own words (see [`said`]) in the interface's
/// language, a library's text as it is. `{error:#}` prints the same in English, for the log.
pub fn on_screen(error: &(impl Display + ?Sized)) -> String {
    /// Back to English when done, even if a library's text panicked on the way.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            ON_SCREEN.with(|on| on.set(false));
        }
    }
    ON_SCREEN.with(|on| on.set(true));
    let _done = Done;
    format!("{error:#}")
}

#[cfg(test)]
mod tests {
    use anyhow::Context as _;

    use crate::i18n::{Said, on_screen};

    #[test]
    fn errors_log_in_english_and_show_in_the_language() {
        let error = Err::<(), _>(anyhow::Error::new(Said::new(
            "the name cannot be empty",
            "vacío",
        )))
        .context(Said::new("upload", "subida"))
        .context("chat id")
        .unwrap_err();
        assert_eq!(
            format!("{error:#}"),
            "chat id: upload: the name cannot be empty"
        );
        assert_eq!(on_screen(&error), "chat id: subida: vacío");
        // The log reads English again afterwards.
        assert_eq!(format!("{error}"), "chat id");
        assert_eq!(
            format!("{error:#}"),
            "chat id: upload: the name cannot be empty"
        );
        // Kept for later, it still has both.
        let kept = Said::of(&error);
        assert_eq!(
            kept.to_string(),
            "chat id: upload: the name cannot be empty"
        );
        assert_eq!(on_screen(&kept), "chat id: subida: vacío");
    }
}
