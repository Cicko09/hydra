//! Pull the published feeds from a GitHub release into the local feed dir.
//!
//! This is the desktop fork's `feed-sync.ts` in Rust: `index.json` lists every
//! file with its sha256, so an unchanged source costs one GET and nothing else.
//! A private release has no plain download URL, so names are mapped to asset
//! URLs through the API once, with the token.
//!
//! Sources dropped from the index are dropped locally too: the app must not keep
//! advertising games nobody publishes any more.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use reqwest::blocking::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub struct SyncReport {
    pub downloaded: usize,
    pub skipped: usize,
    pub removed: usize,
}

fn sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn client() -> Result<Client, String> {
    Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("hydra-feeds")
        .build()
        .map_err(|e| e.to_string())
}

/// `url` is either the release API (`.../releases/latest`) with a token, or a
/// plain asset base (a directory URL). An empty url or token-less private
/// release yields the local-only behaviour the desktop fork had.
pub fn sync(url: &str, token: Option<&str>, dir: &Path) -> Result<SyncReport, String> {
    let configured = url.trim();
    if configured.is_empty() {
        return Ok(SyncReport {
            downloaded: 0,
            skipped: 0,
            removed: 0,
        });
    }
    let base = if configured.ends_with('/') {
        configured.to_string()
    } else {
        format!("{configured}/")
    };
    let http = client()?;
    let auth = match token.filter(|t| !t.is_empty()) {
        Some(token) => Some(format!("Bearer {token}")),
        None => None,
    };

    // A private release resolves through the API: the asset `url` field is the
    // API endpoint, while `browser_download_url` needs no auth only when public.
    let private_release = auth.is_some()
        && (base.contains("/releases/latest") || base.contains("/releases/tags/"));
    let mut assets: Option<HashMap<String, String>> = None;
    if private_release {
        let mut request = http
            .get(configured)
            .header("Accept", "application/vnd.github+json");
        if let Some(auth) = &auth {
            request = request.header("Authorization", auth);
        }
        let release: Value = request
            .send()
            .map_err(|e| e.to_string())?
            .json()
            .map_err(|e| e.to_string())?;
        let map = release
            .get("assets")
            .and_then(Value::as_array)
            .map(|assets| {
                assets
                    .iter()
                    .filter_map(|asset| {
                        Some((
                            asset.get("name")?.as_str()?.to_string(),
                            asset.get("url")?.as_str()?.to_string(),
                        ))
                    })
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();
        assets = Some(map);
    }

    let get = |name: &str| -> Option<Vec<u8>> {
        let target = match &assets {
            Some(map) => map.get(name)?.clone(),
            None => format!("{base}{name}"),
        };
        let mut request = http.get(target);
        if let Some(auth) = &auth {
            request = request.header("Authorization", auth);
        }
        if assets.is_some() {
            request = request.header("Accept", "application/octet-stream");
        }
        let response = request.send().ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.bytes().ok().map(|bytes| bytes.to_vec())
    };

    let Some(index_bytes) = get("index.json") else {
        return Err("index.json not in the release".into());
    };
    let index: Value = serde_json::from_slice(&index_bytes).map_err(|e| e.to_string())?;
    let sources = index
        .get("sources")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let published: HashSet<String> = sources
        .iter()
        .filter_map(|source| source.get("url").and_then(Value::as_str))
        .map(|url| {
            Path::new(url)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        })
        .collect();

    let mut report = SyncReport {
        downloaded: 0,
        skipped: 0,
        removed: 0,
    };

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if path.extension().and_then(|e| e.to_str()) != Some("json") || name == "index.json" {
                continue;
            }
            if published.contains(&name) {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                report.removed += 1;
            }
        }
    }

    for source in &sources {
        let Some(name) = source.get("url").and_then(Value::as_str) else {
            continue;
        };
        let name = Path::new(name)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let expected = source.get("sha256").and_then(Value::as_str).unwrap_or("");
        let file = dir.join(&name);

        if let Ok(existing) = std::fs::read(&file)
            && !expected.is_empty()
            && sha256(&existing) == expected
        {
            report.skipped += 1;
            continue;
        }

        let Some(bytes) = get(&name) else {
            continue;
        };
        if !expected.is_empty() && sha256(&bytes) != expected {
            continue;
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let temporary: PathBuf = dir.join(format!("{name}.tmp"));
        std::fs::write(&temporary, &bytes).map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, &file).map_err(|e| e.to_string())?;
        report.downloaded += 1;
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_publisher() {
        // The index hashes the exact bytes on disk, so this is the check that
        // decides whether a download is written at all.
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn empty_url_is_local_only() {
        let dir = std::env::temp_dir().join("hydra-feeds-sync-test");
        let report = sync("", None, &dir).unwrap();
        assert_eq!(report.downloaded, 0);
    }
}
