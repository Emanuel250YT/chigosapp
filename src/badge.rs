//! The number of unread messages on the app's taskbar button: a small round badge Windows draws
//! over the icon (an overlay icon, `ITaskbarList3::SetOverlayIcon`), like the phone's app icon.
//! On macOS the Dock draws it (the Dock tile's badge label); Linux has no common place for it.

/// What the badge says: nothing for 0, the count up to 99, then "99+".
#[cfg(any(windows, target_os = "macos", test))]
pub fn label(unread: u32) -> Option<String> {
    match unread {
        0 => None,
        1..=99 => Some(unread.to_string()),
        _ => Some("99+".to_owned()),
    }
}

/// The badge drawn at `side` pixels: a green circle (the app's unread colour) with the count in
/// dark bold digits, as in the chat list.
#[cfg(any(windows, test))]
pub fn draw(text: &str, side: u32) -> image::RgbaImage {
    use ab_glyph::{Font, FontRef, PxScale, ScaleFont};

    let mut image = image::RgbaImage::new(side, side);
    let accent = crate::theme::ACCENT;
    let centre = side as f32 / 2.0;
    let radius = centre - 0.5;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let distance =
            ((x as f32 + 0.5 - centre).powi(2) + (y as f32 + 0.5 - centre).powi(2)).sqrt();
        // One pixel of soft edge.
        let cover = (radius - distance + 0.5).clamp(0.0, 1.0);
        if cover > 0.0 {
            *pixel = image::Rgba([accent.r(), accent.g(), accent.b(), (cover * 255.0) as u8]);
        }
    }
    let Some(bytes) = font() else {
        return image;
    };
    let Ok(font) = FontRef::try_from_slice(&bytes) else {
        return image;
    };
    // Shorter numbers are bigger; "99+" still fits inside the circle.
    let size = side as f32
        * match text.chars().count() {
            1 => 0.78,
            2 => 0.62,
            _ => 0.46,
        };
    let scaled = font.as_scaled(PxScale::from(size));
    let width: f32 = text
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    let height = scaled.ascent() - scaled.descent();
    let mut x = centre - width / 2.0;
    let baseline = centre - height / 2.0 + scaled.ascent();
    let ink = [0x0b, 0x14, 0x1a];
    for c in text.chars() {
        let glyph = scaled
            .glyph_id(c)
            .with_scale_and_position(PxScale::from(size), ab_glyph::point(x, baseline));
        x += scaled.h_advance(glyph.id);
        let Some(outlined) = font.outline_glyph(glyph) else {
            continue;
        };
        let bounds = outlined.px_bounds();
        outlined.draw(|gx, gy, cover| {
            let (px, py) = (
                bounds.min.x as i32 + gx as i32,
                bounds.min.y as i32 + gy as i32,
            );
            if px < 0 || py < 0 || px >= side as i32 || py >= side as i32 {
                return;
            }
            let pixel = image.get_pixel_mut(px as u32, py as u32);
            let t = cover.clamp(0.0, 1.0);
            for (channel, ink) in pixel.0.iter_mut().zip(ink) {
                *channel = (*channel as f32 * (1.0 - t) + ink as f32 * t).round() as u8;
            }
        });
    }
    image
}

/// Windows' bold UI font, read once from the system's font folder. Elsewhere the app draws no
/// badge (the test then checks only the circle).
#[cfg(any(windows, test))]
fn font() -> Option<std::sync::Arc<Vec<u8>>> {
    static FONT: std::sync::OnceLock<Option<std::sync::Arc<Vec<u8>>>> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        if !cfg!(windows) {
            return None;
        }
        let windows = std::env::var_os("WINDIR").map_or_else(
            || std::path::PathBuf::from("C:\\Windows"),
            std::path::PathBuf::from,
        );
        ["segoeuib.ttf", "arialbd.ttf", "segoeui.ttf"]
            .iter()
            .find_map(|name| std::fs::read(windows.join("Fonts").join(name)).ok())
            .map(std::sync::Arc::new)
    })
    .clone()
}

#[cfg(windows)]
pub use imp::Badge;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR,
    };
    use windows::core::HSTRING;

    use crate::paths;

    /// Drawn at twice the overlay's 16 px so it stays sharp on scaled screens.
    const SIDE: u32 = 32;

    pub struct Badge {
        taskbar: ITaskbarList3,
        window: HWND,
        icon: Option<HICON>,
        /// The count shown now; `None` until the first one, or after the button was rebuilt.
        shown: Option<u32>,
    }

    impl Badge {
        /// For the window's own thread (COM there is single-threaded, as winit set it up).
        pub fn new(window: isize) -> Option<Self> {
            unsafe {
                // winit already initialised COM on this thread; this only makes sure.
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let taskbar: ITaskbarList3 =
                    CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                        .map_err(|error| paths::debug_log(&format!("badge: {error}")))
                        .ok()?;
                taskbar
                    .HrInit()
                    .map_err(|error| paths::debug_log(&format!("badge: {error}")))
                    .ok()?;
                Some(Self {
                    taskbar,
                    window: HWND(window as *mut _),
                    icon: None,
                    shown: None,
                })
            }
        }

        /// Shows `unread` on the taskbar button; nothing happens when it did not change.
        pub fn set(&mut self, unread: u32) {
            if self.shown == Some(unread) {
                return;
            }
            let icon = super::label(unread).and_then(|text| icon(&text));
            let description = match unread {
                0 => HSTRING::new(),
                n => HSTRING::from(tn!("{n} unread message|{n} unread messages", n = n)),
            };
            let result = unsafe {
                self.taskbar
                    .SetOverlayIcon(self.window, icon.unwrap_or_default(), &description)
            };
            if let Err(error) = result {
                // The button may not be there yet (the window is hidden): try again later.
                if let Some(icon) = icon {
                    unsafe {
                        let _ = DestroyIcon(icon);
                    }
                }
                paths::debug_log(&format!("badge: {error}"));
                return;
            }
            if let Some(old) = std::mem::replace(&mut self.icon, icon) {
                unsafe {
                    let _ = DestroyIcon(old);
                }
            }
            self.shown = Some(unread);
        }

        /// The window came back from the notification area with a new taskbar button, which
        /// has no badge yet.
        pub fn forget(&mut self) {
            self.shown = None;
        }
    }

    impl Drop for Badge {
        fn drop(&mut self) {
            if let Some(icon) = self.icon.take() {
                unsafe {
                    let _ = DestroyIcon(icon);
                }
            }
        }
    }

    /// The badge as a Windows icon, made from PNG bytes (Windows reads PNG icon images).
    fn icon(text: &str) -> Option<HICON> {
        let image = super::draw(text, SIDE);
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).ok()?;
        unsafe {
            CreateIconFromResourceEx(
                png.get_ref(),
                true,
                0x0003_0000,
                SIDE as i32,
                SIDE as i32,
                LR_DEFAULTCOLOR,
            )
        }
        .map_err(|error| paths::debug_log(&format!("badge: {error}")))
        .ok()
    }
}

/// The Dock icon's badge. The Dock tile belongs to the app rather than the window, and AppKit
/// wants it touched on the main thread, where eframe runs the window's code.
#[cfg(target_os = "macos")]
pub struct Badge {
    shown: Option<String>,
}

#[cfg(target_os = "macos")]
impl Badge {
    pub fn new(_window: isize) -> Option<Self> {
        objc2::MainThreadMarker::new()?;
        Some(Self { shown: None })
    }

    pub fn set(&mut self, unread: u32) {
        let text = label(unread);
        if text == self.shown {
            return;
        }
        let Some(main_thread) = objc2::MainThreadMarker::new() else {
            return;
        };
        let tile = objc2_app_kit::NSApplication::sharedApplication(main_thread).dockTile();
        let text_ns = text.as_deref().map(objc2_foundation::NSString::from_str);
        tile.setBadgeLabel(text_ns.as_deref());
        self.shown = text;
    }

    pub fn forget(&mut self) {
        self.set(0);
    }
}

/// Linux has no common place for an unread count on the app's icon.
#[cfg(all(unix, not(target_os = "macos")))]
pub struct Badge;

#[cfg(all(unix, not(target_os = "macos")))]
impl Badge {
    pub fn new(_window: isize) -> Option<Self> {
        None
    }

    pub fn set(&mut self, _unread: u32) {}

    pub fn forget(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_caps_at_99() {
        assert_eq!(label(0), None);
        assert_eq!(label(7).as_deref(), Some("7"));
        assert_eq!(label(99).as_deref(), Some("99"));
        assert_eq!(label(100).as_deref(), Some("99+"));
    }

    #[test]
    fn the_badge_is_a_green_circle_with_dark_digits() {
        let image = draw("8", 32);
        let accent = crate::theme::ACCENT;
        assert_eq!(image.get_pixel(0, 0).0[3], 0, "the corners stay clear");
        assert_eq!(
            image.get_pixel(3, 16).0,
            [accent.r(), accent.g(), accent.b(), 255],
            "the circle's left edge"
        );
        if font().is_some() {
            let dark = image.pixels().filter(|p| p.0[0] < 60 && p.0[3] > 0).count();
            assert!(dark > 20, "the digit is drawn ({dark} dark pixels)");
        }
    }
}
