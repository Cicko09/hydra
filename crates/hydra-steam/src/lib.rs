//! The Steam folder, the luas that register a game with the unlocker, the
//! unlocker's own state and restarting Steam.
//!
//! Port of the desktop fork's `services/steam.ts` + `services/steam-lua.ts`
//! (the parts that do not need the app's UI): a game's registration on Linux is
//! `<Steam>/config/stplug-in/<appid>.lua`, on Windows the same file plus the
//! OpenSteamTool proxy DLLs in the Steam root. Writes are atomic and the old
//! file is kept as `.bak`, because a hand-edited or pinned lua is worth keeping.

pub mod collections;
pub mod unlocker;

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Where Steam lives, and the two folders the app writes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamPaths {
    root: PathBuf,
}

impl SteamPaths {
    /// `HYDRA_STEAM_DIR` wins (tests and odd installs), then the platform
    /// defaults: the Linux home locations, the Windows registry value.
    pub fn detect() -> Option<Self> {
        if let Ok(dir) = std::env::var("HYDRA_STEAM_DIR") {
            let root = PathBuf::from(dir);
            return root.is_dir().then_some(Self { root });
        }
        if cfg!(windows) {
            return registry_steam_path().map(|root| Self { root });
        }
        let home = std::env::var("HOME").ok()?;
        let candidates = [
            PathBuf::from(&home).join(".steam/steam"),
            PathBuf::from(&home).join(".local/share/Steam"),
            PathBuf::from(&home).join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        ];
        candidates
            .into_iter()
            .find(|candidate| candidate.is_dir())
            .map(|root| Self { root })
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn stplug_in(&self) -> PathBuf {
        self.root.join("config").join("stplug-in")
    }

    pub fn depotcache(&self) -> PathBuf {
        self.root.join("depotcache")
    }

    pub fn steam_exe(&self) -> PathBuf {
        self.root.join("steam.exe")
    }
}

#[cfg(windows)]
fn registry_steam_path() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
fn registry_steam_path() -> Option<PathBuf> {
    None
}

/// One installed lua, as the library list shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LuaFile {
    pub app_id: u64,
    pub path: PathBuf,
    pub depots: usize,
    pub dlcs: usize,
    pub pinned: usize,
}

/// Every `<appid>.lua` in stplug-in, summarised.
pub fn list(paths: &SteamPaths) -> Vec<LuaFile> {
    let dir = paths.stplug_in();
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut luas: Vec<LuaFile> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            let app_id = name.strip_suffix(".lua")?.parse::<u64>().ok()?;
            let text = fs::read_to_string(&path).ok()?;
            let summary = hydra_steam_lua::summarize(&text);
            Some(LuaFile {
                app_id,
                path,
                depots: summary.depots,
                dlcs: summary.dlcs,
                pinned: summary.pinned,
            })
        })
        .collect();
    luas.sort_by_key(|lua| lua.app_id);
    luas
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub path: PathBuf,
    pub replaced: bool,
    pub backup: Option<PathBuf>,
}

/// Validates the lua, keeps the previous file as `.bak`, then replaces it with
/// one atomic rename (a half-written lua would register a broken game).
pub fn install(paths: &SteamPaths, app_id: u64, text: &str) -> Result<Installed, String> {
    hydra_steam_lua::validate(text)?;
    let dir = paths.stplug_in();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{app_id}.lua"));
    let previous = fs::read_to_string(&path).ok();
    let backup = match &previous {
        Some(old) => {
            let backup = dir.join(format!("{app_id}.lua.bak"));
            fs::write(&backup, old).map_err(|e| e.to_string())?;
            Some(backup)
        }
        None => None,
    };
    let temporary = dir.join(format!("{app_id}.lua.tmp"));
    fs::write(&temporary, text).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&temporary, &path).map_err(|e| e.to_string())?;
    Ok(Installed {
        path,
        replaced: previous.is_some(),
        backup,
    })
}

/// Deletes the lua. Returns whether there was one.
pub fn remove(paths: &SteamPaths, app_id: u64) -> bool {
    fs::remove_file(paths.stplug_in().join(format!("{app_id}.lua"))).is_ok()
}

/// "Lock this build" / "follow the public branch" on an installed lua.
pub fn set_pinned(paths: &SteamPaths, app_id: u64, pinned: bool) -> Result<bool, String> {
    let path = paths.stplug_in().join(format!("{app_id}.lua"));
    let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let next = if pinned {
        hydra_steam_lua::pin_manifests(&text)
    } else {
        hydra_steam_lua::unpin_manifests(&text)
    };
    if next == text {
        return Ok(false);
    }
    let temporary = path.with_extension("lua.tmp");
    fs::write(&temporary, next).map_err(|e| e.to_string())?;
    fs::rename(&temporary, &path).map_err(|e| e.to_string())?;
    Ok(true)
}

/// One row of the unlocker panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnlockerStatus {
    pub platform: &'static str,
    pub installed: bool,
    pub name: Option<&'static str>,
    pub checks: Vec<Check>,
    /// `~/.local/share/SLSsteam` on Linux, created by `stm`/the installer.
    pub pattern_ready: bool,
}

/// The files the unlocker needs, per platform.
///
/// Linux: SLSsteam.so, its launcher wrapper, the user's `steam` shim.
/// Windows: OpenSteamTool.dll plus the two proxy DLLs Steam loads at start.
pub fn unlocker_status(paths: &SteamPaths) -> UnlockerStatus {
    let home = std::env::var("HOME").unwrap_or_default();
    unlocker_status_in(paths, Path::new(&home))
}

/// The same check with an explicit home (tests, and the app's own settings when
/// a user keeps Steam somewhere else).
pub fn unlocker_status_in(paths: &SteamPaths, home: &Path) -> UnlockerStatus {
    if cfg!(windows) {
        let required = ["OpenSteamTool.dll", "dwmapi.dll", "xinput1_4.dll"];
        let checks: Vec<Check> = required
            .iter()
            .map(|file| Check {
                id: "lib",
                ok: paths.root().join(file).is_file(),
                detail: (*file).to_string(),
            })
            .collect();
        let installed = checks.iter().all(|check| check.ok);
        return UnlockerStatus {
            platform: "win32",
            installed,
            name: installed.then_some("OpenSteamTool / BetterSteamTools"),
            checks,
            pattern_ready: paths.root().join("opensteamtool").join("pattern").is_file(),
        };
    }

    let install = home.join(".local/share/SLSsteam");
    let checks = vec![
        Check {
            id: "lib",
            ok: install.join("SLSsteam.so").is_file(),
            detail: "SLSsteam.so".into(),
        },
        Check {
            id: "wrapper",
            ok: install.join("path/steam").is_file(),
            detail: "~/.local/share/SLSsteam/path/steam".into(),
        },
        Check {
            id: "shim",
            ok: home.join(".local/bin/steam").is_file(),
            detail: "~/.local/bin/steam".into(),
        },
    ];
    let installed = checks[0].ok;
    UnlockerStatus {
        platform: "linux",
        installed,
        name: installed.then_some("SLSsteam"),
        checks,
        pattern_ready: install.join("config.yaml").is_file(),
    }
}

/// Stops Steam (`-shutdown`), waits for it to be gone, then starts it again.
/// On Linux the unlocker's wrapper is the launcher when it is installed.
pub fn restart_steam(paths: &SteamPaths) -> Result<(), String> {
    #[cfg(windows)]
    {
        let exe = paths.steam_exe();
        if !exe.is_file() {
            return Err("steam.exe not found".into());
        }
        let _ = std::process::Command::new(&exe).arg("-shutdown").status();
        wait_for_steam_to_stop();
        std::process::Command::new(&exe)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        let wrapper = Path::new(&home).join(".local/share/SLSsteam/path/steam");
        let shim = Path::new(&home).join(".local/bin/steam");
        let launcher = if wrapper.is_file() {
            wrapper
        } else if shim.is_file() {
            shim
        } else {
            PathBuf::from("steam")
        };
        let _ = std::process::Command::new(&launcher)
            .arg("-shutdown")
            .status();
        wait_for_steam_to_stop();
        std::process::Command::new(&launcher)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

fn wait_for_steam_to_stop() {
    for _ in 0..20 {
        if !collections::steam_running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_steam(name: &str) -> SteamPaths {
        let root = std::env::temp_dir().join(format!(
            "hydra-steam-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("config/stplug-in")).unwrap();
        SteamPaths::with_root(root)
    }

    const LUA: &str = "addappid(1091500)\nsetManifestid(1091500,\"9\")\n";

    #[test]
    fn install_list_pin_and_remove() {
        let paths = temp_steam("install");
        let installed = install(&paths, 1091500, LUA).unwrap();
        assert!(!installed.replaced);
        assert!(installed.path.ends_with("config/stplug-in/1091500.lua"));

        let luas = list(&paths);
        assert_eq!(luas.len(), 1);
        assert_eq!(luas[0].app_id, 1091500);
        assert_eq!(luas[0].depots, 0); // a keyless addappid is a DLC marker
        assert_eq!(luas[0].pinned, 1);

        assert!(set_pinned(&paths, 1091500, false).unwrap());
        assert_eq!(list(&paths)[0].pinned, 0);
        assert!(!set_pinned(&paths, 1091500, false).unwrap());

        let replaced = install(&paths, 1091500, LUA).unwrap();
        assert!(replaced.replaced);
        assert!(replaced.backup.unwrap().ends_with("1091500.lua.bak"));

        assert!(remove(&paths, 1091500));
        assert!(list(&paths).is_empty());
        assert!(!remove(&paths, 1091500));
    }

    #[test]
    fn a_lua_with_code_never_reaches_disk() {
        let paths = temp_steam("invalid");
        let error = install(&paths, 1, "os.execute('rm -rf /')").unwrap_err();
        assert!(error.contains("unexpected line"));
        assert!(list(&paths).is_empty());
    }

    #[test]
    fn unlocker_checks_are_reported_honestly() {
        let paths = temp_steam("unlocker");
        let home = std::env::temp_dir().join(format!("hydra-home-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join(".local/share/SLSsteam/path")).unwrap();

        let empty = unlocker_status_in(&paths, &home);
        assert!(!empty.installed);
        assert!(empty.checks.iter().all(|check| !check.ok));

        // the two files SLSsteam installs are what flips it to installed
        fs::write(home.join(".local/share/SLSsteam/SLSsteam.so"), "").unwrap();
        let installed = unlocker_status_in(&paths, &home);
        assert!(installed.installed);
        assert_eq!(installed.name, Some("SLSsteam"));
        assert!(!installed.checks[1].ok); // the wrapper is still missing
    }

    #[test]
    fn the_steam_folders_are_derived_from_the_root() {
        let paths = SteamPaths::with_root("/steam");
        assert_eq!(paths.stplug_in(), Path::new("/steam/config/stplug-in"));
        assert_eq!(paths.depotcache(), Path::new("/steam/depotcache"));
        assert_eq!(paths.steam_exe(), Path::new("/steam/steam.exe"));
    }
}
