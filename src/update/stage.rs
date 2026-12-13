//! The update folder (`%LOCALAPPDATA%\Chigosapp\update`): a verified new `chigosapp.exe` waiting
//! to replace the running one, its signature, and its version, written last so a half-written
//! update never counts. Nothing of it ever sits next to the installed executable.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;

use crate::update::{EXE_NAME, newer, sign};

const SIGNATURE: &str = "chigosapp.exe.sig";
const VERSION: &str = "version";
const PART: &str = "chigosapp.exe.part";
/// The version a helper could not put in place, so it is not downloaded again and again.
const FAILED: &str = "failed";

pub fn dir() -> PathBuf {
    crate::paths::data_dir().join("update")
}

pub fn exe(dir: &Path) -> PathBuf {
    dir.join(EXE_NAME)
}

/// Keeps a verified `exe` of `version` with its signature, in place of anything staged before.
pub fn write(dir: &Path, version: &str, exe: &[u8], signature: &str) -> anyhow::Result<()> {
    clear(dir);
    std::fs::create_dir_all(dir).context("creating the update folder")?;
    let part = dir.join(PART);
    std::fs::write(&part, exe).context("writing the new version")?;
    std::fs::rename(&part, self::exe(dir))
        .context("putting the new version in the update folder")?;
    std::fs::write(dir.join(SIGNATURE), signature).context("writing the signature")?;
    std::fs::write(dir.join(VERSION), version).context("writing the version")?;
    Ok(())
}

/// The version staged, if any (not checked).
pub fn version(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(VERSION)).ok()?;
    let version = text.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

/// The version staged when it is newer than `current` and its executable still carries `key`'s
/// signature: checked again right before it runs, since the file waited on disk.
pub fn ready(dir: &Path, current: &str, key: &[u8; 32]) -> anyhow::Result<Option<String>> {
    let Some(version) = version(dir) else {
        return Ok(None);
    };
    if !newer(&version, current) {
        return Ok(None);
    }
    let exe = std::fs::read(self::exe(dir)).context("reading the staged update")?;
    let signature =
        std::fs::read_to_string(dir.join(SIGNATURE)).context("reading the staged signature")?;
    sign::verify(
        key,
        &sign::manifest(&version, &sign::sha256_hex(&exe)),
        &signature,
    )
    .with_context(|| format!("the staged {version} is not signed by the release key"))?;
    Ok(Some(version))
}

/// Deletes what the folder holds but the failed marker. Returns whether it is all gone: the
/// executable cannot go while a helper still runs from it.
pub fn clear(dir: &Path) -> bool {
    // The version first: whatever else stays behind no longer counts as an update.
    let mut gone = true;
    for name in [VERSION, SIGNATURE, PART, EXE_NAME] {
        let path = dir.join(name);
        if path.exists() && std::fs::remove_file(&path).is_err() {
            gone = false;
        }
    }
    gone
}

/// [`clear`] on a thread of its own, retrying for a while: after an update the helper that
/// started this copy may still be on its way out, holding its executable.
pub fn clear_soon(dir: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("chigosapp-update-clean".into())
        .spawn(move || {
            for _ in 0..20 {
                if clear(&dir) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            crate::paths::debug_log("update: could not empty the update folder yet");
        });
    if let Err(error) = spawned {
        crate::paths::debug_log(&format!("update: no cleaning thread: {error}"));
    }
}

pub fn mark_failed(dir: &Path, version: &str) {
    let _ = std::fs::write(dir.join(FAILED), version);
}

/// The last version a helper could not install.
pub fn failed(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(FAILED))
        .ok()
        .map(|text| text.trim().to_owned())
}
