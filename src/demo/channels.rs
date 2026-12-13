//! Made-up channels for the demo: three followed (one with unread updates, one muted), one of
//! our own, and suggestions and directory results to follow. Their updates are a photo, texts,
//! a video and a poll, with reaction counts and poll tallies.

use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Section};
use crate::channels::{Channel, Loading, Role, option_hash};
use crate::db::{Db, Stored};
use crate::model::Status;
use crate::paths;

use super::{photo, poll, text, video};

pub const NEWS: &str = "120363000000000100@newsletter";
const FOOD: &str = "120363000000000101@newsletter";
const SPACE: &str = "120363000000000102@newsletter";
pub const OWN: &str = "120363000000000103@newsletter";
/// A suggestion that has updates stored, for the preview scene.
pub const SUGGESTED: &str = "120363000000000110@newsletter";

fn channel(jid: &str, name: &str, followers: u64, verified: bool) -> Channel {
    Channel {
        jid: jid.to_owned(),
        name: name.to_owned(),
        followers,
        verified,
        invite: Some(format!("0029Va{}DemoChannelLink", &jid[15..18])),
        ..Default::default()
    }
}

fn followed() -> Vec<Channel> {
    vec![
        Channel {
            description: Some(
                "Las noticias del día, resumidas cada mañana y cada tarde. Sin vueltas.".to_owned(),
            ),
            role: Role::Follower,
            created: Some(1_690_000_000),
            ..channel(NEWS, "Diario Horizonte", 2_340_000, true)
        },
        Channel {
            description: Some("Recetas ricas que salen en diez minutos.".to_owned()),
            role: Role::Follower,
            ..channel(FOOD, "Cocina en 10 minutos", 110_400, false)
        },
        Channel {
            description: Some("Lo que se ve en el cielo esta semana.".to_owned()),
            role: Role::Follower,
            muted: true,
            ..channel(SPACE, "Astronomía para todos", 48_200, false)
        },
        Channel {
            description: Some(
                "Rutas, fotos y puntos de encuentro para caminatas tranquilas.".to_owned(),
            ),
            role: Role::Owner,
            created: Some(1_720_000_000),
            ..channel(OWN, "Caminatas de fin de semana", 1_204, false)
        },
    ]
}

/// "Find channels to follow" in the left pane.
pub fn suggested() -> Vec<Channel> {
    vec![
        Channel {
            description: Some("Resultados, goles y la previa de cada fecha.".to_owned()),
            ..channel(SUGGESTED, "Fútbol Total", 1_230_000, true)
        },
        channel(
            "120363000000000111@newsletter",
            "Tecnología Hoy",
            870_500,
            true,
        ),
        channel(
            "120363000000000112@newsletter",
            "Viajes Low Cost",
            310_000,
            false,
        ),
        channel(
            "120363000000000113@newsletter",
            "Pelis y Series",
            95_300,
            false,
        ),
    ]
}

/// "Explore channels" results.
pub fn directory() -> Vec<Channel> {
    let mut list = suggested();
    list.extend([
        Channel {
            description: Some("Una foto de la ciudad por día.".to_owned()),
            ..channel(
                "120363000000000114@newsletter",
                "Fotografía Urbana",
                12_400,
                false,
            )
        },
        Channel {
            description: Some("Ejercicios cortos para hacer en casa.".to_owned()),
            ..channel(
                "120363000000000115@newsletter",
                "Entrená en Casa",
                402_000,
                true,
            )
        },
    ]);
    for channel in &mut list {
        if channel.description.is_none() {
            channel.description = Some("Novedades, ideas y recomendaciones.".to_owned());
        }
    }
    list
}

pub fn fill(db: &Db) {
    let now = paths::now_secs();
    let minutes = |m: i64| now - m * 60;
    let mut n = 0;
    let result = db.write(|b| {
        b.set_followed_channels(&followed())?;
        for channel in directory() {
            b.upsert_channel(&channel, None)?;
        }
        let mut put = |chat: &str,
                       ts: i64,
                       message: wa::Message,
                       reactions: &[(&str, u64)],
                       votes: &[(&str, u64)]|
         -> anyhow::Result<()> {
            n += 1;
            let id = format!("CHAN{n:04}");
            let from_me = chat == OWN;
            b.insert_message(&Stored {
                chat,
                id: &id,
                sender: chat,
                push_name: None,
                from_me,
                ts,
                status: if from_me { Status::Sent } else { Status::None },
                raw: Some(&message),
                notice: None,
            })?;
            let reactions: Vec<(String, u64)> = reactions
                .iter()
                .map(|(e, c)| ((*e).to_owned(), *c))
                .collect();
            let votes: Vec<(String, u64)> = votes
                .iter()
                .map(|(o, c)| (option_hash(o), *c))
                .collect();
            b.set_channel_update(chat, &id, 1000 + n, Some((&reactions, &votes)))
        };
        put(
            NEWS,
            minutes(26 * 60),
            photo(Some(
                "🌅 Amanecer sobre el puerto: así arrancó el día en la costa.",
            )),
            &[("❤️", 12_400), ("👍", 3_100), ("😮", 420)],
            &[],
        )?;
        put(
            NEWS,
            minutes(9 * 60),
            text(
                "📰 *Resumen de la tarde*\n\n• El tren rápido suma dos frecuencias desde el lunes.\n• Vuelve la feria del libro con entrada libre.\n• Pronóstico: fin de semana soleado, 24 °C de máxima.",
            ),
            &[("👍", 8_900), ("❤️", 1_200), ("🙏", 310)],
            &[],
        )?;
        put(
            NEWS,
            minutes(95),
            poll(
                "¿Cómo vas a ir al trabajo mañana?",
                &["En tren", "En bici", "Desde casa"],
            ),
            &[("😂", 640), ("👍", 410)],
            &[("En tren", 5_210), ("En bici", 1_870), ("Desde casa", 3_400)],
        )?;
        put(
            NEWS,
            minutes(14),
            video(
                48,
                false,
                Some("🚁 El nuevo puente peatonal, visto desde el aire."),
            ),
            &[("😮", 2_300), ("❤️", 1_900), ("👍", 760)],
            &[],
        )?;
        put(
            FOOD,
            minutes(3 * 60),
            photo(Some(
                "🍝 Fideos con limón y albahaca. Diez minutos, una sola olla.",
            )),
            &[("😋", 4_100), ("❤️", 2_800)],
            &[],
        )?;
        put(
            SPACE,
            minutes(30 * 60),
            text("🔭 Esta noche Júpiter queda bien alto hacia el norte después de las 22 h."),
            &[("😮", 900)],
            &[],
        )?;
        put(
            OWN,
            minutes(2 * 24 * 60),
            text("¡Bienvenidos! Acá vamos a compartir las salidas de cada sábado. 🥾"),
            &[("👍", 85), ("❤️", 40)],
            &[],
        )?;
        put(
            OWN,
            minutes(5 * 60),
            photo(Some("Punto de encuentro: la entrada norte del parque, 8:30.")),
            &[("❤️", 120), ("🙏", 18)],
            &[],
        )?;
        put(
            SUGGESTED,
            minutes(40),
            text("⚽ Arranca la fecha: todos los horarios del fin de semana en un solo lugar."),
            &[("🔥", 15_200), ("👍", 4_300)],
            &[],
        )?;
        b.bump_unread(NEWS)?;
        b.bump_unread(NEWS)?;
        b.bump_unread(SPACE)
    });
    if let Err(error) = result {
        paths::debug_log(&format!("demo: channels: {error:#}"));
    }
}

/// `channels`: the section with nothing open; `channel`: a followed channel's updates;
/// `channel-info`: its info panel; `channel-admin`: our own channel, with the update box;
/// `channel-preview`: a suggested channel looked at before following; `channels-explore`:
/// the directory; `channel-create`: the creation form; `channels-menu`: the "+" menu;
/// `channel-unfollow`: the unfollow question.
pub fn enter(app: &mut App, ctx: &egui::Context, scene: &str) {
    app.close_chat(ctx);
    app.section = Section::Channels;
    app.channels.shown = true;
    app.reload_channels();
    app.channels.suggested = suggested();
    app.channels.suggested_loading = Loading::Done;
    match scene {
        "channel" | "channel-info" | "channel-admin" | "channel-preview" => {
            let jid = match scene {
                "channel-admin" => OWN,
                "channel-preview" => SUGGESTED,
                _ => NEWS,
            };
            app.open_channel(ctx, jid);
            if scene == "channel-info" {
                app.toggle_profile(ctx);
            }
        }
        "channels-explore" => {
            app.explore_channels(ctx, None);
            if let Some(explore) = &mut app.channels.explore {
                explore.results = directory();
                explore.loading = Loading::Done;
            }
        }
        "channel-create" => {
            app.create_channel_form(ctx);
            if let Some(form) = &mut app.channels.create {
                form.name = "Caminatas de fin de semana".to_owned();
                form.description =
                    "Rutas, fotos y puntos de encuentro para caminatas tranquilas.".to_owned();
            }
        }
        "channels-menu" => app.channels.menu = true,
        "channel-unfollow" => {
            app.channels.confirm_unfollow = app.channels.get(FOOD).cloned();
        }
        _ => {}
    }
}
