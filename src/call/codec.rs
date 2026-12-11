//! Group calls take and give coded audio, so each participant is decoded on its own and can
//! have a volume; the library's own path would hand over one mix.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use whatsapp_rust::voip::audio::WaOpusDecoder;
use whatsapp_rust::voip::{AudioCodec, AudioRtpProfile, EncodedAudioFrame};
use whatsapp_rust::wacore::voip::rtp::RTP_PAYLOAD_TYPE_MLOW_RED;
use whatsapp_rust::wacore::voip::{MlowDecoder, MlowEncoder};

use crate::call::mixer::Mixer;
use crate::model::bare_jid;
use crate::paths;

/// The endpoints for `encoded_audio(AudioFormat::MLOW_16KHZ_60MS, ..)`: the microphone, coded
/// as MLOW, and a sink that decodes every participant into `mixer` under their JID.
pub fn group_bridge(
    mic: async_channel::Receiver<Vec<i16>>,
    mixer: Arc<Mixer>,
) -> std::io::Result<(
    async_channel::Receiver<Bytes>,
    async_channel::Sender<EncodedAudioFrame>,
)> {
    let (coded_tx, coded_rx) = async_channel::bounded::<Bytes>(3);
    let (frames_tx, frames_rx) = async_channel::bounded::<EncodedAudioFrame>(64);
    std::thread::Builder::new()
        .name("call-encode".into())
        .spawn(move || {
            let mut encoder = MlowEncoder::new();
            let mut packet = Vec::new();
            while let Ok(pcm) = mic.recv_blocking() {
                match encoder.encode_i16_into(&pcm, &mut packet) {
                    Ok(()) => {
                        if coded_tx
                            .send_blocking(Bytes::copy_from_slice(&packet))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(error) => paths::debug_log(&format!("call: encode: {error:?}")),
                }
            }
        })?;
    std::thread::Builder::new()
        .name("call-decode".into())
        .spawn(move || {
            let mut voices: HashMap<String, Voice> = HashMap::new();
            while let Ok(frame) = frames_rx.recv_blocking() {
                let Some(sender) = frame.sender.as_ref() else {
                    continue;
                };
                let key = bare_jid(&sender.to_string());
                let voice = voices.entry(key.clone()).or_insert_with(Voice::new);
                if let Some(pcm) = voice.decode(&frame) {
                    mixer.push(&key, &pcm);
                }
            }
        })?;
    Ok((coded_rx, frames_tx))
}

/// One participant's decoders: these codecs keep state between packets, so two speakers can
/// never share one.
struct Voice {
    mlow: MlowDecoder,
    opus: Option<WaOpusDecoder>,
}

impl Voice {
    fn new() -> Self {
        Self {
            mlow: MlowDecoder::new(),
            opus: None,
        }
    }

    fn decode(&mut self, frame: &EncodedAudioFrame) -> Option<Vec<i16>> {
        match frame.codec {
            AudioCodec::Mlow => {
                self.mlow
                    .set_redundancy(i32::from(frame.payload_type == RTP_PAYLOAD_TYPE_MLOW_RED));
                Some(
                    self.mlow
                        .decode(&frame.data)
                        .into_iter()
                        .map(|s| (s * 32_767.0).clamp(-32_768.0, 32_767.0) as i16)
                        .collect(),
                )
            }
            AudioCodec::Opus => {
                if self.opus.is_none() {
                    self.opus = WaOpusDecoder::new()
                        .inspect_err(|e| paths::debug_log(&format!("call: opus decoder: {e}")))
                        .ok();
                }
                let decoder = self.opus.as_mut()?;
                // Opus inside WhatsApp's MLOW profile has its first byte rewritten.
                let escaped = frame.format.rtp_profile == AudioRtpProfile::Mlow;
                let pcm = if escaped {
                    decoder.decode_mlow_escape(&frame.data)
                } else {
                    decoder.decode(&frame.data)
                };
                pcm.inspect_err(|e| paths::debug_log(&format!("call: opus decode: {e}")))
                    .ok()
                    .map(<[i16]>::to_vec)
            }
            _ => None,
        }
    }
}
