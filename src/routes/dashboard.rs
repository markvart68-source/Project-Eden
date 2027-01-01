//! Modul 21 · Admin dashboard.
//!
//! Náhrada za `src/routes/dashboardRoutes/dashboard.controller.js`
//! a Pug šablony `views/admin-dashboard` (askama šablony v
//! `templates/dashboard/`). Cesty jsou kompatibilní: `/dashboard`,
//! `/dashboard/{event,users,players,savefiles,backups,config,logs}`,
//! `POST /dashboard/login|logout`, assety pod `/dashboard/assets/`.
//!
//! Přihlášení je e-mailem a heslem (argon2 hash v tabulce
//! `AdminAccount`), volitelně s druhým faktorem TOTP (6místný kód
//! z autentizační aplikace, případně jednorázový záložní kód);
//! 2FA i heslo má každý účet vlastní. Účtů může být víc s rolemi
//! `admin` (vše), `moderator` (jen čtení + bezpečné akce:
//! ban/whitelist, donuty, reset timerů, event, vytvoření zálohy;
//! nesmí konfiguraci, restore/mazání, hromadné akce,
//! start/stop/restart, aktualizace ani správu účtů – vynuceno
//! na serveru, 403) a `town_operator` (jen města: prohlížení,
//! editor, analýza, export/import, historie a její obnova,
//! plus vlastní účet; bez účtů hráčů, tokenů, SQL konzole
//! a konfigurace). Stávající účet z doby před rolemi je po
//! migraci první admin. Další účty zakládá admin v sekci
//! Zabezpečení pozvánkou: jednorázový odkaz
//! `/dashboard/invite?token=…` (platnost 7 dní, v DB jen hash
//! tokenu), heslo si pozvaný nastaví sám. Posledního admina
//! nelze smazat ani degradovat a vlastní roli/účet si admin
//! sám nezmění. Při prvním spuštění bez účtu dashboard nabídne
//! setup; setup endpoint funguje, jen dokud žádný účet
//! neexistuje. Cookie po přihlášení obsahuje náhodný
//! server-side session token (HttpOnly, SameSite=Strict,
//! platnost 48 h); role se při každém požadavku čte z DB,
//! takže smazání/degradace účtu platí okamžitě i pro existující
//! session. Neúspěšná přihlášení omezuje rate limiter (zámek
//! IP i e-mailu).
//!
//! `admin_key` z konfigurace zůstává jen pro API klienty přes
//! hlavičku `x-admin-key` (skripty, metriky) a má práva plného
//! admina; přihlášení klíčem v prohlížeči ani původní cookie
//! `adminKey` už nefunguje. Nouzový reset: `admin_reset = true`
//! v config.toml při startu smaže VŠECHNY účty dashboardu
//! a nabídne nový setup (viz README).
//!
//! Jazyk (čeština výchozí / angličtina) a vzhled
//! (automaticky podle systému / světlý / tmavý) se volí
//! přepínačem v menu a drží v cookies `dash_lang`
//! a `dash_theme` (viz [`super::dashboard_ui`]).

use std::time::{Duration, Instant};

use askama::Template;
use axum::Router;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use rand::RngExt;
use serde::Deserialize;
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::common::{blocking, now_secs};
use super::dashboard_ui::{Lang, Ui};
use crate::admin_auth;
use crate::admin_auth::AdminRole;
use crate::app::AppState;
use crate::db::{AdminAccount, AdminAccountChange};

pub const ADMIN_SESSION_COOKIE: &str = "adminSession";
const ADMIN_PENDING_COOKIE: &str = "adminPending2fa";
/// Cookie důvěryhodného zařízení 2FA (opt-in po TOTP,
/// v DB jen hash tokenu, viz `AdminTrustedDevice`).
const ADMIN_TRUSTED_COOKIE: &str = "adminTrustedDevice";
const ADMIN_SESSION_TTL: Duration = Duration::from_secs(48 * 3600);
const PENDING_2FA_TTL: Duration = Duration::from_secs(5 * 60);

/// Porovnání v konstantním čase (délka se prozradí, obsah ne).
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Hodnota cookie podle jména z hlavičky `Cookie`.
pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=')
            && key == name
            && !value.is_empty()
        {
            return Some(value.to_owned());
        }
    }
    None
}

/// Příznak `Secure` pro cookies dashboardů: jen při zapnutém
/// HTTPS (`https_enabled`), jinak by cookie přes lokální HTTP
/// nefungovala. Při HTTPS se proto do dashboardu přihlašuje
/// přes HTTPS adresu; přes HTTP prohlížeč cookie nepošle.
pub fn cookie_secure_suffix(state: &AppState) -> &'static str {
    if state.config.https_enabled {
        "; Secure"
    } else {
        ""
    }
}

fn admin_key_matches(state: &AppState, candidate: &str) -> bool {
    !state.config.admin_key.is_empty()
        && constant_time_eq(candidate.as_bytes(), state.config.admin_key.as_bytes())
}

/// Kdo požadavek posílá: aktér pro audit log + jeho role.
/// E-mail přihlášeného účtu, `x-admin-key` pro API klienty
/// (plný admin), nebo `system` pro automatické akce.
/// Nikdy samotný klíč ani token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminIdentity {
    pub actor: String,
    /// `None` jen pro `system` (audit role `system`).
    pub role: Option<AdminRole>,
}

impl AdminIdentity {
    pub fn account(email: &str, role: AdminRole) -> Self {
        Self {
            actor: email.to_owned(),
            role: Some(role),
        }
    }

    pub fn admin_key() -> Self {
        Self {
            actor: "x-admin-key".to_owned(),
            role: Some(AdminRole::Admin),
        }
    }

    pub fn system() -> Self {
        Self {
            actor: "system".to_owned(),
            role: None,
        }
    }

    pub fn is_full_admin(&self) -> bool {
        self.role.is_some_and(AdminRole::is_admin)
    }

    /// Admin/moderátor (ne town operator).
    pub fn is_staff(&self) -> bool {
        self.role.is_some_and(AdminRole::is_staff)
    }

    pub fn is_town_operator(&self) -> bool {
        self.role.is_some_and(AdminRole::is_town_operator)
    }

    /// Role pro audit log
    /// (`admin`/`moderator`/`town_operator`/`system`).
    pub fn role_str(&self) -> &'static str {
        match self.role {
            Some(role) => role.as_str(),
            None => "system",
        }
    }
}

/// Identita z session cookie: e-mail se ověří proti DB, takže
/// smazaný účet i čekající pozvánka session okamžitě ztrácí
/// a role je vždy aktuální (degradace platí hned).
fn session_identity(state: &AppState, headers: &HeaderMap) -> Option<AdminIdentity> {
    let session = cookie_value(headers, ADMIN_SESSION_COOKIE)?;
    let email = {
        let mut sessions = state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený");
        sessions.retain(|_, (created, _)| created.elapsed() < ADMIN_SESSION_TTL);
        sessions.get(&session).map(|(_, email)| email.clone())?
    };
    match state.db.admin_account_by_email(&email) {
        Ok(Some(account)) if !account.invite_pending => {
            Some(AdminIdentity::account(&account.email, account.role))
        }
        Ok(_) => {
            state
                .admin_sessions
                .lock()
                .expect("admin sessions mutex je otrávený")
                .remove(&session);
            None
        }
        Err(err) => {
            tracing::error!(%err, "čtení účtu dashboardu selhalo");
            None
        }
    }
}

/// Identita požadavku: přihlášený účet (session cookie),
/// případně `x-admin-key` pro API klienty (plný admin).
/// Platný klíč přebije moderátorskou session.
pub fn admin_identity(state: &AppState, headers: &HeaderMap) -> Option<AdminIdentity> {
    let session = session_identity(state, headers);
    if session.as_ref().is_some_and(AdminIdentity::is_full_admin) {
        return session;
    }
    if let Some(key) = headers.get("x-admin-key").and_then(|v| v.to_str().ok())
        && admin_key_matches(state, key)
    {
        return Some(AdminIdentity::admin_key());
    }
    session
}

/// Je požadavek od staff účtu dashboardu (admin
/// i moderátor, NE town operator), nebo s platným
/// `x-admin-key`? Pro čtení a bezpečné akce; plný admin
/// viz [`require_full_admin`], města včetně town
/// operatora viz [`require_town_access`].
pub fn is_admin(state: &AppState, headers: &HeaderMap) -> bool {
    admin_identity(state, headers).is_some_and(|identity| identity.is_staff())
}

/// Smí požadavek pracovat s městy? Staff i town operator
/// (a `x-admin-key` jako plný admin).
pub fn can_access_towns(state: &AppState, headers: &HeaderMap) -> bool {
    admin_identity(state, headers).is_some()
}

/// 401 odpověď admin API ve formátu originálu.
pub fn admin_unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, "Invalid or Empty Key").into_response()
}

/// 403 pro přihlášeného moderátora na akci jen pro admina.
pub fn admin_forbidden() -> Response {
    (
        StatusCode::FORBIDDEN,
        "Forbidden: this action requires the admin role",
    )
        .into_response()
}

/// Vyžaduje staff účet (admin/moderátor) nebo
/// `x-admin-key`. Town operator dostane 403.
pub fn require_staff(state: &AppState, headers: &HeaderMap) -> Result<AdminIdentity, Response> {
    match admin_identity(state, headers) {
        Some(identity) if identity.is_staff() => Ok(identity),
        Some(_) => Err(admin_forbidden()),
        None => Err(admin_unauthorized()),
    }
}

/// Vyžaduje přihlášený účet libovolné role (včetně town
/// operatora) nebo `x-admin-key` – pro vlastní účet
/// (heslo, 2FA) v sekci Zabezpečení.
pub fn require_account(state: &AppState, headers: &HeaderMap) -> Result<AdminIdentity, Response> {
    admin_identity(state, headers).ok_or_else(admin_unauthorized)
}

/// Vyžaduje přístup k městům: staff, town operator, nebo
/// `x-admin-key`. Pro savefiles/town endpointy.
pub fn require_town_access(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminIdentity, Response> {
    admin_identity(state, headers).ok_or_else(admin_unauthorized)
}

/// Vyžaduje plného admina, nebo town operatora: akce nad
/// městy, které dřív směl jen admin (import města, obnova
/// z historie). Moderátor je získat nesmí.
pub fn require_town_write(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminIdentity, Response> {
    match admin_identity(state, headers) {
        Some(identity) if identity.is_full_admin() || identity.is_town_operator() => Ok(identity),
        Some(_) => Err(admin_forbidden()),
        None => Err(admin_unauthorized()),
    }
}

/// Vyžaduje plného admina (role `admin`, nebo `x-admin-key`):
/// konfigurace, restore/mazání, hromadné akce, start/stop/
/// restart, aktualizace, správa účtů. Moderátor dostane 403,
/// nepřihlášený 401 jako dosud.
pub fn require_full_admin(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminIdentity, Response> {
    match admin_identity(state, headers) {
        Some(identity) if identity.is_full_admin() => Ok(identity),
        Some(_) => Err(admin_forbidden()),
        None => Err(admin_unauthorized()),
    }
}

/// Kdo akci provedl, pro audit log (aktér + role).
/// Bez přihlášení `unknown` bez role.
pub fn admin_actor(state: &AppState, headers: &HeaderMap) -> AdminIdentity {
    admin_identity(state, headers).unwrap_or(AdminIdentity {
        actor: "unknown".to_owned(),
        role: None,
    })
}

/// Zápis do audit logu admin akcí (tabulka `AdminAuditLog`
/// v `users.db`, zobrazení na `/dashboard/audit`) včetně
/// aktéra a jeho role. Best effort: selhání zápisu akci
/// nezruší, jen se zaloguje. `detail` nesmí obsahovat
/// citlivá data (hesla, kódy, secrety, tokeny).
pub fn audit(state: &AppState, actor: &AdminIdentity, action: &str, detail: &str) {
    if let Err(err) =
        state
            .db
            .insert_audit_log(&actor.actor, actor.role_str(), action, detail, now_secs())
    {
        tracing::error!(%err, action, "zápis do audit logu selhal");
    }
}

fn render<T: Template>(template: T) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(err) => {
            tracing::error!(%err, "render dashboard šablony selhal");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "dashboard/login.html")]
struct LoginPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/setup.html")]
struct SetupPage {
    ui: Ui,
}

/// Jedna položka průvodce prvním spuštěním na hlavní
/// stránce dashboardu.
pub struct ChecklistItem {
    pub label: String,
    pub done: bool,
    pub detail: String,
    /// Odkaz na stránku, kde se položka řeší (prázdné = bez odkazu).
    pub link: String,
    pub link_label: String,
}

#[derive(Template)]
#[template(path = "dashboard/general.html")]
struct GeneralPage {
    ui: Ui,
    checklist: Vec<ChecklistItem>,
    checklist_all_done: bool,
    /// Varování z konfigurace (viz `diagnostics::config_warnings`)
    /// v jazyce dashboardu.
    config_warnings: Vec<String>,
    /// Start/stop a aktualizace smí jen plný admin;
    /// moderátorovi se tlačítka nezobrazí (API vrací 403).
    is_full_admin: bool,
}

#[derive(Template)]
#[template(path = "dashboard/invite.html")]
struct InvitePage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/event.html")]
struct EventPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/users.html")]
struct UsersPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/players.html")]
struct PlayersPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/savefiles.html")]
struct SavefilesPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/backups.html")]
struct BackupsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/config.html")]
struct ConfigPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/logs.html")]
struct LogsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/console.html")]
struct ConsolePage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/security.html")]
struct SecurityPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/audit.html")]
struct AuditPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/bulk.html")]
struct BulkPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/logins.html")]
struct LoginsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/database.html")]
struct DatabasePage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/gamedata.html")]
struct GameDataPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/dlc.html")]
struct DlcPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/mods.html")]
struct ModsPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/townviewer.html")]
struct TownViewerPage {
    ui: Ui,
}

struct CommandRow {
    usage: String,
    description: &'static str,
    example: String,
    destructive: bool,
    search: String,
}

struct CommandGroup {
    category: &'static str,
    commands: Vec<CommandRow>,
}

#[derive(Template)]
#[template(path = "dashboard/commands.html")]
struct CommandsPage {
    ui: Ui,
    groups: Vec<CommandGroup>,
}

#[derive(Template)]
#[template(path = "dashboard/crashes.html")]
struct CrashesPage {
    ui: Ui,
}

#[derive(Template)]
#[template(path = "dashboard/clientcrashes.html")]
struct ClientCrashesPage {
    ui: Ui,
}

/// Stránka statistik: SVG grafy se generují na serveru
/// (viz [`crate::stats`]), bez JS knihoven.
#[derive(Template)]
#[template(path = "dashboard/stats.html")]
struct StatsPage {
    ui: Ui,
    days: i64,
    active_svg: String,
    new_svg: String,
    distinct_active: i64,
    new_total: i64,
    total_users: i64,
    unknown_created: i64,
    online: usize,
}

/// Stránka pro staff účet (admin i moderátor);
/// bez účtu setup (první spuštění), bez přihlášení login.
/// Town operator dostane 403 (je přihlášený, jen sem nesmí).
fn admin_page<T: Template>(state: &AppState, headers: &HeaderMap, page: T) -> Response {
    match admin_identity(state, headers) {
        Some(identity) if identity.is_staff() => render(page),
        Some(_) => forbidden_page(headers),
        None => unauthenticated_page(state, headers),
    }
}

/// Stránka přístupná i town operatorovi (města, vlastní
/// účet); bez přihlášení login/setup jako u staff stránek.
fn account_page<T: Template>(state: &AppState, headers: &HeaderMap, page: T) -> Response {
    if admin_identity(state, headers).is_some() {
        return render(page);
    }
    unauthenticated_page(state, headers)
}

fn forbidden_page(headers: &HeaderMap) -> Response {
    let lang = Lang::from_headers(headers);
    (
        StatusCode::FORBIDDEN,
        lang.pick(
            "Tato sekce není pro vaši roli dostupná.",
            "This section is not available for your role.",
        ),
    )
        .into_response()
}

/// Stránka jen pro plného admina (konfigurace, hromadné
/// akce); moderátor dostane 403, nepřihlášený login/setup.
fn full_admin_page<T: Template>(state: &AppState, headers: &HeaderMap, page: T) -> Response {
    match admin_identity(state, headers) {
        Some(identity) if identity.is_full_admin() => render(page),
        Some(_) => {
            let lang = Lang::from_headers(headers);
            (
                StatusCode::FORBIDDEN,
                lang.pick(
                    "Tato sekce je jen pro roli admin.",
                    "This section requires the admin role.",
                ),
            )
                .into_response()
        }
        None => unauthenticated_page(state, headers),
    }
}

fn unauthenticated_page(state: &AppState, headers: &HeaderMap) -> Response {
    let ui = Ui::from_headers(headers);
    match state.db.admin_account() {
        Ok(None) => render(SetupPage { ui }),
        Ok(Some(_)) => render(LoginPage { ui }),
        Err(err) => {
            tracing::error!(%err, "čtení admin účtu selhalo");
            render(LoginPage { ui })
        }
    }
}

macro_rules! page_handler {
    ($name:ident, $page:ident) => {
        async fn $name(State(state): State<AppState>, headers: HeaderMap) -> Response {
            let ui = Ui::from_headers(&headers);
            admin_page(&state, &headers, $page { ui })
        }
    };
}

/// Stránka i pro town operatora (města / vlastní účet).
macro_rules! account_page_handler {
    ($name:ident, $page:ident) => {
        async fn $name(State(state): State<AppState>, headers: HeaderMap) -> Response {
            let ui = Ui::from_headers(&headers);
            account_page(&state, &headers, $page { ui })
        }
    };
}

page_handler!(event, EventPage);
page_handler!(users, UsersPage);
page_handler!(players, PlayersPage);
account_page_handler!(savefiles, SavefilesPage);
page_handler!(backups, BackupsPage);
page_handler!(logs, LogsPage);
page_handler!(console_page, ConsolePage);
account_page_handler!(security_page, SecurityPage);
page_handler!(audit_page, AuditPage);

async fn config_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    full_admin_page(&state, &headers, ConfigPage { ui })
}

async fn bulk_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    full_admin_page(&state, &headers, BulkPage { ui })
}

/// Správa databáze včetně SQL konzole – jen plný admin.
async fn database_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    full_admin_page(&state, &headers, DatabasePage { ui })
}
page_handler!(logins_page, LoginsPage);
page_handler!(gamedata_page, GameDataPage);
page_handler!(dlc_page, DlcPage);

/// Mody: jen plný admin jako konfigurace (přepínání modů
/// mění, co server servíruje klientovi).
async fn mods_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    full_admin_page(&state, &headers, ModsPage { ui })
}
account_page_handler!(townviewer_page, TownViewerPage);

/// Nápověda k příkazům z registru `commands` (stejný zdroj
/// jako CLI --help a shell completions); admin i moderátor.
async fn commands_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    let english = Lang::from_headers(&headers) == Lang::En;
    let mut groups: Vec<CommandGroup> = Vec::new();
    for spec in crate::commands::COMMANDS {
        let category = spec.category(english);
        if groups.last().map(|g: &CommandGroup| g.category) != Some(category) {
            groups.push(CommandGroup {
                category,
                commands: Vec::new(),
            });
        }
        groups
            .last_mut()
            .expect("skupina příkazů")
            .commands
            .push(CommandRow {
                usage: spec.usage(english).into_owned(),
                description: spec.description(english),
                example: spec.example(english).into_owned(),
                destructive: spec.destructive,
                search: format!(
                    "{} {} {} {}",
                    spec.name(),
                    spec.usage,
                    spec.description_cs,
                    spec.description_en
                )
                .to_lowercase(),
            });
    }
    admin_page(&state, &headers, CommandsPage { ui, groups })
}

/// Crash logy a dumpy – jen plný admin.
async fn crashes_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    full_admin_page(&state, &headers, CrashesPage { ui })
}

/// Odpojení/pády klienta – admin i moderátor (jen čtení,
/// bez tokenů, e-mailů a obsahu města).
async fn client_crashes_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    admin_page(&state, &headers, ClientCrashesPage { ui })
}

/// GET /dashboard/api/client-disconnects – záznamy odpojení
/// klienta s podezřelými vzorci (admin i moderátor).
async fn client_disconnects_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_staff(&state, &headers) {
        return response;
    }
    json_response(
        StatusCode::OK,
        json!({ "success": true, "data": state.client_disconnects.snapshot(now_secs()) }),
    )
}

/// POST /dashboard/api/client-disconnects/clear – smazání
/// záznamů odpojení; destruktivní, proto jen plný admin
/// a do audit logu.
async fn client_disconnects_clear(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let cleared = state.client_disconnects.clear();
    audit(
        &state,
        &actor,
        "client_disconnects_clear",
        &format!("cleared={cleared}"),
    );
    json_response(
        StatusCode::OK,
        json!({ "success": true, "data": { "cleared": cleared } }),
    )
}

async fn crashes_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    blocking(move || {
        json_response(
            StatusCode::OK,
            json!({ "success": true, "data": crate::crash::list_crash_files(&state.config) }),
        )
    })
    .await
}

async fn crashes_show(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    let Some(name) = query.get("name").filter(|v| !v.is_empty()).cloned() else {
        return error_response(StatusCode::BAD_REQUEST, "Chybí parametr name.");
    };
    blocking(
        move || match crate::crash::read_crash_file(&state.config, &name) {
            Some(text) => json_response(
                StatusCode::OK,
                json!({ "success": true, "data": { "name": name, "text": text } }),
            ),
            None => error_response(StatusCode::NOT_FOUND, "Crash log/dump nenalezen."),
        },
    )
    .await
}

/// Data pro autocomplete SQL konzole (jen plný admin).
async fn database_completions(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    blocking(
        move || match crate::db_admin::schema_completions(&state.db) {
            Ok(completions) => json_response(
                StatusCode::OK,
                json!({ "success": true, "data": completions }),
            ),
            Err(err) => db_error_response(&err),
        },
    )
    .await
}

// --- APK patcher (jen plný admin) ---
//
// Tok: nahrání APK + náhled změn (inspect) uloží job do
// dočasné složky `apk_patcher_temp_dir`, potvrzení (patch)
// vytvoří výsledek a stažení (download) job smaže. Job po
// 30 minutách expiruje a uklidí se při dalším požadavku.
// Logiku patchování sdílí knihovna `project_eden_apk_patcher`
// s CLI nástrojem; tady je jen HTTP vrstva, práva, limity
// (dashboard_guard: souběžnost 1) a úklid. APK se nikam
// neodesílá a kód z něj se nespouští.

/// Největší nahrané APK (reálný klient má řádově stovky MB).
const APK_PATCHER_MAX_UPLOAD: usize = 512 * 1024 * 1024;
/// Platnost jobu v sekundách (nahrání → stažení).
const APK_PATCHER_JOB_TTL_SECS: i64 = 30 * 60;

#[derive(Template)]
#[template(path = "dashboard/apkpatcher.html")]
struct ApkPatcherPage {
    ui: Ui,
    server_url: String,
}

/// Předvyplněná adresa serveru podle Host hlavičky a portu
/// z konfigurace; admin ji může přepsat (LAN/VPS adresa).
fn apk_patcher_default_server(state: &AppState, headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(|host| host.rsplit_once(':').map_or(host, |(name, _)| name))
        .filter(|host| !host.is_empty())
        .unwrap_or("localhost");
    format!("http://{host}:{}", state.config.listen_port)
}

async fn apkpatcher_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let ui = Ui::from_headers(&headers);
    let server_url = apk_patcher_default_server(&state, &headers);
    full_admin_page(&state, &headers, ApkPatcherPage { ui, server_url })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ApkPatchJob {
    owner: String,
    created_secs: i64,
    original_name: String,
    patched: bool,
    signed: bool,
}

fn apk_job_dir(state: &AppState, job: &str) -> Option<std::path::PathBuf> {
    // Job id je UUID z inspect; cokoli jiného odmítáme, aby
    // parametr nemohl utéct z dočasné složky.
    uuid::Uuid::parse_str(job).ok()?;
    Some(state.config.apk_patcher_temp_dir.join(job))
}

fn apk_job_load(
    state: &AppState,
    job: &str,
    actor: &AdminIdentity,
) -> Option<(std::path::PathBuf, ApkPatchJob)> {
    let dir = apk_job_dir(state, job)?;
    let text = std::fs::read_to_string(dir.join("meta.json")).ok()?;
    let meta: ApkPatchJob = serde_json::from_str(&text).ok()?;
    if meta.owner != actor.actor || now_secs() - meta.created_secs > APK_PATCHER_JOB_TTL_SECS {
        return None;
    }
    Some((dir, meta))
}

fn apk_job_save(dir: &std::path::Path, meta: &ApkPatchJob) -> std::io::Result<()> {
    std::fs::write(
        dir.join("meta.json"),
        serde_json::to_vec(meta).unwrap_or_default(),
    )
}

/// Smaže expirované joby (best effort) při každém požadavku.
fn apk_jobs_sweep(state: &AppState) {
    let root = &state.config.apk_patcher_temp_dir;
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let expired = std::fs::read_to_string(path.join("meta.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<ApkPatchJob>(&text).ok())
            .is_none_or(|meta| now_secs() - meta.created_secs > APK_PATCHER_JOB_TTL_SECS);
        if expired {
            std::fs::remove_dir_all(&path).ok();
        }
    }
}

fn apk_report_json(report: &project_eden_apk_patcher::Report) -> Value {
    json!({
        "entries_total": report.entries_total,
        "entries_changed": report.entries_changed.iter()
            .map(|(name, count)| json!({ "name": name, "replacements": count }))
            .collect::<Vec<_>>(),
        "replacements": report.replacements,
        "native_patched": report.native_patched,
        "native_unknown": report.native_unknown,
        "signatures_removed": report.signatures_removed,
        "dex_fixed": report.dex_fixed,
        "warnings": report.warnings,
    })
}

fn apk_request(
    server: &str,
    dlc: &str,
    allow_unknown_native: bool,
) -> Result<project_eden_apk_patcher::PatchRequest, Response> {
    let (server, dlc) = project_eden_apk_patcher::normalize_urls(server, Some(dlc))
        .map_err(|err| error_response(StatusCode::BAD_REQUEST, &err))?;
    Ok(project_eden_apk_patcher::PatchRequest {
        server,
        dlc,
        allow_unknown_native,
    })
}

async fn apk_patcher_inspect(
    State(state): State<AppState>,
    headers: HeaderMap,
    mut multipart: axum::extract::Multipart,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let mut apk: Option<Vec<u8>> = None;
    let mut original_name = String::new();
    let mut fields = std::collections::HashMap::new();
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(%err, "APK patcher: multipart upload selhal");
                return error_response(StatusCode::BAD_REQUEST, "Upload failed");
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        if name == "apk" {
            original_name = field
                .file_name()
                .map(|name| {
                    std::path::Path::new(name)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                })
                .unwrap_or_default();
            let mut bytes = Vec::new();
            loop {
                match field.chunk().await {
                    Ok(Some(chunk)) => {
                        if bytes.len() + chunk.len() > APK_PATCHER_MAX_UPLOAD {
                            return error_response(
                                StatusCode::PAYLOAD_TOO_LARGE,
                                "APK je větší než limit 512 MiB.",
                            );
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(%err, "APK patcher: čtení uploadu selhalo");
                        return error_response(StatusCode::BAD_REQUEST, "Upload failed");
                    }
                }
            }
            apk = Some(bytes);
        } else {
            match field.text().await {
                Ok(text) if text.len() <= 4096 => {
                    fields.insert(name, text);
                }
                _ => return error_response(StatusCode::BAD_REQUEST, "Upload failed"),
            }
        }
    }
    let Some(apk) = apk.filter(|bytes| !bytes.is_empty()) else {
        return error_response(StatusCode::BAD_REQUEST, "Chybí APK soubor.");
    };
    let request = match apk_request(
        fields.get("server").map_or("", String::as_str),
        fields.get("dlc").map_or("", String::as_str),
        fields
            .get("allow_unknown_native")
            .is_some_and(|v| v == "true"),
    ) {
        Ok(request) => request,
        Err(response) => return response,
    };
    blocking(move || {
        apk_jobs_sweep(&state);
        let limits = project_eden_apk_patcher::PatchLimits::default();
        let report = match project_eden_apk_patcher::inspect_apk_bytes(&apk, &request, &limits) {
            Ok(report) => report,
            Err(err) => return error_response(StatusCode::BAD_REQUEST, &err),
        };
        let job = uuid::Uuid::new_v4().to_string();
        let Some(dir) = apk_job_dir(&state, &job) else {
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        };
        let meta = ApkPatchJob {
            owner: actor.actor.clone(),
            created_secs: now_secs(),
            original_name,
            patched: false,
            signed: false,
        };
        let stored = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join("input.apk"), &apk))
            .and_then(|()| apk_job_save(&dir, &meta));
        if let Err(err) = stored {
            tracing::error!(%err, "APK patcher: uložení jobu selhalo");
            std::fs::remove_dir_all(&dir).ok();
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        }
        audit(
            &state,
            &actor,
            "apk_patcher_inspect",
            &format!(
                "size={} replacements={} native={}",
                apk.len(),
                report.replacements,
                report.native_patched.len()
            ),
        );
        json_response(
            StatusCode::OK,
            json!({
                "success": true,
                "data": { "job": job, "report": apk_report_json(&report) }
            }),
        )
    })
    .await
}

#[derive(Deserialize)]
struct ApkPatchBody {
    job: String,
    server: String,
    #[serde(default)]
    dlc: String,
    #[serde(default)]
    allow_unknown_native: bool,
    #[serde(default)]
    sign: bool,
    #[serde(default)]
    keystore_path: String,
    #[serde(default)]
    key_alias: String,
    /// Heslo ke keystore: jen pro apksigner child proces,
    /// neukládá se ani neloguje.
    #[serde(default)]
    keystore_password: Option<Zeroizing<String>>,
}

async fn apk_patcher_patch(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed: ApkPatchBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => return error_response(StatusCode::BAD_REQUEST, "Neplatný požadavek."),
    };
    let request = match apk_request(&parsed.server, &parsed.dlc, parsed.allow_unknown_native) {
        Ok(request) => request,
        Err(response) => return response,
    };
    blocking(move || {
        apk_jobs_sweep(&state);
        let Some((dir, mut meta)) = apk_job_load(&state, &parsed.job, &actor) else {
            return error_response(
                StatusCode::NOT_FOUND,
                "Job nenalezen nebo expiroval; nahraj APK znovu.",
            );
        };
        let input = match std::fs::read(dir.join("input.apk")) {
            Ok(input) => input,
            Err(_) => {
                return error_response(StatusCode::NOT_FOUND, "Nahrané APK už neexistuje.");
            }
        };
        let limits = project_eden_apk_patcher::PatchLimits::default();
        let mut signed = false;
        let mut sign_error: Option<String> = None;
        let mut keystore_created = false;
        let mut keystore_path: Option<String> = None;
        let patched = if parsed.sign {
            // Výchozí podpis je soběstačný: serverový klíč se při
            // prvním použití vygeneruje a uloží do data složky,
            // další verze se podepíšou stejným klíčem. Vlastní
            // keystore je pokročilá volba pro ty, kdo ho mají.
            let key_result = if parsed.keystore_path.trim().is_empty() {
                let path = if state.config.apk_signing_keystore.as_os_str().is_empty() {
                    state.config.data_directory.join("apk-signing.keystore")
                } else {
                    state.config.apk_signing_keystore.clone()
                };
                project_eden_apk_patcher::ensure_signing_keystore(&path).map(|(key, info)| {
                    keystore_created = info.created;
                    keystore_path = Some(info.keystore_path.display().to_string());
                    key
                })
            } else {
                let path = std::path::Path::new(parsed.keystore_path.trim());
                std::fs::read(path)
                    .map_err(|err| format!("nelze přečíst keystore: {err}"))
                    .and_then(|data| {
                        project_eden_apk_patcher::SigningKey::from_pkcs12(
                            &data,
                            parsed
                                .keystore_password
                                .as_ref()
                                .map_or("", |password| password.as_str()),
                            Some(parsed.key_alias.trim()).filter(|alias| !alias.is_empty()),
                        )
                    })
                    .inspect(|_| {
                        keystore_path = Some(parsed.keystore_path.trim().to_owned());
                    })
            };
            match key_result {
                Ok(key) => match project_eden_apk_patcher::patch_and_sign_apk_bytes(
                    &input, &request, &limits, &key,
                ) {
                    Ok((patched, report)) => {
                        signed = true;
                        Some((patched, report))
                    }
                    Err(err) => {
                        sign_error = Some(err);
                        None
                    }
                },
                Err(err) => {
                    sign_error = Some(err);
                    None
                }
            }
        } else {
            None
        };
        let (patched, report) = match patched {
            Some(result) => result,
            None => match project_eden_apk_patcher::patch_apk_bytes(&input, &request, &limits) {
                Ok(result) => result,
                Err(err) => return error_response(StatusCode::BAD_REQUEST, &err),
            },
        };
        let output = dir.join("output.apk");
        if let Err(err) = std::fs::write(&output, &patched) {
            tracing::error!(%err, "APK patcher: zápis výsledku selhal");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        }
        meta.patched = true;
        meta.signed = signed;
        apk_job_save(&dir, &meta).ok();
        audit(
            &state,
            &actor,
            "apk_patcher_patch",
            &format!(
                "server={} replacements={} native={} signed={signed}",
                request.server,
                report.replacements,
                report.native_patched.len()
            ),
        );
        json_response(
            StatusCode::OK,
            json!({
                "success": true,
                "data": {
                    "report": apk_report_json(&report),
                    "signed": signed,
                    "sign_error": sign_error,
                    "keystore_created": keystore_created,
                    "keystore_path": keystore_path,
                }
            }),
        )
    })
    .await
}

async fn apk_patcher_download(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(job) = query.get("job").cloned() else {
        return error_response(StatusCode::BAD_REQUEST, "Chybí parametr job.");
    };
    blocking(move || {
        let Some((dir, meta)) = apk_job_load(&state, &job, &actor) else {
            return error_response(StatusCode::NOT_FOUND, "Job nenalezen nebo expiroval.");
        };
        if !meta.patched {
            return error_response(StatusCode::BAD_REQUEST, "APK ještě není patchnuté.");
        }
        let bytes = match std::fs::read(dir.join("output.apk")) {
            Ok(bytes) => bytes,
            Err(_) => return error_response(StatusCode::NOT_FOUND, "Výsledek už neexistuje."),
        };
        // Po stažení job i nahrané APK smažeme.
        std::fs::remove_dir_all(&dir).ok();
        let stem = std::path::Path::new(&meta.original_name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .filter(|stem| {
                !stem.is_empty()
                    && stem
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            })
            .unwrap_or_else(|| "tappedout".to_owned());
        audit(
            &state,
            &actor,
            "apk_patcher_download",
            &format!("size={} signed={}", bytes.len(), meta.signed),
        );
        (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.android.package-archive".to_owned(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"{stem}-patched.apk\""),
                ),
                (header::CACHE_CONTROL, "no-store".to_owned()),
            ],
            bytes,
        )
            .into_response()
    })
    .await
}

// --- Průvodce prvním spuštěním (checklist na General) ---

fn checklist_item(
    label: &str,
    done: bool,
    detail: String,
    link: &str,
    link_label: &str,
) -> ChecklistItem {
    ChecklistItem {
        label: label.to_owned(),
        done,
        detail,
        link: link.to_owned(),
        link_label: link_label.to_owned(),
    }
}

/// Je nastavené odesílání ověřovacích kódů (SMTP, nebo TSTO API)?
/// Výchozí ukázkové SMTP hodnoty se za nastavené nepočítají.
fn email_setup(config: &crate::config::Config, lang: Lang) -> (bool, String) {
    let smtp_ok = config.use_smtp
        && !config.smtp_host.trim().is_empty()
        && config.smtp_host != "mail.example.com"
        && !config.smtp_user.trim().is_empty()
        && !config.smtp_pass.is_empty();
    let tsto_ok = config.use_tsto_api
        && !config.tsto_api_key.trim().is_empty()
        && !config.tsto_api_team.trim().is_empty();
    if smtp_ok && tsto_ok {
        (
            true,
            lang.pick(
                "SMTP i TSTO API jsou zapnuté.",
                "Both SMTP and the TSTO API are enabled.",
            )
            .to_owned(),
        )
    } else if smtp_ok {
        (
            true,
            lang.pick("SMTP je zapnuté.", "SMTP is enabled.").to_owned(),
        )
    } else if tsto_ok {
        (
            true,
            lang.pick("TSTO API je zapnuté.", "The TSTO API is enabled.")
                .to_owned(),
        )
    } else if !config.verification_fallback_code.trim().is_empty() {
        (
            false,
            lang.pick(
                "Varování: SMTP ani TSTO API není nastavené, ověřování používá fallback kód z konfigurace (verification_fallback_code) pro testování/výpadek. Je to sdílené tajemství všech hráčů – pro veřejný provoz zapni SMTP, nebo TSTO API.",
                "Warning: neither SMTP nor the TSTO API is configured, verification uses the fallback code from the configuration (verification_fallback_code) for testing/outages. It is a secret shared by all players – enable SMTP or the TSTO API for public operation.",
            )
            .to_owned(),
        )
    } else if config.use_smtp {
        (
            false,
            lang.pick(
                "SMTP je zapnuté, ale chybí skutečné údaje (smtp_host/smtp_user/smtp_pass) v config.toml; bez nich se ověřovací kódy neodešlou.",
                "SMTP is enabled but real credentials (smtp_host/smtp_user/smtp_pass) are missing in config.toml; verification codes will not be sent without them.",
            )
            .to_owned(),
        )
    } else if config.use_tsto_api {
        (
            false,
            lang.pick(
                "TSTO API je zapnuté, ale chybí tsto_api_key nebo tsto_api_team v config.toml.",
                "The TSTO API is enabled but tsto_api_key or tsto_api_team is missing in config.toml.",
            )
            .to_owned(),
        )
    } else {
        (
            false,
            lang.pick(
                "SMTP ani TSTO API není zapnuté – ověřovací kódy se neposílají ani nekontrolují. Pro veřejný provoz zapni use_smtp, nebo use_tsto_api v config.toml a server restartuj.",
                "Neither SMTP nor the TSTO API is enabled – verification codes are neither sent nor checked. For public operation enable use_smtp or use_tsto_api in config.toml and restart the server.",
            )
            .to_owned(),
        )
    }
}

/// Počet DLC souborů v adresáři (rekurzivně, s limitem průchodu;
/// README a podobné zástupné soubory se nepočítají).
fn count_dlc_files(dir: &std::path::Path) -> usize {
    let mut count = 0;
    let mut stack = vec![dir.to_owned()];
    let mut visited = 0;
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            visited += 1;
            if visited > 10_000 {
                return count;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !matches!(
                path.file_name().and_then(|name| name.to_str()),
                Some("README.txt" | ".gitkeep" | ".DS_Store")
            ) {
                count += 1;
            }
        }
    }
    count
}

/// Stav prvního nastavení pro checklist. Čte jen konfiguraci,
/// existenci admin účtu, DLC adresář a seznam záloh – žádné
/// citlivé hodnoty (hesla, klíče) se do stránky nedostanou.
pub fn setup_checklist(state: &AppState) -> Vec<ChecklistItem> {
    setup_checklist_lang(state, Lang::Cs)
}

/// Checklist v zvoleném jazyce dashboardu.
pub fn setup_checklist_lang(state: &AppState, lang: Lang) -> Vec<ChecklistItem> {
    let config = &state.config;
    let mut items = Vec::new();

    let admin_exists = matches!(state.db.admin_account(), Ok(Some(_)));
    items.push(checklist_item(
        lang.pick("Admin účet vytvořen", "Admin account created"),
        admin_exists,
        if admin_exists {
            lang.pick("Přihlášení do dashboardu e-mailem a heslem je nastavené.", "Dashboard login with email and password is set up.").to_owned()
        } else {
            lang.pick("Admin účet zatím neexistuje – odhlas se (nebo otevři dashboard bez x-admin-key) a dokonči setup formulář.", "No admin account exists yet – log out (or open the dashboard without x-admin-key) and complete the setup form.").to_owned()
        },
        "/dashboard/security",
        lang.texts().nav_security,
    ));

    let (email_done, email_detail) = email_setup(config, lang);
    items.push(checklist_item(
        lang.pick("SMTP / TSTO API nastaveno", "SMTP / TSTO API configured"),
        email_done,
        email_detail,
        "/dashboard/config",
        lang.texts().nav_config,
    ));

    let dlc_dir = config.dlc_directory.display().to_string();
    let (dlc_done, dlc_detail) = if !config.serve_dlcs_locally {
        (
            true,
            lang.pick(
                "Lokální servírování DLC je vypnuté (serve_dlcs_locally = false).",
                "Serving DLCs locally is disabled (serve_dlcs_locally = false).",
            )
            .to_owned(),
        )
    } else if !config.dlc_directory.is_dir() {
        (
            false,
            match lang {
                Lang::Cs => format!(
                    "Složka {dlc_dir} neexistuje – vytvoř ji a nahraj do ní DLC soubory hry."
                ),
                Lang::En => format!(
                    "Folder {dlc_dir} does not exist – create it and put the game DLC files in it."
                ),
            },
        )
    } else {
        let files = count_dlc_files(&config.dlc_directory);
        if files > 0 {
            (
                true,
                match lang {
                    Lang::Cs => format!("Složka {dlc_dir} obsahuje {files} souborů."),
                    Lang::En => format!("Folder {dlc_dir} contains {files} files."),
                },
            )
        } else {
            (
                false,
                match lang {
                    Lang::Cs => format!(
                        "Složka {dlc_dir} neobsahuje žádné DLC soubory – nahraj do ní DLC soubory hry, jinak si je klient nestáhne."
                    ),
                    Lang::En => format!(
                        "Folder {dlc_dir} contains no DLC files – put the game DLC files in it, otherwise the client cannot download them."
                    ),
                },
            )
        }
    };
    items.push(checklist_item(
        lang.pick(
            "DLC složka existuje a obsahuje soubory",
            "DLC folder exists and contains files",
        ),
        dlc_done,
        dlc_detail,
        "",
        "",
    ));

    let last_backup_ms = state
        .backups
        .last_backup_ms()
        .into_iter()
        .chain(
            state
                .backups
                .list_backups()
                .first()
                .map(|backup| backup.timestamp)
                .filter(|timestamp| *timestamp > 0),
        )
        .max();
    let (backup_done, backup_detail) = if config.backup_interval_ms == 0 {
        (
            false,
            lang.pick("Automatické zálohy jsou vypnuté (backup_interval_ms = 0). Nastav interval v config.toml, nebo zálohuj ručně.", "Automatic backups are disabled (backup_interval_ms = 0). Set an interval in config.toml, or back up manually.").to_owned(),
        )
    } else if let Some(timestamp) = last_backup_ms {
        (
            true,
            match lang {
                Lang::Cs => format!(
                    "Automatické zálohy běží, poslední záloha: {}.",
                    super::common::iso8601_utc(timestamp / 1000)
                ),
                Lang::En => format!(
                    "Automatic backups are running, last backup: {}.",
                    super::common::iso8601_utc(timestamp / 1000)
                ),
            },
        )
    } else {
        (
            false,
            lang.pick("Automatické zálohy jsou zapnuté, ale zatím žádná neproběhla (první běží krátce po startu) – případně vytvoř zálohu ručně.", "Automatic backups are enabled but none has run yet (the first runs shortly after start) – or create a backup manually.").to_owned(),
        )
    };
    items.push(checklist_item(
        lang.pick(
            "Zálohy zapnuté a poslední záloha proběhla",
            "Backups enabled and the last backup ran",
        ),
        backup_done,
        backup_detail,
        "/dashboard/backups",
        lang.texts().nav_backups,
    ));

    let mode = config.auto_update.as_str();
    let channel = config.update_channel.as_str();
    items.push(checklist_item(
        lang.pick("Autoupdate režim a kanál", "Auto-update mode and channel"),
        config.auto_update != crate::config::AutoUpdateMode::Off,
        if config.auto_update == crate::config::AutoUpdateMode::Off {
            match lang { Lang::Cs => format!("Režim: {mode}, kanál: {channel} – nové verze se nekontrolují. Zvaž auto_update = \"check\" v config.toml."), Lang::En => format!("Mode: {mode}, channel: {channel} – new versions are not checked. Consider auto_update = \"check\" in config.toml.") }
        } else {
            match lang { Lang::Cs => format!("Režim: {mode}, kanál: {channel}."), Lang::En => format!("Mode: {mode}, channel: {channel}.") }
        },
        "/dashboard/config",
        lang.texts().nav_config,
    ));

    items
}

/// Hlavní stránka dashboardu včetně průvodce prvním spuštěním.
/// Checklist se počítá jen pro přihlášeného admina.
async fn general(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(identity) = admin_identity(&state, &headers) else {
        return unauthenticated_page(&state, &headers);
    };
    if identity.is_town_operator() {
        // Town operator má jen města; hlavní stránka
        // s checklistem a varováními konfigurace není pro něj.
        return (
            StatusCode::SEE_OTHER,
            [(axum::http::header::LOCATION, "/dashboard/savefiles")],
        )
            .into_response();
    }
    let lang = Lang::from_headers(&headers);
    let checklist = setup_checklist_lang(&state, lang);
    let checklist_all_done = checklist.iter().all(|item| item.done);
    let config_warnings = crate::diagnostics::config_warnings(&state.config)
        .iter()
        .map(|warning| lang.pick(warning.cs, warning.en).to_owned())
        .collect();
    render(GeneralPage {
        ui: Ui::from_headers(&headers),
        checklist,
        checklist_all_done,
        config_warnings,
        is_full_admin: identity.is_full_admin(),
    })
}

#[derive(Deserialize)]
struct StatsPageQuery {
    days: Option<i64>,
}

/// Stránka statistik (`/dashboard/stats?days=14|30`): denní
/// aktivní hráči a nové účty jako serverové SVG grafy.
async fn stats_page(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<StatsPageQuery>,
) -> Response {
    if !is_admin(&state, &headers) {
        return if admin_identity(&state, &headers).is_some() {
            forbidden_page(&headers)
        } else {
            unauthenticated_page(&state, &headers)
        };
    }
    let days = if query.days == Some(30) { 30 } else { 14 };
    match state.db.daily_stats(days, now_secs()) {
        Ok(stats) => render(StatsPage {
            ui: Ui::from_headers(&headers),
            days,
            active_svg: crate::stats::bar_chart_svg(
                &stats.series,
                |day| day.active_players,
                "#0098ED",
                Lang::from_headers(&headers).texts().chart_active,
                Lang::from_headers(&headers).texts().chart_no_data,
            ),
            new_svg: crate::stats::bar_chart_svg(
                &stats.series,
                |day| day.new_accounts,
                "#2ecc71",
                Lang::from_headers(&headers).texts().chart_new,
                Lang::from_headers(&headers).texts().chart_no_data,
            ),
            distinct_active: stats.distinct_active_players,
            new_total: stats.series.iter().map(|day| day.new_accounts).sum(),
            total_users: stats.total_users,
            unknown_created: stats.unknown_created_accounts,
            online: state.sessions.active_player_count(),
        }),
        Err(err) => {
            tracing::error!(%err, "čtení statistik selhalo");
            (StatusCode::INTERNAL_SERVER_ERROR, "Internal error").into_response()
        }
    }
}

// --- Přihlášení, setup a 2FA ---

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

fn error_response(status: StatusCode, message: &str) -> Response {
    json_response(status, json!({ "error": message }))
}

fn random_token() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn session_cookie(state: &AppState, token: &str) -> String {
    format!(
        "{ADMIN_SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        ADMIN_SESSION_TTL.as_secs(),
        cookie_secure_suffix(state)
    )
}

fn trusted_cookie(state: &AppState, token: &str) -> String {
    format!(
        "{ADMIN_TRUSTED_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
        state
            .config
            .admin_trusted_device_ttl_days
            .saturating_mul(24 * 3600),
        cookie_secure_suffix(state)
    )
}

fn clear_trusted_cookie(state: &AppState) -> String {
    format!(
        "{ADMIN_TRUSTED_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
        cookie_secure_suffix(state)
    )
}

/// Přidá `Set-Cookie` hlavičku k hotové odpovědi.
fn with_set_cookie(mut response: Response, cookie: String) -> Response {
    if let Ok(value) = cookie.parse() {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

/// Hrubý popis zařízení pro přehled důvěryhodných
/// zařízení: vlastní popisek z formuláře (očištěný,
/// max 60 znaků), jinak jen rodina prohlížeče a OS
/// z User-Agentu – žádný otisk ani plný UA řetězec.
fn trusted_device_label(headers: &HeaderMap, provided: Option<&str>) -> String {
    if let Some(label) = provided {
        let cleaned: String = label
            .chars()
            .filter(|c| !c.is_control())
            .collect::<String>()
            .trim()
            .chars()
            .take(60)
            .collect();
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    let ua = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let browser = if ua.contains("Edg/") {
        "Edge"
    } else if ua.contains("Firefox/") {
        "Firefox"
    } else if ua.contains("Chrome/") || ua.contains("Chromium/") {
        "Chrome"
    } else if ua.contains("Safari/") {
        "Safari"
    } else {
        "Browser"
    };
    let os = if ua.contains("Windows") {
        "Windows"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Macintosh") || ua.contains("Mac OS") {
        "macOS"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        ""
    };
    if os.is_empty() {
        browser.to_owned()
    } else {
        format!("{browser} / {os}")
    }
}

fn create_session(state: &AppState, email: &str) -> String {
    let token = random_token();
    state
        .admin_sessions
        .lock()
        .expect("admin sessions mutex je otrávený")
        .insert(token.clone(), (Instant::now(), email.to_owned()));
    token
}

/// Klíče rate limiteru: IP klienta (z `x-forwarded-for` jen
/// od důvěryhodné proxy, viz `trusted_proxies`) a e-mail –
/// zámek platí pro oba zvlášť.
fn rate_limit_keys(
    state: &AppState,
    headers: &HeaderMap,
    connect_info: Option<&axum::extract::ConnectInfo<std::net::SocketAddr>>,
    email: &str,
) -> (String, String) {
    let ip = crate::rate_limit::client_ip(headers, connect_info, &state.config.trusted_proxies);
    (
        format!("ip:{ip}"),
        format!("email:{}", email.trim().to_lowercase()),
    )
}

/// Pokud je přihlášení zamčené, vrátí 429 odpověď.
fn check_rate_limit(state: &AppState, keys: &(String, String)) -> Option<Response> {
    let locked = state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .locked_for(&[&keys.0, &keys.1]);
    locked.map(|remaining| {
        error_response(
            StatusCode::TOO_MANY_REQUESTS,
            &format!(
                "Příliš mnoho neúspěšných pokusů, zkuste to znovu za {} s.",
                remaining.as_secs().max(1)
            ),
        )
    })
}

fn record_login_failure(state: &AppState, keys: &(String, String), email: &str, reason: &str) {
    let newly_locked = state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .record_failure(&[&keys.0, &keys.1]);
    // Nikdy nelogovat hesla ani kódy, jen e-mail a důvod.
    tracing::warn!(email, reason, "neúspěšné přihlášení do admin dashboardu");
    if newly_locked {
        tracing::warn!(email, "přihlášení do admin dashboardu dočasně zamčeno");
    }
}

fn record_login_success(state: &AppState, keys: &(String, String)) {
    state
        .login_rate_limiter
        .lock()
        .expect("login rate limiter mutex je otrávený")
        .record_success(&[&keys.0, &keys.1]);
}

/// Tělo přihlašovacích/security požadavků. Citlivá pole jsou
/// `Zeroizing`, aby se hesla/kódy/token po použití přepsaly
/// v paměti místo pouhého uvolnění.
#[derive(Deserialize, Default)]
struct CredentialsBody {
    email: Option<String>,
    password: Option<Zeroizing<String>>,
    password_confirm: Option<Zeroizing<String>>,
    code: Option<Zeroizing<String>>,
    current_password: Option<Zeroizing<String>>,
    new_password: Option<Zeroizing<String>>,
    /// Pozvánkový token (přijetí pozvánky).
    token: Option<Zeroizing<String>>,
    /// Role pro pozvánku / změnu role
    /// (`admin`/`moderator`/`town_operator`).
    role: Option<String>,
    /// Opt-in označení zařízení jako důvěryhodného
    /// po úspěšném TOTP (druhý krok přihlášení).
    remember_device: Option<bool>,
    /// Volitelný popisek důvěryhodného zařízení.
    device_label: Option<String>,
    /// Id důvěryhodného zařízení pro odvolání.
    id: Option<i64>,
}

fn parse_body(body: &axum::body::Bytes) -> CredentialsBody {
    serde_json::from_slice(body).unwrap_or_default()
}

/// POST /dashboard/setup – vytvoření admin účtu při prvním
/// spuštění. Funguje jen dokud žádný účet neexistuje.
async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<
        axum::extract::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    >,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let password = parsed.password.unwrap_or_default();
    let confirm = parsed.password_confirm.unwrap_or_default();
    let keys = rate_limit_keys(
        &state,
        &headers,
        connect_info.as_ref().map(|ext| &ext.0),
        &email,
    );
    if let Some(response) = check_rate_limit(&state, &keys) {
        return response;
    }
    if !admin_auth::valid_email(&email) {
        return error_response(StatusCode::BAD_REQUEST, "Zadejte platný e-mail.");
    }
    if password.chars().count() < admin_auth::MIN_PASSWORD_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "Heslo musí mít aspoň {} znaků.",
                admin_auth::MIN_PASSWORD_LEN
            ),
        );
    }
    if password != confirm {
        return error_response(StatusCode::BAD_REQUEST, "Hesla se neshodují.");
    }
    blocking(move || {
        let hash = match admin_auth::hash_password(&password) {
            Ok(hash) => hash,
            Err(err) => {
                tracing::error!(%err, "hashování admin hesla selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        match state.db.create_admin_account(&email, &hash, now_secs()) {
            Ok(true) => {
                tracing::info!(email, "vytvořen admin účet dashboardu (setup)");
                audit(
                    &state,
                    &AdminIdentity::account(&email, AdminRole::Admin),
                    "admin_setup",
                    "vytvořen první admin účet",
                );
                record_login_success(&state, &keys);
                let token = create_session(&state, &email);
                (
                    StatusCode::OK,
                    [(header::SET_COOKIE, session_cookie(&state, &token))],
                    axum::Json(json!({ "ok": true })),
                )
                    .into_response()
            }
            Ok(false) => {
                record_login_failure(&state, &keys, &email, "setup po vytvoření účtu");
                error_response(
                    StatusCode::CONFLICT,
                    "Admin účet už existuje, setup nelze opakovat.",
                )
            }
            Err(err) => {
                tracing::error!(%err, "vytvoření admin účtu selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/login – první krok: e-mail + heslo.
/// Bez 2FA rovnou session, s 2FA čekající token pro druhý krok.
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<
        axum::extract::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    >,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let password = parsed.password.unwrap_or_default();
    let keys = rate_limit_keys(
        &state,
        &headers,
        connect_info.as_ref().map(|ext| &ext.0),
        &email,
    );
    if let Some(response) = check_rate_limit(&state, &keys) {
        return response;
    }
    let trusted_token = cookie_value(&headers, ADMIN_TRUSTED_COOKIE);
    blocking(move || {
        // Setup ještě neproběhl = žádný účet vůbec.
        match state.db.admin_account() {
            Ok(None) => {
                return error_response(
                    StatusCode::CONFLICT,
                    "Admin účet zatím neexistuje, dokončete nejdřív setup.",
                );
            }
            Ok(Some(_)) => {}
            Err(err) => {
                tracing::error!(%err, "čtení admin účtu selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        }
        let account = match state.db.admin_account_by_email(&email) {
            Ok(account) => account,
            Err(err) => {
                tracing::error!(%err, "čtení admin účtu selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        // Stejná odpověď pro špatný e-mail, heslo i účet
        // čekající na přijetí pozvánky (bez hesla).
        let Some(account) = account.filter(|account| !account.invite_pending) else {
            record_login_failure(&state, &keys, &email, "špatný e-mail nebo heslo");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný e-mail nebo heslo.");
        };
        if !admin_auth::verify_password(&password, &account.password_hash) {
            record_login_failure(&state, &keys, &email, "špatný e-mail nebo heslo");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný e-mail nebo heslo.");
        }
        if account.totp_enabled {
            // Důvěryhodné zařízení (opt-in po dřívějším
            // TOTP): platný hash v DB + zapnuté 2FA =
            // druhý krok se přeskočí. Heslo se ověřilo
            // výše a rate limit platí dál; neplatná/
            // prošlá cookie se smaže a jde se na TOTP.
            let ttl_days = state.config.admin_trusted_device_ttl_days;
            if ttl_days > 0
                && let Some(trusted) = &trusted_token
            {
                let hash = admin_auth::trusted_device_token_hash(trusted);
                match state.db.use_admin_trusted_device(&email, &hash, now_secs()) {
                    Ok(Some(device_id)) => {
                        record_login_success(&state, &keys);
                        audit(
                            &state,
                            &AdminIdentity::account(&email, account.role),
                            "admin_login",
                            &format!("s 2FA (důvěryhodné zařízení id={device_id})"),
                        );
                        let token = create_session(&state, &email);
                        return (
                            StatusCode::OK,
                            [(header::SET_COOKIE, session_cookie(&state, &token))],
                            axum::Json(json!({
                                "ok": true,
                                "totp_required": false,
                                "trusted_device_used": true,
                            })),
                        )
                            .into_response();
                    }
                    Ok(None) => {}
                    Err(err) => {
                        tracing::error!(%err, "ověření důvěryhodného zařízení selhalo");
                    }
                }
            }
            let pending = random_token();
            let mut pending_map = state
                .admin_pending_2fa
                .lock()
                .expect("admin pending 2fa mutex je otrávený");
            pending_map.retain(|_, (_, created)| created.elapsed() < PENDING_2FA_TTL);
            pending_map.insert(pending.clone(), (email.clone(), Instant::now()));
            drop(pending_map);
            let mut response_headers = HeaderMap::new();
            response_headers.append(
                header::SET_COOKIE,
                format!(
                    "{ADMIN_PENDING_COOKIE}={pending}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{}",
                    PENDING_2FA_TTL.as_secs(),
                    cookie_secure_suffix(&state)
                )
                .parse()
                .expect("cookie hlavička"),
            );
            if trusted_token.is_some() {
                // Cookie tu byla, ale neplatila (prošlá,
                // odvolaná, cizí účet, nebo funkce vypnutá).
                response_headers.append(
                    header::SET_COOKIE,
                    clear_trusted_cookie(&state)
                        .parse()
                        .expect("cookie hlavička"),
                );
            }
            return (
                StatusCode::OK,
                response_headers,
                axum::Json(json!({
                    "ok": true,
                    "totp_required": true,
                    "trusted_device_available":
                        state.config.admin_trusted_device_ttl_days > 0,
                    "trusted_device_ttl_days":
                        state.config.admin_trusted_device_ttl_days,
                })),
            )
                .into_response();
        }
        record_login_success(&state, &keys);
        audit(
            &state,
            &AdminIdentity::account(&email, account.role),
            "admin_login",
            "",
        );
        let token = create_session(&state, &email);
        (
            StatusCode::OK,
            [(header::SET_COOKIE, session_cookie(&state, &token))],
            axum::Json(json!({ "ok": true, "totp_required": false })),
        )
            .into_response()
    })
    .await
}

/// Čím byl druhý faktor ověřen. Důvěryhodné zařízení
/// smí vzniknout jen po TOTP, ne po záložním kódu
/// (ten je nouzová cesta, ne běžné zařízení).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SecondFactor {
    Totp,
    RecoveryCode,
    Invalid,
}

/// Ověří druhý faktor: TOTP kód, nebo jednorázový záložní kód
/// (ten se při použití spotřebuje).
fn verify_second_factor(state: &AppState, account: &AdminAccount, code: &str) -> SecondFactor {
    if let Some(secret) = &account.totp_secret
        && admin_auth::verify_totp(secret, &account.email, code)
    {
        return SecondFactor::Totp;
    }
    let hash = admin_auth::recovery_code_hash(code);
    match state.db.consume_admin_recovery_code(&account.email, &hash) {
        Ok(true) => {
            tracing::info!(
                email = %account.email,
                "přihlášení záložním kódem, kód spotřebován"
            );
            SecondFactor::RecoveryCode
        }
        Ok(false) => SecondFactor::Invalid,
        Err(err) => {
            tracing::error!(%err, "spotřeba záložního kódu selhala");
            SecondFactor::Invalid
        }
    }
}

/// POST /dashboard/login/totp – druhý krok: TOTP/záložní kód
/// s čekajícím tokenem z prvního kroku v cookie.
async fn login_totp(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<
        axum::extract::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    >,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let code = parsed.code.unwrap_or_default();
    let remember_device = parsed.remember_device.unwrap_or(false);
    let device_label = parsed.device_label;
    let pending = cookie_value(&headers, ADMIN_PENDING_COOKIE);
    blocking(move || {
        let Some(pending) = pending else {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Přihlášení vypršelo, přihlaste se znovu.",
            );
        };
        let email = {
            let mut pending_map = state
                .admin_pending_2fa
                .lock()
                .expect("admin pending 2fa mutex je otrávený");
            pending_map.retain(|_, (_, created)| created.elapsed() < PENDING_2FA_TTL);
            pending_map.get(&pending).map(|(email, _)| email.clone())
        };
        let Some(email) = email else {
            return error_response(
                StatusCode::UNAUTHORIZED,
                "Přihlášení vypršelo, přihlaste se znovu.",
            );
        };
        let keys = rate_limit_keys(
            &state,
            &headers,
            connect_info.as_ref().map(|ext| &ext.0),
            &email,
        );
        if let Some(response) = check_rate_limit(&state, &keys) {
            return response;
        }
        let account = match state.db.admin_account_by_email(&email) {
            Ok(Some(account)) if account.totp_enabled && !account.invite_pending => account,
            Ok(_) => {
                return error_response(
                    StatusCode::UNAUTHORIZED,
                    "Přihlášení vypršelo, přihlaste se znovu.",
                );
            }
            Err(err) => {
                tracing::error!(%err, "čtení admin účtu selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        let second_factor = verify_second_factor(&state, &account, &code);
        if second_factor == SecondFactor::Invalid {
            record_login_failure(&state, &keys, &email, "špatný 2FA kód");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        state
            .admin_pending_2fa
            .lock()
            .expect("admin pending 2fa mutex je otrávený")
            .remove(&pending);
        record_login_success(&state, &keys);
        audit(
            &state,
            &AdminIdentity::account(&email, account.role),
            "admin_login",
            "s 2FA",
        );
        let token = create_session(&state, &email);
        let mut response_headers = HeaderMap::new();
        response_headers.append(
            header::SET_COOKIE,
            session_cookie(&state, &token)
                .parse()
                .expect("cookie hlavička"),
        );
        response_headers.append(
            header::SET_COOKIE,
            format!(
                "{ADMIN_PENDING_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            )
            .parse()
            .expect("cookie hlavička"),
        );
        // Opt-in důvěryhodné zařízení: jen po TOTP (ne po
        // záložním kódu), jen na výslovné zaškrtnutí a jen
        // když je funkce v konfiguraci zapnutá. Cookie
        // nese náhodný token, v DB je jen jeho hash.
        let ttl_days = state.config.admin_trusted_device_ttl_days;
        let mut trusted_device_created = false;
        if remember_device && second_factor == SecondFactor::Totp && ttl_days > 0 {
            let trusted_token = random_token();
            let label = trusted_device_label(&headers, device_label.as_deref());
            let now = now_secs();
            let expires_at = now + (ttl_days.saturating_mul(24 * 3600) as i64);
            match state.db.create_admin_trusted_device(
                &email,
                &admin_auth::trusted_device_token_hash(&trusted_token),
                &label,
                now,
                expires_at,
            ) {
                Ok(device_id) => {
                    audit(
                        &state,
                        &AdminIdentity::account(&email, account.role),
                        "admin_trusted_device_created",
                        &format!("id={device_id} label={label} ttl_days={ttl_days}"),
                    );
                    response_headers.append(
                        header::SET_COOKIE,
                        trusted_cookie(&state, &trusted_token)
                            .parse()
                            .expect("cookie hlavička"),
                    );
                    trusted_device_created = true;
                }
                Err(err) => {
                    // Selhání důvěry nesmí shodit přihlášení.
                    tracing::error!(%err, "vytvoření důvěryhodného zařízení selhalo");
                }
            }
        }
        (
            StatusCode::OK,
            response_headers,
            axum::Json(json!({
                "ok": true,
                "trusted_device_created": trusted_device_created,
            })),
        )
            .into_response()
    })
    .await
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(actor) = admin_identity(&state, &headers) {
        audit(&state, &actor, "admin_logout", "");
    }
    if let Some(session) = cookie_value(&headers, ADMIN_SESSION_COOKIE) {
        state
            .admin_sessions
            .lock()
            .expect("admin sessions mutex je otrávený")
            .remove(&session);
    }
    (
        StatusCode::OK,
        [(
            header::SET_COOKIE,
            format!(
                "{ADMIN_SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{}",
                cookie_secure_suffix(&state)
            ),
        )],
        "Logged you out",
    )
        .into_response()
}

// --- Nastavení zabezpečení (jen přihlášený admin) ---

/// Účet pro nastavení zabezpečení: vlastní účet přihlášeného.
/// Přes `x-admin-key` (plný admin bez vlastního účtu) první
/// admin účet, jako dosud u jediného účtu.
fn load_account(state: &AppState, identity: &AdminIdentity) -> Result<AdminAccount, Response> {
    let result = if identity.actor == "x-admin-key" {
        state.db.admin_account()
    } else {
        state.db.admin_account_by_email(&identity.actor)
    };
    match result {
        Ok(Some(account)) if !account.invite_pending => Ok(account),
        Ok(_) => Err(error_response(
            StatusCode::CONFLICT,
            "Admin účet zatím neexistuje, dokončete nejdřív setup.",
        )),
        Err(err) => {
            tracing::error!(%err, "čtení admin účtu selhalo");
            Err(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal error",
            ))
        }
    }
}

fn recovery_codes_remaining(account: &AdminAccount) -> usize {
    account
        .recovery_codes_hashes
        .as_deref()
        .and_then(|json| serde_json::from_str::<Vec<String>>(json).ok())
        .map(|hashes| hashes.len())
        .unwrap_or(0)
}

/// GET /dashboard/api/security/status
async fn security_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match load_account(&state, &actor) {
        Ok(account) => {
            let trusted_devices = state
                .db
                .list_admin_trusted_devices(&account.email, now_secs())
                .map(|devices| devices.len())
                .unwrap_or(0);
            json_response(
                StatusCode::OK,
                json!({
                    "email": account.email,
                    "role": account.role.as_str(),
                    "totp_enabled": account.totp_enabled,
                    "recovery_codes_remaining": recovery_codes_remaining(&account),
                    "trusted_devices": trusted_devices,
                    "trusted_device_ttl_days":
                        state.config.admin_trusted_device_ttl_days,
                }),
            )
        }
        Err(response) => response,
    })
    .await
}

/// GET /dashboard/api/security/trusted-devices – vlastní
/// důvěryhodná zařízení (bez hashů tokenů). Každá role
/// jen svá; přes `x-admin-key` první admin jako ostatní
/// nastavení zabezpečení.
async fn security_trusted_devices(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        match state
            .db
            .list_admin_trusted_devices(&account.email, now_secs())
        {
            Ok(devices) => json_response(
                StatusCode::OK,
                json!({
                    "data": devices.iter().map(|d| json!({
                        "id": d.id,
                        "label": d.label,
                        "created_at": d.created_at,
                        "expires_at": d.expires_at,
                        "last_used_at": d.last_used_at,
                    })).collect::<Vec<_>>(),
                    "ttl_days": state.config.admin_trusted_device_ttl_days,
                }),
            ),
            Err(err) => {
                tracing::error!(%err, "čtení důvěryhodných zařízení selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/trusted-devices/revoke {id}
/// – odvolá jedno vlastní důvěryhodné zařízení. Cookie
/// odvolaného prohlížeče pak při dalším přihlášení
/// neplatí a smaže se.
async fn security_trusted_device_revoke(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(id) = parse_body(&body).id else {
        return error_response(StatusCode::BAD_REQUEST, "Chybí id zařízení.");
    };
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        match state.db.revoke_admin_trusted_device(&account.email, id) {
            Ok(true) => {
                audit(
                    &state,
                    &actor,
                    "admin_trusted_device_revoked",
                    &format!("id={id}"),
                );
                json_response(StatusCode::OK, json!({ "ok": true }))
            }
            Ok(false) => error_response(StatusCode::NOT_FOUND, "Zařízení neexistuje."),
            Err(err) => {
                tracing::error!(%err, "odvolání důvěryhodného zařízení selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/trusted-devices/revoke-all
/// – odvolá všechna vlastní důvěryhodná zařízení a smaže
/// cookie tohoto prohlížeče.
async fn security_trusted_devices_revoke_all(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        match state.db.revoke_all_admin_trusted_devices(&account.email) {
            Ok(count) => {
                audit(
                    &state,
                    &actor,
                    "admin_trusted_devices_revoked_all",
                    &format!("count={count}"),
                );
                with_set_cookie(
                    json_response(StatusCode::OK, json!({ "ok": true, "revoked": count })),
                    clear_trusted_cookie(&state),
                )
            }
            Err(err) => {
                tracing::error!(%err, "odvolání důvěryhodných zařízení selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/password {current_password, new_password}
async fn security_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let current = parsed.current_password.unwrap_or_default();
    let new = parsed.new_password.unwrap_or_default();
    if new.chars().count() < admin_auth::MIN_PASSWORD_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "Heslo musí mít aspoň {} znaků.",
                admin_auth::MIN_PASSWORD_LEN
            ),
        );
    }
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !admin_auth::verify_password(&current, &account.password_hash) {
            tracing::warn!(email = %account.email, "změna hesla se špatným současným heslem");
            return error_response(StatusCode::UNAUTHORIZED, "Současné heslo nesouhlasí.");
        }
        let hash = match admin_auth::hash_password(&new) {
            Ok(hash) => hash,
            Err(err) => {
                tracing::error!(%err, "hashování admin hesla selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        match state.db.update_admin_password(&account.email, &hash) {
            Ok(()) => {
                tracing::info!(email = %account.email, "admin heslo změněno");
                audit(
                    &state,
                    &actor,
                    "admin_password_change",
                    "důvěryhodná zařízení zneplatněna",
                );
                with_set_cookie(
                    json_response(StatusCode::OK, json!({ "ok": true })),
                    clear_trusted_cookie(&state),
                )
            }
            Err(err) => {
                tracing::error!(%err, "uložení admin hesla selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/totp/enable – vygeneruje secret
/// (zatím nepotvrzený) a vrátí ho s otpauth URI a QR SVG.
async fn security_totp_enable(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if account.totp_enabled {
            return error_response(
                StatusCode::CONFLICT,
                "2FA už je zapnuté, nejdřív ho vypněte.",
            );
        }
        let secret = admin_auth::generate_totp_secret();
        if let Err(err) = state.db.set_admin_totp_secret(&account.email, &secret) {
            tracing::error!(%err, "uložení TOTP secretu selhalo");
            return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
        }
        audit(&state, &actor, "admin_2fa_setup_started", "");
        let uri = admin_auth::totp_uri(&secret, &account.email).unwrap_or_default();
        let qr_svg = admin_auth::qr_svg(&uri).unwrap_or_default();
        json_response(
            StatusCode::OK,
            json!({ "secret": secret, "otpauth_uri": uri, "qr_svg": qr_svg }),
        )
    })
    .await
}

fn new_recovery_codes_json() -> (Vec<Zeroizing<String>>, String) {
    let codes = admin_auth::generate_recovery_codes();
    let hashes: Vec<String> = codes
        .iter()
        .map(|code| admin_auth::recovery_code_hash(code))
        .collect();
    let json = serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".to_owned());
    (codes, json)
}

/// POST /dashboard/api/security/totp/confirm {code} – potvrdí
/// zapnutí 2FA kódem z aplikace a vrátí záložní kódy (jednou).
async fn security_totp_confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let code = parse_body(&body).code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if account.totp_enabled {
            return error_response(StatusCode::CONFLICT, "2FA už je zapnuté.");
        }
        let Some(secret) = &account.totp_secret else {
            return error_response(StatusCode::CONFLICT, "Nejdřív vygenerujte secret pro 2FA.");
        };
        if !admin_auth::verify_totp(secret, &account.email, &code) {
            tracing::warn!(email = %account.email, "potvrzení 2FA se špatným kódem");
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        let (codes, hashes_json) = new_recovery_codes_json();
        match state.db.enable_admin_totp(&account.email, &hashes_json) {
            Ok(()) => {
                tracing::info!(email = %account.email, "2FA pro admin dashboard zapnuto");
                audit(&state, &actor, "admin_2fa_enabled", "");
                with_set_cookie(
                    json_response(
                        StatusCode::OK,
                        json!({ "ok": true, "recovery_codes": codes }),
                    ),
                    clear_trusted_cookie(&state),
                )
            }
            Err(err) => {
                tracing::error!(%err, "zapnutí 2FA selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/totp/disable {current_password, code}
async fn security_totp_disable(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let password = parsed.current_password.unwrap_or_default();
    let code = parsed.code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !account.totp_enabled {
            return error_response(StatusCode::CONFLICT, "2FA není zapnuté.");
        }
        if !admin_auth::verify_password(&password, &account.password_hash) {
            return error_response(StatusCode::UNAUTHORIZED, "Heslo nesouhlasí.");
        }
        if verify_second_factor(&state, &account, &code) == SecondFactor::Invalid {
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        match state.db.disable_admin_totp(&account.email) {
            Ok(()) => {
                tracing::info!(email = %account.email, "2FA pro admin dashboard vypnuto");
                audit(
                    &state,
                    &actor,
                    "admin_2fa_disabled",
                    "důvěryhodná zařízení zneplatněna",
                );
                with_set_cookie(
                    json_response(StatusCode::OK, json!({ "ok": true })),
                    clear_trusted_cookie(&state),
                )
            }
            Err(err) => {
                tracing::error!(%err, "vypnutí 2FA selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/recovery/regenerate
/// {current_password, code?} – nové záložní kódy (staré přestanou
/// platit), zobrazené jen jednou. Kód je potřeba, jen když je
/// 2FA zapnuté.
async fn security_recovery_regenerate(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_account(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let password = parsed.current_password.unwrap_or_default();
    let code = parsed.code.unwrap_or_default();
    blocking(move || {
        let account = match load_account(&state, &actor) {
            Ok(account) => account,
            Err(response) => return response,
        };
        if !admin_auth::verify_password(&password, &account.password_hash) {
            return error_response(StatusCode::UNAUTHORIZED, "Heslo nesouhlasí.");
        }
        if account.totp_enabled
            && verify_second_factor(&state, &account, &code) == SecondFactor::Invalid
        {
            return error_response(StatusCode::UNAUTHORIZED, "Neplatný kód.");
        }
        let (codes, hashes_json) = new_recovery_codes_json();
        match state
            .db
            .set_admin_recovery_codes(&account.email, &hashes_json)
        {
            Ok(()) => {
                tracing::info!(email = %account.email, "záložní kódy admina přegenerovány");
                audit(&state, &actor, "admin_recovery_codes_regenerated", "");
                json_response(
                    StatusCode::OK,
                    json!({ "ok": true, "recovery_codes": codes }),
                )
            }
            Err(err) => {
                tracing::error!(%err, "uložení záložních kódů selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

// --- Správa účtů (jen plný admin) a přijetí pozvánky ---

/// GET /dashboard/api/security/accounts – všechny účty
/// dashboardu (bez hashů hesel/tokenů), jen plný admin.
async fn security_accounts_list(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    blocking(move || match state.db.admin_accounts() {
        Ok(accounts) => json_response(
            StatusCode::OK,
            json!({
                "data": accounts.iter().map(|a| json!({
                    "email": a.email,
                    "role": a.role.as_str(),
                    "totp_enabled": a.totp_enabled,
                    "invite_pending": a.invite_pending,
                    "invite_expires_at": a.invite_expires_at,
                    "invited_by": a.invited_by,
                    "created_at": a.created_at,
                    "is_self": a.email == actor.actor,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(err) => {
            tracing::error!(%err, "čtení účtů dashboardu selhalo");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    })
    .await
}

/// POST /dashboard/api/security/accounts/invite {email, role}
/// – pozve nový účet (nebo obnoví čekající pozvánku).
/// Vrací jednorázový odkaz, který admin pozvanému předá
/// bezpečnou cestou; heslo si pozvaný nastaví sám, admin ho
/// nikdy nevidí. Token se ukáže jen v této odpovědi.
async fn security_accounts_invite(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let Some(role) = parsed.role.as_deref().and_then(AdminRole::parse) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Role musí být admin, moderator, nebo town_operator.",
        );
    };
    if !admin_auth::valid_email(&email) {
        return error_response(StatusCode::BAD_REQUEST, "Zadejte platný e-mail.");
    }
    blocking(move || {
        let token = random_token();
        let token_hash = admin_auth::invite_token_hash(&token);
        let expires_at = now_secs() + admin_auth::INVITE_TTL_SECS;
        let created = state.db.create_invited_admin_account(
            &email,
            role,
            &token_hash,
            expires_at,
            &actor.actor,
            now_secs(),
        );
        let invited = match created {
            Ok(true) => Ok(true),
            // Účet existuje: obnovit jde jen čekající pozvánku,
            // aktivnímu účtu pozvánka heslo nepřepíše.
            Ok(false) => {
                state
                    .db
                    .refresh_admin_invite(&email, role, &token_hash, expires_at, &actor.actor)
            }
            Err(err) => Err(err),
        };
        match invited {
            Ok(true) => {
                tracing::info!(
                    email,
                    role = role.as_str(),
                    "pozvánka do dashboardu vytvořena"
                );
                audit(
                    &state,
                    &actor,
                    "admin_account_invite",
                    &format!("email={email} role={}", role.as_str()),
                );
                json_response(
                    StatusCode::OK,
                    json!({
                        "ok": true,
                        "email": email,
                        "role": role.as_str(),
                        "invite_path": format!("/dashboard/invite?token={token}"),
                        "expires_at": expires_at,
                    }),
                )
            }
            Ok(false) => error_response(
                StatusCode::CONFLICT,
                "Účet s tímto e-mailem už existuje a je aktivní.",
            ),
            Err(err) => {
                tracing::error!(%err, "vytvoření pozvánky selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// POST /dashboard/api/security/accounts/role {email, role}
/// – změní roli jiného účtu. Vlastní roli si admin nemění
/// a posledního admina degradovat nelze.
async fn security_accounts_role(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed = parse_body(&body);
    let email = parsed.email.unwrap_or_default().trim().to_lowercase();
    let Some(role) = parsed.role.as_deref().and_then(AdminRole::parse) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Role musí být admin, moderator, nebo town_operator.",
        );
    };
    if email == actor.actor {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Vlastní roli si změnit nelze, požádejte jiného admina.",
        );
    }
    blocking(move || match state.db.set_admin_role(&email, role) {
        Ok(AdminAccountChange::Done) => {
            audit(
                &state,
                &actor,
                "admin_account_role",
                &format!("email={email} role={}", role.as_str()),
            );
            json_response(StatusCode::OK, json!({ "ok": true }))
        }
        Ok(AdminAccountChange::NotFound) => {
            error_response(StatusCode::NOT_FOUND, "Účet neexistuje.")
        }
        Ok(AdminAccountChange::LastAdmin) => {
            error_response(StatusCode::CONFLICT, "Posledního admina nelze degradovat.")
        }
        Err(err) => {
            tracing::error!(%err, "změna role účtu selhala");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    })
    .await
}

/// POST /dashboard/api/security/accounts/delete {email}
/// – odebere jiný účet (i čekající pozvánku). Vlastní účet
/// ani posledního admina smazat nelze; session odebraného
/// účtu přestane platit okamžitě.
async fn security_accounts_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let email = parse_body(&body)
        .email
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if email == actor.actor {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Vlastní účet smazat nelze, požádejte jiného admina.",
        );
    }
    blocking(
        move || match state.db.delete_admin_account_by_email(&email) {
            Ok(AdminAccountChange::Done) => {
                state
                    .admin_sessions
                    .lock()
                    .expect("admin sessions mutex je otrávený")
                    .retain(|_, (_, session_email)| *session_email != email);
                audit(
                    &state,
                    &actor,
                    "admin_account_delete",
                    &format!("email={email}"),
                );
                json_response(StatusCode::OK, json!({ "ok": true }))
            }
            Ok(AdminAccountChange::NotFound) => {
                error_response(StatusCode::NOT_FOUND, "Účet neexistuje.")
            }
            Ok(AdminAccountChange::LastAdmin) => {
                error_response(StatusCode::CONFLICT, "Posledního admina nelze smazat.")
            }
            Err(err) => {
                tracing::error!(%err, "smazání účtu dashboardu selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        },
    )
    .await
}

/// GET /dashboard/invite?token=… – stránka přijetí pozvánky.
/// Token se ověří až při odeslání hesla; stránka sama nic
/// neprozradí (ani zda token platí).
async fn invite_page(headers: HeaderMap) -> Response {
    render(InvitePage {
        ui: Ui::from_headers(&headers),
    })
}

/// POST /dashboard/invite/accept {token, password,
/// password_confirm} – pozvaný si nastaví vlastní heslo.
/// Token je jednorázový a po 7 dnech vyprší; po přijetí je
/// účet rovnou přihlášený (2FA si může zapnout v Zabezpečení).
async fn invite_accept(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<
        axum::extract::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>,
    >,
    body: axum::body::Bytes,
) -> Response {
    let parsed = parse_body(&body);
    let token = parsed.token.unwrap_or_default();
    let password = parsed.password.unwrap_or_default();
    let confirm = parsed.password_confirm.unwrap_or_default();
    // Rate limit podle IP a hashe tokenu (token se neloguje).
    let keys = rate_limit_keys(
        &state,
        &headers,
        connect_info.as_ref().map(|ext| &ext.0),
        &admin_auth::invite_token_hash(&token),
    );
    if let Some(response) = check_rate_limit(&state, &keys) {
        return response;
    }
    if token.trim().is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "Chybí pozvánkový odkaz.");
    }
    if password.chars().count() < admin_auth::MIN_PASSWORD_LEN {
        return error_response(
            StatusCode::BAD_REQUEST,
            &format!(
                "Heslo musí mít aspoň {} znaků.",
                admin_auth::MIN_PASSWORD_LEN
            ),
        );
    }
    if password != confirm {
        return error_response(StatusCode::BAD_REQUEST, "Hesla se neshodují.");
    }
    blocking(move || {
        let hash = match admin_auth::hash_password(&password) {
            Ok(hash) => hash,
            Err(err) => {
                tracing::error!(%err, "hashování hesla pozvánky selhalo");
                return error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error");
            }
        };
        let token_hash = admin_auth::invite_token_hash(&token);
        match state.db.accept_admin_invite(&token_hash, &hash, now_secs()) {
            Ok(Some(account)) => {
                record_login_success(&state, &keys);
                audit(
                    &state,
                    &AdminIdentity::account(&account.email, account.role),
                    "admin_invite_accepted",
                    "",
                );
                let session = create_session(&state, &account.email);
                (
                    StatusCode::OK,
                    [(header::SET_COOKIE, session_cookie(&state, &session))],
                    axum::Json(json!({ "ok": true, "email": account.email })),
                )
                    .into_response()
            }
            Ok(None) => {
                record_login_failure(&state, &keys, "", "neplatná pozvánka");
                error_response(
                    StatusCode::UNAUTHORIZED,
                    "Pozvánka je neplatná, použitá, nebo vypršela. Požádejte admina o novou.",
                )
            }
            Err(err) => {
                tracing::error!(%err, "přijetí pozvánky selhalo");
                error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
            }
        }
    })
    .await
}

/// GET /dashboard/api/audit?limit=200 – poslední záznamy
/// audit logu admin akcí (nejnovější první), pro přihlášený
/// účet (admin i moderátor) a `x-admin-key`.
async fn audit_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = require_staff(&state, &headers) {
        return response;
    }
    let limit: i64 = query
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    blocking(move || match state.db.list_audit_log(limit) {
        Ok(entries) => json_response(
            StatusCode::OK,
            json!({
                "data": entries.iter().map(|e| json!({
                    "id": e.id,
                    "actor": e.actor,
                    "role": e.role,
                    "action": e.action,
                    "detail": e.detail,
                    "created_at": e.created_at,
                })).collect::<Vec<_>>(),
            }),
        ),
        Err(err) => {
            tracing::error!(%err, "čtení audit logu selhalo");
            error_response(StatusCode::INTERNAL_SERVER_ERROR, "Internal error")
        }
    })
    .await
}

// --- Správa databáze (/dashboard/database, jen plný admin) ---
//
// API je záměrně tady, ne v dashboard_api: ten se mountuje
// i pod /userdash/api, SQL konzole patří jen do admin
// dashboardu. Zápisy drží maintenance write zámek (ostatní
// požadavky mezitím čekají jako při obnově zálohy; middleware
// proto tyto cesty pouští bez read zámku, viz app.rs), před
// zápisem vznikne záloha pre-sql a každá operace se zapíše
// do audit logu bez SQL literálů (jen otisk).

fn db_error_response(err: &crate::db_admin::DbAdminError) -> Response {
    error_response(StatusCode::BAD_REQUEST, &err.to_string())
}

/// Záloha před zápisem z SQL konzole; selhání zápis nepovolí.
fn backup_before_sql(state: &AppState, reason: &str) -> Result<String, Response> {
    state.db.checkpoint().map_err(|err| {
        tracing::error!(%err, "WAL checkpoint před SQL zápisem selhal");
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Záloha před zápisem selhala (checkpoint), zápis neproběhl.",
        )
    })?;
    let backup = state.backups.create_backup(reason).map_err(|err| {
        tracing::error!(%err, "záloha před SQL zápisem selhala");
        error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Záloha před zápisem selhala, zápis neproběhl.",
        )
    })?;
    crate::backup_remote::spawn_after_backup_created(state, "system", "system", &backup.name);
    Ok(backup.name)
}

async fn database_overview(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    blocking(move || match crate::db_admin::overview(&state.db) {
        Ok(overview) => json_response(StatusCode::OK, json!({ "success": true, "data": overview })),
        Err(err) => db_error_response(&err),
    })
    .await
}

async fn database_table(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = require_full_admin(&state, &headers) {
        return response;
    }
    let Some(name) = query.get("name").filter(|v| !v.is_empty()).cloned() else {
        return error_response(StatusCode::BAD_REQUEST, "Chybí parametr name.");
    };
    let limit: usize = query
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);
    let offset: usize = query
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    blocking(
        move || match crate::db_admin::table_detail(&state.db, &name, limit, offset) {
            Ok(detail) => json_response(StatusCode::OK, json!({ "success": true, "data": detail })),
            Err(err) => db_error_response(&err),
        },
    )
    .await
}

#[derive(Deserialize)]
struct DatabaseQueryBody {
    sql: String,
    #[serde(default)]
    confirm_destructive: bool,
}

async fn database_query(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed: DatabaseQueryBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return error_response(StatusCode::BAD_REQUEST, "Neplatné tělo požadavku.");
        }
    };
    let kind = match crate::db_admin::classify_sql(&parsed.sql) {
        Ok(kind) => kind,
        Err(err) => return db_error_response(&err),
    };
    if kind == crate::db_admin::SqlKind::Destructive && !parsed.confirm_destructive {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Destruktivní SQL příkaz vyžaduje potvrzení. Před provedením se vytvoří záloha pre-sql.",
                "needs_confirmation": true,
            }),
        );
    }
    // Pre-sql záloha vzniká PŘED maintenance write zámkem:
    // plná záloha trvá sekundy a pod zámkem by po celou dobu
    // blokovala herní požadavky (naměřené p99 2,5 s). Hra
    // mezitím může uložit město, takže záloha je stav těsně
    // před zápisem, ne přesný snímek v okamžiku zápisu;
    // samotný SQL zápis pak běží pod write zámkem.
    let backup_name = if kind.is_write() {
        let backup_state = state.clone();
        match tokio::task::spawn_blocking(move || backup_before_sql(&backup_state, "pre-sql")).await
        {
            Ok(Ok(name)) => Some(name),
            Ok(Err(response)) => return response,
            Err(err) => {
                tracing::error!(%err, "záloha před SQL zápisem selhala");
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Záloha před zápisem selhala, zápis neproběhl.",
                );
            }
        }
    } else {
        None
    };
    // Zápis pod maintenance write zámkem: herní požadavky
    // mezitím čekají jen po dobu samotného SQL příkazu.
    // Čtení stačí read zámek.
    let maintenance = std::sync::Arc::clone(&state.maintenance);
    let _write_guard;
    let _read_guard;
    if kind.is_write() {
        _write_guard = maintenance.write().await;
    } else {
        _read_guard = maintenance.read().await;
    }
    let sql = parsed.sql;
    blocking(move || {
        let fingerprint = crate::db_admin::sql_fingerprint(&sql);
        match crate::db_admin::execute_sql(&state.db, &sql) {
            Ok(result) => {
                if kind.is_write() {
                    // SQL mohlo změnit cokoli v DB: cache měst
                    // vyčistit a plány eventů přepočítat.
                    state.town_cache.clear();
                    crate::event_schedule::reconcile(&state, now_secs());
                }
                audit(
                    &state,
                    &actor,
                    "db_sql",
                    &format!(
                        "kind={} sha256={} affected={} backup={} ok",
                        kind.as_str(),
                        fingerprint,
                        result.affected,
                        backup_name.as_deref().unwrap_or("-")
                    ),
                );
                json_response(
                    StatusCode::OK,
                    json!({
                        "success": true,
                        "data": {
                            "kind": result.kind,
                            "columns": result.columns,
                            "rows": result.rows,
                            "truncated": result.truncated,
                            "affected": result.affected,
                            "elapsed_ms": result.elapsed_ms,
                            "backup": backup_name,
                        }
                    }),
                )
            }
            Err(err) => {
                audit(
                    &state,
                    &actor,
                    "db_sql",
                    &format!(
                        "kind={} sha256={} backup={} error",
                        kind.as_str(),
                        fingerprint,
                        backup_name.as_deref().unwrap_or("-")
                    ),
                );
                db_error_response(&err)
            }
        }
    })
    .await
}

#[derive(Deserialize)]
struct DatabaseActionBody {
    action: String,
    #[serde(default)]
    confirm: bool,
}

async fn database_action(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_full_admin(&state, &headers) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let parsed: DatabaseActionBody = match serde_json::from_slice(&body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return error_response(StatusCode::BAD_REQUEST, "Neplatné tělo požadavku.");
        }
    };
    let Some(action) = crate::db_admin::DbAction::parse(&parsed.action) else {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Neznámá akce (integrity, checkpoint, analyze, vacuum).",
        );
    };
    if action.needs_backup() && !parsed.confirm {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({
                "error": "VACUUM vyžaduje potvrzení. Před provedením se vytvoří záloha.",
                "needs_confirmation": true,
            }),
        );
    }
    // Záloha před VACUUM stejně jako pre-sql: před zámkem,
    // aby plná záloha neblokovala herní požadavky.
    let backup_name = if action.needs_backup() {
        let backup_state = state.clone();
        match tokio::task::spawn_blocking(move || backup_before_sql(&backup_state, "pre-vacuum"))
            .await
        {
            Ok(Ok(name)) => Some(name),
            Ok(Err(response)) => return response,
            Err(err) => {
                tracing::error!(%err, "záloha před VACUUM selhala");
                return error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Záloha před VACUUM selhala, akce neproběhla.",
                );
            }
        }
    } else {
        None
    };
    // Údržba pod write zámkem jako zápisy z konzole.
    let maintenance = std::sync::Arc::clone(&state.maintenance);
    let _guard = maintenance.write().await;
    blocking(
        move || match crate::db_admin::run_action(&state.db, action) {
            Ok(message) => {
                audit(
                    &state,
                    &actor,
                    "db_action",
                    &format!(
                        "action={} backup={} ok",
                        action.as_str(),
                        backup_name.as_deref().unwrap_or("-")
                    ),
                );
                json_response(
                    StatusCode::OK,
                    json!({
                        "success": true,
                        "data": { "message": message, "backup": backup_name }
                    }),
                )
            }
            Err(err) => {
                audit(
                    &state,
                    &actor,
                    "db_action",
                    &format!("action={} error", action.as_str()),
                );
                db_error_response(&err)
            }
        },
    )
    .await
}

/// Statický asset dashboardu (CSS/JSON/obrázek/ikona):
/// silný ETag z otisku obsahu, `If-None-Match` vrátí
/// 304 bez těla, jinak hodinová veřejná cache. Assety
/// jsou vestavěné v binárce, takže se mění jen s verzí.
fn asset(headers: &HeaderMap, content_type: &'static str, body: &[u8]) -> Response {
    use sha2::{Digest, Sha256};
    let etag = format!("\"{:x}\"", Sha256::digest(body));
    let not_modified = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value.split(',').any(|candidate| {
                let candidate = candidate.trim().trim_start_matches("W/");
                candidate == "*" || candidate == etag
            })
        });
    if not_modified {
        return (
            StatusCode::NOT_MODIFIED,
            [
                (header::ETAG, etag),
                (header::CACHE_CONTROL, "public, max-age=3600".to_owned()),
            ],
        )
            .into_response();
    }
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type.to_owned()),
            (header::CACHE_CONTROL, "public, max-age=3600".to_owned()),
            (header::ETAG, etag),
        ],
        body.to_owned(),
    )
        .into_response()
}

/// Dekóduje base64 asset uložený jako text (aby šel nahrát
/// přes textový snapshot push na GitHub).
fn decode_b64_asset(encoded: &str) -> Vec<u8> {
    use base64::Engine;
    let cleaned: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .unwrap_or_default()
}

/// GET /favicon.ico i /dashboard/assets/favicon.ico –
/// donut ikona, ať prohlížeč nedostává 404.
pub async fn favicon(headers: HeaderMap) -> Response {
    static ICO: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    let bytes = ICO.get_or_init(|| decode_b64_asset(include_str!("../../assets/favicon.ico.b64")));
    asset(&headers, "image/x-icon", bytes)
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(general))
        .route("/event", get(event))
        .route("/users", get(users))
        .route("/players", get(players))
        .route("/savefiles", get(savefiles))
        .route("/backups", get(backups))
        .route("/config", get(config_page))
        .route("/logs", get(logs))
        .route("/console", get(console_page))
        .route("/security", get(security_page))
        .route("/audit", get(audit_page))
        .route("/bulk", get(bulk_page))
        .route("/logins", get(logins_page))
        .route("/stats", get(stats_page))
        .route("/database", get(database_page))
        .route("/gamedata", get(gamedata_page))
        .route("/dlc", get(dlc_page))
        .route("/mods", get(mods_page))
        .route("/townviewer", get(townviewer_page))
        .route("/commands", get(commands_page))
        .route("/crashes", get(crashes_page))
        .route("/client-crashes", get(client_crashes_page))
        .route("/apkpatcher", get(apkpatcher_page))
        .route("/setup", post(setup))
        .route("/invite", get(invite_page))
        .route("/invite/accept", post(invite_accept))
        .route("/login", post(login))
        .route("/login/totp", post(login_totp))
        .route("/logout", post(logout))
        .route("/api/audit", get(audit_list))
        .route("/api/database/overview", get(database_overview))
        .route("/api/database/completions", get(database_completions))
        .route("/api/crashes", get(crashes_list))
        .route("/api/client-disconnects", get(client_disconnects_list))
        .route(
            "/api/client-disconnects/clear",
            post(client_disconnects_clear),
        )
        .route(
            "/api/apk-patcher/inspect",
            post(apk_patcher_inspect).layer(axum::extract::DefaultBodyLimit::max(
                APK_PATCHER_MAX_UPLOAD + 1024 * 1024,
            )),
        )
        .route("/api/apk-patcher/patch", post(apk_patcher_patch))
        .route("/api/apk-patcher/download", get(apk_patcher_download))
        .route("/api/crashes/show", get(crashes_show))
        .route("/api/database/table", get(database_table))
        .route("/api/database/query", post(database_query))
        .route("/api/database/action", post(database_action))
        .route("/api/security/status", get(security_status))
        .route("/api/security/accounts", get(security_accounts_list))
        .route(
            "/api/security/accounts/invite",
            post(security_accounts_invite),
        )
        .route("/api/security/accounts/role", post(security_accounts_role))
        .route(
            "/api/security/accounts/delete",
            post(security_accounts_delete),
        )
        .route("/api/security/password", post(security_password))
        .route(
            "/api/security/trusted-devices",
            get(security_trusted_devices),
        )
        .route(
            "/api/security/trusted-devices/revoke",
            post(security_trusted_device_revoke),
        )
        .route(
            "/api/security/trusted-devices/revoke-all",
            post(security_trusted_devices_revoke_all),
        )
        .route("/api/security/totp/enable", post(security_totp_enable))
        .route("/api/security/totp/confirm", post(security_totp_confirm))
        .route("/api/security/totp/disable", post(security_totp_disable))
        .route(
            "/api/security/recovery/regenerate",
            post(security_recovery_regenerate),
        )
        .route(
            "/assets/dashboard.css",
            get(|headers: HeaderMap| async move {
                asset(
                    &headers,
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/dashboard.css"),
                )
            }),
        )
        .route(
            "/assets/userdash.css",
            get(|headers: HeaderMap| async move {
                asset(
                    &headers,
                    "text/css; charset=utf-8",
                    include_bytes!("../../assets/userdash.css"),
                )
            }),
        )
        .route(
            "/assets/events.json",
            get(|headers: HeaderMap| async move {
                asset(
                    &headers,
                    "application/json",
                    include_bytes!("../../assets/events.json"),
                )
            }),
        )
        .route(
            "/assets/userdash.jpg",
            // Obrázek je uložený jako base64 text (assets/userdash.jpg.b64),
            // aby šel nahrát přes textový snapshot push na GitHub.
            get(|headers: HeaderMap| async move {
                static JPG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
                let bytes = JPG.get_or_init(|| {
                    decode_b64_asset(include_str!("../../assets/userdash.jpg.b64"))
                });
                asset(&headers, "image/jpeg", bytes)
            }),
        )
        .route("/assets/favicon.ico", get(favicon))
        .nest("/api", super::dashboard_api::router())
}
