//! Made-up call history for the demo, and the Calls section's scenes: `calls` (the history and
//! "Calls and video calls"), `calls-start`, `calls-link`, `calls-dial`, `calls-schedule`,
//! `calls-info`, `calls-menu` and `calls-search`.

use crate::app::{App, Section};
use crate::calls::{
    Asked, CallRecord, DialForm, LinkForm, Outcome, Panel, ScheduleForm, StartForm,
};
use crate::db::Db;
use crate::paths;

use super::{ANA, CAMI, FUTBOL, JUAN, LEO, MAMA, NICO, SOFI, TRABAJO};

pub fn fill(db: &Db) {
    let now = paths::now_secs();
    let hours = |h: i64| now - h * 3600;
    // (chat, we placed it, video, outcome, when, seconds connected, a call link, seen)
    let calls = [
        (
            ANA,
            false,
            false,
            Outcome::Missed,
            now - 25 * 60,
            0,
            false,
            false,
        ),
        (
            LEO,
            true,
            true,
            Outcome::Answered,
            hours(2),
            754,
            false,
            true,
        ),
        (
            FUTBOL,
            false,
            false,
            Outcome::Answered,
            hours(5),
            1_930,
            false,
            true,
        ),
        (
            MAMA,
            false,
            false,
            Outcome::Missed,
            hours(26),
            0,
            false,
            false,
        ),
        (
            MAMA,
            false,
            false,
            Outcome::Missed,
            hours(26) - 300,
            0,
            false,
            true,
        ),
        (
            SOFI,
            true,
            false,
            Outcome::NoAnswer,
            hours(50),
            0,
            false,
            true,
        ),
        (
            JUAN,
            false,
            true,
            Outcome::Answered,
            hours(75),
            312,
            false,
            true,
        ),
        (
            CAMI,
            true,
            false,
            Outcome::Answered,
            hours(140),
            2_460,
            true,
            true,
        ),
        (
            NICO,
            false,
            false,
            Outcome::Declined,
            hours(170),
            0,
            false,
            true,
        ),
        (
            TRABAJO,
            true,
            true,
            Outcome::Answered,
            hours(220),
            3_120,
            false,
            true,
        ),
        (
            ANA,
            true,
            false,
            Outcome::Answered,
            hours(260),
            95,
            false,
            true,
        ),
    ];
    let filed = db.write(|b| {
        for (n, (chat, from_me, video, outcome, ts, duration, link, seen)) in
            calls.into_iter().enumerate()
        {
            b.put_call(&CallRecord {
                id: format!("DEMOCALL{n:02}"),
                chat: chat.to_owned(),
                from_me,
                video,
                outcome,
                ts,
                duration,
                link,
                synced: n % 2 == 0,
                seen,
            })?;
        }
        Ok(())
    });
    if let Err(error) = filed {
        paths::debug_log(&format!("demo: calls: {error:#}"));
    }
}

/// Opens the Calls section on `scene`'s panel, with no chat open.
pub fn enter(app: &mut App, ctx: &egui::Context, scene: &str) {
    app.close_chat(ctx);
    app.section = Section::Calls;
    app.calls.panel = match scene {
        "calls-start" => Panel::Start(StartForm {
            search: String::new(),
            chosen: vec![LEO.to_owned(), SOFI.to_owned()],
        }),
        "calls-link" => Panel::Link(LinkForm {
            video: true,
            link: Asked::Done("https://call.whatsapp.com/video/D3moL1nkCh1gosapp0".to_owned()),
            sharing: false,
            search: String::new(),
        }),
        "calls-dial" => {
            let digits = "5491155550123".to_owned();
            Panel::Dial(DialForm {
                typed: "+54 9 11 5555 0123".to_owned(),
                checked: Some((
                    digits.clone(),
                    Asked::Done(Some(format!("{digits}@s.whatsapp.net"))),
                )),
                call_after: None,
            })
        }
        "calls-schedule" => Panel::Schedule(ScheduleForm {
            chat: Some(TRABAJO.to_owned()),
            title: "Sprint review".to_owned(),
            day: 1,
            minutes: 17 * 60 + 30,
            time_typed: "17:30".to_owned(),
            video: true,
            ..Default::default()
        }),
        "calls-info" => Panel::Info(MAMA.to_owned()),
        _ => Panel::Home,
    };
    if scene == "calls-menu" {
        app.calls.demo_menu = Some("DEMOCALL01".to_owned());
    }
    if scene == "calls-search" {
        app.calls.search = "ju".to_owned();
    }
}
