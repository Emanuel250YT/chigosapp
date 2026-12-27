//! Settings > Privacy: who sees what (read from WhatsApp's servers when the page opens, changed
//! only when the person picks another choice), read receipts, the default message timer,
//! groups, unknown callers, blocked contacts and the app lock.

use std::collections::HashSet;

use egui::{Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::{App, Connection};
use crate::model::{ChatId, ChatKind};
use crate::session::Command;
use crate::session::settings::{
    Audience, Blocked, Privacy, Saved, Setting, SettingsCommand, SettingsEvent, StatusAudience,
};
use crate::theme;
use crate::ui::settings::widgets;

/// The default timer's choices, in seconds.
const TIMERS: [u32; 4] = [0, 24 * 3600, 7 * 24 * 3600, 90 * 24 * 3600];

#[derive(Default)]
pub struct PrivacyPage {
    /// The values were asked for since the page opened.
    asked: bool,
    privacy: Option<Privacy>,
    /// Changes sent and not answered yet.
    saving: HashSet<Setting>,
    /// The contact picker for blocking, with what is typed in its search.
    picker: Option<String>,
}

impl PrivacyPage {
    pub fn opened(&mut self) {
        self.asked = false;
        self.picker = None;
    }

    /// The demo's blocking scene: the contact picker open.
    pub fn open_picker(&mut self) {
        self.picker = Some(String::new());
    }
}

fn audience_label(audience: Audience) -> String {
    match audience {
        Audience::Everyone => t!("Everyone"),
        Audience::Contacts => t!("My contacts"),
        Audience::ContactsExcept => t!("My contacts except…"),
        Audience::Nobody => t!("Nobody"),
        Audience::SameAsLastSeen => t!("Same as last seen"),
        Audience::Known => t!("Only people you know"),
        Audience::Other => t!("Set on your phone"),
    }
    .to_owned()
}

fn status_label(audience: StatusAudience) -> &'static str {
    match audience {
        StatusAudience::Contacts => t!("My contacts"),
        StatusAudience::ContactsExcept => t!("My contacts except…"),
        StatusAudience::OnlyShareWith => t!("Only share with…"),
        StatusAudience::CloseFriends => t!("Close friends"),
        StatusAudience::CustomList => t!("A list of yours"),
    }
}

fn timer_label(seconds: u32) -> String {
    match seconds {
        0 => t!("Off").to_owned(),
        86_400 => t!("24 hours").to_owned(),
        604_800 => t!("7 days").to_owned(),
        7_776_000 => t!("90 days").to_owned(),
        seconds if seconds % 86_400 == 0 => tn!("{n} day|{n} days", n = seconds / 86_400),
        seconds => tn!("{n} hour|{n} hours", n = (seconds / 3600).max(1)),
    }
}

/// The values the demo shows.
fn demo_privacy() -> Privacy {
    Privacy {
        values: vec![
            (Setting::LastSeen, Audience::Contacts),
            (Setting::Online, Audience::SameAsLastSeen),
            (Setting::Photo, Audience::Everyone),
            (Setting::About, Audience::Contacts),
            (Setting::Groups, Audience::ContactsExcept),
            (Setting::ReadReceipts, Audience::Everyone),
            (Setting::Calls, Audience::Known),
        ],
        status: Some(StatusAudience::Contacts),
        timer: Some(0),
        blocked: vec![Blocked {
            chat: "5491100000009@s.whatsapp.net".to_owned(),
            jid: "5491100000009@s.whatsapp.net".to_owned(),
        }],
        error: None,
    }
}

/// Sends a change, or makes it in place in the demo.
fn change(app: &mut App, command: SettingsCommand) {
    if app.demo {
        return;
    }
    app.send(Command::Settings(command));
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let page = &mut app.settings_view.privacy;
    if !page.asked {
        page.asked = true;
        if app.demo {
            page.privacy = Some(demo_privacy());
        } else {
            app.send(Command::Settings(SettingsCommand::LoadPrivacy));
        }
    }
    widgets::page(ui, "privacy", t!("Privacy"), |ui| {
        let online = app.demo || matches!(app.connection, Connection::Online);
        if !online {
            widgets::note(ui, t!("Connect to see and change these settings."));
        } else if app
            .settings_view
            .privacy
            .privacy
            .as_ref()
            .is_some_and(|p| p.error.is_some())
        {
            widgets::note(ui, t!("Could not read your privacy settings."));
            ui.add_space(6.0);
            if widgets::button(ui, t!("Try again")).clicked() {
                app.settings_view.privacy.asked = false;
            }
        }

        widgets::heading(ui, t!("Who can see my personal info"));
        setting(app, ui, Setting::LastSeen, t!("Last seen"), None);
        setting(
            app,
            ui,
            Setting::Online,
            t!("Online"),
            Some(t!(
                "If you don't share your last seen and online, you won't be able to see other people's last seen and online."
            )),
        );
        setting(app, ui, Setting::Photo, t!("Profile photo"), None);
        setting(app, ui, Setting::About, t!("About"), None);
        let status = app
            .settings_view
            .privacy
            .privacy
            .as_ref()
            .and_then(|p| p.status);
        widgets::value(
            ui,
            t!("Status"),
            &match status {
                Some(status) => t!(
                    "{audience}. Change it on your phone.",
                    audience = status_label(status)
                ),
                None => t!("Change who sees your status on your phone.").to_owned(),
            },
        );
        widgets::separator(ui);

        widgets::heading(ui, t!("Messages"));
        let receipts = audience(app, Setting::ReadReceipts);
        let saving = app
            .settings_view
            .privacy
            .saving
            .contains(&Setting::ReadReceipts);
        if let Some(on) = widgets::toggle(
            ui,
            "read-receipts",
            t!("Read receipts"),
            Some(t!(
                "If turned off, you won't send or receive read receipts. Read receipts are always sent for group chats."
            )),
            receipts == Some(Audience::Everyone),
            receipts.is_some() && !saving && online,
        ) {
            let value = if on {
                Audience::Everyone
            } else {
                Audience::Nobody
            };
            set(app, Setting::ReadReceipts, value);
        }
        let timer = app
            .settings_view
            .privacy
            .privacy
            .as_ref()
            .and_then(|p| p.timer);
        let mut timers: Vec<u32> = TIMERS.to_vec();
        if let Some(timer) = timer
            && !timers.contains(&timer)
        {
            timers.push(timer);
            timers.sort_unstable();
        }
        let choices: Vec<(u32, String)> = timers.into_iter().map(|t| (t, timer_label(t))).collect();
        if let Some(seconds) = widgets::choice(
            ui,
            "default-timer",
            t!("Default message timer"),
            Some(t!(
                "Start new chats with disappearing messages set to your timer. Chats you already have stay as they are."
            )),
            timer.filter(|_| online),
            &choices,
            &waiting(app),
        ) {
            if let Some(privacy) = &mut app.settings_view.privacy.privacy {
                privacy.timer = Some(seconds);
            }
            change(app, SettingsCommand::DefaultTimer(seconds));
        }
        widgets::separator(ui);

        widgets::heading(ui, t!("Groups and calls"));
        setting(
            app,
            ui,
            Setting::Groups,
            t!("Who can add me to groups"),
            Some(t!(
                "Admins who can't add you can invite you privately instead."
            )),
        );
        let calls = audience(app, Setting::Calls);
        let saving = app.settings_view.privacy.saving.contains(&Setting::Calls);
        if let Some(on) = widgets::toggle(
            ui,
            "silence-unknown",
            t!("Silence unknown callers"),
            Some(t!(
                "Calls from unknown numbers won't ring. They are still shown in the Calls tab."
            )),
            calls == Some(Audience::Known),
            calls.is_some() && !saving && online,
        ) {
            let value = if on {
                Audience::Known
            } else {
                Audience::Everyone
            };
            set(app, Setting::Calls, value);
        }
        widgets::separator(ui);

        blocked(app, ui, online);
        widgets::separator(ui);

        crate::ui::settings::lock::section(app, ui);
    });
}

/// What a choice shows while its value is not known.
fn waiting(app: &App) -> String {
    if app.settings_view.privacy.privacy.is_some() {
        t!("Set on your phone").to_owned()
    } else {
        t!("Loading…").to_owned()
    }
}

fn audience(app: &App, setting: Setting) -> Option<Audience> {
    app.settings_view
        .privacy
        .privacy
        .as_ref()
        .and_then(|p| p.get(setting))
}

/// Shows the change at once and sends it.
fn set(app: &mut App, setting: Setting, value: Audience) {
    let page = &mut app.settings_view.privacy;
    if let Some(privacy) = &mut page.privacy {
        privacy.set(setting, value);
    }
    if !app.demo {
        page.saving.insert(setting);
    }
    change(app, SettingsCommand::SetPrivacy(setting, value));
}

/// A privacy setting with a dropdown of its choices.
fn setting(app: &mut App, ui: &mut Ui, setting: Setting, title: &str, subtitle: Option<&str>) {
    let current = audience(app, setting);
    let online = app.demo || matches!(app.connection, Connection::Online);
    let mut choices: Vec<(Audience, String)> = setting
        .choices()
        .iter()
        // "Except…" lists are edited on the phone: offered only while it is the value.
        .filter(|choice| **choice != Audience::ContactsExcept || current == Some(**choice))
        .map(|choice| (*choice, audience_label(*choice)))
        .collect();
    if current == Some(Audience::Other) {
        choices.push((Audience::Other, audience_label(Audience::Other)));
    }
    let saving = app.settings_view.privacy.saving.contains(&setting);
    let shown = current.filter(|_| online && !saving);
    let key = format!("privacy-{setting:?}");
    if let Some(value) = widgets::choice(ui, &key, title, subtitle, shown, &choices, &waiting(app))
        && value != Audience::Other
        && value != Audience::ContactsExcept
    {
        set(app, setting, value);
    }
}

/// Blocked contacts: unblock any; block another from a list of chats.
fn blocked(app: &mut App, ui: &mut Ui, online: bool) {
    widgets::heading(ui, t!("Blocked contacts"));
    let list: Vec<Blocked> = app
        .settings_view
        .privacy
        .privacy
        .as_ref()
        .map(|p| p.blocked.clone())
        .unwrap_or_default();
    widgets::note(
        ui,
        t!("Blocked contacts can't call you or send you messages."),
    );
    ui.add_space(6.0);
    if app.settings_view.privacy.privacy.is_none() {
        widgets::note(ui, &waiting(app));
    } else if list.is_empty() {
        widgets::note(ui, t!("No blocked contacts"));
    }
    let mut unblock = None;
    for entry in &list {
        let title = app.chat_title_for(&entry.chat);
        if contact_row(app, ui, &entry.chat, &title, t!("Unblock"), online) {
            unblock = Some(entry.clone());
        }
    }
    if let Some(entry) = unblock {
        if let Some(privacy) = &mut app.settings_view.privacy.privacy {
            privacy.blocked.retain(|b| b.jid != entry.jid);
        }
        change(app, SettingsCommand::Unblock(entry.jid));
    }
    ui.add_space(8.0);
    if app.settings_view.privacy.picker.is_none() {
        if ui
            .add_enabled(
                online && app.settings_view.privacy.privacy.is_some(),
                egui::Button::new(RichText::new(t!("Block a contact…")).size(14.0))
                    .corner_radius(16.0)
                    .min_size(vec2(0.0, 32.0)),
            )
            .clicked()
        {
            app.settings_view.privacy.picker = Some(String::new());
        }
        return;
    }
    picker(app, ui, &list, online);
}

/// The chats with one person that can be blocked, with a search.
fn picker(app: &mut App, ui: &mut Ui, blocked: &[Blocked], online: bool) {
    let Some(mut search) = app.settings_view.privacy.picker.take() else {
        return;
    };
    let mut close = false;
    ui.horizontal(|ui| {
        let width = ui.available_width().min(380.0) - 40.0;
        let response = crate::ui::search_field(
            ui,
            &mut search,
            egui::Id::unique("block-picker-search"),
            t!("Search contacts"),
            width,
        );
        if ui.memory(|m| m.focused().is_none()) {
            response.request_focus();
        }
        if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if crate::ui::icon_button(ui, crate::theme::glyph::CLOSE, t!("Close"), 32.0).clicked() {
            close = true;
        }
    });
    ui.add_space(6.0);
    let query = crate::search::fold(search.trim());
    let taken: HashSet<&str> = blocked.iter().map(|b| b.chat.as_str()).collect();
    let mut people: Vec<(ChatId, String)> = app
        .chats
        .iter()
        .filter(|c| c.kind == ChatKind::Direct && !taken.contains(c.id.as_str()))
        .filter(|c| !app.is_me(&c.id))
        .map(|c| (c.id.clone(), app.chat_title(c)))
        .filter(|(_, title)| query.is_empty() || crate::search::fold(title).contains(&query))
        .collect();
    people.truncate(40);
    let mut block = None;
    egui::ScrollArea::vertical()
        .id_salt("block-picker")
        // Nested in the page's own scroll, the list would otherwise get only what is left of
        // the window below it.
        .min_scrolled_height(320.0)
        .max_height(320.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            if people.is_empty() {
                widgets::note(ui, t!("No contacts found"));
            }
            for (chat, title) in &people {
                if contact_row(app, ui, chat, title, t!("Block"), online) {
                    block = Some(chat.clone());
                }
            }
        });
    if let Some(chat) = block {
        if let Some(privacy) = &mut app.settings_view.privacy.privacy {
            privacy.blocked.push(Blocked {
                chat: chat.clone(),
                jid: chat.clone(),
            });
        }
        change(app, SettingsCommand::Block(chat));
        close = true;
    }
    if !close {
        app.settings_view.privacy.picker = Some(search);
    }
}

/// A contact with their picture and an action button on the right; returns whether the button
/// was clicked.
fn contact_row(
    app: &mut App,
    ui: &mut Ui,
    chat: &str,
    title: &str,
    action: &str,
    enabled: bool,
) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 52.0), Sense::hover());
    crate::ui::avatar(
        app,
        ui,
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(40.0, 40.0)),
        chat,
        title,
    );
    let button_rect = Rect::from_min_max(
        pos2(rect.right() - 110.0, rect.center().y - 16.0),
        pos2(rect.right(), rect.center().y + 16.0),
    );
    crate::ui::paint_text(
        ui,
        pos2(rect.left() + 52.0, rect.center().y),
        title,
        egui::FontId::proportional(15.0),
        theme::BRIGHT,
        button_rect.left() - rect.left() - 64.0,
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(button_rect)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    child
        .add_enabled(
            enabled,
            egui::Button::new(RichText::new(action).size(13.5).color(theme::RED))
                .corner_radius(16.0)
                .min_size(vec2(0.0, 30.0)),
        )
        .clicked()
}

/// What the session answered.
pub fn event(app: &mut App, event: SettingsEvent) {
    let page = &mut app.settings_view.privacy;
    match event {
        SettingsEvent::Privacy(privacy) => {
            page.saving.clear();
            page.privacy = Some(*privacy);
            // `app.blocked` has its own answer: here a list not read looks empty.
        }
        SettingsEvent::Blocked(blocked) => {
            if let Some(privacy) = &mut page.privacy {
                privacy.blocked = blocked.clone();
            }
            app.blocked = blocked;
        }
        SettingsEvent::Saved { what, result } => {
            if let Saved::Privacy(setting, _) = what {
                page.saving.remove(&setting);
            }
            if let (Saved::LinkPreviews(on), Err(_)) = (what, &result) {
                crate::settings::change(|s| s.link_previews = !on);
            }
            match (what, &result) {
                (Saved::Block, Ok(())) => app.notify(t!("Contact blocked")),
                (Saved::Unblock, Ok(())) => app.notify(t!("Contact unblocked")),
                _ => {}
            }
            let page = &mut app.settings_view.privacy;
            if result.is_err() {
                // Show what the server has again.
                page.asked = false;
                app.notify(match what {
                    Saved::Block => t!("Could not block the contact."),
                    Saved::Unblock => t!("Could not unblock the contact."),
                    Saved::LinkPreviews(_) => t!("Could not change link previews."),
                    Saved::Privacy(..) | Saved::Timer(_) => {
                        t!("Could not change the privacy setting.")
                    }
                });
            }
        }
        SettingsEvent::LinkPreviews | SettingsEvent::Reacted { .. } => {}
    }
}
