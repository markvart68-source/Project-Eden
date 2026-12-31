//! Historie verzí města a návrat k dřívější verzi.
//!
//! Po každém úspěšném uložení města se (podle konfigurace)
//! uloží snímek nového stavu do `<město>.history/` vedle
//! města, například `data/<mayhemId>/111.land.history/
//! v-<čas ms>-<otisk>-game.land`. Název nese čas, otisk
//! obsahu (FNV-1a 64, jen pro deduplikaci a označení
//! současné verze, ne bezpečnostní hash) a zdroj uložení,
//! takže přehled verzí nepotřebuje žádnou další databázi
//! a záloha celého `data/` historii vezme s sebou.
//!
//! Pravidla:
//! - herní uložení se snímkuje nejvýš jednou za
//!   `town_history_min_interval_secs` (klient ukládá často),
//!   import a editory vždy; shodný obsah s nejnovější
//!   verzí se znovu neukládá;
//! - úklid drží strop počtu a stáří jako `.bak` kopie
//!   ([`crate::town_backup`]); současné město ani
//!   nejnovější verze se nikdy nemaže;
//! - staré `.bak-<čas>` kopie se v přehledu ukazují jako
//!   verze se zdrojem `backup` a jdou obnovit taky; jejich
//!   úklid dál řídí `town_backup_*`;
//! - obnova verzi nejdřív ověří přes
//!   [`crate::town_store::validate_town`], současné město
//!   před ní uloží jako verzi `pre_restore` a zapisuje
//!   atomicky přes [`crate::town_store::save_town`], takže
//!   poškozená verze současné město nikdy nepřepíše
//!   a obnovu jde vrátit zpět.
//!
//! Obsah města se nikdy neloguje, jen čas, velikost,
//! zdroj a ID verze.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::town_backup::PruneReport;
use crate::town_store::{MAX_TOWN_BYTES, TownSaveError};

/// Zdroj uložení, ze kterého verze města vznikla.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TownVersionSource {
    /// Uložení z herního klienta (protoland).
    Game,
    /// Import města (admin, hráč i veřejný uploader).
    Import,
    /// Editor měn.
    CurrencyEditor,
    /// Editor inventáře/questů/kolekcí.
    TownEditor,
    /// Stav po obnově dřívější verze.
    Restore,
    /// Současné město uložené těsně před obnovou.
    PreRestore,
    /// Město před sloučením anonymního účtu do registrovaného.
    AccountMerge,
    /// Stará `.bak-<čas>` kopie (jen čtení/obnova).
    Backup,
}

impl TownVersionSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Import => "import",
            Self::CurrencyEditor => "currency_editor",
            Self::TownEditor => "town_editor",
            Self::Restore => "restore",
            Self::PreRestore => "pre_restore",
            Self::AccountMerge => "account_merge",
            Self::Backup => "backup",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "game" => Some(Self::Game),
            "import" => Some(Self::Import),
            "currency_editor" => Some(Self::CurrencyEditor),
            "town_editor" => Some(Self::TownEditor),
            "restore" => Some(Self::Restore),
            "pre_restore" => Some(Self::PreRestore),
            "account_merge" => Some(Self::AccountMerge),
            "backup" => Some(Self::Backup),
            _ => None,
        }
    }
}

/// Stropy historie z konfigurace (`town_history_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TownHistoryLimits {
    /// Kolik nejnovějších verzí držet; 0 = bez stropu počtu.
    pub keep: u32,
    /// Stáří verzí ve dnech; 0 = podle stáří nemazat.
    pub max_age_days: u32,
    /// Minimální rozestup snímků z herního uložení
    /// v sekundách; 0 = snímkuj každé uložení.
    pub min_interval_secs: u64,
}

/// Jedna verze města v přehledu (bez obsahu města).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TownVersion {
    /// Stabilní ID verze (název souboru bez přípony,
    /// u `.bak` kopií `bak-<čas>[-<suffix>]`).
    pub id: String,
    /// Čas vzniku verze (unix ms).
    pub created_at_ms: i64,
    pub size_bytes: u64,
    pub source: TownVersionSource,
    /// `true` pro starou `.bak` kopii mimo historii.
    pub legacy_backup: bool,
    /// Cesta k souboru verze (neposílá se do API).
    pub path: PathBuf,
    /// Otisk obsahu z názvu souboru; u `.bak` kopií chybí.
    hash: Option<String>,
}

impl TownVersion {
    /// Shoduje se verze s daným současným městem?
    /// Porovnává velikost a otisk z názvu; `.bak` kopie
    /// otisk nemají, takže se jako současné neoznačí.
    pub fn is_current(&self, current_size: u64, current_hash: &str) -> bool {
        self.size_bytes == current_size && self.hash.as_deref() == Some(current_hash)
    }
}

/// Otisk obsahu města (FNV-1a 64, hex). Slouží jen
/// k deduplikaci verzí a označení současné verze.
pub fn town_hash(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Adresář historie vedle města: `<město>.history/`.
pub fn history_dir(town_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.history", town_path.display()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Rozparsuje název souboru verze
/// `v-<čas ms>-<otisk>-<zdroj>.land`.
fn parse_version_name(file_name: &str) -> Option<(i64, String, TownVersionSource)> {
    let stem = file_name.strip_suffix(".land")?.strip_prefix("v-")?;
    let mut parts = stem.splitn(3, '-');
    let created_at_ms = parts.next()?.parse::<i64>().ok()?;
    let hash = parts.next()?;
    if hash.len() != 16 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    // Zdroj může sám obsahovat podtržítka, ne pomlčky.
    let source = TownVersionSource::parse(parts.next()?)?;
    if source == TownVersionSource::Backup {
        return None;
    }
    Some((created_at_ms, hash.to_owned(), source))
}

fn list_history_files(town_path: &Path) -> Vec<TownVersion> {
    let dir = history_dir(town_path);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut versions: Vec<TownVersion> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (created_at_ms, hash, source) = parse_version_name(&name)?;
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some(TownVersion {
                id: name.strip_suffix(".land").unwrap_or(&name).to_owned(),
                created_at_ms,
                size_bytes: metadata.len(),
                source,
                legacy_backup: false,
                path: entry.path(),
                hash: Some(hash),
            })
        })
        .collect();
    sort_versions(&mut versions);
    versions
}

/// Staré `.bak-<čas>[-<suffix>]` kopie jako verze.
fn list_legacy_backups(town_path: &Path) -> Vec<TownVersion> {
    let Some(parent) = town_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Vec::new();
    };
    let Some(town_name) = town_path.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut versions: Vec<TownVersion> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let rest = name.strip_prefix(town_name)?.strip_prefix(".bak-")?;
            let (stamp, suffix) = match rest.split_once('-') {
                Some((stamp, suffix)) => (stamp.parse::<i64>().ok()?, suffix.parse::<u64>().ok()?),
                None => (rest.parse::<i64>().ok()?, 0),
            };
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some(TownVersion {
                id: if suffix > 0 {
                    format!("bak-{stamp}-{suffix}")
                } else {
                    format!("bak-{stamp}")
                },
                created_at_ms: stamp.saturating_mul(1000),
                size_bytes: metadata.len(),
                source: TownVersionSource::Backup,
                legacy_backup: true,
                path: entry.path(),
                hash: None,
            })
        })
        .collect();
    sort_versions(&mut versions);
    versions
}

fn sort_versions(versions: &mut [TownVersion]) {
    // Nejnovější první; při stejném čase rozhoduje ID,
    // aby pořadí bylo stabilní.
    versions.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
}

/// Přehled verzí města, nejnovější první: historie
/// i staré `.bak` kopie. Cizí soubory se ignorují.
pub fn list_versions(town_path: &Path) -> Vec<TownVersion> {
    let mut versions = list_history_files(town_path);
    versions.extend(list_legacy_backups(town_path));
    sort_versions(&mut versions);
    versions
}

/// Uloží snímek právě uloženého města jako novou verzi
/// a uklidí starší podle stropů. Vrací vytvořenou verzi,
/// nebo `None`, když se snímek přeskočil (prázdné/velké
/// město, shoda s nejnovější verzí, herní uložení uvnitř
/// minimálního rozestupu). Chyba zápisu se vrací volajícímu;
/// ten ji jen zaloguje, uložení města už proběhlo.
pub fn record_version(
    town_path: &Path,
    bytes: &[u8],
    source: TownVersionSource,
    limits: TownHistoryLimits,
) -> std::io::Result<Option<TownVersion>> {
    record_version_at(town_path, bytes, source, limits, now_ms())
}

fn record_version_at(
    town_path: &Path,
    bytes: &[u8],
    source: TownVersionSource,
    limits: TownHistoryLimits,
    created_at_ms: i64,
) -> std::io::Result<Option<TownVersion>> {
    if bytes.is_empty() || bytes.len() > MAX_TOWN_BYTES {
        return Ok(None);
    }
    let hash = town_hash(bytes);
    let existing = list_history_files(town_path);
    if let Some(newest) = existing.first() {
        // Shodný obsah s nejnovější verzí znovu neukládej.
        if newest.is_current(bytes.len() as u64, &hash) {
            return Ok(None);
        }
        // Herní klient ukládá často; snímky z hry drž
        // s minimálním rozestupem, jinak by historie
        // obsahovala jen poslední minuty hraní.
        if source == TownVersionSource::Game
            && limits.min_interval_secs > 0
            && created_at_ms.saturating_sub(newest.created_at_ms)
                < (limits.min_interval_secs as i64).saturating_mul(1000)
        {
            return Ok(None);
        }
    }
    // Čas verze drž striktně rostoucí, aby pořadí verzí
    // vzniklých ve stejné milisekundě (pre_restore +
    // restore) odpovídalo pořadí vzniku.
    let created_at_ms = match existing.first() {
        Some(newest) => created_at_ms.max(newest.created_at_ms.saturating_add(1)),
        None => created_at_ms,
    };
    let dir = history_dir(town_path);
    std::fs::create_dir_all(&dir)?;
    let id = format!("v-{created_at_ms}-{hash}-{}", source.as_str());
    let path = dir.join(format!("{id}.land"));
    if path.exists() {
        return Ok(None);
    }
    crate::town_store::atomic_write(&path, bytes).map_err(|err| match err {
        TownSaveError::Io(io) => io,
        other => std::io::Error::other(other.to_string()),
    })?;
    let version = TownVersion {
        id,
        created_at_ms,
        size_bytes: bytes.len() as u64,
        source,
        legacy_backup: false,
        path,
        hash: Some(hash),
    };
    prune_versions_at(town_path, limits.keep, limits.max_age_days, created_at_ms);
    metrics::counter!(
        "town_history_recorded_total",
        "source" => source.as_str()
    )
    .increment(1);
    Ok(Some(version))
}

/// Best-effort snímek po uložení města: chyba se jen
/// zaloguje (bez obsahu města) a uložení nikdy neshodí.
pub fn record_version_best_effort(
    town_path: &Path,
    bytes: &[u8],
    source: TownVersionSource,
    limits: Option<TownHistoryLimits>,
) {
    let Some(limits) = limits else {
        return;
    };
    if let Err(err) = record_version(town_path, bytes, source, limits) {
        tracing::warn!(
            %err,
            source = source.as_str(),
            size = bytes.len(),
            "uložení verze města do historie selhalo"
        );
    }
}

/// Uklidí verze historie podle počtu a stáří. `keep == 0`
/// vypne strop počtu, `max_age_days == 0` stáří;
/// nejnovější verze i současné město zůstávají vždy.
/// `.bak` kopie uklízí [`crate::town_backup`] zvlášť.
pub fn prune_versions(town_path: &Path, keep: u32, max_age_days: u32) -> PruneReport {
    prune_versions_at(town_path, keep, max_age_days, now_ms())
}

fn prune_versions_at(
    town_path: &Path,
    keep: u32,
    max_age_days: u32,
    now_ms_value: i64,
) -> PruneReport {
    let versions = list_history_files(town_path);
    let max_age_ms = (max_age_days > 0).then(|| i64::from(max_age_days).saturating_mul(86_400_000));
    let mut report = PruneReport::default();
    // Chráněné verze (dávka 6) úklid nikdy nemaže
    // a nepočítají se do stropu počtu.
    let mut unprotected_index = 0usize;
    for (index, version) in versions.iter().enumerate() {
        let newest = index == 0;
        let protected = crate::town_safety::is_protected(&version.path);
        let over_count = keep > 0 && unprotected_index >= keep as usize;
        if !protected {
            unprotected_index += 1;
        }
        let too_old = max_age_ms
            .is_some_and(|max_age| now_ms_value.saturating_sub(version.created_at_ms) > max_age);
        if !newest && !protected && (over_count || too_old) {
            match std::fs::remove_file(&version.path) {
                Ok(()) => {
                    std::fs::remove_file(crate::town_safety::protected_marker_path(&version.path))
                        .ok();
                    report.removed += 1;
                }
                Err(err) => {
                    tracing::warn!(%err, version = %version.id, "úklid verze města selhal");
                    report.kept += 1;
                    report.kept_bytes += version.size_bytes;
                }
            }
        } else {
            report.kept += 1;
            report.kept_bytes += version.size_bytes;
        }
    }
    if report.removed > 0 {
        tracing::info!(
            removed = report.removed,
            kept = report.kept,
            "uklizeny staré verze města z historie"
        );
        metrics::counter!("town_history_pruned_total").increment(report.removed as u64);
    }
    report
}

/// Uklidí historii všech měst v datovém adresáři
/// (`data/<mayhemId>/*.land.history`). Volá se při startu
/// na pozadí stejně jako úklid `.bak` kopií.
pub fn prune_all_versions(data_dir: &Path, keep: u32, max_age_days: u32) -> PruneReport {
    let mut total = PruneReport::default();
    let Ok(players) = std::fs::read_dir(data_dir) else {
        return total;
    };
    for player in players.flatten() {
        if !player.path().is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(player.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".land") && entry.path().is_file() {
                let report = prune_versions(&entry.path(), keep, max_age_days);
                total.removed += report.removed;
                total.kept += report.kept;
                total.kept_bytes += report.kept_bytes;
            }
        }
    }
    total
}

/// Proč obnova verze selhala.
#[derive(Debug)]
pub enum RestoreError {
    /// Verze s daným ID u tohoto města neexistuje
    /// (včetně cizího ID a pokusu o path traversal –
    /// cesta se nikdy neskládá z vstupu, jen se hledá
    /// mezi skutečnými verzemi města).
    NotFound,
    /// Verze je prázdná, moc velká nebo nejde dekódovat
    /// jako `LandMessage`; současné město zůstalo beze změny.
    Invalid(String),
    /// Chyba čtení/zápisu na disk.
    Io(std::io::Error),
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RestoreError::NotFound => write!(f, "verze města neexistuje"),
            RestoreError::Invalid(err) => write!(f, "verze města je neplatná: {err}"),
            RestoreError::Io(err) => write!(f, "obnova města selhala: {err}"),
        }
    }
}

impl std::error::Error for RestoreError {}

/// Výsledek úspěšné obnove verze.
#[derive(Debug)]
pub struct RestoreOutcome {
    /// Obnovená verze.
    pub version: TownVersion,
    /// Obnovené bajty města (pro write-through cache).
    pub bytes: Vec<u8>,
    /// ID verze se současným městem uloženým před obnovou
    /// (`pre_restore`), pokud vznikla; `None`, když bylo
    /// současné město prázdné/chybělo nebo už bylo
    /// nejnovější verzí.
    pub pre_restore_version_id: Option<String>,
}

/// Obnoví verzi `version_id` jako současné město:
/// verzi ověří, současné město uloží jako `pre_restore`
/// verzi a obnovené město zapíše atomicky přes
/// town_store. Při jakémkoli selhání zůstává současné
/// město beze změny. `limits: None` = historie vypnutá
/// (nové verze se netvoří, obnova existujících dál jde).
/// Najde a ověří verzi města bez zápisu: ID se hledá jen
/// mezi skutečnými verzemi tohoto města a obsah musí jít
/// dekódovat jako `LandMessage`. Dashboard ji volá před
/// zálohou současného města, aby neplatný pokus o obnovu
/// nevytvářel zálohy a nevytlačoval starší `.bak` kopie.
pub fn read_version(
    town_path: &Path,
    version_id: &str,
) -> Result<(TownVersion, Vec<u8>), RestoreError> {
    let version = list_versions(town_path)
        .into_iter()
        .find(|version| version.id == version_id)
        .ok_or(RestoreError::NotFound)?;
    if version.size_bytes == 0 || version.size_bytes > MAX_TOWN_BYTES as u64 {
        return Err(RestoreError::Invalid(format!(
            "velikost {} B mimo povolený rozsah",
            version.size_bytes
        )));
    }
    let bytes = std::fs::read(&version.path).map_err(RestoreError::Io)?;
    crate::town_store::validate_town(&bytes)
        .map_err(|err| RestoreError::Invalid(err.to_string()))?;
    Ok((version, bytes))
}

pub fn restore_version(
    town_path: &Path,
    version_id: &str,
    limits: Option<TownHistoryLimits>,
) -> Result<RestoreOutcome, RestoreError> {
    // Validace dřív, než se cokoli přepíše.
    let (version, bytes) = read_version(town_path, version_id)?;

    // Záloha současného města jako verze před obnovou.
    // I poškozené současné město se uloží raw (obnovit
    // zpět pak nepůjde kvůli validaci, ale data se
    // neztratí); prázdné/chybějící se nesnímkuje.
    let mut pre_restore_version_id = None;
    if let Some(limits) = limits
        && let Ok(current) = std::fs::read(town_path)
        && !current.is_empty()
        && current.len() <= MAX_TOWN_BYTES
    {
        match record_version(town_path, &current, TownVersionSource::PreRestore, limits) {
            Ok(Some(saved)) => pre_restore_version_id = Some(saved.id),
            Ok(None) => {}
            Err(err) => return Err(RestoreError::Io(err)),
        }
    }

    crate::town_store::save_town(town_path, &bytes).map_err(|err| match err {
        TownSaveError::Io(io) => RestoreError::Io(io),
        other => RestoreError::Invalid(other.to_string()),
    })?;

    // Obnovený stav jako nejnovější verze (zdroj restore),
    // ať přehled ukazuje, co je právě současné město.
    if let Some(limits) = limits {
        record_version_best_effort(town_path, &bytes, TownVersionSource::Restore, Some(limits));
    }
    metrics::counter!(
        "town_history_restored_total",
        "source" => version.source.as_str()
    )
    .increment(1);
    Ok(RestoreOutcome {
        version,
        bytes,
        pre_restore_version_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    fn fixture_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-town-history-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn town_bytes(level: u32) -> Vec<u8> {
        crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    fn limits(keep: u32, max_age_days: u32, min_interval_secs: u64) -> TownHistoryLimits {
        TownHistoryLimits {
            keep,
            max_age_days,
            min_interval_secs,
        }
    }

    #[test]
    fn record_list_sources_sizes_and_current() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        let v1 = town_bytes(1);
        let v2 = town_bytes(2);
        std::fs::write(&town, &v2).unwrap();
        record_version_at(
            &town,
            &v1,
            TownVersionSource::Game,
            limits(20, 30, 0),
            1_000_000,
        )
        .unwrap()
        .expect("první verze");
        record_version_at(
            &town,
            &v2,
            TownVersionSource::TownEditor,
            limits(20, 30, 0),
            2_000_000,
        )
        .unwrap()
        .expect("druhá verze");
        // Shodný obsah s nejnovější verzí se znovu neuloží.
        assert!(
            record_version_at(
                &town,
                &v2,
                TownVersionSource::Game,
                limits(20, 30, 0),
                3_000_000
            )
            .unwrap()
            .is_none()
        );
        let versions = list_versions(&town);
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].source, TownVersionSource::TownEditor);
        assert_eq!(versions[0].created_at_ms, 2_000_000);
        assert_eq!(versions[0].size_bytes, v2.len() as u64);
        assert!(versions[0].is_current(v2.len() as u64, &town_hash(&v2)));
        assert!(!versions[1].is_current(v2.len() as u64, &town_hash(&v2)));
        assert_eq!(versions[1].source, TownVersionSource::Game);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn game_snapshots_respect_min_interval() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        std::fs::write(&town, town_bytes(3)).unwrap();
        let lim = limits(20, 30, 600);
        assert!(
            record_version_at(&town, &town_bytes(1), TownVersionSource::Game, lim, 0)
                .unwrap()
                .is_some()
        );
        // Další herní uložení uvnitř 10 minut se přeskočí,
        // editor se snímkuje vždy.
        assert!(
            record_version_at(&town, &town_bytes(2), TownVersionSource::Game, lim, 60_000)
                .unwrap()
                .is_none()
        );
        assert!(
            record_version_at(
                &town,
                &town_bytes(2),
                TownVersionSource::CurrencyEditor,
                lim,
                61_000
            )
            .unwrap()
            .is_some()
        );
        // Po uplynutí rozestupu herní snímek zase vznikne.
        assert!(
            record_version_at(&town, &town_bytes(3), TownVersionSource::Game, lim, 700_000)
                .unwrap()
                .is_some()
        );
        assert_eq!(list_versions(&town).len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn prune_by_count_and_age_keeps_newest_and_town() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        let current = town_bytes(99);
        std::fs::write(&town, &current).unwrap();
        for level in 1..=5u32 {
            record_version_at(
                &town,
                &town_bytes(level),
                TownVersionSource::Game,
                limits(0, 0, 0),
                i64::from(level) * 1000,
            )
            .unwrap()
            .expect("verze");
        }
        let report = prune_versions_at(&town, 2, 0, 10_000);
        assert_eq!(report.removed, 3);
        assert_eq!(report.kept, 2);
        assert_eq!(
            std::fs::read(&town).unwrap(),
            current,
            "současné město zůstává"
        );
        // Stáří: „teď“ je 60 dní po poslední verzi, strop
        // 30 dní smaže vše kromě nejnovější.
        let later = 5000 + 60 * 86_400_000;
        let report = prune_versions_at(&town, 0, 30, later);
        assert_eq!(report.kept, 1);
        assert_eq!(list_versions(&town).len(), 1);
        assert_eq!(std::fs::read(&town).unwrap(), current);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn record_prunes_to_keep_limit() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        std::fs::write(&town, town_bytes(9)).unwrap();
        for level in 1..=6u32 {
            record_version_at(
                &town,
                &town_bytes(level),
                TownVersionSource::Import,
                limits(3, 0, 0),
                i64::from(level) * 1000,
            )
            .unwrap();
        }
        let versions = list_versions(&town);
        assert_eq!(versions.len(), 3);
        assert_eq!(versions[0].created_at_ms, 6000, "nejnovější zůstává");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restore_backs_up_current_and_can_undo() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        let old = town_bytes(1);
        let current = town_bytes(2);
        std::fs::write(&town, &current).unwrap();
        let saved = record_version_at(
            &town,
            &old,
            TownVersionSource::Game,
            limits(20, 30, 0),
            1_000,
        )
        .unwrap()
        .expect("stará verze");
        let outcome = restore_version(&town, &saved.id, Some(limits(20, 30, 0))).unwrap();
        assert_eq!(std::fs::read(&town).unwrap(), old);
        assert_eq!(outcome.bytes, old);
        let pre_id = outcome
            .pre_restore_version_id
            .expect("záloha současného města před obnovou");
        let versions = list_versions(&town);
        let pre = versions.iter().find(|v| v.id == pre_id).unwrap();
        assert_eq!(pre.source, TownVersionSource::PreRestore);
        assert_eq!(std::fs::read(&pre.path).unwrap(), current);
        // Nejnovější verze je obnovený stav.
        assert_eq!(versions[0].source, TownVersionSource::Restore);
        assert!(versions[0].is_current(old.len() as u64, &town_hash(&old)));
        // Obnovu jde vrátit zpět přes pre_restore verzi.
        restore_version(&town, &pre_id, Some(limits(20, 30, 0))).unwrap();
        assert_eq!(std::fs::read(&town).unwrap(), current);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn restore_legacy_backup_and_rejects_foreign_and_corrupt() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        let other = dir.join("222.land");
        let current = town_bytes(5);
        std::fs::write(&town, &current).unwrap();
        std::fs::write(&other, town_bytes(6)).unwrap();
        // Legacy .bak kopie se ukáže jako verze backup.
        let bak_bytes = town_bytes(4);
        std::fs::write(dir.join("111.land.bak-1700000000"), &bak_bytes).unwrap();
        std::fs::write(dir.join("111.land.bak-abc"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let versions = list_versions(&town);
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].id, "bak-1700000000");
        assert_eq!(versions[0].source, TownVersionSource::Backup);
        assert!(versions[0].legacy_backup);
        restore_version(&town, "bak-1700000000", Some(limits(20, 30, 0))).unwrap();
        assert_eq!(std::fs::read(&town).unwrap(), bak_bytes);

        // Cizí ID (verze jiného města) ani traversal neprojde.
        let foreign = record_version_at(
            &other,
            &town_bytes(7),
            TownVersionSource::Game,
            limits(20, 30, 0),
            5_000,
        )
        .unwrap()
        .expect("verze cizího města");
        assert!(matches!(
            restore_version(&town, &foreign.id, Some(limits(20, 30, 0))),
            Err(RestoreError::NotFound)
        ));
        assert!(matches!(
            restore_version(&town, "../../222.land", Some(limits(20, 30, 0))),
            Err(RestoreError::NotFound)
        ));
        assert_eq!(std::fs::read(&town).unwrap(), bak_bytes);

        // Poškozená verze se odmítne, současné město zůstane.
        let corrupt_dir = history_dir(&town);
        std::fs::create_dir_all(&corrupt_dir).unwrap();
        let corrupt_id = format!("v-9000-{}-game", town_hash(b"corrupt"));
        std::fs::write(
            corrupt_dir.join(format!("{corrupt_id}.land")),
            [0x3a, 0xff, 0xff, 0x03, 0x01],
        )
        .unwrap();
        assert!(matches!(
            restore_version(&town, &corrupt_id, Some(limits(20, 30, 0))),
            Err(RestoreError::Invalid(_))
        ));
        assert_eq!(std::fs::read(&town).unwrap(), bak_bytes);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_and_oversized_not_recorded() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        std::fs::write(&town, town_bytes(1)).unwrap();
        assert!(
            record_version(&town, &[], TownVersionSource::Game, limits(20, 30, 0))
                .unwrap()
                .is_none()
        );
        let big = vec![0u8; MAX_TOWN_BYTES + 1];
        assert!(
            record_version(&town, &big, TownVersionSource::Game, limits(20, 30, 0))
                .unwrap()
                .is_none()
        );
        assert!(list_versions(&town).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn prune_never_deletes_protected_version() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        std::fs::write(&town, town_bytes(9)).unwrap();
        let mut oldest = None;
        for level in 1..=4u32 {
            let version = record_version_at(
                &town,
                &town_bytes(level),
                TownVersionSource::Game,
                limits(0, 0, 0),
                i64::from(level) * 1000,
            )
            .unwrap()
            .expect("verze");
            if level == 1 {
                oldest = Some(version);
            }
        }
        let oldest = oldest.unwrap();
        crate::town_safety::set_protected(&oldest.path, true, "admin@example.com").unwrap();
        // Strop 1 + stáří: zůstane nejnovější a chráněná.
        let report = prune_versions_at(&town, 1, 1, 4000 + 365 * 86_400_000);
        assert_eq!(report.removed, 2);
        let remaining: Vec<String> = list_versions(&town).into_iter().map(|v| v.id).collect();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.contains(&oldest.id));
        std::fs::remove_dir_all(&dir).ok();
    }
}
