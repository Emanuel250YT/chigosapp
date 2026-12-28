//! `--demo`: made-up chats in an in-memory store, for screenshots and UI work without an account.

pub mod business;
mod calls;
mod channels;
mod chat_tools;
mod collections;
pub mod docs;
mod lists;
mod status;
pub mod stickers;
mod voice_notes;

use whatsapp_rust::prelude::{MessageBuilderExt, MessageField};
use whatsapp_rust::waproto::whatsapp as wa;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{App, Auth, CallPhase, CallView, Connection, Media, VoiceNote};
use crate::call::Participant;
use crate::call::mixer::Mixer;
use crate::db::{ChatMeta, Db, Stored};
use crate::model::{Body, Status};
use crate::paths;
use crate::playback::voice::Voice;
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
const CAMI: &str = "5491177777777@s.whatsapp.net";
const FUTBOL: &str = "120363000000000001@g.us";
pub(crate) const TRABAJO: &str = "120363000000000002@g.us";
const VIAJE: &str = "120363000000000003@g.us";
/// A community and its groups, for the folder in the chat list.
const DEVS: &str = "120363000000000010@g.us";
const DEVS_NEWS: &str = "120363000000000011@g.us";
const DEVS_GENERAL: &str = "120363000000000012@g.us";
const DEVS_JOBS: &str = "120363000000000013@g.us";
/// Someone who keeps their number private: the phone names the chat with dots.
const MARTU: &str = "5491188888888@s.whatsapp.net";
const CARO: &str = "5491199999999@s.whatsapp.net";

fn text(body: &str) -> wa::Message {
    wa::Message::text(body)
}

/// A message as someone forwarded it, `score` forwards down the chain ("Forwarded many times"
/// from five on).
fn forwarded(mut message: wa::Message, score: u32) -> wa::Message {
    use whatsapp_rust::prelude::MessageExt;
    let mut context = message.context_info().cloned().unwrap_or_default();
    context.is_forwarded = Some(true);
    context.forwarding_score = Some(score);
    message.set_context_info(context);
    message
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

fn video(seconds: u32, gif: bool, caption: Option<&str>) -> wa::Message {
    let mut message = wa::Message::default();
    message.video_message = MessageField::some({
        let mut video = wa::message::VideoMessage::default();
        video.caption = caption.map(str::to_owned);
        video.seconds = Some(seconds);
        video.gif_playback = Some(gif);
        video.jpeg_thumbnail = Some(if gif {
            gradient(160, 120, [120, 60, 200], [240, 120, 160])
        } else {
            gradient(160, 90, [20, 90, 110], [60, 200, 160])
        });
        video
    });
    message
}

/// A demo GIF file: (seed, size, colors from and to).
type DemoGif = (u8, (u32, u32), [u8; 3], [u8; 3]);

/// GIFs in the demo chats: (file seed, size, thumbnail colors). Messages with the same seed carry
/// the same file, so the GIF panel lists it once.
const GIFS: [DemoGif; 6] = [
    (1, (320, 240), [120, 60, 200], [240, 120, 160]),
    (2, (480, 270), [20, 120, 70], [150, 220, 90]),
    (3, (300, 300), [220, 120, 30], [250, 210, 80]),
    (4, (400, 300), [30, 70, 160], [90, 190, 240]),
    (5, (480, 270), [170, 30, 60], [250, 110, 90]),
    (6, (320, 320), [60, 60, 70], [170, 170, 190]),
];

/// A GIF message carrying the demo file `seed` (see [`GIFS`]).
fn gif(seed: u8) -> wa::Message {
    let (_, (w, h), from, to) = GIFS
        .iter()
        .copied()
        .find(|(s, ..)| *s == seed)
        .unwrap_or(GIFS[0]);
    let mut message = video(3, true, None);
    if let Some(video) = message.video_message.as_option_mut() {
        video.file_sha256 = Some(vec![seed; 32]);
        video.width = Some(w);
        video.height = Some(h);
        video.jpeg_thumbnail = Some(gradient(160, 160 * h / w, from, to));
    }
    message
}

fn sticker(animated: bool) -> wa::Message {
    let mut message = wa::Message::default();
    message.sticker_message = MessageField::some({
        let mut sticker = wa::message::StickerMessage::default();
        sticker.is_animated = Some(animated);
        sticker
    });
    message
}

fn voice(seconds: u32) -> wa::Message {
    voice_notes::voice(seconds, seconds)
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

/// A document as a phone sends it: with its first page drawn and its pages counted, when the
/// phone did that.
fn document_with(
    name: &str,
    size: u64,
    pages: Option<u32>,
    thumb: Option<Vec<u8>>,
    caption: Option<&str>,
) -> wa::Message {
    let mut message = document(name, size);
    if let Some(doc) = message.document_message.as_option_mut() {
        doc.page_count = pages;
        doc.jpeg_thumbnail = thumb;
        doc.caption = caption.map(str::to_owned);
    }
    message
}

/// A photo that came without a thumbnail (some phones and bots send none).
fn bare_photo(caption: Option<&str>) -> wa::Message {
    let mut message = photo(caption);
    if let Some(image) = message.image_message.as_option_mut() {
        image.jpeg_thumbnail = None;
    }
    message
}

/// A video that came without a thumbnail.
fn bare_video(seconds: u32) -> wa::Message {
    let mut message = video(seconds, false, None);
    if let Some(video) = message.video_message.as_option_mut() {
        video.jpeg_thumbnail = None;
    }
    message
}

/// A text with a link and the preview the sender's phone made for it (title, description,
/// picture), when it made one.
fn link(
    body: &str,
    url: &str,
    title: Option<&str>,
    description: Option<&str>,
    thumb: Option<Vec<u8>>,
) -> wa::Message {
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some({
        let mut text = wa::message::ExtendedTextMessage::default();
        text.text = Some(body.to_owned());
        text.matched_text = Some(url.to_owned());
        text.title = title.map(str::to_owned);
        text.description = description.map(str::to_owned);
        text.jpeg_thumbnail = thumb;
        text
    });
    message
}

/// A document's first page as a phone draws it: a teal band and lines of text on white.
fn page_thumbnail() -> Vec<u8> {
    let (w, h) = (180u32, 240u32);
    let image = image::RgbImage::from_fn(w, h, |x, y| {
        if y < 46 {
            return image::Rgb([13, 92, 84]);
        }
        let line = (y - 46) % 18;
        let length = 150 - ((y / 18) * 23 % 60);
        if (64..230).contains(&y) && line < 6 && (16..length).contains(&x) {
            return image::Rgb([200, 205, 210]);
        }
        image::Rgb([255, 255, 255])
    });
    jpeg(&image)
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
    jpeg(&image)
}

/// A made-up 640 px profile photo: a head and shoulders over a soft backdrop.
pub fn profile_photo() -> Vec<u8> {
    let side = 640u32;
    let image = image::RgbImage::from_fn(side, side, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let head = ((fx - 320.0).powi(2) + (fy - 250.0).powi(2)).sqrt() < 110.0;
        let hair = ((fx - 320.0).powi(2) + (fy - 215.0).powi(2)).sqrt() < 118.0 && fy < 225.0;
        let body = ((fx - 320.0) / 230.0).powi(2) + ((fy - 640.0) / 260.0).powi(2) < 1.0;
        if hair {
            image::Rgb([70, 45, 35])
        } else if head {
            image::Rgb([232, 190, 160])
        } else if body {
            image::Rgb([200, 90, 70])
        } else {
            let t = fy / side as f32;
            image::Rgb([
                (110.0 + t * 60.0) as u8,
                (160.0 - t * 30.0) as u8,
                (190.0 - t * 40.0) as u8,
            ])
        }
    });
    jpeg(&image)
}

/// A diagonal blend between two colors, standing in for a video's thumbnail.
fn gradient(w: u32, h: u32, from: [u8; 3], to: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_fn(w, h, |x, y| {
        let t = (x as f32 / w as f32 + y as f32 / h as f32) / 2.0;
        let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
        image::Rgb([
            mix(from[0], to[0]),
            mix(from[1], to[1]),
            mix(from[2], to[2]),
        ])
    });
    jpeg(&image)
}

fn jpeg(image: &image::RgbImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80).encode_image(image);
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
            (CAMI, "Cami"),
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
            minutes(26 * 60 - 5),
            text("Y escuchá la canción que te dije 🎵"),
            Status::Read,
        )?;
        put(
            ANA,
            ANA,
            minutes(96),
            forwarded(text("Miércoles 2x1 en el cine de la peatonal 🍿"), 1),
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
            LEO,
            minutes(8),
            forwarded(
                text("⚠️ Corte de luz programado el jueves de 19 a 22 en la zona del club"),
                7,
            ),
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
        // View-once messages (`--demo-chat view-once`): ours, one opened, and one of Sofi's that
        // reached this device as WhatsApp's stub.
        if let Ok(sent) = crate::view_once::for_sending(video(12, false, None)) {
            put(SOFI, ME, minutes(60 * 48 + 20), sent, Status::Delivered)?;
        }
        if let Ok(sent) = crate::view_once::for_sending(photo(Some("Shh 🤫"))) {
            put(SOFI, ME, minutes(60 * 48 + 12), sent, Status::Played)?;
        }
        put(
            SOFI,
            SOFI,
            minutes(60 * 48 + 10),
            text("Jajaja ya la vi 🙈"),
            Status::None,
        )?;
        put(
            SOFI,
            SOFI,
            minutes(60 * 48),
            crate::view_once::stub(),
            Status::None,
        )?;
        put(
            TRABAJO,
            JUAN,
            minutes(150),
            document_with(
                docs::ROADMAP,
                2_400_000,
                Some(3),
                Some(page_thumbnail()),
                None,
            ),
            Status::None,
        )?;
        put(
            TRABAJO,
            NICO,
            minutes(146),
            document(docs::NOTES, 1_480),
            Status::None,
        )?;
        put(
            TRABAJO,
            LEO,
            minutes(144),
            document(docs::BUDGET, 18_400),
            Status::None,
        )?;
        put(
            TRABAJO,
            JUAN,
            minutes(142),
            document(docs::RECORDING, 192_044),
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
            TRABAJO,
            LEO,
            minutes(138),
            text(
                "*Para la daily:*\n\
                 > el deploy quedó para el jueves\n\
                 * revisar el `roadmap.pdf`\n\
                 - cerrar el presupuesto con _Nico_\n\
                 1. ~bug del login~ listo\n\
                 2. migrar la base de datos, que va a llevar más de una tarde entera porque hay que \
                 revisar cada tabla y cada índice\n\
                 ```cargo test --release```",
            ),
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

        // Cami: media that plays in the window (`--demo-chat media`).
        let day = 60 * 24;
        put(CAMI, ME, minutes(day * 2 + 40), photo(None), Status::Read)?;
        put(
            CAMI,
            CAMI,
            minutes(day * 2 + 30),
            text("Mirá lo que encontré 😂"),
            Status::None,
        )?;
        put(CAMI, CAMI, minutes(day * 2 + 29), gif(1), Status::None)?;
        put(
            CAMI,
            ME,
            minutes(day * 2 + 27),
            text("JAJAJA"),
            Status::Read,
        )?;
        put(
            CAMI,
            CAMI,
            minutes(day * 2 + 26),
            text("😂🙌"),
            Status::None,
        )?;
        put(
            CAMI,
            CAMI,
            minutes(day * 2 + 21),
            sticker(true),
            Status::None,
        )?;
        put(
            CAMI,
            CAMI,
            minutes(day * 2 + 20),
            video(6, false, Some("El video del finde 🎉")),
            Status::None,
        )?;

        // Older photos and a link with Ana, for the info panel's media and links.
        for (hours, color) in [
            (80, [30, 80, 160]),
            (79, [200, 90, 40]),
            (78, [40, 150, 90]),
        ] {
            let mut picture = wa::Message::default();
            picture.image_message = MessageField::some({
                let mut image = wa::message::ImageMessage::default();
                image.width = Some(1600);
                image.height = Some(1200);
                image.jpeg_thumbnail = Some(gradient(160, 120, color, [240, 220, 160]));
                image
            });
            put(ANA, ANA, minutes(hours * 60), picture, Status::None)?;
        }
        put(
            ANA,
            ME,
            minutes(77 * 60),
            link(
                "Mirá este lugar https://example.com/cabanas",
                "https://example.com/cabanas",
                Some("Cabañas Costa Azul"),
                Some("Cabañas frente al mar, a cinco minutos de la playa"),
                Some(sunset()),
            ),
            Status::Read,
        )?;
        put(
            ANA,
            ANA,
            minutes(76 * 60),
            link(
                "Para el finde 👉 https://blog.example.com/guia-costa",
                "https://blog.example.com/guia-costa",
                Some("Guía de la costa: diez playas para este verano"),
                None,
                None,
            ),
            Status::None,
        )?;
        // Older ones, a month and a year back: photos and a video that came without a
        // thumbnail, and links with and without a preview.
        put(
            ANA,
            ANA,
            minutes(day * 41),
            link(
                "La canción del verano 🎶 https://music.example.org/cancion-del-verano",
                "https://music.example.org/cancion-del-verano",
                Some("Canción del verano: la lista"),
                Some("Treinta temas para la ruta"),
                Some(gradient(160, 160, [120, 60, 200], [60, 200, 160])),
            ),
            Status::None,
        )?;
        put(
            ANA,
            ANA,
            minutes(day * 40),
            bare_photo(Some("Ensayando la canción 🎸")),
            Status::None,
        )?;
        put(ANA, ANA, minutes(day * 40 - 1), bare_video(1), Status::None)?;
        put(ANA, ME, minutes(day * 39), bare_photo(None), Status::Read)?;
        put(
            ANA,
            ANA,
            minutes(day * 380),
            text("Las fotos del año pasado https://photos.example.net/album/2025"),
            Status::None,
        )?;
        put(ANA, ANA, minutes(day * 381), photo(None), Status::None)?;

        // More documents for the docs list: kinds with their colors, older months, and a PDF
        // sent without its first page (it is drawn once downloaded).
        put(
            TRABAJO,
            ME,
            minutes(day * 3),
            document(docs::REPORT, 820_000),
            Status::Read,
        )?;
        put(
            TRABAJO,
            JUAN,
            minutes(day * 35),
            document_with(
                "Minuta reunión.docx",
                48_200,
                Some(2),
                None,
                Some("Lo que hablamos con el cliente"),
            ),
            Status::None,
        )?;
        put(
            TRABAJO,
            LEO,
            minutes(day * 36),
            document("metricas-noviembre.csv", 9_800),
            Status::None,
        )?;
        put(
            TRABAJO,
            SOFI,
            minutes(day * 38),
            document_with("Demo day.pptx", 5_600_000, Some(12), None, None),
            Status::None,
        )?;
        put(
            TRABAJO,
            NICO,
            minutes(day * 400),
            document("assets-v2.zip", 34_000_000),
            Status::None,
        )?;

        // GIFs in other chats, for the GIF panel (`--demo-chat gifs`); Cami's comes back once more.
        for (chat, sender, days, seed) in [
            (FUTBOL, LEO, 3, 2),
            (SOFI, SOFI, 4, 3),
            (LEO, ME, 5, 4),
            (ANA, ANA, 6, 5),
            (FUTBOL, JUAN, 7, 6),
            (SOFI, ME, 8, 1),
        ] {
            put(chat, sender, minutes(day * days), gif(seed), Status::Read)?;
        }

        // A community: its groups sit inside one folder.
        b.set_community_name(DEVS, Some("Devs del Norte"))?;
        for (group, name) in [
            (DEVS_NEWS, "Devs del Norte"),
            (DEVS_GENERAL, "Devs del Norte - General 💬"),
            (DEVS_JOBS, "Devs del Norte - Empleos 💼"),
        ] {
            b.set_chat_name(group, name)?;
        }
        put(
            DEVS_GENERAL,
            LEO,
            minutes(15),
            text("¿Alguien va a la meetup del viernes?"),
            Status::None,
        )?;
        put(
            DEVS_JOBS,
            NICO,
            minutes(150),
            text("Buscamos dev Rust, remoto: https://example.com/empleo"),
            Status::None,
        )?;
        put(
            DEVS_NEWS,
            SOFI,
            minutes(60 * 30),
            text("Bienvenidos a la comunidad 👋"),
            Status::None,
        )?;
        for group in [DEVS_NEWS, DEVS_GENERAL, DEVS_JOBS] {
            b.set_community(group, Some(DEVS))?;
        }
        b.set_announcement_group(DEVS, DEVS_NEWS)?;

        b.set_push_name(MARTU, "Martu")?;
        b.set_push_name(CARO, "Caro")?;
        put(
            MARTU,
            MARTU,
            minutes(40),
            text("Hola! Te escribo por lo del curso"),
            Status::None,
        )?;
        b.upsert_chat(&ChatMeta {
            id: MARTU.to_owned(),
            name: Some("+54∙∙∙∙∙∙∙∙∙88".to_owned()),
            last_ts: 0,
            unread: 1,
            pinned: false,
            archived: false,
            muted_until: 0,
            locked: false,
        })?;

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
                locked: false,
            })?;
        }
        Ok(())
    });
    let _ = db.write(status::fill);
    lists::fill(db);
    calls::fill(db);
    business::fill(db);
    channels::fill(db);
    chat_tools::fill(db);
}

/// Puts the window in the state screenshots show: linked, a chat open, someone typing.
/// `chat` picks the open chat: `group`, `docs`, `voice`, `media` or `view-once` (Sofi's, with
/// view-once messages); anything else opens Ana. `attach` adds files waiting to be sent,
/// `attach-view-once` two pictures waiting in Sofi's chat, one with its "1" on, `call` a group call going on, `ring` a call ringing,
/// `video` a video call going on and `video-ring` a video call ringing. `attach-menu` opens the
/// paperclip's menu, `contact-picker` its contact picker and `location` its location dialog;
/// `pdf`, `pdf-broken`, `textfile` and `file` open one of the docs chat's documents in the viewer.
/// `search` searches Ana's chat for "cancion" and shows the newest result.
/// `emoji` opens the expressions panel on its emoji (searching "heart", or what
/// `CHIGOSAPP_DEMO_SEARCH` says) and `gifs` on its GIFs, playing. `status` shows the Status
/// pane and `status-viewer` the status viewer on a photo. `update`, `update-settings` and
/// `update-downloading` show an update ready or on its way (see `crate::ui::updates::demo`).
/// `voice-record` records a voice message for Mamá, `voice-group` shows voice messages and an
/// audio file in the football group, `voice-transcript` a transcript and one being made,
/// `voice-model` the speech model question. `me` opens your profile page. `channels` and the
/// `channel-*` scenes show the Channels section (see `channels::enter`).
/// `voice-model` the speech model question. `me` opens your profile page. The chat list's tools
/// have their own scenes (see `chat_tools::SCENES`): `new-chat`, `new-group`, `new-community`,
/// `new-contact`, `chats-menu`, `select`, `archived`, `communities`, `home` and more.
pub fn enter(app: &mut App, ctx: &egui::Context, chat: Option<&str>) {
    app.demo = true;
    // Screenshots at the normal size, unless CHIGOSAPP_DEMO_ZOOM asks for another.
    app.zoom = std::env::var("CHIGOSAPP_DEMO_ZOOM")
        .ok()
        .and_then(|zoom| zoom.parse().ok())
        .unwrap_or(1.0);
    app.auth = Auth::LoggedIn;
    app.connection = Connection::Online;
    app.me = Some(ME.to_owned());
    app.my_name = "Alex".to_owned();
    // Pictures made from files stay in the temporary folder, never in the real data folder.
    app.thumbs
        .set_dir(std::env::temp_dir().join("chigosapp-demo").join("thumbs"));
    app.reload();
    attach_media_files(app);
    let open = match chat {
        Some("group") => FUTBOL,
        Some(
            "docs" | "pdf" | "pdf-broken" | "textfile" | "audiofile" | "file" | "formatting"
            | "shared-docs",
        ) => TRABAJO,
        Some("voice" | "voice-record" | "voice-transcript" | "voice-model") => MAMA,
        Some("voice-group") => FUTBOL,
        Some("media") => CAMI,
        Some("view-once" | "attach-view-once") => SOFI,
        Some("call" | "chat-exit" | "pinned") => FUTBOL,
        _ => ANA,
    };
    app.open_chat(ctx, open.to_owned());
    match chat {
        Some("attach") => attach(app),
        Some("attach-view-once") => attach_view_once(app),
        Some("voice") => voice_note(app, ctx),
        Some(scene) if scene.starts_with("voice-") => voice_notes::enter(app, scene),
        Some("call") => group_call(app),
        Some("ring") => {
            let mut call =
                CallView::new("demo".to_owned(), ANA.to_owned(), false, CallPhase::Ringing);
            call.caller = Some(ANA.to_owned());
            app.call = Some(call);
        }
        Some(scene @ ("video" | "video-ring")) => video_call(app, scene == "video-ring"),
        Some(scene @ ("attach-menu" | "contact-picker" | "location")) => {
            crate::ui::attach::demo(app, scene)
        }
        Some(scene @ ("pdf" | "pdf-broken" | "textfile" | "audiofile" | "file")) => {
            docs::open(app, scene)
        }
        Some(scene @ ("message-menu" | "edit" | "delete" | "reply")) => {
            crate::ui::edits::demo(app, scene)
        }
        Some("long-draft") => {
            let lines: Vec<String> = (1..=8)
                .map(|n| format!("{n}. Cosas para el finde"))
                .collect();
            app.drafts.insert(ANA.to_owned(), lines.join("\n"));
        }
        Some("formatting") => {
            app.drafts.insert(
                TRABAJO.to_owned(),
                "Dale, mando el *resumen* con el _detalle_ y saco lo ~viejo~".to_owned(),
            );
        }
        Some(scene @ ("stickers" | "sticker-maker")) => crate::ui::stickers::demo(app, scene),
        Some("search") => search(app, ctx),
        Some("shared" | "shared-links") => old_media(app),
        Some("shared-docs") => docs::download_report(app),
        Some(scene @ ("chat-menu" | "chat-delete" | "chat-exit" | "chat-block")) => {
            let chat = if matches!(scene, "chat-delete" | "chat-block") {
                ANA
            } else {
                FUTBOL
            };
            crate::ui::chat_menu::demo(app, scene, chat);
        }
        Some(scene @ ("lists" | "list" | "list-editor")) => crate::ui::lists::demo(app, scene),
        Some(scene) if scene.starts_with("business") || scene == "quick-reply-picker" => {
            business::enter(app, ctx, scene)
        }
        Some(scene) if scene.starts_with("channel") => channels::enter(app, ctx, scene),
        Some("mention") => mentions(app, ctx, "Che @"),
        Some("scrolled") => {
            crate::demo::long_chat(app, ctx);
            // Left half way up, then opened again.
            app.reading.leave_at(JUAN, "LONG60", 40.0);
            app.close_chat(ctx);
            app.open_chat(ctx, JUAN.to_owned());
        }
        Some("listening") => {
            app.open_chat(ctx, MAMA.to_owned());
            voice_note(app, ctx);
            app.listening = app
                .voice
                .as_ref()
                .and_then(|v| app.db.message(&v.chat, &v.id).ok().flatten());
            // Paused, as the demo makes no noise: kept by hand while its chat is left.
            let voice = app.voice.take();
            app.open_chat(ctx, FUTBOL.to_owned());
            app.voice = voice;
        }
        Some("private-reply") => {
            app.open_chat(ctx, FUTBOL.to_owned());
            let theirs = app
                .messages
                .iter()
                .rfind(|m| matches!(m.body, Body::Text(_)) && app.private_chat_of(m).is_some());
            if let Some(message) = theirs.cloned() {
                app.reply_in_private(ctx, &message);
            }
        }
        Some("status") => status::pane(app),
        Some("me") => app.open_my_profile(),
        Some("status-viewer") => status::viewer(app),
        Some(scene @ ("update" | "update-settings" | "update-downloading")) => {
            crate::ui::updates::demo(app, scene)
        }
        Some(scene @ ("emoji" | "gifs")) => {
            if scene == "gifs" {
                gif_files(app);
            }
            crate::ui::expressions::demo(app, scene);
        }
        Some(scene) if scene.starts_with("calls") => calls::enter(app, ctx, scene),
        Some(scene) if chat_tools::SCENES.contains(&scene) => chat_tools::enter(app, ctx, scene),
        Some(scene)
            if scene.starts_with("settings")
                || matches!(scene, "lock" | "lock-wrong" | "wallpaper") =>
        {
            crate::ui::settings::demo(app, scene)
        }
        Some(scene) if collections::handles(scene) => collections::enter(app, ctx, scene),
        _ => {}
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
    info_scene(app, ctx, chat);
}

/// `--demo-chat mention`: the football group with `@` typed in the message box, its members
/// offered over it.
pub fn mentions(app: &mut App, ctx: &egui::Context, typed: &str) {
    app.open_chat(ctx, FUTBOL.to_owned());
    app.mentions.members.insert(
        FUTBOL.to_owned(),
        [ME, LEO, CARO, JUAN, NICO, SOFI]
            .map(str::to_owned)
            .to_vec(),
    );
    if !typed.is_empty() {
        app.drafts.insert(FUTBOL.to_owned(), typed.to_owned());
        app.edits.cursor_to_end = true;
    }
    app.focus_composer = true;
}

/// `profile`: Ana's info panel; `group-info`: the football group's, with members; `shared`: Ana's
/// media; `shared-links`: Ana's links, searched for "costa"; `shared-docs`: the product team's
/// documents; `folders`: the community folder open in the chat list.
fn info_scene(app: &mut App, ctx: &egui::Context, chat: Option<&str>) {
    use crate::model::{Member, ProfileInfo};
    use crate::profile::ProfileTab;
    let (open, info) = match chat {
        Some("profile" | "shared" | "shared-links") => (
            ANA,
            ProfileInfo {
                chat: ANA.to_owned(),
                about: Some("En la playa hasta el lunes 🏖️".to_owned()),
                ..Default::default()
            },
        ),
        Some("shared-docs") => (
            TRABAJO,
            ProfileInfo {
                chat: TRABAJO.to_owned(),
                ..Default::default()
            },
        ),
        Some("group-info") => {
            let member = |jid: &str, admin: bool, owner: bool| Member {
                jid: jid.to_owned(),
                admin,
                owner,
            };
            (
                FUTBOL,
                ProfileInfo {
                    chat: FUTBOL.to_owned(),
                    description: Some(
                        "Jueves 21 h en la cancha del club. Avisen si no pueden venir ⚽"
                            .to_owned(),
                    ),
                    created: Some(paths::now_secs() - 400 * 86_400),
                    creator: Some(LEO.to_owned()),
                    member_count: Some(6),
                    members: vec![
                        member(ME, true, false),
                        member(LEO, true, true),
                        member(CARO, false, false),
                        member(JUAN, false, false),
                        member(NICO, false, false),
                        member(SOFI, false, false),
                    ],
                    ..Default::default()
                },
            )
        }
        Some("folders") => {
            app.expanded.insert(DEVS.to_owned());
            app.open_chat(ctx, DEVS_GENERAL.to_owned());
            return;
        }
        Some("me") => {
            app.open_my_profile();
            if let Some(info) = app.my_profile.as_mut().and_then(|v| v.info.as_mut()) {
                info.picture = Some(profile_photo().into());
            }
            return;
        }
        Some("photo") => (
            ANA,
            ProfileInfo {
                chat: ANA.to_owned(),
                about: Some("En la playa hasta el lunes 🏖️".to_owned()),
                picture: Some(profile_photo().into()),
                ..Default::default()
            },
        ),
        _ => return,
    };
    app.open_chat(ctx, open.to_owned());
    app.toggle_profile(ctx);
    app.profile_arrived(info);
    app.presence
        .insert(ANA.to_owned(), (false, Some(paths::now_secs() - 47 * 60)));
    if let Some(view) = app.profile.as_mut() {
        match chat {
            Some("shared") => view.tab = ProfileTab::Media,
            Some("shared-docs") => view.tab = ProfileTab::Docs,
            Some("shared-links") => {
                view.tab = ProfileTab::Links;
                view.lists[2].typed = "costa".to_owned();
                view.lists[2].edited();
            }
            _ => {}
        }
    }
    if chat == Some("photo") {
        app.show_photo("Ana Pérez", profile_photo().into());
    }
}

/// `--demo-chat search`: the search panel open on Ana's chat with "cancion" typed, and the
/// newest result shown in the chat.
fn search(app: &mut App, ctx: &egui::Context) {
    app.open_search(ctx);
    if let Some(search) = app.message_search.as_mut() {
        search.typed = "cancion".to_owned();
        search.search_now();
    }
    let newest = app
        .db
        .search(ANA, &crate::search::query("cancion"), None, 1)
        .ok()
        .and_then(|found| found.into_iter().next());
    if let Some(message) = newest {
        app.jump_to(&message.id);
        if let Some(search) = app.message_search.as_mut() {
            search.selected = Some(message.id);
        }
        // Still and settled in the screenshot.
        app.flash = None;
    }
}

/// `--demo-chat shared | shared-links`: Ana's older photo and video as if downloaded (they came
/// without a thumbnail, so the grid draws them from the files), and her other photo on its way.
fn old_media(app: &mut App) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join("chigosapp-demo").join("shared");
    let photo_file = dir.join("rehearsal.jpg");
    let video_file = dir.join("rehearsal.mp4");
    let written = std::fs::create_dir_all(&dir)
        .and_then(|_| {
            std::fs::write(
                &photo_file,
                gradient(800, 600, [40, 40, 90], [230, 150, 80]),
            )
        })
        .and_then(|_| std::fs::copy(root.join("tests/fixtures/tone.mp4"), &video_file));
    if written.is_err() {
        return;
    }
    let Ok(messages) = app.db.messages(ANA, None, crate::app::PAGE) else {
        return;
    };
    let bare = |m: &crate::model::Message| match &m.body {
        Body::Image { thumb, .. } | Body::Video { thumb, .. } => thumb.is_none(),
        _ => false,
    };
    for message in messages.into_iter().filter(bare) {
        let state = match message.body {
            Body::Video { .. } => Media::Ready(video_file.clone()),
            Body::Image { .. } if message.from_me => Media::Downloading,
            _ => Media::Ready(photo_file.clone()),
        };
        app.media.insert((message.chat, message.id), state);
    }
}

/// `--demo-chat attach`: files waiting above the composer, and Ana's photo as if downloaded, so
/// it is drawn from disk through the same file URI as a real download.
fn attach(app: &mut App) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join("chigosapp-demo");
    let photo = dir.join("balcony.jpg");
    let copied = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::copy(root.join("docs/screenshots/chat.png"), &photo))
        .and_then(|_| {
            std::fs::copy(
                root.join("docs/screenshots/chat.png"),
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
            root.join("docs/screenshots/chat.png"),
            root.join("README.md"),
        ],
    );
    app.drafts.insert(ANA.to_owned(), "Mirá estas".to_owned());
}

/// `--demo-chat attach-view-once`: two pictures drawn now wait in Sofi's chat, the first with
/// its "1" on (it goes view once). They are written to the temporary folder.
fn attach_view_once(app: &mut App) {
    let dir = std::env::temp_dir().join("chigosapp-demo");
    let once = dir.join("view-once.jpg");
    let other = dir.join("beach.jpg");
    let beach = image::RgbImage::from_fn(640, 480, |x, y| {
        let sand = y > 300 + ((x as f32 / 40.0).sin() * 8.0) as u32;
        if sand {
            image::Rgb([226, 200, 150])
        } else if y > 220 {
            image::Rgb([40, (120 + y / 8) as u8, 170])
        } else {
            image::Rgb([(120 + y / 4) as u8, (180 + y / 8) as u8, 235])
        }
    });
    let written = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&once, sunset()))
        .and_then(|_| std::fs::write(&other, jpeg(&beach)));
    if written.is_err() {
        return;
    }
    app.pending
        .insert(SOFI.to_owned(), vec![once.clone(), other]);
    app.attach_menu.view_once.insert(once);
    app.drafts
        .insert(SOFI.to_owned(), "Mirá esta 👀".to_owned());
}

/// `--demo-chat scrolled`: 120 messages with Juan, the last ones unread, the 119th answering the
/// second.
pub fn long_chat(app: &mut App, ctx: &egui::Context) {
    let now = paths::now_secs();
    let written = app.db.write(|b| {
        for n in 1..=120_i64 {
            let body = format!("Mensaje número {n}");
            let raw = if n == 119 {
                reply(&body, "LONG2", JUAN, "Mensaje número 2")
            } else {
                text(&body)
            };
            b.insert_message(&Stored {
                chat: JUAN,
                id: &format!("LONG{n}"),
                sender: JUAN,
                push_name: None,
                from_me: false,
                ts: now - (121 - n) * 30,
                status: Status::None,
                raw: Some(&raw),
                notice: None,
            })?;
        }
        Ok(())
    });
    if let Err(error) = written {
        paths::debug_log(&format!("demo: long chat: {error:#}"));
    }
    app.reload();
    app.open_chat(ctx, JUAN.to_owned());
    if let Some(chat) = app.chats.iter_mut().find(|c| c.id == JUAN) {
        chat.unread = 4;
    }
}

/// `--demo-chat voice`: Mamá's voice note downloaded (47 seconds that sound a bit like speech)
/// and paused part way.
fn voice_note(app: &mut App, ctx: &egui::Context) {
    let path = std::env::temp_dir()
        .join("chigosapp-demo")
        .join("voice.ogg");
    let made = voice_notes::speech_file(&path, 47);
    let Some(message) = app
        .messages
        .iter()
        .find(|m| matches!(m.body, Body::Audio { .. }))
    else {
        return;
    };
    if made.is_none() {
        return;
    }
    let key = (message.chat.clone(), message.id.clone());
    app.media.insert(key.clone(), Media::Ready(path.clone()));
    let player = Voice::open(ctx, &path);
    player.pause();
    let ready = Instant::now() + Duration::from_secs(2);
    while !player.loaded() && player.error().is_none() && Instant::now() < ready {
        std::thread::sleep(Duration::from_millis(10));
    }
    player.seek(0.4);
    app.voice = Some(VoiceNote {
        chat: key.0,
        id: key.1,
        player,
        sticker: false,
    });
}

/// `--demo-chat call`: a group call in Fútbol going on for a while, Leo talking, Sofi muted,
/// Nico still ringing.
fn group_call(app: &mut App) {
    let mixer = Arc::new(Mixer::default());
    mixer.set_volume(SOFI, 0.6);
    let mut call = CallView::new("demo".to_owned(), FUTBOL.to_owned(), true, CallPhase::Live);
    call.since = Instant::now().checked_sub(Duration::from_secs(83));
    // Nico was called but has not answered: he is left out of the card.
    call.participants = [
        (ME, "connected"),
        (LEO, "connected"),
        (SOFI, "connected"),
        (JUAN, "connected"),
        (NICO, "ringing"),
    ]
    .iter()
    .map(|(jid, state)| Participant {
        jid: (*jid).to_owned(),
        pn: None,
        state: (*state).to_owned(),
    })
    .collect();
    call.peer_muted.insert(SOFI.to_owned());
    call.mixer = Some(mixer.clone());
    app.call = Some(call);
    // Leo keeps talking while the call is on screen.
    let mixer = Arc::downgrade(&mixer);
    let _ = std::thread::Builder::new()
        .name("demo-call".into())
        .spawn(move || {
            let tone: Vec<i16> = (0..1600)
                .map(|i| ((i as f32 * 0.2).sin() * 6_000.0) as i16)
                .collect();
            let mut out = vec![0.0f32; tone.len()];
            while let Some(mixer) = mixer.upgrade() {
                mixer.push(LEO, &tone);
                mixer.mix(&mut out);
                drop(mixer);
                std::thread::sleep(Duration::from_millis(100));
            }
        });
}

/// `--demo-chat video`: a video call with Ana going on for two minutes, her picture with ours in
/// the corner (both drawn here, no camera is used); `video-ring`: Ana's video call ringing.
fn video_call(app: &mut App, ringing: bool) {
    let phase = if ringing {
        CallPhase::Ringing
    } else {
        CallPhase::Live
    };
    let mut call = CallView::new("demo".to_owned(), ANA.to_owned(), false, phase);
    call.video = true;
    if ringing {
        call.caller = Some(ANA.to_owned());
        app.call = Some(call);
        return;
    }
    call.since = Instant::now().checked_sub(Duration::from_secs(125));
    call.mixer = Some(Arc::new(Mixer::default()));
    call.camera = true;
    #[cfg(windows)]
    {
        use crate::video::call::PeerFrames;
        let peer = PeerFrames::default();
        let (width, height) = (640, 360);
        peer.publish(
            None,
            width,
            height,
            portrait(width, height, [70, 96, 120], [196, 92, 74]),
            0,
        );
        call.frames = Some(peer);
        let own = PeerFrames::default();
        let (width, height) = (320, 180);
        own.publish(
            None,
            width,
            height,
            portrait(width, height, [96, 84, 70], [52, 120, 160]),
            0,
        );
        call.own_frames = Some(own);
    }
    app.call = Some(call);
}

/// A made-up camera picture, RGBA: a soft backdrop and a head-and-shoulders silhouette.
// The demo's call video, shown on Windows only.
#[cfg_attr(not(windows), allow(dead_code))]
fn portrait(width: u32, height: u32, backdrop: [u8; 3], shirt: [u8; 3]) -> Vec<u8> {
    let (w, h) = (width as f32, height as f32);
    let (head_x, head_y, head_r) = (w * 0.5, h * 0.42, h * 0.17);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let head = ((fx - head_x) / head_r).powi(2) + ((fy - head_y) / (head_r * 1.15)).powi(2);
            let body = ((fx - head_x) / (h * 0.42)).powi(2) + ((fy - h * 1.02) / (h * 0.4)).powi(2);
            let color = if head <= 1.0 {
                if fy < head_y - head_r * 0.55 {
                    [58, 42, 34]
                } else {
                    [222, 176, 146]
                }
            } else if body <= 1.0 {
                shirt
            } else {
                // Lighter towards the top, like a lit room.
                let light = 1.25 - 0.45 * (fy / h);
                backdrop.map(|c| (f32::from(c) * light).min(255.0) as u8)
            };
            rgba.extend_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
    rgba
}

/// `--demo-chat gifs`: an animated GIF for each demo GIF file, made and converted to MP4 by the
/// same code that sends .gif files, so the GIF panel's tiles play.
fn gif_files(app: &mut App) {
    let dir = std::env::temp_dir().join("chigosapp-demo").join("gifs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(seen) = app.db.gifs(20) else {
        return;
    };
    for shown in seen {
        let seed = app
            .db
            .raw(&shown.chat, &shown.id)
            .ok()
            .flatten()
            .and_then(|raw| crate::db::gif_file(&raw))
            .and_then(|sha| sha.first().copied());
        let Some((seed, size, from, to)) = GIFS.iter().copied().find(|g| Some(g.0) == seed) else {
            continue;
        };
        let mp4 = dir.join(format!("gif{seed}-v1.mp4"));
        if !mp4.exists() {
            let source = dir.join(format!("gif{seed}.gif"));
            let made = write_demo_gif(&source, size, from, to)
                .and_then(|_| crate::playback::transcode::gif_to_mp4(&source, &mp4));
            if let Err(error) = made {
                paths::debug_log(&format!("demo: GIF {seed} not made: {error:#}"));
                continue;
            }
        }
        app.media.insert((shown.chat, shown.id), Media::Ready(mp4));
    }
}

/// A small looping GIF: the thumbnail's colors sliding by, and a white dot going back and forth.
fn write_demo_gif(
    path: &Path,
    (width, height): (u32, u32),
    from: [u8; 3],
    to: [u8; 3],
) -> anyhow::Result<()> {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame, Rgba, RgbaImage};
    let (w, h) = (160, 160 * height / width);
    let mut encoder = GifEncoder::new_with_speed(std::fs::File::create(path)?, 30);
    encoder.set_repeat(Repeat::Infinite)?;
    let frames = 12;
    for frame in 0..frames {
        let phase = frame as f32 / frames as f32;
        let turn = 0.5 - 0.5 * (phase * std::f32::consts::TAU).cos();
        let center = (w as f32 * (0.2 + 0.6 * turn), h as f32 * 0.5);
        let radius = h as f32 * 0.16;
        let picture = RgbaImage::from_fn(w, h, |x, y| {
            let (dx, dy) = (x as f32 - center.0, y as f32 - center.1);
            if dx * dx + dy * dy < radius * radius {
                return Rgba([255, 255, 255, 255]);
            }
            let t = (x as f32 / w as f32 + y as f32 / h as f32) / 2.0 + phase;
            let t = 1.0 - (2.0 * t.fract() - 1.0).abs();
            let mix = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t) as u8;
            Rgba([
                mix(from[0], to[0]),
                mix(from[1], to[1]),
                mix(from[2], to[2]),
                255,
            ])
        });
        let delay = Delay::from_numer_denom_ms(90, 1);
        encoder.encode_frame(Frame::from_parts(picture, 0, 0, delay))?;
    }
    Ok(())
}

/// Files for the media chat's messages, from the folder in `CHIGOSAPP_DEMO_MEDIA`: `gif.mp4`,
/// `video.mp4`, `sticker.webp` and `photo.jpg` (with `*.preview.png` previews for the photo and
/// the sticker). Without it, bubbles show their thumbnails as before a download.
fn attach_media_files(app: &mut App) {
    let Some(dir) = std::env::var_os("CHIGOSAPP_DEMO_MEDIA").map(PathBuf::from) else {
        return;
    };
    let Ok(messages) = app.db.messages(CAMI, None, crate::app::PAGE) else {
        return;
    };
    for message in messages {
        let file = match message.body {
            Body::Video { gif: true, .. } => "gif.mp4",
            Body::Video { gif: false, .. } => "video.mp4",
            Body::Sticker { .. } => "sticker.webp",
            Body::Image { .. } => "photo.jpg",
            _ => continue,
        };
        let path = dir.join(file);
        if path.exists() {
            app.media
                .insert((message.chat, message.id), Media::Ready(path));
        }
    }
}

/// `--demo-viewer [video|gif|photo]`: opens the open chat's first such message in the viewer.
/// Videos start muted (the sound still plays through, silently, to the speakers).
pub fn open_viewer(app: &mut App, kind: Option<&str>) {
    app.playback.volume = 0.0;
    let found = app.messages.iter().find(|m| match kind {
        Some("gif") => matches!(m.body, Body::Video { gif: true, .. }),
        Some("photo") => matches!(m.body, Body::Image { .. }),
        _ => matches!(m.body, Body::Video { gif: false, .. }),
    });
    if let Some(message) = found {
        app.viewer = Some((message.chat.clone(), message.id.clone()));
    }
}
