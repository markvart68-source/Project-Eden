//! Integrační testy herních rout Fáze 2 s dočasnou databází a daty.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use prost::Message;
use tower::ServiceExt;

use crate::app::{AppService, AppState, service};
use crate::config::Config;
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

fn user(mayhem_id: &str, user_id: i64, name: &str, token: &str) -> UserRecord {
    UserRecord {
        mayhem_id: Some(mayhem_id.to_owned()),
        user_id: Some(user_id),
        user_name: Some(name.to_owned()),
        user_access_token: Some(token.to_owned()),
        ..Default::default()
    }
}

fn fixture() -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-routes-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir.clone(),
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
        starting_donuts: 25,
        admin_key: "test-admin-key".to_owned(),
        ..Config::default()
    };

    let db = Database::open_in_memory().unwrap();
    // Hráč A s uloženým městem, hráč B přítel, hráč C cizí.
    let mut a = user("111", 1001, "Homer", "token-a");
    let land_path = data_dir.join("111").join("111.land");
    std::fs::create_dir_all(land_path.parent().unwrap()).unwrap();
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        friend_data: Some(data::land_message::FriendData {
            name: Some("Homer".to_owned()),
            level: Some(5),
            last_played_time: Some(123),
            ..Default::default()
        }),
        all_friend_actions_count: Some(data::land_message::FriendActionCount {
            time: Some(999),
            count: Some(3),
            ..Default::default()
        }),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    a.land_save_path = Some(land_path.to_string_lossy().into_owned());
    db.insert_user(&a).unwrap();
    db.insert_user(&user("222", 1002, "Marge", "token-b"))
        .unwrap();
    db.insert_user(&user("333", 1003, "Bart", "token-c"))
        .unwrap();
    db.insert_friend("111", "222", "accepted", 1_700_000_000)
        .unwrap();
    db.insert_friend("222", "111", "accepted", 1_700_000_000)
        .unwrap();

    let state = AppState::new(config, db, Arc::new(SessionManager::default()));
    let app = service(state.clone());
    Fixture { app, state, dir }
}

async fn call(
    app: &AppService,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("nucleus_token", token);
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

async fn call_admin(
    app: &AppService,
    method: &str,
    uri: &str,
    body: impl Into<Body>,
) -> (StatusCode, Vec<u8>) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("x-admin-key", "test-admin-key")
        .body(body.into())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

async fn call_gzip(
    app: &AppService,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-encoding", "gzip")
        .header("content-type", "application/x-protobuf");
    if let Some(token) = token {
        builder = builder.header("nucleus_token", token);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn land_token_and_roundtrip() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";

    // Bez tokenu a se špatným tokenem.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text(&body).contains("MISSING_VALUE"));
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        Some("spatny"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/999"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Vytvoření a kontrola WholeLandToken.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created = data::WholeLandTokenResponse::decode(body.as_slice()).unwrap();
    let whole_land_token = created.token.clone().unwrap();
    assert!(!whole_land_token.is_empty());
    assert_eq!(created.conflict, Some(false));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/checkToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let checked = data::WholeLandTokenResponse::decode(body.as_slice()).unwrap();
    assert_eq!(checked.token.as_deref(), Some(whole_land_token.as_str()));

    // Uložení a načtení vlastního města.
    let new_land = data::LandMessage {
        id: Some("111".to_owned()),
        debug_land: Some(true),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "PUT",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::from(new_land.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<WholeLandUpdateResponse/>"));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let loaded = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(loaded.id.as_deref(), Some("111"));
    assert_eq!(loaded.debug_land, Some(true));

    // Přítel smí město navštívit, cizí ne.
    let (status, _) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-b"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-c"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text(&body).contains("Invalid AcessToken"));

    // Neexistující uživatel → prázdný land (200), jako originál.
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/999"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let empty = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(empty.id.as_deref(), Some("999"));

    // Smazání tokenu: špatný token v těle → result false, správný → true.
    let wrong = data::DeleteTokenRequest {
        token: Some("jiny".to_owned()),
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/deleteToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::from(wrong.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        data::DeleteTokenResponse::decode(body.as_slice())
            .unwrap()
            .result,
        Some(false)
    );
    let right = data::DeleteTokenRequest {
        token: Some(whole_land_token),
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/deleteToken/111/protoWholeLandToken/"),
        Some("token-a"),
        Body::from(right.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        data::DeleteTokenResponse::decode(body.as_slice())
            .unwrap()
            .result,
        Some(true)
    );
}

#[tokio::test]
async fn currency_init_and_delta() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protocurrency/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let currency = data::CurrencyData::decode(body.as_slice()).unwrap();
    assert_eq!(currency.vc_balance, Some(25));
    assert_eq!(currency.vc_total_awarded, Some(25));

    let update = data::ExtraLandMessage {
        currency_delta: vec![data::extra_land_message::CurrencyDelta {
            id: Some(7),
            amount: Some(10),
            ..Default::default()
        }],
        // Push požadavek se přijme a jen spočítá do
        // diagnostiky; příjemce ani zpráva se neukládají.
        push_notification: vec![data::extra_land_message::PushNotification {
            to_player_id: Some("222".to_owned()),
            scheduled_in: Some(3600),
            template_name: Some("test".to_owned()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/extraLandUpdate/111/protoland/"),
        Some("token-a"),
        Body::from(update.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = data::ExtraLandResponse::decode(body.as_slice()).unwrap();
    assert_eq!(response.processed_currency_delta.len(), 1);
    assert_eq!(response.processed_currency_delta[0].id, Some(7));
    assert!(fx.state.diagnostics.telemetry_snapshot().iter().any(|row| {
        row.endpoint == "pushNotification" && row.kind == "requested" && row.count == 1
    }));

    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protocurrency/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let currency = data::CurrencyData::decode(body.as_slice()).unwrap();
    assert_eq!(currency.vc_balance, Some(35));
}

#[tokio::test]
async fn friends_and_invitations_flow() {
    let fx = fixture();

    for uri in [
        "/friends/111/friends",
        "/2/users/111/friends",
        "/mh/games/111/friends",
        "/friends/2/users/111/friends",
    ] {
        let (status, body) = call(&fx.app, "GET", uri, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["pagingInfo"]["totalSize"], 1, "{uri}");
        assert_eq!(json["entries"][0]["displayName"], "Marge", "{uri}");
        assert_eq!(json["entries"][0]["dateTime"], "2023-11-14T22:13:20.000Z");
    }

    // friendData přátel (B nemá land soubor, takže prázdné) a vlastní.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/friendData",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let own = data::GetFriendDataResponse::decode(body.as_slice()).unwrap();
    assert_eq!(own.friend_data.len(), 1);
    assert_eq!(
        own.friend_data[0]
            .friend_data
            .as_ref()
            .and_then(|d| d.name.as_deref()),
        Some("Homer")
    );

    // C pošle pozvánku A, A ji přijme, objeví se v seznamu přátel.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/friends/333/invitations/outbound/111",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/2/users/111/invitations/inbound",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"][0]["displayName"], "Bart");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/friends/333/invitations/outbound",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"][0]["displayName"], "Homer");

    let (status, _) = call(
        &fx.app,
        "POST",
        "/friends/111/invitations/inbound/333",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let (status, body) = call(&fx.app, "GET", "/friends/111/friends", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 2);

    // Odebrání přítele.
    let (status, _) = call(
        &fx.app,
        "DELETE",
        "/friends/111/friends/333",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&fx.app, "GET", "/friends/111/friends", None, Body::empty()).await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 1);
}

/// FriendData hned po aktivitě, sekvence jako reálný
/// klient: pozvánka (204 bez těla, jak klient čeká) ->
/// příjemce ji hned vidí v inbound -> přijetí (204) ->
/// obě strany hned dostanou friendData toho druhého
/// v GET friendData -> návštěva města vrátí LandMessage
/// s doplněnou friendData navštíveného i seznamem
/// návštěvníků. Tvar odpovědí se nemění, takže je klient
/// nemá důvod odmítnout; živé ověření na telefonu je
/// pořád potřeba po nasazení.
#[tokio::test]
async fn friend_data_immediate_after_activity() {
    let fx = fixture();

    // Bart (333) pozve Homera (111): přesně 204 a prázdné
    // tělo jako dosud, žádné přidané tělo, které by
    // klient mohl odmítnout.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/friends/333/invitations/outbound/111",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_empty());

    // Homer pozvánku hned vidí, bez nového přihlášení.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/2/users/111/invitations/inbound",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["entries"][0]["displayName"], "Bart");

    // Homer přijme: opět přesně 204 bez těla.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/friends/111/invitations/inbound/333",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(body.is_empty());

    // Hned po přijetí Homerovo GET friendData obsahuje
    // Barta (bez landu: minimální záznam jméno/úroveň 1)
    // i Marge a Bartovo GET friendData Homera s úrovní
    // z jeho města. Odpověď se dekóduje jako
    // GetFriendDataResponse, tedy tvar, který klient čte.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = data::GetFriendDataResponse::decode(body.as_slice()).unwrap();
    let bart = response
        .friend_data
        .iter()
        .find(|pair| pair.friend_id.as_deref() == Some("333"))
        .expect("Bart hned po přijetí ve friendData");
    let bart_data = bart.friend_data.as_ref().unwrap();
    assert_eq!(bart_data.name.as_deref(), Some("Bart"));
    assert_eq!(bart_data.level, Some(1));
    assert_eq!(bart.external_id.as_deref(), Some("333"));

    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-c"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = data::GetFriendDataResponse::decode(body.as_slice()).unwrap();
    let homer = response
        .friend_data
        .iter()
        .find(|pair| pair.friend_id.as_deref() == Some("111"))
        .expect("Homer hned po přijetí ve friendData");
    let homer_data = homer.friend_data.as_ref().unwrap();
    assert_eq!(homer_data.name.as_deref(), Some("Homer"));
    assert_eq!(homer_data.level, Some(5));

    // Uložené město bez friendData (jen userData úroveň):
    // návštěva Marge u Homera musí friendData doplnit
    // hned v odpovědi návštěvy, ne až v dalším GET.
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        user_data: Some(data::land_message::UserData {
            level: Some(7),
            ..Default::default()
        }),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state.town_cache.invalidate("111");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-b"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let visited = data::LandMessage::decode(body.as_slice()).unwrap();
    let visited_data = visited
        .friend_data
        .expect("friendData hned v odpovědi návštěvy");
    assert_eq!(visited_data.name.as_deref(), Some("Homer"));
    assert_eq!(visited_data.level, Some(7));
    assert!(
        visited
            .friend_list_data
            .iter()
            .any(|entry| entry.friend_id.as_deref() == Some("222")),
        "návštěvník Marge v seznamu návštěvníků"
    );
}

#[tokio::test]
async fn cancel_outbound_invitation_delete() {
    let fx = fixture();

    // C pozve B, pak pozvánku zruší přesně cestou, kterou
    // klient volá živě (dřív 405).
    let (status, _) = call(
        &fx.app,
        "POST",
        "/friends/333/invitations/outbound/222",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(
        &fx.app,
        "GET",
        "/friends/333/invitations/outbound",
        None,
        Body::empty(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 1);

    let (status, _) = call(
        &fx.app,
        "DELETE",
        "/friends/2/users/333/invitations/outbound/222",
        Some("token-c"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(
        &fx.app,
        "GET",
        "/friends/333/invitations/outbound",
        None,
        Body::empty(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 0);
    let (_, body) = call(
        &fx.app,
        "GET",
        "/2/users/222/invitations/inbound",
        None,
        Body::empty(),
    )
    .await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 0);

    // Idempotentní: opakované smazání i neexistující
    // pozvánka/účet vrací 204, ne chybu.
    for uri in [
        "/friends/2/users/333/invitations/outbound/222",
        "/friends/333/invitations/outbound/222/",
        "/mh/games/333/invitations/outbound/999",
        "/2/users/999/invitations/outbound/222",
    ] {
        let (status, _) = call(&fx.app, "DELETE", uri, Some("token-c"), Body::empty()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{uri}");
    }

    // Přijaté přátelství DELETE pozvánky nikdy nesmaže.
    let (status, _) = call(
        &fx.app,
        "DELETE",
        "/friends/2/users/111/invitations/outbound/222",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&fx.app, "GET", "/friends/111/friends", None, Body::empty()).await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pagingInfo"]["totalSize"], 1);
}

#[tokio::test]
async fn events_roundtrip_and_clear_on_save() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin/event/111/protoland/";

    let event = data::EventMessage {
        from_player_id: Some("222".to_owned()),
        to_player_id: Some("111".to_owned()),
        event_data: Some(data::event_message::EventData {
            display_name: Some("Marge".to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        base,
        Some("token-b"),
        Body::from(event.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<WholeLandUpdateResponse/>"));

    // GET eventů vyžaduje token vlastníka.
    let (status, _) = call(&fx.app, "GET", base, None, Body::empty()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&fx.app, "GET", base, Some("token-b"), Body::empty()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(&fx.app, "GET", base, Some("token-a"), Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let events = data::EventsMessage::decode(body.as_slice()).unwrap();
    assert_eq!(events.event.len(), 1);
    assert_eq!(events.event[0].from_player_id.as_deref(), Some("222"));
    assert!(events.event[0].id.is_some());

    // Uložení města eventy smaže.
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-a"),
        Body::from(land.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&fx.app, "GET", base, Some("token-a"), Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let events = data::EventsMessage::decode(body.as_slice()).unwrap();
    assert!(events.event.is_empty());
}

#[tokio::test]
async fn config_platform_and_telemetry() {
    let fx = fixture();

    let (status, body) = call(&fx.app, "GET", "/mh/gameplayconfig", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let gameplay = data::GameplayConfigResponse::decode(body.as_slice()).unwrap();
    assert!(!gameplay.item.is_empty());

    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let client = data::ClientConfigResponse::decode(body.as_slice()).unwrap();
    assert!(!client.items.is_empty());

    // Rychlé výhry z analýzy klienta: /custom aliasy
    // configů (s /mh i bez), prázdné offers a
    // telemetrylog místo 404.
    for path in [
        "/mh/gameplayconfig/custom",
        "/gameplayconfig/custom",
        "/mh/games/bg_gameserver_plugin/protoClientConfig/custom",
        "/games/bg_gameserver_plugin/protoClientConfig/custom",
    ] {
        let (status, body) = call(&fx.app, "GET", path, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(!body.is_empty(), "{path}");
    }
    for path in [
        "/mh/games/bg_gameserver_plugin/offers/",
        "/games/bg_gameserver_plugin/offers/123",
    ] {
        let (status, body) = call(&fx.app, "GET", path, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let offers = data::OffersResponseMessage::decode(body.as_slice()).unwrap();
        assert!(offers.offer_items.is_empty(), "{path}");
    }
    for path in [
        "/mh/games/bg_gameserver_plugin/telemetrylog/",
        "/games/bg_gameserver_plugin/telemetrylog/x",
    ] {
        let (status, _) = call(&fx.app, "POST", path, None, Body::from("{}")).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }

    let (status, body) = call(&fx.app, "GET", "/mh/games/lobby/time", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<epochMilliseconds>"));

    // Director
    let (status, _) = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/director/api/android/getDirectionByPackage?packageId=com.ea.game.simpsons4_row",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["clientId"], "simpsons4-android-client");
    assert_eq!(json["mdmAppKey"], "simpsons-4-android");
    assert_eq!(json["serverData"][0]["value"], "http://127.0.0.1:4242");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/director/api/ios/getDirectionByBundle?bundleId=com.ea.simpsons4",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["clientId"], "simpsons4-ios-client");

    // User platform
    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/getDeviceID",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deviceId"].as_str().unwrap().len(), 64);
    assert_eq!(json["resultCode"], 0);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/validateDeviceID?eadeviceid=abc",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["deviceId"], "abc");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/user/api/android/getAnonUid",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["uid"], 1_000_000_000_000_i64);

    // Telemetrie a tracking
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/clienttelemetry",
        None,
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.is_empty());
    let (status, body) = call(
        &fx.app,
        "POST",
        "/tracking/api/core/logEvent",
        None,
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");

    let log = data::ClientLogMessage {
        text: Some("test".to_owned()),
        ..Default::default()
    };
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/trackinglog",
        None,
        Body::from(log.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>OK</URI>"));
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/trackingmetrics",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&fx.app, "POST", "/mh/userstats", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn users_and_admin() {
    let fx = fixture();

    let (status, body) = call(
        &fx.app,
        "PUT",
        "/mh/users?applicationUserId=1001",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let message = data::UsersResponseMessage::decode(body.as_slice()).unwrap();
    assert_eq!(message.user.and_then(|u| u.user_id).as_deref(), Some("111"));

    let (status, _) = call(
        &fx.app,
        "PUT",
        "/mh/users?applicationUserId=1001",
        Some("token-b"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = call(&fx.app, "GET", "/mh/users", Some("token-a"), Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>/users/111</URI>"));

    // Admin inspect + reset timerů; bez klíče odmítnuto.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["id"], "111");
    assert_eq!(json["friendData"]["name"], "Homer");
    assert_eq!(json["full"]["id"], "111");

    let (status, body) = call_admin(
        &fx.app,
        "POST",
        "/mh/games/admin/resetTimers/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>OK</URI>"));

    let (status, body) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/111",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["allFriendActionsCount"]["time"], "0");
    assert_eq!(json["allFriendActionsCount"]["count"], 0);

    let (status, _) = call_admin(
        &fx.app,
        "GET",
        "/mh/games/admin/inspectLand/999",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn server_status_middleware() {
    let fx = fixture();
    fx.state.running.store(false, Ordering::Relaxed);

    let (status, body) = call(&fx.app, "GET", "/mh/games/lobby/time", None, Body::empty()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(text(&body).contains("503 Service Temporarily Unavailable"));

    let (status, _) = call(&fx.app, "GET", "/", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&fx.app, "GET", "/health", None, Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn save_land_rejects_invalid_and_empty_over_existing() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let original = std::fs::read(&land_path).unwrap();
    assert!(!original.is_empty());

    // Useknutý protobuf nesmí přepsat dobré město.
    let (status, _) = call(
        &fx.app,
        "PUT",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::from(vec![0x3a, 0xff, 0xff, 0x03, 0x01]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&land_path).unwrap(), original);

    // Prázdné tělo také ne.
    let (status, _) = call(
        &fx.app,
        "PUT",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read(&land_path).unwrap(), original);

    // Platné město projde a uloží se raw beze změny.
    let new_land = data::LandMessage {
        id: Some("111".to_owned()),
        debug_land: Some(true),
        ..Default::default()
    }
    .encode_to_vec();
    let (status, _) = call(
        &fx.app,
        "PUT",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::from(new_land.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&land_path).unwrap(), new_land);
}

#[tokio::test]
async fn client_469_startup_endpoints_with_trailing_slashes() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";

    // Přesná cesta klienta 4.69.5 včetně lomítka a force parametru.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("{base}/protoWholeLandToken/111/?force=1"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created = data::WholeLandTokenResponse::decode(body.as_slice()).unwrap();
    assert!(created.token.is_some_and(|token| !token.is_empty()));
    assert_eq!(created.conflict, Some(false));

    // trackinglog s lomítkem a pinEvents přijmou a vrátí OK XML.
    let log = data::ClientLogMessage::default().encode_to_vec();
    for uri in [
        format!("{base}/trackinglog/"),
        "/pinEvents".to_owned(),
        "/pinEvents/".to_owned(),
    ] {
        let (status, body) = call(&fx.app, "POST", &uri, None, Body::from(log.clone())).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(text(&body).contains("<URI>OK</URI>"), "{uri}");
    }

    // Registrace zařízení po načtení města, obě varianty cesty.
    for uri in ["/games/48302/devices", "/games/48302/devices/"] {
        let (status, body) = call(&fx.app, "POST", uri, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(text(&body), "{\"status\":\"ok\"}", "{uri}");
    }
}

#[tokio::test]
async fn gzip_town_save_trackinglog_and_clienttelemetry() {
    let fx = fixture();
    let base = "/mh/games/bg_gameserver_plugin";
    let land_path = fx.state.config.data_directory.join("111").join("111.land");
    let original = std::fs::read(&land_path).unwrap();

    // Klient 4.69.5 posílá město gzipované (reálný log alpha.18:
    // 400 invalid wire type 7). Po rozbalení se uloží raw
    // protobuf a zpětné načtení vrátí stejné město.
    let new_land = data::LandMessage {
        id: Some("111".to_owned()),
        debug_land: Some(true),
        ..Default::default()
    }
    .encode_to_vec();
    let (status, _) = call_gzip(
        &fx.app,
        "POST",
        &format!("{base}/protoland/111/"),
        Some("token-a"),
        gzip(&new_land),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&land_path).unwrap(), new_land);
    let (status, body) = call(
        &fx.app,
        "GET",
        &format!("{base}/protoland/111"),
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let loaded = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(loaded.debug_land, Some(true));

    // Poškozený gzip i neplatný protobuf dál 400 a město beze změny.
    for bad in [
        vec![0x1f, 0x8b, 1, 2, 3],
        gzip(&[0x3a, 0xff, 0xff, 0x03, 0x01]),
    ] {
        let (status, _) = call_gzip(
            &fx.app,
            "POST",
            &format!("{base}/protoland/111/"),
            Some("token-a"),
            bad,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(std::fs::read(&land_path).unwrap(), new_land);
    }
    assert_ne!(original, new_land);

    // trackinglog gzip i prostý, nikdy 500 ani na smetí.
    let log = data::ClientLogMessage {
        text: Some("test".to_owned()),
        ..Default::default()
    }
    .encode_to_vec();
    let (status, body) = call_gzip(
        &fx.app,
        "POST",
        &format!("{base}/trackinglog/"),
        None,
        gzip(&log),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("<URI>OK</URI>"));
    for bad in [vec![0xff, 0xfe, 0xfd], gzip(&[0xff, 0xfe])] {
        let (status, _) =
            call_gzip(&fx.app, "POST", &format!("{base}/trackinglog/"), None, bad).await;
        assert_eq!(status, StatusCode::OK);
    }

    // clienttelemetry obě varianty cesty (lomítko dřív 404).
    for uri in ["/mh/clienttelemetry", "/mh/clienttelemetry/"] {
        let (status, body) = call(&fx.app, "POST", uri, None, Body::from("{}")).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.is_empty(), "{uri}");
    }
}

/// Dávka 1 z analýzy klienta: stub link, trailing-slash
/// aliasy, clamp stránkování přátel, hledání personas,
/// ochrana eventů proti traversal, agregace neznámých
/// cest, počítadla telemetrie a varování v dashboardu.
#[tokio::test]
async fn batch1_link_stub_slashes_paging_personas_events_diagnostics() {
    let fx = fixture();

    // 1) Stub POST /mh/link/{mayhemId}/users: XML OK,
    //    bez změny stavu (žádný nový uživatel).
    let users_before = fx.state.db.user_count().unwrap();
    for uri in ["/mh/link/111/users", "/mh/link/111/users/"] {
        let (status, body) = call(&fx.app, "POST", uri, None, Body::from("{}")).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(text(&body).contains("<URI>OK</URI>"), "{uri}");
    }
    assert_eq!(fx.state.db.user_count().unwrap(), users_before);

    // 3) Trailing-slash aliasy podle živého logu.
    for (method, uri) in [
        ("GET", "/mh/games/lobby/time/"),
        (
            "GET",
            "/director/api/android/getDirectionByPackage/?packageId=com.ea.game.simpsons4_row",
        ),
        ("GET", "/proxy/identity/geoagerequirements/"),
        ("GET", "/proxy/identity/personas/?displayName=Homer"),
        ("GET", "/friends/111/friends/"),
        ("GET", "/mh/games/111/friends/"),
        ("GET", "/2/users/111/friends/"),
        ("GET", "/friends/111/invitations/inbound/"),
        ("POST", "/mh/games/bg_gameserver_plugin/friendData/"),
        ("GET", "/mh/games/bg_gameserver_plugin/friendData/origin/"),
    ] {
        let (status, _) = call(&fx.app, method, uri, Some("token-a"), Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}");
    }
    // connect aliasy (auth bez sig vrací chybu, ale ne 404).
    let (status, _) = call(&fx.app, "GET", "/connect/auth/", None, Body::empty()).await;
    assert_ne!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&fx.app, "GET", "/connect/tokeninfo/", None, Body::empty()).await;
    assert_ne!(status, StatusCode::NOT_FOUND);

    // 4) Clamp stránkování přátel: záporné/obří hodnoty.
    for uri in [
        "/friends/111/friends?start=-5&count=-1",
        "/friends/111/friends?start=999999999&count=999999",
        "/friends/111/friends?start=abc&count=xyz",
    ] {
        let (status, body) = call(&fx.app, "GET", uri, None, Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        let json: serde_json::Value = serde_json::from_str(&text(&body)).unwrap();
        let offset = json["pagingInfo"]["offset"].as_i64().unwrap();
        assert!((0..=1_000_000).contains(&offset), "{uri}: {json}");
        assert!(json["entries"].as_array().unwrap().len() <= 100, "{uri}");
    }
    assert_eq!(
        super::friends::clamp_friends_paging(Some(-1), Some(0)),
        (0, 1)
    );
    assert_eq!(
        super::friends::clamp_friends_paging(Some(9_999_999), Some(9_999)),
        (1_000_000, 100)
    );
    assert_eq!(super::friends::clamp_friends_paging(None, None), (0, 100));

    // 4) Personas: e-mail se nevrací jako displayName,
    //    LIKE znaky se escapují, samotné * se odmítne.
    let mut mail_user = user("444", 1004, "homer@example.cz", "token-d");
    mail_user.user_email = Some("homer@example.cz".to_owned());
    fx.state.db.insert_user(&mail_user).unwrap();
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=homer%40example.cz",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = text(&body);
    assert!(!body.contains("homer@example.cz"), "{body}");
    assert!(body.contains("\"displayName\":\"user\""), "{body}");
    // % není zástupný znak: nic nenajde (dřív výpis všech).
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=%25*",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&text(&body)).unwrap();
    assert_eq!(json["personas"]["persona"].as_array().unwrap().len(), 0);
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=*",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // Wildcard hledání podle jména dál funguje.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=Hom*",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(text(&body).contains("Homer"));

    // 5) Eventy: traversal v URL i v těle nic nezapíše
    //    mimo datový adresář; GET bez tokenu vlastníka
    //    (dávka 3) odmítne.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/event/..%2F..%2Fsecret/protoland/",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let evil = data::EventMessage {
        to_player_id: Some("../../evil".to_owned()),
        from_player_id: Some("111".to_owned()),
        ..Default::default()
    }
    .encode_to_vec();
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/event/111/protoland/",
        Some("token-a"),
        Body::from(evil),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!fx.dir.join("evil.events").exists());
    assert!(!fx.state.config.data_directory.join("evil").exists());

    // 2+6+7) Neznámé cesty, telemetrie a varování
    // v dashboard API (General statistiky).
    let (status, _) = call(
        &fx.app,
        "GET",
        "/neznamy/3042000000000000/cesta?token=tajny",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&fx.app, "POST", "/pinEvents", None, Body::from("{}")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &fx.app,
        "POST",
        "/games/48302/devices",
        None,
        Body::from("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = call_admin(
        &fx.app,
        "GET",
        "/dashboard/api/general/statistics",
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_str(&text(&body)).unwrap();
    let unknown = json["unknownRoutes"].as_array().unwrap();
    assert!(
        unknown.iter().any(|row| row["method"] == "GET"
            && row["path"] == "/neznamy/{id}/cesta"
            && row["count"].as_u64().unwrap() >= 1
            && row["last_seen"].as_i64().unwrap() > 0),
        "{json}"
    );
    assert!(!text(&body).contains("tajny"), "query nesmí do agregace");
    let telemetry = json["telemetry"].as_array().unwrap();
    assert!(
        telemetry
            .iter()
            .any(|row| row["endpoint"] == "pinEvents" && row["count"].as_u64().unwrap() >= 1),
        "{json}"
    );
    assert!(
        telemetry
            .iter()
            .any(|row| row["endpoint"] == "devices" && row["count"].as_u64().unwrap() >= 1),
        "{json}"
    );
    let warnings = json["configWarnings"].as_array().unwrap();
    let codes: Vec<&str> = warnings.iter().filter_map(|w| w["code"].as_str()).collect();
    assert!(
        codes.contains(&"verification_code_not_checked"),
        "{codes:?}"
    );
    assert!(codes.contains(&"dashboard_http"), "{codes:?}");
}

#[tokio::test]
async fn batch3_friends_events_hardening() {
    let fx = fixture();
    // friendData GET: Marge (222) nemá land, přesto se vrátí
    // s minimálními daty; řazení deterministické.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let response = data::GetFriendDataResponse::decode(body.as_slice()).unwrap();
    assert_eq!(response.friend_data.len(), 1);
    assert_eq!(response.friend_data[0].friend_id.as_deref(), Some("222"));
    // externalId shodné s userId/personaId seznamu přátel,
    // jinak klient přítele ukáže jako Neighbor i Origin
    // Friends not in game zároveň.
    assert_eq!(response.friend_data[0].external_id.as_deref(), Some("222"));
    let friend_data = response.friend_data[0].friend_data.as_ref().unwrap();
    assert_eq!(friend_data.name.as_deref(), Some("Marge"));
    assert_eq!(friend_data.level, Some(1));

    // Pozvánka přes UserId cíle (1003 = Bart) se uloží na MayhemId;
    // sám sobě a neexistující cíl se odmítnou.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-a"),
        Body::from(r#"{"personaId":1003}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "pending");
    assert_eq!(
        fx.state.db.friend_status("111", "333").unwrap().as_deref(),
        Some("pending")
    );
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-a"),
        Body::from(r#"{"toId":"1001"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/friendData/origin",
        Some("token-a"),
        Body::from(r#"{"toId":"9999"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(fx.state.db.friend_status("111", "9999").unwrap(), None);

    // Event s cizím fromPlayerId (token Marge, tělo tvrdí Homer)
    // se odmítne; se správným odesílatelem projde a vlastník
    // vidí počet akcí i ve vlastním městě.
    let base = "/mh/games/bg_gameserver_plugin/event/111/protoland/";
    let spoofed = data::EventMessage {
        from_player_id: Some("111".to_owned()),
        to_player_id: Some("111".to_owned()),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        base,
        Some("token-b"),
        Body::from(spoofed.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let legit = data::EventMessage {
        from_player_id: Some("1002".to_owned()),
        to_player_id: Some("1001".to_owned()),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        base,
        Some("token-b"),
        Body::from(legit.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let land = data::LandMessage::decode(body.as_slice()).unwrap();
    let count = land.all_friend_actions_count.unwrap();
    assert_eq!(count.count, Some(1));
}

#[tokio::test]
async fn fake_friend_protoland_no_400_no_rewards_no_leak() {
    let fx = fixture();

    // GET event protoland pro fake friend / neexistující id
    // s platným tokenem: prázdný EventsMessage místo 400
    // (klient se takhle ptá i pro falešného přítele).
    for fake_id in ["fakefriend", "0", "999999"] {
        let (status, body) = call(
            &fx.app,
            "GET",
            &format!("/mh/games/bg_gameserver_plugin/event/{fake_id}/protoland/"),
            Some("token-a"),
            Body::empty(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{fake_id}");
        let events = data::EventsMessage::decode(body.as_slice()).unwrap();
        assert!(events.event.is_empty(), "{fake_id}");
    }
    // Bez platného tokenu dál 400 a existující cizí hráč
    // své eventy cizímu tokenu nevydá (žádný únik).
    let (status, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/event/fakefriend/protoland/",
        None,
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/event/222/protoland/",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // POST akce na fake friend se tiše zahodí (úspěch pro
    // klienta, nic se neuloží a žádné odměny nevzniknou).
    let event = data::EventMessage {
        from_player_id: Some("111".to_owned()),
        to_player_id: Some("fakefriend".to_owned()),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/event/fakefriend/protoland/",
        Some("token-a"),
        Body::from(event.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/event/111/protoland/",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        data::EventsMessage::decode(body.as_slice())
            .unwrap()
            .event
            .is_empty()
    );

    // GET protoland fake friend: prázdné město bez
    // vymyšleného fakeFriendData.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/fakefriend",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let land = data::LandMessage::decode(body.as_slice()).unwrap();
    assert_eq!(land.id.as_deref(), Some("fakefriend"));
    assert!(land.fake_friend_data.is_none());

    // fakeFriendData uložené klientem ve vlastním městě je
    // passthrough: server ho zachová, sám ho nevytváří.
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        fake_friend_data: Some(data::land_message::FakeFriendData {
            town_level: Some(7),
            building: Some("ExampleBuilding".to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (status, _) = call(
        &fx.app,
        "POST",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-a"),
        Body::from(land.encode_to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        Some("token-a"),
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let land = data::LandMessage::decode(body.as_slice()).unwrap();
    let fake = land.fake_friend_data.expect("passthrough fakeFriendData");
    assert_eq!(fake.town_level, Some(7));
    assert_eq!(fake.building.as_deref(), Some("ExampleBuilding"));
}
