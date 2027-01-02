//! Modul 27 · Metriky.
//!
//! Náhrada za prom-client část `src/index.js` originálu:
//! `http_requests_total`, `http_request_duration_ms` (labely
//! method/route/status, buckety 10–2000 ms) a
//! `connected_users`, navíc provozní metriky záloh, cache
//! a e-mailů. Default process metriky prom-clientu
//! (`nodejs_*`/`process_*`) se neportují – pro Rust proces
//! nedávají smysl; místo nich je `server_uptime_seconds`.
//!
//! Endpoint `/metrics` je na rozdíl od originálu standardně
//! chráněný admin autentizací (labely prozrazují routy a provoz);
//! `metrics_require_admin = false` vrací veřejné chování
//! originálu. Prometheus umí posílat hlavičku `x-admin-key`.

use std::sync::OnceLock;

use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};

static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();

/// Nainstaluje globální recorder (jen poprvé) a vrátí handle
/// pro renderování `/metrics`.
pub fn handle() -> &'static PrometheusHandle {
    HANDLE.get_or_init(|| {
        let handle = PrometheusBuilder::new()
            .set_buckets_for_metric(
                Matcher::Full("http_request_duration_ms".to_owned()),
                &[10.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0],
            )
            .expect("platné buckety histogramu")
            .set_buckets_for_metric(
                Matcher::Full("db_lock_wait_ms".to_owned()),
                &[0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 50.0, 100.0],
            )
            .expect("platné buckety histogramu")
            .set_buckets_for_metric(
                Matcher::Full("request_queue_wait_ms".to_owned()),
                &[1.0, 10.0, 50.0, 100.0, 500.0, 1000.0, 5000.0, 30000.0],
            )
            .expect("platné buckety histogramu")
            .set_buckets_for_metric(
                Matcher::Full("request_queue_duration_ms".to_owned()),
                &[10.0, 50.0, 100.0, 500.0, 1000.0, 5000.0, 30000.0, 120000.0],
            )
            .expect("platné buckety histogramu")
            .set_buckets_for_metric(
                Matcher::Full("town_phase_duration_ms".to_owned()),
                &[
                    0.1, 0.5, 1.0, 5.0, 10.0, 50.0, 100.0, 500.0, 1000.0, 5000.0, 30000.0, 120000.0,
                ],
            )
            .expect("platné buckety histogramu")
            .set_buckets_for_metric(
                Matcher::Full("telemetry_body_bytes".to_owned()),
                &[64.0, 256.0, 1024.0, 4096.0, 16384.0, 65536.0, 262144.0],
            )
            .expect("platné buckety histogramu")
            .install_recorder()
            .expect("metrics recorder jde nainstalovat jen jednou");
        describe();
        handle
    })
}

fn describe() {
    metrics::describe_counter!("http_requests_total", "Total number of HTTP requests");
    metrics::describe_histogram!("http_request_duration_ms", "HTTP request duration in ms");
    metrics::describe_gauge!(
        "connected_users",
        "Approximate connected users (tracked tokens)"
    );
    metrics::describe_gauge!("server_uptime_seconds", "Server uptime in seconds");
    metrics::describe_gauge!(
        "backup_last_success_timestamp_seconds",
        "Unix timestamp of the last successful backup"
    );
    metrics::describe_gauge!("file_cache_entries", "Entries in the JSON file cache");
    metrics::describe_counter!("file_cache_hits_total", "JSON file cache hits");
    metrics::describe_counter!("file_cache_misses_total", "JSON file cache misses");
    metrics::describe_counter!("town_cache_hits_total", "Town cache hits");
    metrics::describe_counter!("town_cache_misses_total", "Town cache misses");
    metrics::describe_gauge!("town_cache_entries", "Towns held in the town cache");
    metrics::describe_gauge!("town_cache_bytes", "Bytes held in the town cache");
    metrics::describe_counter!(
        "town_save_rejected_total",
        "Town saves rejected by validation"
    );
    metrics::describe_counter!("emails_sent_total", "Verification e-mails sent via SMTP");
    metrics::describe_counter!(
        "unknown_routes_total",
        "Requests to unknown routes by method and normalized path (no IDs, no query)"
    );
    metrics::describe_counter!(
        "telemetry_requests_total",
        "Telemetry requests by endpoint and coarse kind (no body content)"
    );
    metrics::describe_counter!("dlc_requests_total", "DLC file requests by result");
    metrics::describe_counter!(
        "dlc_downloads_total",
        "DLC downloads by result and kind (index/package), aggregated without IPs"
    );
    metrics::describe_counter!(
        "dlc_download_loops_total",
        "Detected DLC re-download loops by package name (no IPs)"
    );
    metrics::describe_counter!(
        "town_viewer_layout_cache_hits_total",
        "Town viewer layout cache hits"
    );
    metrics::describe_counter!(
        "town_viewer_layout_cache_misses_total",
        "Town viewer layout cache misses"
    );
    metrics::describe_gauge!(
        "town_viewer_layout_cache_entries",
        "Layouts held in the town viewer layout cache"
    );
    metrics::describe_gauge!(
        "town_viewer_layout_cache_bytes",
        "Estimated bytes held in the town viewer layout cache"
    );
    // Dávka 5: výkon databáze a města. db_lock_wait_ms je
    // podklad pro rozhodnutí, jestli zapnout čtecí pool
    // (db_read_pool_size); label kind = main/read_pool.
    metrics::describe_histogram!(
        "db_lock_wait_ms",
        "Wait for a SQLite connection lock in ms by kind (main/read_pool)"
    );
    metrics::describe_counter!(
        "db_read_queries_total",
        "Read-only SQLite queries by source (main/read_pool)"
    );
    metrics::describe_gauge!(
        "db_read_pool_size",
        "Configured SQLite read pool connections (0 = off)"
    );
    metrics::describe_counter!(
        "protoland_raw_total",
        "Own-town GET protoland raw passthrough by result (hit/fallback)"
    );
    metrics::describe_counter!(
        "friend_data_cache_hits_total",
        "Decoded friendData cache hits"
    );
    metrics::describe_counter!(
        "friend_data_cache_misses_total",
        "Decoded friendData cache misses"
    );
    metrics::describe_counter!(
        "friend_data_activity_warm_total",
        "friendData summaries pre-computed right after friend activity by activity"
    );
    // Bezpečné zrychlení měst: fáze načtení/uložení jen
    // jako pevné labely operation/phase, bez ID, cest,
    // obsahu města ani tokenů.
    metrics::describe_histogram!(
        "town_phase_duration_ms",
        "Town load/save phase duration in ms by operation and phase"
    );
    metrics::describe_counter!(
        "town_cache_warm_total",
        "Town cache warm-up after login by result (warmed/already_cached/disabled/missing)"
    );
    metrics::describe_counter!(
        "town_load_slow_total",
        "Town loads whose measured phases took at least 1s"
    );
    metrics::describe_histogram!(
        "telemetry_body_bytes",
        "Telemetry request body size in bytes by endpoint (no content)"
    );
    // Doménové fronty (request_queues): jen doména jako
    // label (pevný výčet), žádné cesty ani ID.
    metrics::describe_gauge!(
        "request_queue_active",
        "Requests currently processed per queue domain"
    );
    metrics::describe_gauge!(
        "request_queue_waiting",
        "Requests waiting in queue per queue domain"
    );
    metrics::describe_counter!(
        "request_queue_rejected_total",
        "Requests rejected because the domain queue was full (503)"
    );
    metrics::describe_counter!(
        "request_queue_timeouts_total",
        "Domain queue deadline timeouts (waiting 503, processing 504)"
    );
    metrics::describe_histogram!("request_queue_wait_ms", "Queue wait time in ms per domain");
    metrics::describe_histogram!(
        "request_queue_duration_ms",
        "Processing duration in ms per queue domain"
    );
    metrics::describe_counter!(
        "telemetry_events_total",
        "Telemetry event names by endpoint (only when telemetry_event_names_enabled)"
    );
}

/// Zaznamená jeden HTTP požadavek jako middleware originálu.
pub fn record_http(method: &str, route: &str, status: u16, duration_ms: f64, connected: usize) {
    handle();
    let labels = [
        ("method", method.to_owned()),
        ("route", route.to_owned()),
        ("status", status.to_string()),
    ];
    metrics::counter!("http_requests_total", &labels).increment(1);
    metrics::histogram!("http_request_duration_ms", &labels).record(duration_ms);
    metrics::gauge!("connected_users").set(connected as f64);
}

/// Neznámá cesta (normalizovaná, bez ID a query; viz
/// `diagnostics::Diagnostics::record_unknown`).
pub fn record_unknown_route(method: &str, normalized_path: &str) {
    handle();
    let labels = [
        ("method", method.to_owned()),
        ("path", normalized_path.to_owned()),
    ];
    metrics::counter!("unknown_routes_total", &labels).increment(1);
}

/// Telemetrie podle pevného endpointu a hrubého typu.
pub fn record_telemetry(endpoint: &str, kind: &str) {
    handle();
    let labels = [("endpoint", endpoint.to_owned()), ("kind", kind.to_owned())];
    metrics::counter!("telemetry_requests_total", &labels).increment(1);
}

/// Výsledek DLC stažení (pevný výčet + druh index/package).
pub fn record_dlc_download(result: &str, kind: &str) {
    handle();
    let labels = [("result", result.to_owned()), ("kind", kind.to_owned())];
    metrics::counter!("dlc_downloads_total", &labels).increment(1);
}

/// Detekovaná smyčka opakovaného stahování balíčku.
pub fn record_dlc_loop(package: &str) {
    handle();
    let labels = [("package", package.to_owned())];
    metrics::counter!("dlc_download_loops_total", &labels).increment(1);
}

/// Čekání na zámek SQLite spojení (dávka 5): `kind` je
/// pevný výčet main/read_pool. Podle histogramu jde
/// poznat, jestli má smysl zapnout `db_read_pool_size`.
pub fn record_db_lock_wait(kind: &'static str, wait_ms: f64) {
    handle();
    let labels = [("kind", kind.to_owned())];
    metrics::histogram!("db_lock_wait_ms", &labels).record(wait_ms);
}

/// Čtecí dotaz a jeho zdroj (main/read_pool).
pub fn record_db_read(source: &'static str) {
    handle();
    let labels = [("source", source.to_owned())];
    metrics::counter!("db_read_queries_total", &labels).increment(1);
}

/// Raw passthrough vlastního města (hit/fallback).
pub fn record_protoland_raw(result: &'static str) {
    handle();
    let labels = [("result", result.to_owned())];
    metrics::counter!("protoland_raw_total", &labels).increment(1);
}

/// Jedna fáze načtení/uložení města. `operation` i
/// `phase` jsou pevné výčty volajícího (load/save,
/// upload/auth/read/decompress/decode/write/cache/
/// encode/total), nikdy ID hráče ani obsah města.
pub fn record_town_phase(operation: &'static str, phase: &'static str, duration_ms: f64) {
    handle();
    let labels = [
        ("operation", operation.to_owned()),
        ("phase", phase.to_owned()),
    ];
    metrics::histogram!("town_phase_duration_ms", &labels).record(duration_ms);
}

/// Zahřátí town cache po přihlášení podle výsledku.
pub fn record_town_cache_warm(result: &'static str) {
    handle();
    let labels = [("result", result.to_owned())];
    metrics::counter!("town_cache_warm_total", &labels).increment(1);
}

/// Velikost těla telemetrie podle pevného endpointu.
pub fn record_telemetry_body(endpoint: &'static str, bytes: usize) {
    handle();
    let labels = [("endpoint", endpoint.to_owned())];
    metrics::histogram!("telemetry_body_bytes", &labels).record(bytes as f64);
}

/// Název telemetrické události (jen při zapnutém
/// `telemetry_event_names_enabled`, název prošel přísným
/// vzorem a stropem různých názvů v diagnostics).
pub fn record_telemetry_event(endpoint: &'static str, name: &str) {
    handle();
    let labels = [("endpoint", endpoint.to_owned()), ("name", name.to_owned())];
    metrics::counter!("telemetry_events_total", &labels).increment(1);
}

pub fn render(uptime_secs: u64) -> String {
    metrics::gauge!("server_uptime_seconds").set(uptime_secs as f64);
    handle().render()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_contains_original_metric_names() {
        record_http("GET", "/health", 200, 12.0, 3);
        let text = render(42);
        assert!(text.contains("http_requests_total"), "{text}");
        assert!(text.contains("http_request_duration_ms"), "{text}");
        assert!(text.contains("connected_users"), "{text}");
        assert!(text.contains("server_uptime_seconds"), "{text}");
        assert!(text.contains(r#"route="/health""#), "{text}");
    }
}
