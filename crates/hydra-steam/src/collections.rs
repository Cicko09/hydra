//! Adding a lua game to the user's existing Steam collection ("Steamtools").
//!
//! Steam keeps collections in the cloud-storage JSON under
//! `userdata/<id>/config/cloudstorage/`, not in any VDF, and holds them in
//! memory: editing the file while Steam runs loses the edit on the next write.
//! So the appid is queued and flushed when Steam is stopped (the same rule the
//! desktop fork follows). Port of `services/steam-collections.ts`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub const COLLECTION_NAME: &str = "Steamtools";
pub const CLOUDSTORAGE_FILE: &str = "cloud-storage-namespace-1.json";

/// The real account's cloud-storage file (`userdata/0` is the anonymous one).
pub fn collection_file(steam_root: &Path) -> Option<PathBuf> {
    let userdata = steam_root.join("userdata");
    let entries = std::fs::read_dir(&userdata).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "0" || !entry.path().is_dir() {
            continue;
        }
        let file = entry
            .path()
            .join("config")
            .join("cloudstorage")
            .join(CLOUDSTORAGE_FILE);
        if file.is_file() {
            return Some(file);
        }
    }
    None
}

/// Adds the appids to the named collection. Returns how many were new.
///
/// The file is a JSON array of `{key, timestamp, value, version}` entries; the
/// collection's `value` is itself JSON (`{name, added, removed}`).
pub fn apply(file: &Path, app_ids: &[u64]) -> Result<usize, String> {
    if app_ids.is_empty() {
        return Ok(0);
    }
    let raw = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let mut entries: Vec<Value> = serde_json::from_str(&raw).map_err(|e| e.to_string())?;

    let Some(entry) = entries.iter_mut().find(|entry| {
        let Some(key) = entry.get("key").and_then(Value::as_str) else {
            return false;
        };
        if !key.starts_with("user-collections.") {
            return false;
        }
        entry
            .get("value")
            .and_then(Value::as_str)
            .and_then(|value| serde_json::from_str::<Value>(value).ok())
            .and_then(|value| {
                value
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|name| name.eq_ignore_ascii_case(COLLECTION_NAME))
            })
            .unwrap_or(false)
    }) else {
        return Ok(0);
    };

    let mut value: Value = entry
        .get("value")
        .and_then(Value::as_str)
        .and_then(|value| serde_json::from_str(value).ok())
        .ok_or("collection value is not JSON")?;
    let mut added: Vec<u64> = value
        .get("added")
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let before = added.len();
    for app_id in app_ids {
        if !added.contains(app_id) {
            added.push(*app_id);
        }
    }
    if added.len() == before {
        return Ok(0);
    }

    value["added"] = json!(added);
    entry["value"] = json!(value.to_string());
    entry["timestamp"] = json!(now_seconds());
    let version: u64 = entry
        .get("version")
        .and_then(Value::as_str)
        .or_else(|| entry.get("version").and_then(Value::as_str))
        .and_then(|version| version.parse().ok())
        .unwrap_or(0);
    entry["version"] = json!((version + 1).to_string());

    let backup = file.with_extension("json.before-lua.bak");
    std::fs::copy(file, &backup).map_err(|e| e.to_string())?;
    let temporary = file.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec(&entries).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, file).map_err(|e| e.to_string())?;
    Ok(app_ids.len())
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub fn pending_path(steam_root: &Path) -> PathBuf {
    steam_root.join("config").join(".lua-collection-pending.json")
}

pub fn read_pending(steam_root: &Path) -> Vec<u64> {
    std::fs::read(pending_path(steam_root))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<u64>>(&bytes).ok())
        .unwrap_or_default()
}

pub fn write_pending(steam_root: &Path, app_ids: &[u64]) -> Result<(), String> {
    let path = pending_path(steam_root);
    if app_ids.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, serde_json::to_vec(app_ids).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

/// Queues an appid; applies it now when Steam is closed, on restart otherwise.
pub fn add(steam_root: &Path, app_id: u64) -> Result<usize, String> {
    if app_id == 0 {
        return Ok(0);
    }
    let mut pending = read_pending(steam_root);
    if !pending.contains(&app_id) {
        pending.push(app_id);
    }
    write_pending(steam_root, &pending)?;
    if steam_running() {
        return Ok(0);
    }
    flush(steam_root)
}

/// Called after Steam was stopped and before it starts again.
pub fn flush(steam_root: &Path) -> Result<usize, String> {
    let pending = read_pending(steam_root);
    if pending.is_empty() {
        return Ok(0);
    }
    let Some(file) = collection_file(steam_root) else {
        return Ok(0);
    };
    let applied = apply(&file, &pending)?;
    write_pending(steam_root, &[])?;
    Ok(applied)
}

/// Whether a Steam client is running (`/proc` on Linux, `tasklist` on Windows).
pub fn steam_running() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
            let comm = comm.trim();
            if comm == "steam" || comm == "steamwebhelper" {
                return true;
            }
        }
        false
    }
    #[cfg(target_os = "windows")]
    {
        let Ok(output) = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq steam.exe", "/NH"])
            .output()
        else {
            return false;
        };
        String::from_utf8_lossy(&output.stdout).to_ascii_lowercase().contains("steam.exe")
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hydra-collections-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("userdata/123/config/cloudstorage")).unwrap();
        root
    }

    fn write_cloudstorage(root: &Path, name: &str, added: &[u64]) -> PathBuf {
        let file = root.join("userdata/123/config/cloudstorage").join(CLOUDSTORAGE_FILE);
        let value = json!({ "name": name, "added": added, "removed": [] }).to_string();
        let entries = json!([
            { "key": "user-collections.abc", "timestamp": 1, "value": value, "version": "7" },
            { "key": "some-other-key", "timestamp": 1, "value": "{}", "version": "1" }
        ]);
        std::fs::write(&file, serde_json::to_vec(&entries).unwrap()).unwrap();
        file
    }

    #[test]
    fn the_appid_joins_the_named_collection() {
        let root = temp_root("add");
        let file = write_cloudstorage(&root, COLLECTION_NAME, &[10]);
        assert_eq!(collection_file(&root).as_deref(), Some(file.as_path()));

        assert_eq!(apply(&file, &[10, 20]).unwrap(), 2);
        let entries: Vec<Value> =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let value: Value = serde_json::from_str(entries[0]["value"].as_str().unwrap()).unwrap();
        assert_eq!(value["added"], json!([10, 20]));
        assert_eq!(entries[0]["version"], json!("8"));
        assert!(file.with_extension("json.before-lua.bak").is_file());

        // nothing new: no write, no error
        assert_eq!(apply(&file, &[20]).unwrap(), 0);
    }

    #[test]
    fn a_missing_collection_is_not_created() {
        let root = temp_root("missing");
        let file = write_cloudstorage(&root, "Something Else", &[]);
        assert_eq!(apply(&file, &[1]).unwrap(), 0);
    }

    #[test]
    fn pending_ids_survive_until_flushed() {
        let root = temp_root("pending");
        write_cloudstorage(&root, COLLECTION_NAME, &[]);
        write_pending(&root, &[1, 2]).unwrap();
        assert_eq!(read_pending(&root), vec![1, 2]);
        assert_eq!(flush(&root).unwrap(), 2);
        assert!(read_pending(&root).is_empty());
    }
}
