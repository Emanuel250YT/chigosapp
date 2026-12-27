//! One file out of a release zip, as the release workflow's `Compress-Archive` writes it: the
//! central directory says where the file is, and its data is stored or deflated. Only what that
//! needs, with sizes capped, so a damaged or hostile archive fails instead of filling memory.

use std::io::Read;

use anyhow::{anyhow, bail};

/// No release is near this; anything bigger is not ours.
pub const MOST_BYTES: usize = 200 << 20;

fn u16_at(data: &[u8], at: usize) -> anyhow::Result<usize> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| anyhow!("the zip is cut short"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]) as usize)
}

fn u32_at(data: &[u8], at: usize) -> anyhow::Result<u32> {
    let bytes = data
        .get(at..at + 4)
        .ok_or_else(|| anyhow!("the zip is cut short"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// The file called `name` (in any folder, any case) from `zip`.
pub fn extract(zip: &[u8], name: &str) -> anyhow::Result<Vec<u8>> {
    extract_at_most(zip, name, MOST_BYTES)
}

/// [`extract`], refusing a file of more than `most` bytes (packed or not) before unpacking it.
pub fn extract_at_most(zip: &[u8], name: &str, most: usize) -> anyhow::Result<Vec<u8>> {
    const END: u32 = 0x0605_4b50;
    const ENTRY: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    // The end record sits in the last 22 bytes plus a comment of at most 64 KiB.
    let search_from = zip.len().saturating_sub(22 + 0xffff);
    let end = (search_from..zip.len().saturating_sub(21))
        .rev()
        .find(|&at| u32_at(zip, at).is_ok_and(|signature| signature == END))
        .ok_or_else(|| anyhow!("not a zip"))?;
    let entries = u16_at(zip, end + 10)?;
    let mut at = u32_at(zip, end + 16)? as usize;
    for _ in 0..entries {
        if u32_at(zip, at)? != ENTRY {
            bail!("the zip's directory is damaged");
        }
        let method = u16_at(zip, at + 10)?;
        let crc = u32_at(zip, at + 16)?;
        let packed = u32_at(zip, at + 20)? as usize;
        let size = u32_at(zip, at + 24)? as usize;
        let name_len = u16_at(zip, at + 28)?;
        let extra_len = u16_at(zip, at + 30)?;
        let comment_len = u16_at(zip, at + 32)?;
        let local = u32_at(zip, at + 42)? as usize;
        let path = zip
            .get(at + 46..at + 46 + name_len)
            .ok_or_else(|| anyhow!("the zip is cut short"))?;
        at += 46 + name_len + extra_len + comment_len;
        let path = String::from_utf8_lossy(path);
        let file = path.rsplit(['/', '\\']).next().unwrap_or_default();
        if !file.eq_ignore_ascii_case(name) {
            continue;
        }
        if size > most || packed > most {
            bail!("{name} in the zip is {size} bytes");
        }
        if u32_at(zip, local)? != LOCAL {
            bail!("the zip's entry for {name} is damaged");
        }
        let start = local + 30 + u16_at(zip, local + 26)? + u16_at(zip, local + 28)?;
        let data = zip
            .get(start..start + packed)
            .ok_or_else(|| anyhow!("the zip is cut short"))?;
        let mut out = Vec::with_capacity(size);
        match method {
            0 => out.extend_from_slice(data),
            8 => {
                flate2::read::DeflateDecoder::new(data)
                    .take(size as u64 + 1)
                    .read_to_end(&mut out)?;
            }
            other => bail!("{name} is packed with method {other}"),
        }
        let mut check = flate2::Crc::new();
        check.update(&out);
        if out.len() != size || check.sum() != crc {
            bail!("{name} in the zip is damaged");
        }
        return Ok(out);
    }
    bail!("the zip has no {name}")
}

/// A zip as `Compress-Archive` writes one, for tests: a folder, then the files, each deflated or
/// stored.
#[cfg(test)]
pub fn build(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
    use std::io::Write;
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data, deflate) in files {
        let packed = if *deflate {
            let mut encoder =
                flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(data).unwrap();
            encoder.finish().unwrap()
        } else {
            data.to_vec()
        };
        let mut crc = flate2::Crc::new();
        crc.update(data);
        let method: u16 = if *deflate { 8 } else { 0 };
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&[20, 0, 0, 0]);
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&crc.sum().to_le_bytes());
        out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&packed);

        directory.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        directory.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
        directory.extend_from_slice(&method.to_le_bytes());
        directory.extend_from_slice(&[0; 4]);
        directory.extend_from_slice(&crc.sum().to_le_bytes());
        directory.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
        directory.extend_from_slice(&[0; 12]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&directory);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use crate::update::zip::{build, extract};

    #[test]
    fn the_executable_comes_out_of_the_release_zip() {
        let program: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let archive = build(&[
            ("Chigosapp/README.txt", b"read me", false),
            ("Chigosapp/chigosapp.exe", &program, true),
            ("Chigosapp/LICENSE", b"MIT", true),
        ]);
        assert_eq!(extract(&archive, "chigosapp.exe").unwrap(), program);
        assert_eq!(extract(&archive, "readme.txt").unwrap(), b"read me");
        assert!(extract(&archive, "missing.exe").is_err());
        let mut damaged = archive.clone();
        let middle = damaged.len() / 3;
        damaged[middle] ^= 0xff;
        assert!(extract(&damaged, "chigosapp.exe").is_err());
        assert!(extract(b"not a zip at all, not even close to one", "chigosapp.exe").is_err());
        assert!(extract(&archive[..archive.len() / 2], "chigosapp.exe").is_err());
    }
}
