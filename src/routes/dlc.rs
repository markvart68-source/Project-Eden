//! Modul 25 (část) · DLC soubory.
//!
//! Originál při `serveDlcsLocally` servíroval staticky adresář
//! `localDlcFolder` (`/dlc`) z pracovního adresáře. Tady totéž
//! plus volitelná cache: chybějící soubor se stáhne jen
//! z konfigurované `dlc_upstream_url`, uloží do lokálního
//! adresáře a příště servíruje z disku. Cesty se validují
//! proti path traversal.

use std::path::{Component, PathBuf};

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::app::AppState;

/// Maximální velikost staženého DLC souboru.
const MAX_DLC_BYTES: u64 = 512 * 1024 * 1024;

/// Router pro `local_dlc_folder` z konfigurace; neplatná cesta
/// (bez úvodního `/`, s `..` apod.) DLC vypne.
pub fn router(config: &crate::config::Config) -> Router<AppState> {
    let folder = config.local_dlc_folder.trim_end_matches('/');
    if !config.serve_dlcs_locally || !valid_folder(folder) {
        if config.serve_dlcs_locally {
            tracing::warn!(folder, "neplatný local_dlc_folder, DLC se neservíruje");
        }
        return Router::new();
    }
    Router::new().route(&format!("{folder}/{{*path}}"), get(serve_dlc))
}

fn valid_folder(folder: &str) -> bool {
    folder.starts_with('/')
        && folder.len() > 1
        && folder
            .split('/')
            .skip(1)
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// Lokální adresář DLC (originál: `"." + localDlcFolder`).
fn dlc_dir(state: &AppState) -> PathBuf {
    state.config.dlc_directory.clone()
}

/// Bezpečná relativní cesta uvnitř DLC adresáře.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in std::path::Path::new(path).components() {
        match component {
            Component::Normal(part) => relative.push(part),
            _ => return None,
        }
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

fn content_type(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        Some("txt") => "text/plain",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

async fn serve_dlc(State(state): State<AppState>, Path(path): Path<String>) -> Response {
    let Some(relative) = safe_relative(&path) else {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    };
    let local_path = dlc_dir(&state).join(&relative);

    if let Ok(file) = tokio::fs::File::open(&local_path).await
        && let Ok(metadata) = file.metadata().await
        && metadata.is_file()
    {
        metrics::counter!("dlc_requests_total", "result" => "cache_hit").increment(1);
        // Streamovat po blocích, nečíst celý balíček do paměti;
        // Content-Length umožní klientovi průběh stahování.
        let stream = FileStream {
            file,
            buf: vec![0u8; 64 * 1024],
        };
        let mut response = Body::from_stream(stream).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static(content_type(&local_path)),
        );
        if let Ok(value) = axum::http::HeaderValue::from_str(&metadata.len().to_string()) {
            response.headers_mut().insert(header::CONTENT_LENGTH, value);
        }
        return response;
    }

    // Chybí lokálně: stáhnout jen z konfigurovaného upstreamu.
    let upstream = state.config.dlc_upstream_url.trim_end_matches('/');
    if upstream.is_empty() || !(upstream.starts_with("https://") || upstream.starts_with("http://"))
    {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    }
    let url_path = relative.to_string_lossy().replace('\\', "/");
    let url = format!("{upstream}/{url_path}");
    let response = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(60))
        .send()
        .await;
    let response = match response {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            tracing::warn!(%url, status = %response.status(), "DLC upstream vrátil chybu");
            return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
        }
        Err(err) => {
            tracing::error!(%err, %url, "stažení DLC selhalo");
            return (StatusCode::BAD_GATEWAY, "DLC download failed").into_response();
        }
    };
    if response
        .content_length()
        .is_some_and(|len| len > MAX_DLC_BYTES)
    {
        tracing::warn!(%url, "DLC soubor je příliš velký");
        return (StatusCode::BAD_GATEWAY, "DLC file too large").into_response();
    }
    let bytes = match response.bytes().await {
        Ok(bytes) if (bytes.len() as u64) <= MAX_DLC_BYTES => bytes,
        Ok(_) => return (StatusCode::BAD_GATEWAY, "DLC file too large").into_response(),
        Err(err) => {
            tracing::error!(%err, %url, "čtení DLC odpovědi selhalo");
            return (StatusCode::BAD_GATEWAY, "DLC download failed").into_response();
        }
    };

    // Uložit do cache atomicky (tmp + rename).
    if let Some(parent) = local_path.parent() {
        tokio::fs::create_dir_all(parent).await.ok();
    }
    let tmp_path = local_path.with_extension("tmp-download");
    if tokio::fs::write(&tmp_path, &bytes).await.is_ok() {
        tokio::fs::rename(&tmp_path, &local_path).await.ok();
    }
    metrics::counter!("dlc_requests_total", "result" => "downloaded").increment(1);
    tracing::info!(%url, size = bytes.len(), "DLC staženo do cache");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, content_type(&local_path))],
        bytes,
    )
        .into_response()
}

/// Stream souboru po blocích pro DLC balíčky.
struct FileStream {
    file: tokio::fs::File,
    buf: Vec<u8>,
}

impl futures_core::Stream for FileStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use tokio::io::AsyncRead;
        let this = &mut *self;
        let mut read_buf = tokio::io::ReadBuf::new(&mut this.buf);
        match Pin::new(&mut this.file).poll_read(cx, &mut read_buf) {
            Poll::Ready(Ok(())) => {
                let filled = read_buf.filled();
                if filled.is_empty() {
                    Poll::Ready(None)
                } else {
                    Poll::Ready(Some(Ok(Bytes::copy_from_slice(filled))))
                }
            }
            Poll::Ready(Err(err)) => Poll::Ready(Some(Err(err))),
            Poll::Pending => Poll::Pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_validated() {
        assert!(valid_folder("/dlc"));
        assert!(!valid_folder("dlc"));
        assert!(!valid_folder("/../etc"));
        assert!(!valid_folder("/"));
        assert_eq!(
            safe_relative("a/b/file.zip"),
            Some(PathBuf::from("a/b/file.zip"))
        );
        assert_eq!(safe_relative("../secret"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative(""), None);
    }
}
