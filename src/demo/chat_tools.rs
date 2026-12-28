//! Demo data and scenes for the chat list's tools: new chat, groups, communities and contacts,
//! select mode, the archived chats, the Communities section and the empty right side.

use crate::app::{App, Section};
use crate::db::{ChatMeta, Db, Stored};
use crate::model::Status;
use crate::paths;
use crate::session::Subgroup;
use crate::ui::rail;

use super::{DEVS, DEVS_GENERAL, JUAN, ME, NICO, VIAJE, mention};

/// The scenes this module draws.
pub const SCENES: [&str; 18] = [
    "new-chat",
    "new-chat-dial",
    "new-contact",
    "new-group",
    "new-group-details",
    "new-community",
    "new-community-groups",
    "chats-menu",
    "lists-menu",
    "select",
    "select-delete",
    "archived",
    "communities",
    "community-groups",
    "community-rows",
    "search-me",
    "home",
    "send-document",
];

/// Someone mentions us in the community's general group, still unread, so the Communities
/// section shows its "@" mark.
pub fn fill(db: &Db) {
    let now = paths::now_secs();
    let message = mention(
        "@5491100000000 ¿te sumás a la meetup? Llevo stickers 🦀",
        &[ME],
    );
    let written = db.write(|b| {
        b.insert_message(&Stored {
            chat: DEVS_GENERAL,
            id: "DEMOTOOLS1",
            sender: NICO,
            push_name: None,
            from_me: false,
            ts: now - 9 * 60,
            status: Status::None,
            raw: Some(&message),
            notice: None,
        })?;
        b.upsert_chat(&ChatMeta {
            id: DEVS_GENERAL.to_owned(),
            name: None,
            last_ts: 0,
            unread: 2,
            pinned: false,
            archived: false,
            muted_until: 0,
            locked: false,
        })
    });
    if let Err(error) = written {
        paths::debug_log(&format!("demo: chat tools: {error:#}"));
    }
}

/// Sets up `scene`, one of [`SCENES`].
pub fn enter(app: &mut App, ctx: &egui::Context, scene: &str) {
    match scene {
        "chats-menu" | "lists-menu" => {
            app.close_chat(ctx);
            app.tools.demo_menu = Some(if scene == "chats-menu" {
                "chats"
            } else {
                "lists"
            });
        }
        "select" | "select-delete" => crate::ui::select::demo(app, scene),
        "archived" => {
            // Archived on this screen only, so the other scenes keep their chats.
            for chat in app.chats.iter_mut() {
                if chat.id == VIAJE || chat.id == JUAN {
                    chat.archived = true;
                }
            }
            app.close_chat(ctx);
            rail::go(app, Section::Archived);
        }
        "communities" => {
            app.close_chat(ctx);
            rail::go(app, Section::Communities);
        }
        "community-groups" => {
            app.close_chat(ctx);
            rail::go(app, Section::Communities);
            crate::ui::communities::demo_subgroups(app, DEVS, subgroups());
            crate::ui::communities::open_groups(app, DEVS.to_owned());
        }
        "community-rows" => {
            // Searching lists a community's groups out of their folder, each with the
            // community's name and picture.
            app.close_chat(ctx);
            app.search = "devs".to_owned();
        }
        "search-me" => {
            // "yo" finds your own chat, never written to, to send yourself messages.
            app.close_chat(ctx);
            app.search = "yo".to_owned();
        }
        "home" | "send-document" => crate::ui::start::demo(app, ctx, scene),
        _ => crate::ui::new_chat::demo(app, ctx, scene),
    }
}

/// Made-up groups of the community, some joined and some not.
fn subgroups() -> Vec<Subgroup> {
    vec![
        Subgroup {
            jid: "120363000000000014@g.us".to_owned(),
            name: "Devs del Norte - Rust 🦀".to_owned(),
            members: Some(48),
            announcements: false,
        },
        Subgroup {
            jid: "120363000000000015@g.us".to_owned(),
            name: "Devs del Norte - Diseño".to_owned(),
            members: Some(21),
            announcements: false,
        },
        Subgroup {
            jid: "120363000000000016@g.us".to_owned(),
            name: "Devs del Norte - Juegos".to_owned(),
            members: Some(1),
            announcements: false,
        },
    ]
}
