//! Chunks from the Steam CDN, verified before they are kept.
//!
//! Chunks are anonymous once their SHA-1 and the depot key are known:
//! `https://<cdn>/depot/<depot>/chunk/<sha1>`. A decoded chunk is only written
//! to the cache after its own SHA-1 matches the name, so a resume never trusts
//! a truncated file (the desktop fork's rule: never write an unverified byte).
//!
//! Port of the download half of `steam-depot-downloader.ts`.

use std::path::{Path, PathBuf};

use crate::chunk;

/// Tried after the directory service, and used when it cannot be reached.
pub const CDN_FALLBACKS: [&str; 3] = [
    "https://steampipe.akamaized.net",
    "https://fastly.cdn.steampipe.steamcontent.com",
    "https://google2.cdn.steampipe.steamcontent.com",
];

pub fn chunk_url(host: &str, depot_id: u64, sha: &str) -> String {
    format!("{host}/depot/{depot_id}/chunk/{sha}")
}

pub fn chunk_path(dir: &Path, sha: &str) -> PathBuf {
    dir.join(sha)
}

/// The cached bytes, only when they still hash to their own name.
pub fn cached_chunk(dir: &Path, sha: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(chunk_path(dir, sha)).ok()?;
    (chunk::sha1_hex(&bytes) == sha).then_some(bytes)
}

/// Fetches, decodes and verifies one chunk from the first host that answers.
pub async fn fetch_chunk(
    hosts: &[&str],
    depot_id: u64,
    sha: &str,
    key: &[u8; 32],
) -> Result<Vec<u8>, String> {
    let http = reqwest::Client::new();
    let mut last = String::from("no CDN host answered");
    for host in hosts {
        let response = match http.get(chunk_url(host, depot_id, sha)).send().await {
            Ok(response) => response,
            Err(error) => {
                last = error.to_string();
                continue;
            }
        };
        if !response.status().is_success() {
            last = format!("{host}: HTTP {}", response.status().as_u16());
            continue;
        }
        let raw = response.bytes().await.map_err(|e| e.to_string())?;
        let decoded = match chunk::decode(&raw, key) {
            Ok(decoded) => decoded,
            Err(error) => {
                last = error;
                continue;
            }
        };
        if chunk::sha1_hex(&decoded) != sha {
            last = format!("{host}: chunk does not hash to its name");
            continue;
        }
        return Ok(decoded);
    }
    Err(last)
}

/// The chunk for `sha`, from the cache when it verifies, else downloaded.
/// Writing is atomic: a `.part` file is renamed only after the hash matched.
pub async fn ensure_chunk(
    dir: &Path,
    hosts: &[&str],
    depot_id: u64,
    sha: &str,
    key: &[u8; 32],
) -> Result<Vec<u8>, String> {
    if let Some(bytes) = cached_chunk(dir, sha) {
        return Ok(bytes);
    }
    let bytes = fetch_chunk(hosts, depot_id, sha, key).await?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let temporary = dir.join(format!("{sha}.part"));
    std::fs::write(&temporary, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, chunk_path(dir, sha)).map_err(|e| e.to_string())?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chunk_url_is_the_depot_and_the_sha() {
        assert_eq!(
            chunk_url("https://cdn", 224060, "abc123"),
            "https://cdn/depot/224060/chunk/abc123"
        );
    }

    #[test]
    fn a_cache_entry_is_only_trusted_when_it_hashes_to_its_name() {
        let dir = std::env::temp_dir().join(format!("hydra-chunks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sha = chunk::sha1_hex(b"good");
        std::fs::write(chunk_path(&dir, &sha), b"good").unwrap();
        std::fs::write(chunk_path(&dir, "deadbeef"), b"truncated").unwrap();

        assert_eq!(cached_chunk(&dir, &sha).as_deref(), Some(&b"good"[..]));
        assert!(cached_chunk(&dir, "deadbeef").is_none());
    }
}
