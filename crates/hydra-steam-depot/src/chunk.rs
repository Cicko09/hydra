//! Steam CDN chunk -> plain chunk bytes.
//!
//! Wire format (verified against real chunks from the CDN):
//!
//! ```text
//!   IV        = AES-256-ECB-decrypt(key, first 16 bytes), no padding
//!   plaintext = AES-256-CBC-decrypt(key, IV, rest), PKCS#7
//!   container = "VSZa" zstd | "VZa" LZMA/vzip | "PK\x03\x04" zip
//!
//!   "VSZa": magic(4), crc(4), zstd frame, footer(crc4, size4, pad4, "zsv"3).
//!   "VZa":  magic(3), crc(4), lzma props(5), frame, footer(crc4, size4, "zv"2).
//! ```
//!
//! The chunk sha is over the *decompressed* bytes, so callers verify that
//! (see [`sha1_hex`]). Port of the desktop fork's `steam-chunk.ts`.

use std::io::Read;
use std::process::{Command, Stdio};

use aes::Aes256;
use aes::cipher::{BlockDecrypt, BlockDecryptMut, KeyInit, KeyIvInit};

const MAGIC_ZSTD: &[u8] = b"VSZa";
const MAGIC_VZIP: &[u8] = b"VZa";
const MAGIC_ZIP: &[u8] = b"PK\x03\x04";

fn decrypt(raw: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    if raw.len() <= 16 || raw.len() % 16 != 0 {
        return Err("chunk is not AES block aligned".into());
    }
    let cipher = Aes256::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&raw[..16]);
    cipher.decrypt_block((&mut iv).into());

    let mut rest = raw[16..].to_vec();
    let plain = cbc::Decryptor::<Aes256>::new_from_slices(key, &iv)
        .map_err(|e| e.to_string())?
        .decrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut rest)
        .map_err(|_| "chunk did not decrypt (wrong depot key?)".to_string())?;
    Ok(plain.to_vec())
}

fn unzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut archive =
        zip::ZipArchive::new(std::io::Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut entry = archive.by_index(0).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// `.lzma` stream = props(5) + uint64 size + data; `xz` decodes it, the same
/// tool the desktop fork shells out to.
fn unlzma(stream: &[u8]) -> Result<Vec<u8>, String> {
    let mut child = Command::new("xz")
        .args(["--format=lzma", "--decompress", "--stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "xz is not installed; cannot decode LZMA chunks".to_string())?;
    {
        use std::io::Write;
        let stdin = child.stdin.as_mut().ok_or("xz stdin")?;
        stdin.write_all(stream).map_err(|e| e.to_string())?;
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "xz failed ({}): {}",
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output.stdout)
}

/// A CDN chunk to plain bytes. `key` is the depot's 32-byte key.
pub fn decode(raw: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, String> {
    let plain = decrypt(raw, key)?;
    if plain.starts_with(MAGIC_ZSTD) {
        // magic(4) + crc(4) + frame + 15-byte footer; fall back to the whole
        // tail if a future container drops the footer.
        let tail = plain.get(8..plain.len().saturating_sub(15)).unwrap_or(&[]);
        match zstd::decode_all(tail) {
            Ok(out) => Ok(out),
            Err(_) => zstd::decode_all(&plain[8..]).map_err(|e| e.to_string()),
        }
    } else if plain.starts_with(MAGIC_ZIP) {
        unzip(&plain)
    } else if plain.starts_with(MAGIC_VZIP) {
        if plain.len() < 12 + 10 {
            return Err("LZMA chunk is truncated".into());
        }
        let properties = &plain[7..12];
        let size = u32::from_le_bytes(
            plain[plain.len() - 6..plain.len() - 2]
                .try_into()
                .expect("4 bytes"),
        );
        let frame = &plain[12..plain.len() - 10];
        let mut header = [0u8; 13];
        header[..5].copy_from_slice(properties);
        header[5..9].copy_from_slice(&size.to_le_bytes());
        let out = unlzma(&[header.as_slice(), frame].concat())?;
        if out.len() != size as usize {
            return Err(format!(
                "LZMA chunk size {}, expected {size}",
                out.len()
            ));
        }
        Ok(out)
    } else {
        Err(format!(
            "unknown chunk container {:?}",
            String::from_utf8_lossy(&plain[..4.min(plain.len())])
        ))
    }
}

pub fn sha1_hex(data: &[u8]) -> String {
    use sha1::{Digest, Sha1};
    let mut hasher = Sha1::new();
    hasher.update(data);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::{BlockEncrypt, BlockEncryptMut};

    const KEY: [u8; 32] = [0x11; 32];

    /// The container the CDN sends, built here so the decode path is exercised
    /// end to end (encrypt -> "VSZa" -> decode).
    fn zstd_chunk(payload: &[u8]) -> Vec<u8> {
        let frame = zstd::encode_all(payload, 3).unwrap();
        let mut container = Vec::new();
        container.extend_from_slice(MAGIC_ZSTD); // magic
        container.extend_from_slice(&0u32.to_le_bytes()); // crc (not checked here)
        container.extend_from_slice(&frame);
        container.extend_from_slice(&0u32.to_le_bytes()); // footer crc
        container.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        container.extend_from_slice(&[0u8; 4]); // pad
        container.extend_from_slice(b"zsv");

        let iv = [0x42u8; 16];
        let mut iv_block = iv;
        Aes256::new_from_slice(&KEY)
            .unwrap()
            .encrypt_block((&mut iv_block).into());
        let mut body = container;
        let len = body.len();
        body.resize(len + 16, 0);
        let encrypted = cbc::Encryptor::<Aes256>::new_from_slices(&KEY, &iv)
            .unwrap()
            .encrypt_padded_mut::<aes::cipher::block_padding::Pkcs7>(&mut body, len)
            .unwrap()
            .to_vec();
        let mut raw = iv_block.to_vec();
        raw.extend_from_slice(&encrypted);
        raw
    }

    #[test]
    fn decrypts_and_decompresses_a_zstd_chunk() {
        let payload = b"the plain chunk bytes".repeat(100);
        let raw = zstd_chunk(&payload);
        assert_eq!(decode(&raw, &KEY).unwrap(), payload);
    }

    #[test]
    fn a_wrong_key_is_an_error_not_garbage() {
        let raw = zstd_chunk(b"payload");
        let mut wrong = KEY;
        wrong[0] ^= 0xff;
        assert!(decode(&raw, &wrong).is_err());
    }

    #[test]
    fn sha1_is_over_the_plain_bytes() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
    }
}
