//! Status updates for the demo, made up at run time: our own, three contacts' not seen yet
//! (photos, a video and texts on coloured backgrounds) and two contacts' seen ones. The viewer's
//! scene opens Ana's on a photo drawn here, the second of her three.

use whatsapp_rust::prelude::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Media};
use crate::db::{Batch, NewStatus};
use crate::demo::{ANA, LEO, MAMA, ME, NICO, SOFI, gradient, jpeg};
use crate::paths;
use crate::status::{Viewer, content_of};

/// Ana's photo with a caption: the one the viewer's scene shows.
const BEACH: &str = "DEMOSTATUS02";

fn photo(caption: Option<&str>, thumb: Vec<u8>, width: u32, height: u32) -> wa::Message {
    let mut message = wa::Message::default();
    message.image_message = MessageField::some({
        let mut image = wa::message::ImageMessage::default();
        image.caption = caption.map(str::to_owned);
        image.mimetype = Some("image/jpeg".into());
        image.jpeg_thumbnail = Some(thumb);
        image.width = Some(width);
        image.height = Some(height);
        image
    });
    message
}

fn video(seconds: u32, caption: Option<&str>, thumb: Vec<u8>) -> wa::Message {
    let mut message = wa::Message::default();
    message.video_message = MessageField::some({
        let mut video = wa::message::VideoMessage::default();
        video.caption = caption.map(str::to_owned);
        video.mimetype = Some("video/mp4".into());
        video.seconds = Some(seconds);
        video.jpeg_thumbnail = Some(thumb);
        video.width = Some(720);
        video.height = Some(1280);
        video
    });
    message
}

/// A text status: its words on a background colour, in one of WhatsApp's fonts.
fn text(
    body: &str,
    background: u32,
    font: wa::message::extended_text_message::FontType,
) -> wa::Message {
    let mut message = wa::Message::default();
    message.extended_text_message = MessageField::some({
        let mut ext = wa::message::ExtendedTextMessage::default();
        ext.text = Some(body.into());
        ext.background_argb = Some(background);
        ext.text_argb = Some(0xFFFF_FFFF);
        ext.font = Some(font);
        ext
    });
    message
}

/// Stores the demo's statuses (called from [`crate::demo::fill`]).
pub fn fill(b: &Batch) -> anyhow::Result<()> {
    use wa::message::extended_text_message::FontType;
    let now = paths::now_secs();
    let minutes = |m: i64| now - m * 60;
    let statuses: [(&str, &str, i64, wa::Message, bool); 10] = [
        (
            "DEMOSTATUS01",
            ANA,
            minutes(300),
            text("Feliz viernes!", 0xFF7A_5AF8, FontType::SYSTEM_BOLD),
            true,
        ),
        (
            BEACH,
            ANA,
            minutes(42),
            photo(Some("Por fin playa"), beach(90, 160), 720, 1280),
            false,
        ),
        (
            "DEMOSTATUS03",
            ANA,
            minutes(12),
            video(14, None, gradient(90, 160, [40, 90, 160], [240, 170, 90])),
            false,
        ),
        (
            "DEMOSTATUS04",
            SOFI,
            minutes(25),
            text(
                "Mañana arranco el curso de cerámica. Deseenme suerte",
                0xFFC1_4A6A,
                FontType::SYSTEM,
            ),
            false,
        ),
        (
            "DEMOSTATUS05",
            NICO,
            minutes(95),
            photo(
                None,
                gradient(120, 90, [30, 60, 40], [150, 190, 120]),
                1280,
                960,
            ),
            false,
        ),
        (
            "DEMOSTATUS06",
            LEO,
            minutes(180),
            video(
                8,
                Some("Golazo"),
                gradient(160, 90, [20, 110, 50], [210, 220, 120]),
            ),
            true,
        ),
        (
            "DEMOSTATUS07",
            LEO,
            minutes(170),
            text("3 - 1", 0xFF24_3B55, FontType::EXO2_EXTRABOLD),
            true,
        ),
        (
            "DEMOSTATUS08",
            MAMA,
            minutes(60 * 20),
            photo(
                Some("Las flores del patio"),
                gradient(120, 160, [200, 90, 120], [250, 220, 140]),
                960,
                1280,
            ),
            true,
        ),
        (
            "DEMOSTATUS09",
            ME,
            minutes(130),
            text(
                "De vacaciones hasta el lunes",
                0xFF00_8069,
                FontType::SYSTEM,
            ),
            true,
        ),
        // Expired: posted yesterday, never shown.
        (
            "DEMOSTATUS10",
            SOFI,
            minutes(60 * 25),
            text("Ayer", 0xFF54_C265, FontType::SYSTEM),
            false,
        ),
    ];
    for (id, sender, ts, message, viewed) in statuses {
        let Some(content) = content_of(&message) else {
            continue;
        };
        b.insert_status(
            &NewStatus {
                id,
                sender,
                participant: sender,
                from_me: sender == ME,
                ts,
                content: &content,
                raw: &message,
                viewed,
            },
            now,
        )?;
    }
    Ok(())
}

/// A made-up portrait beach photo: sky, sun, sea and sand.
fn beach(width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as f32, height as f32);
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let horizon = h * 0.55;
        let shore = h * 0.72 + (fx / w * 6.0).sin() * h * 0.012;
        let sun = ((fx - w * 0.62).powi(2) + (fy - h * 0.43).powi(2)).sqrt() < w * 0.11;
        if fy < horizon {
            if sun {
                return image::Rgb([255, 228, 160]);
            }
            let t = fy / horizon;
            image::Rgb([
                (250.0 - t * 20.0) as u8,
                (140.0 + t * 60.0) as u8,
                (110.0 + t * 30.0) as u8,
            ])
        } else if fy < shore {
            let t = (fy - horizon) / (shore - horizon);
            let glint =
                ((fx - w * 0.62).abs() < w * 0.05 * (1.0 + t * 2.0)) && ((fy * 0.35).sin() > 0.4);
            if glint {
                return image::Rgb([255, 214, 150]);
            }
            image::Rgb([
                (30.0 + t * 20.0) as u8,
                (100.0 + t * 50.0) as u8,
                (140.0 + t * 40.0) as u8,
            ])
        } else {
            let t = (fy - shore) / (h - shore);
            let foam = fy - shore < h * 0.012;
            if foam {
                return image::Rgb([240, 244, 240]);
            }
            image::Rgb([
                (232.0 - t * 30.0) as u8,
                (200.0 - t * 30.0) as u8,
                (150.0 - t * 30.0) as u8,
            ])
        }
    });
    jpeg(&image)
}

/// `--demo-chat status`: the Status pane in place of the chat list.
pub fn pane(app: &mut App) {
    app.open_status_pane();
}

/// `--demo-chat status-viewer`: the viewer on Ana's beach photo, the second of her three, its
/// file drawn here and kept in the demo's temporary folder.
pub fn viewer(app: &mut App) {
    app.playback.volume = 0.0;
    let dir = std::env::temp_dir().join("chigosapp-demo").join("status");
    let path = dir.join(format!("{BEACH}.jpg"));
    if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&path, beach(720, 1280)).is_ok() {
        app.statuses
            .media
            .insert(BEACH.to_owned(), Media::Ready(path));
    }
    app.open_status_pane();
    app.open_status(ANA);
    if let Some(viewer) = app.statuses.viewer.as_mut() {
        *viewer = Viewer {
            index: viewer.ids.iter().position(|id| id == BEACH).unwrap_or(1),
            ..viewer.clone()
        };
    }
}
