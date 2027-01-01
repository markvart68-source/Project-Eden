//! Integrační testy dashboardů Fáze 4 (moduly 21–23).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use prost::Message;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";
const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "spravne-heslo-123";

struct Fixture {
    app: AppService,
    state: AppState,
    dir: PathBuf,
    config_path: PathBuf,
    backup_dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn user(mayhem_id: &str, user_id: i64, name: &str, email: &str, token: &str) -> UserRecord {
    UserRecord {
        mayhem_id: Some(mayhem_id.to_owned()),
        user_id: Some(user_id),
        user_name: Some(name.to_owned()),
        user_email: Some(email.to_owned()),
        user_cred: Some(12_345),
        user_access_token: Some(token.to_owned()),
        ..Default::default()
    }
}

fn fixture() -> Fixture {
    fixture_with_https(false)
}

fn fixture_with_https(https_enabled: bool) -> Fixture {
    fixture_with(https_enabled, None)
}

fn fixture_with(
    https_enabled: bool,
    event_restore: Option<crate::event_restore::EventRestoreConfig>,
) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-dashboard-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_donuts: 25,
        admin_key: ADMIN_KEY.to_owned(),
        jwt_secret: "test-jwt-secret".to_owned(),
        tsto_api_key: "test-tsto-key".to_owned(),
        smtp_pass: "test-smtp-pass".to_owned(),
        backup_directory: backup_dir.clone(),
        dlc_directory: dir.join("dlc"),
        town_viewer_assets_dir: dir.join("town-viewer-assets"),
        town_viewer_cache_dir: dir.join("town-viewer-cache"),
        crash_log_directory: dir.join("crashes"),
        apk_patcher_temp_dir: dir.join("apk-patcher"),
        memory_dump_directory: dir.join("dumps"),
        https_enabled,
        mods_enabled: event_restore.is_some(),
        mods_directory: dir.join("mods"),
        event_restore: event_restore.unwrap_or_default(),
        ..Config::default()
    };
    let config_path = dir.join("config.toml");
    config.save(&config_path).unwrap();

    let db = Database::open_in_memory().unwrap();
    let mut homer = user("111", 1001, "Homer", "homer@example.test", "token-a");
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    std::fs::write(&land_path, b"homer-town").unwrap();
    homer.land_save_path = Some(land_path.to_string_lossy().into_owned());
    db.insert_user(&homer).unwrap();
    db.insert_user(&user("222", 1002, "Marge", "marge@example.test", "token-b"))
        .unwrap();
    db.insert_user(&user("333", 1003, "Bart", "bart@example.test", "token-c"))
        .unwrap();

    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(config_path.clone());
    state
        .sessions
        .track_session("1001", "111", "test-host", Some("Homer".to_owned()));
    let app = service(state.clone());
    Fixture {
        app,
        state,
        dir,
        config_path,
        backup_dir,
    }
}

struct TestResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl TestResponse {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|err| panic!("odpověď není JSON ({err}): {}", self.text()))
    }

    fn set_cookie(&self) -> String {
        self.headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    }

    fn cookie_pair(&self, name: &str) -> String {
        let set_cookie = self.set_cookie();
        let pair = set_cookie.split(';').next().unwrap_or_default();
        assert!(
            pair.starts_with(&format!("{name}=")),
            "chybí cookie {name}: {set_cookie}"
        );
        pair.to_owned()
    }
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> TestResponse {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(body.into()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    TestResponse {
        status,
        headers,
        body,
    }
}

async fn call_json(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> TestResponse {
    let mut all_headers = vec![("content-type", "application/json")];
    all_headers.extend_from_slice(headers);
    call(
        app,
        method,
        uri,
        &all_headers,
        serde_json::to_vec(&body).unwrap(),
    )
    .await
}

/// Setup admin účtu (první spuštění) a session cookie z něj.
/// Při opakovaném volání nad stejnou fixturou se místo setupu
/// přihlásí e-mailem a heslem.
async fn admin_cookie(app: &AppService) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": ADMIN_EMAIL,
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    let response = if response.status == StatusCode::CONFLICT {
        call_json(
            app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
        )
        .await
    } else {
        response
    };
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let set_cookie = response.set_cookie();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    // Bez HTTPS nesmí být Secure, jinak by cookie přes
    // lokální HTTP nefungovala (HTTPS varianta má vlastní test).
    assert!(!set_cookie.contains("Secure"), "{set_cookie}");
    assert!(!set_cookie.contains(ADMIN_KEY), "cookie nesmí nést klíč");
    assert!(
        !set_cookie.contains(ADMIN_PASSWORD),
        "cookie nesmí nést heslo"
    );
    response.cookie_pair("adminSession")
}

async fn user_cookie(app: &AppService, email: &str) -> String {
    let response = call_json(
        app,
        "POST",
        "/userdash/api/login",
        &[],
        json!({"email": email, "code": "12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.set_cookie().contains("HttpOnly"));
    response.cookie_pair("userToken")
}

/// Platné město pro import (protobuf LandMessage jako export
/// z originálu); import neplatné soubory odmítá.
fn valid_town(id: &str) -> Vec<u8> {
    use prost::Message;
    crate::proto::data::LandMessage {
        id: Some(id.to_owned()),
        ..Default::default()
    }
    .encode_to_vec()
}

fn multipart_body(fields: &[(&str, &str)], town: Option<&[u8]>) -> (String, Vec<u8>) {
    let boundary = "----gsr-dashboard-test-boundary";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some(town) = town {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"town\"; filename=\"town.land\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(town);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn admin_login_session_and_logout() {
    let fx = fixture();

    // Bez admin účtu dashboard nabídne setup, ne login.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Vytvořit admin účet"));
    assert!(!response.text().contains("<h1>General</h1>"));

    // Login před setupem nefunguje.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Setup: krátké heslo a neshodná hesla neprojdou.
    for body in [
        json!({"email": ADMIN_EMAIL, "password": "kratke", "password_confirm": "kratke"}),
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD, "password_confirm": "jine-heslo-123"}),
        json!({"email": "neplatny", "password": ADMIN_PASSWORD, "password_confirm": ADMIN_PASSWORD}),
    ] {
        let response = call_json(&fx.app, "POST", "/dashboard/setup", &[], body).await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{}",
            response.text()
        );
    }

    let cookie = admin_cookie(&fx.app).await;

    // Setup podruhé už nejde.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": "jiny@example.com",
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Bez přihlášení login stránka (e-mail + heslo), špatné heslo 401.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert!(response.text().contains("Přihlásit se"));
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "spatne-heslo-123"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Přihlášení admin klíčem v prohlížeči už nefunguje.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"key": ADMIN_KEY}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Výchozí jazyk dashboardu je čeština (cookie dash_lang).
    for (path, heading) in [
        ("/dashboard", "<h1>Přehled</h1>"),
        ("/dashboard/event", "<h1>Event</h1>"),
        ("/dashboard/users", "<h1>Uživatelé</h1>"),
        ("/dashboard/players", "<h1>Hráči</h1>"),
        ("/dashboard/savefiles", "<h1>Uložená města</h1>"),
        ("/dashboard/backups", "<h1>Zálohy</h1>"),
        ("/dashboard/config", "<h1>Konfigurace</h1>"),
        ("/dashboard/logs", "<h1>Logy</h1>"),
        ("/dashboard/console", "<h1>Konzole</h1>"),
        ("/dashboard/security", "<h1>Zabezpečení</h1>"),
    ] {
        let response = call(
            &fx.app,
            "GET",
            path,
            &[("cookie", cookie.as_str())],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        assert!(response.text().contains(heading), "{path}");
    }

    // Hlavička x-admin-key pro API klienty funguje dál,
    // původní cookie adminKey už ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let legacy = format!("adminKey={ADMIN_KEY}");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", legacy.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call(
        &fx.app,
        "POST",
        "/dashboard/logout",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Logged you out");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_api_general_event_players_and_backups() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/players/count",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["data"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/players/current",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["players"][0]["username"], "Homer");
    assert_eq!(body["data"]["statistics"]["totalActive"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["status"], "Online");
    assert_eq!(body["connectedUsers"], 1);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({"timestamp": 1_700_000_000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["lobbyTime"], 1_700_000_000_000i64);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/get",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], 1_700_000_000_000i64);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({"timestamp": 0}),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], 0);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/general/stop",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Stopped Server");
    assert!(!fx.state.running.load(Ordering::Relaxed));

    // Dashboard zůstává dostupný, user dashboard při zastavení ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["status"], "Offline");
    let response = call(&fx.app, "GET", "/userdash", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/general/start",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.text(), "Started Server");
    assert!(fx.state.running.load(Ordering::Relaxed));

    std::fs::write(
        fx.backup_dir.join("backup-test.json"),
        serde_json::to_vec(&json!({
            "name": "backup-test",
            "created": "2026-12-23T00:00:00Z",
            "size": 2048,
            "reason": "manual",
            "files": 3,
            "timestamp": 1_700_000_000
        }))
        .unwrap(),
    )
    .unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/backups/list",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["backupCount"], 1);
    assert_eq!(body["backups"][0]["name"], "backup-test");

    // Fáze 5: create/delete/restore skutečně fungují.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &auth,
        json!({"reason": "manual"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let created = response.json();
    assert_eq!(created["success"], true);
    let backup_name = created["backup"]["name"].as_str().unwrap().to_owned();
    assert!(fx.backup_dir.join(format!("{backup_name}.zip")).exists());

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/restore",
        &auth,
        json!({"backupName": backup_name}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["success"], true);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &auth,
        json!({"backupName": backup_name}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["success"], true);

    // Bez názvu a s traversal názvem musí API odmítnout.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/restore",
        &auth,
        json!({"backupName": "../evil"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn admin_api_users_savefiles_config_and_logs() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "Hom"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["UserName"], "Homer");

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/update",
        &auth,
        json!({"mayhemId": "111", "field": "UserName", "newValue": "Homer2"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/update",
        &auth,
        json!({"mayhemId": "111", "field": "UserAccessToken", "newValue": "x"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/setDonuts",
        &auth,
        json!({"mayhemId": "111", "donuts": 777}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Donuts updated");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "111"}),
    )
    .await;
    let body = response.json();
    assert_eq!(body["data"][0]["UserName"], "Homer2");
    assert_eq!(body["data"][0]["DonutCount"], 777);

    let marge_town = valid_town("222");
    let (content_type, multipart) = multipart_body(&[("mayhemId", "222")], Some(&marge_town));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/export?mayhemId=222",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, marge_town);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["starting_donuts"], 25);
    for field in ["admin_key", "jwt_secret", "tsto_api_key", "smtp_pass"] {
        assert_eq!(body[field], "", "{field} musí být maskované");
    }

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/config/update",
        &auth,
        json!({
            "starting_donuts": 77,
            "admin_key": "",
            "unknown_field": "ignored"
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Updated config");
    let saved = std::fs::read_to_string(&fx.config_path).unwrap();
    assert!(saved.contains("starting_donuts = 77"), "{saved}");
    assert!(saved.contains(&format!("admin_key = \"{ADMIN_KEY}\"")));
    assert!(!saved.contains("unknown_field"));

    // Po uložení ukazuje formulář uložené hodnoty ze souboru,
    // ne startovní účinnou konfiguraci (dřív se po uložení
    // znovu zobrazila stará hodnota).
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["starting_donuts"], 77);
    assert!(body["_env_overrides"].is_array());
    assert!(body["_live_mods_enabled"].is_boolean());
    assert!(body["event_restore"]["title_screen_policy"].is_string());

    // Restart se v testu nikdy nevolá úspěšně, jen bez auth.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/config/restart",
        &[],
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/logs?lines=5",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.json()["data"].is_array());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/logs/stream",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/delete?mayhemId=222",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted town");

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/delete",
        &auth,
        json!({"mayhemId": "333"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted user");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/get",
        &auth,
        json!({"page": 1, "pageSize": 10, "query": "Bart"}),
    )
    .await;
    assert!(response.json()["data"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn user_dashboard_account_and_town_flow() {
    let fx = fixture();

    // User dashboard sdílí jazyk/vzhled s admin dashboardem:
    // výchozí čeština, angličtina přes cookie dash_lang.
    let response = call(&fx.app, "GET", "/userdash", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("Nejsi přihlášený."));
    assert!(
        response
            .text()
            .contains(r#"<html lang="cs" data-theme="auto">"#)
    );
    let response = call(&fx.app, "GET", "/userdash/login", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Přihlášení</h1>"));
    let response = call(&fx.app, "GET", "/userdash/signup", &[], Body::empty()).await;
    assert!(response.text().contains("<h1>Registrace</h1>"));
    let en = [("cookie", "dash_lang=en; dash_theme=light")];
    let response = call(&fx.app, "GET", "/userdash", &en, Body::empty()).await;
    assert!(response.text().contains("You are not logged in."));
    assert!(
        response
            .text()
            .contains(r#"<html lang="en" data-theme="light">"#)
    );
    let response = call(&fx.app, "GET", "/userdash/login", &en, Body::empty()).await;
    assert!(response.text().contains("<h1>Login</h1>"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "User created successfully");
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.text(), "Email already in use");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[],
        json!({"email": "lisa@example.test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.text(),
        "Verification code delivery is not configured"
    );

    let cookie = user_cookie(&fx.app, "lisa@example.test").await;
    let auth = [("cookie", cookie.as_str())];
    let response = call(&fx.app, "GET", "/userdash", &auth, Body::empty()).await;
    assert!(response.text().contains("Uživatelský dashboard"));
    assert!(response.text().contains("Nebezpečná zóna"));
    assert!(!response.text().contains("Nejsi přihlášený."));

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["email"], "lisa@example.test");
    assert!(body["username"].as_str().unwrap().starts_with("lisa_"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/changeUsername",
        &auth,
        json!({"username": "LisaSimpson"}),
    )
    .await;
    assert_eq!(response.text(), "Updated username");
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/changeEmail",
        &auth,
        json!({"email": "lisa2@example.test"}),
    )
    .await;
    assert_eq!(response.text(), "Updated email");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["username"], "LisaSimpson");
    assert_eq!(body["email"], "lisa2@example.test");

    let lisa_town = valid_town("lisa");
    let (content_type, multipart) = multipart_body(&[], Some(&lisa_town));
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadTown",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/exportTown",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, lisa_town);

    let response = call_json(&fx.app, "POST", "/userdash/api/logout", &auth, json!({})).await;
    assert_eq!(response.text(), "Logged you out");
    assert!(response.set_cookie().contains("Max-Age=0"));

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/deleteAccount",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.text(), "Deleted user");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn user_dashboard_simple_mode_toggle() {
    let fx = fixture();
    let cookie = user_cookie(&fx.app, "homer@example.test").await;
    let auth = [("cookie", cookie.as_str())];

    // Nový hráč bez vlastní volby: výchozí zjednodušený režim
    // z konfigurace, přepínač v horní liště, pokročilé sekce
    // označené k skrytí a právní odkazy viditelné.
    let response = call(&fx.app, "GET", "/userdash", &auth, Body::empty()).await;
    let text = response.text();
    assert!(text.contains(r#"<body data-ud-mode="simple">"#), "{text}");
    assert!(text.contains(r#"id="ud-mode""#));
    assert!(text.contains("Zjednodušený"));
    assert!(text.contains("ud-card-wide ud-advanced"));
    assert!(text.contains("/public/terms"));
    assert!(text.contains("/public/privacy"));
    assert!(text.contains("Nebezpečná zóna"));
    // Prohlížeč měst je pod tlačítkem jako podstránka;
    // v simple režimu má jen základní ovládání.
    assert!(text.contains(r#"href="/userdash/townviewer""#));
    assert!(!text.contains("tv-canvas"));
    // Pokročilé API se v simple režimu nenačítá.
    assert!(text.contains("if (!UD_SIMPLE)"));
    let response = call(&fx.app, "GET", "/userdash/townviewer", &auth, Body::empty()).await;
    let text = response.text();
    assert!(text.contains(r#"<body data-ud-mode="simple">"#), "{text}");
    assert!(text.contains("tv-canvas"));
    assert!(text.contains("simple: true"));
    assert!(text.contains("data-tv-advanced"));

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["dashboardMode"], "simple");
    assert_eq!(response.json()["dashboardModeDefault"], "simple");

    // Cookie volba platí, dokud hráč nemá volbu v účtu.
    let with_cookie = format!("{cookie}; dash_ud_mode=full");
    let response = call(
        &fx.app,
        "GET",
        "/userdash",
        &[("cookie", with_cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert!(response.text().contains(r#"<body data-ud-mode="full">"#));

    // Přepnutí uloží volbu do účtu i cookie; cizí mayhemId
    // v těle se ignoruje (mění se jen vlastní účet).
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/mode",
        &auth,
        json!({"mode": "full", "mayhemId": "222"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["mode"], "full");
    assert!(response.set_cookie().contains("dash_ud_mode=full"));
    assert_eq!(
        fx.state
            .db
            .player_access("111")
            .unwrap()
            .userdash_mode
            .as_deref(),
        Some("full")
    );
    assert_eq!(
        fx.state.db.player_access("222").unwrap().userdash_mode,
        None
    );

    // Volba v účtu má přednost před cookie (jiné zařízení).
    let with_cookie = format!("{cookie}; dash_ud_mode=simple");
    let response = call(
        &fx.app,
        "GET",
        "/userdash",
        &[("cookie", with_cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert!(response.text().contains(r#"<body data-ud-mode="full">"#));
    let response = call(&fx.app, "GET", "/userdash/townviewer", &auth, Body::empty()).await;
    let text = response.text();
    assert!(text.contains(r#"<body data-ud-mode="full">"#), "{text}");
    assert!(text.contains("simple: false"));

    // Zpět na simple a neplatný režim / bez přihlášení.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/mode",
        &auth,
        json!({"mode": "simple"}),
    )
    .await;
    assert_eq!(response.json()["mode"], "simple");
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/mode",
        &auth,
        json!({"mode": "advanced"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/mode",
        &[],
        json!({"mode": "full"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Skrytí je jen vizuální: API pokročilých sekcí dál
    // funguje pro vlastní účet i ve zjednodušeném režimu.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/currencies",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn user_dashboard_friends_flow() {
    let fx = fixture();
    let homer = user_cookie(&fx.app, "homer@example.test").await;
    let marge = user_cookie(&fx.app, "marge@example.test").await;
    let homer_auth = [("cookie", homer.as_str())];
    let marge_auth = [("cookie", marge.as_str())];

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/search",
        &homer_auth,
        json!({"username": "Mar"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["found"], true);
    assert_eq!(body["user"]["mayhemId"], "222");
    assert_eq!(body["relationshipStatus"], "none");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/send-request",
        &homer_auth,
        json!({"targetMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/send-request",
        &homer_auth,
        json!({"targetMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], false);
    assert_eq!(response.json()["message"], "Already pending");

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/pending-sent",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["pending"][0]["username"], "Marge");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/pending-received",
        &marge_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["pending"][0]["username"], "Homer");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/accept-request",
        &marge_auth,
        json!({"fromMayhemId": "111"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &homer_auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["friends"][0]["username"], "Marge");
    assert_eq!(body["friends"][0]["isOnline"], false);

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/friends/remove",
        &homer_auth,
        json!({"friendMayhemId": "222"}),
    )
    .await;
    assert_eq!(response.json()["success"], true);
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/list",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert!(response.json()["friends"].as_array().unwrap().is_empty());

    // Debug seznam uživatelů už není dostupný s pouhým user tokenem.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/friends/debug/all-users",
        &homer_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/friends/debug/all-users",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["users"].as_array().unwrap().len(), 3);
}

fn current_totp_code(secret_base32: &str) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret_base32).unwrap();
    let totp = totp_rs::Builder::new()
        .with_algorithm(totp_rs::Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .with_account_name(ADMIN_EMAIL)
        .with_issuer(Some("Project Eden"))
        .build()
        .unwrap();
    totp.generate_current().to_string()
}

#[tokio::test]
async fn admin_two_factor_and_recovery_codes() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Stav zabezpečení před zapnutím 2FA.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["email"], ADMIN_EMAIL);
    assert_eq!(response.json()["totp_enabled"], false);

    // Bez přihlášení nastavení zabezpečení nejde.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Zapnutí 2FA: secret + URI + QR, potvrzení špatným kódem neprojde.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/enable",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let secret = response.json()["secret"].as_str().unwrap().to_owned();
    assert!(
        response.json()["otpauth_uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/")
    );
    assert!(response.json()["qr_svg"].as_str().unwrap().contains("<svg"));

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/confirm",
        &auth,
        json!({"code": "000000"}),
    )
    .await;
    // 000000 by výjimečně mohl být platný kód; pak test pokračuje jinak.
    let recovery_codes: Vec<String> = if response.status == StatusCode::UNAUTHORIZED {
        let code = current_totp_code(&secret);
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/security/totp/confirm",
            &auth,
            json!({"code": code}),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        response.json()["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    } else {
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        response.json()["recovery_codes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(recovery_codes.len(), 8);

    // Přihlášení teď vyžaduje druhý krok.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["totp_required"], true);
    let pending = response.cookie_pair("adminPending2fa");

    // Špatný kód neprojde, správný ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": "spatny-kod"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let code = current_totp_code(&secret);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": code}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let session = response.cookie_pair("adminSession");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        &[("cookie", session.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Záložní kód funguje jednou, podruhé už ne.
    for (index, expected) in [(0, StatusCode::OK), (0, StatusCode::UNAUTHORIZED)] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
        )
        .await;
        let pending = response.cookie_pair("adminPending2fa");
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login/totp",
            &[("cookie", pending.as_str())],
            json!({"code": recovery_codes[index]}),
        )
        .await;
        assert_eq!(response.status, expected, "{}", response.text());
    }

    // Vypnutí 2FA vyžaduje heslo i kód; pak stačí zase heslo.
    let auth = [("cookie", session.as_str())];
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/disable",
        &auth,
        json!({"current_password": "spatne-heslo-123", "code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/disable",
        &auth,
        json!({"current_password": ADMIN_PASSWORD, "code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.json()["totp_required"], false);
}

#[tokio::test]
async fn admin_password_change_and_login_rate_limit() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Změna hesla: špatné současné neprojde, správné ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &auth,
        json!({"current_password": "spatne-heslo-123", "new_password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &auth,
        json!({"current_password": ADMIN_PASSWORD, "new_password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Staré heslo už nefunguje, nové ano.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": ADMIN_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Rate limit: po 5 neúspěších je přihlášení zamčené (429),
    // a to i se správným heslem.
    for _ in 0..5 {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/login",
            &[],
            json!({"email": ADMIN_EMAIL, "password": "spatne-heslo-123"}),
        )
        .await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    }
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": ADMIN_EMAIL, "password": "nove-heslo-456"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn general_page_shows_setup_checklist() {
    let fx = fixture();
    // Bez přihlášení checklist vidět není (setup/login stránka).
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        !response.text().contains("Průvodce prvním spuštěním"),
        "{}",
        response.text()
    );

    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let body = response.text();
    assert!(body.contains("Průvodce prvním spuštěním"), "{body}");
    // Admin účet po setupu splněný, SMTP/TSTO ve fixtuře ne.
    assert!(
        body.contains("✓ <strong>Admin účet vytvořen</strong>"),
        "{body}"
    );
    assert!(
        body.contains("✗ <strong>SMTP / TSTO API nastaveno</strong>"),
        "{body}"
    );
    assert!(body.contains("DLC složka existuje"), "{body}");
    assert!(body.contains("Zálohy zapnuté"), "{body}");
    assert!(body.contains("Autoupdate režim a kanál"), "{body}");
    assert!(body.contains("Režim: check, kanál: stable"), "{body}");
    // Žádná tajemství z konfigurace fixtury.
    assert!(!body.contains(ADMIN_KEY), "{body}");
    assert!(!body.contains("test-smtp-pass"), "{body}");
}

#[test]
fn setup_checklist_all_done_and_undone() {
    let dir = std::env::temp_dir().join(format!("gsr-checklist-{}", uuid::Uuid::new_v4()));
    let dlc_dir = dir.join("dlc");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(dlc_dir.join("sub")).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    std::fs::write(dlc_dir.join("README.txt"), "readme").unwrap();
    std::fs::write(dlc_dir.join("sub").join("file.dlc"), "data").unwrap();
    // Metadata jedné proběhlé zálohy.
    std::fs::write(
        backup_dir.join("backup_test.json"),
        r#"{"name":"backup_test","timestamp":1700000000000}"#,
    )
    .unwrap();

    let config = Config {
        data_directory: dir.join("data"),
        dlc_directory: dlc_dir.clone(),
        backup_directory: backup_dir.clone(),
        use_smtp: true,
        smtp_host: "smtp.example.test".to_owned(),
        smtp_user: "server@example.test".to_owned(),
        smtp_pass: "heslo".to_owned(),
        ..Config::default()
    };
    let db = Database::open_in_memory().unwrap();
    db.create_admin_account(ADMIN_EMAIL, "hash", 0).unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()));
    let items = super::dashboard::setup_checklist(&state);
    assert_eq!(items.len(), 5);
    assert!(
        items.iter().all(|item| item.done),
        "{:?}",
        items
            .iter()
            .map(|item| (item.label.as_str(), item.done, item.detail.as_str()))
            .collect::<Vec<_>>()
    );

    // Výchozí konfigurace bez admin účtu: nesplněné položky
    // (autoupdate check je splněný i ve výchozím stavu).
    let config = Config {
        data_directory: dir.join("data"),
        dlc_directory: dir.join("neexistuje"),
        backup_directory: dir.join("prazdne-zalohy"),
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let items = super::dashboard::setup_checklist(&state);
    let done: Vec<bool> = items.iter().map(|item| item.done).collect();
    assert_eq!(done, vec![false, false, false, false, true]);
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn event_schedules_auto_on_off_and_manual_restore() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let now = crate::routes::common::now_secs();

    // Bez přihlášení plánování ani statistiky nejdou.
    for (method, uri) in [
        ("GET", "/dashboard/api/event/schedules"),
        ("GET", "/dashboard/api/event/presets"),
        ("GET", "/dashboard/api/stats?days=14"),
    ] {
        let response = call(&fx.app, method, uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }

    // Katalog historických eventů z DLC dat.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/presets",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let presets = response.json()["presets"].as_array().unwrap().clone();
    assert!(presets.len() > 100);
    assert!(
        presets
            .iter()
            .all(|p| p["end"].as_i64() > p["start"].as_i64())
    );
    assert!(
        presets.iter().any(|p| p["key"] == "abartfuture"
            && p["acts"].as_array().is_some_and(|acts| acts.len() == 4))
    );
    // Dávka 3: sémantika je odhad, zdroje z více souborů
    // a předkontrola obsahu v DLC (fixture DLC je prázdné
    // nebo bez balíčků, takže unknown/not-found).
    assert_eq!(response.json()["semantics"], "estimate");
    let abart = presets
        .iter()
        .find(|p| p["key"] == "abartfuture")
        .unwrap()
        .clone();
    let sources: Vec<&str> = abart["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(sources.contains(&"gameconfig"), "{sources:?}");
    assert!(sources.contains(&"dates"), "{sources:?}");
    assert!(sources.contains(&"specialevents"), "{sources:?}");
    assert!(abart["specialEventCount"].as_i64().unwrap() > 0);
    assert!(matches!(
        abart["dlcContent"].as_str(),
        Some("found" | "not-found" | "unknown")
    ));

    // Ruční event jako dosud.
    let manual = 1_700_000_000i64;
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({ "timestamp": manual }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], false);

    // Neplatné plány: konec před začátkem, už skončený, bez eventu.
    for body in [
        json!({ "timestamp": manual, "startsAt": now + 3600, "endsAt": now + 60 }),
        json!({ "timestamp": manual, "startsAt": now - 7200, "endsAt": now - 3600 }),
        json!({ "timestamp": 0, "startsAt": now - 60, "endsAt": now + 3600 }),
    ] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/event/schedules",
            &auth,
            body,
        )
        .await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{}",
            response.text()
        );
        assert!(response.json()["error"].is_string());
    }

    // Plán v právě běžícím okně se zapne hned a přebije ruční čas.
    let scheduled = 1_600_000_000i64;
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules",
        &auth,
        json!({
            "name": "Testovací event",
            "timestamp": scheduled,
            "startsAt": now - 60,
            "endsAt": now + 3600
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let schedule_id = response.json()["schedule"]["id"].as_i64().unwrap();
    assert_eq!(response.json()["schedule"]["state"], "active");
    assert_eq!(response.json()["activeScheduleId"], schedule_id);
    assert_eq!(
        fx.state.lobby_time.load(Ordering::Relaxed),
        scheduled * 1000
    );
    // Hra vidí naplánovaný čas.
    let response = call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert!(
        response.text().contains(&format!(
            "<epochMilliseconds>{}</epochMilliseconds>",
            scheduled * 1000
        )),
        "{}",
        response.text()
    );

    // Ruční nastavení během plánu se uloží, ale plán má přednost.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &auth,
        json!({ "timestamp": manual }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);
    assert_eq!(response.json()["manualLobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], true);

    // Vypnutí plánu obnoví ruční čas; zapnutí ho zase přebije.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/toggle",
        &auth,
        json!({ "id": schedule_id, "enabled": false }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    assert_eq!(response.json()["overridden"], false);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/toggle",
        &auth,
        json!({ "id": schedule_id, "enabled": true }),
    )
    .await;
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);

    // Po skončení okna plánovač (reconcile) obnoví ruční čas.
    crate::event_schedule::reconcile(&fx.state, now + 3601);
    assert_eq!(fx.state.lobby_time.load(Ordering::Relaxed), manual * 1000);
    assert_eq!(fx.state.active_schedule_id.load(Ordering::Relaxed), 0);
    // V reálném čase okno ještě běží, takže výpis plán zase
    // aktivuje (simulace výše jen ověřila vypnutí po konci).
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/schedules",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["schedules"][0]["state"], "active");
    assert_eq!(response.json()["lobbyTime"], scheduled * 1000);

    // Smazání aktivního plánu obnoví ruční čas; druhé je 404.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/delete",
        &auth,
        json!({ "id": schedule_id }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["lobbyTime"], manual * 1000);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules/delete",
        &auth,
        json!({ "id": schedule_id }),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    // Audit log: vytvoření/přepnutí/smazání adminem i automatické
    // zapnutí a vypnutí systémem.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    let actions: Vec<(&str, &str)> = audit
        .iter()
        .map(|e| (e.actor.as_str(), e.action.as_str()))
        .collect();
    for expected in [
        (ADMIN_EMAIL, "event_schedule_create"),
        (ADMIN_EMAIL, "event_schedule_toggle"),
        (ADMIN_EMAIL, "event_schedule_delete"),
        ("system", "event_schedule_started"),
        ("system", "event_schedule_ended"),
    ] {
        assert!(
            actions.contains(&expected),
            "{expected:?} chybí v {actions:?}"
        );
    }
}

#[tokio::test]
async fn dashboard_stats_api_and_page() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let now = crate::routes::common::now_secs();
    let today = now.div_euclid(86_400) * 86_400;
    // Fixture účty vznikly dnes (CreatedAt při insertu); jedno
    // posuneme o den zpět a jedno necháme bez data vzniku.
    fx.state
        .db
        .update_user_created_at("222", Some(today - 86_400 + 3600))
        .unwrap();
    fx.state.db.update_user_created_at("333", None).unwrap();
    for (mayhem_id, result, at) in [
        ("111", "ok", today + 100),
        ("111", "ok", today + 200),
        ("222", "ok", today + 300),
        ("333", "banned", today + 400),
    ] {
        fx.state
            .db
            .insert_player_login(mayhem_id, None, None, "", "connect_auth", result, at)
            .unwrap();
    }

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=14",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let body = response.json();
    assert_eq!(body["days"], 14);
    assert_eq!(body["series"].as_array().unwrap().len(), 14);
    let last = &body["series"][13];
    assert_eq!(last["activePlayers"], 2);
    assert_eq!(last["newAccounts"], 1);
    assert_eq!(body["series"][12]["newAccounts"], 1);
    assert_eq!(body["distinctActivePlayers"], 2);
    assert_eq!(body["totalUsers"], 3);
    assert_eq!(body["unknownCreatedAccounts"], 1);

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=30",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["series"].as_array().unwrap().len(), 30);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/stats?days=7",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);

    // Stránka statistik s oběma SVG grafy, jen pro admina.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/stats?days=30",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let text = response.text();
    assert!(text.contains("<h1>Statistiky</h1>"), "{text}");
    assert_eq!(text.matches("<svg").count(), 2, "{text}");
    assert!(text.contains("Aktivní hráči za den"), "{text}");
    assert!(text.contains("Nové účty za den"), "{text}");
    assert!(text.contains("posledních 30 dní"), "{text}");
    let response = call(&fx.app, "GET", "/dashboard/stats", &[], Body::empty()).await;
    assert!(!response.text().contains("<h1>Statistiky</h1>"));
}

#[tokio::test]
async fn dashboard_language_and_theme_cookies() {
    let fx = fixture();

    // Bez cookies: čeština a automatický vzhled (podle systému),
    // přepínače jazyka i vzhledu jsou na login/setup stránce.
    let response = call(&fx.app, "GET", "/dashboard", &[], Body::empty()).await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="cs" data-theme="auto">"#),
        "{body}"
    );
    assert!(body.contains("Vytvořit admin účet"), "{body}");
    assert!(body.contains(r#"id="dash-lang""#), "{body}");
    assert!(body.contains(r#"id="dash-theme""#), "{body}");
    assert!(body.contains("Automaticky"), "{body}");

    // Angličtina + tmavý režim přes cookies.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", "dash_lang=en; dash_theme=dark")],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="en" data-theme="dark">"#),
        "{body}"
    );
    assert!(body.contains("Create admin account"), "{body}");
    assert!(
        body.contains(r#"<option value="en" selected>English</option>"#),
        "{body}"
    );

    // Neplatné hodnoty cookies padají zpět na češtinu/auto.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", "dash_lang=de; dash_theme=blue")],
        Body::empty(),
    )
    .await;
    assert!(
        response
            .text()
            .contains(r#"<html lang="cs" data-theme="auto">"#),
        "{}",
        response.text()
    );

    // Přihlášený admin: menu a hlavní stránky česky výchozí,
    // anglicky s cookie; vzhled se promítá do data-theme.
    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/savefiles",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(body.contains("<h1>Uložená města</h1>"), "{body}");
    assert!(body.contains("Import města z originálu"), "{body}");
    assert!(body.contains("Odhlásit se"), "{body}");

    let en_cookie = format!("{cookie}; dash_lang=en; dash_theme=light");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/savefiles",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(
        body.contains(r#"<html lang="en" data-theme="light">"#),
        "{body}"
    );
    assert!(body.contains("<h1>Savefiles</h1>"), "{body}");
    assert!(body.contains("Import a town from the original"), "{body}");
    assert!(body.contains("Logout"), "{body}");
    // Dynamická tlačítka v tabulce jdou přes JS objekt T.
    assert!(body.contains(r#"importTown: "Import town""#), "{body}");

    // Průvodce prvním spuštěním se překládá taky.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    let body = response.text();
    assert!(body.contains("First-run guide"), "{body}");
    assert!(body.contains("Admin account created"), "{body}");

    // CSS: proměnné + světlý režim + prefers-color-scheme pro auto.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/assets/dashboard.css",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let css = response.text();
    assert!(css.contains("--bg:"), "chybí CSS proměnné");
    assert!(css.contains(r#":root[data-theme="light"]"#), "{css}");
    assert!(
        css.contains("@media (prefers-color-scheme: light)"),
        "{css}"
    );
    assert!(css.contains(r#":root[data-theme="auto"]"#), "{css}");
}

#[tokio::test]
async fn town_import_validates_and_backs_up_original() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let land_path = fx.dir.join("data").join("111").join("111.land");
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Neplatný soubor: 400 a původní město beze změny, bez zálohy.
    let (content_type, multipart) =
        multipart_body(&[("mayhemId", "111")], Some(b"tohle-neni-landmessage!!"));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(response.text(), "Invalid town file");
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Prázdný soubor se odmítne taky.
    let (content_type, multipart) = multipart_body(&[("mayhemId", "111")], Some(b""));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&land_path).unwrap(), b"homer-town");

    // Platný import: přepíše město a původní zálohuje vedle něj.
    let new_town = valid_town("111-imported");
    let (content_type, multipart) = multipart_body(&[("mayhemId", "111")], Some(&new_town));
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/upload",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.text(), "Town uploaded");
    assert_eq!(std::fs::read(&land_path).unwrap(), new_town);
    let backups: Vec<_> = std::fs::read_dir(land_path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().contains(".land.bak-"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read(&backups[0]).unwrap(), b"homer-town");

    // User dashboard import sdílí validaci: neplatný soubor
    // odmítne a město hráče nezmění.
    let user = user_cookie(&fx.app, "homer@example.test").await;
    let (content_type, multipart) = multipart_body(&[], Some(b"neplatne-mesto!!"));
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadTown",
        &[
            ("cookie", user.as_str()),
            ("content-type", content_type.as_str()),
        ],
        multipart,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(std::fs::read(&land_path).unwrap(), new_town);
}

#[tokio::test]
async fn https_enabled_marks_dashboard_cookies_secure() {
    // Se zapnutým HTTPS dostanou admin i user cookies
    // příznak Secure; routy samotné se nemění.
    let fx = fixture_with_https(true);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({
            "email": ADMIN_EMAIL,
            "password": ADMIN_PASSWORD,
            "password_confirm": ADMIN_PASSWORD
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let set_cookie = response.set_cookie();
    assert!(set_cookie.contains("; Secure"), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");

    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[],
        json!({"email": "homer@example.test", "code": "12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        response.set_cookie().contains("; Secure"),
        "{}",
        response.set_cookie()
    );

    // Logout cookie se maže se stejným příznakem.
    let response = call(&fx.app, "POST", "/dashboard/logout", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        response.set_cookie().contains("; Secure"),
        "{}",
        response.set_cookie()
    );
}

/// Živá konzole: stránka jen pro přihlášené, SSE stream
/// doručí snapshot ring bufferu i nové řádky, bez auth 401.
#[tokio::test]
async fn live_console_page_and_sse_stream() {
    use futures_core::Stream;

    let fx = fixture();
    let marker = format!("console-marker-{}", uuid::Uuid::new_v4());
    fx.state.console.publish("info", format!("start {marker}"));

    // Bez přihlášení stránka nabídne setup/login, stream 401.
    let response = call(&fx.app, "GET", "/dashboard/console", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        !response.text().contains("console-view"),
        "{}",
        response.text()
    );
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/console/stream",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Po přihlášení stránka konzole s ovládáním (cs výchozí).
    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/console",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let page = response.text();
    assert!(page.contains("<h1>Konzole</h1>"), "{page}");
    assert!(page.contains("console-view"), "{page}");
    assert!(page.contains("/dashboard/api/console/stream"), "{page}");
    assert!(page.contains("Vymazat zobrazení"), "{page}");
    // Barevné kategorie: legenda + filtr jen přátelé.
    assert!(page.contains("Jen přátelé"), "{page}");
    assert!(page.contains("zelená – běžné, lze ignorovat"), "{page}");
    assert!(page.contains("modrá – přátelé"), "{page}");
    assert!(page.contains("bílá – ostatní"), "{page}");

    // Anglická varianta přes cookie dash_lang.
    let en_cookie = format!("{cookie}; dash_lang=en");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/console",
        &[("cookie", en_cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert!(response.text().contains("<h1>Console</h1>"));

    // SSE: snapshot obsahuje marker, po připojení chodí živé řádky.
    let request = Request::builder()
        .method("GET")
        .uri("/dashboard/api/console/stream")
        .header("cookie", cookie.as_str())
        .body(Body::empty())
        .unwrap();
    let response = fx.app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream")),
        "{:?}",
        response.headers()
    );
    let mut stream = std::pin::pin!(response.into_body().into_data_stream());
    let live_marker = format!("live-{marker}");
    let hub = Arc::clone(&fx.state.console);
    let publisher = tokio::spawn(async move {
        // Publikuj opakovaně, dokud test stream nezavře –
        // první živý řádek může přijít dřív, než se odběr
        // stihne zaregistrovat (snapshot marker ale chodí vždy).
        for _ in 0..50 {
            hub.publish("warn", format!("živě {live_marker}"));
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
    let mut received = String::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !(received.contains(&marker) && received.contains(&format!("live-{marker}"))) {
        let chunk = tokio::time::timeout_at(
            deadline,
            std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)),
        )
        .await
        .expect("SSE stream nedoručil řádky včas")
        .expect("SSE stream skončil předčasně")
        .expect("chyba čtení SSE streamu");
        received.push_str(&String::from_utf8_lossy(&chunk));
    }
    publisher.abort();
    assert!(received.contains("\"level\":\"info\""), "{received}");
    assert!(received.contains("\"level\":\"warn\""), "{received}");
    // SSE payload nese i barevnou kategorii řádku.
    assert!(received.contains("\"category\":\"info\""), "{received}");
    assert!(received.contains("\"category\":\"warn\""), "{received}");
}

fn multipart_avatar(bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----gsr-avatar-test-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn player_avatars_upload_serve_and_game_urls() {
    let fx = fixture();
    let cookie = user_cookie(&fx.app, "homer@example.test").await;
    let auth = [("cookie", cookie.as_str())];
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake-png-body";

    // Bez vlastního avataru endpoint vrací výchozí PNG
    // s iniciálou (dávka 4, dřív SVG).
    let response = call(&fx.app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("image/png")
    );
    assert!(response.body.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Neobrázek (i s příponou .png) neprojde – rozhodují magic bytes.
    let (content_type, body) = multipart_avatar(b"not an image");
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("cookie", cookie.as_str()), ("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );

    // Bez přihlášení upload nejde.
    let (content_type, body) = multipart_avatar(PNG);
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );

    // Platný PNG se uloží do data/<mayhemId>/avatar.png a servíruje.
    let (content_type, body) = multipart_avatar(PNG);
    let response = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("cookie", cookie.as_str()), ("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(fx.dir.join("data/111/avatar.png").is_file());

    for uri in ["/avatar/111", "/avatar/111.png", "/avatar/u/Homer"] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        assert_eq!(
            response
                .headers
                .get(header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("image/png"),
            "{uri}"
        );
        // Fake PNG nejde dekódovat: servíruje se výchozí
        // čtvercové PNG, nikdy původní soubor.
        assert!(response.body.starts_with(b"\x89PNG\r\n\x1a\n"), "{uri}");
        assert_ne!(response.body, PNG, "{uri}");
        assert_eq!(&response.body[16..20], &256u32.to_be_bytes(), "{uri}");
        assert_eq!(&response.body[20..24], &256u32.to_be_bytes(), "{uri}");
    }

    // Catch-all ve formátu herního klienta: ID se vytáhne z cesty.
    fx.state
        .db
        .insert_user(&user(
            "3042000000000001",
            1004,
            "Ned",
            "ned@example.test",
            "token-d",
        ))
        .unwrap();
    crate::avatar::store_avatar(&fx.dir.join("data"), "3042000000000001", PNG).unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/avatar/persona/3042000000000001/128x128.png?size=64",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.body.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&response.body[16..20], &64u32.to_be_bytes());
    // Neznámé ID v catch-allu dostane výchozí obrázek, ne 404.
    let response = call(
        &fx.app,
        "GET",
        "/avatar/persona/9999999999999999/128.png",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.body.starts_with(b"\x89PNG\r\n\x1a\n"));

    // getAccountInfo hlásí avatar, žebříček posílá avatarUrl přes jméno.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &auth,
        Body::empty(),
    )
    .await;
    let info = response.json();
    assert_eq!(info["avatarsEnabled"], true);
    assert_eq!(info["hasAvatar"], true);
    assert_eq!(info["avatarUrl"], "/avatar/111");

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/leaderboard",
        &auth,
        Body::empty(),
    )
    .await;
    let board = response.json();
    let homer = board["players"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["username"] == "Homer")
        .unwrap();
    assert_eq!(homer["avatarUrl"], "/avatar/u/Homer");

    // Directions: avatars.url míří na tento server, ostatní
    // serverData jako dosud na kořen serveru.
    let response = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let directions = response.json();
    let server_data = directions["serverData"].as_array().unwrap();
    let avatars = server_data
        .iter()
        .find(|item| item["key"] == "avatars.url")
        .unwrap();
    // Základna je kořen serveru bez /avatar, klient si
    // cestu /avatar/user/… přidává sám.
    assert_eq!(avatars["value"], "http://127.0.0.1:4242");
    let mayhem = server_data
        .iter()
        .find(|item| item["key"] == "mayhem.url")
        .unwrap();
    assert_eq!(mayhem["value"], "http://127.0.0.1:4242");

    // ClientConfig: OriginAvatarsUrl přepsaná na tento server.
    let response = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    use prost::Message;
    let client =
        crate::proto::data::ClientConfigResponse::decode(response.body.as_slice()).unwrap();
    let origin_avatars = client
        .items
        .iter()
        .find(|item| item.name.as_deref() == Some("OriginAvatarsUrl"))
        .unwrap();
    assert_eq!(
        origin_avatars.value.as_deref(),
        Some("http://127.0.0.1:4242")
    );

    // Smazání avataru: soubor pryč, endpoint zase výchozí PNG.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/deleteAvatar",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(!fx.dir.join("data/111/avatar.png").exists());
    let response = call(&fx.app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert!(response.body.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test]
async fn avatars_disabled_keeps_origin_urls_and_404() {
    let dir = std::env::temp_dir().join(format!("gsr-avatar-off-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: dir.join("data"),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        avatars_enabled: false,
        ..Config::default()
    };
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let app = service(state);

    let response = call(&app, "GET", "/avatar/111", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    let response = call(
        &app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let directions = response.json();
    let avatars = directions["serverData"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == "avatars.url")
        .unwrap();
    assert_eq!(avatars["value"], "https://m.avatar.dm.origin.com");

    let response = call(
        &app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        &[],
        Body::empty(),
    )
    .await;
    use prost::Message;
    let client =
        crate::proto::data::ClientConfigResponse::decode(response.body.as_slice()).unwrap();
    let origin_avatars = client
        .items
        .iter()
        .find(|item| item.name.as_deref() == Some("OriginAvatarsUrl"))
        .unwrap();
    assert_eq!(
        origin_avatars.value.as_deref(),
        Some("https://m.avatar.dm.origin.com")
    );
    std::fs::remove_dir_all(dir).ok();
}

#[tokio::test]
async fn dashboards_send_security_headers_game_api_does_not() {
    let fx = fixture();
    for uri in ["/dashboard", "/userdash", "/dashboard/api/security/status"] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        let get = |name: &str| {
            response
                .headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_owned()
        };
        assert_eq!(get("x-content-type-options"), "nosniff", "{uri}");
        assert_eq!(get("referrer-policy"), "no-referrer", "{uri}");
        assert_eq!(get("x-frame-options"), "DENY", "{uri}");
        assert!(get("permissions-policy").contains("camera=()"), "{uri}");
        let csp = get("content-security-policy");
        assert!(csp.contains("default-src 'self'"), "{uri}: {csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{uri}: {csp}");
        assert!(csp.contains("object-src 'none'"), "{uri}: {csp}");
        // Inline skripty šablon musí dál fungovat.
        assert!(
            csp.contains("script-src 'self' 'unsafe-inline'"),
            "{uri}: {csp}"
        );
    }
    // Herní API hlavičkami nezatěžujeme (klient je nečeká).
    let response = call(&fx.app, "GET", "/health", &[], Body::empty()).await;
    assert!(response.headers.get("content-security-policy").is_none());
    assert!(response.headers.get("x-frame-options").is_none());
}

#[tokio::test]
async fn dashboard_fallback_404_has_security_headers_and_trailing_slash_redirects() {
    // Neznámé cesty pod dashboardy neobslouží vnořený
    // router, takže CSP a spol. musí doplnit fallback;
    // dřív chodily jako plain-text 404 bez hlaviček.
    let fx = fixture();
    for uri in [
        "/dashboard/neexistuje",
        "/dashboard/assets/neexistuje.css",
        "/userdash/neexistuje",
        "/public/neexistuje",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{uri}");
        let csp = response
            .headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(csp.contains("default-src 'self'"), "{uri}: {csp}");
        assert_eq!(
            response.headers.get("x-content-type-options").unwrap(),
            "nosniff",
            "{uri}"
        );
        assert_eq!(
            response.headers.get("x-frame-options").unwrap(),
            "DENY",
            "{uri}"
        );
    }
    // Holé /dashboard/ přesměruje na /dashboard (query
    // se zachová), stejně userdash/public.
    for (uri, location) in [
        ("/dashboard/", "/dashboard"),
        ("/dashboard/?lang=en", "/dashboard?lang=en"),
        ("/userdash/", "/userdash"),
        ("/public/", "/public"),
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::PERMANENT_REDIRECT, "{uri}");
        assert_eq!(
            response.headers.get(header::LOCATION).unwrap(),
            location,
            "{uri}"
        );
        assert!(
            response.headers.contains_key("content-security-policy"),
            "{uri}"
        );
    }
    // Neznámá herní cesta zůstává bez CSP jako dosud.
    let response = call(&fx.app, "GET", "/neexistuje", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(response.headers.get("content-security-policy").is_none());
}

#[tokio::test]
async fn town_analysis_api_requires_admin_and_reports_states() {
    use prost::Message;
    let fx = fixture();
    // Bez přihlášení odmítnuto (i pod userdash mountem).
    for uri in [
        "/dashboard/api/savefiles/town-analysis?mayhemId=111",
        "/userdash/api/savefiles/town-analysis?mayhemId=111",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie = admin_cookie(&fx.app).await;
    // Platné město hráče 111.
    let land = crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(crate::proto::data::land_message::UserData {
            level: Some(9),
            money: Some(1234),
            ..Default::default()
        }),
        building_data: vec![crate::proto::data::land_message::BuildingData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(1) }),
            building: Some(1002),
            build_state: Some(5),
            ..Default::default()
        }],
        character_data: vec![crate::proto::data::land_message::CharacterData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(2) }),
            character: Some(3),
            ..Default::default()
        }],
        job_data: vec![crate::proto::data::land_message::JobData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(3) }),
            job: Some(1006),
            char_ref: Some(2),
            building_ref: Some(1),
            state: Some(1),
            ..Default::default()
        }],
        quest_data: vec![crate::proto::data::land_message::QuestData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(4) }),
            quest_id: Some(48014),
            quest_state: Some(5),
            ..Default::default()
        }],
        spendables_data: Some(crate::proto::data::land_message::SpendablesData {
            header: None,
            spendable: vec![crate::proto::data::SpendableElement {
                r#type: Some(105_000),
                amount: Some(777),
                next_time: None,
            }],
        }),
        ..Default::default()
    };
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state.town_cache.invalidate("111");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-analysis?mayhemId=111",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["level"], 9);
    assert_eq!(json["buildings"], 1);
    assert_eq!(json["spendables"][0]["type"], 105_000);
    assert_eq!(json["spendables"][0]["name"], "Real Estate Value");
    assert_eq!(json["spendables"][0]["amount"], 777);
    // Pojmenované přehledy ze slovníků game_names.
    assert_eq!(json["top_buildings"][0]["name"], "Chain Fence");
    assert_eq!(json["top_characters"][0]["name"], "Homer");
    assert_eq!(json["active_jobs"][0]["name"], "Income Tax");
    assert_eq!(json["active_jobs"][0]["character"]["name"], "Homer");
    assert_eq!(json["active_jobs"][0]["building"]["name"], "Chain Fence");
    assert_eq!(json["named_quests"][0]["name"], "Mutate Listener");
    assert_eq!(json["named_building_types"], 1);
    assert_eq!(json["named_quest_types"], 1);
    assert!(json["parts"].as_array().is_some_and(|p| !p.is_empty()));
    assert!(json["checks"].as_array().is_some_and(|c| !c.is_empty()));

    // Hráč bez města a neexistující hráč: srozumitelný stav.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-analysis?mayhemId=222",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["status"], "missing");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-analysis?mayhemId=999",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.json()["status"], "missing");

    // Poškozené město: status corrupt, ne 500.
    std::fs::write(&land_path, [0x3a, 0xff, 0xff, 0x03, 0x01]).unwrap();
    fx.state.town_cache.invalidate("111");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-analysis?mayhemId=111",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["status"], "corrupt");
}

fn currency_town_bytes() -> Vec<u8> {
    use prost::Message;
    crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(crate::proto::data::land_message::UserData {
            level: Some(9),
            money: Some(1234),
            ..Default::default()
        }),
        spendables_data: Some(crate::proto::data::land_message::SpendablesData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(7) }),
            spendable: vec![crate::proto::data::SpendableElement {
                r#type: Some(10),
                amount: Some(50),
                next_time: Some(1_700_000_000),
            }],
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

#[tokio::test]
async fn admin_currency_editor_balances_updates_backup_and_audit() {
    let fx = fixture();
    // Bez přihlášení odmítnuto i pod userdash mountem.
    for uri in [
        "/dashboard/api/savefiles/currencies?mayhemId=111",
        "/userdash/api/savefiles/currencies?mayhemId=111",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, currency_town_bytes()).unwrap();
    fx.state.town_cache.invalidate("111");

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/currencies?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["townStatus"], "ok");
    assert_eq!(json["online"], true);
    assert_eq!(json["donuts"], 25);
    assert_eq!(json["money"], 1234);
    assert_eq!(json["spendables"][0]["type"], 10);
    assert_eq!(json["spendables"][0]["name"], "Shattered Tokens");
    assert_eq!(json["spendables"][0]["internalName"], "ShatteredToken");
    assert_eq!(json["spendables"][0]["amount"], 50);
    // Slovník pro našeptávání nového typu v editoru.
    let names = json["currencyNames"].as_array().unwrap();
    assert!(names.len() > 400);
    assert!(
        names
            .iter()
            .any(|pair| pair[0] == 105_000 && pair[1] == "Real Estate Value")
    );

    // Donuty add přes currency_store.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "donuts", "operation": "add", "amount": 75}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["donuts"], 100);
    assert_eq!(response.json()["change"]["old"], 25);
    assert_eq!(response.json()["change"]["new"], 100);

    // Peníze set: záloha města vznikne, cache i disk sedí.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "money", "operation": "set", "amount": 5000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["money"], 5000);
    let backup = json["change"]["backup"].as_str().unwrap().to_owned();
    assert!(backup.contains(".bak-"), "{backup}");
    assert!(land_path.parent().unwrap().join(&backup).is_file());
    let disk = std::fs::read(&land_path).unwrap();
    assert_eq!(
        crate::currency_editor::read_town_currencies(&disk)
            .unwrap()
            .money,
        5000
    );

    // Spendable: nový typ, pak odstranění existujícího.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "spendable", "operation": "set",
               "type": 42, "amount": 9, "nextTime": 1800000000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["spendables"].as_array().unwrap().len(), 2);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "spendable", "operation": "remove", "type": 10}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let spendables = response.json()["spendables"].as_array().unwrap().clone();
    assert_eq!(spendables.len(), 1);
    assert_eq!(spendables[0]["type"], 42);

    // Nad stropem měny (Real Estate Value max 2 mld.) je
    // potřeba potvrzení navíc; bez něj API odmítne.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "spendable", "operation": "set",
               "type": 105000, "amount": 2000000001u64}),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(response.json()["needs_confirmation"], true);
    assert_eq!(response.json()["maximum"], 2000000000);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "spendable", "operation": "set",
               "type": 105000, "amount": 2000000001u64, "confirmOverMaximum": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let spendables = response.json()["spendables"].as_array().unwrap().clone();
    let real_estate = spendables.iter().find(|s| s["type"] == 105000).unwrap();
    assert_eq!(real_estate["amount"], 2000000001u64);
    assert_eq!(real_estate["maximum"], 2000000000);
    assert_eq!(real_estate["deprecated"], false);

    // Neplatné hodnoty se odmítnou.
    for body in [
        json!({"mayhemId": "111", "currency": "donuts", "operation": "add", "amount": -5}),
        json!({"mayhemId": "111", "currency": "money", "operation": "add", "amount": 0}),
        json!({"mayhemId": "111", "currency": "money", "operation": "set", "amount": 4294967296u64}),
        json!({"mayhemId": "111", "currency": "spendable", "operation": "subtract",
               "type": 999, "amount": 1}),
    ] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/savefiles/currencies/update",
            &auth,
            body,
        )
        .await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{}",
            response.text()
        );
    }

    // Audit obsahuje změny s aktérem admina.
    let entries = fx.state.db.list_audit_log(20).unwrap();
    let currency_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.action == "currency_update")
        .collect();
    assert_eq!(currency_entries.len(), 5);
    assert!(currency_entries.iter().all(|e| e.role == "admin"));
    assert!(
        currency_entries
            .iter()
            .any(|e| e.detail.contains("currency=money") && e.detail.contains("old=1234"))
    );
}

#[tokio::test]
async fn user_currency_editor_only_own_account() {
    let fx = fixture();
    // Bez přihlášení 401.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/currencies",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/currencies/update",
        &[],
        json!({"currency": "donuts", "operation": "add", "amount": 10}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, currency_town_bytes()).unwrap();
    fx.state.town_cache.invalidate("111");
    let auth = [("cookie", "userToken=token-a")];

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/currencies",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["mayhemId"], "111");
    assert_eq!(response.json()["money"], 1234);

    // Podvržené mayhemId v těle se ignoruje: změní se jen
    // vlastní účet (111), hráč 222 zůstane beze změny.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/currencies/update",
        &auth,
        json!({"mayhemId": "222", "currency": "donuts", "operation": "add", "amount": 1000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["mayhemId"], "111");
    assert_eq!(response.json()["donuts"], 1025);
    let other = fx.state.db.user_by_mayhem_id("222").unwrap().unwrap();
    let other_path = fx
        .state
        .config
        .data_directory
        .join("222")
        .join("222.currency");
    assert_eq!(crate::currency_store::peek_balance(&other_path, 25), 25);
    assert_eq!(other.mayhem_id.as_deref(), Some("222"));

    // Peníze a spendable vlastního města.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/currencies/update",
        &auth,
        json!({"currency": "money", "operation": "subtract", "amount": 234}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["money"], 1000);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/currencies/update",
        &auth,
        json!({"currency": "spendable", "operation": "add", "type": 10, "amount": 5}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["spendables"][0]["amount"], 55);

    // Audit s rolí player.
    let entries = fx.state.db.list_audit_log(20).unwrap();
    let currency_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.action == "currency_update")
        .collect();
    assert_eq!(currency_entries.len(), 3);
    assert!(currency_entries.iter().all(|e| e.role == "player"));
    assert!(
        currency_entries
            .iter()
            .all(|e| e.actor.starts_with("player:111"))
    );
}

fn town_editor_town_bytes() -> Vec<u8> {
    use crate::proto::data::land_message as lm;
    use prost::Message;
    crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        inner_land_data: Some(lm::InnerLandData {
            header: Some(lm::EntityHeader { id: Some(1) }),
            next_instance_id: Some(100),
            num_quests: Some(1),
            num_inventory_items: Some(1),
            ..Default::default()
        }),
        user_data: Some(lm::UserData {
            level: Some(9),
            money: Some(1234),
            ..Default::default()
        }),
        quest_data: vec![lm::QuestData {
            header: Some(lm::EntityHeader { id: Some(40) }),
            quest_id: Some(48014),
            quest_state: Some(5),
            times_completed: Some(3),
            ..Default::default()
        }],
        inventory_item_data: vec![lm::InventoryItemData {
            header: Some(lm::EntityHeader { id: Some(50) }),
            item_type: Some(crate::town_editor::ITEM_TYPE_BUILDING),
            item_id: Some(1),
            count: Some(2),
            ..Default::default()
        }],
        collection_items_data: vec![lm::CollectionItemsData {
            header: Some(lm::EntityHeader { id: Some(60) }),
            item_id: Some(1),
            count: Some(4),
            visual_count: Some(4),
        }],
        ..Default::default()
    }
    .encode_to_vec()
}

#[tokio::test]
async fn admin_town_editor_inventory_quests_collections_backup_and_audit() {
    let fx = fixture();
    // Bez přihlášení odmítnuto i pod userdash mountem.
    for uri in [
        "/dashboard/api/savefiles/town-editor?mayhemId=111",
        "/userdash/api/savefiles/town-editor?mayhemId=111",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, town_editor_town_bytes()).unwrap();
    fx.state.town_cache.invalidate("111");

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-editor?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["townStatus"], "ok");
    assert_eq!(json["online"], true);
    assert_eq!(json["inventory"][0]["name"], "Simpson House");
    assert_eq!(json["inventory"][0]["kind"], "building");
    assert_eq!(json["inventory"][0]["count"], 2);
    assert_eq!(json["quests"][0]["quest_id"], 48014);
    assert_eq!(json["quests"][0]["state"], 5);
    assert_eq!(json["collections"][0]["count"], 4);
    assert_eq!(json["totals"]["inventory"], 1);

    // Inventář: přidat kusy existující budovy, záloha vznikne.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 3}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["inventory"][0]["count"], 5);
    assert_eq!(json["change"]["old"], 2);
    assert_eq!(json["change"]["new"], 5);
    let backup = json["change"]["backup"].as_str().unwrap().to_owned();
    assert!(backup.contains(".bak-"), "{backup}");
    assert!(land_path.parent().unwrap().join(&backup).is_file());

    // Nová postava do inventáře + quest update + kolekce set.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "character",
               "id": 3, "operation": "add", "amount": 1}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let inventory = response.json()["inventory"].as_array().unwrap().clone();
    assert_eq!(inventory.len(), 2);
    assert_eq!(inventory[1]["name"], "Homer");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "quest", "id": 48014,
               "operation": "update", "state": 6, "timesCompleted": 4}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["quests"][0]["state"], 6);
    assert_eq!(response.json()["quests"][0]["times_completed"], 4);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "collection", "id": 1,
               "operation": "set", "amount": 9}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["collections"][0]["count"], 9);
    assert_eq!(response.json()["collections"][0]["visual_count"], 9);

    // Neznámé ID: bez potvrzení odmítnuto a město beze
    // změny, s potvrzením projde s varováním.
    let before = std::fs::read(&land_path).unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 999999999, "operation": "add", "amount": 1}),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    assert_eq!(response.json()["needs_confirmation"], true);
    assert_eq!(response.json()["unknown_id"], true);
    assert_eq!(std::fs::read(&land_path).unwrap(), before);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 999999999, "operation": "add", "amount": 1,
               "confirmUnknown": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["change"]["warnings"][0], "unknown_id");
    // A zase odebrat.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 999999999, "operation": "delete", "confirmUnknown": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Neplatné požadavky město nezmění.
    let before = std::fs::read(&land_path).unwrap();
    for body in [
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 0}),
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 0, "operation": "add", "amount": 1}),
        json!({"mayhemId": "111", "section": "inventory", "kind": "quest",
               "id": 1, "operation": "add", "amount": 1}),
        json!({"mayhemId": "111", "section": "quest", "id": 48014,
               "operation": "add", "state": 1}),
        json!({"mayhemId": "111", "section": "quest", "id": 48014,
               "operation": "update"}),
        json!({"mayhemId": "111", "section": "collection", "id": 777,
               "operation": "subtract", "amount": 1, "confirmUnknown": true}),
        json!({"mayhemId": "999", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 1}),
    ] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/savefiles/town-editor/update",
            &auth,
            body,
        )
        .await;
        assert!(
            matches!(
                response.status,
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
            ),
            "{} {}",
            response.status,
            response.text()
        );
    }
    assert_eq!(std::fs::read(&land_path).unwrap(), before);

    // Audit obsahuje úpravy s aktérem admina.
    let entries = fx.state.db.list_audit_log(30).unwrap();
    let editor_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.action == "town_editor_update")
        .collect();
    assert_eq!(editor_entries.len(), 6);
    assert!(editor_entries.iter().all(|e| e.role == "admin"));
    assert!(
        editor_entries
            .iter()
            .any(|e| e.detail.contains("section=quest") && e.detail.contains("old=5"))
    );
}

#[tokio::test]
async fn user_town_editor_only_own_town() {
    let fx = fixture();
    // Bez přihlášení 401.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-editor",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-editor/update",
        &[],
        json!({"section": "inventory", "kind": "building", "id": 1,
               "operation": "add", "amount": 1}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, town_editor_town_bytes()).unwrap();
    fx.state.town_cache.invalidate("111");
    // Cizí město (222) s vlastním souborem pro kontrolu,
    // že se podvržené mayhemId ignoruje.
    let other_path = fx.state.config.data_directory.join("222").join("222.land");
    std::fs::create_dir_all(other_path.parent().unwrap()).unwrap();
    std::fs::write(&other_path, town_editor_town_bytes()).unwrap();
    let auth = [("cookie", "userToken=token-a")];

    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-editor",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["mayhemId"], "111");
    assert_eq!(response.json()["inventory"][0]["count"], 2);

    // Podvržené mayhemId v těle se ignoruje: změní se jen
    // vlastní město (111), město hráče 222 zůstane beze změny.
    let other_before = std::fs::read(&other_path).unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-editor/update",
        &auth,
        json!({"mayhemId": "222", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 10}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["mayhemId"], "111");
    assert_eq!(response.json()["inventory"][0]["count"], 12);
    assert_eq!(std::fs::read(&other_path).unwrap(), other_before);

    // Quest a kolekce vlastního města.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-editor/update",
        &auth,
        json!({"section": "quest", "id": 48014, "operation": "delete"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["quests"].as_array().unwrap().len(), 0);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-editor/update",
        &auth,
        json!({"section": "collection", "id": 1, "operation": "subtract",
               "amount": 4}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["collections"].as_array().unwrap().len(), 0);

    // Audit s rolí player.
    let entries = fx.state.db.list_audit_log(20).unwrap();
    let editor_entries: Vec<_> = entries
        .iter()
        .filter(|e| e.action == "town_editor_update")
        .collect();
    assert_eq!(editor_entries.len(), 3);
    assert!(editor_entries.iter().all(|e| e.role == "player"));
    assert!(
        editor_entries
            .iter()
            .all(|e| e.actor.starts_with("player:111"))
    );
}

#[tokio::test]
async fn town_editor_corrupt_town_is_rejected_and_kept() {
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let corrupt = [0x3a, 0xff, 0xff, 0x03, 0x01];
    std::fs::write(&land_path, corrupt).unwrap();
    fx.state.town_cache.invalidate("111");

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-editor?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["townStatus"], "corrupt");

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 1}),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.text()
    );
    // Poškozené město zůstalo bajt od bajtu a žádná záloha
    // se nevytvořila (k zápisu vůbec nedošlo).
    assert_eq!(std::fs::read(&land_path).unwrap(), corrupt);
    let backups = std::fs::read_dir(land_path.parent().unwrap())
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|e| e.file_name().to_string_lossy().contains(".bak-"))
        })
        .count();
    assert_eq!(backups, 0);
}

#[tokio::test]
async fn gamedata_browser_and_dlc_check_api() {
    let fx = fixture();
    // Bez přihlášení 401 (admin i userdash mount).
    for uri in [
        "/dashboard/api/gamedata/search?q=homer",
        "/userdash/api/gamedata/search?q=homer",
        "/dashboard/api/dlc/check",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Admin hledá budovu podle názvu a detail.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/search?category=buildings&q=simpson%20house",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert!(json["total"].as_u64().unwrap() >= 1);
    assert!(
        json["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == 1 && entry["name"] == "Simpson House")
    );
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/detail?category=buildings&id=1",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["detail"]["unique"], true);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/detail?category=currencies&id=105000",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["detail"]["maximum"], 2000000000);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/detail?category=buildings&id=999999999",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    // Hráč smí prohlížeč číst přes userdash, DLC kontrolu ne.
    let player = [("cookie", "userToken=token-a")];
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/gamedata/search?category=currencies&q=105000",
        &player,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["results"][0]["name"], "Real Estate Value");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/dlc/check",
        &player,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // DLC kontrola: bez manifestu hlásí manifest_present=false,
    // s manifestem a chybějícím souborem nález.
    let dlc_dir = fx.state.config.dlc_directory.clone();
    std::fs::create_dir_all(&dlc_dir).unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/dlc/check",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["report"]["manifest_present"], false);
    std::fs::write(dlc_dir.join("a.zip"), b"aaa").unwrap();
    let crc_path = dlc_dir.join("a.zip");
    let crc = crate::dlc_check::crc32_file(&crc_path).unwrap();
    std::fs::write(
        dlc_dir.join("DLCIndex-Main.xml"),
        format!(
            "<DlcIndex><Package><FileSize val=\"3\" />\
             <IndexFileCRC val=\"{crc}\" />\
             <FileName val=\"Main:a.zip\" /></Package>\
             <Package><FileSize val=\"1\" /><IndexFileCRC val=\"0\" />\
             <FileName val=\"Main:missing.zip\" /></Package></DlcIndex>"
        ),
    )
    .unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/dlc/check",
        &auth,
        Body::empty(),
    )
    .await;
    let report = response.json()["report"].clone();
    assert_eq!(report["manifest_present"], true);
    assert_eq!(report["ok_files"], 1);
    assert_eq!(report["missing"][0], "missing.zip");
    assert_eq!(report["ok"], false);

    // Stránky dashboardu se renderují.
    for uri in ["/dashboard/gamedata", "/dashboard/dlc"] {
        let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
    }
}

#[tokio::test]
async fn gamedata_sprite_thumbnails_sources_and_permissions() {
    let fx = fixture();
    // Bez přihlášení 401 na obou mountech (stejná práva jako
    // vyhledávání v prohlížeči herních dat).
    for uri in [
        "/dashboard/api/gamedata/sprite?category=buildings&id=1",
        "/userdash/api/gamedata/sprite?category=characters&id=3",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let player = [("cookie", "userToken=token-a")];

    // Bez DLC i dodaných spritů: schematický zdroj ve
    // vyhledávání i detailu, sprite endpoint 404 s důvodem,
    // kategorie bez náhledu 400, neznámé ID 404.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/search?category=buildings&q=simpson%20house",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let entry = response.json()["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 1)
        .unwrap()
        .clone();
    assert!(
        matches!(
            entry["sprite_source"].as_str(),
            Some("schematic" | "dlc-indexing")
        ),
        "{entry}"
    );
    assert_eq!(entry["has_sprite"], false);
    // Po doběhnutí indexace prázdného DLC je zdroj schematický.
    let mut source = String::new();
    for _ in 0..200 {
        let response = call(
            &fx.app,
            "GET",
            "/dashboard/api/gamedata/search?category=buildings&q=simpson%20house",
            &auth,
            Body::empty(),
        )
        .await;
        source = response.json()["results"][0]["sprite_source"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if source == "schematic" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(source, "schematic");
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/gamedata/search?category=currencies&q=105000",
        &player,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["results"][0]["sprite_source"], "none");
    for (uri, status) in [
        (
            "/dashboard/api/gamedata/sprite?category=buildings&id=1",
            StatusCode::NOT_FOUND,
        ),
        (
            "/userdash/api/gamedata/sprite?category=characters&id=3",
            StatusCode::NOT_FOUND,
        ),
        (
            "/dashboard/api/gamedata/sprite?category=jobs&id=1",
            StatusCode::BAD_REQUEST,
        ),
        (
            "/dashboard/api/gamedata/sprite?category=buildings&id=999999999",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let headers: &[(&str, &str)] = if uri.starts_with("/userdash") {
            &player
        } else {
            &auth
        };
        let response = call(&fx.app, "GET", uri, headers, Body::empty()).await;
        assert_eq!(response.status, status, "{uri}: {}", response.text());
        if status == StatusCode::NOT_FOUND {
            assert_eq!(response.json()["spriteSource"], "schematic", "{uri}");
        }
    }

    // Dodaný sprite (budova i postava) se zobrazí i bez DLC.
    let building_dir = fx
        .dir
        .join("town-viewer-assets/buildings/simpsonshouse/Neutral");
    std::fs::create_dir_all(&building_dir).unwrap();
    std::fs::write(building_dir.join("Neutral.webp"), b"supplied-building").unwrap();
    let character_dir = fx.dir.join("town-viewer-assets/characters/homer/Neutral");
    std::fs::create_dir_all(&character_dir).unwrap();
    std::fs::write(character_dir.join("Neutral.webp"), b"supplied-character").unwrap();
    for (uri, headers, body) in [
        (
            "/dashboard/api/gamedata/sprite?category=buildings&id=1",
            &auth[..],
            &b"supplied-building"[..],
        ),
        (
            "/userdash/api/gamedata/sprite?category=characters&id=3",
            &player[..],
            &b"supplied-character"[..],
        ),
    ] {
        let response = call(&fx.app, "GET", uri, headers, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        assert_eq!(response.body, body, "{uri}");
        assert_eq!(
            response.headers.get("x-gamedata-sprite-source").unwrap(),
            "assets",
            "{uri}"
        );
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/search?category=characters&q=homer&limit=5",
        &auth,
        Body::empty(),
    )
    .await;
    let homer = response.json()["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 3)
        .unwrap()
        .clone();
    assert_eq!(homer["sprite_source"], "assets", "{homer}");

    // UI obou dashboardů má sloupec náhledů a lazy loading.
    let response = call(&fx.app, "GET", "/dashboard/gamedata", &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("gdThumb"), "{}", response.text());
    assert!(response.text().contains("loading=\"lazy\""));
    let response = call(&fx.app, "GET", "/userdash", &player, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("gdThumb"));
    assert!(response.text().contains("gd-detail-thumb"));
}

#[tokio::test]
async fn gamedata_sprite_thumbnails_directly_from_dlc() {
    use std::io::Write as _;
    let fx = fixture();
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let player = [("cookie", "userToken=token-a")];

    // Přímo z DLC: syntetický balíček s budovou i postavou
    // (vlastní testovací .rgb, žádný herní asset).
    let mut rgb = vec![0, 0, 0, 0x20, 4, 0, 2, 0];
    for _ in 0..8 {
        rgb.extend_from_slice(&0xfe2fu16.to_le_bytes());
    }
    let zip_bytes = |entries: &[(&str, &[u8])]| {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    };
    let nested = zip_bytes(&[("simpsonshouse.rgb", &rgb), ("homer_idle.rgb", &rgb)]);
    let package = zip_bytes(&[("0", b"BGrm index"), ("1", &nested)]);
    let dlc_dir = fx.state.config.dlc_directory.join("4.69");
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(dlc_dir.join("BuildDecoGame-25-r497432-ABC.zip"), package).unwrap();

    // Indexace běží na pozadí; vyhledávání se opakuje, dokud
    // zdroj není DLC (mezitím dlc-indexing/schematic).
    let mut json = serde_json::Value::Null;
    for _ in 0..200 {
        let response = call(
            &fx.app,
            "GET",
            "/dashboard/api/gamedata/search?category=buildings&q=simpson%20house",
            &auth,
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        json = response.json();
        if json["results"][0]["sprite_source"] == "dlc" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(json["results"][0]["sprite_source"], "dlc", "{json}");
    assert_eq!(json["results"][0]["has_sprite"], true);
    assert_eq!(json["dlcIndexStatus"], "ready");

    // Budova i postava se převedou z DLC na PNG (admin i hráč),
    // druhý požadavek je z diskové cache mimo dlc/.
    for (uri, headers) in [
        (
            "/dashboard/api/gamedata/sprite?category=buildings&id=1",
            &auth[..],
        ),
        (
            "/userdash/api/gamedata/sprite?category=characters&id=3",
            &player[..],
        ),
    ] {
        let response = call(&fx.app, "GET", uri, headers, Body::empty()).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{uri}: {}",
            response.text()
        );
        assert!(response.body.starts_with(b"\x89PNG"), "{uri}");
        assert_eq!(
            response.headers.get("x-gamedata-sprite-source").unwrap(),
            "dlc",
            "{uri}"
        );
        assert_eq!(
            response.headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=86400"
        );
        let etag = response
            .headers
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let mut with_etag = headers.to_vec();
        with_etag.push(("if-none-match", etag.as_str()));
        let response = call(&fx.app, "GET", uri, &with_etag, Body::empty()).await;
        assert_eq!(response.status, StatusCode::NOT_MODIFIED, "{uri}");
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/detail?category=characters&id=3",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["detail"]["spriteSource"], "dlc");
    assert_eq!(response.json()["detail"]["hasSprite"], true);

    // Dodaný sprite má přednost před DLC (budova i postava).
    let building_dir = fx
        .dir
        .join("town-viewer-assets/buildings/simpsonshouse/Neutral");
    std::fs::create_dir_all(&building_dir).unwrap();
    std::fs::write(building_dir.join("Neutral.webp"), b"supplied-building").unwrap();
    let character_dir = fx.dir.join("town-viewer-assets/characters/homer/Neutral");
    std::fs::create_dir_all(&character_dir).unwrap();
    std::fs::write(character_dir.join("Neutral.webp"), b"supplied-character").unwrap();
    for (uri, headers, body) in [
        (
            "/dashboard/api/gamedata/sprite?category=buildings&id=1",
            &auth[..],
            &b"supplied-building"[..],
        ),
        (
            "/userdash/api/gamedata/sprite?category=characters&id=3",
            &player[..],
            &b"supplied-character"[..],
        ),
    ] {
        let response = call(&fx.app, "GET", uri, headers, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
        assert_eq!(response.body, body, "{uri}");
        assert_eq!(
            response.headers.get("x-gamedata-sprite-source").unwrap(),
            "assets",
            "{uri}"
        );
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/search?category=characters&q=homer&limit=5",
        &auth,
        Body::empty(),
    )
    .await;
    let homer = response.json()["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 3)
        .unwrap()
        .clone();
    assert_eq!(homer["sprite_source"], "assets", "{homer}");
}

#[tokio::test]
async fn town_viewer_layout_sprite_and_permissions() {
    use prost::Message;
    let fx = fixture();
    // Bez přihlášení 401 všude.
    for uri in [
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
        "/userdash/api/savefiles/town-layout?mayhemId=111",
        "/userdash/api/town-layout",
        "/userdash/api/town-viewer/towns",
        "/dashboard/api/town-viewer/sprite?path=buildings/x/Neutral/Neutral.webp",
        "/userdash/api/town-viewer/sprite?path=buildings/x/Neutral/Neutral.webp",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }

    let land = crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(crate::proto::data::land_message::UserData {
            level: Some(12),
            ..Default::default()
        }),
        inner_land_data: Some(crate::proto::data::land_message::InnerLandData {
            land_blocks: Some("1100".to_owned()),
            land_block_width: Some(2),
            land_block_height: Some(2),
            ..Default::default()
        }),
        building_data: vec![crate::proto::data::land_message::BuildingData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(10) }),
            building: Some(1),
            position_x: Some(4.0),
            position_y: Some(5.0),
            build_state: Some(5),
            ..Default::default()
        }],
        ..Default::default()
    };
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state.town_cache.invalidate("111");

    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    // Schematický režim bez katalogu.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let json = response.json();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["catalogInstalled"], false);
    assert_eq!(json["objects"][0]["name"], "Simpson House");
    assert_eq!(json["objectsWithSprite"], 0);

    // Falešný katalog + vlastní testovací sprite obrázek.
    let assets = fx.dir.join("town-viewer-assets");
    let sprite_dir = assets.join("buildings/simpsonshouse/Neutral");
    std::fs::create_dir_all(&sprite_dir).unwrap();
    std::fs::write(
        assets.join("sprite_catalog.json"),
        r#"{"buildings":{"1":{"name":"SimpsonHome","type":"Building",
        "sprite":"simpsonshouse","variants":["snow","flipped_normal"],
        "gridW":8,"gridH":6,"frameWidth":884,"frameHeight":626,
        "frameOriginX":379.3,"frameOriginY":624.2}}}"#,
    )
    .unwrap();
    std::fs::write(sprite_dir.join("Neutral.webp"), b"fake-webp").unwrap();

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    let json = response.json();
    assert_eq!(json["catalogInstalled"], true);
    assert_eq!(json["objectsWithSprite"], 1);
    assert_eq!(
        json["sprites"]["1"]["paths"]["neutral"],
        "buildings/simpsonshouse/Neutral/Neutral.webp"
    );

    // Sprite servírování s ETagem a traversal odmítnut.
    let uri =
        "/dashboard/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FNeutral%2FNeutral.webp";
    let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"fake-webp");
    let etag = response
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let response = call(
        &fx.app,
        "GET",
        uri,
        &[
            ("cookie", cookie.as_str()),
            ("if-none-match", etag.as_str()),
        ],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_MODIFIED);
    for bad in [
        "/dashboard/api/town-viewer/sprite?path=..%2Fsecret.webp",
        "/dashboard/api/town-viewer/sprite?path=buildings%2F..%2F..%2Fconfig.toml",
        "/dashboard/api/town-viewer/sprite?path=%2Fetc%2Fpasswd.webp",
    ] {
        let response = call(&fx.app, "GET", bad, &auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{bad}");
    }

    // Hráč vidí vlastní město; cizí bez přátelství ne.
    let user_auth = [("cookie", "userToken=token-a")];
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["mayhemId"], "111");
    assert_eq!(response.json()["isSelf"], true);
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout?mayhemId=222",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    // Admin endpoint hráči nepovolí cizí město.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/savefiles/town-layout?mayhemId=222",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Sprite smí i přihlášený hráč.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FNeutral%2FNeutral.webp",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Stránky vieweru se renderují.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/townviewer",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("tv-canvas"));
    // User dashboard: na hlavní stránce je jen tlačítko,
    // prohlížeč měst je samostatná podstránka.
    let response = call(&fx.app, "GET", "/userdash", &user_auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains(r#"href="/userdash/townviewer""#));
    assert!(!response.text().contains("tv-canvas"));
    let response = call(
        &fx.app,
        "GET",
        "/userdash/townviewer",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("tv-canvas"));
    assert!(response.text().contains(r#"href="/userdash""#));
    // Bez přihlášení podstránka viewer neukáže.
    let response = call(&fx.app, "GET", "/userdash/townviewer", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(!response.text().contains("tv-canvas"));
}

#[tokio::test]
async fn town_viewer_friend_towns_permissions() {
    use prost::Message;
    let fx = fixture();
    // Města přátel/cizích: Marge (222) úroveň 20, Bart (333)
    // pending, Lisa (444) accepted jen v opačném směru.
    for (id, level) in [("222", 20), ("333", 5), ("444", 30)] {
        let land = crate::proto::data::LandMessage {
            id: Some(id.to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            building_data: vec![crate::proto::data::land_message::BuildingData {
                header: Some(crate::proto::data::land_message::EntityHeader { id: Some(1) }),
                building: Some(1),
                position_x: Some(1.0),
                position_y: Some(2.0),
                build_state: Some(5),
                ..Default::default()
            }],
            ..Default::default()
        };
        let dir = fx.state.config.data_directory.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{id}.land"));
        std::fs::write(&path, land.encode_to_vec()).unwrap();
        fx.state.town_cache.invalidate(id);
        if id == "444" {
            let mut lisa = user("444", 1004, "Lisa", "lisa@example.test", "token-d");
            lisa.land_save_path = Some(path.to_string_lossy().into_owned());
            fx.state.db.insert_user(&lisa).unwrap();
        } else {
            fx.state
                .db
                .update_land_save_path(id, &path.to_string_lossy())
                .unwrap();
        }
    }
    fx.state
        .db
        .insert_friend("111", "222", "accepted", 1)
        .unwrap();
    fx.state
        .db
        .insert_friend("444", "111", "accepted", 2)
        .unwrap();
    fx.state
        .db
        .insert_friend("111", "333", "pending", 3)
        .unwrap();

    let user_auth = [("cookie", "userToken=token-a")];
    // Seznam: vlastní + accepted v obou směrech, pending ne,
    // žádné e-maily.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-viewer/towns",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        !response.text().contains("@example.test"),
        "{}",
        response.text()
    );
    let towns = response.json()["towns"].as_array().unwrap().clone();
    let ids: Vec<&str> = towns
        .iter()
        .filter_map(|t| t["mayhemId"].as_str())
        .collect();
    assert_eq!(ids, vec!["111", "444", "222"], "{towns:?}");
    assert_eq!(towns[0]["isSelf"], true);
    let marge = towns.iter().find(|t| t["mayhemId"] == "222").unwrap();
    assert_eq!(marge["username"], "Marge");
    assert_eq!(marge["level"], 20);
    assert_eq!(marge["townStatus"], "exists");

    // Město přijatého přítele i v opačném směru jde prohlédnout.
    for id in ["222", "444"] {
        let response = call(
            &fx.app,
            "GET",
            &format!("/userdash/api/town-layout?mayhemId={id}"),
            &user_auth,
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{id}: {}", response.text());
        assert_eq!(response.json()["mayhemId"], id);
        assert_eq!(response.json()["isSelf"], false);
    }
    // Pending i neexistující cizí město: 403.
    for id in ["333", "999"] {
        let response = call(
            &fx.app,
            "GET",
            &format!("/userdash/api/town-layout?mayhemId={id}"),
            &user_auth,
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{id}");
    }
    // Bez přihlášení 401.
    for uri in [
        "/userdash/api/town-viewer/towns",
        "/userdash/api/town-layout?mayhemId=222",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    // Prohlížení nezapisuje herní návštěvu.
    assert!(
        fx.state.db.friend_visitors("222", 10).unwrap().is_empty(),
        "town viewer nesmí zapisovat FriendVisits"
    );
    // UI výběr města se renderuje na podstránce vieweru.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/townviewer",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("tv-town-select"));
}

#[tokio::test]
async fn town_viewer_sprites_directly_from_dlc() {
    use prost::Message;
    use std::io::Write as _;
    let fx = fixture();
    let land = crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(crate::proto::data::land_message::UserData {
            level: Some(12),
            ..Default::default()
        }),
        building_data: vec![crate::proto::data::land_message::BuildingData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(10) }),
            building: Some(1),
            position_x: Some(4.0),
            position_y: Some(5.0),
            build_state: Some(5),
            ..Default::default()
        }],
        ..Default::default()
    };
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state.town_cache.invalidate("111");

    // Syntetický DLC balíček: vnější zip s položkami 0/1,
    // uvnitř .rgb sprite Simpsonova domu (vlastní testovací
    // obrázek, žádný herní asset). Žádný dodaný katalog.
    let mut rgb = vec![0, 0, 0, 0x20, 4, 0, 2, 0];
    for _ in 0..8 {
        rgb.extend_from_slice(&0xfe2fu16.to_le_bytes());
    }
    let zip_bytes = |entries: &[(&str, &[u8])]| {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    };
    let nested = zip_bytes(&[("simpsonshouse.rgb", &rgb)]);
    let package = zip_bytes(&[("0", b"BGrm index"), ("1", &nested)]);
    let dlc_dir = fx.state.config.dlc_directory.join("4.69");
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(dlc_dir.join("BuildDecoGame-25-r497432-ABC.zip"), package).unwrap();

    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    // Indexace běží na pozadí; layout se opakuje, dokud není
    // zdroj spritů DLC (syntetický katalog z BSv2 názvů).
    let mut json = serde_json::Value::Null;
    for _ in 0..200 {
        let response = call(
            &fx.app,
            "GET",
            "/dashboard/api/savefiles/town-layout?mayhemId=111",
            &auth,
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        json = response.json();
        if json["spriteSource"] == "dlc" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(json["spriteSource"], "dlc", "{json}");
    assert_eq!(json["dlcIndexStatus"], "ready");
    assert_eq!(json["sprites"]["1"]["source"], "dlc");
    assert_eq!(json["objectsWithSprite"], 1);

    // Sprite se převede z DLC na PNG a cachuje mimo dlc/.
    let uri =
        "/dashboard/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FNeutral%2FNeutral.webp";
    let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.body.starts_with(b"\x89PNG"));
    assert_eq!(response.headers.get("x-town-viewer-source").unwrap(), "dlc");
    let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
    assert_eq!(
        response.headers.get("x-town-viewer-source").unwrap(),
        "dlc-cache"
    );
    assert!(fx.dir.join("town-viewer-cache/dlc-index.json").is_file());

    // Snow i flipped bez vlastní varianty v DLC: neutrální
    // obrázek (flipped překlopí server).
    for variant_uri in [
        "/dashboard/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FSnow%2FSnow.webp",
        "/dashboard/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FNeutral%2FFlipped.webp",
    ] {
        let response = call(&fx.app, "GET", variant_uri, &auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{variant_uri}");
        assert!(response.body.starts_with(b"\x89PNG"));
    }

    // Dodaný sprite má přednost před DLC.
    let sprite_dir = fx
        .dir
        .join("town-viewer-assets/buildings/simpsonshouse/Neutral");
    std::fs::create_dir_all(&sprite_dir).unwrap();
    std::fs::write(sprite_dir.join("Neutral.webp"), b"supplied-webp").unwrap();
    let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body, b"supplied-webp");
    assert_eq!(
        response.headers.get("x-town-viewer-source").unwrap(),
        "assets"
    );
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["spriteSource"], "assets");
}

#[tokio::test]
async fn sprite_catalog_atlas_and_mod_sprites() {
    use std::io::Write as _;
    let fx = fixture();
    let zip_bytes = |entries: &[(&str, &[u8])]| {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    };
    let rgb = |width: u16, height: u16, pixel: u16| {
        let mut bytes = vec![0, 0, 0, 0x20];
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        for _ in 0..usize::from(width) * usize::from(height) {
            bytes.extend_from_slice(&pixel.to_le_bytes());
        }
        bytes
    };
    // DLC balíček se Simpsonovým domem 4x2 a Homerem
    // jako .bcell kompozicí (hlavní obrázek 6x3, stín
    // 4x1 posunutý o (-1, 2) -> plátno 7x3).
    let dlc_house = rgb(4, 2, 0xfe2f);
    let bcell = {
        let mut bytes = b"bcell13".to_vec();
        bytes.push(1);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        let name = |bytes: &mut Vec<u8>, value: &str| {
            bytes.push((value.len() + 1) as u8);
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        };
        name(&mut bytes, "homer_idle_image_1.rgb");
        bytes.extend_from_slice(&41.666f32.to_le_bytes());
        bytes.extend_from_slice(&[0xf5, 0xff, 0xce, 0xff, 0x00]);
        bytes.push(1);
        name(&mut bytes, "SHADOW");
        name(&mut bytes, "SHADOW.rgb");
        for value in [-1.0f32, 2.0, 1.0, 0.0, 0.0, 0.5, 1.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes
    };
    let homer_main = rgb(6, 3, 0xfe2f);
    let shadow = rgb(4, 1, 0x000f);
    let nested = zip_bytes(&[
        ("simpsonshouse.rgb", &dlc_house),
        ("homer_idle.bcell", &bcell),
        ("homer_idle_image_1.rgb", &homer_main),
        ("SHADOW.rgb", &shadow),
    ]);
    let package = zip_bytes(&[("0", b"BGrm"), ("1", &nested)]);
    let dlc_dir = fx.state.config.dlc_directory.join("4.69");
    std::fs::create_dir_all(&dlc_dir).unwrap();
    std::fs::write(dlc_dir.join("BuildDecoGame-25-r497432-ABC.zip"), package).unwrap();
    // Mod přepisuje tentýž balíček: dům 2x2 + nový sprite.
    let mod_house = rgb(2, 2, 0x0f0f);
    let mod_nested = zip_bytes(&[
        ("simpsonshouse.rgb", &mod_house),
        ("novy_sprite_modu.rgb", &mod_house),
        ("homer_donutskin.rgb", &mod_house),
    ]);
    let mod_package = zip_bytes(&[("0", b"BGrm"), ("1", &mod_nested)]);
    let mod_dir = fx.dir.join("mods/sprite-mod/dlc/4.69");
    std::fs::create_dir_all(&mod_dir).unwrap();
    std::fs::write(
        fx.dir.join("mods/sprite-mod/mod.toml"),
        "name = \"Sprite mod\"\nversion = \"1.0\"\ndescription = \"Sprity\"\npriority = 5\n",
    )
    .unwrap();
    std::fs::write(
        mod_dir.join("BuildDecoGame-25-r497432-ABC.zip"),
        mod_package,
    )
    .unwrap();

    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let player = [("cookie", "userToken=token-a")];
    // Oprávnění katalogu/atlasu: bez přihlášení 401.
    for uri in [
        "/dashboard/api/town-viewer/catalog",
        "/dashboard/api/town-viewer/atlas?sprites=simpsonshouse",
        "/userdash/api/town-viewer/catalog?category=skins",
    ] {
        let response = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    // Neplatná kategorie a sprity atlasu: 400.
    for uri in [
        "/dashboard/api/town-viewer/catalog?category=nope",
        "/dashboard/api/town-viewer/atlas?sprites=..%2Fsecret",
        "/dashboard/api/town-viewer/atlas",
    ] {
        let response = call(&fx.app, "GET", uri, &auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{uri}");
    }

    // Mody vypnuté (výchozí): katalog ukazuje DLC zdroj,
    // žádný sprite z modu, chování jako před dávkou 7.
    let catalog_uri = "/dashboard/api/town-viewer/catalog?category=buildings&q=simpson%20house";
    let mut json = serde_json::Value::Null;
    for _ in 0..200 {
        let response = call(&fx.app, "GET", catalog_uri, &auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        json = response.json();
        if json["dlcIndexStatus"] == "ready" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(json["modEntries"], 0, "{json}");
    let home = json["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 1)
        .unwrap()
        .clone();
    assert_eq!(home["source"], "dlc", "{home}");
    assert_eq!(home["width"], 4);
    // Postava s .bcell kandidátem: katalog hlásí rozměry
    // složeného rámce (7x3), ne null, a sprite endpoint
    // vrací PNG o stejných rozměrech.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/town-viewer/catalog?category=characters&q=homer&limit=200",
        &auth,
        Body::empty(),
    )
    .await;
    let homer = response.json()["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 3)
        .unwrap()
        .clone();
    assert_eq!(homer["hasSprite"], true, "{homer}");
    assert_eq!(homer["width"], 7, "{homer}");
    assert_eq!(homer["height"], 3, "{homer}");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/sprite?category=characters&id=3",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.body.starts_with(b"\x89PNG"));
    assert_eq!(&response.body[16..20], &7u32.to_be_bytes());
    assert_eq!(&response.body[20..24], &3u32.to_be_bytes());
    assert!(json["summary"]["buildings"].as_u64().unwrap() > 100);
    assert!(json["summary"]["decorations"].as_u64().unwrap() > 100);
    assert!(json["summary"]["characters"].as_u64().unwrap() > 100);

    // Zapnutí modů: overlay nahradí balíček, katalog,
    // sprite endpoint i game-data prohlížeč ukazují mod.
    fx.state.mods.set_enabled(true);
    let mut json = serde_json::Value::Null;
    for _ in 0..200 {
        let response = call(&fx.app, "GET", catalog_uri, &auth, Body::empty()).await;
        json = response.json();
        if json["results"][0]["source"] == "mod" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let home = json["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == 1)
        .unwrap()
        .clone();
    assert_eq!(home["source"], "mod", "{json}");
    assert_eq!(home["modFolder"], "sprite-mod");
    assert_eq!(home["width"], 2);
    assert!(json["modEntries"].as_u64().unwrap() >= 3);
    // Skin a nový sprite modu v katalogu (i pro hráče).
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-viewer/catalog?category=skins&q=donutskin",
        &player,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["results"][0]["sprite"], "homer_donutskin");
    assert_eq!(response.json()["results"][0]["source"], "mod");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/town-viewer/catalog?category=sprites&q=novy_sprite_modu",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["total"], 1, "{}", response.text());

    let sprite_uri =
        "/dashboard/api/town-viewer/sprite?path=buildings%2Fsimpsonshouse%2FNeutral%2FNeutral.webp";
    let response = call(&fx.app, "GET", sprite_uri, &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.body.starts_with(b"\x89PNG"));
    assert_eq!(response.headers.get("x-town-viewer-source").unwrap(), "mod");
    let etag = response
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    assert!(etag.contains("mod-"), "{etag}");
    // 304 i pro slabý W/ ETag, seznam a `*` (jako
    // statické assety) a vždy s Cache-Control.
    for value in [
        etag.clone(),
        format!("W/{etag}"),
        format!("\"other\", {etag}"),
        "*".to_owned(),
    ] {
        let response = call(
            &fx.app,
            "GET",
            sprite_uri,
            &[
                ("cookie", cookie.as_str()),
                ("if-none-match", value.as_str()),
            ],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(
            response.headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=86400",
            "{value}"
        );
        assert_eq!(response.headers.get(header::ETAG).unwrap(), etag.as_str());
    }
    // Game-data prohlížeč: zdroj mod.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/gamedata/search?category=buildings&q=simpson%20house",
        &auth,
        Body::empty(),
    )
    .await;
    let entry = response.json()["results"][0].clone();
    assert_eq!(entry["sprite_source"], "mod", "{entry}");
    assert_eq!(entry["has_sprite"], true);

    // Atlas: manifest, stránka PNG, ETag/304, chybějící sprite.
    let atlas_uri = "/dashboard/api/town-viewer/atlas?sprites=simpsonshouse,novy_sprite_modu,chybi";
    let response = call(&fx.app, "GET", atlas_uri, &auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let manifest = response.json();
    assert_eq!(manifest["pages"], 1, "{manifest}");
    assert_eq!(manifest["rects"].as_array().unwrap().len(), 2);
    assert_eq!(manifest["missing"][0], "chybi");
    assert!(
        manifest["rects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|rect| rect["source"] == "mod")
    );
    let atlas_etag = response
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    for value in [
        atlas_etag.clone(),
        format!("W/{atlas_etag}"),
        format!("\"other\", {atlas_etag}"),
        "*".to_owned(),
    ] {
        let response = call(
            &fx.app,
            "GET",
            atlas_uri,
            &[
                ("cookie", cookie.as_str()),
                ("if-none-match", value.as_str()),
            ],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(
            response.headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=86400",
            "{value}"
        );
    }
    let page_uri =
        "/dashboard/api/town-viewer/atlas/page?sprites=simpsonshouse,novy_sprite_modu,chybi&page=0";
    let response = call(&fx.app, "GET", page_uri, &player, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.body.starts_with(b"\x89PNG"));
    assert_eq!(
        response.headers.get("x-town-viewer-source").unwrap(),
        "atlas"
    );
    // Stránka atlasu: stejné 304 chování jako sprite.
    let page_etag = response
        .headers
        .get(header::ETAG)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    for value in [format!("W/{page_etag}"), "*".to_owned()] {
        let response = call(
            &fx.app,
            "GET",
            page_uri,
            &[
                ("cookie", cookie.as_str()),
                ("if-none-match", value.as_str()),
            ],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::NOT_MODIFIED, "{value}");
        assert_eq!(
            response.headers.get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=86400",
            "{value}"
        );
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/town-viewer/atlas/page?sprites=simpsonshouse&page=9",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    // Vypnutí modů vrátí DLC zdroj beze změny DLC složky.
    fx.state.mods.set_enabled(false);
    let mut source = String::new();
    for _ in 0..200 {
        let response = call(&fx.app, "GET", catalog_uri, &auth, Body::empty()).await;
        let json = response.json();
        source = json["results"][0]["source"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if source == "dlc" && json["modEntries"] == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(source, "dlc");
}

#[tokio::test]
async fn town_viewer_guard_cache_snapshot_rate_limit_and_busy() {
    use prost::Message;
    let fx = fixture();
    let town = |level: u32, buildings: u32| {
        crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            building_data: (0..buildings)
                .map(|i| crate::proto::data::land_message::BuildingData {
                    header: Some(crate::proto::data::land_message::EntityHeader {
                        id: Some(i + 1),
                    }),
                    building: Some(1),
                    position_x: Some(i as f32),
                    position_y: Some(1.0),
                    build_state: Some(5),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
        .encode_to_vec()
    };
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    crate::town_store::save_town(&land_path, &town(10, 1)).unwrap();
    fx.state.town_cache.invalidate("111");
    let user_auth = [("cookie", "userToken=token-a")];

    // První prohlížení generuje (miss), druhé je z cache a
    // nese stejný otisk snímku; čas snímku je v API.
    let first = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    let first = first.json();
    assert_eq!(first["layoutCache"], "miss");
    assert_eq!(first["level"], 10);
    assert!(first["snapshotAtMs"].as_i64().unwrap() > 0);
    assert_eq!(first["snapshotId"].as_str().unwrap().len(), 16);
    let second = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    let second = second.json();
    assert_eq!(second["layoutCache"], "hit");
    assert_eq!(second["snapshotId"], first["snapshotId"]);

    // Nové uložení města (aktivní hráč) cache mine a obnovení
    // ukáže novou verzi s jiným otiskem.
    let v2 = town(11, 2);
    crate::town_store::save_town(&land_path, &v2).unwrap();
    fx.state.town_cache.store("111", &land_path, &v2);
    let third = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    let third = third.json();
    assert_eq!(third["layoutCache"], "miss");
    assert_eq!(third["level"], 11);
    assert_eq!(third["objects"].as_array().unwrap().len(), 2);
    assert_ne!(third["snapshotId"], first["snapshotId"]);

    // Přetížení generování: všechny permity drží test, nové
    // město (cache miss) dostane 503 + Retry-After; po
    // uvolnění projde. Cache zásah permit nepotřebuje.
    let v3 = town(12, 3);
    crate::town_store::save_town(&land_path, &v3).unwrap();
    fx.state.town_cache.store("111", &land_path, &v3);
    let permits: Vec<_> = (0..crate::town_viewer_guard::MAX_CONCURRENT_LAYOUTS)
        .map(|_| fx.state.town_viewer_guard.try_acquire_layout().unwrap())
        .collect();
    let busy = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(busy.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(busy.headers.contains_key(header::RETRY_AFTER));
    drop(permits);
    let after = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(after.status, StatusCode::OK);
    assert_eq!(after.json()["level"], 12);

    // Rate limit hráče: kvótu vyčerpáme přímo v guardu
    // (deterministické, bez stovek requestů) a další
    // prohlížení dostane 429 + Retry-After.
    for _ in 0..crate::town_viewer_guard::USER_VIEW_LIMIT_PER_MINUTE {
        let _ = fx.state.town_viewer_guard.check_rate(
            "town-viewer-user:111",
            crate::town_viewer_guard::USER_VIEW_LIMIT_PER_MINUTE,
        );
    }
    let limited = call(
        &fx.app,
        "GET",
        "/userdash/api/town-layout",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(limited.headers.contains_key(header::RETRY_AFTER));
    // Seznam měst sdílí stejný limit.
    let limited = call(
        &fx.app,
        "GET",
        "/userdash/api/town-viewer/towns",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn town_viewer_concurrent_save_and_view_consistent() {
    use prost::Message;
    let fx = fixture();
    // Dvě verze města se liší úrovní i počtem budov, takže
    // smíchaný/poškozený snímek by test poznal.
    let town = |level: u32| {
        crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            building_data: (0..level)
                .map(|i| crate::proto::data::land_message::BuildingData {
                    header: Some(crate::proto::data::land_message::EntityHeader {
                        id: Some(i + 1),
                    }),
                    building: Some(1),
                    position_x: Some(i as f32),
                    position_y: Some(1.0),
                    build_state: Some(5),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
        .encode_to_vec()
    };
    let v10 = town(10);
    let v20 = town(20);
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    crate::town_store::save_town(&land_path, &v10).unwrap();
    fx.state.town_cache.store("111", &land_path, &v10);

    // Zapisovač střídá verze přes town_store (atomický zápis
    // jako protoland) a write-through cache; diváci mezitím
    // opakovaně prohlížejí přes admin API. Žádné sleepy –
    // pevný počet iterací, start společně přes bariéru.
    let barrier = Arc::new(tokio::sync::Barrier::new(5));
    let writer = {
        let state = fx.state.clone();
        let path = land_path.clone();
        let (a, b) = (v10.clone(), v20.clone());
        let barrier = Arc::clone(&barrier);
        tokio::spawn(async move {
            barrier.wait().await;
            for i in 0..60 {
                let bytes = if i % 2 == 0 { b.clone() } else { a.clone() };
                let state = state.clone();
                let path = path.clone();
                tokio::task::spawn_blocking(move || {
                    crate::town_store::save_town(&path, &bytes).unwrap();
                    state.town_cache.store("111", &path, &bytes);
                })
                .await
                .unwrap();
            }
        })
    };
    let mut viewers = Vec::new();
    for _ in 0..4 {
        let app = fx.app.clone();
        let barrier = Arc::clone(&barrier);
        viewers.push(tokio::spawn(async move {
            barrier.wait().await;
            let mut ok = 0;
            for _ in 0..25 {
                let response = call(
                    &app,
                    "GET",
                    "/dashboard/api/savefiles/town-layout?mayhemId=111",
                    &[("x-admin-key", ADMIN_KEY)],
                    Body::empty(),
                )
                .await;
                // Přetížení generování je v pořádku (503),
                // poškozený/smíchaný snímek nikdy.
                if response.status == StatusCode::SERVICE_UNAVAILABLE {
                    continue;
                }
                assert_eq!(response.status, StatusCode::OK, "{}", response.text());
                let json = response.json();
                assert_eq!(json["status"], "ok");
                let level = json["level"].as_u64().unwrap();
                assert!(level == 10 || level == 20, "level {level}");
                assert_eq!(
                    json["objects"].as_array().unwrap().len() as u64,
                    level,
                    "snímek musí být konzistentní celá verze"
                );
                ok += 1;
            }
            ok
        }));
    }
    writer.await.unwrap();
    let mut total_ok = 0;
    for viewer in viewers {
        total_ok += viewer.await.unwrap();
    }
    assert!(total_ok > 0, "aspoň část prohlížení musí projít");

    // Poslední uložení je přesně poslední verze a viewer ji
    // po obnovení ukáže; nic se neztratilo.
    crate::town_store::save_town(&land_path, &v20).unwrap();
    fx.state.town_cache.store("111", &land_path, &v20);
    assert_eq!(std::fs::read(&land_path).unwrap(), v20);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["level"], 20);
    assert_eq!(response.json()["objects"].as_array().unwrap().len(), 20);
}

#[tokio::test]
async fn commands_crashes_and_sql_completions_permissions() {
    let fx = fixture();
    // Bez přihlášení stránka Příkazy ukazuje login, ne nápovědu.
    let response = call(&fx.app, "GET", "/dashboard/commands", &[], Body::empty()).await;
    assert!(!response.text().contains("project-eden-server doctor"));
    // Admin vidí příkazy z registru včetně kopírování.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/commands",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("project-eden-server doctor"));
    assert!(response.text().contains("completions install"));

    // SQL autocomplete: bez admina 401, s adminem schéma bez hodnot.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/completions",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/completions",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let json = response.json();
    assert!(
        json["data"]["keywords"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "SELECT")
    );
    assert!(
        json["data"]["tables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "Friends")
    );
    assert!(
        json["data"]["columns"]["Friends"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "ownerMayhemId")
    );
    assert!(!response.text().contains("token-a"));

    // Crash logy: bez admina 401, s adminem seznam a detail.
    crate::crash::write_crash_log(&fx.state.config, "testovací pád", "frame").unwrap();
    let response = call(&fx.app, "GET", "/dashboard/api/crashes", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/crashes",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let name = response.json()["data"][0]["name"]
        .as_str()
        .unwrap()
        .to_owned();
    let response = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/crashes/show?name={name}"),
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.text().contains("testovací pád"));
    // Traversal názvu se odmítne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/crashes/show?name=../config.toml",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn heavy_dashboard_endpoints_rate_limited_and_bak_pruned() {
    let fx = fixture();
    // Kontrola DLC: 12/min na aktéra, 13. požadavek 429
    // s Retry-After a srozumitelnou chybou pro UI.
    for attempt in 0..12 {
        let response = call(
            &fx.app,
            "GET",
            "/dashboard/api/dlc/check",
            &[("x-admin-key", ADMIN_KEY)],
            Body::empty(),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "pokus {attempt}");
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/dlc/check",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(
        response.headers.contains_key(header::RETRY_AFTER),
        "chybí Retry-After"
    );
    assert!(
        response.json()["error"]
            .as_str()
            .unwrap_or_default()
            .contains("Příliš mnoho požadavků"),
        "{}",
        response.text()
    );
    // Běžný endpoint limit nemá a dál funguje.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/players/current",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Editor měn: .bak kopie se drží na stropu z konfigurace
    // (výchozích 5), nejnovější kopie zůstává.
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::write(&land_path, currency_town_bytes()).unwrap();
    fx.state.town_cache.invalidate("111");
    for stamp in [100, 200, 300, 400, 500, 600] {
        std::fs::write(
            land_path
                .parent()
                .unwrap()
                .join(format!("111.land.bak-{stamp}")),
            b"old-copy",
        )
        .unwrap();
    }
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &auth,
        json!({"mayhemId": "111", "currency": "money", "operation": "set", "amount": 7000}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let backup = response.json()["change"]["backup"]
        .as_str()
        .unwrap()
        .to_owned();
    let copies: Vec<String> = std::fs::read_dir(land_path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".land.bak-"))
        .collect();
    assert_eq!(copies.len(), 5, "kopie po úklidu: {copies:?}");
    assert!(copies.contains(&backup), "nejnovější kopie zůstává");
    assert!(land_path.is_file(), "aktuální město nedotčené");
}

// --- APK patcher v admin dashboardu ---

fn synthetic_apk(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(data).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn apk_multipart(apk: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----gsr-apk-patcher-test-boundary";
    let mut body = Vec::new();
    for (name, value) in [
        ("server", "http://192.168.1.42:4242"),
        ("dlc", ""),
        ("allow_unknown_native", "false"),
    ] {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"apk\"; filename=\"game.apk\"\r\nContent-Type: application/vnd.android.package-archive\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(apk);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn apk_patcher_dashboard_flow_and_permissions() {
    let fx = fixture();
    let apk = synthetic_apk(&[
        (
            "assets/config.json",
            br#"{"director":"https://syn-dir.sn.eamobile.com"}"#.to_vec(),
        ),
        ("META-INF/CERT.SF", b"signature".to_vec()),
    ]);
    let (content_type, body) = apk_multipart(&apk);

    // Nepřihlášený: stránka nabídne setup/login, API 401.
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/inspect",
        &[("content-type", content_type.as_str())],
        body.clone(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Moderátor: stránka i API 403.
    let admin = admin_cookie(&fx.app).await;
    fx.state
        .db
        .create_invited_admin_account(
            "mod@example.com",
            crate::admin_auth::AdminRole::Moderator,
            &crate::admin_auth::invite_token_hash("mod-token"),
            crate::routes::common::now_secs() + 3600,
            ADMIN_EMAIL,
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
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/apkpatcher",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/inspect",
        &[("content-type", content_type.as_str()), mod_auth[0]],
        body.clone(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);

    // Hráč (user dashboard session) nemá přístup.
    let player = user_cookie(&fx.app, "homer@example.test").await;
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/inspect",
        &[
            ("content-type", content_type.as_str()),
            ("cookie", player.as_str()),
        ],
        body.clone(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Plný admin: stránka se předvyplněnou adresou, náhled,
    // patch, stažení a úklid jobu po stažení.
    let admin_auth = [("cookie", admin.as_str())];
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/apkpatcher",
        &[admin_auth[0], ("host", "192.168.1.42:4242")],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.text().contains("http://192.168.1.42:4242"));

    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/inspect",
        &[("content-type", content_type.as_str()), admin_auth[0]],
        body,
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json()["data"].clone();
    assert_eq!(data["report"]["replacements"], 1);
    let job = data["job"].as_str().unwrap().to_owned();
    let job_dir = fx.dir.join("apk-patcher").join(&job);
    assert!(job_dir.join("input.apk").is_file());

    // Stažení před patchem odmítnuto, cizí job nenalezen.
    let response = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/apk-patcher/download?job={job}"),
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/apk-patcher/download?job=../../etc",
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/patch",
        &admin_auth,
        json!({
            "job": job,
            "server": "http://192.168.1.42:4242",
            "dlc": "",
            "sign": true,
            "keystore_path": "",
            "keystore_password": "tajne-heslo"
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json()["data"].clone();
    // Podpis je soběstačný: serverový klíč se vygeneruje a uloží
    // do data složky, žádný Android SDK ani keystore netřeba.
    assert_eq!(data["signed"], true);
    assert_eq!(data["keystore_created"], true);
    assert!(data["sign_error"].is_null());
    assert!(!response.text().contains("tajne-heslo"));
    assert!(fx.dir.join("data").join("apk-signing.keystore").is_file());
    assert!(fx.dir.join("data").join("apk-signing.password").is_file());

    let response = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/apk-patcher/download?job={job}"),
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        response
            .headers
            .get(header::CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("game-patched.apk"))
    );
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(response.body.clone())).unwrap();
    let mut config = String::new();
    {
        use std::io::Read;
        archive
            .by_name("assets/config.json")
            .unwrap()
            .read_to_string(&mut config)
            .unwrap();
    }
    assert!(config.contains("192.168.1.42"), "{config}");
    assert!(!config.contains("eamobile.com"), "{config}");
    // Stažené APK je podepsané v1 (a v2/v3 blokem).
    assert!(archive.by_name("META-INF/CERT.RSA").is_ok());
    assert!(
        response
            .body
            .windows(16)
            .any(|window| window == b"APK Sig Block 42")
    );
    // Po stažení je job smazaný.
    assert!(!job_dir.exists());

    // Neznámá nativní knihovna se odmítne už v náhledu.
    let bad_apk = synthetic_apk(&[("lib/arm64-v8a/libscorpio.so", b"fake".to_vec())]);
    let (content_type, body) = apk_multipart(&bad_apk);
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/apk-patcher/inspect",
        &[("content-type", content_type.as_str()), admin_auth[0]],
        body,
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert!(response.text().contains("neznámá verze"));
}

#[tokio::test]
async fn import_endpoint_admin_only_preview_and_apply() {
    let fx = fixture();
    // Zdrojový JSON export mimo datový adresář.
    let src = fx.dir.join("import-src");
    std::fs::create_dir_all(&src).unwrap();
    let export = json!({"accounts": [
        {"mayhem_id": "444", "user_id": 1004, "user_name": "Lisa",
         "user_email": "lisa@example.test", "friends": ["111"]}
    ]});
    std::fs::write(src.join("export.json"), export.to_string()).unwrap();
    let source = src.to_string_lossy().into_owned();

    // Bez přihlášení 401.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/import",
        &[],
        json!({"source": source}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Náhled (výchozí) nic nemění.
    let admin = [("x-admin-key", ADMIN_KEY)];
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/import",
        &admin,
        json!({"source": source}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json();
    assert_eq!(data["report"]["dry_run"], true);
    assert_eq!(data["report"]["accounts_new"], 1);
    assert_eq!(data["report"]["friends_new"], 1);
    assert!(fx.state.db.user_by_mayhem_id("444").unwrap().is_none());

    // Bez confirm se i dryRun:false chová jako náhled.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/import",
        &admin,
        json!({"source": source, "dryRun": false}),
    )
    .await;
    assert_eq!(response.json()["report"]["dry_run"], true);
    assert!(fx.state.db.user_by_mayhem_id("444").unwrap().is_none());

    // Potvrzený import provede změny a vytvoří zálohu.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/import",
        &admin,
        json!({"source": source, "dryRun": false, "confirm": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json();
    assert_eq!(data["report"]["imported_accounts"], 1);
    assert_eq!(data["report"]["imported_friends"], 1);
    assert!(data["report"]["backup_name"].is_string());
    assert!(fx.state.db.user_by_mayhem_id("444").unwrap().is_some());
    let audit = fx.state.db.list_audit_log(10).unwrap();
    assert!(audit.iter().any(|e| e.action == "import_apply"));
}

fn history_town(level: u32) -> Vec<u8> {
    use prost::Message;
    crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(crate::proto::data::land_message::UserData {
            level: Some(level),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

#[tokio::test]
async fn admin_town_history_list_restore_online_confirm_backup_and_audit() {
    let fx = fixture();
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let current = history_town(2);
    let old = history_town(1);
    crate::town_store::save_town(&land_path, &current).unwrap();
    fx.state.town_cache.store("111", &land_path, &current);
    let saved = crate::town_history::record_version(
        &land_path,
        &old,
        crate::town_history::TownVersionSource::Game,
        fx.state.config.town_history_limits().unwrap(),
    )
    .unwrap()
    .expect("stará verze");
    // Stará .bak kopie se ukáže jako verze se zdrojem backup.
    std::fs::write(
        land_path.parent().unwrap().join("111.land.bak-1700000000"),
        history_town(0),
    )
    .unwrap();

    // Bez přihlášení 401.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-history?mayhemId=111",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let admin = [("x-admin-key", ADMIN_KEY)];
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-history?mayhemId=111",
        &admin,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json();
    // Fixture drží Homera online.
    assert_eq!(data["online"], true);
    assert_eq!(data["enabled"], true);
    assert_eq!(data["currentSizeBytes"], current.len());
    let versions = data["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0]["id"], saved.id);
    assert_eq!(versions[0]["source"], "game");
    assert_eq!(versions[0]["sizeBytes"], old.len());
    assert_eq!(versions[0]["isCurrent"], false);
    assert!(versions[0]["createdAtMs"].as_i64().unwrap() > 0);
    assert_eq!(versions[1]["id"], "bak-1700000000");
    assert_eq!(versions[1]["source"], "backup");
    assert_eq!(versions[1]["legacyBackup"], true);

    // Online hráč: bez potvrzení navíc 409, město beze změny.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-history/restore",
        &admin,
        json!({"mayhemId": "111", "versionId": saved.id}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.text());
    assert_eq!(response.json()["needs_confirmation"], true);
    assert_eq!(std::fs::read(&land_path).unwrap(), current);

    // S potvrzením obnova projde, současné město je
    // zálohované jako .bak i jako pre_restore verze.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-history/restore",
        &admin,
        json!({"mayhemId": "111", "versionId": saved.id, "confirmOnline": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json();
    assert_eq!(std::fs::read(&land_path).unwrap(), old);
    assert_eq!(data["restored"]["versionId"], saved.id);
    assert_eq!(data["restored"]["online"], true);
    let backup_name = data["restored"]["backup"].as_str().expect(".bak záloha");
    assert_eq!(
        std::fs::read(land_path.parent().unwrap().join(backup_name)).unwrap(),
        current
    );
    let pre_id = data["restored"]["preRestoreVersionId"]
        .as_str()
        .expect("pre_restore verze");
    let versions = data["versions"].as_array().unwrap();
    assert_eq!(versions[0]["source"], "restore");
    assert_eq!(versions[0]["isCurrent"], true);
    assert!(
        versions
            .iter()
            .any(|v| v["id"] == pre_id && v["source"] == "pre_restore")
    );

    // Neznámé ani traversal ID verze neprojde.
    for version_id in ["v-1-0000000000000000-game", "../../222.land"] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/savefiles/town-history/restore",
            &admin,
            json!({"mayhemId": "111", "versionId": version_id, "confirmOnline": true}),
        )
        .await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{version_id}");
    }
    assert_eq!(std::fs::read(&land_path).unwrap(), old);

    // Audit: akce, role admina, verze a záloha; bez obsahu města.
    let entries = fx.state.db.list_audit_log(20).unwrap();
    let entry = entries
        .iter()
        .find(|e| e.action == "town_history_restore")
        .expect("audit záznam obnovy");
    assert_eq!(entry.role, "admin");
    assert!(entry.detail.contains(&format!("version={}", saved.id)));
    assert!(entry.detail.contains("online=true"));
}

#[tokio::test]
async fn user_town_history_only_own_town() {
    let fx = fixture();
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let current = history_town(2);
    let old = history_town(1);
    crate::town_store::save_town(&land_path, &current).unwrap();
    fx.state.town_cache.store("111", &land_path, &current);
    let limits = fx.state.config.town_history_limits().unwrap();
    let own = crate::town_history::record_version(
        &land_path,
        &old,
        crate::town_history::TownVersionSource::Game,
        limits,
    )
    .unwrap()
    .expect("vlastní stará verze");
    // Cizí město a jeho verze.
    let other_path = fx.state.config.data_directory.join("222").join("222.land");
    std::fs::create_dir_all(other_path.parent().unwrap()).unwrap();
    let other_current = history_town(9);
    crate::town_store::save_town(&other_path, &other_current).unwrap();
    let foreign = crate::town_history::record_version(
        &other_path,
        &history_town(8),
        crate::town_history::TownVersionSource::Game,
        limits,
    )
    .unwrap()
    .expect("cizí verze");

    // Bez přihlášení 401 pro čtení i obnovu.
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-history",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-history/restore",
        &[],
        json!({"versionId": own.id, "confirmOnline": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let user_auth = [("cookie", "userToken=token-a")];
    let response = call(
        &fx.app,
        "GET",
        "/userdash/api/town-history",
        &user_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json();
    assert_eq!(data["mayhemId"], "111");
    let versions = data["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0]["id"], own.id);

    // Cizí ID verze (i s cizím mayhemId v těle) neprojde
    // a žádné město se nezmění.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-history/restore",
        &user_auth,
        json!({"mayhemId": "222", "versionId": foreign.id, "confirmOnline": true}),
    )
    .await;
    assert_eq!(
        response.status,
        StatusCode::NOT_FOUND,
        "{}",
        response.text()
    );
    assert_eq!(std::fs::read(&land_path).unwrap(), current);
    assert_eq!(std::fs::read(&other_path).unwrap(), other_current);

    // Vlastní verze projde; mayhemId v těle se ignoruje,
    // cizí město zůstane nedotčené.
    let response = call_json(
        &fx.app,
        "POST",
        "/userdash/api/town-history/restore",
        &user_auth,
        json!({"mayhemId": "222", "versionId": own.id, "confirmOnline": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(std::fs::read(&land_path).unwrap(), old);
    assert_eq!(std::fs::read(&other_path).unwrap(), other_current);
    assert!(response.json()["restored"]["preRestoreVersionId"].is_string());

    let entries = fx.state.db.list_audit_log(20).unwrap();
    let entry = entries
        .iter()
        .find(|e| e.action == "town_history_restore")
        .expect("audit záznam obnovy hráče");
    assert_eq!(entry.role, "player");
}

#[tokio::test]
async fn game_save_records_town_version() {
    let fx = fixture();
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let town = history_town(3);
    let response = call(
        &fx.app,
        "PUT",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::from(town.clone()),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    // Snímek historie po herním uložení běží na pozadí,
    // aby nezdržoval odpověď klientovi; počkej na něj.
    let mut versions = crate::town_history::list_versions(&land_path);
    for _ in 0..100 {
        if !versions.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        versions = crate::town_history::list_versions(&land_path);
    }
    assert_eq!(versions.len(), 1);
    assert_eq!(
        versions[0].source,
        crate::town_history::TownVersionSource::Game
    );
    assert_eq!(versions[0].size_bytes, town.len() as u64);
    assert!(versions[0].is_current(town.len() as u64, &crate::town_history::town_hash(&town)));
    // Okamžité další herní uložení uvnitř minimálního
    // rozestupu novou verzi nevytvoří.
    let response = call(
        &fx.app,
        "PUT",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::from(history_town(4)),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(crate::town_history::list_versions(&land_path).len(), 1);
}

#[tokio::test]
async fn event_restore_active_window_precedence_and_title_screen() {
    use crate::event_restore::{EventRestoreConfig, GameplayOverride, PrizeTrackEntry};

    let now = crate::routes::common::now_secs();
    let restore = EventRestoreConfig {
        enabled: true,
        event_key: "abartfuture".to_owned(),
        restore_start: now - 60,
        offset_secs: 3600,
        prize_track: vec![
            PrizeTrackEntry {
                name: "První cena".to_owned(),
                threshold: 100,
                ..PrizeTrackEntry::default()
            },
            PrizeTrackEntry {
                name: "Druhá cena".to_owned(),
                threshold: 500,
                ..PrizeTrackEntry::default()
            },
        ],
        gameplay_overrides: vec![
            GameplayOverride {
                name: "System:Disable:DynamicSteamer".to_owned(),
                value: "0".to_owned(),
            },
            GameplayOverride {
                name: "Example_GameConfig:MTX:Enabled".to_owned(),
                value: "0".to_owned(),
            },
        ],
        title_screen_package: "example/EventMenus-1.zip".to_owned(),
        ..EventRestoreConfig::default()
    };
    let fx = fixture_with(false, Some(restore));
    let cookie = admin_cookie(&fx.app).await;
    let auth = [("cookie", cookie.as_str())];

    // Aktivní restore potlačí Eden title screen mod hned
    // při startu (reconcile v AppState::new).
    assert!(fx.state.restore_active.load(Ordering::Relaxed));
    assert!(fx.state.mods.title_screen_suppressed());
    assert!(
        fx.state
            .mods
            .override_path(std::path::Path::new(
                crate::title_screen_mod::SYSTEM_MENUS_PACKAGE
            ))
            .is_none()
    );

    // Lobby čas = referenční čas katalogu + uplynulých
    // ~60 s + offset 3600 s, běží s reálným časem.
    let response = call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    let text = response.text();
    let lobby_ms: i64 = text
        .split("<epochMilliseconds>")
        .nth(1)
        .and_then(|rest| rest.split('<').next())
        .and_then(|value| value.parse().ok())
        .expect("epochMilliseconds v odpovědi");
    let expected_base_ms = (1_723_042_860 + 3600) * 1000;
    assert!(
        (expected_base_ms + 30_000..expected_base_ms + 180_000).contains(&lobby_ms),
        "lobby {lobby_ms}, základ {expected_base_ms}"
    );

    // Gameplayconfig: stejnojmenná položka přepsaná, nová
    // přidaná, odpověď bez cache po dobu restore.
    let response = call(&fx.app, "GET", "/mh/gameplayconfig", &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );
    let gameplay =
        crate::proto::data::GameplayConfigResponse::decode(response.body.as_slice()).unwrap();
    let value_of = |name: &str| {
        gameplay
            .item
            .iter()
            .find(|item| item.name.as_deref() == Some(name))
            .and_then(|item| item.value.clone())
    };
    assert_eq!(
        value_of("System:Disable:DynamicSteamer").as_deref(),
        Some("0")
    );
    assert_eq!(
        value_of("Example_GameConfig:MTX:Enabled").as_deref(),
        Some("0")
    );

    // Aktivní plán restore nepřebije.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/schedules",
        &auth,
        json!({
            "name": "Plán pod restore",
            "timestamp": 1_600_000_000,
            "startsAt": now - 60,
            "endsAt": now + 3600
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/event/get",
        &auth,
        Body::empty(),
    )
    .await;
    let body = response.json();
    assert_eq!(body["effectiveSource"], "restore");
    assert_eq!(body["eventName"], "A Bart Future");
    assert_eq!(body["restore"]["state"], "active");
    assert_eq!(body["restore"]["currentAct"]["name"], "Act 1");
    assert_eq!(body["restore"]["prizeTrack"][1]["threshold"], 500);
    assert_eq!(body["restore"]["titleScreen"]["expected"], "event");
    assert_eq!(body["restore"]["titleScreen"]["edenModSuppressed"], true);
    assert_eq!(
        body["restore"]["titleScreen"]["package"],
        "example/EventMenus-1.zip"
    );

    // Uložení konfigurace z dashboardu deskriptor zachová
    // (generický editor vnořenou tabulku needituje).
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/config/update",
        &auth,
        json!({ "server_name": "Restore test" }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let saved: Config = toml::from_str(&std::fs::read_to_string(&fx.config_path).unwrap()).unwrap();
    assert!(saved.event_restore.enabled);
    assert_eq!(saved.event_restore.event_key, "abartfuture");

    // Po konci okna se potlačení title screen modu zruší
    // a efektivní čas se vrátí plánu/ručnímu nastavení.
    let restore_end = fx.state.event_restore.restore_end;
    crate::event_schedule::reconcile(&fx.state, restore_end + 1);
    assert!(!fx.state.restore_active.load(Ordering::Relaxed));
    assert!(!fx.state.mods.title_screen_suppressed());
    assert!(
        fx.state
            .mods
            .override_path(std::path::Path::new(
                crate::title_screen_mod::SYSTEM_MENUS_PACKAGE
            ))
            .is_some()
    );
}

#[tokio::test]
async fn dashboard_assets_have_etag_304_and_favicon() {
    let fx = fixture();
    for path in [
        "/dashboard/assets/dashboard.css",
        "/dashboard/assets/userdash.css",
        "/dashboard/assets/userdash.jpg",
        "/dashboard/assets/events.json",
        "/dashboard/assets/favicon.ico",
        "/favicon.ico",
    ] {
        let response = call(&fx.app, "GET", path, &[], Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        assert!(!response.body.is_empty(), "{path}");
        let etag = response
            .headers
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();
        assert!(etag.starts_with('"'), "{path}: {etag}");
        let cached = call(
            &fx.app,
            "GET",
            path,
            &[("if-none-match", etag.as_str())],
            Body::empty(),
        )
        .await;
        assert_eq!(cached.status, StatusCode::NOT_MODIFIED, "{path}");
        assert!(cached.body.is_empty(), "{path}");
    }
    // Town viewer nesmí volat api() dřív, než ho base
    // šablona definuje (pageerror v prohlížeči).
    let cookie = admin_cookie(&fx.app).await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/townviewer",
        &[("cookie", cookie.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let html = response.text();
    assert!(
        html.contains("addEventListener('DOMContentLoaded', tvLoadPlayers)"),
        "{html}"
    );
    assert!(html.contains("/dashboard/assets/favicon.ico"), "{html}");
}

#[tokio::test]
async fn dashboards_work_with_email_player_folders() {
    let fx = fixture();
    // Migrace při startu: data/111 -> data/homer@example.test--111,
    // DB cesty se aktualizují.
    crate::app::migrate_player_folders(&fx.state.config, &fx.state.db);
    let email_dir = fx
        .state
        .config
        .data_directory
        .join("homer@example.test--111");
    assert!(email_dir.join("111.land").is_file());
    assert!(!fx.state.config.data_directory.join("111").exists());
    let homer = fx.state.db.user_by_mayhem_id("111").unwrap().unwrap();
    assert_eq!(
        homer.land_save_path.as_deref(),
        Some(email_dir.join("111.land").to_string_lossy().as_ref())
    );

    // Admin dashboard: land/currency cesty i town viewer
    // souhrn míří do e-mailové složky.
    assert_eq!(
        super::dashboard_api::land_path(&fx.state, &homer),
        Some(email_dir.join("111.land"))
    );
    assert_eq!(
        super::dashboard_api::currency_path(&fx.state, &homer),
        Some(email_dir.join("111.currency"))
    );
    let summary = super::dashboard_api::town_viewer_summary(
        &fx.state,
        "111",
        Some("Homer"),
        homer.land_save_path.as_deref(),
        true,
    );
    assert_eq!(summary["mayhemId"], "111");

    // Avatar se ukládá do e-mailové složky.
    let png: &[u8] = b"\x89PNG\r\n\x1a\n";
    crate::avatar::store_avatar(&fx.state.config.data_directory, "111", png).unwrap();
    assert!(crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        "111"
    ));
    assert!(email_dir.join("avatar.png").is_file());

    // Záloha vezme celou datovou složku včetně
    // e-mailových adresářů hráčů.
    let backup = fx.state.backups.create_backup("manual").unwrap();
    assert!(fx.backup_dir.join(format!("{}.zip", backup.name)).is_file());

    // User dashboard: úroveň města se čte i se
    // zastaralou cestou v DB na starou složku.
    let stale = fx.state.config.data_directory.join("111/111.land");
    let level = super::userdash::land_level(&fx.state, "111", Some(&stale.to_string_lossy()));
    assert!(level >= 1);
}
