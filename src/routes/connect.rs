//! Moduly 17 + 18 · Přihlášení (connect) a probe.
//!
//! Náhrada za `src/routes/authRoutes/connect/connect.controller.js`,
//! `tokenGen.js` a `probe/probe.controller.js`. Mountování jako
//! originál: `/connect/auth`, `/connect/token`, `/connect/tokeninfo`
//! a `/probe`.
//!
//! Tokeny nejsou JWT: access token/code je
//! `base64url(prefix + 16 náhodných bajtů + userId)`. JWT (HS256)
//! je jen `id_token` v odpovědi token endpointu, claims 1:1 podle
//! originálu včetně obří expirace. Podpisový klíč je v konfiguraci
//! (`jwt_secret`), výchozí hodnota je veřejný klíč originálu.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use axum::Router;
use axum::extract::{ConnectInfo, Extension, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use rand::RngExt;
use serde::Serialize;
use serde_json::{Value, json};

use super::common::{blocking, internal_error, now_secs};
use crate::app::AppState;
use crate::db::UserRecord;

/// Expirace tokenů v sekundách jako originál (~11,7 roku).
const TOKEN_EXPIRES_IN: i64 = 368_435_455;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/probe", get(probe))
        .route("/probe/", get(probe))
        .route("/connect/auth", get(auth))
        .route("/connect/auth/", get(auth))
        .route("/connect/token", post(token))
        .route("/connect/token/", post(token))
        .route("/connect/tokeninfo", get(tokeninfo))
        .route("/connect/tokeninfo/", get(tokeninfo))
}

/// GET /probe – prázdná odpověď, jak klient očekává.
async fn probe() -> Response {
    (StatusCode::OK, "").into_response()
}

fn message(status: StatusCode, text: &str) -> Response {
    (status, axum::Json(json!({ "message": text }))).into_response()
}

/// `generateToken` z tokenGen.js: prefix + 16 B náhody + userId,
/// celé base64url bez paddingu.
pub fn generate_token(prefix: &str, user_id: i64) -> String {
    let random: [u8; 16] = rand::rng().random();
    let mut buffer = Vec::with_capacity(prefix.len() + 16 + 20);
    buffer.extend_from_slice(prefix.as_bytes());
    buffer.extend_from_slice(&random);
    buffer.extend_from_slice(user_id.to_string().as_bytes());
    URL_SAFE_NO_PAD.encode(buffer)
}

/// Dekóduje první část `sig` (base64 JSON hlavička) jako originál.
/// JS `Buffer.from(x, "base64")` toleruje i base64url a chybějící
/// padding, proto zkoušíme obě varianty.
fn parse_sig(sig: &str) -> Option<Value> {
    let head = sig.split('.').next()?.trim();
    let padded = {
        let mut value = head.replace('-', "+").replace('_', "/");
        while value.len() % 4 != 0 {
            value.push('=');
        }
        value
    };
    let bytes = STANDARD.decode(padded).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn sig_string(sig: &Value, key: &str) -> Option<String> {
    match sig.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Some(value.clone()),
        Some(Value::Number(value)) => Some(value.to_string()),
        _ => None,
    }
}

/// Inicializace souborů nového hráče jako initializePlayerData:
/// land podle `new_player_town_template` (dávka 5: výchozí
/// vlastní minimální šablona serveru, ne kopie města jiného
/// hráče jako originál; `copy` původní chování vrací pro
/// provozovatele s vědomě připraveným vzorovým městem,
/// `empty` nechá město vytvořit klient), donuty
/// inicializované přes currency_store (donuts.txt + .currency).
/// Vrací (landSavePath, currencySavePath) jako posix cesty.
pub(crate) fn initialize_player_data(
    state: &AppState,
    mayhem_id: &str,
) -> Option<(String, String)> {
    let data_dir = &state.config.data_directory;
    let player_dir = crate::mayhem_id::player_dir(data_dir, mayhem_id)?;
    let land_path = player_dir.join(format!("{mayhem_id}.land"));
    let currency_path = player_dir.join(format!("{mayhem_id}.currency"));
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&player_dir)?;
        let land_bytes = match state.config.new_player_town_template {
            crate::config::NewPlayerTownTemplate::Minimal => {
                tracing::info!(mayhem_id, "land inicializován z minimální šablony serveru");
                crate::land_wire::minimal_town_bytes(mayhem_id, None)
            }
            crate::config::NewPlayerTownTemplate::Empty => {
                tracing::info!(
                    mayhem_id,
                    "land inicializován prázdný (město vytvoří klient)"
                );
                Vec::new()
            }
            crate::config::NewPlayerTownTemplate::Copy => {
                // Původní chování originálu: první adresář
                // s <dir>.land (originál bral pořadí readdir,
                // tady deterministicky seřazené). Jen na
                // výslovnou volbu provozovatele – jinak by
                // nový hráč zdědil cizí město.
                let mut template: Option<PathBuf> = None;
                let mut dirs: Vec<PathBuf> = std::fs::read_dir(data_dir)
                    .map(|entries| {
                        entries
                            .filter_map(|entry| entry.ok().map(|e| e.path()))
                            .filter(|path| path.is_dir())
                            .collect()
                    })
                    .unwrap_or_default();
                dirs.sort();
                for dir in dirs {
                    if dir == player_dir {
                        continue;
                    }
                    if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                        let candidate = dir.join(format!("{name}.land"));
                        if candidate.is_file() {
                            template = Some(candidate);
                            break;
                        }
                    }
                }
                match template {
                    Some(template_path) => {
                        tracing::info!(mayhem_id, template = %template_path.display(), "land inicializován z template (copy)");
                        std::fs::read(&template_path)?
                    }
                    None => {
                        tracing::warn!(mayhem_id, "žádný template land, vytvářím minimální");
                        crate::land_wire::minimal_town_bytes(mayhem_id, None)
                    }
                }
            }
        };
        crate::town_store::atomic_write(&land_path, &land_bytes)
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        // Donuty: donuts.txt + .currency se starting_donuts.
        crate::currency_store::load(mayhem_id, &currency_path, state.config.starting_donuts)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            // Nový hráč: případná stará položka cache pro toto
            // ID nesmí přežít inicializaci města.
            state.town_cache.invalidate(mayhem_id);
            Some((
                land_path.to_string_lossy().replace('\\', "/"),
                currency_path.to_string_lossy().replace('\\', "/"),
            ))
        }
        Err(err) => {
            tracing::error!(%err, mayhem_id, "inicializace dat hráče selhala");
            None
        }
    }
}

/// Vytvoří nový účet (retry při kolizi ID/tokenu) a vrátí záznam.
fn create_account(
    state: &AppState,
    email: Option<String>,
    user_name: Option<String>,
    advertising_id: Option<String>,
) -> Result<UserRecord, Response> {
    for _ in 0..3 {
        let (user_id, mayhem_id) = state
            .db
            .next_user_ids(state.config.starting_uid, &state.config.starting_mid)
            .map_err(|err| {
                tracing::error!(%err, "získání dalšího user id selhalo");
                internal_error()
            })?;
        let (land_save_path, currency_save_path) = match initialize_player_data(state, &mayhem_id) {
            Some((land, currency)) => (Some(land), Some(currency)),
            None => (None, None),
        };
        let user = UserRecord {
            mayhem_id: Some(mayhem_id),
            user_id: Some(user_id),
            user_name: user_name.clone(),
            user_email: email.clone(),
            user_access_token: Some(generate_token("AT", user_id)),
            user_access_code: Some(generate_token("AC", user_id)),
            land_save_path,
            currency_save_path,
            advertising_id: advertising_id.clone(),
            ..Default::default()
        };
        match state.db.insert_user(&user) {
            Ok(()) => {
                // Veřejný režim se schvalováním: i účet
                // vzniklý přes connect čeká na schválení,
                // jinak by šlo registraci obejít přes hru.
                if state.config.public_mode_enabled
                    && state.config.public_require_approval
                    && let Some(mayhem_id) = &user.mayhem_id
                    && let Err(err) =
                        state
                            .db
                            .set_player_approval(mayhem_id, "pending", "connect", now_secs())
                {
                    tracing::error!(%err, mayhem_id, "nastavení pending stavu selhalo");
                }
                // Uvítací donuty (config welcome_donuts, výchozí
                // vypnuto) – jen jednou, best-effort.
                crate::rewards::grant_welcome_donuts(state, &user);
                return Ok(user);
            }
            Err(err) => {
                tracing::warn!(%err, user_id, "vložení nového uživatele selhalo, zkouším znovu");
            }
        }
    }
    Err(internal_error())
}

fn track_session(state: &AppState, headers: &HeaderMap, user: &UserRecord) {
    if let (Some(user_id), Some(mayhem_id)) = (user.user_id, &user.mayhem_id) {
        let hostname = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("default-server");
        state.sessions.track_session(
            &user_id.to_string(),
            mayhem_id,
            hostname,
            user.user_name.clone(),
        );
    }
}

/// IP klienta pro přehled přihlášení: `x-forwarded-for` za
/// proxy, jinak adresa spojení (stejně jako rate limiting).
/// Neznámá IP (testy bez spojení) = prázdný řetězec.
fn client_ip(
    state: &AppState,
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
) -> String {
    let ip = crate::rate_limit::client_ip(headers, connect_info, &state.config.trusted_proxies);
    if ip == "direct" { String::new() } else { ip }
}

/// Zápis do přehledu přihlášení (best effort, bez tokenů/hesel).
fn record_login(state: &AppState, ip: &str, user: &UserRecord, method: &str, result: &str) {
    let Some(mayhem_id) = &user.mayhem_id else {
        return;
    };
    if let Err(err) = state.db.insert_player_login(
        mayhem_id,
        user.user_id,
        user.user_name.as_deref(),
        ip,
        method,
        result,
        now_secs(),
    ) {
        tracing::error!(%err, mayhem_id, "zápis přihlášení selhal");
    }
}

/// Brána přihlášení do hry: zabanovaný hráč se nepřihlásí
/// nikdy, při zapnutém whitelistu (`whitelist_enabled`) jen
/// hráči na whitelistu. Při výchozím nastavení (whitelist
/// vypnutý, nikdo zabanovaný) chování nemění. Odmítnutí
/// ukončí případnou aktivní session a zapíše se do přehledu
/// přihlášení; úspěch session zaregistruje a taky zapíše.
/// Vrací `Some(403 odpověď)`, pokud je přihlášení odmítnuto.
fn login_gate(
    state: &AppState,
    headers: &HeaderMap,
    ip: &str,
    user: &UserRecord,
    method: &str,
) -> Option<Response> {
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let access = match state.db.player_access(&mayhem_id) {
        Ok(access) => access,
        Err(err) => {
            tracing::error!(%err, mayhem_id, "dotaz na ban/whitelist selhal");
            return Some(internal_error());
        }
    };
    let denial = if access.banned {
        let reason = access.ban_reason.as_deref().unwrap_or_default().trim();
        let text = if reason.is_empty() {
            "Account banned".to_owned()
        } else {
            format!("Account banned: {reason}")
        };
        Some(("banned", text))
    } else if state.config.whitelist_enabled && !access.whitelisted {
        Some((
            "not_whitelisted",
            "Account is not on the whitelist".to_owned(),
        ))
    } else if state.config.public_mode_enabled && !access.is_approved() {
        // Jen veřejný režim: pending/blocked účet se do
        // hry nedostane, dokud ho moderátor neschválí.
        if access.approval_status == "blocked" {
            Some(("blocked", "Account blocked by a moderator".to_owned()))
        } else {
            Some((
                "not_approved",
                "Account is waiting for moderator approval".to_owned(),
            ))
        }
    } else {
        None
    };
    match denial {
        Some((result, text)) => {
            if let Some(user_id) = user.user_id {
                state.sessions.end_session(&user_id.to_string());
            }
            record_login(state, ip, user, method, result);
            tracing::info!(mayhem_id, result, "přihlášení do hry odmítnuto");
            Some(message(StatusCode::FORBIDDEN, &text))
        }
        None => {
            track_session(state, headers, user);
            record_login(state, ip, user, method, "ok");
            // Denní odměna za první přihlášení v daný den UTC
            // (config daily_reward_donuts, výchozí vypnuto);
            // opakované auth+token tentýž den nezdvojí.
            crate::rewards::grant_daily_reward(state, user);
            None
        }
    }
}

fn auth_response(response_types: &[&str], user: &UserRecord) -> Response {
    let mut response = serde_json::Map::new();
    if response_types.contains(&"code") {
        response.insert("code".to_owned(), json!(user.user_access_code));
    }
    if response_types.contains(&"lnglv_token") {
        response.insert("lnglv_token".to_owned(), json!(user.user_access_token));
    }
    (StatusCode::OK, axum::Json(Value::Object(response))).into_response()
}

fn generated_username(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("user");
    let suffix: [u8; 2] = rand::rng().random();
    format!(
        "{local}_{}",
        suffix
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

fn advertising_id_from(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<String> {
    query
        .get("sig")
        .and_then(|sig| parse_sig(sig))
        .and_then(|parsed| sig_string(&parsed, "advertisingId"))
        .or_else(|| query.get("device_id").cloned())
        .or_else(|| query.get("advertising_id").cloned())
        .or_else(|| {
            headers
                .get("x-device-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        })
        .or_else(|| {
            headers
                .get("device-id")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        })
        .filter(|v| !v.trim().is_empty())
}

/// Vazba registrace na existující (anonymní) session: token
/// z hlaviček/query, access code, nebo advertisingId zařízení.
/// AdvertisingId má stejnou důvěru jako anonymní přihlášení
/// originálu, které podle něj účet rovnou vrací.
fn registration_binding(
    state: &AppState,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Option<UserRecord> {
    let mut tokens: Vec<String> = Vec::new();
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        tokens.push(
            value
                .strip_prefix("Bearer ")
                .unwrap_or(value)
                .trim()
                .to_owned(),
        );
    }
    for name in ["access_token", "nucleus_token", "x-auth-token"] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
            tokens.push(value.trim().to_owned());
        }
    }
    for name in ["access_token", "lnglv_token"] {
        if let Some(value) = query.get(name) {
            tokens.push(value.trim().to_owned());
        }
    }
    for token in tokens.iter().filter(|v| !v.is_empty()) {
        if let Ok(Some(user)) = state.db.user_by_access_token(token) {
            return Some(user);
        }
    }
    if let Some(code) = query.get("code").filter(|v| !v.is_empty())
        && let Ok(Some(user)) = state.db.user_by_access_code(code)
    {
        return Some(user);
    }
    if let Some(advertising_id) = advertising_id_from(headers, query)
        && let Ok(Some(user)) = state.db.user_by_advertising_id(&advertising_id)
    {
        return Some(user);
    }
    None
}

/// Registrace e-mailu ze hry bez duplicit: existující účet se
/// vrátí jen při vazbě na něj, anonymní účet se převede na
/// registrovaný se zachováním města, jinak vznikne nový.
/// Bez vazby se tokeny existujícího účtu nikdy nevydají.
fn register_email_account(
    state: &AppState,
    email: &str,
    binding: Option<UserRecord>,
    advertising_id: Option<String>,
) -> Result<(UserRecord, &'static str), Response> {
    let existing = match state.db.user_by_email(email) {
        Ok(existing) => existing,
        Err(err) => {
            tracing::error!(%err, "dotaz na existující registraci selhal");
            return Err(internal_error());
        }
    };
    if let Some(existing) = existing {
        let bound_to_existing = binding
            .as_ref()
            .is_some_and(|bound| bound.mayhem_id == existing.mayhem_id);
        if bound_to_existing {
            return Ok((existing, "existing"));
        }
        crate::verification::audit(
            state,
            "registration",
            "game",
            existing.mayhem_id.as_deref(),
            "email_in_use",
        );
        return Err(message(StatusCode::CONFLICT, "Email already in use"));
    }
    if let Some(bound) = binding {
        let bound_email = bound
            .user_email
            .as_deref()
            .map(crate::verification::normalize_email)
            .filter(|v| !v.is_empty());
        if bound_email.is_some() {
            return Err(message(
                StatusCode::CONFLICT,
                "Account already registered with another email",
            ));
        }
        let Some(mayhem_id) = bound.mayhem_id.clone() else {
            return Err(internal_error());
        };
        let user_name = bound
            .user_name
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| generated_username(email));
        match state.db.convert_anonymous_account(
            &mayhem_id,
            email,
            Some(&user_name),
            advertising_id.as_deref(),
        ) {
            Ok(true) => {
                let user = state
                    .db
                    .user_by_mayhem_id(&mayhem_id)
                    .ok()
                    .flatten()
                    .unwrap_or(bound);
                return Ok((user, "converted_anonymous"));
            }
            Ok(false) => {
                return Err(message(StatusCode::CONFLICT, "Email already in use"));
            }
            Err(err) => {
                tracing::error!(%err, mayhem_id, "převod anonymního účtu selhal");
                return Err(internal_error());
            }
        }
    }
    create_account(
        state,
        Some(email.to_owned()),
        Some(generated_username(email)),
        advertising_id,
    )
    .map(|user| (user, "created"))
}

/// GET /connect/auth – OAuth-like vydání code/lnglv_token.
async fn auth(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ip = client_ip(&state, &headers, connect_info.as_ref().map(|ext| &ext.0));
    let Some(response_type) = query.get("response_type").cloned() else {
        return message(StatusCode::BAD_REQUEST, "Missing field: response_type");
    };
    let response_types: Vec<String> = response_type.split(' ').map(str::to_owned).collect();
    let response_type_refs: Vec<&str> = response_types.iter().map(String::as_str).collect();

    // Registrace e-mailem (včetně prog_reg=true z klienta):
    // deduplikace, převod anonymního města a odeslání kódu.
    if let Some(raw_email) = query.get("email").filter(|v| !v.trim().is_empty()).cloned() {
        let email = crate::verification::normalize_email(&raw_email);
        if !crate::verification::valid_email(&email) {
            return message(StatusCode::BAD_REQUEST, "Invalid email");
        }
        let register_state = state.clone();
        let register_headers = headers.clone();
        let register_query = query.clone();
        let register_email = email.clone();
        let registered = tokio::task::spawn_blocking(move || {
            let binding = registration_binding(&register_state, &register_headers, &register_query);
            let advertising_id = advertising_id_from(&register_headers, &register_query);
            register_email_account(&register_state, &register_email, binding, advertising_id)
        })
        .await
        .unwrap_or_else(|_| Err(internal_error()));
        let (user, outcome) = match registered {
            Ok(result) => result,
            Err(response) => return response,
        };
        if let Some(denied) = login_gate(&state, &headers, &ip, &user, "connect_auth") {
            return denied;
        }
        crate::verification::audit(
            &state,
            "registration",
            "game",
            user.mayhem_id.as_deref(),
            outcome,
        );
        if crate::verification::configured(&state) {
            if let Some(retry_after) = crate::rate_limit::check_code_email_limit(&state, &email) {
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
                        "game",
                        user.mayhem_id.as_deref(),
                        delivery.audit_result(),
                    );
                }
                Err(err) => {
                    crate::verification::audit(
                        &state,
                        "verification_code_send",
                        "game",
                        user.mayhem_id.as_deref(),
                        "failed",
                    );
                    return message(StatusCode::BAD_GATEWAY, &err.to_string());
                }
            }
        } else {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "game",
                user.mayhem_id.as_deref(),
                "unconfigured",
            );
        }
        return auth_response(&response_type_refs, &user);
    }

    match query.get("authenticator_login_type").map(String::as_str) {
        Some("mobile_anonymous") => {
            let state2 = state.clone();
            let headers2 = headers.clone();
            let query2 = query.clone();
            let ip2 = ip.clone();
            let response_types2 = response_types.clone();
            blocking(move || {
                let refs: Vec<&str> = response_types2.iter().map(String::as_str).collect();
                let advertising_id = advertising_id_from(&headers2, &query2);
                if let Some(advertising_id) = &advertising_id {
                    match state2.db.user_by_advertising_id(advertising_id) {
                        Ok(Some(existing)) => {
                            if let Some(denied) =
                                login_gate(&state2, &headers2, &ip2, &existing, "connect_auth")
                            {
                                return denied;
                            }
                            return auth_response(&refs, &existing);
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::error!(%err, "dotaz na zařízení selhal");
                            return internal_error();
                        }
                    }
                }
                match create_account(&state2, None, None, advertising_id) {
                    Ok(user) => match login_gate(&state2, &headers2, &ip2, &user, "connect_auth") {
                        Some(denied) => denied,
                        None => auth_response(&refs, &user),
                    },
                    Err(response) => response,
                }
            })
            .await
        }
        Some("mobile_ea_account") => {
            let Some(sig) = query.get("sig") else {
                return message(StatusCode::BAD_REQUEST, "Missing field: sig");
            };
            let Some(parsed) = parse_sig(sig) else {
                return message(StatusCode::BAD_REQUEST, "Invalid sig");
            };
            let Some(raw_email) = sig_string(&parsed, "email") else {
                return message(StatusCode::NOT_FOUND, "No users found with that email");
            };
            let email = crate::verification::normalize_email(&raw_email);
            let cred = sig_string(&parsed, "cred");
            let advertising_id = sig_string(&parsed, "advertisingId");
            let user = match state.db.user_by_email(&email) {
                Ok(Some(user)) => user,
                Ok(None) => {
                    return message(StatusCode::NOT_FOUND, "No users found with that email");
                }
                Err(err) => {
                    tracing::error!(%err, "dotaz na uživatele podle e-mailu selhal");
                    return internal_error();
                }
            };
            if crate::verification::configured(&state) {
                let Some(cred) = cred.as_deref().filter(|v| !v.trim().is_empty()) else {
                    return message(StatusCode::BAD_REQUEST, "Invalid code");
                };
                match crate::verification::verify_code(&state, &email, cred).await {
                    crate::db::VerificationCodeResult::Valid => {}
                    crate::db::VerificationCodeResult::Expired => {
                        return message(StatusCode::BAD_REQUEST, "Code expired");
                    }
                    crate::db::VerificationCodeResult::TooManyAttempts => {
                        return message(StatusCode::TOO_MANY_REQUESTS, "Too many code attempts");
                    }
                    _ => return message(StatusCode::BAD_REQUEST, "Invalid code"),
                }
            }
            if let Some(advertising_id) = &advertising_id
                && user.advertising_id.as_deref() != Some(advertising_id.as_str())
                && let Err(err) = state
                    .db
                    .update_advertising_id_by_email(&email, advertising_id)
            {
                tracing::warn!(%err, "aktualizace AdvertisingId selhala");
            }
            if let Some(denied) = login_gate(&state, &headers, &ip, &user, "connect_auth") {
                return denied;
            }
            auth_response(&response_type_refs, &user)
        }
        _ => message(StatusCode::BAD_REQUEST, "Unknown authenticator_login_type"),
    }
}

#[derive(Serialize)]
struct IdTokenClaims {
    aud: &'static str,
    iss: &'static str,
    iat: i64,
    exp: i64,
    pid_id: String,
    user_id: String,
    persona_id: i64,
    pid_type: &'static str,
    auth_time: i64,
}

fn sign_id_token(state: &AppState, user: &UserRecord) -> Result<String, Response> {
    let user_id = user.user_id.unwrap_or_default();
    let now = now_secs();
    let claims = IdTokenClaims {
        aud: "simpsons4-android-client",
        iss: "accounts.ea.com",
        iat: now,
        exp: now + TOKEN_EXPIRES_IN,
        pid_id: user_id.to_string(),
        user_id: user_id.to_string(),
        persona_id: user_id,
        pid_type: if user.user_email.is_some() {
            "NUCLEUS"
        } else {
            "AUTHENTICATOR_ANONYMOUS"
        },
        auth_time: 0,
    };
    let key = jsonwebtoken::EncodingKey::from_secret(state.config.jwt_secret.as_bytes()).map_err(
        |err| {
            tracing::error!(%err, "neplatný jwt_secret v konfiguraci");
            internal_error()
        },
    )?;
    jsonwebtoken::encode(&jsonwebtoken::Header::default(), &claims, &key).map_err(|err| {
        tracing::error!(%err, "podpis id_token selhal");
        internal_error()
    })
}

fn token_response(state: &AppState, user: &UserRecord) -> Response {
    match sign_id_token(state, user) {
        Ok(id_token) => (
            StatusCode::OK,
            axum::Json(json!({
                "access_token": user.user_access_token,
                "expires_in": TOKEN_EXPIRES_IN,
                "id_token": id_token,
                "refresh_token": "NotImplemented",
                "refresh_token_expires_in": TOKEN_EXPIRES_IN,
                "token_type": "Bearer",
            })),
        )
            .into_response(),
        Err(response) => response,
    }
}

/// POST /connect/token – výměna code za access_token + id_token.
async fn token(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ip = client_ip(&state, &headers, connect_info.as_ref().map(|ext| &ext.0));
    blocking(move || match query.get("grant_type").map(String::as_str) {
        Some("authorization_code" | "add_authenticator") => {
            let code = query.get("code").cloned().unwrap_or_default();
            match state.db.user_by_access_code(&code) {
                Ok(Some(user)) => match login_gate(&state, &headers, &ip, &user, "connect_token") {
                    Some(denied) => denied,
                    None => token_response(&state, &user),
                },
                Ok(None) => message(
                    StatusCode::BAD_REQUEST,
                    "No user could be found with that UserAccessCode",
                ),
                Err(err) => {
                    tracing::error!(%err, "dotaz na uživatele podle code selhal");
                    internal_error()
                }
            }
        }
        Some("remove_authenticator") => match create_account(&state, None, None, None) {
            Ok(user) => match login_gate(&state, &headers, &ip, &user, "connect_token") {
                Some(denied) => denied,
                None => token_response(&state, &user),
            },
            Err(response) => response,
        },
        // Originál na neznámý grant_type vůbec neodpověděl.
        _ => message(StatusCode::BAD_REQUEST, "Unknown grant_type"),
    })
    .await
}

/// GET /connect/tokeninfo – info o access tokenu.
async fn tokeninfo(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let ip = client_ip(&state, &headers, connect_info.as_ref().map(|ext| &ext.0));
    blocking(move || {
        let access_token = headers
            .get("access_token")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .or_else(|| query.get("access_token").cloned())
            .unwrap_or_default();
        let user = match state.db.user_by_access_token(&access_token) {
            Ok(Some(user)) => user,
            Ok(None) => {
                return message(
                    StatusCode::BAD_REQUEST,
                    "No user could be found with that UserAccessToken",
                );
            }
            Err(err) => {
                tracing::error!(%err, "dotaz na uživatele podle tokenu selhal");
                return internal_error();
            }
        };
        // Ban/whitelist platí i tady (součást přihlášení klienta);
        // úspěšné tokeninfo se do přehledu nezapisuje, aby ho
        // opakované dotazy klienta nezaplavily – zapisuje se
        // jen odmítnutí.
        if let Some(mayhem_id) = &user.mayhem_id {
            match state.db.player_access(mayhem_id) {
                Ok(access) if access.banned => {
                    if let Some(uid) = user.user_id {
                        state.sessions.end_session(&uid.to_string());
                    }
                    record_login(&state, &ip, &user, "connect_tokeninfo", "banned");
                    let reason = access.ban_reason.as_deref().unwrap_or_default().trim();
                    let text = if reason.is_empty() {
                        "Account banned".to_owned()
                    } else {
                        format!("Account banned: {reason}")
                    };
                    return message(StatusCode::FORBIDDEN, &text);
                }
                Ok(access)
                    if state.config.public_mode_enabled && !access.is_approved() =>
                {
                    if let Some(uid) = user.user_id {
                        state.sessions.end_session(&uid.to_string());
                    }
                    let blocked = access.approval_status == "blocked";
                    record_login(
                        &state,
                        &ip,
                        &user,
                        "connect_tokeninfo",
                        if blocked { "blocked" } else { "not_approved" },
                    );
                    return message(
                        StatusCode::FORBIDDEN,
                        if blocked {
                            "Account blocked by a moderator"
                        } else {
                            "Account is waiting for moderator approval"
                        },
                    );
                }
                Ok(access)
                    if state.config.whitelist_enabled && !access.whitelisted =>
                {
                    if let Some(uid) = user.user_id {
                        state.sessions.end_session(&uid.to_string());
                    }
                    record_login(&state, &ip, &user, "connect_tokeninfo", "not_whitelisted");
                    return message(
                        StatusCode::FORBIDDEN,
                        "Account is not on the whitelist",
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    tracing::error!(%err, mayhem_id, "dotaz na ban/whitelist selhal");
                    return internal_error();
                }
            }
        }
        let user_id = user.user_id.unwrap_or_default();
        let mut response = json!({
            "client_id": "long_live_token",
            "expires_in": TOKEN_EXPIRES_IN,
            "persona_id": user_id,
            "pid_id": user_id.to_string(),
            "pid_type": if user.user_email.is_some() { "NUCLEUS" } else { "AUTHENTICATOR_ANONYMOUS" },
            "scope": "offline basic.antelope.links.bulk openid signin antelope-rtm-readwrite search.identity basic.antelope basic.identity basic.persona antelope-inbox-readwrite",
            "user_id": user_id.to_string(),
        });
        let flag = |name: &str| {
            headers.get(name).and_then(|v| v.to_str().ok()) == Some("true")
        };
        if flag("x-check-underage") {
            response["is_underage"] = json!(false);
        }
        if flag("x-include-authenticators") {
            response["authenticators"] = if user.user_email.is_some() {
                json!([
                    { "authenticator_pid_id": user_id, "authenticator_type": "AUTHENTICATOR_ANONYMOUS" },
                    { "authenticator_pid_id": user_id, "authenticator_type": "NUCLEUS" },
                ])
            } else {
                json!([
                    { "authenticator_pid_id": user_id, "authenticator_type": "AUTHENTICATOR_ANONYMOUS" },
                ])
            };
        }
        if flag("x-include-stopprocess") {
            response["stopProcess"] = json!("OFF");
        }
        if flag("x-include-tid") {
            response["telemetry_id"] = json!(user_id);
        }
        (StatusCode::OK, axum::Json(response)).into_response()
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_token_matches_token_gen_format() {
        let token = generate_token("AT", 1001);
        let decoded = URL_SAFE_NO_PAD.decode(&token).unwrap();
        assert_eq!(&decoded[..2], b"AT");
        assert_eq!(&decoded[decoded.len() - 4..], b"1001");
        assert_eq!(decoded.len(), 2 + 16 + 4);
        assert!(!token.contains('='));
        assert_ne!(generate_token("AT", 1001), token);
    }

    #[test]
    fn parse_sig_tolerates_base64url_without_padding() {
        let header = URL_SAFE_NO_PAD.encode(br#"{"email":"a@b.cz","cred":12345}"#);
        let parsed = parse_sig(&format!("{header}.podpis")).unwrap();
        assert_eq!(sig_string(&parsed, "email").as_deref(), Some("a@b.cz"));
        assert_eq!(sig_string(&parsed, "cred").as_deref(), Some("12345"));
        assert!(parse_sig("!!!").is_none());
    }
}
