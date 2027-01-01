//! Karanténa měst, pending upload fronta a chráněné verze
//! města (dávka 6).
//!
//! Návrh vychází z užitečných nálezů z jiného provozu
//! (`.unparseable`/`.conflict` města, pending towns fronta,
//! chráněné zálohy), ale kód ani assety se nekopírují –
//! formát je vlastní a navazuje na existující
//! [`crate::town_store`], [`crate::town_history`]
//! a [`crate::town_backup`]:
//!
//! - **Karanténa**: poškozené (`unparseable`) nebo
//!   konfliktní (`conflict`) město se nikdy tiše nepřepíše
//!   ani nesmaže. Před přepsáním poškozeného současného
//!   města (a při konfliktním herním uložení) se raw bajty
//!   zkopírují do `<město>.quarantine/` vedle města
//!   s metadaty (důvod, čas, velikost, SHA-256 původního
//!   obsahu, zdroj). Obnovení (jen platné město přes
//!   town_store validaci) a smazání řeší dashboard jen
//!   pro plného admina s auditem; úklid karanténu nikdy
//!   nemaže.
//! - **Pending fronta**: veřejné nahrání města (podle
//!   konfigurace) a herní uložení při konfliktu (podle
//!   konfigurace) může místo okamžitého přepsání jít do
//!   `data/.pending-towns/` ke schválení. Položka nese
//!   hráče, zdroj, čas, expiraci, velikost, SHA-256
//!   a otisk současného města při zařazení (`base_hash`),
//!   aby dashboard poznal, že se město mezitím změnilo.
//!   Fronta má stropy počtu na hráče, celkového počtu
//!   a celkových bajtů; expirované položky se uklízejí
//!   při zařazení i výpisu. Schválení validuje přes
//!   town_store a před zápisem zálohuje současné město
//!   (řeší volající v dashboard API).
//! - **Chráněné verze města**: verze historie i `.bak`
//!   kopie jde označit marker souborem `<soubor>.protected`;
//!   rotace/úklid historii ani `.bak` kopií chráněnou
//!   verzi nikdy nesmaže. Chráněné celé zálohy řeší
//!   [`crate::backup`] přes `protected` v metadatech.
//!
//! Obsah města se nikdy neloguje, jen ID, důvod, čas,
//! velikost a otisk.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(test)]
use crate::town_store::MAX_TOWN_BYTES;
use crate::town_store::TownSaveError;

/// SHA-256 otisk bajtů města (hex). Na rozdíl od FNV otisku
/// historie jde o plný hash pro karanténu a pending frontu,
/// aby šlo původní obsah jednoznačně ověřit.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn io_other(err: TownSaveError) -> std::io::Error {
    match err {
        TownSaveError::Io(io) => io,
        other => std::io::Error::other(other.to_string()),
    }
}

// --- Karanténa ---

/// Proč město skončilo v karanténě.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuarantineReason {
    /// Současné město nejde dekódovat jako `LandMessage`
    /// (nebo je nad limitem velikosti) a chystá se jeho
    /// přepsání platným městem.
    Unparseable,
    /// Konfliktní uložení (session konflikt / nesouhlasící
    /// WholeLandToken) – příchozí město se nepřepsalo přes
    /// současné, ale uložilo stranou.
    Conflict,
}

impl QuarantineReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unparseable => "unparseable",
            Self::Conflict => "conflict",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "unparseable" => Some(Self::Unparseable),
            "conflict" => Some(Self::Conflict),
            _ => None,
        }
    }
}

/// Metadata jedné karanténní položky (soubor `<id>.json`
/// vedle `<id>.land` v `<město>.quarantine/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineEntry {
    pub id: String,
    pub reason: QuarantineReason,
    pub created_at_ms: i64,
    pub size_bytes: u64,
    /// SHA-256 původních bajtů v karanténě.
    pub sha256: String,
    /// Odkud položka vznikla (`game_save`, `import`,
    /// `public_upload`, `restore`, …).
    pub source: String,
    /// Krátký detail bez obsahu města (chyba validace apod.).
    #[serde(default)]
    pub detail: String,
    /// Cesta k `.land` souboru (neposílá se do API).
    #[serde(skip)]
    pub path: PathBuf,
}

/// Adresář karantény vedle města: `<město>.quarantine/`.
pub fn quarantine_dir(town_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.quarantine", town_path.display()))
}

/// Uloží raw bajty do karantény města s důvodem a zdrojem.
/// Stejný obsah se stejným důvodem se znovu neukládá
/// (deduplikace podle SHA-256), vrací se existující
/// položka. Zápis je atomický přes town_store; metadata
/// se píšou až po městě, takže přerušený zápis nechá
/// nejvýš osiřelý `.land` bez metadat, který výpis ignoruje
/// a nic nepřepíše.
pub fn quarantine_bytes(
    town_path: &Path,
    bytes: &[u8],
    reason: QuarantineReason,
    source: &str,
    detail: &str,
) -> std::io::Result<QuarantineEntry> {
    quarantine_bytes_at(town_path, bytes, reason, source, detail, now_ms())
}

fn quarantine_bytes_at(
    town_path: &Path,
    bytes: &[u8],
    reason: QuarantineReason,
    source: &str,
    detail: &str,
    created_at_ms: i64,
) -> std::io::Result<QuarantineEntry> {
    let sha256 = sha256_hex(bytes);
    if let Some(existing) = list_quarantine(town_path)
        .into_iter()
        .find(|entry| entry.sha256 == sha256 && entry.reason == reason)
    {
        return Ok(existing);
    }
    let dir = quarantine_dir(town_path);
    std::fs::create_dir_all(&dir)?;
    // ID nese čas, začátek hashe a důvod; unikátnost při
    // kolizi (stejná ms, jiný obsah se stejným prefixem)
    // řeší přípona.
    let base_id = format!("q-{created_at_ms}-{}-{}", &sha256[..16], reason.as_str());
    let mut id = base_id.clone();
    let mut suffix = 1;
    while dir.join(format!("{id}.land")).exists() || dir.join(format!("{id}.json")).exists() {
        id = format!("{base_id}-{suffix}");
        suffix += 1;
    }
    let path = dir.join(format!("{id}.land"));
    crate::town_store::atomic_write(&path, bytes).map_err(io_other)?;
    let entry = QuarantineEntry {
        id: id.clone(),
        reason,
        created_at_ms,
        size_bytes: bytes.len() as u64,
        sha256,
        source: source.to_owned(),
        detail: detail.chars().take(300).collect(),
        path,
    };
    let metadata = serde_json::to_string_pretty(&entry)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    crate::town_store::atomic_write(&dir.join(format!("{id}.json")), metadata.as_bytes())
        .map_err(io_other)?;
    metrics::counter!(
        "town_quarantined_total",
        "reason" => reason.as_str(),
        "source" => source.to_owned()
    )
    .increment(1);
    tracing::warn!(
        quarantine_id = %entry.id,
        reason = reason.as_str(),
        source,
        size = entry.size_bytes,
        sha256 = %entry.sha256,
        "město uloženo do karantény"
    );
    Ok(entry)
}

/// Před přepsáním současného města: když je současné město
/// neprázdné a nejde dekódovat (nebo je nad limitem),
/// zkopíruje ho do karantény jako `unparseable` a vrátí
/// položku. Platné/prázdné/chybějící město karanténu
/// nepotřebuje (`None`). Chyba čtení/zápisu se vrací
/// volajícímu – ten přepsání nesmí provést tiše bez
/// karantény.
pub fn quarantine_unparseable_current(
    town_path: &Path,
    source: &str,
) -> std::io::Result<Option<QuarantineEntry>> {
    let bytes = match std::fs::read(town_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if bytes.is_empty() {
        return Ok(None);
    }
    match crate::town_store::validate_town(&bytes) {
        Ok(_) => Ok(None),
        Err(err) => quarantine_bytes(
            town_path,
            &bytes,
            QuarantineReason::Unparseable,
            source,
            &err.to_string(),
        )
        .map(Some),
    }
}

/// Přehled karantény jednoho města, nejnovější první.
/// Poškozená/cizí metadata se ignorují, nic se nemaže.
pub fn list_quarantine(town_path: &Path) -> Vec<QuarantineEntry> {
    let dir = quarantine_dir(town_path);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items: Vec<QuarantineEntry> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json")?;
            if !id.starts_with("q-") {
                return None;
            }
            let text = std::fs::read_to_string(entry.path()).ok()?;
            let mut parsed: QuarantineEntry = serde_json::from_str(&text).ok()?;
            if parsed.id != id {
                return None;
            }
            parsed.path = dir.join(format!("{id}.land"));
            if !parsed.path.is_file() {
                return None;
            }
            Some(parsed)
        })
        .collect();
    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    items
}

/// Karanténa všech měst v datovém adresáři
/// (`data/<mayhemId>/*.land.quarantine`) pro dashboard
/// přehled. Vrací (mayhemId z názvu adresáře, položka).
pub fn list_all_quarantine(data_dir: &Path) -> Vec<(String, QuarantineEntry)> {
    let mut all = Vec::new();
    let Ok(players) = std::fs::read_dir(data_dir) else {
        return all;
    };
    for player in players.flatten() {
        if !player.path().is_dir() {
            continue;
        }
        let folder = player.file_name().to_string_lossy().into_owned();
        let Some(mayhem_id) =
            crate::mayhem_id::mayhem_id_from_folder_name(&folder).map(str::to_owned)
        else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(player.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(town_name) = name.strip_suffix(".quarantine")
                && town_name.ends_with(".land")
            {
                let town_path = player.path().join(town_name);
                for item in list_quarantine(&town_path) {
                    all.push((mayhem_id.clone(), item));
                }
            }
        }
    }
    all.sort_by(|a, b| {
        b.1.created_at_ms
            .cmp(&a.1.created_at_ms)
            .then_with(|| b.1.id.cmp(&a.1.id))
    });
    all
}

/// Najde karanténní položku města podle ID (ID se hledá
/// jen mezi skutečnými položkami, cesta se ze vstupu
/// neskládá) a přečte její bajty. Hash se ověří proti
/// metadatům, aby poškozená karanténa nešla obnovit jako
/// jiný obsah, než metadata tvrdí.
pub fn read_quarantine(
    town_path: &Path,
    id: &str,
) -> std::io::Result<Option<(QuarantineEntry, Vec<u8>)>> {
    let Some(entry) = list_quarantine(town_path)
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return Ok(None);
    };
    let bytes = std::fs::read(&entry.path)?;
    if sha256_hex(&bytes) != entry.sha256 {
        return Err(std::io::Error::other(
            "karanténní město nesouhlasí s uloženým hashem",
        ));
    }
    Ok(Some((entry, bytes)))
}

/// Smaže karanténní položku (město i metadata). Volá jen
/// dashboard pro plného admina s auditem; automatický
/// úklid karanténu nikdy nemaže.
pub fn delete_quarantine(town_path: &Path, id: &str) -> std::io::Result<Option<QuarantineEntry>> {
    let Some(entry) = list_quarantine(town_path)
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return Ok(None);
    };
    std::fs::remove_file(&entry.path)?;
    let metadata = quarantine_dir(town_path).join(format!("{}.json", entry.id));
    std::fs::remove_file(&metadata).ok();
    Ok(Some(entry))
}

// --- Pending upload fronta ---

/// Odkud pending položka vznikla.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingSource {
    /// Veřejné nahrání města na `/public` čekající na schválení.
    PublicUpload,
    /// Herní uložení při konfliktu (session konflikt /
    /// nesouhlasící WholeLandToken).
    GameConflict,
}

impl PendingSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PublicUpload => "public_upload",
            Self::GameConflict => "game_conflict",
        }
    }
}

/// Stropy pending fronty z konfigurace (`town_pending_*`).
/// Nula vypíná daný strop (jako u ostatních stropů),
/// výchozí hodnoty jsou konečné.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingLimits {
    pub max_per_player: u32,
    pub max_total: u32,
    pub max_total_bytes: u64,
    /// Expirace položky ve dnech; 0 = neexpiruje.
    pub ttl_days: u32,
}

/// Metadata jedné pending položky (`<id>.json` vedle
/// `<id>.land` v `data/.pending-towns/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingEntry {
    pub id: String,
    pub mayhem_id: String,
    pub source: PendingSource,
    pub created_at_ms: i64,
    /// Expirace (unix ms); `None` = neexpiruje.
    pub expires_at_ms: Option<i64>,
    pub size_bytes: u64,
    pub sha256: String,
    /// SHA-256 současného města při zařazení; `None`, když
    /// žádné neprázdné město neexistovalo. Dashboard podle
    /// něj pozná, že se město mezitím změnilo.
    #[serde(default)]
    pub base_hash: Option<String>,
    #[serde(skip)]
    pub path: PathBuf,
}

impl PendingEntry {
    pub fn is_expired(&self, now_ms_value: i64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires| now_ms_value >= expires)
    }
}

/// Proč zařazení do pending fronty selhalo.
#[derive(Debug)]
pub enum PendingError {
    /// Město je prázdné, moc velké nebo nejde dekódovat.
    Invalid(String),
    /// Fronta je plná (strop počtu/bajtů).
    QueueFull(String),
    Io(std::io::Error),
}

impl std::fmt::Display for PendingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PendingError::Invalid(err) => write!(f, "neplatné město: {err}"),
            PendingError::QueueFull(err) => write!(f, "pending fronta je plná: {err}"),
            PendingError::Io(err) => write!(f, "pending fronta selhala: {err}"),
        }
    }
}

impl std::error::Error for PendingError {}

impl From<std::io::Error> for PendingError {
    fn from(err: std::io::Error) -> Self {
        PendingError::Io(err)
    }
}

/// Adresář pending fronty v datovém adresáři. Tečka na
/// začátku ho drží mimo adresáře hráčů (výpisy hráčů
/// i karantény ho přeskakují).
pub fn pending_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(".pending-towns")
}

fn list_pending_raw(data_dir: &Path) -> Vec<PendingEntry> {
    let dir = pending_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items: Vec<PendingEntry> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json")?;
            if !id.starts_with("p-") {
                return None;
            }
            let text = std::fs::read_to_string(entry.path()).ok()?;
            let mut parsed: PendingEntry = serde_json::from_str(&text).ok()?;
            if parsed.id != id {
                return None;
            }
            parsed.path = dir.join(format!("{id}.land"));
            if !parsed.path.is_file() {
                return None;
            }
            Some(parsed)
        })
        .collect();
    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    items
}

/// Uklidí expirované pending položky. Vrací počet
/// smazaných. Expirace je vědomá politika fronty
/// (konfigurace), ne tiché mazání města – současné město
/// hráče se nikdy nemaže a schválené/zamítnuté položky
/// řeší admin s auditem.
pub fn prune_expired_pending(data_dir: &Path) -> usize {
    prune_expired_pending_at(data_dir, now_ms())
}

fn prune_expired_pending_at(data_dir: &Path, now_ms_value: i64) -> usize {
    let mut removed = 0;
    for entry in list_pending_raw(data_dir) {
        if entry.is_expired(now_ms_value) && delete_pending_files(&entry).is_ok() {
            removed += 1;
            tracing::info!(
                pending_id = %entry.id,
                mayhem_id = %entry.mayhem_id,
                source = entry.source.as_str(),
                "expirovaná pending položka města uklizena"
            );
        }
    }
    if removed > 0 {
        metrics::counter!("town_pending_expired_total").increment(removed as u64);
    }
    removed
}

fn delete_pending_files(entry: &PendingEntry) -> std::io::Result<()> {
    std::fs::remove_file(&entry.path)?;
    if let Some(dir) = entry.path.parent() {
        std::fs::remove_file(dir.join(format!("{}.json", entry.id))).ok();
    }
    Ok(())
}

/// Přehled pending fronty (nejnovější první); expirované
/// položky se před výpisem uklidí.
pub fn list_pending(data_dir: &Path) -> Vec<PendingEntry> {
    prune_expired_pending(data_dir);
    list_pending_raw(data_dir)
}

/// Zařadí platné město do pending fronty. Validuje přes
/// town_store (prázdné/velké/nedekódovatelné se odmítne),
/// uklidí expirované a vynutí stropy počtu na hráče,
/// celkového počtu a celkových bajtů. `base_hash` je
/// SHA-256 současného města volajícího (nebo `None`).
pub fn enqueue_pending(
    data_dir: &Path,
    mayhem_id: &str,
    bytes: &[u8],
    source: PendingSource,
    base_hash: Option<String>,
    limits: PendingLimits,
) -> Result<PendingEntry, PendingError> {
    enqueue_pending_at(
        data_dir,
        mayhem_id,
        bytes,
        source,
        base_hash,
        limits,
        now_ms(),
    )
}

fn enqueue_pending_at(
    data_dir: &Path,
    mayhem_id: &str,
    bytes: &[u8],
    source: PendingSource,
    base_hash: Option<String>,
    limits: PendingLimits,
    created_at_ms: i64,
) -> Result<PendingEntry, PendingError> {
    if bytes.is_empty() {
        return Err(PendingError::Invalid("prázdné město".to_owned()));
    }
    crate::town_store::validate_town(bytes)
        .map_err(|err| PendingError::Invalid(err.to_string()))?;
    prune_expired_pending_at(data_dir, created_at_ms);
    let existing = list_pending_raw(data_dir);
    let per_player = existing
        .iter()
        .filter(|entry| entry.mayhem_id == mayhem_id)
        .count();
    if limits.max_per_player > 0 && per_player >= limits.max_per_player as usize {
        return Err(PendingError::QueueFull(format!(
            "hráč už má {per_player} čekajících měst (strop {})",
            limits.max_per_player
        )));
    }
    if limits.max_total > 0 && existing.len() >= limits.max_total as usize {
        return Err(PendingError::QueueFull(format!(
            "fronta má {} položek (strop {})",
            existing.len(),
            limits.max_total
        )));
    }
    let total_bytes: u64 = existing.iter().map(|entry| entry.size_bytes).sum();
    if limits.max_total_bytes > 0
        && total_bytes.saturating_add(bytes.len() as u64) > limits.max_total_bytes
    {
        return Err(PendingError::QueueFull(format!(
            "fronta má {total_bytes} B (strop {} B)",
            limits.max_total_bytes
        )));
    }
    let dir = pending_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let sha256 = sha256_hex(bytes);
    let id = format!(
        "p-{created_at_ms}-{}",
        uuid::Uuid::new_v4().simple().to_string()[..12].to_owned()
    );
    let path = dir.join(format!("{id}.land"));
    crate::town_store::atomic_write(&path, bytes).map_err(io_other)?;
    let entry = PendingEntry {
        id: id.clone(),
        mayhem_id: mayhem_id.to_owned(),
        source,
        created_at_ms,
        expires_at_ms: (limits.ttl_days > 0).then(|| {
            created_at_ms.saturating_add(i64::from(limits.ttl_days).saturating_mul(86_400_000))
        }),
        size_bytes: bytes.len() as u64,
        sha256,
        base_hash,
        path,
    };
    let metadata = serde_json::to_string_pretty(&entry)
        .map_err(|err| PendingError::Io(std::io::Error::other(err.to_string())))?;
    crate::town_store::atomic_write(&dir.join(format!("{id}.json")), metadata.as_bytes())
        .map_err(io_other)?;
    metrics::counter!(
        "town_pending_enqueued_total",
        "source" => source.as_str()
    )
    .increment(1);
    tracing::info!(
        pending_id = %entry.id,
        mayhem_id,
        source = source.as_str(),
        size = entry.size_bytes,
        "město zařazeno do pending fronty"
    );
    Ok(entry)
}

/// Najde pending položku podle ID a přečte její bajty
/// (hash se ověří proti metadatům). Expirovaná položka
/// se uklidí a vrátí `None`.
pub fn read_pending(data_dir: &Path, id: &str) -> std::io::Result<Option<(PendingEntry, Vec<u8>)>> {
    prune_expired_pending(data_dir);
    let Some(entry) = list_pending_raw(data_dir)
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return Ok(None);
    };
    let bytes = std::fs::read(&entry.path)?;
    if sha256_hex(&bytes) != entry.sha256 {
        return Err(std::io::Error::other(
            "pending město nesouhlasí s uloženým hashem",
        ));
    }
    Ok(Some((entry, bytes)))
}

/// Smaže pending položku (zamítnutí / po schválení).
/// Volá dashboard s auditem.
pub fn delete_pending(data_dir: &Path, id: &str) -> std::io::Result<Option<PendingEntry>> {
    let Some(entry) = list_pending_raw(data_dir)
        .into_iter()
        .find(|entry| entry.id == id)
    else {
        return Ok(None);
    };
    delete_pending_files(&entry)?;
    Ok(Some(entry))
}

// --- Chráněné verze města ---

/// Marker chráněné verze/zálohy města: `<soubor>.protected`.
pub fn protected_marker_path(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.protected", path.display()))
}

/// Je verze/`.bak` kopie města chráněná proti úklidu?
pub fn is_protected(path: &Path) -> bool {
    protected_marker_path(path).is_file()
}

/// Označí verzi/`.bak` kopii jako chráněnou. Soubor musí
/// existovat; marker nese čas a aktéra pro přehled.
pub fn set_protected(path: &Path, protected: bool, actor: &str) -> std::io::Result<()> {
    let marker = protected_marker_path(path);
    if protected {
        if !path.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "verze města neexistuje",
            ));
        }
        let content = format!(
            "{{\"protected_at_ms\":{},\"actor\":{}}}\n",
            now_ms(),
            serde_json::to_string(actor).unwrap_or_else(|_| "\"\"".to_owned())
        );
        crate::town_store::atomic_write(&marker, content.as_bytes()).map_err(io_other)
    } else {
        match std::fs::remove_file(&marker) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
}

/// Kolik chráněných verzí/`.bak` kopií má město
/// (pro ochranu před smazáním celého adresáře hráče).
pub fn protected_town_versions(town_path: &Path) -> usize {
    crate::town_history::list_versions(town_path)
        .iter()
        .filter(|version| is_protected(&version.path))
        .count()
}

// Jen pro úplnost API: důvod karantény z řetězce
// (dashboard přijímá jen ID, důvod se z vstupu nečte).
#[allow(dead_code)]
fn _reason_parse(value: &str) -> Option<QuarantineReason> {
    QuarantineReason::parse(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    fn fixture_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-town-safety-{}", uuid::Uuid::new_v4()));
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

    fn limits() -> PendingLimits {
        PendingLimits {
            max_per_player: 2,
            max_total: 3,
            max_total_bytes: 1024 * 1024,
            ttl_days: 7,
        }
    }

    #[test]
    fn quarantine_unparseable_current_dedupes_and_keeps_town() {
        let dir = fixture_dir();
        let town = dir.join("111").join("111.land");
        std::fs::create_dir_all(town.parent().unwrap()).unwrap();
        // Platné město karanténu nepotřebuje.
        std::fs::write(&town, town_bytes(1)).unwrap();
        assert!(
            quarantine_unparseable_current(&town, "import")
                .unwrap()
                .is_none()
        );
        // Poškozené město se zkopíruje do karantény
        // s důvodem, časem a hashem; originál zůstává.
        let corrupt = vec![0x3a, 0xff, 0xff, 0x03, 0x01];
        std::fs::write(&town, &corrupt).unwrap();
        let entry = quarantine_unparseable_current(&town, "import")
            .unwrap()
            .expect("karanténní položka");
        assert_eq!(entry.reason, QuarantineReason::Unparseable);
        assert_eq!(entry.sha256, sha256_hex(&corrupt));
        assert_eq!(entry.size_bytes, corrupt.len() as u64);
        assert!(entry.created_at_ms > 0);
        assert_eq!(std::fs::read(&town).unwrap(), corrupt);
        assert_eq!(std::fs::read(&entry.path).unwrap(), corrupt);
        // Druhé volání stejný obsah znovu neukládá.
        let again = quarantine_unparseable_current(&town, "import")
            .unwrap()
            .expect("existující položka");
        assert_eq!(again.id, entry.id);
        assert_eq!(list_quarantine(&town).len(), 1);
        assert_eq!(list_all_quarantine(&dir).len(), 1);
        assert_eq!(list_all_quarantine(&dir)[0].0, "111");
        // Čtení ověří hash, cizí ID neprojde.
        let (read, bytes) = read_quarantine(&town, &entry.id).unwrap().unwrap();
        assert_eq!(read.id, entry.id);
        assert_eq!(bytes, corrupt);
        assert!(read_quarantine(&town, "../evil").unwrap().is_none());
        // Smazání odstraní město i metadata.
        assert!(delete_quarantine(&town, &entry.id).unwrap().is_some());
        assert!(list_quarantine(&town).is_empty());
        assert!(delete_quarantine(&town, &entry.id).unwrap().is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn quarantine_conflict_entry_metadata() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        std::fs::write(&town, town_bytes(1)).unwrap();
        let incoming = town_bytes(2);
        let entry = quarantine_bytes(
            &town,
            &incoming,
            QuarantineReason::Conflict,
            "game_save",
            "session_conflict",
        )
        .unwrap();
        assert_eq!(entry.reason.as_str(), "conflict");
        assert_eq!(entry.source, "game_save");
        assert_eq!(entry.detail, "session_conflict");
        // Současné město se nepřepsalo.
        assert_eq!(std::fs::read(&town).unwrap(), town_bytes(1));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pending_enqueue_limits_expiry_and_delete() {
        let dir = fixture_dir();
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        // Neplatné a prázdné město do fronty nejde.
        assert!(matches!(
            enqueue_pending(
                &data,
                "111",
                &[0x3a, 0xff],
                PendingSource::PublicUpload,
                None,
                limits()
            ),
            Err(PendingError::Invalid(_))
        ));
        assert!(matches!(
            enqueue_pending(
                &data,
                "111",
                &[],
                PendingSource::PublicUpload,
                None,
                limits()
            ),
            Err(PendingError::Invalid(_))
        ));
        let first = enqueue_pending_at(
            &data,
            "111",
            &town_bytes(1),
            PendingSource::PublicUpload,
            Some(sha256_hex(&town_bytes(0))),
            limits(),
            1_000_000,
        )
        .unwrap();
        assert_eq!(first.expires_at_ms, Some(1_000_000 + 7 * 86_400_000));
        assert_eq!(first.sha256, sha256_hex(&town_bytes(1)));
        enqueue_pending_at(
            &data,
            "111",
            &town_bytes(2),
            PendingSource::GameConflict,
            None,
            limits(),
            1_000_001,
        )
        .unwrap();
        // Strop na hráče (2) i celkový strop bajtů.
        assert!(matches!(
            enqueue_pending_at(
                &data,
                "111",
                &town_bytes(3),
                PendingSource::PublicUpload,
                None,
                limits(),
                1_000_002
            ),
            Err(PendingError::QueueFull(_))
        ));
        let tiny = PendingLimits {
            max_total_bytes: 1,
            ..limits()
        };
        assert!(matches!(
            enqueue_pending_at(
                &data,
                "222",
                &town_bytes(3),
                PendingSource::PublicUpload,
                None,
                tiny,
                1_000_003
            ),
            Err(PendingError::QueueFull(_))
        ));
        assert_eq!(list_pending_raw(&data).len(), 2);
        // Expirace: po 8 dnech se obě položky uklidí.
        let removed = prune_expired_pending_at(&data, 1_000_000 + 8 * 86_400_000);
        assert_eq!(removed, 2);
        assert!(list_pending_raw(&data).is_empty());
        // Čtení a smazání (zamítnutí).
        let entry = enqueue_pending(
            &data,
            "111",
            &town_bytes(5),
            PendingSource::PublicUpload,
            None,
            limits(),
        )
        .unwrap();
        let (read, bytes) = read_pending(&data, &entry.id).unwrap().unwrap();
        assert_eq!(read.id, entry.id);
        assert_eq!(bytes, town_bytes(5));
        assert!(delete_pending(&data, &entry.id).unwrap().is_some());
        assert!(read_pending(&data, &entry.id).unwrap().is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn protected_marker_roundtrip() {
        let dir = fixture_dir();
        let version = dir.join("v-1.land");
        std::fs::write(&version, town_bytes(1)).unwrap();
        assert!(!is_protected(&version));
        set_protected(&version, true, "admin@example.com").unwrap();
        assert!(is_protected(&version));
        set_protected(&version, false, "admin@example.com").unwrap();
        assert!(!is_protected(&version));
        // Chybějící soubor chránit nejde, zrušení ochrany
        // chybějícího markeru je idempotentní.
        assert!(set_protected(&dir.join("missing.land"), true, "a").is_err());
        set_protected(&version, false, "a").unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn oversized_town_quarantined_not_pending() {
        let dir = fixture_dir();
        let town = dir.join("111.land");
        let big = vec![0u8; MAX_TOWN_BYTES + 1];
        std::fs::write(&town, &big).unwrap();
        let entry = quarantine_unparseable_current(&town, "game_save")
            .unwrap()
            .expect("velké město do karantény");
        assert_eq!(entry.size_bytes, big.len() as u64);
        assert!(matches!(
            enqueue_pending(
                &dir,
                "111",
                &big,
                PendingSource::PublicUpload,
                None,
                limits()
            ),
            Err(PendingError::Invalid(_))
        ));
        std::fs::remove_dir_all(&dir).ok();
    }
}
