//! Demo scenes for starred messages, the media of every chat and the status viewer's additions,
//! on the demo's made-up chats:
//! - `starred`: four messages of three chats starred, the "Starred messages" list open;
//! - `starred-chat`: Ana's starred messages only, as her info panel opens them;
//! - `gallery`, `gallery-docs`, `gallery-links`: the Media section on each tab;
//! - `gallery-select`: select mode with two photos picked;
//! - `gallery-forward`: the forward dialog for them, one chat picked;
//! - `gallery-search`: the media searched for "ana";
//! - `status-typing`: the status viewer with a reply typed;
//! - `status-menu`: the viewer's menu open;
//! - `status-video`: the viewer on Ana's video, with its sound button;
//! - `status-muted`: the status pane with Leo's updates muted.

use std::path::Path;

use crate::app::{App, Media, Section};
use crate::demo::{ANA, FUTBOL, LEO, TRABAJO};
use crate::gallery::Tab;
use crate::model::{Body, Message};

/// The scenes this file makes.
pub fn handles(scene: &str) -> bool {
    let status = matches!(
        scene,
        "status-typing" | "status-menu" | "status-video" | "status-muted"
    );
    status || scene.starts_with("starred") || scene.starts_with("gallery")
}

pub fn enter(app: &mut App, ctx: &egui::Context, scene: &str) {
    match scene {
        "starred" | "starred-chat" => {
            star_some(app);
            if scene == "starred" {
                app.open_starred();
            } else {
                app.open_starred_in(ANA);
            }
        }
        "status-typing" => {
            super::status::viewer(app);
            app.statuses.reply = "¡Qué lindo lugar! 😍".to_owned();
        }
        "status-menu" => {
            super::status::viewer(app);
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("demo-status-menu"), true));
        }
        "status-video" => status_video(app),
        "status-muted" => {
            super::status::pane(app);
            app.mute_status_updates(LEO, true);
        }
        _ => gallery(app, ctx, scene),
    }
}

/// Stars a text and a photo of Ana's, a message of the football group and a document of the
/// work chat, as if starred over time.
fn star_some(app: &mut App) {
    let mut picks: Vec<Message> = Vec::new();
    let mut take = |chat: &str, wanted: &dyn Fn(&Message) -> bool, count: usize| {
        let Ok(messages) = app.db.messages(chat, None, crate::app::PAGE) else {
            return;
        };
        picks.extend(messages.into_iter().rev().filter(wanted).take(count));
    };
    take(ANA, &|m| matches!(m.body, Body::Text(_)) && !m.from_me, 1);
    take(
        ANA,
        &|m| matches!(m.body, Body::Image { thumb: Some(_), .. }),
        1,
    );
    take(FUTBOL, &|m| matches!(m.body, Body::Text(_)), 1);
    take(TRABAJO, &|m| matches!(m.body, Body::Document { .. }), 1);
    let _ = app.db.write(|b| {
        for (n, m) in picks.iter().enumerate() {
            b.set_star(&m.chat, &m.id, true, 1_000 + n as i64)?;
        }
        Ok(())
    });
    app.starred.changed(None);
}

fn gallery(app: &mut App, ctx: &egui::Context, scene: &str) {
    super::old_media(app);
    crate::ui::rail::go(app, Section::Media);
    let gallery = app.gallery_state(ctx);
    gallery.tab = match scene {
        "gallery-docs" => Tab::Docs,
        "gallery-links" => Tab::Links,
        _ => Tab::Media,
    };
    if scene == "gallery-search" {
        gallery.typed = "ana".to_owned();
        gallery.query = crate::search::query("ana");
    }
    if matches!(scene, "gallery-select" | "gallery-forward") {
        let Ok((photos, _)) = app.db.gallery_page(
            crate::model::Shared::Media,
            &Default::default(),
            crate::db::Order::NewestFirst,
            None,
            2,
        ) else {
            return;
        };
        let gallery = app.gallery_state(ctx);
        gallery.selecting = true;
        for m in &photos {
            gallery.toggle_pick(m);
        }
        if scene == "gallery-forward" {
            let items = photos
                .iter()
                .map(|m| (m.chat.clone(), m.id.clone()))
                .collect();
            app.start_forward(items, true);
            if let Some(forwarding) = app.forwarding.as_mut() {
                forwarding.chosen = vec![FUTBOL.to_owned()];
            }
        }
    }
}

/// The viewer on Ana's video status, playing a short clip with sound.
fn status_video(app: &mut App) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join("chigosapp-demo").join("status");
    let path = dir.join("DEMOSTATUS03.mp4");
    let copied = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::copy(root.join("tests/fixtures/tone.mp4"), &path));
    if copied.is_ok() {
        app.statuses
            .media
            .insert("DEMOSTATUS03".to_owned(), Media::Ready(path));
    }
    app.playback.volume = 1.0;
    app.open_status_pane();
    app.open_status(ANA);
    if let Some(viewer) = app.statuses.viewer.as_mut()
        && let Some(index) = viewer.ids.iter().position(|id| id == "DEMOSTATUS03")
    {
        viewer.index = index;
        // Paused, so the short clip is still on screen when the screenshot is taken.
        viewer.paused = true;
    }
}
