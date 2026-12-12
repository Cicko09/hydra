//! The port's Steam layer, from a terminal:
//!
//! ```sh
//! hydra-steam-cli list
//! hydra-steam-cli status
//! hydra-steam-cli install 1091500 "Cyberpunk 2077" game.lua
//! hydra-steam-cli remove 1091500
//! hydra-steam-cli install-unlocker    # OpenSteamTool from its release (Windows)
//! hydra-steam-cli restart
//! ```
//!
//! `HYDRA_STEAM_DIR` overrides the detected Steam folder.

use hydra_steam::unlocker;
use hydra_steam::{
    SteamPaths, collections, install_from_lua, list, remove, restart_steam, unlocker_status,
};

fn print_status(paths: &SteamPaths) {
    let status = unlocker_status(paths);
    println!("steam: {}", paths.root().display());
    println!(
        "unlocker: {:?} installed={} pattern={}",
        status.name, status.installed, status.pattern_ready
    );
    for check in &status.checks {
        println!(
            "  [{}] {} ({})",
            if check.ok { "x" } else { " " },
            check.id,
            check.detail
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(command) = args.first().map(String::as_str) else {
        eprintln!(
            "usage: hydra-steam-cli <list|status|install|remove|install-unlocker|restart>"
        );
        std::process::exit(2);
    };
    let Some(paths) = SteamPaths::detect() else {
        eprintln!("Steam folder not found (set HYDRA_STEAM_DIR)");
        std::process::exit(1);
    };

    match command {
        "list" => {
            let luas = list(&paths);
            for lua in &luas {
                println!(
                    "{}  depots={} dlcs={} pinned={}  {}",
                    lua.app_id,
                    lua.depots,
                    lua.dlcs,
                    lua.pinned,
                    lua.path.display()
                );
            }
            println!("{} lua(s) in {}", luas.len(), paths.stplug_in().display());
        }
        "status" => print_status(&paths),
        "install" => {
            let (Some(app_id), Some(title), Some(file)) = (args.get(1), args.get(2), args.get(3))
            else {
                eprintln!("usage: hydra-steam-cli install <app_id> <title> <file.lua>");
                std::process::exit(2);
            };
            let Ok(app_id) = app_id.parse::<u64>() else {
                eprintln!("app id must be a number");
                std::process::exit(2);
            };
            let Ok(lua) = std::fs::read_to_string(file) else {
                eprintln!("cannot read {file}");
                std::process::exit(1);
            };
            let runtime = tokio::runtime::Runtime::new().expect("tokio");
            match runtime.block_on(install_from_lua(
                paths.root(),
                app_id,
                title,
                &lua,
            )) {
                Ok(report) => {
                    println!(
                        "installed {} into {} ({} depots, {} files, {} bytes) + {}",
                        report.app_id,
                        report.install_dir.display(),
                        report.depots,
                        report.files,
                        report.bytes,
                        report.appmanifest.display()
                    );
                    if let Err(error) = collections::add(paths.root(), app_id) {
                        eprintln!("collection not updated: {error}");
                    }
                }
                Err(error) => {
                    eprintln!("install failed: {error}");
                    std::process::exit(1);
                }
            }
        }
        "remove" => {
            let Some(app_id) = args.get(1).and_then(|id| id.parse::<u64>().ok()) else {
                eprintln!("usage: hydra-steam-cli remove <app_id>");
                std::process::exit(2);
            };
            println!("removed: {}", remove(&paths, app_id));
        }
        "install-unlocker" => match unlocker::install_from_release(paths.root()) {
            Ok(installed) => println!(
                "copied {:?}, missing {:?}, backup {:?}",
                installed.copied, installed.missing, installed.backup
            ),
            Err(error) => {
                eprintln!("unlocker install failed: {error}");
                std::process::exit(1);
            }
        },
        "restart" => match restart_steam(&paths) {
            Ok(()) => println!("Steam restarted"),
            Err(error) => {
                eprintln!("restart failed: {error}");
                std::process::exit(1);
            }
        },
        other => {
            eprintln!("unknown command {other}");
            std::process::exit(2);
        }
    }
}
