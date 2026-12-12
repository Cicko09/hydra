//! Resolve a hoster page link to its direct file URL, the way the download
//! manager does: `cargo run -p hydra-downloads --example resolve -- <url>`.

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Some(url) = std::env::args().nth(1) else {
        eprintln!("usage: resolve <hoster page url>");
        std::process::exit(2);
    };
    let result: Result<String, String> = if url.contains("megadb.net") {
        hydra_downloads::hosters::megadb::download_url(&url)
            .await
            .map_err(|e| e.to_string())
    } else if url.contains("bzzhr.to") || url.contains("buzzheavier.com") {
        hydra_downloads::hosters::buzzheavier::download_url(&url)
            .await
            .map_err(|e| e.to_string())
    } else {
        Err(format!("no resolver for {url}"))
    };
    match result {
        Ok(direct) => println!("{direct}"),
        Err(error) => {
            eprintln!("resolve failed: {error}");
            std::process::exit(1);
        }
    }
}
