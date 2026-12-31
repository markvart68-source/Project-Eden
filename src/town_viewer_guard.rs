//! Pojistky town vieweru pro aktivně hraná města.
//!
//! Viewer je jen čtení, ale opakované prohlížení velkých měst
//! nesmí zpomalit herní API: rozložení města se cachuje podle
//! otisku bajtů města a verze katalogu/DLC indexu, generování
//! nového rozložení běží v `spawn_blocking` (handlery) a je
//! omezené semaforem, prohlížení má rate limit a seznam měst
//! přátel necachuje jen jména, ale i stav/úroveň podle
//! mtime+velikosti souboru města. Zdroje spritů (dodaný soubor
//! ano/ne) se krátce cachují, aby layout nestatoval stovky
//! souborů při každém požadavku; samotný sprite endpoint dál
//! ověřuje soubor autoritativně.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::rate_limit::SlidingWindowLimiter;
use crate::town_viewer::{SpriteCatalog, TownLayout};

/// Současně generovaná nová rozložení měst. Cache zásahy
/// permit nepotřebují; při vyčerpání se vrací 503 +
/// `Retry-After`, ne fronta bez konce.
pub const MAX_CONCURRENT_LAYOUTS: usize = 2;
/// Paměťový strop cache rozložení (odhadovaná velikost).
pub const LAYOUT_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Strop počtu cachovaných rozložení.
pub const LAYOUT_CACHE_MAX_ENTRIES: usize = 32;
/// Strop souhrnů měst pro výběr přátel.
pub const SUMMARY_CACHE_MAX_ENTRIES: usize = 512;
/// Strop cachovaných zdrojů spritů.
pub const SOURCE_CACHE_MAX_ENTRIES: usize = 4096;
/// Jak dlouho platí cachovaná existence dodaného sprite.
/// Sprite endpoint při obsluze dodaného souboru záznam
/// obnoví hned, takže běžná cesta (layout → sprity → layout)
/// změnu vidí okamžitě; externí přidání souboru se v layoutu
/// projeví nejpozději po tomto TTL.
pub const SOURCE_CACHE_TTL: Duration = Duration::from_secs(5);
/// Rate limit prohlížení měst hráčem (layout + seznam měst).
pub const USER_VIEW_LIMIT_PER_MINUTE: u32 = 60;
/// Rate limit admin vieweru na účet/klíč; vysoko, aby
/// nebránil správě, ale zastaví smyčku v prohlížeči.
pub const ADMIN_VIEW_LIMIT_PER_MINUTE: u32 = 180;
/// Okno rate limitů vieweru.
pub const VIEW_WINDOW: Duration = Duration::from_secs(60);

/// Klíč cache rozložení: město + otisk jeho bajtů + verze
/// katalogu a DLC indexu. Změna města, katalogu i indexu
/// tedy cache přirozeně mine; stará položka časem vypadne
/// LRU evikcí.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LayoutCacheKey {
    pub mayhem_id: String,
    pub town_hash: String,
    pub town_len: usize,
    pub catalog_version: String,
    pub dlc_version: String,
}

/// Cachované jádro rozložení (před anotací zdrojů spritů
/// a prezentačních polí) + čas snímku města.
#[derive(Debug, Clone)]
pub struct CachedLayout {
    pub layout: TownLayout,
    pub snapshot_at_ms: i64,
    pub snapshot_id: String,
    pub estimated_bytes: usize,
}

struct LayoutEntry {
    value: Arc<CachedLayout>,
    last_used: u64,
}

#[derive(Default)]
struct LayoutCache {
    entries: HashMap<LayoutCacheKey, LayoutEntry>,
    total_bytes: usize,
    sequence: u64,
}

impl LayoutCache {
    fn get(&mut self, key: &LayoutCacheKey) -> Option<Arc<CachedLayout>> {
        self.sequence += 1;
        let sequence = self.sequence;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = sequence;
        Some(Arc::clone(&entry.value))
    }

    fn put(&mut self, key: LayoutCacheKey, value: Arc<CachedLayout>) {
        if value.estimated_bytes > LAYOUT_CACHE_MAX_BYTES {
            return;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(old.value.estimated_bytes);
        }
        self.sequence += 1;
        let sequence = self.sequence;
        self.total_bytes = self.total_bytes.saturating_add(value.estimated_bytes);
        self.entries.insert(
            key,
            LayoutEntry {
                value,
                last_used: sequence,
            },
        );
        while self.total_bytes > LAYOUT_CACHE_MAX_BYTES
            || self.entries.len() > LAYOUT_CACHE_MAX_ENTRIES
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(entry.value.estimated_bytes);
            }
        }
        metrics::gauge!("town_viewer_layout_cache_entries").set(self.entries.len() as f64);
        metrics::gauge!("town_viewer_layout_cache_bytes").set(self.total_bytes as f64);
    }
}

/// Souhrn města pro výběr přátel (stav + úroveň), cachovaný
/// podle cesty, mtime a velikosti souboru.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TownSummary {
    pub status: &'static str,
    pub level: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SummaryKey {
    mayhem_id: String,
    path: PathBuf,
    modified_ms: Option<i64>,
    len: u64,
}

struct SummaryEntry {
    value: TownSummary,
    last_used: u64,
}

#[derive(Default)]
struct SummaryCache {
    entries: HashMap<SummaryKey, SummaryEntry>,
    sequence: u64,
}

struct SourceEntry {
    exists: bool,
    checked_at: Instant,
    last_used: u64,
}

#[derive(Default)]
struct SourceCache {
    entries: HashMap<PathBuf, SourceEntry>,
    sequence: u64,
}

/// Společné pojistky town vieweru v `AppState`.
pub struct TownViewerGuard {
    layout_cache: Mutex<LayoutCache>,
    summary_cache: Mutex<SummaryCache>,
    source_cache: Mutex<SourceCache>,
    stems_cache: Mutex<Option<(String, Arc<HashSet<String>>)>>,
    semaphore: Arc<Semaphore>,
    rate_limiter: Mutex<SlidingWindowLimiter>,
}

impl Default for TownViewerGuard {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_LAYOUTS)
    }
}

impl TownViewerGuard {
    pub fn new(max_concurrent_layouts: usize) -> Self {
        Self {
            layout_cache: Mutex::new(LayoutCache::default()),
            summary_cache: Mutex::new(SummaryCache::default()),
            source_cache: Mutex::new(SourceCache::default()),
            stems_cache: Mutex::new(None),
            semaphore: Arc::new(Semaphore::new(max_concurrent_layouts.max(1))),
            rate_limiter: Mutex::new(SlidingWindowLimiter::default()),
        }
    }

    /// Permit pro generování nového rozložení; `None` při
    /// přetížení (handler vrátí 503 + `Retry-After`).
    pub fn try_acquire_layout(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.semaphore).try_acquire_owned().ok()
    }

    /// Rate limit prohlížení; vrací dobu do uvolnění okna.
    pub fn check_rate(&self, key: &str, limit: u32) -> Option<Duration> {
        self.rate_limiter
            .lock()
            .expect("town viewer rate limiter mutex je otrávený")
            .check(key, limit, VIEW_WINDOW)
    }

    pub fn layout_get(&self, key: &LayoutCacheKey) -> Option<Arc<CachedLayout>> {
        let hit = self
            .layout_cache
            .lock()
            .expect("town viewer layout cache mutex je otrávený")
            .get(key);
        if hit.is_some() {
            metrics::counter!("town_viewer_layout_cache_hits_total").increment(1);
        } else {
            metrics::counter!("town_viewer_layout_cache_misses_total").increment(1);
        }
        hit
    }

    pub fn layout_put(&self, key: LayoutCacheKey, value: Arc<CachedLayout>) {
        self.layout_cache
            .lock()
            .expect("town viewer layout cache mutex je otrávený")
            .put(key, value);
    }

    pub fn layout_cache_len(&self) -> usize {
        self.layout_cache
            .lock()
            .expect("town viewer layout cache mutex je otrávený")
            .entries
            .len()
    }

    /// Souhrn města z cache, pokud se soubor nezměnil
    /// (mtime + velikost). Jinak `None` a volající město
    /// přečte/dekóduje a výsledek uloží přes `summary_put`.
    pub fn summary_get(
        &self,
        mayhem_id: &str,
        path: &Path,
        modified: Option<SystemTime>,
        len: u64,
    ) -> Option<TownSummary> {
        let key = SummaryKey {
            mayhem_id: mayhem_id.to_owned(),
            path: path.to_path_buf(),
            modified_ms: modified.and_then(system_time_ms),
            len,
        };
        let mut cache = self
            .summary_cache
            .lock()
            .expect("town viewer summary cache mutex je otrávený");
        cache.sequence += 1;
        let sequence = cache.sequence;
        let entry = cache.entries.get_mut(&key)?;
        entry.last_used = sequence;
        Some(entry.value.clone())
    }

    pub fn summary_put(
        &self,
        mayhem_id: &str,
        path: &Path,
        modified: Option<SystemTime>,
        len: u64,
        value: TownSummary,
    ) {
        let key = SummaryKey {
            mayhem_id: mayhem_id.to_owned(),
            path: path.to_path_buf(),
            modified_ms: modified.and_then(system_time_ms),
            len,
        };
        let mut cache = self
            .summary_cache
            .lock()
            .expect("town viewer summary cache mutex je otrávený");
        cache.sequence += 1;
        let sequence = cache.sequence;
        cache.entries.insert(
            key,
            SummaryEntry {
                value,
                last_used: sequence,
            },
        );
        while cache.entries.len() > SUMMARY_CACHE_MAX_ENTRIES {
            let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            cache.entries.remove(&oldest);
        }
    }

    /// Existuje dodaný sprite soubor? Krátce cachováno, aby
    /// layout nestatoval stovky cest při každém požadavku.
    pub fn supplied_sprite_exists(&self, full_path: &Path) -> bool {
        self.supplied_sprite_exists_at(full_path, Instant::now())
    }

    fn supplied_sprite_exists_at(&self, full_path: &Path, now: Instant) -> bool {
        {
            let mut cache = self
                .source_cache
                .lock()
                .expect("town viewer source cache mutex je otrávený");
            cache.sequence += 1;
            let sequence = cache.sequence;
            if let Some(entry) = cache.entries.get_mut(full_path)
                && now.duration_since(entry.checked_at) < SOURCE_CACHE_TTL
            {
                entry.last_used = sequence;
                return entry.exists;
            }
        }
        let exists = full_path.is_file();
        self.remember_supplied_sprite_at(full_path, exists, now);
        exists
    }

    /// Zapamatuje si existenci dodaného sprite (sprite
    /// endpoint to volá po autoritativním ověření souboru).
    pub fn remember_supplied_sprite(&self, full_path: &Path, exists: bool) {
        self.remember_supplied_sprite_at(full_path, exists, Instant::now());
    }

    fn remember_supplied_sprite_at(&self, full_path: &Path, exists: bool, now: Instant) {
        let mut cache = self
            .source_cache
            .lock()
            .expect("town viewer source cache mutex je otrávený");
        cache.sequence += 1;
        let sequence = cache.sequence;
        cache.entries.insert(
            full_path.to_path_buf(),
            SourceEntry {
                exists,
                checked_at: now,
                last_used: sequence,
            },
        );
        while cache.entries.len() > SOURCE_CACHE_MAX_ENTRIES {
            let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            cache.entries.remove(&oldest);
        }
    }

    /// Základy názvů spritů z dodaného katalogu pro DLC
    /// index; počítají se jen při změně verze katalogu,
    /// ne při každém layoutu/sprite požadavku.
    pub fn catalog_stems(
        &self,
        catalog_version: &str,
        catalog: Option<&SpriteCatalog>,
    ) -> Arc<HashSet<String>> {
        let mut cache = self
            .stems_cache
            .lock()
            .expect("town viewer stems cache mutex je otrávený");
        if let Some((version, stems)) = cache.as_ref()
            && version == catalog_version
        {
            return Arc::clone(stems);
        }
        let mut stems = HashSet::new();
        if let Some(catalog) = catalog {
            for entry in catalog
                .buildings
                .values()
                .chain(catalog.decorations.values())
            {
                if !entry.sprite.is_empty() {
                    stems.insert(entry.sprite.to_ascii_lowercase());
                }
            }
        }
        let stems = Arc::new(stems);
        *cache = Some((catalog_version.to_owned(), Arc::clone(&stems)));
        stems
    }
}

fn system_time_ms(time: SystemTime) -> Option<i64> {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
}

/// Odhad paměti cachovaného rozložení pro LRU strop.
pub fn estimate_layout_bytes(layout: &TownLayout, town_len: usize) -> usize {
    town_len
        .saturating_add(layout.objects.len().saturating_mul(160))
        .saturating_add(layout.sprites.len().saturating_mul(384))
        .saturating_add(layout.land_blocks.len())
        .saturating_add(
            layout
                .terrain
                .iter()
                .map(|layer| layer.map_data.len())
                .sum::<usize>(),
        )
        .saturating_add(4096)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town_viewer::TownLayout;

    fn empty_layout() -> TownLayout {
        TownLayout {
            status: "empty",
            level: None,
            land_block_width: None,
            land_block_height: None,
            land_block_position_x: None,
            land_block_position_y: None,
            land_blocks: String::new(),
            objects: Vec::new(),
            sprites: Default::default(),
            terrain: Vec::new(),
            bounds: None,
            catalog_installed: false,
            catalog_entries: 0,
            catalog_error: None,
            objects_with_sprite: 0,
            sprite_source: "schematic",
            dlc_index_status: "idle",
            dlc_packages: 0,
            dlc_entries: 0,
            dlc_error: None,
            mod_entries: 0,
            mod_sources: 0,
            snapshot_at_ms: 0,
            snapshot_id: String::new(),
            snapshot_bytes: 0,
            layout_cache: "miss",
        }
    }

    fn key(hash: &str) -> LayoutCacheKey {
        LayoutCacheKey {
            mayhem_id: "111".to_owned(),
            town_hash: hash.to_owned(),
            town_len: 10,
            catalog_version: "cat-1".to_owned(),
            dlc_version: "dlc-1".to_owned(),
        }
    }

    fn cached(bytes: usize) -> Arc<CachedLayout> {
        Arc::new(CachedLayout {
            layout: empty_layout(),
            snapshot_at_ms: 1,
            snapshot_id: "abc".to_owned(),
            estimated_bytes: bytes,
        })
    }

    #[test]
    fn layout_cache_hit_miss_and_version_invalidation() {
        let guard = TownViewerGuard::default();
        assert!(guard.layout_get(&key("a")).is_none());
        guard.layout_put(key("a"), cached(1024));
        assert!(guard.layout_get(&key("a")).is_some());
        // Změna města (jiný otisk) i katalogu cache mine.
        assert!(guard.layout_get(&key("b")).is_none());
        let mut other_catalog = key("a");
        other_catalog.catalog_version = "cat-2".to_owned();
        assert!(guard.layout_get(&other_catalog).is_none());
        let mut other_dlc = key("a");
        other_dlc.dlc_version = "dlc-2".to_owned();
        assert!(guard.layout_get(&other_dlc).is_none());
    }

    #[test]
    fn layout_cache_lru_evicts_oldest_and_respects_byte_cap() {
        let guard = TownViewerGuard::default();
        // Jedna položka nad strop se necachuje vůbec.
        guard.layout_put(key("huge"), cached(LAYOUT_CACHE_MAX_BYTES + 1));
        assert!(guard.layout_get(&key("huge")).is_none());
        for i in 0..(LAYOUT_CACHE_MAX_ENTRIES + 5) {
            guard.layout_put(key(&format!("h{i}")), cached(1024));
        }
        assert_eq!(guard.layout_cache_len(), LAYOUT_CACHE_MAX_ENTRIES);
        assert!(guard.layout_get(&key("h0")).is_none());
        assert!(
            guard
                .layout_get(&key(&format!("h{}", LAYOUT_CACHE_MAX_ENTRIES + 4)))
                .is_some()
        );
    }

    #[test]
    fn semaphore_limits_concurrent_layout_generation() {
        let guard = TownViewerGuard::new(2);
        let first = guard.try_acquire_layout().expect("první permit");
        let second = guard.try_acquire_layout().expect("druhý permit");
        assert!(guard.try_acquire_layout().is_none());
        drop(first);
        assert!(guard.try_acquire_layout().is_some());
        drop(second);
    }

    #[test]
    fn rate_limit_blocks_after_limit_per_key() {
        let guard = TownViewerGuard::default();
        for _ in 0..3 {
            assert!(guard.check_rate("user:111", 3).is_none());
        }
        let retry = guard.check_rate("user:111", 3).expect("nad limit");
        assert!(retry >= Duration::from_secs(1) && retry <= VIEW_WINDOW);
        assert!(guard.check_rate("user:222", 3).is_none());
    }

    #[test]
    fn summary_cache_keyed_by_mtime_and_len() {
        let guard = TownViewerGuard::default();
        let path = Path::new("/data/222/222.land");
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        assert!(guard.summary_get("222", path, Some(modified), 10).is_none());
        guard.summary_put(
            "222",
            path,
            Some(modified),
            10,
            TownSummary {
                status: "exists",
                level: Some(20),
            },
        );
        assert_eq!(
            guard.summary_get("222", path, Some(modified), 10),
            Some(TownSummary {
                status: "exists",
                level: Some(20)
            })
        );
        // Nové uložení města (jiné mtime/velikost) cache mine.
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(101);
        assert!(guard.summary_get("222", path, Some(later), 10).is_none());
        assert!(guard.summary_get("222", path, Some(modified), 11).is_none());
    }

    #[test]
    fn supplied_sprite_source_cache_ttl_and_remember() {
        let dir = std::env::temp_dir().join(format!("gsr-tv-guard-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Neutral.webp");
        let guard = TownViewerGuard::default();
        let now = Instant::now();
        assert!(!guard.supplied_sprite_exists_at(&path, now));
        std::fs::write(&path, b"x").unwrap();
        // Uvnitř TTL platí cache, po TTL se ověří znovu.
        assert!(!guard.supplied_sprite_exists_at(&path, now + Duration::from_secs(1)));
        assert!(
            guard.supplied_sprite_exists_at(&path, now + SOURCE_CACHE_TTL + Duration::from_secs(1))
        );
        // Sprite endpoint existenci obnoví hned.
        std::fs::remove_file(&path).unwrap();
        guard.remember_supplied_sprite_at(&path, false, now);
        assert!(!guard.supplied_sprite_exists_at(&path, now));
        std::fs::remove_dir_all(dir).ok();
    }
}
