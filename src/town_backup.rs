//! Zálohy měst `<soubor>.bak-<unix čas>` a jejich úklid.
//!
//! Před importem města a úpravou měn se původní město kopíruje
//! vedle sebe jako `.bak-<čas>`. Bez úklidu kopie rostou bez
//! omezení (editor měn při každé úpravě), proto platí strop
//! počtu a stáří na hráče (`town_backup_keep`,
//! `town_backup_max_age_days`). Nejnovější kopie se nikdy
//! nemaže a aktuální město se úklidu netýká.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Výsledek úklidu kopií jednoho města.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneReport {
    pub removed: usize,
    pub kept: usize,
    pub kept_bytes: u64,
}

/// Souhrn `.bak` kopií v datovém adresáři (doctor/status).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BakStats {
    pub files: usize,
    pub bytes: u64,
    pub players: usize,
}

struct BakFile {
    path: PathBuf,
    stamp: i64,
    suffix: u64,
    modified: Option<SystemTime>,
    len: u64,
}

/// Rozparsuje příponu `.bak-<stamp>[-<suffix>]` za názvem
/// města; `None` pro cizí soubory.
fn parse_bak_name(town_file_name: &str, file_name: &str) -> Option<(i64, u64)> {
    let rest = file_name
        .strip_prefix(town_file_name)?
        .strip_prefix(".bak-")?;
    let (stamp, suffix) = match rest.split_once('-') {
        Some((stamp, suffix)) => (stamp, suffix.parse::<u64>().ok()?),
        None => (rest, 0),
    };
    Some((stamp.parse::<i64>().ok()?, suffix))
}

fn list_bak_files(town_path: &Path) -> Vec<BakFile> {
    let Some(parent) = town_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Vec::new();
    };
    let Some(town_name) = town_path.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut files: Vec<BakFile> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let (stamp, suffix) = parse_bak_name(town_name, &name)?;
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some(BakFile {
                path: entry.path(),
                stamp,
                suffix,
                modified: metadata.modified().ok(),
                len: metadata.len(),
            })
        })
        .collect();
    // Nejnovější první: čas v názvu, pak suffix, pak mtime.
    files.sort_by(|a, b| {
        b.stamp
            .cmp(&a.stamp)
            .then(b.suffix.cmp(&a.suffix))
            .then(b.modified.cmp(&a.modified))
    });
    files
}

/// Uklidí kopie města podle počtu a stáří. `keep == 0`
/// vypne strop počtu, `max_age_days == 0` vypne stáří;
/// nejnovější kopie zůstává vždy. Chyby mazání se jen
/// zalogují, úklid nikdy neshodí volající operaci.
pub fn prune_town_backups(town_path: &Path, keep: u32, max_age_days: u32) -> PruneReport {
    prune_town_backups_at(town_path, keep, max_age_days, SystemTime::now())
}

fn prune_town_backups_at(
    town_path: &Path,
    keep: u32,
    max_age_days: u32,
    now: SystemTime,
) -> PruneReport {
    let files = list_bak_files(town_path);
    let max_age = (max_age_days > 0).then(|| Duration::from_secs(u64::from(max_age_days) * 86_400));
    let mut report = PruneReport::default();
    // Chráněné kopie (dávka 6) úklid nikdy nemaže
    // a nepočítají se do stropu počtu.
    let mut unprotected_index = 0usize;
    for (index, file) in files.iter().enumerate() {
        let newest = index == 0;
        let protected = crate::town_safety::is_protected(&file.path);
        let over_count = keep > 0 && unprotected_index >= keep as usize;
        if !protected {
            unprotected_index += 1;
        }
        let too_old = max_age.is_some_and(|max_age| {
            file.modified
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age > max_age)
        });
        if !newest && !protected && (over_count || too_old) {
            match std::fs::remove_file(&file.path) {
                Ok(()) => report.removed += 1,
                Err(err) => {
                    tracing::warn!(%err, path = %file.path.display(), "úklid .bak kopie města selhal");
                    report.kept += 1;
                    report.kept_bytes += file.len;
                }
            }
        } else {
            report.kept += 1;
            report.kept_bytes += file.len;
        }
    }
    if report.removed > 0 {
        tracing::info!(
            removed = report.removed,
            kept = report.kept,
            town = %town_path.display(),
            "uklizeny staré .bak kopie města"
        );
        metrics::counter!("town_backup_pruned_total").increment(report.removed as u64);
    }
    report
}

/// Vytvoří `.bak-<čas>` kopii neprázdného města a hned
/// uklidí starší kopie podle stropů. Vrací cestu ke kopii,
/// nebo `None`, když město neexistuje/je prázdné.
pub fn backup_town_file(
    town_path: &Path,
    keep: u32,
    max_age_days: u32,
) -> std::io::Result<Option<PathBuf>> {
    if !town_path.is_file() || std::fs::metadata(town_path).map(|m| m.len()).unwrap_or(0) == 0 {
        return Ok(None);
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut candidate = PathBuf::from(format!("{}.bak-{stamp}", town_path.display()));
    let mut suffix = 1;
    while candidate.exists() {
        candidate = PathBuf::from(format!("{}.bak-{stamp}-{suffix}", town_path.display()));
        suffix += 1;
    }
    std::fs::copy(town_path, &candidate)?;
    prune_town_backups(town_path, keep, max_age_days);
    Ok(Some(candidate))
}

/// Uklidí kopie všech měst v datovém adresáři
/// (`data/<mayhemId>/*.land.bak-*`). Volá se při startu
/// na pozadí; chyby jednotlivých měst úklid nezastaví.
pub fn prune_all_town_backups(data_dir: &Path, keep: u32, max_age_days: u32) -> PruneReport {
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
            if name.ends_with(".land") {
                let report = prune_town_backups(&entry.path(), keep, max_age_days);
                total.removed += report.removed;
                total.kept += report.kept;
                total.kept_bytes += report.kept_bytes;
            }
        }
    }
    total
}

/// Počet a velikost `.bak` kopií v datovém adresáři.
pub fn bak_stats(data_dir: &Path) -> BakStats {
    let mut stats = BakStats::default();
    let Ok(players) = std::fs::read_dir(data_dir) else {
        return stats;
    };
    for player in players.flatten() {
        if !player.path().is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(player.path()) else {
            continue;
        };
        let mut player_files = 0;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".land.bak-")
                && let Ok(metadata) = entry.metadata()
                && metadata.is_file()
            {
                stats.files += 1;
                stats.bytes += metadata.len();
                player_files += 1;
            }
        }
        if player_files > 0 {
            stats.players += 1;
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_town() -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "project-eden-bak-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let town = dir.join("111.land");
        std::fs::write(&town, b"town").unwrap();
        (dir, town)
    }

    fn make_bak(town: &Path, stamp: i64) -> PathBuf {
        let path = PathBuf::from(format!("{}.bak-{stamp}", town.display()));
        std::fs::write(&path, b"copy").unwrap();
        path
    }

    #[test]
    fn prune_by_count_keeps_newest_and_town() {
        let (dir, town) = temp_town();
        for stamp in [100, 200, 300, 400, 500] {
            make_bak(&town, stamp);
        }
        let report = prune_town_backups(&town, 2, 0);
        assert_eq!(report.removed, 3);
        assert_eq!(report.kept, 2);
        assert!(town.is_file(), "aktuální město se nemaže");
        assert!(PathBuf::from(format!("{}.bak-500", town.display())).is_file());
        assert!(PathBuf::from(format!("{}.bak-400", town.display())).is_file());
        assert!(!PathBuf::from(format!("{}.bak-100", town.display())).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn prune_by_age_keeps_newest_even_if_old() {
        let (dir, town) = temp_town();
        make_bak(&town, 100);
        make_bak(&town, 200);
        // "Teď" je 60 dní po vytvoření kopií.
        let later = SystemTime::now() + Duration::from_secs(60 * 86_400);
        let report = prune_town_backups_at(&town, 0, 30, later);
        assert_eq!(report.removed, 1);
        assert_eq!(report.kept, 1);
        assert!(PathBuf::from(format!("{}.bak-200", town.display())).is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backup_creates_copy_and_prunes() {
        let (dir, town) = temp_town();
        for stamp in [100, 200, 300] {
            make_bak(&town, stamp);
        }
        let backup = backup_town_file(&town, 2, 0)
            .unwrap()
            .expect("kopie vznikne");
        assert!(backup.is_file());
        let remaining = list_bak_files(&town);
        assert_eq!(remaining.len(), 2, "strop 2 po vytvoření nové kopie");
        assert_eq!(remaining[0].path, backup, "nejnovější je právě vytvořená");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn foreign_files_untouched() {
        let (dir, town) = temp_town();
        std::fs::write(dir.join("111.land.bak-abc"), b"x").unwrap();
        std::fs::write(dir.join("222.land.bak-100"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        make_bak(&town, 100);
        make_bak(&town, 200);
        let report = prune_town_backups(&town, 1, 0);
        assert_eq!(report.removed, 1);
        assert!(dir.join("111.land.bak-abc").is_file());
        assert!(dir.join("222.land.bak-100").is_file());
        assert!(dir.join("notes.txt").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn prune_never_deletes_protected_bak() {
        let (dir, town) = temp_town();
        for stamp in [100, 200, 300, 400] {
            make_bak(&town, stamp);
        }
        let protected = PathBuf::from(format!("{}.bak-100", town.display()));
        crate::town_safety::set_protected(&protected, true, "admin@example.com").unwrap();
        // Strop 1: nejnovější + chráněná navíc, ostatní pryč.
        let report = prune_town_backups(&town, 1, 0);
        assert_eq!(report.removed, 2);
        assert!(protected.is_file());
        assert!(PathBuf::from(format!("{}.bak-400", town.display())).is_file());
        // Ani stáří chráněnou nesmaže.
        let later = SystemTime::now() + Duration::from_secs(365 * 86_400);
        prune_town_backups_at(&town, 0, 30, later);
        assert!(protected.is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
