//! Settings > Help and feedback: WhatsApp's help center, contact and privacy policy (in the
//! browser), Chigosapp's own page and problems, licenses and the version.

use egui::Ui;

use crate::app::App;
use crate::theme::glyph;
use crate::ui::settings::widgets;

const HELP_CENTER: &str = "https://faq.whatsapp.com/";
const CONTACT: &str = "https://www.whatsapp.com/contact/";
const PRIVACY_POLICY: &str = "https://www.whatsapp.com/legal/privacy-policy";
const TERMS: &str = "https://www.whatsapp.com/legal/terms-of-service";
const REPOSITORY: &str = "https://github.com/Emanuel250YT/chigosapp";
const ISSUES: &str = "https://github.com/Emanuel250YT/chigosapp/issues";

pub fn show(app: &mut App, ui: &mut Ui) {
    let _ = app;
    widgets::page(ui, "help", t!("Help and feedback"), |ui| {
        widgets::heading(ui, "WhatsApp");
        let links = [
            (
                glyph::HELP,
                t!("Help center"),
                t!("Answers to common questions"),
                HELP_CENTER,
            ),
            (
                glyph::MAIL,
                t!("Contact us"),
                t!("Questions about your WhatsApp account"),
                CONTACT,
            ),
            (
                glyph::SHIELD,
                t!("Privacy policy"),
                t!("How WhatsApp handles your information"),
                PRIVACY_POLICY,
            ),
            (
                glyph::DOCUMENT,
                t!("Terms of service"),
                t!("WhatsApp's terms"),
                TERMS,
            ),
        ];
        for (icon, title, subtitle, url) in links {
            if crate::ui::link_opened(&widgets::link(
                ui,
                icon,
                title,
                Some(subtitle),
                widgets::OUTSIDE,
            )) {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
        widgets::separator(ui);

        widgets::heading(ui, "Chigosapp");
        widgets::note(
            ui,
            t!(
                "Chigosapp is an independent app, not made by WhatsApp. For problems with Chigosapp itself, write to its authors, not to WhatsApp."
            ),
        );
        ui.add_space(6.0);
        if crate::ui::link_opened(&widgets::link(
            ui,
            glyph::INFO,
            t!("Chigosapp on GitHub"),
            Some(t!("Source code and releases")),
            widgets::OUTSIDE,
        )) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(REPOSITORY));
        }
        if crate::ui::link_opened(&widgets::link(
            ui,
            glyph::ERROR,
            t!("Report a problem"),
            Some(t!("Tell the authors what went wrong")),
            widgets::OUTSIDE,
        )) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(ISSUES));
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Licenses"));
        widgets::note(
            ui,
            t!(
                "Chigosapp's code is under the MIT license. Its icon is artwork by @you_tonnn and is not covered by that license. Voice message transcription uses whisper.cpp and ggml by the ggml authors, under the MIT license."
            ),
        );
        ui.add_space(12.0);
        widgets::value(ui, t!("Version"), crate::update::current());
    });
}
