//! `--demo`: made-up chats in an in-memory store, for screenshots and UI work without an account.

use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Auth, Connection, Media};
use crate::db::{ChatMeta, Db, Stored};
use crate::model::{Body, Status};
use crate::paths;
use crate::session::Activity;

pub const ME: &str = "5491100000000@s.whatsapp.net";
/// A QR payload shaped like WhatsApp's, for the link screen in screenshots.
pub const QR: &str =
    "2@Chigosapp/demo,not-a-real-session,MDEyMzQ1Njc4OWFiY2RlZg==,ZmVkY2JhOTg3NjU0MzIxMA==,1";

const ANA: &str = "5491111111111@s.whatsapp.net";
const LEO: &str = "5491122222222@s.whatsapp.net";
const MAMA: &str = "5491133333333@s.whatsapp.net";
const SOFI: &str = "5491144444444@s.whatsapp.net";
const NICO: &str = "5491155555555@s.whatsapp.net";
const JUAN: &str = "5491166666666@s.whatsapp.net";
const FUTBOL: &str = "120363000000000001@g.us";
const TRABAJO: &str = "120363000000000002@g.us";
const VIAJE: &str = "120363000000000003@g.us";

fn text(body: &str) -> wa::Message {
    wa::Message::text(body)
}

fn reply(body: &str, quoted_id: &str, quoted_sender: &str, quoted_text: &str) -> wa::Message {
    let mut context = wa::ContextInfo::default();
    context.stanza_id = Some(quoted_id.to_owned());
    context.participant = Some(quoted_sender.to_owned());
    context.quoted_message = MessageField::some(text(quoted_text));
    wa::Message::text_with_context(body, context)
}

fn mention(body: &str, people: &[&str]) -> wa::Message {
    let mut context = wa::ContextInfo::default();
    context.mentioned_jid = people.iter().map(|p| (*p).to_owned()).collect();
    wa::Message::text_with_context(body, context)
}

fn photo(caption: Option<&str>) -> wa::Message {
    let mut message = wa::Message::default();
    message.image_message = MessageField::some({
        let mut image = wa::message::ImageMessage::default();
        image.caption = caption.map(str::to_owned);
        image.width = Some(1600);
        image.height = Some(1200);
        image.jpeg_thumbnail = Some(sunset());
        image
    });
    message
}

fn voice(seconds: u32) -> wa::Message {
    let mut message = wa::Message::default();
    message.audio_message = MessageField::some({
        let mut audio = wa::message::AudioMessage::default();
        audio.seconds = Some(seconds);
        audio.ptt = Some(true);
        audio
    });
    message
}

fn document(name: &str, size: u64) -> wa::Message {
    let mut message = wa::Message::default();
    message.document_message = MessageField::some({
        let mut doc = wa::message::DocumentMessage::default();
        doc.file_name = Some(name.to_owned());
        doc.file_length = Some(size);
        doc
    });
    message
}

fn poll(question: &str, options: &[&str]) -> wa::Message {
    let mut message = wa::Message::default();
    message.poll_creation_message = MessageField::some({
        let mut poll = wa::message::PollCreationMessage::default();
        poll.name = Some(question.to_owned());
        poll.options = options
            .iter()
            .map(|o| {
                let mut option = wa::message::poll_creation_message::Option::default();
                option.option_name = Some((*o).to_owned());
                option
            })
            .collect();
        poll
    });
    message
}

/// A small warm gradient, standing in for a photo's thumbnail.
fn sunset() -> Vec<u8> {
    let (w, h) = (160u32, 120u32);
    let image = image::RgbImage::from_fn(w, h, |x, y| {
        let t = y as f32 / h as f32;
        let sun = ((x as f32 - 100.0).powi(2) + (y as f32 - 70.0).powi(2)).sqrt() < 16.0;
        if sun {
            return image::Rgb([255, 226, 150]);
        }
        if y > 84 {
            let wave = ((x as f32 / 6.0).sin() * 2.0) as i32;
            let shade = 40 + (y as i32 - 84 + wave).clamp(0, 30) as u8;
            return image::Rgb([shade / 2, shade + 20, shade + 50]);
        }
        let r = (250.0 - t * 90.0) as u8;
        let g = (150.0 - t * 70.0) as u8;
        let b = (90.0 + t * 80.0) as u8;
        image::Rgb([r, g, b])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(&image);
    out.into_inner()
}

pub fn fill(db: &Db) {
    let now = paths::now_secs();
    let minutes = |m: i64| now - m * 60;
    let mut n = 0;
    let _ = db.write(|b| {
        let mut put = |chat: &str,
                       sender: &str,
                       ts: i64,
                       message: wa::Message,
                       status: Status|
         -> anyhow::Result<String> {
            n += 1;
            let id = format!("DEMO{n:04}");
            let from_me = sender == ME;
            b.insert_message(&Stored {
                chat,
                id: &id,
                sender,
                push_name: None,
                from_me,
                ts,
                status: if from_me { status } else { Status::None },
                raw: Some(&message),
                notice: None,
            })?;
            Ok(id)
        };
        for (jid, name) in [
            (ANA, "Ana Pérez"),
            (LEO, "Leo"),
            (MAMA, "Mamá"),
            (SOFI, "Sofi"),
            (NICO, "Nico Gómez"),
            (JUAN, "Juan"),
        ] {
            b.set_saved_name(jid, name)?;
        }
        b.set_chat_name(FUTBOL, "Fútbol de los jueves")?;
        b.set_chat_name(TRABAJO, "Equipo de producto")?;
        b.set_chat_name(VIAJE, "Viaje a la costa 🏖️")?;

        // Ana: the chat that is open in screenshots.
        put(
            ANA,
            ANA,
            minutes(26 * 60),
            text("¿Llegaste bien?"),
            Status::Read,
        )?;
        put(
            ANA,
            ME,
            minutes(26 * 60 - 3),
            text("Sí! Todo bien, mañana te paso las fotos"),
            Status::Read,
        )?;
        put(
            ANA,
            ANA,
            minutes(95),
            text("Che, ¿al final vamos el sábado?"),
            Status::Read,
        )?;
        let plan = put(
            ANA,
            ME,
            minutes(93),
            text("Dale, yo llevo las bebidas 🥤"),
            Status::Read,
        )?;
        put(
            ANA,
            ME,
            minutes(92),
            photo(Some("La vista desde el balcón 😍")),
            Status::Read,
        )?;
        let wow = put(
            ANA,
            ANA,
            minutes(80),
            text("Qué *lindo* atardecer!! Mandame la ubicación"),
            Status::Read,
        )?;
        b.set_reaction(ANA, &wow, ME, "❤️")?;
        put(
            ANA,
            ANA,
            minutes(79),
            reply(
                "Perfecto, yo llevo algo para picar",
                &plan,
                ME,
                "Dale, yo llevo las bebidas 🥤",
            ),
            Status::Read,
        )?;
        put(
            ANA,
            ME,
            minutes(12),
            text("Te dejo el link: https://maps.example.com/costa"),
            Status::Read,
        )?;
        put(
            ANA,
            ME,
            minutes(3),
            text("Salimos a las 10, ¿te parece?"),
            Status::Delivered,
        )?;

        // Fútbol group.
        put(
            FUTBOL,
            NICO,
            minutes(300),
            text("Gente, ¿quiénes juegan este jueves?"),
            Status::None,
        )?;
        put(FUTBOL, JUAN, minutes(290), text("Yo voy ⚽"), Status::None)?;
        put(
            FUTBOL,
            LEO,
            minutes(285),
            poll("¿A qué hora?", &["20:00", "21:00", "22:00"]),
            Status::None,
        )?;
        put(
            FUTBOL,
            ME,
            minutes(280),
            text("Cuenten conmigo"),
            Status::Read,
        )?;
        let cancha = put(
            FUTBOL,
            NICO,
            minutes(40),
            text("Reservé la cancha 3, son $6.000 cada uno"),
            Status::None,
        )?;
        b.set_reaction(FUTBOL, &cancha, JUAN, "👍")?;
        b.set_reaction(FUTBOL, &cancha, LEO, "👍")?;
        b.set_reaction(FUTBOL, &cancha, ME, "🙏")?;
        put(
            FUTBOL,
            JUAN,
            minutes(9),
            mention("@5491122222222 ¿traés los conos?", &[LEO]),
            Status::None,
        )?;
        put(
            FUTBOL,
            JUAN,
            minutes(8),
            text("Llevo la pelota nueva"),
            Status::None,
        )?;

        put(MAMA, MAMA, minutes(60 * 30), voice(47), Status::None)?;
        put(
            MAMA,
            ME,
            minutes(60 * 29),
            text("Ahí te llamo ma 😘"),
            Status::Read,
        )?;
        put(
            LEO,
            LEO,
            minutes(18),
            text("¿Me pasás el apunte de ayer?"),
            Status::None,
        )?;
        put(
            SOFI,
            ME,
            minutes(60 * 50),
            text("Gracias por todo!!"),
            Status::Read,
        )?;
        put(
            SOFI,
            SOFI,
            minutes(60 * 49),
            text("De nada 🤗"),
            Status::None,
        )?;
        put(
            TRABAJO,
            JUAN,
            minutes(150),
            document("Roadmap Q1.pdf", 2_400_000),
            Status::None,
        )?;
        put(
            TRABAJO,
            NICO,
            minutes(140),
            text("Mañana lo revisamos en la daily"),
            Status::None,
        )?;
        put(
            VIAJE,
            SOFI,
            minutes(60 * 75),
            text("Ya saqué los pasajes ✈️"),
            Status::None,
        )?;
        put(
            NICO,
            NICO,
            minutes(60 * 24 * 4),
            text("Buenísimo, abrazo"),
            Status::None,
        )?;

        for (chat, unread, pinned, muted) in [
            (FUTBOL, 2, false, 0),
            (TRABAJO, 12, false, -1),
            (LEO, 1, false, 0),
            (MAMA, 0, true, 0),
        ] {
            let last_ts = 0;
            b.upsert_chat(&ChatMeta {
                id: chat.to_owned(),
                name: None,
                last_ts,
                unread,
                pinned,
                archived: false,
                muted_until: muted,
            })?;
        }
        Ok(())
    });
}

/// Puts the window in the state screenshots show: linked, a chat open, someone typing.
/// `chat` picks the open chat: `group`, `docs` or `voice`; anything else opens Ana.
pub fn enter(app: &mut App, ctx: &egui::Context, chat: Option<&str>) {
    app.demo = true;
    app.auth = Auth::LoggedIn;
    app.connection = Connection::Online;
    app.me = Some(ME.to_owned());
    app.my_name = "Alex".to_owned();
    app.reload();
    let open = match chat {
        Some("group") => FUTBOL,
        Some("docs") => TRABAJO,
        Some("voice") => MAMA,
        _ => ANA,
    };
    app.open_chat(ctx, open.to_owned());
    if chat == Some("attach") {
        attach(app);
    }
    app.presence.insert(ANA.to_owned(), (true, None));
    app.typing.insert(
        LEO.to_owned(),
        (
            LEO.to_owned(),
            Activity::Typing,
            std::time::Instant::now() + std::time::Duration::from_secs(3600),
        ),
    );
}

/// `--demo-chat attach`: files waiting above the composer, and Ana's photo as if downloaded, so
/// it is drawn from disk through the same file URI as a real download.
fn attach(app: &mut App) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join("chigosapp-demo");
    let photo = dir.join("balcony.jpg");
    let copied = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::copy(root.join("docs/screenshot.png"), &photo))
        .and_then(|_| {
            std::fs::copy(
                root.join("docs/screenshot.png"),
                crate::session::preview_path(&photo),
            )
        });
    if copied.is_ok()
        && let Some(message) = app
            .messages
            .iter()
            .find(|m| matches!(m.body, Body::Image { .. }))
    {
        let key = (message.chat.clone(), message.id.clone());
        app.media.insert(key, Media::Ready(photo));
    }
    app.pending.insert(
        ANA.to_owned(),
        vec![
            root.join("assets/icon.png"),
            root.join("docs/screenshot.png"),
            root.join("README.md"),
        ],
    );
    app.drafts.insert(ANA.to_owned(), "Mirá estas".to_owned());
}
