//! The hizclone feeds as a catalogue.
//!
//! The feeds are the same JSON the desktop fork reads from `~/feeds`
//! (`index.json` + one file per source, each a `downloads` array). One game is
//! often carried by several sources, so rows are grouped by `game_key` (the
//! publisher's `title:<normalised title>`), which is also what makes
//! "download sources: STEAMRIP · FITGIRL" on a card truthful.
//!
//! This crate is the data layer only: [`load`], [`search`] and [`edges`] hand
//! back the shapes the catalogue page already draws. Nothing here talks to the
//! network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

pub mod artwork;
pub mod name;
pub mod sync;

/// One feed file (`fitgirlrepacks.json`, `steamrip.json`, ...).
#[derive(Debug, Clone, Deserialize)]
pub struct FeedFile {
    pub source: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub downloads: Vec<Row>,
}

/// One game as a source publishes it.
#[derive(Debug, Clone, Deserialize)]
pub struct Row {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub game_key: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default, rename = "fileSize")]
    pub file_size: Option<String>,
    #[serde(default, rename = "uploadDate")]
    pub upload_date: Option<String>,
    #[serde(default)]
    pub page: Option<String>,
    #[serde(default)]
    pub uris: Vec<String>,
    #[serde(default)]
    pub links: Vec<Link>,
    /// The feed label this row came from (`STEAMRIP`, ...); set by [`load`].
    #[serde(skip)]
    pub label: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Link {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub url: String,
}

/// Every source's row for the same game.
#[derive(Debug, Clone)]
pub struct Game {
    pub key: String,
    pub title: String,
    /// Feed labels in a stable order (`STEAMRIP`, `FITGIRLREPACKS`, ...).
    pub sources: Vec<String>,
    pub rows: Vec<Row>,
}

impl Game {
    pub fn cover(&self) -> Option<&str> {
        None
    }

    pub fn file_size(&self) -> Option<&str> {
        self.rows.iter().find_map(|row| row.file_size.as_deref())
    }

    pub fn version(&self) -> Option<&str> {
        self.rows.iter().find_map(|row| row.version.as_deref())
    }
}

/// The feeds directory: `$HIZ_FEEDS_APP`, else `~/.feeds` / `~/feeds`.
pub fn default_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("HIZ_FEEDS_APP") {
        return PathBuf::from(dir);
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let feeds = Path::new(&home).join("feeds");
    if feeds.is_dir() {
        return feeds;
    }
    Path::new(&home).join(".feeds").to_path_buf()
}

/// Reads every `*.json` in `dir` except the index, and groups the rows by game.
pub fn load(dir: &Path) -> Vec<Game> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut by_key: BTreeMap<String, Game> = BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some("index.json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(feed) = serde_json::from_slice::<FeedFile>(&bytes) else {
            continue;
        };
        let label = feed.name.clone().unwrap_or_else(|| feed.source.clone());
        for mut row in feed.downloads {
            row.label = label.clone();
            let key = if row.game_key.is_empty() {
                format!("title:{}", row.title.to_lowercase())
            } else {
                row.game_key.clone()
            };
            let game = by_key.entry(key.clone()).or_insert_with(|| Game {
                key,
                title: row.title.clone(),
                sources: Vec::new(),
                rows: Vec::new(),
            });
            if !game.sources.contains(&label) {
                game.sources.push(label.clone());
            }
            game.rows.push(row);
        }
    }
    let mut games: Vec<Game> = by_key.into_values().collect();
    for game in &mut games {
        game.sources.sort();
        // `read_dir` order is arbitrary: sort the rows so the "first" size or
        // version a card shows is the same on every run and machine.
        game.rows.sort_by(|a, b| a.id.cmp(&b.id));
    }
    games.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    games
}

/// Titles are matched the way the desktop fork matches them: the query must be
/// a prefix of the normalised title, so "cyberpunk" finds "Cyberpunk 2077".
pub fn search<'a>(games: &'a [Game], query: &str) -> Vec<&'a Game> {
    let needle = normalise(query);
    if needle.is_empty() {
        return games.iter().collect();
    }
    games
        .iter()
        .filter(|game| normalise(&game.title).starts_with(&needle))
        .collect()
}

fn normalise(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A stable id per game: the catalogue route needs a shop/objectId pair and
/// feeds carry no Steam appid yet (the artwork/appid pass is a later slice).
pub fn object_id(key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// One catalogue edge, in the shape `pages/catalogue` reads.
pub fn edge(game: &Game) -> serde_json::Value {
    edge_with_appid(game, None)
}

/// The same edge with the Steam artwork the appid unlocks.
pub fn edge_with_appid(game: &Game, appid: Option<u32>) -> serde_json::Value {
    serde_json::json!({
        "id": format!("feed:{}", object_id(&game.key)),
        "shop": "feed",
        "objectId": object_id(&game.key),
        "title": game.title,
        "platform": "Windows",
        "genres": [],
        "downloadSources": game.sources,
        "libraryImageUrl": appid.map(artwork::capsule_url),
        "fileSize": game.file_size(),
        "version": game.version(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (std::path::PathBuf, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "hydra-feeds-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("steamrip.json"),
            r#"{"schema":1,"source":"steamrip","name":"STEAMRIP","downloads":[
                {"id":"a","title":"Cyberpunk 2077","game_key":"title:cyberpunk 2077",
                 "version":"2.2","fileSize":"70 GB","links":[],"uris":[]}
            ]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("fitgirlrepacks.json"),
            r#"{"schema":1,"source":"fitgirlrepacks","name":"FITGIRLREPACKS","downloads":[
                {"id":"b","title":"Cyberpunk 2077","game_key":"title:cyberpunk 2077",
                 "version":"2.1","fileSize":"69 GB","links":[],"uris":[]}
            ]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("index.json"), r#"{"sources":[]}"#).unwrap();
        (dir.clone(), dir)
    }

    #[test]
    fn one_game_one_card_with_both_sources() {
        let (path, _dir) = fixture();
        let games = load(&path);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Cyberpunk 2077");
        assert_eq!(games[0].sources, vec!["FITGIRLREPACKS", "STEAMRIP"]);
        assert_eq!(games[0].file_size(), Some("70 GB"));
        assert_eq!(games[0].rows.len(), 2);
    }

    #[test]
    fn prefix_search_and_stable_ids() {
        let (path, _dir) = fixture();
        let games = load(&path);
        assert_eq!(search(&games, "cyber").len(), 1);
        assert_eq!(search(&games, "punk").len(), 0);
        assert_eq!(object_id("title:cyberpunk 2077"), object_id("title:cyberpunk 2077"));
        assert_ne!(object_id("title:cyberpunk 2077"), object_id("title:witcher 3"));
    }
}
