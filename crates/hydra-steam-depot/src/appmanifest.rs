//! `steamapps/appmanifest_<appid>.acf` — the file that makes Steam treat a
//! folder as an installed game. Depot files on disk alone are invisible to it.
//!
//! `StateFlags 4` = fully installed. `InstalledDepots` must match the manifests
//! that were written, or Steam re-validates (or offers to repair) on first
//! launch. Port of the desktop fork's `steam-appmanifest.ts`.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepotEntry {
    pub depot_id: u64,
    pub manifest_id: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppManifest {
    pub app_id: u64,
    pub name: String,
    /// Folder name under `steamapps/common`.
    pub install_dir: String,
    pub depots: Vec<DepotEntry>,
    pub size_on_disk: u64,
    pub build_id: Option<String>,
    pub last_updated: Option<u64>,
}

fn quote(value: &str) -> String {
    value.replace('"', "\\\"")
}

pub fn build(manifest: &AppManifest) -> String {
    let last_updated = manifest.last_updated.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0)
    });
    let build_id = manifest
        .build_id
        .clone()
        .or_else(|| manifest.depots.first().map(|depot| depot.manifest_id.clone()))
        .unwrap_or_else(|| "0".into());

    let mut lines = vec![
        "\"AppState\"".to_string(),
        "{".to_string(),
        format!("\t\"appid\"\t\t\"{}\"", manifest.app_id),
        "\t\"Universe\"\t\t\"1\"".to_string(),
        format!("\t\"name\"\t\t\"{}\"", quote(&manifest.name)),
        "\t\"StateFlags\"\t\t\"4\"".to_string(),
        format!("\t\"installdir\"\t\t\"{}\"", quote(&manifest.install_dir)),
        format!("\t\"LastUpdated\"\t\t\"{last_updated}\""),
        "\t\"LastPlayed\"\t\t\"0\"".to_string(),
        format!("\t\"SizeOnDisk\"\t\t\"{}\"", manifest.size_on_disk),
        format!("\t\"buildid\"\t\t\"{build_id}\""),
        "\t\"InstalledDepots\"".to_string(),
        "\t{".to_string(),
    ];
    for depot in &manifest.depots {
        lines.push(format!("\t\t\"{}\"", depot.depot_id));
        lines.push("\t\t{".to_string());
        lines.push(format!("\t\t\t\"manifest\"\t\t\"{}\"", depot.manifest_id));
        lines.push(format!("\t\t\t\"size\"\t\t\"{}\"", depot.size));
        lines.push("\t\t}".to_string());
    }
    lines.push("\t}".to_string());
    lines.push("}".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Writes the acf atomically: a half-written one makes Steam offer a repair.
pub fn write(steamapps_dir: &Path, manifest: &AppManifest) -> Result<PathBuf, String> {
    std::fs::create_dir_all(steamapps_dir).map_err(|e| e.to_string())?;
    let file = steamapps_dir.join(format!("appmanifest_{}.acf", manifest.app_id));
    let temporary = steamapps_dir.join(format!("appmanifest_{}.acf.tmp", manifest.app_id));
    std::fs::write(&temporary, build(manifest)).map_err(|e| e.to_string())?;
    std::fs::rename(&temporary, &file).map_err(|e| e.to_string())?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AppManifest {
        AppManifest {
            app_id: 1091500,
            name: "Cyberpunk 2077".into(),
            install_dir: "Cyberpunk 2077".into(),
            depots: vec![
                DepotEntry {
                    depot_id: 1091501,
                    manifest_id: "1234567890".into(),
                    size: 70_000_000_000,
                },
                DepotEntry {
                    depot_id: 1091502,
                    manifest_id: "987654321".into(),
                    size: 1,
                },
            ],
            size_on_disk: 70_000_000_001,
            build_id: None,
            last_updated: Some(1_767_225_600),
        }
    }

    #[test]
    fn the_acf_carries_the_state_steam_needs() {
        let text = build(&sample());
        assert!(text.starts_with("\"AppState\"\n{\n"));
        assert!(text.contains("\t\"appid\"\t\t\"1091500\""));
        assert!(text.contains("\t\"StateFlags\"\t\t\"4\""));
        assert!(text.contains("\t\"installdir\"\t\t\"Cyberpunk 2077\""));
        assert!(text.contains("\t\"SizeOnDisk\"\t\t\"70000000001\""));
        // buildid falls back to the first depot's manifest
        assert!(text.contains("\t\"buildid\"\t\t\"1234567890\""));
        assert!(text.contains("\t\t\"1091501\"\n\t\t{\n\t\t\t\"manifest\"\t\t\"1234567890\""));
        assert!(text.contains("\t\t\"1091502\""));
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn quotes_in_the_name_are_escaped() {
        let mut manifest = sample();
        manifest.name = "Say \"Hi\"".into();
        assert!(build(&manifest).contains("\"name\"\t\t\"Say \\\"Hi\\\"\""));
    }

    #[test]
    fn writing_replaces_the_file_atomically() {
        let dir = std::env::temp_dir().join(format!("hydra-acf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = write(&dir, &sample()).unwrap();
        assert!(path.ends_with("appmanifest_1091500.acf"));
        assert!(std::fs::read_to_string(&path).unwrap().contains("AppState"));
        assert!(!dir.join("appmanifest_1091500.acf.tmp").exists());
    }
}
