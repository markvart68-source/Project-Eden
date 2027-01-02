//! Veřejný režim (dávka 4): veřejný dashboard, registrace
//! hráčů a town uploader pod `/public`.
//!
//! Celý režim je volitelný a ve výchozím stavu vypnutý
//! (`public_mode_enabled = false`): všechny endpointy pak
//! vrací stejné 404 jako neznámá cesta a chování serveru se
//! nemění. Při zapnutí se ven posílají jen bezpečné údaje
//! (název serveru, online stav, počty, verze a žebříček
//! jmen/úrovní schválených hráčů) – nikdy e-maily, tokeny,
//! MayhemId ani cesty k souborům.
//!
//! Registrace vytváří běžný hráčský účet (stejné ID/tokeny
//! jako userdash signup); při `public_require_approval`
//! účet čeká ve stavu `pending`, dokud ho moderátor/admin
//! v dashboardu neschválí (do té doby se nepřihlásí do hry
//! ani nenahraje město). Town uploader vyžaduje přihlášení
//! cookie user dashboardu (`userToken`), schválený
//! a nezabanovaný účet; město se validuje přes
//! [`crate::town_store`] (přes `write_town_file`: validace,
//! záloha původního, atomický zápis), neplatné město se
//! odmítne a původní zůstane beze změny.
//!
//! Podmínky použití (TOS): při neprázdné
//! `public_tos_version` musí hráč aktuální verzi přijmout
//! při registraci a před uploadem města/avataru
//! i přihlášením do hry (účet s e-mailem); přijetí
//! (verze + čas) se ukládá do `PlayerAccess` a audituje
//! bez citlivých dat. Změna verze vynutí nové přijetí
//! přes `POST /public/api/terms/accept` (cookie
//! user dashboardu), text a verzi vrací
//! `GET /public/api/terms`. Úplné právní šablony
//! v češtině a angličtině servírují `/public/terms`
//! a `/public/privacy` (`?lang=en` pro angličtinu).
//!
//! Ochrana proti zneužití: rate limity na čtení, registraci
//! i upload (config `rate_limit_public_*`, 0 = vypnuto),
//! honeypot pole v registraci, generické chybové odpovědi
//! (neprozrazují, jestli e-mail/jméno existuje), limit
//! velikosti města a audit log registrací i uploadů
//! (bez e-mailů a tokenů). Bezpečnostní hlavičky včetně CSP
//! přidává stejný middleware jako dashboardům
//! (viz [`super::security_headers`]).

use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, Extension, FromRequest, Multipart, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde_json::{Value, json};

use super::common::{blocking, now_secs};
use super::dashboard::{AdminIdentity, audit, cookie_value};
use super::dashboard_api::{read_town_upload, validate_town_bytes, write_town_file};
use crate::app::AppState;
use crate::db::UserRecord;
use crate::legal::{LegalDocument, LegalLanguage};

const HOUR: Duration = Duration::from_secs(3600);
const MINUTE: Duration = Duration::from_secs(60);
/// Max. hráčů ve veřejném žebříčku.
const PUBLIC_PLAYERS_LIMIT: usize = 50;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(index))
        .route("/api/status", get(api_status))
        .route("/api/players", get(api_players))
        .route("/api/register", post(register))
        .route("/terms", get(terms_page))
        .route("/privacy", get(privacy_page))
        .route("/api/terms", get(api_terms))
        .route("/api/terms/accept", post(terms_accept))
        .route("/api/town/upload", post(town_upload))
}

/// Vypnutý veřejný režim = stejné 404 jako neznámá cesta.
fn disabled() -> Response {
    (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response()
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (
        status,
        axum::Json(json!({ "success": false, "error": message })),
    )
        .into_response()
}

fn client_ip(
    state: &AppState,
    headers: &HeaderMap,
    connect_info: Option<&Extension<ConnectInfo<SocketAddr>>>,
) -> String {
    crate::rate_limit::client_ip(
        headers,
        connect_info.map(|ext| &ext.0),
        &state.config.trusted_proxies,
    )
}

/// Rate limit veřejných endpointů. `kind` rozlišuje čtení,
/// registraci a upload, `extra` volitelně hráče (upload).
/// Vrací `Some(429 odpověď)` při překročení.
fn rate_limited(
    state: &AppState,
    kind: &str,
    ip: &str,
    extra: Option<&str>,
    limit: u32,
    window: Duration,
) -> Option<Response> {
    let key = match extra {
        Some(extra) => format!("public-{kind}:{ip}:{extra}"),
        None => format!("public-{kind}:{ip}"),
    };
    let retry_after = state
        .public_rate_limiter
        .lock()
        .expect("public rate limiter mutex je otrávený")
        .check(&key, limit, window)?;
    tracing::warn!(kind, "rate limit veřejného režimu překročen, vracím 429");
    let retry_secs = retry_after.as_secs().max(1).to_string();
    Some(
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, retry_secs)],
            axum::Json(json!({
                "success": false,
                "error": "Too many requests, try again later",
            })),
        )
            .into_response(),
    )
}

fn read_rate_limited(
    state: &AppState,
    headers: &HeaderMap,
    connect_info: Option<&Extension<ConnectInfo<SocketAddr>>>,
) -> Option<Response> {
    rate_limited(
        state,
        "read",
        &client_ip(state, headers, connect_info),
        None,
        state.config.rate_limit_public_per_minute,
        MINUTE,
    )
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Veřejný žebříček: jen jméno + úroveň schválených,
/// nezabanovaných hráčů. Žádné e-maily ani MayhemId.
fn public_players(state: &AppState) -> Vec<Value> {
    if !state.config.leaderboard_enabled {
        return Vec::new();
    }
    let access: std::collections::HashMap<String, crate::db::PlayerAccess> = state
        .db
        .all_player_access()
        .unwrap_or_default()
        .into_iter()
        .map(|a| (a.mayhem_id.clone(), a))
        .collect();
    let players = match state.db.leaderboard_players() {
        Ok(players) => players,
        Err(err) => {
            tracing::error!(%err, "veřejný žebříček: dotaz na hráče selhal");
            return Vec::new();
        }
    };
    let mut entries: Vec<(String, i64)> = players
        .iter()
        .filter(|(_, mayhem_id, _)| {
            access
                .get(mayhem_id)
                .is_none_or(|a| !a.banned && a.is_approved())
        })
        .map(|(name, mayhem_id, land_path)| {
            (
                name.clone(),
                super::userdash::land_level(state, mayhem_id, land_path.as_deref()),
            )
        })
        .collect();
    entries.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
    });
    entries.truncate(PUBLIC_PLAYERS_LIMIT);
    entries
        .into_iter()
        .enumerate()
        .map(|(index, (username, level))| {
            json!({ "rank": index + 1, "username": username, "level": level })
        })
        .collect()
}

fn status_json(state: &AppState) -> Value {
    let online = state.running.load(Ordering::Relaxed);
    json!({
        "success": true,
        "serverName": state.config.server_name,
        "online": online,
        "playersOnline": state.sessions.active_player_count(),
        "totalPlayers": state.db.user_count().unwrap_or(0),
        "version": env!("CARGO_PKG_VERSION"),
        "registrationEnabled": state.config.public_registration_enabled,
        "requireApproval": state.config.public_require_approval,
        "townUploadEnabled": state.config.public_town_upload_enabled,
        "townUploadRequireApproval": state.config.public_town_upload_require_approval,
        "tosVersion": state.config.public_tos_required_version(),
        "tosRequired": state.config.public_tos_required_version().is_some(),
        "privacyVersion": state.config.public_privacy_version,
        "termsUrl": "/public/terms",
        "privacyUrl": "/public/privacy",
    })
}

/// GET /public – veřejný dashboard (HTML). Jen bezpečné
/// údaje; formuláře registrace a uploadu města volají
/// JSON API níže.
async fn index(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if let Some(response) = read_rate_limited(&state, &headers, connect_info.as_ref()) {
        return response;
    }
    blocking(move || {
        let name = escape_html(&state.config.server_name);
        let online = state.running.load(Ordering::Relaxed);
        let (state_label, state_color) = if online {
            ("Online", "#2e7d32")
        } else {
            ("Offline", "#c62828")
        };
        let players_online = state.sessions.active_player_count();
        let total_players = state.db.user_count().unwrap_or(0);
        let mut rows = String::new();
        for player in public_players(&state) {
            rows.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                player["rank"],
                escape_html(player["username"].as_str().unwrap_or_default()),
                player["level"]
            ));
        }
        if rows.is_empty() {
            rows = "<tr><td colspan=\"3\">Zatím žádní hráči.</td></tr>".to_owned();
        }
        // Podmínky použití: text + verze z konfigurace,
        // checkbox při registraci a tlačítko přijetí pro
        // už přihlášeného hráče (nová verze podmínek).
        let tos_version = state
            .config
            .public_tos_required_version()
            .map(str::to_owned);
        let terms = match &tos_version {
            Some(version) => format!(
                "<h2>Podmínky použití (verze {})</h2><p>{}</p>\
                 <p>Už máš účet? Přihlas se v <a href=\"/userdash/login\">user dashboardu</a> \
                 a přijmi aktuální verzi: <button id=\"terms-accept\" type=\"button\">\
                 Přijímám podmínky</button></p><p id=\"terms-result\"></p>",
                escape_html(version),
                escape_html(&state.config.public_tos_text),
            ) + "<p><a href=\"/public/terms\">Úplné podmínky používání</a> ·                  <a href=\"/public/privacy\">Zásady soukromí</a> ·                  <a href=\"/public/terms?lang=en\">Terms of Use</a> ·                  <a href=\"/public/privacy?lang=en\">Privacy Policy</a></p>",
            None => "<h2>Podmínky a soukromí</h2><p>                 <a href=\"/public/terms\">Podmínky používání</a> ·                  <a href=\"/public/privacy\">Zásady soukromí</a> ·                  <a href=\"/public/terms?lang=en\">Terms of Use</a> ·                  <a href=\"/public/privacy?lang=en\">Privacy Policy</a></p>"
                .to_owned(),
        };
        let registration = if state.config.public_registration_enabled {
            let approval_note = if state.config.public_require_approval {
                "<p>Nový účet musí nejdřív schválit moderátor.</p>"
            } else {
                ""
            };
            let tos_checkbox = if tos_version.is_some() {
                "<label><input name=\"acceptTerms\" type=\"checkbox\" required> \
                 Souhlasím s <a href=\"/public/terms\" target=\"_blank\" rel=\"noopener\">podmínkami použití</a> \
                 a beru na vědomí <a href=\"/public/privacy\" target=\"_blank\" rel=\"noopener\">zásady soukromí</a>.</label>"
            } else {
                ""
            };
            format!(
                "<h2>Registrace</h2>{approval_note}\
                 <form id=\"register-form\">\
                 <label>E-mail <input name=\"email\" type=\"email\" required maxlength=\"254\"></label>\
                 <label>Jméno hráče (volitelné) <input name=\"username\" maxlength=\"32\"></label>\
                 {tos_checkbox}\
                 <input name=\"website\" tabindex=\"-1\" autocomplete=\"off\" style=\"display:none\">\
                 <button type=\"submit\">Registrovat</button></form>\
                 <p id=\"register-result\"></p>"
            )
        } else {
            "<h2>Registrace</h2><p>Registrace je momentálně uzavřená.</p>".to_owned()
        };
        let upload = if state.config.public_town_upload_enabled {
            "<h2>Nahrát město</h2>\
             <p>Nejdřív se přihlas v <a href=\"/userdash/login\">user dashboardu</a>, \
             pak vyber soubor města (.land nebo .pb).</p>\
             <form id=\"upload-form\" enctype=\"multipart/form-data\">\
             <input name=\"town\" type=\"file\" accept=\".land,.pb\" required>\
             <button type=\"submit\">Nahrát město</button></form>\
             <p id=\"upload-result\"></p>"
                .to_owned()
        } else {
            String::new()
        };
        let html = format!(
            "<!DOCTYPE html>\n<html lang=\"cs\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
             <title>{name} – veřejný dashboard</title>\n\
             <style>body{{font-family:system-ui,sans-serif;margin:2rem auto;max-width:40rem;padding:0 1rem}}\
             .dot{{display:inline-block;width:.8rem;height:.8rem;border-radius:50%;background:{state_color}}}\
             table{{border-collapse:collapse}}td,th{{padding:.3rem 1rem .3rem 0;text-align:left}}\
             label{{display:block;margin:.5rem 0}}</style>\n</head>\n<body>\n\
             <h1>{name}</h1>\n\
             <p><span class=\"dot\"></span> <strong>{state_label}</strong> · \
             připojení hráči: {players_online} · celkem hráčů: {total_players} · \
             verze {version}</p>\n\
             <h2>Hráči</h2>\n<table><tr><th>#</th><th>Jméno</th><th>Úroveň</th></tr>{rows}</table>\n\
             {terms}\n{registration}\n{upload}\n\
             <script>\n\
             const reg=document.getElementById('register-form');\n\
             if(reg)reg.addEventListener('submit',async e=>{{e.preventDefault();\
             const f=new FormData(reg);\
             const r=await fetch('/public/api/register',{{method:'POST',headers:{{'content-type':'application/json'}},\
             body:JSON.stringify({{email:f.get('email'),username:f.get('username'),website:f.get('website'),\
             acceptTerms:!!f.get('acceptTerms'),tosVersion:{tos_js}}})}});\
             const d=await r.json().catch(()=>({{}}));\
             document.getElementById('register-result').textContent=r.ok?\
             (d.status==='pending'?'Účet vytvořen, čeká na schválení moderátorem.':'Účet vytvořen. Přihlas se v user dashboardu.'):\
             (d.error||'Registrace selhala.');}});\n\
             const up=document.getElementById('upload-form');\
             if(up)up.addEventListener('submit',e=>{{e.preventDefault();\
             const out=document.getElementById('upload-result');\
             const btn=up.querySelector('button');\
             const file=up.querySelector('input[name=town]').files[0];\
             const label='Nahrávám '+(file?file.name:'město');\
             btn.disabled=true;out.textContent=label+'…';\
             const xhr=new XMLHttpRequest();\
             xhr.open('POST','/public/api/town/upload');\
             xhr.upload.onprogress=ev=>{{if(ev.lengthComputable)\
             out.textContent=label+'… '+Math.round(ev.loaded/ev.total*100)+' %';}};\
             xhr.onload=()=>{{btn.disabled=false;\
             let d={{}};try{{d=JSON.parse(xhr.responseText);}}catch(_z){{}}\
             out.textContent=(xhr.status>=200&&xhr.status<300)\
             ?(d.pending?'Město nahráno, čeká na schválení.':'Hotovo: město nahráno.')\
             :('Nepovedlo se: '+(d.error||'Upload selhal.'));}};\
             xhr.onerror=()=>{{btn.disabled=false;\
             out.textContent='Nepovedlo se: upload selhal (síť).';}};\
             xhr.send(new FormData(up));}});\
             const ta=document.getElementById('terms-accept');\n\
             if(ta)ta.addEventListener('click',async ()=>{{\
             const r=await fetch('/public/api/terms/accept',{{method:'POST',headers:{{'content-type':'application/json'}},\
             body:JSON.stringify({{tosVersion:{tos_js}}})}});\
             const d=await r.json().catch(()=>({{}}));\
             document.getElementById('terms-result').textContent=r.ok?'Podmínky přijaty.':(d.error||'Přijetí selhalo – jsi přihlášený v user dashboardu?');}});\n\
             </script>\n</body>\n</html>\n",
            version = env!("CARGO_PKG_VERSION"),
            tos_js = tos_version
                .as_deref()
                .map(|v| serde_json::to_string(v).unwrap_or_else(|_| "null".to_owned()))
                .unwrap_or_else(|| "null".to_owned()),
        );
        Html(html).into_response()
    })
    .await
}

/// GET /public/api/status – bezpečný veřejný stav serveru.
async fn api_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if let Some(response) = read_rate_limited(&state, &headers, connect_info.as_ref()) {
        return response;
    }
    blocking(move || axum::Json(status_json(&state)).into_response()).await
}

/// GET /public/api/players – veřejný žebříček (jméno+úroveň).
async fn api_players(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if let Some(response) = read_rate_limited(&state, &headers, connect_info.as_ref()) {
        return response;
    }
    blocking(move || {
        axum::Json(json!({ "success": true, "players": public_players(&state) })).into_response()
    })
    .await
}

fn valid_email(email: &str) -> bool {
    let email = email.trim();
    if email.len() > 254 || email.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !local.starts_with('.')
        && !local.ends_with('.')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn valid_username(username: &str) -> bool {
    (3..=32).contains(&username.chars().count())
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// POST /public/api/register {email, username?, website?}
/// Vytvoří hráčský účet. Odpověď nikdy neobsahuje token ani
/// e-mail a při kolizi neprozradí, co přesně existuje.
async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    body: Bytes,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if !state.config.public_registration_enabled {
        return json_error(StatusCode::FORBIDDEN, "Registration is closed");
    }
    if !state.running.load(Ordering::Relaxed) {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Server is offline");
    }
    let ip = client_ip(&state, &headers, connect_info.as_ref());
    if let Some(response) = rate_limited(
        &state,
        "register",
        &ip,
        None,
        state.config.rate_limit_public_registration_per_hour,
        HOUR,
    ) {
        return response;
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    // Honeypot: člověk skryté pole nevyplní, bot ano.
    if body
        .get("website")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.trim().is_empty())
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Registration could not be completed",
        );
    }
    let email = body
        .get("email")
        .and_then(Value::as_str)
        .map(|v| v.trim().to_lowercase())
        .filter(|v| valid_email(v));
    let Some(email) = email else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid e-mail address");
    };
    let username = match body.get("username").and_then(Value::as_str) {
        Some(value) if !value.trim().is_empty() => {
            let value = value.trim().to_owned();
            if !valid_username(&value) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Username must be 3-32 characters: letters, digits, _ - .",
                );
            }
            Some(value)
        }
        _ => None,
    };
    // TOS: aktuální verze musí být přijatá už při
    // registraci (checkbox na /public posílá acceptTerms
    // a verzi, kterou hráč viděl).
    let tos_version = state
        .config
        .public_tos_required_version()
        .map(str::to_owned);
    if let Some(version) = &tos_version {
        let accepted = body.get("acceptTerms").and_then(Value::as_bool) == Some(true);
        let seen_version = body.get("tosVersion").and_then(Value::as_str);
        if !accepted || seen_version.is_some_and(|seen| seen.trim() != version) {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({
                    "success": false,
                    "error": "Terms of service must be accepted",
                    "code": "tos_required",
                    "tosVersion": version,
                })),
            )
                .into_response();
        }
    }
    blocking(move || {
        // Generická kolize: neprozrazovat existenci účtu.
        let email_taken = matches!(state.db.user_by_email(&email), Ok(Some(_)));
        let name_taken = username.as_deref().is_some_and(|name| {
            matches!(state.db.user_by_username(name), Ok(Some(_)))
        });
        if email_taken || name_taken {
            return json_error(
                StatusCode::CONFLICT,
                "Registration could not be completed",
            );
        }
        for _ in 0..3 {
            let (user_id, mayhem_id) = match state
                .db
                .next_user_ids(state.config.starting_uid, &state.config.starting_mid)
            {
                Ok(ids) => ids,
                Err(err) => {
                    tracing::error!(%err, "veřejná registrace: přidělení ID selhalo");
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
                }
            };
            let user_name = username.clone().unwrap_or_else(|| {
                let local: String = email
                    .split('@')
                    .next()
                    .unwrap_or("player")
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                    .take(20)
                    .collect();
                let local = if local.is_empty() {
                    "player".to_owned()
                } else {
                    local
                };
                let suffix: u16 = rand::rng().random();
                format!("{local}_{suffix:04x}")
            });
            let Some(player_dir) = crate::mayhem_id::player_dir_for_email(
                &state.config.data_directory,
                Some(&email),
                &mayhem_id,
            )
            else {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Invalid generated mayhemId",
                );
            };
            let land_path = player_dir.join(format!("{mayhem_id}.land"));
            let currency_path = player_dir.join(format!("{mayhem_id}.currency"));
            let user = UserRecord {
                mayhem_id: Some(mayhem_id.clone()),
                user_id: Some(user_id),
                user_name: Some(user_name.clone()),
                user_email: Some(email.clone()),
                user_access_token: Some(super::connect::generate_token("AT", user_id)),
                user_access_code: Some(super::connect::generate_token("AC", user_id)),
                land_save_path: Some(land_path.to_string_lossy().replace('\\', "/")),
                currency_save_path: Some(currency_path.to_string_lossy().replace('\\', "/")),
                ..Default::default()
            };
            match state.db.insert_user(&user) {
                Ok(()) => {
                    // Město podle new_player_town_template
                    // (dávka 5) + měna; šablonu cizího města
                    // veřejná registrace nikdy nekopíruje,
                    // režim copy tu znamená minimální šablonu.
                    let land_bytes = match state.config.new_player_town_template {
                        crate::config::NewPlayerTownTemplate::Empty => Vec::new(),
                        _ => crate::land_wire::minimal_town_bytes(&mayhem_id, Some(&user_name)),
                    };
                    if let Err(err) = std::fs::create_dir_all(&player_dir)
                        .map_err(|e| e.to_string())
                        .and_then(|()| {
                            crate::town_store::atomic_write(&land_path, &land_bytes)
                                .map_err(|e| e.to_string())
                        })
                        .and_then(|()| {
                            crate::currency_store::load(
                                &mayhem_id,
                                &currency_path,
                                state.config.starting_donuts,
                            )
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                        })
                    {
                        tracing::warn!(%err, mayhem_id, "veřejná registrace: inicializace dat selhala");
                    }
                    let status = if state.config.public_require_approval {
                        if let Err(err) = state.db.set_player_approval(
                            &mayhem_id,
                            "pending",
                            "public-registration",
                            now_secs(),
                        ) {
                            tracing::error!(%err, mayhem_id, "nastavení pending stavu selhalo");
                        }
                        "pending"
                    } else {
                        "approved"
                    };
                    if let Some(version) = &tos_version {
                        if let Err(err) =
                            state.db.record_tos_acceptance(&mayhem_id, version, now_secs())
                        {
                            tracing::error!(%err, mayhem_id, "záznam přijetí TOS selhal");
                        } else {
                            audit(
                                &state,
                                &AdminIdentity::system(),
                                "tos_accept",
                                &format!("mayhemId={mayhem_id} version={version} source=register"),
                            );
                        }
                    }
                    crate::rewards::grant_welcome_donuts(&state, &user);
                    audit(
                        &state,
                        &AdminIdentity::system(),
                        "public_register",
                        &format!("mayhemId={mayhem_id} status={status}"),
                    );
                    return (
                        StatusCode::CREATED,
                        axum::Json(json!({
                            "success": true,
                            "status": status,
                            "username": user_name,
                        })),
                    )
                        .into_response();
                }
                Err(err) => {
                    let message = err.to_string();
                    if message.contains("UNIQUE constraint failed") {
                        // Kolize e-mailu/jména/ID: u ID zkusit
                        // znovu, jinak generická odpověď níže.
                        continue;
                    }
                    tracing::error!(%err, "veřejná registrace: vložení uživatele selhalo");
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
                }
            }
        }
        json_error(StatusCode::CONFLICT, "Registration could not be completed")
    })
    .await
}

/// POST /public/api/town/upload (multipart pole `town`,
/// cookie `userToken` z user dashboardu). Město se validuje
/// přes town_store; neplatné se odmítne a původní zůstane.
async fn town_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    request: Request,
) -> Response {
    // Multipart se parsuje až po kontrolách níže, aby
    // vypnutý režim vracel 404 a nepřihlášený 401 i bez
    // platného multipart těla.
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if !state.config.public_town_upload_enabled {
        return json_error(StatusCode::FORBIDDEN, "Town upload is disabled");
    }
    if !state.running.load(Ordering::Relaxed) {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "Server is offline");
    }
    // Přihlášení před čtením těla: nepřihlášený upload tělo
    // vůbec nemusí posílat celé.
    let Some(token) = cookie_value(&headers, "userToken") else {
        return json_error(StatusCode::UNAUTHORIZED, "Not logged in");
    };
    let user = {
        let db = state.db.clone();
        tokio::task::spawn_blocking(move || db.user_by_access_token(&token).ok().flatten())
            .await
            .unwrap_or(None)
    };
    let Some(user) = user else {
        return json_error(StatusCode::UNAUTHORIZED, "Not logged in");
    };
    let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
    let ip = client_ip(&state, &headers, connect_info.as_ref());
    if let Some(response) = rate_limited(
        &state,
        "upload",
        &ip,
        Some(&mayhem_id),
        state.config.rate_limit_public_upload_per_hour,
        HOUR,
    ) {
        return response;
    }
    let multipart = match Multipart::from_request(request, &state).await {
        Ok(multipart) => multipart,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Upload failed"),
    };
    let (_fields, town) = match read_town_upload(multipart).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    let Some(bytes) = town else {
        return json_error(StatusCode::BAD_REQUEST, "No town uploaded");
    };
    blocking(move || {
        let access = match state.db.player_access(&mayhem_id) {
            Ok(access) => access,
            Err(err) => {
                tracing::error!(%err, mayhem_id, "upload města: dotaz na přístup selhal");
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        if access.banned || !access.is_approved() {
            return json_error(
                StatusCode::FORBIDDEN,
                "Account is not approved for town upload",
            );
        }
        if let Some(version) = state.config.public_tos_required_version()
            && !access.tos_accepted(version)
        {
            return (
                StatusCode::FORBIDDEN,
                axum::Json(json!({
                    "success": false,
                    "error": "Terms of service must be accepted first",
                    "code": "tos_required",
                    "tosVersion": version,
                })),
            )
                .into_response();
        }
        let path = match user.land_save_path.as_deref().filter(|p| !p.is_empty()) {
            Some(path) => std::path::PathBuf::from(path),
            None => {
                let Some(path) =
                    crate::mayhem_id::player_file(&state.config.data_directory, &mayhem_id, "land")
                else {
                    return json_error(StatusCode::BAD_REQUEST, "Invalid mayhemId");
                };
                let _ = state
                    .db
                    .update_land_save_path(&mayhem_id, &path.to_string_lossy());
                path
            }
        };
        // Dávka 6: schvalování veřejného uploadu – město
        // se hned nepřepíše, ale zařadí do pending fronty
        // ke schválení adminem (validace proběhne hned,
        // aby neplatný soubor frontu neplnil).
        if state.config.public_town_upload_require_approval {
            if validate_town_bytes(&bytes).is_err() {
                return json_error(StatusCode::BAD_REQUEST, "Invalid town file");
            }
            let base_hash = std::fs::read(&path)
                .ok()
                .filter(|current| !current.is_empty())
                .map(|current| crate::town_safety::sha256_hex(&current));
            return match crate::town_safety::enqueue_pending(
                &state.config.data_directory,
                &mayhem_id,
                &bytes,
                crate::town_safety::PendingSource::PublicUpload,
                base_hash,
                state.config.town_pending_limits(),
            ) {
                Ok(entry) => {
                    audit(
                        &state,
                        &AdminIdentity::system(),
                        "public_town_upload_pending",
                        &format!(
                            "mayhemId={mayhem_id} pendingId={} bytes={}",
                            entry.id,
                            bytes.len()
                        ),
                    );
                    axum::Json(json!({
                        "success": true,
                        "pending": true,
                        "pendingId": entry.id,
                        "message": "Town uploaded and waiting for approval",
                    }))
                    .into_response()
                }
                Err(crate::town_safety::PendingError::QueueFull(_)) => {
                    json_error(StatusCode::CONFLICT, "Town upload queue is full")
                }
                Err(crate::town_safety::PendingError::Invalid(_)) => {
                    json_error(StatusCode::BAD_REQUEST, "Invalid town file")
                }
                Err(err) => {
                    tracing::error!(%err, mayhem_id, "zařazení města do pending fronty selhalo");
                    json_error(StatusCode::INTERNAL_SERVER_ERROR, "Town upload failed")
                }
            };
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
            Ok(_backup) => {
                audit(
                    &state,
                    &AdminIdentity::system(),
                    "public_town_upload",
                    &format!("mayhemId={mayhem_id} bytes={}", bytes.len()),
                );
                axum::Json(json!({ "success": true, "message": "Town uploaded" })).into_response()
            }
            Err(response) => {
                // write_town_file vrací textové chyby importu;
                // pro veřejné API je přelož na JSON tvar.
                let status = response.status();
                if status == StatusCode::BAD_REQUEST {
                    json_error(status, "Invalid town file")
                } else {
                    json_error(status, "Town upload failed")
                }
            }
        }
    })
    .await
}

#[derive(serde::Deserialize)]
struct LegalQuery {
    lang: Option<String>,
}

/// Jednoduché bezpečné vykreslení právní šablony z Markdownu:
/// nadpisy, odstavce, seznamy a citace. Veškerý text se
/// escapuje, žádné externí assety ani CDN.
fn render_legal_markdown(markdown: &str) -> String {
    let mut html = String::new();
    let mut in_list = false;
    for raw_line in markdown.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            if in_list {
                html.push_str("</ul>");
                in_list = false;
            }
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            if !in_list {
                html.push_str("<ul>");
                in_list = true;
            }
            html.push_str(&format!("<li>{}</li>", escape_html(item)));
            continue;
        }
        if in_list {
            html.push_str("</ul>");
            in_list = false;
        }
        if let Some(heading) = line.strip_prefix("# ") {
            html.push_str(&format!("<h1>{}</h1>", escape_html(heading)));
        } else if let Some(heading) = line.strip_prefix("## ") {
            html.push_str(&format!("<h2>{}</h2>", escape_html(heading)));
        } else if let Some(quote) = line.strip_prefix("> ") {
            html.push_str(&format!("<blockquote>{}</blockquote>", escape_html(quote)));
        } else {
            html.push_str(&format!("<p>{}</p>", escape_html(line)));
        }
    }
    if in_list {
        html.push_str("</ul>");
    }
    html
}

async fn legal_page(
    state: AppState,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    query: LegalQuery,
    document: LegalDocument,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    if let Some(response) = read_rate_limited(&state, &headers, connect_info.as_ref()) {
        return response;
    }
    blocking(move || {
        let language = LegalLanguage::from_query(query.lang.as_deref());
        let text = crate::legal::document_text(&state.config, document, language);
        let title = match (document, language) {
            (LegalDocument::Terms, LegalLanguage::Czech) => "Podmínky používání",
            (LegalDocument::Terms, LegalLanguage::English) => "Terms of Use",
            (LegalDocument::Privacy, LegalLanguage::Czech) => "Zásady soukromí",
            (LegalDocument::Privacy, LegalLanguage::English) => "Privacy Policy",
        };
        let body = render_legal_markdown(&text);
        let html = format!(
            "<!DOCTYPE html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
             <title>{title} – Project Eden</title>\n\
             <style>body{{font-family:system-ui,sans-serif;margin:2rem auto;max-width:46rem;padding:0 1rem;line-height:1.55}}\
             blockquote{{border-left:.25rem solid #888;margin-left:0;padding-left:1rem}}\
             nav a{{margin-right:1rem}}</style>\n</head>\n<body>\n\
             <nav><a href=\"/public\">Project Eden</a>\
             <a href=\"/public/terms\">Podmínky</a>\
             <a href=\"/public/privacy\">Soukromí</a>\
             <a href=\"/public/terms?lang=en\">Terms</a>\
             <a href=\"/public/privacy?lang=en\">Privacy</a></nav>\n\
             {body}\n</body>\n</html>\n",
            language.code(),
        );
        Html(html).into_response()
    })
    .await
}

/// GET /public/terms – úplné podmínky použití (CS/EN).
async fn terms_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<LegalQuery>,
) -> Response {
    legal_page(state, headers, connect_info, query, LegalDocument::Terms).await
}

/// GET /public/privacy – úplné zásady soukromí (CS/EN).
async fn privacy_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    Query(query): Query<LegalQuery>,
) -> Response {
    legal_page(state, headers, connect_info, query, LegalDocument::Privacy).await
}

/// GET /public/api/terms – aktuální verze a text podmínek
/// použití. S cookie user dashboardu navíc `accepted`
/// (přijal přihlášený hráč právě tuhle verzi?) a čas
/// přijetí. Bez e-mailů/tokenů.
async fn api_terms(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> Response {
    if !state.config.public_mode_enabled {
        // Signup stránka user dashboardu se na podmínky ptá
        // vždy; vypnutý veřejný režim = podmínky nejsou
        // vyžadované, ne 404 (chyba v konzoli prohlížeče).
        return axum::Json(json!({
            "success": true,
            "required": false,
            "version": Value::Null,
            "text": "",
            "accepted": Value::Null,
            "acceptedAt": Value::Null,
            "privacyVersion": Value::Null,
            "termsUrl": Value::Null,
            "privacyUrl": Value::Null,
            "effectiveDate": Value::Null,
        }))
        .into_response();
    }
    if let Some(response) = read_rate_limited(&state, &headers, connect_info.as_ref()) {
        return response;
    }
    blocking(move || {
        let version = state.config.public_tos_required_version();
        let mut accepted = Value::Null;
        let mut accepted_at = Value::Null;
        if let Some(token) = cookie_value(&headers, "userToken")
            && let Ok(Some(user)) = state.db.user_by_access_token(&token)
            && let Some(mayhem_id) = user.mayhem_id.as_deref()
            && let Ok(access) = state.db.player_access(mayhem_id)
        {
            accepted = json!(version.is_none_or(|v| access.tos_accepted(v)));
            accepted_at = json!(access.tos_accepted_at);
        }
        axum::Json(json!({
            "success": true,
            "required": version.is_some(),
            "version": version,
            "text": state.config.public_tos_text,
            "accepted": accepted,
            "acceptedAt": accepted_at,
            "privacyVersion": state.config.public_privacy_version,
            "termsUrl": "/public/terms",
            "privacyUrl": "/public/privacy",
            "effectiveDate": state.config.public_legal_effective_date,
            "operatorName": state.config.public_operator_name,
            "operatorContact": state.config.public_operator_contact,
            "operatorJurisdiction": state.config.public_operator_jurisdiction,
        }))
        .into_response()
    })
    .await
}

/// POST /public/api/terms/accept {tosVersion?} – přijetí
/// aktuální verze podmínek přihlášeným hráčem (cookie
/// `userToken`). Ukládá verzi a čas, audit `tos_accept`
/// bez citlivých dat. Verze v těle, pokud je poslaná,
/// musí sedět s aktuální (hráč přijímá to, co viděl).
async fn terms_accept(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<Extension<ConnectInfo<SocketAddr>>>,
    body: Bytes,
) -> Response {
    if !state.config.public_mode_enabled {
        return disabled();
    }
    let ip = client_ip(&state, &headers, connect_info.as_ref());
    if let Some(response) = rate_limited(
        &state,
        "terms",
        &ip,
        None,
        state.config.rate_limit_public_per_minute,
        MINUTE,
    ) {
        return response;
    }
    let Some(token) = cookie_value(&headers, "userToken") else {
        return json_error(StatusCode::UNAUTHORIZED, "Not logged in");
    };
    let body: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    blocking(move || {
        let Some(version) = state.config.public_tos_required_version() else {
            return axum::Json(json!({
                "success": true,
                "required": false,
                "accepted": true,
            }))
            .into_response();
        };
        let version = version.to_owned();
        if body
            .get("tosVersion")
            .and_then(Value::as_str)
            .is_some_and(|seen| seen.trim() != version)
        {
            return (
                StatusCode::CONFLICT,
                axum::Json(json!({
                    "success": false,
                    "error": "Terms version changed, reload the terms",
                    "code": "tos_version_changed",
                    "tosVersion": version,
                })),
            )
                .into_response();
        }
        let user = match state.db.user_by_access_token(&token) {
            Ok(Some(user)) => user,
            Ok(None) => return json_error(StatusCode::UNAUTHORIZED, "Not logged in"),
            Err(err) => {
                tracing::error!(%err, "přijetí TOS: dotaz na hráče selhal");
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        let mayhem_id = user.mayhem_id.clone().unwrap_or_default();
        match state
            .db
            .record_tos_acceptance(&mayhem_id, &version, now_secs())
        {
            Ok(access) => {
                audit(
                    &state,
                    &AdminIdentity::system(),
                    "tos_accept",
                    &format!("mayhemId={mayhem_id} version={version} source=public"),
                );
                axum::Json(json!({
                    "success": true,
                    "required": true,
                    "version": version,
                    "accepted": true,
                    "acceptedAt": access.tos_accepted_at,
                }))
                .into_response()
            }
            Err(err) => {
                tracing::error!(%err, mayhem_id, "záznam přijetí TOS selhal");
                json_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}
