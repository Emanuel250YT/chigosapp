//! The app lock in the window: its part of Settings > Privacy (turning it on with a password,
//! changing it, turning it off, when it locks by itself) and the unlock screen that hides
//! everything else while locked.

use std::time::Duration;

use egui::{Align2, FontId, Key, RichText, TextEdit, Ui, pos2, vec2};

use crate::app::App;
use crate::app_lock::{self, AFTER, Job, Password};
use crate::theme::{self, glyph};
use crate::ui::settings::widgets;

/// What the password form is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// A first password: turns the lock on.
    Set,
    /// The current password, then a new one.
    Change,
    /// The current password: turns the lock off.
    TurnOff,
}

/// What the form's thread answers.
enum Answer {
    /// A new password was hashed (`None`: the current one did not match).
    Hashed(Option<Password>),
    /// The current password matched (turning off).
    Checked(bool),
}

struct Form {
    mode: Mode,
    current: String,
    password: String,
    again: String,
    after: u32,
    error: Option<String>,
    job: Option<Job<Answer>>,
    focus: bool,
}

/// The password form on the Privacy page, while open.
#[derive(Default)]
pub struct LockSetup {
    form: Option<Form>,
}

impl LockSetup {
    /// Opens the form that turns the lock on.
    pub fn start_setup(&mut self) {
        if crate::settings::with(|s| s.lock.is_none()) {
            self.open(Mode::Set);
        }
    }

    fn open(&mut self, mode: Mode) {
        self.form = Some(Form {
            mode,
            current: String::new(),
            password: String::new(),
            again: String::new(),
            after: crate::settings::with(|s| s.lock.as_ref().map(|p| p.after_minutes))
                .unwrap_or(15),
            error: None,
            job: None,
            focus: true,
        });
    }

    pub fn close(&mut self) {
        self.form = None;
    }
}

fn after_label(minutes: u32) -> String {
    match minutes {
        0 => t!("Only when Chigosapp starts").to_owned(),
        1 => t!("After 1 minute").to_owned(),
        60 => t!("After 1 hour").to_owned(),
        minutes => t!("After {minutes} minutes", minutes = minutes),
    }
}

/// The app lock's part of the Privacy page.
pub fn section(app: &mut App, ui: &mut Ui) {
    widgets::heading(ui, t!("App lock"));
    let password = crate::settings::with(|s| s.lock.clone());
    let on = password.is_some();
    let busy = app.settings_view.lock.form.is_some();
    if let Some(wanted) = widgets::toggle(
        ui,
        "app-lock",
        t!("App lock"),
        Some(t!(
            "Ask for a password to open Chigosapp. Your messages keep arriving while it is locked."
        )),
        on || app
            .settings_view
            .lock
            .form
            .as_ref()
            .is_some_and(|f| f.mode == Mode::Set),
        true,
    ) {
        match (wanted, on) {
            (true, false) => app.settings_view.lock.open(Mode::Set),
            (false, false) => app.settings_view.lock.close(),
            (false, true) => app.settings_view.lock.open(Mode::TurnOff),
            (true, true) => app.settings_view.lock.close(),
        }
    }
    if let Some(password) = &password
        && !busy
    {
        let choices: Vec<(u32, String)> = AFTER.iter().map(|m| (*m, after_label(*m))).collect();
        if let Some(after) = widgets::choice(
            ui,
            "lock-after",
            t!("Lock automatically"),
            Some(t!(
                "Without use for this long, Chigosapp locks. It always locks when it starts."
            )),
            Some(password.after_minutes),
            &choices,
            "",
        ) {
            crate::settings::change(|s| {
                if let Some(lock) = &mut s.lock {
                    lock.after_minutes = after;
                }
            });
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if widgets::button(ui, t!("Lock now")).clicked() {
                app.lock_now();
            }
            ui.add_space(8.0);
            if widgets::button(ui, t!("Change password")).clicked() {
                app.settings_view.lock.open(Mode::Change);
            }
        });
        ui.add_space(4.0);
        widgets::note(ui, t!("Ctrl + L locks it too."));
    }
    form(app, ui);
}

/// The password form, while open.
fn form(app: &mut App, ui: &mut Ui) {
    let Some(form) = &mut app.settings_view.lock.form else {
        return;
    };
    // The thread's answer.
    if let Some(answer) = form.job.as_ref().and_then(Job::done) {
        form.job = None;
        match answer {
            Answer::Hashed(Some(password)) => {
                let mode = form.mode;
                app.settings_view.lock.form = None;
                app_lock::set(app, Some(password));
                app.notify(if mode == Mode::Set {
                    t!("App lock is on.")
                } else {
                    t!("Password changed.")
                });
                return;
            }
            Answer::Checked(true) => {
                app.settings_view.lock.form = None;
                app_lock::set(app, None);
                app.notify(t!("App lock is off."));
                return;
            }
            Answer::Hashed(None) | Answer::Checked(false) => {
                form.error = Some(t!("That is not your current password.").to_owned());
                form.current.clear();
            }
        }
    }
    let working = form.job.is_some();
    if working {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    ui.add_space(10.0);
    let field_width = ui.available_width().min(340.0);
    let field = |ui: &mut Ui, text: &mut String, hint: &str, focus: bool| {
        let response = ui.add_enabled(
            !working,
            TextEdit::singleline(text)
                .password(true)
                .hint_text(hint)
                .desired_width(field_width)
                .margin(vec2(10.0, 8.0)),
        );
        if focus {
            response.request_focus();
        }
        ui.add_space(6.0);
        response
    };
    let title = match form.mode {
        Mode::Set => t!("Choose a password"),
        Mode::Change => t!("Change password"),
        Mode::TurnOff => t!("Turn off app lock"),
    };
    ui.label(RichText::new(title).size(15.0).color(theme::BRIGHT));
    ui.add_space(6.0);
    let mut submit = false;
    let focus = std::mem::take(&mut form.focus);
    if form.mode != Mode::Set {
        let response = field(ui, &mut form.current, t!("Current password"), focus);
        submit |= response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    }
    if form.mode != Mode::TurnOff {
        let response = field(
            ui,
            &mut form.password,
            t!("New password"),
            focus && form.mode == Mode::Set,
        );
        submit |= response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let response = field(ui, &mut form.again, t!("Type it again"), false);
        submit |= response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        widgets::note(
            ui,
            t!(
                "At least 6 characters. If you forget it, you will need to log out and link this computer again."
            ),
        );
    }
    if form.mode == Mode::Set {
        let choices: Vec<(u32, String)> = AFTER.iter().map(|m| (*m, after_label(*m))).collect();
        if let Some(after) = widgets::choice(
            ui,
            "lock-after-new",
            t!("Lock automatically"),
            None,
            Some(form.after),
            &choices,
            "",
        ) {
            form.after = after;
        }
    }
    if let Some(error) = &form.error {
        ui.add_space(4.0);
        ui.label(RichText::new(error).size(13.0).color(theme::RED));
    }
    ui.add_space(10.0);
    let mut cancel = false;
    ui.horizontal(|ui| {
        let label = match form.mode {
            Mode::Set => t!("Turn on"),
            Mode::Change => t!("Save"),
            Mode::TurnOff => t!("Turn off"),
        };
        if widgets::primary_button(ui, label, !working).clicked() {
            submit = true;
        }
        ui.add_space(8.0);
        if widgets::button(ui, t!("Cancel")).clicked() {
            cancel = true;
        }
        if working {
            ui.add_space(8.0);
            ui.spinner();
        }
    });
    if cancel {
        app.settings_view.lock.form = None;
        return;
    }
    if !submit || working {
        return;
    }
    form.error = None;
    if form.mode != Mode::TurnOff
        && let Some(refused) = app_lock::refuse(&form.password, &form.again)
    {
        form.error = Some(refused.to_owned());
        return;
    }
    if form.mode != Mode::Set && form.current.is_empty() {
        form.error = Some(t!("Type your current password.").to_owned());
        return;
    }
    let current = crate::settings::with(|s| s.lock.clone());
    let attempt = std::mem::take(&mut form.current);
    let new = std::mem::take(&mut form.password);
    form.again.clear();
    let after = match (&current, form.mode) {
        (Some(current), Mode::Change) => current.after_minutes,
        _ => form.after,
    };
    form.job = match form.mode {
        Mode::Set => Job::start(move || Answer::Hashed(Password::new(&new, after))),
        Mode::Change => Job::start(move || {
            let matches = current.is_some_and(|c| c.matches(&attempt));
            Answer::Hashed(if matches {
                Password::new(&new, after)
            } else {
                None
            })
        }),
        Mode::TurnOff => {
            Job::start(move || Answer::Checked(current.is_some_and(|c| c.matches(&attempt))))
        }
    };
}

/// The whole window while locked: the lock, a password field and the way out (logging out).
pub fn screen(app: &mut App, ui: &mut Ui) {
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, theme::CHAT);
    let checking = app.lock.checking();
    let wait = app.lock.wait_left();
    let width = 320.0_f32.min(full.width() - 40.0);
    let top = full.center().y - 150.0;
    ui.painter().text(
        pos2(full.center().x, top),
        Align2::CENTER_CENTER,
        glyph::LOCK,
        theme::icon(44.0),
        theme::FAINT,
    );
    ui.painter().text(
        pos2(full.center().x, top + 58.0),
        Align2::CENTER_CENTER,
        t!("Chigosapp is locked"),
        FontId::proportional(24.0),
        theme::BRIGHT,
    );
    ui.painter().text(
        pos2(full.center().x, top + 92.0),
        Align2::CENTER_CENTER,
        t!("Enter your password to unlock."),
        FontId::proportional(14.0),
        theme::MUTED,
    );
    let area = egui::Rect::from_min_size(
        pos2(full.center().x - width / 2.0, top + 118.0),
        vec2(width, 200.0),
    );
    let mut unlock = false;
    let mut log_out = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.vertical_centered(|ui| {
            let id = egui::Id::unique("app-lock-password");
            let response = ui.add_enabled(
                !checking && wait.is_none(),
                TextEdit::singleline(&mut app.lock.attempt)
                    .id(id)
                    .password(true)
                    .hint_text(t!("Password"))
                    .desired_width(width)
                    .margin(vec2(12.0, 9.0)),
            );
            if ui.memory(|m| m.focused().is_none()) && !checking {
                response.request_focus();
            }
            unlock |= response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.add_space(10.0);
            let line = if let Some(seconds) = wait {
                ui.ctx().request_repaint_after(Duration::from_millis(250));
                Some((
                    t!(
                        "Too many tries. Try again in {seconds} seconds.",
                        seconds = seconds
                    ),
                    theme::YELLOW,
                ))
            } else {
                app.lock.error.clone().map(|error| (error, theme::RED))
            };
            if let Some((text, color)) = line {
                ui.label(RichText::new(text).size(13.0).color(color));
                ui.add_space(8.0);
            }
            ui.horizontal(|ui| {
                let button_width = 120.0;
                ui.add_space((width - button_width) / 2.0);
                let button =
                    egui::Button::new(RichText::new(t!("Unlock")).size(14.0).color(theme::CHAT))
                        .fill(theme::ACCENT)
                        .corner_radius(16.0)
                        .min_size(vec2(button_width, 34.0));
                unlock |= ui
                    .add_enabled(!checking && wait.is_none(), button)
                    .clicked();
                if checking {
                    ui.add_space(8.0);
                    ui.spinner();
                }
            });
            ui.add_space(24.0);
            let forgot = ui
                .add(
                    egui::Label::new(
                        RichText::new(t!("Forgot your password? Log out"))
                            .size(13.0)
                            .color(theme::LINK),
                    )
                    .sense(egui::Sense::click()),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            log_out = forgot.clicked();
        });
    });
    ui.painter().text(
        pos2(full.center().x, full.bottom() - 36.0),
        Align2::CENTER_CENTER,
        t!("🔒 Your personal messages are end-to-end encrypted"),
        FontId::proportional(12.5),
        theme::FAINT,
    );
    if unlock {
        app.lock.try_unlock();
    }
    if log_out {
        app.confirm_logout = true;
    }
}
