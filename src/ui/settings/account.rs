//! Settings > Account: security notifications, account info (asked for on the phone) and
//! Chigosapp's version with its updates.

use egui::{Ui, pos2};

use crate::app::App;
use crate::ui::settings::widgets;

pub fn show(app: &mut App, ui: &mut Ui) {
    widgets::page(ui, "account", t!("Account"), |ui| {
        widgets::heading(ui, t!("Security notifications"));
        widgets::note(
            ui,
            t!(
                "Messages and calls in end-to-end encrypted chats stay between you and the people you choose. Not even WhatsApp can read or listen to them."
            ),
        );
        ui.add_space(4.0);
        let on = crate::settings::with(|s| s.security_notifications);
        if let Some(on) = widgets::toggle(
            ui,
            "security-notifications",
            t!("Show security notifications on this computer"),
            Some(t!(
                "Get notified when a contact's security code changes. A contact's code changes when they reinstall WhatsApp or change phones."
            )),
            on,
            true,
        ) {
            crate::settings::change(|s| s.security_notifications = on);
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Request account info"));
        widgets::note(
            ui,
            t!(
                "A report of your account's information and settings is requested on your phone: Settings > Account > Request account info. It is ready about three days later."
            ),
        );
        ui.add_space(12.0);

        // The profile page's version and updates block (with its line on top), lined up with
        // this page's text.
        let side = 28.0;
        let top = ui.cursor().top();
        let rect = egui::Rect::from_min_max(
            pos2(ui.max_rect().left() - side, top),
            pos2(ui.max_rect().right() + side, top + 400.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            crate::ui::updates::section(app, ui);
        });
    });
}
