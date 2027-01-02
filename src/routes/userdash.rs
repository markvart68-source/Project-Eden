//! Modul 22 · User dashboard.
//!
//! Náhrada za `src/routes/dashboardRoutes/userdash.controller.js`
//! a Pug šablony `views/user-dashboard` (askama šablony
//! v `templates/userdash/`). Prohlížeč měst je samostatná
//! podstránka `/userdash/townviewer` (na hlavní stránce
//! jen tlačítko), stejně jako v admin dashboardu.
//! Cesty kompatibilní: `/userdash`,
//! `/userdash/login`, `/userdash/signup` a `/userdash/api/*`
//! (sdílené dashboard API včetně friends se mountuje také sem).
//!
//! Registrace i přihlášení: e-mail + ověřovací kód (cookie
//! `userToken` s `UserAccessToken`, HttpOnly, SameSite=Strict,
//! platnost `userdash_session_ttl_secs`, výchozí 48 h).
//! Rotace tokenu (`api/rotateToken`) a odhlášení všude
//! (`api/logoutAll`, alias `api/revokeToken`) starý token
//! i code zneplatní (dávka 4).
//! Kód se posílá a kontroluje stejnou cestou jako ve hře
//! ([`crate::verification`]), když je nastavené SMTP nebo
//! TSTO API. Bez obojího se kód nekontroluje jako v originálu
//! a explicitní žádost o kód vrací jasnou chybu; pro veřejný
//! provoz proto SMTP/TSTO zapněte.
//!
//! Vzhled a jazyk sdílí s admin dashboardem: karty na pevném
//! pozadí (obrázek jen jako banner s překryvem), čeština/
//! angličtina a světlý/tmavý režim přes cookies `dash_lang`
//! a `dash_theme` (viz [`super::dashboard_ui`]).
//!
//! Režim dashboardu: zjednodušený (`simple`, výchozí pro
//! nové hráče) nechá účet, město, avatar, přátele, základní
//! prohlížeč měst, žebříček a právní odkazy; plný (`full`)
//! navíc ukáže editor měn, editor města, historii verzí
//! a herní data. Hráč si režim přepíná v horní liště
//! (`POST /userdash/api/mode`), volba se drží v účtu
//! (`PlayerAccess.userdash_mode`) a cookie `dash_ud_mode`;
//! bez vlastní volby platí `userdash_default_mode`
//! z konfigurace. Skrytí je jen vizuální – API oprávnění,
//! rate limity, audit, zálohy města ani moderace se nemění
//! a právní/bezpečnostní akce (přijetí podmínek, stav
//! moderace avataru, import města, odhlášení, smazání
//! účtu) jsou vidět v obou režimech.

use askama::Template;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde_json::{Value, json};

use super::common::{blocking, now_secs};
use super::dashboard::{AdminIdentity, audit, cookie_secure_suffix, cookie_value};
use super::dashboard_api::{
    TownViewerBusy, apply_currency_update, apply_town_editor_update, apply_town_history_restore,
    currency_balances, export_town_file_as, read_town_upload, town_editor_state,
    town_history_state, town_layout_json, town_viewer_busy_response,
    town_viewer_rate_limited_response, town_viewer_summary, write_town_file,
};
use super::dashboard_ui::Ui;
use crate::app::AppState;
use crate::config::UserdashMode;
use crate::db::UserRecord;

/// Cookie user dashboardu s platností z konfigurace
/// (`userdash_session_ttl_secs`, výchozí 48 h; 0 = cookie
/// bez Max-Age do zavření prohlížeče).
fn user_token_cookie(state: &AppState, token: &str) -> String {
    let ttl = state.config.userdash_session_ttl_secs;
    let max_age = if ttl > 0 {
        format!("; Max-Age={ttl}")
    } else {
        String::new()
    };
    format!(
        "userToken={token}; HttpOnly; SameSite=Strict; Path=/{max_age}{}",
        cookie_secure_suffix(state)
    )
}

fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(%err, "render userdash šablony selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "userdash/userdash.html")]
struct UserdashPage {
    ui: Ui,
    /// Účinný režim dashboardu (`simple`/`full`).
    mode: &'static str,
}

/// Cookie s volbou režimu user dashboardu (stejná životnost
/// jako jazyk/vzhled; rozhodující je volba v účtu).
pub const MODE_COOKIE: &str = "dash_ud_mode";

/// Účinný režim hráče: volba v účtu (přenáší se mezi
/// zařízeními) > cookie tohoto prohlížeče > výchozí režim
/// z konfigurace provozovatele.
fn resolve_mode(state: &AppState, headers: &HeaderMap, mayhem_id: &str) -> UserdashMode {
    let account = state
        .db
        .player_access(mayhem_id)
        .ok()
        .and_then(|access| UserdashMode::parse_stored(access.userdash_mode.as_deref()));
    account
        .or_else(|| UserdashMode::parse_stored(cookie_value(headers, MODE_COOKIE).as_deref()))
        .unwrap_or(state.config.userdash_default_mode)
}

#[derive(Template)]
#[template(path = "userdash/townviewer.html")]
struct TownViewerPage {
    ui: Ui,
    /// Účinný režim dashboardu (`simple`/`full`); v simple
    /// má podstránka jen základní ovládání prohlížeče.
    mode: &'static str,
}

#[derive(Template)]
#[template(path = "userdash/login.html")]
struct LoginPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "userdash/signup.html")]
struct SignupPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "userdash/unauthed.html")]
struct UnauthedPage {
    ui: Ui,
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

fn user_from_cookie(state: &AppState, headers: &HeaderMap) -> Option<UserRecord> {
    let token = cookie_value(headers, "userToken")?;
    state.db.user_by_access_token(&token).ok().flatten()
}

async fn index(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => {
            let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
            let mode = resolve_mode(&state, &headers, &mayhem_id);
            render(UserdashPage {
                ui,
                mode: mode.as_str(),
            })
        }
        None => render(UnauthedPage { ui }),
    })
    .await
}

/// GET /userdash/townviewer – prohlížeč měst jako
/// samostatná podstránka (na hlavní stránce je jen
/// tlačítko). Bez přihlášení stejná stránka jako index.
async fn townviewer_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => {
            let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
            let mode = resolve_mode(&state, &headers, &mayhem_id);
            render(TownViewerPage {
                ui,
                mode: mode.as_str(),
            })
        }
        None => render(UnauthedPage { ui }),
    })
    .await
}

/// POST /userdash/api/mode – přepnutí režimu dashboardu
/// (`{"mode": "simple"|"full"}`). Volba se uloží do účtu
/// hráče (přenese se mezi telefonem a počítačem) i do
/// cookie tohoto prohlížeče. Jen přihlášený hráč a vždy
/// jen vlastní účet; cizí mayhemId v těle se ignoruje.
async fn set_mode(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(mode) = body
        .get("mode")
        .and_then(Value::as_str)
        .and_then(|v| UserdashMode::parse_stored(Some(v)))
    else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"success": false, "error": "Mode must be simple or full"})),
        )
            .into_response();
    };
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return not_logged_in();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        match state
            .db
            .set_userdash_mode(&mayhem_id, mode.as_str(), now_secs())
        {
            Ok(Some(_)) => {
                let actor = format!(
                    "player:{mayhem_id} ({})",
                    user.user_name.clone().unwrap_or_default()
                );
                if let Err(err) = state.db.insert_audit_log(
                    &actor,
                    "player",
                    "userdash_mode",
                    &format!("mayhemId={mayhem_id} mode={}", mode.as_str()),
                    now_secs(),
                ) {
                    tracing::error!(%err, "zápis do audit logu selhal");
                }
                (
                    StatusCode::OK,
                    [(
                        header::SET_COOKIE,
                        format!(
                            "{MODE_COOKIE}={}; Path=/; Max-Age=31536000; SameSite=Lax{}",
                            mode.as_str(),
                            cookie_secure_suffix(&state)
                        ),
                    )],
                    axum::Json(json!({"success": true, "mode": mode.as_str()})),
                )
                    .into_response()
            }
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response(),
        }
    })
    .await
}

async fn login_page(headers: HeaderMap) -> Response {
    render(LoginPage {
        ui: Ui::from_headers(&headers),
    })
}

async fn signup_page(headers: HeaderMap) -> Response {
    render(SignupPage {
        ui: Ui::from_headers(&headers),
    })
}

async fn signup(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(raw_email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let email = crate::verification::normalize_email(&raw_email);
    if !crate::verification::valid_email(&email) {
        return (StatusCode::BAD_REQUEST, "Invalid email").into_response();
    }
    // Veřejný režim + TOS: registrace přes userdash
    // nesmí podmínky obejít (stejně jako schvalování).
    let tos_version = state
        .config
        .public_tos_required_version()
        .map(str::to_owned);
    if let Some(version) = &tos_version {
        let accepted = body.get("acceptTerms").and_then(Value::as_bool) == Some(true);
        let seen = body.get("tosVersion").and_then(Value::as_str);
        if !accepted || seen.is_some_and(|seen| seen.trim() != version) {
            return (
                StatusCode::FORBIDDEN,
                "Terms of service must be accepted (see /public)",
            )
                .into_response();
        }
    }
    if let Some(retry_after) = crate::rate_limit::check_code_email_limit(&state, &email) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                header::RETRY_AFTER,
                retry_after.as_secs().max(1).to_string(),
            )],
            "Too many requests",
        )
            .into_response();
    }
    let signup_state = state.clone();
    let signup_email = email.clone();
    let created = tokio::task::spawn_blocking(move || {
        if matches!(signup_state.db.user_by_email(&signup_email), Ok(Some(_))) {
            return Err((StatusCode::BAD_REQUEST, "Email already in use"));
        }
        let (user_id, mayhem_id) = match signup_state.db.next_user_ids(
            signup_state.config.starting_uid,
            &signup_state.config.starting_mid,
        ) {
            Ok(ids) => ids,
            Err(err) => {
                tracing::error!(%err, "signup: přidělení ID selhalo");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error"));
            }
        };
        let local = signup_email.split('@').next().unwrap_or("player");
        let suffix: u16 = rand::rng().random();
        let (land_save_path, currency_save_path) = match super::connect::initialize_player_data(
            &signup_state,
            &mayhem_id,
            Some(&signup_email),
        ) {
            Some((land, currency)) => (Some(land), Some(currency)),
            None => (None, None),
        };
        let user = UserRecord {
            mayhem_id: Some(mayhem_id),
            user_id: Some(user_id),
            user_name: Some(format!("{local}_{suffix:04x}")),
            user_email: Some(signup_email),
            user_access_token: Some(super::connect::generate_token("AT", user_id)),
            user_access_code: Some(super::connect::generate_token("AC", user_id)),
            land_save_path,
            currency_save_path,
            ..Default::default()
        };
        match signup_state.db.insert_user(&user) {
            Ok(()) => {
                if signup_state.config.public_mode_enabled
                    && signup_state.config.public_require_approval
                    && let Some(mayhem_id) = &user.mayhem_id
                    && let Err(err) = signup_state.db.set_player_approval(
                        mayhem_id,
                        "pending",
                        "userdash-signup",
                        now_secs(),
                    )
                {
                    tracing::error!(%err, mayhem_id, "nastavení pending stavu selhalo");
                }
                crate::rewards::grant_welcome_donuts(&signup_state, &user);
                Ok(user)
            }
            Err(err) => {
                if err.to_string().contains("UNIQUE constraint failed") {
                    Err((StatusCode::BAD_REQUEST, "Email already in use"))
                } else {
                    tracing::error!(%err, "signup: vložení uživatele selhalo");
                    Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error"))
                }
            }
        }
    })
    .await
    .unwrap_or(Err((StatusCode::INTERNAL_SERVER_ERROR, "Internal error")));
    let user = match created {
        Ok(user) => user,
        Err((status, text)) => return (status, text).into_response(),
    };
    if let (Some(version), Some(mayhem_id)) = (&tos_version, user.mayhem_id.as_deref())
        && state
            .db
            .record_tos_acceptance(mayhem_id, version, now_secs())
            .is_ok()
    {
        audit(
            &state,
            &AdminIdentity::system(),
            "tos_accept",
            &format!("mayhemId={mayhem_id} version={version} source=userdash-signup"),
        );
    }
    crate::verification::audit(
        &state,
        "registration",
        "userdash",
        user.mayhem_id.as_deref(),
        "created",
    );
    if crate::verification::configured(&state) {
        match crate::verification::send_code(&state, &email).await {
            Ok(delivery) => {
                crate::verification::audit(
                    &state,
                    "verification_code_send",
                    "userdash",
                    user.mayhem_id.as_deref(),
                    delivery.audit_result(),
                );
            }
            Err(err) => {
                crate::verification::audit(
                    &state,
                    "verification_code_send",
                    "userdash",
                    user.mayhem_id.as_deref(),
                    "failed",
                );
                return (
                    StatusCode::BAD_GATEWAY,
                    format!("User created, but the verification code could not be sent: {err}"),
                )
                    .into_response();
            }
        }
    } else {
        crate::verification::audit(
            &state,
            "verification_code_send",
            "userdash",
            user.mayhem_id.as_deref(),
            "unconfigured",
        );
    }
    (StatusCode::OK, "User created successfully").into_response()
}

async fn login(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(raw_email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let email = crate::verification::normalize_email(&raw_email);
    let code = body.get("code").and_then(|v| match v {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    });
    let Some(code) = code else {
        return (StatusCode::BAD_REQUEST, "Missing field: code").into_response();
    };
    let user = match state.db.user_by_email(&email) {
        Ok(Some(user)) => user,
        _ => {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"message": "No users found with that email"})),
            )
                .into_response();
        }
    };
    if crate::verification::configured(&state) {
        match crate::verification::verify_code(&state, &email, &code).await {
            crate::db::VerificationCodeResult::Valid => {}
            crate::db::VerificationCodeResult::Expired => {
                return (StatusCode::BAD_REQUEST, "Code expired").into_response();
            }
            crate::db::VerificationCodeResult::TooManyAttempts => {
                return (StatusCode::TOO_MANY_REQUESTS, "Too many code attempts").into_response();
            }
            _ => return (StatusCode::BAD_REQUEST, "Invalid code").into_response(),
        }
    }
    crate::rewards::grant_daily_reward(&state, &user);
    let token = user.user_access_token.clone().unwrap_or_default();
    (
        StatusCode::OK,
        [(header::SET_COOKIE, user_token_cookie(&state, &token))],
        "Logged you in",
    )
        .into_response()
}

/// POST /userdash/api/rotateToken – rotace vlastního
/// tokenu (dávka 4): starý access token i code přestanou
/// platit všude (hra i ostatní prohlížeče), tenhle
/// prohlížeč dostane nový token do cookie a zůstane
/// přihlášený. Hra si nový token vezme při dalším
/// přihlášení přes connect/auth.
async fn rotate_token(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::UNAUTHORIZED, "Not logged in").into_response();
        };
        let mayhem_id = user.mayhem_id.clone();
        match super::common::rotate_player_credentials(&state, &user) {
            Some(new_token) => {
                crate::verification::audit(
                    &state,
                    "player_token_rotate",
                    "userdash",
                    mayhem_id.as_deref(),
                    "rotated",
                );
                (
                    StatusCode::OK,
                    [(header::SET_COOKIE, user_token_cookie(&state, &new_token))],
                    axum::Json(json!({
                        "success": true,
                        "message": "Token rotated. Other devices and the game will need to log in again.",
                    })),
                )
                    .into_response()
            }
            None => (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response(),
        }
    })
    .await
}

/// POST /userdash/api/logoutAll (alias revokeToken) –
/// odvolání tokenu a odhlášení všude (dávka 4): token se
/// zrotuje na hodnotu, kterou nikdo nezná, herní session
/// skončí a cookie se smaže. Znovu se jde přihlásit
/// e-mailem a ověřovacím kódem (userdash) nebo ve hře.
async fn logout_all(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::UNAUTHORIZED, "Not logged in").into_response();
        };
        let mayhem_id = user.mayhem_id.clone();
        if super::common::rotate_player_credentials(&state, &user).is_none() {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        crate::verification::audit(
            &state,
            "player_token_revoke",
            "userdash",
            mayhem_id.as_deref(),
            "revoked",
        );
        (
            StatusCode::OK,
            [(
                header::SET_COOKIE,
                format!(
                    "userToken=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                    cookie_secure_suffix(&state)
                ),
            )],
            axum::Json(json!({
                "success": true,
                "message": "Logged out everywhere. Log in again with your e-mail code.",
            })),
        )
            .into_response()
    })
    .await
}

async fn logout(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "userToken=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            ),
        )],
        "Logged you out",
    )
        .into_response()
}

async fn send_code(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(raw_email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let email = crate::verification::normalize_email(&raw_email);
    if !crate::verification::valid_email(&email) {
        return (StatusCode::BAD_REQUEST, "Invalid email").into_response();
    }
    let user = {
        let db = state.db.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || db.user_by_email(&email).ok().flatten())
            .await
            .ok()
            .flatten()
    };
    let Some(user) = user else {
        return (
            StatusCode::BAD_REQUEST,
            "Could not find a user with the email",
        )
            .into_response();
    };
    if let Some(retry_after) = crate::rate_limit::check_code_email_limit(&state, &email) {
        tracing::warn!("rate limit ověřovacích kódů pro e-mail překročen (userdash sendCode)");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(
                header::RETRY_AFTER,
                retry_after.as_secs().max(1).to_string(),
            )],
            "Too many requests",
        )
            .into_response();
    }
    match crate::verification::send_code(&state, &email).await {
        Ok(delivery) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "userdash",
                user.mayhem_id.as_deref(),
                delivery.audit_result(),
            );
            // Překlep originálu zachován kvůli kompatibilitě.
            (StatusCode::OK, "Sendt code").into_response()
        }
        Err(crate::verification::VerificationError::Unconfigured) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "userdash",
                user.mayhem_id.as_deref(),
                "unconfigured",
            );
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Verification code delivery is not configured",
            )
                .into_response()
        }
        Err(err) => {
            crate::verification::audit(
                &state,
                "verification_code_send",
                "userdash",
                user.mayhem_id.as_deref(),
                "failed",
            );
            (StatusCode::BAD_GATEWAY, err.to_string()).into_response()
        }
    }
}

async fn get_account_info(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => {
            let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
            let access = state.db.player_access(&mayhem_id).unwrap_or_default();
            let tos_version = state.config.public_tos_required_version();
            axum::Json(json!({
                "username": user.user_name,
                "email": user.user_email,
                "mayhemId": user.mayhem_id,
                "avatarsEnabled": state.config.avatars_enabled,
                "hasAvatar": state.config.avatars_enabled
                    && crate::avatar::has_avatar(&state.config.data_directory, &mayhem_id),
                "avatarUrl": if state.config.avatars_enabled {
                    Some(format!("/avatar/{mayhem_id}"))
                } else {
                    None
                },
                "avatarStatus": access.avatar_status,
                "avatarPending": crate::avatar::has_pending_avatar(
                    &state.config.data_directory,
                    &mayhem_id,
                ),
                "tosRequired": tos_version.is_some(),
                "tosVersion": tos_version,
                "tosAccepted": tos_version
                    .is_none_or(|version| access.tos_accepted(version)),
                "dashboardMode": resolve_mode(&state, &headers, &mayhem_id).as_str(),
                "dashboardModeDefault": state.config.userdash_default_mode.as_str(),
            }))
            .into_response()
        }
        None => (StatusCode::BAD_REQUEST, "No user found with that token").into_response(),
    })
    .await
}

/// POST /userdash/api/uploadAvatar (multipart pole `avatar`) –
/// nahraje vlastní avatar hráče. Jen PNG/JPEG/WebP podle
/// magic bytes, max. 1 MiB; ukládá se do
/// `data/<mayhemId>/avatar.<ext>` (zálohy ho vezmou samy).
/// Ve veřejném režimu navíc: přijaté TOS, cooldown změny
/// (`public_avatar_cooldown_secs`, 429 + Retry-After),
/// dekódovatelný obrázek v bezpečných limitech a při
/// `public_avatar_moderation_enabled` fronta ke schválení
/// moderátorem (do té doby platí starý/výchozí avatar).
/// Mimo veřejný režim platí avatar hned jako dosud.
async fn upload_avatar(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    if !state.config.avatars_enabled {
        return (StatusCode::FORBIDDEN, "Avatars are disabled").into_response();
    }
    let mut avatar_bytes: Option<Bytes> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "multipart upload avataru selhal");
                return (StatusCode::BAD_REQUEST, "Upload failed").into_response();
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        match field.bytes().await {
            Ok(bytes) => {
                if name == "avatar" {
                    if bytes.len() > crate::avatar::MAX_AVATAR_BYTES {
                        return (StatusCode::PAYLOAD_TOO_LARGE, "Avatar file is too large")
                            .into_response();
                    }
                    avatar_bytes = Some(bytes);
                }
            }
            Err(err) => {
                tracing::warn!(%err, "čtení multipart pole avataru selhalo");
                return (StatusCode::BAD_REQUEST, "Upload failed").into_response();
            }
        }
    }
    let Some(bytes) = avatar_bytes else {
        return (StatusCode::BAD_REQUEST, "No avatar uploaded").into_response();
    };
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let public = state.config.public_mode_enabled;
        if public {
            let access = state.db.player_access(&mayhem_id).unwrap_or_default();
            if access.banned || !access.is_approved() {
                return (StatusCode::FORBIDDEN, "Account is not approved").into_response();
            }
            if let Some(version) = state.config.public_tos_required_version()
                && !access.tos_accepted(version)
            {
                return (
                    StatusCode::FORBIDDEN,
                    "Terms of service must be accepted first (see /public)",
                )
                    .into_response();
            }
            // Cooldown změny avataru (jen veřejný režim).
            let cooldown = state.config.public_avatar_cooldown_secs;
            if cooldown > 0
                && let Some(updated_at) = access.avatar_updated_at
            {
                let elapsed = now_secs().saturating_sub(updated_at);
                if elapsed >= 0 && (elapsed as u64) < cooldown {
                    let retry_after = cooldown - elapsed as u64;
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [(header::RETRY_AFTER, retry_after.to_string())],
                        "Avatar change cooldown, try again later",
                    )
                        .into_response();
                }
            }
            // Ve veřejném režimu jen skutečně dekódovatelný
            // obrázek v bezpečných limitech rozměrů.
            if !crate::avatar::avatar_decodable(&bytes) {
                return (
                    StatusCode::BAD_REQUEST,
                    "Unsupported avatar format (PNG, JPEG or WebP only)",
                )
                    .into_response();
            }
        }
        let moderated = public && state.config.public_avatar_moderation_enabled;
        let stored = if moderated {
            crate::avatar::store_pending_avatar(&state.config.data_directory, &mayhem_id, &bytes)
        } else {
            crate::avatar::store_avatar(&state.config.data_directory, &mayhem_id, &bytes)
        };
        match stored {
            Ok(_kind) => {
                let status = if moderated { "pending" } else { "approved" };
                if let Err(err) = state.db.set_avatar_upload(&mayhem_id, status, now_secs()) {
                    tracing::error!(%err, mayhem_id, "záznam stavu avataru selhal");
                }
                audit(
                    &state,
                    &AdminIdentity::system(),
                    if moderated {
                        "avatar_upload_pending"
                    } else {
                        "avatar_upload_approved"
                    },
                    &format!(
                        "mayhemId={mayhem_id} mode={}",
                        if moderated { "moderation" } else { "immediate" }
                    ),
                );
                if moderated {
                    (
                        StatusCode::OK,
                        "Avatar uploaded and waiting for moderator approval",
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, "Avatar uploaded").into_response()
                }
            }
            Err(crate::avatar::AvatarError::TooLarge) => {
                (StatusCode::PAYLOAD_TOO_LARGE, "Avatar file is too large").into_response()
            }
            Err(
                crate::avatar::AvatarError::UnsupportedFormat | crate::avatar::AvatarError::Empty,
            ) => (
                StatusCode::BAD_REQUEST,
                "Unsupported avatar format (PNG, JPEG or WebP only)",
            )
                .into_response(),
            Err(err) => {
                tracing::error!(%err, "uložení avataru selhalo");
                (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
            }
        }
    })
    .await
}

/// POST /userdash/api/deleteAvatar – smaže vlastní avatar,
/// hráč pak zase dostává výchozí obrázek s iniciálou.
async fn delete_avatar(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.config.avatars_enabled {
        return (StatusCode::FORBIDDEN, "Avatars are disabled").into_response();
    }
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        crate::avatar::delete_avatar(&state.config.data_directory, &mayhem_id);
        crate::avatar::delete_pending_avatar(&state.config.data_directory, &mayhem_id);
        let _ = state
            .db
            .set_avatar_moderation(&mayhem_id, "approved", "player", now_secs());
        audit(
            &state,
            &AdminIdentity::system(),
            "avatar_deleted",
            &format!("mayhemId={mayhem_id}"),
        );
        (StatusCode::OK, "Avatar deleted").into_response()
    })
    .await
}

async fn change_username(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let Some(username) = str_field(&body, "username") else {
        return (StatusCode::BAD_REQUEST, "Missing field: username").into_response();
    };
    blocking(move || {
        let Some(token) = cookie_value(&headers, "userToken") else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        if user_from_cookie(&state, &headers).is_none() {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        match state.db.update_username_by_token(&token, &username) {
            Ok(_) => (StatusCode::OK, "Updated username").into_response(),
            Err(err) => {
                if err.to_string().contains("UNIQUE constraint failed") {
                    (StatusCode::BAD_REQUEST, "Username already in use").into_response()
                } else {
                    tracing::error!(%err, "changeUsername selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        }
    })
    .await
}

async fn change_email(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = json_body(&body);
    let Some(raw_email) = str_field(&body, "email") else {
        return (StatusCode::BAD_REQUEST, "Missing field: email").into_response();
    };
    let email = crate::verification::normalize_email(&raw_email);
    if !crate::verification::valid_email(&email) {
        return (StatusCode::BAD_REQUEST, "Invalid email").into_response();
    }
    blocking(move || {
        let Some(token) = cookie_value(&headers, "userToken") else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        match state.db.update_email_by_token(&token, &email) {
            Ok(_) => {
                // Adresář hráče přejmenuj na nový
                // <email>--<mayhemId>; selhání migrace
                // změnu e-mailu neruší, zkusí se při startu.
                if let Some(mayhem_id) = &user.mayhem_id {
                    crate::app::migrate_one_player_folder(
                        &state.config,
                        &state.db,
                        Some(&email),
                        mayhem_id,
                        user.land_save_path.as_deref(),
                        user.currency_save_path.as_deref(),
                    );
                }
                (StatusCode::OK, "Updated email").into_response()
            }
            Err(err) => {
                if err.to_string().contains("UNIQUE constraint failed") {
                    (StatusCode::BAD_REQUEST, "Email already in use").into_response()
                } else {
                    tracing::error!(%err, "changeEmail selhal");
                    (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
                }
            }
        }
    })
    .await
}

async fn delete_account(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let wipe_email = user_from_cookie(&state, &headers)
        .and_then(|u| u.user_email)
        .filter(|e| !e.trim().is_empty());
    let wipe_state = state.clone();
    let response = blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        if let Err(err) = state.db.delete_user_by_mayhem_id(&mayhem_id) {
            tracing::error!(%err, "deleteAccount selhal");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
        }
        if let Some(dir) = crate::mayhem_id::player_dir(&state.config.data_directory, &mayhem_id)
            && dir.exists()
            && let Err(err) = std::fs::remove_dir_all(&dir)
        {
            tracing::warn!(%err, ?dir, "smazání dat účtu selhalo");
        }
        state.town_cache.invalidate(&mayhem_id);
        (
            StatusCode::OK,
            [(
                header::SET_COOKIE,
                format!(
                    "userToken=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                    cookie_secure_suffix(&state)
                ),
            )],
            "Deleted user",
        )
            .into_response()
    })
    .await;
    if response.status() == StatusCode::OK
        && let Some(email) = wipe_email
    {
        tokio::spawn(async move {
            crate::tsto::wipe_notice(&wipe_state, &email, "player").await;
        });
    }
    response
}

async fn upload_town(
    State(state): State<AppState>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let (_fields, town) = match read_town_upload(multipart).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let Some(bytes) = town else {
        return (StatusCode::BAD_REQUEST, "No town uploaded").into_response();
    };
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let Some(path) = crate::mayhem_id::resolve_player_file(
            &state.config.data_directory,
            &mayhem_id,
            "land",
            user.land_save_path.as_deref(),
        ) else {
            return (StatusCode::BAD_REQUEST, "Invalid mayhemId").into_response();
        };
        if user.land_save_path.as_deref() != Some(path.to_string_lossy().as_ref()) {
            let _ = state
                .db
                .update_land_save_path(&mayhem_id, &path.to_string_lossy());
        }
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
            Ok(_backup) => (StatusCode::OK, "Town uploaded").into_response(),
            Err(response) => response,
        }
    })
    .await
}

#[derive(serde::Deserialize)]
struct ExportTownQuery {
    format: Option<String>,
}

async fn export_town(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ExportTownQuery>,
) -> Response {
    let format = query.format;
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        match crate::mayhem_id::resolve_player_file(
            &state.config.data_directory,
            &mayhem_id,
            "land",
            user.land_save_path.as_deref(),
        ) {
            Some(path) => export_town_file_as(&state, &mayhem_id, &path, format.as_deref()),
            None => (StatusCode::INTERNAL_SERVER_ERROR, "Land not found").into_response(),
        }
    })
    .await
}

/// Max. hráčů v žebříčku.
const LEADERBOARD_LIMIT: usize = 50;

/// Úroveň hráče z land dat: `userData.level`, jinak
/// `friendData.level`. Když land chybí/nejde dekódovat/úroveň
/// v něm není, vrací zástupnou úroveň 1 (nové město) – viz
/// README. Land se jen čte, nikdy nemění.
pub(crate) fn land_level(state: &AppState, mayhem_id: &str, land_save_path: Option<&str>) -> i64 {
    use prost::Message;
    let Some(path) = crate::mayhem_id::resolve_player_file(
        &state.config.data_directory,
        mayhem_id,
        "land",
        land_save_path,
    ) else {
        return 1;
    };
    let Ok(bytes) = state.town_cache.read(mayhem_id, &path) else {
        return 1;
    };
    let Ok(land) = crate::proto::data::LandMessage::decode(&bytes[..]) else {
        return 1;
    };
    if let Some(level) = land.user_data.and_then(|u| u.level).filter(|l| *l > 0) {
        return i64::from(level);
    }
    if let Some(level) = land.friend_data.and_then(|f| f.level).filter(|l| *l > 0) {
        return i64::from(level);
    }
    1
}

/// GET /userdash/api/leaderboard – žebříček hráčů pro user
/// dashboard: jen jméno + úroveň (žádné e-maily ani MayhemId),
/// seřazeno podle úrovně sestupně, pak podle jména. Jen pro
/// přihlášené; při `leaderboard_enabled = false` vrací
/// `enabled: false` a prázdný seznam (žádná data).
async fn leaderboard(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        if user_from_cookie(&state, &headers).is_none() {
            return (StatusCode::BAD_REQUEST, "No user found with that token").into_response();
        }
        if !state.config.leaderboard_enabled {
            return axum::Json(json!({"enabled": false, "players": []})).into_response();
        }
        let players = match state.db.leaderboard_players() {
            Ok(players) => players,
            Err(err) => {
                tracing::error!(%err, "žebříček: dotaz na hráče selhal");
                return (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response();
            }
        };
        let mut entries: Vec<(String, i64)> = players
            .iter()
            .map(|(name, mayhem_id, land_path)| {
                (
                    name.clone(),
                    land_level(&state, mayhem_id, land_path.as_deref()),
                )
            })
            .collect();
        entries.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
        entries.truncate(LEADERBOARD_LIMIT);
        let avatars_enabled = state.config.avatars_enabled;
        let players: Vec<Value> = entries
            .into_iter()
            .enumerate()
            .map(|(index, (username, level))| {
                // Avatar přes jméno, ne MayhemId – žebříček
                // MayhemId záměrně neposílá (viz výše).
                let avatar_url = avatars_enabled
                    .then(|| format!("/avatar/u/{}", percent_encode_path(&username)));
                json!({
                    "rank": index + 1,
                    "username": username,
                    "level": level,
                    "avatarUrl": avatar_url,
                })
            })
            .collect();
        axum::Json(json!({"enabled": true, "players": players})).into_response()
    })
    .await
}

/// Percent-encoding jednoho segmentu cesty (jméno hráče
/// v URL avataru žebříčku).
fn percent_encode_path(segment: &str) -> String {
    let mut out = String::new();
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// GET /userdash/api/currencies – vlastní zůstatky měn
/// přihlášeného hráče (editor měn je vždy zapnutý).
/// Hráč se bere jen z cookie session, nikdy z parametru.
async fn currencies(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => axum::Json(currency_balances(&state, &user)).into_response(),
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"success": false, "error": "Not logged in"})),
        )
            .into_response(),
    })
    .await
}

/// POST /userdash/api/currencies/update – úprava vlastních
/// měn. Případné mayhemId v těle se ignoruje, cílem je
/// vždy přihlášený hráč. Rate limit 30 úprav / 10 minut
/// na hráče, každá změna jde do audit logu (role player).
async fn currencies_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"success": false, "error": "Not logged in"})),
            )
                .into_response();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let retry_after = state
            .currency_rate_limiter
            .lock()
            .expect("currency rate limiter mutex je otrávený")
            .check(
                &format!("currency-user:{mayhem_id}"),
                30,
                std::time::Duration::from_secs(10 * 60),
            );
        if let Some(retry_after) = retry_after {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().max(1).to_string())],
                axum::Json(json!({"success": false, "error": "Too many currency changes"})),
            )
                .into_response();
        }
        match apply_currency_update(&state, &user, &body) {
            Ok((mut balances, change)) => {
                let actor = format!(
                    "player:{mayhem_id} ({})",
                    user.user_name.clone().unwrap_or_default()
                );
                if let Err(err) = state.db.insert_audit_log(
                    &actor,
                    "player",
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
                    now_secs(),
                ) {
                    tracing::error!(%err, "zápis do audit logu selhal");
                }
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

/// GET /userdash/api/town-editor – vlastní inventář,
/// questy a kolekce přihlášeného hráče. Hráč se bere
/// jen z cookie session, nikdy z parametru.
async fn town_editor(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => axum::Json(town_editor_state(&state, &user)).into_response(),
        None => not_logged_in(),
    })
    .await
}

/// POST /userdash/api/town-editor/update – úprava
/// vlastního inventáře/questů/kolekcí. Případné
/// mayhemId v těle se ignoruje, cílem je vždy
/// přihlášený hráč. Rate limit 30 úprav / 10 minut
/// na hráče, každá změna jde do audit logu (role player).
async fn town_editor_update(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return not_logged_in();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let retry_after = state
            .currency_rate_limiter
            .lock()
            .expect("currency rate limiter mutex je otrávený")
            .check(
                &format!("town-editor-user:{mayhem_id}"),
                30,
                std::time::Duration::from_secs(10 * 60),
            );
        if let Some(retry_after) = retry_after {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().max(1).to_string())],
                axum::Json(json!({"success": false, "error": "Too many town editor changes"})),
            )
                .into_response();
        }
        match apply_town_editor_update(&state, &user, &body) {
            Ok((mut editor_state, change)) => {
                let actor = format!(
                    "player:{mayhem_id} ({})",
                    user.user_name.clone().unwrap_or_default()
                );
                if let Err(err) = state.db.insert_audit_log(
                    &actor,
                    "player",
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
                    now_secs(),
                ) {
                    tracing::error!(%err, "zápis do audit logu selhal");
                }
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

/// GET /userdash/api/town-history – přehled verzí
/// vlastního města přihlášeného hráče. Hráč se bere jen
/// z cookie session, nikdy z parametru.
async fn town_history(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || match user_from_cookie(&state, &headers) {
        Some(user) => axum::Json(town_history_state(&state, &user)).into_response(),
        None => not_logged_in(),
    })
    .await
}

/// POST /userdash/api/town-history/restore – návrat
/// k dřívější verzi vlastního města. Případné mayhemId
/// v těle se ignoruje, cílem je vždy přihlášený hráč
/// a verze se hledá jen v jeho historii, takže cizí ID
/// verze neprojde. Rate limit 10 obnov / 10 minut na
/// hráče, každá obnova jde do audit logu (role player).
/// Když je hráč ve hře, vyžaduje se potvrzení navíc
/// (`confirmOnline`, viz apply_town_history_restore).
async fn town_history_restore(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    blocking(move || {
        let Some(user) = user_from_cookie(&state, &headers) else {
            return not_logged_in();
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        let retry_after = state
            .currency_rate_limiter
            .lock()
            .expect("currency rate limiter mutex je otrávený")
            .check(
                &format!("town-history-user:{mayhem_id}"),
                10,
                std::time::Duration::from_secs(10 * 60),
            );
        if let Some(retry_after) = retry_after {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().max(1).to_string())],
                axum::Json(json!({"success": false, "error": "Too many town restores"})),
            )
                .into_response();
        }
        match apply_town_history_restore(&state, &user, &body) {
            Ok((mut history_state, restore)) => {
                let actor = format!(
                    "player:{mayhem_id} ({})",
                    user.user_name.clone().unwrap_or_default()
                );
                if let Err(err) = state.db.insert_audit_log(
                    &actor,
                    "player",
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
                    now_secs(),
                ) {
                    tracing::error!(%err, "zápis do audit logu selhal");
                }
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

fn not_logged_in() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(json!({"success": false, "error": "Not logged in"})),
    )
        .into_response()
}

/// GET /userdash/api/town-viewer/towns – města pro výběr
/// v town vieweru: vlastní + přijatí přátelé (accepted
/// v obou směrech), jméno, úroveň a stav města. Pending
/// pozvánky se neukazují, e-maily se neposílají.
async fn town_viewer_towns(State(state): State<AppState>, headers: HeaderMap) -> Response {
    blocking(move || {
        let Some(me) = user_from_cookie(&state, &headers) else {
            return not_logged_in();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        if let Some(retry_after) = state.town_viewer_guard.check_rate(
            &format!("town-viewer-user:{my_mayhem}"),
            crate::town_viewer_guard::USER_VIEW_LIMIT_PER_MINUTE,
        ) {
            return town_viewer_rate_limited_response(retry_after);
        }
        let mut towns = vec![town_viewer_summary(
            &state,
            &my_mayhem,
            me.user_name.as_deref(),
            me.land_save_path.as_deref(),
            true,
        )];
        match state.db.accepted_town_friends(&my_mayhem) {
            Ok(friends) => {
                for friend in friends {
                    let Some(mayhem_id) = friend.mayhem_id.as_deref() else {
                        continue;
                    };
                    towns.push(town_viewer_summary(
                        &state,
                        mayhem_id,
                        friend.user_name.as_deref(),
                        friend.land_save_path.as_deref(),
                        false,
                    ));
                }
            }
            Err(err) => {
                tracing::error!(%err, "seznam měst přátel pro town viewer selhal");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"success": false, "error": "Internal error"})),
                )
                    .into_response();
            }
        }
        axum::Json(json!({"success": true, "towns": towns})).into_response()
    })
    .await
}

#[derive(Debug, serde::Deserialize)]
struct TownLayoutQuery {
    #[serde(rename = "mayhemId")]
    mayhem_id: Option<String>,
}

/// GET /userdash/api/town-layout[?mayhemId=…] – rozložení
/// města pro town viewer. Hráč se bere jen z cookie
/// session; bez mayhemId (nebo s vlastním) vlastní město,
/// s cizím jen město přijatého přítele (accepted v obou
/// směrech), jinak 403. Prohlížení nezapisuje herní
/// návštěvu (FriendVisits) ani audit – jen čtení.
async fn town_layout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<TownLayoutQuery>,
) -> Response {
    blocking(move || {
        let Some(me) = user_from_cookie(&state, &headers) else {
            return not_logged_in();
        };
        let my_mayhem = me.mayhem_id.clone().unwrap_or_default();
        if let Some(retry_after) = state.town_viewer_guard.check_rate(
            &format!("town-viewer-user:{my_mayhem}"),
            crate::town_viewer_guard::USER_VIEW_LIMIT_PER_MINUTE,
        ) {
            return town_viewer_rate_limited_response(retry_after);
        }
        let target_id = query
            .mayhem_id
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| my_mayhem.clone());
        if target_id == my_mayhem {
            return match town_layout_json(&state, &me) {
                Ok(mut value) => {
                    value["isSelf"] = json!(true);
                    axum::Json(value).into_response()
                }
                Err(TownViewerBusy) => town_viewer_busy_response(),
            };
        }
        let allowed = state
            .db
            .is_accepted_friend_either_way(&my_mayhem, &target_id)
            .unwrap_or_else(|err| {
                tracing::error!(%err, "kontrola přátelství pro town viewer selhala");
                false
            });
        if !allowed {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({
                    "success": false,
                    "error": "Only your own town and accepted friends' towns can be viewed"
                })),
            )
                .into_response();
        }
        match state.db.user_by_mayhem_id(&target_id) {
            Ok(Some(friend)) => match town_layout_json(&state, &friend) {
                Ok(mut value) => {
                    value["isSelf"] = json!(false);
                    axum::Json(value).into_response()
                }
                Err(TownViewerBusy) => town_viewer_busy_response(),
            },
            _ => (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"success": false, "error": "No such player"})),
            )
                .into_response(),
        }
    })
    .await
}

pub fn router() -> Router<AppState> {
    let account_api = Router::new()
        .route("/signup", post(signup))
        .route("/login", post(login))
        .route("/logout", post(logout))
        .route("/rotateToken", post(rotate_token))
        .route("/logoutAll", post(logout_all))
        .route("/revokeToken", post(logout_all))
        .route("/sendCode", post(send_code))
        .route("/getAccountInfo", get(get_account_info))
        .route("/mode", post(set_mode))
        .route("/currencies", get(currencies))
        .route("/town-layout", get(town_layout))
        .route("/town-viewer/towns", get(town_viewer_towns))
        .route("/currencies/update", post(currencies_update))
        .route("/town-editor", get(town_editor))
        .route("/town-editor/update", post(town_editor_update))
        .route("/town-history", get(town_history))
        .route("/town-history/restore", post(town_history_restore))
        .route("/leaderboard", get(leaderboard))
        .route("/changeUsername", post(change_username))
        .route("/changeEmail", post(change_email))
        .route("/deleteAccount", post(delete_account))
        .route("/uploadTown", post(upload_town))
        .route("/exportTown", get(export_town))
        .route("/deleteAvatar", post(delete_avatar))
        .layer(axum::extract::DefaultBodyLimit::max(52_428_800));
    // Upload avataru má vlastní, mnohem menší limit těla
    // (1 MiB obrázek + multipart režie).
    let avatar_api = Router::new()
        .route("/uploadAvatar", post(upload_avatar))
        .layer(axum::extract::DefaultBodyLimit::max(
            crate::avatar::MAX_AVATAR_BYTES + 65_536,
        ));
    let account_api = account_api.merge(avatar_api);
    Router::new()
        .route("/", get(index))
        .route("/townviewer", get(townviewer_page))
        .route("/login", get(login_page))
        .route("/signup", get(signup_page))
        .nest("/api", super::dashboard_api::router().merge(account_api))
}
