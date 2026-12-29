//! Integrační testy Fáze 5 · Provoz (moduly 24–27):
//! zálohy přes dashboard API, DLC cache, /metrics.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::Database;
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";

struct Fixture {
    app: AppService,
    dir: PathBuf,
    data_dir: PathBuf,
    dlc_dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(upstream_url: String) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-ops-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let dlc_dir = dir.join("dlc");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(data_dir.join("note.txt"), b"v1").unwrap();
    std::fs::write(dlc_dir.join("local.txt"), b"local-dlc").unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dlc_dir.clone(),
        dlc_upstream_url: upstream_url,
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    Fixture {
        app: service(state),
        dir,
        data_dir,
        dlc_dir,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, String) {
    let mut builder = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Jako `call`, ale vrací i hlavičky a surové tělo (DLC testy).
async fn call_full(
    app: &AppService,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method("GET").uri(path);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

fn header_str<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .unwrap_or_else(|| panic!("chybí hlavička {name}: {headers:?}"))
        .to_str()
        .unwrap()
}

async fn call_json(app: &AppService, path: &str, body: Value) -> (StatusCode, Value) {
    let (status, text) = call(
        app,
        "POST",
        path,
        &[
            ("x-admin-key", ADMIN_KEY),
            ("content-type", "application/json"),
        ],
        Body::from(body.to_string()),
    )
    .await;
    let value = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
    (status, value)
}

#[tokio::test]
async fn backup_create_restore_delete_via_dashboard_api() {
    let fx = fixture(String::new());

    // Bez admina zálohy nejsou dostupné.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &[],
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, created) = call_json(
        &fx.app,
        "/dashboard/api/backups/create",
        json!({"reason": "manual"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let name = created["backup"]["name"].as_str().unwrap().to_owned();

    std::fs::write(fx.data_dir.join("note.txt"), b"v2").unwrap();
    let (status, restored) = call_json(
        &fx.app,
        "/dashboard/api/backups/restore",
        json!({"backupName": name}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(restored["success"], true);
    assert_eq!(std::fs::read(fx.data_dir.join("note.txt")).unwrap(), b"v1");

    let (status, list) = call(
        &fx.app,
        "GET",
        "/dashboard/api/backups/list",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_str(&list).unwrap();
    // Původní záloha + pre-restore záloha.
    assert_eq!(list["backupCount"], 2);
    assert!(list["lastBackupTime"].is_number());

    let (status, deleted) = call_json(
        &fx.app,
        "/dashboard/api/backups/delete",
        json!({"backupName": name}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["success"], true);
}

#[tokio::test]
async fn metrics_require_admin_and_report_http() {
    let fx = fixture(String::new());
    let (status, _) = call(&fx.app, "GET", "/health", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = call(&fx.app, "GET", "/metrics", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, text) = call(
        &fx.app,
        "GET",
        "/metrics",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains("http_requests_total"), "{text}");
    assert!(text.contains("http_request_duration_ms"), "{text}");
    assert!(text.contains("connected_users"), "{text}");
    assert!(text.contains(r#"route="/health""#), "{text}");
}

#[tokio::test]
async fn dlc_serves_local_and_rejects_traversal() {
    let fx = fixture(String::new());
    let (status, text) = call(&fx.app, "GET", "/dlc/local.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "local-dlc");

    let (status, _) = call(&fx.app, "GET", "/dlc/missing.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, _) = call(
        &fx.app,
        "GET",
        "/dlc/%2e%2e%2fdata%2fnote.txt",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// Jednoduchý HTTP upstream pro test stažení DLC do cache.
fn spawn_upstream() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let body = b"downloaded-dlc";
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\ncontent-type: text/plain\r\n\r\n",
                body.len()
            );
            stream.write_all(response.as_bytes()).ok();
            stream.write_all(body).ok();
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn dlc_downloads_missing_file_from_upstream_into_cache() {
    let fx = fixture(spawn_upstream());
    let (status, text) = call(&fx.app, "GET", "/dlc/remote.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "downloaded-dlc");
    // Soubor je uložený v lokální cache.
    assert_eq!(
        std::fs::read(fx.dlc_dir.join("remote.txt")).unwrap(),
        b"downloaded-dlc"
    );
}

#[tokio::test]
async fn dlc_cache_headers_and_conditional_requests() {
    let fx = fixture(String::new());
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), b"package-bytes").unwrap();
    std::fs::write(fx.dlc_dir.join("DLCIndex-Main.xml"), b"<DlcIndex />").unwrap();

    // Balíček: ETag, Last-Modified a denní cache.
    let (status, headers, body) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"package-bytes");
    let etag = header_str(&headers, "etag").to_owned();
    assert!(etag.starts_with("\""), "{etag}");
    let last_modified = header_str(&headers, "last-modified").to_owned();
    assert!(last_modified.ends_with(" GMT"), "{last_modified}");
    assert_eq!(
        header_str(&headers, "cache-control"),
        "public, max-age=86400, must-revalidate"
    );
    assert_eq!(header_str(&headers, "content-length"), "13");

    // If-None-Match (i slabý/seznam/hvězdička) -> 304 bez těla.
    for value in [
        etag.clone(),
        format!("W/{etag}"),
        format!("\"other\", {etag}"),
        "*".to_owned(),
    ] {
        let (status, headers, body) =
            call_full(&fx.app, "/dlc/Package-1.zip", &[("if-none-match", &value)]).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{value}");
        assert!(body.is_empty());
        assert_eq!(header_str(&headers, "etag"), etag);
        assert_eq!(header_str(&headers, "last-modified"), last_modified);
    }

    // If-Modified-Since samo 304 nedává (sekundové rozlišení
    // by nechalo starou verzi): plná odpověď.
    let (status, _, body) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("if-modified-since", &last_modified)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"package-bytes");
    let (status, _, body) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("if-modified-since", "Sun, 06 Nov 1994 08:49:37 GMT")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"package-bytes");

    // If-None-Match má přednost: neshoda + čerstvé datum -> 200.
    let (status, _, _) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[
            ("if-none-match", "\"other\""),
            ("if-modified-since", &last_modified),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Index má jen pětiminutovou cache.
    let (status, headers, _) = call_full(&fx.app, "/dlc/DLCIndex-Main.xml", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        header_str(&headers, "cache-control"),
        "public, max-age=300, must-revalidate"
    );
}

#[tokio::test]
async fn dlc_index_fallback_generates_zip_from_main_xml() {
    let fx = fixture(String::new());
    let xml = b"<DlcIndex><Package /></DlcIndex>";
    std::fs::write(fx.dlc_dir.join("DLCIndex-Main.xml"), xml).unwrap();
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), b"package-bytes").unwrap();

    // Chybějící index verze klienta -> ZIP z hlavního XML, ne 404.
    let (status, headers, body) = call_full(&fx.app, "/dlc/DLCIndex-v4-69-5-abc123.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header_str(&headers, "content-type"), "application/zip");
    assert_eq!(
        header_str(&headers, "x-project-eden-dlc-index-fallback"),
        "main-index"
    );
    assert_eq!(
        header_str(&headers, "cache-control"),
        "public, max-age=300, must-revalidate"
    );
    let etag = header_str(&headers, "etag").to_owned();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&body)).unwrap();
    let mut names = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        names.push(entry.name().unwrap().into_owned());
        let mut content = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut content).unwrap();
        assert_eq!(content, xml);
    }
    assert_eq!(
        names,
        vec![
            "DLCIndex-Main.xml".to_owned(),
            "DLCIndex-v4-69-5-abc123.xml".to_owned()
        ]
    );

    // Podmíněný požadavek na vygenerovaný ZIP -> 304.
    let (status, _, body) = call_full(
        &fx.app,
        "/dlc/DLCIndex-v4-69-5-abc123.zip",
        &[("if-none-match", &etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    // Index v podadresáři verze se obslouží z hlavního v kořeni
    // a balíček z indexu se dál stáhne normálně.
    let (status, _, _) = call_full(&fx.app, "/dlc/4.69/DLCIndex-v4-69-5-abc123.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, body) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"package-bytes");

    // Chybějící ne-index soubor zůstává 404.
    let (status, _, _) = call_full(&fx.app, "/dlc/Missing-1.zip", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dlc_index_fallback_serves_main_zip_and_extracts_xml() {
    let fx = fixture(String::new());
    let xml = b"<DlcIndex><Package /></DlcIndex>";
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .start_file(
            "DLCIndex-Main.xml",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    std::io::Write::write_all(&mut writer, xml).unwrap();
    let main_zip = writer.finish().unwrap().into_inner();
    std::fs::write(fx.dlc_dir.join("DLCIndex-Main.zip"), &main_zip).unwrap();

    // ZIP -> přesně hlavní ZIP index.
    let (status, headers, body) = call_full(&fx.app, "/dlc/DLCIndex-v4-69-5-abc123.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, main_zip);
    assert_eq!(
        header_str(&headers, "x-project-eden-dlc-index-fallback"),
        "main-index"
    );

    // XML -> XML vytažené z hlavního ZIP indexu.
    let (status, headers, body) = call_full(&fx.app, "/dlc/DLCIndex-v4-69-5-abc123.xml", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, xml);
    assert_eq!(header_str(&headers, "content-type"), "application/xml");

    // Bez hlavního indexu zůstává 404.
    let fx = fixture(String::new());
    let (status, _, _) = call_full(&fx.app, "/dlc/DLCIndex-v4-69-5-abc123.zip", &[]).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn dlc_range_resume_etag_change_and_completeness() {
    use sha2::Digest;
    let fx = fixture(String::new());
    let package: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), &package).unwrap();

    // Celé stažení: délka, hash, Accept-Ranges, žádný gzip.
    let (status, headers, body) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(header_str(&headers, "content-length"), "100000");
    assert_eq!(header_str(&headers, "accept-ranges"), "bytes");
    assert!(headers.get("content-encoding").is_none());
    assert_eq!(
        format!("{:x}", sha2::Sha256::digest(&body)),
        format!("{:x}", sha2::Sha256::digest(&package))
    );
    let etag = header_str(&headers, "etag").to_owned();
    let last_modified = header_str(&headers, "last-modified").to_owned();

    // Přerušené stažení po 40 000 B a obnovení přes Range:
    // slepenec musí dát přesně celý balíček.
    let mut downloaded = body[..40_000].to_vec();
    let (status, headers, rest) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("range", "bytes=40000-"), ("if-range", &etag)],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        header_str(&headers, "content-range"),
        "bytes 40000-99999/100000"
    );
    assert_eq!(header_str(&headers, "content-length"), "60000");
    assert_eq!(header_str(&headers, "accept-ranges"), "bytes");
    downloaded.extend_from_slice(&rest);
    assert_eq!(downloaded, package);

    // Uzavřený rozsah, suffix a If-Range s datem.
    let (status, headers, part) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("range", "bytes=10-19")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(header_str(&headers, "content-range"), "bytes 10-19/100000");
    assert_eq!(part, package[10..20]);
    let (status, _, tail) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("range", "bytes=-5")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(tail, package[99_995..]);
    let (status, _, _) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("range", "bytes=10-19"), ("if-range", &last_modified)],
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);

    // If-Range s cizím ETagem / datem: celá nová verze, ne část.
    for if_range in ["\"other\"", "Sun, 06 Nov 1994 08:49:37 GMT"] {
        let (status, _, body) = call_full(
            &fx.app,
            "/dlc/Package-1.zip",
            &[("range", "bytes=40000-"), ("if-range", if_range)],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{if_range}");
        assert_eq!(body, package);
    }

    // Nesplnitelný rozsah -> 416 s Content-Range */délka.
    let (status, headers, body) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("range", "bytes=100000-")]).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(header_str(&headers, "content-range"), "bytes */100000");
    assert!(body.is_empty());

    // 304 jen při shodném ETagu; neshoda -> plná odpověď.
    let (status, _, body) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("if-none-match", &etag)]).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    let (status, _, body) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("if-none-match", "\"other\"")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, package);

    // Změna balíčku (jiný obsah, stejná velikost) zneplatní
    // ETag: starý ETag už 304 nedá a If-Range se starým
    // ETagem vrátí celou novou verzi.
    let changed: Vec<u8> = package.iter().map(|b| b ^ 0xFF).collect();
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), &changed).unwrap();
    let (status, headers, body) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("if-none-match", &etag)]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, changed);
    assert_ne!(header_str(&headers, "etag"), etag);
    let (status, _, body) = call_full(
        &fx.app,
        "/dlc/Package-1.zip",
        &[("range", "bytes=40000-"), ("if-range", &etag)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, changed);
}

#[tokio::test]
async fn dlc_incomplete_cache_and_upstream_never_served() {
    // Manifest říká 9 B, v cache je jen 5 B (zkrácené stažení):
    // bez upstreamu chyba místo části balíčku.
    let fx = fixture(String::new());
    let crc = crate::dlc_check::crc32_bytes(b"123456789");
    std::fs::write(
        fx.dlc_dir.join("DLCIndex-Main.xml"),
        format!(
            "<DlcIndex><Package><FileSize val=\"9\" />\
             <IndexFileCRC val=\"{crc}\" />\
             <FileName val=\"Main:Package-1.zip\" /></Package></DlcIndex>"
        ),
    )
    .unwrap();
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), b"12345").unwrap();
    let (status, _, body) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_ne!(body, b"12345");

    // Úplný balíček podle manifestu se servíruje normálně,
    // index se negzipuje a délka sedí.
    std::fs::write(fx.dlc_dir.join("Package-1.zip"), b"123456789").unwrap();
    let (status, _, body) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"123456789");
    let (status, headers, body) = call_full(
        &fx.app,
        "/dlc/DLCIndex-Main.xml",
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("content-encoding").is_none());
    assert_eq!(
        header_str(&headers, "content-length"),
        body.len().to_string()
    );
}

/// Upstream, který deklaruje delší tělo, než pošle (zkrácení),
/// případně pošle balíček nesedící s manifestem.
fn spawn_truncated_upstream(body: &'static [u8], declared: usize) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut buffer = [0u8; 4096];
            let _ = stream.read(&mut buffer);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {declared}\r\n\
                 content-type: application/zip\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).ok();
            stream.write_all(body).ok();
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn dlc_upstream_truncated_or_manifest_mismatch_not_cached() {
    // Zkrácená odpověď upstreamu: 502 a nic v cache.
    let fx = fixture(spawn_truncated_upstream(b"12345", 9));
    let (status, _, _) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!fx.dlc_dir.join("Package-1.zip").exists());

    // Délka sedí, ale obsah nesedí s CRC manifestu: 502, necacheuje se.
    let fx = fixture(spawn_truncated_upstream(b"12345678X", 9));
    let crc = crate::dlc_check::crc32_bytes(b"123456789");
    std::fs::write(
        fx.dlc_dir.join("DLCIndex-Main.xml"),
        format!(
            "<DlcIndex><Package><FileSize val=\"9\" />\
             <IndexFileCRC val=\"{crc}\" />\
             <FileName val=\"Main:Package-1.zip\" /></Package></DlcIndex>"
        ),
    )
    .unwrap();
    let (status, _, _) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(!fx.dlc_dir.join("Package-1.zip").exists());

    // Správný balíček z upstreamu projde a uloží se celý.
    let fx = fixture(spawn_truncated_upstream(b"123456789", 9));
    std::fs::write(
        fx.dlc_dir.join("DLCIndex-Main.xml"),
        format!(
            "<DlcIndex><Package><FileSize val=\"9\" />\
             <IndexFileCRC val=\"{crc}\" />\
             <FileName val=\"Main:Package-1.zip\" /></Package></DlcIndex>"
        ),
    )
    .unwrap();
    let (status, headers, body) = call_full(&fx.app, "/dlc/Package-1.zip", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"123456789");
    assert_eq!(header_str(&headers, "content-length"), "9");
    assert_eq!(
        std::fs::read(fx.dlc_dir.join("Package-1.zip")).unwrap(),
        b"123456789"
    );
    // Obnovení i pro právě stažený / cacheovaný balíček.
    let (status, headers, body) =
        call_full(&fx.app, "/dlc/Package-1.zip", &[("range", "bytes=5-")]).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(header_str(&headers, "content-range"), "bytes 5-8/9");
    assert_eq!(body, b"6789");
}
