//! Settings > General: starting with Windows, what the window's close button does, the
//! interface's language and its size.

use egui::Ui;

use crate::app::App;
use crate::ui::settings::widgets;

/// The interface sizes offered (the zoom Ctrl + plus and Ctrl + minus also change).
const SIZES: [u32; 8] = [80, 90, 100, 110, 125, 150, 175, 200];

#[derive(Default)]
pub struct GeneralPage {
    /// Whether Windows starts Chigosapp, read when the page opens (the demo keeps what was
    /// switched, and writes nothing).
    autostart: Option<bool>,
}

impl GeneralPage {
    pub fn opened(&mut self) {
        self.autostart = None;
    }
}

/// The start-at-sign-in switch, named after what the person sees.
pub fn autostart_label() -> &'static str {
    #[cfg(windows)]
    let label = t!("Start Chigosapp when Windows starts");
    #[cfg(not(windows))]
    let label = t!("Start Chigosapp when you sign in");
    label
}

pub fn show(app: &mut App, ui: &mut Ui) {
    widgets::page(ui, "general", t!("General"), |ui| {
        widgets::heading(ui, t!("Login"));
        let demo = app.demo;
        let on = *app
            .settings_view
            .general
            .autostart
            .get_or_insert_with(|| !demo && crate::settings::autostart::enabled());
        // Started hidden it waits in the notification area; without that icon (as on Wayland) a
        // hidden start opens the window instead (main.rs).
        let subtitle = if cfg!(windows) || app.tray.is_some() || demo {
            t!("It opens in the notification area, without a window, and receives messages.")
        } else {
            t!("It opens its window and receives messages.")
        };
        if let Some(on) =
            widgets::toggle(ui, "autostart", autostart_label(), Some(subtitle), on, true)
        {
            match crate::settings::autostart::set(on) {
                Ok(()) => {
                    app.settings_view.general.autostart = Some(on);
                    crate::paths::debug_log(if on {
                        "settings: starts with Windows"
                    } else {
                        "settings: no longer starts with Windows"
                    });
                }
                Err(error) => {
                    crate::paths::debug_log(&format!("settings: start with Windows: {error}"));
                    app.notify(t!("Could not change it: {error}", error = error));
                }
            }
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Close button"));
        let tray = app.tray.is_some() || app.demo;
        let close_to_tray = crate::settings::with(|s| s.close_to_tray);
        let choices = [
            (true, t!("Keep running in the notification area").to_owned()),
            (false, t!("Quit Chigosapp").to_owned()),
        ];
        if let Some(keep) = widgets::choice(
            ui,
            "close-button",
            t!("When you close the window"),
            Some(t!(
                "In the notification area Chigosapp keeps receiving messages and calls."
            )),
            Some(close_to_tray),
            &choices,
            "",
        ) {
            crate::settings::change(|s| s.close_to_tray = keep);
        }
        if !tray {
            widgets::note(
                ui,
                t!("The notification area icon is not available, so closing the window quits."),
            );
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Language"));
        widgets::note(ui, t!("The language of menus, buttons and notices."));
        ui.add_space(8.0);
        crate::ui::me::language_choice(app, ui);
        ui.add_space(6.0);
        widgets::separator(ui);

        widgets::heading(ui, t!("Text size"));
        let current = (app.zoom * 100.0).round() as u32;
        let mut sizes: Vec<u32> = SIZES.to_vec();
        if !sizes.contains(&current) {
            sizes.push(current);
            sizes.sort_unstable();
        }
        let choices: Vec<(u32, String)> = sizes
            .into_iter()
            .map(|size| {
                let label = if size == 100 {
                    t!("{percent}% (default)", percent = size)
                } else {
                    format!("{size}%")
                };
                (size, label)
            })
            .collect();
        if let Some(size) = widgets::choice(
            ui,
            "zoom",
            t!("Zoom"),
            Some(t!(
                "Ctrl + plus, Ctrl + minus and Ctrl + mouse wheel change it too; Ctrl + 0 goes back to 100%."
            )),
            Some(current),
            &choices,
            "",
        ) {
            app.set_zoom(ui.ctx(), size as f32 / 100.0);
        }
    });
}
