//! What the store keeps about voice messages and audio beyond the message itself: the waveform
//! worked out from the file when the message carried none, and the transcript made on this
//! computer. Rows go with their message (triggers on `messages`).

use std::sync::Arc;

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::db::{Batch, Db};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS audio_extras (
    chat TEXT NOT NULL,
    id TEXT NOT NULL,
    waveform BLOB,
    transcript TEXT,
    language TEXT,
    PRIMARY KEY (chat, id)
) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS audio_extras_drop AFTER DELETE ON messages BEGIN
    DELETE FROM audio_extras WHERE chat = old.chat AND id = old.id;
END;
CREATE TRIGGER IF NOT EXISTS audio_extras_move AFTER UPDATE OF chat ON messages BEGIN
    UPDATE OR REPLACE audio_extras SET chat = new.chat WHERE chat = old.chat AND id = old.id;
END;
";

/// A transcript made here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transcript {
    pub text: String,
    /// The language whisper detected (`es`), when it said.
    pub language: Option<String>,
}

/// What is stored for one audio message.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioExtras {
    /// 64 levels from 0 to 100, worked out from the downloaded file.
    pub waveform: Option<Arc<[u8]>>,
    pub transcript: Option<Transcript>,
}

impl Db {
    pub fn audio_extras(&self, chat: &str, id: &str) -> Result<AudioExtras> {
        let row = self
            .lock()
            .query_row(
                "SELECT waveform, transcript, language FROM audio_extras
                 WHERE chat = ?1 AND id = ?2",
                params![chat, id],
                |row| {
                    Ok((
                        row.get::<_, Option<Vec<u8>>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((waveform, text, language)) = row else {
            return Ok(AudioExtras::default());
        };
        Ok(AudioExtras {
            waveform: waveform.filter(|w| !w.is_empty()).map(Arc::from),
            transcript: text.map(|text| Transcript { text, language }),
        })
    }
}

impl Batch<'_> {
    pub fn set_audio_waveform(&self, chat: &str, id: &str, waveform: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audio_extras (chat, id, waveform) VALUES (?1, ?2, ?3)
             ON CONFLICT (chat, id) DO UPDATE SET waveform = excluded.waveform",
            params![chat, id, waveform],
        )?;
        Ok(())
    }

    pub fn set_transcript(&self, chat: &str, id: &str, transcript: &Transcript) -> Result<()> {
        self.conn.execute(
            "INSERT INTO audio_extras (chat, id, transcript, language) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (chat, id) DO UPDATE
             SET transcript = excluded.transcript, language = excluded.language",
            params![chat, id, transcript.text, transcript.language],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::db::audio::*;
    use crate::db::{Db, Stored};
    use crate::model::Status;

    fn store_voice(db: &Db, chat: &str, id: &str) {
        let mut message = whatsapp_rust::waproto::whatsapp::Message::default();
        message.audio_message = whatsapp_rust::prelude::MessageField::some({
            let mut audio = whatsapp_rust::waproto::whatsapp::message::AudioMessage::default();
            audio.seconds = Some(3);
            audio.ptt = Some(true);
            audio
        });
        db.write(|b| {
            b.insert_message(&Stored {
                chat,
                id,
                sender: chat,
                push_name: None,
                from_me: false,
                ts: 100,
                status: Status::None,
                raw: Some(&message),
                notice: None,
            })
        })
        .unwrap();
    }

    #[test]
    fn transcripts_and_waveforms_are_kept_and_go_with_their_message() {
        let db = Db::memory().unwrap();
        let chat = "5491111111111@s.whatsapp.net";
        store_voice(&db, chat, "A1");
        assert_eq!(db.audio_extras(chat, "A1").unwrap(), AudioExtras::default());

        let transcript = Transcript {
            text: "Hola, ¿cómo estás?".into(),
            language: Some("es".into()),
        };
        db.write(|b| b.set_transcript(chat, "A1", &transcript))
            .unwrap();
        db.write(|b| b.set_audio_waveform(chat, "A1", &[10, 50, 100]))
            .unwrap();
        let extras = db.audio_extras(chat, "A1").unwrap();
        assert_eq!(extras.transcript.as_ref(), Some(&transcript));
        assert_eq!(extras.waveform.as_deref(), Some(&[10u8, 50, 100][..]));

        // Writing one keeps the other.
        db.write(|b| b.set_audio_waveform(chat, "A1", &[1, 2]))
            .unwrap();
        assert_eq!(
            db.audio_extras(chat, "A1").unwrap().transcript,
            Some(transcript)
        );

        // Clearing the chat takes them along.
        db.write(|b| b.clear_chat(chat, None)).unwrap();
        assert_eq!(db.audio_extras(chat, "A1").unwrap(), AudioExtras::default());

        // So does logging out.
        store_voice(&db, chat, "A2");
        db.write(|b| b.set_audio_waveform(chat, "A2", &[5]))
            .unwrap();
        db.wipe().unwrap();
        assert_eq!(db.audio_extras(chat, "A2").unwrap(), AudioExtras::default());
    }
}
