//! buzzheavier (`bzzhr.to`): the file page answers with an `hx-get` attribute;
//! asking that URL with `HX-Request: true` answers `hx-redirect`, the signed file
//! URL on the CDN. The signed URL downloads over plain HTTP.
//!
//! Port of the desktop fork's `services/hosters/buzzheavier.ts`. That one read
//! the page through curl_cffi because Cloudflare judges the TLS fingerprint;
//! this crate has no impersonating client yet, so a blocked page surfaces as
//! "no hx-get" instead of a silent empty download.

use std::time::Duration;

use regex::Regex;

use crate::errors::{DlError, DlResult};
use crate::user_agent;

const ORIGIN: &str = "https://bzzhr.to";
const REFERER: &str = "https://steamrip.com/";

/// The `hx-get` path a BuzzHeavier page points at, absolute.
pub fn hx_get(html: &str) -> Option<String> {
    let pattern = Regex::new(r#"hx-get=["']([^"']+)["']"#).ok()?;
    let path = pattern
        .captures(html)?
        .get(1)?
        .as_str()
        .replace("&amp;", "&");
    Some(if path.starts_with('/') {
        format!("{ORIGIN}{path}")
    } else {
        path
    })
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .expect("BuzzHeavier client")
}

/// The signed file URL behind a BuzzHeavier page link.
pub async fn download_url(uri: &str) -> DlResult<String> {
    let http = client();
    let page = http
        .get(uri)
        .header(reqwest::header::USER_AGENT, user_agent::browser().to_string())
        .header(reqwest::header::REFERER, REFERER)
        .send()
        .await
        .map_err(|e| DlError::msg(format!("buzzheavier: {e}")))?;
    let html = page
        .text()
        .await
        .map_err(|e| DlError::msg(format!("buzzheavier: {e}")))?;
    let target = hx_get(&html)
        .ok_or_else(|| DlError::msg("buzzheavier: no hx-get on page (dead link or CF block)"))?;

    let response = http
        .get(target)
        .header(reqwest::header::USER_AGENT, user_agent::browser().to_string())
        .header(reqwest::header::REFERER, REFERER)
        .header("HX-Request", "true")
        .send()
        .await
        .map_err(|e| DlError::msg(format!("buzzheavier: {e}")))?;

    let direct = response
        .headers()
        .get("hx-redirect")
        .or_else(|| response.headers().get(reqwest::header::LOCATION))
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .ok_or_else(|| {
            DlError::msg(format!(
                "buzzheavier: no hx-redirect (HTTP {})",
                response.status().as_u16()
            ))
        })?;
    Ok(direct)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hx_get_path_is_made_absolute() {
        let page = r#"<button hx-get="/dl/abc?x=1&amp;y=2" hx-swap="none">"#;
        assert_eq!(
            hx_get(page).as_deref(),
            Some("https://bzzhr.to/dl/abc?x=1&y=2")
        );
        assert_eq!(hx_get(r#"<a hx-get='https://bzzhr.to/x'>"#).as_deref(), Some("https://bzzhr.to/x"));
        assert_eq!(hx_get("<html>nothing</html>"), None);
    }
}
