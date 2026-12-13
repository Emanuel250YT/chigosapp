//! Demo scenes for voice messages: recording one, the player in bubbles (both sides, a group,
//! an audio file whose waveform comes from its file), transcripts and the speech model question.
//! No microphone, no model: levels and transcripts are made up.

use std::time::{Duration, Instant};

use whatsapp_rust::prelude::MessageField;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::app::{App, Media};
use crate::db::{Stored, Transcript};
use crate::demo::{FUTBOL, LEO, MAMA, ME, NICO};
use crate::model::{Body, Status};
use crate::paths;
use crate::voice_note::Recording;
use crate::voice_note::record::Recorder;
use crate::voice_note::waveform::speech_like;

pub fn enter(app: &mut App, scene: &str) {
    match scene {
        "voice-record" => record(app),
        "voice-group" => group(app),
        "voice-transcript" => transcript(app),
        "voice-model" => {
            if let Some(key) = mamas_voice_note(app) {
                app.voice_notes.asking = Some(key);
            }
        }
        _ => {}
    }
}

/// A voice message as phones send them: its length and the levels they drew.
pub fn voice(seconds: u32, seed: u32) -> wa::Message {
    let mut message = wa::Message::default();
    message.audio_message = MessageField::some({
        let mut audio = wa::message::AudioMessage::default();
        audio.seconds = Some(seconds);
        audio.ptt = Some(true);
        audio.waveform = Some(speech_like(seed, 64));
        audio
    });
    message
}

/// `voice-record`: seven seconds into a voice message for Mamá.
fn record(app: &mut App) {
    let levels = speech_like(11, 140)
        .into_iter()
        .map(|level| f32::from(level) / 100.0)
        .collect();
    app.voice_notes.recording = Some(Recording {
        chat: MAMA.to_owned(),
        recorder: Recorder::demo(levels, Duration::from_secs(7)),
        announced: Instant::now(),
    });
}

/// Mamá's 47-second voice message from the demo's messages.
fn mamas_voice_note(app: &App) -> Option<(String, String)> {
    app.messages
        .iter()
        .find(|m| m.chat == MAMA && matches!(m.body, Body::Audio { .. }))
        .map(|m| (m.chat.clone(), m.id.clone()))
}

fn put(
    app: &App,
    chat: &str,
    id: &str,
    sender: &str,
    ago: i64,
    message: &wa::Message,
    status: Status,
) {
    let _ = app.db.write(|b| {
        b.insert_message(&Stored {
            chat,
            id,
            sender,
            push_name: None,
            from_me: sender == ME,
            ts: paths::now_secs() - ago,
            status,
            raw: Some(message),
            notice: None,
        })
    });
}

/// `voice-group`: in the football group, Nico's voice message (his name on it), our answer
/// quoting it (read), and Leo's audio file, whose waveform is worked out from the file.
fn group(app: &mut App) {
    put(
        app,
        FUTBOL,
        "DEMOVOICENICO",
        NICO,
        300,
        &voice(12, 5),
        Status::None,
    );
    let mut answer = voice(21, 9);
    if let Some(audio) = answer.audio_message.as_option_mut() {
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("DEMOVOICENICO".to_owned());
        context.participant = Some(NICO.to_owned());
        context.quoted_message = MessageField::some(voice(12, 5));
        audio.context_info = MessageField::some(context);
    }
    put(app, FUTBOL, "DEMOVOICEME", ME, 200, &answer, Status::Read);

    // An audio file carries no levels: they come from the file once it is downloaded.
    let file = std::env::temp_dir()
        .join("chigosapp-demo")
        .join("audio-file.ogg");
    let seconds = speech_file(&file, 9).unwrap_or(0);
    let mut song = wa::Message::default();
    song.audio_message = MessageField::some({
        let mut audio = wa::message::AudioMessage::default();
        audio.seconds = Some(seconds);
        audio.ptt = Some(false);
        audio
    });
    put(app, FUTBOL, "DEMOAUDIOLEO", LEO, 100, &song, Status::None);
    if seconds > 0 {
        app.media.insert(
            (FUTBOL.to_owned(), "DEMOAUDIOLEO".to_owned()),
            Media::Ready(file),
        );
    }
    app.reload();
    app.reload_open_chat();
    app.scroll_to_bottom = 3;
}

/// Writes `seconds` of sound that rises and falls like speech as Ogg Opus; returns its length.
pub(super) fn speech_file(path: &std::path::Path, seconds: usize) -> Option<u32> {
    let rate = crate::playback::voice::RATE as usize;
    let mut state = 0x2545_f491_u32;
    let samples: Vec<i16> = (0..rate * seconds)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let noise = (state % 2000) as f32 / 1000.0 - 1.0;
            let t = i as f32 / rate as f32;
            // Syllables of about a fifth of a second, louder phrases every few seconds.
            let syllable = (t * 5.0 * std::f32::consts::PI).sin().abs();
            let phrase = 0.35 + 0.65 * (t * 0.9).sin().abs();
            (noise * syllable * phrase * 14_000.0) as i16
        })
        .collect();
    let encoded = crate::stickers::sound::encode_voice(&samples).ok()?;
    std::fs::create_dir_all(path.parent()?).ok()?;
    std::fs::write(path, &encoded.ogg).ok()?;
    Some(encoded.seconds)
}

/// `voice-transcript`: Mamá's voice message with its transcript, and ours being transcribed.
fn transcript(app: &mut App) {
    put(
        app,
        MAMA,
        "DEMOVOICEMINE",
        ME,
        120,
        &voice(9, 21),
        Status::Read,
    );
    app.reload();
    app.reload_open_chat();
    app.scroll_to_bottom = 3;
    if let Some(key) = mamas_voice_note(app) {
        app.voice_notes.demo_transcript(
            key,
            Transcript {
                text: "Hola hijo, ¿cómo estás? Te quería avisar que el domingo hacemos un \
                       asado en casa de la abuela. Traé las bebidas y no te olvides del pan, \
                       que la otra vez nos quedamos sin. Un beso grande."
                    .to_owned(),
                language: Some("es".to_owned()),
            },
        );
    }
    app.voice_notes
        .demo_in_progress((MAMA.to_owned(), "DEMOVOICEMINE".to_owned()), 40);
}
