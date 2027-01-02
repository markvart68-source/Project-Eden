//! Modul 9 · Pozvánky (žádosti o přátelství).
//!
//! Náhrada za `src/routes/mhRoutes/games/invitations.controller.js`
//! včetně legacy endpointů a `/2/users` aliasů. Mountuje se stejně
//! jako friends: `/mh/games`, `/friends` i `/2/users`.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use serde_json::{Value, json};

use super::common::{
    blocking, check_friend_read_auth, iso8601_utc, now_secs, request_token, safe_display_name,
};
use super::friends::{empty_page, warm_friend_data_after_activity};
use crate::app::AppState;
use crate::db::{AcceptOutcome, FriendEntry, InviteOutcome};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/{user_id}/invitations/inbound", get(inbound))
        .route("/{user_id}/invitations/inbound/", get(inbound))
        .route("/{user_id}/invitations/outbound", get(outbound))
        .route("/{user_id}/invitations/outbound/", get(outbound))
        .route(
            "/{user_id}/invitations/outbound/{to_user_id}",
            post(send_invitation).delete(cancel_outbound_invitation),
        )
        .route(
            "/{user_id}/invitations/outbound/{to_user_id}/",
            post(send_invitation).delete(cancel_outbound_invitation),
        )
        .route(
            "/{user_id}/invitations/inbound/{from_user_id}",
            post(accept_invitation),
        )
        .route(
            "/{user_id}/invitations/inbound/{from_user_id}/",
            post(accept_invitation),
        )
        .route("/invitations/inbound", post(legacy_inbound))
        .route("/invitations/inbound/", post(legacy_inbound))
        .route("/invitations/outbound", post(legacy_outbound))
        .route("/invitations/outbound/", post(legacy_outbound))
        .route("/friend/invite", post(legacy_invite))
        .route("/friend/invite/", post(legacy_invite))
        .route("/friend/accept", post(legacy_accept))
        .route("/friend/accept/", post(legacy_accept))
        .route("/friend/decline", post(legacy_decline))
        .route("/friend/decline/", post(legacy_decline))
        .route("/friend/remove", post(legacy_remove))
        .route("/friend/remove/", post(legacy_remove))
        .route("/{user_id}/friends/{friend_id}", delete(remove_friend))
        .route("/{user_id}/friends/{friend_id}/", delete(remove_friend))
        .route("/2/users/{user_id}/invitations/inbound", get(inbound))
        .route("/2/users/{user_id}/invitations/inbound/", get(inbound))
        .route("/2/users/{user_id}/invitations/outbound", get(outbound))
        .route("/2/users/{user_id}/invitations/outbound/", get(outbound))
        .route(
            "/2/users/{user_id}/invitations/outbound/{to_user_id}",
            post(send_invitation_alias).delete(cancel_outbound_invitation),
        )
        .route(
            "/2/users/{user_id}/invitations/outbound/{to_user_id}/",
            post(send_invitation_alias).delete(cancel_outbound_invitation),
        )
        .route(
            "/2/users/{user_id}/invitations/inbound/{from_user_id}",
            post(accept_invitation),
        )
        .route(
            "/2/users/{user_id}/invitations/inbound/{from_user_id}/",
            post(accept_invitation),
        )
        .route(
            "/2/users/{user_id}/friends/{friend_id}",
            delete(remove_friend_alias),
        )
        .route(
            "/2/users/{user_id}/friends/{friend_id}/",
            delete(remove_friend_alias),
        )
}

fn format_invitation_entry(entry: &FriendEntry) -> Value {
    json!({
        "timestamp": entry.created_at * 1_000_000,
        "userId": entry.mayhem_id,
        "dateTime": iso8601_utc(entry.created_at),
        "inviteTags": {"invite_surface": "unknown"},
        "userType": "NUCLEUS_USER",
        "displayName": safe_display_name(entry.user_name.as_deref()),
        "personaId": entry.mayhem_id,
        "nickName": safe_display_name(entry.user_name.as_deref()),
    })
}

fn page(entries: &[FriendEntry]) -> Value {
    let formatted: Vec<Value> = entries.iter().map(format_invitation_entry).collect();
    json!({
        "entries": formatted,
        "pagingInfo": {"size": formatted.len(), "offset": 0, "totalSize": formatted.len()},
    })
}

fn resolve_mayhem_id(state: &AppState, id: &str) -> Option<String> {
    state.db.resolve_mayhem_id(id).ok().flatten()
}

async fn inbound(
    State(state): State<AppState>,
    AxumPath(user_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let Some(mayhem_id) = resolve_mayhem_id(&state, &user_id) else {
            return axum::Json(empty_page()).into_response();
        };
        // Token vlastníka podle friend_read_auth_mode
        // (výchozí loguj-ale-povol, dávka 4).
        if let Err(response) =
            check_friend_read_auth(&state, &headers, &mayhem_id, "invitations_inbound")
        {
            return response;
        }
        match state.db.inbound_invitations(&mayhem_id) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(_) => axum::Json(empty_page()).into_response(),
        }
    })
    .await
}

async fn outbound(
    State(state): State<AppState>,
    AxumPath(user_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let Some(mayhem_id) = resolve_mayhem_id(&state, &user_id) else {
            return axum::Json(empty_page()).into_response();
        };
        if let Err(response) =
            check_friend_read_auth(&state, &headers, &mayhem_id, "invitations_outbound")
        {
            return response;
        }
        match state.db.outbound_invitations(&mayhem_id) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(_) => axum::Json(empty_page()).into_response(),
        }
    })
    .await
}

/// POST odchozí pozvánka – vždy 204 (i při chybě), jako
/// originál; ID se ale resolvují na MayhemId a neexistující
/// cíl ani pozvánka sám sobě se nevytvoří.
async fn send_invitation(
    State(state): State<AppState>,
    AxumPath((user_id, to_user_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        if matches!(
            state
                .db
                .create_pending_invitation(&user_id, &to_user_id, now_secs()),
            Ok(InviteOutcome::Created)
        ) {
            warm_friend_data_after_activity(&state, "invite", &[&user_id, &to_user_id]);
        }
        StatusCode::NO_CONTENT.into_response()
    })
    .await
}

/// Alias varianta – stejné jednotné resolvování i odmítnutí
/// neexistujícího cíle / pozvánky sám sobě.
async fn send_invitation_alias(
    State(state): State<AppState>,
    AxumPath((user_id, to_user_id)): AxumPath<(String, String)>,
) -> Response {
    send_invitation(State(state), AxumPath((user_id, to_user_id))).await
}

/// DELETE odchozí pozvánka – zrušení odeslané žádosti
/// o přátelství (klient volá
/// `DELETE /friends/2/users/<id>/invitations/outbound/<id>`,
/// dřív 405). Maže jen pending řádek vlastník → cíl,
/// přijaté přátelství nikdy. Idempotentní: opakované
/// smazání i neexistující pozvánka/účet vrací 204 jako
/// ostatní herní invitation zápisy. Token vlastníka se
/// ověřuje podle `friend_read_auth_mode` (výchozí log,
/// protože klient u friends cest platný token vlastníka
/// prokazatelně neposílá vždy; enforce až po ověření
/// v logu).
async fn cancel_outbound_invitation(
    State(state): State<AppState>,
    AxumPath((user_id, to_user_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let (Some(owner), Some(target)) = (
            resolve_mayhem_id(&state, &user_id),
            resolve_mayhem_id(&state, &to_user_id),
        ) else {
            return StatusCode::NO_CONTENT.into_response();
        };
        if let Err(response) =
            check_friend_read_auth(&state, &headers, &owner, "invitations_outbound_delete")
        {
            return response;
        }
        match state.db.delete_friend(&owner, &target, "pending") {
            Ok(_) => {
                warm_friend_data_after_activity(&state, "invite_cancel", &[&owner, &target]);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

/// POST přijetí pozvánky – vždy 204, reciproční vztah
/// vznikne transakčně spolu s přijetím.
async fn accept_invitation(
    State(state): State<AppState>,
    AxumPath((user_id, from_user_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        if matches!(
            state
                .db
                .accept_invitation_resolved(&from_user_id, &user_id, now_secs()),
            Ok(AcceptOutcome::Accepted)
        ) {
            warm_friend_data_after_activity(&state, "invite_accept", &[&from_user_id, &user_id]);
        }
        StatusCode::NO_CONTENT.into_response()
    })
    .await
}

fn legacy_owner(state: &AppState, headers: &HeaderMap) -> Result<String, Response> {
    let Some(token) = request_token(headers) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "No auth token"})),
        )
            .into_response());
    };
    match state.db.user_by_access_token(&token) {
        Ok(Some(owner)) => owner.mayhem_id.ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response()
        }),
        _ => Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "Invalid token"})),
        )
            .into_response()),
    }
}

async fn legacy_inbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match legacy_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        match state.db.inbound_invitations(&owner) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}

async fn legacy_outbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match legacy_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        match state.db.outbound_invitations(&owner) {
            Ok(entries) => axum::Json(page(&entries)).into_response(),
            Err(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}

fn body_field(body: &Bytes, key: &str) -> Option<String> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    match parsed.get(key)? {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => number.as_i64().map(|n| n.to_string()),
        _ => None,
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, axum::Json(json!({"error": message}))).into_response()
}

async fn legacy_invite(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(to_id)) = (body_field(&body, "fromId"), body_field(&body, "toId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or toId");
        };
        match state
            .db
            .create_pending_invitation(&from_id, &to_id, now_secs())
        {
            Ok(InviteOutcome::Created) => {
                warm_friend_data_after_activity(&state, "invite", &[&from_id, &to_id]);
                axum::Json(json!({"success": true, "status": "pending"})).into_response()
            }
            Ok(InviteOutcome::AlreadyExists(status)) => (
                StatusCode::CONFLICT,
                axum::Json(json!({"error": "Friend request already exists", "status": status})),
            )
                .into_response(),
            Ok(InviteOutcome::SelfInvite) => {
                json_error(StatusCode::BAD_REQUEST, "Cannot invite yourself")
            }
            Ok(InviteOutcome::SenderNotFound | InviteOutcome::TargetNotFound) => {
                json_error(StatusCode::NOT_FOUND, "User not found")
            }
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_accept(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(acceptor_id)) =
            (body_field(&body, "fromId"), body_field(&body, "acceptorId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or acceptorId");
        };
        match state
            .db
            .accept_invitation_resolved(&from_id, &acceptor_id, now_secs())
        {
            Ok(AcceptOutcome::Accepted) => {
                warm_friend_data_after_activity(&state, "invite_accept", &[&from_id, &acceptor_id]);
                axum::Json(json!({"success": true, "status": "accepted"})).into_response()
            }
            Ok(_) => json_error(StatusCode::NOT_FOUND, "Friend request not found"),
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_decline(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(decliner_id)) =
            (body_field(&body, "fromId"), body_field(&body, "declinerId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or declinerId");
        };
        match state
            .db
            .delete_friend_resolved(&from_id, &decliner_id, Some("pending"))
        {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend request not found"),
            Ok(_) => {
                warm_friend_data_after_activity(
                    &state,
                    "invite_decline",
                    &[&from_id, &decliner_id],
                );
                axum::Json(json!({"success": true})).into_response()
            }
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn legacy_remove(State(state): State<AppState>, body: Bytes) -> Response {
    blocking(move || {
        let (Some(from_id), Some(to_id)) = (body_field(&body, "fromId"), body_field(&body, "toId"))
        else {
            return json_error(StatusCode::BAD_REQUEST, "Missing fromId or toId");
        };
        // Odebrání přítele maže vztah v obou směrech, ať
        // nezůstane asymetrický accepted řádek.
        match state.db.delete_friend_resolved(&from_id, &to_id, None) {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend relationship not found"),
            Ok(_) => {
                warm_friend_data_after_activity(&state, "friend_remove", &[&from_id, &to_id]);
                axum::Json(json!({"success": true})).into_response()
            }
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

/// DELETE /{userId}/friends/{friendId} – obousměrné smazání.
/// Originál má v SQL precedenční bug (`A OR B AND status`); tady se
/// maže obousměrně bez ohledu na status jako v alias variantě.
async fn remove_friend(
    State(state): State<AppState>,
    AxumPath((user_id, friend_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        let Some(user) = resolve_mayhem_id(&state, &user_id) else {
            return json_error(StatusCode::NOT_FOUND, "User not found");
        };
        let Some(friend) = resolve_mayhem_id(&state, &friend_id) else {
            return json_error(StatusCode::NOT_FOUND, "Friend not found");
        };
        match state.db.delete_friend_both_ways(&user, &friend) {
            Ok(0) => json_error(StatusCode::NOT_FOUND, "Friend relationship not found"),
            Ok(_) => {
                warm_friend_data_after_activity(&state, "friend_remove", &[&user, &friend]);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        }
    })
    .await
}

async fn remove_friend_alias(
    State(state): State<AppState>,
    AxumPath((user_id, friend_id)): AxumPath<(String, String)>,
) -> Response {
    blocking(move || {
        let Some(user) = resolve_mayhem_id(&state, &user_id) else {
            return json_error(StatusCode::NOT_FOUND, "User not found");
        };
        let Some(friend) = resolve_mayhem_id(&state, &friend_id) else {
            return json_error(StatusCode::NOT_FOUND, "Friend not found");
        };
        match state.db.delete_friend_both_ways(&user, &friend) {
            Ok(_) => {
                warm_friend_data_after_activity(&state, "friend_remove", &[&user, &friend]);
                StatusCode::NO_CONTENT.into_response()
            }
            Err(_) => StatusCode::NOT_FOUND.into_response(),
        }
    })
    .await
}
