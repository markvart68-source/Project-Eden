//! Modul 19 · Identity proxy.
//!
//! Náhrada za `src/routes/proxyRoutes/identity/identity.controller.js`.
//! Jde o lokální emulaci EA identity služeb (personas, geo/age, links,
//! progreg code, pozvánky), ne o skutečnou proxy – ven volá jen
//! progreg/code, a to jen když je zapnutá TSTO API (reqwest) nebo
//! SMTP (lettre). Mountováno pod `/proxy/identity` jako originál
//! (včetně `//proxy/...`, které normalizuje middleware v app.rs).

use std::collections::HashMap;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use serde_json::{Value, json};

use super::common::{
    blocking, decode_request_body, internal_error, iso8601_utc, now_secs, safe_display_name,
};
use super::friends::warm_friend_data_after_activity;
use crate::app::AppState;
use crate::db::{AcceptOutcome, InviteOutcome, UserRecord};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/pids//personas", get(no_mediator))
        .route("/pids//personas/", get(no_mediator))
        .route("/pids/{who}/personas", get(personas_by_pid))
        .route("/pids/{who}/personas/", get(personas_by_pid))
        .route("/pids/me/personas/{who}", get(persona_me))
        .route("/pids/me/personas/{who}/", get(persona_me))
        .route("/personas", get(search_personas))
        .route("/personas/", get(search_personas))
        .route("/geoagerequirements", get(geo_age_requirements))
        .route("/geoagerequirements/", get(geo_age_requirements))
        .route("/progreg/code", post(progreg_code))
        .route("/progreg/code/", post(progreg_code))
        .route("/links", get(links))
        .route("/links/", get(links))
        .route("/invitations/inbound", get(invitations_inbound))
        .route("/invitations/inbound/", get(invitations_inbound))
        .route("/invitations/outbound", get(invitations_outbound))
        .route("/invitations/outbound/", get(invitations_outbound))
        .route("/invitations", post(send_invitation))
        .route("/invitations/", post(send_invitation))
        .route("/friends/inviteFriend", post(invite_friend))
        .route("/friends/inviteFriend/", post(invite_friend))
        .route("/friends/confirmInvitation", post(confirm_invitation))
        .route("/friends/confirmInvitation/", post(confirm_invitation))
        .route("/friends/deleteFriend", post(delete_friend))
        .route("/friends/deleteFriend/", post(delete_friend))
        .route("/friends/{*rest}", any(unknown_friend_endpoint))
}

fn message(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "message": text }))).into_response()
}

fn error_json(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "error": text }))).into_response()
}

/// Bearer token z Authorization hlavičky. Originál na chybějící
/// hlavičce spadl; tady vracíme zamýšlené 400.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.split(' ').nth(1)?.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

/// Token pozvánkových endpointů originálu (v tomto pořadí).
fn invitation_token(headers: &HeaderMap) -> Option<String> {
    for name in [
        "nucleus_token",
        "mh_auth_params",
        "authorization",
        "x-auth-token",
    ] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok())
            && !value.is_empty()
        {
            // Authorization může být "Bearer <token>".
            return Some(value.strip_prefix("Bearer ").unwrap_or(value).to_owned());
        }
    }
    None
}

fn persona_json(user: &UserRecord, anonymous: bool) -> Value {
    // E-mail se jako displayName nikdy nevrací.
    let name = safe_display_name(user.user_name.as_deref()).unwrap_or_else(|| "user".to_owned());
    let mut persona = json!({
        "dateCreated": "2024-12-12T15:42Z",
        "displayName": name,
        "isVisible": true,
        "lastAuthenticated": "",
        "name": name,
        "namespaceName": if user.user_email.is_some() { "cem_ea_id" } else { "gsp-redcrow-simpsons4" },
        "personaId": user.user_id,
        "pidId": user.user_id,
        "showPersona": "EVERYONE",
        "status": "ACTIVE",
        "statusReasonCode": "",
    });
    if anonymous {
        persona["anonymousId"] = json!("user");
    }
    persona
}

/// Společná kontrola personas endpointů: token musí patřit uživateli.
fn checked_user(state: &AppState, headers: &HeaderMap, who: &str) -> Result<UserRecord, Response> {
    let Some(token) = bearer_token(headers) else {
        return Err(message(StatusCode::BAD_REQUEST, "No Authorization Header"));
    };
    let user = match state.db.user_by_user_id(who) {
        Ok(Some(user)) => user,
        Ok(None) => {
            return Err(message(
                StatusCode::BAD_REQUEST,
                "No user could be found with that UserId",
            ));
        }
        Err(err) => {
            tracing::error!(%err, who, "dotaz na uživatele selhal");
            return Err(internal_error());
        }
    };
    if user.user_access_token.as_deref() != Some(token.as_str()) {
        return Err(message(StatusCode::BAD_REQUEST, "Tokens do not match"));
    }
    Ok(user)
}

async fn no_mediator() -> Response {
    // Klient 4.69.5 volá prázdné pid při startu; 404 ho shazovalo,
    // prázdný seznam person je bezpečná odpověď.
    (
        StatusCode::OK,
        axum::Json(json!({ "personas": { "persona": [] } })),
    )
        .into_response()
}

async fn personas_by_pid(
    State(state): State<AppState>,
    AxumPath(who): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || match checked_user(&state, &headers, &who) {
        Ok(user) => (
            StatusCode::OK,
            axum::Json(json!({ "personas": { "persona": [persona_json(&user, false)] } })),
        )
            .into_response(),
        Err(response) => response,
    })
    .await
}

async fn persona_me(
    State(state): State<AppState>,
    AxumPath(who): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || match checked_user(&state, &headers, &who) {
        Ok(user) => (
            StatusCode::OK,
            axum::Json(json!({ "persona": persona_json(&user, true) })),
        )
            .into_response(),
        Err(response) => response,
    })
    .await
}

async fn search_personas(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        // Klient hledá přes displayName; username/name/search
        // jsou aliasy pro stejné hledání přátel podle username.
        let Some(display_name) = ["displayName", "username", "name", "search"]
            .iter()
            .find_map(|key| query.get(*key))
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        else {
            return message(StatusCode::BAD_REQUEST, "Missing displayName");
        };
        if display_name.chars().count() > 128 {
            return message(StatusCode::BAD_REQUEST, "displayName too long");
        }
        let wildcard = display_name.contains('*');
        // Samotné `*` (nebo jen zástupné znaky) by vypsalo
        // hráče bez hledaného textu – odmítnout.
        if wildcard && display_name.trim_matches('*').trim().is_empty() {
            return message(StatusCode::BAD_REQUEST, "Missing displayName");
        }
        // Escapování LIKE (%/_/\\) a limit 50 řeší DB vrstva;
        // `*` je jediný zástupný znak.
        let users = match state.db.search_personas(display_name, wildcard) {
            Ok(users) => users,
            Err(err) => {
                tracing::error!(%err, "hledání person selhalo");
                return internal_error();
            }
        };
        let personas: Vec<Value> = users
            .iter()
            .map(|user| {
                let user_id = user.user_id.map(|id| id.to_string()).unwrap_or_default();
                let mayhem_id = user.mayhem_id.clone().unwrap_or_else(|| user_id.clone());
                // Nikdy e-mail jako displayName.
                let name = safe_display_name(user.user_name.as_deref())
                    .unwrap_or_else(|| "user".to_owned());
                json!({
                    "dateCreated": iso8601_utc(now_secs()),
                    "displayName": name,
                    "isVisible": true,
                    "lastAuthenticated": "",
                    "name": name,
                    "namespaceName": if user.user_email.is_some() { "cem_ea_id" } else { "gsp-redcrow-simpsons4" },
                    "personaId": user_id,
                    "pidId": user_id,
                    "showPersona": "EVERYONE",
                    "status": "ACTIVE",
                    "statusReasonCode": "",
                    "userId": user_id,
                    "username": name,
                    "mayhemId": mayhem_id,
                    "accountId": user_id,
                })
            })
            .collect();
        (
            StatusCode::OK,
            axum::Json(json!({ "personas": { "persona": personas } })),
        )
            .into_response()
    })
    .await
}

fn geo_age_requirements_response(state: &AppState) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "geoAgeRequirements": {
                "country": state.config.geo_country,
                "minAgeWithConsent": state.config.geo_min_age_with_consent,
                "minLegalContactAge": state.config.geo_min_legal_contact_age,
                "minLegalRegAge": state.config.geo_min_legal_reg_age,
            }
        })),
    )
        .into_response()
}

async fn geo_age_requirements(State(state): State<AppState>) -> Response {
    geo_age_requirements_response(&state)
}

/// GET /rest/agerequirements/ip – alias z analýzy klienta
/// (dávka 4), výchozí vypnutý
/// (`age_requirements_ip_alias_enabled`): původní server
/// tenhle endpoint nemá a tvar odpovědi, jaký klient čeká,
/// nelze ověřit. Zapnutý vrací stejnou odpověď jako
/// geoagerequirements (země z konfigurace, ne podle IP)
/// a každé volání zaloguje, aby šlo při testu s reálným
/// klientem poznat, jestli mu tvar sedí. Vypnutý = 404
/// jako dosud.
pub async fn age_requirements_ip_alias(State(state): State<AppState>) -> Response {
    if !state.config.age_requirements_ip_alias_enabled {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    }
    tracing::info!(
        "volán neověřený alias /rest/agerequirements/ip, vracím geoAgeRequirements odpověď"
    );
    geo_age_requirements_response(&state)
}

async fn links(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    blocking(move || {
        let Some(token) = bearer_token(&headers) else {
            return message(StatusCode::BAD_REQUEST, "No Authorization Header");
        };
        let user = match state.db.user_by_access_token(&token) {
            Ok(Some(user)) => user,
            Ok(None) => return message(StatusCode::BAD_REQUEST, "Invalid token"),
            Err(err) => {
                tracing::error!(%err, "dotaz na uživatele podle tokenu selhal");
                return internal_error();
            }
        };
        (
            StatusCode::OK,
            axum::Json(json!({
                "pidGamePersonaMappings": {
                    "pidGamePersonaMapping": [{
                        "newCreated": false,
                        "personaId": user.user_id,
                        "personaNamespace": query
                            .get("personaNamespace")
                            .cloned()
                            .unwrap_or_else(|| "gsp-redcrow-simpsons4".to_owned()),
                        "pidGamePersonaMappingId": user.user_id,
                        "pidId": user.user_id,
                        "status": "ACTIVE",
                    }]
                }
            })),
        )
            .into_response()
    })
    .await
}

/// Redigovaný důvod odmítnutí progreg/code: jen název důvodu,
/// nikdy hodnoty tokenů, e-mailů ani kódů (živý log alpha.23
/// ukázal 400 bez důvodu, takže nešlo poznat příčinu).
fn progreg_reject(reason: &'static str, text: &str) -> Response {
    tracing::warn!(reason, "progreg/code odmítnut");
    message(StatusCode::BAD_REQUEST, text)
}

/// POST /progreg/code – ověřovací kód e-mailem (TSTO API / SMTP).
/// Klient 4.69.5 volá endpoint ještě s anonymním tokenem
/// zařízení (registrace právě vytvořila/převedla účet), takže
/// anonymní token smí požádat o kód pro registrovaný e-mail –
/// kód jde jen vlastníkovi schránky a platí rate limity, stejně
/// jako v originálu, který shodu tokenu a e-mailu nekontroloval.
/// Token jiného registrovaného účtu se odmítne. Tělo může být
/// gzip/deflate (klient komprimuje i JSON), token přijímáme
/// z Authorization i herních hlaviček (nucleus_token apod.).
/// Bez nastavené služby jasná 503 místo prázdného 200.
async fn progreg_code(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer_token(&headers).or_else(|| invitation_token(&headers)) else {
        return progreg_reject("missing_token", "No Authorization Header");
    };
    let decoded = match decode_request_body(&headers, &body, 64 * 1024) {
        Ok(decoded) => decoded,
        Err(_) => return progreg_reject("invalid_body_encoding", "Invalid JSON"),
    };
    let parsed: Value = match serde_json::from_slice(decoded.trim_ascii()) {
        Ok(value) => value,
        Err(_) => return progreg_reject("invalid_json", "Invalid JSON"),
    };
    let code_type_ok = parsed
        .get("codeType")
        .and_then(Value::as_str)
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("EMAIL"));
    if !code_type_ok {
        return progreg_reject("invalid_code_type", "Invalid codeType");
    }
    let Some(raw_email) = parsed
        .get("email")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_owned)
    else {
        return progreg_reject("missing_email", "Missing Field: email");
    };
    let email = crate::verification::normalize_email(&raw_email);
    if !crate::verification::valid_email(&email) {
        return progreg_reject("invalid_email", "Invalid email");
    }

    let check_state = state.clone();
    let check_email = email.clone();
    let checked = tokio::task::spawn_blocking(move || {
        let token_user = check_state.db.user_by_access_token(&token).ok().flatten();
        let email_user = check_state.db.user_by_email(&check_email).ok().flatten();
        (token_user, email_user)
    })
    .await
    .unwrap_or((None, None));
    let Some(token_user) = checked.0 else {
        return progreg_reject("invalid_token", "Invalid token");
    };
    let Some(email_user) = checked.1 else {
        return progreg_reject("unknown_email", "Invalid email");
    };
    let token_is_anonymous = token_user
        .user_email
        .as_deref()
        .is_none_or(|v| v.trim().is_empty());
    if token_user.mayhem_id != email_user.mayhem_id && !token_is_anonymous {
        return progreg_reject("token_email_mismatch", "Invalid email");
    }

    if let Some(retry_after) = crate::rate_limit::check_code_email_limit(&state, &email) {
        tracing::warn!("rate limit ověřovacích kódů pro e-mail překročen (progreg/code)");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                header::RETRY_AFTER,
                retry_after.as_secs().max(1).to_string(),
            )],
            axum::Json(json!({ "message": "Too many requests" })),
        )
            .into_response();
    }

    match crate::verification::send_code(&state, &email).await {
        Ok(delivery) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "progreg",
                email_user.mayhem_id.as_deref(),
                delivery.audit_result(),
            );
            (StatusCode::OK, "").into_response()
        }
        Err(crate::verification::VerificationError::Unconfigured) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "progreg",
                email_user.mayhem_id.as_deref(),
                "unconfigured",
            );
            message(
                StatusCode::SERVICE_UNAVAILABLE,
                "Verification code delivery is not configured",
            )
        }
        Err(err) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "progreg",
                email_user.mayhem_id.as_deref(),
                "failed",
            );
            message(StatusCode::BAD_GATEWAY, &err.to_string())
        }
    }
}

/// Vlastník podle tokenu pozvánkových endpointů.
fn invitation_owner(state: &AppState, headers: &HeaderMap) -> Result<UserRecord, Response> {
    let Some(token) = invitation_token(headers) else {
        return Err(error_json(StatusCode::UNAUTHORIZED, "No auth token"));
    };
    match state.db.user_by_access_token(&token) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(error_json(StatusCode::UNAUTHORIZED, "Invalid token")),
        Err(err) => {
            tracing::error!(%err, "dotaz na vlastníka tokenu selhal");
            Err(internal_error())
        }
    }
}

fn invitations_response(entries: Vec<crate::db::FriendEntry>) -> Response {
    let entries: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            json!({
                // Originál: (createdAt * 1000) * 1000 (mikrosekundy).
                "timestamp": entry.created_at * 1_000_000,
                "userId": entry.mayhem_id,
                "dateTime": iso8601_utc(entry.created_at),
                "inviteTags": { "invite_surface": "unknown" },
                "userType": "NUCLEUS_USER",
                "displayName": safe_display_name(entry.user_name.as_deref()),
                "personaId": entry.mayhem_id,
                "nickName": safe_display_name(entry.user_name.as_deref()),
            })
        })
        .collect();
    let size = entries.len();
    (
        StatusCode::OK,
        axum::Json(json!({
            "entries": entries,
            "pagingInfo": { "size": size, "offset": 0, "totalSize": size },
        })),
    )
        .into_response()
}

async fn invitations_inbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let mayhem_id = owner.mayhem_id.unwrap_or_default();
        match state.db.inbound_invitations(&mayhem_id) {
            Ok(entries) => invitations_response(entries),
            Err(err) => {
                tracing::error!(%err, "načtení příchozích pozvánek selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn invitations_outbound(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let mayhem_id = owner.mayhem_id.unwrap_or_default();
        match state.db.outbound_invitations(&mayhem_id) {
            Ok(entries) => invitations_response(entries),
            Err(err) => {
                tracing::error!(%err, "načtení odchozích pozvánek selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

/// ID cíle z JSON těla, pole jako v originálu (v tomto pořadí).
fn body_id(body: &Value, fields: &[&str]) -> Option<String> {
    for field in fields {
        match body.get(field) {
            Some(Value::String(value)) if !value.is_empty() => return Some(value.clone()),
            Some(Value::Number(value)) => return Some(value.to_string()),
            _ => {}
        }
    }
    None
}

/// Cíl pozvánky podle ID, nebo podle přesného username
/// (bez ohledu na velikost písmen), když klient pošle
/// jen jméno nalezeného přítele.
fn invitation_target(state: &AppState, body: &Value, id_fields: &[&str]) -> Option<String> {
    if let Some(id) = body_id(body, id_fields) {
        return Some(id);
    }
    let username = ["username", "displayName", "name", "friendUsername"]
        .iter()
        .find_map(|field| body.get(field).and_then(Value::as_str))
        .map(str::trim)
        .filter(|v| !v.is_empty())?;
    state
        .db
        .user_by_username(username)
        .ok()
        .flatten()
        .and_then(|user| user.mayhem_id)
}

fn parse_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

/// Vytvoří pending pozvánku jednotným resolvováním ID
/// (MayhemId/UserId/personaId → MayhemId). Vrací status;
/// neexistující cíl i pozvánka sám sobě jsou chyby.
fn create_invitation(state: &AppState, from_id: &str, to_id: &str) -> Result<String, Response> {
    match state
        .db
        .create_pending_invitation(from_id, to_id, now_secs())
    {
        Ok(InviteOutcome::Created) => {
            warm_friend_data_after_activity(state, "invite", &[from_id, to_id]);
            Ok("pending".to_owned())
        }
        Ok(InviteOutcome::AlreadyExists(status)) => Ok(status),
        Ok(InviteOutcome::SelfInvite) => Err(error_json(
            StatusCode::BAD_REQUEST,
            "Cannot invite yourself",
        )),
        Ok(InviteOutcome::TargetNotFound) => {
            Err(error_json(StatusCode::NOT_FOUND, "Target user not found"))
        }
        Ok(InviteOutcome::SenderNotFound) => {
            Err(error_json(StatusCode::UNAUTHORIZED, "Invalid token"))
        }
        Err(err) => {
            tracing::error!(%err, "vytvoření pozvánky selhalo");
            Err(error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err.to_string(),
            ))
        }
    }
}

async fn send_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let Some(from_id) = owner.mayhem_id.clone() else {
            return error_json(StatusCode::UNAUTHORIZED, "Invalid token");
        };
        let body = parse_body(&body);
        let Some(to_id) = invitation_target(
            &state,
            &body,
            &[
                "toId",
                "friendMayhemId",
                "targetId",
                "personaId",
                "recipientId",
            ],
        ) else {
            return error_json(
                StatusCode::BAD_REQUEST,
                "Missing target friend ID or username",
            );
        };
        match create_invitation(&state, &from_id, &to_id) {
            Ok(status) => (
                StatusCode::OK,
                axum::Json(json!({ "success": true, "status": status })),
            )
                .into_response(),
            Err(response) => response,
        }
    })
    .await
}

async fn invite_friend(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let Some(from_id) = owner.mayhem_id.clone() else {
            return error_json(StatusCode::UNAUTHORIZED, "Invalid token");
        };
        let body = parse_body(&body);
        let Some(to_id) = invitation_target(
            &state,
            &body,
            &["toId", "targetId", "friendId", "personaId", "userId"],
        ) else {
            return error_json(
                StatusCode::BAD_REQUEST,
                "Missing target friend ID or username",
            );
        };
        match create_invitation(&state, &from_id, &to_id) {
            Ok(status) => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/xml")],
                format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FriendInvitationResponse>\n  <resultCode>0</resultCode>\n  <success>true</success>\n  <status>{status}</status>\n</FriendInvitationResponse>"
                ),
            )
                .into_response(),
            Err(response) => response,
        }
    })
    .await
}

async fn confirm_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let Some(user_id) = owner.mayhem_id.clone() else {
            return error_json(StatusCode::UNAUTHORIZED, "Invalid token");
        };
        let body = parse_body(&body);
        let Some(from_id) = body_id(&body, &["fromId", "senderId", "friendId"]) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing sender ID");
        };
        match state
            .db
            .accept_invitation_resolved(&from_id, &user_id, now_secs())
        {
            Ok(AcceptOutcome::Accepted) => {
                warm_friend_data_after_activity(&state, "invite_accept", &[&from_id, &user_id]);
                (
                    StatusCode::OK,
                    axum::Json(json!({ "success": true, "status": "accepted" })),
                )
                    .into_response()
            }
            Ok(_) => error_json(StatusCode::NOT_FOUND, "Friend request not found"),
            Err(err) => {
                tracing::error!(%err, "přijetí pozvánky selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn delete_friend(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    blocking(move || {
        let owner = match invitation_owner(&state, &headers) {
            Ok(owner) => owner,
            Err(response) => return response,
        };
        let Some(user_id) = owner.mayhem_id.clone() else {
            return error_json(StatusCode::UNAUTHORIZED, "Invalid token");
        };
        let body = parse_body(&body);
        let Some(friend_id) = body_id(&body, &["friendId", "targetId", "personaId"]) else {
            return error_json(StatusCode::BAD_REQUEST, "Missing friend ID");
        };
        match state.db.delete_friend_resolved(&user_id, &friend_id, None) {
            Ok(_) => {
                warm_friend_data_after_activity(&state, "friend_remove", &[&user_id, &friend_id]);
                (StatusCode::OK, axum::Json(json!({ "success": true }))).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "smazání přítele selhalo");
                error_json(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    })
    .await
}

async fn unknown_friend_endpoint() -> Response {
    error_json(StatusCode::NOT_FOUND, "Not found")
}
