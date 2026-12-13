//! Updates in the window: the version and what the updater is doing at the bottom of the profile
//! page, and a card over the chat list once a new version is ready, with "Restart to update".

use egui::{Align2, Frame, Margin, RichText, Sense, Stroke, Ui, vec2};

use crate::app::{App, Auth};
use crate::theme::{self, glyph};
use crate::update::{State, Updater};

const SIDE: i8 = 28;
const CARD_WIDTH: f32 = 340.0;

/// The profile page's "Chigosapp" block: version, update state and the matching button.
pub fn section(app: &mut App, ui: &mut Ui) {
    let width = ui.available_width();
    let y = ui.cursor().top();
    ui.painter().hline(
        ui.max_rect().left() + f32::from(SIDE)..=ui.max_rect().right() - f32::from(SIDE),
        y,
        Stroke::new(1.0, theme::LINE),
    );
    ui.add_space(18.0);
    let state = app.updater.as_ref().map(|updater| updater.state());
    let mut check = false;
    let mut restart = false;
    Frame::new()
        .inner_margin(Margin::symmetric(SIDE, 0))
        .show(ui, |ui| {
            ui.set_width(width - 2.0 * f32::from(SIDE));
            ui.label(RichText::new("Chigosapp").size(13.5).color(theme::ACCENT));
            ui.add_space(6.0);
            ui.label(
                RichText::new(t!("Version {version}", version = crate::update::current()))
                    .size(15.5)
                    .color(theme::BRIGHT),
            );
            ui.add_space(4.0);
            let line = match &state {
                None if app.demo => t!("Updates are off in the demo.").to_owned(),
                // Releases and their signatures are made for Windows only.
                None if !cfg!(windows) => t!(
                    "This version does not update itself: new versions are on the releases page."
                )
                .to_owned(),
                None => {
                    t!("This copy was built from source and does not update itself.").to_owned()
                }
                Some(State::Idle) => t!("Checks for updates every few hours.").to_owned(),
                Some(State::Checking) => t!("Checking for updates…").to_owned(),
                Some(State::UpToDate) => t!("Up to date.").to_owned(),
                Some(State::Downloading {
                    version,
                    done,
                    total,
                }) => match total {
                    Some(total) => t!(
                        "Downloading {version}… {percent}%",
                        version = version,
                        percent = (*done * 100 / (*total).max(1)).min(100)
                    ),
                    None => t!(
                        "Downloading {version}… {size}",
                        version = version,
                        size = format!("{:.1} MB", *done as f32 / 1_048_576.0)
                    ),
                },
                Some(State::Verifying(version)) => {
                    t!("Checking {version}'s signature…", version = version)
                }
                Some(State::Ready(version)) => {
                    t!(
                        "Version {version} is ready. It is installed when Chigosapp restarts.",
                        version = version
                    )
                }
                Some(State::Failed) => t!("Could not check for updates.").to_owned(),
            };
            ui.add(egui::Label::new(RichText::new(line).size(13.0).color(theme::MUTED)).wrap());
            if let Some(State::Downloading {
                done,
                total: Some(total),
                ..
            }) = &state
            {
                ui.add_space(8.0);
                let fraction = (*done as f32 / (*total).max(1) as f32).clamp(0.0, 1.0);
                progress_bar(ui, fraction);
            }
            match &state {
                Some(State::Ready(_)) => {
                    ui.add_space(12.0);
                    restart = ui.add(restart_button()).clicked();
                }
                Some(State::Idle | State::UpToDate | State::Failed) => {
                    ui.add_space(12.0);
                    let button = egui::Button::new(t!("Check for updates"))
                        .corner_radius(16.0)
                        .min_size(vec2(0.0, 32.0));
                    check = ui.add(button).clicked();
                }
                _ => {}
            }
        });
    ui.add_space(24.0);
    if check && let Some(updater) = &app.updater {
        updater.check_now();
    }
    if restart {
        restart_now(app, ui.ctx());
    }
}

/// The card at the bottom of the chat list once an update is ready. Its X hides it for that
/// version; the profile page keeps the button.
pub fn toast(app: &mut App, ctx: &egui::Context) {
    let Some(State::Ready(version)) = app.updater.as_ref().map(|updater| updater.state()) else {
        return;
    };
    // The profile page says the same at its bottom; the link screen has no chat list to sit on.
    if app.my_profile.is_some() || !matches!(app.auth, Auth::LoggedIn) {
        return;
    }
    let hidden = egui::Id::unique("update-card-hidden");
    if ctx.data(|data| data.get_temp::<String>(hidden)).as_deref() == Some(version.as_str()) {
        return;
    }
    // The chat list's width (`main_view`), less a margin on each side.
    let list = (ctx.content_rect().width() * 0.32).clamp(300.0, 420.0);
    let width = CARD_WIDTH.min(list - 24.0);
    let mut close = false;
    let mut restart = false;
    egui::Area::new(egui::Id::unique("update-card"))
        .order(egui::Order::Foreground)
        .anchor(Align2::LEFT_BOTTOM, vec2(12.0, -12.0))
        .show(ctx, |ui| {
            Frame::new()
                .fill(theme::BAR)
                .stroke(Stroke::new(1.0, theme::LINE))
                .corner_radius(12.0)
                .inner_margin(Margin::same(16))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.set_width(width - 32.0);
                    ui.spacing_mut().item_spacing = vec2(12.0, 2.0);
                    ui.horizontal(|ui| {
                        let (badge, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                        ui.painter().circle_filled(
                            badge.center(),
                            18.0,
                            theme::ACCENT.gamma_multiply(0.18),
                        );
                        ui.painter().text(
                            badge.center(),
                            Align2::CENTER_CENTER,
                            glyph::DOWNLOAD,
                            theme::icon(16.0),
                            theme::ACCENT,
                        );
                        ui.vertical(|ui| {
                            ui.set_width(width - 32.0 - 36.0 - 12.0 - 24.0 - 12.0);
                            ui.label(
                                RichText::new(t!("Update ready"))
                                    .font(theme::bold(15.0))
                                    .color(theme::BRIGHT),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(t!(
                                        "Chigosapp {version} is downloaded and checked.",
                                        version = version
                                    ))
                                    .size(13.0)
                                    .color(theme::MUTED),
                                )
                                .wrap(),
                            );
                        });
                        let (x, response) =
                            ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                        let response = response.on_hover_text(t!("Hide"));
                        let tint = if response.hovered() {
                            theme::BRIGHT
                        } else {
                            theme::FAINT
                        };
                        ui.painter().text(
                            x.center(),
                            Align2::CENTER_CENTER,
                            glyph::CLOSE,
                            theme::icon(11.0),
                            tint,
                        );
                        close = response.clicked();
                    });
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.add_space(36.0 + 12.0);
                        restart = ui.add(restart_button()).clicked();
                    });
                });
        });
    if close {
        ctx.data_mut(|data| data.insert_temp(hidden, version));
    }
    if restart {
        restart_now(app, ctx);
    }
}

fn restart_button() -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(t!("Restart to update"))
            .font(theme::bold(14.5))
            .color(theme::CHAT),
    )
    .fill(theme::ACCENT)
    .corner_radius(16.0)
    .min_size(vec2(0.0, 32.0))
    // A longer language wraps inside the card instead of running out of it.
    .wrap()
}

fn progress_bar(ui: &mut Ui, fraction: f32) {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    ui.painter().rect_filled(bar, 2.0, theme::SELECTED);
    let mut done = bar;
    done.set_width(bar.width() * fraction);
    ui.painter().rect_filled(done, 2.0, theme::ACCENT);
}

/// Quits for real (saving everything, as the tray's Quit does); the new version starts once
/// this copy has gone (`crate::update::finish`). The demo only shows the click.
fn restart_now(app: &mut App, ctx: &egui::Context) {
    if app.demo {
        app.notice = Some((
            t!("The demo does not restart.").to_owned(),
            std::time::Instant::now(),
        ));
        return;
    }
    crate::update::request_restart();
    app.quit(ctx);
}

/// Demo scenes: `update` shows the card over the chat list, `update-settings` the profile page
/// with an update ready, `update-downloading` the profile page while one downloads.
pub fn demo(app: &mut App, scene: &str) {
    let version = crate::update::next_minor();
    let state = match scene {
        "update-downloading" => State::Downloading {
            version,
            done: 9_437_184,
            total: Some(15_225_203),
        },
        _ => State::Ready(version),
    };
    app.updater = Some(Updater::fixed(state));
    if scene != "update" {
        app.open_my_profile();
    }
}
