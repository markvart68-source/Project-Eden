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
