//! Provozní diagnostika dávky 1: agregace neznámých cest,
//! počítadla telemetrie a varování z konfigurace.
//!
//! Vše je jen v paměti a bez obsahu požadavků: neznámé
//! cesty se normalizují (ID/e-maily/tokeny v segmentech se
//! nahradí `{id}`, query se vůbec nečte), telemetrie se
//! počítá jen podle pevného endpointu a hrubého typu.
//! Počty různých klíčů jsou omezené, aby skenování
//! internetu nemohlo nafouknout paměť ani kardinalitu
//! Prometheus labelů. Souhrny ukazuje admin dashboard
//! (General) a `/metrics`.

use std::collections::HashMap;
use std::sync::Mutex;

use serde::Serialize;

use crate::config::Config;

/// Max. různých (metoda, normalizovaná cesta) v agregaci;
/// další neznámé cesty spadnou do `/{other}`.
const MAX_UNKNOWN_KEYS: usize = 200;
/// Kolik neznámých cest dashboard nejvýše vypíše.
const UNKNOWN_SNAPSHOT_LIMIT: usize = 50;

#[derive(Debug, Default)]
pub struct Diagnostics {
    unknown: Mutex<HashMap<(String, String), u64>>,
    telemetry: Mutex<HashMap<(&'static str, &'static str), u64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnknownRouteCount {
    pub method: String,
    pub path: String,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryCount {
    pub endpoint: &'static str,
    pub kind: &'static str,
    pub count: u64,
}

/// Jedno varování z konfigurace pro dashboard (cs/en)
/// i startovací log (cs). `code` je stabilní strojový
/// identifikátor, texty neobsahují hodnoty tajemství.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigWarning {
    pub code: &'static str,
    pub cs: &'static str,
    pub en: &'static str,
}

impl Diagnostics {
    /// Zaznamená požadavek na neznámou cestu (bez query).
    /// Vrací normalizovanou cestu použitou pro metriky.
    pub fn record_unknown(&self, method: &str, raw_path: &str) -> String {
        let normalized = normalize_unknown_path(raw_path);
        let method = normalize_method(method);
        let mut unknown = self.unknown.lock().expect("diagnostics mutex je otrávený");
        let key = (method.clone(), normalized.clone());
        if unknown.contains_key(&key) || unknown.len() < MAX_UNKNOWN_KEYS {
            *unknown.entry(key).or_default() += 1;
            normalized
        } else {
            *unknown.entry((method, "/{other}".to_owned())).or_default() += 1;
            "/{other}".to_owned()
        }
    }

    /// Neznámé cesty seřazené podle počtu (dashboard).
    pub fn unknown_snapshot(&self) -> Vec<UnknownRouteCount> {
        let unknown = self.unknown.lock().expect("diagnostics mutex je otrávený");
        let mut rows: Vec<UnknownRouteCount> = unknown
            .iter()
            .map(|((method, path), count)| UnknownRouteCount {
                method: method.clone(),
                path: path.clone(),
                count: *count,
            })
            .collect();
        rows.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.method.cmp(&b.method))
                .then_with(|| a.path.cmp(&b.path))
        });
        rows.truncate(UNKNOWN_SNAPSHOT_LIMIT);
        rows
    }

    /// Počítadlo telemetrie: pevný endpoint + hrubý typ,
    /// nikdy obsah těla, jména metrik ani ID hráčů.
    pub fn record_telemetry(&self, endpoint: &'static str, kind: &'static str) {
        let mut telemetry = self
            .telemetry
            .lock()
            .expect("diagnostics mutex je otrávený");
        *telemetry.entry((endpoint, kind)).or_default() += 1;
        crate::metrics::record_telemetry(endpoint, kind);
    }

    pub fn telemetry_snapshot(&self) -> Vec<TelemetryCount> {
        let telemetry = self
            .telemetry
            .lock()
            .expect("diagnostics mutex je otrávený");
        let mut rows: Vec<TelemetryCount> = telemetry
            .iter()
            .map(|((endpoint, kind), count)| TelemetryCount {
                endpoint,
                kind,
                count: *count,
            })
            .collect();
        rows.sort_by(|a, b| a.endpoint.cmp(b.endpoint).then_with(|| a.kind.cmp(b.kind)));
        rows
    }
}

fn normalize_method(method: &str) -> String {
    match method {
        "GET" | "POST" | "PUT" | "DELETE" | "PATCH" | "HEAD" | "OPTIONS" => method.to_owned(),
        _ => "OTHER".to_owned(),
    }
}

/// Normalizace neznámé cesty pro agregaci: segmenty, které
/// vypadají jako ID (čísla, e-mail, UUID/token, cokoli
/// s procentovým kódováním nebo neobvyklými znaky), se
/// nahradí `{id}`. Čitelné názvy endpointů zůstanou, aby
/// šlo poznat, co klient volá. Query se sem nedostane.
pub fn normalize_unknown_path(raw_path: &str) -> String {
    let mut out = String::new();
    for segment in raw_path.split('/').filter(|s| !s.is_empty()).take(12) {
        out.push('/');
        out.push_str(&normalize_segment(segment));
        if out.len() > 160 {
            break;
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    out.chars().take(160).collect()
}

fn normalize_segment(segment: &str) -> String {
    let readable = segment.len() <= 48
        && segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~'));
    if !readable {
        return "{id}".to_owned();
    }
    let all_digits = segment.chars().all(|c| c.is_ascii_digit());
    // Čistě číselný segment od 3 číslic je ID (krátké
    // segmenty jako `2` v /2/users jsou součást cesty).
    if all_digits && segment.len() >= 3 {
        return "{id}".to_owned();
    }
    let has_digit = segment.chars().any(|c| c.is_ascii_digit());
    let has_alpha = segment.chars().any(|c| c.is_ascii_alphabetic());
    // Dlouhý mix písmen a číslic bez přípony = token/UUID.
    if segment.len() >= 20 && has_digit && has_alpha && !segment.contains('.') {
        return "{id}".to_owned();
    }
    segment.to_owned()
}

/// Varování z účinné konfigurace (dashboard + log při
/// startu). Bez hodnot tajemství, jen co chybí/je zapnuté.
pub fn config_warnings(config: &Config) -> Vec<ConfigWarning> {
    let mut warnings = Vec::new();
    if crate::verification::delivery_for_config(config)
        == crate::verification::Delivery::Unconfigured
    {
        warnings.push(ConfigWarning {
            code: "verification_code_not_checked",
            cs: "Ověřovací kód se nekontroluje: není nastavené SMTP, TSTO API ani fallback kód, takže registrace projde s libovolným kódem. Pro veřejný provoz zapni SMTP, nebo TSTO API.",
            en: "Verification codes are not checked: neither SMTP, the TSTO API nor a fallback code is configured, so registration accepts any code. Enable SMTP or the TSTO API for public operation.",
        });
    }
    if config.use_tsto_api && config.tsto_api_team.trim().is_empty() {
        warnings.push(ConfigWarning {
            code: "tsto_without_team",
            cs: "TSTO API je zapnuté, ale chybí název týmu (tsto_api_team) – ověřovací kódy přes TSTO se neodešlou.",
            en: "The TSTO API is enabled but the team name (tsto_api_team) is missing – verification codes via TSTO will not be sent.",
        });
    }
    if !config.https_enabled {
        warnings.push(ConfigWarning {
            code: "dashboard_http",
            cs: "HTTPS není zapnuté (https_enabled = false): dashboard jede přes HTTP, pokud před serverem není TLS reverse proxy. Přihlašovací údaje pak jdou sítí nešifrovaně.",
            en: "HTTPS is not enabled (https_enabled = false): the dashboard runs over HTTP unless a TLS reverse proxy sits in front of the server. Login credentials then travel unencrypted.",
        });
    }
    if crate::verification::fallback_code_for_config(config).is_some() {
        warnings.push(ConfigWarning {
            code: "verification_fallback_enabled",
            cs: "Fallback ověřovací kód je zapnutý (verification_fallback_code): je to sdílené tajemství všech hráčů pro testování/výpadek služeb, pro běžný provoz ho vypni.",
            en: "The fallback verification code is enabled (verification_fallback_code): it is a secret shared by all players for testing/outages; turn it off for normal operation.",
        });
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_paths_are_normalized_without_ids() {
        assert_eq!(
            normalize_unknown_path("/mh/link/3042000000000000/users"),
            "/mh/link/{id}/users"
        );
        assert_eq!(
            normalize_unknown_path("/proxy/identity/homer@example.cz/personas"),
            "/proxy/identity/{id}/personas"
        );
        assert_eq!(
            normalize_unknown_path("/2/users/123456/friends"),
            "/2/users/{id}/friends"
        );
        assert_eq!(
            normalize_unknown_path("/x/AbCdEf0123456789GhIjKlMnOp"),
            "/x/{id}"
        );
        assert_eq!(
            normalize_unknown_path("/neznamy/endpoint"),
            "/neznamy/endpoint"
        );
        assert_eq!(normalize_unknown_path("/"), "/");
        assert_eq!(normalize_unknown_path("/a%2e%2e/b"), "/{id}/b");
    }

    #[test]
    fn unknown_aggregation_counts_and_caps() {
        let diagnostics = Diagnostics::default();
        diagnostics.record_unknown("GET", "/mh/link/111/users");
        diagnostics.record_unknown("GET", "/mh/link/222/users");
        diagnostics.record_unknown("POST", "/mh/link/111/users");
        let snapshot = diagnostics.unknown_snapshot();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[0].method, "GET");
        assert_eq!(snapshot[0].path, "/mh/link/{id}/users");
        assert_eq!(snapshot[0].count, 2);
    }

    #[test]
    fn telemetry_counts_by_endpoint_and_kind() {
        let diagnostics = Diagnostics::default();
        diagnostics.record_telemetry("pinEvents", "json");
        diagnostics.record_telemetry("pinEvents", "json");
        diagnostics.record_telemetry("devices", "json");
        let snapshot = diagnostics.telemetry_snapshot();
        assert_eq!(snapshot.len(), 2);
        assert_eq!(snapshot[1].endpoint, "pinEvents");
        assert_eq!(snapshot[1].count, 2);
    }

    #[test]
    fn config_warnings_cover_unchecked_code_tsto_http_and_fallback() {
        // Výchozí konfigurace: kód se nekontroluje + HTTP.
        let codes: Vec<&str> = config_warnings(&Config::default())
            .iter()
            .map(|w| w.code)
            .collect();
        assert!(
            codes.contains(&"verification_code_not_checked"),
            "{codes:?}"
        );
        assert!(codes.contains(&"dashboard_http"), "{codes:?}");
        assert!(!codes.contains(&"tsto_without_team"), "{codes:?}");
        assert!(
            !codes.contains(&"verification_fallback_enabled"),
            "{codes:?}"
        );

        let config = Config {
            use_tsto_api: true,
            tsto_api_key: "klic".to_owned(),
            https_enabled: true,
            verification_fallback_code: "123456".to_owned(),
            ..Config::default()
        };
        let codes: Vec<&str> = config_warnings(&config).iter().map(|w| w.code).collect();
        // TSTO bez týmu + fallback; kód se kontroluje (fallback).
        assert!(codes.contains(&"tsto_without_team"), "{codes:?}");
        assert!(
            codes.contains(&"verification_fallback_enabled"),
            "{codes:?}"
        );
        assert!(
            !codes.contains(&"verification_code_not_checked"),
            "{codes:?}"
        );
        assert!(!codes.contains(&"dashboard_http"), "{codes:?}");
    }
}
