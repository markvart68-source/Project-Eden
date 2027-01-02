//! Endpoint moding: klient (nebo loader) se serveru přímo
//! zeptá na módy mimo DLC mechanismus.
//!
//! - `GET /mods/api/v1/manifest` – JSON manifest zapnutých
//!   modů a jejich souborů (cesta, kategorie, velikost,
//!   SHA-256, URL ke stažení).
//! - `GET /mods/api/v1/files/{folder}/{*path}` – stažení
//!   jednoho souboru modu (ETag = SHA-256, 304).
//! - `GET /mods/api/v1/title-screen` – zkratka: jen soubory
//!   kategorie `title_screen` ze všech zapnutých modů.
//!
//! Soubory modu pro endpoint žijí v `mods/<mod>/endpoint/**`
//! (hluboké modování: title screen, menu, gamescripts,
//! grafika, konfigurace…), vedle toho manifest uvádí i
//! aktivní DLC override soubory modu (`kind: "dlc"`), aby
//! klient viděl všechno na jednom místě. Při vypnutých
//! modech (`mods_enabled = false`) manifest vrací
//! `enabled: false` a prázdný seznam a soubory 404, takže
//! se chování serveru bez modů nemění.
//!
//! Bezpečnost: servírují se jen soubory zapnutých platných
//! modů, jen povolené přípony, bez `..`, kanonická cesta
//! musí zůstat uvnitř složky modu (symlink ven = 404).

use std::path::{Component, Path, PathBuf};

use axum::Router;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::app::AppState;

/// Největší soubor servírovaný přes endpoint (64 MiB;
/// velké DLC balíčky dál chodí přes DLC cestu).
const MAX_ENDPOINT_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Nejvíc endpoint souborů v jednom modu.
const MAX_ENDPOINT_FILES: usize = 2_000;

/// Povolené přípony endpoint souborů (hluboké modování bez
/// spustitelných souborů a konfigurace serveru).
const ALLOWED_EXTENSIONS: &[&str] = &[
    "json", "xml", "txt", "toml", "mnt", "mns", "mno", "rgb", "png", "jpg", "jpeg", "webp",
    "bcell", "bsv2", "bsv3", "proto", "wav", "ogg", "mp3", "zip",
];

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestFile {
    /// Cesta uvnitř modu (`endpoint/...` nebo `dlc/...`).
    path: String,
    /// `endpoint` (soubor pro endpoint moding) nebo `dlc`
    /// (aktivní DLC override).
    kind: &'static str,
    /// Kategorie pro klienta: title_screen, menu,
    /// gamescripts, graphics, audio, config, data, other.
    category: &'static str,
    size: u64,
    sha256: String,
    url: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestMod {
    folder: String,
    name: String,
    version: String,
    description: String,
    priority: i64,
    builtin: bool,
    files: Vec<ManifestFile>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    api_version: u32,
    enabled: bool,
    title_screen_suppressed: bool,
    mods: Vec<ManifestMod>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/mods/api/v1/manifest", get(manifest))
        .route("/mods/api/v1/title-screen", get(title_screen))
        .route("/mods/api/v1/files/{folder}/{*path}", get(file))
}

fn category(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.contains("titlescreen")
        || lower.contains("title-screen")
        || lower.contains("title_screen")
        || lower.contains("systemmenus")
    {
        "title_screen"
    } else if lower.contains("gamescripts") {
        "gamescripts"
    } else if lower.ends_with(".mnt")
        || lower.ends_with(".mns")
        || lower.ends_with(".mno")
        || lower.contains("menu")
    {
        "menu"
    } else if [
        ".rgb", ".png", ".jpg", ".jpeg", ".webp", ".bcell", ".bsv2", ".bsv3",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
    {
        "graphics"
    } else if [".wav", ".ogg", ".mp3"]
        .iter()
        .any(|ext| lower.ends_with(ext))
    {
        "audio"
    } else if [".json", ".toml"].iter().any(|ext| lower.ends_with(ext)) {
        "config"
    } else if lower.ends_with(".xml") || lower.ends_with(".proto") {
        "data"
    } else {
        "other"
    }
}

fn allowed_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ALLOWED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Relativní cesta s `/` pro manifest/URL.
fn relative_slash(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Endpoint soubory jednoho modu (`endpoint/**`), jen
/// povolené přípony a velikost, kanonicky uvnitř modu.
fn endpoint_files(mod_dir: &Path) -> Vec<(String, PathBuf)> {
    let endpoint_dir = mod_dir.join("endpoint");
    let Ok(canonical_mod) = mod_dir.canonicalize() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![endpoint_dir];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() && allowed_extension(&path) {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.len() > MAX_ENDPOINT_FILE_BYTES {
                    continue;
                }
                let Ok(canonical) = path.canonicalize() else {
                    continue;
                };
                if !canonical.starts_with(&canonical_mod) {
                    continue;
                }
                if let Some(relative) = relative_slash(mod_dir, &path) {
                    out.push((relative, canonical));
                }
                if out.len() >= MAX_ENDPOINT_FILES {
                    out.sort();
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

fn manifest_file(
    folder: &str,
    kind: &'static str,
    relative: &str,
    path: &Path,
) -> Option<ManifestFile> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_ENDPOINT_FILE_BYTES && kind == "endpoint" {
        return None;
    }
    Some(ManifestFile {
        path: relative.to_owned(),
        kind,
        category: category(relative),
        size: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        url: format!("/mods/api/v1/files/{folder}/{relative}"),
    })
}

fn build_manifest(state: &AppState) -> Manifest {
    let snapshot = state.mods.snapshot();
    if !snapshot.enabled {
        return Manifest {
            api_version: 1,
            enabled: false,
            title_screen_suppressed: snapshot.title_screen_suppressed,
            mods: Vec::new(),
        };
    }
    let overrides = state.mods.active_overrides();
    let mut mods = Vec::new();
    for module in snapshot
        .mods
        .iter()
        .filter(|m| m.valid && m.enabled && m.blocked_reason.is_none())
    {
        let mod_dir = state.mods.directory().join(&module.folder);
        let mut files = Vec::new();
        for (relative, path) in endpoint_files(&mod_dir) {
            if let Some(file) = manifest_file(&module.folder, "endpoint", &relative, &path) {
                files.push(file);
            }
        }
        for active in overrides.iter().filter(|o| o.folder == module.folder) {
            let relative = format!("dlc/{}", active.relative);
            if let Some(file) = manifest_file(&module.folder, "dlc", &relative, &active.path) {
                files.push(file);
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        mods.push(ManifestMod {
            folder: module.folder.clone(),
            name: module.name.clone(),
            version: module.version.clone(),
            description: module.description.clone(),
            priority: module.priority,
            builtin: module.builtin,
            files,
        });
    }
    // Vyšší priorita první, jako při řešení konfliktů.
    mods.sort_by(|a, b| {
        b.priority
            .cmp(&a.priority)
            .then_with(|| a.folder.cmp(&b.folder))
    });
    Manifest {
        api_version: 1,
        enabled: true,
        title_screen_suppressed: snapshot.title_screen_suppressed,
        mods,
    }
}

async fn manifest(State(state): State<AppState>) -> Response {
    let manifest = build_manifest(&state);
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-cache")],
        axum::Json(serde_json::to_value(manifest).unwrap_or_else(|_| serde_json::json!({}))),
    )
        .into_response()
}

async fn title_screen(State(state): State<AppState>) -> Response {
    let manifest = build_manifest(&state);
    let files: Vec<serde_json::Value> = manifest
        .mods
        .iter()
        .flat_map(|module| {
            module
                .files
                .iter()
                .filter(|file| file.category == "title_screen")
                .map(|file| {
                    serde_json::json!({
                        "mod": module.folder,
                        "path": file.path,
                        "kind": file.kind,
                        "size": file.size,
                        "sha256": file.sha256,
                        "url": file.url,
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-cache")],
        axum::Json(serde_json::json!({
            "apiVersion": 1,
            "enabled": manifest.enabled,
            "suppressed": manifest.title_screen_suppressed,
            "files": files,
        })),
    )
        .into_response()
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("json") => "application/json",
        Some("xml" | "mnt" | "mns" | "mno") => "application/xml",
        Some("txt" | "toml") => "text/plain; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("mp3") => "audio/mpeg",
        Some("zip") => "application/zip",
        _ => "application/octet-stream",
    }
}

async fn file(
    State(state): State<AppState>,
    AxumPath((folder, path)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let not_found = || (StatusCode::NOT_FOUND, "not found").into_response();
    if !state.mods.is_enabled() {
        return not_found();
    }
    let snapshot = state.mods.snapshot();
    let Some(module) = snapshot
        .mods
        .iter()
        .find(|m| m.folder == folder && m.valid && m.enabled && m.blocked_reason.is_none())
    else {
        return not_found();
    };
    // Jen endpoint/** a aktivní dlc override vítěze; nic jiného
    // (mod.toml, cizí soubory) se přes endpoint neservíruje.
    let resolved: Option<PathBuf> = if let Some(rest) = path.strip_prefix("endpoint/") {
        let candidate = state
            .mods
            .directory()
            .join(&module.folder)
            .join("endpoint")
            .join(rest);
        let mod_dir = state.mods.directory().join(&module.folder).join("endpoint");
        match (candidate.canonicalize(), mod_dir.canonicalize()) {
            (Ok(canonical), Ok(root))
                if canonical.starts_with(&root)
                    && canonical.is_file()
                    && allowed_extension(&canonical) =>
            {
                Some(canonical)
            }
            _ => None,
        }
    } else if let Some(rest) = path.strip_prefix("dlc/") {
        state
            .mods
            .active_overrides()
            .into_iter()
            .find(|active| active.folder == module.folder && active.relative == rest)
            .map(|active| active.path)
    } else {
        None
    };
    let Some(resolved) = resolved else {
        return not_found();
    };
    let Ok(bytes) = std::fs::read(&resolved) else {
        return not_found();
    };
    if path.starts_with("endpoint/") && bytes.len() as u64 > MAX_ENDPOINT_FILE_BYTES {
        return not_found();
    }
    let etag = format!("\"{}\"", sha256_hex(&bytes));
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value == etag || value == "*")
    {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, "no-cache".to_owned()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type(&resolved).to_owned()),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "no-cache".to_owned()),
        ],
        bytes,
    )
        .into_response()
}
