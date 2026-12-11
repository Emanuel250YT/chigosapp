//! Stickers for the stickers demo scenes, drawn at run time (shapes with a white border and a
//! caption) and kept in the demo's temporary folder: favorites, recent ones (one with a sound)
//! and two made here, plus a sound sticker in Ana's chat. The maker's scene gets a picture and a
//! sound made up the same way.

use std::path::PathBuf;

use image::{Rgba, RgbaImage};
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Media};
use crate::db::Stored;
use crate::model::{ChatId, Status};
use crate::paths;
use crate::playback::voice::RATE;
use crate::stickers::caption::Place;
use crate::stickers::make::{self, Options, Picture};
use crate::stickers::sound::{self, Decoded};
use crate::stickers::{self, Origin, Sound, Sticker};

#[derive(Clone, Copy)]
enum Shape {
    Smile,
    Heart,
    Star,
    Sun,
    Bubble,
    Flower,
}

/// One demo sticker: its art, colours (top and bottom of the gradient), caption and where it
/// shows in the tab.
struct Demo {
    shape: Shape,
    colors: [[u8; 3]; 2],
    caption: &'static str,
    favorite: bool,
    /// Minutes ago it was last sent or received; `None` when it is not a recent one.
    recent: Option<i64>,
    created: bool,
    sound: bool,
}

const DEMOS: [Demo; 10] = [
    Demo {
        shape: Shape::Smile,
        colors: [[255, 214, 74], [255, 170, 40]],
        caption: "hi!",
        favorite: true,
        recent: Some(3),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Heart,
        colors: [[255, 99, 132], [214, 40, 90]],
        caption: "love it",
        favorite: true,
        recent: Some(40),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Star,
        colors: [[255, 223, 94], [247, 160, 30]],
        caption: "nice",
        favorite: true,
        recent: None,
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Bubble,
        colors: [[94, 200, 240], [40, 130, 220]],
        caption: "OK",
        favorite: true,
        recent: Some(90),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Smile,
        colors: [[150, 230, 120], [60, 180, 90]],
        caption: "lol",
        favorite: false,
        recent: Some(1),
        created: false,
        sound: true,
    },
    Demo {
        shape: Shape::Sun,
        colors: [[255, 190, 80], [250, 120, 50]],
        caption: "good morning",
        favorite: false,
        recent: Some(200),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Flower,
        colors: [[200, 140, 255], [140, 80, 220]],
        caption: "thanks",
        favorite: false,
        recent: Some(600),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Heart,
        colors: [[255, 170, 90], [240, 110, 60]],
        caption: "miss you",
        favorite: false,
        recent: Some(1400),
        created: false,
        sound: false,
    },
    Demo {
        shape: Shape::Star,
        colors: [[90, 220, 200], [30, 160, 150]],
        caption: "gg",
        favorite: false,
        recent: None,
        created: true,
        sound: false,
    },
    Demo {
        shape: Shape::Bubble,
        colors: [[255, 150, 200], [230, 90, 160]],
        caption: "on my way",
        favorite: false,
        recent: Some(2900),
        created: true,
        sound: false,
    },
];

/// The demo's stickers in the store and their files in the temporary folder. Returns the chat
/// message whose sound is ready, and the sound.
pub fn fill(app: &mut App) -> Option<((ChatId, String), PathBuf)> {
    let now = paths::now_secs();
    let mut sound_sticker = None;
    for (index, demo) in DEMOS.iter().enumerate() {
        let Ok(mut sticker) = made(index, demo) else {
            continue;
        };
        sticker.favorite = demo.favorite;
        sticker.favorite_ts = now - index as i64 * 60;
        sticker.last_used = demo.recent.map_or(0, |minutes| now - minutes * 60);
        if demo.created {
            sticker.origin = Origin::Created;
            sticker.created_ts = now - index as i64 * 3600;
        }
        if demo.sound {
            sound_sticker = Some(sticker.clone());
        }
        let _ = app.db.write(|b| b.put_sticker(&sticker));
    }
    let sticker = sound_sticker?;
    let file = sticker.file.clone()?;
    let sound_file = sticker.sound.as_ref()?.file.clone()?;
    // Ana sent it a minute ago: the bubble shows the speaker.
    let id = "DEMOSOUNDSTICKER".to_owned();
    let message = sound_sticker_message(&sticker)?;
    let chat = super::ANA.to_owned();
    let _ = app.db.write(|b| {
        b.insert_message(&Stored {
            chat: &chat,
            id: &id,
            sender: super::ANA,
            push_name: None,
            from_me: false,
            ts: now - 60,
            status: Status::None,
            raw: Some(&message),
            notice: None,
        })
    });
    app.media
        .insert((chat.clone(), id.clone()), Media::Ready(file));
    app.reload();
    app.reload_open_chat();
    app.scroll_to_bottom = 3;
    Some(((chat, id), sound_file))
}

/// The message a sound sticker arrives as.
fn sound_sticker_message(sticker: &Sticker) -> Option<wa::Message> {
    let sound = sticker.sound.as_ref()?;
    let upload = stickers::Uploaded {
        file_sha256: stickers::sha_of_hash(&sticker.hash)?,
        ..Default::default()
    };
    let mut message = stickers::sticker_message(&upload, sticker, paths::now_secs() * 1000);
    let mut audio = stickers::sound_message(&stickers::Uploaded::default(), sound);
    audio.file_sha256 = Some(sound.sha256.clone());
    // Stored as the base message: the sticker with its sound, out of the wrapper.
    if let Some(inner) = message.sticker_message.as_option_mut() {
        inner.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
            audio,
        )));
    }
    Some(message)
}

/// A demo sticker's files, made once per temporary folder and read back after that.
fn made(index: usize, demo: &Demo) -> anyhow::Result<Sticker> {
    let dir = paths::stickers_dir();
    std::fs::create_dir_all(&dir)?;
    let cached = dir.join(format!("demo-{index}.webp"));
    let webp = match std::fs::read(&cached) {
        Ok(bytes) => bytes,
        Err(_) => {
            let options = Options {
                caption: demo.caption.to_owned(),
                place: Place::Bottom,
                ..Options::default()
            };
            let picture = Picture::still(art(demo.shape, demo.colors));
            let made = make::make(&picture, &options, demo.sound, &[])?;
            std::fs::write(&cached, &made.webp)?;
            made.webp
        }
    };
    let hash = stickers::filehash(&webp);
    let path = stickers::file_path(&hash);
    if !path.exists() {
        std::fs::write(&path, &webp)?;
    }
    let preview = crate::session::preview_path(&path);
    if !preview.exists() {
        crate::session::write_preview(&webp, 160, &preview)?;
    }
    let mut sticker = Sticker::new(hash.clone(), Origin::Seen);
    sticker.file = Some(path);
    sticker.animated = demo.sound;
    if demo.sound {
        let encoded = sound::encode(&chime(2.5))?;
        let sound_path = stickers::sound_path(&hash);
        std::fs::write(&sound_path, &encoded.ogg)?;
        sticker.sound = Some(Sound {
            media: None,
            sha256: stickers::sha256(&encoded.ogg),
            seconds: encoded.seconds,
            waveform: encoded.waveform,
            file: Some(sound_path),
        });
    }
    Ok(sticker)
}

/// A few seconds of a bright chime: three notes, each fading.
fn chime(seconds: f32) -> Vec<i16> {
    let count = (seconds * RATE as f32) as usize;
    (0..count)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let note = [523.25f32, 659.25, 783.99][((t * 3.0) as usize).min(2)];
            let local = t % (1.0 / 3.0);
            let envelope = (-local * 6.0).exp();
            ((note * t * std::f32::consts::TAU).sin() * envelope * 14_000.0) as i16
        })
        .collect()
}

/// The maker scene's sound: nine seconds of something like applause (noise in bursts).
pub fn maker_sound() -> Decoded {
    let mut state = 0x1234_5678u32;
    let count = 9 * RATE as usize;
    let samples = (0..count)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let t = i as f32 / RATE as f32;
            let swell = 0.55 + 0.45 * (t * 1.7).sin().abs();
            let noise = (state as i32 >> 16) as f32 / 32_768.0;
            (noise * swell * 9_000.0) as i16
        })
        .collect();
    Decoded { samples }
}

/// The maker scene's picture: a sunset over the sea, wider than tall.
pub fn maker_picture() -> Picture {
    let (w, h) = (960u32, 640u32);
    let horizon = 400.0;
    let sun = (600.0f32, 330.0f32, 92.0f32);
    let image = RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let color = if fy < horizon {
            let t = fy / horizon;
            let sky = mix([255, 122, 89], [255, 205, 120], t);
            let d = ((fx - sun.0).powi(2) + (fy - sun.1).powi(2)).sqrt();
            let glow = (1.0 - d / 260.0).clamp(0.0, 1.0).powi(2) * 0.45;
            let sky = mix(sky, [255, 240, 200], glow);
            if d < sun.2 {
                mix(sky, [255, 246, 214], (sun.2 - d).clamp(0.0, 1.0))
            } else {
                sky
            }
        } else {
            let t = (fy - horizon) / (h as f32 - horizon);
            let sea = mix([46, 110, 150], [18, 52, 80], t);
            // The sun's reflection, in broken stripes.
            let width = 70.0 + t * 60.0;
            let stripe = ((fy * 0.35).sin() > 0.2) as u8 as f32;
            let near = (1.0 - (fx - sun.0).abs() / width).clamp(0.0, 1.0);
            mix(sea, [255, 214, 160], near * stripe * 0.7)
        };
        // A dark headland on the left.
        let hill = horizon - 120.0 * (1.0 - (fx / 340.0)).clamp(0.0, 1.0).powf(1.6);
        let color = if fy > hill && fy < horizon + 4.0 && fx < 340.0 {
            [40, 30, 45]
        } else {
            color
        };
        Rgba([color[0], color[1], color[2], 255])
    });
    Picture::still(image)
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [0, 1, 2].map(|i| (f32::from(a[i]) * (1.0 - t) + f32::from(b[i]) * t).round() as u8)
}

/// A shape on a transparent square, with a gradient, a face or a highlight, and a white border.
fn art(shape: Shape, colors: [[u8; 3]; 2]) -> RgbaImage {
    const BORDER: f32 = 13.0;
    RgbaImage::from_fn(512, 512, |x, y| {
        let p = (x as f32 + 0.5 - 256.0, y as f32 + 0.5 - 236.0);
        let d = distance(shape, p);
        let outer = (0.5 - (d - BORDER)).clamp(0.0, 1.0);
        if outer <= 0.0 {
            return Rgba([0, 0, 0, 0]);
        }
        let inner = (0.5 - d).clamp(0.0, 1.0);
        let fill = mix(colors[0], colors[1], y as f32 / 512.0);
        let mut color = mix([255, 255, 255], fill, inner);
        let detail = details(shape, p);
        color = mix(color, [45, 35, 40], detail * inner);
        // A soft highlight at the top left.
        let shine = (1.0 - ((p.0 + 70.0).powi(2) + (p.1 + 90.0).powi(2)).sqrt() / 90.0)
            .clamp(0.0, 1.0)
            * 0.35
            * inner;
        color = mix(color, [255, 255, 255], shine);
        Rgba([color[0], color[1], color[2], (outer * 255.0).round() as u8])
    })
}

/// Signed distance to the shape's edge, in pixels (negative inside), around the canvas middle.
fn distance(shape: Shape, (x, y): (f32, f32)) -> f32 {
    let length = (x * x + y * y).sqrt();
    let angle = y.atan2(x);
    match shape {
        Shape::Smile => length - 170.0,
        Shape::Sun => length - (165.0 + 18.0 * (12.0 * angle).cos()),
        Shape::Flower => length - (150.0 + 34.0 * (6.0 * angle).cos()),
        Shape::Heart => {
            let s = 360.0;
            let (hx, hy) = (x.abs() / s, -y / s + 0.55);
            let d = if hx + hy > 1.0 {
                ((hx - 0.25).powi(2) + (hy - 0.75).powi(2)).sqrt() - 2f32.sqrt() / 4.0
            } else {
                let a = hx * hx + (hy - 1.0).powi(2);
                let m = 0.5 * (hx + hy).max(0.0);
                let b = (hx - m).powi(2) + (hy - m).powi(2);
                a.min(b).sqrt() * (hx - hy).signum()
            };
            d * s
        }
        Shape::Star => star(x, -y + 15.0, 205.0, 0.5) - 16.0,
        Shape::Bubble => {
            let body = rounded_box(x, y + 10.0, 185.0, 135.0, 60.0);
            let tail = ((x + 105.0).powi(2) + (y - 150.0).powi(2)).sqrt() - 42.0;
            body.min(tail)
        }
    }
}

/// Eyes and a smile on the faces (coverage, 0 to 1).
fn details(shape: Shape, (x, y): (f32, f32)) -> f32 {
    if !matches!(shape, Shape::Smile) {
        return 0.0;
    }
    let eye = |cx: f32| 0.5 - (((x - cx).powi(2) / 0.6 + (y + 45.0).powi(2)).sqrt() - 26.0);
    let eyes = eye(-62.0).max(eye(62.0));
    let ring = (((x * x + (y - 5.0).powi(2)).sqrt() - 96.0).abs() - 9.0).max(-(y - 40.0));
    eyes.max(0.5 - ring).clamp(0.0, 1.0)
}

fn rounded_box(x: f32, y: f32, half_w: f32, half_h: f32, radius: f32) -> f32 {
    let qx = x.abs() - half_w + radius;
    let qy = y.abs() - half_h + radius;
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - radius
}

/// A five-pointed star (Inigo Quilez's distance), `r` the points' reach, `rf` how deep the
/// valleys between them are; y grows upwards.
fn star(x: f32, y: f32, r: f32, rf: f32) -> f32 {
    let k1 = (0.809_017_f32, -0.587_785_25_f32);
    let k2 = (-k1.0, k1.1);
    let (mut px, mut py) = (x.abs(), y);
    let d1 = 2.0 * (k1.0 * px + k1.1 * py).max(0.0);
    px -= d1 * k1.0;
    py -= d1 * k1.1;
    let d2 = 2.0 * (k2.0 * px + k2.1 * py).max(0.0);
    px -= d2 * k2.0;
    py -= d2 * k2.1;
    px = px.abs();
    py -= r;
    let ba = (rf * -k1.1, rf * k1.0 - 1.0);
    let h = ((px * ba.0 + py * ba.1) / (ba.0 * ba.0 + ba.1 * ba.1)).clamp(0.0, r);
    let (dx, dy) = (px - ba.0 * h, py - ba.1 * h);
    (dx * dx + dy * dy).sqrt() * (py * ba.0 - px * ba.1).signum()
}
