//! Modul 16 · Telemetrie a tracking.
//!
//! Náhrada za `mhRoutes/clienttelemetry`, `trackingRoutes/api`
//! a `mhRoutes/games/tracking.controller.js`. Požadavky se jako
//! v originálu přijmou a zahodí, jen trackinglog validuje protobuf.
//! Počítají se jen počty a velikosti těl podle endpointu
//! a hrubého typu (viz `diagnostics`), nikdy obsah těla.
//! Dávka 5: při zapnutém `telemetry_event_names_enabled`
//! se navíc agregují názvy událostí/metrik (z JSON polí
//! `event`/`name`/`type`/`eventName` a z
//! `ClientMetricsMessage.name`), přísně filtrované
//! v diagnostics; hodnoty, ID ani texty nikdy.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};
use prost::Message;
use serde_json::json;

use super::common::{OK_RESOURCES_XML, decode_request_body, xml_response};
use crate::app::AppState;
use crate::proto::data;

/// Klient 4.69.5 volá `POST /mh/clienttelemetry/` s lomítkem;
/// nest route "/" variantu s lomítkem nematchovala (404 v logu),
/// proto explicitní obě cesty jako u pinEvents/devices.
pub fn client_telemetry_router() -> Router<AppState> {
    Router::new()
        .route("/mh/clienttelemetry", post(ignore_empty))
        .route("/mh/clienttelemetry/", post(ignore_empty))
}

/// Mount `/tracking/api`.
pub fn tracking_api_router() -> Router<AppState> {
    Router::new()
        .route("/core/logEvent", post(log_event))
        .route("/core/logEvent/", post(log_event))
}

/// Routy pod `/mh/games` (tracking.controller.js).
pub fn games_router() -> Router<AppState> {
    Router::new()
        .route("/bg_gameserver_plugin/trackinglog", post(tracking_log))
        .route("/bg_gameserver_plugin/trackinglog/", post(tracking_log))
        .route(
            "/bg_gameserver_plugin/trackingmetrics",
            post(tracking_metrics),
        )
        .route(
            "/bg_gameserver_plugin/trackingmetrics/",
            post(tracking_metrics),
        )
        // Klient zná i telemetrylog/ (native řetězec);
        // přijmout a zahodit jako ostatní telemetrii,
        // metoda není z analýzy jistá, proto any.
        .route("/bg_gameserver_plugin/telemetrylog", any(telemetry_log))
        .route("/bg_gameserver_plugin/telemetrylog/", any(telemetry_log))
        .route(
            "/bg_gameserver_plugin/telemetrylog/{*rest}",
            any(telemetry_log),
        )
}

/// Telemetrie pod názvem telemetrylog: jen počet a
/// velikost těla do diagnostiky, obsah se zahodí.
async fn telemetry_log(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state.diagnostics.record_telemetry_bytes(
        "telemetrylog",
        content_kind(&headers, &body),
        body.len(),
    );
    record_event_names(&state, "telemetrylog", &headers, &body);
    xml_response(OK_RESOURCES_XML)
}

/// Hrubý typ telemetrie podle hlavičky Content-Type
/// (obsah těla se nečte ani neukládá).
fn content_kind(headers: &HeaderMap, body: &Bytes) -> &'static str {
    if body.is_empty() {
        return "empty";
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("json") {
        "json"
    } else if content_type.contains("xml") {
        "xml"
    } else if content_type.contains("protobuf") || content_type.contains("octet-stream") {
        "protobuf"
    } else {
        "other"
    }
}

/// Klíče JSON objektu, pod kterými klient posílá název
/// události. Jiné klíče se nečtou.
const EVENT_NAME_KEYS: [&str; 4] = ["event", "name", "type", "eventName"];
/// Strop názvů z jednoho požadavku a hloubka procházení,
/// aby velký payload nezdržel handler.
const MAX_EVENT_NAMES_PER_REQUEST: usize = 20;
const MAX_EVENT_NAME_DEPTH: usize = 4;

/// Vytáhne názvy událostí z JSON těla (objekt, pole
/// objektů, vnořené `events`): jen řetězce pod klíči
/// z [`EVENT_NAME_KEYS`]. Samotný filtr názvů (vzor,
/// strop různých hodnot) dělá diagnostics; tady se
/// žádné hodnoty ani ID neukládají.
fn extract_event_names(body: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    collect_event_names(&value, 0, &mut names);
    names
}

fn collect_event_names(value: &serde_json::Value, depth: usize, names: &mut Vec<String>) {
    if depth > MAX_EVENT_NAME_DEPTH || names.len() >= MAX_EVENT_NAMES_PER_REQUEST {
        return;
    }
    match value {
        serde_json::Value::Object(map) => {
            for key in EVENT_NAME_KEYS {
                if let Some(serde_json::Value::String(name)) = map.get(key) {
                    names.push(name.clone());
                    if names.len() >= MAX_EVENT_NAMES_PER_REQUEST {
                        return;
                    }
                }
            }
            for (key, nested) in map {
                // Do hloubky jen přes seznamy událostí, ne
                // přes libovolná data payloadu.
                if matches!(key.as_str(), "events" | "data" | "items") {
                    collect_event_names(nested, depth + 1, names);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_event_names(item, depth + 1, names);
                if names.len() >= MAX_EVENT_NAMES_PER_REQUEST {
                    return;
                }
            }
        }
        _ => {}
    }
}

/// Zaznamená názvy událostí z JSON těla, jen když je
/// agregace názvů zapnutá v konfiguraci.
fn record_event_names(state: &AppState, endpoint: &'static str, headers: &HeaderMap, body: &Bytes) {
    if !state.config.telemetry_event_names_enabled || body.is_empty() {
        return;
    }
    let decoded = decode_request_body(headers, body, 5 * 1024 * 1024);
    let bytes: &[u8] = match &decoded {
        Ok(bytes) => bytes,
        Err(_) => body,
    };
    for name in extract_event_names(bytes) {
        state.diagnostics.record_telemetry_event(endpoint, &name);
    }
}

async fn ignore_empty(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state.diagnostics.record_telemetry_bytes(
        "clienttelemetry",
        content_kind(&headers, &body),
        body.len(),
    );
    record_event_names(&state, "clienttelemetry", &headers, &body);
    (StatusCode::OK, "").into_response()
}

async fn log_event(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state
        .diagnostics
        .record_telemetry_bytes("logEvent", content_kind(&headers, &body), body.len());
    record_event_names(&state, "logEvent", &headers, &body);
    axum::Json(json!({"status": "ok"})).into_response()
}

async fn tracking_log(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    // Klient posílá telemetrii gzipovanou jako město; rozbalit
    // před dekódováním. Telemetrie nikdy nesmí vrátit 500:
    // i nedekódovatelné tělo se jen zaloguje a přijme, jinak
    // klient chybu opakuje a log se plní (6x 500 v reálném logu).
    // Typ = severity z protobufu (warn/severe), bez textu
    // zprávy, zdroje i userId.
    let kind = match decode_request_body(&headers, &body, 5 * 1024 * 1024) {
        Ok(body) => match data::ClientLogMessage::decode(body.as_slice()) {
            Ok(message) => match message.severity {
                Some(0) => "warn",
                Some(1) => "severe",
                _ => "unknown_severity",
            },
            Err(err) => {
                tracing::warn!(%err, "ClientLogMessage nelze dekódovat, přijímám a zahazuji");
                "undecodable"
            }
        },
        Err(err) => {
            tracing::warn!(%err, "trackinglog tělo nelze rozbalit, přijímám a zahazuji");
            "undecodable"
        }
    };
    state
        .diagnostics
        .record_telemetry_bytes("trackinglog", kind, body.len());
    xml_response(OK_RESOURCES_XML)
}

async fn tracking_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Typ = counter/histogram z ClientMetricsMessage, bez
    // jména metriky i hodnoty. Jméno metriky se agreguje
    // jen při zapnutém telemetry_event_names_enabled
    // (dávka 5), hodnota nikdy.
    let message = decode_request_body(&headers, &body, 5 * 1024 * 1024)
        .ok()
        .and_then(|body| data::ClientMetricsMessage::decode(body.as_slice()).ok());
    let kind = match &message {
        Some(message) => match message.r#type {
            Some(0) => "counter",
            Some(1) => "histogram",
            _ => "unknown_type",
        },
        None if body.is_empty() => "empty",
        None => "undecodable",
    };
    state
        .diagnostics
        .record_telemetry_bytes("trackingmetrics", kind, body.len());
    if state.config.telemetry_event_names_enabled
        && let Some(name) = message.and_then(|message| message.name)
    {
        state
            .diagnostics
            .record_telemetry_event("trackingmetrics", &name);
    }
    xml_response(OK_RESOURCES_XML)
}

/// Mount `/pinEvents` – telemetrie klienta 4.69.5, přijmout a zahodit.
pub fn pin_events_router() -> Router<AppState> {
    Router::new()
        .route("/pinEvents", post(pin_events))
        .route("/pinEvents/", post(pin_events))
}

async fn pin_events(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state.diagnostics.record_telemetry_bytes(
        "pinEvents",
        content_kind(&headers, &body),
        body.len(),
    );
    record_event_names(&state, "pinEvents", &headers, &body);
    xml_response(OK_RESOURCES_XML)
}

/// Registrace zařízení pro push notifikace klienta 4.69.5.
/// Originál endpoint nemá; klient volá `POST /games/48302/devices`
/// po načtení města a 404 je zbytečná chyba v logu. Registraci
/// přijmeme a zahodíme: vzdálený push doručuje EA ENS přes
/// FCM a token patří do EA Firebase projektu, takže ho
/// soukromý server bez EA FCM credentials použít nemůže
/// a ukládat ho by nemělo smysl. Lokální notifikace
/// (hotové práce a budovy) si klient plánuje sám přes
/// AlarmManager z uloženého města; zvuk kanálu určuje
/// klient, ale systémové nastavení zvuku aplikace má
/// přednost.
pub fn devices_router() -> Router<AppState> {
    Router::new()
        .route("/games/{game_id}/devices", post(register_device))
        .route("/games/{game_id}/devices/", post(register_device))
}

async fn register_device(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    state
        .diagnostics
        .record_telemetry_bytes("devices", content_kind(&headers, &body), body.len());
    axum::Json(json!({"status": "ok"})).into_response()
}
