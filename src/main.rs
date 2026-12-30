//! Chigosapp: a native WhatsApp client written in Rust.
//!
//! The window opens on the chats stored by the last run while the protocol client connects on a
//! background runtime, so the first frame already has content.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// First, so `t!` and the other text macros are there for every module after it.
#[macro_use]
mod i18n;
mod app;
mod app_lock;
mod badge;
mod business;
mod call;
mod calls;
mod channels;
mod clipboard;
mod convert;
mod copies;
mod db;
mod demo;
mod docview;
mod edits;
mod emoji;
mod gallery;
mod images;
mod instance;
mod lists;
mod locate;
mod markup;
mod memory;
mod mentions;
mod model;
mod notify;
mod paths;
mod pins;
mod playback;
mod profile;
mod reading;
mod roster;
mod search;
mod session;
mod settings;
mod share;
mod shortcuts;
mod starred;
mod status;
mod stickers;
mod system_fonts;
mod theme;
mod thumbs;
mod tray;
mod ui;
mod update;
mod video;
mod view_once;
mod voice_note;
mod watchdog;

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use whatsapp_rust::prelude::*;

use crate::app::App;
use crate::db::Db;

/// Counts the Rust heap for the memory line in `debug.log` (crate::memory).
#[global_allocator]
static HEAP: crate::memory::Counting = crate::memory::Counting;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let demo = args.iter().any(|a| a == "--demo");
    let demo_login = args.iter().any(|a| a == "--demo-login");
    if demo || demo_login {
        paths::log_to_temp();
    }
    // Found, and private, before anything is written into it: it will hold the linked device's
    // keys. Without a safe place for them, not starting at all is the safe choice.
    #[cfg(unix)]
    if let Err(error) = paths::prepare_data_dir(demo || demo_login) {
        eprintln!("Chigosapp cannot start: {error:#}");
        std::process::exit(1);
    }
    i18n::start();
    // Release builds have no console: a panic would close the window without a trace.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        paths::debug_log(&format!("panic: {info}"));
        default_hook(info);
    }));
    paths::install_logger();
    // `--apply-update` (the update helper) and `--sign-release` (the release workflow).
    if let Some(code) = update::cli(&args) {
        std::process::exit(code);
    }

    // One copy at a time (crate::instance). Screenshots and the QR probe run beside the app;
    // the demo has a scope of its own.
    let scope = if demo || demo_login {
        "Chigosapp-demo"
    } else {
        "Chigosapp"
    };
    if args.iter().any(|a| a == "--quit") {
        let gone = instance::quit_running(scope);
        std::process::exit(if gone { 0 } else { 1 });
    }
    let screenshot_run = args.iter().any(|a| a == "--screenshot");
    let background = !screenshot_run && !args.iter().any(|a| a == "--probe-qr");
    // Started with Windows (Settings > General): straight to the notification area.
    let hidden = background && args.iter().any(|a| a == "--hidden");
    let _instance = if background {
        match instance::claim(scope) {
            instance::Claim::First(guard) => Some(guard),
            instance::Claim::Shown => {
                paths::debug_log("instance: already running; brought its window back");
                return Ok(());
            }
            instance::Claim::Busy => {
                paths::debug_log("instance: already running and not answering");
                return Ok(());
            }
        }
    } else {
        None
    };
    // An update an earlier run downloaded but never got to install goes in place first.
    if _instance.is_some() && !demo && !demo_login && update::apply_on_start(&args) {
        return Ok(());
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("chigosapp-net")
        .enable_all()
        .build()
        .expect("tokio runtime");

    if args.iter().any(|a| a == "--probe-qr") {
        match runtime.block_on(probe_qr()) {
            Ok(()) => return Ok(()),
            Err(error) => {
                eprintln!("qr probe failed: {error:#}");
                std::process::exit(1);
            }
        }
    }

    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(std::path::PathBuf::from);
    let repaint: session::Repaint = Arc::new(OnceLock::new());
    let updater = (background && !demo && !demo_login)
        .then(|| update::Updater::start(repaint.clone()))
        .flatten();

    let (db, commands, events, session) = if demo || demo_login {
        let db = Arc::new(Db::memory().expect("in-memory store"));
        if demo {
            demo::fill(&db);
        }
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, events) = std::sync::mpsc::channel();
        (db, commands, events, None)
    } else {
        let path = session::store_path();
        let writer = match Db::open(&path) {
            Ok(db) => Arc::new(db),
            Err(error) => {
                paths::debug_log(&format!("store: {error:#}"));
                eprintln!("could not open {}: {error:#}", path.display());
                std::process::exit(1);
            }
        };
        // A second connection for the window: reads never wait behind a long history write.
        let reader = Arc::new(Db::open(&path).expect("message store"));
        clipboard::forget_old_pastes();
        let (commands, events, task) = session::start(runtime.handle(), writer, repaint.clone());
        (reader, commands, events, Some(task))
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Chigosapp")
            .with_app_id("chigosapp")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([860.0, 540.0])
            .with_icon(icon())
            .with_active(screenshot.is_none() && !args.iter().any(|a| a == "--no-focus"))
            .with_visible(!hidden),
        centered: true,
        // Ctrl+V pastes files and pictures too: crate::clipboard reads the keys itself.
        clipboard_shortcuts: false,
        ..Default::default()
    };
    let result = eframe::run_native(
        "Chigosapp",
        options,
        Box::new(move |cc| {
            let _ = repaint.set(cc.egui_ctx.clone());
            theme::install(&cc.egui_ctx);
            crate::images::install(&cc.egui_ctx);
            let mut app = App::new(commands, events, db);
            app.updater = updater;
            if demo {
                let chat = args
                    .iter()
                    .position(|a| a == "--demo-chat")
                    .and_then(|i| args.get(i + 1))
                    .map(String::as_str);
                demo::enter(&mut app, &cc.egui_ctx, chat);
                if let Some(i) = args.iter().position(|a| a == "--demo-viewer") {
                    let kind = args.get(i + 1).map(String::as_str);
                    demo::open_viewer(&mut app, kind);
                }
            } else if demo_login {
                app.demo = true;
                // `--demo-login splash` is the start-up screen, `waiting` the link screen before
                // its code comes, `phone` linking by phone number with its code shown, `language`
                // the language menu open.
                let stage = args
                    .iter()
                    .position(|a| a == "--demo-login")
                    .and_then(|i| args.get(i + 1))
                    .map(String::as_str);
                match stage {
                    Some("splash") => {}
                    Some("waiting") => app.auth = app::Auth::LoggedOut,
                    Some("language") => {
                        app.auth = app::Auth::LoggedOut;
                        app.qr = Some(demo::QR.to_owned());
                        cc.egui_ctx.data_mut(|d| {
                            d.insert_temp(egui::Id::unique("demo-language-open"), true)
                        });
                    }
                    Some("phone") => {
                        app.auth = app::Auth::LoggedOut;
                        app.link_mode = app::LinkMode::Phone;
                        app.phone_input = "+54 9 11 5555 0123".to_owned();
                        app.pair_code = Some("K7PQ2XWD".to_owned());
                    }
                    _ => {
                        app.auth = app::Auth::LoggedOut;
                        app.qr = Some(demo::QR.to_owned());
                    }
                }
            } else if !session::session_path().exists() {
                // Nothing linked: the link screen at once, its code comes within a second or two.
                app.auth = app::Auth::LoggedOut;
            }
            app.screenshot = screenshot;
            app.no_focus = args.iter().any(|a| a == "--no-focus");
            if background {
                let (signals, receiver) = std::sync::mpsc::channel();
                // A Wayland window can neither hide nor come back from minimized by itself, so
                // the icon could never bring it back: there closing the window quits.
                if !on_wayland(cc) {
                    app.tray = tray::Tray::new(&cc.egui_ctx, signals.clone());
                }
                let window = window_handle(cc);
                app.badge = window.and_then(badge::Badge::new);
                if let Some(window) = window {
                    watchdog::start(window, app.db.clone());
                }
                instance::listen(scope, cc.egui_ctx.clone(), signals);
                app.signals = Some(receiver);
            }
            // Without the notification area's icon a hidden window could never come back.
            if hidden && app.tray.is_none() {
                cc.egui_ctx
                    .send_viewport_cmd(egui::ViewportCommand::Visible(true));
            } else {
                app.hidden = hidden;
            }
            Ok(Box::new(app))
        }),
    );
    // The window asked the session to stop (or dropped its sender); let it flush its keys.
    if let Some(task) = session {
        let _ =
            runtime.block_on(async { tokio::time::timeout(Duration::from_secs(8), task).await });
    }
    runtime.shutdown_timeout(Duration::from_secs(2));
    // Only now may another copy start: the session's keys and the stores are saved.
    drop(_instance);
    // A verified update replaces this executable now that everything is saved.
    update::finish();
    result
}

/// Opens a throwaway session and waits for WhatsApp's first pairing QR: proves the transport,
/// the Noise handshake and the store work on this machine without linking anything.
async fn probe_qr() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("chigosapp-probe-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let db = dir.join("probe.db");
    let store = SqliteStore::open(db.to_string_lossy().as_ref()).await?;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let tx = Arc::new(tx);
    let bot = Bot::builder()
        .with_backend(store)
        .skip_history_sync()
        .on_qr_code(move |code, _timeout| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(code);
            }
        })
        .build()
        .await?;
    let handle = bot.spawn();
    let result = tokio::time::timeout(Duration::from_secs(30), rx.recv()).await;
    handle.abort();
    let _ = std::fs::remove_dir_all(&dir);
    match result {
        Ok(Some(code)) => {
            println!("qr ok: {} chars", code.len());
            Ok(())
        }
        _ => anyhow::bail!("no QR code within 30 s"),
    }
}

/// The main window's native handle (an HWND on Windows, its NSView on macOS), for its taskbar
/// button or Dock icon.
fn window_handle(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        RawWindowHandle::AppKit(handle) => Some(handle.ns_view.as_ptr() as isize),
        _ => None,
    }
}

/// Whether the window is a Wayland one (not X11, also not through XWayland).
fn on_wayland(cc: &eframe::CreationContext<'_>) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    cc.window_handle()
        .is_ok_and(|handle| matches!(handle.as_raw(), RawWindowHandle::Wayland(_)))
}

/// The window and taskbar icon, decoded from the PNG built into the executable.
pub fn icon() -> egui::IconData {
    let png = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));
    match image::load_from_memory(png) {
        Ok(image) => {
            let image = image.into_rgba8();
            egui::IconData {
                width: image.width(),
                height: image.height(),
                rgba: image.into_raw(),
            }
        }
        Err(_) => egui::IconData::default(),
    }
}
