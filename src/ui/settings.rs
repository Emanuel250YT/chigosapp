//! Settings: general, account, privacy, chats, video and voice, notifications, keyboard shortcuts,
//! help, and logging out. The left side lists the pages (with a search that finds them by what
//! is on them); the page opens on the right.

mod account;
mod chats;
mod general;
mod help;
pub mod lock;
mod media;
mod notifications;
mod privacy;
mod shortcuts;
pub mod wallpaper;
pub mod widgets;

use egui::{Align2, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Section};
use crate::theme::{self, glyph};

/// A settings page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Account,
    Privacy,
    Chats,
    Media,
    Notifications,
    Shortcuts,
    Help,
}

impl Page {
    pub const ALL: [Page; 8] = [
        Page::General,
        Page::Account,
        Page::Privacy,
        Page::Chats,
        Page::Media,
        Page::Notifications,
        Page::Shortcuts,
        Page::Help,
    ];

    fn icon(self) -> &'static str {
        match self {
            Page::General => glyph::LAPTOP,
            Page::Account => glyph::KEY,
            Page::Privacy => glyph::LOCK,
            Page::Chats => glyph::CHATS,
            Page::Media => glyph::VIDEO,
            Page::Notifications => glyph::BELL,
            Page::Shortcuts => glyph::KEYBOARD,
            Page::Help => glyph::HELP,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::General => t!("General"),
            Page::Account => t!("Account"),
            Page::Privacy => t!("Privacy"),
            Page::Chats => t!("Chats"),
            Page::Media => t!("Video and voice"),
            Page::Notifications => t!("Notifications"),
            Page::Shortcuts => t!("Keyboard shortcuts"),
            Page::Help => t!("Help and feedback"),
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Page::General => t!("Start and close"),
            Page::Account => t!("Security notifications, account info"),
            Page::Privacy => t!("Blocked contacts, disappearing messages"),
            Page::Chats => t!("Theme, wallpaper, chat settings"),
            Page::Media => t!("Camera, microphone and speakers"),
            Page::Notifications => t!("Messages, groups, calls, sounds"),
            Page::Shortcuts => t!("Quick actions"),
            Page::Help => t!("Help center, contact us, privacy policy"),
        }
    }

    /// More that the search finds the page by: what is on it.
    fn words(self) -> Vec<&'static str> {
        match self {
            Page::General => vec![
                crate::ui::settings::general::autostart_label(),
                t!("When you close the window"),
                t!("Language"),
                t!("Text size"),
                t!("Zoom"),
            ],
            Page::Account => vec![
                t!("Security notifications"),
                t!("Request account info"),
                t!("Check for updates"),
                t!("Version"),
            ],
            Page::Privacy => vec![
                t!("Last seen and online"),
                t!("Profile photo"),
                t!("About"),
                t!("Status"),
                t!("Read receipts"),
                t!("Groups"),
                t!("Silence unknown callers"),
                t!("Blocked contacts"),
                t!("Default message timer"),
                t!("App lock"),
                t!("Password"),
            ],
            Page::Chats => vec![
                t!("Theme"),
                t!("Wallpaper"),
                t!("Enter is send"),
                t!("Link previews"),
                t!("Media auto-download"),
                t!("Photos"),
                t!("Stickers"),
            ],
            Page::Media => vec![t!("Camera"), t!("Microphone"), t!("Speakers"), t!("Calls")],
            Page::Notifications => vec![
                t!("Message notifications"),
                t!("Group notifications"),
                t!("Call notifications"),
                t!("Reaction notifications"),
                t!("Notification sounds"),
                t!("Show previews"),
            ],
            Page::Shortcuts => vec![t!("Keyboard")],
            Page::Help => vec![
                t!("Help center"),
                t!("Contact us"),
                t!("Privacy policy"),
                t!("Licenses"),
            ],
        }
    }

    /// The page a demo scene opens (`--demo-chat settings-<code>`).
    pub fn of_code(code: &str) -> Option<Page> {
        Some(match code {
            "general" => Page::General,
            "account" => Page::Account,
            "privacy" => Page::Privacy,
            "chats" => Page::Chats,
            "media" => Page::Media,
            "notifications" => Page::Notifications,
            "shortcuts" => Page::Shortcuts,
            "help" => Page::Help,
            _ => return None,
        })
    }
}

/// The Settings section's state.
#[derive(Default)]
pub struct SettingsView {
    /// The page open on the right; `None` shows the gear.
    pub page: Option<Page>,
    search: String,
    general: general::GeneralPage,
    pub privacy: privacy::PrivacyPage,
    pub lock: lock::LockSetup,
    media: media::MediaPage,
}

impl SettingsView {
    /// Opens `page`, reading what it shows afresh.
    pub fn open(&mut self, page: Page) {
        match page {
            Page::General => self.general.opened(),
            Page::Privacy => self.privacy.opened(),
            Page::Media => self.media.opened(),
            _ => {}
        }
        if page != Page::Privacy {
            self.lock.close();
        }
        self.page = Some(page);
    }

    /// Opens Privacy with the app lock's password form (the chats menu's "App lock" before a
    /// password is set).
    pub fn open_lock_setup(&mut self) {
        self.open(Page::Privacy);
        self.lock.start_setup();
    }
}

/// Whether `query` (folded) is found in any of `texts`.
fn found(query: &str, texts: &[&str]) -> bool {
    query.is_empty()
        || texts
            .iter()
            .any(|text| crate::search::fold(text).contains(query))
}

/// The section's left side: search, profile, sync progress and the pages.
pub fn pane(app: &mut App, ui: &mut Ui) {
    // The pages take the right side: the chat open there closes, as the phone's app does.
    if app.open.is_some() {
        app.close_chat(&ui.ctx().clone());
    }
    let header = crate::ui::pane_header(ui, t!("Settings"));
    let width = header.width();
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        crate::ui::search_field(
            ui,
            &mut app.settings_view.search,
            egui::Id::unique("settings-search"),
            t!("Search settings"),
            width - 24.0,
        );
    });
    ui.add_space(8.0);
    let query = crate::search::fold(app.settings_view.search.trim());
    egui::ScrollArea::vertical()
        .id_salt("settings-pages")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut any = false;
            if query.is_empty() {
                profile_row(app, ui, width);
                if let Some(progress) = app.syncing {
                    sync_row(ui, width, progress);
                }
                separator(ui, width);
            }
            for page in Page::ALL {
                let mut texts = vec![page.title(), page.subtitle()];
                texts.extend(page.words());
                if !found(&query, &texts) {
                    continue;
                }
                any = true;
                let selected = app.settings_view.page == Some(page);
                if row(
                    ui,
                    width,
                    page.icon(),
                    page.title(),
                    Some(page.subtitle()),
                    selected,
                    theme::BRIGHT,
                )
                .clicked()
                {
                    app.settings_view.open(page);
                }
            }
            if found(&query, &[t!("Business tools")]) {
                any = true;
                if row(
                    ui,
                    width,
                    glyph::BUSINESS,
                    t!("Business tools"),
                    Some(t!("Tools for your business")),
                    false,
                    theme::BRIGHT,
                )
                .clicked()
                {
                    crate::ui::rail::go(app, Section::Business);
                }
            }
            if found(&query, &[t!("Log out")]) {
                any = true;
                separator(ui, width);
                if row(
                    ui,
                    width,
                    glyph::SIGN_OUT,
                    t!("Log out"),
                    None,
                    false,
                    theme::RED,
                )
                .clicked()
                {
                    app.confirm_logout = true;
                }
            }
            if !any {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(t!("No settings found"))
                            .size(14.0)
                            .color(theme::MUTED),
                    );
                });
            }
            ui.add_space(16.0);
        });
}

/// A faint line across the list.
fn separator(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 13.0), Sense::hover());
    ui.painter().hline(
        rect.left() + 20.0..=rect.right() - 20.0,
        rect.center().y,
        Stroke::new(1.0, theme::LINE),
    );
}

/// One row of the list: an icon, a title and a line under it.
fn row(
    ui: &mut Ui,
    width: f32,
    icon: &str,
    title: &str,
    subtitle: Option<&str>,
    selected: bool,
    color: egui::Color32,
) -> egui::Response {
    let height = if subtitle.is_some() { 64.0 } else { 52.0 };
    // One pixel less: the line parting the left side from the right stays visible.
    let (rect, response) = ui.allocate_exact_size(vec2(width - 1.0, height), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        ui.painter().rect_filled(rect, 0.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let icon_color = if color == theme::RED {
        theme::RED
    } else {
        theme::MUTED
    };
    ui.painter().text(
        pos2(rect.left() + 36.0, rect.center().y),
        Align2::CENTER_CENTER,
        icon,
        theme::icon(20.0),
        icon_color,
    );
    let left = rect.left() + 72.0;
    let text_width = rect.right() - left - 16.0;
    match subtitle {
        Some(subtitle) => {
            crate::ui::paint_text(
                ui,
                pos2(left, rect.center().y - 10.0),
                title,
                FontId::proportional(15.5),
                color,
                text_width,
            );
            crate::ui::paint_text(
                ui,
                pos2(left, rect.center().y + 11.0),
                subtitle,
                FontId::proportional(13.0),
                theme::MUTED,
                text_width,
            );
        }
        None => {
            crate::ui::paint_text(
                ui,
                pos2(left, rect.center().y),
                title,
                FontId::proportional(15.5),
                color,
                text_width,
            );
        }
    }
    response
}

/// Our picture and name: they open the profile page.
fn profile_row(app: &mut App, ui: &mut Ui, width: f32) {
    let (rect, response) = ui.allocate_exact_size(vec2(width - 1.0, 84.0), Sense::click());
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(t!("Profile"));
    if response.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    let me = app.me.clone().unwrap_or_default();
    let name = if app.my_name.is_empty() {
        t!("You").to_owned()
    } else {
        app.my_name.clone()
    };
    crate::ui::avatar(
        app,
        ui,
        Rect::from_center_size(pos2(rect.left() + 44.0, rect.center().y), vec2(56.0, 56.0)),
        &me,
        &name,
    );
    let left = rect.left() + 88.0;
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y - 10.0),
        &name,
        theme::bold(17.0),
        theme::BRIGHT,
        rect.right() - left - 16.0,
    );
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y + 12.0),
        t!("Name, about and profile photo"),
        FontId::proportional(13.0),
        theme::MUTED,
        rect.right() - left - 16.0,
    );
    if response.clicked() {
        crate::ui::rail::go(app, Section::Profile);
    }
}

/// History sync's progress, while it runs.
fn sync_row(ui: &mut Ui, width: f32, progress: u32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width - 1.0, 64.0), Sense::hover());
    ui.painter().text(
        pos2(rect.left() + 36.0, rect.center().y),
        Align2::CENTER_CENTER,
        glyph::SYNC,
        theme::icon(20.0),
        theme::ACCENT,
    );
    let left = rect.left() + 72.0;
    let text_width = rect.right() - left - 20.0;
    crate::ui::paint_text(
        ui,
        pos2(left, rect.center().y - 12.0),
        &t!(
            "Syncing messages… {progress}% complete",
            progress = progress.min(100)
        ),
        FontId::proportional(14.5),
        theme::BRIGHT,
        text_width,
    );
    let bar = Rect::from_min_size(pos2(left, rect.center().y + 9.0), vec2(text_width, 4.0));
    ui.painter().rect_filled(bar, 2.0, theme::INPUT);
    let done = Rect::from_min_size(
        bar.min,
        vec2(bar.width() * progress.min(100) as f32 / 100.0, bar.height()),
    );
    ui.painter().rect_filled(done, 2.0, theme::ACCENT);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(500));
}

/// The right side: the open page, or the gear.
pub fn empty(app: &mut App, ui: &mut Ui) {
    let Some(page) = app.settings_view.page else {
        crate::ui::empty_pane(
            ui,
            glyph::SETTINGS,
            t!("Settings"),
            t!("Manage your account, chats, notifications and more."),
        );
        return;
    };
    // Escape closes the page, unless something on it is being typed in.
    if ui.memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.settings_view.page = None;
        app.settings_view.lock.close();
        return;
    }
    match page {
        Page::General => general::show(app, ui),
        Page::Account => account::show(app, ui),
        Page::Privacy => privacy::show(app, ui),
        Page::Chats => chats::show(app, ui),
        Page::Media => media::show(app, ui),
        Page::Notifications => notifications::show(app, ui),
        Page::Shortcuts => shortcuts::show(app, ui),
        Page::Help => help::show(app, ui),
    }
}

/// What the session answered about settings, and reactions for notifications.
pub fn event(app: &mut App, ctx: &egui::Context, event: crate::session::settings::SettingsEvent) {
    use crate::session::settings::SettingsEvent;
    match event {
        SettingsEvent::Reacted {
            chat,
            target,
            who,
            emoji,
        } => crate::notify::reaction(app, ctx, &chat, &target, &who, &emoji),
        event => privacy::event(app, event),
    }
}

/// Demo scenes (`--demo-chat <scene>`): `settings` (the list), `settings-<page>` (general,
/// account, privacy, chats, media, notifications, shortcuts, help), `settings-search`,
/// `settings-sync` (history sync running), `settings-lock-setup` (the password form),
/// `settings-lock-on` and `settings-block` (Privacy scrolled to the app lock and to the blocked
/// contacts with the picker open), `wallpaper` (a chat with the doodles), `lock` and
/// `lock-wrong` (the unlock screen).
pub fn demo(app: &mut App, scene: &str) {
    let demo_password = || crate::app_lock::Password::new("demo-password", 15);
    match scene {
        "wallpaper" => {
            crate::settings::change(|s| s.wallpaper = crate::settings::Wallpaper::Doodles)
        }
        "lock" | "lock-wrong" => {
            let password = demo_password();
            crate::settings::change(|s| s.lock = password);
            app.lock.locked = true;
            if scene == "lock-wrong" {
                app.lock.error = Some(t!("Wrong password. Try again.").to_owned());
            }
        }
        _ => {
            crate::ui::rail::go(app, Section::Settings);
            let view = &mut app.settings_view;
            match scene {
                "settings-search" => view.search = "notif".to_owned(),
                "settings-sync" => app.syncing = Some(11),
                "settings-lock-setup" => {
                    view.open_lock_setup();
                    widgets::demo_scroll("privacy");
                }
                "settings-lock-on" => {
                    let password = demo_password();
                    crate::settings::change(|s| s.lock = password);
                    view.open(Page::Privacy);
                    widgets::demo_scroll("privacy");
                }
                "settings-block" => {
                    view.open(Page::Privacy);
                    view.privacy.open_picker();
                    widgets::demo_scroll("privacy");
                }
                scene => {
                    if let Some(page) = scene.strip_prefix("settings-").and_then(Page::of_code) {
                        view.open(page);
                    }
                }
            }
        }
    }
}
