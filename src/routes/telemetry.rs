//! Modul 16 · Telemetrie a tracking.
//!
//! Náhrada za `mhRoutes/clienttelemetry`, `trackingRoutes/api`
//! a `mhRoutes/games/tracking.controller.js`. Požadavky se jako
//! v originálu přijmou a zahodí, jen trackinglog validuje protobuf.
//! Počítají se jen počty podle endpointu a hrubého typu
//! (viz `diagnostics`), nikdy obsah těla.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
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

async fn ignore_empty(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state
        .diagnostics
        .record_telemetry("clienttelemetry", content_kind(&headers, &body));
    (StatusCode::OK, "").into_response()
}

async fn log_event(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state
        .diagnostics
        .record_telemetry("logEvent", content_kind(&headers, &body));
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
    state.diagnostics.record_telemetry("trackinglog", kind);
    xml_response(OK_RESOURCES_XML)
}

async fn tracking_metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Typ = counter/histogram z ClientMetricsMessage, bez
    // jména metriky i hodnoty.
    let kind = match decode_request_body(&headers, &body, 5 * 1024 * 1024)
        .ok()
        .and_then(|body| data::ClientMetricsMessage::decode(body.as_slice()).ok())
    {
        Some(message) => match message.r#type {
            Some(0) => "counter",
            Some(1) => "histogram",
            _ => "unknown_type",
        },
        None if body.is_empty() => "empty",
        None => "undecodable",
    };
    state.diagnostics.record_telemetry("trackingmetrics", kind);
    xml_response(OK_RESOURCES_XML)
}

/// Mount `/pinEvents` – telemetrie klienta 4.69.5, přijmout a zahodit.
pub fn pin_events_router() -> Router<AppState> {
    Router::new()
        .route("/pinEvents", post(pin_events))
        .route("/pinEvents/", post(pin_events))
}

async fn pin_events(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    state
        .diagnostics
        .record_telemetry("pinEvents", content_kind(&headers, &body));
    xml_response(OK_RESOURCES_XML)
}

/// Registrace zařízení pro push notifikace klienta 4.69.5.
/// Originál endpoint nemá; klient volá `POST /games/48302/devices`
/// po načtení města a 404 je zbytečná chyba v logu. Registraci
/// přijmeme a zahodíme, push notifikace server neposílá.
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
        .record_telemetry("devices", content_kind(&headers, &body));
    axum::Json(json!({"status": "ok"})).into_response()
}
