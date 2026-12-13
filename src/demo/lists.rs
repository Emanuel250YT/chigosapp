//! Made-up favorites, chat lists and pinned messages for the demo: two lists ("Work" and
//! "Family"), four favorites, and two pins in the football group.

use crate::db::Db;
use crate::lists::ChatList;
use crate::model::Body;
use crate::paths;
use crate::pins::PinChange;

use super::{ANA, DEVS_JOBS, FUTBOL, LEO, MAMA, NICO, SOFI, TRABAJO, VIAJE};

pub fn fill(db: &Db) {
    let lists = db.write(|b| {
        b.upsert_list(&ChatList::custom("1", "Work", Some(0)))?;
        b.upsert_list(&ChatList::custom("2", "Family", Some(1)))?;
        for chat in [TRABAJO, NICO, DEVS_JOBS] {
            b.set_list_member("1", chat, chat, true)?;
        }
        for chat in [MAMA, SOFI] {
            b.set_list_member("2", chat, chat, true)?;
        }
        let favorites: Vec<(String, String)> = [ANA, MAMA, FUTBOL, VIAJE]
            .iter()
            .map(|chat| (chat.to_string(), chat.to_string()))
            .collect();
        b.set_favorites(&favorites)
    });
    if let Err(error) = lists {
        paths::debug_log(&format!("demo: lists: {error:#}"));
    }

    // The field booking and the time poll, pinned by the people who sent them.
    let now = paths::now_secs();
    let messages = db.messages(FUTBOL, None, 60).unwrap_or_default();
    let booking = messages
        .iter()
        .find(|m| matches!(&m.body, Body::Text(text) if text.starts_with("Reservé")));
    let poll = messages
        .iter()
        .find(|m| matches!(m.body, Body::Poll { .. }));
    let pins = db.write(|b| {
        for (message, pinner, minutes_ago, days) in [(poll, LEO, 280, 1), (booking, NICO, 38, 7)] {
            let Some(message) = message else {
                continue;
            };
            let at = now - minutes_ago * 60;
            b.apply_pin(
                FUTBOL,
                pinner,
                &PinChange {
                    target: message.id.clone(),
                    pinned: true,
                    at_ms: at * 1000,
                    expires: at + days * 24 * 3600,
                },
            )?;
        }
        Ok(())
    });
    if let Err(error) = pins {
        paths::debug_log(&format!("demo: pins: {error:#}"));
    }
}
