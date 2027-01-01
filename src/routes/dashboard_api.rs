//! Modul 23 · Dashboard API.
//!
//! Náhrada za `src/routes/dashboardRoutes/api/api.controller.js`
//! (1470 řádků). Stejný router se mountuje pod `/dashboard/api`
//! i `/userdash/api` jako v originálu: admin endpointy vyžadují
//! přihlášení do dashboardu (viz [`super::dashboard`]) – čtení
//! a bezpečné akce smí i moderátor, konfigurace, restore/mazání,
//! hromadné akce, start/stop/restart a aktualizace jen plný
//! admin (moderátor dostane 403, `x-admin-key` je plný admin),
//! friends endpointy
//! cookie `userToken` hráče. Tvar JSON odpovědí kopíruje originál.
//!
//! Import města (admin `savefiles/upload` i userdash
//! `uploadTown`) soubor před uložením ověří jako platný
//! `LandMessage`, původní město zálohuje vedle něj jako
//! `<soubor>.bak-<čas>` a zapisuje atomicky; neplatný soubor
//! se odmítne a původní město zůstane beze změny.
//!
//! Odchylky z bezpečnostních důvodů: `friends/debug/all-users`
//! vyžaduje admina (originál stačil jakýkoli token v cookie, ani
//! neověřoval existenci uživatele) a mazání souborů validuje
//! MayhemId proti path traversal. Zálohy (Fáze 5) běží přes
//! [`crate::backup::BackupManager`]; obnova drží maintenance
//! write zámek a po výměně dat znovu otevírá databázi.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Instant;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use prost::Message;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{blocking, now_ms, now_secs};
use super::dashboard::{
    admin_actor, admin_unauthorized, audit, can_access_towns, cookie_value, is_admin,
    require_full_admin, require_town_access, require_town_write,
};
use crate::app::AppState;
use crate::config::Config;
use crate::db::UserRecord;
use crate::event_schedule::{
    event_name_for, normalize_lobby_time_ms, normalize_window_secs, schedule_state,
    validate_schedule,
};

/// POST /dashboard/api/tsto/handshake – ověří TSTO API klíč
/// přes GET https://tsto.app/api/handshake (jen admin, na
/// vyžádání; výsledek se 5 minut cachuje).
async fn tsto_handshake(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    if !state.config.use_tsto_api {
        return axum::Json(json!({"enabled": false, "valid": false,
            "message": "TSTO API není zapnuté (use_tsto_api = false)."}))
        .into_response();
    }
    if state.config.tsto_api_key.trim().is_empty() {
        return axum::Json(json!({"enabled": true, "valid": false,
            "message": "Chybí tsto_api_key v config.toml."}))
        .into_response();
    }
    if state.config.tsto_api_team.trim().is_empty() {
        return axum::Json(json!({"enabled": true, "valid": false,
            "message": "Chybí tsto_api_team v config.toml – ověřovací kódy se bez názvu týmu neodešlou."}))
        .into_response();
    }
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((at, valid)) = *guard
        && at.elapsed() < std::time::Duration::from_secs(300)
    {
        return axum::Json(json!({"enabled": true, "valid": valid, "cached": true,
            "codeMode": state.config.tsto_code_mode.as_str(),
            "team": state.config.tsto_api_team.trim(),
            "message": if valid { "TSTO API klíč je platný." } else { "TSTO API klíč není platný." }})).into_response();
    }
    match crate::tsto::handshake_at(&state.config.tsto_api_base_url, &state.config.tsto_api_key)
        .await
    {
        Ok(valid) => {
            if let Ok(mut guard) = cache.lock() {
                *guard = Some((Instant::now(), valid));
            }
            audit(
                &state,
                &admin_actor(&state, &headers),
                "tsto_handshake",
                if valid { "valid" } else { "invalid" },
            );
            axum::Json(json!({"enabled": true, "valid": valid, "cached": false,
                "codeMode": state.config.tsto_code_mode.as_str(),
                "team": state.config.tsto_api_team.trim(),
                "message": if valid { "TSTO API klíč je platný." } else { "TSTO API klíč není platný." }})).into_response()
        }
        Err(err) => axum::Json(json!({"enabled": true, "valid": false,
            "message": format!("Ověření klíče selhalo: {err}")}))
        .into_response(),
    }
}

fn json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| json!({}))
}

fn str_field(body: &Value, name: &str) -> Option<String> {
    body.get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

fn i64_field(body: &Value, name: &str) -> Option<i64> {
    body.get(name).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

/// MayhemId smí být jen bezpečný název adresáře (ochrana proti
/// path traversal při mazání/uploadu save souborů); jedna
/// validace pro celý server je v [`crate::mayhem_id`].
fn safe_mayhem_id(id: &str) -> bool {
    crate::mayhem_id::is_valid_mayhem_id(id)
}

fn user_dir(state: &AppState, mayhem_id: &str) -> Option<PathBuf> {
    crate::mayhem_id::player_dir(&state.config.data_directory, mayhem_id)
}

fn statistics_json(state: &AppState) -> Value {
    let stats = state.sessions.statistics();
    json!({
        "totalActive": stats.total_active,
        "averageSessionLength": stats.average_session_length_secs,
        "longestSession": stats.longest_session_secs,
        "shortestSession": stats.shortest_session_secs,
        "serverDistribution": stats.server_distribution,
    })
}

// --- Players ---

async fn players_current(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"success": false, "error": "Invalid or Empty Key"})),
        )
            .into_response();
    }
    let now = Instant::now();
    let now_epoch_ms = now_ms();
    let players: Vec<Value> = state
        .sessions
        .active_sessions()
        .iter()
        .map(|s| {
            json!({
                "sessionId": s.session_id,
                "userId": s.user_id,
                "mayhemId": s.mayhem_id,
                "hostname": s.hostname,
                "username": s.username,
                "visitingFriendId": s.visiting_friend_id,
                "connectedAt": now_epoch_ms - (s.seconds_active(now) as i64 * 1000),
                "lastActive": now_epoch_ms - (s.last_activity_seconds_ago(now) as i64 * 1000),
                "secondsActive": s.seconds_active(now),
                "lastActivitySeconds": s.last_activity_seconds_ago(now),
            })
        })
        .collect();
    axum::Json(json!({
        "success": true,
        "data": {
            "players": players,
            "statistics": statistics_json(&state),
            "timestamp": now_ms(),
        }
    }))
    .into_response()
}

/// Veřejný jako v originálu – vrací jen počet aktivních hráčů.
async fn players_count(State(state): State<AppState>) -> Response {
    axum::Json(json!({
        "success": true,
        "data": state.sessions.active_player_count(),
        "timestamp": now_ms(),
    }))
    .into_response()
}

async fn players_statistics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"success": false, "error": "Invalid or Empty Key"})),
        )
            .into_response();
    }
    axum::Json(json!({
        "success": true,
        "data": statistics_json(&state),
        "timestamp": now_ms(),
    }))
    .into_response()
}

// --- General ---

async fn general_statistics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    axum::Json(json!({
        "status": if state.running.load(Ordering::Relaxed) { "Online" } else { "Offline" },
        "uptime": state.started_at.elapsed().as_secs_f64(),
        "connectedUsers": state.sessions.active_player_count(),
        "configWarnings": crate::diagnostics::config_warnings(&state.config),
        "unknownRoutes": state.diagnostics.unknown_snapshot(),
        "telemetry": state.diagnostics.telemetry_snapshot(),
        "telemetryEvents": state.diagnostics.telemetry_events_snapshot(),
        "dlcDownloads": state.diagnostics.dlc_snapshot(),
    }))
    .into_response()
}

/// GET /dashboard/api/queue-stats – doménové fronty
/// požadavků (viz `request_queues`): aktivní, čekající,
/// odmítnuté, timeouty a průměr/max čekání a zpracování
/// podle domény. Jen admin/moderátor jako ostatní
/// statistiky; jen počty a časy, žádná citlivá data.
/// Endpoint sám frontou neprochází, aby šel přečíst
/// i při přetížení.
async fn queue_stats(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    axum::Json(json!({
        "success": true,
        "data": state.request_queues.snapshot(),
        "timestamp": now_ms(),
    }))
    .into_response()
}

async fn general_start(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    state.running.store(true, Ordering::Relaxed);
    audit(&state, &actor, "server_start", "");
    tracing::info!("server zapnut z admin dashboardu");
    (StatusCode::OK, "Started Server").into_response()
}

async fn general_stop(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    state.running.store(false, Ordering::Relaxed);
    audit(&state, &actor, "server_stop", "");
    tracing::info!("server vypnut z admin dashboardu (dashboard zůstává dostupný)");
    (StatusCode::OK, "Stopped Server").into_response()
}

// --- Event ---

/// Ruční nastavení eventu z dashboardu. Ukládá se jako ruční
/// čas; aktivní naplánovaný event má přednost a ruční čas se
/// použije po jeho skončení (odpověď to hlásí přes
/// `activeScheduleId` / `overridden`).
async fn event_set(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let ts = normalize_lobby_time_ms(i64_field(&body, "timestamp").unwrap_or(0));
    state.manual_lobby_time.store(ts, Ordering::Relaxed);
    crate::event_schedule::reconcile(&state, now_secs());
    tracing::info!(lobby_time = ts, "ruční lobbyTime nastaven z dashboardu");
    audit(&state, &actor, "event_set", &format!("lobbyTime={ts}"));
    event_status_json(&state)
}

fn event_status_json(state: &AppState) -> Response {
    let now = now_secs();
    let restore = &state.event_restore;
    let restore_active = restore.is_active(now);
    // Efektivní herní čas: aktivní restore se počítá
    // čerstvě z referenčního času a offsetu.
    let lobby_time = if restore_active {
        restore.event_time_ms(now_ms())
    } else {
        state.lobby_time.load(Ordering::Relaxed)
    };
    let manual = state.manual_lobby_time.load(Ordering::Relaxed);
    let active_schedule_id = state.active_schedule_id.load(Ordering::Relaxed);
    let effective_source = if restore_active {
        "restore"
    } else if active_schedule_id != 0 {
        "schedule"
    } else if manual != 0 {
        "manual"
    } else {
        "now"
    };
    axum::Json(json!({
        "lobbyTime": lobby_time,
        "eventName": if restore_active && !restore.name.is_empty() {
            json!(restore.name)
        } else {
            json!(event_name_for(lobby_time))
        },
        "manualLobbyTime": manual,
        "manualEventName": event_name_for(manual),
        "activeScheduleId": if active_schedule_id == 0 { Value::Null } else { json!(active_schedule_id) },
        "overridden": restore_active || active_schedule_id != 0,
        "effectiveSource": effective_source,
        "restore": restore.status_json(now, state.mods.eden_title_screen_active()),
    }))
    .into_response()
}

/// GET /dashboard/api/event/presets – katalog historických
/// eventů z více zdrojů DLC dat (gameconfig, dates,
/// specialevents, menuconfig, notifications). Začátek/konec
/// jsou odhad (`semantics: "estimate"`); `dlcContent` je
/// předkontrola, jestli provozovatelovo DLC obsahuje stopy
/// eventu (found/not-found/unknown), ne záruka běhu ve hře.
async fn event_presets(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let statuses = crate::event_catalog::preset_dlc_statuses(
            &state.config.dlc_directory,
            crate::game_data::EVENT_PRESETS,
        );
        axum::Json(json!({
            "semantics": "estimate",
            "presets": crate::game_data::EVENT_PRESETS.iter().zip(statuses).map(|(preset, status)| json!({
                "key": preset.key,
                "name": preset.name,
                "internalName": preset.internal_name,
                "start": preset.start,
                "end": preset.end,
                "acts": preset.acts.iter().map(|(name, start)| json!({
                    "name": name,
                    "start": start,
                })).collect::<Vec<_>>(),
                "sources": preset.sources,
                "dateCount": preset.date_count,
                "specialEventCount": preset.special_event_count,
                "hasMenuConfig": preset.has_menu_config,
                "notificationCount": preset.notification_count,
                "dlcContent": status.as_str(),
            })).collect::<Vec<_>>(),
        }))
        .into_response()
    })
    .await
}

async fn event_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    crate::event_schedule::reconcile_throttled(&state);
    event_status_json(&state)
}

fn schedule_json(schedule: &crate::db::EventSchedule, now: i64) -> Value {
    json!({
        "id": schedule.id,
        "name": schedule.name,
        "lobbyTime": schedule.lobby_time_ms,
        "eventName": event_name_for(schedule.lobby_time_ms),
        "startsAt": schedule.starts_at,
        "endsAt": schedule.ends_at,
        "enabled": schedule.enabled,
        "state": schedule_state(schedule, now),
        "createdBy": schedule.created_by,
        "createdAt": schedule.created_at,
    })
}

/// GET /dashboard/api/event/schedules – naplánované eventy
/// od–do plus aktuální stav (efektivní/ruční čas, aktivní plán).
async fn event_schedules_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        crate::event_schedule::reconcile(&state, now_secs());
        let now = now_secs();
        match state.db.list_event_schedules() {
            Ok(schedules) => {
                let lobby_time = state.lobby_time.load(Ordering::Relaxed);
                let manual = state.manual_lobby_time.load(Ordering::Relaxed);
                let active_schedule_id = state.active_schedule_id.load(Ordering::Relaxed);
                let restore_active = state.event_restore.is_active(now);
                axum::Json(json!({
                    "schedules": schedules.iter().map(|s| schedule_json(s, now)).collect::<Vec<_>>(),
                    "lobbyTime": if restore_active {
                        state.event_restore.event_time_ms(now_ms())
                    } else {
                        lobby_time
                    },
                    "eventName": event_name_for(lobby_time),
                    "manualLobbyTime": manual,
                    "activeScheduleId": if active_schedule_id == 0 { Value::Null } else { json!(active_schedule_id) },
                    "effectiveSource": if restore_active {
                        "restore"
                    } else if active_schedule_id != 0 {
                        "schedule"
                    } else if manual != 0 {
                        "manual"
                    } else {
                        "now"
                    },
                    "restore": state.event_restore
                        .status_json(now, state.mods.eden_title_screen_active()),
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "čtení naplánovaných eventů selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules – naplánuje event
/// `{name?, timestamp, startsAt, endsAt}` (časy okna unix
/// sekundy, případně milisekundy). Plán se v okně zapne
/// automaticky a po skončení se obnoví ruční čas.
async fn event_schedules_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let name = str_field(&body, "name").unwrap_or_default();
    let lobby_time_ms = normalize_lobby_time_ms(
        i64_field(&body, "timestamp")
            .or_else(|| i64_field(&body, "lobbyTime"))
            .unwrap_or(0),
    );
    let starts_at = normalize_window_secs(i64_field(&body, "startsAt").unwrap_or(0));
    let ends_at = normalize_window_secs(i64_field(&body, "endsAt").unwrap_or(0));
    let now = now_secs();
    let name = match validate_schedule(&name, lobby_time_ms, starts_at, ends_at, now) {
        Ok(name) => name,
        Err(message) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({ "error": message })),
            )
                .into_response();
        }
    };
    blocking(move || {
        match state.db.insert_event_schedule(
            &name,
            lobby_time_ms,
            starts_at,
            ends_at,
            &actor.actor,
            now,
        ) {
            Ok(id) => {
                audit(
                    &state,
                    &actor,
                    "event_schedule_create",
                    &format!(
                        "id={id} name={name:?} lobbyTime={lobby_time_ms} starts_at={starts_at} ends_at={ends_at}"
                    ),
                );
                crate::event_schedule::reconcile(&state, now_secs());
                let schedules = state.db.list_event_schedules().unwrap_or_default();
                let created = schedules.iter().find(|s| s.id == id);
                axum::Json(json!({
                    "schedule": created.map(|s| schedule_json(s, now_secs())),
                    "activeScheduleId": state.active_schedule_id.load(Ordering::Relaxed),
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření naplánovaného eventu selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules/delete `{id}` – smaže
/// plán; byl-li aktivní, hned se obnoví ruční čas.
async fn event_schedules_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let id = i64_field(&json_body(&body), "id").unwrap_or(0);
    blocking(move || match state.db.delete_event_schedule(id) {
        Ok(0) => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({ "error": "Plán neexistuje." })),
        )
            .into_response(),
        Ok(_) => {
            audit(&state, &actor, "event_schedule_delete", &format!("id={id}"));
            crate::event_schedule::reconcile(&state, now_secs());
            event_status_json(&state)
        }
        Err(err) => {
            tracing::error!(%err, "mazání naplánovaného eventu selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

/// POST /dashboard/api/event/schedules/toggle `{id, enabled}` –
/// zapne/vypne plán bez mazání (vypnutí aktivního obnoví
/// ruční čas, zapnutí v okně event hned aktivuje).
async fn event_schedules_toggle(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let id = i64_field(&body, "id").unwrap_or(0);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "Chybí enabled (true/false)." })),
        )
            .into_response();
    };
    blocking(
        move || match state.db.set_event_schedule_enabled(id, enabled, now_secs()) {
            Ok(0) => (
                StatusCode::NOT_FOUND,
                axum::Json(json!({ "error": "Plán neexistuje." })),
            )
                .into_response(),
            Ok(_) => {
                audit(
                    &state,
                    &actor,
                    "event_schedule_toggle",
                    &format!("id={id} enabled={enabled}"),
                );
                crate::event_schedule::reconcile(&state, now_secs());
                event_status_json(&state)
            }
            Err(err) => {
                tracing::error!(%err, "přepnutí naplánovaného eventu selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        },
    )
    .await
}

// --- Statistiky ---

#[derive(Deserialize)]
struct StatsQuery {
    days: Option<i64>,
}

/// GET /dashboard/api/stats?days=14|30 – denní aktivní hráči
/// (unikátní úspěšná přihlášení z PlayerLogins) a nové účty
/// (UserData.CreatedAt), dny v UTC. Jen pro admina.
async fn stats_daily(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StatsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let days = query.days.unwrap_or(14);
    if days != 14 && days != 30 {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "error": "days musí být 14 nebo 30." })),
        )
            .into_response();
    }
    blocking(move || match state.db.daily_stats(days, now_secs()) {
        Ok(stats) => axum::Json(json!({
            "days": days,
            "series": stats.series.iter().map(|day| json!({
                "date": crate::stats::day_label(day.day_start),
                "dayStart": day.day_start,
                "activePlayers": day.active_players,
                "newAccounts": day.new_accounts,
            })).collect::<Vec<_>>(),
            "distinctActivePlayers": stats.distinct_active_players,
            "totalUsers": stats.total_users,
            "unknownCreatedAccounts": stats.unknown_created_accounts,
        }))
        .into_response(),
        Err(err) => {
            tracing::error!(%err, "čtení statistik selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

// --- Users ---

fn paging(body: &Value) -> (i64, i64, String) {
    let page = i64_field(body, "page").unwrap_or(1).max(1);
    let page_size = i64_field(body, "pageSize").unwrap_or(10).clamp(1, 200);
    let query = str_field(body, "query").unwrap_or_default();
    (page, page_size, query)
}

async fn users_get(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (page, page_size, query) = paging(&json_body(&body));
    blocking(move || match state.db.list_users(page, page_size, &query) {
        Ok(rows) => {
            // Ban/whitelist stav (hráči bez záznamu = výchozí).
            let access: std::collections::HashMap<String, crate::db::PlayerAccess> = state
                .db
                .all_player_access()
                .unwrap_or_default()
                .into_iter()
                .map(|a| (a.mayhem_id.clone(), a))
                .collect();
            let data: Vec<Value> = rows
                .iter()
                .map(|u| {
                    let a = u.mayhem_id.as_deref().and_then(|id| access.get(id));
                    json!({
                        "UserName": u.user_name,
                        "UserEmail": u.user_email,
                        "MayhemId": u.mayhem_id,
                        "UserId": u.user_id,
                        "LastPlayedTime": u.last_played_time,
                        "Banned": a.is_some_and(|a| a.banned),
                        "BanReason": a.and_then(|a| a.ban_reason.clone()),
                        "Whitelisted": a.is_some_and(|a| a.whitelisted),
                        "ApprovalStatus": a.map(|a| a.approval_status.clone())
                            .unwrap_or_else(|| "approved".to_owned()),
                        "TosVersion": a.and_then(|a| a.tos_version.clone()),
                        "AvatarStatus": a.map(|a| a.avatar_status.clone())
                            .unwrap_or_else(|| "approved".to_owned()),
                    })
                })
                .collect();
            axum::Json(json!({
                "data": data,
                "whitelistEnabled": state.config.whitelist_enabled,
                "publicModeEnabled": state.config.public_mode_enabled,
            }))
            .into_response()
        }
        Err(err) => {
            tracing::error!(%err, "dashboard users/get selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    })
    .await
}

async fn users_update(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let (Some(mayhem_id), Some(field)) = (str_field(&body, "mayhemId"), str_field(&body, "field"))
    else {
        return (StatusCode::BAD_REQUEST, "Invalid field").into_response();
    };
    if !matches!(
        field.as_str(),
        "UserName" | "UserEmail" | "MayhemId" | "UserId"
    ) {
        return (StatusCode::BAD_REQUEST, "Invalid field").into_response();
    }
    let new_value = body
        .get("newValue")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    blocking(
        move || match state.db.update_user_field(&mayhem_id, &field, &new_value) {
            Ok(_) => {
                // Změna e-mailu přejmenuje i adresář hráče
                // na <email>--<mayhemId> (best effort,
                // migrace při startu to případně dorovná).
                if field == "UserEmail"
                    && let Ok(Some(user)) = state.db.user_by_mayhem_id(&mayhem_id)
                {
                    crate::app::migrate_one_player_folder(
                        &state.config,
                        &state.db,
                        Some(&new_value),
                        &mayhem_id,
                        user.land_save_path.as_deref(),
                        user.currency_save_path.as_deref(),
                    );
                }
                // Detail bez nové hodnoty (může být e-mail hráče).
                audit(
                    &state,
                    &actor,
                    "user_update",
                    &format!("mayhemId={mayhem_id} field={field}"),
                );
                StatusCode::OK.into_response()
            }
            Err(err) => {
                let message = err.to_string();
                if message.contains("neplatné pole") {
                    (StatusCode::BAD_REQUEST, "Invalid field").into_response()
                } else {
                    tracing::error!(%err, "dashboard users/update selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        },
    )
    .await
}

async fn users_delete(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    let wipe_email = state
        .db
        .user_by_mayhem_id(&mayhem_id)
        .ok()
        .flatten()
        .and_then(|u| u.user_email)
        .filter(|e| !e.trim().is_empty());
    let wipe_state = state.clone();
    let response = blocking(move || {
        let exists = state
            .db
            .user_by_mayhem_id(&mayhem_id)
            .ok()
            .flatten()
            .is_some();
        if !exists {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        if let Err(err) = state.db.delete_user_by_mayhem_id(&mayhem_id) {
            tracing::error!(%err, "dashboard users/delete selhal");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        let dir = user_dir(&state, &mayhem_id);
        if let Some(dir) = &dir
            && dir.exists()
            && let Err(err) = std::fs::remove_dir_all(dir)
        {
            tracing::warn!(%err, ?dir, "smazání dat uživatele selhalo");
        }
        state.town_cache.invalidate(&mayhem_id);
        audit(
            &state,
            &actor,
            "user_delete",
            &format!("mayhemId={mayhem_id}"),
        );
        (StatusCode::OK, "Deleted user").into_response()
    })
    .await;
    if response.status() == StatusCode::OK
        && let Some(email) = wipe_email
    {
        tokio::spawn(async move {
            crate::tsto::wipe_notice(&wipe_state, &email, "admin").await;
        });
    }
    response
}

// --- Ban / whitelist, hromadné akce, přehled přihlášení ---

fn bool_field(body: &Value, name: &str) -> Option<bool> {
    body.get(name).and_then(Value::as_bool)
}

fn access_json(access: &crate::db::PlayerAccess) -> Value {
    json!({
        "mayhemId": access.mayhem_id,
        "banned": access.banned,
        "banReason": access.ban_reason,
        "bannedAt": access.banned_at,
        "bannedBy": access.banned_by,
        "whitelisted": access.whitelisted,
        "approvalStatus": access.approval_status,
        "moderatedBy": access.moderated_by,
        "moderatedAt": access.moderated_at,
        "tosVersion": access.tos_version,
        "tosAcceptedAt": access.tos_accepted_at,
        "avatarStatus": access.avatar_status,
        "avatarUpdatedAt": access.avatar_updated_at,
    })
}

/// POST /dashboard/api/users/ban {mayhemId, banned, reason}
/// Ban vyžaduje důvod (max 500 znaků), ukončí aktivní session
/// hráče a connect login mu pak vrací 403 s důvodem.
async fn users_ban(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(banned) = bool_field(&body, "banned") else {
        return (StatusCode::BAD_REQUEST, "Missing banned").into_response();
    };
    let reason = str_field(&body, "reason").unwrap_or_default();
    if banned && (reason.trim().is_empty() || reason.chars().count() > 500) {
        return (
            StatusCode::BAD_REQUEST,
            "Ban reason is required (max 500 chars)",
        )
            .into_response();
    }
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/ban selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        match state.db.set_player_banned(
            &mayhem_id,
            banned,
            reason.trim(),
            &actor.actor,
            now_secs(),
        ) {
            Ok(access) => {
                let mut session_ended = false;
                if banned && let Some(user_id) = user.user_id {
                    session_ended = state.sessions.end_session(&user_id.to_string());
                }
                if banned {
                    audit(
                        &state,
                        &actor,
                        "user_ban",
                        &format!("mayhemId={mayhem_id} reason={}", reason.trim()),
                    );
                } else {
                    audit(
                        &state,
                        &actor,
                        "user_unban",
                        &format!("mayhemId={mayhem_id}"),
                    );
                }
                let mut out = access_json(&access);
                out["success"] = json!(true);
                out["sessionEnded"] = json!(session_ended);
                axum::Json(out).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/ban selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/users/rotate-token {mayhemId} –
/// rotace/odvolání tokenu hráče adminem (dávka 4): starý
/// access token i code přestanou platit, herní session
/// skončí; nový token se nikomu neukazuje (hráč ho dostane
/// při dalším přihlášení). Admin i moderátor jako ban.
async fn users_rotate_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/rotate-token selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        if super::common::rotate_player_credentials(&state, &user).is_none() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        audit(
            &state,
            &actor,
            "user_token_rotate",
            &format!("mayhemId={mayhem_id}"),
        );
        axum::Json(json!({
            "success": true,
            "mayhemId": mayhem_id,
            "message": "Player token revoked; the player must log in again.",
        }))
        .into_response()
    })
    .await
}

/// POST /dashboard/api/users/whitelist {mayhemId, whitelisted}
/// Platí, jen když je v configu `whitelist_enabled = true`;
/// příznak jde nastavit i předem při vypnutém režimu.
async fn users_whitelist(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(whitelisted) = bool_field(&body, "whitelisted") else {
        return (StatusCode::BAD_REQUEST, "Missing whitelisted").into_response();
    };
    blocking(move || {
        match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/whitelist selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        }
        match state
            .db
            .set_player_whitelisted(&mayhem_id, whitelisted, now_secs())
        {
            Ok(access) => {
                audit(
                    &state,
                    &actor,
                    if whitelisted {
                        "user_whitelist_add"
                    } else {
                        "user_whitelist_remove"
                    },
                    &format!("mayhemId={mayhem_id}"),
                );
                let mut out = access_json(&access);
                out["success"] = json!(true);
                out["whitelistEnabled"] = json!(state.config.whitelist_enabled);
                axum::Json(out).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/whitelist selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// GET /dashboard/api/users/moderation – fronta moderace
/// veřejného režimu: účty čekající na schválení a blokované
/// (jméno + MayhemId + stav, bez e-mailů/tokenů). Admin
/// i moderátor, stejně jako ban/whitelist.
async fn users_moderation_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let access = state.db.all_player_access().unwrap_or_default();
        let mut pending = Vec::new();
        let mut blocked = Vec::new();
        for entry in access.iter().filter(|a| !a.is_approved()) {
            let username = state
                .db
                .user_by_mayhem_id(&entry.mayhem_id)
                .ok()
                .flatten()
                .and_then(|u| u.user_name);
            let item = json!({
                "mayhemId": entry.mayhem_id,
                "username": username,
                "approvalStatus": entry.approval_status,
                "moderatedBy": entry.moderated_by,
                "moderatedAt": entry.moderated_at,
                "banned": entry.banned,
            });
            if entry.approval_status == "blocked" {
                blocked.push(item);
            } else {
                pending.push(item);
            }
        }
        axum::Json(json!({
            "success": true,
            "publicModeEnabled": state.config.public_mode_enabled,
            "requireApproval": state.config.public_require_approval,
            "pending": pending,
            "blocked": blocked,
        }))
        .into_response()
    })
    .await
}

/// POST /dashboard/api/users/moderation {mayhemId, status}
/// Schválení (`approved`), vrácení do fronty (`pending`)
/// nebo blokování (`blocked`) účtu pro veřejný režim.
/// Admin i moderátor jako ban; blokování/pending ukončí
/// aktivní session. Vynucuje se jen při zapnutém veřejném
/// režimu, nastavit jde i předem. Audit bez citlivých dat.
async fn users_moderation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(status) = str_field(&body, "status")
        .filter(|v| matches!(v.as_str(), "approved" | "pending" | "blocked"))
    else {
        return (
            StatusCode::BAD_REQUEST,
            "Invalid status (approved|pending|blocked)",
        )
            .into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/moderation selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        match state
            .db
            .set_player_approval(&mayhem_id, &status, &actor.actor, now_secs())
        {
            Ok(Some(access)) => {
                let mut session_ended = false;
                if status != "approved"
                    && let Some(user_id) = user.user_id
                {
                    session_ended = state.sessions.end_session(&user_id.to_string());
                }
                audit(
                    &state,
                    &actor,
                    match status.as_str() {
                        "approved" => "user_approve",
                        "blocked" => "user_block",
                        _ => "user_pending",
                    },
                    &format!("mayhemId={mayhem_id}"),
                );
                let mut out = access_json(&access);
                out["success"] = json!(true);
                out["sessionEnded"] = json!(session_ended);
                out["publicModeEnabled"] = json!(state.config.public_mode_enabled);
                axum::Json(out).into_response()
            }
            Ok(None) => (StatusCode::BAD_REQUEST, "Invalid status").into_response(),
            Err(err) => {
                tracing::error!(%err, "dashboard users/moderation selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/users/repair {mayhemId} – oprava
/// účtu (jen plný admin): doplní chybějící access
/// token/code, uživatelské jméno, cesty k městu/měně
/// a chybějící soubory města/měny. Existující hodnoty
/// a platné město nikdy nepřepíše; neplatné město jen
/// nahlásí v `issues`. Odpověď ani audit neobsahují
/// tokeny ani e-mail.
async fn users_repair(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/repair selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        let mut repaired: Vec<&str> = Vec::new();
        let mut issues: Vec<&str> = Vec::new();
        let user_id = user.user_id.unwrap_or_default();
        match state.db.repair_user_credentials(
            &mayhem_id,
            &super::connect::generate_token("AT", user_id),
            &super::connect::generate_token("AC", user_id),
        ) {
            Ok((token_fixed, code_fixed)) => {
                if token_fixed {
                    repaired.push("accessToken");
                }
                if code_fixed {
                    repaired.push("accessCode");
                }
            }
            Err(err) => {
                tracing::error!(%err, mayhem_id, "oprava tokenů selhala");
                issues.push("credentials");
            }
        }
        if user
            .user_name
            .as_deref()
            .is_none_or(|name| name.trim().is_empty())
        {
            let suffix: String = mayhem_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .rev()
                .take(8)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let username = format!("player_{suffix}");
            match state.db.repair_username(&mayhem_id, &username) {
                Ok(true) => repaired.push("username"),
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(%err, mayhem_id, "oprava jména selhala");
                    issues.push("username");
                }
            }
        }
        let player_dir = user_dir(&state, &mayhem_id);
        match &player_dir {
            Some(dir) => {
                if let Err(err) = std::fs::create_dir_all(dir) {
                    tracing::error!(%err, mayhem_id, "oprava účtu: adresář hráče selhal");
                    issues.push("playerDir");
                }
            }
            None => issues.push("playerDir"),
        }
        // Město: chybějící cesta/soubor se doplní prázdným
        // městem, existující neplatné se nepřepisuje.
        let land_path = match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => {
                let path = player_dir
                    .as_ref()
                    .map(|dir| dir.join(format!("{mayhem_id}.land")))
                    .unwrap_or_default();
                if !path.as_os_str().is_empty()
                    && state
                        .db
                        .update_land_save_path(&mayhem_id, &path.to_string_lossy())
                        .is_ok()
                {
                    repaired.push("landSavePath");
                }
                path
            }
        };
        match std::fs::read(&land_path) {
            Ok(bytes) if bytes.is_empty() => {}
            Ok(bytes) => {
                if crate::town_store::validate_town(&bytes).is_err() {
                    issues.push("townInvalid");
                }
            }
            Err(_) => match crate::town_store::atomic_write(&land_path, &[]) {
                Ok(()) => repaired.push("townFile"),
                Err(err) => {
                    tracing::warn!(%err, mayhem_id, "oprava města selhala");
                    issues.push("townFile");
                }
            },
        }
        // Měna: chybějící cesta se doplní a soubor se
        // inicializuje přes currency_store (existující
        // zůstatek se nemění).
        let currency_path = match user.currency_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => {
                let path = player_dir
                    .as_ref()
                    .map(|dir| dir.join(format!("{mayhem_id}.currency")))
                    .unwrap_or_default();
                if !path.as_os_str().is_empty()
                    && state
                        .db
                        .update_currency_save_path(&mayhem_id, &path.to_string_lossy())
                        .is_ok()
                {
                    repaired.push("currencySavePath");
                }
                path
            }
        };
        let currency_existed = currency_path.exists();
        match crate::currency_store::load(&mayhem_id, &currency_path, state.config.starting_donuts)
        {
            Ok(_) => {
                if !currency_existed {
                    repaired.push("currencyFile");
                }
            }
            Err(err) => {
                tracing::warn!(%err, mayhem_id, "oprava měny selhala");
                issues.push("currencyFile");
            }
        }
        state.town_cache.invalidate(&mayhem_id);
        audit(
            &state,
            &actor,
            "account_repair",
            &format!(
                "mayhemId={mayhem_id} repaired={} issues={}",
                repaired.join(","),
                issues.join(",")
            ),
        );
        axum::Json(json!({
            "success": true,
            "mayhemId": mayhem_id,
            "repaired": repaired,
            "issues": issues,
        }))
        .into_response()
    })
    .await
}

/// GET /dashboard/api/avatars/moderation – fronta avatarů
/// čekajících na schválení (veřejný režim): jméno +
/// MayhemId + čas uploadu, bez e-mailů/tokenů. Admin
/// i moderátor (town operator ne – avatary nejsou města).
async fn avatars_moderation_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let access = state.db.all_player_access().unwrap_or_default();
        let mut pending = Vec::new();
        for entry in access.iter().filter(|a| a.avatar_status == "pending") {
            if !crate::avatar::has_pending_avatar(&state.config.data_directory, &entry.mayhem_id) {
                continue;
            }
            let username = state
                .db
                .user_by_mayhem_id(&entry.mayhem_id)
                .ok()
                .flatten()
                .and_then(|u| u.user_name);
            pending.push(json!({
                "mayhemId": entry.mayhem_id,
                "username": username,
                "avatarStatus": entry.avatar_status,
                "uploadedAt": entry.avatar_updated_at,
            }));
        }
        axum::Json(json!({
            "success": true,
            "publicModeEnabled": state.config.public_mode_enabled,
            "avatarModerationEnabled": state.config.public_avatar_moderation_enabled,
            "pending": pending,
        }))
        .into_response()
    })
    .await
}

/// GET /dashboard/api/avatars/pending?mayhemId=… – náhled
/// avataru čekajícího na schválení (čtvercové PNG) jen pro
/// staff; hráčům se pending avatar nikdy neservíruje.
async fn avatars_pending_image(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id.filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    blocking(move || {
        let Some((path, kind)) =
            crate::avatar::existing_pending_avatar(&state.config.data_directory, &mayhem_id)
        else {
            return (StatusCode::NOT_FOUND, "No pending avatar").into_response();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return (StatusCode::NOT_FOUND, "No pending avatar").into_response();
        };
        match crate::avatar::square_avatar_png(&bytes, kind, 256) {
            Some(png) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "image/png".to_owned()),
                    (header::CACHE_CONTROL, "no-store".to_owned()),
                ],
                png,
            )
                .into_response(),
            None => (StatusCode::UNPROCESSABLE_ENTITY, "Avatar cannot be decoded").into_response(),
        }
    })
    .await
}

/// POST /dashboard/api/avatars/moderation
/// {mayhemId, action: approve|reject, reason?} – schválení
/// pending avataru (přesune se na místo schváleného) nebo
/// zamítnutí (pending i dosavadní avatar se smažou a hráč
/// dostane výchozí avatar). `reason: "content_violation"`
/// se audituje jako `avatar_content_violation`, jinak
/// `avatar_rejected`; schválení jako
/// `avatar_upload_approved`. Admin i moderátor.
async fn avatars_moderation(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let Some(action) =
        str_field(&body, "action").filter(|v| matches!(v.as_str(), "approve" | "reject"))
    else {
        return (StatusCode::BAD_REQUEST, "Invalid action (approve|reject)").into_response();
    };
    let content_violation = str_field(&body, "reason").as_deref() == Some("content_violation");
    blocking(move || {
        if !crate::avatar::has_pending_avatar(&state.config.data_directory, &mayhem_id) {
            return (StatusCode::NOT_FOUND, "No pending avatar").into_response();
        }
        let (status, audit_action) = if action == "approve" {
            if !crate::avatar::approve_pending_avatar(&state.config.data_directory, &mayhem_id) {
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
            ("approved", "avatar_upload_approved")
        } else {
            crate::avatar::delete_pending_avatar(&state.config.data_directory, &mayhem_id);
            // Zamítnutí = výchozí avatar: smaže se i dosavadní.
            crate::avatar::delete_avatar(&state.config.data_directory, &mayhem_id);
            (
                "rejected",
                if content_violation {
                    "avatar_content_violation"
                } else {
                    "avatar_rejected"
                },
            )
        };
        match state
            .db
            .set_avatar_moderation(&mayhem_id, status, &actor.actor, now_secs())
        {
            Ok(Some(access)) => {
                audit(
                    &state,
                    &actor,
                    audit_action,
                    &format!("mayhemId={mayhem_id} mode=moderation"),
                );
                let mut out = access_json(&access);
                out["success"] = json!(true);
                axum::Json(out).into_response()
            }
            Ok(None) => (StatusCode::BAD_REQUEST, "Invalid status").into_response(),
            Err(err) => {
                tracing::error!(%err, "dashboard avatars/moderation selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// Cíl hromadné akce: všichni hráči, nebo vybraný seznam
/// MayhemId. Validace: `confirm` musí být true (potvrzení
/// v UI i pro API klienty), seznam nesmí být prázdný, max
/// 1000 položek, každá bezpečné MayhemId, duplicity se
/// odstraní. Vrací (scope, mayhem_ids) nebo chybovou odpověď.
fn bulk_targets(state: &AppState, body: &Value) -> Result<(String, Vec<String>), Response> {
    if bool_field(body, "confirm") != Some(true) {
        return Err((StatusCode::BAD_REQUEST, "Bulk action requires confirm=true").into_response());
    }
    match str_field(body, "scope").as_deref() {
        Some("all") => match state.db.all_mayhem_ids() {
            Ok(ids) => Ok(("all".to_owned(), ids)),
            Err(err) => {
                tracing::error!(%err, "hromadná akce: výpis hráčů selhal");
                Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response())
            }
        },
        Some("selected") => {
            let Some(list) = body.get("mayhemIds").and_then(Value::as_array) else {
                return Err((StatusCode::BAD_REQUEST, "Missing mayhemIds").into_response());
            };
            if list.is_empty() || list.len() > 1000 {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "mayhemIds must contain 1..1000 ids",
                )
                    .into_response());
            }
            let mut ids: Vec<String> = Vec::new();
            for item in list {
                let Some(id) = item.as_str().filter(|id| safe_mayhem_id(id)) else {
                    return Err(
                        (StatusCode::BAD_REQUEST, "Invalid mayhemId in list").into_response()
                    );
                };
                if !ids.iter().any(|existing| existing == id) {
                    ids.push(id.to_owned());
                }
            }
            Ok(("selected".to_owned(), ids))
        }
        _ => Err((StatusCode::BAD_REQUEST, "Invalid scope (all|selected)").into_response()),
    }
}

fn bulk_result(
    action: &str,
    scope: &str,
    targeted: usize,
    affected: usize,
    errors: Vec<Value>,
) -> Response {
    axum::Json(json!({
        "success": true,
        "action": action,
        "scope": scope,
        "targeted": targeted,
        "affected": affected,
        "failed": errors.len(),
        "errors": errors,
    }))
    .into_response()
}

/// POST /dashboard/api/bulk/donuts
/// {action: add|remove|set, amount, scope: all|selected,
///  mayhemIds?: [...], confirm: true}
/// Donuty jdou přes currency_store (donuts.txt je zdroj
/// pravdy, .currency se synchronizuje). Částečné chyby
/// (neexistující hráč, přetečení, IO) se hlásí v `errors`,
/// ostatní hráči se zpracují. Odebrání pod nulu se ořízne
/// na 0. Amount: add/remove 1..=1e9, set 0..=1e9.
async fn bulk_donuts(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(action) =
        str_field(&body, "action").filter(|a| matches!(a.as_str(), "add" | "remove" | "set"))
    else {
        return (StatusCode::BAD_REQUEST, "Invalid action (add|remove|set)").into_response();
    };
    let Some(amount) = i64_field(&body, "amount") else {
        return (StatusCode::BAD_REQUEST, "Missing amount").into_response();
    };
    let amount_ok = if action == "set" {
        (0..=1_000_000_000).contains(&amount)
    } else {
        (1..=1_000_000_000).contains(&amount)
    };
    if !amount_ok {
        return (StatusCode::BAD_REQUEST, "Amount out of range").into_response();
    }
    blocking(move || {
        let (scope, ids) = match bulk_targets(&state, &body) {
            Ok(targets) => targets,
            Err(response) => return response,
        };
        let targeted = ids.len();
        let mut affected = 0usize;
        let mut errors: Vec<Value> = Vec::new();
        for mayhem_id in &ids {
            let result = (|| -> Result<(), String> {
                let user = state
                    .db
                    .user_by_mayhem_id(mayhem_id)
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "player not found".to_owned())?;
                let path = currency_path(&state, &user)
                    .ok_or_else(|| "player has no mayhemId".to_owned())?;
                let mut donuts = crate::currency_store::load(
                    mayhem_id,
                    &path,
                    state.config.starting_donuts,
                )
                .map_err(|err| err.to_string())?;
                let balance = i64::from(donuts.balance);
                let new_balance = match action.as_str() {
                    "add" => balance
                        .checked_add(amount)
                        .filter(|v| *v <= i64::from(i32::MAX))
                        .ok_or_else(|| "balance would overflow".to_owned())?,
                    "remove" => (balance - amount).max(0),
                    _ => amount,
                };
                donuts.balance = new_balance as i32;
                if action == "add" {
                    donuts.total_awarded = i64::from(donuts.total_awarded)
                        .saturating_add(amount)
                        .min(i64::from(i32::MAX)) as i32;
                } else if action == "set" {
                    donuts.total_awarded = new_balance as i32;
                }
                donuts.updated_at = now_ms();
                crate::currency_store::save(mayhem_id, &path, &donuts)
                    .map_err(|err| err.to_string())
            })();
            match result {
                Ok(()) => affected += 1,
                Err(error) => errors.push(json!({"mayhemId": mayhem_id, "error": error})),
            }
        }
        audit(
            &state,
            &actor,
            "bulk_donuts",
            &format!(
                "action={action} amount={amount} scope={scope} targeted={targeted} affected={affected} failed={}",
                errors.len()
            ),
        );
        bulk_result(&format!("donuts_{action}"), &scope, targeted, affected, errors)
    })
    .await
}

/// POST /dashboard/api/bulk/reset-timers
/// {scope: all|selected, mayhemIds?: [...], confirm: true}
/// Reset denních friend timerů všem/vybraným (stejná logika
/// jako jednotlivý reset, jen poškozený land se nepřepisuje,
/// ale nahlásí jako chyba daného hráče).
async fn bulk_reset_timers(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    blocking(move || {
        let (scope, ids) = match bulk_targets(&state, &body) {
            Ok(targets) => targets,
            Err(response) => return response,
        };
        let targeted = ids.len();
        let mut affected = 0usize;
        let mut errors: Vec<Value> = Vec::new();
        for mayhem_id in &ids {
            let result = (|| -> Result<(), String> {
                let user = state
                    .db
                    .user_by_mayhem_id(mayhem_id)
                    .map_err(|err| err.to_string())?
                    .ok_or_else(|| "player not found".to_owned())?;
                let path = user
                    .land_save_path
                    .as_deref()
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| "player has no saved land".to_owned())?;
                super::admin::reset_timers_file(&state, path, mayhem_id, false)
            })();
            match result {
                Ok(()) => affected += 1,
                Err(error) => errors.push(json!({"mayhemId": mayhem_id, "error": error})),
            }
        }
        audit(
            &state,
            &actor,
            "bulk_reset_timers",
            &format!(
                "scope={scope} targeted={targeted} affected={affected} failed={}",
                errors.len()
            ),
        );
        bulk_result("reset_timers", &scope, targeted, affected, errors)
    })
    .await
}

#[derive(Deserialize)]
struct LoginsQuery {
    limit: Option<i64>,
    #[serde(rename = "mayhemId")]
    mayhem_id: Option<String>,
}

/// GET /dashboard/api/logins?limit=200&mayhemId=...
/// Přehled přihlášení hráčů do hry (kdy, kdo, IP, výsledek),
/// nejnovější první, volitelný filtr podle hráče. Bez tokenů.
async fn logins_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LoginsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let limit = query.limit.unwrap_or(200);
    let mayhem_id = query.mayhem_id.filter(|id| !id.is_empty());
    blocking(
        move || match state.db.list_player_logins(limit, mayhem_id.as_deref()) {
            Ok(entries) => axum::Json(json!({
                "data": entries.iter().map(|e| json!({
                    "id": e.id,
                    "mayhemId": e.mayhem_id,
                    "userId": e.user_id,
                    "userName": e.user_name,
                    "ip": e.ip,
                    "method": e.method,
                    "result": e.result,
                    "created_at": e.created_at,
                })).collect::<Vec<_>>(),
            }))
            .into_response(),
            Err(err) => {
                tracing::error!(%err, "čtení přehledu přihlášení selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        },
    )
    .await
}

/// GET /dashboard/api/users/device-sessions?mayhemId=...&limit=200
/// Přehled zařízení/session hráčů (session-conflict
/// model): jen krátký otisk zařízení, zdroj identifikátoru,
/// časy, příznak konfliktu a odvolání – nikdy
/// advertisingId, IP ani token. Jen staff (admin/
/// moderátor); town operator účty hráčů nevidí.
async fn users_device_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LoginsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let limit = query.limit.unwrap_or(200);
    let mayhem_id = query.mayhem_id.filter(|id| !id.is_empty());
    blocking(move || {
        match state
            .db
            .list_player_device_sessions(mayhem_id.as_deref(), limit)
        {
            Ok(devices) => {
                let now = now_secs();
                axum::Json(json!({
                    "data": devices.iter().map(|d| json!({
                        "id": d.id,
                        "mayhemId": d.mayhem_id,
                        "userId": d.user_id,
                        "fingerprint": &d.device_hash[..8.min(d.device_hash.len())],
                        "source": d.source,
                        "firstSeenAt": d.first_seen_at,
                        "lastSeenAt": d.last_seen_at,
                        "loginCount": d.login_count,
                        "conflict": d.conflict,
                        "conflictAt": d.conflict_at,
                        "revokedAt": d.revoked_at,
                        "active": d.revoked_at.is_none()
                            && d.last_seen_at
                                >= now - crate::db::PLAYER_DEVICE_CONFLICT_WINDOW_SECS,
                    })).collect::<Vec<_>>(),
                    "conflictWindowSecs":
                        crate::db::PLAYER_DEVICE_CONFLICT_WINDOW_SECS,
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "čtení zařízení hráčů selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /dashboard/api/users/logout-others
/// {mayhemId, keepDeviceId?} – odhlásí ostatní zařízení
/// hráče: access token i code se zrotují (staré přestanou
/// platit všude, herní session skončí) a evidovaná
/// zařízení se označí odvolaná kromě volitelně
/// ponechaného. Protože hráč má jeden sdílený token,
/// i ponechané zařízení se musí přihlásit znovu – nové
/// přihlášení ho v evidenci znovu aktivuje. Admin
/// i moderátor jako rotace tokenu.
async fn users_logout_others(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId").filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
    };
    let keep_device_id = i64_field(&body, "keepDeviceId");
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, "No user found with that mayhemId").into_response();
            }
            Err(err) => {
                tracing::error!(%err, "dashboard users/logout-others selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        // Ponechané zařízení musí patřit hráči; ověřit
        // před rotací, ať neplatné id token nezrotuje.
        if let Some(keep) = keep_device_id {
            match state.db.list_player_device_sessions(Some(&mayhem_id), 1000) {
                Ok(devices) if devices.iter().any(|d| d.id == keep) => {}
                Ok(_) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        "keepDeviceId does not belong to this player",
                    )
                        .into_response();
                }
                Err(err) => {
                    tracing::error!(%err, "dashboard users/logout-others selhal");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
                }
            }
        }
        if super::common::rotate_player_credentials(&state, &user).is_none() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        let revoked =
            match state
                .db
                .revoke_player_device_sessions(&mayhem_id, keep_device_id, now_secs())
            {
                Ok(Some(revoked)) => revoked,
                Ok(None) => 0,
                Err(err) => {
                    tracing::error!(%err, "odvolání zařízení hráče selhalo");
                    0
                }
            };
        audit(
            &state,
            &actor,
            "user_logout_others",
            &format!(
                "mayhemId={mayhem_id} keepDeviceId={} revoked={revoked}",
                keep_device_id
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "-".to_owned())
            ),
        );
        axum::Json(json!({
            "success": true,
            "mayhemId": mayhem_id,
            "keepDeviceId": keep_device_id,
            "revokedDevices": revoked,
            "message": "Other devices logged out; the player must log in again.",
        }))
        .into_response()
    })
    .await
}

// --- Savefiles ---

pub(super) fn currency_path(state: &AppState, user: &UserRecord) -> Option<PathBuf> {
    let mayhem_id = user.mayhem_id.as_deref()?;
    let path = crate::mayhem_id::resolve_player_file(
        &state.config.data_directory,
        mayhem_id,
        "currency",
        user.currency_save_path.as_deref(),
    )?;
    if user.currency_save_path.as_deref() != Some(path.to_string_lossy().as_ref()) {
        let _ = state
            .db
            .update_currency_save_path(mayhem_id, &path.to_string_lossy());
    }
    Some(path)
}

pub(super) fn land_path(state: &AppState, user: &UserRecord) -> Option<PathBuf> {
    let mayhem_id = user.mayhem_id.as_deref()?;
    let path = crate::mayhem_id::resolve_player_file(
        &state.config.data_directory,
        mayhem_id,
        "land",
        user.land_save_path.as_deref(),
    )?;
    if user.land_save_path.as_deref() != Some(path.to_string_lossy().as_ref()) {
        let _ = state
            .db
            .update_land_save_path(mayhem_id, &path.to_string_lossy());
    }
    Some(path)
}

async fn savefiles_set_donuts(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId") else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    let Some(donuts) = i64_field(&body, "donuts") else {
        return (StatusCode::BAD_REQUEST, "Missing donuts").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        let Some(path) = currency_path(&state, &user) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        };
        // Zapisuje donuts.txt i .currency; ostatní pole zachová.
        let mut donuts_state =
            match crate::currency_store::load(&mayhem_id, &path, state.config.starting_donuts) {
                Ok(donuts_state) => donuts_state,
                Err(err) => {
                    tracing::error!(%err, "načtení měny selhalo");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
                }
            };
        let amount = donuts.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        donuts_state.balance = amount;
        donuts_state.total_awarded = amount;
        donuts_state.updated_at = now_ms();
        match crate::currency_store::save(&mayhem_id, &path, &donuts_state) {
            Ok(()) => {
                audit(
                    &state,
                    &actor,
                    "user_set_donuts",
                    &format!("mayhemId={mayhem_id} donuts={amount}"),
                );
                (StatusCode::OK, "Donuts updated").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "zápis měny selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// Výsledek jedné úpravy měny (pro audit a odpověď API).
pub(super) struct CurrencyChange {
    pub currency: String,
    pub operation: String,
    pub spendable_type: Option<u32>,
    pub old_value: i64,
    pub new_value: i64,
    pub backup: Option<String>,
}

fn currency_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"success": false, "error": message})),
    )
        .into_response()
}

/// Zůstatky měn hráče pro editor (admin i user dashboard):
/// donuty, peníze a spendables z města, stav města a zda
/// je hráč online (klient pak může peníze/spendables při
/// dalším uložení města přepsat; donuty jsou zvlášť).
pub(super) fn currency_balances(state: &AppState, user: &UserRecord) -> Value {
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let donuts = currency_path(state, user)
        .map(|path| crate::currency_store::peek_balance(&path, state.config.starting_donuts))
        .unwrap_or(state.config.starting_donuts);
    let online = state
        .sessions
        .active_sessions()
        .iter()
        .any(|s| s.mayhem_id == mayhem_id);
    let (town_status, money, spendables) = match land_path(state, user) {
        Some(path) => match state.town_cache.read(&mayhem_id, &path) {
            Ok(bytes) if bytes.is_empty() => ("empty", None, Vec::new()),
            Ok(bytes) => match crate::currency_editor::read_town_currencies(&bytes) {
                Ok(currencies) => (
                    "ok",
                    Some(currencies.money),
                    currencies
                        .spendables
                        .iter()
                        .map(|s| {
                            let known = crate::currency_names::currency_name(s.spendable_type);
                            json!({
                                "type": s.spendable_type,
                                "name": known.map(|entry| entry.name),
                                "internalName": known.map(|entry| entry.internal_name),
                                "amount": s.amount,
                                "nextTime": s.next_time,
                                "deprecated": known.map(|entry| entry.deprecated),
                                "maximum": known.and_then(|entry| entry.maximum),
                            })
                        })
                        .collect(),
                ),
                Err(_) => ("corrupt", None, Vec::new()),
            },
            Err(_) => ("missing", None, Vec::new()),
        },
        None => ("missing", None, Vec::new()),
    };
    json!({
        "success": true,
        "mayhemId": mayhem_id,
        "username": user.user_name,
        "online": online,
        "townStatus": town_status,
        "donuts": donuts,
        "money": money,
        "spendables": spendables,
        // Slovník známých měn pro našeptávání nového typu
        // v editoru (datalist): [typ, název].
        "currencyNames": crate::currency_names::CURRENCY_NAMES
            .iter()
            .map(|entry| json!([entry.spendable_type, entry.name]))
            .collect::<Vec<_>>(),
    })
}

/// Nezáporné celé číslo z JSON těla (číslo i řetězec),
/// nejvýš `max`. Záporné, desetinné a přetečené odmítne.
fn amount_field(body: &Value, name: &str, max: u64) -> Option<u64> {
    let value = body.get(name)?;
    let parsed = match value {
        Value::Number(n) => n.as_u64()?,
        Value::String(s) => s.trim().parse::<u64>().ok()?,
        _ => return None,
    };
    (parsed <= max).then_some(parsed)
}

/// Společná úprava měny pro admin i user dashboard.
/// Tělo: {currency: donuts|money|spendable,
/// operation: set|add|subtract|remove, amount,
/// type?, nextTime?}. Cílového hráče určuje volající
/// (admin z mayhemId, hráč vždy jen sám sebe ze session),
/// tady se žádné ID z těla nečte. Vrací nové zůstatky
/// a popis změny pro audit.
pub(super) fn apply_currency_update(
    state: &AppState,
    user: &UserRecord,
    body: &Value,
) -> Result<(Value, CurrencyChange), Response> {
    use crate::currency_editor::{Operation, compute_donuts, compute_u32};
    let mayhem_id = user
        .mayhem_id
        .clone()
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Player has no mayhemId"))?;
    let currency = str_field(body, "currency")
        .filter(|c| matches!(c.as_str(), "donuts" | "money" | "spendable"))
        .ok_or_else(|| {
            currency_error(
                StatusCode::BAD_REQUEST,
                "Invalid currency (donuts|money|spendable)",
            )
        })?;
    let operation = str_field(body, "operation")
        .and_then(|o| Operation::parse(&o))
        .ok_or_else(|| {
            currency_error(
                StatusCode::BAD_REQUEST,
                "Invalid operation (set|add|subtract|remove)",
            )
        })?;
    if operation == Operation::Remove && currency != "spendable" {
        return Err(currency_error(
            StatusCode::BAD_REQUEST,
            "Remove is only for spendable currencies",
        ));
    }
    let max_amount = if currency == "donuts" {
        i32::MAX as u64
    } else {
        u64::from(u32::MAX)
    };
    let amount = if operation == Operation::Remove {
        0
    } else {
        let amount = amount_field(body, "amount", max_amount).ok_or_else(|| {
            currency_error(
                StatusCode::BAD_REQUEST,
                "Invalid amount (whole number in range required)",
            )
        })?;
        if operation != Operation::Set && amount == 0 {
            return Err(currency_error(
                StatusCode::BAD_REQUEST,
                "Amount must be at least 1",
            ));
        }
        amount
    };
    let spendable_type = if currency == "spendable" {
        Some(
            amount_field(body, "type", u64::from(u32::MAX))
                .map(|t| t as u32)
                .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Invalid spendable type"))?,
        )
    } else {
        None
    };
    // Potvrzení navíc pro nastavení nad strop měny z DLC dat.
    let confirm_over_maximum = body
        .get("confirmOverMaximum")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let next_time = match body.get("nextTime") {
        None | Some(Value::Null) => None,
        Some(_) => Some(
            i64_field(body, "nextTime")
                .filter(|t| *t >= 0)
                .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Invalid nextTime"))?,
        ),
    };

    let change = if currency == "donuts" {
        let path = currency_path(state, user)
            .ok_or_else(|| currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))?;
        let mut donuts =
            crate::currency_store::load(&mayhem_id, &path, state.config.starting_donuts).map_err(
                |err| {
                    tracing::error!(%err, "editor měn: načtení donutů selhalo");
                    currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
                },
            )?;
        let old_value = i64::from(donuts.balance);
        let new_balance = compute_donuts(donuts.balance, operation, amount as i64);
        donuts.balance = new_balance;
        // Sjednoceno se setDonuts/bulk: set přepíše
        // total_awarded, add ho zvýší, subtract nemění.
        match operation {
            Operation::Set => donuts.total_awarded = new_balance,
            Operation::Add => {
                donuts.total_awarded = i64::from(donuts.total_awarded)
                    .saturating_add(amount as i64)
                    .min(i64::from(i32::MAX)) as i32;
            }
            _ => {}
        }
        donuts.updated_at = now_ms();
        crate::currency_store::save(&mayhem_id, &path, &donuts).map_err(|err| {
            tracing::error!(%err, "editor měn: zápis donutů selhal");
            currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        })?;
        CurrencyChange {
            currency: currency.clone(),
            operation: operation.as_str().to_owned(),
            spendable_type: None,
            old_value,
            new_value: i64::from(new_balance),
            backup: None,
        }
    } else {
        // Peníze/spendables žijí v městě: bez platného
        // města se neupravují (donuty jdou i bez něj).
        let path = land_path(state, user)
            .ok_or_else(|| currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))?;
        let bytes = match state.town_cache.read(&mayhem_id, &path) {
            Ok(bytes) if !bytes.is_empty() => bytes,
            Ok(_) => {
                return Err(currency_error(
                    StatusCode::BAD_REQUEST,
                    "Town is empty (new player); money and spendables cannot be edited yet",
                ));
            }
            Err(_) => {
                return Err(currency_error(
                    StatusCode::BAD_REQUEST,
                    "Town file not found; money and spendables cannot be edited",
                ));
            }
        };
        let currencies = crate::currency_editor::read_town_currencies(&bytes).map_err(|_| {
            currency_error(
                StatusCode::BAD_REQUEST,
                "Town is corrupt; money and spendables cannot be edited",
            )
        })?;
        let (old_value, new_value, patched) = if currency == "money" {
            let new_money = compute_u32(currencies.money, operation, amount);
            let patched =
                crate::currency_editor::patch_money(&bytes, new_money).map_err(|err| {
                    tracing::error!(%err, "editor měn: patch peněz selhal");
                    currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
                })?;
            (i64::from(currencies.money), i64::from(new_money), patched)
        } else {
            let spendable_type = spendable_type.expect("spendable type ověřen výše");
            let existing = currencies
                .spendables
                .iter()
                .find(|s| s.spendable_type == spendable_type);
            let old_amount = existing.map(|s| s.amount).unwrap_or(0);
            if existing.is_none() && matches!(operation, Operation::Subtract | Operation::Remove) {
                return Err(currency_error(
                    StatusCode::BAD_REQUEST,
                    "Spendable type not found in town",
                ));
            }
            let new_amount = if operation == Operation::Remove {
                None
            } else {
                Some(compute_u32(old_amount, operation, amount))
            };
            if let Some(new_amount) = new_amount
                && let Some(entry) = crate::currency_names::currency_name(spendable_type)
                && let Some(maximum) = entry.maximum
                && new_amount > maximum
                && !confirm_over_maximum
            {
                return Err((
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({
                        "success": false,
                        "error": format!(
                            "Amount {new_amount} is above the maximum {maximum} for {} ({}); confirm to continue",
                            entry.name, spendable_type
                        ),
                        "needs_confirmation": true,
                        "maximum": maximum,
                    })),
                )
                    .into_response());
            }
            let patched = crate::currency_editor::patch_spendable(
                &bytes,
                spendable_type,
                new_amount,
                next_time,
            )
            .map_err(|err| {
                tracing::error!(%err, "editor měn: patch spendable selhal");
                currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            })?;
            (
                i64::from(old_amount),
                i64::from(new_amount.unwrap_or(0)),
                patched,
            )
        };
        // Záloha původního města + atomický zápis + cache,
        // stejně jako import města.
        let backup = write_town_file(
            &path,
            &Bytes::from(patched),
            Some((&state.town_cache, &mayhem_id)),
            state.config.town_backup_keep,
            state.config.town_backup_max_age_days,
            crate::town_history::TownVersionSource::CurrencyEditor,
            state.config.town_history_limits(),
            state.config.town_quarantine_enabled,
        )
        .map_err(|response| {
            // write_town_file vrací textové chyby importu;
            // pro editor je přelož na JSON tvar.
            let status = response.status();
            currency_error(status, "Town update failed")
        })?;
        CurrencyChange {
            currency: currency.clone(),
            operation: operation.as_str().to_owned(),
            spendable_type,
            old_value,
            new_value,
            backup: backup
                .as_deref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned()),
        }
    };
    Ok((currency_balances(state, user), change))
}

/// GET /dashboard/api/savefiles/currencies?mayhemId=… –
/// zůstatky měn hráče pro editor (admin i moderátor,
/// stejně jako dosavadní setDonuts).
async fn savefiles_currencies(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        axum::Json(currency_balances(&state, &user)).into_response()
    })
    .await
}

/// POST /dashboard/api/savefiles/currencies/update –
/// úprava měny hráče z editoru (admin i moderátor jako
/// setDonuts). Audit: aktér, hráč, měna, operace,
/// stará/nová hodnota, záloha města.
async fn savefiles_currencies_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId") else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        match apply_currency_update(&state, &user, &body) {
            Ok((mut balances, change)) => {
                audit(
                    &state,
                    &actor,
                    "currency_update",
                    &format!(
                        "mayhemId={mayhem_id} currency={} type={} operation={} old={} new={} backup={}",
                        change.currency,
                        change
                            .spendable_type
                            .map(|t| t.to_string())
                            .unwrap_or_default(),
                        change.operation,
                        change.old_value,
                        change.new_value,
                        change.backup.clone().unwrap_or_default()
                    ),
                );
                balances["change"] = json!({
                    "currency": change.currency,
                    "operation": change.operation,
                    "type": change.spendable_type,
                    "old": change.old_value,
                    "new": change.new_value,
                    "backup": change.backup,
                });
                axum::Json(balances).into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

/// Nejvíc záznamů jedné sekce editoru v odpovědi API;
/// zbytek je souhrnně v `totals` (editor hledá v tom,
/// co dostal, přidávat jde podle ID vždy).
pub(super) const TOWN_EDITOR_LIMIT: usize = 1000;

/// Obsah města pro editor inventáře/questů/kolekcí
/// (admin i user dashboard): záznamy s názvy z DLC
/// slovníků, stav města a zda je hráč online (klient pak
/// může úpravu při dalším uložení města přepsat).
pub(super) fn town_editor_state(state: &AppState, user: &UserRecord) -> Value {
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let online = state
        .sessions
        .active_sessions()
        .iter()
        .any(|s| s.mayhem_id == mayhem_id);
    let (town_status, data) = match land_path(state, user) {
        Some(path) => match state.town_cache.read(&mayhem_id, &path) {
            Ok(bytes) if bytes.is_empty() => ("empty", None),
            Ok(bytes) => match crate::town_editor::read_town_editor(&bytes) {
                Ok(data) => ("ok", Some(data)),
                Err(_) => ("corrupt", None),
            },
            Err(_) => ("missing", None),
        },
        None => ("missing", None),
    };
    let (inventory, quests, collections, totals) = match data {
        Some(data) => {
            let totals = json!({
                "inventory": data.inventory.len(),
                "quests": data.quests.len(),
                "collections": data.collections.len(),
            });
            let take = |values: Vec<Value>| -> Vec<Value> {
                values.into_iter().take(TOWN_EDITOR_LIMIT).collect()
            };
            (
                take(
                    data.inventory
                        .iter()
                        .map(|item| serde_json::to_value(item).unwrap_or_default())
                        .collect(),
                ),
                take(
                    data.quests
                        .iter()
                        .map(|quest| serde_json::to_value(quest).unwrap_or_default())
                        .collect(),
                ),
                take(
                    data.collections
                        .iter()
                        .map(|item| serde_json::to_value(item).unwrap_or_default())
                        .collect(),
                ),
                totals,
            )
        }
        None => (
            Vec::new(),
            Vec::new(),
            Vec::new(),
            json!({"inventory": 0, "quests": 0, "collections": 0}),
        ),
    };
    json!({
        "success": true,
        "mayhemId": mayhem_id,
        "username": user.user_name,
        "online": online,
        "townStatus": town_status,
        "inventory": inventory,
        "quests": quests,
        "collections": collections,
        "totals": totals,
        "limit": TOWN_EDITOR_LIMIT,
    })
}

/// Výsledek jedné úpravy editoru města (pro audit
/// a odpověď API).
pub(super) struct TownEditorChange {
    pub section: String,
    pub operation: String,
    pub kind: Option<String>,
    pub id: u32,
    pub old_value: i64,
    pub new_value: i64,
    pub backup: Option<String>,
    pub warnings: Vec<String>,
}

/// Společná úprava inventáře/questů/kolekcí pro admin
/// i user dashboard. Tělo: {section: inventory|quest|
/// collection, operation, id, kind? (inventory:
/// building|character), amount? (inventory/collection),
/// state?/scriptState?/timesCompleted? (quest),
/// confirmUnknown?}. Cílového hráče určuje volající
/// (admin z mayhemId, hráč vždy jen sám sebe ze session),
/// tady se žádné ID hráče z těla nečte. Neznámé ID podle
/// DLC slovníků vyžaduje potvrzení navíc
/// (`needs_confirmation`), deprecated ID se hlásí ve
/// `warnings`. Před zápisem se město zálohuje a zapisuje
/// atomicky přes `write_town_file`; při chybě zůstává
/// původní město beze změny.
pub(super) fn apply_town_editor_update(
    state: &AppState,
    user: &UserRecord,
    body: &Value,
) -> Result<(Value, TownEditorChange), Response> {
    use crate::town_editor::{CountOperation, ItemKind, QuestOperation, QuestValues};
    let mayhem_id = user
        .mayhem_id
        .clone()
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Player has no mayhemId"))?;
    let section = str_field(body, "section")
        .filter(|s| matches!(s.as_str(), "inventory" | "quest" | "collection"))
        .ok_or_else(|| {
            currency_error(
                StatusCode::BAD_REQUEST,
                "Invalid section (inventory|quest|collection)",
            )
        })?;
    let operation = str_field(body, "operation")
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Invalid operation"))?;
    let id = amount_field(body, "id", i64::from(i32::MAX) as u64)
        .filter(|id| *id >= 1)
        .map(|id| id as u32)
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Invalid id"))?;
    let kind = if section == "inventory" {
        Some(
            str_field(body, "kind")
                .and_then(|k| ItemKind::parse(&k))
                .ok_or_else(|| {
                    currency_error(StatusCode::BAD_REQUEST, "Invalid kind (building|character)")
                })?,
        )
    } else {
        None
    };
    // Validace ID proti DLC slovníkům: neznámé ID jen
    // s potvrzením navíc, deprecated s varováním.
    let (known, deprecated, known_name) = crate::town_editor::known_id(&section, kind, id);
    let confirm_unknown = body
        .get("confirmUnknown")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !known && !confirm_unknown {
        return Err((
            StatusCode::BAD_REQUEST,
            axum::Json(json!({
                "success": false,
                "error": format!(
                    "ID {id} is not known in the DLC data for {section}; confirm to continue"
                ),
                "needs_confirmation": true,
                "unknown_id": true,
                "id": id,
            })),
        )
            .into_response());
    }
    let mut warnings = Vec::new();
    if !known {
        warnings.push("unknown_id".to_owned());
    }
    if deprecated {
        warnings.push("deprecated".to_owned());
    }
    let _ = known_name;

    // Bez platného města se neupravuje.
    let path = land_path(state, user)
        .ok_or_else(|| currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))?;
    let bytes = match state.town_cache.read(&mayhem_id, &path) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        Ok(_) => {
            return Err(currency_error(
                StatusCode::BAD_REQUEST,
                "Town is empty (new player); inventory, quests and collections cannot be edited yet",
            ));
        }
        Err(_) => {
            return Err(currency_error(
                StatusCode::BAD_REQUEST,
                "Town file not found; inventory, quests and collections cannot be edited",
            ));
        }
    };
    if crate::town_editor::read_town_editor(&bytes).is_err() {
        return Err(currency_error(
            StatusCode::BAD_REQUEST,
            "Town is corrupt; inventory, quests and collections cannot be edited",
        ));
    }

    let count_amount = |operation: CountOperation| -> Result<i64, Response> {
        if operation == CountOperation::Delete {
            return Ok(0);
        }
        let amount = i64_field(body, "amount")
            .filter(|amount| *amount >= 0 && *amount <= crate::town_editor::MAX_COUNT)
            .ok_or_else(|| {
                currency_error(
                    StatusCode::BAD_REQUEST,
                    "Invalid amount (whole number in range required)",
                )
            })?;
        if operation != CountOperation::Set && amount == 0 {
            return Err(currency_error(
                StatusCode::BAD_REQUEST,
                "Amount must be at least 1",
            ));
        }
        Ok(amount)
    };
    let quest_value = |name: &str, min: i64, max: i64| -> Result<Option<i32>, Response> {
        match body.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => i64_field(body, name)
                .filter(|value| *value >= min && *value <= max)
                .map(|value| Some(value as i32))
                .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Invalid quest value")),
        }
    };

    let patch_result = match section.as_str() {
        "inventory" => {
            let operation = CountOperation::parse(&operation).ok_or_else(|| {
                currency_error(
                    StatusCode::BAD_REQUEST,
                    "Invalid operation (add|subtract|set|delete)",
                )
            })?;
            let amount = count_amount(operation)?;
            crate::town_editor::patch_inventory(
                &bytes,
                kind.expect("kind ověřen výše"),
                id,
                operation,
                amount,
            )
        }
        "collection" => {
            let operation = CountOperation::parse(&operation).ok_or_else(|| {
                currency_error(
                    StatusCode::BAD_REQUEST,
                    "Invalid operation (add|subtract|set|delete)",
                )
            })?;
            let amount = count_amount(operation)?;
            crate::town_editor::patch_collection(&bytes, id, operation, amount)
        }
        _ => {
            let operation = QuestOperation::parse(&operation).ok_or_else(|| {
                currency_error(
                    StatusCode::BAD_REQUEST,
                    "Invalid operation (add|update|delete)",
                )
            })?;
            let values = QuestValues {
                state: quest_value("state", -100_000, 100_000)?,
                script_state: quest_value("scriptState", -100_000, 100_000)?,
                times_completed: quest_value("timesCompleted", 0, 1_000_000)?,
            };
            if operation == QuestOperation::Update
                && values.state.is_none()
                && values.script_state.is_none()
                && values.times_completed.is_none()
            {
                return Err(currency_error(
                    StatusCode::BAD_REQUEST,
                    "Nothing to update (state, scriptState or timesCompleted required)",
                ));
            }
            crate::town_editor::patch_quest(&bytes, id, operation, values)
        }
    };
    let (patched, change) = patch_result.map_err(|err| {
        // Chyby typu „položka není / už existuje“ jsou
        // chyba požadavku, ne serveru; město se nezapsalo.
        tracing::warn!(%err, section, id, "editor města: úprava odmítnuta");
        currency_error(StatusCode::BAD_REQUEST, "Town editor update rejected")
    })?;
    // Záloha původního města + atomický validovaný zápis
    // + cache, stejně jako import města a editor měn.
    let backup = write_town_file(
        &path,
        &Bytes::from(patched),
        Some((&state.town_cache, &mayhem_id)),
        state.config.town_backup_keep,
        state.config.town_backup_max_age_days,
        crate::town_history::TownVersionSource::TownEditor,
        state.config.town_history_limits(),
        state.config.town_quarantine_enabled,
    )
    .map_err(|response| {
        let status = response.status();
        currency_error(status, "Town update failed")
    })?;
    let change = TownEditorChange {
        section,
        operation,
        kind: kind.map(|kind| kind.as_str().to_owned()),
        id,
        old_value: change.old_value,
        new_value: change.new_value,
        backup: backup
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned()),
        warnings,
    };
    Ok((town_editor_state(state, user), change))
}

/// GET /dashboard/api/savefiles/town-editor?mayhemId=… –
/// inventář, questy a kolekce hráče pro editor (admin
/// i moderátor, stejně jako editor měn).
async fn savefiles_town_editor(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        axum::Json(town_editor_state(&state, &user)).into_response()
    })
    .await
}

/// POST /dashboard/api/savefiles/town-editor/update –
/// úprava inventáře/questů/kolekcí hráče z editoru
/// (admin i moderátor jako editor měn). Audit: aktér,
/// hráč, sekce, operace, ID, stará/nová hodnota, záloha.
async fn savefiles_town_editor_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId") else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        match apply_town_editor_update(&state, &user, &body) {
            Ok((mut editor_state, change)) => {
                audit(
                    &state,
                    &actor,
                    "town_editor_update",
                    &format!(
                        "mayhemId={mayhem_id} section={} kind={} id={} operation={} old={} new={} backup={} warnings={}",
                        change.section,
                        change.kind.clone().unwrap_or_default(),
                        change.id,
                        change.operation,
                        change.old_value,
                        change.new_value,
                        change.backup.clone().unwrap_or_default(),
                        change.warnings.join(",")
                    ),
                );
                editor_state["change"] = json!({
                    "section": change.section,
                    "operation": change.operation,
                    "kind": change.kind,
                    "id": change.id,
                    "old": change.old_value,
                    "new": change.new_value,
                    "backup": change.backup,
                    "warnings": change.warnings,
                });
                axum::Json(editor_state).into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

async fn savefiles_get(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    // Staff i town operator; town operator ale bez
    // e-mailů a donutů (jen jméno + MayhemId pro města).
    let actor = match require_town_access(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let town_only = actor.is_town_operator();
    let (page, page_size, query) = paging(&json_body(&body));
    blocking(move || {
        if town_only {
            // Town operator: jen jméno + MayhemId a hledání
            // bez e-mailů (list_towns), žádné donuty.
            return match state.db.list_towns(page, page_size, &query) {
                Ok(rows) => axum::Json(json!({
                    "data": rows.iter().map(|(mayhem_id, user_name)| json!({
                        "UserName": user_name,
                        "UserEmail": Value::Null,
                        "MayhemId": mayhem_id,
                        "DonutCount": Value::Null,
                    })).collect::<Vec<_>>(),
                }))
                .into_response(),
                Err(err) => {
                    tracing::error!(%err, "dashboard savefiles/get (town) selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            };
        }
        match state.db.list_users(page, page_size, &query) {
            Ok(rows) => {
                let data: Vec<Value> = rows
                    .iter()
                    .map(|u| {
                        let donuts = currency_path(&state, u)
                            .map(|path| {
                                crate::currency_store::peek_balance(
                                    &path,
                                    state.config.starting_donuts,
                                )
                            })
                            .unwrap_or(state.config.starting_donuts);
                        json!({
                            "UserName": u.user_name,
                            "UserEmail": u.user_email,
                            "MayhemId": u.mayhem_id,
                            "DonutCount": donuts,
                        })
                    })
                    .collect();
                axum::Json(json!({"data": data})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "dashboard savefiles/get selhal");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// Největší přijímaný import města (viz town_store).
pub const MAX_TOWN_BYTES: usize = crate::town_store::MAX_TOWN_BYTES;

/// Přečte multipart formulář: pole `town` (soubor) a textová pole.
pub async fn read_town_upload(
    mut multipart: Multipart,
) -> Result<(std::collections::HashMap<String, String>, Option<Bytes>), Response> {
    let mut fields = std::collections::HashMap::new();
    let mut town = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "multipart upload selhal");
                return Err((StatusCode::BAD_REQUEST, "Upload failed").into_response());
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        match field.bytes().await {
            Ok(bytes) => {
                if name == "town" {
                    if bytes.len() > MAX_TOWN_BYTES {
                        return Err((StatusCode::PAYLOAD_TOO_LARGE, "Town file is too large")
                            .into_response());
                    }
                    town = Some(bytes);
                } else {
                    fields.insert(name, String::from_utf8_lossy(&bytes).into_owned());
                }
            }
            Err(err) => {
                tracing::warn!(%err, "čtení multipart pole selhalo");
                return Err((StatusCode::BAD_REQUEST, "Upload failed").into_response());
            }
        }
    }
    Ok((fields, town))
}

/// Ověří importované město: neprázdné a dekódovatelné jako
/// protobuf `LandMessage` (formát exportu z originálu).
/// Neplatný soubor se odmítne dřív, než se cokoli přepíše.
pub fn validate_town_bytes(bytes: &[u8]) -> Result<(), Response> {
    if bytes.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "Invalid town file").into_response());
    }
    crate::town_store::validate_town(bytes).map_err(|err| {
        tracing::warn!(%err, size = bytes.len(), "import města odmítnut");
        metrics::counter!("town_save_rejected_total").increment(1);
        (StatusCode::BAD_REQUEST, "Invalid town file").into_response()
    })?;
    Ok(())
}

/// Uloží město z dashboardu: nejdřív validace, pak záloha
/// původního města vedle něj (`<soubor>.bak-<unix čas>`,
/// při kolizi s příponou `-1`, `-2`, …), atomický zápis
/// přes dočasný soubor ve stejném adresáři a snímek nové
/// verze do historie (`source` = import/editor). Při
/// jakémkoli selhání zůstává původní město beze změny.
/// Vrací cestu k záloze, pokud původní město existovalo
/// a nebylo prázdné.
#[allow(clippy::too_many_arguments)]
pub fn write_town_file(
    path: &Path,
    bytes: &Bytes,
    cache: Option<(&crate::town_cache::TownCache, &str)>,
    backup_keep: u32,
    backup_max_age_days: u32,
    source: crate::town_history::TownVersionSource,
    history_limits: Option<crate::town_history::TownHistoryLimits>,
    quarantine_enabled: bool,
) -> Result<Option<PathBuf>, Response> {
    validate_town_bytes(bytes)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|err| {
            tracing::error!(%err, "vytvoření adresáře města selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        })?;
    }
    let internal = |err: std::io::Error, what: &str| {
        tracing::error!(%err, what, "import města selhal");
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
    };
    // Karanténa (dávka 6): poškozené současné město se před
    // přepsáním zkopíruje do `<město>.quarantine/` s důvodem
    // a hashem; když karanténa selže, přepsání se neprovede
    // (poškozené město se nikdy tiše nepřepíše).
    if quarantine_enabled {
        crate::town_safety::quarantine_unparseable_current(path, source.as_str())
            .map_err(|err| internal(err, "karanténa poškozeného města"))?;
    }
    // Záloha původního města (jen neprázdného) před přepsáním
    // + úklid starších kopií podle stropů z konfigurace.
    let backup = crate::town_backup::backup_town_file(path, backup_keep, backup_max_age_days)
        .map_err(|err| internal(err, "záloha původního města"))?;
    // Atomický zápis s fsync (town_store), unikátní tmp soubor.
    crate::town_store::atomic_write(path, bytes).map_err(|err| match err {
        crate::town_store::TownSaveError::Io(io) => internal(io, "zápis importovaného města"),
        other => {
            tracing::warn!(%other, "import města odmítnut");
            (StatusCode::BAD_REQUEST, "Invalid town file").into_response()
        }
    })?;
    // Write-through: importované město je na disku, cache
    // drží stejné bajty (jinak by servírovala předchozí město).
    if let Some((cache, mayhem_id)) = cache {
        cache.store(mayhem_id, path, bytes);
    }
    // Snímek nové verze do historie; selhání snímku
    // uložené město ani odpověď neshodí (jen log).
    crate::town_history::record_version_best_effort(path, bytes, source, history_limits);
    Ok(backup)
}

pub fn export_town_file(state: &AppState, mayhem_id: &str, path: &Path) -> Response {
    // Cache při miss čte z disku, takže chyba = město chybí.
    match state.town_cache.read(mayhem_id, path) {
        Ok(bytes) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "application/octet-stream"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"town.land\"",
                ),
            ],
            bytes.to_vec(),
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
    }
}

async fn savefiles_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let actor = match require_town_write(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let (fields, town) = match read_town_upload(multipart).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let Some(bytes) = town else {
        return (StatusCode::BAD_REQUEST, "No town uploaded").into_response();
    };
    let Some(mayhem_id) = fields.get("mayhemId").cloned() else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        let Some(path) = land_path(&state, &user) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        };
        match write_town_file(
            &path,
            &bytes,
            Some((&state.town_cache, &mayhem_id)),
            state.config.town_backup_keep,
            state.config.town_backup_max_age_days,
            crate::town_history::TownVersionSource::Import,
            state.config.town_history_limits(),
            state.config.town_quarantine_enabled,
        ) {
            Ok(backup) => {
                let backup_name = backup
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                audit(
                    &state,
                    &actor,
                    "savefile_upload",
                    &format!("mayhemId={mayhem_id} backup={backup_name}"),
                );
                (StatusCode::OK, "Town uploaded").into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

#[derive(Deserialize)]
struct MayhemQuery {
    #[serde(rename = "mayhemId")]
    mayhem_id: Option<String>,
}

async fn savefiles_export(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let Some(mayhem_id) = query.mayhem_id else {
        return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
            }
        };
        match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => {
                audit(
                    &state,
                    &actor,
                    "savefile_export",
                    &format!("mayhemId={mayhem_id}"),
                );
                export_town_file(&state, &mayhem_id, Path::new(path))
            }
            None => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
        }
    })
    .await
}

/// GET /dashboard/api/savefiles/town-analysis?mayhemId=… –
/// analyzátor města hráče (admin i moderátor, jako správa
/// hráčů; pod userdash mountem chrání is_admin stejně).
/// Chybějící/prázdné/poškozené město vrací srozumitelný
/// stav v JSON, ne 500.
async fn savefiles_town_analysis(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"status": "missing", "error": "No mayhemId given"})),
        )
            .into_response();
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({"status": "missing", "error": "No such player"})),
                )
                    .into_response();
            }
        };
        let Some(path) = user
            .land_save_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
        else {
            return axum::Json(json!({
                "status": "missing",
                "error": "Player has no saved town yet",
            }))
            .into_response();
        };
        match state.town_cache.read(&mayhem_id, &path) {
            Ok(bytes) => {
                let analysis = crate::town_analysis::analyze_town(&bytes);
                axum::Json(serde_json::to_value(&analysis).unwrap_or_default()).into_response()
            }
            Err(_) => axum::Json(json!({
                "status": "missing",
                "error": "Town file not found",
            }))
            .into_response(),
        }
    })
    .await
}

async fn savefiles_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(mayhem_id) = query.mayhem_id.filter(|id| safe_mayhem_id(id)) else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response();
    };
    blocking(move || {
        let Some(dir) = user_dir(&state, &mayhem_id) else {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response();
        };
        if !dir.exists() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response();
        }
        // Dávka 6: adresář hráče se nesmaže, dokud v něm
        // leží karanténa nebo chráněné verze a dokud má
        // hráč pending položky – admin je musí nejdřív
        // výslovně vyřešit (obnovit/smazat/schválit/zamítnout).
        let town_path = state
            .db
            .user_by_mayhem_id(&mayhem_id)
            .ok()
            .flatten()
            .and_then(|user| land_path(&state, &user))
            .unwrap_or_else(|| dir.join(format!("{mayhem_id}.land")));
        let quarantine = crate::town_safety::list_quarantine(&town_path).len();
        let protected = crate::town_safety::protected_town_versions(&town_path);
        let pending = crate::town_safety::list_pending(&state.config.data_directory)
            .iter()
            .filter(|entry| entry.mayhem_id == mayhem_id)
            .count();
        if quarantine > 0 || protected > 0 || pending > 0 {
            return (
                StatusCode::CONFLICT,
                format!(
                    "Town has {quarantine} quarantine entries, {protected} protected versions and {pending} pending uploads; resolve them first"
                ),
            )
                .into_response();
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {
                state.town_cache.invalidate(&mayhem_id);
                audit(
                    &state,
                    &actor,
                    "savefile_delete",
                    &format!("mayhemId={mayhem_id}"),
                );
                (StatusCode::OK, "Deleted town").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "smazání města selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// Přehled verzí města hráče (admin i user dashboard):
/// čas, velikost a zdroj každé verze, zda je hráč online
/// a která verze odpovídá současnému městu. Obsah města
/// se nikdy neposílá.
pub(super) fn town_history_state(state: &AppState, user: &UserRecord) -> Value {
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let online = state
        .sessions
        .active_sessions()
        .iter()
        .any(|s| s.mayhem_id == mayhem_id);
    let (current_size, versions) = match land_path(state, user) {
        Some(path) => {
            let current = std::fs::read(&path).unwrap_or_default();
            let hash = crate::town_history::town_hash(&current);
            let versions = crate::town_history::list_versions(&path)
                .iter()
                .map(|version| {
                    json!({
                        "id": version.id,
                        "createdAtMs": version.created_at_ms,
                        "sizeBytes": version.size_bytes,
                        "source": version.source.as_str(),
                        "legacyBackup": version.legacy_backup,
                        "protected": crate::town_safety::is_protected(&version.path),
                        "isCurrent": !current.is_empty()
                            && version.is_current(current.len() as u64, &hash),
                    })
                })
                .collect::<Vec<Value>>();
            (current.len() as u64, versions)
        }
        None => (0, Vec::new()),
    };
    json!({
        "success": true,
        "mayhemId": mayhem_id,
        "username": user.user_name,
        "online": online,
        "enabled": state.config.town_history_enabled,
        "keep": state.config.town_history_keep,
        "maxAgeDays": state.config.town_history_max_age_days,
        "minIntervalSecs": state.config.town_history_min_interval_secs,
        "currentSizeBytes": current_size,
        "versions": versions,
    })
}

/// Výsledek obnovy verze města (pro audit a odpověď API).
pub(super) struct TownHistoryRestore {
    pub version_id: String,
    pub source: String,
    pub size_bytes: u64,
    pub backup: Option<String>,
    pub pre_restore_version_id: Option<String>,
    pub online: bool,
}

/// Společná obnova verze města pro admin i user
/// dashboard. Cílového hráče určuje volající (admin
/// z mayhemId, hráč vždy jen sám sebe ze session), tady
/// se žádné ID hráče z těla nečte a verze se hledá jen
/// mezi verzemi tohoto města, takže cizí ID verze
/// neprojde. Když je hráč online, obnova vyžaduje
/// potvrzení navíc (`confirmOnline`), jinak vrací 409
/// `needs_confirmation` – klient by obnovené město při
/// dalším uložení přepsal. Před obnovou se současné
/// město zálohuje jako `.bak` kopie i jako verze
/// `pre_restore`; zápis je atomický a validovaný přes
/// town_store (viz [`crate::town_history::restore_version`]).
pub(super) fn apply_town_history_restore(
    state: &AppState,
    user: &UserRecord,
    body: &Value,
) -> Result<(Value, TownHistoryRestore), Response> {
    let mayhem_id = user
        .mayhem_id
        .clone()
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "Player has no mayhemId"))?;
    let version_id = str_field(body, "versionId")
        .ok_or_else(|| currency_error(StatusCode::BAD_REQUEST, "No versionId given"))?;
    let online = state
        .sessions
        .active_sessions()
        .iter()
        .any(|s| s.mayhem_id == mayhem_id);
    let confirm_online = body
        .get("confirmOnline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if online && !confirm_online {
        return Err((
            StatusCode::CONFLICT,
            axum::Json(json!({
                "success": false,
                "error": "Player is online; the game client may overwrite the restored town on the next save. Confirm to continue",
                "needs_confirmation": true,
                "online": true,
            })),
        )
            .into_response());
    }
    let path = land_path(state, user)
        .ok_or_else(|| currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))?;
    // Verzi ověř dřív, než vznikne záloha současného
    // města, aby neplatný pokus o obnovu nevytvářel
    // `.bak` kopie a nevytlačoval starší zálohy úklidem.
    if let Err(err) = crate::town_history::read_version(&path, &version_id) {
        return Err(match err {
            crate::town_history::RestoreError::NotFound => {
                currency_error(StatusCode::NOT_FOUND, "Town version not found")
            }
            crate::town_history::RestoreError::Invalid(_) => {
                tracing::warn!(%err, mayhem_id, version_id, "obnova verze města odmítnuta");
                currency_error(StatusCode::BAD_REQUEST, "Town version is invalid")
            }
            crate::town_history::RestoreError::Io(_) => {
                tracing::error!(%err, mayhem_id, version_id, "obnova verze města selhala");
                currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        });
    }
    // Karanténa poškozeného současného města před obnovou
    // (dávka 6); při selhání karantény se neobnovuje.
    if state.config.town_quarantine_enabled
        && let Err(err) = crate::town_safety::quarantine_unparseable_current(&path, "restore")
    {
        tracing::error!(%err, "karanténa města před obnovou verze selhala");
        return Err(currency_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal error",
        ));
    }
    // `.bak` záloha současného města jako u importu;
    // verze `pre_restore` vzniká uvnitř restore_version.
    let backup = crate::town_backup::backup_town_file(
        &path,
        state.config.town_backup_keep,
        state.config.town_backup_max_age_days,
    )
    .map_err(|err| {
        tracing::error!(%err, "záloha města před obnovou verze selhala");
        currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
    })?;
    let outcome = crate::town_history::restore_version(
        &path,
        &version_id,
        state.config.town_history_limits(),
    )
    .map_err(|err| match err {
        crate::town_history::RestoreError::NotFound => {
            currency_error(StatusCode::NOT_FOUND, "Town version not found")
        }
        crate::town_history::RestoreError::Invalid(_) => {
            tracing::warn!(%err, mayhem_id, version_id, "obnova verze města odmítnuta");
            currency_error(StatusCode::BAD_REQUEST, "Town version is invalid")
        }
        crate::town_history::RestoreError::Io(_) => {
            tracing::error!(%err, mayhem_id, version_id, "obnova verze města selhala");
            currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    })?;
    // Write-through: obnovené město je na disku, cache
    // drží stejné bajty.
    state.town_cache.store(&mayhem_id, &path, &outcome.bytes);
    let restore = TownHistoryRestore {
        version_id: outcome.version.id.clone(),
        source: outcome.version.source.as_str().to_owned(),
        size_bytes: outcome.bytes.len() as u64,
        backup: backup
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned()),
        pre_restore_version_id: outcome.pre_restore_version_id.clone(),
        online,
    };
    Ok((town_history_state(state, user), restore))
}

/// GET /dashboard/api/savefiles/town-history?mayhemId=… –
/// přehled verzí města hráče (admin i moderátor, stejně
/// jako analyzátor a editory).
async fn savefiles_town_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        axum::Json(town_history_state(&state, &user)).into_response()
    })
    .await
}

/// POST /dashboard/api/savefiles/town-history/restore –
/// návrat k dřívější verzi města. Přepisuje celé město
/// jako import, proto jen plný admin (moderátor dostane
/// 403, stejně jako u uploadu/smazání města a obnovy
/// zálohy). Audit: aktér, hráč, verze, zdroj, velikost,
/// záloha současného města, online stav.
async fn savefiles_town_history_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_town_write(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(mayhem_id) = str_field(&body, "mayhemId") else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        match apply_town_history_restore(&state, &user, &body) {
            Ok((mut history_state, restore)) => {
                audit(
                    &state,
                    &actor,
                    "town_history_restore",
                    &format!(
                        "mayhemId={mayhem_id} version={} source={} size={} backup={} preRestoreVersion={} online={}",
                        restore.version_id,
                        restore.source,
                        restore.size_bytes,
                        restore.backup.clone().unwrap_or_default(),
                        restore.pre_restore_version_id.clone().unwrap_or_default(),
                        restore.online
                    ),
                );
                history_state["restored"] = json!({
                    "versionId": restore.version_id,
                    "source": restore.source,
                    "sizeBytes": restore.size_bytes,
                    "backup": restore.backup,
                    "preRestoreVersionId": restore.pre_restore_version_id,
                    "online": restore.online,
                });
                axum::Json(history_state).into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

// --- Karanténa, pending fronta, chráněné verze (dávka 6) ---

/// Přehled karantény a pending fronty pro dashboard.
/// Obsah měst se nikdy neposílá, jen metadata a hashe.
fn town_safety_state(state: &AppState) -> Value {
    let quarantine = crate::town_safety::list_all_quarantine(&state.config.data_directory)
        .into_iter()
        .map(|(mayhem_id, entry)| {
            // Platnost pro tlačítko obnovy: jen když jde
            // obsah dekódovat a vejde se do limitu.
            let valid = entry.size_bytes > 0
                && entry.size_bytes <= crate::town_store::MAX_TOWN_BYTES as u64
                && std::fs::read(&entry.path)
                    .map(|bytes| crate::town_store::validate_town(&bytes).is_ok())
                    .unwrap_or(false);
            json!({
                "mayhemId": mayhem_id,
                "id": entry.id,
                "reason": entry.reason.as_str(),
                "createdAtMs": entry.created_at_ms,
                "sizeBytes": entry.size_bytes,
                "sha256": entry.sha256,
                "source": entry.source,
                "detail": entry.detail,
                "valid": valid,
            })
        })
        .collect::<Vec<Value>>();
    let pending = crate::town_safety::list_pending(&state.config.data_directory)
        .into_iter()
        .map(|entry| {
            // Změnilo se současné město od zařazení?
            let current_hash = state
                .db
                .user_by_mayhem_id(&entry.mayhem_id)
                .ok()
                .flatten()
                .and_then(|user| land_path(state, &user))
                .and_then(|path| std::fs::read(path).ok())
                .filter(|bytes| !bytes.is_empty())
                .map(|bytes| crate::town_safety::sha256_hex(&bytes));
            let current_changed = match (&entry.base_hash, &current_hash) {
                (Some(base), Some(current)) => base != current,
                (None, Some(_)) => true,
                _ => false,
            };
            json!({
                "id": entry.id,
                "mayhemId": entry.mayhem_id,
                "source": entry.source.as_str(),
                "createdAtMs": entry.created_at_ms,
                "expiresAtMs": entry.expires_at_ms,
                "sizeBytes": entry.size_bytes,
                "sha256": entry.sha256,
                "baseHash": entry.base_hash,
                "currentHash": current_hash,
                "currentChanged": current_changed,
            })
        })
        .collect::<Vec<Value>>();
    json!({
        "success": true,
        "quarantine": quarantine,
        "pending": pending,
        "config": {
            "quarantineEnabled": state.config.town_quarantine_enabled,
            "publicUploadRequireApproval": state.config.public_town_upload_require_approval,
            "gameConflictPendingEnabled": state.config.town_pending_game_conflict_enabled,
            "pendingMaxPerPlayer": state.config.town_pending_max_per_player,
            "pendingMaxTotal": state.config.town_pending_max_total,
            "pendingMaxTotalMb": state.config.town_pending_max_total_mb,
            "pendingTtlDays": state.config.town_pending_ttl_days,
        },
    })
}

/// GET /dashboard/api/savefiles/town-safety – přehled
/// karantény a pending fronty (staff i town operator;
/// akce níže jen plný admin).
async fn savefiles_town_safety(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_town_access(&state, &headers) {
        return response;
    }
    blocking(move || axum::Json(town_safety_state(&state)).into_response()).await
}

fn player_online(state: &AppState, mayhem_id: &str) -> bool {
    state
        .sessions
        .active_sessions()
        .iter()
        .any(|s| s.mayhem_id == mayhem_id)
}

fn online_confirmation_error() -> Response {
    (
        StatusCode::CONFLICT,
        axum::Json(json!({
            "success": false,
            "error": "Player is online; the game client may overwrite the town on the next save. Confirm to continue",
            "needs_confirmation": true,
            "online": true,
        })),
    )
        .into_response()
}

/// POST /dashboard/api/savefiles/town-quarantine/restore –
/// ruční obnovení karanténního města. Jen plný admin
/// s auditem. Obnovit jde jen platné město (validace přes
/// town_store); poškozené zůstává v karanténě. Současné
/// město se před zápisem zálohuje (`.bak` + případná
/// karanténa poškozeného) a položka se po úspěchu smaže.
async fn savefiles_town_quarantine_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let (Some(mayhem_id), Some(id)) = (str_field(&body, "mayhemId"), str_field(&body, "id")) else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId/id given");
    };
    let confirm_online = body
        .get("confirmOnline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        let Some(path) = land_path(&state, &user) else {
            return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        };
        let (entry, bytes) = match crate::town_safety::read_quarantine(&path, &id) {
            Ok(Some(found)) => found,
            Ok(None) => {
                return currency_error(StatusCode::NOT_FOUND, "Quarantine entry not found");
            }
            Err(err) => {
                tracing::error!(%err, mayhem_id, id, "čtení karantény selhalo");
                return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        if bytes.is_empty() || crate::town_store::validate_town(&bytes).is_err() {
            return currency_error(
                StatusCode::BAD_REQUEST,
                "Quarantined town is not a valid LandMessage and cannot be restored",
            );
        }
        let online = player_online(&state, &mayhem_id);
        if online && !confirm_online {
            return online_confirmation_error();
        }
        let bytes = Bytes::from(bytes);
        match write_town_file(
            &path,
            &bytes,
            Some((&state.town_cache, &mayhem_id)),
            state.config.town_backup_keep,
            state.config.town_backup_max_age_days,
            crate::town_history::TownVersionSource::Restore,
            state.config.town_history_limits(),
            state.config.town_quarantine_enabled,
        ) {
            Ok(backup) => {
                // Položka se maže až po úspěšném zápisu.
                crate::town_safety::delete_quarantine(&path, &id).ok();
                audit(
                    &state,
                    &actor,
                    "town_quarantine_restore",
                    &format!(
                        "mayhemId={mayhem_id} id={id} reason={} sha256={} size={} backup={} online={online}",
                        entry.reason.as_str(),
                        entry.sha256,
                        entry.size_bytes,
                        backup
                            .as_deref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                );
                let mut result = town_safety_state(&state);
                result["restored"] = json!({"id": id, "mayhemId": mayhem_id});
                axum::Json(result).into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

/// POST /dashboard/api/savefiles/town-quarantine/delete –
/// smazání karanténní položky. Jen plný admin s auditem;
/// automatický úklid karanténu nikdy nemaže.
async fn savefiles_town_quarantine_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let (Some(mayhem_id), Some(id)) = (str_field(&body, "mayhemId"), str_field(&body, "id")) else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId/id given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        let Some(path) = land_path(&state, &user) else {
            return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        };
        match crate::town_safety::delete_quarantine(&path, &id) {
            Ok(Some(entry)) => {
                audit(
                    &state,
                    &actor,
                    "town_quarantine_delete",
                    &format!(
                        "mayhemId={mayhem_id} id={id} reason={} sha256={} size={}",
                        entry.reason.as_str(),
                        entry.sha256,
                        entry.size_bytes
                    ),
                );
                axum::Json(town_safety_state(&state)).into_response()
            }
            Ok(None) => currency_error(StatusCode::NOT_FOUND, "Quarantine entry not found"),
            Err(err) => {
                tracing::error!(%err, mayhem_id, id, "smazání karantény selhalo");
                currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/savefiles/town-pending/approve –
/// schválení pending města. Jen plný admin s auditem;
/// validace přes town_store a záloha současného města
/// před zápisem (write_town_file), položka se po
/// úspěchu smaže z fronty.
async fn savefiles_town_pending_approve(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(id) = str_field(&body, "id") else {
        return currency_error(StatusCode::BAD_REQUEST, "No id given");
    };
    let confirm_online = body
        .get("confirmOnline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    blocking(move || {
        let (entry, bytes) =
            match crate::town_safety::read_pending(&state.config.data_directory, &id) {
                Ok(Some(found)) => found,
                Ok(None) => {
                    return currency_error(StatusCode::NOT_FOUND, "Pending entry not found");
                }
                Err(err) => {
                    tracing::error!(%err, id, "čtení pending položky selhalo");
                    return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
                }
            };
        let mayhem_id = entry.mayhem_id.clone();
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        let Some(path) = land_path(&state, &user) else {
            return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        };
        // Validace dřív, než vznikne záloha současného města.
        if bytes.is_empty() || crate::town_store::validate_town(&bytes).is_err() {
            return currency_error(StatusCode::BAD_REQUEST, "Pending town is invalid");
        }
        let online = player_online(&state, &mayhem_id);
        if online && !confirm_online {
            return online_confirmation_error();
        }
        let bytes = Bytes::from(bytes);
        match write_town_file(
            &path,
            &bytes,
            Some((&state.town_cache, &mayhem_id)),
            state.config.town_backup_keep,
            state.config.town_backup_max_age_days,
            crate::town_history::TownVersionSource::Import,
            state.config.town_history_limits(),
            state.config.town_quarantine_enabled,
        ) {
            Ok(backup) => {
                crate::town_safety::delete_pending(&state.config.data_directory, &id).ok();
                audit(
                    &state,
                    &actor,
                    "town_pending_approve",
                    &format!(
                        "mayhemId={mayhem_id} id={id} source={} sha256={} size={} backup={} online={online}",
                        entry.source.as_str(),
                        entry.sha256,
                        entry.size_bytes,
                        backup
                            .as_deref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                );
                let mut result = town_safety_state(&state);
                result["approved"] = json!({"id": id, "mayhemId": mayhem_id});
                axum::Json(result).into_response()
            }
            Err(response) => response,
        }
    })
    .await
}

/// POST /dashboard/api/savefiles/town-pending/reject –
/// zamítnutí pending města. Jen plný admin s auditem;
/// současné město se nemění.
async fn savefiles_town_pending_reject(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let Some(id) = str_field(&body, "id") else {
        return currency_error(StatusCode::BAD_REQUEST, "No id given");
    };
    blocking(
        move || match crate::town_safety::delete_pending(&state.config.data_directory, &id) {
            Ok(Some(entry)) => {
                audit(
                    &state,
                    &actor,
                    "town_pending_reject",
                    &format!(
                        "mayhemId={} id={id} source={} sha256={} size={}",
                        entry.mayhem_id,
                        entry.source.as_str(),
                        entry.sha256,
                        entry.size_bytes
                    ),
                );
                axum::Json(town_safety_state(&state)).into_response()
            }
            Ok(None) => currency_error(StatusCode::NOT_FOUND, "Pending entry not found"),
            Err(err) => {
                tracing::error!(%err, id, "zamítnutí pending položky selhalo");
                currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        },
    )
    .await
}

/// POST /dashboard/api/savefiles/town-history/protect –
/// označení verze města (historie i `.bak`) jako
/// chráněné proti úklidu. Označit smí admin i town
/// operator, zrušit ochranu jen plný admin; obojí
/// s auditem.
async fn savefiles_town_history_protect(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let protected = body
        .get("protected")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let actor = if protected {
        match require_town_write(&state, &headers) {
            Ok(actor) => actor,
            Err(response) => return response,
        }
    } else {
        match require_full_admin(&state, &headers) {
            Ok(actor) => actor,
            Err(response) => return response,
        }
    };
    let (Some(mayhem_id), Some(version_id)) =
        (str_field(&body, "mayhemId"), str_field(&body, "versionId"))
    else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId/versionId given");
    };
    blocking(move || {
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        let Some(path) = land_path(&state, &user) else {
            return currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        };
        let Some(version) = crate::town_history::list_versions(&path)
            .into_iter()
            .find(|version| version.id == version_id)
        else {
            return currency_error(StatusCode::NOT_FOUND, "Town version not found");
        };
        match crate::town_safety::set_protected(&version.path, protected, &actor.actor) {
            Ok(()) => {
                audit(
                    &state,
                    &actor,
                    if protected {
                        "town_version_protect"
                    } else {
                        "town_version_unprotect"
                    },
                    &format!(
                        "mayhemId={mayhem_id} version={version_id} source={}",
                        version.source.as_str()
                    ),
                );
                axum::Json(town_history_state(&state, &user)).into_response()
            }
            Err(err) => {
                tracing::error!(%err, mayhem_id, version_id, "ochrana verze města selhala");
                currency_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

// --- Logs ---

fn log_file() -> PathBuf {
    crate::logging::log_file_path()
}

fn last_log_lines(lines: usize) -> Vec<String> {
    let content = std::fs::read_to_string(log_file()).unwrap_or_default();
    let all: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = all.len().saturating_sub(lines);
    all[start..].iter().map(|l| (*l).to_owned()).collect()
}

#[derive(Deserialize)]
struct LogsQuery {
    lines: Option<usize>,
}

async fn logs_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LogsQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let lines = query.lines.unwrap_or(500).min(10_000);
    blocking(move || axum::Json(json!({"data": last_log_lines(lines)})).into_response()).await
}

struct LogStream {
    rx: tokio::sync::mpsc::Receiver<Result<axum::response::sse::Event, std::convert::Infallible>>,
}

impl futures_core::Stream for LogStream {
    type Item = Result<axum::response::sse::Event, std::convert::Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// SSE stream logů: nejdřív posledních 200 řádků, pak přírůstky
/// souboru `latest.log` (polling; zapisuje do něj tracing,
/// viz [`crate::logging`]).
async fn logs_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        use std::io::{Read, Seek, SeekFrom};
        let mut offset: u64 = 0;
        let retry = axum::response::sse::Event::default().retry(std::time::Duration::from_secs(2));
        if tx.send(Ok(retry)).await.is_err() {
            return;
        }
        let initial = last_log_lines(200).join("\n");
        if !initial.is_empty() {
            let event = axum::response::sse::Event::default().data(json!(initial).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
        if let Ok(metadata) = std::fs::metadata(log_file()) {
            offset = metadata.len();
        }
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let Ok(mut file) = std::fs::File::open(log_file()) else {
                continue;
            };
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if len < offset {
                offset = 0;
            }
            if len == offset {
                continue;
            }
            if file.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut chunk = String::new();
            if file.read_to_string(&mut chunk).is_err() {
                continue;
            }
            offset = len;
            let chunk = chunk.trim_end_matches('\n').to_owned();
            if chunk.is_empty() {
                continue;
            }
            let event = axum::response::sse::Event::default().data(json!(chunk).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
    });
    axum::response::sse::Sse::new(LogStream { rx })
        .keep_alive(
            axum::response::sse::KeepAlive::new()
                .interval(std::time::Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

/// SSE stream živé konzole (`/dashboard/console`): nejdřív
/// snapshot ring bufferu (posledních 500 řádků), pak nové
/// řádky z tracing layeru v reálném čase (viz
/// [`crate::logging::ConsoleHub`]). Každý řádek je JSON
/// `{seq, level, text}`; pomalý klient dostane událost
/// `lagged` s počtem vynechaných řádků a stream pokračuje –
/// logování na nikoho nečeká. Jen přihlášený účet
/// dashboardu (admin i moderátor, jako stránka Logů),
/// nebo `x-admin-key`.
async fn console_stream(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let (snapshot, mut rx) = state.console.subscribe();
    let (tx, stream_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let retry = axum::response::sse::Event::default().retry(std::time::Duration::from_secs(2));
        if tx.send(Ok(retry)).await.is_err() {
            return;
        }
        for line in snapshot {
            let event = axum::response::sse::Event::default().data(json!(line).to_string());
            if tx.send(Ok(event)).await.is_err() {
                return;
            }
        }
        loop {
            match rx.recv().await {
                Ok(line) => {
                    let event = axum::response::sse::Event::default().data(json!(line).to_string());
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(dropped)) => {
                    let event = axum::response::sse::Event::default()
                        .event("lagged")
                        .data(json!({ "dropped": dropped }).to_string());
                    if tx.send(Ok(event)).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
    axum::response::sse::Sse::new(LogStream { rx: stream_rx })
        .keep_alive(
            axum::response::sse::KeepAlive::new()
                .interval(std::time::Duration::from_secs(15))
                .text("keep-alive"),
        )
        .into_response()
}

async fn logs_clear(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let audit_line = format!("[{}] Logs cleared by admin\n", now_secs());
        if let Err(err) = std::fs::write(log_file(), &audit_line) {
            tracing::error!(%err, "vyčištění logu selhalo");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        audit(&state, &actor, "logs_clear", "");
        axum::Json(json!({
            "message": "Cleared logs",
            "stdoutIsTTY": false,
            "data": last_log_lines(500),
            "cleared": true,
        }))
        .into_response()
    })
    .await
}

// --- Config ---

const SECRET_CONFIG_FIELDS: [&str; 6] = [
    "admin_key",
    "jwt_secret",
    "tsto_api_key",
    "smtp_pass",
    "backup_remote_password",
    "verification_fallback_code",
];

async fn config_get(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    blocking(move || {
        // Formulář edituje uložený soubor, takže ukazuje jeho
        // hodnoty (platí po restartu), ne startovní účinnou
        // konfiguraci s env přepisy. Dřív se po uložení znovu
        // zobrazily staré hodnoty a ruční editace config.toml
        // za běhu nebyla vidět. Rozdíly účinné konfigurace
        // (env přepisy, živý stav modů) jdou zvlášť v meta
        // klíčích s podtržítkem, formulář je needituje.
        let file_config =
            Config::load_file(&state.config_path).unwrap_or_else(|_| (*state.config).clone());
        let mut value = serde_json::to_value(&file_config).unwrap_or_else(|_| json!({}));
        let effective = serde_json::to_value(&*state.config).unwrap_or_else(|_| json!({}));
        if let Some(object) = value.as_object_mut() {
            let mut env_overrides: Vec<String> = Vec::new();
            if let Some(effective_object) = effective.as_object() {
                for (key, effective_value) in effective_object {
                    if SECRET_CONFIG_FIELDS.contains(&key.as_str()) {
                        continue;
                    }
                    if object.get(key) != Some(effective_value) {
                        env_overrides.push(key.clone());
                    }
                }
            }
            env_overrides.sort();
            object.insert("_env_overrides".to_owned(), json!(env_overrides));
            object.insert(
                "_live_mods_enabled".to_owned(),
                json!(state.mods.is_enabled()),
            );
            for field in SECRET_CONFIG_FIELDS {
                if object.contains_key(field) {
                    object.insert(field.to_owned(), json!(""));
                }
            }
        }
        axum::Json(value).into_response()
    })
    .await
}

async fn config_update(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let updates = json_body(&body);
    blocking(move || {
        // Základ je aktuální soubor (ne env overrides), aby se
        // tajemství z prostředí nezapsala na disk.
        let mut merged = std::fs::read_to_string(&*state.config_path)
            .ok()
            .and_then(|text| toml::from_str::<Config>(&text).ok())
            .and_then(|config| serde_json::to_value(config).ok())
            .unwrap_or_else(|| serde_json::to_value(&*state.config).unwrap_or_else(|_| json!({})));
        let (Some(target), Some(source)) = (merged.as_object_mut(), updates.as_object()) else {
            return (StatusCode::BAD_REQUEST, "Invalid config").into_response();
        };
        // Jen názvy změněných klíčů pro audit log, nikdy hodnoty
        // (mohou to být tajemství).
        let mut changed_keys: Vec<String> = Vec::new();
        for (key, value) in source {
            if !target.contains_key(key) {
                continue;
            }
            if SECRET_CONFIG_FIELDS.contains(&key.as_str())
                && value.as_str().is_some_and(str::is_empty)
            {
                continue;
            }
            changed_keys.push(key.clone());
            target.insert(key.clone(), value.clone());
        }
        changed_keys.sort();
        let config: Config = match serde_json::from_value(merged) {
            Ok(config) => config,
            Err(err) => {
                tracing::warn!(%err, "neplatná konfigurace z dashboardu");
                return (StatusCode::BAD_REQUEST, "Invalid config").into_response();
            }
        };
        let mods_enabled_update = source
            .get("mods_enabled")
            .and_then(Value::as_bool)
            .filter(|_| changed_keys.iter().any(|key| key == "mods_enabled"));
        match config.save(&state.config_path) {
            Ok(()) => {
                tracing::info!("konfigurace upravena z dashboardu (platí po restartu)");
                audit(
                    &state,
                    &actor,
                    "config_update",
                    &format!("keys={}", changed_keys.join(",")),
                );
                // Výjimka z restartu: zapnutí modů platí hned
                // a má vlastní audit záznam s novou hodnotou.
                if let Some(enabled) = mods_enabled_update {
                    state.mods.set_enabled(enabled);
                    audit(
                        &state,
                        &actor,
                        "mods_enabled",
                        &format!("enabled={enabled}"),
                    );
                }
                (StatusCode::OK, "Updated config").into_response()
            }
            Err(err) => {
                tracing::error!(%err, "uložení konfigurace selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

async fn config_restart(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    audit(&state, &actor, "server_restart", "");
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        tracing::info!("restartuji server z dashboardu");
        // Graceful shutdown přes updater kanál; pod watchdogem
        // main skončí kódem 75 a novou instanci spustí watchdog,
        // jinak ji spustí main sám. Nepočítá se jako pád.
        if let Err(err) = crate::updater::request_intentional_restart() {
            tracing::error!(%err, "restart: nelze zjistit cestu k binárce");
        }
    });
    (StatusCode::OK, "Restarting server").into_response()
}

// --- Autoupdater (admin) ---

async fn update_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    axum::Json(serde_json::to_value(state.updater.snapshot()).unwrap_or_else(|_| json!({})))
        .into_response()
}

/// Ruční kontrola aktualizací (běží na pozadí, stav přes /update/status).
async fn update_check(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    audit(&state, &actor, "update_check", "");
    tokio::spawn(async move {
        crate::updater::check(&state, false).await;
    });
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({"message": "Checking for updates"})),
    )
        .into_response()
}

/// Ruční instalace nejnovější verze + restart (běží na pozadí).
async fn update_apply(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    audit(&state, &actor, "update_apply", "");
    tokio::spawn(async move {
        crate::updater::install_latest(&state).await;
    });
    (
        StatusCode::ACCEPTED,
        axum::Json(json!({"message": "Installing update, server will restart"})),
    )
        .into_response()
}

// --- Friends (userToken cookie) ---

fn friend_user(state: &AppState, headers: &HeaderMap) -> Option<UserRecord> {
    let token = cookie_value(headers, "userToken")?;
    state.db.user_by_access_token(&token).ok().flatten()
}

fn friend_json(state: &AppState, user: &UserRecord) -> Value {
    let online = user
        .user_id
        .as_ref()
        .is_some_and(|id| state.sessions.get_session(&id.to_string()).is_some());
    json!({
        "mayhemId": user.mayhem_id,
        "userId": user.user_id,
        "username": user.user_name,
        "lastActive": user.last_played_time,
        "isOnline": online,
        "avatarUrl": if state.config.avatars_enabled {
            user.mayhem_id.as_ref().map(|id| format!("/avatar/{id}"))
        } else {
            None
        },
    })
}

async fn friends_debug_all_users(State(state): State<AppState>, headers: HeaderMap) -> Response {
    // Originál přijímal jakýkoli token bez ověření – bezpečnostní
    // díra; tady vyžadujeme admina (viz README).
    if !is_admin(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": "Not authenticated"})),
        )
            .into_response();
    }
    blocking(move || match state.db.list_users(1, 100, "") {
        Ok(rows) => {
            let users: Vec<Value> = rows
                .iter()
                .map(|u| {
                    json!({
                        "MayhemId": u.mayhem_id,
                        "UserId": u.user_id,
                        "UserName": u.user_name,
                    })
                })
                .collect();
            axum::Json(json!({"users": users, "count": users.len()})).into_response()
        }
        Err(err) => {
            tracing::error!(%err, "friends/debug selhal");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": "Internal error"})),
            )
                .into_response()
        }
    })
    .await
}

async fn friends_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let username = str_field(&body, "username").unwrap_or_default();
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.search_user_by_name(&username, &my_mayhem) {
            Ok(Some(found)) => {
                let found_mayhem = found.mayhem_id.clone().unwrap_or_default();
                let status = state
                    .db
                    .friend_status(&my_mayhem, &found_mayhem)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| "none".to_owned());
                axum::Json(json!({
                    "found": true,
                    "user": {
                        "mayhemId": found.mayhem_id,
                        "userId": found.user_id,
                        "username": found.user_name,
                        "avatarUrl": if state.config.avatars_enabled {
                            found.mayhem_id.as_ref().map(|id| format!("/avatar/{id}"))
                        } else {
                            None
                        },
                    },
                    "relationshipStatus": status,
                }))
                .into_response()
            }
            Ok(None) => {
                axum::Json(json!({"found": false, "message": "User not found"})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/search selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_send_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(target) = str_field(&body, "targetMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing targetMayhemId"}))
                .into_response();
        };
        match state
            .db
            .create_pending_invitation(&my_mayhem, &target, now_secs())
        {
            Ok(crate::db::InviteOutcome::Created) => axum::Json(json!({
                "success": true,
                "message": "Friend request sent",
            }))
            .into_response(),
            Ok(crate::db::InviteOutcome::AlreadyExists(status)) => axum::Json(json!({
                "success": false,
                "message": format!("Already {status}"),
            }))
            .into_response(),
            Ok(crate::db::InviteOutcome::SelfInvite) => axum::Json(json!({
                "success": false,
                "message": "Cannot invite yourself",
            }))
            .into_response(),
            Ok(_) => axum::Json(json!({
                "success": false,
                "message": "User not found",
            }))
            .into_response(),
            Err(err) => {
                tracing::error!(%err, "friends/send-request selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_accept_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(from) = str_field(&body, "fromMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing fromMayhemId"}))
                .into_response();
        };
        let accepted = matches!(
            state
                .db
                .accept_invitation_resolved(&from, &my_mayhem, now_secs()),
            Ok(crate::db::AcceptOutcome::Accepted)
        );
        if !accepted {
            return axum::Json(json!({
                "success": false,
                "message": "Friend request not found",
            }))
            .into_response();
        }
        axum::Json(json!({
            "success": true,
            "message": "Friend request accepted",
        }))
        .into_response()
    })
    .await
}

async fn friends_reject_request(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(from) = str_field(&body, "fromMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing fromMayhemId"}))
                .into_response();
        };
        let _ = state
            .db
            .delete_friend_resolved(&from, &my_mayhem, Some("pending"));
        axum::Json(json!({
            "success": true,
            "message": "Friend request rejected",
        }))
        .into_response()
    })
    .await
}

async fn friends_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.dashboard_friends(&my_mayhem, "accepted", false) {
            Ok(rows) => {
                let friends: Vec<Value> = rows.iter().map(|u| friend_json(&state, u)).collect();
                axum::Json(json!({"success": true, "friends": friends})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/list selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_pending(state: AppState, headers: HeaderMap, inbound: bool) -> Response {
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Invalid token"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        match state.db.dashboard_friends(&my_mayhem, "pending", inbound) {
            Ok(rows) => {
                let pending: Vec<Value> = rows.iter().map(|u| friend_json(&state, u)).collect();
                axum::Json(json!({"success": true, "pending": pending})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "friends/pending selhal");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn friends_pending_sent(State(state): State<AppState>, headers: HeaderMap) -> Response {
    friends_pending(state, headers, false).await
}

async fn friends_pending_received(State(state): State<AppState>, headers: HeaderMap) -> Response {
    friends_pending(state, headers, true).await
}

async fn friends_remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(me) = friend_user(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": "Not authenticated"})),
            )
                .into_response();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        let Some(friend) = str_field(&body, "friendMayhemId") else {
            return axum::Json(json!({"success": false, "message": "Missing friendMayhemId"}))
                .into_response();
        };
        let _ = state.db.delete_friend_resolved(&my_mayhem, &friend, None);
        axum::Json(json!({
            "success": true,
            "message": "Friend removed",
        }))
        .into_response()
    })
    .await
}

// --- Backups (modul 24) ---

/// Seznam záloh + statistiky jako `getBackupStats` originálu.
async fn backups_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let backups = state.backups.list_backups();
        let total_size: u64 = backups.iter().map(|b| b.size).sum();
        let last = state
            .backups
            .last_backup_ms()
            .or_else(|| backups.first().map(|b| b.timestamp));
        let next = (state.backups.interval_ms() > 0)
            .then(|| last.map(|at| at + state.backups.interval_ms() as i64))
            .flatten();
        axum::Json(json!({
            "backupCount": backups.len(),
            "totalSize": total_size,
            "formattedTotalSize": crate::backup::format_bytes(total_size),
            "lastBackupTime": last,
            "nextBackupTime": next,
            "backups": backups.iter().map(|b| json!({
                "name": b.name,
                "created": b.created,
                "size": b.size,
                "formattedSize": crate::backup::format_bytes(b.size),
                "reason": b.reason,
                "files": b.files,
                "timestamp": b.timestamp,
                "protected": b.protected,
                "protectedAtMs": b.protected_at_ms,
                "protectedBy": b.protected_by,
            })).collect::<Vec<_>>(),
        }))
        .into_response()
    })
    .await
}

async fn backups_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    let actor = admin_actor(&state, &headers);
    let reason = str_field(&json_body(&body), "reason").unwrap_or_else(|| "manual".to_owned());
    blocking(move || {
        // WAL checkpoint, aby users.db v archivu byla konzistentní.
        if let Err(err) = state.db.checkpoint() {
            tracing::warn!(%err, "WAL checkpoint před zálohou selhal");
        }
        match state.backups.create_backup(&reason) {
            Ok(backup) => {
                audit(
                    &state,
                    &actor,
                    "backup_create",
                    &format!("name={} reason={reason}", backup.name),
                );
                // Best-effort upload mimo server na pozadí;
                // odpověď ani lokální zálohu neovlivní.
                crate::backup_remote::spawn_after_backup_created(
                    &state,
                    &actor.actor,
                    actor.role_str(),
                    &backup.name,
                );
                axum::Json(json!({
                    "success": true,
                    "message": "Backup created successfully",
                    "backup": backup,
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření zálohy selhalo");
                crate::backup_remote::report_backup_failure(
                    &state,
                    &actor.actor,
                    actor.role_str(),
                    "ruční záloha z dashboardu",
                    &err.to_string(),
                );
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": "Failed to create backup"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn backups_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(name) = str_field(&json_body(&body), "backupName") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Backup name required"})),
        )
            .into_response();
    };
    blocking(move || match state.backups.delete_backup(&name) {
        Ok(true) => {
            audit(&state, &actor, "backup_delete", &format!("name={name}"));
            axum::Json(json!({
                "success": true,
                "message": format!("Backup {name} deleted"),
            }))
            .into_response()
        }
        Ok(false) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": "Failed to delete backup"})),
        )
            .into_response(),
        Err(crate::backup::BackupError::Protected(_)) => (
            StatusCode::CONFLICT,
            axum::Json(json!({
                "error": "Backup is protected; unprotect it first",
                "code": "backup_protected",
            })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!(%err, "smazání zálohy selhalo");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"error": err.to_string()})),
            )
                .into_response()
        }
    })
    .await
}

/// POST /dashboard/api/backups/protect – označení celé
/// zálohy jako chráněné proti rotaci (dávka 6). Označit
/// smí staff, zrušit ochranu jen plný admin; obojí
/// s auditem. Chráněnou zálohu nesmaže ani ruční smazání.
async fn backups_protect(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let protected = body
        .get("protected")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let actor = if protected {
        if !is_admin(&state, &headers) {
            return admin_unauthorized();
        }
        admin_actor(&state, &headers)
    } else {
        match require_full_admin(&state, &headers) {
            Ok(actor) => actor,
            Err(response) => return response,
        }
    };
    let Some(name) = str_field(&body, "backupName") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Backup name required"})),
        )
            .into_response();
    };
    blocking(move || {
        match state
            .backups
            .set_backup_protected(&name, protected, &actor.actor)
        {
            Ok(backup) => {
                audit(
                    &state,
                    &actor,
                    if protected {
                        "backup_protect"
                    } else {
                        "backup_unprotect"
                    },
                    &format!("name={name}"),
                );
                axum::Json(json!({
                    "success": true,
                    "name": backup.name,
                    "protected": backup.protected,
                    "protectedAtMs": backup.protected_at_ms,
                    "protectedBy": backup.protected_by,
                }))
                .into_response()
            }
            Err(crate::backup::BackupError::NotFound(_)) => (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"error": "Backup not found"})),
            )
                .into_response(),
            Err(err) => {
                tracing::error!(%err, "ochrana zálohy selhala");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": err.to_string()})),
                )
                    .into_response()
            }
        }
    })
    .await
}

async fn backups_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(name) = str_field(&json_body(&body), "backupName") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": "Backup name required"})),
        )
            .into_response();
    };
    let audit_state = state.clone();
    let audit_name = name.clone();
    // Write zámek: ostatní požadavky mezitím čekají v middleware,
    // takže nikdo nepíše do dat ani databáze během výměny.
    let _guard = state.maintenance.write().await;
    let result = tokio::task::spawn_blocking(move || {
        state.db.checkpoint().ok();
        let restored = state.backups.restore_backup(&name);
        // Po obnově (i neúspěšné) se mohlo změnit cokoli –
        // cache měst se vyčistí a načte se znovu z disku.
        state.town_cache.clear();
        restored?;
        state.db.reopen().map_err(|err| {
            crate::backup::BackupError::Io(std::io::Error::other(err.to_string()))
        })?;
        state.sessions.clear_all();
        Ok::<(), crate::backup::BackupError>(())
    })
    .await;
    match result {
        Ok(Ok(())) => {
            // Audit až po obnově, aby záznam skončil v obnovené
            // databázi (jinak by ho restore přepsal).
            audit(
                &audit_state,
                &actor,
                "backup_restore",
                &format!("name={audit_name}"),
            );
            axum::Json(json!({
                "success": true,
                "message": "Restore completed successfully",
            }))
            .into_response()
        }
        Ok(Err(err)) => {
            tracing::error!(%err, "obnova zálohy selhala");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"success": false, "error": err.to_string()})),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!(%err, "restore task selhal");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                axum::Json(json!({"success": false, "error": "Internal error"})),
            )
                .into_response()
        }
    }
}

// --- Prohlížeč herních dat + kontrola DLC ---

#[derive(Debug, Deserialize)]
struct GameDataQuery {
    category: Option<String>,
    q: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    id: Option<u32>,
}

/// Prohlížeč herních dat smí číst admin/moderátor i přihlášený
/// hráč (stejný router pod /dashboard/api i /userdash/api).
fn can_read_game_data(state: &AppState, headers: &HeaderMap) -> bool {
    if is_admin(state, headers) {
        return true;
    }
    cookie_value(headers, "userToken")
        .and_then(|token| state.db.user_by_access_token(&token).ok().flatten())
        .is_some()
}

/// Rozlišený sprite pro náhled v prohlížeči herních dat:
/// základ názvu pro DLC a relativní cesta dodaného souboru
/// v `town_viewer_assets_dir` (budovy/dekorace stejně jako
/// town viewer `buildings/<sprite>/Neutral/Neutral.webp`,
/// postavy `characters/<základ>/Neutral/Neutral.webp`).
struct GameDataSpriteRef {
    stem: String,
    supplied_relative: Option<String>,
}

/// Kontext zdrojů spritů pro jeden požadavek prohlížeče:
/// dodaný katalog + stav/připravenost DLC indexu. Indexaci
/// spouští na pozadí stejně jako town viewer, požadavek na
/// ni nečeká. Jen čtení, do `dlc/` se nic nezapisuje.
struct GameDataSpriteLookup {
    supplied: crate::town_viewer::CatalogState,
    dlc_status: crate::town_viewer_dlc::DlcIndexStatus,
    dlc_ready: Option<(
        std::sync::Arc<crate::town_viewer_dlc::DlcIndex>,
        std::sync::Arc<crate::town_viewer::SpriteCatalog>,
    )>,
}

impl GameDataSpriteLookup {
    fn new(state: &AppState) -> Self {
        let supplied = state
            .town_viewer_assets
            .catalog(&state.config.town_viewer_assets_dir);
        let dlc_status = dlc_index_status(state, &supplied);
        let dlc_ready = if state.config.town_viewer_dlc_enabled {
            state.town_viewer_dlc.ready()
        } else {
            None
        };
        Self {
            supplied,
            dlc_status,
            dlc_ready,
        }
    }

    /// Sprite budovy/dekorace/postavy; `None` pro ostatní
    /// kategorie a neznámá ID.
    fn sprite_ref(
        &self,
        category: crate::game_browser::Category,
        id: u32,
    ) -> Option<GameDataSpriteRef> {
        use crate::game_browser::Category;
        match category {
            Category::Buildings => {
                crate::game_names::building_name(id)?;
                // Dodaný katalog má přednost, jinak BSv2
                // slovník spritů (stejně jako town viewer).
                let catalog_entry = self
                    .supplied
                    .catalog
                    .as_ref()
                    .and_then(|catalog| catalog.entry(id));
                let stem = catalog_entry
                    .map(|entry| entry.sprite.clone())
                    .filter(|sprite| !sprite.is_empty())
                    .or_else(|| {
                        crate::sprite_names::sprite_name(id).map(|sprite| sprite.sprite.to_owned())
                    })?;
                let supplied_relative = catalog_entry
                    .and_then(|entry| entry.sprite_path(false, false))
                    .or_else(|| Some(format!("buildings/{stem}/Neutral/Neutral.webp")));
                Some(GameDataSpriteRef {
                    stem,
                    supplied_relative,
                })
            }
            Category::Characters => {
                let known = crate::game_names::character_name(id)?;
                let stem = crate::game_browser::character_sprite_stem(known.internal_name);
                if stem.is_empty() {
                    return None;
                }
                Some(GameDataSpriteRef {
                    supplied_relative: Some(format!("characters/{stem}/Neutral/Neutral.webp")),
                    stem,
                })
            }
            _ => None,
        }
    }

    fn supplied_path(&self, state: &AppState, sprite: &GameDataSpriteRef) -> Option<PathBuf> {
        sprite.supplied_relative.as_deref().and_then(|relative| {
            crate::town_viewer::safe_sprite_path(&state.config.town_viewer_assets_dir, relative)
        })
    }

    /// Kandidát v DLC indexu (druhá hodnota = překlopit).
    fn dlc_candidate<'a>(
        &'a self,
        category: crate::game_browser::Category,
        sprite: &GameDataSpriteRef,
    ) -> Option<(&'a crate::town_viewer_dlc::DlcEntry, bool)> {
        let (index, _) = self.dlc_ready.as_ref()?;
        match category {
            crate::game_browser::Category::Buildings => {
                index.candidate_with_fallback(&sprite.stem, false, false)
            }
            crate::game_browser::Category::Characters => index
                .candidate_for_character(&sprite.stem)
                .map(|entry| (entry, false)),
            _ => None,
        }
    }

    /// Zdroj náhledu: dodaný sprite > zapnutý mod > přímé
    /// DLC > indexace běží > schematický fallback.
    fn source(
        &self,
        state: &AppState,
        category: crate::game_browser::Category,
        id: u32,
    ) -> &'static str {
        let Some(sprite) = self.sprite_ref(category, id) else {
            return match category {
                crate::game_browser::Category::Buildings
                | crate::game_browser::Category::Characters => "schematic",
                _ => "none",
            };
        };
        if self
            .supplied_path(state, &sprite)
            .is_some_and(|full| state.town_viewer_guard.supplied_sprite_exists(&full))
        {
            return "assets";
        }
        if let Some((entry, _)) = self.dlc_candidate(category, &sprite) {
            return entry.source_label();
        }
        if self.dlc_status.state == "indexing" {
            return "dlc-indexing";
        }
        "schematic"
    }
}

/// GET …/api/gamedata/search?category=&q=&offset=&limit=
async fn gamedata_search(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GameDataQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(category) =
        crate::game_browser::Category::parse(query.category.as_deref().unwrap_or("all"))
    else {
        return currency_error(StatusCode::BAD_REQUEST, "Invalid category");
    };
    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let text = query.q.unwrap_or_default();
    blocking(move || {
        let (mut results, total) = crate::game_browser::search(category, &text, offset, limit);
        // Náhledy jen pro budovy/dekorace a postavy; zdroj
        // každého výsledku (assets/dlc/indexace/schematický)
        // určíme hned, aby UI nenačítalo chybějící obrázky.
        // DLC indexaci spouštíme jen když je co zobrazit.
        let mut dlc_index_status = "disabled";
        if results
            .iter()
            .any(|entry| matches!(entry.category, "buildings" | "characters"))
        {
            let lookup = GameDataSpriteLookup::new(&state);
            dlc_index_status = lookup.dlc_status.state;
            for entry in &mut results {
                let entry_category = crate::game_browser::Category::parse(entry.category)
                    .unwrap_or(crate::game_browser::Category::All);
                entry.sprite_source = lookup.source(&state, entry_category, entry.id);
                entry.has_sprite = matches!(entry.sprite_source, "assets" | "mod" | "dlc");
            }
        }
        axum::Json(json!({
            "success": true,
            "category": category.as_str(),
            "total": total,
            "offset": offset,
            "limit": limit,
            "dlcIndexStatus": dlc_index_status,
            "results": results,
        }))
        .into_response()
    })
    .await
}

fn opt_i64(value: i64) -> Value {
    if value < 0 { Value::Null } else { json!(value) }
}

/// GET …/api/gamedata/detail?category=buildings&id=1
async fn gamedata_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GameDataQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) {
        return admin_unauthorized();
    }
    let (Some(category), Some(id)) = (
        crate::game_browser::Category::parse(query.category.as_deref().unwrap_or("")),
        query.id,
    ) else {
        return currency_error(StatusCode::BAD_REQUEST, "Invalid category or id");
    };
    use crate::game_browser::Category;
    let detail = match category {
        Category::Buildings => crate::game_names::building_name(id).map(|known| {
            let detail = crate::game_data::building_detail(id);
            json!({
                "category": "buildings", "id": id, "name": known.name,
                "internalName": known.internal_name, "deprecated": known.deprecated,
                "costMoney": detail.map(|d| opt_i64(d.cost_money)),
                "costDonuts": detail.map(|d| opt_i64(d.cost_donuts)),
                "sellMoneyPct": detail.map(|d| opt_i64(d.sell_money_pct)),
                "sellDonuts": detail.map(|d| opt_i64(d.sell_donuts)),
                "sellAllowed": detail.map(|d| d.sell_allowed),
                "unique": detail.map(|d| d.unique),
                "buildTimeSecs": detail.map(|d| opt_i64(d.build_time_secs)),
                "requiredLevel": detail.map(|d| opt_i64(d.required_level)),
                "source": detail.map(|d| d.source),
            })
        }),
        Category::Characters => crate::game_names::character_name(id).map(|known| {
            let detail = crate::game_data::character_detail(id);
            json!({
                "category": "characters", "id": id, "name": known.name,
                "internalName": known.internal_name, "deprecated": known.deprecated,
                "set": detail.map(|d| d.set),
                "unlockXp": detail.map(|d| opt_i64(d.unlock_xp)),
                "source": detail.map(|d| d.source),
            })
        }),
        Category::Jobs => crate::game_names::job_name(id).map(|known| {
            let detail = crate::game_data::job_detail(id);
            json!({
                "category": "jobs", "id": id, "name": known.name,
                "internalName": known.internal_name, "deprecated": known.deprecated,
                "timeSecs": detail.map(|d| opt_i64(d.time_secs)),
                "rewardMoney": detail.map(|d| opt_i64(d.reward_money)),
                "rewardXp": detail.map(|d| opt_i64(d.reward_xp)),
                "rewardDonuts": detail.map(|d| opt_i64(d.reward_donuts)),
                "character": detail.map(|d| d.character),
                "location": detail.map(|d| d.location),
                "source": detail.map(|d| d.source),
            })
        }),
        Category::Quests => crate::game_names::quest_name(id).map(|known| {
            let detail = crate::game_data::quest_detail(id);
            json!({
                "category": "quests", "id": id, "name": known.name,
                "internalName": known.internal_name, "deprecated": known.deprecated,
                "character": detail.map(|d| d.character),
                "tags": detail.map(|d| d.tags),
                "source": detail.map(|d| d.source),
            })
        }),
        Category::Currencies => crate::currency_names::currency_name(id).map(|known| {
            json!({
                "category": "currencies", "id": id, "name": known.name,
                "internalName": known.internal_name, "deprecated": known.deprecated,
                "textPoolId": known.text_pool_id,
                "maximum": known.maximum,
            })
        }),
        Category::All => None,
    };
    match detail {
        Some(mut detail) => {
            // Zdroj náhledu i pro detail (větší obrázek v UI);
            // kategorie bez náhledu DLC indexaci nespouští.
            if matches!(category, Category::Buildings | Category::Characters) {
                let lookup = GameDataSpriteLookup::new(&state);
                let source = lookup.source(&state, category, id);
                detail["spriteSource"] = json!(source);
                detail["hasSprite"] = json!(matches!(source, "assets" | "mod" | "dlc"));
                detail["dlcIndexStatus"] = json!(lookup.dlc_status.state);
            } else {
                detail["spriteSource"] = json!("none");
                detail["hasSprite"] = json!(false);
                detail["dlcIndexStatus"] = json!("disabled");
            }
            if category == Category::Buildings {
                detail["decoration"] = json!(
                    crate::sprite_names::sprite_name(id).is_some_and(|sprite| sprite.decoration)
                );
            }
            axum::Json(json!({"success": true, "detail": detail})).into_response()
        }
        None => currency_error(StatusCode::NOT_FOUND, "No such game data entry"),
    }
}

// --- Town viewer ---

/// Stav DLC indexu; při zapnutém DLC zdroji indexaci spustí
/// na pozadí (dashboard na ni nečeká). Základy názvů spritů
/// z dodaného katalogu se počítají jen při změně katalogu
/// (cache v `town_viewer_guard`), ne při každém požadavku.
/// Vítězné override zdroje zapnutých modů, které mohou nést
/// sprity (zip balíčky a obrázkové soubory). Vypnuté mody
/// vrací prázdný seznam, takže viewer bez modů funguje
/// přesně jako dřív.
fn mod_sprite_sources(state: &AppState) -> Vec<crate::town_viewer_dlc::ModSpriteSource> {
    state
        .mods
        .active_overrides()
        .into_iter()
        .filter(|over| crate::town_viewer_dlc::is_mod_sprite_source(&over.relative))
        .take(crate::town_viewer_dlc::MAX_MOD_SPRITE_SOURCES)
        .map(|over| crate::town_viewer_dlc::ModSpriteSource {
            relative: over.relative,
            path: over.path,
            folder: over.folder,
            priority: over.priority,
        })
        .collect()
}

fn dlc_index_status(
    state: &AppState,
    supplied: &crate::town_viewer::CatalogState,
) -> crate::town_viewer_dlc::DlcIndexStatus {
    if !state.config.town_viewer_dlc_enabled {
        return crate::town_viewer_dlc::DlcIndexStatus::disabled();
    }
    let extra = state
        .town_viewer_guard
        .catalog_stems(&supplied.version, supplied.catalog.as_deref());
    let mods = mod_sprite_sources(state);
    state.town_viewer_dlc.ensure_background(
        &state.config.dlc_directory,
        &state.config.town_viewer_cache_dir,
        &extra,
        &mods,
    )
}

/// Generování rozložení je přetížené (semafor vieweru);
/// handler vrátí 503 + `Retry-After`.
#[derive(Debug)]
pub(super) struct TownViewerBusy;

/// 503 odpověď při přetížení generování rozložení.
pub(super) fn town_viewer_busy_response() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, "2")],
        axum::Json(json!({
            "success": false,
            "error": "Town viewer is busy, try again shortly"
        })),
    )
        .into_response()
}

/// 429 odpověď rate limitu prohlížení měst.
pub(super) fn town_viewer_rate_limited_response(retry_after: std::time::Duration) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(
            header::RETRY_AFTER,
            retry_after.as_secs().max(1).to_string(),
        )],
        axum::Json(json!({
            "success": false,
            "error": "Too many town views, slow down"
        })),
    )
        .into_response()
}

/// Rozložení města hráče pro town viewer (admin i user
/// dashboard; oprávnění a rate limit řeší volající handler).
/// Volat jen z `spawn_blocking` (handlery to dělají přes
/// `blocking`), parsování města nikdy neběží na async
/// vláknech a nové generování navíc drží semafor guardu.
///
/// Pojistky pro aktivně hraná města: čte se jeden snímek
/// bajtů z town cache/disku (uložení města je atomické,
/// takže snímek je vždy celá stará, nebo celá nová verze),
/// rozložení se cachuje podle otisku bajtů + verze katalogu
/// a DLC indexu a odpověď nese čas a otisk snímku.
///
/// Priorita zdrojů spritů: 1) dodané sprity
/// v `town_viewer_assets_dir`, 2) přímé DLC
/// z `dlc_directory` (včetně syntetického katalogu, když
/// provozovatel katalog nedodal), 3) schematický režim.
pub(super) fn town_layout_json(
    state: &AppState,
    user: &UserRecord,
) -> Result<Value, TownViewerBusy> {
    use sha2::{Digest, Sha256};
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let supplied = state
        .town_viewer_assets
        .catalog(&state.config.town_viewer_assets_dir);
    let dlc_status = dlc_index_status(state, &supplied);
    let dlc_ready = if state.config.town_viewer_dlc_enabled {
        state.town_viewer_dlc.ready()
    } else {
        None
    };
    // Bez dodaného katalogu použijeme syntetický z DLC.
    let (catalog_state, catalog_version) = if supplied
        .catalog
        .as_ref()
        .is_some_and(|catalog| !catalog.is_empty())
    {
        let version = format!("supplied:{}", supplied.version);
        (supplied, version)
    } else if let Some((_, synthetic)) = &dlc_ready
        && !synthetic.is_empty()
    {
        let version = format!("synthetic:{}", supplied.version);
        (
            crate::town_viewer::CatalogState {
                catalog: Some(std::sync::Arc::clone(synthetic)),
                error: supplied.error.clone(),
                version: supplied.version.clone(),
            },
            version,
        )
    } else {
        let version = format!("none:{}", supplied.version);
        (supplied, version)
    };
    let dlc_version = match &dlc_ready {
        Some((index, _)) => format!("ready:{}", index.fingerprint),
        None => format!(
            "{}:{}:{}:{}",
            dlc_status.state,
            dlc_status.packages,
            dlc_status.entries,
            dlc_status.error.as_deref().unwrap_or_default()
        ),
    };

    // Snímek města: metadata před i po čtení; když se soubor
    // mezitím změnil (hráč právě uložil), čas snímku je čas
    // načtení a otisk pořád přesně odpovídá přečteným bajtům.
    let path = land_path(state, user);
    let metadata_before = path.as_ref().and_then(|path| std::fs::metadata(path).ok());
    let bytes = path
        .as_ref()
        .and_then(|path| state.town_cache.read(&mayhem_id, path).ok())
        .unwrap_or_default();
    let metadata_after = path.as_ref().and_then(|path| std::fs::metadata(path).ok());
    let snapshot_at_ms = match (&metadata_before, &metadata_after) {
        (Some(before), Some(after))
            if before.len() == after.len()
                && before.modified().ok() == after.modified().ok()
                && after.len() == bytes.len() as u64 =>
        {
            after
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .and_then(|duration| i64::try_from(duration.as_millis()).ok())
                .unwrap_or_else(now_ms)
        }
        _ => now_ms(),
    };
    let town_hash = format!("{:x}", Sha256::digest(&bytes));
    let snapshot_id = town_hash.chars().take(16).collect::<String>();
    let cache_key = crate::town_viewer_guard::LayoutCacheKey {
        mayhem_id: mayhem_id.clone(),
        town_hash,
        town_len: bytes.len(),
        catalog_version,
        dlc_version,
    };
    let (cached, cache_hit) = match state.town_viewer_guard.layout_get(&cache_key) {
        Some(cached) => (cached, true),
        None => {
            // Nové generování jen s permitem; cache zásahy
            // permit nepotřebují a přetížení vrací 503.
            let _permit = state
                .town_viewer_guard
                .try_acquire_layout()
                .ok_or(TownViewerBusy)?;
            // Mezitím mohl stejné město vygenerovat jiný divák.
            match state.town_viewer_guard.layout_get(&cache_key) {
                Some(cached) => (cached, true),
                None => {
                    let layout = crate::town_viewer::town_layout(&bytes, &catalog_state);
                    let estimated_bytes =
                        crate::town_viewer_guard::estimate_layout_bytes(&layout, bytes.len());
                    let cached = std::sync::Arc::new(crate::town_viewer_guard::CachedLayout {
                        layout,
                        snapshot_at_ms,
                        snapshot_id: snapshot_id.clone(),
                        estimated_bytes,
                    });
                    state
                        .town_viewer_guard
                        .layout_put(cache_key, std::sync::Arc::clone(&cached));
                    (cached, false)
                }
            }
        }
    };
    let mut layout = cached.layout.clone();
    // Čas snímku z aktuálního statu (stejný obsah uložený
    // znovu má novější mtime), otisk vždy z bajtů.
    layout.snapshot_at_ms = snapshot_at_ms;
    layout.snapshot_id = snapshot_id;
    layout.snapshot_bytes = bytes.len();
    layout.layout_cache = if cache_hit { "hit" } else { "miss" };
    layout.dlc_index_status = dlc_status.state;
    layout.dlc_packages = dlc_status.packages;
    layout.dlc_entries = dlc_status.entries;
    layout.dlc_error = dlc_status.error.clone();
    layout.mod_entries = dlc_status.mod_entries;
    layout.mod_sources = dlc_status.mod_sources;
    // Zdroj každého sprite: dodaný soubor > DLC > indexace >
    // schematický. Existence dodaných souborů se krátce
    // cachuje v guardu, ne statuje při každém požadavku.
    let mut sources = std::collections::HashSet::new();
    for sprite in layout.sprites.values_mut() {
        let supplied_file = sprite.paths.get("neutral").is_some_and(|path| {
            crate::town_viewer::safe_sprite_path(&state.config.town_viewer_assets_dir, path)
                .is_some_and(|full| state.town_viewer_guard.supplied_sprite_exists(&full))
        });
        sprite.source = if supplied_file {
            "assets"
        } else if let Some(label) = dlc_ready.as_ref().and_then(|(index, _)| {
            index
                .candidate_with_fallback(&sprite.sprite, false, false)
                .map(|(entry, _)| entry.source_label())
        }) {
            label
        } else if dlc_status.state == "indexing" {
            "dlc-indexing"
        } else {
            "schematic"
        };
        sources.insert(sprite.source);
    }
    let drawable_sources = ["assets", "mod", "dlc"]
        .iter()
        .filter(|source| sources.contains(**source))
        .count();
    layout.sprite_source = if drawable_sources > 1 {
        "mixed"
    } else if sources.contains("assets") {
        "assets"
    } else if sources.contains("mod") {
        "mod"
    } else if sources.contains("dlc") {
        "dlc"
    } else if sources.contains("dlc-indexing") {
        "dlc-indexing"
    } else {
        "schematic"
    };
    // Objekty se spritem počítáme jen ty, které sprite opravdu
    // dostanou (ne schematické).
    let drawable: std::collections::HashSet<u32> = layout
        .sprites
        .iter()
        .filter(|(_, sprite)| matches!(sprite.source, "assets" | "mod" | "dlc"))
        .map(|(type_id, _)| *type_id)
        .collect();
    layout.objects_with_sprite = layout
        .objects
        .iter()
        .filter(|object| drawable.contains(&object.type_id))
        .count();
    let mut value = serde_json::to_value(&layout).unwrap_or_default();
    value["success"] = json!(true);
    value["mayhemId"] = json!(mayhem_id);
    value["playerName"] = json!(user.user_name);
    value["assetsDir"] = json!(state.config.town_viewer_assets_dir.display().to_string());
    value["dlcDir"] = json!(state.config.dlc_directory.display().to_string());
    Ok(value)
}

/// Souhrn města pro výběr v town vieweru hráče: jméno,
/// úroveň a stav města. Žádné e-maily ani tokeny.
pub(super) fn town_viewer_summary(
    state: &AppState,
    mayhem_id: &str,
    user_name: Option<&str>,
    land_save_path: Option<&str>,
    is_self: bool,
) -> Value {
    let path = crate::mayhem_id::resolve_player_file(
        &state.config.data_directory,
        mayhem_id,
        "land",
        land_save_path,
    )
    .unwrap_or_default();
    // Stav a úroveň se cachují podle mtime+velikosti souboru:
    // seznam přátel pak při nezměněných městech nic nečte
    // ani nedekóduje, jen statuje soubory.
    let metadata = std::fs::metadata(&path).ok();
    let modified = metadata.as_ref().and_then(|meta| meta.modified().ok());
    let len = metadata.as_ref().map_or(0, std::fs::Metadata::len);
    let summary = match state
        .town_viewer_guard
        .summary_get(mayhem_id, &path, modified, len)
    {
        Some(summary) => summary,
        None => {
            let bytes = if len == 0 {
                Vec::new()
            } else {
                state
                    .town_cache
                    .read(mayhem_id, &path)
                    .map(|bytes| bytes.to_vec())
                    .unwrap_or_default()
            };
            let (status, level) = if bytes.is_empty() {
                ("missing", None)
            } else {
                match crate::proto::data::LandMessage::decode(&bytes[..]) {
                    Ok(land) => (
                        "exists",
                        land.user_data.as_ref().and_then(|user| user.level),
                    ),
                    Err(_) => ("corrupt", None),
                }
            };
            let summary = crate::town_viewer_guard::TownSummary { status, level };
            state
                .town_viewer_guard
                .summary_put(mayhem_id, &path, modified, len, summary.clone());
            summary
        }
    };
    json!({
        "mayhemId": mayhem_id,
        "username": user_name,
        "level": summary.level,
        "townStatus": summary.status,
        "isSelf": is_self,
    })
}

/// GET /dashboard/api/savefiles/town-layout?mayhemId=… –
/// rozložení města pro town viewer (admin i moderátor).
async fn savefiles_town_layout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<MayhemQuery>,
) -> Response {
    if !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(mayhem_id) = query.mayhem_id else {
        return currency_error(StatusCode::BAD_REQUEST, "No mayhemId given");
    };
    let actor = admin_actor(&state, &headers).actor;
    blocking(move || {
        if let Some(retry_after) = state.town_viewer_guard.check_rate(
            &format!("town-viewer-admin:{actor}"),
            crate::town_viewer_guard::ADMIN_VIEW_LIMIT_PER_MINUTE,
        ) {
            return town_viewer_rate_limited_response(retry_after);
        }
        let user = match state.db.user_by_mayhem_id(&mayhem_id) {
            Ok(Some(user)) => user,
            _ => return currency_error(StatusCode::NOT_FOUND, "No such player"),
        };
        match town_layout_json(&state, &user) {
            Ok(value) => axum::Json(value).into_response(),
            Err(TownViewerBusy) => town_viewer_busy_response(),
        }
    })
    .await
}

#[derive(Debug, Deserialize)]
struct SpriteQuery {
    path: Option<String>,
}

/// Rozparsuje cestu sprite `buildings/<sprite>/<Season>/<file>`
/// na (sprite, snow, flipped) pro hledání v DLC.
fn parse_sprite_request(relative: &str) -> Option<(String, bool, bool)> {
    let parts: Vec<&str> = relative.split('/').collect();
    if parts.len() != 4 || parts[0] != "buildings" {
        return None;
    }
    let sprite = parts[1].to_ascii_lowercase();
    if sprite.is_empty()
        || !sprite
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        || sprite.contains("..")
    {
        return None;
    }
    let snow = parts[2].eq_ignore_ascii_case("snow");
    let file_stem = parts[3].rsplit_once('.').map_or(parts[3], |(stem, _)| stem);
    let flipped = file_stem.eq_ignore_ascii_case("flipped");
    Some((sprite, snow, flipped))
}

/// Odpověď s obrázkem sprite: ETag/304, soukromá cache
/// prohlížeče na den a zdroj v hlavičkách (town viewer
/// i prohlížeč herních dat sdílí pipeline).
fn sprite_image_response(
    bytes: Vec<u8>,
    content_type: String,
    etag: String,
    source: &str,
    if_none_match: Option<&str>,
) -> Response {
    // Stejné slabé porovnání jako statické assety/DLC
    // (`W/`, seznam i `*`) a 304 nese i Cache-Control,
    // jinak si prohlížeč platnost uložené kopie neobnoví.
    if if_none_match.is_some_and(|value| crate::routes::dlc::etag_matches(value, &etag)) {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::ETAG, etag),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
            (
                axum::http::HeaderName::from_static("x-town-viewer-source"),
                source.to_owned(),
            ),
            (
                axum::http::HeaderName::from_static("x-gamedata-sprite-source"),
                source.to_owned(),
            ),
        ],
        bytes,
    )
        .into_response()
}

/// Dodaný sprite soubor, pokud existuje. `None` = soubor
/// chybí a volající zkusí DLC; existenci si guard pamatuje
/// pro layout/vyhledávání bez opakovaného statu.
fn supplied_sprite_response(
    state: &AppState,
    path: &Path,
    if_none_match: Option<&str>,
) -> Option<Response> {
    let metadata = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    state.town_viewer_guard.remember_supplied_sprite(path, true);
    if metadata.len() > crate::town_viewer::MAX_SPRITE_BYTES {
        return Some(currency_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Sprite too large",
        ));
    }
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_secs());
    let etag = format!("\"{}-{}\"", metadata.len(), modified);
    Some(match std::fs::read(path) {
        Ok(bytes) => sprite_image_response(
            bytes,
            crate::town_viewer::sprite_content_type(path).to_owned(),
            etag,
            "assets",
            if_none_match,
        ),
        Err(_) => currency_error(StatusCode::NOT_FOUND, "Sprite not found"),
    })
}

/// Sprite z DLC nebo zapnutého modu: převod na PNG
/// s diskovou cache mimo `dlc/` (viz
/// `town_viewer_dlc::convert_entry`), rastrový sprite modu
/// beze změny. Zdroj nese hlavička odpovědi.
fn dlc_sprite_response(
    state: &AppState,
    index: &crate::town_viewer_dlc::DlcIndex,
    entry: &crate::town_viewer_dlc::DlcEntry,
    flip: bool,
    if_none_match: Option<&str>,
) -> Response {
    match crate::town_viewer_dlc::convert_entry(
        &state.config.dlc_directory,
        &state.config.town_viewer_cache_dir,
        index,
        entry,
        flip,
    ) {
        Ok(converted) => sprite_image_response(
            converted.bytes,
            converted.content_type.to_owned(),
            converted.etag,
            match (converted.source, converted.cache_hit) {
                ("mod", true) => "mod-cache",
                ("mod", false) => "mod",
                (_, true) => "dlc-cache",
                _ => "dlc",
            },
            if_none_match,
        ),
        Err(message) => currency_error(StatusCode::NOT_FOUND, &message),
    }
}

/// 503, dokud běží indexace DLC na pozadí; klient to
/// zkusí znovu (UI mezitím ukazuje „indexuje se“).
fn dlc_index_not_ready_response(status: &crate::town_viewer_dlc::DlcIndexStatus) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "success": false,
            "error": "DLC sprite index is not ready yet",
            "spriteSource": "dlc-indexing",
            "dlcIndexStatus": status.state,
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::RETRY_AFTER,
        axum::http::HeaderValue::from_static("5"),
    );
    response
}

/// GET …/api/town-viewer/sprite?path=buildings/…/Neutral.webp
/// Sprite obrázek (admin/moderátor i přihlášený hráč).
/// Priorita: dodaný soubor v `town_viewer_assets_dir`, jinak
/// převod přímo z DLC balíčku na PNG s diskovou cache.
/// Cesta se validuje proti traversal, odpověď nese ETag,
/// cache hlavičky a `x-town-viewer-source`.
async fn town_viewer_sprite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SpriteQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) && !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(relative) = query.path else {
        return currency_error(StatusCode::BAD_REQUEST, "Missing path");
    };
    let Some(path) =
        crate::town_viewer::safe_sprite_path(&state.config.town_viewer_assets_dir, &relative)
    else {
        return currency_error(StatusCode::BAD_REQUEST, "Invalid sprite path");
    };
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    blocking(move || {
        // 1) Dodaný sprite soubor.
        if let Some(response) = supplied_sprite_response(&state, &path, if_none_match.as_deref()) {
            return response;
        }
        // 2) Přímo z DLC.
        state
            .town_viewer_guard
            .remember_supplied_sprite(&path, false);
        if !state.config.town_viewer_dlc_enabled {
            return currency_error(StatusCode::NOT_FOUND, "Sprite not found");
        }
        let Some((sprite, snow, flipped)) = parse_sprite_request(&relative) else {
            return currency_error(StatusCode::NOT_FOUND, "Sprite not found");
        };
        let supplied = state
            .town_viewer_assets
            .catalog(&state.config.town_viewer_assets_dir);
        let status = dlc_index_status(&state, &supplied);
        let Some((index, _)) = state.town_viewer_dlc.ready() else {
            return dlc_index_not_ready_response(&status);
        };
        let Some((entry, flip)) = index.candidate_with_fallback(&sprite, snow, flipped) else {
            return currency_error(StatusCode::NOT_FOUND, "Sprite not found in DLC");
        };
        dlc_sprite_response(&state, &index, entry, flip, if_none_match.as_deref())
    })
    .await
}

// --- Sprite katalog a atlas (dávka 7) ---

#[derive(Debug, Deserialize)]
struct SpriteCatalogQuery {
    category: Option<String>,
    q: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
    sprites: Option<String>,
    snow: Option<String>,
    flipped: Option<String>,
    page: Option<usize>,
}

/// Klíč rate limitu katalogu/atlasu: admin aktér, jinak
/// mayhemId přihlášeného hráče (nikdy token samotný).
fn sprite_catalog_actor(state: &AppState, headers: &HeaderMap) -> String {
    if is_admin(state, headers) {
        return format!("admin:{}", admin_actor(state, headers).actor);
    }
    let mayhem = cookie_value(headers, "userToken")
        .and_then(|token| state.db.user_by_access_token(&token).ok().flatten())
        .and_then(|user| user.mayhem_id)
        .unwrap_or_else(|| "player".to_owned());
    format!("player:{mayhem}")
}

fn sprite_catalog_rate_limited(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    let actor = sprite_catalog_actor(state, headers);
    state
        .town_viewer_guard
        .check_rate(
            &format!("sprite-catalog:{actor}"),
            crate::town_viewer_guard::ADMIN_VIEW_LIMIT_PER_MINUTE,
        )
        .map(town_viewer_rate_limited_response)
}

/// Celý sprite katalog s cache podle otisku indexu
/// (DLC + mody) a verze dodaného katalogu; stavba běží
/// v blocking vlákně volajícího.
fn sprite_catalog_cached(
    state: &AppState,
) -> (
    std::sync::Arc<Vec<crate::sprite_catalog::CatalogEntry>>,
    crate::town_viewer_dlc::DlcIndexStatus,
) {
    use std::sync::{Mutex, OnceLock};
    type CatalogCache = Mutex<
        Option<(
            String,
            std::sync::Arc<Vec<crate::sprite_catalog::CatalogEntry>>,
        )>,
    >;
    static CACHE: OnceLock<CatalogCache> = OnceLock::new();
    let supplied = state
        .town_viewer_assets
        .catalog(&state.config.town_viewer_assets_dir);
    let status = dlc_index_status(state, &supplied);
    let ready = if state.config.town_viewer_dlc_enabled {
        state.town_viewer_dlc.ready()
    } else {
        None
    };
    let key = format!(
        "{}:{}:{}",
        supplied.version,
        status.state,
        ready
            .as_ref()
            .map(|(index, _)| index.fingerprint.clone())
            .unwrap_or_default()
    );
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((cached_key, entries)) = guard.as_ref()
        && *cached_key == key
    {
        return (std::sync::Arc::clone(entries), status);
    }
    // Rozměry `.bcell` kandidátů (postavy) se doplní
    // z prvního rámce kompozice; katalog se cachuje
    // podle otisku indexu, takže se DLC čte jen při
    // stavbě katalogu, ne při každém dotazu.
    let dlc_directory = state.config.dlc_directory.clone();
    let index_ref = ready.as_ref().map(|(index, _)| index.as_ref());
    let entries = std::sync::Arc::new(crate::sprite_catalog::build_catalog_with_dimensions(
        index_ref,
        supplied.catalog.as_deref(),
        status.state == "indexing",
        &|entry| {
            index_ref.and_then(|index| {
                crate::town_viewer_dlc::entry_dimensions(&dlc_directory, index, entry)
            })
        },
    ));
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((key, std::sync::Arc::clone(&entries)));
    }
    (entries, status)
}

/// GET …/api/town-viewer/catalog?category=&q=&offset=&limit=
/// Sprite katalog budov/dekorací/postav/skinů ze slovníků,
/// DLC indexu a zapnutých modů (admin/moderátor i hráč,
/// stejná práva jako sprite endpoint). Jen čtení.
async fn town_viewer_catalog(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SpriteCatalogQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) && !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let Some(category) =
        crate::sprite_catalog::CatalogCategory::parse(query.category.as_deref().unwrap_or("all"))
    else {
        return currency_error(StatusCode::BAD_REQUEST, "Invalid category");
    };
    if let Some(response) = sprite_catalog_rate_limited(&state, &headers) {
        return response;
    }
    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let text = query.q.unwrap_or_default();
    blocking(move || {
        let (entries, status) = sprite_catalog_cached(&state);
        let summary = crate::sprite_catalog::summarize(&entries);
        let (mut page, total) =
            crate::sprite_catalog::search_catalog(&entries, category, &text, offset, limit);
        // Dodaný katalog bez souboru obrázku není "assets":
        // existenci ověříme jen pro zobrazenou stránku.
        for entry in &mut page {
            if entry.source == "assets" {
                let relative = format!("buildings/{}/Neutral/Neutral.webp", entry.sprite);
                let exists = crate::town_viewer::safe_sprite_path(
                    &state.config.town_viewer_assets_dir,
                    &relative,
                )
                .is_some_and(|full| state.town_viewer_guard.supplied_sprite_exists(&full));
                if !exists {
                    entry.source = if status.state == "indexing" {
                        "dlc-indexing"
                    } else {
                        "schematic"
                    };
                    entry.has_sprite = false;
                }
            }
        }
        axum::Json(json!({
            "success": true,
            "category": category.as_str(),
            "total": total,
            "offset": offset,
            "limit": limit,
            "dlcIndexStatus": status.state,
            "dlcPackages": status.packages,
            "dlcEntries": status.entries,
            "modEntries": status.mod_entries,
            "modSources": status.mod_sources,
            "summary": summary,
            "results": page,
        }))
        .into_response()
    })
    .await
}

/// Sestaví atlas vybraných spritů z indexu (DLC + mody)
/// a uloží stránky i manifest do cache mimo `dlc/`.
/// Vrací (manifest JSON, etag, stránky PNG).
fn build_sprite_atlas(
    state: &AppState,
    sprites: &[String],
    snow: bool,
    flipped: bool,
) -> Result<(Value, String, Vec<Vec<u8>>), Response> {
    let supplied = state
        .town_viewer_assets
        .catalog(&state.config.town_viewer_assets_dir);
    let status = dlc_index_status(state, &supplied);
    if !state.config.town_viewer_dlc_enabled {
        return Err(currency_error(
            StatusCode::NOT_FOUND,
            "Sprite atlas needs the DLC sprite source",
        ));
    }
    let Some((index, _)) = state.town_viewer_dlc.ready() else {
        return Err(dlc_index_not_ready_response(&status));
    };
    let key = crate::sprite_catalog::atlas_key(sprites, snow, flipped, &index.fingerprint);
    let etag = format!("\"atlas-{key}\"");
    let atlas_dir = state.config.town_viewer_cache_dir.join("atlas");
    let manifest_path = atlas_dir.join(format!("{key}.json"));
    if let Ok(bytes) = std::fs::read(&manifest_path)
        && let Ok(manifest) = serde_json::from_slice::<Value>(&bytes)
    {
        let page_count = manifest["pages"].as_u64().unwrap_or(0) as usize;
        let mut pages = Vec::new();
        let mut complete = page_count <= crate::sprite_catalog::MAX_ATLAS_PAGES;
        for page in 0..page_count {
            match std::fs::read(atlas_dir.join(format!("{key}-{page}.png"))) {
                Ok(png) if png.starts_with(b"\x89PNG") => pages.push(png),
                _ => {
                    complete = false;
                    break;
                }
            }
        }
        if complete {
            return Ok((manifest, etag, pages));
        }
    }
    let mut decoded = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for sprite in sprites {
        let Some((entry, flip)) = index.candidate_with_fallback(sprite, snow, flipped) else {
            missing.push(sprite.clone());
            continue;
        };
        match crate::town_viewer_dlc::decode_entry(&state.config.dlc_directory, &index, entry) {
            Ok(image) => {
                let image = if flip {
                    image.flipped_horizontally()
                } else {
                    image
                };
                decoded.push((sprite.clone(), entry.source_label(), image));
            }
            // Rastrový sprite modu se do atlasu nedekóduje;
            // chybí v atlasu, jednotlivě jde stáhnout dál.
            Err(_) => missing.push(sprite.clone()),
        }
    }
    let mut atlas = crate::sprite_catalog::pack_atlas(decoded);
    atlas.missing.extend(missing);
    let manifest = json!({
        "success": true,
        "etag": etag,
        "pages": atlas.pages.len(),
        "pageWidth": crate::sprite_catalog::MAX_ATLAS_PAGE,
        "rects": atlas.rects,
        "missing": atlas.missing,
        "dlcIndexStatus": status.state,
        "modEntries": status.mod_entries,
    });
    if std::fs::create_dir_all(&atlas_dir).is_ok() {
        for (page, png) in atlas.pages.iter().enumerate() {
            let tmp = atlas_dir.join(format!("{key}-{page}.png.tmp-{}", std::process::id()));
            if std::fs::write(&tmp, png).is_ok() {
                let _ = std::fs::rename(&tmp, atlas_dir.join(format!("{key}-{page}.png")));
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&manifest) {
            let tmp = atlas_dir.join(format!("{key}.json.tmp-{}", std::process::id()));
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &manifest_path);
            }
        }
    }
    Ok((manifest, etag, atlas.pages))
}

fn parse_atlas_query(query: &SpriteCatalogQuery) -> Result<(Vec<String>, bool, bool), Response> {
    let Some(raw) = query.sprites.as_deref() else {
        return Err(currency_error(
            StatusCode::BAD_REQUEST,
            "Missing sprites parameter",
        ));
    };
    let Some(sprites) = crate::sprite_catalog::parse_atlas_sprites(raw) else {
        return Err(currency_error(
            StatusCode::BAD_REQUEST,
            "Invalid sprites parameter",
        ));
    };
    let flag = |value: &Option<String>| matches!(value.as_deref(), Some("1" | "true" | "yes"));
    Ok((sprites, flag(&query.snow), flag(&query.flipped)))
}

/// GET …/api/town-viewer/atlas?sprites=a,b,c&snow=0&flipped=0
/// Manifest sprite atlasu (obdélníky, stránky, chybějící
/// sprity) s ETag/304; stránky se stahují z atlas/page.
async fn town_viewer_atlas(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SpriteCatalogQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) && !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let (sprites, snow, flipped) = match parse_atlas_query(&query) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(response) = sprite_catalog_rate_limited(&state, &headers) {
        return response;
    }
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    blocking(
        move || match build_sprite_atlas(&state, &sprites, snow, flipped) {
            Ok((manifest, etag, _pages)) => {
                if if_none_match
                    .as_deref()
                    .is_some_and(|value| crate::routes::dlc::etag_matches(value, &etag))
                {
                    return (
                        StatusCode::NOT_MODIFIED,
                        [
                            (header::ETAG, etag),
                            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
                        ],
                    )
                        .into_response();
                }
                (
                    StatusCode::OK,
                    [
                        (header::ETAG, etag),
                        (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
                    ],
                    axum::Json(manifest),
                )
                    .into_response()
            }
            Err(response) => response,
        },
    )
    .await
}

/// GET …/api/town-viewer/atlas/page?sprites=a,b,c&page=0
/// Jedna PNG stránka atlasu s ETag/304 a diskovou cache
/// mimo `dlc/`.
async fn town_viewer_atlas_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<SpriteCatalogQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) && !can_access_towns(&state, &headers) {
        return admin_unauthorized();
    }
    let (sprites, snow, flipped) = match parse_atlas_query(&query) {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(response) = sprite_catalog_rate_limited(&state, &headers) {
        return response;
    }
    let page = query.page.unwrap_or(0);
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    blocking(
        move || match build_sprite_atlas(&state, &sprites, snow, flipped) {
            Ok((_manifest, etag, pages)) => {
                let Some(png) = pages.get(page) else {
                    return currency_error(StatusCode::NOT_FOUND, "Atlas page not found");
                };
                let page_etag = format!("\"{}-{page}\"", etag.trim_matches('"'));
                sprite_image_response(
                    png.clone(),
                    "image/png".to_owned(),
                    page_etag,
                    "atlas",
                    if_none_match.as_deref(),
                )
            }
            Err(response) => response,
        },
    )
    .await
}

/// GET …/api/gamedata/sprite?category=buildings&id=1
/// Náhled budovy/dekorace/postavy pro prohlížeč herních dat
/// (admin/moderátor i přihlášený hráč, stejná práva jako
/// vyhledávání; těžký endpoint má rate limit v guardu).
/// Priorita jako town viewer: dodaný sprite, přímé DLC,
/// jinak 404 se `spriteSource: "schematic"` – UI ukáže
/// zástupný text, stránka nespadne. Žádný zápis do `dlc/`.
async fn gamedata_sprite(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GameDataQuery>,
) -> Response {
    if !can_read_game_data(&state, &headers) {
        return admin_unauthorized();
    }
    let (Some(category), Some(id)) = (
        crate::game_browser::Category::parse(query.category.as_deref().unwrap_or("")),
        query.id,
    ) else {
        return currency_error(StatusCode::BAD_REQUEST, "Invalid category or id");
    };
    if !matches!(
        category,
        crate::game_browser::Category::Buildings | crate::game_browser::Category::Characters
    ) {
        return currency_error(
            StatusCode::BAD_REQUEST,
            "Sprite preview is only available for buildings and characters",
        );
    }
    let if_none_match = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    blocking(move || {
        let lookup = GameDataSpriteLookup::new(&state);
        let Some(sprite) = lookup.sprite_ref(category, id) else {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({
                    "success": false,
                    "error": "No such game data entry",
                    "spriteSource": "schematic",
                })),
            )
                .into_response();
        };
        // 1) Dodaný sprite soubor.
        if let Some(path) = lookup.supplied_path(&state, &sprite) {
            if let Some(response) =
                supplied_sprite_response(&state, &path, if_none_match.as_deref())
            {
                return response;
            }
            state
                .town_viewer_guard
                .remember_supplied_sprite(&path, false);
        }
        // 2) Přímo z DLC.
        if !state.config.town_viewer_dlc_enabled {
            return sprite_missing_response(&lookup);
        }
        if lookup.dlc_ready.is_none() {
            return if lookup.dlc_status.state == "indexing" {
                dlc_index_not_ready_response(&lookup.dlc_status)
            } else {
                sprite_missing_response(&lookup)
            };
        }
        let Some((entry, flip)) = lookup.dlc_candidate(category, &sprite) else {
            return sprite_missing_response(&lookup);
        };
        let (index, _) = lookup.dlc_ready.as_ref().expect("index je ready");
        dlc_sprite_response(&state, index, entry, flip, if_none_match.as_deref())
    })
    .await
}

/// 404 pro chybějící sprite/DLC: UI podle `spriteSource`
/// ukáže zástupný text místo rozbitého obrázku.
fn sprite_missing_response(lookup: &GameDataSpriteLookup) -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({
            "success": false,
            "error": "Sprite not available (missing DLC or sprite)",
            "spriteSource": "schematic",
            "dlcIndexStatus": lookup.dlc_status.state,
        })),
    )
        .into_response()
}

/// GET /dashboard/api/dlc/check – úplnost DLC složky proti
/// manifestu (jen admin/moderátor, jen čtení, běží v blocking).
async fn dlc_check(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !is_admin(&state, &headers) {
        return admin_unauthorized();
    }
    blocking(move || {
        let report = crate::dlc_check::check_dlc_directory(&state.config.dlc_directory);
        axum::Json(json!({"success": true, "report": report})).into_response()
    })
    .await
}

/// POST /dashboard/api/import – import z jiného serveru
/// (viz [`crate::importer`]). Jen plný admin; tělo:
/// `{"source": "<cesta>", "dryRun": true, "overwrite": false}`.
/// Bez `dryRun: false` + `confirm: true` jen náhled. Těžký
/// endpoint má vlastní rate limit na aktéra.
async fn import_run(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    // Rate limit: max 10 běhů (náhled i import) za 10 minut
    // na aktéra – náhled čte a validuje všechna města zdroje.
    {
        use std::sync::{Mutex, OnceLock};
        static LIMITER: OnceLock<Mutex<crate::rate_limit::SlidingWindowLimiter>> = OnceLock::new();
        let limiter = LIMITER.get_or_init(|| Mutex::new(Default::default()));
        if let Ok(mut guard) = limiter.lock()
            && let Some(retry_after) =
                guard.check(&actor.actor, 10, std::time::Duration::from_secs(600))
        {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().to_string())],
                axum::Json(json!({"success": false,
                    "error": "Příliš mnoho importů/náhledů, zkus to později."})),
            )
                .into_response();
        }
    }
    let body = json_body(&body);
    let Some(source) = str_field(&body, "source") else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"success": false, "error": "Missing source"})),
        )
            .into_response();
    };
    let overwrite = body
        .get("overwrite")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Skutečný import jen s výslovným potvrzením; jinak náhled.
    let dry_run = !(body.get("dryRun").and_then(Value::as_bool) == Some(false)
        && body.get("confirm").and_then(Value::as_bool) == Some(true));
    blocking(move || {
        match crate::importer::run_import(
            &state.db,
            &state.config.data_directory,
            Some(&state.backups),
            Path::new(&source),
            crate::importer::ImportOptions { overwrite },
            dry_run,
            &actor.actor,
            actor.role_str(),
        ) {
            Ok(report) => axum::Json(json!({
                "success": report.errors.is_empty(),
                "report": report,
            }))
            .into_response(),
            Err(err) => (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"success": false, "error": err.to_string()})),
            )
                .into_response(),
        }
    })
    .await
}

/// Snapshot modů doplněný o stav loop breakeru a poslední
/// skutečná stažení override souborů z diagnostiky:
/// aktivní override znamená jen nabídnuto serverem, ne
/// staženo ani zobrazeno klientem.
fn mods_snapshot(state: &AppState) -> crate::mods::ModsSnapshot {
    let mut snapshot = state.mods.snapshot();
    snapshot.last_downloads = state.diagnostics.override_download_snapshot();
    snapshot.loop_breaker = snapshot
        .last_downloads
        .iter()
        .filter(|row| row.loop_active)
        .cloned()
        .collect();
    snapshot
}

/// GET /dashboard/api/mods – seznam modů, stav, priority,
/// konflikty a co přepisují. Jen plný admin jako konfigurace
/// (mody mění, co server servíruje klientovi); moderátor 403.
async fn mods_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    axum::Json(json!({"success": true, "data": mods_snapshot(&state)})).into_response()
}

/// POST /dashboard/api/mods/reload – obnoví index modů
/// z disku bez restartu (nové/změněné mody). Jen plný admin.
async fn mods_reload(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let mut snapshot = state.mods.reload();
        snapshot.last_downloads = state.diagnostics.override_download_snapshot();
        snapshot.loop_breaker = snapshot
            .last_downloads
            .iter()
            .filter(|row| row.loop_active)
            .cloned()
            .collect();
        audit(
            &state,
            &actor,
            "mods_reload",
            &format!(
                "mods={} conflicts={}",
                snapshot.mods.len(),
                snapshot.conflicts.len()
            ),
        );
        axum::Json(json!({"success": true, "data": snapshot})).into_response()
    })
    .await
}

/// POST /dashboard/api/mods/toggle – zapne/vypne jeden mod
/// (`{"folder": "...", "enabled": bool}`); hodnota se uloží
/// do `mod.toml` modu a platí hned. Jen plný admin, audit.
async fn mods_toggle(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = json_body(&body);
    let (Some(folder), Some(enabled)) = (
        body.get("folder")
            .and_then(Value::as_str)
            .map(str::to_owned),
        body.get("enabled").and_then(Value::as_bool),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"success": false, "error": "Missing folder/enabled"})),
        )
            .into_response();
    };
    blocking(move || match state.mods.set_mod_enabled(&folder, enabled) {
        Ok(mut snapshot) => {
            snapshot.last_downloads = state.diagnostics.override_download_snapshot();
            snapshot.loop_breaker = snapshot
                .last_downloads
                .iter()
                .filter(|row| row.loop_active)
                .cloned()
                .collect();
            audit(
                &state,
                &actor,
                "mod_toggle",
                &format!("folder={folder} enabled={enabled}"),
            );
            axum::Json(json!({"success": true, "data": snapshot})).into_response()
        }
        Err(error) => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"success": false, "error": error})),
        )
            .into_response(),
    })
    .await
}

/// POST /dashboard/api/mods/enabled – celkové zapnutí modů
/// (`{"enabled": bool}`): uloží `mods_enabled` do config
/// souboru (ostatní hodnoty ze souboru, tajemství z env se
/// na disk nezapisují) a platí hned bez restartu. Jen plný
/// admin, audit. Env `GSR_MODS_ENABLED` po restartu dál
/// přebíjí config soubor jako u ostatních voleb.
async fn mods_set_enabled(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(enabled) = json_body(&body).get("enabled").and_then(Value::as_bool) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"success": false, "error": "Missing enabled"})),
        )
            .into_response();
    };
    blocking(move || {
        let mut config = std::fs::read_to_string(&*state.config_path)
            .ok()
            .and_then(|text| toml::from_str::<Config>(&text).ok())
            .unwrap_or_else(|| (*state.config).clone());
        config.mods_enabled = enabled;
        match config.save(&state.config_path) {
            Ok(()) => {
                state.mods.set_enabled(enabled);
                audit(
                    &state,
                    &actor,
                    "mods_enabled",
                    &format!("enabled={enabled}"),
                );
                axum::Json(json!({"success": true, "data": mods_snapshot(&state)})).into_response()
            }
            Err(err) => {
                tracing::error!(%err, "uložení mods_enabled selhalo");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"success": false, "error": "Internal error"})),
                )
                    .into_response()
            }
        }
    })
    .await
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/players/current", get(players_current))
        .route("/players/count", get(players_count))
        .route("/players/statistics", get(players_statistics))
        .route("/general/statistics", get(general_statistics))
        .route("/queue-stats", get(queue_stats))
        .route("/general/start", post(general_start))
        .route("/general/stop", post(general_stop))
        .route("/event/set", post(event_set))
        .route("/event/get", get(event_get))
        .route("/event/presets", get(event_presets))
        .route("/gamedata/search", get(gamedata_search))
        .route("/gamedata/detail", get(gamedata_detail))
        .route("/gamedata/sprite", get(gamedata_sprite))
        .route("/dlc/check", get(dlc_check))
        .route("/mods", get(mods_list))
        .route("/mods/reload", post(mods_reload))
        .route("/mods/toggle", post(mods_toggle))
        .route("/mods/enabled", post(mods_set_enabled))
        .route(
            "/event/schedules",
            get(event_schedules_list).post(event_schedules_create),
        )
        .route("/event/schedules/delete", post(event_schedules_delete))
        .route("/event/schedules/toggle", post(event_schedules_toggle))
        .route("/stats", get(stats_daily))
        .route("/users/get", post(users_get))
        .route("/users/update", post(users_update))
        .route("/users/delete", post(users_delete))
        .route("/users/ban", post(users_ban))
        .route("/users/rotate-token", post(users_rotate_token))
        .route("/users/device-sessions", get(users_device_sessions))
        .route("/users/logout-others", post(users_logout_others))
        .route("/users/whitelist", post(users_whitelist))
        .route(
            "/users/moderation",
            get(users_moderation_list).post(users_moderation),
        )
        .route("/users/repair", post(users_repair))
        .route(
            "/avatars/moderation",
            get(avatars_moderation_list).post(avatars_moderation),
        )
        .route("/avatars/pending", get(avatars_pending_image))
        .route("/bulk/donuts", post(bulk_donuts))
        .route("/bulk/reset-timers", post(bulk_reset_timers))
        .route("/logins", get(logins_list))
        .route("/savefiles/setDonuts", post(savefiles_set_donuts))
        .route("/savefiles/currencies", get(savefiles_currencies))
        .route(
            "/savefiles/currencies/update",
            post(savefiles_currencies_update),
        )
        .route("/savefiles/town-editor", get(savefiles_town_editor))
        .route(
            "/savefiles/town-editor/update",
            post(savefiles_town_editor_update),
        )
        .route("/savefiles/get", post(savefiles_get))
        .route("/savefiles/upload", post(savefiles_upload))
        .route("/savefiles/export", get(savefiles_export))
        .route("/savefiles/delete", post(savefiles_delete))
        .route("/savefiles/town-analysis", get(savefiles_town_analysis))
        .route("/savefiles/town-layout", get(savefiles_town_layout))
        .route("/savefiles/town-history", get(savefiles_town_history))
        .route(
            "/savefiles/town-history/restore",
            post(savefiles_town_history_restore),
        )
        .route("/savefiles/town-safety", get(savefiles_town_safety))
        .route(
            "/savefiles/town-quarantine/restore",
            post(savefiles_town_quarantine_restore),
        )
        .route(
            "/savefiles/town-quarantine/delete",
            post(savefiles_town_quarantine_delete),
        )
        .route(
            "/savefiles/town-pending/approve",
            post(savefiles_town_pending_approve),
        )
        .route(
            "/savefiles/town-pending/reject",
            post(savefiles_town_pending_reject),
        )
        .route(
            "/savefiles/town-history/protect",
            post(savefiles_town_history_protect),
        )
        .route("/town-viewer/sprite", get(town_viewer_sprite))
        .route("/town-viewer/catalog", get(town_viewer_catalog))
        .route("/town-viewer/atlas", get(town_viewer_atlas))
        .route("/town-viewer/atlas/page", get(town_viewer_atlas_page))
        .route("/logs", get(logs_get))
        .route("/logs/stream", get(logs_stream))
        .route("/console/stream", get(console_stream))
        .route("/logs/clear", post(logs_clear))
        .route("/config/get", get(config_get))
        .route("/config/update", post(config_update))
        .route("/config/restart", post(config_restart))
        .route("/tsto/handshake", post(tsto_handshake))
        .route("/update/status", get(update_status))
        .route("/update/check", post(update_check))
        .route("/update/apply", post(update_apply))
        .route("/friends/debug/all-users", get(friends_debug_all_users))
        .route("/friends/search", post(friends_search))
        .route("/friends/send-request", post(friends_send_request))
        .route("/friends/accept-request", post(friends_accept_request))
        .route("/friends/reject-request", post(friends_reject_request))
        .route("/friends/list", get(friends_list))
        .route("/friends/pending-sent", get(friends_pending_sent))
        .route("/friends/pending-received", get(friends_pending_received))
        .route("/friends/remove", post(friends_remove))
        .route("/backups/list", get(backups_list))
        .route("/backups/create", post(backups_create))
        .route("/backups/delete", post(backups_delete))
        .route("/backups/restore", post(backups_restore))
        .route("/backups/protect", post(backups_protect))
        .route("/import", post(import_run))
        .layer(axum::extract::DefaultBodyLimit::max(52_428_800))
}
