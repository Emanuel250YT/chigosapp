//! Settings > Notifications: which Windows notifications Chigosapp shows (`crate::notify`).

use egui::Ui;

use crate::app::App;
use crate::settings::Notifications;
#[cfg(windows)]
use crate::theme::glyph;
use crate::ui::settings::widgets;

/// A switch for one of the notification settings.
fn switch(
    ui: &mut Ui,
    id: &str,
    title: &str,
    subtitle: &str,
    on: bool,
    enabled: bool,
    set: impl FnOnce(&mut Notifications, bool),
) {
    if let Some(on) = widgets::toggle(ui, id, title, Some(subtitle), on, enabled) {
        crate::settings::change(|s| set(&mut s.notifications, on));
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let _ = app;
    widgets::page(ui, "notifications", t!("Notifications"), |ui| {
        let now = crate::settings::with(|s| s.notifications.clone());
        let messages_or_groups = now.messages || now.groups;

        widgets::heading(ui, t!("Messages"));
        switch(
            ui,
            "notify-messages",
            t!("Message notifications"),
            t!("Show notifications for new messages from people."),
            now.messages,
            true,
            |n, on| n.messages = on,
        );
        switch(
            ui,
            "notify-groups",
            t!("Group notifications"),
            t!("Show notifications for new messages in groups."),
            now.groups,
            true,
            |n, on| n.groups = on,
        );
        switch(
            ui,
            "notify-previews",
            t!("Show previews"),
            t!("Show the message's text in notifications. Turned off, they only say who wrote."),
            now.previews,
            messages_or_groups,
            |n, on| n.previews = on,
        );
        switch(
            ui,
            "notify-reactions",
            t!("Reaction notifications"),
            t!("Show notifications for reactions to messages you send."),
            now.reactions,
            true,
            |n, on| n.reactions = on,
        );
        widgets::separator(ui);

        widgets::heading(ui, t!("Calls"));
        switch(
            ui,
            "notify-calls",
            t!("Call notifications"),
            t!("Show notifications for incoming calls while Chigosapp is in the background."),
            now.calls,
            true,
            |n, on| n.calls = on,
        );
        widgets::separator(ui);

        widgets::heading(ui, t!("Sounds"));
        switch(
            ui,
            "notify-sounds",
            t!("Notification sounds"),
            t!("Play a sound with notifications and a ringtone with calls."),
            now.sounds,
            true,
            |n, on| n.sounds = on,
        );
        widgets::separator(ui);

        #[cfg(windows)]
        {
            widgets::note(
                ui,
                t!(
                    "Muted and archived chats never notify, and nothing shows while you are using Chigosapp. Windows' Do not disturb and focus settings apply too: while you play or present full screen, notifications wait in the notification center."
                ),
            );
            ui.add_space(8.0);
            if widgets::link(
                ui,
                glyph::SETTINGS,
                t!("Windows notification settings"),
                None,
                widgets::OUTSIDE,
            )
            .clicked()
            {
                crate::notify::open_windows_settings();
            }
        }
        #[cfg(not(windows))]
        widgets::note(
            ui,
            t!(
                "Muted and archived chats never notify, and nothing shows while you are using Chigosapp. The system's Do not disturb setting applies too."
            ),
        );
    });
}
