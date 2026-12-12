//! Steam depot manifest (`.manifest` in `steamapps/depotcache`).
//!
//! Layout, validated against all 113 manifests in a real Steam depotcache:
//!
//! ```text
//!   uint32 magic 0x71F617D0
//!   uint32 payloadLength
//!   payload            repeated ContentManifestPayload.FileMapping (field 1)
//!   uint32 unknown
//!   uint32 metadataLength
//!   metadata           { depot_id=1, gid_manifest=2, creation_time=3, filenames_encrypted=4 }
//!   signature
//! ```
//!
//! A downloader needs three things out of this: the file list, each chunk's
//! SHA-1/size, and whether the names are encrypted (encrypted names need the
//! depot key first). Port of the desktop fork's `steam-manifest.ts`.

use aes::Aes256;
use aes::cipher::{BlockDecrypt, BlockDecryptMut, BlockEncryptMut, KeyInit, KeyIvInit};
use base64::Engine;

pub const MAGIC: u32 = 0x71f6_17d0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub sha: Vec<u8>,
    /// Byte offset of this chunk inside the file.
    pub offset: u64,
    pub original_size: u64,
    pub compressed_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub size: u64,
    pub flags: u64,
    pub sha: Option<Vec<u8>>,
    /// Symlink target (field 7), for files with the symlink flag.
    pub linktarget: Option<String>,
    pub chunks: Vec<Chunk>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub depot_id: u64,
    pub gid: String,
    pub creation_time: u64,
    pub encrypted_names: bool,
    pub files: Vec<File>,
}

/// Encrypted manifests store each filename base64 with AES applied: decrypt the
/// first block with ECB to get the IV, CBC the rest, then cut at the NUL.
fn decrypt_name(encoded: &[u8], key: &[u8; 32]) -> Option<String> {
    let data = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    if data.len() < 32 || data.len() % 16 != 0 {
        return None;
    }
    let cipher = Aes256::new_from_slice(key).ok()?;
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&data[..16]);
    cipher.decrypt_block((&mut iv).into());

    let mut rest = data[16..].to_vec();
    let plain = cbc::Decryptor::<Aes256>::new_from_slices(key, &iv)
        .ok()?
        .decrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut rest)
        .ok()?;
    let end = plain.iter().position(|byte| *byte == 0).unwrap_or(plain.len());
    String::from_utf8(plain[..end].to_vec()).ok()
}

struct Reader<'a> {
    data: &'a [u8],
    offset: usize,
    end: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], start: usize, end: usize) -> Option<Self> {
        (start <= end && end <= data.len()).then_some(Self {
            data,
            offset: start,
            end,
        })
    }

    fn done(&self) -> bool {
        self.offset >= self.end
    }

    fn varint(&mut self) -> Result<u64, String> {
        let mut result = 0u64;
        let mut shift = 0u32;
        loop {
            if self.offset >= self.end {
                return Err("truncated varint".into());
            }
            let byte = self.data[self.offset];
            self.offset += 1;
            result |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            if shift > 63 {
                return Err("varint too long".into());
            }
        }
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], String> {
        if self.offset + length > self.end {
            return Err("truncated field".into());
        }
        let slice = &self.data[self.offset..self.offset + length];
        self.offset += length;
        Ok(slice)
    }

    fn sub(&mut self) -> Result<Reader<'a>, String> {
        let length = self.varint()? as usize;
        let start = self.offset;
        self.bytes(length)?;
        Ok(Reader {
            data: self.data,
            offset: start,
            end: start + length,
        })
    }

    fn skip(&mut self, wire: u64) -> Result<(), String> {
        match wire {
            0 => {
                self.varint()?;
            }
            1 => {
                self.bytes(8)?;
            }
            2 => {
                let length = self.varint()? as usize;
                self.bytes(length)?;
            }
            5 => {
                self.bytes(4)?;
            }
            other => return Err(format!("unsupported wire type {other}")),
        }
        Ok(())
    }
}

fn read_key(reader: &mut Reader) -> Result<(u64, u64), String> {
    let key = reader.varint()?;
    Ok((key >> 3, key & 7))
}

fn parse_chunk(reader: &mut Reader) -> Result<Chunk, String> {
    let mut chunk = Chunk {
        sha: Vec::new(),
        offset: 0,
        original_size: 0,
        compressed_size: 0,
    };
    while !reader.done() {
        match read_key(reader)? {
            (1, 2) => {
                let length = reader.varint()? as usize;
                chunk.sha = reader.bytes(length)?.to_vec();
            }
            (3, 0) => chunk.offset = reader.varint()?,
            (4, 0) => chunk.original_size = reader.varint()?,
            (5, 0) => chunk.compressed_size = reader.varint()?,
            (_, wire) => reader.skip(wire)?,
        }
    }
    Ok(chunk)
}

fn parse_file(reader: &mut Reader) -> Result<File, String> {
    let mut file = File {
        path: String::new(),
        size: 0,
        flags: 0,
        sha: None,
        linktarget: None,
        chunks: Vec::new(),
    };
    while !reader.done() {
        match read_key(reader)? {
            (1, 2) => {
                let length = reader.varint()? as usize;
                file.path = String::from_utf8_lossy(reader.bytes(length)?).to_string();
            }
            (2, 0) => file.size = reader.varint()?,
            (3, 0) => file.flags = reader.varint()?,
            (5, 2) => {
                let length = reader.varint()? as usize;
                file.sha = Some(reader.bytes(length)?.to_vec());
            }
            (7, 2) => {
                let length = reader.varint()? as usize;
                file.linktarget = Some(String::from_utf8_lossy(reader.bytes(length)?).to_string());
            }
            (6, 2) => {
                let mut sub = reader.sub()?;
                file.chunks.push(parse_chunk(&mut sub)?);
            }
            (_, wire) => reader.skip(wire)?,
        }
    }
    // The manifest lists chunks in storage order; the file is their offset order.
    file.chunks.sort_by_key(|chunk| chunk.offset);
    Ok(file)
}

fn parse_metadata(reader: &mut Reader) -> Result<(u64, String, u64, bool), String> {
    let mut depot_id = 0;
    let mut gid = 0u64;
    let mut creation_time = 0;
    let mut encrypted_names = false;
    while !reader.done() {
        match read_key(reader)? {
            (1, 0) => depot_id = reader.varint()?,
            (2, 0) => gid = reader.varint()?,
            (3, 0) => creation_time = reader.varint()?,
            (4, 0) => encrypted_names = reader.varint()? != 0,
            (_, wire) => reader.skip(wire)?,
        }
    }
    Ok((depot_id, gid.to_string(), creation_time, encrypted_names))
}

fn u32_at(data: &[u8], offset: usize) -> Result<u32, String> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().expect("4 bytes")))
        .ok_or_else(|| "manifest truncated".to_string())
}

/// Parses a manifest. `depot_key` is required when the names are encrypted.
pub fn parse(data: &[u8], depot_key: Option<&[u8; 32]>) -> Result<Manifest, String> {
    if data.len() < 16 {
        return Err("manifest too short".into());
    }
    if u32_at(data, 0)? != MAGIC {
        return Err("not a Steam manifest".into());
    }
    let payload_end = 8 + u32_at(data, 4)? as usize;
    if payload_end > data.len().saturating_sub(8) {
        return Err("manifest payload truncated".into());
    }

    let mut payload = Reader::new(data, 8, payload_end).ok_or("manifest payload truncated")?;
    let mut files = Vec::new();
    while !payload.done() {
        match read_key(&mut payload)? {
            (1, 2) => {
                let mut sub = payload.sub()?;
                files.push(parse_file(&mut sub)?);
            }
            (_, wire) => payload.skip(wire)?,
        }
    }

    let metadata_length = u32_at(data, payload_end + 4)? as usize;
    let metadata_start = payload_end + 8;
    if metadata_start + metadata_length > data.len() {
        return Err("manifest metadata truncated".into());
    }
    let mut metadata = Reader::new(data, metadata_start, metadata_start + metadata_length)
        .ok_or("manifest metadata truncated")?;
    let (depot_id, gid, creation_time, encrypted_names) = parse_metadata(&mut metadata)?;

    if encrypted_names {
        let key = depot_key
            .ok_or_else(|| "manifest encrypts filenames; the depot key is required".to_string())?;
        for file in &mut files {
            if file.path.is_empty() {
                continue;
            }
            file.path = decrypt_name(file.path.as_bytes(), key)
                .ok_or_else(|| "manifest stores an undecryptable filename".to_string())?;
        }
    }

    Ok(Manifest {
        depot_id,
        gid,
        creation_time,
        encrypted_names,
        files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(value: u64) -> Vec<u8> {
        let mut remaining = value;
        let mut out = Vec::new();
        loop {
            let mut byte = (remaining & 0x7f) as u8;
            remaining >>= 7;
            if remaining > 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if remaining == 0 {
                return out;
            }
        }
    }

    fn field(number: u64, wire: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = varint((number << 3) | wire);
        out.extend_from_slice(payload);
        out
    }

    fn varint_field(number: u64, value: u64) -> Vec<u8> {
        field(number, 0, &varint(value))
    }

    fn bytes_field(number: u64, value: &[u8]) -> Vec<u8> {
        let mut payload = varint(value.len() as u64);
        payload.extend_from_slice(value);
        field(number, 2, &payload)
    }

    fn chunk(sha: u8, offset: u64, original: u64, compressed: u64) -> Vec<u8> {
        let mut out = bytes_field(1, &[sha; 20]);
        out.extend(varint_field(3, offset));
        out.extend(varint_field(4, original));
        out.extend(varint_field(5, compressed));
        out
    }

    fn file(name: &str, size: u64, chunks: &[Vec<u8>]) -> Vec<u8> {
        let mut out = bytes_field(1, name.as_bytes());
        out.extend(varint_field(2, size));
        out.extend(varint_field(3, 0));
        out.extend(bytes_field(5, &[7; 20]));
        for chunk in chunks {
            out.extend(bytes_field(6, chunk));
        }
        out
    }

    fn manifest(files: &[Vec<u8>], metadata: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        for file in files {
            payload.extend(bytes_field(1, file));
        }
        let mut out = MAGIC.to_le_bytes().to_vec();
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(payload);
        out.extend(0u32.to_le_bytes());
        out.extend((metadata.len() as u32).to_le_bytes());
        out.extend_from_slice(metadata);
        out.extend([0xaa; 64]);
        out
    }

    fn basic_metadata() -> Vec<u8> {
        let mut metadata = varint_field(1, 224060);
        metadata.extend(varint_field(2, 902_441_342_317_572_401));
        metadata.extend(varint_field(3, 1_767_225_600));
        metadata.extend(varint_field(4, 0));
        metadata
    }

    #[test]
    fn parses_files_chunks_and_metadata() {
        let data = manifest(
            &[
                file("game.exe", 300, &[chunk(1, 0, 200, 120), chunk(2, 200, 100, 90)]),
                file("data.pak", 50, &[chunk(3, 0, 50, 40)]),
            ],
            &basic_metadata(),
        );
        let parsed = parse(&data, None).unwrap();
        assert_eq!(parsed.depot_id, 224060);
        assert_eq!(parsed.gid, "902441342317572401");
        assert!(!parsed.encrypted_names);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "game.exe");
        assert_eq!(parsed.files[0].size, 300);
        assert_eq!(parsed.files[0].chunks.len(), 2);
        // offset order, not storage order
        assert_eq!(parsed.files[0].chunks[1].offset, 200);
        assert_eq!(parsed.files[0].chunks[1].original_size, 100);
        assert_eq!(parsed.files[0].chunks[1].compressed_size, 90);
    }

    #[test]
    fn matches_every_manifest_in_the_local_depotcache() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let dir = std::path::Path::new(&home).join(".steam/steam/depotcache");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return; // no Steam on this machine
        };
        let mut checked = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".manifest") else {
                continue;
            };
            let Some((depot, gid)) = stem.split_once('_') else {
                continue;
            };
            let data = std::fs::read(&path).unwrap();
            let parsed = parse(&data, None).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(parsed.depot_id.to_string(), depot, "{name}: depot id");
            assert_eq!(parsed.gid, gid, "{name}: manifest gid");
            assert!(!parsed.files.is_empty(), "{name}: has files");
            checked += 1;
        }
        eprintln!("checked {checked} manifests from {}", dir.display());
    }

    #[test]
    fn rejects_something_that_is_not_a_manifest() {
        assert!(parse(&[0; 32], None).unwrap_err().contains("not a Steam manifest"));
    }

    #[test]
    fn decrypts_filenames_with_the_depot_key() {
        use aes::cipher::BlockEncrypt;
        let key = [0x22u8; 32];
        let name = "Binaries/Game.exe";
        let iv: [u8; 16] = *b"0123456789abcdef";

        let mut iv_block = iv;
        Aes256::new_from_slice(&key)
            .unwrap()
            .encrypt_block((&mut iv_block).into());

        let mut plain = name.as_bytes().to_vec();
        plain.push(0);
        while plain.len() % 16 != 0 {
            plain.push(0);
        }
        let mut rest = plain.clone();
        cbc::Encryptor::<Aes256>::new_from_slices(&key, &iv)
            .unwrap()
            .encrypt_padded_mut::<aes::cipher::block_padding::NoPadding>(&mut rest, plain.len())
            .unwrap();

        let mut encrypted = iv_block.to_vec();
        encrypted.extend_from_slice(&rest);
        let encoded = base64::engine::general_purpose::STANDARD.encode(&encrypted);

        let data = manifest(
            &[file(&encoded, 16, &[chunk(9, 0, 16, 16)])],
            &{
                let mut metadata = varint_field(1, 440);
                metadata.extend(varint_field(2, 123));
                metadata.extend(varint_field(4, 1));
                metadata
            },
        );

        assert!(parse(&data, None).unwrap_err().contains("depot key is required"));
        let parsed = parse(&data, Some(&key)).unwrap();
        assert!(parsed.encrypted_names);
        assert_eq!(parsed.files[0].path, name);
    }
}
