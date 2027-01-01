//! Integrační testy dávky 4 (veřejný režim): vypnutý režim
//! nic nemění, registrace, veřejný dashboard bez citlivých
//! dat, town uploader s validací, moderace, oprava účtu
//! a rate limity.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use prost::Message;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::proto::data;
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";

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

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-public-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        starting_uid: 1000,
        starting_mid: "2000".to_owned(),
        ..Config::default()
    };
    configure(&mut config);
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    );
    let app = service(state.clone());
    Fixture { app, state, dir }
}

fn public_fixture() -> Fixture {
    fixture(|config| config.public_mode_enabled = true)
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>, Vec<(String, String)>) {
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
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.to_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec(), headers)
}

async fn post_json(
    app: &AppService,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, Value) {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    let (status, bytes, _) = call(app, "POST", uri, &all, serde_json::to_vec(&body).unwrap()).await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).into_owned() }));
    (status, value)
}

fn town_bytes(level: u32) -> Vec<u8> {
    data::LandMessage {
        id: Some("2001".to_owned()),
        user_data: Some(data::land_message::UserData {
            level: Some(level),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

fn multipart_town(town: &[u8]) -> (String, Vec<u8>) {
    let boundary = "gsr-public-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"town\"; \
             filename=\"town.land\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(town);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn upload_town(fx: &Fixture, cookie: &str, town: &[u8]) -> (StatusCode, Value) {
    let (content_type, body) = multipart_town(town);
    let (status, bytes, _) = call(
        &fx.app,
        "POST",
        "/public/api/town/upload",
        &[("content-type", &content_type), ("cookie", cookie)],
        body,
    )
    .await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).into_owned() }));
    (status, value)
}

/// Registruje hráče a vrátí (mayhem_id, cookie userToken).
async fn register_player(fx: &Fixture, email: &str, username: &str) -> (String, String) {
    let (status, body) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": email, "username": username, "acceptTerms": true, "tosVersion": crate::legal::TERMS_VERSION }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let user = fx.state.db.user_by_email(email).unwrap().unwrap();
    let cookie = format!(
        "userToken={}",
        user.user_access_token.clone().unwrap_or_default()
    );
    (user.mayhem_id.clone().unwrap(), cookie)
}

#[tokio::test]
async fn public_mode_disabled_is_404_and_changes_nothing() {
    let fx = fixture(|_| {});
    for (method, uri) in [
        ("GET", "/public"),
        ("GET", "/public/api/status"),
        ("GET", "/public/api/players"),
        ("POST", "/public/api/register"),
        ("POST", "/public/api/town/upload"),
    ] {
        let (status, _, _) = call(&fx.app, method, uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
    }
    // Stávající chování beze změny: root, health i userdash
    // signup fungují jako dosud a účet není pending.
    let (status, bytes, _) = call(&fx.app, "GET", "/", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(bytes, b"Hello, World!");
    let (status, _) = post_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({ "email": "homer@example.test" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let user = fx
        .state
        .db
        .user_by_email("homer@example.test")
        .unwrap()
        .unwrap();
    let access = fx
        .state
        .db
        .player_access(user.mayhem_id.as_deref().unwrap())
        .unwrap();
    assert!(access.is_approved());
}

#[tokio::test]
async fn registration_and_public_dashboard_hide_sensitive_data() {
    let fx = public_fixture();
    let (status, body) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "Lisa@Example.test", "username": "lisa_simpson", "acceptTerms": true }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["status"], "approved");
    assert_eq!(body["username"], "lisa_simpson");
    let text = body.to_string();
    assert!(!text.contains("example.test"), "{text}");
    assert!(!text.contains("token"), "{text}");

    let user = fx
        .state
        .db
        .user_by_email("lisa@example.test")
        .unwrap()
        .unwrap();
    let mayhem_id = user.mayhem_id.clone().unwrap();
    assert!(user.user_access_token.is_some());
    assert!(
        fx.state
            .config
            .data_directory
            .join(format!("lisa@example.test--{mayhem_id}"))
            .join(format!("{mayhem_id}.land"))
            .exists()
    );

    // Duplicitní registrace neprozradí, co existuje.
    let (status, body) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "lisa@example.test", "username": "jiny_hrac", "acceptTerms": true }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!body.to_string().contains("example.test"), "{body}");

    // Neplatný e-mail, jméno a honeypot.
    for payload in [
        json!({ "email": "neni-email" }),
        json!({ "email": "a@b.test", "username": "x" }),
        json!({ "email": "a@b.test", "website": "https://spam.example" }),
    ] {
        let (status, _) = post_json(&fx.app, "/public/api/register", &[], payload).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    // Veřejný dashboard + API: jen bezpečné údaje, CSP hlavičky.
    let (status, bytes, headers) = call(&fx.app, "GET", "/public", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("lisa_simpson"), "{html}");
    assert!(!html.contains("example.test"), "{html}");
    assert!(!html.contains(&mayhem_id), "{html}");
    assert!(
        headers
            .iter()
            .any(|(name, value)| name == "content-security-policy"
                && value.contains("frame-ancestors 'none'")),
        "{headers:?}"
    );
    assert!(
        headers
            .iter()
            .any(|(name, _)| name == "x-content-type-options")
    );

    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/status", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let status_body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status_body["totalPlayers"], 1);
    assert_eq!(status_body["registrationEnabled"], true);
    assert!(!status_body.to_string().contains("example.test"));

    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/players", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let players: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(players["players"][0]["username"], "lisa_simpson");
    assert!(players["players"][0].get("email").is_none());
    assert!(players["players"][0].get("mayhemId").is_none());

    // Audit registrace bez e-mailu/tokenu.
    let audit = fx.state.db.list_audit_log(10).unwrap();
    assert!(audit.iter().any(|e| e.action == "public_register"));
    assert!(
        audit
            .iter()
            .all(|e| !e.detail.contains("example.test") && !e.actor.contains('@'))
    );
    let _ = header::SET_COOKIE;
}

#[tokio::test]
async fn town_upload_validates_and_preserves_original() {
    let fx = public_fixture();
    let (mayhem_id, cookie) = register_player(&fx, "bart@example.test", "bart_simpson").await;
    let land_path = fx
        .state
        .config
        .data_directory
        .join(format!("bart@example.test--{mayhem_id}"))
        .join(format!("{mayhem_id}.land"));

    // Bez přihlášení upload nejde.
    let (content_type, body) = multipart_town(&town_bytes(5));
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/public/api/town/upload",
        &[("content-type", &content_type)],
        body,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Platné město se uloží.
    let good = town_bytes(5);
    let (status, body) = upload_town(&fx, &cookie, &good).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(std::fs::read(&land_path).unwrap(), good);

    // Neplatné město se odmítne a původní zůstane.
    let (status, body) = upload_town(&fx, &cookie, b"tohle-neni-landmessage!!").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(std::fs::read(&land_path).unwrap(), good);

    // Prázdné město taky neprojde.
    let (status, _) = upload_town(&fx, &cookie, b"").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&land_path).unwrap(), good);

    let audit = fx.state.db.list_audit_log(10).unwrap();
    assert!(audit.iter().any(|e| e.action == "public_town_upload"));
}

#[tokio::test]
async fn approval_moderation_and_block() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_require_approval = true;
    });
    let (status, body) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "marge@example.test", "username": "marge_simpson", "acceptTerms": true }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["status"], "pending");
    let user = fx
        .state
        .db
        .user_by_email("marge@example.test")
        .unwrap()
        .unwrap();
    let mayhem_id = user.mayhem_id.clone().unwrap();
    let cookie = format!(
        "userToken={}",
        user.user_access_token.clone().unwrap_or_default()
    );

    // Pending hráč není ve veřejném žebříčku a nenahraje město.
    let (_, bytes, _) = call(&fx.app, "GET", "/public/api/players", &[], Body::empty()).await;
    let players: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(players["players"].as_array().unwrap().len(), 0);
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(3)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Moderace vyžaduje staff; bez klíče 401.
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/users/moderation",
        &[],
        json!({ "mayhemId": mayhem_id, "status": "approved" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Fronta moderace ukazuje pending účet bez e-mailu.
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        "/dashboard/api/users/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let queue: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(queue["pending"][0]["username"], "marge_simpson");
    assert!(!queue.to_string().contains("example.test"), "{queue}");

    // Schválení: upload pak projde a hráč je v žebříčku.
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/users/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "status": "approved" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["approvalStatus"], "approved");
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(3)).await;
    assert_eq!(status, StatusCode::OK);

    // Blokování: upload znovu nejde, audit má všechny akce.
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/users/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "status": "blocked" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(4)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let audit = fx.state.db.list_audit_log(20).unwrap();
    for action in ["user_approve", "user_block"] {
        assert!(audit.iter().any(|e| e.action == action), "{action}");
    }

    // Neplatný stav moderace.
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/users/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "status": "smazat" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn account_repair_fills_missing_pieces_only() {
    let fx = public_fixture();
    // Rozbitý účet: bez jména, tokenů i cest.
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some("777".to_owned()),
            user_id: Some(777),
            user_email: Some("broken@example.test".to_owned()),
            ..Default::default()
        })
        .unwrap();

    // Bez admina oprava nejde.
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/users/repair",
        &[],
        json!({ "mayhemId": "777" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/users/repair",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": "777" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let repaired = body["repaired"].to_string();
    for piece in [
        "accessToken",
        "accessCode",
        "username",
        "landSavePath",
        "currencySavePath",
        "townFile",
        "currencyFile",
    ] {
        assert!(repaired.contains(piece), "{piece} v {repaired}");
    }
    assert!(!body.to_string().contains("example.test"), "{body}");

    let user = fx.state.db.user_by_mayhem_id("777").unwrap().unwrap();
    let token = user.user_access_token.clone().unwrap();
    assert!(!token.is_empty());
    assert!(user.user_access_code.is_some());
    assert_eq!(user.user_name.as_deref(), Some("player_777"));

    // Druhá oprava nic nepřepíše (token zůstává).
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/users/repair",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": "777" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["repaired"].as_array().unwrap().len(), 0, "{body}");
    let user = fx.state.db.user_by_mayhem_id("777").unwrap().unwrap();
    assert_eq!(user.user_access_token.as_deref(), Some(token.as_str()));

    // Neplatné město oprava nahlásí, ale nepřepíše.
    let land_path = PathBuf::from(user.land_save_path.clone().unwrap());
    std::fs::write(&land_path, b"rozbite-mesto").unwrap();
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/users/repair",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": "777" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["issues"].to_string().contains("townInvalid"), "{body}");
    assert_eq!(std::fs::read(&land_path).unwrap(), b"rozbite-mesto");

    let audit = fx.state.db.list_audit_log(10).unwrap();
    assert!(audit.iter().any(|e| e.action == "account_repair"));
    assert!(audit.iter().all(|e| !e.detail.contains(&token)));
}

#[tokio::test]
async fn public_rate_limits() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.rate_limit_public_registration_per_hour = 2;
        config.rate_limit_public_upload_per_hour = 1;
        config.rate_limit_public_per_minute = 3;
    });
    // Registrace: 2 projdou, třetí z téže IP je 429.
    for index in 0..2 {
        let (status, _) = post_json(
            &fx.app,
            "/public/api/register",
            &[],
            json!({
                "email": format!("hrac{index}@example.test"),
                "username": format!("hrac_{index}"),
                "acceptTerms": true,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
    }
    let (status, _, headers) = call(
        &fx.app,
        "POST",
        "/public/api/register",
        &[("content-type", "application/json")],
        serde_json::to_vec(&json!({
            "email": "treti@example.test",
            "username": "treti_hrac",
        }))
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.iter().any(|(name, _)| name == "retry-after"));

    // Upload: první projde, druhý je 429.
    let user = fx
        .state
        .db
        .user_by_email("hrac0@example.test")
        .unwrap()
        .unwrap();
    let cookie = format!(
        "userToken={}",
        user.user_access_token.clone().unwrap_or_default()
    );
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(2)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(3)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // Čtení: limit 3/min.
    for _ in 0..3 {
        let (status, _, _) = call(&fx.app, "GET", "/public/api/status", &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _, _) = call(&fx.app, "GET", "/public/api/status", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn registration_closed_when_disabled() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_registration_enabled = false;
        config.public_town_upload_enabled = false;
    });
    let (status, _) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "a@b.test" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/status", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["registrationEnabled"], false);
    assert_eq!(body["townUploadEnabled"], false);
}

fn multipart_avatar(bytes: &[u8]) -> (String, Vec<u8>) {
    let boundary = "gsr-public-avatar-boundary";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"avatar\"; \
             filename=\"avatar.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

async fn upload_avatar(
    fx: &Fixture,
    cookie: &str,
    bytes: &[u8],
) -> (StatusCode, String, Vec<(String, String)>) {
    let (content_type, body) = multipart_avatar(bytes);
    let (status, bytes, headers) = call(
        &fx.app,
        "POST",
        "/userdash/api/uploadAvatar",
        &[("content-type", &content_type), ("cookie", cookie)],
        body,
    )
    .await;
    (
        status,
        String::from_utf8_lossy(&bytes).into_owned(),
        headers,
    )
}

#[tokio::test]
async fn tos_acceptance_required_and_version_change_reprompts() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_tos_version = "2".to_owned();
        config.public_tos_text = "Pravidla verze 2.".to_owned();
    });
    // Bez přijetí registrace nejde; špatná verze taky ne.
    for payload in [
        json!({ "email": "bart@example.test", "username": "bart_simpson" }),
        json!({ "email": "bart@example.test", "username": "bart_simpson",
                "acceptTerms": true, "tosVersion": "1" }),
        json!({ "email": "bart@example.test", "username": "bart_simpson",
                "acceptTerms": false, "tosVersion": "2" }),
    ] {
        let (status, body) = post_json(&fx.app, "/public/api/register", &[], payload).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "tos_required");
        assert_eq!(body["tosVersion"], "2");
    }
    // Podmínky jdou přečíst veřejně, bez citlivých dat.
    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/terms", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let terms: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(terms["required"], true);
    assert_eq!(terms["version"], "2");
    assert_eq!(terms["text"], "Pravidla verze 2.");
    assert_eq!(terms["accepted"], Value::Null);
    // Stránka /public ukazuje podmínky i checkbox.
    let (status, bytes, _) = call(&fx.app, "GET", "/public", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("Podmínky použití (verze 2)"), "{html}");
    assert!(html.contains("acceptTerms"), "{html}");
    assert!(html.contains("terms-accept"), "{html}");

    // S přijetím aktuální verze registrace projde
    // a přijetí (verze + čas) se uloží a audituje.
    let (status, _) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "bart@example.test", "username": "bart_simpson",
                "acceptTerms": true, "tosVersion": "2" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let user = fx
        .state
        .db
        .user_by_email("bart@example.test")
        .unwrap()
        .unwrap();
    let mayhem_id = user.mayhem_id.clone().unwrap();
    let cookie = format!(
        "userToken={}",
        user.user_access_token.clone().unwrap_or_default()
    );
    let access = fx.state.db.player_access(&mayhem_id).unwrap();
    assert_eq!(access.tos_version.as_deref(), Some("2"));
    assert!(access.tos_accepted_at.is_some());
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "tos_accept" && e.detail.contains("version=2")),
        "{audit:?}"
    );
    assert!(audit.iter().all(|e| !e.detail.contains("example.test")));

    // Terms API s cookie hlásí přijetí.
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        "/public/api/terms",
        &[("cookie", &cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let terms: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(terms["accepted"], true);
    assert!(terms["acceptedAt"].is_number());

    // Existující hráč bez přijetí (stará verze v DB):
    // upload města i přihlášení do hry TOS brána zastaví.
    fx.state
        .db
        .record_tos_acceptance(&mayhem_id, "1", 1_700_000_000)
        .unwrap();
    let (status, body) = upload_town(&fx, &cookie, &town_bytes(2)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "tos_required");
    let code = user.user_access_code.clone().unwrap_or_default();
    let (status, bytes, _) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        String::from_utf8_lossy(&bytes).contains("Terms of service"),
        "{}",
        String::from_utf8_lossy(&bytes)
    );

    // Přijetí staré verze neprojde, aktuální ano; pak
    // upload i connect fungují.
    let (status, body) = post_json(
        &fx.app,
        "/public/api/terms/accept",
        &[("cookie", &cookie)],
        json!({ "tosVersion": "1" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, body) = post_json(
        &fx.app,
        "/public/api/terms/accept",
        &[("cookie", &cookie)],
        json!({ "tosVersion": "2" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["accepted"], true);
    let (status, _) = upload_town(&fx, &cookie, &town_bytes(2)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Bez přihlášení přijetí nejde.
    let (status, _) = post_json(
        &fx.app,
        "/public/api/terms/accept",
        &[],
        json!({ "tosVersion": "2" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tos_disabled_with_empty_version_and_userdash_signup_gate() {
    // Prázdná verze = TOS se nevynucuje.
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_tos_version = String::new();
    });
    let (status, _) = post_json(
        &fx.app,
        "/public/api/register",
        &[],
        json!({ "email": "milhouse@example.test", "username": "milhouse" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/terms", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let terms: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(terms["required"], false);

    // Userdash signup TOS v veřejném režimu neobejde.
    let fx = public_fixture();
    let (status, _) = post_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({ "email": "nelson@example.test" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = post_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({ "email": "nelson@example.test", "acceptTerms": true, "tosVersion": crate::legal::TERMS_VERSION }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let user = fx
        .state
        .db
        .user_by_email("nelson@example.test")
        .unwrap()
        .unwrap();
    let access = fx
        .state
        .db
        .player_access(user.mayhem_id.as_deref().unwrap())
        .unwrap();
    assert_eq!(
        access.tos_version.as_deref(),
        Some(crate::legal::TERMS_VERSION)
    );
}

#[tokio::test]
async fn avatar_cooldown_and_moderation_queue() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_avatar_cooldown_secs = 3600;
    });
    let (mayhem_id, cookie) = register_player(&fx, "apu@example.test", "apu").await;
    let png = crate::avatar::default_avatar_png(Some("Apu"), 64);

    // Nedekódovatelný obrázek ve veřejném režimu neprojde.
    let (status, _, _) = upload_avatar(&fx, &cookie, b"\x89PNG\r\n\x1a\nfake").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // První upload jde do fronty moderace, neservíruje se.
    let (status, text, _) = upload_avatar(&fx, &cookie, &png).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("waiting for moderator approval"), "{text}");
    assert!(crate::avatar::has_pending_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    assert!(!crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    let access = fx.state.db.player_access(&mayhem_id).unwrap();
    assert_eq!(access.avatar_status, "pending");
    assert!(access.avatar_updated_at.is_some());

    // Cooldown: další změna hned je 429 + Retry-After.
    let (status, _, headers) = upload_avatar(&fx, &cookie, &png).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.iter().any(|(name, _)| name == "retry-after"));

    // Fronta a náhled jen pro staff, bez e-mailu.
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/avatars/moderation",
        &[],
        json!({ "mayhemId": mayhem_id, "action": "approve" }),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        "/dashboard/api/avatars/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let queue: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(queue["pending"][0]["username"], "apu");
    assert!(!queue.to_string().contains("example.test"), "{queue}");
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/avatars/pending?mayhemId={mayhem_id}"),
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Schválení: avatar platí, audit má pending i approved.
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/avatars/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "action": "approve" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["avatarStatus"], "approved");
    assert!(crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    assert!(!crate::avatar::has_pending_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    let audit = fx.state.db.list_audit_log(20).unwrap();
    for action in ["avatar_upload_pending", "avatar_upload_approved"] {
        assert!(audit.iter().any(|e| e.action == action), "{action}");
    }

    // Zamítnutí dalšího avataru (po cooldownu v DB posuneme
    // čas zpět): výchozí avatar, content violation audit.
    fx.state
        .db
        .set_avatar_upload(&mayhem_id, "approved", 1_600_000_000)
        .unwrap();
    let (status, _, _) = upload_avatar(&fx, &cookie, &png).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post_json(
        &fx.app,
        "/dashboard/api/avatars/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "action": "reject",
                "reason": "content_violation" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["avatarStatus"], "rejected");
    assert!(!crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    assert!(!crate::avatar::has_pending_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(
        audit.iter().any(|e| e.action == "avatar_content_violation"),
        "{audit:?}"
    );

    // Neplatná akce a chybějící pending.
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/avatars/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "action": "smazat" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = post_json(
        &fx.app,
        "/dashboard/api/avatars/moderation",
        &[("x-admin-key", ADMIN_KEY)],
        json!({ "mayhemId": mayhem_id, "action": "approve" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn avatar_immediate_outside_public_mode_and_when_moderation_off() {
    // Mimo veřejný režim: okamžité schválení, bez cooldownu.
    let fx = fixture(|_| {});
    let (status, _) = post_json(
        &fx.app,
        "/userdash/api/signup",
        &[],
        json!({ "email": "krusty@example.test" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let user = fx
        .state
        .db
        .user_by_email("krusty@example.test")
        .unwrap()
        .unwrap();
    let mayhem_id = user.mayhem_id.clone().unwrap();
    let cookie = format!(
        "userToken={}",
        user.user_access_token.clone().unwrap_or_default()
    );
    let png = crate::avatar::default_avatar_png(Some("Krusty"), 64);
    for _ in 0..2 {
        let (status, text, _) = upload_avatar(&fx, &cookie, &png).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(text, "Avatar uploaded");
    }
    assert!(crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    let audit = fx.state.db.list_audit_log(10).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "avatar_upload_approved" && e.detail.contains("mode=immediate"))
    );

    // Veřejný režim bez moderace: taky hned, ale cooldown platí.
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_avatar_moderation_enabled = false;
        config.public_avatar_cooldown_secs = 3600;
    });
    let (mayhem_id, cookie) = register_player(&fx, "moe@example.test", "moe").await;
    let (status, text, _) = upload_avatar(&fx, &cookie, &png).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(text, "Avatar uploaded");
    assert!(crate::avatar::has_avatar(
        &fx.state.config.data_directory,
        &mayhem_id
    ));
    let (status, _, _) = upload_avatar(&fx, &cookie, &png).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn latest_logins_and_users_ui_buttons() {
    let fx = public_fixture();
    let (mayhem_id, cookie) = register_player(&fx, "ralph@example.test", "ralph").await;
    let _ = cookie;
    fx.state
        .db
        .insert_player_login(
            &mayhem_id,
            Some(1001),
            Some("ralph"),
            "203.0.113.7",
            "connect_token",
            "ok",
            1_700_000_000,
        )
        .unwrap();
    // Latest logins: staff ano, bez e-mailů/tokenů.
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        "/dashboard/api/logins?limit=20",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["data"][0]["userName"], "ralph");
    assert_eq!(body["data"][0]["result"], "ok");
    let text = body.to_string();
    assert!(!text.contains("example.test"), "{text}");
    assert!(!text.contains("access_token"), "{text}");
    assert!(!text.contains("UserAccessToken"), "{text}");
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/dashboard/api/logins?limit=20",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Users stránka má tlačítka moderace, opravy účtu,
    // moderace avatarů a přehled posledních přihlášení.
    let (status, bytes, _) = call(
        &fx.app,
        "GET",
        "/dashboard/users",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    // x-admin-key stránku neotevře (jen session); API výše
    // je zdroj pravdy, HTML ověříme přes šablonu níže.
    let _ = (status, bytes);
    let template = include_str!("../../templates/dashboard/users.html");
    for needle in [
        "/dashboard/api/users/moderation",
        "/dashboard/api/users/repair",
        "/dashboard/api/avatars/moderation",
        "/dashboard/api/avatars/pending",
        "/dashboard/api/logins?limit=20",
        "moderateUser",
        "repairUser",
        "moderateAvatar",
    ] {
        assert!(template.contains(needle), "{needle}");
    }
}

#[tokio::test]
async fn terms_without_public_mode_are_not_required() {
    // Signup stránka user dashboardu se na podmínky ptá vždy;
    // vypnutý veřejný režim vrací required=false, ne 404.
    let fx = fixture(|_| {});
    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/terms", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let terms: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(terms["required"], false);
    assert_eq!(terms["version"], Value::Null);
}

#[tokio::test]
async fn legal_documents_are_served_in_czech_and_english() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_operator_name = "Example Operator".to_owned();
        config.public_operator_contact = "operator@example.test".to_owned();
        config.public_operator_jurisdiction = "Czechia".to_owned();
    });
    for (path, needles) in [
        (
            "/public/terms",
            &[
                "Podmínky používání Project Eden",
                "neoficiální fanouškovský projekt",
                "Example Operator",
                "operator@example.test",
            ][..],
        ),
        (
            "/public/terms?lang=en",
            &[
                "Project Eden Terms of Use",
                "unofficial fan project",
                "must not claim or",
            ][..],
        ),
        (
            "/public/privacy",
            &["Zásady soukromí Project Eden", "GDPR", "72 hodin"][..],
        ),
        (
            "/public/privacy?lang=en",
            &["Project Eden Privacy Policy", "GDPR", "72 hours"][..],
        ),
    ] {
        let (status, bytes, headers) = call(&fx.app, "GET", path, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let html = String::from_utf8(bytes).unwrap();
        for needle in needles {
            assert!(html.contains(needle), "{path}: {needle}\n{html}");
        }
        assert!(!html.contains("{{"), "{path}: {html}");
        assert!(
            headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-security-policy")),
            "{path}: chybí CSP"
        );
    }
    let (status, bytes, _) = call(&fx.app, "GET", "/public/api/terms", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let terms: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(terms["version"], crate::legal::TERMS_VERSION);
    assert_eq!(terms["privacyVersion"], crate::legal::PRIVACY_VERSION);
    assert_eq!(terms["termsUrl"], "/public/terms");
    assert_eq!(terms["privacyUrl"], "/public/privacy");
    assert_eq!(terms["operatorName"], "Example Operator");
    let (status, bytes, _) = call(&fx.app, "GET", "/public", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("/public/terms"), "{html}");
    assert!(html.contains("/public/privacy"), "{html}");
}
