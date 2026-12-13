//! The speech model transcripts need: whisper's multilingual "small" model, quantized (190 MB),
//! downloaded once from Hugging Face when the person agrees, checked against its SHA-256 and
//! kept in the data folder. Nothing else is ever sent anywhere: the download asks for the file
//! and nothing more.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::paths;

pub const FILE_NAME: &str = "ggml-small-q5_1.bin";
const URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin";
/// The file's size and SHA-256, as Hugging Face lists them.
pub const SIZE: u64 = 190_085_487;
const SHA256: &str = "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb";

/// "190 MB", for the question and the button.
pub fn size_label() -> String {
    format!("{} MB", (SIZE + 500_000) / 1_000_000)
}

/// Where the model lives: `<data>\models`. Demo runs never download one.
pub fn dir() -> PathBuf {
    paths::data_dir().join("models")
}

pub fn path() -> PathBuf {
    dir().join(FILE_NAME)
}

/// The model is on disk (it was checked when it was downloaded).
pub fn ready() -> bool {
    std::fs::metadata(path()).is_ok_and(|m| m.is_file() && m.len() == SIZE)
}

/// A download going on in the background.
pub struct Download {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    received: AtomicU64,
    cancel: AtomicBool,
    /// `None` while it runs; then how it ended.
    outcome: Mutex<Option<Result<(), String>>>,
}

impl Download {
    /// Starts downloading into [`dir`]; `wake` runs as it moves on and when it ends.
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let shared: Arc<Shared> = Arc::default();
        let worker = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("speech-model".into())
            .spawn(move || {
                let result = fetch(&dir(), &worker, &wake);
                match &result {
                    Ok(()) => paths::debug_log("transcribe: speech model downloaded and checked"),
                    Err(error) => {
                        paths::debug_log(&format!("transcribe: model download failed: {error:#}"))
                    }
                }
                *worker.outcome.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(result.map_err(|error| reason(&error)));
                wake();
            });
        if spawned.is_err() {
            *shared.outcome.lock().unwrap_or_else(|p| p.into_inner()) =
                Some(Err(t!("The download could not start.").to_owned()));
        }
        Self { shared }
    }

    /// How far it got, 0 to 1.
    pub fn progress(&self) -> f32 {
        (self.shared.received.load(Ordering::Relaxed) as f64 / SIZE as f64).clamp(0.0, 1.0) as f32
    }

    /// `None` while it runs.
    pub fn outcome(&self) -> Option<Result<(), String>> {
        self.shared
            .outcome
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn fetch(dir: &Path, shared: &Shared, wake: &impl Fn()) -> Result<()> {
    std::fs::create_dir_all(dir).context("create the models folder")?;
    let target = dir.join(FILE_NAME);
    let part = dir.join(format!("{FILE_NAME}.part"));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .tls_config(whatsapp_rust::http::UreqHttpClient::tls_config_builder().build())
        .user_agent("chigosapp")
        .build()
        .new_agent();
    let response = agent.get(URL).call().context("ask for the model")?;
    let mut body = response.into_body();
    let mut reader = body.with_config().limit(SIZE + 1).reader();
    let mut file = std::fs::File::create(&part).context("create the model file")?;
    let mut hasher = Sha256::new();
    let mut received = 0u64;
    let mut chunk = vec![0u8; 256 * 1024];
    let mut last_wake = 0u64;
    loop {
        if shared.cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&part);
            bail!("cancelled");
        }
        let read = reader.read(&mut chunk).context("download the model")?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
        file.write_all(&chunk[..read]).context("write the model")?;
        received += read as u64;
        shared.received.store(received, Ordering::Relaxed);
        if received - last_wake >= 2 * 1024 * 1024 {
            last_wake = received;
            wake();
        }
    }
    file.flush().context("write the model")?;
    drop(file);
    let checked = check(received, &hex(&hasher.finalize()));
    if let Err(error) = checked {
        let _ = std::fs::remove_file(&part);
        return Err(error);
    }
    std::fs::rename(&part, &target).context("keep the model")?;
    Ok(())
}

/// The file is the one listed: its size and its SHA-256.
fn check(size: u64, sha256: &str) -> Result<()> {
    ensure!(
        size == SIZE,
        "the model arrived with {size} bytes, not {SIZE}"
    );
    ensure!(sha256 == SHA256, "the model's checksum does not match");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What a failed download says on screen (the error itself stays in English, for the log).
fn reason(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let shown = if text.contains("cancelled") {
        t!("The download was cancelled.")
    } else if text.contains("checksum") || text.contains("bytes, not") {
        t!("The model that arrived was damaged. Try again.")
    } else if text.contains("write") || text.contains("create") || text.contains("keep") {
        t!("The model could not be saved. Is the disk full?")
    } else {
        t!("The model could not be downloaded. Check the connection and try again.")
    };
    shown.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_file_is_kept() {
        assert!(check(SIZE, SHA256).is_ok());
        assert!(check(SIZE - 1, SHA256).is_err());
        assert!(check(SIZE, &"0".repeat(64)).is_err());
        assert_eq!(hex(&[0x00, 0xab, 0x10]), "00ab10");
        assert_eq!(size_label(), "190 MB");
        // Tests never look at the real data folder.
        assert!(path().starts_with(std::env::temp_dir()));
    }

    /// Downloads the real model (190 MB) into the folder `CHIGOSAPP_MODEL_DOWNLOAD_DIR` names:
    /// `cargo test downloads_the_real_model -- --ignored`.
    #[test]
    #[ignore = "downloads 190 MB"]
    fn downloads_the_real_model() {
        let dir = std::env::var_os("CHIGOSAPP_MODEL_DOWNLOAD_DIR").expect("a folder");
        let dir = std::path::PathBuf::from(dir);
        let shared = Shared::default();
        fetch(&dir, &shared, &|| {}).unwrap();
        let file = dir.join(FILE_NAME);
        assert_eq!(std::fs::metadata(&file).unwrap().len(), SIZE);
        assert!(!dir.join(format!("{FILE_NAME}.part")).exists());
        assert_eq!(shared.received.load(Ordering::Relaxed), SIZE);
    }
}
