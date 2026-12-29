//! Modul 16 · Telemetrie a tracking.
//!
//! Náhrada za `mhRoutes/clienttelemetry`, `trackingRoutes/api`
//! a `mhRoutes/games/tracking.controller.js`. Požadavky se jako
//! v originálu přijmou a zahodí, jen trackinglog validuje protobuf.

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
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
    Router::new().route("/core/logEvent", post(log_event))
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

async fn ignore_empty() -> Response {
    (StatusCode::OK, "").into_response()
}

async fn log_event() -> Response {
    axum::Json(json!({"status": "ok"})).into_response()
}

async fn tracking_log(headers: HeaderMap, body: Bytes) -> Response {
    // Klient posílá telemetrii gzipovanou jako město; rozbalit
    // před dekódováním. Telemetrie nikdy nesmí vrátit 500:
    // i nedekódovatelné tělo se jen zaloguje a přijme, jinak
    // klient chybu opakuje a log se plní (6x 500 v reálném logu).
    match decode_request_body(&headers, &body, 5 * 1024 * 1024) {
        Ok(body) => {
            if let Err(err) = data::ClientLogMessage::decode(body.as_slice()) {
                tracing::warn!(%err, "ClientLogMessage nelze dekódovat, přijímám a zahazuji");
            }
        }
        Err(err) => {
            tracing::warn!(%err, "trackinglog tělo nelze rozbalit, přijímám a zahazuji");
        }
    }
    xml_response(OK_RESOURCES_XML)
}

async fn tracking_metrics() -> Response {
    xml_response(OK_RESOURCES_XML)
}

/// Mount `/pinEvents` – telemetrie klienta 4.69.5, přijmout a zahodit.
pub fn pin_events_router() -> Router<AppState> {
    Router::new()
        .route("/pinEvents", post(pin_events))
        .route("/pinEvents/", post(pin_events))
}

async fn pin_events() -> Response {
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

async fn register_device() -> Response {
    axum::Json(json!({"status": "ok"})).into_response()
}
