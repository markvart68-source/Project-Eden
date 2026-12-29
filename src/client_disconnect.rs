//! Sledování odpojení (možných pádů) herního klienta.
//!
//! Middleware v [`crate::app`] sem po každém herním/DLC
//! požadavku zapíše jen metodu, šablonu endpointu (nikdy
//! query, tělo ani konkrétní ID z cesty), stavový kód, čas
//! a případně verzi klienta z hlaviček. Session se pozná
//! podle otisku (SHA-256) přístupového tokenu, případně
//! otisku IP u požadavků bez tokenu (DLC); samotný token
//! ani IP se nikam neukládají a v dashboardu se nezobrazují.
//! Neobsahuje e-maily ani obsah města.
//!
//! Když session zmlkne na `client_disconnect_idle_secs`
//! (výchozích 300 s jako timeout herní session), přesune se
//! mezi záznamy odpojení s posledními požadavky a vzorci:
//! opakované 400/404/500, odpojení po načtení města, po DLC,
//! po uložení města a chyba jako poslední požadavek. Souhrn
//! navíc zvýrazní verze klienta s častým odpojením. Běžné
//! ukončení hry vypadá stejně jako pád, proto záznamy mluví
//! o odpojení, ne o jistém pádu – vzorce jsou vodítko.
//!
//! Záznamy žijí jen v paměti (restart serveru je smaže),
//! s limity počtu požadavků na session, počtu záznamů
//! a stáří z konfigurace. Zápis je jeden zámek a ring
//! buffer, bez databáze a bez vlivu na herní výkon.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Mutex;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::config::Config;

/// Tvrdé stropy paměti bez ohledu na konfiguraci.
const HARD_MAX_REQUESTS: usize = 100;
const HARD_MAX_RECORDS: usize = 5_000;
const HARD_MAX_ACTIVE: usize = 10_000;
/// Kolik posledních požadavků se dívá na vzorce „po …“.
const PATTERN_TAIL: usize = 3;
/// Od kolika opakování je chyba vzor.
const REPEATED_ERROR_MIN: usize = 3;
/// Od kolika odpojení je verze klienta „častá“.
pub const FREQUENT_VERSION_MIN: usize = 3;

#[derive(Debug, Clone, Copy)]
pub struct ClientDisconnectLimits {
    pub enabled: bool,
    pub max_requests: usize,
    pub max_records: usize,
    pub max_age_days: u32,
    pub idle_secs: i64,
}

impl From<&Config> for ClientDisconnectLimits {
    fn from(config: &Config) -> Self {
        Self {
            enabled: config.client_disconnect_tracking_enabled,
            max_requests: (config.client_disconnect_max_requests as usize)
                .clamp(1, HARD_MAX_REQUESTS),
            max_records: if config.client_disconnect_max_records == 0 {
                HARD_MAX_RECORDS
            } else {
                (config.client_disconnect_max_records as usize).min(HARD_MAX_RECORDS)
            },
            max_age_days: config.client_disconnect_max_age_days,
            idle_secs: (config.client_disconnect_idle_secs as i64).max(10),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedRequest {
    pub method: String,
    pub endpoint: String,
    pub status: u16,
    pub at_unix: i64,
    /// `town_load` | `town_save` | `dlc` | `other`.
    pub category: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectRecord {
    pub id: u64,
    pub started_unix: i64,
    /// Čas posledního požadavku session (odpojení nastalo po něm).
    pub last_seen_unix: i64,
    pub duration_secs: i64,
    pub client_version: Option<String>,
    pub total_requests: u64,
    pub requests: Vec<TrackedRequest>,
    /// Kódy vzorců, překlad řeší dashboard.
    pub patterns: Vec<&'static str>,
    pub error_counts: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionCount {
    pub version: String,
    pub disconnects: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectSummary {
    pub total_records: usize,
    pub suspicious_records: usize,
    pub pattern_counts: BTreeMap<String, usize>,
    pub version_counts: Vec<VersionCount>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectSnapshot {
    pub enabled: bool,
    pub active_sessions: usize,
    pub idle_secs: i64,
    pub max_records: usize,
    pub max_age_days: u32,
    pub summary: DisconnectSummary,
    /// Nejnovější první.
    pub records: Vec<DisconnectRecord>,
}

struct ActiveSession {
    ip_hash: Option<String>,
    started_unix: i64,
    last_unix: i64,
    client_version: Option<String>,
    total_requests: u64,
    requests: VecDeque<TrackedRequest>,
}

#[derive(Default)]
struct Inner {
    active: HashMap<String, ActiveSession>,
    records: VecDeque<DisconnectRecord>,
    next_id: u64,
    last_prune_unix: i64,
}

pub struct ClientDisconnectTracker {
    limits: ClientDisconnectLimits,
    inner: Mutex<Inner>,
}

impl ClientDisconnectTracker {
    pub fn new(limits: ClientDisconnectLimits) -> Self {
        Self {
            limits,
            inner: Mutex::new(Inner::default()),
        }
    }

    pub fn from_config(config: &Config) -> Self {
        Self::new(ClientDisconnectLimits::from(config))
    }

    pub fn enabled(&self) -> bool {
        self.limits.enabled
    }

    /// Zaznamená jeden herní/DLC požadavek. `session_key` je
    /// otisk tokenu (viz [`hash_key`]), `ip_hash` otisk IP;
    /// ani jedno se v surové podobě neukládá ani nezobrazuje.
    /// Požadavek bez tokenu (typicky DLC) se připojí
    /// k nejnovější aktivní session ze stejné IP, jinak
    /// založí vlastní IP session.
    #[allow(clippy::too_many_arguments)]
    pub fn record(
        &self,
        session_key: Option<&str>,
        ip_hash: Option<&str>,
        client_version: Option<String>,
        method: &str,
        endpoint: String,
        category: &'static str,
        status: u16,
        now_unix: i64,
    ) {
        if !self.limits.enabled {
            return;
        }
        let mut inner = self.inner.lock().expect("client disconnect zámek");
        // Úklid nejvýš jednou za minutu, ať zápis zůstane levný.
        if now_unix - inner.last_prune_unix >= 60 {
            inner.last_prune_unix = now_unix;
            self.expire_idle_locked(&mut inner, now_unix);
        }
        let key = match session_key {
            Some(key) => key.to_owned(),
            None => ip_hash
                .and_then(|ip| {
                    inner
                        .active
                        .iter()
                        .filter(|(_, s)| s.ip_hash.as_deref() == Some(ip))
                        .max_by_key(|(_, s)| s.last_unix)
                        .map(|(key, _)| key.clone())
                })
                .unwrap_or_else(|| format!("ip:{}", ip_hash.unwrap_or("unknown"))),
        };
        if !inner.active.contains_key(&key) && inner.active.len() >= HARD_MAX_ACTIVE {
            // Pojistka proti zaplavení paměti falešnými tokeny:
            // nejstarší aktivní session se zahodí bez záznamu.
            if let Some(oldest) = inner
                .active
                .iter()
                .min_by_key(|(_, s)| s.last_unix)
                .map(|(k, _)| k.clone())
            {
                inner.active.remove(&oldest);
            }
        }
        let session = inner.active.entry(key).or_insert_with(|| ActiveSession {
            ip_hash: ip_hash.map(str::to_owned),
            started_unix: now_unix,
            last_unix: now_unix,
            client_version: None,
            total_requests: 0,
            requests: VecDeque::new(),
        });
        if session.ip_hash.is_none() {
            session.ip_hash = ip_hash.map(str::to_owned);
        }
        // První známá verze platí pro celou session; pozdější
        // požadavky (jiný User-Agent proxy/nástroje) ji
        // nepřepisují.
        if session.client_version.is_none() {
            session.client_version = client_version;
        }
        session.last_unix = now_unix;
        session.total_requests += 1;
        session.requests.push_back(TrackedRequest {
            method: method.to_owned(),
            endpoint,
            status,
            at_unix: now_unix,
            category,
        });
        while session.requests.len() > self.limits.max_requests {
            session.requests.pop_front();
        }
    }

    /// Přesune zmlklé sessions mezi záznamy odpojení a smaže
    /// staré záznamy. Vrací počet nových záznamů.
    pub fn expire_idle(&self, now_unix: i64) -> usize {
        if !self.limits.enabled {
            return 0;
        }
        let mut inner = self.inner.lock().expect("client disconnect zámek");
        inner.last_prune_unix = now_unix;
        self.expire_idle_locked(&mut inner, now_unix)
    }

    fn expire_idle_locked(&self, inner: &mut Inner, now_unix: i64) -> usize {
        let idle = self.limits.idle_secs;
        let expired: Vec<String> = inner
            .active
            .iter()
            .filter(|(_, s)| now_unix - s.last_unix >= idle)
            .map(|(key, _)| key.clone())
            .collect();
        let mut added = 0;
        for key in expired {
            if let Some(session) = inner.active.remove(&key) {
                inner.next_id += 1;
                let requests: Vec<TrackedRequest> = session.requests.into_iter().collect();
                let (patterns, error_counts) = analyze(&requests);
                inner.records.push_back(DisconnectRecord {
                    id: inner.next_id,
                    started_unix: session.started_unix,
                    last_seen_unix: session.last_unix,
                    duration_secs: (session.last_unix - session.started_unix).max(0),
                    client_version: session.client_version,
                    total_requests: session.total_requests,
                    requests,
                    patterns,
                    error_counts,
                });
                added += 1;
            }
        }
        self.prune_records_locked(inner, now_unix);
        added
    }

    fn prune_records_locked(&self, inner: &mut Inner, now_unix: i64) {
        if self.limits.max_age_days > 0 {
            let cutoff = now_unix - i64::from(self.limits.max_age_days) * 86_400;
            inner.records.retain(|r| r.last_seen_unix >= cutoff);
        }
        while inner.records.len() > self.limits.max_records {
            inner.records.pop_front();
        }
    }

    /// Snímek pro dashboard: nejdřív finalizuje zmlklé
    /// sessions, pak spočítá souhrn včetně častých verzí.
    pub fn snapshot(&self, now_unix: i64) -> DisconnectSnapshot {
        if self.limits.enabled {
            self.expire_idle(now_unix);
        }
        let inner = self.inner.lock().expect("client disconnect zámek");
        let mut version_counts: BTreeMap<String, usize> = BTreeMap::new();
        for record in &inner.records {
            if let Some(version) = &record.client_version {
                *version_counts.entry(version.clone()).or_default() += 1;
            }
        }
        let frequent: Vec<String> = version_counts
            .iter()
            .filter(|(_, count)| **count >= FREQUENT_VERSION_MIN)
            .map(|(version, _)| version.clone())
            .collect();
        let mut records: Vec<DisconnectRecord> = inner.records.iter().rev().cloned().collect();
        for record in &mut records {
            if record
                .client_version
                .as_ref()
                .is_some_and(|v| frequent.contains(v))
                && !record.patterns.contains(&"frequent_version")
            {
                record.patterns.push("frequent_version");
            }
        }
        let mut pattern_counts: BTreeMap<String, usize> = BTreeMap::new();
        for record in &records {
            for pattern in &record.patterns {
                *pattern_counts.entry((*pattern).to_owned()).or_default() += 1;
            }
        }
        let mut versions: Vec<VersionCount> = version_counts
            .into_iter()
            .map(|(version, disconnects)| VersionCount {
                version,
                disconnects,
            })
            .collect();
        versions.sort_by(|a, b| {
            b.disconnects
                .cmp(&a.disconnects)
                .then_with(|| a.version.cmp(&b.version))
        });
        DisconnectSnapshot {
            enabled: self.limits.enabled,
            active_sessions: inner.active.len(),
            idle_secs: self.limits.idle_secs,
            max_records: self.limits.max_records,
            max_age_days: self.limits.max_age_days,
            summary: DisconnectSummary {
                total_records: records.len(),
                suspicious_records: records.iter().filter(|r| !r.patterns.is_empty()).count(),
                pattern_counts,
                version_counts: versions,
            },
            records,
        }
    }

    /// Smaže záznamy odpojení (aktivní sessions zůstanou).
    /// Vrací počet smazaných záznamů.
    pub fn clear(&self) -> usize {
        let mut inner = self.inner.lock().expect("client disconnect zámek");
        let count = inner.records.len();
        inner.records.clear();
        count
    }
}

/// Vzorce a počty chyb z posledních požadavků session.
fn analyze(requests: &[TrackedRequest]) -> (Vec<&'static str>, BTreeMap<String, usize>) {
    let mut error_counts: BTreeMap<String, usize> = BTreeMap::new();
    for request in requests {
        if matches!(request.status, 400 | 404 | 500) {
            *error_counts.entry(request.status.to_string()).or_default() += 1;
        }
    }
    let mut patterns = Vec::new();
    for (status, pattern) in [
        ("400", "repeated_400"),
        ("404", "repeated_404"),
        ("500", "repeated_500"),
    ] {
        if error_counts.get(status).copied().unwrap_or(0) >= REPEATED_ERROR_MIN {
            patterns.push(pattern);
        }
    }
    if patterns.is_empty() && error_counts.values().sum::<usize>() >= REPEATED_ERROR_MIN {
        patterns.push("repeated_errors");
    }
    let tail = &requests[requests.len().saturating_sub(PATTERN_TAIL)..];
    let tail_ok = |category: &str| {
        tail.iter()
            .any(|r| r.category == category && (200..400).contains(&r.status))
    };
    if tail_ok("town_load") {
        patterns.push("after_town_load");
    }
    if tail_ok("dlc") {
        patterns.push("after_dlc");
    }
    if tail_ok("town_save") {
        patterns.push("after_town_save");
    }
    if requests.last().is_some_and(|r| r.status >= 400) {
        patterns.push("last_request_error");
    }
    (patterns, error_counts)
}

/// Otisk klíče session/IP pro interní použití; surová
/// hodnota se nikam neukládá.
pub fn hash_key(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

/// Kategorie požadavku pro vzorce „po načtení města / DLC /
/// uložení“. `path` je skutečná cesta (jen pro klasifikaci,
/// neukládá se), `dlc_prefix` je `local_dlc_folder`.
pub fn classify(method: &str, path: &str, dlc_prefix: &str) -> &'static str {
    let dlc_prefix = dlc_prefix.trim_end_matches('/');
    if (!dlc_prefix.is_empty()
        && (path == dlc_prefix || path.starts_with(&format!("{dlc_prefix}/"))))
        || path.starts_with("/dlc/")
    {
        return "dlc";
    }
    if path.contains("/protoland/") || path.ends_with("/protoland") {
        return if method == "GET" {
            "town_load"
        } else {
            "town_save"
        };
    }
    // friendData bez service = vlastní město při načtení,
    // GET friendData/{service} = města přátel; POST se
    // service je žádost o přátelství, ne načtení.
    if path.ends_with("/friendData") || path.ends_with("/friendData/") {
        return "town_load";
    }
    if method == "GET" && path.contains("/friendData/") {
        return "town_load";
    }
    "other"
}

/// Endpoint pro záznam: přednost má šablona routy
/// (`MatchedPath`, obsahuje `{mayhem_id}` místo ID), jinak
/// se cesta sanitizuje segment po segmentu – číselná ID,
/// UUID, e-maily a tokenově vypadající segmenty se nahradí
/// `{id}`, query se nikdy nebere. Délka je omezená.
pub fn sanitize_endpoint(matched: Option<&str>, raw_path: &str) -> String {
    let path = matched.unwrap_or(raw_path);
    let mut out = String::new();
    for segment in path.split('/') {
        if segment.is_empty() {
            continue;
        }
        out.push('/');
        out.push_str(&sanitize_segment(segment));
        if out.len() > 160 {
            break;
        }
    }
    if out.is_empty() {
        out.push('/');
    }
    out.chars().take(160).collect()
}

fn sanitize_segment(segment: &str) -> String {
    // Šablona routy ({mayhem_id}) je bezpečná tak, jak je.
    if segment.starts_with('{') && segment.ends_with('}') {
        return segment.to_owned();
    }
    let safe_chars = segment
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '~'));
    let all_digits = segment.chars().all(|c| c.is_ascii_digit());
    let has_digit = segment.chars().any(|c| c.is_ascii_digit());
    let has_alpha = segment.chars().any(|c| c.is_ascii_alphabetic());
    // Tokenově vypadající: dlouhý mix písmen a číslic bez
    // čitelné struktury (názvy endpointů číslice nemají,
    // DLC soubory mají příponu a projdou níže).
    let token_like = segment.len() >= 20 && has_digit && has_alpha && !segment.contains('.');
    if !safe_chars || segment.contains('@') || segment.len() > 64 || token_like {
        return "{id}".to_owned();
    }
    if all_digits && segment.len() >= 4 {
        return "{id}".to_owned();
    }
    segment.to_owned()
}

/// Verze klienta z hlaviček: explicitní verze hlavičky,
/// jinak první verze ve tvaru `4.69.5` z User-Agentu.
/// Ukládá se jen samotná verze, nikdy celý User-Agent.
pub fn client_version(headers: &axum::http::HeaderMap) -> Option<String> {
    for name in [
        "x-client-version",
        "client-version",
        "x-app-version",
        "app-version",
    ] {
        if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok())
            && let Some(version) = sanitize_version(value)
        {
            return Some(version);
        }
    }
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())?;
    extract_version(user_agent)
}

fn sanitize_version(value: &str) -> Option<String> {
    let value = value.trim();
    if value.len() < 3
        || value.len() > 32
        || !value.chars().any(|c| c.is_ascii_digit())
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
    {
        return None;
    }
    Some(value.to_owned())
}

/// První `číslo.číslo(.číslo)` v textu, např. z User-Agentu.
fn extract_version(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut dots = 0;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                if bytes[i] == b'.' {
                    dots += 1;
                }
                i += 1;
            }
            let candidate = text[start..i].trim_end_matches('.');
            if dots >= 1 && candidate.contains('.') {
                return sanitize_version(candidate);
            }
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> ClientDisconnectTracker {
        ClientDisconnectTracker::new(ClientDisconnectLimits {
            enabled: true,
            max_requests: 5,
            max_records: 3,
            max_age_days: 7,
            idle_secs: 300,
        })
    }

    fn record(
        tracker: &ClientDisconnectTracker,
        key: &str,
        endpoint: &str,
        category: &'static str,
        status: u16,
        at: i64,
    ) {
        tracker.record(
            Some(key),
            Some("ip-hash"),
            Some("4.69.5".to_owned()),
            "GET",
            endpoint.to_owned(),
            category,
            status,
            at,
        );
    }

    #[test]
    fn session_finalizes_after_idle_with_patterns() {
        let tracker = tracker();
        record(&tracker, "k1", "/mh/games/lobby/time", "other", 200, 1_000);
        record(
            &tracker,
            "k1",
            "/mh/games/bg_gameserver_plugin/protoland/{land_id}",
            "town_load",
            200,
            1_010,
        );
        record(&tracker, "k1", "/neexistuje", "other", 404, 1_020);
        record(&tracker, "k1", "/neexistuje", "other", 404, 1_030);
        record(&tracker, "k1", "/neexistuje", "other", 404, 1_040);

        // Ještě aktivní: žádný záznam.
        assert_eq!(tracker.snapshot(1_100).records.len(), 0);
        assert_eq!(tracker.snapshot(1_100).active_sessions, 1);

        let snapshot = tracker.snapshot(1_040 + 300);
        assert_eq!(snapshot.records.len(), 1);
        let record = &snapshot.records[0];
        assert_eq!(record.duration_secs, 40);
        assert_eq!(record.total_requests, 5);
        assert_eq!(record.client_version.as_deref(), Some("4.69.5"));
        assert!(
            record.patterns.contains(&"repeated_404"),
            "{:?}",
            record.patterns
        );
        assert!(record.patterns.contains(&"last_request_error"));
        // Načtení města bylo 4 požadavky zpět, mimo tail.
        assert!(!record.patterns.contains(&"after_town_load"));
        assert_eq!(record.error_counts.get("404"), Some(&3));
        assert_eq!(snapshot.summary.suspicious_records, 1);
    }

    #[test]
    fn after_town_load_dlc_and_save_patterns() {
        let tracker = tracker();
        record(&tracker, "a", "/protoland/{id}", "town_load", 200, 0);
        record(&tracker, "b", "/dlc/file.zip", "dlc", 206, 0);
        record(&tracker, "c", "/protoland/{id}", "town_save", 200, 0);
        let snapshot = tracker.snapshot(300);
        assert_eq!(snapshot.records.len(), 3);
        let all: Vec<&str> = snapshot
            .records
            .iter()
            .flat_map(|r| r.patterns.iter().copied())
            .collect();
        assert!(all.contains(&"after_town_load"), "{all:?}");
        assert!(all.contains(&"after_dlc"), "{all:?}");
        assert!(all.contains(&"after_town_save"), "{all:?}");
    }

    #[test]
    fn ring_buffer_and_record_limits() {
        let tracker = tracker();
        for i in 0..10 {
            record(&tracker, "k", "/x", "other", 200, i);
        }
        let snapshot = tracker.snapshot(309);
        assert_eq!(snapshot.records[0].requests.len(), 5);
        assert_eq!(snapshot.records[0].total_requests, 10);

        // Strop počtu záznamů: drží se nejnovější 3.
        for n in 0..5 {
            record(&tracker, &format!("s{n}"), "/x", "other", 200, 1_000 + n);
            tracker.expire_idle(1_300 + n);
        }
        let snapshot = tracker.snapshot(2_000);
        assert_eq!(snapshot.records.len(), 3);
        assert!(snapshot.records[0].id > snapshot.records[2].id);

        // Stáří: záznamy starší 7 dní se mažou.
        let snapshot = tracker.snapshot(1_300 + 8 * 86_400);
        assert_eq!(snapshot.records.len(), 0);
    }

    #[test]
    fn frequent_version_pattern_and_summary() {
        let tracker = ClientDisconnectTracker::new(ClientDisconnectLimits {
            max_records: 50,
            ..tracker().limits
        });
        for n in 0..3 {
            record(&tracker, &format!("v{n}"), "/x", "other", 200, n);
        }
        let snapshot = tracker.snapshot(302);
        assert_eq!(snapshot.summary.version_counts.len(), 1);
        assert_eq!(snapshot.summary.version_counts[0].version, "4.69.5");
        assert_eq!(snapshot.summary.version_counts[0].disconnects, 3);
        assert!(
            snapshot
                .records
                .iter()
                .all(|r| r.patterns.contains(&"frequent_version"))
        );
        assert_eq!(
            snapshot.summary.pattern_counts.get("frequent_version"),
            Some(&3)
        );
    }

    #[test]
    fn tokenless_request_joins_session_from_same_ip() {
        let tracker = tracker();
        tracker.record(
            Some("token-hash"),
            Some("ip-hash"),
            None,
            "GET",
            "/protoland/{id}".to_owned(),
            "town_load",
            200,
            0,
        );
        // DLC bez tokenu ze stejné IP patří do stejné session.
        tracker.record(
            None,
            Some("ip-hash"),
            None,
            "GET",
            "/dlc/a.zip".to_owned(),
            "dlc",
            200,
            10,
        );
        let snapshot = tracker.snapshot(310);
        assert_eq!(snapshot.records.len(), 1);
        assert_eq!(snapshot.records[0].total_requests, 2);
        assert!(snapshot.records[0].patterns.contains(&"after_dlc"));
    }

    #[test]
    fn disabled_tracker_records_nothing() {
        let tracker = ClientDisconnectTracker::new(ClientDisconnectLimits {
            enabled: false,
            ..tracker().limits
        });
        record(&tracker, "k", "/x", "other", 500, 0);
        let snapshot = tracker.snapshot(10_000);
        assert!(!snapshot.enabled);
        assert_eq!(snapshot.records.len(), 0);
        assert_eq!(snapshot.active_sessions, 0);
    }

    #[test]
    fn sanitize_endpoint_redacts_ids_tokens_and_emails() {
        assert_eq!(
            sanitize_endpoint(
                Some("/mh/games/bg_gameserver_plugin/protoland/{land_id}"),
                "/mh/games/bg_gameserver_plugin/protoland/3042000000000000",
            ),
            "/mh/games/bg_gameserver_plugin/protoland/{land_id}"
        );
        assert_eq!(
            sanitize_endpoint(None, "/mh/users/1000000000001/friends"),
            "/mh/users/{id}/friends"
        );
        assert_eq!(
            sanitize_endpoint(None, "/proxy/identity/user@example.com/token"),
            "/proxy/identity/{id}/token"
        );
        assert_eq!(
            sanitize_endpoint(None, "/x/AbCdEf0123456789GhIjKlMnOp"),
            "/x/{id}"
        );
        assert_eq!(
            sanitize_endpoint(None, "/dlc/pack01.zip"),
            "/dlc/pack01.zip"
        );
        assert_eq!(sanitize_endpoint(None, "/"), "/");
    }

    #[test]
    fn classify_categories() {
        assert_eq!(
            classify(
                "GET",
                "/mh/games/bg_gameserver_plugin/protoland/123",
                "/dlc"
            ),
            "town_load"
        );
        assert_eq!(
            classify(
                "POST",
                "/mh/games/bg_gameserver_plugin/protoland/123",
                "/dlc"
            ),
            "town_save"
        );
        assert_eq!(classify("GET", "/dlc/pack.zip", "/dlc"), "dlc");
        assert_eq!(
            classify("POST", "/mh/games/bg_gameserver_plugin/friendData", "/dlc"),
            "town_load"
        );
        assert_eq!(
            classify(
                "POST",
                "/mh/games/bg_gameserver_plugin/friendData/origin",
                "/dlc"
            ),
            "other"
        );
        assert_eq!(classify("GET", "/mh/games/lobby/time", "/dlc"), "other");
    }

    #[test]
    fn client_version_extraction() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::USER_AGENT,
            "TSTO/4.69.5 (Android 14; Pixel)".parse().unwrap(),
        );
        assert_eq!(client_version(&headers).as_deref(), Some("4.69.5"));

        headers.insert("x-client-version", "4.70.0".parse().unwrap());
        assert_eq!(client_version(&headers).as_deref(), Some("4.70.0"));

        // Nesmyslná hlavička se neuloží.
        let mut bad = axum::http::HeaderMap::new();
        bad.insert(
            "x-client-version",
            "user@example.com token=abc".parse().unwrap(),
        );
        assert_eq!(client_version(&bad), None);
    }

    #[test]
    fn snapshot_never_contains_token_or_email() {
        let tracker = tracker();
        let key = hash_key("super-secret-token-value");
        record(&tracker, &key, "/x/{id}", "other", 500, 0);
        let json = serde_json::to_string(&tracker.snapshot(300)).unwrap();
        assert!(!json.contains("super-secret-token-value"), "{json}");
        assert!(!json.contains(&key), "{json}");
        assert!(!json.contains("ip-hash"), "{json}");
        assert!(!json.contains('@'), "{json}");
    }
}
