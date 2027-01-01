//! Testy více účtů dashboardu s rolemi (admin/moderator),
//! pozvánek a oprávnění moderátora.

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
const ADMIN_PASSWORD: &str = "admin-heslo-123";
const MOD_EMAIL: &str = "mod@example.com";
const MOD_PASSWORD: &str = "mod-heslo-12345";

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
    let dir = std::env::temp_dir().join(format!("gsr-roles-{}", uuid::Uuid::new_v4()));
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

async fn login(app: &AppService, email: &str, password: &str) -> TestResponse {
    call_json(
        app,
        "POST",
        "/dashboard/login",
        &[],
        json!({"email": email, "password": password}),
    )
    .await
}

/// Pozve účet a vrátí token z jednorázového odkazu.
async fn invite(app: &AppService, admin_cookie: &str, email: &str, role: &str) -> String {
    let response = call_json(
        app,
        "POST",
        "/dashboard/api/security/accounts/invite",
        &[("cookie", admin_cookie)],
        json!({"email": email, "role": role}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let path = response.json()["invite_path"].as_str().unwrap().to_owned();
    path.split("token=").nth(1).unwrap().to_owned()
}

async fn accept_invite(app: &AppService, token: &str, password: &str) -> TestResponse {
    call_json(
        app,
        "POST",
        "/dashboard/invite/accept",
        &[],
        json!({
            "token": token,
            "password": password,
            "password_confirm": password
        }),
    )
    .await
}

fn current_totp_code(secret_base32: &str) -> String {
    let secret = totp_rs::Secret::try_from_base32(secret_base32).unwrap();
    totp_rs::Builder::new()
        .with_algorithm(totp_rs::Algorithm::SHA1)
        .with_digits(6)
        .with_skew(1)
        .with_step_duration(30)
        .with_secret(secret)
        .build()
        .unwrap()
        .generate_current()
        .to_string()
}

#[tokio::test]
async fn moderator_invite_permissions_and_audit_role() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let admin_auth = [("cookie", admin.as_str())];

    // Setup podruhé nejde, ani pro další účet.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/setup",
        &[],
        json!({"email": MOD_EMAIL, "password": MOD_PASSWORD, "password_confirm": MOD_PASSWORD}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    // Pozvánka moderátora; před přijetím se přihlásit nejde.
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/accounts",
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let accounts = response.json()["data"].as_array().unwrap().clone();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["email"], ADMIN_EMAIL);
    assert_eq!(accounts[0]["role"], "admin");
    assert_eq!(accounts[1]["email"], MOD_EMAIL);
    assert_eq!(accounts[1]["role"], "moderator");
    assert_eq!(accounts[1]["invite_pending"], true);
    assert!(
        !response.text().contains(&token),
        "token nesmí být v seznamu"
    );
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Špatný token neprojde, správný ano a podruhé už ne.
    let response = accept_invite(&fx.app, "spatny-token", MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let moderator = response.cookie_pair();
    let response = accept_invite(&fx.app, &token, "jine-heslo-12345").await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Aktivní účet nejde znovu pozvat (heslo by se přepsalo).
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/invite",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "admin"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CONFLICT);

    let mod_auth = [("cookie", moderator.as_str())];

    // Moderátor čte a vidí vlastní roli.
    for uri in ["/dashboard", "/dashboard/users", "/dashboard/audit"] {
        let response = call(&fx.app, "GET", uri, &mod_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
    }
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["email"], MOD_EMAIL);
    assert_eq!(response.json()["role"], "moderator");

    // Jen pro admina: stránky i API vrací moderátorovi 403.
    for uri in ["/dashboard/config", "/dashboard/bulk"] {
        let response = call(&fx.app, "GET", uri, &mod_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{uri}");
    }
    for (method, uri, body) in [
        ("GET", "/dashboard/api/config/get", json!({})),
        ("POST", "/dashboard/api/config/update", json!({})),
        ("POST", "/dashboard/api/config/restart", json!({})),
        (
            "POST",
            "/dashboard/api/backups/restore",
            json!({"backupName": "x"}),
        ),
        (
            "POST",
            "/dashboard/api/backups/delete",
            json!({"backupName": "x"}),
        ),
        (
            "POST",
            "/dashboard/api/users/delete",
            json!({"mayhemId": "111"}),
        ),
        (
            "POST",
            "/dashboard/api/users/update",
            json!({"mayhemId": "111", "field": "UserName", "newValue": "X"}),
        ),
        (
            "POST",
            "/dashboard/api/savefiles/delete",
            json!({"mayhemId": "111"}),
        ),
        (
            "POST",
            "/dashboard/api/savefiles/town-history/restore",
            json!({"mayhemId": "111", "versionId": "bak-1", "confirmOnline": true}),
        ),
        ("POST", "/dashboard/api/logs/clear", json!({})),
        (
            "POST",
            "/dashboard/api/bulk/donuts",
            json!({"action": "add", "amount": 1, "scope": "all", "confirm": true}),
        ),
        ("POST", "/dashboard/api/general/start", json!({})),
        ("POST", "/dashboard/api/general/stop", json!({})),
        ("POST", "/dashboard/api/update/check", json!({})),
        ("POST", "/dashboard/api/update/apply", json!({})),
        ("GET", "/dashboard/api/security/accounts", json!({})),
        (
            "POST",
            "/dashboard/api/security/accounts/invite",
            json!({"email": "x@example.com", "role": "moderator"}),
        ),
        (
            "POST",
            "/dashboard/api/security/accounts/role",
            json!({"email": MOD_EMAIL, "role": "admin"}),
        ),
        (
            "POST",
            "/dashboard/api/security/accounts/delete",
            json!({"email": ADMIN_EMAIL}),
        ),
        (
            "POST",
            "/dashboard/api/event/schedules/delete",
            json!({"id": 1}),
        ),
    ] {
        let response = call_json(&fx.app, method, uri, &mod_auth, body).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
    // Nepřihlášený dostává dál 401, ne 403.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Bezpečné akce moderátor smí: ban/unban, whitelist,
    // event, vytvoření zálohy, čtení uživatelů.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/ban",
        &mod_auth,
        json!({"mayhemId": "111", "banned": true, "reason": "test"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/ban",
        &mod_auth,
        json!({"mayhemId": "111", "banned": false, "reason": ""}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/whitelist",
        &mod_auth,
        json!({"mayhemId": "111", "whitelisted": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/event/set",
        &mod_auth,
        json!({"timestamp": 0}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/create",
        &mod_auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Přehled verzí města moderátor číst smí (jako
    // analyzátor a editory), obnovu ne (403 výše).
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-history?mayhemId=111",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["success"], true);

    // Audit nese aktéra i roli.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    let ban = audit.iter().find(|e| e.action == "user_ban").unwrap();
    assert_eq!(ban.actor, MOD_EMAIL);
    assert_eq!(ban.role, "moderator");
    let invite_entry = audit
        .iter()
        .find(|e| e.action == "admin_account_invite")
        .unwrap();
    assert_eq!(invite_entry.actor, ADMIN_EMAIL);
    assert_eq!(invite_entry.role, "admin");
    assert!(!invite_entry.detail.contains(&token));
    let accepted = audit
        .iter()
        .find(|e| e.action == "admin_invite_accepted")
        .unwrap();
    assert_eq!(accepted.actor, MOD_EMAIL);
    assert_eq!(accepted.role, "moderator");

    // x-admin-key je plný admin i vedle moderátorské session.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &[("cookie", moderator.as_str()), ("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/accounts",
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
}

#[tokio::test]
async fn moderator_own_password_and_2fa_per_account() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    let moderator = response.cookie_pair();
    let mod_auth = [("cookie", moderator.as_str())];
    let admin_auth = [("cookie", admin.as_str())];

    // Moderátor si zapne vlastní 2FA; admina se to nedotkne.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/enable",
        &mod_auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let secret = response.json()["secret"].as_str().unwrap().to_owned();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/confirm",
        &mod_auth,
        json!({"code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(
        response.json()["recovery_codes"].as_array().unwrap().len(),
        8
    );

    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &admin_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["totp_enabled"], false);
    assert_eq!(response.json()["role"], "admin");

    // Přihlášení moderátora vyžaduje druhý krok, admina ne.
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.json()["totp_required"], true);
    let pending = response
        .headers
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = login(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(response.json()["totp_required"], false);

    // Změna vlastního hesla moderátora admina neovlivní.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &mod_auth,
        json!({
            "current_password": MOD_PASSWORD,
            "new_password": "nove-mod-heslo-1"
        }),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = login(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK);
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn role_change_delete_and_last_admin_guards() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let admin_auth = [("cookie", admin.as_str())];
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    let moderator = response.cookie_pair();
    let mod_auth = [("cookie", moderator.as_str())];

    // Vlastní roli/účet si admin nezmění; posledního admina
    // nelze degradovat ani přes jiného (zatím jediného) admina.
    for (uri, body) in [
        (
            "/dashboard/api/security/accounts/role",
            json!({"email": ADMIN_EMAIL, "role": "moderator"}),
        ),
        (
            "/dashboard/api/security/accounts/delete",
            json!({"email": ADMIN_EMAIL}),
        ),
        (
            "/dashboard/api/security/accounts/role",
            json!({"email": "neexistuje@example.com", "role": "admin"}),
        ),
    ] {
        let response = call_json(&fx.app, "POST", uri, &admin_auth, body).await;
        assert!(
            matches!(
                response.status,
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::CONFLICT
            ),
            "{uri}: {}",
            response.status
        );
    }

    // Povýšení moderátora platí okamžitě i pro jeho session.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "admin"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Degradace zpět taky hned; pak odebrání účtu session zruší.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": MOD_EMAIL, "role": "moderator"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/config/get",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/delete",
        &admin_auth,
        json!({"email": MOD_EMAIL}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Audit změn účtů s aktérem a rolí.
    let audit = fx.state.db.list_audit_log(100).unwrap();
    for action in ["admin_account_role", "admin_account_delete"] {
        let entry = audit.iter().find(|e| e.action == action).unwrap();
        assert_eq!(entry.actor, ADMIN_EMAIL, "{action}");
        assert_eq!(entry.role, "admin", "{action}");
        assert!(entry.detail.contains(MOD_EMAIL), "{action}");
    }
}

#[tokio::test]
async fn moderator_can_use_currency_editor_like_set_donuts() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    let response = accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let moderator = response.cookie_pair();
    let mod_auth = [("cookie", moderator.as_str())];

    // Editor měn má stejná práva jako dosavadní setDonuts:
    // moderátor smí číst i upravovat.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/currencies?mayhemId=111",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/currencies/update",
        &mod_auth,
        json!({"mayhemId": "111", "currency": "donuts", "operation": "set", "amount": 777}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["donuts"], 777);

    let entries = fx.state.db.list_audit_log(10).unwrap();
    let entry = entries
        .iter()
        .find(|e| e.action == "currency_update")
        .expect("audit záznam editoru měn");
    assert_eq!(entry.role, "moderator");
    assert_eq!(entry.actor, MOD_EMAIL);

    // Editor inventáře/questů má stejná práva jako editor
    // měn: moderátor smí číst i upravovat, audit nese roli.
    use prost::Message;
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    let town = crate::proto::data::LandMessage {
        id: Some("111".to_owned()),
        inventory_item_data: vec![crate::proto::data::land_message::InventoryItemData {
            header: Some(crate::proto::data::land_message::EntityHeader { id: Some(50) }),
            item_type: Some(crate::town_editor::ITEM_TYPE_BUILDING),
            item_id: Some(1),
            count: Some(2),
            ..Default::default()
        }],
        ..Default::default()
    }
    .encode_to_vec();
    std::fs::write(&land_path, town).unwrap();
    fx.state.town_cache.invalidate("111");
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-editor?mayhemId=111",
        &mod_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["inventory"][0]["count"], 2);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-editor/update",
        &mod_auth,
        json!({"mayhemId": "111", "section": "inventory", "kind": "building",
               "id": 1, "operation": "add", "amount": 1}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["inventory"][0]["count"], 3);
    let entries = fx.state.db.list_audit_log(10).unwrap();
    let entry = entries
        .iter()
        .find(|e| e.action == "town_editor_update")
        .expect("audit záznam editoru města");
    assert_eq!(entry.role, "moderator");
    assert_eq!(entry.actor, MOD_EMAIL);
}

#[tokio::test]
async fn client_disconnects_permissions_recording_and_redaction() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let token = invite(&fx.app, &admin, MOD_EMAIL, "moderator").await;
    accept_invite(&fx.app, &token, MOD_PASSWORD).await;
    let moderator = login(&fx.app, MOD_EMAIL, MOD_PASSWORD).await.cookie_pair();

    // Herní požadavek se zaznamená (jen otisk tokenu,
    // verze z User-Agentu), dashboard požadavek ne.
    let response = call(
        &fx.app,
        "GET",
        "/mh/games/lobby/time",
        &[
            ("nucleus_token", "secret-player-token"),
            ("user-agent", "TSTO/4.69.5 (Android)"),
        ],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Ukončená session s opakovanými 404 (starý čas, aby
    // ji snapshot finalizoval jako odpojení).
    let now = crate::routes::common::now_secs();
    for i in 0..3 {
        fx.state.client_disconnects.record(
            Some(&crate::client_disconnect::hash_key("another-secret-token")),
            Some(&crate::client_disconnect::hash_key("192.0.2.1")),
            Some("4.69.5".to_owned()),
            "GET",
            "/mh/neexistuje".to_owned(),
            "other",
            404,
            now - 1_000 + i,
        );
    }

    // Bez přihlášení 401, moderátor čte (API i stránku).
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/client-disconnects",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/client-disconnects",
        &[("cookie", moderator.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let body = response.json();
    assert_eq!(body["data"]["activeSessions"], 1, "{body}");
    assert_eq!(body["data"]["summary"]["totalRecords"], 1, "{body}");
    assert_eq!(
        body["data"]["records"][0]["patterns"][0], "repeated_404",
        "{body}"
    );
    assert_eq!(body["data"]["records"][0]["clientVersion"], "4.69.5");
    // Žádný token, IP ani e-mail v odpovědi.
    let text = response.text();
    assert!(!text.contains("secret-player-token"), "{text}");
    assert!(!text.contains("another-secret-token"), "{text}");
    assert!(!text.contains("192.0.2.1"), "{text}");
    assert!(!text.contains('@'), "{text}");

    let moderator_en = format!("{}; dash_lang=en", moderator);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/client-crashes",
        &[("cookie", moderator_en.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(
        response.text().contains("Client disconnects"),
        "{}",
        response.text()
    );

    // Mazání záznamů smí jen plný admin a jde do auditu.
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/client-disconnects/clear",
        &[("cookie", moderator.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    let response = call(
        &fx.app,
        "POST",
        "/dashboard/api/client-disconnects/clear",
        &[("cookie", admin.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["data"]["cleared"], 1);
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(
        audit.iter().any(|e| e.action == "client_disconnects_clear"),
        "{audit:?}"
    );
}

const TOWN_EMAIL: &str = "town@example.com";
const TOWN_PASSWORD: &str = "town-heslo-12345";

#[tokio::test]
async fn town_operator_only_towns_and_own_account() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    let admin_auth = [("cookie", admin.as_str())];

    // Pozvánka s rolí town_operator a přijetí.
    let token = invite(&fx.app, &admin, TOWN_EMAIL, "town_operator").await;
    let response = accept_invite(&fx.app, &token, TOWN_PASSWORD).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let town = response.cookie_pair();
    let town_auth = [("cookie", town.as_str())];

    // Vlastní účet vidí, role je town_operator.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &town_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["role"], "town_operator");

    // Stránky: města a vlastní účet ano, ostatní 403,
    // root přesměruje na města.
    for uri in [
        "/dashboard/savefiles",
        "/dashboard/townviewer",
        "/dashboard/security",
    ] {
        let response = call(&fx.app, "GET", uri, &town_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{uri}");
    }
    for uri in [
        "/dashboard/users",
        "/dashboard/players",
        "/dashboard/config",
        "/dashboard/database",
        "/dashboard/audit",
        "/dashboard/logins",
        "/dashboard/stats",
        "/dashboard/logs",
        "/dashboard/backups",
        "/dashboard/event",
    ] {
        let response = call(&fx.app, "GET", uri, &town_auth, Body::empty()).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{uri}");
    }
    let response = call(&fx.app, "GET", "/dashboard", &town_auth, Body::empty()).await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    assert_eq!(
        response
            .headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok()),
        Some("/dashboard/savefiles")
    );

    // Výpis měst bez e-mailů a donutů; hledání podle
    // e-mailu nic nenajde (žádné orákulum).
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/get",
        &town_auth,
        json!({"page": 1, "pageSize": 10, "query": ""}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let data = response.json()["data"].clone();
    assert_eq!(data[0]["UserName"], "Homer");
    assert_eq!(data[0]["MayhemId"], "111");
    assert_eq!(data[0]["UserEmail"], Value::Null);
    assert_eq!(data[0]["DonutCount"], Value::Null);
    assert!(!response.text().contains("example.test"));
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/get",
        &town_auth,
        json!({"page": 1, "pageSize": 10, "query": "homer@example"}),
    )
    .await;
    assert_eq!(response.json()["data"].as_array().unwrap().len(), 0);

    // Městské endpointy smí (analýza, historie, editor,
    // export), i když město chybí (404/JSON stav, ne 401/403).
    for uri in [
        "/dashboard/api/savefiles/town-analysis?mayhemId=111",
        "/dashboard/api/savefiles/town-history?mayhemId=111",
        "/dashboard/api/savefiles/town-editor?mayhemId=111",
        "/dashboard/api/savefiles/town-layout?mayhemId=111",
    ] {
        let response = call(&fx.app, "GET", uri, &town_auth, Body::empty()).await;
        assert_ne!(response.status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_ne!(response.status, StatusCode::FORBIDDEN, "{uri}");
    }

    // Účty, tokeny, SQL, konfigurace, moderace, logins,
    // audit, měny, mazání města: vše zakázané.
    for (method, uri, body) in [
        ("POST", "/dashboard/api/users/get", json!({"page": 1})),
        (
            "POST",
            "/dashboard/api/users/ban",
            json!({"mayhemId": "111", "banned": true, "reason": "x"}),
        ),
        (
            "POST",
            "/dashboard/api/users/whitelist",
            json!({"mayhemId": "111", "whitelisted": true}),
        ),
        (
            "POST",
            "/dashboard/api/users/moderation",
            json!({"mayhemId": "111", "status": "blocked"}),
        ),
        ("GET", "/dashboard/api/users/moderation", json!({})),
        (
            "POST",
            "/dashboard/api/users/repair",
            json!({"mayhemId": "111"}),
        ),
        (
            "POST",
            "/dashboard/api/users/rotate-token",
            json!({"mayhemId": "111"}),
        ),
        ("GET", "/dashboard/api/avatars/moderation", json!({})),
        ("GET", "/dashboard/api/logins", json!({})),
        ("GET", "/dashboard/api/audit", json!({})),
        ("GET", "/dashboard/api/config/get", json!({})),
        ("POST", "/dashboard/api/config/update", json!({})),
        ("GET", "/dashboard/api/database/overview", json!({})),
        (
            "POST",
            "/dashboard/api/database/query",
            json!({"sql": "SELECT 1"}),
        ),
        ("GET", "/dashboard/api/security/accounts", json!({})),
        (
            "GET",
            "/dashboard/api/savefiles/currencies?mayhemId=111",
            json!({}),
        ),
        (
            "POST",
            "/dashboard/api/savefiles/setDonuts",
            json!({"mayhemId": "111", "donuts": 5}),
        ),
        (
            "POST",
            "/dashboard/api/savefiles/delete?mayhemId=111",
            json!({}),
        ),
        ("GET", "/dashboard/api/players/current", json!({})),
        ("GET", "/dashboard/api/logs", json!({})),
        ("GET", "/dashboard/api/backups/list", json!({})),
        ("POST", "/dashboard/api/general/stop", json!({})),
        (
            "POST",
            "/dashboard/api/bulk/donuts",
            json!({"confirm": true}),
        ),
    ] {
        let response = call_json(&fx.app, method, uri, &town_auth, body).await;
        assert!(
            matches!(
                response.status,
                StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
            ),
            "{method} {uri} -> {}",
            response.status
        );
    }

    // Změna role adminem na moderátora a zpět funguje,
    // neplatná role ne.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": TOWN_EMAIL, "role": "superuser"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": TOWN_EMAIL, "role": "moderator"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/status",
        &town_auth,
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["role"], "moderator");
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/accounts/role",
        &admin_auth,
        json!({"email": TOWN_EMAIL, "role": "town_operator"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Audit záznamy town operatora nesou jeho roli:
    // import města (prázdný multipart selže dřív, proto
    // ověříme roli přes změnu hesla vlastního účtu).
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &town_auth,
        json!({"current_password": TOWN_PASSWORD, "new_password": "nove-heslo-12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(
        audit.iter().any(|e| e.actor == TOWN_EMAIL
            && e.role == "town_operator"
            && e.action == "admin_password_change"),
        "{audit:?}"
    );
}
