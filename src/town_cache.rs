//! LRU cache měst (town/land souborů) v paměti.
//!
//! Disk zůstává jediným zdrojem pravdy: cache je jen čtecí
//! zrychlení pro opakované načítání města (GET protoland,
//! friendData, žebříček, export, inspectLand). Zápisy jdou
//! vždy nejdřív na disk a teprve po úspěchu se cache
//! aktualizuje (write-through), takže pád serveru nikdy
//! neztratí město, které by bylo jen v paměti. Zálohy
//! i kontrola integrity čtou dál přímo z disku.
//!
//! Konzistence: každá položka si pamatuje cestu, mtime
//! a velikost souboru. Při čtení se soubor statne a při
//! neshodě (ruční editace na disku, import mimo server,
//! obnova zálohy) se položka zahodí a přečte znovu.
//! Po obnově zálohy se navíc celá cache vyčistí.
//!
//! Limit je v MiB (`town_cache_mb`, výchozí 64, 0 = vypnuto).
//! Evikce je LRU podle posledního použití; město větší než
//! celý limit se necachuje.
//!
//! Dávka 5: u každého cachovaného města se drží i
//! dekódovaný souhrn pro friendData (viz [`FriendSummary`]),
//! aby seznam přátel nemusel při každém požadavku
//! dekódovat celá města až 50 přátel. Souhrn žije a umírá
//! s položkou cache: nové bajty města (uložení, ruční
//! editace poznaná podle mtime/velikosti, evikce) souhrn
//! vždy zahodí, takže nemůže přežít změnu města. Při
//! vypnuté cache (`town_cache_mb = 0`) se souhrn
//! necachuje a dekóduje se jako dosud.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// Dekódovaný souhrn města pro friendData odpovědi:
/// `friendData` z landu a úroveň z `userData` (záloha,
/// když friendData úroveň nemá). Doplnění jména/úrovně/
/// posledního hraní z účtu dělá dál volající, protože
/// závisí na aktuálním záznamu uživatele, ne na městě.
/// Expirace dekódovaného souhrnu pro friendData.
/// Souhrn je svázaný s konkrétními bajty města a každé
/// čtení ověřuje mtime/velikost souboru, takže delší
/// TTL nezastará při běžném uložení ani ruční editaci.
/// 30 minut je potřeba pro pre-cache při přihlášení:
/// klient mezitím může dlouho stahovat DLC a původních
/// 60 s souhrnům vypršelo dřív, než si o friendData
/// vůbec řekl.
pub const FRIEND_SUMMARY_TTL: Duration = Duration::from_secs(30 * 60);

pub struct FriendSummary {
    pub friend_data: Option<crate::proto::data::land_message::FriendData>,
    pub land_level: Option<i32>,
}

struct Entry {
    path: PathBuf,
    bytes: Arc<[u8]>,
    modified: Option<SystemTime>,
    len: u64,
    last_used: u64,
    /// Souhrn pro friendData spočítaný z `bytes` a čas
    /// jeho výpočtu (expirace [`FRIEND_SUMMARY_TTL`]);
    /// nové bajty položky ho vždy vynulují.
    friend_summary: Option<(Arc<FriendSummary>, Instant)>,
}

struct Inner {
    entries: HashMap<String, Entry>,
    total_bytes: u64,
    sequence: u64,
}

pub struct TownCache {
    inner: Mutex<Inner>,
    max_bytes: u64,
}

impl TownCache {
    /// `max_mb` v MiB; 0 cache úplně vypne (čtení i zápisy
    /// pak jdou vždy na disk jako dřív).
    pub fn new(max_mb: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                total_bytes: 0,
                sequence: 0,
            }),
            max_bytes: max_mb.saturating_mul(1024 * 1024),
        }
    }

    pub fn enabled(&self) -> bool {
        self.max_bytes > 0
    }

    /// Přečte město hráče: při zásahu cache bez čtení souboru
    /// (jen stat kvůli mtime/velikosti), jinak z disku
    /// a výsledek uloží. Chyba čtení z disku se propaguje
    /// a případná stará položka se zahodí.
    pub fn read(&self, mayhem_id: &str, path: &Path) -> std::io::Result<Arc<[u8]>> {
        if !self.enabled() {
            return std::fs::read(path).map(Arc::from);
        }
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(err) => {
                self.invalidate(mayhem_id);
                return Err(err);
            }
        };
        let modified = metadata.modified().ok();
        let len = metadata.len();
        {
            let mut inner = self.lock();
            inner.sequence += 1;
            let sequence = inner.sequence;
            if let Some(entry) = inner.entries.get_mut(mayhem_id) {
                if entry.path == path && entry.modified == modified && entry.len == len {
                    entry.last_used = sequence;
                    metrics::counter!("town_cache_hits_total").increment(1);
                    return Ok(Arc::clone(&entry.bytes));
                }
                // Soubor se změnil mimo cache (ruční editace,
                // jiná cesta) – položka je zastaralá.
                Self::remove(&mut inner, mayhem_id);
            }
        }
        metrics::counter!("town_cache_misses_total").increment(1);
        let bytes: Arc<[u8]> = Arc::from(std::fs::read(path)?);
        // Ulož jen když se soubor během čtení nezměnil, jinak
        // by mtime/velikost neseděly k přečteným bajtům.
        if let Ok(after) = std::fs::metadata(path)
            && after.modified().ok() == modified
            && after.len() == len
            && bytes.len() as u64 == len
        {
            self.store_inner(mayhem_id, path, Arc::clone(&bytes), modified, len);
        }
        Ok(bytes)
    }

    /// Write-through po úspěšném zápisu města na disk:
    /// cache drží přesně zapsané bajty, další čtení nemusí
    /// na disk. Když stat po zápisu selže, položka se radši
    /// zahodí (příští čtení si ji načte čerstvou).
    pub fn store(&self, mayhem_id: &str, path: &Path, bytes: &[u8]) {
        if !self.enabled() {
            return;
        }
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.len() == bytes.len() as u64 => {
                self.store_inner(
                    mayhem_id,
                    path,
                    Arc::from(bytes),
                    metadata.modified().ok(),
                    metadata.len(),
                );
            }
            _ => self.invalidate(mayhem_id),
        }
    }

    /// Zahřeje město hráče do cache po přihlášení:
    /// přečte ho z disku stejnou cestou jako běžné čtení
    /// (stat kontrola mtime/velikosti), takže disk
    /// zůstává zdrojem pravdy a ruční editace se pozná
    /// stejně jako dosud. Už cachované čerstvé město se
    /// znovu nečte. Vrací `true`, když je město po
    /// zahřátí v cache. Při vypnuté cache, chybějícím
    /// nebo prázdném městě nic nedělá a vrací `false`;
    /// přihlášení zahřátí nikdy neblokuje chybou.
    pub fn warm(&self, mayhem_id: &str, path: &Path) -> bool {
        if !self.enabled() {
            crate::metrics::record_town_cache_warm("disabled");
            return false;
        }
        if self.is_cached_fresh(mayhem_id, path) {
            crate::metrics::record_town_cache_warm("already_cached");
            return true;
        }
        match self.read(mayhem_id, path) {
            Ok(bytes) if !bytes.is_empty() => {
                crate::metrics::record_town_cache_warm("warmed");
                true
            }
            _ => {
                crate::metrics::record_town_cache_warm("missing");
                false
            }
        }
    }

    /// Je město v cache a stat souboru sedí s položkou?
    /// Jen stat, bez čtení souboru; používá zahřátí,
    /// aby opakované přihlášení nečetlo disk znovu.
    fn is_cached_fresh(&self, mayhem_id: &str, path: &Path) -> bool {
        let Ok(metadata) = std::fs::metadata(path) else {
            return false;
        };
        let inner = self.lock();
        inner.entries.get(mayhem_id).is_some_and(|entry| {
            entry.path == path
                && entry.modified == metadata.modified().ok()
                && entry.len == metadata.len()
                && entry.len > 0
        })
    }

    fn store_inner(
        &self,
        mayhem_id: &str,
        path: &Path,
        bytes: Arc<[u8]>,
        modified: Option<SystemTime>,
        len: u64,
    ) {
        if len > self.max_bytes {
            // Město větší než celý limit se necachuje.
            self.invalidate(mayhem_id);
            return;
        }
        let mut inner = self.lock();
        Self::remove(&mut inner, mayhem_id);
        inner.sequence += 1;
        let last_used = inner.sequence;
        inner.total_bytes += len;
        inner.entries.insert(
            mayhem_id.to_owned(),
            Entry {
                path: path.to_owned(),
                bytes,
                modified,
                len,
                last_used,
                friend_summary: None,
            },
        );
        // LRU evikce, dokud se nevejdeme do limitu. Právě
        // vložená položka je nejnovější, takže se sama
        // nevyhodí (a sama o sobě se do limitu vejde).
        while inner.total_bytes > self.max_bytes {
            let Some(oldest) = inner
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            Self::remove(&mut inner, &oldest);
        }
        Self::record_gauges(&inner);
    }

    /// Souhrn města pro friendData (dávka 5): při zásahu
    /// bez dekódování celého města, jinak město přečte
    /// (přes [`Self::read`], takže platí stejná kontrola
    /// mtime/velikosti), dekóduje a souhrn uloží k položce.
    /// `None` = město neexistuje, je prázdné, nebo nejde
    /// dekódovat (volající pak použije minimální záznam
    /// jako dosud). Při vypnuté cache se dekóduje pokaždé.
    pub fn friend_summary(&self, mayhem_id: &str, path: &Path) -> Option<Arc<FriendSummary>> {
        self.friend_summary_at(mayhem_id, path, Instant::now())
    }

    /// [`Self::friend_summary`] s explicitním časem
    /// (test expirace souhrnu).
    fn friend_summary_at(
        &self,
        mayhem_id: &str,
        path: &Path,
        now: Instant,
    ) -> Option<Arc<FriendSummary>> {
        use prost::Message;
        let bytes = self.read(mayhem_id, path).ok()?;
        if bytes.is_empty() {
            return None;
        }
        if self.enabled() {
            let inner = self.lock();
            if let Some(entry) = inner.entries.get(mayhem_id)
                && Arc::ptr_eq(&entry.bytes, &bytes)
                && let Some((summary, computed_at)) = &entry.friend_summary
                && now.duration_since(*computed_at) < FRIEND_SUMMARY_TTL
            {
                metrics::counter!("friend_data_cache_hits_total").increment(1);
                return Some(Arc::clone(summary));
            }
        }
        metrics::counter!("friend_data_cache_misses_total").increment(1);
        let land = crate::proto::data::LandMessage::decode(&bytes[..]).ok()?;
        let land_level = land
            .user_data
            .as_ref()
            .and_then(|user_data| user_data.level)
            .filter(|level| *level > 0)
            .map(|level| level as i32);
        let summary = Arc::new(FriendSummary {
            friend_data: land.friend_data,
            land_level,
        });
        if self.enabled() {
            let mut inner = self.lock();
            // Ulož jen když položka pořád drží tytéž bajty,
            // ze kterých souhrn vznikl (město se mezitím
            // mohlo uložit znovu).
            if let Some(entry) = inner.entries.get_mut(mayhem_id)
                && Arc::ptr_eq(&entry.bytes, &bytes)
            {
                entry.friend_summary = Some((Arc::clone(&summary), now));
            }
        }
        Some(summary)
    }

    /// Zahodí město hráče (smazání účtu/města, inicializace
    /// nového hráče, nejistý stav po zápisu).
    pub fn invalidate(&self, mayhem_id: &str) {
        if !self.enabled() {
            return;
        }
        let mut inner = self.lock();
        Self::remove(&mut inner, mayhem_id);
        Self::record_gauges(&inner);
    }

    /// Vyčistí celou cache (po obnově zálohy se mohlo
    /// změnit cokoli).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.total_bytes = 0;
        Self::record_gauges(&inner);
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Celková velikost cachovaných měst v bajtech (diagnostika).
    pub fn bytes(&self) -> u64 {
        self.lock().total_bytes
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().expect("town cache mutex je otrávený")
    }

    fn remove(inner: &mut Inner, mayhem_id: &str) {
        if let Some(entry) = inner.entries.remove(mayhem_id) {
            inner.total_bytes = inner.total_bytes.saturating_sub(entry.len);
        }
    }

    fn record_gauges(inner: &Inner) {
        metrics::gauge!("town_cache_entries").set(inner.entries.len() as f64);
        metrics::gauge!("town_cache_bytes").set(inner.total_bytes as f64);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-town-cache-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn hit_after_first_read_and_manual_edit_is_seen() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"town-v1").unwrap();
        let cache = TownCache::new(1);

        let first = cache.read("111", &path).unwrap();
        let second = cache.read("111", &path).unwrap();
        assert_eq!(&*first, b"town-v1");
        // Druhé čtení je zásah cache (stejná Arc, bez čtení disku).
        assert!(Arc::ptr_eq(&first, &second));

        // Ruční editace souboru (jiná velikost) se projeví.
        std::fs::write(&path, b"town-v2-delsi").unwrap();
        assert_eq!(&*cache.read("111", &path).unwrap(), b"town-v2-delsi");

        // Smazání souboru: chyba a položka pryč.
        std::fs::remove_file(&path).unwrap();
        assert!(cache.read("111", &path).is_err());
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn write_through_store_and_invalidate() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"stare").unwrap();
        let cache = TownCache::new(1);
        assert_eq!(&*cache.read("111", &path).unwrap(), b"stare");

        // Zápis na disk + store = další čtení vidí nová data z cache.
        std::fs::write(&path, b"nove-mesto").unwrap();
        cache.store("111", &path, b"nove-mesto");
        let hit = cache.read("111", &path).unwrap();
        assert_eq!(&*hit, b"nove-mesto");
        assert!(Arc::ptr_eq(&hit, &cache.read("111", &path).unwrap()));

        cache.invalidate("111");
        assert!(cache.is_empty());
        // Po invalidaci se čte znovu z disku.
        assert_eq!(&*cache.read("111", &path).unwrap(), b"nove-mesto");
        cache.clear();
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn lru_eviction_by_size_limit() {
        let dir = temp_dir();
        // Limit 1 MiB; města po 600 KiB se vejdou jen jedno.
        let cache = TownCache::new(1);
        let big = vec![7u8; 600 * 1024];
        for id in ["111", "222", "333"] {
            let path = dir.join(format!("{id}.land"));
            std::fs::write(&path, &big).unwrap();
            cache.read(id, &path).unwrap();
        }
        assert_eq!(cache.len(), 1);
        // Poslední načtené zůstává, starší byla vytlačena.
        let path333 = dir.join("333.land");
        let hit = cache.read("333", &path333).unwrap();
        assert!(Arc::ptr_eq(&hit, &cache.read("333", &path333).unwrap()));

        // Město větší než celý limit se necachuje, ale čte se.
        let huge_path = dir.join("999.land");
        std::fs::write(&huge_path, vec![9u8; 2 * 1024 * 1024]).unwrap();
        assert_eq!(
            cache.read("999", &huge_path).unwrap().len(),
            2 * 1024 * 1024
        );
        assert_eq!(cache.len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn disabled_cache_reads_from_disk() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"v1").unwrap();
        let cache = TownCache::new(0);
        assert!(!cache.enabled());
        assert_eq!(&*cache.read("111", &path).unwrap(), b"v1");
        std::fs::write(&path, b"v2").unwrap();
        cache.store("111", &path, b"v2");
        assert_eq!(&*cache.read("111", &path).unwrap(), b"v2");
        assert!(cache.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn friend_summary_cached_and_invalidated_with_town() {
        use prost::Message;
        let dir = temp_dir();
        let path = dir.join("111.land");
        let town = |level: i32| {
            crate::proto::data::LandMessage {
                id: Some("111".to_owned()),
                friend_data: Some(crate::proto::data::land_message::FriendData {
                    name: Some("Homer".to_owned()),
                    level: Some(level),
                    ..Default::default()
                }),
                user_data: Some(crate::proto::data::land_message::UserData {
                    level: Some(level as u32),
                    ..Default::default()
                }),
                ..Default::default()
            }
            .encode_to_vec()
        };
        std::fs::write(&path, town(5)).unwrap();
        let cache = TownCache::new(1);
        let first = cache.friend_summary("111", &path).unwrap();
        assert_eq!(first.friend_data.as_ref().unwrap().level, Some(5));
        assert_eq!(first.land_level, Some(5));
        // Druhé volání je zásah cache (stejná Arc, bez dekódování).
        let second = cache.friend_summary("111", &path).unwrap();
        assert!(Arc::ptr_eq(&first, &second));

        // Uložení nového města souhrn invaliduje.
        let new_bytes = town(6);
        std::fs::write(&path, &new_bytes).unwrap();
        cache.store("111", &path, &new_bytes);
        let third = cache.friend_summary("111", &path).unwrap();
        assert_eq!(third.friend_data.as_ref().unwrap().level, Some(6));
        assert!(!Arc::ptr_eq(&first, &third));

        // Ruční editace (jiná velikost) se pozná podle statu.
        std::fs::write(&path, town(7)).unwrap();
        // town(7) má stejnou velikost jako town(6); přidej
        // neznámé pole, aby se změnila velikost i mtime.
        let mut edited = town(7);
        edited.extend_from_slice(&[0xa2, 0x06, 3, b'a', b'b', b'c']);
        std::fs::write(&path, &edited).unwrap();
        let fourth = cache.friend_summary("111", &path).unwrap();
        assert_eq!(fourth.friend_data.as_ref().unwrap().level, Some(7));

        // Neexistující a poškozené město = None (minimální záznam).
        assert!(cache.friend_summary("999", &dir.join("999.land")).is_none());
        let bad = dir.join("222.land");
        std::fs::write(&bad, [0x12, 0xff, 0xff, 0x03]).unwrap();
        assert!(cache.friend_summary("222", &bad).is_none());
        std::fs::remove_dir_all(dir).ok();
    }
    #[test]
    fn friend_summary_expires_after_ttl() {
        use prost::Message;
        let dir = temp_dir();
        let path = dir.join("111.land");
        let bytes = crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            friend_data: Some(crate::proto::data::land_message::FriendData {
                name: Some("Homer".to_owned()),
                level: Some(5),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec();
        std::fs::write(&path, &bytes).unwrap();
        let cache = TownCache::new(1);
        let start = Instant::now();
        let first = cache.friend_summary_at("111", &path, start).unwrap();
        // Před expirací zásah cache, po expiraci přepočet
        // (nová Arc, stejné hodnoty z téhož města).
        let hit = cache
            .friend_summary_at("111", &path, start + FRIEND_SUMMARY_TTL / 2)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &hit));
        let recomputed = cache
            .friend_summary_at(
                "111",
                &path,
                start + FRIEND_SUMMARY_TTL + Duration::from_secs(1),
            )
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &recomputed));
        assert_eq!(recomputed.friend_data.as_ref().unwrap().level, Some(5));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn warm_loads_town_once_and_respects_disk() {
        let dir = temp_dir();
        let path = dir.join("111.land");
        std::fs::write(&path, b"town-v1").unwrap();
        let cache = TownCache::new(1);
        assert!(cache.is_empty());
        assert!(cache.warm("111", &path));
        assert_eq!(cache.len(), 1);
        // Druhé zahřátí čerstvé položky disk znovu nečte,
        // ale město v cache zůstává.
        assert!(cache.warm("111", &path));
        assert_eq!(&*cache.read("111", &path).unwrap(), b"town-v1");
        // Ruční editace na disku: zahřátí ji pozná podle
        // statu a cache drží nová data (disk je zdroj pravdy).
        std::fs::write(&path, b"town-v2-delsi").unwrap();
        assert!(cache.warm("111", &path));
        assert_eq!(&*cache.read("111", &path).unwrap(), b"town-v2-delsi");
        // Chybějící a prázdné město zahřátí neuloží.
        assert!(!cache.warm("999", &dir.join("999.land")));
        let empty = dir.join("222.land");
        std::fs::write(&empty, b"").unwrap();
        assert!(!cache.warm("222", &empty));
        // Vypnutá cache nezahřívá.
        let disabled = TownCache::new(0);
        assert!(!disabled.warm("111", &path));
        assert!(disabled.is_empty());
        std::fs::remove_dir_all(dir).ok();
    }
}
