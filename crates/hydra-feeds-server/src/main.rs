//! A local stand-in for the Hydra API, backed by the hizclone feeds.
//!
//! Point `MAIN_VITE_API_URL` at it (`http://127.0.0.1:8918`) and the catalogue
//! page draws the feed games instead of the hosted catalogue:
//!
//! ```sh
//! cargo run -p hydra-feeds-server
//! ```
//!
//! Only the read-only catalogue and game routes are served; anything else
//! answers `{}` so an account call fails the way it does when signed out. This
//! is the seam for the first port slice, not a replacement for the API crate.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hydra_feeds::{Game, edge, load, object_id, search};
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
}

fn json_header() -> Header {
    Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap()
}

fn main() {
    let state = Arc::new(Mutex::new(Catalogue {
        loaded_at: None,
        dir: hydra_feeds::default_dir(),
        games: Vec::new(),
        by_id: HashMap::new(),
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

        let answer = route(&catalogue, request.method(), &path, &query, &body);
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
    catalogue: &Catalogue,
    method: &Method,
    path: &str,
    query: &HashMap<String, String>,
    body: &str,
) -> String {
    match (method, path) {
        (&Method::Post, "/catalogue/search") => catalogue_search(catalogue, body),
        // The Home rails: a plain array, `take`/`skip` in the query.
        (&Method::Get, "/catalogue/hot") => {
            let (take, skip) = take_skip(query);
            Value::Array(
                catalogue
                    .games
                    .iter()
                    .skip(skip)
                    .take(take)
                    .map(edge)
                    .collect(),
            )
            .to_string()
        }
        (&Method::Get, "/catalogue/weekly") | (&Method::Get, "/catalogue/achievements") => {
            "[]".to_string()
        }
        // Feed games have no Steam list (trending, top sellers, ...).
        (&Method::Get, p) if p.starts_with("/catalogue/steam/") => "[]".to_string(),
        (&Method::Get, "/catalogue/steam/genres") | (&Method::Get, "/catalogue/steam/tags") => {
            "[]".to_string()
        }
        (&Method::Get, p) if p.starts_with("/catalogue/filters") => "{}".to_string(),
        (&Method::Get, "/version") => json!({ "version": "feeds" }).to_string(),
        (&Method::Get, p) => {
            let rest = p.strip_prefix("/games/feed/").unwrap_or_default();
            if rest.is_empty() {
                "{}".to_string()
            } else if let Some(id) = rest.strip_suffix("/download-sources") {
                download_sources(catalogue, id)
            } else if let Some(id) = rest.strip_suffix("/stats") {
                match catalogue.game(id) {
                    Some(game) => json!({ "objectId": id, "title": game.title }).to_string(),
                    None => "{}".to_string(),
                }
            } else if rest.contains('/') {
                // /assets, /achievements, /protondb, ... : nothing to say yet.
                "{}".to_string()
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

fn catalogue_search(catalogue: &Catalogue, body: &str) -> String {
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

    let matches = search(&catalogue.games, query);
    let count = matches.len();
    let edges: Vec<Value> = matches
        .into_iter()
        .skip(skip)
        .take(take)
        .map(edge)
        .collect();

    json!({ "count": count, "edges": edges }).to_string()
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
        "description": format!("{} — {size} from {sources}", game.title),
        "downloadSources": game.sources,
        "assets": {},
    })
    .to_string()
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
