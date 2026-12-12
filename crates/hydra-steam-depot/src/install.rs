//! Turning a parsed manifest plus verified chunks into files on disk.
//!
//! Manifests come from the local depotcache or the public ManifestHub mirrors —
//! the CDN's manifest endpoint needs a request code from a Steam client session,
//! which this app deliberately avoids. Chunks are fetched separately (see
//! [`crate::depot`]) and assembled here: every file is written to a `.part` and
//! renamed only after its SHA-1 matches the manifest.

use std::path::{Path, PathBuf};

use crate::manifest::Manifest;

/// The mirror repositories that carry `manifests/<depot>_<gid>.manifest`.
pub const MANIFEST_MIRRORS: [&str; 2] = ["qwe213312", "mejikuhibiniu1"];

pub fn manifest_paths(steam_root: &Path, depot_id: u64, gid: &str) -> [PathBuf; 2] {
    let name = format!("{depot_id}_{gid}.manifest");
    [
        steam_root.join("depotcache").join(&name),
        steam_root.join("steamapps").join("depotcache").join(&name),
    ]
}

/// The manifest bytes: the local depotcache first, then the mirrors.
pub async fn manifest_bytes(
    steam_root: &Path,
    depot_id: u64,
    gid: &str,
) -> Result<Vec<u8>, String> {
    for path in manifest_paths(steam_root, depot_id, gid) {
        if let Ok(bytes) = std::fs::read(&path) {
            return Ok(bytes);
        }
    }
    let name = format!("{depot_id}_{gid}.manifest");
    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    for fork in MANIFEST_MIRRORS {
        let url =
            format!("https://raw.githubusercontent.com/{fork}/k25FCdfEOoEJ42S6/refs/heads/main/{name}");
        let Ok(response) = http.get(url).send().await else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        if let Ok(bytes) = response.bytes().await {
            return Ok(bytes.to_vec());
        }
    }
    Err(format!("no manifest for depot {depot_id} build {gid}"))
}

/// Writes every file the manifest lists from the chunk cache. Each chunk had to
/// be decoded and verified when it was cached; the assembled file is checked
/// against the manifest's own SHA-1 before the rename.
pub fn assemble(manifest: &Manifest, chunk_dir: &Path, out_dir: &Path) -> Result<u64, String> {
    let mut written = 0u64;
    for file in &manifest.files {
        let target = out_dir.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // A symlink entry (flag bit 0x400) is a path, not content.
        if file.chunks.is_empty() {
            if let Some(link) = &file.linktarget {
                write_symlink(&target, link)?;
            }
            continue;
        }
        let mut bytes = Vec::with_capacity(file.size as usize);
        for chunk in &file.chunks {
            let sha = hex(&chunk.sha);
            let data = crate::depot::cached_chunk(chunk_dir, &sha)
                .ok_or_else(|| format!("chunk {sha} is not in the cache"))?;
            bytes.extend_from_slice(&data);
        }
        if let Some(expected) = &file.sha {
            if crate::chunk::sha1_hex(&bytes) != hex(expected) {
                return Err(format!("{}: file hash does not match the manifest", file.path));
            }
        }
        let partial = target.with_extension("part");
        std::fs::write(&partial, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&partial, &target).map_err(|e| e.to_string())?;
        written += bytes.len() as u64;
    }
    Ok(written)
}

fn write_symlink(target: &Path, link: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        let _ = std::fs::remove_file(target);
        std::os::unix::fs::symlink(link, target).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = (target, link);
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Chunk, File};

    fn sha1(bytes: &[u8]) -> Vec<u8> {
        use sha1::{Digest, Sha1};
        let mut hasher = Sha1::new();
        hasher.update(bytes);
        hasher.finalize().to_vec()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hydra-assemble-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn files_are_assembled_from_verified_chunks() {
        let chunks_dir = temp("chunks");
        let out = temp("out");
        let first = b"hello ".to_vec();
        let second = b"world".to_vec();
        std::fs::write(chunks_dir.join(hex(&sha1(&first))), &first).unwrap();
        std::fs::write(chunks_dir.join(hex(&sha1(&second))), &second).unwrap();

        let whole = [first.clone(), second.clone()].concat();
        let manifest = Manifest {
            depot_id: 1,
            gid: "2".into(),
            creation_time: 0,
            encrypted_names: false,
            files: vec![File {
                path: "dir/hello.txt".into(),
                size: whole.len() as u64,
                flags: 0,
                sha: Some(sha1(&whole)),
                linktarget: None,
                chunks: vec![
                    Chunk {
                        sha: sha1(&first),
                        offset: 0,
                        original_size: first.len() as u64,
                        compressed_size: first.len() as u64,
                    },
                    Chunk {
                        sha: sha1(&second),
                        offset: first.len() as u64,
                        original_size: second.len() as u64,
                        compressed_size: second.len() as u64,
                    },
                ],
            }],
        };

        let written = assemble(&manifest, &chunks_dir, &out).unwrap();
        assert_eq!(written, whole.len() as u64);
        assert_eq!(std::fs::read(out.join("dir/hello.txt")).unwrap(), whole);
        assert!(!out.join("dir/hello.txt.part").exists());
    }

    #[test]
    fn a_missing_chunk_stops_the_assembly() {
        let chunks_dir = temp("missing-chunks");
        let out = temp("missing-out");
        let manifest = Manifest {
            depot_id: 1,
            gid: "2".into(),
            creation_time: 0,
            encrypted_names: false,
            files: vec![File {
                path: "a.bin".into(),
                size: 4,
                flags: 0,
                sha: None,
                linktarget: None,
                chunks: vec![Chunk {
                    sha: sha1(b"nope"),
                    offset: 0,
                    original_size: 4,
                    compressed_size: 4,
                }],
            }],
        };
        let error = assemble(&manifest, &chunks_dir, &out).unwrap_err();
        assert!(error.contains("not in the cache"));
        assert!(!out.join("a.bin").exists());
    }
}
