//! Robustní úložiště eventů přátel (`.events` soubor hráče).
//!
//! Dávka 3: dřív se `.events` četl a přepisoval bez zámku
//! a neatomicky, bez stropu počtu/velikosti a bez expirace,
//! takže souběžné akce přátel se mohly navzájem přepsat
//! a soubor růst bez omezení. Teď platí:
//!
//! - zámek per hráč (v rámci procesu) kolem čtení+zápisu,
//! - atomický zápis přes [`crate::town_store::atomic_write`]
//!   (tmp + fsync + rename), poškozený soubor se přesune
//!   do karantény `<id>.events.corrupt-<čas>` a začne se
//!   s prázdným seznamem (nic se tiše neztratí bez stopy),
//! - strop [`MAX_FRIEND_EVENTS`] eventů a
//!   [`MAX_FRIEND_EVENTS_BYTES`] bajtů na hráče (nejstarší
//!   se zahazují), jednotlivý event max
//!   [`MAX_FRIEND_EVENT_BYTES`],
//! - TTL [`FRIEND_EVENT_TTL_SECS`]: starší eventy se při
//!   čtení i zápisu zahazují (čas z `createdAt`/`updatedAt`,
//!   u starých eventů bez času rozhoduje mtime souboru).
//!
//! Formát souboru (`EventsMessage` protobuf) se nemění,
//! takže starší `.events` soubory fungují dál.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use prost::Message;

use crate::proto::data;

/// Nejvíc čekajících eventů na hráče.
pub const MAX_FRIEND_EVENTS: usize = 200;
/// Největší jednotlivý event (kódovaný protobuf).
pub const MAX_FRIEND_EVENT_BYTES: usize = 64 * 1024;
/// Největší celý `.events` soubor.
pub const MAX_FRIEND_EVENTS_BYTES: usize = 1024 * 1024;
/// Životnost eventu (30 dní).
pub const FRIEND_EVENT_TTL_SECS: i64 = 30 * 24 * 60 * 60;

fn player_lock(mayhem_id: &str) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Weak<Mutex<()>>>>> = OnceLock::new();
    let locks = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = locks.lock().expect("zámek eventů je otrávený");
    if let Some(existing) = map.get(mayhem_id).and_then(Weak::upgrade) {
        return existing;
    }
    // Příležitostný úklid mrtvých zámků, ať mapa neroste.
    if map.len() > 1024 {
        map.retain(|_, weak| weak.strong_count() > 0);
    }
    let lock = Arc::new(Mutex::new(()));
    map.insert(mayhem_id.to_owned(), Arc::downgrade(&lock));
    lock
}

/// Cesta k `.events` souboru, jen pro platné MayhemId.
pub fn events_path(data_directory: &Path, mayhem_id: &str) -> Option<PathBuf> {
    crate::mayhem_id::player_file(data_directory, mayhem_id, "events")
}

/// Čas eventu v sekundách z `updatedAt`/`createdAt`
/// (klient posílá milisekundy, starší data sekundy).
fn event_time_secs(event: &data::EventMessage) -> Option<i64> {
    let raw = event.updated_at.or(event.created_at).filter(|t| *t > 0)?;
    Some(if raw > 10_000_000_000 {
        raw / 1000
    } else {
        raw
    })
}

/// Zahodí expirované eventy a ořízne počet/velikost
/// (nejstarší první). `file_mtime_secs` je náhradní čas
/// pro eventy bez vlastního timestampu.
pub fn prune_events(
    events: &mut Vec<data::EventMessage>,
    now_secs: i64,
    file_mtime_secs: Option<i64>,
) {
    let cutoff = now_secs - FRIEND_EVENT_TTL_SECS;
    events.retain(|event| {
        event_time_secs(event)
            .or(file_mtime_secs)
            .is_none_or(|time| time >= cutoff)
    });
    if events.len() > MAX_FRIEND_EVENTS {
        events.drain(..events.len() - MAX_FRIEND_EVENTS);
    }
    while events.len() > 1
        && events
            .iter()
            .map(|event| event.encoded_len())
            .sum::<usize>()
            > MAX_FRIEND_EVENTS_BYTES
    {
        events.remove(0);
    }
}

fn file_mtime_secs(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
}

/// Načte eventy hráče (ořezané dle TTL/stropů). Chybějící
/// soubor = prázdný seznam; poškozený soubor se přesune
/// do karantény a vrátí se prázdný seznam.
pub fn load_events(
    data_directory: &Path,
    mayhem_id: &str,
    now_secs: i64,
) -> Vec<data::EventMessage> {
    let Some(path) = events_path(data_directory, mayhem_id) else {
        return Vec::new();
    };
    let lock = player_lock(mayhem_id);
    let _guard = lock.lock().expect("zámek eventů hráče je otrávený");
    load_events_locked(&path, mayhem_id, now_secs)
}

fn load_events_locked(path: &Path, mayhem_id: &str, now_secs: i64) -> Vec<data::EventMessage> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            tracing::error!(%err, mayhem_id, "čtení events souboru selhalo");
            return Vec::new();
        }
    };
    if bytes.len() > MAX_FRIEND_EVENTS_BYTES * 4 {
        // Extrémně velký soubor (poškození/útok): karanténa
        // místo dekódování do paměti bez limitu.
        quarantine(path, mayhem_id, "soubor je příliš velký");
        return Vec::new();
    }
    match data::EventsMessage::decode(bytes.as_slice()) {
        Ok(decoded) => {
            let mut events = decoded.event;
            prune_events(&mut events, now_secs, file_mtime_secs(path));
            events
        }
        Err(err) => {
            tracing::warn!(%err, mayhem_id, "events soubor je poškozený");
            quarantine(path, mayhem_id, "nelze dekódovat");
            Vec::new()
        }
    }
}

fn quarantine(path: &Path, mayhem_id: &str, reason: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let target = path.with_extension(format!("events.corrupt-{stamp}"));
    match std::fs::rename(path, &target) {
        Ok(()) => tracing::warn!(
            mayhem_id,
            reason,
            quarantine = %target.display(),
            "poškozený events soubor přesunut do karantény"
        ),
        Err(err) => {
            tracing::error!(%err, mayhem_id, "karanténa events souboru selhala");
        }
    }
}

/// Výsledek přidání eventu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendOutcome {
    Stored {
        total: usize,
    },
    /// Event je větší než [`MAX_FRIEND_EVENT_BYTES`].
    TooLarge,
    /// Neplatné MayhemId vlastníka.
    InvalidOwner,
}

/// Přidá event vlastníkovi atomicky pod zámkem hráče.
/// Vrací celkový počet čekajících eventů po ořezání.
pub fn append_event(
    data_directory: &Path,
    owner_mayhem_id: &str,
    event: data::EventMessage,
    now_secs: i64,
) -> Result<AppendOutcome, String> {
    if event.encoded_len() > MAX_FRIEND_EVENT_BYTES {
        return Ok(AppendOutcome::TooLarge);
    }
    let Some(path) = events_path(data_directory, owner_mayhem_id) else {
        return Ok(AppendOutcome::InvalidOwner);
    };
    let lock = player_lock(owner_mayhem_id);
    let _guard = lock.lock().expect("zámek eventů hráče je otrávený");
    let mut events = load_events_locked(&path, owner_mayhem_id, now_secs);
    events.push(event);
    prune_events(&mut events, now_secs, Some(now_secs));
    let total = events.len();
    let encoded = data::EventsMessage { event: events }.encode_to_vec();
    crate::town_store::atomic_write(&path, &encoded)
        .map_err(|err| format!("zápis events souboru selhal: {err}"))?;
    Ok(AppendOutcome::Stored { total })
}

/// Smaže `.events` soubor (po uložení města) pod zámkem
/// hráče, aby souběžný event nezůstal v polovičatém stavu.
pub fn clear_events(data_directory: &Path, mayhem_id: &str) {
    let Some(path) = events_path(data_directory, mayhem_id) else {
        return;
    };
    let lock = player_lock(mayhem_id);
    let _guard = lock.lock().expect("zámek eventů hráče je otrávený");
    match std::fs::remove_file(&path) {
        Ok(()) => tracing::info!(mayhem_id, "events soubor po uložení města smazán"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::error!(%err, path = %path.display(), "mazání events souboru selhalo");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(from: &str, created_ms: i64) -> data::EventMessage {
        data::EventMessage {
            from_player_id: Some(from.to_owned()),
            created_at: Some(created_ms),
            updated_at: Some(created_ms),
            ..Default::default()
        }
    }

    #[test]
    fn append_load_prune_and_caps() {
        let dir = std::env::temp_dir().join(format!("gsr-events-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let now = 1_800_000_000_i64;

        // Starý event (před TTL) se při dalším zápisu zahodí.
        append_event(
            &dir,
            "111",
            event("222", (now - FRIEND_EVENT_TTL_SECS - 10) * 1000),
            now,
        )
        .unwrap();
        let outcome = append_event(&dir, "111", event("333", now * 1000), now).unwrap();
        assert_eq!(outcome, AppendOutcome::Stored { total: 1 });
        let loaded = load_events(&dir, "111", now);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].from_player_id.as_deref(), Some("333"));

        // Strop počtu: nejstarší vypadnou.
        for i in 0..(MAX_FRIEND_EVENTS + 5) {
            append_event(&dir, "111", event(&format!("9{i:03}"), now * 1000), now).unwrap();
        }
        let loaded = load_events(&dir, "111", now);
        assert_eq!(loaded.len(), MAX_FRIEND_EVENTS);

        // Příliš velký event a neplatný vlastník.
        let big = data::EventMessage {
            event_type: Some("x".repeat(MAX_FRIEND_EVENT_BYTES + 1)),
            ..Default::default()
        };
        assert_eq!(
            append_event(&dir, "111", big, now).unwrap(),
            AppendOutcome::TooLarge
        );
        assert_eq!(
            append_event(&dir, "../evil", event("222", now * 1000), now).unwrap(),
            AppendOutcome::InvalidOwner
        );

        // Poškozený soubor -> karanténa + prázdný seznam,
        // další zápis funguje.
        let path = events_path(&dir, "111").unwrap();
        std::fs::write(&path, b"\xff\xff\xff").unwrap();
        assert!(load_events(&dir, "111", now).is_empty());
        assert!(!path.exists());
        let quarantined = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().contains("corrupt"));
        assert!(quarantined);
        append_event(&dir, "111", event("222", now * 1000), now).unwrap();
        assert_eq!(load_events(&dir, "111", now).len(), 1);

        clear_events(&dir, "111");
        assert!(load_events(&dir, "111", now).is_empty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_appends_do_not_lose_events() {
        let dir = std::env::temp_dir().join(format!("gsr-events-par-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let now = 1_800_000_000_i64;
        let mut handles = Vec::new();
        for i in 0..20 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                append_event(&dir, "111", event(&format!("8{i:02}"), now * 1000), now).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(load_events(&dir, "111", now).len(), 20);
        std::fs::remove_dir_all(dir).ok();
    }
}
