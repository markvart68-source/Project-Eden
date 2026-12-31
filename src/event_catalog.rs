//! Katalog historických eventů: předkontrola obsahu v DLC.
//!
//! Presety ([`crate::game_data::EVENT_PRESETS`]) vznikají
//! z více zdrojů DLC dat (gameconfig, dates, specialevents,
//! menuconfig, notifications) a jejich začátek/konec/akty
//! jsou **odhad** – klient se při daném lobbyTime může
//! chovat jinak podle verze DLC, questů a dalších podmínek.
//!
//! Předkontrola pro dashboard ověří, jestli provozovatelovo
//! DLC vůbec obsahuje stopy eventu (název balíčku/souboru
//! nebo záznam v DLC indexu). Je to jen orientační hlášení:
//! `found` neznamená, že event ve hře poběží, a `not-found`
//! může znamenat jen jiné pojmenování balíčků.

use std::path::Path;

use crate::game_data::EventPreset;

/// Výsledek předkontroly jednoho presetu v DLC složce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DlcContentStatus {
    /// Klíč/interní název eventu se v DLC našel.
    Found,
    /// DLC existuje, ale stopa eventu se nenašla.
    NotFound,
    /// DLC složka chybí/prázdná – nelze ověřit.
    Unknown,
}

impl DlcContentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::NotFound => "not-found",
            Self::Unknown => "unknown",
        }
    }
}

const MAX_SCAN_FILES: usize = 10_000;
const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;

/// Normalizace pro porovnání názvů: malá písmena bez
/// nealfanumerických znaků (`ABartFuture` ~ `abartfuture`).
fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Sebere normalizované názvy souborů a obsah DLC indexů
/// (jen čtení, omezený sken).
fn dlc_haystacks(dlc_directory: &Path) -> Vec<String> {
    let mut haystacks = Vec::new();
    let mut stack = vec![dlc_directory.to_path_buf()];
    let mut scanned = 0_usize;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if scanned >= MAX_SCAN_FILES {
                return haystacks;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(kind) if kind.is_file() => {
                    scanned += 1;
                    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                        haystacks.push(normalize(name));
                        // Obsah jen indexů (názvy balíčků),
                        // ne celých balíčků.
                        let lower = name.to_ascii_lowercase();
                        if lower.starts_with("dlcindex") && lower.ends_with(".xml") {
                            let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                            if size <= MAX_INDEX_BYTES
                                && let Ok(text) = std::fs::read_to_string(&path)
                            {
                                haystacks.push(normalize(&text));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    haystacks
}

/// Předkontrola všech presetů najednou (jeden sken DLC).
/// Vrací status pro každý preset ve stejném pořadí.
pub fn preset_dlc_statuses(dlc_directory: &Path, presets: &[EventPreset]) -> Vec<DlcContentStatus> {
    let haystacks = dlc_haystacks(dlc_directory);
    if haystacks.is_empty() {
        return vec![DlcContentStatus::Unknown; presets.len()];
    }
    // Spojený text pro rychlé hledání; názvy souborů jsou
    // v něm taky, takže stačí jeden contains na preset.
    let joined = haystacks.join("\n");
    presets
        .iter()
        .map(|preset| {
            let key = normalize(preset.key);
            let internal = normalize(preset.internal_name);
            let found = (!key.is_empty() && joined.contains(&key))
                || (!internal.is_empty() && joined.contains(&internal));
            if found {
                DlcContentStatus::Found
            } else {
                DlcContentStatus::NotFound
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preset(key: &'static str, internal: &'static str) -> EventPreset {
        EventPreset {
            key,
            name: key,
            internal_name: internal,
            start: 1,
            end: 2,
            acts: &[],
            sources: &["gameconfig"],
            date_count: 0,
            special_event_count: 0,
            has_menu_config: false,
            notification_count: 0,
        }
    }

    #[test]
    fn precheck_found_not_found_unknown() {
        let dir = std::env::temp_dir().join(format!("gsr-evcat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let presets = [
            preset("abartfuture", "ABartFuture"),
            preset("neexistujici", "NeExistujici"),
        ];
        // Prázdná DLC složka = unknown.
        assert_eq!(
            preset_dlc_statuses(&dir, &presets),
            vec![DlcContentStatus::Unknown, DlcContentStatus::Unknown]
        );
        // Balíček v indexu = found, druhý not-found.
        std::fs::write(
            dir.join("DLCIndex-Main.xml"),
            "<Package><FileName val=\"Main:abartfuture-1.zip\"/></Package>",
        )
        .unwrap();
        assert_eq!(
            preset_dlc_statuses(&dir, &presets),
            vec![DlcContentStatus::Found, DlcContentStatus::NotFound]
        );
        // Volný soubor se jménem eventu taky stačí.
        std::fs::write(dir.join("neexistujici_dates.xml"), "<Dates/>").unwrap();
        assert_eq!(
            preset_dlc_statuses(&dir, &presets)[1],
            DlcContentStatus::Found
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
