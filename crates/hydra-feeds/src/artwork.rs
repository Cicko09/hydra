//! Feed titles -> Steam app ids, so a card has a cover.
//!
//! The desktop fork's `game-name.ts` rule, kept: a Steam result belongs to the
//! feed title when the **Steam name leads it** ("Cyberpunk 2077" leads
//! "Cyberpunk 2077 / GTA 5", but "Cyberpunk" alone does not). Negative answers
//! are cached too: a title Steam does not know costs one request, not one per
//! page view.
//!
//! Artwork is the app's own Steam URLs (no art API): the 460x215 capsule, the
//! 1920x620 library hero and the 184x69 logo.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

const STORE_SEARCH: &str = "https://store.steampowered.com/api/storesearch/";
const CACHE_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub fn capsule_url(appid: u32) -> String {
    format!("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{appid}/header.jpg")
}

pub fn hero_url(appid: u32) -> String {
    format!(
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{appid}/library_hero_2x.jpg"
    )
}

pub fn logo_url(appid: u32) -> String {
    format!("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/{appid}/logo.png")
}

fn normalise(text: &str) -> String {
    text.to_lowercase()
        .replace("free download", " ")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Steam id for a feed title, by the prefix rule.
pub fn pick(items: &[serde_json::Value], title: &str) -> Option<u32> {
    let needle = normalise(title);
    let mut best: Option<(usize, u32)> = None;
    for item in items {
        let Some(name) = item.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(id) = item.get("id").and_then(|v| v.as_u64()) else {
            continue;
        };
        let candidate = normalise(name);
        if !needle.starts_with(&candidate) {
            continue;
        }
        let score = candidate.len();
        if best.is_none_or(|(length, _)| score > length) {
            best = Some((score, id as u32));
        }
    }
    best.map(|(_, id)| id)
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn fetch_appid(title: &str) -> Option<u32> {
    // Search the cleaned name (versions, editions and packaging leak into feed
    // titles and make Steam's fuzzy search miss); match against the cleaned
    // name too, so the prefix rule decides on the game, not on "Build 15241669".
    let query = crate::name::search_name(title);
    let clean = crate::name::clean_game_name(title);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("hydra-feeds")
        .build()
        .ok()?;
    let response = client
        .get(format!(
            "{STORE_SEARCH}?term={}&cc=us&l=en",
            percent_encode(&query)
        ))
        .send()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body: serde_json::Value = response.json().ok()?;
    let items = body.get("items")?.as_array()?;
    pick(items, &clean)
}

/// A persistent title -> appid table (negatives included).
#[derive(Default)]
pub struct AppIdCache {
    path: PathBuf,
    entries: HashMap<String, Option<u32>>,
}

impl AppIdCache {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HashMap<String, Option<u32>>>(&bytes).ok())
            .unwrap_or_default();
        Self { path, entries }
    }

    pub fn appid(&mut self, title: &str) -> Option<u32> {
        if let Some(known) = self.entries.get(title) {
            return *known;
        }
        let resolved = fetch_appid(title);
        self.entries.insert(title.to_string(), resolved);
        resolved
    }

    /// Resolves a page of titles in parallel (each title is one HTTP request,
    /// and a page is ~30 of them).
    pub fn appids(&mut self, titles: &[String]) -> HashMap<String, Option<u32>> {
        let missing: Vec<String> = titles
            .iter()
            .filter(|title| !self.entries.contains_key(*title))
            .cloned()
            .collect();
        if missing.len() > 1 {
            let chunk = missing.len().div_ceil(8).max(1);
            let resolved: Vec<(String, Option<u32>)> = std::thread::scope(|scope| {
                let handles: Vec<_> = missing
                    .chunks(chunk)
                    .map(|slice| {
                        scope.spawn(move || {
                            slice
                                .iter()
                                .map(|title| (title.clone(), fetch_appid(title)))
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|handle| handle.join().unwrap_or_default())
                    .collect()
            });
            for (title, appid) in resolved {
                self.entries.insert(title, appid);
            }
        } else if let Some(title) = missing.first() {
            let resolved = fetch_appid(title);
            self.entries.insert(title.clone(), resolved);
        }
        self.save();
        titles
            .iter()
            .map(|title| (title.clone(), self.entries.get(title).copied().flatten()))
            .collect()
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&self.path, serde_json::to_vec(&self.entries).unwrap_or_default());
    }
}

/// Where the appid table lives.
pub fn cache_path() -> PathBuf {
    if let Ok(cache) = std::env::var("XDG_CACHE_HOME") {
        return Path::new(&cache).join("hydra-feeds").join("appids.json");
    }
    let home = std::env::var("HOME").unwrap_or_default();
    Path::new(&home).join(".cache").join("hydra-feeds").join("appids.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, id: u64) -> serde_json::Value {
        serde_json::json!({ "id": id, "name": name })
    }

    #[test]
    fn the_steam_name_must_lead_the_feed_title() {
        let items = [item("Cyberpunk 2077", 1091500)];
        assert_eq!(pick(&items, "Cyberpunk 2077 / GTA 5"), Some(1091500));
        assert_eq!(pick(&items, "Cyberpunk 2077: Phantom Liberty"), Some(1091500));
        assert_eq!(pick(&items, "Cyberpunk 2088"), None);
    }

    #[test]
    fn the_longest_prefix_wins() {
        let items = [item("Doom", 379720), item("Doom Eternal", 782330)];
        assert_eq!(pick(&items, "Doom Eternal Deluxe Edition"), Some(782330));
        assert_eq!(pick(&items, "Doom (1993)"), Some(379720));
    }

    #[test]
    fn the_publisher_suffix_is_ignored() {
        let items = [item("Hades", 1145360)];
        assert_eq!(
            pick(&items, "Hades Free Download (Build 15241669)"),
            Some(1145360)
        );
    }

    #[test]
    fn artwork_urls_are_the_apps_own() {
        assert!(capsule_url(1091500).ends_with("/steam/apps/1091500/header.jpg"));
        assert!(hero_url(1091500).ends_with("/steam/apps/1091500/library_hero_2x.jpg"));
        assert!(logo_url(1091500).ends_with("/steam/apps/1091500/logo.png"));
    }
}
