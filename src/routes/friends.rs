//! Modul 8 · Přátelé.
//!
//! Náhrada za `src/routes/mhRoutes/games/friends.controller.js`.
//! Router se mountuje pod `/mh/games`, `/friends` i `/2/users`
//! (stejně jako v routes.js originálu), proto obsahuje i alias
//! `/2/users/{userId}/friends`.

use std::collections::{HashMap, HashSet};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};

use super::common::{
    blocking, check_friend_read_auth, iso8601_utc, now_secs, protobuf_response, request_token,
    safe_display_name,
};
use crate::app::AppState;
use crate::db::{FriendEntry, InviteOutcome};
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{user_id}/friends", get(friends_list))
        .route("/{user_id}/friends/", get(friends_list))
        .route("/2/users/{user_id}/friends", get(friends_list))
        .route("/2/users/{user_id}/friends/", get(friends_list))
        .route(
            "/bg_gameserver_plugin/friendData/{service}",
            get(friend_data_list).post(send_friend_invite),
        )
        .route(
            "/bg_gameserver_plugin/friendData/{service}/",
            get(friend_data_list).post(send_friend_invite),
        )
        .route("/bg_gameserver_plugin/friendData", post(own_friend_data))
        .route("/bg_gameserver_plugin/friendData/", post(own_friend_data))
}

/// Formát položky seznamu přátel (formatFriendEntry originálu).
pub fn format_friend_entry(entry: &FriendEntry) -> Value {
    json!({
        "timestamp": entry.created_at * 1_000_000,
        "friendType": "OLD",
        "userId": entry.mayhem_id,
        "favorite": false,
        "dateTime": iso8601_utc(entry.created_at),
        "edgeAttribute": {"tags": {"invite_surface": "unknown"}},
        "userType": "NUCLEUS_USER",
        "displayName": safe_display_name(entry.user_name.as_deref()),
        "personaId": entry.mayhem_id,
        "nickName": safe_display_name(entry.user_name.as_deref()),
        "_friendType": "OLD",
    })
}

pub fn empty_page() -> Value {
    json!({"entries": [], "pagingInfo": {"size": 0, "offset": 0, "totalSize": 0}})
}

/// Stránkování přátel ořezané na rozumné meze: záporný
/// nebo obří `start` ani `count` nesmí do SQL (záporný
/// LIMIT v SQLite znamená „bez limitu“). Chybějící/
/// nečíselná hodnota = výchozí (0 / 100).
pub fn clamp_friends_paging(start: Option<i64>, count: Option<i64>) -> (i64, i64) {
    (
        start.unwrap_or(0).clamp(0, 1_000_000),
        count.unwrap_or(100).clamp(1, 100),
    )
}

/// GET /{userId}/friends – přijatí přátelé se stránkováním.
/// Chyby originál tiše vrací jako prázdný seznam. Token
/// vlastníka se kontroluje podle `friend_read_auth_mode`
/// (výchozí loguj-ale-povol, dávka 4).
async fn friends_list(
    State(state): State<AppState>,
    AxumPath(user_id): AxumPath<String>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let (start, count) = clamp_friends_paging(
            query.get("start").and_then(|v| v.parse().ok()),
            query.get("count").and_then(|v| v.parse().ok()),
        );

        let user = match state.db.user_by_mayhem_or_user_id(&user_id) {
            Ok(Some(user)) => user,
            _ => return axum::Json(empty_page()).into_response(),
        };
        let Some(owner_id) = user.mayhem_id else {
            return axum::Json(empty_page()).into_response();
        };
        if let Err(response) = check_friend_read_auth(&state, &headers, &owner_id, "friends") {
            return response;
        }
        let total = state.db.accepted_friends_count(&owner_id).unwrap_or(0);
        let entries = state
            .db
            .accepted_friends(&owner_id, start, count)
            .unwrap_or_default();
        // Deduplikace podle MayhemId (starší data můžou mít
        // duplicitní řádky Friends), jinak klient přítele
        // ukáže víckrát.
        let mut seen = HashSet::new();
        let formatted: Vec<Value> = entries
            .iter()
            .filter(|entry| seen.insert(entry.mayhem_id.clone()))
            .map(format_friend_entry)
            .collect();
        axum::Json(json!({
            "entries": formatted,
            "pagingInfo": {
                "size": formatted.len(),
                "offset": start,
                "totalSize": total,
            }
        }))
        .into_response()
    })
    .await
}

/// FriendData přítele/vlastníka, deterministicky doplněná:
/// z landu, když existuje; přítel bez landu nebo bez
/// friendData v landu dostane minimální záznam (jméno
/// z účtu, úroveň z userData landu jinak 1, poslední hraní
/// z DB), aby ho klient v seznamu viděl místo tichého
/// vynechání.
pub(crate) fn friend_data_for(
    state: &AppState,
    mayhem_id: &str,
    land_save_path: Option<&str>,
    user_name: Option<&str>,
    last_played_time: Option<i64>,
) -> data::land_message::FriendData {
    // Dekódovaný souhrn z town cache (dávka 5): seznam
    // přátel nedekóduje celá města při každém požadavku.
    // Souhrn se invaliduje spolu s městem v cache.
    // Uložená cesta může být zastaralá po přejmenování
    // složky hráče na <email>--<mayhemId>; bez resolveru
    // pre-cache i friendData četly neexistující soubor a
    // souhrn se nikdy nepředpočítal.
    let summary = crate::mayhem_id::resolve_player_file(
        &state.config.data_directory,
        mayhem_id,
        "land",
        land_save_path,
    )
    .and_then(|path| state.town_cache.friend_summary(mayhem_id, &path));
    let land_level = summary.as_ref().and_then(|summary| summary.land_level);
    let mut friend_data = summary
        .and_then(|summary| summary.friend_data.clone())
        .unwrap_or_default();
    if friend_data
        .name
        .as_deref()
        .is_none_or(|name| name.trim().is_empty())
    {
        friend_data.name = safe_display_name(user_name);
    }
    if friend_data.level.is_none_or(|level| level <= 0) {
        friend_data.level = Some(land_level.unwrap_or(1));
    }
    if friend_data.last_played_time.is_none() {
        friend_data.last_played_time = last_played_time;
    }
    friend_data
}

/// Hned po aktivitě (pozvánka, přijetí, návštěva, akce
/// přítele) předpočítá souhrny friendData obou hráčů,
/// aby následující GET friendData, o který si klient
/// řekne sám při otevření sousedů, nemusel dekódovat
/// města a vrátil čerstvá data okamžitě. Server klientovi
/// data bez požadavku poslat nemůže (HTTP request/
/// response, žádný push kanál) a odpovědi aktivit, které
/// klient čeká jako 204, se kvůli tomu nemění – změna
/// statusu/těla by klient mohl odmítnout. Vrací počet
/// předpočítaných souhrnů; hráč bez města se přeskočí
/// (friendData mu doplní minimální záznam jako dosud).
pub(crate) fn warm_friend_data_after_activity(
    state: &AppState,
    activity: &'static str,
    ids: &[&str],
) -> usize {
    let mut warmed = 0;
    let mut seen = HashSet::new();
    for id in ids {
        let Ok(Some(user)) = state.db.user_by_mayhem_or_user_id(id) else {
            continue;
        };
        let Some(mayhem_id) = user.mayhem_id else {
            continue;
        };
        if !seen.insert(mayhem_id.clone()) {
            continue;
        }
        let Some(path) = crate::mayhem_id::resolve_player_file(
            &state.config.data_directory,
            &mayhem_id,
            "land",
            user.land_save_path.as_deref(),
        ) else {
            continue;
        };
        if state.town_cache.friend_summary(&mayhem_id, &path).is_some() {
            warmed += 1;
        }
    }
    metrics::counter!("friend_data_activity_warm_total", "activity" => activity)
        .increment(warmed as u64);
    tracing::info!(activity, warmed, "friendData předpočítána hned po aktivitě");
    warmed
}

/// GET friendData/{service} – FriendData přijatých přátel
/// (deterministické řazení a strop 50 v DB vrstvě, i přátelé
/// bez landu/friendData).
async fn friend_data_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let mut pairs = Vec::new();
        if let Some(token) = request_token(&headers)
            && let Ok(Some(owner)) = state.db.user_by_access_token(&token)
            && let Some(owner_id) = owner.mayhem_id
            && let Ok(friends) = state.db.accepted_friends_with_land(&owner_id)
        {
            // Deduplikace podle MayhemId a externalId shodné
            // s userId/personaId v seznamu přátel: bez něj
            // klient Origin přítele nespáruje se sousedem
            // z friendData a ukáže ho dvakrát (Neighbor
            // i Origin Friends not in game).
            let mut seen = HashSet::new();
            for friend in friends {
                if !seen.insert(friend.mayhem_id.clone()) {
                    continue;
                }
                let friend_data = friend_data_for(
                    &state,
                    &friend.mayhem_id,
                    friend.land_save_path.as_deref(),
                    friend.user_name.as_deref(),
                    friend.last_played_time,
                );
                pairs.push(data::get_friend_data_response::FriendDataPair {
                    friend_id: Some(friend.mayhem_id.clone()),
                    friend_data: Some(friend_data),
                    error: None,
                    auth_service: Some(0),
                    external_id: Some(friend.mayhem_id),
                });
            }
            if !pairs.is_empty() {
                tracing::info!(count = pairs.len(), "odesílám friendData klientovi (GET)");
            }
        }
        protobuf_response(&data::GetFriendDataResponse {
            friend_data: pairs,
            error: None,
        })
    })
    .await
}

/// POST friendData (bez service) – vlastní FriendData při prvním načtení.
async fn own_friend_data(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let empty = || {
            protobuf_response(&data::GetFriendDataResponse {
                friend_data: Vec::new(),
                error: None,
            })
        };
        let Some(token) = request_token(&headers) else {
            return empty();
        };
        let Ok(Some(owner)) = state.db.user_by_access_token(&token) else {
            return empty();
        };
        let Some(owner_id) = owner.mayhem_id.clone() else {
            return empty();
        };
        let friend_data = friend_data_for(
            &state,
            &owner_id,
            owner.land_save_path.as_deref(),
            owner.user_name.as_deref(),
            owner.last_played_time,
        );
        tracing::info!(user_id = owner_id, "odesílám vlastní friendData (POST)");
        protobuf_response(&data::GetFriendDataResponse {
            friend_data: vec![data::get_friend_data_response::FriendDataPair {
                friend_id: Some(owner_id.clone()),
                friend_data: Some(friend_data),
                error: None,
                auth_service: Some(0),
                external_id: Some(owner_id),
            }],
            error: None,
        })
    })
    .await
}

/// POST friendData/{service} – odeslání žádosti o přátelství
/// (JSON tělo). Cíl se resolvuje z MayhemId/UserId/personaId
/// na MayhemId; neexistující cíl i pozvánka sám sobě se odmítnou.
async fn send_friend_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let Some(token) = request_token(&headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "No auth token"})),
            )
                .into_response();
        };
        let owner = match state.db.user_by_access_token(&token) {
            Ok(Some(owner)) => owner,
            _ => {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": "Invalid token"})),
                )
                    .into_response();
            }
        };
        let Some(from_id) = owner.mayhem_id else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };

        let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let to_id = [
            "toId",
            "friendMayhemId",
            "targetId",
            "personaId",
            "recipientId",
        ]
        .iter()
        .find_map(|key| parsed.get(key))
        .and_then(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            Value::Number(number) => number.as_i64().map(|n| n.to_string()),
            _ => None,
        });
        let Some(to_id) = to_id else {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": "Missing or invalid target friend ID"})),
            )
                .into_response();
        };

        match state
            .db
            .create_pending_invitation(&from_id, &to_id, now_secs())
        {
            Ok(InviteOutcome::Created) => {
                warm_friend_data_after_activity(&state, "invite", &[&from_id, &to_id]);
                tracing::info!(from_id, to_id, "žádost o přátelství vytvořena");
                axum::Json(json!({"success": true, "status": "pending"})).into_response()
            }
            Ok(InviteOutcome::AlreadyExists(status)) => {
                axum::Json(json!({"success": true, "status": status})).into_response()
            }
            Ok(InviteOutcome::SelfInvite) => (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": "Cannot invite yourself"})),
            )
                .into_response(),
            Ok(InviteOutcome::TargetNotFound) => (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"error": "Target user not found"})),
            )
                .into_response(),
            Ok(InviteOutcome::SenderNotFound) => (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}
