//! A local stand-in for the Hydra API, backed by the hizclone feeds.
//!
//! Point `MAIN_VITE_API_URL` at it (`http://127.0.0.1:8918`) and the catalogue
//! draws the feed games instead of the hosted catalogue:
//!
//! ```sh
//! HIZ_FEEDS_URL=... HIZ_FEEDS_TOKEN=... cargo run -p hydra-feeds-server
//! ```
//!
//! On start it syncs the published feeds (when `HIZ_FEEDS_URL` is set) and reads
//! them from `~/feeds`. Only the read-only catalogue and game routes are served;
//! anything else answers `{}` so an account call fails the way it does when
//! signed out.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hydra_feeds::artwork::{AppIdCache, capsule_url};
use hydra_feeds::{Game, edge_with_appid, load, object_id, search, sync};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Response, Server};

const ADDRESS: &str = "127.0.0.1:8918";
const CACHE_TTL: Duration = Duration::from_secs(300);
const DEFAULT_TAKE: usize = 30;

struct Catalogue {
    loaded_at: Option<Instant>,
    dir: std::path::PathBuf,
    games: Vec<Game>,
    /// `objectId` -> index in `games`, so `/games/feed/<id>` is a lookup.
    by_id: HashMap<String, usize>,
    /// Feed title -> Steam appid, so a card has a cover.
    appids: AppIdCache,
}

impl Catalogue {
    fn refresh(&mut self) {
        let fresh = self.loaded_at.is_some_and(|at| at.elapsed() < CACHE_TTL);
        if fresh {
            return;
        }
        self.games = load(&self.dir);
        self.by_id = self
            .games
            .iter()
            .enumerate()
            .map(|(index, game)| (object_id(&game.key), index))
            .collect();
        self.loaded_at = Some(Instant::now());
        eprintln!(
            "[feeds] {} games from {}",
            self.games.len(),
            self.dir.display()
        );
    }

    fn game(&self, id: &str) -> Option<&Game> {
        self.by_id.get(id).and_then(|index| self.games.get(*index))
    }

    /// The edges for a page of indices, with Steam covers for the titles that
    /// resolve (cached, so only the first view of a page pays for it).
    fn edges(&mut self, indices: &[usize]) -> Vec<Value> {
        let titles: Vec<String> = indices
            .iter()
            .map(|index| self.games[*index].title.clone())
            .collect();
        let appids = self.appids.appids(&titles);
        indices
            .iter()
            .map(|index| {
                let game = &self.games[*index];
                let appid = appids.get(&game.title).copied().flatten();
                edge_with_appid(game, appid)
            })
            .collect()
    }
}

fn json_header() -> Header {
    Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap()
}

fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = hydra_feeds::default_dir();
    if let Ok(url) = std::env::var("HIZ_FEEDS_URL") {
        let token = std::env::var("HIZ_FEEDS_TOKEN").ok();
        match sync::sync(&url, token.as_deref(), &dir) {
            Ok(report) => eprintln!(
                "[feeds] synced: {} downloaded, {} unchanged, {} removed",
                report.downloaded, report.skipped, report.removed
            ),
            Err(error) => eprintln!("[feeds] sync failed, using the local copy: {error}"),
        }
    }

    let state = Arc::new(Mutex::new(Catalogue {
        loaded_at: None,
        dir,
        games: Vec::new(),
        by_id: HashMap::new(),
        appids: AppIdCache::open(hydra_feeds::artwork::cache_path()),
    }));
    let server = Server::http(ADDRESS).expect("bind the feeds server");
    eprintln!("[feeds] listening on http://{ADDRESS}");

    for mut request in server.incoming_requests() {
        let url = request.url().to_string();
        let path = url.split('?').next().unwrap_or("").to_string();
        let query = parse_query(&url);
        let body = if request.method() == &Method::Post {
            read_body(&mut request)
        } else {
            String::new()
        };

        let mut catalogue = state.lock().unwrap();
        catalogue.refresh();
        let answer = route(&mut catalogue, request.method(), &path, &query, &body);
        let _ = request.respond(Response::from_string(answer).with_header(json_header()));
    }
}

fn parse_query(url: &str) -> HashMap<String, String> {
    url.split_once('?')
        .map(|(_, qs)| {
            qs.split('&')
                .filter_map(|pair| pair.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn take_skip(query: &HashMap<String, String>) -> (usize, usize) {
    let read = |key: &str, default: usize| {
        query
            .get(key)
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(default)
    };
    (read("take", DEFAULT_TAKE), read("skip", 0))
}

fn route(
    catalogue: &mut Catalogue,
    method: &Method,
    path: &str,
    query: &HashMap<String, String>,
    body: &str,
) -> String {
    match (method, path) {
        (&Method::Post, "/catalogue/search") => catalogue_search(catalogue, body),
        // The Home rails: a plain array, `take`/`skip` in the query.
        (&Method::Get, "/catalogue/all") | (&Method::Get, "/catalogue/hot") => {
            let (take, skip) = take_skip(query);
            let indices: Vec<usize> = (skip..catalogue.games.len()).take(take).collect();
            Value::Array(catalogue.edges(&indices)).to_string()
        }
        // The port\'s home shelf: "new" and "updated" come from the feed's own
        // change log; with no log yet (a first sync) they show the catalogue.
        (&Method::Get, "/catalogue/new") | (&Method::Get, "/catalogue/updated") => {
            let kind = path.trim_start_matches("/catalogue/");
            let (take, skip) = take_skip(query);
            let mut indices: Vec<usize> = changed_games(catalogue, kind);
            indices = if indices.is_empty() {
                (skip..catalogue.games.len()).take(take).collect()
            } else {
                indices.into_iter().skip(skip).take(take).collect()
            };
            Value::Array(catalogue.edges(&indices)).to_string()
        }
        // The hero: the newest feed game, with its Steam hero art and a line
        // about where it comes from (the home page's own hero card).
        (&Method::Get, "/catalogue/featured") => {
            let Some(game) = catalogue.games.first() else {
                return "[]".to_string();
            };
            let id = object_id(&game.key);
            let appid = catalogue.appids.appid(&game.title);
            let description = format!(
                "{} — {} from {}",
                game.title,
                game.file_size().unwrap_or("size unknown"),
                game.sources.join(" · ")
            );
            let item = json!({
                "shop": "feed",
                "objectId": id,
                "title": game.title,
                "description": description,
                "uri": format!("/game/feed/{id}"),
                "libraryHeroImageUrl": appid.map(hydra_feeds::artwork::hero_url),
                "logoImageUrl": appid.map(hydra_feeds::artwork::logo_url),
                "libraryImageUrl": appid.map(capsule_url),
            });
            json!([item]).to_string()
        }
        (&Method::Get, "/catalogue/weekly") | (&Method::Get, "/catalogue/achievements") => {
            "[]".to_string()
        }
        // Feed games have no Steam list (trending, top sellers, ...).
        (&Method::Get, p) if p.starts_with("/catalogue/steam/") => "[]".to_string(),
        (&Method::Get, p) if p.starts_with("/catalogue/filters") => "{}".to_string(),
        (&Method::Get, "/version") => json!({ "version": "feeds" }).to_string(),
        (&Method::Get, p) => {
            let rest = p.strip_prefix("/games/feed/").unwrap_or_default();
            if rest.is_empty() {
                "{}".to_string()
            } else if let Some(id) = rest.strip_suffix("/download-sources") {
                download_sources(catalogue, id)
            } else if rest.contains('/') {
                artwork(catalogue, rest)
            } else {
                game_details(catalogue, rest)
            }
        }
        _ => "{}".to_string(),
    }
}

fn read_body(request: &mut tiny_http::Request) -> String {
    let mut body = String::new();
    let mut reader = request.as_reader();
    let _ = std::io::Read::read_to_string(&mut reader, &mut body);
    body
}

fn catalogue_search(catalogue: &mut Catalogue, body: &str) -> String {
    let request: Value = serde_json::from_str(body).unwrap_or_default();
    let query = request
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let take = request
        .get("take")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TAKE as u64) as usize;
    let skip = request.get("skip").and_then(Value::as_u64).unwrap_or(0) as usize;

    let matches: Vec<usize> = search(&catalogue.games, query)
        .into_iter()
        .map(|game| catalogue.by_id[&object_id(&game.key)])
        .collect();
    let count = matches.len();
    let page: Vec<usize> = matches.into_iter().skip(skip).take(take).collect();

    json!({ "count": count, "edges": catalogue.edges(&page) }).to_string()
}

/// Games the feed's change log lists for `kind` ("new" or "updated"), newest
/// first, as indices into the catalogue.
fn changed_games(catalogue: &Catalogue, kind: &str) -> Vec<usize> {
    let Ok(log) = std::fs::read_to_string(catalogue.dir.join("feed-changes.log")) else {
        return Vec::new();
    };
    let key = |title: &str| {
        title
            .to_lowercase()
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let by_title: HashMap<String, usize> = catalogue
        .games
        .iter()
        .enumerate()
        .map(|(index, game)| (key(&game.title), index))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in log.lines().rev() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if entry.get("kind").and_then(Value::as_str) != Some(kind) {
            continue;
        }
        let Some(title) = entry.get("title").and_then(Value::as_str) else {
            continue;
        };
        if let Some(index) = by_title.get(&key(title)).copied()
            && seen.insert(index)
        {
            out.push(index);
        }
    }
    out
}

fn game_details(catalogue: &Catalogue, id: &str) -> String {
    let Some(game) = catalogue.game(id) else {
        return "{}".to_string();
    };
    let size = game.file_size().unwrap_or_default();
    let sources = game.sources.join(" · ");
    json!({
        "shop": "feed",
        "objectId": id,
        "title": game.title,
        "description": format!("{size} from {sources}"),
        "downloadSources": game.sources,
    })
    .to_string()
}

/// `GET /games/feed/<id>/assets` and friends. Artwork is the app's own Steam
/// URLs; the rest (`achievements`, `protondb`, ...) has nothing to say yet.
fn artwork(catalogue: &Catalogue, rest: &str) -> String {
    let Some((id, kind)) = rest.split_once('/') else {
        return "{}".to_string();
    };
    if kind != "assets" {
        return "{}".to_string();
    }
    let Some(game) = catalogue.game(id) else {
        return "{}".to_string();
    };
    let appid = AppIdCache::open(hydra_feeds::artwork::cache_path()).appid(&game.title);
    match appid {
        Some(appid) => json!({
            "coverImageUrl": capsule_url(appid),
            "libraryImageUrl": capsule_url(appid),
        })
        .to_string(),
        None => "{}".to_string(),
    }
}

/// `GET /games/feed/<id>/download-sources`: one row per source that carries the
/// game, `uris` being every link the feed published for it.
fn download_sources(catalogue: &Catalogue, id: &str) -> String {
    let Some(game) = catalogue.game(id) else {
        return "[]".to_string();
    };
    let rows: Vec<Value> = game
        .rows
        .iter()
        .map(|row| {
            let uris: Vec<&str> = row
                .links
                .iter()
                .map(|link| link.url.as_str())
                .chain(row.uris.iter().map(String::as_str))
                .filter(|url| !url.is_empty())
                .collect();
            json!({
                "title": row.title,
                "repacker": row.label,
                "fileSize": row.file_size,
                "uploadDate": row.upload_date,
                "version": row.version,
                "uris": uris,
                "page": row.page,
            })
        })
        .collect();
    Value::Array(rows).to_string()
}
