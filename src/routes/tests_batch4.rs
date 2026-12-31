//! Integrační testy dávky 4 (registrace, avatary a
//! bezpečnost za přepínačem): alias agerequirements,
//! čtvercové PNG avatary s ETag, autentizace čtení
//! přátel/pozvánek, rotace/odvolání tokenu, expirace
//! userdash cookie, vynucení WholeLandToken, CORS jen na
//! herní cesty a limit souběžnosti herních požadavků.

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use prost::Message;
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::{Config, FriendReadAuthMode};
use crate::db::{Database, UserRecord};
use crate::proto::data;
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
    let dir = std::env::temp_dir().join(format!("gsr-batch4-{}", uuid::Uuid::new_v4()));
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
    let db = Database::open_in_memory().unwrap();
    let homer = UserRecord {
        mayhem_id: Some("111".to_owned()),
        user_id: Some(1001),
        user_name: Some("Homer".to_owned()),
        user_email: Some("homer@example.com".to_owned()),
        user_access_token: Some("token-a".to_owned()),
        user_access_code: Some("code-a".to_owned()),
        whole_land_token: Some("land-token-a".to_owned()),
        ..Default::default()
    };
    db.insert_user(&homer).unwrap();
    db.insert_user(&UserRecord {
        mayhem_id: Some("222".to_owned()),
        user_id: Some(1002),
        user_name: Some("Marge".to_owned()),
        user_email: Some("marge@example.com".to_owned()),
        user_access_token: Some("token-b".to_owned()),
        user_access_code: Some("code-b".to_owned()),
        ..Default::default()
    })
    .unwrap();
    db.insert_friend("111", "222", "accepted", 1_700_000_000)
        .unwrap();
    db.insert_friend("222", "111", "accepted", 1_700_000_000)
        .unwrap();
    // Čekající pozvánka Marge -> Homer.
    db.insert_friend_ignore("222", "111", "pending", 1_700_000_100)
        .unwrap();
    let state = AppState::new(config, db, Arc::new(SessionManager::default()))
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
    body: Body,
) -> (StatusCode, HeaderMap, Vec<u8>) {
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

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn batch4_config_defaults_are_safe() {
    let config = Config::default();
    assert!(!config.age_requirements_ip_alias_enabled);
    assert_eq!(config.friend_read_auth_mode, FriendReadAuthMode::Log);
    assert_eq!(config.userdash_session_ttl_secs, 48 * 3600);
    assert!(!config.enforce_whole_land_token_on_save);
    assert!(config.trusted_proxies.is_empty());
    assert_eq!(config.game_request_timeout_secs, 120);
    assert_eq!(config.game_max_concurrent_requests, 256);
    let parsed: Config = toml::from_str(
        "friend_read_auth_mode = \"enforce\"\ntrusted_proxies = \"203.0.113.0/24\"\n",
    )
    .unwrap();
    assert_eq!(parsed.friend_read_auth_mode, FriendReadAuthMode::Enforce);
    assert!(
        !parsed
            .validate()
            .iter()
            .any(|issue| issue.contains("trusted_proxies")),
        "{:?}",
        parsed.validate()
    );
    let bad: Config = toml::from_str("trusted_proxies = \"proxy.example.com\"\n").unwrap();
    assert!(
        bad.validate()
            .iter()
            .any(|issue| issue.contains("trusted_proxies"))
    );
}

#[tokio::test]
async fn age_requirements_alias_off_by_default_on_returns_geo_shape() {
    let fx = fixture(|_| {});
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/rest/agerequirements/ip",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let fx = fixture(|config| config.age_requirements_ip_alias_enabled = true);
    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/rest/agerequirements/ip",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["geoAgeRequirements"]["country"], "NO");
    assert!(body["geoAgeRequirements"]["minLegalRegAge"].is_number());
}

#[tokio::test]
async fn avatar_default_png_sizes_etag_and_uploaded_square() {
    let fx = fixture(|_| {});
    // Výchozí avatar: PNG o požadované straně, ne SVG.
    let (status, headers, body) =
        call(&fx.app, "GET", "/avatar/111?size=64", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&body[16..20], &64u32.to_be_bytes());
    assert_eq!(&body[20..24], &64u32.to_be_bytes());
    let etag = headers["etag"].to_str().unwrap().to_owned();
    assert!(
        headers["cache-control"]
            .to_str()
            .unwrap()
            .contains("max-age=300")
    );
    // If-None-Match -> 304 bez těla.
    let (status, _, body) = call(
        &fx.app,
        "GET",
        "/avatar/111?size=64",
        &[("if-none-match", &etag)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    // Velikost i ze segmentu cesty.
    let (status, _, body) = call(&fx.app, "GET", "/avatar/111/128x128", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&body[16..20], &128u32.to_be_bytes());

    // Nahrané PNG (4x2) se servíruje jako čtverec.
    let image = crate::town_viewer_dlc::RgbaImage {
        width: 4,
        height: 2,
        pixels: [255, 0, 0, 255].repeat(8),
    };
    let png = crate::town_viewer_dlc::encode_png(&image);
    crate::avatar::store_avatar(&fx.state.config.data_directory, "111", &png).unwrap();
    let (status, headers, body) =
        call(&fx.app, "GET", "/avatar/111?size=32", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert_eq!(&body[16..20], &32u32.to_be_bytes());
    assert_eq!(&body[20..24], &32u32.to_be_bytes());

    // Nedekódovatelný JPEG se nikdy neservíruje v původní
    // podobě, ale jako výchozí PNG s ETag.
    let jpeg = b"\xff\xd8\xff\xe0rest-of-jpeg";
    crate::avatar::store_avatar(&fx.state.config.data_directory, "222", jpeg).unwrap();
    let (status, headers, body) = call(&fx.app, "GET", "/avatar/222", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert!(headers.contains_key("etag"));
}

#[tokio::test]
async fn avatar_origin_xml_list_then_image_legacy_multi_and_empty_id() {
    let fx = fixture(|_| {});
    // Nahraný progresivní JPEG (8x4) jako na VPS.
    use base64::Engine as _;
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAIBAQEBAQIBAQECAgICAgQDAgICAgUEBAMEBgUGBgYFBgYGBwkIBgcJBwYGCAsICQoKCgoKBggLDAsKDAkKCgr/2wBDAQICAgICAgUDAwUKBwYHCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgr/wgARCAAEAAgDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAj/xAAVAQEBAAAAAAAAAAAAAAAAAAAGCP/aAAwDAQACEAMQAAABmgVSg//EABUQAQEAAAAAAAAAAAAAAAAAAAAG/9oACAEBAAEFAqp//8QAGhEAAAcAAAAAAAAAAAAAAAAAAAMEBzeDs//aAAgBAwEBPwF35EW15Fj/xAAaEQAABwAAAAAAAAAAAAAAAAAAAwQHN4Oz/9oACAECAQE/AWSjFBbsYP/EABcQAAMBAAAAAAAAAAAAAAAAAAADgsH/2gAIAQEABj8CRWH/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/IX//2gAMAwEAAgADAAAAEAP/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAEDAQE/ED3/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAECAQE/EDf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/EAf/2Q==",
        )
        .unwrap();
    crate::avatar::store_avatar(&fx.state.config.data_directory, "111", &jpeg).unwrap();

    // První krok Origin protokolu: /avatars vrací XML
    // seznam s odkazem na obrázek, ne obrázek samotný;
    // size se v XML kroku ignoruje. Legacy dvojitá cesta
    // ze starší základny funguje stejně.
    for uri in [
        "/avatar/user/111/avatars?size=1",
        "/avatar/avatar/user/111/avatars?size=1",
    ] {
        let (status, headers, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers["content-type"], "text/xml; charset=UTF-8", "{uri}");
        assert_eq!(
            headers["cache-control"], "no-cache, no-store, must-revalidate",
            "{uri}"
        );
        let xml = text(&body);
        assert!(xml.contains("<users>"), "{uri}: {xml}");
        assert!(xml.contains("<userId>111</userId>"), "{uri}: {xml}");
        assert!(xml.contains("<typeName>premium</typeName>"), "{uri}: {xml}");
        assert!(
            xml.contains("<statusName>approved</statusName>"),
            "{uri}: {xml}"
        );
        assert!(
            xml.contains("<galleryName>default</galleryName>"),
            "{uri}: {xml}"
        );
        assert!(
            xml.contains("<link>http://127.0.0.1:4242/avatar/user/111/avatar.jpg</link>"),
            "{uri}: {xml}"
        );
    }

    // Druhý krok: odkaz z XML vede na funkční obrázek,
    // čtvercové PNG 256x256 s image/png i pod avatar.jpg.
    for uri in [
        "/avatar/user/111/avatar.jpg",
        "/avatar/avatar/user/111/avatar.jpg",
    ] {
        let (status, headers, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers["content-type"], "image/png", "{uri}");
        assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"), "{uri}");
        assert_eq!(&body[16..20], &256u32.to_be_bytes(), "{uri}");
        assert_eq!(&body[20..24], &256u32.to_be_bytes(), "{uri}");
        assert!(headers.contains_key("etag"), "{uri}");
    }

    // Více ID středníkem (seznam přátel): XML záznam pro
    // každé ID, i pro účet bez vlastního avataru (222).
    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/avatar/user/111;222/avatars?size=1",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/xml; charset=UTF-8");
    let xml = text(&body);
    assert_eq!(xml.matches("<user>").count(), 2, "{xml}");
    assert!(xml.contains("<userId>111</userId>"), "{xml}");
    assert!(xml.contains("<userId>222</userId>"), "{xml}");
    assert!(
        xml.contains("<link>http://127.0.0.1:4242/avatar/user/222/avatar.jpg</link>"),
        "{xml}"
    );
    // Účet bez avataru dostane na avatar.jpg výchozí
    // obrázek, ne 404.
    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/avatar/user/222/avatar.jpg",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Prázdné ID před přihlášením: XML s odkazem na
    // výchozí obrázek, ne 404; obrázek samotný taky 200.
    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/avatar/user//avatars?size=1",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "text/xml; charset=UTF-8");
    let xml = text(&body);
    assert!(xml.contains("<userId></userId>"), "{xml}");
    assert!(
        xml.contains("<link>http://127.0.0.1:4242/avatar/user//avatar.jpg</link>"),
        "{xml}"
    );
    let (status, headers, body) = call(
        &fx.app,
        "GET",
        "/avatar/user//avatar.jpg",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["content-type"], "image/png");
    assert!(body.starts_with(b"\x89PNG\r\n\x1a\n"));
}

#[tokio::test]
async fn friend_read_auth_log_allows_enforce_requires_owner_token() {
    // Výchozí log: bez tokenu projde jako dosud.
    let fx = fixture(|_| {});
    let (status, _, body) = call(&fx.app, "GET", "/mh/games/111/friends", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("222"), "{}", text(&body));
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/mh/games/111/invitations/inbound",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Enforce: bez tokenu i s cizím tokenem 401, vlastník OK.
    let fx = fixture(|config| config.friend_read_auth_mode = FriendReadAuthMode::Enforce);
    for path in [
        "/mh/games/111/friends",
        "/mh/games/111/invitations/inbound",
        "/mh/games/111/invitations/outbound",
        "/friends/111/friends",
        "/2/users/111/invitations/inbound",
    ] {
        let (status, _, _) = call(&fx.app, "GET", path, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} bez tokenu");
        let (status, _, _) = call(
            &fx.app,
            "GET",
            path,
            &[("nucleus_token", "token-b")],
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} cizí token");
        let (status, _, _) = call(
            &fx.app,
            "GET",
            path,
            &[("authorization", "Bearer token-a")],
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{path} vlastník");
    }
}

#[tokio::test]
async fn userdash_rotate_and_logout_all_revoke_old_token() {
    let fx = fixture(|_| {});
    let cookie = [("cookie", "userToken=token-a")];
    let (status, headers, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/rotateToken",
        &cookie,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", text(&body));
    let set_cookie = headers["set-cookie"].to_str().unwrap().to_owned();
    assert!(set_cookie.contains("Max-Age=172800"), "{set_cookie}");
    let new_token = set_cookie
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("userToken=")
        .unwrap()
        .to_owned();
    assert_ne!(new_token, "token-a");
    // Starý token neplatí, nový ano; starý code taky ne.
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &cookie,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let new_cookie = format!("userToken={new_token}");
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &[("cookie", &new_cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(fx.state.db.user_by_access_code("code-a").unwrap().is_none());

    // Odhlásit všude: cookie se maže a token přestane platit.
    let (status, headers, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/logoutAll",
        &[("cookie", &new_cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    let (status, _, _) = call(
        &fx.app,
        "GET",
        "/userdash/api/getAccountInfo",
        &[("cookie", &new_cookie)],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Bez přihlášení rotace ani logout-all nejde.
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/rotateToken",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_rotate_token_and_userdash_session_ttl() {
    let fx = fixture(|config| config.userdash_session_ttl_secs = 3600);
    // Login (bez SMTP/TSTO se kód nekontroluje) nastaví
    // Max-Age podle konfigurace.
    let (status, headers, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"homer@example.com","code":"123456"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=3600")
    );

    // Admin rotace zneplatní token hráče.
    let (status, _, body) = call(
        &fx.app,
        "POST",
        "/dashboard/api/users/rotate-token",
        &[
            ("x-admin-key", "test-admin-key"),
            ("content-type", "application/json"),
        ],
        Body::from(r#"{"mayhemId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", text(&body));
    assert!(!text(&body).contains("token-a"));
    assert!(
        fx.state
            .db
            .user_by_access_token("token-a")
            .unwrap()
            .is_none()
    );
    // Bez admina nejde.
    let (status, _, _) = call(
        &fx.app,
        "POST",
        "/dashboard/api/users/rotate-token",
        &[("content-type", "application/json")],
        Body::from(r#"{"mayhemId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // TTL 0 = cookie bez Max-Age.
    let fx = fixture(|config| config.userdash_session_ttl_secs = 0);
    let (status, headers, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"homer@example.com","code":"123456"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!headers["set-cookie"].to_str().unwrap().contains("Max-Age"));
}

#[tokio::test]
async fn whole_land_token_enforced_only_when_opted_in() {
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        ..Default::default()
    }
    .encode_to_vec();
    let path = "/mh/games/bg_gameserver_plugin/protoland/111";

    // Výchozí vypnuté: uložení bez hlavičky projde.
    let fx = fixture(|_| {});
    let (status, _, _) = call(
        &fx.app,
        "POST",
        path,
        &[("nucleus_token", "token-a")],
        Body::from(land.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Zapnuté: bez hlavičky i se špatnou 400, se správnou OK.
    let fx = fixture(|config| config.enforce_whole_land_token_on_save = true);
    let (status, _, _) = call(
        &fx.app,
        "POST",
        path,
        &[("nucleus_token", "token-a")],
        Body::from(land.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(
        &fx.app,
        "POST",
        path,
        &[("nucleus_token", "token-a"), ("land-update-token", "wrong")],
        Body::from(land.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = call(
        &fx.app,
        "POST",
        path,
        &[
            ("nucleus_token", "token-a"),
            ("land-update-token", "land-token-a"),
        ],
        Body::from(land),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn cors_only_on_game_paths_and_concurrency_limit() {
    let fx = fixture(|config| config.game_max_concurrent_requests = 1);
    // Herní cesta má CORS, dashboard/health ne.
    let (status, headers, _) =
        call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["access-control-allow-origin"], "*");
    for path in ["/health", "/dashboard", "/userdash", "/status.json"] {
        let (_, headers, _) = call(&fx.app, "GET", path, &[], Body::empty()).await;
        assert!(
            !headers.contains_key("access-control-allow-origin"),
            "{path} nemá mít CORS"
        );
    }
    // Preflight na herní cestě 204 s hlavičkami, jinde ne.
    let preflight = [
        ("origin", "https://example.com"),
        ("access-control-request-method", "POST"),
    ];
    let (status, headers, _) = call(
        &fx.app,
        "OPTIONS",
        "/mh/games/lobby/time",
        &preflight,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers["access-control-allow-origin"], "*");
    let (status, headers, _) =
        call(&fx.app, "OPTIONS", "/dashboard", &preflight, Body::empty()).await;
    assert_ne!(status, StatusCode::NO_CONTENT);
    assert!(!headers.contains_key("access-control-allow-origin"));

    // Limit souběžnosti: jediný permit drží test, herní
    // požadavek dostane 503; neherní cesta projde dál.
    let permit = fx
        .state
        .game_semaphore
        .as_ref()
        .unwrap()
        .clone()
        .try_acquire_owned()
        .unwrap();
    let (status, headers, _) =
        call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    let (status, _, _) = call(&fx.app, "GET", "/health", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    drop(permit);
    let (status, _, _) = call(&fx.app, "GET", "/mh/games/lobby/time", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}
