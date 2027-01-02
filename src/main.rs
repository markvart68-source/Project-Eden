//! Vstupní bod serveru – náhrada za `src/index.js` originálu.
//!
//! Start: načti konfiguraci → inicializuj logování (konzole +
//! `latest.log`) → otevři databázi → spusť axum server
//! s graceful shutdown (Ctrl-C / SIGTERM), periodické čištění
//! prošlých sessions a automatické zálohy.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use project_eden::app::{AppState, service};
use project_eden::config::Config;
use project_eden::db::Database;
use project_eden::session::{CLEANUP_INTERVAL, SessionManager};

#[tokio::main]
async fn main() {
    project_eden::crash::install_panic_hook();
    match run_server().await {
        Ok(()) => {}
        Err(err) => {
            let reason = format!("server skončil chybou: {err:#}");
            eprintln!("{reason}");
            project_eden::crash::record_crash_registered(
                &reason,
                &std::backtrace::Backtrace::force_capture().to_string(),
            );
            std::process::exit(1);
        }
    }
}

async fn run_server() -> anyhow::Result<()> {
    // Skrytý příkaz launcheru/elevace pro nastavení Windows
    // Firewallu; normální start ho nemá a pokračuje dál.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(code) = project_eden::firewall::handle_cli_args(&args) {
        std::process::exit(code);
    }
    // Sjednocené CLI: `project-eden-server <příkaz> …`
    // (viz cli/commands; server se při něm nespouští).
    if let Some(code) = project_eden::cli::handle_cli_args(&args) {
        std::process::exit(code);
    }
    let config_path = args
        .iter()
        .position(|arg| arg == "--config")
        .and_then(|index| args.get(index + 1))
        .cloned()
        .or_else(|| {
            args.iter()
                .find(|arg| arg.starts_with("--config="))
                .map(|arg| arg.trim_start_matches("--config=").to_owned())
        })
        .or_else(|| args.iter().find(|arg| !arg.starts_with('-')).cloned())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.toml"));
    let config = Config::load_or_create(&config_path)
        .with_context(|| format!("konfigurace {}", config_path.display()))?;
    project_eden::crash::register_config(&config);
    // Skrytý testovací pád pro smoke test autorestartu a
    // crash logu; v nápovědě záměrně není.
    if args.iter().any(|arg| arg == "--simulate-crash") {
        panic!("simulovaný pád (--simulate-crash)");
    }

    project_eden::logging::init(config.verbose);
    // Varování z konfigurace (nekontrolovaný ověřovací kód,
    // TSTO bez týmu, dashboard přes HTTP, fallback kód) –
    // stejný seznam ukazuje admin dashboard na General.
    for warning in project_eden::diagnostics::config_warnings(&config) {
        tracing::warn!(code = warning.code, "{}", warning.cs);
    }
    // Windows Firewall: při interaktivním spuštění zajisti
    // příchozí pravidlo pro port serveru (případně jeden UAC
    // dotaz). Selhání/odmítnutí start neblokuje.
    let firewall_done = project_eden::firewall::maybe_setup(&config);

    // HTTPS se ověří hned na začátku: chybný/chybějící
    // certifikát při zapnutém https_enabled znamená chybu
    // startu, ne tichý běh jen přes HTTP.
    let https_config = project_eden::tls::https_server_config(&config)
        .context("HTTPS konfigurace (https_enabled/https_cert_path/https_key_path)")?;

    // Úklid .old binárky po předchozí automatické aktualizaci.
    project_eden::updater::cleanup_old_binary();

    // DLC složka musí existovat, aby do ní šlo rovnou nahrát DLC
    // soubory (originál ji nechával vytvořit ručně podle README).
    if config.serve_dlcs_locally
        && let Err(err) = std::fs::create_dir_all(&config.dlc_directory)
    {
        tracing::warn!(
            %err,
            path = %config.dlc_directory.display(),
            "nelze vytvořit DLC adresář"
        );
    }

    let db_path = config.database_path();
    // Čtecí pool SQLite: výchozí 2 (0 = vypnutý).
    // Selhání poolu start neshodí.
    let db = Database::open_with_read_pool(&db_path, config.db_read_pool_size)
        .with_context(|| format!("databáze {}", db_path.display()))?;
    tracing::info!(
        path = %db_path.display(),
        journal_mode = %db.journal_mode().unwrap_or_else(|_| "?".to_owned()),
        users = db.user_count().unwrap_or(-1),
        read_pool = db.read_pool_size(),
        "databáze připravena"
    );

    // Adresáře hráčů: staré data/<mayhemId> se bezpečně
    // přejmenují na data/<email>--<mayhemId>, aby bylo
    // poznat, čí město ve složce je; anonymní hráči bez
    // e-mailu zůstávají. Selhání start neshodí.
    project_eden::app::migrate_player_folders(&config, &db);

    // Nouzový reset účtů dashboardu (zapomenuté heslo/2FA):
    // admin_reset = true v configu při startu smaže VŠECHNY
    // účty (adminy i moderátory) a dashboard znovu nabídne
    // setup prvního admina. Volbu pak zase vypnout.
    if config.admin_reset {
        match db.delete_admin_account() {
            Ok(removed) => tracing::warn!(
                removed,
                "admin_reset je zapnutý – všechny účty dashboardu smazány, dashboard nabídne nový setup; \
                 po vytvoření účtu admin_reset v config.toml zase vypni"
            ),
            Err(err) => tracing::error!(%err, "smazání admin účtu (admin_reset) selhalo"),
        }
    }

    let sessions = Arc::new(SessionManager::default());

    let addr: SocketAddr = format!("{}:{}", config.ip, config.listen_port)
        .parse()
        .with_context(|| format!("neplatná adresa {}:{}", config.ip, config.listen_port))?;
    let state = AppState::new(config, db, sessions).with_config_path(config_path);
    spawn_session_cleanup(
        Arc::clone(&state.sessions),
        Arc::clone(&state.client_disconnects),
    );
    spawn_backup_scheduler(state.clone());
    project_eden::event_schedule::spawn_scheduler(state.clone());
    project_eden::updater::spawn_startup_check(state.clone());
    // Volitelný Discord Rich Presence (výchozí vypnutý; běží
    // v pozadí a jeho selhání server nikdy neovlivní).
    project_eden::discord_presence::spawn(state.clone());
    // Kontrola integrity databáze a town souborů na pozadí;
    // listening neblokuje a nález server neshodí (jen log).
    // Úklid starých .bak kopií měst na pozadí (strop počtu
    // a stáří z konfigurace; nejnovější kopie zůstává).
    {
        let data_dir = state.config.data_directory.clone();
        let keep = state.config.town_backup_keep;
        let max_age_days = state.config.town_backup_max_age_days;
        let history_limits = state.config.town_history_limits();
        tokio::task::spawn_blocking(move || {
            let report =
                project_eden::town_backup::prune_all_town_backups(&data_dir, keep, max_age_days);
            if report.removed > 0 {
                tracing::info!(
                    removed = report.removed,
                    kept = report.kept,
                    "úklid .bak kopií měst při startu"
                );
            }
            // Stejný úklid pro historii verzí měst; při
            // vypnuté historii se existující verze nemažou.
            if let Some(limits) = history_limits {
                let report = project_eden::town_history::prune_all_versions(
                    &data_dir,
                    limits.keep,
                    limits.max_age_days,
                );
                if report.removed > 0 {
                    tracing::info!(
                        removed = report.removed,
                        kept = report.kept,
                        "úklid historie verzí měst při startu"
                    );
                }
            }
        });
    }
    // Pre-cache DLC indexu hned po startu (na pozadí),
    // ne až při prvním otevření town vieweru.
    let dlc_precache = state.precache_dlc_index();
    tracing::info!(state = dlc_precache.state, "pre-cache DLC indexu spuštěna");
    // Předehřátí měst a souhrnů přátel při startu na
    // pozadí; listening ani start na něj nečekají.
    {
        let precache_state = state.clone();
        tokio::task::spawn_blocking(move || {
            let (warmed, total) = precache_state.precache_towns_at_startup();
            tracing::info!(
                warmed,
                total,
                cache_entries = precache_state.town_cache.len(),
                cache_bytes = precache_state.town_cache.bytes(),
                "pre-cache měst při startu hotová"
            );
            let (indexes, packages) = precache_state.precache_dlc_indexes();
            tracing::info!(indexes, packages, "pre-cache DLC indexů při startu hotová");
        });
    }
    project_eden::integrity::spawn(
        Arc::clone(&state.db),
        state.config.data_directory.clone(),
        state.config.integrity_check_on_start,
    );
    // Kanál, kterým updater po instalaci vyžádá graceful shutdown;
    // novou binárku pak spustí kód níže po ukončení serveru.
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    project_eden::updater::register_shutdown(shutdown_tx);

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("nelze naslouchat na {addr}"))?;
    // HTTPS listener se binduje ještě před spuštěním HTTP,
    // aby při obsazeném https_port server nenastartoval napůl.
    let https_listener = match &https_config {
        Some(_) => {
            let https_addr: SocketAddr = format!("{}:{}", state.config.ip, state.config.https_port)
                .parse()
                .with_context(|| {
                    format!(
                        "neplatná HTTPS adresa {}:{}",
                        state.config.ip, state.config.https_port
                    )
                })?;
            let listener = tokio::net::TcpListener::bind(https_addr)
                .await
                .with_context(|| format!("nelze naslouchat na HTTPS {https_addr}"))?;
            tracing::info!(
                addr = %https_addr,
                "HTTPS server naslouchá (dashboard přes https://, HTTP pro hru běží dál)"
            );
            Some(listener)
        }
        None => None,
    };
    tracing::info!(%addr, version = env!("CARGO_PKG_VERSION"), "server naslouchá");

    // ConnectInfo: skutečná IP klienta pro rate limiting
    // (za proxy se bere x-forwarded-for, viz rate_limit).
    let app_service = service(state);
    let http_server = axum::serve(
        listener,
        axum::ServiceExt::into_make_service_with_connect_info::<SocketAddr>(app_service.clone()),
    )
    .with_graceful_shutdown(shutdown_signal(shutdown_rx.clone()));
    match (https_listener, https_config) {
        (Some(https_listener), Some(https_config)) => {
            let https_server = project_eden::tls::serve_https(
                https_listener,
                https_config,
                app_service,
                shutdown_signal(shutdown_rx),
            );
            tokio::try_join!(http_server, https_server)
                .context("HTTP/HTTPS server skončil chybou")?;
        }
        _ => {
            http_server.await.context("HTTP server skončil chybou")?;
        }
    }
    tracing::info!("server ukončen");

    // Restart po automatické aktualizaci: spusť novou binárku
    // se stejnými argumenty (port je už uvolněný).
    if let Some(exe) = project_eden::updater::take_pending_restart() {
        if project_eden::crash::supervised() {
            // Watchdog spustí novou instanci sám; exit 75
            // znamená úmyslný restart, ne pád.
            tracing::info!("úmyslný restart pod watchdogem, ukončuji kódem 75");
            std::process::exit(project_eden::crash::INTENTIONAL_RESTART_EXIT);
        }
        let args: Vec<String> = std::env::args().skip(1).collect();
        tracing::info!(exe = %exe.display(), "spouštím aktualizovanou verzi serveru");
        let mut command = std::process::Command::new(&exe);
        command.args(&args);
        if firewall_done {
            // Firewall už řešil tento běh (nebo launcher);
            // aktualizovaná verze se nemá ptát znovu.
            command.env("GSR_FIREWALL_DONE", "1");
        }
        command
            .spawn()
            .with_context(|| format!("nelze spustit aktualizovanou binárku {}", exe.display()))?;
    }
    Ok(())
}

fn spawn_session_cleanup(
    sessions: Arc<SessionManager>,
    client_disconnects: Arc<project_eden::client_disconnect::ClientDisconnectTracker>,
) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(CLEANUP_INTERVAL);
        loop {
            interval.tick().await;
            let removed = sessions.cleanup_expired();
            if removed > 0 {
                tracing::debug!(removed, "odstraněny prošlé sessions");
            }
            // Zmlklé herní sessions se stanou záznamy
            // odpojení klienta pro dashboard.
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let disconnects = client_disconnects.expire_idle(now);
            if disconnects > 0 {
                tracing::debug!(disconnects, "zaznamenána odpojení klienta");
            }
        }
    });
}

async fn shutdown_signal(mut update_shutdown: tokio::sync::watch::Receiver<bool>) {
    let update = async move {
        // true = updater nainstaloval novou verzi a chce restart.
        while !*update_shutdown.borrow() {
            if update_shutdown.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("nelze nainstalovat Ctrl-C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("nelze nainstalovat SIGTERM handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("přijat Ctrl-C, ukončuji"),
        () = terminate => tracing::info!("přijat SIGTERM, ukončuji"),
        () = update => tracing::info!("restart po aktualizaci, ukončuji"),
    }
}

/// Automatické zálohy jako `startAutoBackup` originálu: první
/// po 5 s (`auto-initial`), pak každých `backup_interval_ms`
/// (`auto-scheduled`). Interval 0 plánovač vypne.
fn spawn_backup_scheduler(state: AppState) {
    let interval_ms = state.backups.interval_ms();
    if interval_ms == 0 {
        tracing::info!("automatické zálohy vypnuté (backup_interval_ms = 0)");
        return;
    }
    if let Err(err) = std::fs::create_dir_all(state.backups.backup_dir()) {
        tracing::error!(%err, "nelze vytvořit adresář záloh");
    }
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        run_scheduled_backup(&state, "auto-initial").await;
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(interval_ms));
        interval.tick().await; // první tick je okamžitý
        loop {
            interval.tick().await;
            run_scheduled_backup(&state, "auto-scheduled").await;
        }
    });
    tracing::info!(
        interval_minutes = interval_ms / 60_000,
        "automatické zálohy zapnuté"
    );
}

async fn run_scheduled_backup(state: &AppState, reason: &'static str) {
    let state = state.clone();
    let task_state = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        if let Err(err) = task_state.db.checkpoint() {
            tracing::warn!(%err, "WAL checkpoint před zálohou selhal");
        }
        task_state.backups.create_backup(reason)
    })
    .await;
    match result {
        Ok(Ok(backup)) => {
            tracing::info!(backup = %backup.name, "automatická záloha hotová");
            project_eden::backup_remote::spawn_after_backup_created(
                &state,
                "system",
                "system",
                &backup.name,
            );
        }
        Ok(Err(err)) => {
            tracing::error!(%err, "automatická záloha selhala");
            project_eden::backup_remote::report_backup_failure(
                &state,
                "system",
                "system",
                "automatická záloha",
                &err.to_string(),
            );
        }
        Err(err) => {
            tracing::error!(%err, "backup task selhal");
            project_eden::backup_remote::report_backup_failure(
                &state,
                "system",
                "system",
                "automatická záloha",
                &err.to_string(),
            );
        }
    }
}
