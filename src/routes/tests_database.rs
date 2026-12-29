//! Testy správy databáze v dashboardu: sekce Databáze a SQL
//! konzole jen pro plného admina, maskování citlivých sloupců,
//! záloha před zápisem, potvrzení destruktivních příkazů,
//! údržbové akce a audit bez SQL literálů.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";
const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "admin-password-123";
const MOD_EMAIL: &str = "mod@example.com";
const MOD_PASSWORD: &str = "mod-password-123";

struct Fixture {
    app: AppService,
    state: AppState,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-database-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    let backup_dir = dir.join("backups");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&backup_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: backup_dir,
        ..Config::default()
    };
    let config_path = dir.join("config.toml");
    config.save(&config_path).unwrap();
    let db = Database::open_in_memory().unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_name: Some("Homer".to_owned()),
        user_email: Some("homer@example.test".to_owned()),
        user_access_token: Some("secret-token".to_owned()),
        ..Default::default()
    })
    .unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(config_path);
    let app = service(state.clone());
    Fixture { app, state, dir }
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
    fn cookie_pair(&self) -> String {
        let set_cookie = self
            .headers
            .get(header::SET_COOKIE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default();
        let pair = set_cookie.split(';').next().unwrap_or_default();
        assert!(
            pair.starts_with("adminSession="),
            "chybí session: {set_cookie}"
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
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    call(app, method, uri, &all, serde_json::to_vec(&body).unwrap()).await
}

async fn setup_admin(app: &AppService) -> String {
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
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    response.cookie_pair()
}

async fn moderator_cookie(app: &AppService, admin_cookie: &str) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/api/security/accounts/invite",
        &[("cookie", admin_cookie)],
        json!({"email": MOD_EMAIL, "role": "moderator"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let path = response.json()["invite_path"].as_str().unwrap().to_owned();
    let token = path.split("token=").nth(1).unwrap().to_owned();
    let response = call_json(
        app,
        "POST",
        "/dashboard/invite/accept",
        &[],
        json!({
            "token": token,
            "password": MOD_PASSWORD,
            "password_confirm": MOD_PASSWORD
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    response.cookie_pair()
}

#[tokio::test]
async fn database_section_is_admin_only() {
    let fx = fixture();
    // Bez přihlášení: API 401, stránka login.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/overview",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &[],
        json!({"sql": "SELECT 1"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    let admin = setup_admin(&fx.app).await;
    let moderator = moderator_cookie(&fx.app, &admin).await;

    // Moderátor: stránka i API 403.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/database",
        &[("cookie", moderator.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    for (method, uri, body) in [
        ("GET", "/dashboard/api/database/overview", json!(null)),
        (
            "POST",
            "/dashboard/api/database/query",
            json!({"sql": "SELECT 1"}),
        ),
        (
            "POST",
            "/dashboard/api/database/action",
            json!({"action": "integrity"}),
        ),
    ] {
        let response = call_json(
            &fx.app,
            method,
            uri,
            &[("cookie", moderator.as_str())],
            body,
        )
        .await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }

    // Admin: stránka i API fungují, x-admin-key taky.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/database",
        &[("cookie", admin.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        response.text().contains("SQL konzole"),
        "{}",
        response.text()
    );
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/overview",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let tables = response.json()["data"]["tables"]
        .as_array()
        .unwrap()
        .clone();
    assert!(tables.iter().any(|t| t["name"] == "Friends"), "{tables:?}");
}

#[tokio::test]
async fn database_overview_table_masking_and_pagination() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let auth = [("cookie", admin.as_str())];

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/table?name=UserData&limit=10&offset=0",
        &auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json()["data"].clone();
    let columns = data["columns"].as_array().unwrap();
    let token_idx = columns
        .iter()
        .position(|c| c["name"] == "UserAccessToken")
        .unwrap();
    assert_eq!(data["rows"][0][token_idx], json!("••••••"));
    assert!(!response.text().contains("secret-token"));

    // Stránkování Friends.
    for i in 0..3 {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/database/query",
            &auth,
            json!({"sql": format!(
                "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt) \
                 VALUES ('111', '20{i}', 'pending', {i})"
            )}),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/database/table?name=Friends&limit=2&offset=2",
        &auth,
        Body::empty(),
    )
    .await;
    let data = response.json()["data"].clone();
    assert_eq!(data["row_count"], json!(3));
    assert_eq!(data["rows"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn sql_console_select_write_backup_confirmation_and_audit() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let auth = [("cookie", admin.as_str())];
    let backups_before = fx.state.backups.list_backups().len();

    // SELECT bez zálohy.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "SELECT UserName FROM UserData"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["data"]["rows"][0][0], json!("Homer"));
    assert_eq!(fx.state.backups.list_backups().len(), backups_before);

    // INSERT: záloha pre-sql před zápisem.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt) \
                        VALUES ('111', '222', 'pending', 1)"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["data"]["affected"], json!(1));
    assert!(response.json()["data"]["backup"].is_string());
    assert_eq!(fx.state.backups.list_backups().len(), backups_before + 1);

    // UPDATE s WHERE.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "UPDATE Friends SET status='accepted' WHERE friendMayhemId='222'"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["data"]["affected"], json!(1));

    // DELETE bez potvrzení odmítnuto, s potvrzením projde.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "DELETE FROM Friends WHERE friendMayhemId='222'"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["needs_confirmation"], json!(true));
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({
            "sql": "DELETE FROM Friends WHERE friendMayhemId='222'",
            "confirm_destructive": true
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["data"]["affected"], json!(1));

    // Více příkazů najednou odmítnuto.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "SELECT 1; DROP TABLE Friends", "confirm_destructive": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);

    // Limit řádků.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/query",
        &auth,
        json!({"sql": "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x < 600) SELECT x FROM n"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(
        response.json()["data"]["rows"].as_array().unwrap().len(),
        500
    );
    assert_eq!(response.json()["data"]["truncated"], json!(true));

    // Audit: záznamy db_sql bez SQL literálů.
    let entries = fx.state.db.list_audit_log(50).unwrap();
    let sql_entries: Vec<_> = entries.iter().filter(|e| e.action == "db_sql").collect();
    assert!(sql_entries.len() >= 4, "{entries:?}");
    assert!(
        sql_entries
            .iter()
            .all(|e| !e.detail.contains("222") && !e.detail.contains("secret")),
        "{sql_entries:?}"
    );
}

#[tokio::test]
async fn database_actions_integrity_checkpoint_analyze_vacuum() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let auth = [("cookie", admin.as_str())];

    for action in ["integrity", "checkpoint", "analyze"] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/database/action",
            &auth,
            json!({"action": action}),
        )
        .await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{action}: {}",
            response.text()
        );
    }

    // VACUUM bez potvrzení odmítnuto, s potvrzením + záloha.
    let backups_before = fx.state.backups.list_backups().len();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/action",
        &auth,
        json!({"action": "vacuum"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["needs_confirmation"], json!(true));
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/database/action",
        &auth,
        json!({"action": "vacuum", "confirm": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(response.json()["data"]["backup"].is_string());
    assert_eq!(fx.state.backups.list_backups().len(), backups_before + 1);
}
