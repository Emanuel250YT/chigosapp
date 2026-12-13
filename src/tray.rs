//! The icon in the notification area. Closing the window leaves Chigosapp running there,
//! connected, so messages and calls keep arriving; the icon brings the window back and quits
//! for real. A dot on it says there are unread messages.

use std::sync::mpsc::Sender;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::instance::Signal;
use crate::paths;

const SIDE: u32 = 32;

pub struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    quit: MenuItem,
    plain: Icon,
    unread: Icon,
    /// Unread messages shown now; `None` until the first count.
    shown: Option<u32>,
}

impl Tray {
    /// Must run on the thread with the window's event loop: Windows delivers the icon's
    /// messages there. Its handlers wake egui, whose logic keeps running while hidden.
    pub fn new(ctx: &egui::Context, signals: Sender<Signal>) -> Option<Self> {
        let open = MenuItem::new(t!("Open Chigosapp"), true, None);
        let quit = MenuItem::new(t!("Quit Chigosapp"), true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit])
            .map_err(|error| paths::debug_log(&format!("tray: {error}")))
            .ok()?;
        let (plain, unread) = icons()?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Chigosapp")
            .with_icon(plain.clone())
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|error| paths::debug_log(&format!("tray: {error}")))
            .ok()?;

        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let (menu_signals, menu_ctx) = (signals.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let signal = if event.id == quit_id {
                Signal::Quit
            } else if event.id == open_id {
                Signal::Show
            } else {
                return;
            };
            let _ = menu_signals.send(signal);
            menu_ctx.request_repaint();
        }));
        let icon_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let show = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if show {
                let _ = signals.send(Signal::Show);
                icon_ctx.request_repaint();
            }
        }));
        Some(Self {
            icon,
            open,
            quit,
            plain,
            unread,
            shown: None,
        })
    }

    /// Writes the menu and the tooltip again in the interface's language.
    pub fn relabel(&mut self) {
        self.open.set_text(t!("Open Chigosapp"));
        self.quit.set_text(t!("Quit Chigosapp"));
        if let Some(messages) = self.shown {
            let _ = self.icon.set_tooltip(Some(tooltip(messages)));
        }
    }

    /// Shows how many messages wait to be read: in the tooltip, and as a dot on the icon.
    pub fn set_unread(&mut self, messages: u32) {
        if self.shown == Some(messages) {
            return;
        }
        self.shown = Some(messages);
        let _ = self.icon.set_tooltip(Some(tooltip(messages)));
        let icon = if messages > 0 {
            &self.unread
        } else {
            &self.plain
        };
        let _ = self.icon.set_icon(Some(icon.clone()));
    }
}

fn tooltip(messages: u32) -> String {
    match messages {
        0 => "Chigosapp".to_owned(),
        n => tn!(
            "Chigosapp: {n} unread message|Chigosapp: {n} unread messages",
            n = n
        ),
    }
}

/// The app's icon at tray size, plain and with the unread dot.
fn icons() -> Option<(Icon, Icon)> {
    let data = crate::icon();
    let image = image::RgbaImage::from_raw(data.width, data.height, data.rgba)?;
    let small = image::imageops::resize(&image, SIDE, SIDE, image::imageops::FilterType::Lanczos3);
    let dotted = with_dot(small.clone());
    let plain = Icon::from_rgba(small.into_raw(), SIDE, SIDE).ok()?;
    let unread = Icon::from_rgba(dotted.into_raw(), SIDE, SIDE).ok()?;
    Some((plain, unread))
}

/// A green dot in the lower right corner, ringed in dark so it reads on any taskbar.
fn with_dot(mut image: image::RgbaImage) -> image::RgbaImage {
    let accent = crate::theme::ACCENT;
    let (cx, cy, radius, ring) = (24.5_f32, 24.5_f32, 6.5_f32, 2.0_f32);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let distance = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
        if distance <= radius {
            *pixel = image::Rgba([accent.r(), accent.g(), accent.b(), 255]);
        } else if distance <= radius + ring {
            *pixel = image::Rgba([17, 27, 33, 255]);
        }
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_counts_unread_messages() {
        assert_eq!(tooltip(0), "Chigosapp");
        assert_eq!(tooltip(1), "Chigosapp: 1 unread message");
        assert_eq!(tooltip(12), "Chigosapp: 12 unread messages");
    }

    #[test]
    fn the_dot_sits_in_the_corner() {
        let blank = image::RgbaImage::new(SIDE, SIDE);
        let dotted = with_dot(blank);
        let accent = crate::theme::ACCENT;
        assert_eq!(
            dotted.get_pixel(24, 24).0,
            [accent.r(), accent.g(), accent.b(), 255]
        );
        assert_eq!(
            dotted.get_pixel(4, 4).0,
            [0, 0, 0, 0],
            "the rest of the icon is untouched"
        );
    }
}
