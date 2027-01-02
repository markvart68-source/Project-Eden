//! Integrační testy dávky 5 (výkon za přepínačem):
//! raw GET protoland vlastního města, minimální šablona
//! města pro nové hráče a agregáty telemetrie.
//! Čtecí pool SQLite a cache friendData mají jednotkové
//! testy v `db`/`town_cache`.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use prost::Message;
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::{Config, NewPlayerTownTemplate};
use crate::db::{Database, UserRecord};
use crate::proto::data;
use crate::session::SessionManager;

struct Fixture {
    app: AppService,
    state: AppState,
    dir: PathBuf,
    data_dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

fn fixture(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-batch5-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        admin_key: "test-admin-key".to_owned(),
        backup_directory: dir.join("backups"),
        dlc_directory: dir.join("dlc"),
        ..Config::default()
    };
    configure(&mut config);
    let db = Database::open_in_memory().unwrap();
    // Homer s městem, které obsahuje i neznámé pole
    // novějšího klienta (pole 100, délkové).
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    let mut land_bytes = data::LandMessage {
        id: Some("111".to_owned()),
        friend_data: Some(data::land_message::FriendData {
            name: Some("Homer".to_owned()),
            level: Some(5),
            ..Default::default()
        }),
        all_friend_actions_count: Some(data::land_message::FriendActionCount {
            time: Some(999),
            count: Some(3),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec();
    // Neznámé pole 100 s textem "budoucnost".
    land_bytes.extend_from_slice(&[0xa2, 0x06, 10]);
    land_bytes.extend_from_slice(b"budoucnost");
    std::fs::write(&land_path, &land_bytes).unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_name: Some("Homer".to_owned()),
        user_email: Some("homer@example.com".to_owned()),
        user_access_token: Some("token-a".to_owned()),
        // Zastaralá cesta po přejmenování složky hráče:
        // pre-cache i friendData musí najít skutečný soubor
        // přes resolver, ne tiše selhat na neexistující cestě.
        land_save_path: Some(
            data_dir
                .join("stara-slozka--111")
                .join("111.land")
                .to_string_lossy()
                .into_owned(),
        ),
        ..Default::default()
    })
    .unwrap();
    let marge_land_path = data_dir.join("222").join("222.land");
    std::fs::create_dir_all(marge_land_path.parent().unwrap()).unwrap();
    std::fs::write(
        &marge_land_path,
        data::LandMessage {
            id: Some("222".to_owned()),
            friend_data: Some(data::land_message::FriendData {
                name: Some("Marge".to_owned()),
                level: Some(7),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec(),
    )
    .unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("222".to_owned()),
        user_id: Some(1002),
        user_name: Some("Marge".to_owned()),
        user_email: Some("marge@example.com".to_owned()),
        user_access_token: Some("token-b".to_owned()),
        land_save_path: Some(
            data_dir
                .join("stara-slozka--222")
                .join("222.land")
                .to_string_lossy()
                .into_owned(),
        ),
        ..Default::default()
    })
    .unwrap();
    db.insert_friend("111", "222", "accepted", 1_700_000_000)
        .unwrap();
    db.insert_friend("222", "111", "accepted", 1_700_000_000)
        .unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
        .with_config_path(dir.join("config.toml"));
    Fixture {
        app: service(state.clone()),
        state,
        dir,
        data_dir,
    }
}

async fn call(
    app: &AppService,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> (StatusCode, Vec<u8>) {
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
    (status, bytes.to_vec())
}

#[test]
fn batch5_config_defaults_are_safe() {
    let config = Config::default();
    assert_eq!(config.db_read_pool_size, 2);
    assert!(config.protoland_raw_enabled);
    assert_eq!(
        config.new_player_town_template,
        NewPlayerTownTemplate::Minimal
    );
    assert!(!config.telemetry_event_names_enabled);
    let parsed: Config = toml::from_str(
        "db_read_pool_size = 4\nprotoland_raw_enabled = true\n\
         new_player_town_template = \"copy\"\ntelemetry_event_names_enabled = true\n",
    )
    .unwrap();
    assert_eq!(parsed.db_read_pool_size, 4);
    assert!(parsed.protoland_raw_enabled);
    assert_eq!(parsed.new_player_town_template, NewPlayerTownTemplate::Copy);
    assert!(parsed.telemetry_event_names_enabled);
}

#[tokio::test]
async fn protoland_raw_preserves_unknown_fields_only_when_enabled() {
    // Vypnuté: dekódování + re-enkódování neznámé pole
    // zahodí jako dosud.
    let fixture_off = fixture(|config| config.protoland_raw_enabled = false);
    let (status, bytes) = call(
        &fixture_off.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!bytes.windows(10).any(|w| w == b"budoucnost"));
    let land = data::LandMessage::decode(&bytes[..]).unwrap();
    assert_eq!(land.id.as_deref(), Some("111"));

    // Zapnuté: raw passthrough neznámé pole zachová,
    // id a allFriendActionsCount se nahradí.
    let fixture_on = fixture(|config| config.protoland_raw_enabled = true);
    let (status, bytes) = call(
        &fixture_on.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(bytes.windows(10).any(|w| w == b"budoucnost"));
    let land = data::LandMessage::decode(&bytes[..]).unwrap();
    assert_eq!(land.id.as_deref(), Some("111"));
    assert_eq!(land.friend_data.unwrap().name.as_deref(), Some("Homer"));
    // Počet akcí přátel se přepíše souhrnem (žádné akce = 0),
    // ne uloženou hodnotou 3.
    assert_eq!(land.all_friend_actions_count.unwrap().count, Some(0));

    // Návštěva přítele raw cestu nepoužívá, ale funguje.
    let (status, bytes) = call(
        &fixture_on.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-b")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let land = data::LandMessage::decode(&bytes[..]).unwrap();
    assert_eq!(land.id.as_deref(), Some("111"));
}

#[test]
fn new_player_gets_minimal_town_not_someone_elses() {
    // Výchozí minimal: i když v data/ leží Homerovo město,
    // nový hráč dostane vlastní minimální šablonu.
    let fixture_minimal = fixture(|_| {});
    let (land_path, _) =
        super::connect::initialize_player_data(&fixture_minimal.state, "555", None).unwrap();
    let bytes = std::fs::read(&land_path).unwrap();
    let land = data::LandMessage::decode(&bytes[..]).unwrap();
    assert_eq!(land.id.as_deref(), Some("555"));
    assert_eq!(land.friend_data.as_ref().unwrap().level, Some(1));
    assert_eq!(land.friend_data.unwrap().name, None);
    assert_eq!(land.user_data.unwrap().level, Some(1));

    // Copy: původní chování jen na výslovnou volbu.
    let fixture_copy = fixture(|config| {
        config.new_player_town_template = NewPlayerTownTemplate::Copy;
    });
    let (land_path, _) =
        super::connect::initialize_player_data(&fixture_copy.state, "555", None).unwrap();
    let bytes = std::fs::read(&land_path).unwrap();
    let land = data::LandMessage::decode(&bytes[..]).unwrap();
    assert_eq!(land.friend_data.unwrap().name.as_deref(), Some("Homer"));

    // Empty: prázdný land, město vytvoří klient.
    let fixture_empty = fixture(|config| {
        config.new_player_town_template = NewPlayerTownTemplate::Empty;
    });
    let (land_path, _) =
        super::connect::initialize_player_data(&fixture_empty.state, "555", None).unwrap();
    assert!(std::fs::read(&land_path).unwrap().is_empty());
    let _ = &fixture_empty.data_dir;
}

#[tokio::test]
async fn telemetry_aggregates_sizes_and_event_names_only_when_enabled() {
    let body = r#"{"events":[{"event":"level_up","userId":"111"},{"event":"homer@example.com"},{"name":"quest_done"}]}"#;
    // Výchozí: jen počty a velikosti, žádné názvy.
    let fixture_off = fixture(|_| {});
    let (status, _) = call(
        &fixture_off.app,
        "POST",
        "/pinEvents",
        &[("content-type", "application/json")],
        Body::from(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let snapshot = fixture_off.state.diagnostics.telemetry_snapshot();
    let pin = snapshot
        .iter()
        .find(|row| row.endpoint == "pinEvents")
        .unwrap();
    assert_eq!(pin.count, 1);
    assert_eq!(pin.total_bytes, body.len() as u64);
    assert_eq!(pin.max_bytes, body.len() as u64);
    assert!(
        fixture_off
            .state
            .diagnostics
            .telemetry_events_snapshot()
            .is_empty()
    );

    // Zapnuté názvy: platné názvy se agregují, e-mail
    // (neplatný vzor) se zahodí a nikde se neobjeví.
    let fixture_on = fixture(|config| config.telemetry_event_names_enabled = true);
    let (status, _) = call(
        &fixture_on.app,
        "POST",
        "/pinEvents",
        &[("content-type", "application/json")],
        Body::from(body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // trackingmetrics: název metriky z protobufu.
    let metrics_body = data::ClientMetricsMessage {
        r#type: Some(0),
        name: Some("town_saved".to_owned()),
        value: Some(42),
    }
    .encode_to_vec();
    let (status, _) = call(
        &fixture_on.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/trackingmetrics",
        &[("content-type", "application/x-protobuf")],
        Body::from(metrics_body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let events = fixture_on.state.diagnostics.telemetry_events_snapshot();
    let names: Vec<&str> = events.iter().map(|row| row.name.as_str()).collect();
    assert!(names.contains(&"level_up"), "{names:?}");
    assert!(names.contains(&"quest_done"), "{names:?}");
    assert!(names.contains(&"town_saved"), "{names:?}");
    assert!(!names.iter().any(|name| name.contains('@')), "{names:?}");
}

#[tokio::test]
async fn friend_data_list_still_works_with_summary_cache() {
    let fixture = fixture(|_| {});
    for _ in 0..2 {
        let (status, bytes) = call(
            &fixture.app,
            "GET",
            "/mh/games/bg_gameserver_plugin/friendData/origin",
            &[("nucleus_token", "token-b")],
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let response = data::GetFriendDataResponse::decode(&bytes[..]).unwrap();
        assert_eq!(response.friend_data.len(), 1);
        let friend_data = response.friend_data[0].friend_data.as_ref().unwrap();
        assert_eq!(friend_data.name.as_deref(), Some("Homer"));
        assert_eq!(friend_data.level, Some(5));
    }
}

#[tokio::test]
async fn protoland_raw_malformed_town_falls_back_to_decode_error() {
    // Zapnutý raw režim + poškozený drátový formát:
    // patch odmítne, dekódovací cesta vrátí 500 jako
    // dosud a poškozené bajty se klientovi nepošlou.
    let fixture = fixture(|config| config.protoland_raw_enabled = true);
    let land_path = fixture.data_dir.join("111").join("111.land");
    std::fs::write(&land_path, [0x12, 0xff, 0xff, 0x03, 0x01]).unwrap();
    let (status, bytes) = call(
        &fixture.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_ne!(bytes, vec![0x12, 0xff, 0xff, 0x03, 0x01]);
}

#[tokio::test]
async fn town_load_save_phases_are_measured() {
    let fixture = fixture(|_| {});
    // Uložení (včetně nahrávání těla) a načtení města
    // zaznamenají fáze do histogramu bez ID a obsahu.
    let town = data::LandMessage {
        id: Some("111".to_owned()),
        friend_data: Some(data::land_message::FriendData {
            name: Some("Homer".to_owned()),
            level: Some(6),
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec();
    let (status, _) = call(
        &fixture.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::from(town),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &fixture.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let rendered = crate::metrics::render(0);
    for label in [
        "town_phase_duration_ms",
        r#"operation="save""#,
        r#"phase="upload""#,
        r#"phase="decompress""#,
        r#"phase="write""#,
        r#"operation="load""#,
        r#"phase="read""#,
        r#"phase="encode""#,
    ] {
        assert!(rendered.contains(label), "chybí {label}");
    }
}

#[tokio::test]
async fn login_warms_town_cache_in_background() {
    use base64::Engine;
    let fixture = fixture(|_| {});
    assert!(fixture.state.town_cache.is_empty());
    let sig = format!(
        "{}.podpis",
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(r#"{"advertisingId":"device-warm"}"#)
    );
    let (status, _) = call(
        &fixture.app,
        "GET",
        &format!(
            "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={sig}"
        ),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Zahřátí běží na pozadí; město nového hráče se
    // objeví v cache bez GET protoland.
    for _ in 0..100 {
        if !fixture.state.town_cache.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!fixture.state.town_cache.is_empty());
}

#[test]
fn precache_warms_own_town_friends_and_dlc_index() {
    let fixture = fixture(|config| {
        config.town_viewer_cache_dir = config.data_directory.join("../town-viewer-cache");
        config.town_viewer_assets_dir = config.data_directory.join("../town-viewer-assets");
    });
    std::fs::create_dir_all(&fixture.state.config.dlc_directory).unwrap();
    assert!(fixture.state.town_cache.is_empty());
    assert!(fixture.state.town_viewer_dlc.ready().is_none());

    let homer = fixture.state.db.user_by_mayhem_id("111").unwrap().unwrap();
    let report = super::connect::precache_player_caches(&fixture.state, &homer);
    assert!(report.own_town, "{report:?}");
    assert_eq!(report.friends_total, 1);
    assert_eq!(report.friend_summaries, 1);
    // Vlastní město i město přítele jsou v cache před
    // prvním protoland/friendData požadavkem.
    assert_eq!(fixture.state.town_cache.len(), 2);

    // DLC indexace se rozběhne pre-cache voláním, ne až
    // otevřením town vieweru.
    let status = fixture.state.precache_dlc_index();
    assert!(matches!(status.state, "indexing" | "ready" | "empty"));
    for _ in 0..100 {
        if fixture.state.town_viewer_dlc.ready().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(fixture.state.town_viewer_dlc.ready().is_some());
}

#[test]
fn startup_precache_warms_towns_and_friend_summaries() {
    let fixture = fixture(|_| {});
    assert!(fixture.state.town_cache.is_empty());
    let (warmed, total) = fixture.state.precache_towns_at_startup();
    assert_eq!((warmed, total), (2, 2));
    assert_eq!(fixture.state.town_cache.len(), 2);
}

#[test]
fn startup_precache_reads_dlc_indexes() {
    let fixture = fixture(|_| {});
    let dlc_dir = fixture.state.config.dlc_directory.clone();
    std::fs::create_dir_all(dlc_dir.join("dlc")).unwrap();
    std::fs::write(
        dlc_dir.join("DLCIndex-Main.xml"),
        "<DlcIndex><Package><FileName val=\"Main:Package-1.zip\" /></Package></DlcIndex>",
    )
    .unwrap();
    std::fs::write(
        dlc_dir.join("dlc/DLCIndex-v4_69-r497432.xml"),
        "<DlcIndex><Package><FileName val=\"Main:Package-2.zip\" /></Package>         <Package><FileName val=\"Main:Package-3.zip\" /></Package></DlcIndex>",
    )
    .unwrap();
    let (indexes, packages) = fixture.state.precache_dlc_indexes();
    assert_eq!((indexes, packages), (2, 3));
}
