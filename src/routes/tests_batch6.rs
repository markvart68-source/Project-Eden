//! Integrační testy dávky 6: karanténa měst, pending
//! upload fronta a chráněné zálohy/verze včetně oprávnění
//! rolí a auditu. Jednotkové testy úložiště jsou
//! v `town_safety`, `backup`, `town_history`
//! a `town_backup`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use prost::Message;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::admin_auth::AdminRole;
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
    data_dir: PathBuf,
    land_path: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn town_bytes(level: u32) -> Vec<u8> {
    data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(data::land_message::UserData {
            level: Some(level),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec()
}

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-batch6-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: ADMIN_KEY.to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dir.join("dlc"),
        public_tos_version: String::new(),
        ..Config::default()
    };
    configure(&mut config);
    let db = Database::open_in_memory().unwrap();
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    std::fs::write(&land_path, town_bytes(1)).unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_name: Some("Homer".to_owned()),
        user_email: Some("homer@example.com".to_owned()),
        user_access_token: Some("token-a".to_owned()),
        whole_land_token: Some("good-token".to_owned()),
        land_save_path: Some(land_path.to_string_lossy().into_owned()),
        ..Default::default()
    })
    .unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(dir.join("config.toml"));
    Fixture {
        app: service(state.clone()),
        state,
        dir,
        data_dir,
        land_path,
    }
}

/// Vytvoří dashboard účet dané role a vrátí cookie session.
fn role_cookie(fx: &Fixture, email: &str, role: AdminRole) -> String {
    let token = format!("invite-{email}");
    fx.state
        .db
        .create_invited_admin_account(
            email,
            role,
            &crate::admin_auth::invite_token_hash(&token),
            super::common::now_secs() + 3600,
            "admin@example.com",
            super::common::now_secs(),
        )
        .unwrap();
    fx.state
        .db
        .accept_admin_invite(
            &crate::admin_auth::invite_token_hash(&token),
            &crate::admin_auth::hash_password("heslo-123456").unwrap(),
            super::common::now_secs(),
        )
        .unwrap();
    let session = format!("session-{email}");
    fx.state.admin_sessions.lock().unwrap().insert(
        session.clone(),
        (std::time::Instant::now(), email.to_owned()),
    );
    format!("adminSession={session}")
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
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
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

async fn call_json(
    app: &AppService,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Value,
) -> (StatusCode, Value) {
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    let (status, bytes) = call(app, method, uri, &all, serde_json::to_vec(&body).unwrap()).await;
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).into_owned() }));
    (status, value)
}

fn admin() -> [(&'static str, &'static str); 1] {
    [("x-admin-key", ADMIN_KEY)]
}

fn audit_actions(fx: &Fixture) -> Vec<String> {
    fx.state
        .db
        .list_audit_log(100)
        .unwrap()
        .into_iter()
        .map(|entry| entry.action)
        .collect()
}

#[test]
fn batch6_config_defaults_are_safe() {
    let config = Config::default();
    assert!(config.town_quarantine_enabled);
    assert!(!config.public_town_upload_require_approval);
    assert!(!config.town_pending_game_conflict_enabled);
    assert_eq!(config.town_pending_max_per_player, 3);
    assert_eq!(config.town_pending_max_total, 100);
    assert_eq!(config.town_pending_ttl_days, 7);
    let parsed: Config = toml::from_str(
        "town_quarantine_enabled = false\npublic_town_upload_require_approval = true\n\
         town_pending_game_conflict_enabled = true\ntown_pending_max_per_player = 1\n",
    )
    .unwrap();
    assert!(!parsed.town_quarantine_enabled);
    assert!(parsed.public_town_upload_require_approval);
    assert!(parsed.town_pending_game_conflict_enabled);
    assert_eq!(parsed.town_pending_limits().max_per_player, 1);
}

#[tokio::test]
async fn corrupt_town_quarantined_before_game_save_overwrite() {
    let fx = fixture(|_| {});
    let corrupt = vec![0x3a, 0xff, 0xff, 0x03, 0x01];
    std::fs::write(&fx.land_path, &corrupt).unwrap();

    // Herní uložení platného města poškozené současné
    // město nepřepíše tiše: kopie skončí v karanténě.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        town_bytes(2),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(2));
    let quarantine = crate::town_safety::list_quarantine(&fx.land_path);
    assert_eq!(quarantine.len(), 1);
    assert_eq!(
        quarantine[0].reason,
        crate::town_safety::QuarantineReason::Unparseable
    );
    assert_eq!(
        quarantine[0].sha256,
        crate::town_safety::sha256_hex(&corrupt)
    );
    assert_eq!(std::fs::read(&quarantine[0].path).unwrap(), corrupt);

    // Přehled v dashboardu: nepřihlášený 401, moderátor
    // čte, ale obnovit/smazat smí jen plný admin.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-safety",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let moderator = role_cookie(&fx, "mod@example.com", AdminRole::Moderator);
    let mod_auth = [("cookie", moderator.as_str())];
    let (status, body) = call_json(
        &fx.app,
        "GET",
        "/dashboard/api/savefiles/town-safety",
        &mod_auth,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["quarantine"].as_array().unwrap().len(), 1);
    assert_eq!(body["quarantine"][0]["valid"], false);
    let id = body["quarantine"][0]["id"].as_str().unwrap().to_owned();
    for uri in [
        "/dashboard/api/savefiles/town-quarantine/restore",
        "/dashboard/api/savefiles/town-quarantine/delete",
    ] {
        let (status, _) = call_json(
            &fx.app,
            "POST",
            uri,
            &mod_auth,
            json!({"mayhemId": "111", "id": id}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
    // Poškozené město obnovit nejde ani adminovi a zůstává.
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-quarantine/restore",
        &admin(),
        json!({"mayhemId": "111", "id": id}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(crate::town_safety::list_quarantine(&fx.land_path).len(), 1);
    // Smazání města s karanténou se odmítne.
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/delete?mayhemId=111",
        &admin(),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(fx.land_path.is_file());
    // Admin karanténu smaže, audit to zaznamená.
    let (status, body) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-quarantine/delete",
        &admin(),
        json!({"mayhemId": "111", "id": id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::town_safety::list_quarantine(&fx.land_path).is_empty());
    assert!(audit_actions(&fx).contains(&"town_quarantine_delete".to_owned()));
}

#[tokio::test]
async fn valid_quarantine_restore_backs_up_current() {
    let fx = fixture(|_| {});
    let entry = crate::town_safety::quarantine_bytes(
        &fx.land_path,
        &town_bytes(7),
        crate::town_safety::QuarantineReason::Conflict,
        "game_save",
        "session_conflict",
    )
    .unwrap();
    let (status, body) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-quarantine/restore",
        &admin(),
        json!({"mayhemId": "111", "id": entry.id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(7));
    assert!(crate::town_safety::list_quarantine(&fx.land_path).is_empty());
    // Současné město před obnovou je v .bak záloze.
    let versions = crate::town_history::list_versions(&fx.land_path);
    assert!(versions.iter().any(|v| v.legacy_backup));
    assert!(audit_actions(&fx).contains(&"town_quarantine_restore".to_owned()));
}

#[tokio::test]
async fn public_upload_pending_approve_and_reject() {
    let fx = fixture(|config| {
        config.public_mode_enabled = true;
        config.public_town_upload_require_approval = true;
    });
    let boundary = "gsr-batch6-boundary";
    let upload = |town: Vec<u8>| {
        let mut body = Vec::new();
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"town\"; \
                 filename=\"town.land\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&town);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        body
    };
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let (status, bytes) = call(
        &fx.app,
        "POST",
        "/public/api/town/upload",
        &[
            ("content-type", content_type.as_str()),
            ("cookie", "userToken=token-a"),
        ],
        upload(town_bytes(3)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["pending"], true);
    let pending_id = body["pendingId"].as_str().unwrap().to_owned();
    // Současné město se zatím nepřepsalo.
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(1));

    // Moderátor schválit nesmí, admin ano; před zápisem
    // vznikne .bak záloha současného města.
    let moderator = role_cookie(&fx, "mod@example.com", AdminRole::Moderator);
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-pending/approve",
        &[("cookie", moderator.as_str())],
        json!({"id": pending_id}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-pending/approve",
        &admin(),
        json!({"id": pending_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(3));
    assert!(crate::town_safety::list_pending(&fx.data_dir).is_empty());
    assert!(
        crate::town_history::list_versions(&fx.land_path)
            .iter()
            .any(|v| v.legacy_backup)
    );
    assert!(audit_actions(&fx).contains(&"public_town_upload_pending".to_owned()));
    assert!(audit_actions(&fx).contains(&"town_pending_approve".to_owned()));

    // Druhý upload admin zamítne, město zůstane.
    let (status, bytes) = call(
        &fx.app,
        "POST",
        "/public/api/town/upload",
        &[
            ("content-type", content_type.as_str()),
            ("cookie", "userToken=token-a"),
        ],
        upload(town_bytes(4)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let pending_id = body["pendingId"].as_str().unwrap().to_owned();
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-pending/reject",
        &admin(),
        json!({"id": pending_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(3));
    assert!(audit_actions(&fx).contains(&"town_pending_reject".to_owned()));
}

#[tokio::test]
async fn game_conflict_save_goes_pending_and_quarantine() {
    let fx = fixture(|config| config.town_pending_game_conflict_enabled = true);
    // Nesouhlasící WholeLandToken = konflikt.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[
            ("nucleus_token", "token-a"),
            ("land-update-token", "bad-token"),
        ],
        town_bytes(5),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        std::fs::read(&fx.land_path).unwrap(),
        town_bytes(1),
        "konfliktní uložení současné město nepřepíše"
    );
    let pending = crate::town_safety::list_pending(&fx.data_dir);
    assert_eq!(pending.len(), 1);
    assert_eq!(
        pending[0].source,
        crate::town_safety::PendingSource::GameConflict
    );
    let quarantine = crate::town_safety::list_quarantine(&fx.land_path);
    assert_eq!(quarantine.len(), 1);
    assert_eq!(
        quarantine[0].reason,
        crate::town_safety::QuarantineReason::Conflict
    );
    assert!(audit_actions(&fx).contains(&"town_pending_game_conflict".to_owned()));

    // Schválení adminem město zapíše.
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-pending/approve",
        &admin(),
        json!({"id": pending[0].id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(5));

    // Session konflikt (dvě zařízení) bez tokenu taky.
    let now = super::common::now_secs();
    fx.state
        .db
        .record_player_device_login("111", Some(1001), "hash-a", "advertising_id", now)
        .unwrap();
    let login = fx
        .state
        .db
        .record_player_device_login("111", Some(1001), "hash-b", "advertising_id", now)
        .unwrap();
    assert!(login.conflict);
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        town_bytes(6),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&fx.land_path).unwrap(), town_bytes(5));
    assert_eq!(crate::town_safety::list_pending(&fx.data_dir).len(), 1);
}

#[tokio::test]
async fn protected_backup_and_version_roles() {
    let fx = fixture(|_| {});
    let backup = fx.state.backups.create_backup("manual").unwrap();
    let moderator = role_cookie(&fx, "mod@example.com", AdminRole::Moderator);
    let mod_auth = [("cookie", moderator.as_str())];
    let town_operator = role_cookie(&fx, "town@example.com", AdminRole::TownOperator);
    let town_auth = [("cookie", town_operator.as_str())];

    // Ochranu zálohy smí zapnout staff, zrušit jen admin.
    let (status, body) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/protect",
        &mod_auth,
        json!({"backupName": backup.name, "protected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["protected"], true);
    let (status, body) = call_json(
        &fx.app,
        "GET",
        "/dashboard/api/backups/list",
        &admin(),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["backups"][0]["protected"], true);
    // Chráněnou zálohu nesmaže ani admin.
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &admin(),
        json!({"backupName": backup.name}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    // Moderátor ani town operator ochranu nezruší.
    for auth in [&mod_auth, &town_auth] {
        let (status, _) = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/backups/protect",
            auth,
            json!({"backupName": backup.name, "protected": false}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/protect",
        &admin(),
        json!({"backupName": backup.name, "protected": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/backups/delete",
        &admin(),
        json!({"backupName": backup.name}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(audit_actions(&fx).contains(&"backup_protect".to_owned()));
    assert!(audit_actions(&fx).contains(&"backup_unprotect".to_owned()));

    // Verze města: town operator chrání, zrušit smí jen admin.
    let version = crate::town_history::record_version(
        &fx.land_path,
        &town_bytes(2),
        crate::town_history::TownVersionSource::Game,
        crate::town_history::TownHistoryLimits {
            keep: 20,
            max_age_days: 30,
            min_interval_secs: 0,
        },
    )
    .unwrap()
    .expect("verze");
    let (status, body) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-history/protect",
        &town_auth,
        json!({"mayhemId": "111", "versionId": version.id, "protected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["versions"][0]["protected"], true);
    assert!(crate::town_safety::is_protected(&version.path));
    for auth in [&mod_auth, &town_auth] {
        let (status, _) = call_json(
            &fx.app,
            "POST",
            "/dashboard/api/savefiles/town-history/protect",
            auth,
            json!({"mayhemId": "111", "versionId": version.id, "protected": false}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // Moderátor nesmí ani označit (jen admin/town operator).
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-history/protect",
        &mod_auth,
        json!({"mayhemId": "111", "versionId": version.id, "protected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = call_json(
        &fx.app,
        "POST",
        "/dashboard/api/savefiles/town-history/protect",
        &admin(),
        json!({"mayhemId": "111", "versionId": version.id, "protected": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::town_safety::is_protected(&version.path));
    assert!(audit_actions(&fx).contains(&"town_version_protect".to_owned()));
    assert!(audit_actions(&fx).contains(&"town_version_unprotect".to_owned()));
}
