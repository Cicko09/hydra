//! megadb.net: the page carries `finalDownloadUrl = '...'`, but that is a token
//! page, not a file. It only redirects to the CDN for the session that read it —
//! the `filehosting` cookie from the first response is the key. Without it the
//! token page answers 200 with ~10 KB of HTML, which used to be saved as the
//! archive. Resolve the redirect here and hand the engine a cookie-free CDN URL.
//!
//! Port of the desktop fork's `services/hosters/megadb.ts`.

use std::time::Duration;

use regex::Regex;
use serde_json::Value;

use crate::errors::{DlError, DlResult};
use crate::user_agent;

const REFERER: &str = "https://steamrip.com/";
/// The server enforces its countdown; earlier requests return the token page.
const COUNTDOWN: Duration = Duration::from_secs(11);

fn token(html: &str) -> Option<String> {
    let pattern = Regex::new(r"finalDownloadUrl\s*=\s*'([^']+)'").ok()?;
    Some(pattern.captures(html)?.get(1)?.as_str().replace("&amp;", "&"))
}

fn cookie_header(response: &reqwest::Response) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The file URL behind a megadb page link.
pub async fn download_url(uri: &str) -> DlResult<String> {
    let page = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| DlError::msg(e.to_string()))?
        .get(uri)
        .header(reqwest::header::USER_AGENT, user_agent::browser().to_string())
        .header(reqwest::header::REFERER, REFERER)
        .send()
        .await
        .map_err(|e| DlError::msg(format!("megadb: {e}")))?;
    let cookies = cookie_header(&page);
    let body = page
        .text()
        .await
        .map_err(|e| DlError::msg(format!("megadb: {e}")))?;
    let url = token(&body).ok_or_else(|| DlError::msg("megadb: no finalDownloadUrl"))?;

    tokio::time::sleep(COUNTDOWN).await;

    let mut request = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|e| DlError::msg(e.to_string()))?
        .get(&url)
        .header(reqwest::header::USER_AGENT, user_agent::browser().to_string())
        .header(reqwest::header::REFERER, REFERER);
    if !cookies.is_empty() {
        request = request.header(reqwest::header::COOKIE, cookies);
    }
    let response = request
        .send()
        .await
        .map_err(|e| DlError::msg(format!("megadb: {e}")))?;

    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| DlError::msg("megadb: no redirect to the file"))?;
    Ok(location)
}

/// Kept for the shim: the JSON shape a caller may want when debugging.
pub fn describe(url: &str) -> Value {
    serde_json::json!({ "host": "megadb", "url": url })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_read_from_the_page() {
        let html = r#"<script>var finalDownloadUrl = 'https://megadb.net/dl/abc?token=1&amp;x=2';</script>"#;
        assert_eq!(
            token(html).as_deref(),
            Some("https://megadb.net/dl/abc?token=1&x=2")
        );
        assert_eq!(token("<html>no token</html>"), None);
    }
}
