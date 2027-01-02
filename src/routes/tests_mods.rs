//! Integrační testy modů: override DLC, dashboard seznam
//! a přepínání, audit a oprávnění (jen plný admin).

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
    state: AppState,
    dir: PathBuf,
    mods_dir: PathBuf,
    config_path: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// Server s lokálním DLC `Package-1.txt` a jedním modem,
/// který ho přepisuje; mody podle parametru zapnuté/vypnuté.
fn fixture(mods_enabled: bool) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-mods-http-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let dlc_dir = dir.join("dlc");
    let mods_dir = dir.join("mods");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(dlc_dir.join("Package-1.txt"), b"original-dlc-content").unwrap();
    let mod_dir = mods_dir.join("title-mod");
    std::fs::create_dir_all(mod_dir.join("dlc")).unwrap();
    std::fs::write(
        mod_dir.join("mod.toml"),
        "name = \"Title mod\"\nversion = \"1.0\"\ndescription = \"Nový title screen\"\npriority = 5\n",
    )
    .unwrap();
    std::fs::write(mod_dir.join("dlc/Package-1.txt"), b"mod-override-content").unwrap();
    std::fs::create_dir_all(mod_dir.join("endpoint/title-screen")).unwrap();
    std::fs::write(
        mod_dir.join("endpoint/title-screen/config.json"),
        br#"{"background":"eden"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(mod_dir.join("endpoint/gamescripts")).unwrap();
    std::fs::write(mod_dir.join("endpoint/gamescripts/custom.xml"), b"<mod/>").unwrap();
    std::fs::write(mod_dir.join("endpoint/evil.exe"), b"MZ").unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dlc_dir,
        mods_enabled,
        mods_directory: mods_dir.clone(),
        ..Config::default()
    };
    let config_path = dir.join("config.toml");
    config.save(&config_path).unwrap();
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    )
    .with_config_path(config_path.clone());
    Fixture {
        app: service(state.clone()),
        state,
        dir,
        mods_dir,
        config_path,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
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
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, headers, bytes.to_vec())
}

async fn call_admin_json(
    app: &AppService,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let (status, _, bytes) = call(
        app,
        method,
        path,
        &[
            ("x-admin-key", ADMIN_KEY),
            ("content-type", "application/json"),
        ],
        Body::from(body.to_string()),
    )
    .await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&bytes)}));
    (status, value)
}

#[tokio::test]
async fn disabled_mods_serve_original_dlc() {
    let fx = fixture(false);
    let (status, _, body) = call(&fx.app, "GET", "/dlc/Package-1.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"original-dlc-content");
    // Dashboard seznam mod vidí i při vypnutých modech,
    // ale nic se z něj neservíruje.
    let (status, value) = call_admin_json(&fx.app, "GET", "/dashboard/api/mods", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["data"]["enabled"], false);
    assert_eq!(value["data"]["mods"][0]["folder"], "title-mod");
    assert_eq!(value["data"]["mods"][0]["active_overrides"], json!([]));
}

#[tokio::test]
async fn enabled_override_wins_with_range_and_etag() {
    let fx = fixture(true);
    let (status, headers, body) =
        call(&fx.app, "GET", "/dlc/Package-1.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"mod-override-content");
    let etag = headers
        .get("etag")
        .expect("ETag override odpovědi")
        .to_str()
        .unwrap()
        .to_owned();

    // Podmíněný požadavek se shodným ETagem -> 304.
    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/dlc/Package-1.txt",
        &[("if-none-match", &etag)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    // Range obnovení stahování funguje i na override.
    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/dlc/Package-1.txt",
        &[("range", "bytes=4-11")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(body, b"override");
    assert_eq!(
        headers.get("content-range").unwrap().to_str().unwrap(),
        "bytes 4-11/20"
    );
}

#[tokio::test]
async fn dashboard_toggle_mod_and_global_with_audit() {
    let fx = fixture(false);
    // Bez přihlášení 401, stránka i API.
    let (status, _, _) = call(&fx.app, "GET", "/dashboard/api/mods", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, value) = call_admin_json(
        &fx.app,
        "POST",
        "/dashboard/api/mods/toggle",
        json!({"folder": "../ven", "enabled": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["success"], false);

    // Zapnutí celku přes dashboard platí hned a uloží se
    // do config souboru.
    let (status, value) = call_admin_json(
        &fx.app,
        "POST",
        "/dashboard/api/mods/enabled",
        json!({"enabled": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["data"]["enabled"], true);
    let mods = value["data"]["mods"].as_array().unwrap();
    let title_mod = mods.iter().find(|m| m["folder"] == "title-mod").unwrap();
    assert_eq!(title_mod["active_overrides"], json!(["Package-1.txt"]));
    // Zapnutí mods samo nainstalovalo a zapnulo vestavěný
    // title screen mod; dashboard ho ukazuje jako builtin.
    let builtin = mods
        .iter()
        .find(|m| m["folder"] == "project-eden-title-screen")
        .expect("vestavěný title screen mod po zapnutí mods");
    assert_eq!(builtin["builtin"], true);
    assert_eq!(builtin["enabled"], true);
    assert!(
        builtin["active_overrides"]
            .as_array()
            .unwrap()
            .iter()
            .any(|path| path
                .as_str()
                .is_some_and(|path| path.ends_with("SystemMenus-r489034-ZQF3WHG4.zip"))),
        "{builtin}"
    );
    let saved = std::fs::read_to_string(&fx.config_path).unwrap();
    assert!(saved.contains("mods_enabled = true"), "{saved}");
    let (_, _, body) = call(&fx.app, "GET", "/dlc/Package-1.txt", &[], Body::empty()).await;
    assert_eq!(body, b"mod-override-content");

    // Vypnutí jednotlivého modu uloží enabled do manifestu
    // a hned se servíruje původní DLC.
    let (status, value) = call_admin_json(
        &fx.app,
        "POST",
        "/dashboard/api/mods/toggle",
        json!({"folder": "title-mod", "enabled": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mods = value["data"]["mods"].as_array().unwrap();
    assert_eq!(
        mods.iter().find(|m| m["folder"] == "title-mod").unwrap()["enabled"],
        false
    );
    let manifest = std::fs::read_to_string(fx.mods_dir.join("title-mod/mod.toml")).unwrap();
    assert!(manifest.contains("enabled = false"), "{manifest}");
    assert!(manifest.contains("name = \"Title mod\""), "{manifest}");
    let (_, _, body) = call(&fx.app, "GET", "/dlc/Package-1.txt", &[], Body::empty()).await;
    assert_eq!(body, b"original-dlc-content");

    // Obnovení indexu bez restartu nový mod najde.
    let new_mod = fx.mods_dir.join("druhy-mod");
    std::fs::create_dir_all(new_mod.join("dlc")).unwrap();
    std::fs::write(new_mod.join("mod.toml"), "name = \"Druhý\"\n").unwrap();
    std::fs::write(new_mod.join("dlc/Extra-1.txt"), b"extra").unwrap();
    let (status, value) =
        call_admin_json(&fx.app, "POST", "/dashboard/api/mods/reload", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(value["data"]["mods"].as_array().unwrap().len(), 3);
    let (status, _, body) = call(&fx.app, "GET", "/dlc/Extra-1.txt", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"extra");

    // Audit obsahuje zapnutí celku, přepnutí modu i reload.
    let actions: Vec<String> = fx
        .state
        .db
        .list_audit_log(20)
        .unwrap()
        .into_iter()
        .map(|entry| entry.action)
        .collect();
    assert!(
        actions.iter().any(|action| action == "mods_enabled"),
        "{actions:?}"
    );
    assert!(
        actions.iter().any(|action| action == "mod_toggle"),
        "{actions:?}"
    );
    assert!(
        actions.iter().any(|action| action == "mods_reload"),
        "{actions:?}"
    );

    // Stránka modů se adminovi renderuje (česky i anglicky).
    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/dashboard/mods",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Mody"));
    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/dashboard/mods",
        &[("x-admin-key", ADMIN_KEY), ("cookie", "dash_lang=en")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Mods enabled"));
}

#[tokio::test]
async fn moderator_cannot_use_mods_like_config() {
    let fx = fixture(true);
    fx.state
        .db
        .create_invited_admin_account(
            "mod@example.com",
            crate::admin_auth::AdminRole::Moderator,
            &crate::admin_auth::invite_token_hash("mod-token"),
            crate::routes::common::now_secs() + 3600,
            "admin@example.com",
            crate::routes::common::now_secs(),
        )
        .unwrap();
    fx.state
        .db
        .accept_admin_invite(
            &crate::admin_auth::invite_token_hash("mod-token"),
            &crate::admin_auth::hash_password("mod-password-123").unwrap(),
            crate::routes::common::now_secs(),
        )
        .unwrap();
    fx.state.admin_sessions.lock().unwrap().insert(
        "mod-session".to_owned(),
        (std::time::Instant::now(), "mod@example.com".to_owned()),
    );
    let mod_auth = [("cookie", "adminSession=mod-session")];
    for (method, path) in [
        ("GET", "/dashboard/mods"),
        ("GET", "/dashboard/api/mods"),
        ("POST", "/dashboard/api/mods/reload"),
        ("POST", "/dashboard/api/mods/toggle"),
        ("POST", "/dashboard/api/mods/enabled"),
    ] {
        let (status, _, _) = call(&fx.app, method, path, &mod_auth, Body::from("{}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn endpoint_moding_manifest_files_and_title_screen() {
    let fx = fixture(true);
    let (status, _, body) = call(&fx.app, "GET", "/mods/api/v1/manifest", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["apiVersion"], 1);
    assert_eq!(manifest["enabled"], true);
    let module = manifest["mods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["folder"] == "title-mod")
        .expect("title-mod v manifestu");
    let files = module["files"].as_array().unwrap();
    let paths: Vec<&str> = files.iter().filter_map(|f| f["path"].as_str()).collect();
    assert!(
        paths.contains(&"endpoint/title-screen/config.json"),
        "{paths:?}"
    );
    assert!(
        paths.contains(&"endpoint/gamescripts/custom.xml"),
        "{paths:?}"
    );
    assert!(paths.contains(&"dlc/Package-1.txt"), "{paths:?}");
    assert!(!paths.iter().any(|p| p.ends_with(".exe")), "{paths:?}");
    let config = files
        .iter()
        .find(|f| f["path"] == "endpoint/title-screen/config.json")
        .unwrap();
    assert_eq!(config["category"], "title_screen");
    assert_eq!(config["kind"], "endpoint");
    assert_eq!(config["sha256"].as_str().unwrap().len(), 64);

    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/mods/api/v1/files/title-mod/endpoint/title-screen/config.json",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, br#"{"background":"eden"}"#.to_vec());
    let etag = headers.get("etag").unwrap().to_str().unwrap().to_owned();
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mods/api/v1/files/title-mod/endpoint/title-screen/config.json",
        &[("if-none-match", &etag)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);

    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/mods/api/v1/files/title-mod/dlc/Package-1.txt",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"mod-override-content".to_vec());

    // Traversal, manifest modu i zakázaná přípona = 404.
    for path in [
        "/mods/api/v1/files/title-mod/endpoint/../mod.toml",
        "/mods/api/v1/files/title-mod/mod.toml",
        "/mods/api/v1/files/title-mod/endpoint/evil.exe",
        "/mods/api/v1/files/neexistuje/endpoint/title-screen/config.json",
    ] {
        let (status, _, _) = call(&fx.app, "GET", path, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/mods/api/v1/title-screen",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let title: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(title["enabled"], true);
    assert!(
        title["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "endpoint/title-screen/config.json")
    );
}

#[tokio::test]
async fn endpoint_moding_disabled_mods_empty_manifest() {
    let fx = fixture(false);
    let (status, _, body) = call(&fx.app, "GET", "/mods/api/v1/manifest", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let manifest: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest["enabled"], false);
    assert!(manifest["mods"].as_array().unwrap().is_empty());
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mods/api/v1/files/title-mod/endpoint/title-screen/config.json",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
