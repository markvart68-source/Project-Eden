//! Integrační testy dávek auth: důvěryhodná zařízení
//! admin 2FA (opt-in po TOTP, revokace, expirace,
//! zneplatnění při změně hesla/2FA), session-conflict
//! model hráčů (evidence zařízení jen otiskem, konflikt
//! při souběžném přihlášení, odhlášení ostatních),
//! oprávnění rolí a neimplementovaný refresh grant.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::{Database, UserRecord};
use crate::session::SessionManager;

const ADMIN_KEY: &str = "test-admin-key";
const ADMIN_EMAIL: &str = "admin@example.com";
const ADMIN_PASSWORD: &str = "admin-heslo-123";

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

fn fixture_with(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-auth-devices-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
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

fn fixture() -> Fixture {
    fixture_with(|_| {})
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
    /// Hodnota cookie `name=value` z libovolné Set-Cookie.
    fn cookie_pair(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(&format!("{name}=")))
            .map(|value| value.split(';').next().unwrap_or_default().to_owned())
    }
    fn set_cookie(&self, name: &str) -> Option<String> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(&format!("{name}=")))
            .map(str::to_owned)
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

fn sig(payload: &str) -> String {
    format!("{}.podpis", URL_SAFE_NO_PAD.encode(payload))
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
    response.cookie_pair("adminSession").unwrap()
}

/// Zapne 2FA přihlášenému účtu; vrací (secret, záložní kódy).
async fn enable_2fa(app: &AppService, session: &str) -> (String, Vec<String>) {
    let auth = [("cookie", session)];
    let response = call_json(
        app,
        "POST",
        "/dashboard/api/security/totp/enable",
        &auth,
        json!({}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let secret = response.json()["secret"].as_str().unwrap().to_owned();
    let response = call_json(
        app,
        "POST",
        "/dashboard/api/security/totp/confirm",
        &auth,
        json!({"code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let codes = response.json()["recovery_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|code| code.as_str().unwrap().to_owned())
        .collect();
    (secret, codes)
}

async fn login_step1(
    app: &AppService,
    email: &str,
    password: &str,
    cookie: Option<&str>,
) -> TestResponse {
    let headers: Vec<(&str, &str)> = cookie.map(|c| vec![("cookie", c)]).unwrap_or_default();
    call_json(
        app,
        "POST",
        "/dashboard/login",
        &headers,
        json!({"email": email, "password": password}),
    )
    .await
}

/// Plné přihlášení s TOTP; vrací odpověď druhého kroku.
async fn login_with_totp(
    app: &AppService,
    email: &str,
    password: &str,
    secret: &str,
    remember: bool,
) -> TestResponse {
    let step1 = login_step1(app, email, password, None).await;
    assert_eq!(step1.status, StatusCode::OK, "{}", step1.text());
    assert_eq!(step1.json()["totp_required"], true);
    let pending = step1.cookie_pair("adminPending2fa").unwrap();
    let response = call_json(
        app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": current_totp_code(secret), "remember_device": remember}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    response
}

#[tokio::test]
async fn trusted_device_opt_in_bypass_and_revoke() {
    let fx = fixture();
    let session = setup_admin(&fx.app).await;
    let (secret, _codes) = enable_2fa(&fx.app, &session).await;

    // Bez zaškrtnutí se žádné zařízení nevytvoří (opt-in).
    let response = login_with_totp(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, &secret, false).await;
    assert_eq!(response.json()["trusted_device_created"], false);
    assert!(response.cookie_pair("adminTrustedDevice").is_none());
    let session = response.cookie_pair("adminSession").unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/trusted-devices",
        &[("cookie", session.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["data"].as_array().unwrap().len(), 0);
    assert_eq!(response.json()["ttl_days"], 30);

    // Se zaškrtnutím vznikne cookie + záznam jen s hashem.
    let response = login_with_totp(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, &secret, true).await;
    assert_eq!(response.json()["trusted_device_created"], true);
    let trusted = response.cookie_pair("adminTrustedDevice").unwrap();
    let set_cookie = response.set_cookie("adminTrustedDevice").unwrap();
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    assert!(set_cookie.contains("Max-Age=2592000"), "{set_cookie}");
    let session = response.cookie_pair("adminSession").unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/trusted-devices",
        &[("cookie", session.as_str())],
        Body::empty(),
    )
    .await;
    let devices = response.json()["data"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 1);
    let device_id = devices[0]["id"].as_i64().unwrap();
    // Token cookie se v odpovědi ani auditu neobjevuje.
    let token = trusted.split('=').nth(1).unwrap();
    assert!(!response.text().contains(token));
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "admin_trusted_device_created")
    );
    assert!(audit.iter().all(|e| !e.detail.contains(token)));

    // Další přihlášení: heslo + důvěryhodná cookie = bez TOTP.
    let response = login_step1(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, Some(&trusted)).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["totp_required"], false);
    assert_eq!(response.json()["trusted_device_used"], true);
    assert!(response.cookie_pair("adminSession").is_some());

    // Špatné heslo důvěra nezachrání.
    let response = login_step1(&fx.app, ADMIN_EMAIL, "spatne-heslo-123", Some(&trusted)).await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Odvolání v dashboardu: cookie přestane platit a smaže se.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/trusted-devices/revoke",
        &[("cookie", session.as_str())],
        json!({"id": device_id}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let response = login_step1(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, Some(&trusted)).await;
    assert_eq!(response.json()["totp_required"], true);
    assert_eq!(response.json()["trusted_device_available"], true);
    let cleared = response.set_cookie("adminTrustedDevice").unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "admin_trusted_device_revoked")
    );
}

#[tokio::test]
async fn trusted_device_password_and_2fa_change_invalidate() {
    let fx = fixture();
    let session = setup_admin(&fx.app).await;
    let (secret, _codes) = enable_2fa(&fx.app, &session).await;
    let response = login_with_totp(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, &secret, true).await;
    let trusted = response.cookie_pair("adminTrustedDevice").unwrap();
    let session = response.cookie_pair("adminSession").unwrap();

    // Změna hesla zneplatní zařízení i cookie tohoto prohlížeče.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/password",
        &[("cookie", session.as_str())],
        json!({"current_password": ADMIN_PASSWORD, "new_password": "nove-heslo-12345"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(
        response
            .set_cookie("adminTrustedDevice")
            .is_some_and(|c| c.contains("Max-Age=0"))
    );
    let response = login_step1(&fx.app, ADMIN_EMAIL, "nove-heslo-12345", Some(&trusted)).await;
    assert_eq!(response.json()["totp_required"], true);

    // Nová důvěra, pak vypnutí 2FA ji zneplatní; po
    // opětovném zapnutí 2FA stará cookie neobživne.
    let response = login_with_totp(&fx.app, ADMIN_EMAIL, "nove-heslo-12345", &secret, true).await;
    let trusted = response.cookie_pair("adminTrustedDevice").unwrap();
    let session = response.cookie_pair("adminSession").unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/totp/disable",
        &[("cookie", session.as_str())],
        json!({"current_password": "nove-heslo-12345", "code": current_totp_code(&secret)}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let devices = fx
        .state
        .db
        .list_admin_trusted_devices(ADMIN_EMAIL, i64::MAX / 2)
        .unwrap();
    assert!(devices.is_empty());
    let (secret2, _codes) = enable_2fa(&fx.app, &session).await;
    let response = login_step1(&fx.app, ADMIN_EMAIL, "nove-heslo-12345", Some(&trusted)).await;
    assert_eq!(response.json()["totp_required"], true);
    // A nové TOTP přihlášení dál funguje.
    let response = login_with_totp(&fx.app, ADMIN_EMAIL, "nove-heslo-12345", &secret2, false).await;
    assert!(response.cookie_pair("adminSession").is_some());
}

#[tokio::test]
async fn trusted_device_recovery_code_and_disabled_config() {
    let fx = fixture();
    let session = setup_admin(&fx.app).await;
    let (_secret, codes) = enable_2fa(&fx.app, &session).await;

    // Záložní kód + remember: přihlášení ano, důvěra ne.
    let step1 = login_step1(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, None).await;
    let pending = step1.cookie_pair("adminPending2fa").unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": codes[0], "remember_device": true}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["trusted_device_created"], false);
    assert!(response.cookie_pair("adminTrustedDevice").is_none());

    // Vypnutá funkce (ttl 0): nenabízí se a cookie neplatí.
    let fx = fixture_with(|config| config.admin_trusted_device_ttl_days = 0);
    let session = setup_admin(&fx.app).await;
    let (secret, _codes) = enable_2fa(&fx.app, &session).await;
    let step1 = login_step1(&fx.app, ADMIN_EMAIL, ADMIN_PASSWORD, None).await;
    assert_eq!(step1.json()["trusted_device_available"], false);
    let pending = step1.cookie_pair("adminPending2fa").unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/login/totp",
        &[("cookie", pending.as_str())],
        json!({"code": current_totp_code(&secret), "remember_device": true}),
    )
    .await;
    assert_eq!(response.json()["trusted_device_created"], false);
    assert!(response.cookie_pair("adminTrustedDevice").is_none());
}

#[test]
fn trusted_device_db_expiry_cap_and_foreign_revoke() {
    let db = Database::open_in_memory().unwrap();
    let hash = crate::admin_auth::trusted_device_token_hash("token-1");
    assert_ne!(hash, "token-1");
    let id = db
        .create_admin_trusted_device("a@example.com", &hash, "Chrome / Linux", 1000, 2000)
        .unwrap();
    // Cizí účet token nepoužije ani zařízení neodvolá.
    assert_eq!(
        db.use_admin_trusted_device("b@example.com", &hash, 1500)
            .unwrap(),
        None
    );
    assert!(!db.revoke_admin_trusted_device("b@example.com", id).unwrap());
    assert_eq!(
        db.use_admin_trusted_device("a@example.com", &hash, 1500)
            .unwrap(),
        Some(id)
    );
    // Po expiraci neplatí a záznam se uklidí.
    assert_eq!(
        db.use_admin_trusted_device("a@example.com", &hash, 2000)
            .unwrap(),
        None
    );
    assert!(
        db.list_admin_trusted_devices("a@example.com", 2000)
            .unwrap()
            .is_empty()
    );

    // Strop zařízení: nejstarší se odvolají.
    for i in 0..crate::admin_auth::MAX_TRUSTED_DEVICES + 3 {
        db.create_admin_trusted_device(
            "a@example.com",
            &crate::admin_auth::trusted_device_token_hash(&format!("token-{i}")),
            "Browser",
            3000 + i as i64,
            999_999,
        )
        .unwrap();
    }
    assert_eq!(
        db.list_admin_trusted_devices("a@example.com", 4000)
            .unwrap()
            .len(),
        crate::admin_auth::MAX_TRUSTED_DEVICES
    );
    assert_eq!(
        db.revoke_all_admin_trusted_devices("a@example.com")
            .unwrap(),
        10
    );
}

#[tokio::test]
async fn player_session_conflict_and_logout_others() {
    let fx = fixture();
    // Registrace e-mailem ze zařízení A, pak EA přihlášení
    // téhož účtu ze zařízení B (ověřovací kód není
    // nastavený, jako v ostatních connect testech).
    let register_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&email=homer@example.cz&sig={}",
        sig(r#"{"advertisingId":"device-A-secret"}"#)
    );
    let response = call(&fx.app, "GET", &register_uri, &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let user = fx
        .state
        .db
        .user_by_email("homer@example.cz")
        .unwrap()
        .unwrap();
    let mayhem_id = user.mayhem_id.clone().unwrap();
    let old_token = user.user_access_token.clone().unwrap();

    let login_b = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"homer@example.cz","advertisingId":"device-B-secret"}"#)
    );
    let response = call(&fx.app, "GET", &login_b, &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());

    // Přehled zařízení: dvě, obě konflikt, jen otisky.
    let response = call(
        &fx.app,
        "GET",
        &format!("/dashboard/api/users/device-sessions?mayhemId={mayhem_id}"),
        &[("x-admin-key", ADMIN_KEY)],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert!(!response.text().contains("device-A-secret"));
    assert!(!response.text().contains("device-B-secret"));
    let devices = response.json()["data"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 2, "{devices:?}");
    assert!(devices.iter().all(|d| d["conflict"] == true));
    assert!(
        devices
            .iter()
            .all(|d| d["fingerprint"].as_str().unwrap().len() == 8)
    );
    assert!(devices.iter().all(|d| d["source"] == "advertising_id"));
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(audit.iter().any(|e| e.action == "session_conflict"));
    assert!(
        audit
            .iter()
            .all(|e| !e.detail.contains("device-A-secret") && !e.detail.contains("device-B-secret"))
    );

    // Neplatné keepDeviceId token nezrotuje.
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/logout-others",
        &[("x-admin-key", ADMIN_KEY)],
        json!({"mayhemId": mayhem_id, "keepDeviceId": 999_999}),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let response = call(
        &fx.app,
        "GET",
        "/connect/tokeninfo",
        &[("access_token", old_token.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);

    // Odhlášení ostatních s ponecháním zařízení B:
    // starý token neplatí, A je odvolané, B ne.
    let keep_id = devices[0]["id"].as_i64().unwrap();
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/logout-others",
        &[("x-admin-key", ADMIN_KEY)],
        json!({"mayhemId": mayhem_id, "keepDeviceId": keep_id}),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    assert_eq!(response.json()["revokedDevices"], 1);
    let response = call(
        &fx.app,
        "GET",
        "/connect/tokeninfo",
        &[("access_token", old_token.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let devices = fx
        .state
        .db
        .list_player_device_sessions(Some(&mayhem_id), 10)
        .unwrap();
    assert_eq!(devices.len(), 2);
    let kept = devices.iter().find(|d| d.id == keep_id).unwrap();
    assert!(kept.revoked_at.is_none() && !kept.conflict);
    assert!(
        devices
            .iter()
            .filter(|d| d.id != keep_id)
            .all(|d| d.revoked_at.is_some())
    );
    let audit = fx.state.db.list_audit_log(50).unwrap();
    assert!(audit.iter().any(|e| e.action == "user_logout_others"));

    // Hráč se znovu přihlásí (nový token) – přihlášení
    // ani převod účtu se nerozbily.
    let response = call(&fx.app, "GET", &login_b, &[], Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.text());
    let new_token = response.json()["lnglv_token"].as_str().unwrap().to_owned();
    assert_ne!(new_token, old_token);
}

#[test]
fn player_device_conflict_window_and_transfer() {
    let db = Database::open_in_memory().unwrap();
    let hash_a = crate::admin_auth::player_device_hash("advertising_id", "A");
    let hash_b = crate::admin_auth::player_device_hash("advertising_id", "B");
    let first = db
        .record_player_device_login("111", Some(1001), &hash_a, "advertising_id", 10_000)
        .unwrap();
    assert!(!first.conflict);
    // Stejné zařízení znovu: bez konfliktu, login_count roste.
    let again = db
        .record_player_device_login("111", Some(1001), &hash_a, "advertising_id", 10_100)
        .unwrap();
    assert!(!again.conflict);
    assert_eq!(again.device_id, first.device_id);
    // Jiné zařízení po okně konfliktu: bez konfliktu.
    let late = db
        .record_player_device_login(
            "111",
            Some(1001),
            &hash_b,
            "advertising_id",
            10_100 + crate::db::PLAYER_DEVICE_CONFLICT_WINDOW_SECS + 1,
        )
        .unwrap();
    assert!(!late.conflict);
    // Jiné zařízení v okně: konflikt na obou stranách.
    let clash = db
        .record_player_device_login(
            "111",
            Some(1001),
            &hash_a,
            "advertising_id",
            10_100 + crate::db::PLAYER_DEVICE_CONFLICT_WINDOW_SECS + 60,
        )
        .unwrap();
    assert!(clash.conflict);
    assert_eq!(clash.other_active, 1);
    let devices = db.list_player_device_sessions(Some("111"), 10).unwrap();
    assert!(devices.iter().all(|d| d.conflict));

    // Přesun evidence při sloučení anonymního města.
    db.record_player_device_login("222", Some(1002), &hash_a, "advertising_id", 20_000)
        .unwrap();
    db.transfer_player_device_sessions("222", "111", Some(1001))
        .unwrap();
    assert!(
        db.list_player_device_sessions(Some("222"), 10)
            .unwrap()
            .is_empty()
    );
    let devices = db.list_player_device_sessions(Some("111"), 10).unwrap();
    assert_eq!(devices.len(), 2);
    let merged = devices.iter().find(|d| d.device_hash == hash_a).unwrap();
    assert_eq!(merged.last_seen_at, 20_000);
    assert!(merged.login_count >= 4);

    // Rotace credentials evidovaná zařízení odvolá.
    db.insert_user(&UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_access_token: Some("old-token".to_owned()),
        user_access_code: Some("old-code".to_owned()),
        ..Default::default()
    })
    .unwrap();
    assert!(
        db.rotate_user_credentials("111", "new-token", "new-code")
            .unwrap()
    );
    assert!(
        db.list_player_device_sessions(Some("111"), 10)
            .unwrap()
            .iter()
            .all(|d| d.revoked_at.is_some() && !d.conflict)
    );
}

#[tokio::test]
async fn device_sessions_role_permissions() {
    let fx = fixture();
    let admin = setup_admin(&fx.app).await;
    // Pozvánky moderátora a town operatora.
    let mut sessions = Vec::new();
    for (email, role) in [
        ("mod@example.com", "moderator"),
        ("town@example.com", "town_operator"),
    ] {
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/security/accounts/invite",
            &[("cookie", admin.as_str())],
            json!({"email": email, "role": role}),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        let path = response.json()["invite_path"].as_str().unwrap().to_owned();
        let token = path.split("token=").nth(1).unwrap().to_owned();
        let response = call_json(
            &fx.app,
            "POST",
            "/dashboard/invite/accept",
            &[],
            json!({"token": token, "password": "heslo-ucet-123", "password_confirm": "heslo-ucet-123"}),
        )
        .await;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text());
        sessions.push(response.cookie_pair("adminSession").unwrap());
    }
    let (moderator, town_operator) = (&sessions[0], &sessions[1]);

    // Moderátor přehled zařízení i odhlášení ostatních smí
    // (jako ban/rotaci), town operator ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/users/device-sessions",
        &[("cookie", moderator.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/users/device-sessions",
        &[("cookie", town_operator.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/users/logout-others",
        &[("cookie", town_operator.as_str())],
        json!({"mayhemId": "111"}),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    // Nepřihlášený taky ne.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/users/device-sessions",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Vlastní důvěryhodná zařízení smí každá role, cizí ne.
    let (secret, _codes) = enable_2fa(&fx.app, town_operator).await;
    let response =
        login_with_totp(&fx.app, "town@example.com", "heslo-ucet-123", &secret, true).await;
    assert_eq!(response.json()["trusted_device_created"], true);
    let town_session = response.cookie_pair("adminSession").unwrap();
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/trusted-devices",
        &[("cookie", town_session.as_str())],
        Body::empty(),
    )
    .await;
    let devices = response.json()["data"].as_array().unwrap().clone();
    assert_eq!(devices.len(), 1);
    let device_id = devices[0]["id"].as_i64().unwrap();
    // Admin cizí zařízení v seznamu nevidí ani neodvolá.
    let response = call(
        &fx.app,
        "GET",
        "/dashboard/api/security/trusted-devices",
        &[("cookie", admin.as_str())],
        Body::empty(),
    )
    .await;
    assert_eq!(response.json()["data"].as_array().unwrap().len(), 0);
    let response = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/security/trusted-devices/revoke",
        &[("cookie", admin.as_str())],
        json!({"id": device_id}),
    )
    .await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn refresh_token_grant_not_implemented_and_not_echoed() {
    let fx = fixture();
    // Přesný refresh grant není ověřený: 400 jako dosud
    // a hodnota tokenu se v odpovědi neobjeví.
    let response = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=refresh_token&refresh_token=tajna-hodnota-123",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["message"], "Unknown grant_type");
    assert!(!response.text().contains("tajna-hodnota-123"));
}

#[test]
fn trusted_device_config_defaults_and_validation() {
    let config = Config::default();
    assert_eq!(config.admin_trusted_device_ttl_days, 30);
    assert!(
        !config
            .validate()
            .iter()
            .any(|issue| issue.contains("admin_trusted_device_ttl_days"))
    );
    let parsed: Config = toml::from_str("admin_trusted_device_ttl_days = 0\n").unwrap();
    assert_eq!(parsed.admin_trusted_device_ttl_days, 0);
    let parsed: Config = toml::from_str("admin_trusted_device_ttl_days = 365\n").unwrap();
    assert!(
        parsed
            .validate()
            .iter()
            .any(|issue| issue.contains("admin_trusted_device_ttl_days"))
    );
}
