//! What makes an update trusted: an ed25519 signature, by the release key built in here, over a
//! release's version and the SHA-256 of the `chigosapp.exe` inside its zip. The SHA-256 published
//! next to the zip only proves the download is whole: whoever can publish a zip can publish its
//! hash. Signing the executable (not the zip) lets the copy waiting in the update folder be checked
//! again right before it runs.
//!
//! The private half never goes in the repository. The release workflow keeps it in the
//! `UPDATE_SIGNING_KEY` secret (base64 of the 32-byte seed) and signs with `--sign-release`.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::signature::{ED25519, Ed25519KeyPair, UnparsedPublicKey};
use sha2::{Digest, Sha256};

use crate::update::{EXE_NAME, zip};

/// The public half of the ed25519 key that signs releases.
pub const RELEASE_KEY: [u8; 32] = [
    124, 102, 173, 26, 230, 155, 232, 17, 51, 206, 35, 91, 191, 77, 51, 205, 194, 160, 61, 41, 231,
    142, 26, 190, 113, 22, 194, 5, 11, 48, 181, 41,
];

/// The environment variable `--sign-release` reads the seed from.
const SEED_VARIABLE: &str = "CHIGOSAPP_SIGNING_KEY";

/// What a release's signature covers: its version and its executable's SHA-256. The version is
/// in it so an older signed build published under a newer tag (a downgrade) does not pass.
pub fn manifest(version: &str, exe_sha256: &str) -> Vec<u8> {
    format!("chigosapp-update\n{version}\n{exe_sha256}\n").into_bytes()
}

/// Lowercase hex SHA-256.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Checks `signature` (base64, as [`sign`] writes it) over `data` against the public key `key`.
pub fn verify(key: &[u8; 32], data: &[u8], signature: &str) -> anyhow::Result<()> {
    let signature = STANDARD
        .decode(signature.trim())
        .context("the signature is not base64")?;
    if signature.len() != 64 {
        bail!("the signature has {} bytes, not 64", signature.len());
    }
    UnparsedPublicKey::new(&ED25519, key)
        .verify(data, &signature)
        .map_err(|_| anyhow!("the signature does not match"))
}

/// The base64 signature of `data` by the ed25519 key whose 32-byte seed is `seed` (base64).
pub fn sign(seed: &str, data: &[u8]) -> anyhow::Result<String> {
    let seed = STANDARD
        .decode(seed.trim())
        .ok()
        .filter(|bytes| bytes.len() == 32)
        .ok_or_else(|| anyhow!("the signing key must be a base64 32-byte seed"))?;
    let key = Ed25519KeyPair::from_seed_unchecked(&seed)
        .map_err(|error| anyhow!("bad signing key: {error}"))?;
    Ok(STANDARD.encode(key.sign(data).as_ref()))
}

/// `--sign-release <zip>` in the release workflow: writes `<zip>.sig`, the signature of this
/// build's version and the SHA-256 of the `chigosapp.exe` in the zip, with the seed in
/// `CHIGOSAPP_SIGNING_KEY`. It refuses a zip whose executable is not this very build (the version
/// signed is this build's), and a key other than the one built in, so a bad release fails here
/// and not on people's computers. Reading the executable back out of the zip also proves the
/// updater's zip reader understands the archive the workflow made.
pub fn sign_release(zip_path: &Path) -> anyhow::Result<PathBuf> {
    let seed =
        std::env::var(SEED_VARIABLE).with_context(|| format!("{SEED_VARIABLE} is not set"))?;
    let archive =
        std::fs::read(zip_path).with_context(|| format!("reading {}", zip_path.display()))?;
    let exe = zip::extract(&archive, EXE_NAME)?;
    let me = std::env::current_exe().context("finding this executable")?;
    let mine = std::fs::read(&me).with_context(|| format!("reading {}", me.display()))?;
    if exe != mine {
        bail!(
            "the {EXE_NAME} in {} is not this build ({})",
            zip_path.display(),
            me.display()
        );
    }
    let data = manifest(env!("CARGO_PKG_VERSION"), &sha256_hex(&exe));
    let signature = sign(&seed, &data)?;
    verify(&RELEASE_KEY, &data, &signature)
        .with_context(|| format!("{SEED_VARIABLE} is not the key this build trusts"))?;
    let mut out = zip_path.as_os_str().to_owned();
    out.push(".sig");
    let out = PathBuf::from(out);
    std::fs::write(&out, signature).with_context(|| format!("writing {}", out.display()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    use crate::update::sign::{RELEASE_KEY, manifest, sha256_hex, sign, verify};

    fn public(seed: [u8; 32]) -> [u8; 32] {
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        pair.public_key().as_ref().try_into().unwrap()
    }

    #[test]
    fn only_data_signed_with_the_key_passes() {
        let seed = STANDARD.encode([7u8; 32]);
        let key = public([7u8; 32]);
        let data = b"the release".to_vec();
        let signature = sign(&seed, &data).unwrap();
        assert!(verify(&key, &data, &signature).is_ok());
        assert!(verify(&key, &data, &format!("{signature}\r\n")).is_ok());
        assert!(verify(&key, b"another release", &signature).is_err());
        assert!(verify(&public([8u8; 32]), &data, &signature).is_err());
        assert!(verify(&key, &data, "not base64!").is_err());
        assert!(verify(&key, &data, "c2hvcnQ=").is_err());
        assert!(
            verify(&RELEASE_KEY, &data, &signature).is_err(),
            "a test key is not the release key"
        );
        assert!(sign("c2hvcnQ=", &data).is_err(), "a seed must be 32 bytes");
    }

    #[test]
    fn a_signature_is_bound_to_its_version() {
        let seed = STANDARD.encode([9u8; 32]);
        let key = public([9u8; 32]);
        let hash = sha256_hex(b"chigosapp.exe");
        let signed = sign(&seed, &manifest("0.2.0", &hash)).unwrap();
        assert!(verify(&key, &manifest("0.2.0", &hash), &signed).is_ok());
        assert!(verify(&key, &manifest("0.9.0", &hash), &signed).is_err());
        assert!(verify(&key, &manifest("0.2.0", &sha256_hex(b"other")), &signed).is_err());
    }

    #[test]
    fn hashes_are_lowercase_hex() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
