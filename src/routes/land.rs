//! Modul 7 · Město hráče (land).
//!
//! Náhrada za `src/routes/mhRoutes/games/land.controller.js`.
//! Routy se mountují pod `/mh/games` (viz [`super::games_router`]).

use std::path::{Path, PathBuf};
use std::time::Instant;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use prost::Message;

use super::common::{
    LAND_UPDATE_RESPONSE, authenticate, bad_token, blocking, decode_request_body, internal_error,
    missing_token, not_found_mayhem, now_ms, now_secs, protobuf_bytes, protobuf_response,
    request_token, xml_error, xml_response,
};
use super::event::clear_events_file;
use super::friends::{friend_data_for, warm_friend_data_after_activity};
use crate::app::AppState;
use crate::proto::data;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/bg_gameserver_plugin/protoWholeLandToken/{mayhem_id}",
            post(create_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/protoWholeLandToken/{mayhem_id}/",
            post(create_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/checkToken/{mayhem_id}/protoWholeLandToken/",
            get(check_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/checkToken/{mayhem_id}/protoWholeLandToken",
            get(check_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/deleteToken/{mayhem_id}/protoWholeLandToken/",
            post(delete_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/deleteToken/{mayhem_id}/protoWholeLandToken",
            post(delete_whole_land_token),
        )
        .route(
            "/bg_gameserver_plugin/protoland/{land_id}",
            get(get_land).post(save_land).put(save_land),
        )
        .route(
            "/bg_gameserver_plugin/protoland/{land_id}/",
            get(get_land).post(save_land).put(save_land),
        )
}

/// Limit těla protoland požadavku: stejný jako
/// `DefaultBodyLimit` herních rout (50 MiB originálu).
/// Tělo se čte ručně kvůli měření času nahrávání, takže
/// limit musí vynutit handler sám.
const PROTOLAND_BODY_LIMIT: usize = 52_428_800;

/// Zaznamená fázi načtení/uložení města do histogramu
/// `town_phase_duration_ms` a vrátí její délku v ms
/// pro pomalý log. Jen časy; obsah města ani tokeny se
/// nikdy nelogují ani neměří jako labely.
fn record_phase(operation: &'static str, phase: &'static str, started: Instant) -> u128 {
    let elapsed = started.elapsed();
    crate::metrics::record_town_phase(operation, phase, elapsed.as_secs_f64() * 1000.0);
    elapsed.as_millis()
}

/// POST protoWholeLandToken – vygeneruje nový WholeLandToken.
async fn create_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        // Tady hráč prokazuje identitu – sledujeme session jako originál.
        if let Some(user_id) = user.user_id {
            let hostname = headers
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("default-server");
            state.sessions.track_session(
                &user_id.to_string(),
                &mayhem_id,
                hostname,
                user.user_name.clone(),
            );
            if let Err(err) = state.db.update_last_played(&mayhem_id, now_ms()) {
                tracing::warn!(%err, mayhem_id, "LastPlayedTime se nepodařilo aktualizovat");
            }
        }
        let token = uuid::Uuid::new_v4().to_string();
        if let Err(err) = state.db.update_whole_land_token(&mayhem_id, &token) {
            tracing::error!(%err, mayhem_id, "uložení WholeLandToken selhalo");
            return internal_error();
        }
        protobuf_response(&data::WholeLandTokenResponse {
            token: Some(token),
            conflict: Some(false),
        })
    })
    .await
}

/// GET checkToken – vrátí aktuální WholeLandToken.
async fn check_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    blocking(move || {
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        protobuf_response(&data::WholeLandTokenResponse {
            token: user.whole_land_token,
            conflict: Some(false),
        })
    })
    .await
}

/// POST deleteToken – smaže WholeLandToken, pokud sedí s tělem požadavku.
/// Originál dekóduje tělo ještě před kontrolou tokenu hlavičky.
async fn delete_whole_land_token(
    State(state): State<AppState>,
    AxumPath(mayhem_id): AxumPath<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    blocking(move || {
        let body = match decode_request_body(&headers, &body, 64 * 1024) {
            Ok(body) => body,
            Err(err) => {
                tracing::warn!(%err, "DeleteTokenRequest tělo nelze rozbalit");
                return internal_error();
            }
        };
        let request = match data::DeleteTokenRequest::decode(body.as_slice()) {
            Ok(request) => request,
            Err(err) => {
                tracing::warn!(%err, "DeleteTokenRequest nelze dekódovat");
                return internal_error();
            }
        };
        let user = match authenticate(&state, &mayhem_id, &headers, false) {
            Ok(user) => user,
            Err(response) => return response,
        };
        if request.token != user.whole_land_token {
            return protobuf_response(&data::DeleteTokenResponse {
                result: Some(false),
            });
        }
        if let Err(err) = state.db.update_whole_land_token(&mayhem_id, "") {
            tracing::error!(%err, mayhem_id, "smazání WholeLandToken selhalo");
            return internal_error();
        }
        protobuf_response(&data::DeleteTokenResponse { result: Some(true) })
    })
    .await
}

/// GET protoland – vlastní město, nebo město přijatého přítele.
async fn get_land(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    // Měření fází načtení města: auth, čtení z cache/
    // disku, souhrn akcí přátel, dekódování (nebo raw
    // patch) a enkódování odpovědi. Jen časy a velikosti,
    // nikdy obsah města ani token.
    let handler_started = Instant::now();
    blocking(move || {
        let auth_started = Instant::now();
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        // Identifikace žadatele podle tokenu (chyba se jen loguje).
        let requesting_mayhem_id = match state.db.user_by_access_token(&token) {
            Ok(Some(requester)) => {
                if let Some(user_id) = requester.user_id {
                    state.sessions.update_activity(&user_id.to_string());
                }
                requester.mayhem_id
            }
            Ok(None) => None,
            Err(err) => {
                tracing::error!(%err, "identifikace žadatele podle tokenu selhala");
                None
            }
        };

        let owner = match state.db.user_by_mayhem_or_user_id(&land_id) {
            Ok(Some(owner)) => owner,
            // Originál pro neexistujícího uživatele vrací prázdný land.
            Ok(None) => {
                return protobuf_response(&data::LandMessage {
                    id: Some(land_id),
                    ..Default::default()
                });
            }
            Err(err) => {
                tracing::error!(%err, land_id, "dotaz na vlastníka landu selhal");
                return internal_error();
            }
        };
        let owner_mayhem_id = owner.mayhem_id.clone().unwrap_or_else(|| land_id.clone());
        let is_own_land = owner.user_access_token.as_deref() == Some(token.as_str());

        let is_friend = if !is_own_land {
            match &requesting_mayhem_id {
                Some(requester) => state
                    .db
                    .is_accepted_friend(requester, &owner_mayhem_id)
                    .unwrap_or_else(|err| {
                        tracing::error!(%err, "kontrola přátelství selhala");
                        false
                    }),
                None => false,
            }
        } else {
            false
        };

        if !is_own_land && !is_friend {
            // Překlep „AcessToken“ je i v originálu této routy.
            return super::common::bad_token_typo();
        }

        let auth_ms = record_phase("load", "auth", auth_started);
        let Some(save_path) = crate::mayhem_id::resolve_player_file(
            &state.config.data_directory,
            &owner_mayhem_id,
            "land",
            owner.land_save_path.as_deref(),
        ) else {
            return land_not_found();
        };
        let read_started = Instant::now();
        let bytes = match state.town_cache.read(&owner_mayhem_id, &save_path) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            _ => return land_not_found(),
        };
        let read_ms = record_phase("load", "read", read_started);
        let town_size = bytes.len();
        // Souhrn akcí přátel z DB/.events (allFriendActionsCount)
        // se plní i vlastníkovi při načtení vlastního města,
        // ne jen návštěvě přítele.
        let summary_started = Instant::now();
        let summary = crate::friend_visits::get_friend_actions_summary(
            &state.db,
            &state.config.data_directory,
            &owner_mayhem_id,
        );
        let friend_actions = data::land_message::FriendActionCount {
            time: Some(summary.last_action_time),
            count: Some(summary.total_actions as i32),
            ..Default::default()
        };
        let summary_ms = record_phase("load", "summary", summary_started);
        // Dávka 5: vlastní město bez dekódování a re-enkódování
        // (protoland_raw_enabled, výchozí zapnuté). Uložené
        // bajty se pošlou jak jsou, jen se na úrovni drátů
        // nahradí id a allFriendActionsCount; neznámá pole
        // novějšího klienta se zachovají. Poškozený drátový
        // formát spadne na dekódovací cestu níže, která ho
        // odmítne jako dosud. Návštěva přítele raw cestu
        // nepoužívá (doplňuje se seznam návštěvníků).
        if is_own_land && state.config.protoland_raw_enabled {
            let encode_started = Instant::now();
            match crate::land_wire::patch_own_land(&bytes, &land_id, &friend_actions) {
                Some(patched) => {
                    crate::metrics::record_protoland_raw("hit");
                    let encode_ms = record_phase("load", "encode", encode_started);
                    log_slow_load(
                        &land_id,
                        town_size,
                        auth_ms,
                        read_ms,
                        summary_ms,
                        0,
                        encode_ms,
                        true,
                        handler_started,
                    );
                    return protobuf_bytes(patched);
                }
                None => {
                    crate::metrics::record_protoland_raw("fallback");
                    tracing::warn!(
                        land_id,
                        "raw protoland: drátový formát města není v pořádku, dekóduji jako dosud"
                    );
                }
            }
        }
        let decode_started = Instant::now();
        let mut land = match data::LandMessage::decode(&bytes[..]) {
            Ok(land) => land,
            Err(err) => {
                tracing::error!(%err, land_id, "uložený LandMessage nelze dekódovat");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        land.id = Some(land_id.clone());
        let decode_ms = record_phase("load", "decode", decode_started);

        // Návštěva přítele: zaznamenej ji (modul 20) a doplň seznam
        // návštěvníků z .events souboru a FriendVisits tabulky.
        if !is_own_land && is_friend {
            if let Some(visitor_id) = &requesting_mayhem_id {
                crate::friend_visits::record_friend_visit(&state.db, visitor_id, &owner_mayhem_id);
                if let Ok(Some(visitor)) = state.db.user_by_mayhem_id(visitor_id)
                    && let Some(user_id) = visitor.user_id
                {
                    state
                        .sessions
                        .set_visiting_friend(&user_id.to_string(), &owner_mayhem_id);
                }
            }
            land.friend_list_data = visitor_friend_list(&state, &owner_mayhem_id);
            // FriendData navštíveného hned v odpovědi
            // návštěvy, doplněná stejně jako v GET
            // friendData (jméno z účtu, úroveň, poslední
            // hraní), i když uložené město friendData
            // nemá nebo ji má neúplnou. Klient pole
            // LandMessage.friendData už čte, takže tvar
            // odpovědi se nemění.
            land.friend_data = Some(friend_data_for(
                &state,
                &owner_mayhem_id,
                owner.land_save_path.as_deref(),
                owner.user_name.as_deref(),
                owner.last_played_time,
            ));
            // Souhrn návštěvníka předpočítat, ať vlastník
            // při příštím friendData vidí návštěvníka hned
            // a bez dekódování jeho města.
            if let Some(visitor_id) = &requesting_mayhem_id {
                warm_friend_data_after_activity(&state, "visit", &[visitor_id, &owner_mayhem_id]);
            }
        }
        land.all_friend_actions_count = Some(friend_actions);
        let encode_started = Instant::now();
        let response = protobuf_response(&land);
        let encode_ms = record_phase("load", "encode", encode_started);
        log_slow_load(
            &land_id,
            town_size,
            auth_ms,
            read_ms,
            summary_ms,
            decode_ms,
            encode_ms,
            false,
            handler_started,
        );
        response
    })
    .await
}

/// Pomalé načtení města (fáze handleru >= 1 s) do logu
/// a metrik. Jen časy a velikost, nikdy obsah města
/// ani token. Odeslání odpovědi klientovi v měření
/// není (handler končí předáním odpovědi frameworku);
/// když access log ukáže dlouhý požadavek a fáze tady
/// budou rychlé, čas vznikl na síti ke klientovi.
#[allow(clippy::too_many_arguments)]
fn log_slow_load(
    land_id: &str,
    town_size: usize,
    auth_ms: u128,
    read_ms: u128,
    summary_ms: u128,
    decode_ms: u128,
    encode_ms: u128,
    raw: bool,
    handler_started: Instant,
) {
    let handler_ms = record_phase("load", "total", handler_started);
    if handler_ms >= 1_000 {
        tracing::warn!(
            mayhem_id = land_id,
            size = town_size,
            auth_ms,
            read_ms,
            summary_ms,
            decode_ms,
            encode_ms,
            raw,
            handler_ms,
            "pomalé načtení města (fáze handleru; odeslání odpovědi klientovi v měření není)"
        );
        metrics::counter!("town_load_slow_total").increment(1);
    }
}

fn land_not_found() -> Response {
    xml_error(
        StatusCode::NOT_FOUND,
        404,
        "NO_SUCH_RESOURCE",
        "LAND_NOT_FOUND",
    )
}

fn visitor_friend_list(
    state: &AppState,
    owner_mayhem_id: &str,
) -> Vec<data::land_message::FriendListData> {
    let events = crate::friend_events::load_events(
        &state.config.data_directory,
        owner_mayhem_id,
        super::common::now_secs(),
    );
    let mut visitors: Vec<String> = Vec::new();
    // Návštěvníci z FriendVisits (modul 20) i z .events souboru.
    for visit in crate::friend_visits::get_friend_visitors(&state.db, owner_mayhem_id, 50) {
        if !visitors.contains(&visit.visitor_mayhem_id) {
            visitors.push(visit.visitor_mayhem_id);
        }
    }
    for event in events {
        if let Some(from) = event.from_player_id
            && !visitors.contains(&from)
        {
            visitors.push(from);
        }
    }
    visitors
        .into_iter()
        .map(|visitor_id| data::land_message::FriendListData {
            header: Some(data::land_message::EntityHeader { id: Some(0) }),
            friend_id: Some(visitor_id),
            hide_in_map: Some(false),
            has_been_visited: Some(true),
            is_origin: Some(false),
        })
        .collect()
}

/// POST/PUT protoland – uloží raw LandMessage. Na rozdíl od
/// originálu se obsah validuje a zapisuje atomicky (viz
/// town_store): poškozené/prázdné tělo existující město
/// nepřepíše. WholeLandToken (hlavička `land-update-token`)
/// se výchozí jako v originálu neověřuje – chybějící/
/// nesouhlasící se jen zaloguje; vynutit jde opt-in přes
/// `enforce_whole_land_token_on_save` (dávka 4), až po
/// ověření v logu, že ho klient posílá konzistentně.
async fn save_land(
    State(state): State<AppState>,
    AxumPath(land_id): AxumPath<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // Měření fází uložení (2026-12-31: POST protoland
    // na VPS trval 4,9 s, jednou 120 s do 504 a 14,3 s).
    // Tělo se čte ručně, aby šel změřit i čas nahrávání
    // těla klientem/sítí (upload), ne jen fáze handleru
    // po přečtení těla jako dosud. Limit je stejný jako
    // DefaultBodyLimit herních rout; obsah města ani
    // tokeny se nikdy nelogují.
    let handler_started = Instant::now();
    let upload_started = Instant::now();
    let body: Bytes = match axum::body::to_bytes(body, PROTOLAND_BODY_LIMIT).await {
        Ok(body) => body,
        Err(err) => {
            tracing::warn!(%err, mayhem_id = land_id, "tělo města nelze přečíst (limit/chyba nahrávání)");
            return (StatusCode::PAYLOAD_TOO_LARGE, "Payload Too Large").into_response();
        }
    };
    let upload_ms = record_phase("save", "upload", upload_started);
    blocking(move || {
        let auth_started = Instant::now();
        let compressed_size = body.len();
        let Some(token) = request_token(&headers) else {
            return missing_token();
        };
        let user = match state.db.user_by_mayhem_id(&land_id) {
            Ok(Some(user)) => user,
            Ok(None) => return not_found_mayhem(),
            Err(err) => {
                tracing::error!(%err, land_id, "dotaz na uživatele selhal");
                return internal_error();
            }
        };
        if user.user_access_token.as_deref() != Some(token.as_str()) {
            return bad_token();
        }
        // WholeLandToken z hlavičky land-update-token
        // (stejná hlavička jako extraLandUpdate).
        let whole_land_token = headers
            .get("land-update-token")
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty());
        let whole_land_ok = whole_land_token.is_some()
            && user
                .whole_land_token
                .as_deref()
                .is_some_and(|stored| !stored.is_empty() && Some(stored) == whole_land_token);
        if !whole_land_ok {
            if state.config.enforce_whole_land_token_on_save {
                tracing::warn!(
                    mayhem_id = land_id,
                    present = whole_land_token.is_some(),
                    "uložení města odmítnuto: WholeLandToken chybí/nesouhlasí (vynuceno konfigurací)"
                );
                return xml_error(
                    StatusCode::BAD_REQUEST,
                    400,
                    "BAD_REQUEST",
                    "Invalid WholeLandToken for specified MayhemId",
                );
            }
            // Režim pozorování: z logu jde ověřit, jestli
            // klient token posílá konzistentně, než se
            // vynucení zapne. Hodnota tokenu se neloguje.
            tracing::info!(
                mayhem_id = land_id,
                present = whole_land_token.is_some(),
                "uložení města bez platného WholeLandToken (nevynuceno, pokračuji jako originál)"
            );
        }

        let auth_ms = record_phase("save", "auth", auth_started);
        let Some(save_path) = crate::mayhem_id::resolve_player_file(
            &state.config.data_directory,
            &land_id,
            "land",
            user.land_save_path.as_deref(),
        ) else {
            return not_found_mayhem();
        };
        if user.land_save_path.as_deref() != Some(save_path.to_string_lossy().as_ref())
            && let Err(err) = state
                .db
                .update_land_save_path(&land_id, &save_path.to_string_lossy())
        {
            tracing::error!(%err, land_id, "uložení LandSavePath selhalo");
            return internal_error();
        }

        // Originál vytváří adresář hráče bez recursive; tady recursive,
        // aby čerstvá instalace bez data/ nespadla (vědomá odchylka).
        let Some(player_dir) = crate::mayhem_id::player_dir(&state.config.data_directory, &land_id)
        else {
            return not_found_mayhem();
        };
        if let Err(err) = std::fs::create_dir_all(&player_dir) {
            tracing::error!(%err, dir = %player_dir.display(), "nelze vytvořit adresář hráče");
            return internal_error();
        }
        if let Some(parent) = save_path.parent().filter(|p| !p.as_os_str().is_empty())
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            tracing::error!(%err, dir = %parent.display(), "nelze vytvořit adresář landu");
            return internal_error();
        }
        // Klient 4.69.5 posílá město gzipované; rozbalit před
        // validací a uložením, limit = limit města. Při chybě
        // dekomprese původní město zůstává nedotčené.
        let decompress_started = Instant::now();
        let body = match decode_request_body(&headers, &body, crate::town_store::MAX_TOWN_BYTES) {
            Ok(body) => body,
            Err(err) => {
                tracing::warn!(
                    %err,
                    mayhem_id = land_id,
                    size = body.len(),
                    "tělo města nelze rozbalit, původní město beze změny"
                );
                metrics::counter!("town_save_rejected_total").increment(1);
                return xml_error(
                    StatusCode::BAD_REQUEST,
                    400,
                    "INVALID_REQUEST",
                    "INVALID_LAND",
                );
            }
        };
        let decompress_ms = record_phase("save", "decompress", decompress_started);
        // Dávka 6: konfliktní herní uložení do pending
        // fronty (jen při zapnuté konfiguraci). Konflikt =
        // klient poslal nesouhlasící WholeLandToken, nebo
        // je u účtu aktivní session konflikt (jiné zařízení
        // v okně 15 minut, viz dávka 5). Platné město se
        // současné nepřepíše; zařadí se ke schválení adminem
        // a kopie jde i do karantény (`conflict`). Klient
        // dostane běžnou odpověď uložení. Neplatné tělo
        // spadne do běžného odmítnutí níže.
        // Jediné dekódování města při uložení: výsledek
        // slouží konfliktům, karanténě i samotnému zápisu
        // (save_town_prevalidated už znovu nedekóduje).
        let validate_started = Instant::now();
        let body_valid =
            !body.is_empty() && crate::town_store::validate_town(&body).is_ok();
        let validate_ms = record_phase("save", "decode", validate_started);
        if state.config.town_pending_game_conflict_enabled && body_valid {
            let conflict_reason = if whole_land_token.is_some() && !whole_land_ok {
                Some("whole_land_token_mismatch")
            } else if state
                .db
                .list_player_device_sessions(Some(&land_id), 20)
                .map(|sessions| {
                    sessions.iter().any(|session| {
                        session.conflict
                            && session.revoked_at.is_none()
                            && session
                                .conflict_at
                                .is_some_and(|at| at >= now_secs() - 15 * 60)
                    })
                })
                .unwrap_or(false)
            {
                Some("session_conflict")
            } else {
                None
            };
            if let Some(reason) = conflict_reason {
                let base_hash = std::fs::read(&save_path)
                    .ok()
                    .filter(|current| !current.is_empty())
                    .map(|current| crate::town_safety::sha256_hex(&current));
                match crate::town_safety::enqueue_pending(
                    &state.config.data_directory,
                    &land_id,
                    &body,
                    crate::town_safety::PendingSource::GameConflict,
                    base_hash,
                    state.config.town_pending_limits(),
                ) {
                    Ok(entry) => {
                        if state.config.town_quarantine_enabled
                            && let Err(err) = crate::town_safety::quarantine_bytes(
                                &save_path,
                                &body,
                                crate::town_safety::QuarantineReason::Conflict,
                                "game_save",
                                reason,
                            )
                        {
                            // Pending položka město drží; karanténa
                            // je druhá kopie, její selhání uložení
                            // do fronty neruší.
                            tracing::warn!(
                                %err,
                                mayhem_id = land_id,
                                "karanténa konfliktního města selhala"
                            );
                        }
                        if let Err(err) = state.db.insert_audit_log(
                            "system",
                            "system",
                            "town_pending_game_conflict",
                            &format!(
                                "mayhemId={land_id} pendingId={} reason={reason} size={}",
                                entry.id,
                                body.len()
                            ),
                            now_secs(),
                        ) {
                            tracing::error!(%err, "zápis audit logu selhal");
                        }
                        tracing::warn!(
                            mayhem_id = land_id,
                            pending_id = %entry.id,
                            reason,
                            size = body.len(),
                            "konfliktní herní uložení zařazeno do pending fronty, současné město nepřepsáno"
                        );
                        return xml_response(LAND_UPDATE_RESPONSE);
                    }
                    Err(err) => {
                        // Fronta plná / zápis selhal: současné
                        // město se nepřepíše a klient dostane
                        // chybu, aby uložení zopakoval později.
                        tracing::warn!(
                            %err,
                            mayhem_id = land_id,
                            reason,
                            "konfliktní uložení nešlo zařadit do pending fronty"
                        );
                        metrics::counter!("town_save_rejected_total").increment(1);
                        return xml_error(
                            StatusCode::CONFLICT,
                            409,
                            "CONFLICT",
                            "TOWN_SAVE_CONFLICT",
                        );
                    }
                }
            }
        }
        // Karanténa (dávka 6): poškozené současné město se
        // před přepsáním platným uložením zkopíruje do
        // karantény; když karanténa selže, nepřepisuje se.
        // Prázdné tělo existující město stejně nepřepíše
        // (town_store), karanténa se pak neřeší.
        if state.config.town_quarantine_enabled && body_valid
            && let Err(err) =
                crate::town_safety::quarantine_unparseable_current(&save_path, "game_save")
        {
            tracing::error!(
                %err,
                mayhem_id = land_id,
                "karanténa poškozeného města před herním uložením selhala, město nepřepsáno"
            );
            return internal_error();
        }
        let save_started = Instant::now();
        let save_result = if body_valid {
            crate::town_store::save_town_prevalidated(&save_path, &body)
        } else {
            crate::town_store::save_town(&save_path, &body)
        };
        if let Err(err) = save_result {
            // Jen velikost a důvod, nikdy obsah města.
            tracing::warn!(
                %err,
                mayhem_id = land_id,
                size = body.len(),
                "uložení města odmítnuto/selhalo, původní město beze změny"
            );
            metrics::counter!("town_save_rejected_total").increment(1);
            return match err {
                crate::town_store::TownSaveError::Io(_) => internal_error(),
                _ => xml_error(
                    StatusCode::BAD_REQUEST,
                    400,
                    "INVALID_REQUEST",
                    "INVALID_LAND",
                ),
            };
        }
        let save_ms = record_phase("save", "write", save_started);
        // Write-through: disk je zapsaný, cache drží stejné bajty.
        let cache_started = Instant::now();
        state.town_cache.store(&land_id, &save_path, &body);
        let cache_ms = record_phase("save", "cache", cache_started);
        // Snímek verze do historie (s minimálním rozestupem
        // z konfigurace) běží na pozadí: je to druhý atomický
        // zápis s fsync a úklid adresáře historie, který
        // klient v odpovědi na uložení čekat nemusí (město
        // už je bezpečně na disku). Selhání snímku uložení
        // neshodí a při vypnutí procesu se snímek může
        // ztratit, stejně jako dosud při chybě zápisu.
        if !body.is_empty()
            && let Some(limits) = state.config.town_history_limits()
        {
            let history_path = save_path.clone();
            let history_body = body.clone();
            std::thread::spawn(move || {
                crate::town_history::record_version_best_effort(
                    &history_path,
                    &history_body,
                    crate::town_history::TownVersionSource::Game,
                    Some(limits),
                );
            });
        }
        clear_events_file(&state.config.data_directory, &land_id);
        let handler_ms = record_phase("save", "total", handler_started);
        if handler_ms >= 1_000 {
            // Jen časy a velikosti, nikdy obsah města ani token.
            // upload_ms odděluje nahrávání těla klientem/sítí
            // od serverových fází.
            tracing::warn!(
                mayhem_id = land_id,
                compressed_size,
                size = body.len(),
                upload_ms,
                auth_ms,
                decompress_ms,
                validate_ms,
                save_ms,
                cache_ms,
                handler_ms,
                "pomalé uložení města (včetně nahrávání těla klientem)"
            );
            metrics::counter!("town_save_slow_total").increment(1);
        }
        xml_response(LAND_UPDATE_RESPONSE)
    })
    .await
}

/// Cesta k land souboru hráče podle konvence originálu,
/// jen pro platné MayhemId.
pub fn default_land_path(data_directory: &Path, mayhem_id: &str) -> Option<PathBuf> {
    crate::mayhem_id::player_file(data_directory, mayhem_id, "land")
}
