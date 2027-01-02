//! Modul 11 · Eventy (akce přátel uložené v `.events` souboru).
//!
//! Náhrada za `src/routes/mhRoutes/games/event.controller.js`.
//! Dávka 3: token se ověřuje proti DB (GET jen vlastník,
//! POST jen odesílatel shodný s tokenem), zápis je atomický
//! pod zámkem hráče se stropy počtu/velikosti a TTL
//! (viz [`crate::friend_events`]). Druhá GET registrace
//! originálu (`?events=1`) je nedosažitelná, protože první
//! handler vždy odpoví – v Rustu proto není.
//!
//! Fake friend: klient se ptá na event protoland i pro
//! falešného přítele (žádný účet na serveru, `fakeFriendData`
//! v městě je jen passthrough uložených dat, server ho
//! nikdy nevytváří ani neplní). GET s platným tokenem na
//! neresolvovatelné id proto vrací prázdný `EventsMessage`
//! místo 400 – žádné falešné odměny ani cizí data. GET na
//! existujícího jiného hráče dál vyžaduje token vlastníka
//! (400), POST na fake/neexistující cíl se jako dosud tiše
//! zahodí s úspěšnou odpovědí.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::get;
use prost::Message;

use super::common::{
    LAND_UPDATE_RESPONSE, bad_token, blocking, decode_request_body, missing_token, now_ms,
    now_secs, protobuf_response, request_token, safe_display_name, xml_response,
};
use super::friends::warm_friend_data_after_activity;
use crate::app::AppState;
use crate::friend_events::{self, AppendOutcome};
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/bg_gameserver_plugin/event/{friend_id}/protoland/",
            get(get_events).post(post_event),
        )
        .route(
            "/bg_gameserver_plugin/event/{friend_id}/protoland",
            get(get_events).post(post_event),
        )
}

/// Cesta k `.events` souboru, jen pro platné MayhemId.
pub fn events_path(data_directory: &Path, mayhem_id: &str) -> Option<PathBuf> {
    friend_events::events_path(data_directory, mayhem_id)
}

/// Smaže `.events` soubor po uložení města (clearEventsFile originálu).
pub fn clear_events_file(data_directory: &Path, mayhem_id: &str) {
    friend_events::clear_events(data_directory, mayhem_id);
}

/// Tvar id, které smí být fake friend: krátký
/// alfanumerický identifikátor (číselné id, `fakefriend`
/// apod.). Traversal a jiné tvary (`../`, lomítka, mezery)
/// fake friend nejsou a dál dostanou 400.
fn plausible_fake_friend_id(friend_id: &str) -> bool {
    !friend_id.is_empty()
        && friend_id.chars().count() <= 64
        && friend_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

/// GET event protoland – čekající eventy vlastníka.
/// Token musí patřit vlastníkovi (dřív bez autentizace);
/// výjimka je fake friend / neexistující id, které
/// s platným tokenem dostane prázdný seznam místo 400
/// (viz modulová dokumentace).
async fn get_events(
    State(state): State<AppState>,
    AxumPath(friend_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        let owner = match state.db.user_by_access_token(&token) {
            Ok(Some(owner)) => owner,
            _ => return bad_token(),
        };
        let Some(owner_id) = owner.mayhem_id else {
            return bad_token();
        };
        // URL může nést MayhemId i UserId; po resolvování
        // musí jít o vlastníka tokenu. Neresolvovatelné id
        // je fake friend (nebo smazaný/nikdy neexistující
        // účet): prázdný seznam, nic se nevytváří ani
        // neprozrazuje. Existující cizí hráč = 400 jako dosud.
        match state.db.resolve_mayhem_id(&friend_id) {
            Ok(Some(requested)) if requested == owner_id => {}
            Ok(None) if plausible_fake_friend_id(&friend_id) => {
                tracing::info!(
                    owner = owner_id,
                    "event protoland pro fake friend / neexistující id: prázdný seznam"
                );
                return protobuf_response(&data::EventsMessage { event: Vec::new() });
            }
            _ => return bad_token(),
        }
        let events =
            friend_events::load_events(&state.config.data_directory, &owner_id, now_secs());
        tracing::info!(owner = owner_id, count = events.len(), "eventy načteny");
        protobuf_response(&data::EventsMessage { event: events })
    })
    .await
}

/// POST event protoland – uloží akci přítele do `.events`
/// vlastníka. Token určuje odesílatele: `fromPlayerId`
/// v těle (MayhemId i UserId) se po resolvování musí
/// shodovat s účtem tokenu, cíl musí existovat a nesmí
/// to být odesílatel sám.
async fn post_event(
    State(state): State<AppState>,
    AxumPath(to_player_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        let sender = match state.db.user_by_access_token(&token) {
            Ok(Some(sender)) => sender,
            _ => return bad_token(),
        };
        let Some(sender_id) = sender.mayhem_id.clone() else {
            return bad_token();
        };
        let body = decode_request_body(&headers, &body, friend_events::MAX_FRIEND_EVENT_BYTES * 4)
            .unwrap_or_else(|_| body.to_vec());
        let mut event = match data::EventMessage::decode(body.as_slice()) {
            Ok(event) => event,
            Err(err) => {
                // Originál při nedekódovatelném těle tiše vrací úspěch.
                tracing::warn!(%err, "EventMessage nelze dekódovat");
                return xml_response(LAND_UPDATE_RESPONSE);
            }
        };

        // Odesílatel z těla se musí shodovat s tokenem.
        if let Some(from_raw) = event
            .from_player_id
            .clone()
            .filter(|value| !value.trim().is_empty())
        {
            match state.db.resolve_mayhem_id(&from_raw) {
                Ok(Some(from_id)) if from_id == sender_id => {}
                _ => {
                    tracing::warn!(
                        sender = sender_id,
                        "event: fromPlayerId neodpovídá tokenu, odmítám"
                    );
                    return bad_token();
                }
            }
        }
        // Cíl z těla má přednost před URL (jako originál),
        // ale musí existovat a resolvuje se na MayhemId.
        let owner_raw = event
            .to_player_id
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| to_player_id.clone());
        let owner_id = match state.db.resolve_mayhem_id(&owner_raw) {
            Ok(Some(owner_id)) => owner_id,
            _ => {
                // Neexistující/neplatný cíl (vč. traversal):
                // nic nezapisovat, klientovi tiše úspěch.
                tracing::warn!("event: cíl neexistuje nebo je neplatný, zahazuji");
                return xml_response(LAND_UPDATE_RESPONSE);
            }
        };
        if owner_id == sender_id {
            tracing::warn!(sender = sender_id, "event sám sobě, zahazuji");
            return xml_response(LAND_UPDATE_RESPONSE);
        }

        let visitor_name = safe_display_name(sender.user_name.as_deref())
            .or_else(|| {
                event
                    .event_data
                    .as_ref()
                    .and_then(|data| data.display_name.clone())
                    .filter(|name| !name.trim().is_empty())
            })
            .unwrap_or_else(|| "Visitor".to_owned());
        let now = now_ms();
        event.id = Some(uuid::Uuid::new_v4().to_string());
        event.from_player_id = Some(sender_id.clone());
        event.to_player_id = Some(owner_id.clone());
        event.created_at = Some(now);
        event.updated_at = Some(now);
        let event_data = event.event_data.get_or_insert_with(Default::default);
        event_data.display_name_len = Some(visitor_name.chars().count() as i32);
        event_data.display_name = Some(visitor_name);

        // Údaje pro tracking akce přítele (modul 20) před přesunem.
        let building_instance = i64::from(
            event
                .event_data
                .as_ref()
                .and_then(|data| data.building_instance_id)
                .unwrap_or(0),
        );
        let action_type = event
            .event_type
            .clone()
            .unwrap_or_else(|| "event".to_owned());
        let action_visitor_name = event
            .event_data
            .as_ref()
            .and_then(|data| data.display_name.clone())
            .unwrap_or_else(|| "Visitor".to_owned());

        match friend_events::append_event(
            &state.config.data_directory,
            &owner_id,
            event,
            now_secs(),
        ) {
            Ok(AppendOutcome::Stored { total }) => {
                crate::friend_visits::record_friend_action(
                    &state.db,
                    &sender_id,
                    &action_visitor_name,
                    &owner_id,
                    building_instance,
                    &action_type,
                    true,
                );
                warm_friend_data_after_activity(&state, "friend_action", &[&sender_id, &owner_id]);
                tracing::info!(owner = owner_id, count = total, "event uložen");
                xml_response(LAND_UPDATE_RESPONSE)
            }
            Ok(AppendOutcome::TooLarge) => {
                tracing::warn!(sender = sender_id, "event je příliš velký, zahazuji");
                xml_response(LAND_UPDATE_RESPONSE)
            }
            Ok(AppendOutcome::InvalidOwner) => xml_response(LAND_UPDATE_RESPONSE),
            Err(err) => {
                tracing::error!(%err, owner = owner_id, "zápis eventu selhal");
                super::common::internal_error()
            }
        }
    })
    .await
}
