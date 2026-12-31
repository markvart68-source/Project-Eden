//! Integrační testy doménových front požadavků
//! (`request_queues`): overload 503 + `Retry-After`,
//! deadline při čekání, izolace land/friends/auth,
//! oprávnění queue-stats a bezpečné výchozí hodnoty.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
use crate::db::Database;
use crate::request_queues::QueueDomain;
use crate::session::SessionManager;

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
    let dir = std::env::temp_dir().join(format!("gsr-queues-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: "test-admin-key".to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dir.join("dlc"),
        ..Config::default()
    };
    configure(&mut config);
    let state = AppState::new(
        config,
        Database::open_in_memory().unwrap(),
        Arc::new(SessionManager::default()),
    )
    .with_config_path(dir.join("config.toml"));
    Fixture {
        app: service(state.clone()),
        state,
        dir,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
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

#[test]
fn queue_config_defaults_are_safe() {
    let config = Config::default();
    assert!(config.request_queues_enabled);
    assert_eq!(config.queue_max_waiting, 64);
    // Land deadline = dosavadní game timeout, aby se
    // pomalé uložení města neuseklo dřív než dosud.
    assert_eq!(config.queue_land_deadline_secs, 120);
    assert_eq!(
        config.queue_land_deadline_secs,
        config.game_request_timeout_secs
    );
    // Součet souběžnosti herních domén = globální limit,
    // žádná doména sama nevyčerpá všechna místa.
    assert_eq!(
        config.queue_land_max_concurrent
            + config.queue_friends_max_concurrent
            + config.queue_auth_max_concurrent
            + config.queue_identity_max_concurrent
            + config.queue_user_max_concurrent
            + config.queue_game_max_concurrent,
        config.game_max_concurrent_requests
    );
    // Slow bez deadline (dlouhé dashboard operace).
    assert_eq!(config.queue_slow_deadline_secs, 0);
    let parsed: Config = toml::from_str(
        "queue_land_max_concurrent = 4\nqueue_land_deadline_secs = 0\n\
         request_queues_enabled = false\n",
    )
    .unwrap();
    assert_eq!(parsed.queue_land_max_concurrent, 4);
    assert_eq!(parsed.queue_land_deadline_secs, 0);
    assert!(!parsed.request_queues_enabled);
    // Příliš nízký land deadline varuje v dashboardu.
    let low = Config {
        queue_land_deadline_secs: 5,
        ..Config::default()
    };
    assert!(
        crate::diagnostics::config_warnings(&low)
            .iter()
            .any(|warning| warning.code == "queue_land_deadline_low")
    );
}

#[tokio::test]
async fn full_land_queue_503_but_friends_and_auth_pass() {
    let fx = fixture(|config| {
        config.queue_land_max_concurrent = 1;
        config.queue_max_waiting = 0;
    });
    // Jediný land permit drží test: další land požadavek
    // se nevejde ani do fronty.
    let permit = fx
        .state
        .request_queues
        .acquire(QueueDomain::Land, None)
        .await
        .unwrap();
    let (status, headers, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    // Friends a auth mají vlastní fronty a plný land je
    // neblokuje (stav může být 200/400 podle handleru,
    // ale ne overload 503).
    let (status, _, _) = call(&fx.app, "GET", "/friends/111/friends", &[]).await;
    assert_ne!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = call(&fx.app, "GET", "/probe", &[]).await;
    assert_eq!(status, StatusCode::OK);
    // Statistiky odmítnutí zaznamenaly.
    let snapshot = fx.state.request_queues.snapshot();
    let land = snapshot
        .domains
        .iter()
        .find(|domain| domain.domain == "land")
        .unwrap();
    assert_eq!(land.active, 1);
    assert_eq!(land.rejected_total, 1);
    drop(permit);
    // Po uvolnění land zase prochází (ne 503).
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[],
    )
    .await;
    assert_ne!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn waiting_past_deadline_503_and_counts_timeout() {
    let fx = fixture(|config| {
        config.queue_land_max_concurrent = 1;
        config.queue_land_deadline_secs = 1;
        config.queue_max_waiting = 4;
    });
    let permit = fx
        .state
        .request_queues
        .acquire(QueueDomain::Land, None)
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let (status, headers, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[],
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    assert!(started.elapsed() >= std::time::Duration::from_secs(1));
    let snapshot = fx.state.request_queues.snapshot();
    let land = snapshot
        .domains
        .iter()
        .find(|domain| domain.domain == "land")
        .unwrap();
    assert_eq!(land.waiting, 0);
    assert_eq!(land.timeouts_total, 1);
    assert_eq!(land.rejected_total, 0);
    drop(permit);
}

#[tokio::test]
async fn queue_stats_requires_admin_and_has_no_sensitive_data() {
    let fx = fixture(|_| {});
    // Bez admina 401, i pod userdash mountem.
    for path in ["/dashboard/api/queue-stats", "/userdash/api/queue-stats"] {
        let (status, _, _) = call(&fx.app, "GET", path, &[]).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Jeden herní požadavek, aby statistiky nebyly prázdné.
    let (status, _, _) = call(&fx.app, "GET", "/mh/games/lobby/time", &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, bytes) = call(
        &fx.app,
        "GET",
        "/dashboard/api/queue-stats",
        &[("x-admin-key", "test-admin-key")],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["success"], true);
    assert_eq!(body["data"]["enabled"], true);
    let domains = body["data"]["domains"].as_array().unwrap();
    let names: Vec<&str> = domains
        .iter()
        .map(|domain| domain["domain"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "land", "friends", "auth", "identity", "user", "game", "slow"
        ]
    );
    let game = domains
        .iter()
        .find(|domain| domain["domain"] == "game")
        .unwrap();
    assert_eq!(game["completed_total"], 1);
    assert_eq!(game["active"], 0);
    assert!(game["avg_duration_ms"].as_f64().is_some());
    assert!(game["max_wait_ms"].as_f64().is_some());
    // Jen počty a časy: žádný klíč, e-mail ani cesta.
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("test-admin-key"), "{text}");
    assert!(!text.contains('@'), "{text}");
    assert!(!text.contains("lobby"), "{text}");
}

#[tokio::test]
async fn disabled_queues_do_not_limit() {
    let fx = fixture(|config| {
        config.request_queues_enabled = false;
        config.queue_land_max_concurrent = 1;
        config.queue_max_waiting = 0;
    });
    let permit = fx
        .state
        .request_queues
        .acquire(QueueDomain::Land, None)
        .await
        .unwrap();
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[],
    )
    .await;
    assert_ne!(status, StatusCode::SERVICE_UNAVAILABLE);
    drop(permit);
}
