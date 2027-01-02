//! Integrační testy Fáze 3 (connect, probe, identity, návštěvy).

use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use serde_json::Value;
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

fn fixture() -> Fixture {
    fixture_with(|_| {})
}

fn fixture_with(configure: impl FnOnce(&mut Config)) -> Fixture {
    let dir = std::env::temp_dir().join(format!("gsr-auth-{}", uuid::Uuid::new_v4()));
    let data_dir = dir.join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut config = Config {
        ip: "127.0.0.1".to_owned(),
        data_directory: data_dir,
        configs_directory: manifest.join("configs"),
        directions_directory: manifest.join("directions"),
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

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

fn sig(payload: &str) -> String {
    format!("{}.podpis", URL_SAFE_NO_PAD.encode(payload))
}

#[tokio::test]
async fn probe_returns_empty_body() {
    let fx = fixture();
    for uri in ["/probe", "/probe/"] {
        let (status, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(body.is_empty(), "{uri}");
    }
}

#[tokio::test]
async fn anonymous_connect_token_and_tokeninfo_flow() {
    let fx = fixture();
    let auth_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-1"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let first = json(&body);
    let code = first["code"].as_str().unwrap().to_owned();
    let token = first["lnglv_token"].as_str().unwrap().to_owned();
    assert!(!code.is_empty() && !token.is_empty());

    // Stejné zařízení dostane stejný účet, nový se nevytvoří.
    let (status, body) = call(&fx.app, "GET", &auth_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body), first);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);
    // Session se při přihlášení sleduje.
    assert_eq!(fx.state.sessions.active_player_count(), 1);

    // Výměna code za access_token + podepsaný id_token.
    let (status, body) = call(
        &fx.app,
        "POST",
        &format!("/connect/token?grant_type=authorization_code&code={code}"),
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let tokens = json(&body);
    assert_eq!(tokens["access_token"], token);
    assert_eq!(tokens["token_type"], "Bearer");
    assert_eq!(tokens["refresh_token"], "NotImplemented");
    assert_eq!(tokens["expires_in"], 368_435_455);

    let id_token = tokens["id_token"].as_str().unwrap();
    let mut validation = jsonwebtoken::Validation::default();
    validation.set_audience(&["simpsons4-android-client"]);
    validation.set_issuer(&["accounts.ea.com"]);
    let decoded = jsonwebtoken::decode::<Value>(
        id_token,
        &jsonwebtoken::DecodingKey::from_secret(fx.state.config.jwt_secret.as_bytes()).unwrap(),
        &validation,
    )
    .unwrap();
    assert_eq!(decoded.claims["pid_id"], "1001");
    assert_eq!(decoded.claims["persona_id"], 1001);
    assert_eq!(decoded.claims["pid_type"], "AUTHENTICATOR_ANONYMOUS");
    assert_eq!(
        decoded.claims["exp"].as_i64().unwrap() - decoded.claims["iat"].as_i64().unwrap(),
        368_435_455
    );

    // tokeninfo s volitelnými hlavičkami.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/tokeninfo",
        &[
            ("access_token", &token),
            ("x-check-underage", "true"),
            ("x-include-authenticators", "true"),
            ("x-include-stopprocess", "true"),
            ("x-include-tid", "true"),
        ],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let info = json(&body);
    assert_eq!(info["client_id"], "long_live_token");
    assert_eq!(info["pid_id"], "1001");
    assert_eq!(info["is_underage"], false);
    assert_eq!(info["stopProcess"], "OFF");
    assert_eq!(info["telemetry_id"], 1001);
    assert_eq!(info["authenticators"].as_array().unwrap().len(), 1);

    // Chybové větve.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/connect/token?grant_type=authorization_code&code=neexistuje",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code&authenticator_login_type=neznamy",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Unknown authenticator_login_type");
}

#[tokio::test]
async fn email_connect_and_ea_account_login() {
    let fx = fixture();
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code%20lnglv_token&email=Homer@Example.cz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let created = json(&body);
    let user = fx
        .state
        .db
        .user_by_email("Homer@Example.cz")
        .unwrap()
        .unwrap();
    assert!(user.user_name.unwrap().starts_with("homer_"));
    assert_eq!(user.mayhem_id.as_deref(), Some("2001"));

    // EA account login přes sig; bez SMTP se cred nekontroluje.
    let login_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"Homer@Example.cz","cred":12345,"advertisingId":"device-9"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &login_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body), created);
    let user = fx
        .state
        .db
        .user_by_email("Homer@Example.cz")
        .unwrap()
        .unwrap();
    assert_eq!(user.advertising_id.as_deref(), Some("device-9"));

    // Neznámý e-mail a chybějící sig.
    let uri = format!(
        "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"nikdo@example.cz"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Missing field: sig");
}

fn seed_user(fx: &Fixture, mayhem_id: &str, user_id: i64, name: &str, token: &str) {
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some(mayhem_id.to_owned()),
            user_id: Some(user_id),
            user_name: Some(name.to_owned()),
            user_email: Some(format!("{name}@example.cz")),
            user_access_token: Some(token.to_owned()),
            ..Default::default()
        })
        .unwrap();
}

#[tokio::test]
async fn identity_personas_geo_links_and_progreg() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");

    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let personas = json(&body);
    assert_eq!(personas["personas"]["persona"][0]["displayName"], "Homer");
    assert_eq!(
        personas["personas"]["persona"][0]["namespaceName"],
        "cem_ea_id"
    );

    // Špatný token a chybějící hlavička.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[("authorization", "Bearer spatny")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Tokens do not match");
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/1001/personas",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Anonymní varianta + prázdné pid.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids/me/personas/1001",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["persona"]["anonymousId"], "user");
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/pids//personas",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        json(&body)["personas"]["persona"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Hledání přátel ve hře podle username: přesné,
    // částečné i wildcard, bez ohledu na velikost
    // písmen, přes alias parametru i přesný e-mail.
    for uri in [
        "/proxy/identity/personas?displayName=Homer",
        "/proxy/identity/personas?displayName=homer",
        "/proxy/identity/personas?displayName=hom",
        "/proxy/identity/personas?displayName=omer",
        "/proxy/identity/personas?username=HOM",
        "/proxy/identity/personas?displayName=Hom*",
        "/proxy/identity/personas?displayName=homer@example.cz",
    ] {
        let (status, body) = call(&fx.app, "GET", uri, &[], Body::empty()).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(json(&body)["personas"]["persona"][0]["mayhemId"], "111");
    }
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/personas?displayName=Nikdo",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        json(&body)["personas"]["persona"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Geo/age a links.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/geoagerequirements",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["geoAgeRequirements"]["country"], "NO");
    assert_eq!(json(&body)["geoAgeRequirements"]["minLegalRegAge"], 13);

    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/links",
        &[("authorization", "Bearer token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        json(&body)["pidGamePersonaMappings"]["pidGamePersonaMapping"][0]["personaId"],
        1001
    );

    // progreg/code bez SMTP/TSTO/fallbacku: jasná 503.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-a")],
        Body::from(r#"{"codeType":"EMAIL","email":"Homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        json(&body)["message"],
        "Verification code delivery is not configured"
    );
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-a")],
        Body::from(r#"{"codeType":"SMS","email":"Homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Invalid codeType");
}

#[tokio::test]
async fn identity_invitations_flow() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");
    seed_user(&fx, "222", 1002, "Marge", "token-b");

    // Homer pozve Marge přes identity invitations jen
    // podle username (bez ohledu na velikost písmen).
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/invitations",
        &[("nucleus_token", "token-a")],
        Body::from(r#"{"username":"marge"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "pending");

    // Marge vidí příchozí, Homer odchozí.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/inbound",
        &[("nucleus_token", "token-b")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let inbound = json(&body);
    assert_eq!(inbound["pagingInfo"]["totalSize"], 1);
    assert_eq!(inbound["entries"][0]["displayName"], "Homer");
    let (status, body) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/outbound",
        &[("nucleus_token", "token-a")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["entries"][0]["displayName"], "Marge");

    // Marge potvrdí, pak Homera smaže.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/confirmInvitation",
        &[("nucleus_token", "token-b")],
        Body::from(r#"{"fromId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["status"], "accepted");
    assert!(fx.state.db.is_accepted_friend("111", "222").unwrap());

    let (status, _) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/deleteFriend",
        &[("nucleus_token", "token-b")],
        Body::from(r#"{"friendId":"111"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!fx.state.db.is_accepted_friend("111", "222").unwrap());

    // inviteFriend vrací XML, neznámý friends endpoint 404.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/friends/inviteFriend",
        &[("nucleus_token", "token-a")],
        Body::from(r#"{"toId":"222"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        String::from_utf8(body)
            .unwrap()
            .contains("<status>pending</status>")
    );
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/friends/neexistuje",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Bez tokenu 401.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/proxy/identity/invitations/inbound",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn friend_land_visit_is_recorded() {
    let fx = fixture();
    seed_user(&fx, "111", 1001, "Homer", "token-a");
    seed_user(&fx, "222", 1002, "Marge", "token-b");
    fx.state
        .db
        .insert_friend("222", "111", "accepted", 1)
        .unwrap();
    fx.state
        .db
        .insert_friend("111", "222", "accepted", 1)
        .unwrap();

    // Homerovo město na disku.
    let land_dir = fx.state.config.data_directory.join("111");
    std::fs::create_dir_all(&land_dir).unwrap();
    let land_path = land_dir.join("111.land");
    let land = data::LandMessage {
        id: Some("111".to_owned()),
        ..Default::default()
    };
    std::fs::write(&land_path, land.encode_to_vec()).unwrap();
    fx.state
        .db
        .update_land_save_path("111", &land_path.to_string_lossy())
        .unwrap();

    // Marge navštíví Homerovo město.
    let (status, body) = call(
        &fx.app,
        "GET",
        "/mh/games/bg_gameserver_plugin/protoland/111",
        &[("nucleus_token", "token-b")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let decoded = data::LandMessage::decode(body.as_slice()).unwrap();
    assert!(
        decoded
            .friend_list_data
            .iter()
            .any(|f| f.friend_id.as_deref() == Some("222"))
    );
    let visitors = crate::friend_visits::get_friend_visitors(&fx.state.db, "111", 50);
    assert_eq!(visitors.len(), 1);
    assert_eq!(visitors[0].visitor_mayhem_id, "222");
}

async fn tsto_mock(code: i64) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = Arc::clone(&requests);
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured = Arc::clone(&captured);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0_u8; 8192];
                let read = socket.read(&mut buf).await.unwrap_or(0);
                captured
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..read]).into_owned());
                let request_text = captured.lock().unwrap().last().cloned().unwrap_or_default();
                let body = if request_text.contains("/api/auth/generateCode") {
                    "{\"status\":200,\"generated\":true,\"active\":true,\"replaced\":false,\"partner\":true,\"message\":\"Authentication code generated\",\"target\":\"email\",\"lasts\":120,\"delivery\":{\"requested\":\"email\",\"actual\":\"email\",\"sent\":true,\"attempts\":1,\"fallback\":false}}".to_owned()
                } else if request_text.contains("/api/auth/validateCode") {
                    let valid = request_text.contains(&format!(r#""code":"{code}""#));
                    format!(
                        "{{\"status\":200,\"valid\":{valid},\"active\":false,\"message\":\"Authentication code validated\"}}"
                    )
                } else {
                    format!(
                        "{{\"status\":200,\"message\":\"Authentication code sent successfully\",\"target\":\"email\",\"code\":\"{code}\"}}"
                    )
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), requests)
}

fn tsto_fixture(base_url: String) -> Fixture {
    fixture_with(move |config| {
        config.use_tsto_api = true;
        config.tsto_api_key = "test-key".to_owned();
        config.tsto_api_team = "Project Eden Test".to_owned();
        config.tsto_api_base_url = base_url;
    })
}

#[tokio::test]
async fn game_registration_dedupes_converts_anonymous_and_code_is_one_time() {
    let (base_url, requests) = tsto_mock(24680).await;
    let fx = tsto_fixture(base_url);

    // Anonymní účet zařízení a jeho město.
    let anon_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-reg"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &anon_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let anon = json(&body);
    let anon_user = fx
        .state
        .db
        .user_by_advertising_id("device-reg")
        .unwrap()
        .unwrap();
    let mayhem_id = anon_user.mayhem_id.clone().unwrap();
    let land_path = PathBuf::from(anon_user.land_save_path.clone().unwrap());
    std::fs::write(&land_path, b"anonymous-town-marker").unwrap();

    // Registrace ve hře převede anonymní účet, město i tokeny zůstanou.
    let register_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&prog_reg=true&email=Homer%40Example.cz&dob=1980-01-01&sig={}",
        sig(r#"{"advertisingId":"device-reg"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &register_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(json(&body), anon);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);
    let registered = fx
        .state
        .db
        .user_by_email("homer@example.cz")
        .unwrap()
        .unwrap();
    assert_eq!(registered.mayhem_id.as_deref(), Some(mayhem_id.as_str()));
    assert_eq!(std::fs::read(&land_path).unwrap(), b"anonymous-town-marker");
    assert!(registered.user_cred.is_none(), "kód nesmí být v DB čitelně");
    assert!(
        fx.state
            .db
            .verification_code_state("homer@example.cz")
            .unwrap()
            .is_some()
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    let request = requests.lock().unwrap()[0].clone();
    // Všechny parametry jdou v query, tělo se neposílá
    // (živý test: tělo vrací 400 Missing emailAddress).
    assert!(request.contains("/api/auth/sendCode?apikey="), "{request}");
    assert!(
        request.contains("emailAddress=homer%40example.cz"),
        "{request}"
    );
    // Název týmu z konfigurace jde jako teamName v query.
    assert!(request.contains("teamName=Project+Eden+Test"), "{request}");
    assert!(request.contains("username="), "{request}");

    // Opakovaná registrace se stejnou vazbou nevytvoří účet,
    // bez vazby tokeny existujícího účtu nevydá.
    let (status, _) = call(&fx.app, "GET", &register_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);
    let (status, body) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code&prog_reg=true&email=homer@example.cz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(json(&body)["message"], "Email already in use");
    assert_eq!(fx.state.db.user_count().unwrap(), 1);

    // Špatný kód neprojde, správný jen jednou.
    for (cred, expected) in [
        (11111, StatusCode::BAD_REQUEST),
        (24680, StatusCode::OK),
        (24680, StatusCode::BAD_REQUEST),
    ] {
        let uri = format!(
            "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_ea_account&sig={}",
            sig(&format!(
                r#"{{"email":"homer@example.cz","cred":{cred},"advertisingId":"device-reg"}}"#
            ))
        );
        let (status, _) = call(&fx.app, "GET", &uri, &[], Body::empty()).await;
        assert_eq!(status, expected, "cred={cred}");
    }

    // Audit bez e-mailu a kódu.
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(audit.iter().any(|e| e.action == "registration"));
    assert!(
        audit
            .iter()
            .all(|e| !e.detail.contains("homer@example.cz") && !e.detail.contains("24680"))
    );
}

fn merge_town_bytes(mayhem_id: &str, level: u32) -> Vec<u8> {
    data::LandMessage {
        id: Some(mayhem_id.to_owned()),
        friend_data: Some(data::land_message::FriendData {
            level: Some(level as i32),
            ..Default::default()
        }),
        user_data: Some(data::land_message::UserData {
            level: Some(level),
            ..Default::default()
        }),
        building_data: vec![data::land_message::BuildingData {
            header: Some(data::land_message::EntityHeader { id: Some(1) }),
            building: Some(1),
            build_state: Some(5),
            ..Default::default()
        }],
        ..Default::default()
    }
    .encode_to_vec()
}

#[tokio::test]
async fn existing_email_login_merges_anonymous_town_after_code() {
    let (base_url, _requests) = tsto_mock(24680).await;
    let fx = tsto_fixture(base_url);

    // Anonymní město zařízení, úroveň 4.
    let anon_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-merge"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &anon_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let anon = fx
        .state
        .db
        .anonymous_user_by_advertising_id("device-merge")
        .unwrap()
        .unwrap();
    let anon_id = anon.mayhem_id.clone().unwrap();
    let anon_land = PathBuf::from(anon.land_save_path.clone().unwrap());
    let anon_town = merge_town_bytes(&anon_id, 4);
    std::fs::write(&anon_land, &anon_town).unwrap();
    std::fs::write(
        anon_land.parent().unwrap().join("donuts.txt"),
        "balance=42\n",
    )
    .unwrap();

    // Registrovaný účet vznikl zvlášť. Reálný klient při
    // prog_reg neposílá sig/advertisingId, takže opakovaná
    // registrace existujícího e-mailu skončí 409.
    let register_uri =
        "/connect/auth?response_type=code&prog_reg=true&email=homer@example.cz&platform=android";
    let (status, _) = call(&fx.app, "GET", register_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&fx.app, "GET", register_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fx.state.db.user_count().unwrap(), 2);
    let registered = fx
        .state
        .db
        .user_by_email("homer@example.cz")
        .unwrap()
        .unwrap();
    let registered_id = registered.mayhem_id.clone().unwrap();
    assert_ne!(registered_id, anon_id);
    let registered_land = PathBuf::from(registered.land_save_path.clone().unwrap());
    // Čerstvé město úrovně 2 po prvním přihlášení bez
    // sloučení (živý stav alpha.28) se zálohou přepíše.
    std::fs::write(&registered_land, merge_town_bytes(&registered_id, 2)).unwrap();

    // Kód přijde a sig při EA loginu nese advertisingId;
    // teprve ověřené přihlášení město sloučí.
    let login_uri = format!(
        "/connect/auth?response_type=code%20lnglv_token&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"homer@example.cz","cred":24680,"advertisingId":"device-merge"}"#)
    );
    let (status, body) = call(&fx.app, "GET", &login_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let login = json(&body);
    assert_eq!(std::fs::read(&registered_land).unwrap(), anon_town);
    assert_eq!(
        std::fs::read_to_string(registered_land.parent().unwrap().join("donuts.txt")).unwrap(),
        "balance=42\n"
    );
    assert!(
        std::fs::read_dir(registered_land.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains(".bak-")),
        "původní registrované město musí mít zálohu"
    );
    let anon_after = fx.state.db.user_by_mayhem_id(&anon_id).unwrap().unwrap();
    assert!(anon_after.advertising_id.is_none());
    let registered_after = fx
        .state
        .db
        .user_by_email("homer@example.cz")
        .unwrap()
        .unwrap();
    assert_eq!(
        registered_after.advertising_id.as_deref(),
        Some("device-merge")
    );

    // Anonymní přihlášení stejného zařízení teď vrátí
    // registrovaný účet, ne osiřelé anonymní město.
    let (status, body) = call(&fx.app, "GET", &anon_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body), login);
}

#[tokio::test]
async fn existing_email_login_does_not_overwrite_advanced_registered_town() {
    let (base_url, _requests) = tsto_mock(24680).await;
    let fx = tsto_fixture(base_url);
    let anon_uri = format!(
        "/connect/auth?response_type=code&authenticator_login_type=mobile_anonymous&sig={}",
        sig(r#"{"advertisingId":"device-conflict"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &anon_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let anon = fx
        .state
        .db
        .anonymous_user_by_advertising_id("device-conflict")
        .unwrap()
        .unwrap();
    let anon_id = anon.mayhem_id.clone().unwrap();
    std::fs::write(
        anon.land_save_path.clone().unwrap(),
        merge_town_bytes(&anon_id, 4),
    )
    .unwrap();

    let register_uri =
        "/connect/auth?response_type=code&prog_reg=true&email=marge@example.cz&platform=android";
    let (status, _) = call(&fx.app, "GET", register_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let registered = fx
        .state
        .db
        .user_by_email("marge@example.cz")
        .unwrap()
        .unwrap();
    let registered_id = registered.mayhem_id.clone().unwrap();
    let registered_land = PathBuf::from(registered.land_save_path.clone().unwrap());
    let registered_town = merge_town_bytes(&registered_id, 10);
    std::fs::write(&registered_land, &registered_town).unwrap();

    let login_uri = format!(
        "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account&sig={}",
        sig(r#"{"email":"marge@example.cz","cred":24680,"advertisingId":"device-conflict"}"#)
    );
    let (status, _) = call(&fx.app, "GET", &login_uri, &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(std::fs::read(&registered_land).unwrap(), registered_town);
    // Vazba zařízení zůstane anonymnímu účtu, dokud
    // konflikt měst nevyřeší admin/hráč.
    assert!(
        fx.state
            .db
            .anonymous_user_by_advertising_id("device-conflict")
            .unwrap()
            .is_some()
    );
    assert_ne!(
        fx.state
            .db
            .user_by_email("marge@example.cz")
            .unwrap()
            .unwrap()
            .advertising_id
            .as_deref(),
        Some("device-conflict")
    );
}

#[tokio::test]
async fn userdash_registration_and_login_code_flow() {
    let (base_url, _requests) = tsto_mock(13579).await;
    let fx = tsto_fixture(base_url);

    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"not-an-email"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(String::from_utf8(body).unwrap(), "Invalid email");

    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"Marge@Example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let user = fx
        .state
        .db
        .user_by_email("marge@example.cz")
        .unwrap()
        .unwrap();
    assert!(user.land_save_path.is_some());
    assert!(user.user_cred.is_none());

    // Duplicita i s jinou velikostí písmen.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"MARGE@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(fx.state.db.user_count().unwrap(), 1);

    // Špatný kód, správný kód, opakované použití správného.
    for (code, expected) in [
        ("99999", StatusCode::BAD_REQUEST),
        ("13579", StatusCode::OK),
        ("13579", StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = call(
            &fx.app,
            "POST",
            "/userdash/api/login",
            &[("content-type", "application/json")],
            Body::from(format!(r#"{{"email":"marge@example.cz","code":"{code}"}}"#)),
        )
        .await;
        assert_eq!(status, expected, "code={code}");
    }

    // Formulář registrace má krok s kódem česky i anglicky.
    let (status, body) = call(&fx.app, "GET", "/userdash/signup", &[], Body::empty()).await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("Ověřit a přihlásit se"), "{html}");
    let (status, body) = call(
        &fx.app,
        "GET",
        "/userdash/signup",
        &[("cookie", "dash_lang=en; dash_theme=dark")],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("Verify and log in"), "{html}");
    assert!(html.contains("data-theme=\"dark\""), "{html}");
}

#[tokio::test]
async fn progreg_code_token_rules_and_client_shape() {
    let (base_url, _requests) = tsto_mock(11223).await;
    let fx = tsto_fixture(base_url);
    seed_user(&fx, "111", 1001, "Homer", "token-a");
    seed_user(&fx, "222", 1002, "Marge", "token-b");

    // Token jiného účtu nesmí poslat kód na cizí e-mail.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-b")],
        Body::from(r#"{"codeType":"EMAIL","email":"Homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json(&body)["message"], "Invalid email");

    // Vlastní token + vlastní e-mail projde.
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-a")],
        Body::from(r#"{"codeType":"EMAIL","email":"homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(body.is_empty());

    // Reálný klient 4.69.5 volá progreg/code ještě s anonymním
    // tokenem zařízení (živý log alpha.23: 400). Anonymní token
    // smí požádat o kód pro registrovaný e-mail, kód jde jen
    // vlastníkovi schránky.
    fx.state
        .db
        .insert_user(&UserRecord {
            mayhem_id: Some("333".to_owned()),
            user_id: Some(1003),
            user_access_token: Some("token-anon".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[("authorization", "Bearer token-anon")],
        Body::from(r#"{"codeType":"EMAIL","email":"Homer@Example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    // Gzipované JSON tělo a token v herní hlavičce projdou také.
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(
        &mut encoder,
        br#"{"codeType":"email","email":"homer@example.cz"}"#,
    )
    .unwrap();
    let gzipped = encoder.finish().unwrap();
    let (status, body) = call(
        &fx.app,
        "POST",
        "/proxy/identity/progreg/code",
        &[
            ("nucleus_token", "token-anon"),
            ("content-encoding", "gzip"),
            ("content-type", "application/json"),
        ],
        Body::from(gzipped),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    // Špatný token, neznámý e-mail a chybějící pole dál 400.
    for (headers, payload, expected) in [
        (
            vec![("authorization", "Bearer token-x")],
            r#"{"codeType":"EMAIL","email":"homer@example.cz"}"#,
            "Invalid token",
        ),
        (
            vec![("authorization", "Bearer token-anon")],
            r#"{"codeType":"EMAIL","email":"nikdo@example.cz"}"#,
            "Invalid email",
        ),
        (
            vec![("authorization", "Bearer token-anon")],
            r#"{"codeType":"EMAIL"}"#,
            "Missing Field: email",
        ),
        (
            vec![("authorization", "Bearer token-anon")],
            r#"{"email":"homer@example.cz"}"#,
            "Invalid codeType",
        ),
    ] {
        let (status, body) = call(
            &fx.app,
            "POST",
            "/proxy/identity/progreg/code",
            &headers,
            Body::from(payload),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{payload}");
        assert_eq!(json(&body)["message"], expected, "{payload}");
    }
}

#[tokio::test]
async fn verification_code_attempt_limit_and_expiry() {
    let (base_url, _requests) = tsto_mock(99887).await;
    let fx = fixture_with(move |config| {
        config.use_tsto_api = true;
        config.tsto_api_key = "test-key".to_owned();
        config.tsto_api_team = "Project Eden Test".to_owned();
        config.tsto_api_base_url = base_url;
        config.verification_code_max_attempts = 2;
        config.verification_code_ttl_secs = 1;
    });
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"bart@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Dva špatné pokusy kód zneplatní, správný už neprojde.
    for expected in [StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS] {
        let (status, _) = call(
            &fx.app,
            "POST",
            "/userdash/api/login",
            &[("content-type", "application/json")],
            Body::from(r#"{"email":"bart@example.cz","code":"11111"}"#),
        )
        .await;
        assert_eq!(status, expected);
    }
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"bart@example.cz","code":"99887"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Nový kód po expiraci neprojde.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/sendCode",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"bart@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"bart@example.cz","code":"99887"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(String::from_utf8(body).unwrap(), "Code expired");
}

#[tokio::test]
async fn smtp_mock_registration_code_flow() {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let captured = Arc::new(std::sync::Mutex::new(String::new()));
    let captured_thread = Arc::clone(&captured);
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut writer = stream;
        let _ = writer.write_all(b"220 localhost SMTP mock\r\n");
        let mut in_data = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            captured_thread.lock().unwrap().push_str(&line);
            let upper = line.to_uppercase();
            if in_data {
                if line.trim() == "." {
                    in_data = false;
                    let _ = writer.write_all(b"250 queued\r\n");
                }
            } else if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                let _ = writer.write_all(b"250-localhost\r\n250 AUTH PLAIN LOGIN\r\n");
            } else if upper.starts_with("AUTH") {
                let _ = writer.write_all(b"235 authenticated\r\n");
            } else if upper.starts_with("DATA") {
                in_data = true;
                let _ = writer.write_all(b"354 end with .\r\n");
            } else if upper.starts_with("QUIT") {
                let _ = writer.write_all(b"221 bye\r\n");
                break;
            } else {
                let _ = writer.write_all(b"250 ok\r\n");
            }
        }
    });

    let fx = fixture_with(move |config| {
        config.use_smtp = true;
        config.smtp_host = "127.0.0.1".to_owned();
        config.smtp_port = port;
        config.smtp_secure = false;
        config.smtp_plaintext_localhost = true;
        config.smtp_user = "server@example.cz".to_owned();
        config.smtp_pass = "test-pass".to_owned();
    });
    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"lisa@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let mail = captured.lock().unwrap().clone();
    let code = mail
        .lines()
        .find_map(|line| line.trim().strip_prefix("Your Code: "))
        .expect("SMTP mock musí zachytit kód")
        .trim()
        .to_owned();
    assert_eq!(code.len(), 5, "{mail}");
    let user = fx
        .state
        .db
        .user_by_email("lisa@example.cz")
        .unwrap()
        .unwrap();
    assert!(user.user_cred.is_none());

    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(format!(r#"{{"email":"lisa@example.cz","code":"{code}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn fallback_code_registration_game_and_userdash() {
    // Bez SMTP/TSTO, jen fallback kód z konfigurace.
    let fx = fixture_with(|config| {
        config.verification_fallback_code = "86420".to_owned();
    });
    assert!(crate::verification::configured(&fx.state));

    // Hra: prog_reg + ověření fallback kódem, jen jednou.
    let (status, _) = call(
        &fx.app,
        "GET",
        "/connect/auth?response_type=code%20lnglv_token&prog_reg=true&email=homer@example.cz",
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for (cred, expected) in [(86420, StatusCode::OK), (86420, StatusCode::BAD_REQUEST)] {
        let uri = format!(
            "/connect/auth?response_type=code&authenticator_login_type=mobile_ea_account&sig={}",
            sig(&format!(r#"{{"email":"homer@example.cz","cred":{cred}}}"#))
        );
        let (status, _) = call(&fx.app, "GET", &uri, &[], Body::empty()).await;
        assert_eq!(status, expected);
    }

    // Userdash: signup + login fallback kódem.
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"marge@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"marge@example.cz","code":"86420"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Audit zaznamená fallback, nikdy hodnotu kódu ani e-mail.
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "verification_code_send" && e.detail.contains("sent_fallback"))
    );
    assert!(audit.iter().all(|e| !e.detail.contains("86420")));
    assert!(audit.iter().all(|e| !e.detail.contains("@example.cz")));
}

#[tokio::test]
async fn fallback_code_used_when_tsto_delivery_fails() {
    // TSTO mock vrací chybu (zavřený port), fallback zachrání registraci.
    let fx = fixture_with(|config| {
        config.use_tsto_api = true;
        config.tsto_api_key = "test-key".to_owned();
        config.tsto_api_team = "Project Eden Test".to_owned();
        config.tsto_api_base_url = "http://127.0.0.1:9".to_owned();
        config.verification_fallback_code = "97531".to_owned();
    });
    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"lisa@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let (status, _) = call(
        &fx.app,
        "POST",
        "/userdash/api/login",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"lisa@example.cz","code":"97531"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(
        audit
            .iter()
            .any(|e| e.action == "verification_code_send" && e.detail.contains("sent_fallback"))
    );
    assert!(audit.iter().all(|e| !e.detail.contains("97531")));
}

#[tokio::test]
async fn tsto_generate_mode_partner_code_validates_once() {
    // Partner režim: generateCode kód nevrací, teamName
    // jde výhradně z konfigurace, validateCode ověří.
    let (base_url, requests) = tsto_mock(24680).await;
    let fx = fixture_with(move |config| {
        config.use_tsto_api = true;
        config.tsto_api_key = "test-key".to_owned();
        config.tsto_api_team = "Projekt Eden".to_owned();
        config.tsto_api_base_url = base_url;
        config.tsto_code_mode = crate::config::TstoCodeMode::Generate;
    });
    let (status, body) = call(
        &fx.app,
        "POST",
        "/userdash/api/signup",
        &[("content-type", "application/json")],
        Body::from(r#"{"email":"homer@example.cz"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let state = fx
        .state
        .db
        .verification_code_state("homer@example.cz")
        .unwrap()
        .unwrap();
    assert_eq!(state.2, "tsto_generate");
    let generate_request = requests.lock().unwrap()[0].clone();
    assert!(
        generate_request.contains("/api/auth/generateCode?apikey="),
        "{generate_request}"
    );
    // Jen apikey je v query; email/username/teamName/
    // skipCooldown jdou jako JSON body.
    let request_line = generate_request.lines().next().unwrap_or_default();
    assert!(!request_line.contains("email="), "{generate_request}");
    assert!(!request_line.contains("teamName="), "{generate_request}");
    assert!(
        generate_request
            .to_ascii_lowercase()
            .contains("content-type: application/json"),
        "{generate_request}"
    );
    assert!(
        generate_request.contains(r#""email":"homer@example.cz""#),
        "{generate_request}"
    );
    // teamName přesně z konfigurace, žádný hardcoded název.
    assert!(
        generate_request.contains(r#""teamName":"Projekt Eden""#),
        "{generate_request}"
    );
    assert!(
        !generate_request.contains("Springfield"),
        "{generate_request}"
    );
    assert!(
        generate_request.contains(r#""skipCooldown":false"#),
        "{generate_request}"
    );

    // Špatný kód neprojde, správný jen jednou (značka se
    // spotřebuje, i když TSTO kód drží dál).
    for (code, expected) in [
        ("11111", StatusCode::BAD_REQUEST),
        ("24680", StatusCode::OK),
        ("24680", StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = call(
            &fx.app,
            "POST",
            "/userdash/api/login",
            &[("content-type", "application/json")],
            Body::from(format!(r#"{{"email":"homer@example.cz","code":"{code}"}}"#)),
        )
        .await;
        assert_eq!(status, expected, "code={code}");
    }
    // validateCode: jen apikey v query, email/code JSON body.
    let validate_requests: Vec<String> = requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.contains("/api/auth/validateCode"))
        .cloned()
        .collect();
    assert!(!validate_requests.is_empty());
    for request in &validate_requests {
        let request_line = request.lines().next().unwrap_or_default();
        assert!(
            request_line.contains("/api/auth/validateCode?apikey="),
            "{request}"
        );
        assert!(!request_line.contains("email="), "{request}");
        assert!(!request_line.contains("code="), "{request}");
        assert!(
            request.contains(r#""email":"homer@example.cz""#),
            "{request}"
        );
    }
    let audit = fx.state.db.list_audit_log(20).unwrap();
    assert!(
        audit.iter().any(
            |e| e.action == "verification_code_send" && e.detail.contains("sent_tsto_generate")
        )
    );
    assert!(audit.iter().all(|e| !e.detail.contains("24680")));
}
