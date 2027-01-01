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
//!
//! Dávka 5 přidává agregáty telemetrie pro dashboard:
//! k počtům podle endpointu a hrubého typu přibývají
//! celkové a maximální velikosti těl (bez obsahu) a – jen
//! při zapnutém `telemetry_event_names_enabled` – počty
//! názvů událostí/metrik klienta. Názvy procházejí přísným
//! vzorem a stropem různých hodnot, hodnoty, ID hráčů ani
//! texty se nikdy neukládají.
//!
//! Dávka 2 přidává pozorovatelnost stahování DLC:
//! dokončená a přerušená stažení, `404` na verzované
//! indexy a detekci smyčky opakovaného stahování téhož
//! balíčku. Agreguje se jen podle názvu balíčku/indexu,
//! nikdy podle IP ani hráče.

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
    unknown: Mutex<HashMap<(String, String), UnknownAgg>>,
    telemetry: Mutex<HashMap<(&'static str, &'static str), TelemetryAgg>>,
    telemetry_events: Mutex<HashMap<(&'static str, String), u64>>,
    dlc: Mutex<DlcDownloadStats>,
}

/// Agregát telemetrie jednoho (endpoint, hrubý typ):
/// počet, celková a maximální velikost těla. Bez obsahu.
#[derive(Debug, Default, Clone, Copy)]
struct TelemetryAgg {
    count: u64,
    total_bytes: u64,
    max_bytes: u64,
}

/// Max. různých (endpoint, název události) v agregaci
/// názvů telemetrie; další spadnou do `{other}`.
const MAX_TELEMETRY_EVENT_KEYS: usize = 200;
/// Kolik názvů událostí dashboard nejvýše vypíše.
const TELEMETRY_EVENT_SNAPSHOT_LIMIT: usize = 50;

/// Agregace stahování DLC bez IP/hráčů: počty podle
/// výsledku a druhu, `404` verzovaných indexů podle
/// názvu a opakovaná plná stažení téhož balíčku
/// (detekce smyčky, kdy klient balíček odmítá a stahuje
/// dokola – typicky neshoda velikosti/CRC s indexem).
#[derive(Debug, Default)]
struct DlcDownloadStats {
    /// (výsledek, druh index/package) -> počet.
    counts: HashMap<(&'static str, &'static str), u64>,
    /// Název verzovaného indexu -> počet 404.
    versioned_index_404: HashMap<String, u64>,
    /// Balíček -> časy dokončených plných stažení (unix s).
    completed_full: HashMap<String, Vec<i64>>,
    /// Balíčky, u kterých byla smyčka už ohlášena
    /// (balíček -> čas posledního ohlášení).
    loop_reported: HashMap<String, i64>,
    /// Poslední skutečná stažení override souborů:
    /// relativní DLC cesta -> (počet, poslední čas).
    override_downloads: HashMap<String, (u64, i64)>,
}

/// Kolik plných stažení téhož balíčku v okně = smyčka.
const DLC_LOOP_THRESHOLD: usize = 5;
/// Okno detekce smyčky (sekundy).
const DLC_LOOP_WINDOW_SECS: i64 = 600;
/// Max. různých balíčků/indexů v agregaci DLC.
const MAX_DLC_KEYS: usize = 200;

/// Souhrn stahování DLC pro dashboard.
#[derive(Debug, Clone, Serialize)]
pub struct DlcDownloadSnapshot {
    pub completed: u64,
    pub interrupted: u64,
    pub not_modified: u64,
    pub range: u64,
    pub not_found: u64,
    pub versioned_index_not_found: Vec<UnknownRouteCount>,
    pub loops: Vec<UnknownRouteCount>,
    /// Poslední skutečná stažení override souborů modů.
    pub override_downloads: Vec<crate::mods::ModOverrideDownload>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnknownRouteCount {
    pub method: String,
    pub path: String,
    pub count: u64,
    /// Poslední výskyt (unix sekundy), 0 = neznámý
    /// (řádky DLC souhrnu čas nenesou).
    pub last_seen: i64,
}

/// Agregát neznámé cesty: počet a poslední výskyt.
#[derive(Debug, Default, Clone, Copy)]
struct UnknownAgg {
    count: u64,
    last_seen: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TelemetryCount {
    pub endpoint: &'static str,
    pub kind: &'static str,
    pub count: u64,
    /// Celková velikost těl (bajty na drátu).
    pub total_bytes: u64,
    /// Největší tělo.
    pub max_bytes: u64,
}

/// Počet jednoho názvu telemetrické události/metriky
/// (jen při `telemetry_event_names_enabled`).
#[derive(Debug, Clone, Serialize)]
pub struct TelemetryEventCount {
    pub endpoint: &'static str,
    pub name: String,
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
        let now = unix_now();
        if unknown.contains_key(&key) || unknown.len() < MAX_UNKNOWN_KEYS {
            let agg = unknown.entry(key).or_default();
            agg.count += 1;
            agg.last_seen = now;
            normalized
        } else {
            let agg = unknown.entry((method, "/{other}".to_owned())).or_default();
            agg.count += 1;
            agg.last_seen = now;
            "/{other}".to_owned()
        }
    }

    /// Neznámé cesty seřazené podle počtu (dashboard).
    pub fn unknown_snapshot(&self) -> Vec<UnknownRouteCount> {
        let unknown = self.unknown.lock().expect("diagnostics mutex je otrávený");
        let mut rows: Vec<UnknownRouteCount> = unknown
            .iter()
            .map(|((method, path), agg)| UnknownRouteCount {
                method: method.clone(),
                path: path.clone(),
                count: agg.count,
                last_seen: agg.last_seen,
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
        self.record_telemetry_bytes(endpoint, kind, 0);
    }

    /// Jako [`Self::record_telemetry`], navíc velikost těla
    /// pro agregáty dashboardu a histogram
    /// `telemetry_body_bytes` (dávka 5). Velikost je délka
    /// těla na drátu, obsah se nečte ani neukládá.
    pub fn record_telemetry_bytes(
        &self,
        endpoint: &'static str,
        kind: &'static str,
        body_bytes: usize,
    ) {
        {
            let mut telemetry = self
                .telemetry
                .lock()
                .expect("diagnostics mutex je otrávený");
            let agg = telemetry.entry((endpoint, kind)).or_default();
            agg.count += 1;
            agg.total_bytes += body_bytes as u64;
            agg.max_bytes = agg.max_bytes.max(body_bytes as u64);
        }
        crate::metrics::record_telemetry(endpoint, kind);
        crate::metrics::record_telemetry_body(endpoint, body_bytes);
    }

    /// Název telemetrické události/metriky (dávka 5), volá
    /// se jen při zapnutém `telemetry_event_names_enabled`.
    /// Název musí projít přísným vzorem
    /// ([`sanitize_telemetry_event_name`]), jinak se
    /// zahodí; počet různých názvů je omezený, přebytek
    /// spadne do `{other}`. Hodnoty ani ID se sem nikdy
    /// nedostanou.
    pub fn record_telemetry_event(&self, endpoint: &'static str, raw_name: &str) {
        let Some(name) = sanitize_telemetry_event_name(raw_name) else {
            return;
        };
        let name = {
            let mut events = self
                .telemetry_events
                .lock()
                .expect("diagnostics mutex je otrávený");
            let key = (endpoint, name);
            if events.contains_key(&key) || events.len() < MAX_TELEMETRY_EVENT_KEYS {
                *events.entry(key.clone()).or_default() += 1;
                key.1
            } else {
                *events.entry((endpoint, "{other}".to_owned())).or_default() += 1;
                "{other}".to_owned()
            }
        };
        crate::metrics::record_telemetry_event(endpoint, &name);
    }

    /// Názvy telemetrických událostí podle počtu
    /// (dashboard); prázdné, dokud nejsou zapnuté.
    pub fn telemetry_events_snapshot(&self) -> Vec<TelemetryEventCount> {
        let events = self
            .telemetry_events
            .lock()
            .expect("diagnostics mutex je otrávený");
        let mut rows: Vec<TelemetryEventCount> = events
            .iter()
            .map(|((endpoint, name), count)| TelemetryEventCount {
                endpoint,
                name: name.clone(),
                count: *count,
            })
            .collect();
        rows.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.endpoint.cmp(b.endpoint))
                .then_with(|| a.name.cmp(&b.name))
        });
        rows.truncate(TELEMETRY_EVENT_SNAPSHOT_LIMIT);
        rows
    }

    /// Zaznamená výsledek DLC požadavku. `result` je
    /// pevný výčet (completed/interrupted/not_modified/
    /// range/not_found/downloaded/upstream_error),
    /// `kind` je `index` nebo `package`, `name` jen název
    /// souboru (bez cesty, IP ani hráče). Plné dokončené
    /// stažení balíčku vstupuje do detekce smyčky.
    pub fn record_dlc(&self, result: &'static str, kind: &'static str, name: &str) {
        self.record_dlc_at(result, kind, name, unix_now());
    }

    /// Jako [`Self::record_dlc`], ale pro override soubor
    /// modu: jen dokončená plná stažení override balíčků
    /// vstupují do detekce smyčky a do přehledu posledních
    /// stažení. Původní DLC stažené mnoha hráči smyčku
    /// nevyvolá.
    pub fn record_dlc_override(&self, result: &'static str, kind: &'static str, name: &str) {
        self.record_dlc_override_at(result, kind, name, unix_now());
    }

    fn record_dlc_override_at(
        &self,
        result: &'static str,
        kind: &'static str,
        name: &str,
        now: i64,
    ) {
        self.record_dlc_inner(result, kind, name, now, true);
    }

    fn record_dlc_at(&self, result: &'static str, kind: &'static str, name: &str, now: i64) {
        self.record_dlc_inner(result, kind, name, now, false);
    }

    fn record_dlc_inner(
        &self,
        result: &'static str,
        kind: &'static str,
        name: &str,
        now: i64,
        is_override: bool,
    ) {
        crate::metrics::record_dlc_download(result, kind);
        let mut dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        *dlc.counts.entry((result, kind)).or_default() += 1;
        if is_override
            && matches!(result, "completed" | "range" | "not_modified")
            && (dlc.override_downloads.contains_key(name)
                || dlc.override_downloads.len() < MAX_DLC_KEYS)
        {
            let entry = dlc.override_downloads.entry(name.to_owned()).or_default();
            entry.0 += 1;
            entry.1 = now;
        }
        let name = name.rsplit('/').next().unwrap_or(name);
        if result == "not_found" && kind == "index" && is_versioned_index_name(name) {
            if dlc.versioned_index_404.contains_key(name)
                || dlc.versioned_index_404.len() < MAX_DLC_KEYS
            {
                *dlc.versioned_index_404.entry(name.to_owned()).or_default() += 1;
            } else {
                *dlc.versioned_index_404
                    .entry("{other}".to_owned())
                    .or_default() += 1;
            }
        }
        if is_override && result == "completed" && kind == "package" {
            if !dlc.completed_full.contains_key(name) && dlc.completed_full.len() >= MAX_DLC_KEYS {
                return;
            }
            let download_count = {
                let times = dlc.completed_full.entry(name.to_owned()).or_default();
                times.retain(|time| now - time <= DLC_LOOP_WINDOW_SECS);
                times.push(now);
                times.len()
            };
            if download_count >= DLC_LOOP_THRESHOLD {
                let already = dlc
                    .loop_reported
                    .get(name)
                    .is_some_and(|reported| now - reported <= DLC_LOOP_WINDOW_SECS);
                if !already {
                    dlc.loop_reported.insert(name.to_owned(), now);
                    crate::metrics::record_dlc_loop(name);
                    tracing::warn!(
                        package = name,
                        downloads = download_count,
                        window_secs = DLC_LOOP_WINDOW_SECS,
                        "smyčka opakovaného stahování DLC balíčku: klient ho pravděpodobně odmítá (velikost/CRC vs. index) a stahuje dokola"
                    );
                }
            }
        }
    }

    /// Je právě aktivní smyčka opakovaného stahování
    /// daného balíčku (práh stažení v okně)? Slouží
    /// pojistce v DLC routě: override balíček modu,
    /// který klient dokola odmítá, se přestane
    /// servírovat a klient dostane původní DLC, aby se
    /// dostal do města (živě alpha.27).
    pub fn dlc_loop_active(&self, name: &str) -> bool {
        let name = name.rsplit('/').next().unwrap_or(name);
        let now = unix_now();
        let dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        dlc.completed_full.get(name).is_some_and(|times| {
            times
                .iter()
                .filter(|time| now - **time <= DLC_LOOP_WINDOW_SECS)
                .count()
                >= DLC_LOOP_THRESHOLD
        })
    }

    /// Je aktivní smyčka opakovaného stahování
    /// jakéhokoli balíčku? Override indexů se při ní
    /// také neservírují, jinak by klient podle
    /// přepsaného indexu dál žádal odmítaný balíček.
    pub fn any_dlc_loop_active(&self) -> bool {
        let now = unix_now();
        let dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        dlc.completed_full.values().any(|times| {
            times
                .iter()
                .filter(|time| now - **time <= DLC_LOOP_WINDOW_SECS)
                .count()
                >= DLC_LOOP_THRESHOLD
        })
    }

    /// Balíčky s právě aktivní smyčkou override stažení.
    pub fn dlc_loop_packages(&self) -> Vec<String> {
        let now = unix_now();
        let dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        let mut packages: Vec<String> = dlc
            .completed_full
            .iter()
            .filter(|(_, times)| {
                times
                    .iter()
                    .filter(|time| now - **time <= DLC_LOOP_WINDOW_SECS)
                    .count()
                    >= DLC_LOOP_THRESHOLD
            })
            .map(|(name, _)| name.clone())
            .collect();
        packages.sort();
        packages
    }

    /// Poslední skutečná stažení override souborů pro
    /// dashboard modů (bez IP/hráčů).
    pub fn override_download_snapshot(&self) -> Vec<crate::mods::ModOverrideDownload> {
        let now = unix_now();
        let dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        let mut rows: Vec<crate::mods::ModOverrideDownload> = dlc
            .override_downloads
            .iter()
            .map(|(path, (count, last_seen))| {
                let base = path.rsplit('/').next().unwrap_or(path);
                let downloads_in_window = dlc
                    .completed_full
                    .get(base)
                    .map(|times| {
                        times
                            .iter()
                            .filter(|time| now - **time <= DLC_LOOP_WINDOW_SECS)
                            .count() as u64
                    })
                    .unwrap_or(0);
                crate::mods::ModOverrideDownload {
                    path: path.clone(),
                    count: *count,
                    last_seen: *last_seen,
                    downloads_in_window,
                    loop_active: downloads_in_window >= DLC_LOOP_THRESHOLD as u64,
                }
            })
            .collect();
        rows.sort_by(|a, b| {
            b.last_seen
                .cmp(&a.last_seen)
                .then_with(|| a.path.cmp(&b.path))
        });
        rows.truncate(UNKNOWN_SNAPSHOT_LIMIT);
        rows
    }

    /// Souhrn stahování DLC pro dashboard (bez IP).
    pub fn dlc_snapshot(&self) -> DlcDownloadSnapshot {
        let dlc = self.dlc.lock().expect("diagnostics mutex je otrávený");
        let sum = |result: &str| {
            dlc.counts
                .iter()
                .filter(|((r, _), _)| *r == result)
                .map(|(_, count)| *count)
                .sum()
        };
        let mut versioned: Vec<UnknownRouteCount> = dlc
            .versioned_index_404
            .iter()
            .map(|(name, count)| UnknownRouteCount {
                method: "404".to_owned(),
                path: name.clone(),
                count: *count,
                last_seen: 0,
            })
            .collect();
        versioned.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.path.cmp(&b.path)));
        versioned.truncate(UNKNOWN_SNAPSHOT_LIMIT);
        let now = unix_now();
        let mut loops: Vec<UnknownRouteCount> = dlc
            .completed_full
            .iter()
            .map(|(name, times)| UnknownRouteCount {
                method: "loop".to_owned(),
                path: name.clone(),
                count: times
                    .iter()
                    .filter(|time| now - *time <= DLC_LOOP_WINDOW_SECS)
                    .count() as u64,
                last_seen: times.iter().max().copied().unwrap_or(0),
            })
            .filter(|row| row.count >= DLC_LOOP_THRESHOLD as u64)
            .collect();
        loops.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.path.cmp(&b.path)));
        let mut override_downloads: Vec<crate::mods::ModOverrideDownload> = dlc
            .override_downloads
            .iter()
            .map(|(path, (count, last_seen))| {
                let base = path.rsplit('/').next().unwrap_or(path);
                let downloads_in_window = dlc
                    .completed_full
                    .get(base)
                    .map(|times| {
                        times
                            .iter()
                            .filter(|time| now - **time <= DLC_LOOP_WINDOW_SECS)
                            .count() as u64
                    })
                    .unwrap_or(0);
                crate::mods::ModOverrideDownload {
                    path: path.clone(),
                    count: *count,
                    last_seen: *last_seen,
                    downloads_in_window,
                    loop_active: downloads_in_window >= DLC_LOOP_THRESHOLD as u64,
                }
            })
            .collect();
        override_downloads.sort_by(|a, b| {
            b.last_seen
                .cmp(&a.last_seen)
                .then_with(|| a.path.cmp(&b.path))
        });
        override_downloads.truncate(UNKNOWN_SNAPSHOT_LIMIT);
        DlcDownloadSnapshot {
            completed: sum("completed") + sum("downloaded"),
            interrupted: sum("interrupted"),
            not_modified: sum("not_modified"),
            range: sum("range"),
            not_found: sum("not_found"),
            versioned_index_not_found: versioned,
            loops,
            override_downloads,
        }
    }

    pub fn telemetry_snapshot(&self) -> Vec<TelemetryCount> {
        let telemetry = self
            .telemetry
            .lock()
            .expect("diagnostics mutex je otrávený");
        let mut rows: Vec<TelemetryCount> = telemetry
            .iter()
            .map(|((endpoint, kind), agg)| TelemetryCount {
                endpoint,
                kind,
                count: agg.count,
                total_bytes: agg.total_bytes,
                max_bytes: agg.max_bytes,
            })
            .collect();
        rows.sort_by(|a, b| a.endpoint.cmp(b.endpoint).then_with(|| a.kind.cmp(b.kind)));
        rows
    }
}

/// Přísný vzor názvu telemetrické události/metriky:
/// 1–64 znaků `[A-Za-z0-9_.-]`, aspoň jedno písmeno
/// (čistě číselný „název“ je nejspíš ID) a žádné `..`
/// ani tečka na začátku/konci. Cokoli jiného (e-mail,
/// mezery, lomítka, dlouhý token) se zahodí a nikdy se
/// neuloží ani neloguje.
pub fn sanitize_telemetry_event_name(raw: &str) -> Option<String> {
    let name = raw.trim();
    if name.is_empty() || name.len() > 64 {
        return None;
    }
    if name.starts_with('.') || name.ends_with('.') || name.contains("..") {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return None;
    }
    if !name.chars().any(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(name.to_owned())
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Verzovaný index klienta (`DLCIndex-v4-69-5-….zip`),
/// ne hlavní `DLCIndex-Main.xml`.
pub fn is_versioned_index_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("dlcindex")
        && (lower.contains("-v") || lower.contains("_v"))
        && lower.chars().any(|c| c.is_ascii_digit())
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
    if config.use_tsto_api && config.tsto_code_mode == crate::config::TstoCodeMode::Generate {
        warnings.push(ConfigWarning {
            code: "tsto_generate_mode",
            cs: "TSTO ověřovací kódy jedou v partner režimu generateCode/validateCode (tsto_code_mode = \"generate\"): kód se serveru nevrací, platnost i ověření drží TSTO a partner e-mail šablona s teamName z tsto_api_team vyžaduje schválený partner klíč. V logu sleduj partner/lasts/replaced a případné 429 retryAfter.",
            en: "TSTO verification codes use the generateCode/validateCode partner mode (tsto_code_mode = \"generate\"): the code is not returned to the server, TSTO holds validity and validation, and the partner e-mail template with teamName from tsto_api_team requires an approved partner key. Watch partner/lasts/replaced and any 429 retryAfter in the log.",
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
    if config.request_queues_enabled
        && config.queue_land_deadline_secs > 0
        && config.queue_land_deadline_secs < 30
    {
        warnings.push(ConfigWarning {
            code: "queue_land_deadline_low",
            cs: "Deadline fronty land je pod 30 s (queue_land_deadline_secs): pomalé uložení města (velké město, pomalý disk/síť, čekání ve frontě) může dostat 503/504 a klient uložení zopakuje. Výchozích 120 s odpovídá dosavadnímu game_request_timeout_secs.",
            en: "The land queue deadline is below 30 s (queue_land_deadline_secs): a slow town save (large town, slow disk/network, queue waiting) may get 503/504 and the client will retry the save. The default 120 s matches the previous game_request_timeout_secs.",
        });
    }
    if config.age_requirements_ip_alias_enabled {
        warnings.push(ConfigWarning {
            code: "age_requirements_alias_unverified",
            cs: "Alias /rest/agerequirements/ip je zapnutý (age_requirements_ip_alias_enabled): tvar odpovědi není ověřený z původního serveru ani klienta, sleduj log a chování klienta.",
            en: "The /rest/agerequirements/ip alias is enabled (age_requirements_ip_alias_enabled): the response shape is unverified against the original server and the client; watch the log and client behaviour.",
        });
    }
    if config.friend_read_auth_mode != crate::config::FriendReadAuthMode::Enforce {
        warnings.push(ConfigWarning {
            code: "friend_read_auth_not_enforced",
            cs: "Čtení přátel a pozvánek nevynucuje token vlastníka (friend_read_auth_mode není \"enforce\"): výchozí \"log\" jen loguje. Po ověření v logu, že klient token posílá, přepni na \"enforce\".",
            en: "Reading friends and invitations does not enforce the owner's token (friend_read_auth_mode is not \"enforce\"): the default \"log\" only logs. After verifying in the log that the client sends the token, switch to \"enforce\".",
        });
    }
    if config.enforce_whole_land_token_on_save {
        warnings.push(ConfigWarning {
            code: "whole_land_token_enforced",
            cs: "WholeLandToken se při ukládání města vynucuje (enforce_whole_land_token_on_save): pokud ho klient neposílá konzistentně, město se neuloží.",
            en: "The WholeLandToken is enforced when saving the town (enforce_whole_land_token_on_save): if the client does not send it consistently, the town will not save.",
        });
    }
    if config.new_player_town_template == crate::config::NewPlayerTownTemplate::Copy {
        warnings.push(ConfigWarning {
            code: "new_player_town_template_copy",
            cs: "Šablona města nového hráče je \"copy\" (new_player_town_template): nový hráč dostane kopii prvního nalezeného města z data/. To dává smysl jen s vědomě připraveným vzorovým městem, jinak nový hráč zdědí cizí město včetně jména a postupu. Výchozí \"minimal\" použije vlastní minimální šablonu serveru.",
            en: "The new-player town template is \"copy\" (new_player_town_template): a new player receives a copy of the first town found in data/. That only makes sense with a deliberately prepared template town; otherwise a new player inherits someone else's town including name and progress. The default \"minimal\" uses the server's own minimal template.",
        });
    }
    if config.telemetry_event_names_enabled {
        warnings.push(ConfigWarning {
            code: "telemetry_event_names_enabled",
            cs: "Agregace názvů telemetrických událostí je zapnutá (telemetry_event_names_enabled): dashboard a metriky ukazují názvy událostí/metrik klienta (přísný vzor a strop různých názvů, bez hodnot a ID). Když názvy nepotřebuješ, vypni ji.",
            en: "Telemetry event-name aggregation is enabled (telemetry_event_names_enabled): the dashboard and metrics show client event/metric names (strict pattern and a cap on distinct names, no values or IDs). Turn it off if you do not need the names.",
        });
    }
    if config
        .trusted_proxies
        .split(',')
        .map(str::trim)
        .any(|entry| !entry.is_empty() && !crate::rate_limit::is_valid_trusted_proxy(entry))
    {
        warnings.push(ConfigWarning {
            code: "trusted_proxies_invalid",
            cs: "trusted_proxies obsahuje neplatnou IP adresu nebo CIDR rozsah; neplatné záznamy se ignorují.",
            en: "trusted_proxies contains an invalid IP address or CIDR range; invalid entries are ignored.",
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
        assert!(snapshot[0].last_seen > 0);
    }

    #[test]
    fn dlc_download_aggregation_and_loop_detection() {
        let diagnostics = Diagnostics::default();
        // Dokončená plná stažení téhož balíčku v okně = smyčka.
        for offset in 0..5 {
            diagnostics.record_dlc_override_at(
                "completed",
                "package",
                "a/SystemMenus-r1.zip",
                1000 + offset,
            );
        }
        diagnostics.record_dlc_at("completed", "package", "Other-r1.zip", 1000);
        diagnostics.record_dlc_at("interrupted", "package", "SystemMenus-r1.zip", 1001);
        diagnostics.record_dlc_at("not_found", "index", "DLCIndex-v4-69-5-abc.zip", 1002);
        diagnostics.record_dlc_at("not_found", "index", "DLCIndex-v4-69-5-abc.zip", 1003);
        diagnostics.record_dlc_at("not_found", "index", "DLCIndex-Main.xml", 1004);
        diagnostics.record_dlc_at("range", "package", "SystemMenus-r1.zip", 1005);
        let snapshot = diagnostics.dlc_snapshot();
        assert_eq!(snapshot.completed, 6);
        assert_eq!(snapshot.interrupted, 1);
        assert_eq!(snapshot.range, 1);
        assert_eq!(snapshot.not_found, 3);
        assert_eq!(snapshot.versioned_index_not_found.len(), 1);
        assert_eq!(snapshot.versioned_index_not_found[0].count, 2);
        // Smyčka se počítá z časů v okně vůči "teď"; testovací
        // časy jsou v minulosti, takže snapshot smyčku neukáže,
        // ale záznam o ohlášení existuje.
        assert!(snapshot.loops.is_empty());
        let dlc = diagnostics.dlc.lock().unwrap();
        assert!(dlc.loop_reported.contains_key("SystemMenus-r1.zip"));
        assert!(is_versioned_index_name("DLCIndex-v4-69-5-abc.zip"));
        assert!(!is_versioned_index_name("DLCIndex-Main.xml"));
    }

    #[test]
    fn dlc_loop_active_for_breaker() {
        let diagnostics = Diagnostics::default();
        assert!(!diagnostics.dlc_loop_active("SystemMenus-r1.zip"));
        assert!(!diagnostics.any_dlc_loop_active());
        // Původní DLC stažené mnoha hráči smyčku nevyvolá.
        for _ in 0..DLC_LOOP_THRESHOLD {
            diagnostics.record_dlc("completed", "package", "a/SystemMenus-r1.zip");
        }
        assert!(!diagnostics.dlc_loop_active("SystemMenus-r1.zip"));
        for _ in 0..DLC_LOOP_THRESHOLD {
            diagnostics.record_dlc_override("completed", "package", "a/SystemMenus-r1.zip");
        }
        // Pojistka v DLC routě podle toho přestane
        // servírovat override balíček i override indexů.
        assert!(diagnostics.dlc_loop_active("SystemMenus-r1.zip"));
        assert!(diagnostics.any_dlc_loop_active());
        assert!(!diagnostics.dlc_loop_active("Other-r1.zip"));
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

    #[test]
    fn telemetry_aggregates_bytes_and_event_names() {
        let diagnostics = Diagnostics::default();
        diagnostics.record_telemetry_bytes("pinEvents", "json", 100);
        diagnostics.record_telemetry_bytes("pinEvents", "json", 300);
        diagnostics.record_telemetry_bytes("devices", "json", 10);
        let snapshot = diagnostics.telemetry_snapshot();
        let pin = snapshot.iter().find(|r| r.endpoint == "pinEvents").unwrap();
        assert_eq!(pin.count, 2);
        assert_eq!(pin.total_bytes, 400);
        assert_eq!(pin.max_bytes, 300);

        // Názvy: platné projdou, ID/e-mail/token se zahodí.
        diagnostics.record_telemetry_event("pinEvents", "level_up");
        diagnostics.record_telemetry_event("pinEvents", "level_up");
        diagnostics.record_telemetry_event("pinEvents", "homer@example.com");
        diagnostics.record_telemetry_event("pinEvents", "3042000000000000");
        diagnostics.record_telemetry_event("pinEvents", "a b");
        diagnostics.record_telemetry_event("trackingmetrics", "town.saved-2");
        let events = diagnostics.telemetry_events_snapshot();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].name, "level_up");
        assert_eq!(events[0].count, 2);
        assert!(sanitize_telemetry_event_name("ok_name-1.2").is_some());
        assert!(sanitize_telemetry_event_name(".hidden").is_none());
        assert!(sanitize_telemetry_event_name("a..b").is_none());
        assert!(sanitize_telemetry_event_name(&"x".repeat(65)).is_none());
    }
}
