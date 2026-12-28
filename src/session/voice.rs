//! Voice messages on the wire: a recording encoded to Ogg Opus, uploaded and sent as WhatsApp's
//! phones send them (push-to-talk, with its length and waveform), and the "recording audio"
//! state the other side sees meanwhile.

use std::sync::Arc;

use anyhow::{Context as _, Result};
use whatsapp_rust::prelude::*;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore::types::presence::ChatActivity;
use whatsapp_rust::waproto::whatsapp as wa;

use crate::model::ChatId;
use crate::paths;
use crate::session::{Ingest, MediaFile, media_dir, media_file, media_name};
use crate::stickers::Uploaded;
use crate::stickers::sound::Encoded;

/// What the voice message UI asks of the session.
#[derive(Debug)]
pub enum VoiceCommand {
    /// Encodes, uploads and sends a recording as a voice message.
    Send {
        chat: ChatId,
        samples: Samples,
        quote: Option<crate::model::Quoted>,
    },
    /// Shows "recording audio…" to the chat while the microphone is on, or stops showing it.
    Recording { chat: ChatId, on: bool },
}

impl VoiceCommand {
    /// Commands whose failure is not worth a notice.
    pub(super) fn is_background(&self) -> bool {
        matches!(self, VoiceCommand::Recording { .. })
    }
}

/// Recorded samples at [`crate::playback::voice::RATE`], mono. Logs show only their length.
pub struct Samples(pub Vec<i16>);

impl std::fmt::Debug for Samples {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Samples({})", self.0.len())
    }
}

impl Ingest {
    pub(super) async fn voice_command(
        &self,
        client: &Arc<Client>,
        command: VoiceCommand,
    ) -> Result<()> {
        match command {
            VoiceCommand::Send {
                chat,
                samples,
                quote,
            } => self.send_voice(client, &chat, samples, quote).await,
            VoiceCommand::Recording { chat, on } => {
                let jid: Jid = chat.parse().context("chat id")?;
                let activity = if on {
                    ChatActivity::RecordingAudio
                } else {
                    ChatActivity::Idle
                };
                client
                    .chatstate()
                    .send(&jid, activity)
                    .await
                    .context("recording state")?;
                Ok(())
            }
        }
    }

    async fn send_voice(
        &self,
        client: &Client,
        chat: &str,
        samples: Samples,
        quote: Option<crate::model::Quoted>,
    ) -> Result<()> {
        let samples = samples.0;
        let encoded =
            tokio::task::spawn_blocking(move || crate::stickers::sound::encode_voice(&samples))
                .await
                .context(said!("encode the voice message"))??;
        paths::debug_log(&format!(
            "voice: sending {} s ({} KB)",
            encoded.seconds,
            encoded.ogg.len() / 1024
        ));
        let upload = client
            .upload(encoded.ogg.clone(), MediaType::Audio, Default::default())
            .await
            .context(said!("upload the voice message"))?;
        let message = voice_message(&Uploaded::from(&upload), &encoded);
        let message = match quote {
            Some(quote) => self.quoting(client, chat, &quote, message).await?,
            None => message,
        };
        let id = client.generate_message_id();
        // Kept as the message's download, so its bubble plays without fetching it back.
        let kept = media_file(
            &media_dir(),
            &media_name(chat, id.as_str()),
            &MediaFile::Named("ogg"),
        );
        let placed = kept
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&kept, &encoded.ogg));
        if let Err(error) = placed {
            paths::debug_log(&format!("voice: file not kept: {error}"));
        }
        self.send_as(client, chat, message, id).await
    }
}

/// The message for an uploaded recording, as WhatsApp's phones send voice messages: Ogg Opus,
/// push-to-talk, with its length and waveform.
fn voice_message(upload: &Uploaded, encoded: &Encoded) -> wa::Message {
    let mut audio = wa::message::AudioMessage::default();
    audio.url = Some(upload.url.clone());
    audio.direct_path = Some(upload.direct_path.clone());
    audio.media_key = Some(upload.media_key.clone());
    audio.file_sha256 = Some(upload.file_sha256.clone());
    audio.file_enc_sha256 = Some(upload.file_enc_sha256.clone());
    audio.file_length = Some(upload.file_length);
    audio.media_key_timestamp = Some(upload.media_key_timestamp);
    audio.streaming_sidecar = upload.streaming_sidecar.clone();
    audio.mimetype = Some(crate::stickers::SOUND_MIMETYPE.to_owned());
    audio.seconds = Some(encoded.seconds.max(1));
    audio.ptt = Some(true);
    audio.waveform = Some(encoded.waveform.clone());
    let mut message = wa::Message::default();
    message.audio_message = MessageField::some(audio);
    message
}

#[cfg(test)]
mod tests {
    use crate::session::voice::*;

    #[test]
    fn a_recording_goes_out_as_a_voice_message() {
        // One second of a tone, encoded as a voice message.
        let samples: Vec<i16> = (0..crate::playback::voice::RATE)
            .map(|i| ((i as f32 * 0.05).sin() * 12_000.0) as i16)
            .collect();
        let encoded = crate::stickers::sound::encode_voice(&samples).unwrap();
        assert_eq!(encoded.seconds, 1);
        assert_eq!(encoded.waveform.len(), 64);
        // It plays back through the app's own decoder.
        let decoded = crate::playback::voice::ogg_opus(&encoded.ogg).unwrap();
        assert!(
            decoded.len().abs_diff(samples.len()) < 2_000,
            "{}",
            decoded.len()
        );

        let upload = Uploaded {
            url: "https://mmg.whatsapp.net/v/t62.7117-24/1".into(),
            direct_path: "/v/t62.7117-24/1".into(),
            media_key: vec![1; 32],
            file_enc_sha256: vec![2; 32],
            file_sha256: vec![3; 32],
            file_length: encoded.ogg.len() as u64,
            media_key_timestamp: 1_700_000_000,
            streaming_sidecar: None,
        };
        let message = voice_message(&upload, &encoded);
        let audio = message.audio_message.as_option().unwrap();
        assert_eq!(audio.ptt, Some(true));
        assert_eq!(audio.seconds, Some(1));
        assert_eq!(audio.mimetype.as_deref(), Some("audio/ogg; codecs=opus"));
        assert_eq!(audio.waveform.as_deref(), Some(&encoded.waveform[..]));
        // The app shows it as a voice message with its waveform.
        match crate::convert::body_of(&message) {
            crate::model::Body::Audio {
                seconds,
                voice,
                waveform,
            } => {
                assert_eq!((seconds, voice), (1, true));
                assert_eq!(waveform.as_deref(), Some(&encoded.waveform[..]));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn recordings_never_print_their_samples() {
        let command = VoiceCommand::Send {
            chat: "x".into(),
            samples: Samples(vec![7; 24_000]),
            quote: None,
        };
        let printed = format!("{command:?}");
        assert!(printed.contains("Samples(24000)"), "{printed}");
        assert!(
            VoiceCommand::Recording {
                chat: "x".into(),
                on: true
            }
            .is_background()
        );
        assert!(!command.is_background());
    }
}
