//! Crash logy a diagnostický memory dump.
//!
//! Při pádu (panic, chyba startu/běhu, neočekávané ukončení
//! zaznamenané watchdogem) se uloží textový crash log s časem,
//! verzí, důvodem a backtrace. Volitelný memory dump je
//! bezpečný diagnostický snímek stavu v JSON (metriky, cache,
//! připojení, konfigurace bez tajemství) – plný procesní dump
//! by vyžadoval unsafe kód nebo externí nástroje, což projekt
//! záměrně nepoužívá (`#![forbid(unsafe_code)]`). Dump je
//! výchozí vypnutý, jen lokální, s limitem velikosti a počtu
//! a nikdy se sám nikam neposílá.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::config::Config;

/// Exit kód úmyslného restartu (dashboard/autoupdater):
/// watchdog server hned znovu spustí a nepočítá to jako pád.
pub const INTENTIONAL_RESTART_EXIT: i32 = 75;

pub fn supervised() -> bool {
    std::env::var_os("PROJECT_EDEN_SUPERVISED").is_some()
}

#[derive(Debug, Clone, Serialize)]
pub struct CrashFile {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub modified_unix: i64,
}

type DiagnosticProvider = Box<dyn Fn() -> serde_json::Value + Send>;
static DIAGNOSTIC_PROVIDER: OnceLock<Mutex<Option<DiagnosticProvider>>> = OnceLock::new();
static ACTIVE_CONFIG: OnceLock<Mutex<Option<Config>>> = OnceLock::new();
static STARTED_UNIX: OnceLock<i64> = OnceLock::new();

fn provider_slot() -> &'static Mutex<Option<DiagnosticProvider>> {
    DIAGNOSTIC_PROVIDER.get_or_init(|| Mutex::new(None))
}

fn config_slot() -> &'static Mutex<Option<Config>> {
    ACTIVE_CONFIG.get_or_init(|| Mutex::new(None))
}

/// Server po načtení konfigurace zaregistruje config pro
/// panic hook a crash logy.
pub fn register_config(config: &Config) {
    let _ = STARTED_UNIX.set(now_unix());
    if let Ok(mut slot) = config_slot().lock() {
        *slot = Some(config.clone());
    }
}

/// AppState zaregistruje poskytovatele diagnostického snímku
/// (hráči online, cache, zálohy, updater) pro memory dump.
pub fn register_diagnostic_provider(provider: impl Fn() -> serde_json::Value + Send + 'static) {
    if let Ok(mut slot) = provider_slot().lock() {
        *slot = Some(Box::new(provider));
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn timestamp_name(prefix: &str, extension: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "{prefix}-{}-{:03}-{}.{extension}",
        crate::routes::common::iso8601_utc(now.as_secs() as i64)
            .replace(['-', ':', 'T', 'Z'], "")
            .replace('.', "-"),
        now.subsec_millis(),
        std::process::id()
    )
}

/// Redakce známých tvarů tajemství z textu crash logu:
/// panic zpráva ani backtrace tajemství obsahovat nemají,
/// tohle je pojistka pro náhodné vložení do chybové hlášky.
pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_owned();
    for marker in [
        "admin_key",
        "jwt_secret",
        "tsto_api_key",
        "smtp_pass",
        "backup_remote_password",
        "password",
        "token",
        "secret",
    ] {
        let lower = out.to_ascii_lowercase();
        let mut search_from = 0;
        while let Some(pos) = lower[search_from..].find(marker) {
            let start = search_from + pos + marker.len();
            let rest = &out[start..];
            if let Some(eq) = rest.find(['=', ':'])
                && eq <= 4
            {
                let value_start = start + eq + 1;
                let value = &out[value_start..];
                let trimmed = value.len() - value.trim_start().len();
                let value_start = value_start + trimmed;
                let value_len = out[value_start..]
                    .find(|c: char| c.is_whitespace() || c == '"' || c == '\'')
                    .unwrap_or(out.len() - value_start);
                if value_len > 0 {
                    out.replace_range(value_start..value_start + value_len, "<redacted>");
                }
            }
            search_from = start;
            if search_from >= out.len() {
                break;
            }
        }
    }
    out
}

fn rotate_directory(dir: &Path, keep: u32, extensions: &[&str]) {
    let keep = keep.max(1) as usize;
    let mut files: Vec<(i64, PathBuf)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| extensions.contains(&e))
                && let Ok(meta) = entry.metadata()
            {
                let modified = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                files.push((modified, path));
            }
        }
    }
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, path) in files.into_iter().skip(keep) {
        std::fs::remove_file(path).ok();
    }
}

/// Zapíše crash log a zrotuje staré. Vrací cestu, pokud se
/// zápis povedl; selhání nikdy nesmí shodit další kód.
pub fn write_crash_log(config: &Config, reason: &str, backtrace: &str) -> Option<PathBuf> {
    let dir = &config.crash_log_directory;
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(timestamp_name("crash", "log"));
    let started = STARTED_UNIX.get().copied().unwrap_or_else(now_unix);
    let content = format!(
        "Project Eden crash log\ntime: {}\nversion: {}\npid: {}\nos: {} {}\nuptime_secs: {}\nsupervised: {}\nreason: {}\n\nbacktrace:\n{}\n",
        crate::routes::common::iso8601_utc(now_unix()),
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        now_unix().saturating_sub(started),
        supervised(),
        redact_secrets(reason),
        redact_secrets(backtrace),
    );
    std::fs::write(&path, content).ok()?;
    rotate_directory(dir, config.crash_log_keep, &["log"]);
    Some(path)
}

/// Diagnostický snímek stavu pro memory dump. Bez tajemství:
/// konfigurace jde přes `redacted_json`, poskytovatel stavu
/// nesmí vracet tokeny/hesla (hlídá AppState registrace).
pub fn diagnostic_snapshot(config: &Config, reason: &str) -> serde_json::Value {
    let started = STARTED_UNIX.get().copied().unwrap_or_else(now_unix);
    let runtime = provider_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|provider| provider()))
        .unwrap_or_else(|| serde_json::json!({}));
    serde_json::json!({
        "kind": "project-eden-diagnostic-dump",
        "note": "Safe diagnostic state snapshot, not a full process memory dump. No secrets are included.",
        "time": crate::routes::common::iso8601_utc(now_unix()),
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "uptime_secs": now_unix().saturating_sub(started),
        "supervised": supervised(),
        "reason": redact_secrets(reason),
        "config": config.redacted_json(),
        "runtime": runtime,
        "metrics": crate::metrics::render(now_unix().saturating_sub(started) as u64),
    })
}

/// Zapíše diagnostický dump s limitem velikosti a rotací.
/// Vrací cestu; volající rozhoduje, zda je dump zapnutý.
pub fn write_diagnostic_dump(config: &Config, reason: &str) -> Option<PathBuf> {
    let dir = &config.memory_dump_directory;
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(timestamp_name("dump", "json"));
    let mut text = serde_json::to_string_pretty(&diagnostic_snapshot(config, reason)).ok()?;
    let max_bytes = (config.memory_dump_max_mb.max(1) as usize) * 1024 * 1024;
    if text.len() > max_bytes {
        text.truncate(max_bytes);
        text.push_str("\n… truncated to memory_dump_max_mb limit\n");
    }
    std::fs::write(&path, redact_secrets(&text)).ok()?;
    rotate_directory(dir, config.memory_dump_keep, &["json"]);
    Some(path)
}

/// Pád: crash log vždy, dump jen když je zapnutý.
pub fn record_crash(config: &Config, reason: &str, backtrace: &str) -> Option<PathBuf> {
    let path = write_crash_log(config, reason, backtrace);
    if config.memory_dump_enabled {
        write_diagnostic_dump(config, reason);
    }
    path
}

/// Zapíše pád s registrovanou konfigurací (nebo výchozí,
/// když pád nastal před jejím načtením).
pub fn record_crash_registered(reason: &str, backtrace: &str) -> Option<PathBuf> {
    let config = config_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .unwrap_or_default();
    record_crash(&config, reason, backtrace)
}

/// Panic hook: zapíše crash log (+ dump) a pak pokračuje
/// původním hookem, aby konzole vypadala jako dosud.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let reason = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_owned()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_owned()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_default();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let config = config_slot()
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .unwrap_or_default();
        record_crash(
            &config,
            &format!("panic: {reason} at {location}"),
            &backtrace,
        );
        previous(info);
    }));
}

fn list_directory(dir: &Path, kind: &str, extension: &str) -> Vec<CrashFile> {
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some(extension)
                && let Ok(meta) = entry.metadata()
            {
                files.push(CrashFile {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    kind: kind.to_owned(),
                    size: meta.len(),
                    modified_unix: meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0),
                });
            }
        }
    }
    files
}

pub fn list_crash_files(config: &Config) -> Vec<CrashFile> {
    let mut files = list_directory(&config.crash_log_directory, "crash", "log");
    files.extend(list_directory(
        &config.memory_dump_directory,
        "dump",
        "json",
    ));
    files.sort_by_key(|f| std::cmp::Reverse(f.modified_unix));
    files
}

/// Přečte crash log/dump podle názvu souboru. Název nesmí
/// obsahovat cestu; hledá se jen v crash/dump adresářích.
pub fn read_crash_file(config: &Config, name: &str) -> Option<String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || !(name.ends_with(".log") || name.ends_with(".json"))
    {
        return None;
    }
    for dir in [&config.crash_log_directory, &config.memory_dump_directory] {
        let path = dir.join(name);
        if path.is_file() {
            let text = std::fs::read_to_string(path).ok()?;
            // Pojistka proti obřím souborům v dashboardu/CLI.
            return Some(text.chars().take(2_000_000).collect());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config() -> (PathBuf, Config) {
        let dir = std::env::temp_dir().join(format!("eden-crash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config = Config {
            crash_log_directory: dir.join("crashes"),
            memory_dump_directory: dir.join("dumps"),
            crash_log_keep: 2,
            memory_dump_keep: 1,
            admin_key: "super-secret-value".to_owned(),
            ..Config::default()
        };
        (dir, config)
    }

    #[test]
    fn crash_log_rotation_and_redaction() {
        let (dir, config) = temp_config();
        for i in 0..4 {
            write_crash_log(
                &config,
                &format!("boom {i} admin_key=super-secret-value"),
                "frame token=abc123",
            )
            .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let files = list_crash_files(&config);
        assert_eq!(files.len(), 2);
        let text = read_crash_file(&config, &files[0].name).unwrap();
        assert!(!text.contains("super-secret-value"));
        assert!(!text.contains("abc123"));
        assert!(text.contains("<redacted>"));
        assert!(read_crash_file(&config, "../secret.log").is_none());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn dump_disabled_by_default_and_enabled_writes_redacted() {
        let (dir, mut config) = temp_config();
        assert!(!config.memory_dump_enabled);
        record_crash(&config, "boom", "bt");
        assert_eq!(
            list_crash_files(&config)
                .iter()
                .filter(|f| f.kind == "dump")
                .count(),
            0
        );
        config.memory_dump_enabled = true;
        record_crash(&config, "boom", "bt");
        let dumps: Vec<_> = list_crash_files(&config)
            .into_iter()
            .filter(|f| f.kind == "dump")
            .collect();
        assert_eq!(dumps.len(), 1);
        let text = read_crash_file(&config, &dumps[0].name).unwrap();
        assert!(!text.contains("super-secret-value"));
        assert!(text.contains("diagnostic-dump"));
        std::fs::remove_dir_all(dir).ok();
    }
}
