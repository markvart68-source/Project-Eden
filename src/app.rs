//! HTTP vrstva na axum/tower – náhrada za Express část `src/index.js`.
//!
//! Fáze 1: kořenový a health endpoint, middleware (request-id,
//! tracing, komprese, CORS, normalizace dvojitých lomítek jako
//! v originálu) a kompatibilní 404 odpověď. Fáze 2 přidává herní
//! API routy ([`crate::routes`]) a server-status middleware.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::extract::{ConnectInfo, MatchedPath, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};
use tower_http::trace::{MakeSpan, TraceLayer};

use crate::backup::BackupManager;
use crate::config::Config;
use crate::db::Database;
use crate::file_cache::JsonCache;
use crate::session::SessionManager;

/// Predikát: nekomprimovat odpovědi s `Accept-Ranges`
/// (DLC balíčky a indexy, viz `routes::dlc`).
#[derive(Clone, Copy)]
struct NotForAcceptRanges;

impl Predicate for NotForAcceptRanges {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        !response.headers().contains_key(header::ACCEPT_RANGES)
    }
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub db: Arc<Database>,
    /// Sdílený HTTP klient pro odchozí volání (TSTO API,
    /// DLC upstream): jeden connection pool a TLS relace
    /// místo nového klienta při každém volání.
    pub http_client: reqwest::Client,
    pub sessions: Arc<SessionManager>,
    pub started_at: Instant,
    /// Efektivní herní čas pro lobby/time; 0 = aktuální čas
    /// (global.lobbyTime). Drží ho plánovač eventů: aktivní
    /// naplánovaný event má přednost před ručním nastavením.
    pub lobby_time: Arc<AtomicI64>,
    /// Ručně nastavený herní čas z dashboardu (0 = aktuální
    /// čas); po skončení naplánovaného eventu se obnoví.
    pub manual_lobby_time: Arc<AtomicI64>,
    /// Id právě aktivního naplánovaného eventu (0 = žádný).
    pub active_schedule_id: Arc<AtomicI64>,
    /// Poslední kontrola plánů (unix sekundy) pro throttling.
    pub last_schedule_check: Arc<AtomicI64>,
    /// Deskriptor obnoveného eventu doplněný z katalogu
    /// (viz `event_restore`); neměnný po startu, změna
    /// konfigurace platí po restartu.
    pub event_restore: Arc<crate::event_restore::ResolvedRestore>,
    /// Běží právě obnovený event? Drží plánovač eventů
    /// pro přechody (audit/log/title screen politika).
    pub restore_active: Arc<AtomicBool>,
    /// Stav serveru pro dashboard (global.running); false → 503 mimo dashboard.
    pub running: Arc<AtomicBool>,
    /// Cesta ke config souboru pro dashboard (čtení/úprava konfigurace).
    pub config_path: Arc<PathBuf>,
    /// Přihlášení do dashboardu: náhodný session token →
    /// (čas vytvoření, e-mail účtu; role se čte z DB).
    /// Cookie tedy neobsahuje samotný admin_key jako v originálu.
    pub admin_sessions: Arc<Mutex<HashMap<String, (Instant, String)>>>,
    /// Čekající druhé kroky přihlášení (heslo OK, čeká se na
    /// TOTP kód): náhodný token → (e-mail, čas vytvoření).
    pub admin_pending_2fa: Arc<Mutex<HashMap<String, (String, Instant)>>>,
    /// Rate limiter neúspěšných přihlášení do dashboardu.
    pub login_rate_limiter: Arc<Mutex<crate::admin_auth::LoginRateLimiter>>,
    /// Rate limit herního API (na IP), viz [`crate::rate_limit`].
    pub game_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Rate limit odesílání ověřovacích kódů (na IP i e-mail).
    pub code_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Rate limit úprav měn v user dashboardu (na hráče).
    pub currency_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Rate limity veřejného režimu (`/public`): čtení,
    /// registrace a upload města (viz [`crate::routes::public`]).
    pub public_rate_limiter: Arc<Mutex<crate::rate_limit::SlidingWindowLimiter>>,
    /// Zálohy (Fáze 5, modul 24).
    pub backups: Arc<BackupManager>,
    /// Cache JSON konfigurací (Fáze 5, modul 25).
    pub file_cache: Arc<JsonCache>,
    /// LRU cache měst v paměti (viz [`crate::town_cache`]);
    /// disk zůstává zdrojem pravdy.
    pub town_cache: Arc<crate::town_cache::TownCache>,
    /// Maintenance zámek: běžné požadavky drží read zámek,
    /// obnova zálohy write zámek, aby se data neměnila pod rukama.
    pub maintenance: Arc<tokio::sync::RwLock<()>>,
    /// Stav autoupdateru pro dashboard (dostupná verze, chyby).
    pub updater: crate::updater::SharedUpdater,
    /// Živá konzole dashboardu: ring buffer log řádků +
    /// broadcast pro SSE stream (viz [`crate::logging`]).
    pub console: Arc<crate::logging::ConsoleHub>,
    /// Cache sprite katalogu town vieweru (viz `town_viewer`).
    pub town_viewer_assets: Arc<crate::town_viewer::TownViewerAssets>,
    /// Indexace DLC balíčků pro sprity town vieweru na pozadí
    /// (viz `town_viewer_dlc`).
    pub town_viewer_dlc: Arc<crate::town_viewer_dlc::DlcIndexManager>,
    /// Pojistky town vieweru: cache rozložení/souhrnů/zdrojů
    /// spritů, semafor generování a rate limit prohlížení
    /// (viz `town_viewer_guard`).
    pub town_viewer_guard: Arc<crate::town_viewer_guard::TownViewerGuard>,
    /// Limity těžkých dashboard endpointů (SQL konzole,
    /// analyzátor, editor měn, kontrola DLC, zálohy…),
    /// viz `dashboard_guard`.
    pub dashboard_guard: Arc<crate::dashboard_guard::DashboardGuard>,
    /// Sledování odpojení herního klienta (viz
    /// [`crate::client_disconnect`]); jen v paměti.
    pub client_disconnects: Arc<crate::client_disconnect::ClientDisconnectTracker>,
    /// Agregace neznámých cest a počítadla telemetrie
    /// (viz [`crate::diagnostics`]); jen v paměti.
    pub diagnostics: Arc<crate::diagnostics::Diagnostics>,
    /// Semafor souběžnosti herních požadavků
    /// (`game_max_concurrent_requests`, dávka 4); `None`
    /// při hodnotě 0 = bez limitu.
    pub game_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    /// Doménové fronty požadavků (land/friends/auth/
    /// identity/user/game/slow, viz `request_queues`);
    /// limity z konfigurace při startu.
    pub request_queues: Arc<crate::request_queues::RequestQueues>,
}

impl AppState {
    pub fn new(config: Config, db: Database, sessions: Arc<SessionManager>) -> Self {
        crate::metrics::handle();
        let backups = Arc::new(BackupManager::new(
            config.data_directory.clone(),
            config.backup_directory.clone(),
            config.max_backups,
            config.backup_interval_ms,
        ));
        let updater = Arc::new(crate::updater::UpdaterState::new(&config));
        let town_cache_mb = config.town_cache_mb;
        let client_disconnects =
            Arc::new(crate::client_disconnect::ClientDisconnectTracker::from_config(&config));
        let game_semaphore = (config.game_max_concurrent_requests > 0).then(|| {
            Arc::new(tokio::sync::Semaphore::new(
                config.game_max_concurrent_requests as usize,
            ))
        });
        let request_queues = Arc::new(crate::request_queues::RequestQueues::from_config(&config));
        let event_restore = Arc::new(config.event_restore.resolve());
        let state = Self {
            updater,
            event_restore,
            restore_active: Arc::new(AtomicBool::new(false)),
            config: Arc::new(config),
            db: Arc::new(db),
            http_client: reqwest::Client::new(),
            sessions,
            started_at: Instant::now(),
            lobby_time: Arc::new(AtomicI64::new(0)),
            manual_lobby_time: Arc::new(AtomicI64::new(0)),
            active_schedule_id: Arc::new(AtomicI64::new(0)),
            last_schedule_check: Arc::new(AtomicI64::new(0)),
            running: Arc::new(AtomicBool::new(true)),
            config_path: Arc::new(PathBuf::from("config.toml")),
            admin_sessions: Arc::new(Mutex::new(HashMap::new())),
            admin_pending_2fa: Arc::new(Mutex::new(HashMap::new())),
            login_rate_limiter: Arc::new(
                Mutex::new(crate::admin_auth::LoginRateLimiter::default()),
            ),
            game_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            code_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            currency_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            public_rate_limiter: Arc::new(Mutex::new(
                crate::rate_limit::SlidingWindowLimiter::default(),
            )),
            backups,
            file_cache: Arc::new(JsonCache::default()),
            town_cache: Arc::new(crate::town_cache::TownCache::new(town_cache_mb)),
            maintenance: Arc::new(tokio::sync::RwLock::new(())),
            console: crate::logging::console_hub(),
            town_viewer_assets: Arc::new(crate::town_viewer::TownViewerAssets::default()),
            town_viewer_dlc: Arc::new(crate::town_viewer_dlc::DlcIndexManager::default()),
            town_viewer_guard: Arc::new(crate::town_viewer_guard::TownViewerGuard::default()),
            dashboard_guard: Arc::new(crate::dashboard_guard::DashboardGuard::default()),
            client_disconnects,
            diagnostics: Arc::new(crate::diagnostics::Diagnostics::default()),
            game_semaphore,
            request_queues,
        };
        // Diagnostický snímek pro crash dump: jen počty a
        // stavy, nikdy tokeny, hesla ani e-maily hráčů.
        let diagnostic_state = state.clone();
        crate::crash::register_diagnostic_provider(move || {
            serde_json::json!({
                "online_players": diagnostic_state.sessions.active_player_count(),
                "users": diagnostic_state.db.user_count().unwrap_or(-1),
                "running": diagnostic_state.running.load(Ordering::Relaxed),
                "lobby_time": diagnostic_state.lobby_time.load(Ordering::Relaxed),
                "active_schedule_id": diagnostic_state.active_schedule_id.load(Ordering::Relaxed),
                "event_restore_state": diagnostic_state.event_restore.state(crate::routes::common::now_secs()).as_str(),
                "event_restore_active": diagnostic_state.restore_active.load(Ordering::Relaxed),
                "client_disconnect_records": diagnostic_state.client_disconnects.snapshot(crate::routes::common::now_secs()).summary.total_records,
                "town_cache_entries": diagnostic_state.town_cache.len(),
                "request_queues": serde_json::to_value(diagnostic_state.request_queues.snapshot()).unwrap_or_else(|_| serde_json::json!({})),
                "town_cache_bytes": diagnostic_state.town_cache.bytes(),
                "backups": diagnostic_state.backups.list_backups().len(),
                "last_backup_ms": diagnostic_state.backups.last_backup_ms(),
                "updater": serde_json::to_value(diagnostic_state.updater.snapshot()).unwrap_or_else(|_| serde_json::json!({})),
            })
        });
        // Naplánovaný event v okně se zapne hned při startu
        // (plány jsou v databázi, přežijí restart).
        crate::event_schedule::reconcile(&state, crate::routes::common::now_secs());
        state
    }

    pub fn with_config_path(mut self, path: PathBuf) -> Self {
        self.config_path = Arc::new(path);
        self
    }

    /// Předem spustí indexaci DLC spritů na pozadí.
    /// Dřív se indexace rozbíhala až při prvním otevření
    /// town vieweru / herních dat, takže „pre-cache“ po
    /// startu ani po přihlášení fakticky neexistovala a
    /// první zobrazení vždy čekalo na indexaci. Volání je
    /// idempotentní: běžící/hotová indexace se znovu
    /// nespouští a start ani přihlášení na ni nečekají.
    /// Předehřeje města a souhrny přátel při startu
    /// serveru (volá se na pozadí, start neblokuje).
    /// Dřív se města zahřívala až po přihlášení hráče a
    /// souhrny přátel až při prvním friendData, takže po
    /// restartu byla cache studená. Zahřívá se jen do
    /// limitu town cache, aby start u velkého serveru
    /// nevyhazoval právě načtená města LRU evikcí; disk
    /// zůstává zdrojem pravdy a zastaralé cesty se
    /// resolvují přes adresář hráče. Vrací
    /// (zahřátá města, hráči celkem).
    pub fn precache_towns_at_startup(&self) -> (usize, usize) {
        if !self.town_cache.enabled() {
            return (0, 0);
        }
        let Ok(records) = self.db.player_folder_records() else {
            return (0, 0);
        };
        let limit = self.config.town_cache_mb.saturating_mul(1024 * 1024);
        let mut warmed = 0;
        for record in &records {
            let Some(path) = crate::mayhem_id::resolve_player_file(
                &self.config.data_directory,
                &record.mayhem_id,
                "land",
                record.land_save_path.as_deref(),
            ) else {
                continue;
            };
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if metadata.len() == 0
                || (warmed > 0 && self.town_cache.bytes().saturating_add(metadata.len()) > limit)
            {
                continue;
            }
            if self.town_cache.warm(&record.mayhem_id, &path) {
                warmed += 1;
                let _ = self.town_cache.friend_summary(&record.mayhem_id, &path);
            }
        }
        (warmed, records.len())
    }

    /// Pre-cache DLC indexů (manifest + hlavní/verzované
    /// indexy) při startu; viz
    /// `routes::dlc::precache_dlc_indexes`. Vrací
    /// (indexů, balíčků), při vypnutém lokálním DLC (0, 0).
    pub fn precache_dlc_indexes(&self) -> (usize, usize) {
        if !self.config.serve_dlcs_locally {
            return (0, 0);
        }
        crate::routes::dlc::precache_dlc_indexes(&self.config.dlc_directory)
    }

    pub fn precache_dlc_index(&self) -> crate::town_viewer_dlc::DlcIndexStatus {
        if !self.config.town_viewer_dlc_enabled {
            return crate::town_viewer_dlc::DlcIndexStatus::disabled();
        }
        let supplied = self
            .town_viewer_assets
            .catalog(&self.config.town_viewer_assets_dir);
        let extra = self
            .town_viewer_guard
            .catalog_stems(&supplied.version, supplied.catalog.as_deref());
        self.town_viewer_dlc.ensure_background(
            &self.config.dlc_directory,
            &self.config.town_viewer_cache_dir,
            &extra,
        )
    }
}

/// Migrace adresáře jednoho hráče na
/// `<email>--<mayhemId>` včetně aktualizace uložených
/// cest v DB. Cesty se přepíšou jen tehdy, když míří
/// do standardního adresáře hráče (starý `<mayhemId>`
/// i e-mailový) nebo chybí; vlastní cesty mimo datový
/// adresář se nemění. E-mail se neloguje.
pub fn migrate_one_player_folder(
    config: &Config,
    db: &Database,
    email: Option<&str>,
    mayhem_id: &str,
    land_save_path: Option<&str>,
    currency_save_path: Option<&str>,
) -> Option<crate::mayhem_id::FolderMigration> {
    let report = crate::mayhem_id::migrate_player_folder(&config.data_directory, email, mayhem_id)?;
    let standard = |stored: Option<&str>| -> bool {
        let Some(stored) = stored.filter(|p| !p.trim().is_empty()) else {
            return true;
        };
        std::path::Path::new(stored)
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .and_then(crate::mayhem_id::mayhem_id_from_folder_name)
            == Some(mayhem_id)
    };
    let land = report.dir.join(format!("{mayhem_id}.land"));
    let currency = report.dir.join(format!("{mayhem_id}.currency"));
    if standard(land_save_path)
        && land_save_path != Some(land.to_string_lossy().as_ref())
        && let Err(err) = db.update_land_save_path(mayhem_id, &land.to_string_lossy())
    {
        tracing::warn!(%err, mayhem_id, "aktualizace LandSavePath po migraci adresáře selhala");
    }
    if standard(currency_save_path)
        && currency_save_path != Some(currency.to_string_lossy().as_ref())
        && let Err(err) = db.update_currency_save_path(mayhem_id, &currency.to_string_lossy())
    {
        tracing::warn!(%err, mayhem_id, "aktualizace CurrencySavePath po migraci adresáře selhala");
    }
    Some(report)
}

/// Migrace adresářů všech hráčů při startu serveru:
/// staré `data/<mayhemId>` se přejmenují na
/// `data/<email>--<mayhemId>`, anonymní hráči bez
/// e-mailu zůstávají. Selhání jednoho hráče start
/// neshodí a data zůstanou na místě.
pub fn migrate_player_folders(config: &Config, db: &Database) {
    let records = match db.player_folder_records() {
        Ok(records) => records,
        Err(err) => {
            tracing::warn!(%err, "migrace adresářů hráčů: výpis hráčů selhal");
            return;
        }
    };
    let (mut renamed, mut merged, mut conflicts) = (0usize, 0usize, 0usize);
    for record in &records {
        if let Some(report) = migrate_one_player_folder(
            config,
            db,
            record.email.as_deref(),
            &record.mayhem_id,
            record.land_save_path.as_deref(),
            record.currency_save_path.as_deref(),
        ) {
            renamed += usize::from(report.renamed);
            merged += report.merged_files;
            conflicts += report.conflicts;
        }
    }
    if renamed > 0 || merged > 0 || conflicts > 0 {
        tracing::info!(
            renamed,
            merged,
            conflicts,
            "adresáře hráčů migrovány na email--mayhemId"
        );
    }
}

/// Span HTTP požadavku bez citlivých query parametrů
/// (e-mail/datum narození z registrace, sig, tokeny).
#[derive(Clone, Copy)]
struct RedactedMakeSpan;

impl<B> MakeSpan<B> for RedactedMakeSpan {
    fn make_span(&mut self, request: &axum::http::Request<B>) -> tracing::Span {
        tracing::info_span!(
            "request",
            method = %request.method(),
            uri = %crate::logging::redacted_uri(request.uri()),
            version = ?request.version(),
        )
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/status", get(status_page))
        .route("/status.json", get(status_json))
        .route("/metrics", get(metrics_endpoint))
        .merge(crate::routes::router(&state.config))
        .fallback(not_found)
        .layer(from_fn_with_state(state.clone(), server_status))
        .layer(from_fn_with_state(
            state.clone(),
            dashboard_guard_middleware,
        ))
        .layer(from_fn_with_state(state.clone(), game_guard_middleware))
        .layer(from_fn_with_state(state.clone(), request_queue_middleware))
        .layer(from_fn_with_state(state.clone(), rate_limit_middleware))
        .layer(from_fn_with_state(state.clone(), metrics_middleware))
        .layer(
            CompressionLayer::new().compress_when(
                DefaultPredicate::new()
                    .and(NotForContentType::const_new("application/zip"))
                    .and(NotForContentType::const_new("application/octet-stream"))
                    // DLC odpovědi (Accept-Ranges) se nikdy
                    // negzipují: komprese by rozbila
                    // Content-Length, rozsahy pro obnovení
                    // stahování i platnost ETagu.
                    .and(NotForAcceptRanges),
            ),
        )
        // CORS jen na herní cesty (dávka 4): originál posílal
        // Access-Control-Allow-Origin: * všude, dashboardy
        // ale běží na stejném originu a CORS nepotřebují.
        .layer(from_fn(game_cors_middleware))
        .layer(PropagateRequestIdLayer::x_request_id())
        .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
        .layer(TraceLayer::new_for_http().make_span_with(RedactedMakeSpan))
        .with_state(state)
}

/// Celá aplikace včetně normalizace URL, která musí proběhnout
/// ještě před routingem (jinak `//health` nespadne na žádnou routu).
pub type AppService = tower::util::BoxCloneSyncService<Request, Response, std::convert::Infallible>;

pub fn service(state: AppState) -> AppService {
    use tower::ServiceBuilder;
    use tower::util::BoxCloneSyncService;

    BoxCloneSyncService::new(
        ServiceBuilder::new()
            .layer(from_fn(normalize_double_slash))
            .service(router(state)),
    )
}

/// Cesty s CORS hlavičkami: herní API a avatary (obrázek
/// může načítat cizí stránka/klient). Dashboardy, userdash,
/// public, DLC, health ani metriky CORS nemají.
fn is_cors_path(path: &str) -> bool {
    crate::rate_limit::is_game_api_path(path)
        || crate::rate_limit::is_code_send_path(path)
        || path == "/avatar"
        || path.starts_with("/avatar/")
        || path.starts_with("/rest/agerequirements")
}

/// CORS jen pro herní cesty (dávka 4, dřív permissive
/// všude): preflight `OPTIONS` na herní cestě odpoví 204,
/// odpověď dostane `Access-Control-Allow-Origin: *` jako
/// originál. Mimo herní cesty se žádné CORS hlavičky
/// nepřidávají a preflight spadne do routeru (404/405).
async fn game_cors_middleware(request: Request, next: Next) -> Response {
    if !is_cors_path(request.uri().path()) {
        return next.run(request).await;
    }
    let is_preflight = request.method() == axum::http::Method::OPTIONS
        && request.headers().contains_key(header::ORIGIN)
        && request
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let mut response = if is_preflight {
        StatusCode::NO_CONTENT.into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (
            header::ACCESS_CONTROL_ALLOW_METHODS,
            "GET, POST, PUT, DELETE, OPTIONS",
        ),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "authorization, content-type, nucleus_token, mh_auth_params, \
             land-update-token, x-auth-token, if-none-match",
        ),
        (
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "etag, retry-after, x-request-id",
        ),
        (header::ACCESS_CONTROL_MAX_AGE, "86400"),
    ] {
        headers.insert(name, axum::http::HeaderValue::from_static(value));
    }
    response
}

/// Doménové fronty požadavků (viz [`crate::request_queues`]):
/// požadavek se zařadí do fronty své domény (land, friends,
/// auth, identity, user, game, slow), čeká na permit
/// nejdéle do deadline domény a zpracování musí do
/// deadline skončit. Plná fronta i čekání přes deadline
/// = 503 s `Retry-After`, zpracování přes deadline = 504
/// s `Retry-After`. Běží až po rate limitu (429 má
/// přednost) a před globálním herním guardem, aby čekání
/// ve frontě nedrželo globální permit a zahlcená doména
/// neblokovala ostatní. Vypnuté přes
/// `request_queues_enabled = false`.
async fn request_queue_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    if !state.request_queues.is_enabled() {
        return next.run(request).await;
    }
    let Some(domain) =
        crate::request_queues::classify(request.method().as_str(), request.uri().path())
    else {
        return next.run(request).await;
    };
    let deadline = state
        .request_queues
        .deadline(domain)
        .map(|duration| Instant::now() + duration);
    let dashboard_path = {
        let path = request.uri().path();
        path.starts_with("/dashboard")
            || path.starts_with("/userdash")
            || path.starts_with("/public")
    };
    let permit = match state.request_queues.acquire(domain, deadline).await {
        Ok(permit) => permit,
        Err(rejection) => {
            tracing::warn!(
                domain = domain.as_str(),
                rejection = rejection.as_str(),
                "fronta domény je přetížená, vracím 503"
            );
            return queue_overload_response(dashboard_path, rejection.retry_after_secs());
        }
    };
    let Some(deadline) = deadline else {
        let response = next.run(request).await;
        permit.finish(false);
        return response;
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        permit.finish(true);
        tracing::warn!(
            domain = domain.as_str(),
            "deadline domény vypršel ve frontě, vracím 504"
        );
        return queue_timeout_response(dashboard_path);
    }
    match tokio::time::timeout(remaining, next.run(request)).await {
        Ok(response) => {
            permit.finish(false);
            response
        }
        Err(_) => {
            permit.finish(true);
            tracing::warn!(
                domain = domain.as_str(),
                "zpracování překročilo deadline domény, vracím 504"
            );
            queue_timeout_response(dashboard_path)
        }
    }
}

/// Overload odpověď fronty: dashboardy/userdash/public
/// čekají JSON chybu, herní klient prostý text jako
/// u globálního limitu souběžnosti.
fn queue_overload_response(dashboard_path: bool, retry_after_secs: u64) -> Response {
    if dashboard_path {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::RETRY_AFTER, retry_after_secs.to_string())],
            Json(serde_json::json!({
                "success": false,
                "error": "Server je přetížený. Zkus to znovu za chvíli."
            })),
        )
            .into_response();
    }
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [(header::RETRY_AFTER, retry_after_secs.to_string())],
        "Too many concurrent game requests",
    )
        .into_response()
}

fn queue_timeout_response(dashboard_path: bool) -> Response {
    if dashboard_path {
        return (
            StatusCode::GATEWAY_TIMEOUT,
            [(header::RETRY_AFTER, "1")],
            Json(serde_json::json!({
                "success": false,
                "error": "Požadavek překročil časový limit. Zkus to znovu."
            })),
        )
            .into_response();
    }
    (
        StatusCode::GATEWAY_TIMEOUT,
        [(header::RETRY_AFTER, "1")],
        "Game request timed out",
    )
        .into_response()
}

/// Timeout a limit souběžnosti herních požadavků (dávka 4,
/// config `game_request_timeout_secs` /
/// `game_max_concurrent_requests`, 0 = vypnuto). Platí jen
/// na herní API a odesílání ověřovacích kódů; DLC
/// stahování (dlouhé) ani dashboardy se neomezují.
/// Překročená souběžnost = 503, timeout = 504, obojí
/// s `Retry-After`. Při timeoutu se handler future zahodí;
/// případná spawn_blocking práce doběhne na pozadí.
async fn game_guard_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    if !crate::rate_limit::is_game_api_path(&path) && !crate::rate_limit::is_code_send_path(&path) {
        return next.run(request).await;
    }
    let _permit = match &state.game_semaphore {
        Some(semaphore) => match Arc::clone(semaphore).try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(_) => {
                tracing::warn!(path, "limit souběžnosti herních požadavků, vracím 503");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(header::RETRY_AFTER, "1")],
                    "Too many concurrent game requests",
                )
                    .into_response();
            }
        },
        None => None,
    };
    let timeout_secs = state.config.game_request_timeout_secs;
    if timeout_secs == 0 {
        return next.run(request).await;
    }
    match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        next.run(request),
    )
    .await
    {
        Ok(response) => response,
        Err(_) => {
            tracing::warn!(
                path,
                timeout_secs,
                "herní požadavek překročil timeout, vracím 504"
            );
            (
                StatusCode::GATEWAY_TIMEOUT,
                [(header::RETRY_AFTER, "1")],
                "Game request timed out",
            )
                .into_response()
        }
    }
}

/// Limity těžkých dashboard endpointů (viz
/// [`crate::dashboard_guard`]): rate limit na aktéra
/// (otisk session cookie / admin klíče, jinak IP) a semafor
/// souběžnosti kategorie. Překročení → 429, vyčerpaná
/// souběžnost → 503, obojí s `Retry-After` a JSON chybou,
/// kterou dashboardy zobrazí.
async fn dashboard_guard_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(category) =
        crate::dashboard_guard::classify(request.method().as_str(), request.uri().path())
    else {
        return next.run(request).await;
    };
    let actor = dashboard_actor_key(&state, &request);
    match state.dashboard_guard.check(category, &actor) {
        Ok(_permit) => next.run(request).await,
        Err(rejection) => {
            let retry_secs = rejection.retry_after().as_secs().max(1);
            let (status, message) = match rejection {
                crate::dashboard_guard::GuardRejection::RateLimited(_) => (
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "Příliš mnoho požadavků na tuto operaci. Zkus to znovu za {retry_secs} s."
                    ),
                ),
                crate::dashboard_guard::GuardRejection::Busy => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Operace právě běží a server je vytížený. Zkus to znovu za chvíli.".to_owned(),
                ),
            };
            tracing::warn!(
                category = category.as_str(),
                path = request.uri().path(),
                "limit těžkého dashboard endpointu, vracím {status}"
            );
            (
                status,
                [(header::RETRY_AFTER, retry_secs.to_string())],
                Json(serde_json::json!({ "success": false, "error": message })),
            )
                .into_response()
        }
    }
}

/// Klíč aktéra pro limity dashboardu: otisk session cookie
/// nebo admin klíče (hodnoty se nikam neukládají), jinak IP.
fn dashboard_actor_key(state: &AppState, request: &Request) -> String {
    use sha2::{Digest, Sha256};
    let headers = request.headers();
    let secret = crate::routes::dashboard::cookie_value(headers, "adminSession")
        .or_else(|| crate::routes::dashboard::cookie_value(headers, "userToken"))
        .or_else(|| {
            headers
                .get("x-admin-key")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        });
    if let Some(secret) = secret.filter(|v| !v.is_empty()) {
        return format!("session:{:x}", Sha256::digest(secret.as_bytes()));
    }
    let connect_info = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .copied();
    format!(
        "ip:{}",
        crate::rate_limit::client_ip(
            headers,
            connect_info.as_ref(),
            &state.config.trusted_proxies
        )
    )
}

/// Rate limiting (viz [`crate::rate_limit`]): herní API na IP
/// a odesílání ověřovacích kódů na IP (e-mailový limit kódů
/// kontrolují až handlery po validaci). Dashboard, DLC,
/// health ani metriky se neomezují. Překročení → 429
/// s hlavičkou `Retry-After`.
async fn rate_limit_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let is_code =
        crate::rate_limit::is_code_send_path(path) && request.method() == axum::http::Method::POST;
    let is_game = crate::rate_limit::is_game_api_path(path);
    if is_code || is_game {
        let connect_info = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .copied();
        let ip = crate::rate_limit::client_ip(
            request.headers(),
            connect_info.as_ref(),
            &state.config.trusted_proxies,
        );
        let retry_after = if is_code {
            let key = format!("code-ip:{ip}");
            state
                .code_rate_limiter
                .lock()
                .expect("code rate limiter mutex je otrávený")
                .check(
                    &key,
                    state.config.rate_limit_code_ip_per_10_minutes,
                    crate::rate_limit::CODE_WINDOW,
                )
        } else {
            let key = format!("game-ip:{ip}");
            state
                .game_rate_limiter
                .lock()
                .expect("game rate limiter mutex je otrávený")
                .check(
                    &key,
                    state.config.rate_limit_game_per_minute,
                    crate::rate_limit::GAME_WINDOW,
                )
        };
        if let Some(retry_after) = retry_after {
            tracing::warn!(%ip, path, "rate limit překročen, vracím 429");
            let retry_secs = retry_after.as_secs().max(1).to_string();
            // Tvar odpovědi podle endpointu: progreg/code čeká
            // JSON s message, ostatní prostý text.
            if path == "/proxy/identity/progreg/code" {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    [(header::RETRY_AFTER, retry_secs)],
                    Json(serde_json::json!({ "message": "Too many requests" })),
                )
                    .into_response();
            }
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_secs)],
                "Too many requests",
            )
                .into_response();
        }
    }
    next.run(request).await
}

/// serverStatusMiddleware originálu: vypnutý server vrací 503 všude
/// kromě dashboardu (jinak by nešel znovu zapnout). Kořen a health
/// zůstávají dostupné jako v originálu (`/` je mimo routes router).
async fn server_status(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    if !state.running.load(Ordering::Relaxed)
        && !path.starts_with("/dashboard")
        && path != "/"
        && path != "/health"
        && path != "/metrics"
        // Status stránka musí umět nahlásit i vypnutý server.
        && path != "/status"
        && path != "/status.json"
        // Avatary jsou veřejné obrázky; dashboardy je mají
        // ukazovat i při vypnutém herním serveru.
        && !path.starts_with("/avatar")
        // Veřejný dashboard má umět nahlásit offline stav
        // (registrace/upload samy vrací 503, viz routes::public).
        && !path.starts_with("/public")
    {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::response::Html("<h1>503 Service Temporarily Unavailable</h1>"),
        )
            .into_response();
    }
    // Obnova zálohy si bere write zámek sama; ostatní požadavky
    // drží read zámek po celou dobu zpracování. Stejně tak
    // zápisy z SQL konzole a údržba databáze (handler si bere
    // read/write zámek podle druhu příkazu).
    if path.ends_with("/backups/restore")
        || path.ends_with("/api/database/query")
        || path.ends_with("/api/database/action")
    {
        return next.run(request).await;
    }
    let _guard = state.maintenance.read().await;
    next.run(request).await
}

/// Prometheus metriky jako middleware originálu (modul 27).
/// Route label je šablona routy, ne konkrétní URL (kardinalita).
/// Zároveň zaznamenává herní/DLC požadavky pro sledování
/// odpojení klienta (viz [`crate::client_disconnect`]): jen
/// metoda, šablona endpointu, stav a verze klienta; token
/// a IP jdou dál jen jako otisk, tělo ani query se nečtou.
async fn metrics_middleware(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().to_string();
    let matched = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned());
    let route = matched.clone().unwrap_or_else(|| "unmatched".to_owned());
    let path = request.uri().path().to_owned();
    let dlc_prefix = state.config.local_dlc_folder.clone();
    let track = state.client_disconnects.enabled()
        && (crate::rate_limit::is_game_api_path(&path)
            || crate::client_disconnect::classify(&method, &path, &dlc_prefix) == "dlc");
    let tracked = track.then(|| {
        let headers = request.headers();
        let session_key = crate::routes::common::request_token(headers)
            .map(|token| crate::client_disconnect::hash_key(&token));
        let connect_info = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .copied();
        let ip_hash = crate::client_disconnect::hash_key(&crate::rate_limit::client_ip(
            headers,
            connect_info.as_ref(),
            &state.config.trusted_proxies,
        ));
        (
            session_key,
            ip_hash,
            crate::client_disconnect::client_version(headers),
            crate::client_disconnect::sanitize_endpoint(matched.as_deref(), &path),
            crate::client_disconnect::classify(&method, &path, &dlc_prefix),
        )
    });
    let started = Instant::now();
    let response = next.run(request).await;
    if matched.is_none() {
        // Neznámá cesta: agregace pro dashboard + metriky,
        // jen metoda a normalizovaná cesta bez ID a query.
        let normalized = state.diagnostics.record_unknown(&method, &path);
        crate::metrics::record_unknown_route(&method, &normalized);
    }
    crate::metrics::record_http(
        &method,
        &route,
        response.status().as_u16(),
        started.elapsed().as_secs_f64() * 1000.0,
        state.sessions.active_player_count(),
    );
    if let Some((session_key, ip_hash, version, endpoint, category)) = tracked {
        state.client_disconnects.record(
            session_key.as_deref(),
            Some(&ip_hash),
            version,
            &method,
            endpoint,
            category,
            response.status().as_u16(),
            crate::routes::common::now_secs(),
        );
    }
    response
}

/// GET /metrics – Prometheus text format. Standardně jen pro
/// admina (viz `metrics_require_admin`), originál byl veřejný.
async fn metrics_endpoint(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if state.config.metrics_require_admin && !crate::routes::dashboard::is_admin(&state, &headers) {
        return crate::routes::dashboard::admin_unauthorized();
    }
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        crate::metrics::render(state.started_at.elapsed().as_secs()),
    )
        .into_response()
}

/// Kompatibilní s originálem: `GET /` → `Hello, World!`
async fn root() -> &'static str {
    "Hello, World!"
}

/// Kompatibilní s originálem: neznámá cesta → `Do'h! Error 404`.
/// Neznámé cesty pod dashboardy (`/dashboard/…`,
/// `/userdash/…`, `/public/…`) vnořené routery neobslouží,
/// takže bezpečnostní hlavičky (CSP apod.) musí doplnit
/// fallback; holé `/dashboard/` přesměruje na `/dashboard`
/// (stejně userdash/public, query se zachová).
async fn not_found(uri: Uri) -> Response {
    let path = uri.path();
    for mount in ["/dashboard", "/userdash", "/public"] {
        if path == format!("{mount}/") {
            let target = match uri.query() {
                Some(query) => format!("{mount}?{query}"),
                None => mount.to_owned(),
            };
            let mut response = axum::response::Redirect::permanent(&target).into_response();
            crate::routes::apply_security_headers(response.headers_mut());
            return response;
        }
        if path.starts_with(&format!("{mount}/")) {
            let mut response = (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
            crate::routes::apply_security_headers(response.headers_mut());
            return response;
        }
    }
    (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response()
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: &'static str,
    uptime_secs: u64,
    database: &'static str,
    user_count: Option<i64>,
    active_sessions: usize,
}

async fn health(State(state): State<AppState>) -> Response {
    let db = Arc::clone(&state.db);
    // rusqlite je synchronní – databázové volání patří do spawn_blocking.
    let db_result = tokio::task::spawn_blocking(move || {
        db.ping()?;
        db.user_count()
    })
    .await;

    let (database, user_count, status_code) = match db_result {
        Ok(Ok(count)) => ("ok", Some(count), StatusCode::OK),
        Ok(Err(err)) => {
            tracing::error!(%err, "health check databáze selhal");
            ("error", None, StatusCode::SERVICE_UNAVAILABLE)
        }
        Err(err) => {
            tracing::error!(%err, "health check task selhal");
            ("error", None, StatusCode::SERVICE_UNAVAILABLE)
        }
    };

    let body = HealthResponse {
        status: if status_code == StatusCode::OK {
            "ok"
        } else {
            "degraded"
        },
        version: env!("CARGO_PKG_VERSION"),
        uptime_secs: state.started_at.elapsed().as_secs(),
        database,
        user_count,
        active_sessions: state.sessions.active_player_count(),
    };
    (status_code, Json(body)).into_response()
}

/// Veřejná status stránka (`/status`, JSON na `/status.json`
/// nebo `/status?format=json`). Jen necitlivé údaje: název
/// serveru z configu, online stav, počet připojených hráčů,
/// verze a uptime – žádné e-maily, klíče ani cesty. Bez dotazu
/// do databáze, takže server nezatěžuje; vypnutá přes
/// `status_page_enabled = false` vrací stejné 404 jako
/// neznámá cesta.
#[derive(Serialize)]
struct StatusResponse {
    status: &'static str,
    online: bool,
    server_name: String,
    version: &'static str,
    players_online: usize,
    uptime_secs: u64,
}

fn status_data(state: &AppState) -> StatusResponse {
    let online = state.running.load(Ordering::Relaxed);
    StatusResponse {
        status: if online { "online" } else { "offline" },
        online,
        server_name: state.config.server_name.clone(),
        version: env!("CARGO_PKG_VERSION"),
        players_online: state.sessions.active_player_count(),
        uptime_secs: state.started_at.elapsed().as_secs(),
    }
}

fn status_json_response(state: &AppState) -> Response {
    if !state.config.status_page_enabled {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    }
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "public, max-age=5")],
        Json(status_data(state)),
    )
        .into_response()
}

async fn status_json(State(state): State<AppState>) -> Response {
    status_json_response(&state)
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn format_uptime(secs: u64) -> String {
    let (days, hours, minutes) = (secs / 86_400, (secs % 86_400) / 3600, (secs % 3600) / 60);
    if days > 0 {
        format!("{days} d {hours} h {minutes} min")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min")
    } else {
        format!("{secs} s")
    }
}

async fn status_page(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if query.get("format").is_some_and(|format| format == "json") {
        return status_json_response(&state);
    }
    if !state.config.status_page_enabled {
        return (StatusCode::NOT_FOUND, "Do'h! Error 404").into_response();
    }
    let data = status_data(&state);
    let name = escape_html(&data.server_name);
    let (state_label, state_color) = if data.online {
        ("Online", "#2e7d32")
    } else {
        ("Offline", "#c62828")
    };
    let html = format!(
        "<!DOCTYPE html>\n<html lang=\"cs\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n\
         <title>{name} – status serveru</title>\n\
         <style>body{{font-family:system-ui,sans-serif;margin:2rem auto;max-width:32rem;padding:0 1rem}}\
         .dot{{display:inline-block;width:.8rem;height:.8rem;border-radius:50%;background:{state_color}}}\
         table{{border-collapse:collapse}}td{{padding:.3rem 1rem .3rem 0}}</style>\n</head>\n<body>\n\
         <h1>{name}</h1>\n\
         <p><span class=\"dot\"></span> <strong>{state_label}</strong></p>\n\
         <table>\n\
         <tr><td>Připojení hráči</td><td>{players}</td></tr>\n\
         <tr><td>Verze serveru</td><td>{version}</td></tr>\n\
         <tr><td>Uptime</td><td>{uptime}</td></tr>\n\
         </table>\n</body>\n</html>\n",
        players = data.players_online,
        version = data.version,
        uptime = format_uptime(data.uptime_secs),
    );
    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "public, max-age=5")],
        axum::response::Html(html),
    )
        .into_response()
}

/// Originál přepisuje `//director` na `/director` – herní klient občas
/// posílá dvojité lomítko. Zachováváme stejné chování.
async fn normalize_double_slash(mut request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path.starts_with("//") {
        let normalized = format!("/{}", path.trim_start_matches('/'));
        let new_uri = match request.uri().query() {
            Some(query) => format!("{normalized}?{query}"),
            None => normalized,
        };
        if let Ok(uri) = new_uri.parse::<Uri>() {
            tracing::debug!(original = %crate::logging::redacted_uri(request.uri()), normalized = %crate::logging::redacted_uri(&uri), "normalizována URL");
            *request.uri_mut() = uri;
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::session::SessionManager;

    fn test_router() -> AppService {
        let state = AppState::new(
            Config::default(),
            Database::open_in_memory().unwrap(),
            Arc::new(SessionManager::default()),
        );
        service(state)
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn root_matches_original() {
        let response = test_router()
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().contains_key("x-request-id"));
        assert_eq!(body_text(response).await, "Hello, World!");
    }

    #[tokio::test]
    async fn health_reports_database_and_sessions() {
        let response = test_router()
            .oneshot(Request::get("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["status"], "ok");
        assert_eq!(body["database"], "ok");
        assert_eq!(body["user_count"], 0);
        assert_eq!(body["active_sessions"], 0);
    }

    fn test_router_with(config: Config) -> (AppService, AppState) {
        let state = AppState::new(
            config,
            Database::open_in_memory().unwrap(),
            Arc::new(SessionManager::default()),
        );
        (service(state.clone()), state)
    }

    #[tokio::test]
    async fn status_page_html_and_json() {
        let config = Config {
            server_name: "Můj <server>".to_owned(),
            admin_key: "tajny-klic".to_owned(),
            ..Config::default()
        };
        let (app, _state) = test_router_with(config);

        let response = app
            .clone()
            .oneshot(Request::get("/status").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert!(body.contains("Online"), "{body}");
        assert!(body.contains("Můj &lt;server&gt;"), "{body}");
        assert!(body.contains(env!("CARGO_PKG_VERSION")), "{body}");
        assert!(!body.contains("tajny-klic"), "{body}");

        for uri in ["/status.json", "/status?format=json"] {
            let response = app
                .clone()
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
            assert_eq!(body["status"], "online", "{uri}");
            assert_eq!(body["online"], true, "{uri}");
            assert_eq!(body["server_name"], "Můj <server>", "{uri}");
            assert_eq!(body["players_online"], 0, "{uri}");
            assert_eq!(body["version"], env!("CARGO_PKG_VERSION"), "{uri}");
            assert!(body.get("admin_key").is_none(), "{uri}");
        }
    }

    #[tokio::test]
    async fn status_page_disabled_is_404_and_offline_still_reports() {
        let config = Config {
            status_page_enabled: false,
            ..Config::default()
        };
        let (app, _state) = test_router_with(config);
        for uri in ["/status", "/status.json", "/status?format=json"] {
            let response = app
                .clone()
                .oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }

        // Vypnutý server (dashboard Stop) status stránka nahlásí,
        // místo aby sama vracela 503.
        let (app, state) = test_router_with(Config::default());
        state.running.store(false, Ordering::Relaxed);
        let response = app
            .oneshot(Request::get("/status.json").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = serde_json::from_str(&body_text(response).await).unwrap();
        assert_eq!(body["status"], "offline");
        assert_eq!(body["online"], false);
    }

    #[tokio::test]
    async fn queue_execution_deadline_is_504_and_counts_timeout() {
        // Pomalý handler v game doméně s deadline 1 s:
        // zpracování přes deadline = 504 + Retry-After
        // a timeout ve statistikách domény.
        let config = Config {
            queue_game_deadline_secs: 1,
            ..Config::default()
        };
        let state = AppState::new(
            config,
            Database::open_in_memory().unwrap(),
            Arc::new(SessionManager::default()),
        );
        let app = Router::new()
            .route(
                "/mh/games/lobby/time",
                get(|| async {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    "slow"
                }),
            )
            .layer(from_fn_with_state(state.clone(), request_queue_middleware))
            .with_state(state.clone());
        let response = app
            .oneshot(
                Request::get("/mh/games/lobby/time")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(response.headers().contains_key("retry-after"));
        let snapshot = state.request_queues.snapshot();
        let game = snapshot
            .domains
            .iter()
            .find(|domain| domain.domain == "game")
            .unwrap();
        assert_eq!(game.active, 0);
        assert_eq!(game.timeouts_total, 1);
        assert_eq!(game.completed_total, 1);
    }

    #[tokio::test]
    async fn unknown_route_and_double_slash() {
        let app = test_router();
        let response = app
            .clone()
            .oneshot(Request::get("/neexistuje").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(body_text(response).await, "Do'h! Error 404");

        let response = app
            .oneshot(Request::get("//health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}
