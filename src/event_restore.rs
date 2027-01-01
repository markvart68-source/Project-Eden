//! Descriptor-driven obnova historického eventu (event restore).
//!
//! Provozovatel popíše jeden obnovený event jako data
//! v sekci `[event_restore]` v `config.toml` (výchozí
//! vypnuté, změna platí po restartu jako většina
//! konfigurace). Deskriptor odkazuje na katalog
//! historických eventů ([`crate::game_data::EVENT_PRESETS`])
//! klíčem `event_key`; z katalogu se doplní název,
//! referenční čas (začátek eventu), délka a akty, pokud
//! je deskriptor neuvádí výslovně. Katalogové časy jsou
//! odhad z DLC dat, ne záruka chování klienta.
//!
//! Časový model: `restore_start` je reálný čas (unix
//! sekundy), kdy obnovené okno začíná, `reference_time`
//! je historický herní čas v tom okamžiku a `offset_secs`
//! další posun herního času. Herní čas eventu pak běží
//! stejně rychle jako reálný:
//! `event_time(now)` je `reference_time` plus
//! `(now - restore_start)` plus `offset_secs`, dokud
//! `now` leží v okně
//! `[restore_start, restore_start + duration_secs)`.
//! Aktivní obnovený event má přednost před naplánovaným
//! eventem i ručním lobby časem; mimo okno platí dosavadní
//! pravidla beze změny.
//!
//! Klientovi se data vystavují jen známými cestami:
//! herní čas přes lobby/time a výslovně zadané položky
//! `gameplay_name`/`gameplay_value` (u aktů, prize tracku
//! i obecných `gameplay_overrides`) jako name/value
//! položky gameplayconfigu, přesně v tvaru, v jakém je
//! provozovatel opsal ze svých DLC dat. Server žádné
//! klíče ani hodnoty gamescriptů nehádá: bez zadané
//! položky se akty/prize track klientovi neposílají,
//! jsou jen v přehledu dashboardu/CLI. Event protoland
//! (`/bg_gameserver_plugin/event/...`) nese akce přátel,
//! ne sezónní event, a `pinEvents` je příchozí telemetrie
//! klienta – ani jedno se pro restore nepoužívá.
//!
//! Title screen: eventový title screen řeší eventové
//! definice a původní menu balíčky z úplného DLC, ne
//! override SystemMenus vestavěného title screen modu.
//! Politika `title_screen_policy = "event"` (výchozí)
//! proto po dobu aktivního restore přestane servírovat
//! override vestavěného title screen modu (balíček
//! i indexy najednou, jinak by nesedělo CRC v indexu),
//! aby se oba title screeny nepraly; `"eden"` mod nechá
//! servírovat dál. `title_screen_package` je jen
//! referenční relativní cesta menu balíčku eventu
//! v DLC pro diagnostiku – server ji nepřepisuje ani
//! negeneruje, původní balíček servíruje DLC cesta jako
//! dosud. Který title screen se očekává, hlásí log při
//! přechodu stavu i přehled v dashboardu/CLI; vizuální
//! ověření v reálném klientovi tím nenahrazuje.

use serde::{Deserialize, Serialize};

use crate::game_data::{EVENT_PRESETS, EventPreset};

/// Nejdelší okno restore (dny), stejně jako u plánů.
const MAX_DURATION_SECS: i64 = 366 * 86_400;
const MAX_ACTS: usize = 64;
const MAX_PRIZE_TRACK: usize = 256;
const MAX_GAMEPLAY_OVERRIDES: usize = 512;
const MAX_TEXT_CHARS: usize = 200;
const MAX_VALUE_CHARS: usize = 500;

/// Politika title screenu během aktivního restore.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TitleScreenPolicy {
    /// Eventový title screen z DLC; vestavěný Eden mod
    /// se po dobu restore neservíruje (výchozí).
    #[default]
    Event,
    /// Vestavěný Eden title screen mod se servíruje dál
    /// i během restore (může se s eventovým prát).
    Eden,
}

impl TitleScreenPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Event => "event",
            Self::Eden => "eden",
        }
    }
}

/// Jeden akt eventu v deskriptoru. `starts_at` je
/// historický herní čas začátku aktu (unix sekundy).
/// Volitelná dvojice `gameplay_name`/`gameplay_value` je
/// přesná name/value položka gameplayconfigu, kterou má
/// server během aktivního restore posílat klientovi;
/// prázdné = akt je jen v přehledu.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventAct {
    pub name: String,
    pub starts_at: i64,
    pub gameplay_name: String,
    pub gameplay_value: String,
}

/// Jeden práh prize tracku. `threshold` je hodnota
/// v měně eventu (postup hráče server nesleduje – ten
/// drží klient/gamescript v městě), `currency` je jen
/// popisek pro přehled. Gameplay dvojice jako u aktů.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrizeTrackEntry {
    pub name: String,
    pub threshold: i64,
    pub currency: String,
    pub gameplay_name: String,
    pub gameplay_value: String,
}

/// Obecná name/value položka gameplayconfigu posílaná
/// klientovi po dobu aktivního restore (např. historická
/// data eventu nebo MTX přepínače opsané z DLC dat).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GameplayOverride {
    pub name: String,
    pub value: String,
}

/// Deskriptor obnoveného eventu (`[event_restore]`).
/// Výchozí vypnutý: bez `enabled = true` se chování
/// serveru nemění.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EventRestoreConfig {
    /// Zapnutí restore; změna platí po restartu.
    pub enabled: bool,
    /// Klíč eventu z katalogu (např. `abartfuture`),
    /// případně interní název. Neznámý klíč = restore
    /// se neaktivuje a důvod je v přehledu/validaci.
    pub event_key: String,
    /// Název pro přehled; prázdný = název z katalogu.
    pub name: String,
    /// Reálný začátek obnoveného okna (unix sekundy).
    /// Povinný při zapnutém restore, aby se herní čas
    /// po restartu serveru nevracel na začátek.
    pub restore_start: i64,
    /// Historický herní čas v okamžiku `restore_start`
    /// (unix sekundy); 0 = začátek eventu z katalogu.
    pub reference_time: i64,
    /// Další posun herního času v sekundách (může být
    /// záporný), přičítá se k referenčnímu času.
    pub offset_secs: i64,
    /// Délka obnoveného okna v reálných sekundách;
    /// 0 = délka eventu z katalogu (konec − začátek).
    pub duration_secs: i64,
    /// Akty; prázdné = akty z katalogu (jen přehled,
    /// bez gameplay položek).
    pub acts: Vec<EventAct>,
    /// Prahy prize tracku v rostoucím pořadí.
    pub prize_track: Vec<PrizeTrackEntry>,
    /// Obecné gameplayconfig položky pro aktivní okno.
    pub gameplay_overrides: Vec<GameplayOverride>,
    /// Referenční relativní cesta menu balíčku eventu
    /// v DLC (jen diagnostika, server ji nemění).
    pub title_screen_package: String,
    /// Který title screen má během restore přednost.
    pub title_screen_policy: TitleScreenPolicy,
}

/// Jedna položka checklistu obnovy eventu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChecklistItem {
    pub key: &'static str,
    /// `ok`, `warn`, `missing` nebo `manual`.
    pub status: &'static str,
    pub detail: String,
}

/// Stav restore vůči času `now`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreState {
    Disabled,
    /// Zapnuté, ale deskriptor má chyby – neaktivuje se.
    Invalid,
    Upcoming,
    Active,
    Ended,
}

impl RestoreState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Invalid => "invalid",
            Self::Upcoming => "upcoming",
            Self::Active => "active",
            Self::Ended => "ended",
        }
    }
}

/// Deskriptor po doplnění z katalogu a validaci.
/// `issues` neprázdné při zapnutém restore znamená,
/// že se restore neaktivuje (fail closed).
#[derive(Debug, Clone)]
pub struct ResolvedRestore {
    pub enabled: bool,
    pub issues: Vec<String>,
    pub event_key: String,
    pub name: String,
    pub internal_name: String,
    pub restore_start: i64,
    pub restore_end: i64,
    pub reference_time: i64,
    pub offset_secs: i64,
    pub duration_secs: i64,
    pub catalog_start: Option<i64>,
    pub catalog_end: Option<i64>,
    pub acts: Vec<EventAct>,
    pub prize_track: Vec<PrizeTrackEntry>,
    /// Všechny gameplay položky pro aktivní okno
    /// (akty + prize track + obecné), v pořadí zadání.
    pub gameplay_overrides: Vec<GameplayOverride>,
    pub title_screen_package: String,
    pub title_screen_policy: TitleScreenPolicy,
}

fn preset_for(event_key: &str) -> Option<&'static EventPreset> {
    let key = event_key.trim();
    if key.is_empty() {
        return None;
    }
    EVENT_PRESETS
        .iter()
        .find(|preset| preset.key.eq_ignore_ascii_case(key))
        .or_else(|| {
            EVENT_PRESETS
                .iter()
                .find(|preset| preset.internal_name.eq_ignore_ascii_case(key))
        })
}

fn check_text(issues: &mut Vec<String>, label: &str, value: &str, max_chars: usize) {
    if value.chars().count() > max_chars || value.chars().any(char::is_control) {
        issues.push(format!(
            "event_restore: {label} smí mít nejvýš {max_chars} znaků bez řídicích znaků"
        ));
    }
}

fn collect_gameplay(
    issues: &mut Vec<String>,
    overrides: &mut Vec<GameplayOverride>,
    label: &str,
    name: &str,
    value: &str,
) {
    let name = name.trim();
    if name.is_empty() && value.is_empty() {
        return;
    }
    if name.is_empty() || value.is_empty() {
        issues.push(format!(
            "event_restore: {label} musí mít gameplay_name i gameplay_value, nebo ani jedno"
        ));
        return;
    }
    check_text(
        issues,
        &format!("{label} gameplay_name"),
        name,
        MAX_TEXT_CHARS,
    );
    check_text(
        issues,
        &format!("{label} gameplay_value"),
        value,
        MAX_VALUE_CHARS,
    );
    if overrides.iter().any(|item| item.name == name) {
        issues.push(format!(
            "event_restore: gameplay položka {name:?} je zadaná víckrát"
        ));
        return;
    }
    overrides.push(GameplayOverride {
        name: name.to_owned(),
        value: value.to_owned(),
    });
}

impl EventRestoreConfig {
    /// Doplní deskriptor z katalogu a zvaliduje ho.
    /// Vypnutý deskriptor se nevaliduje (rozpracované
    /// hodnoty smí zůstat v configu), jen se doplní
    /// katalogové údaje pro přehled.
    pub fn resolve(&self) -> ResolvedRestore {
        let preset = preset_for(&self.event_key);
        let mut issues = Vec::new();
        if self.enabled {
            if self.event_key.trim().is_empty() {
                issues.push("event_restore: chybí event_key z katalogu eventů".to_owned());
            } else if preset.is_none() {
                issues.push(format!(
                    "event_restore: event_key {:?} není v katalogu historických eventů",
                    self.event_key.trim()
                ));
            }
            if self.restore_start <= 0 {
                issues.push(
                    "event_restore: restore_start musí být reálný unix čas začátku okna".to_owned(),
                );
            }
            if self.duration_secs < 0 || self.duration_secs > MAX_DURATION_SECS {
                issues.push(
                    "event_restore: duration_secs smí být 0 (z katalogu) až 366 dní".to_owned(),
                );
            }
            if self.reference_time < 0 {
                issues.push("event_restore: reference_time nesmí být záporný".to_owned());
            }
            if self.acts.len() > MAX_ACTS {
                issues.push(format!("event_restore: nejvýš {MAX_ACTS} aktů"));
            }
            if self.prize_track.len() > MAX_PRIZE_TRACK {
                issues.push(format!(
                    "event_restore: nejvýš {MAX_PRIZE_TRACK} prahů prize tracku"
                ));
            }
            if self.gameplay_overrides.len() > MAX_GAMEPLAY_OVERRIDES {
                issues.push(format!(
                    "event_restore: nejvýš {MAX_GAMEPLAY_OVERRIDES} gameplay_overrides"
                ));
            }
            check_text(&mut issues, "name", &self.name, MAX_TEXT_CHARS);
            let package = self.title_screen_package.trim();
            if !package.is_empty()
                && (package.starts_with('/')
                    || package.contains('\\')
                    || package
                        .split('/')
                        .any(|part| part.is_empty() || part == "." || part == ".."))
            {
                issues.push(
                    "event_restore: title_screen_package musí být relativní DLC cesta bez .."
                        .to_owned(),
                );
            }
            check_text(
                &mut issues,
                "title_screen_package",
                package,
                MAX_VALUE_CHARS,
            );
        }

        let reference_time = if self.reference_time > 0 {
            self.reference_time
        } else {
            preset.map_or(0, |preset| preset.start)
        };
        let duration_secs = if self.duration_secs > 0 {
            self.duration_secs
        } else {
            preset.map_or(0, |preset| preset.end - preset.start)
        };
        if self.enabled && duration_secs <= 0 {
            issues.push("event_restore: délka okna není známá, zadej duration_secs".to_owned());
        }
        if self.enabled && reference_time <= 0 {
            issues
                .push("event_restore: referenční čas není známý, zadej reference_time".to_owned());
        }

        let acts = if self.acts.is_empty() {
            preset
                .map(|preset| {
                    preset
                        .acts
                        .iter()
                        .map(|(name, starts_at)| EventAct {
                            name: (*name).to_owned(),
                            starts_at: *starts_at,
                            ..EventAct::default()
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            self.acts.clone()
        };
        if self.enabled {
            let mut previous: Option<i64> = None;
            for act in &acts {
                if act.name.trim().is_empty() || act.starts_at <= 0 {
                    issues.push(
                        "event_restore: každý akt musí mít name a starts_at (historický čas)"
                            .to_owned(),
                    );
                    break;
                }
                if previous.is_some_and(|prev| act.starts_at <= prev) {
                    issues.push(
                        "event_restore: akty musí být seřazené podle starts_at vzestupně"
                            .to_owned(),
                    );
                    break;
                }
                previous = Some(act.starts_at);
            }
            let mut previous_threshold: Option<i64> = None;
            for entry in &self.prize_track {
                if entry.threshold < 0 {
                    issues.push("event_restore: práh prize tracku nesmí být záporný".to_owned());
                    break;
                }
                if previous_threshold.is_some_and(|prev| entry.threshold <= prev) {
                    issues.push(
                        "event_restore: prahy prize tracku musí růst (každý další vyšší)"
                            .to_owned(),
                    );
                    break;
                }
                previous_threshold = Some(entry.threshold);
            }
            for entry in &self.prize_track {
                check_text(&mut issues, "prize_track name", &entry.name, MAX_TEXT_CHARS);
                check_text(
                    &mut issues,
                    "prize_track currency",
                    &entry.currency,
                    MAX_TEXT_CHARS,
                );
            }
        }

        let mut gameplay_overrides = Vec::new();
        if self.enabled {
            for act in &self.acts {
                collect_gameplay(
                    &mut issues,
                    &mut gameplay_overrides,
                    &format!("akt {:?}", act.name),
                    &act.gameplay_name,
                    &act.gameplay_value,
                );
            }
            for entry in &self.prize_track {
                collect_gameplay(
                    &mut issues,
                    &mut gameplay_overrides,
                    &format!("prize track {:?}", entry.name),
                    &entry.gameplay_name,
                    &entry.gameplay_value,
                );
            }
            for item in &self.gameplay_overrides {
                collect_gameplay(
                    &mut issues,
                    &mut gameplay_overrides,
                    "gameplay_overrides",
                    &item.name,
                    &item.value,
                );
            }
        }

        ResolvedRestore {
            enabled: self.enabled,
            issues,
            event_key: preset.map_or_else(
                || self.event_key.trim().to_owned(),
                |preset| preset.key.to_owned(),
            ),
            name: if self.name.trim().is_empty() {
                preset.map_or_else(String::new, |preset| preset.name.to_owned())
            } else {
                self.name.trim().to_owned()
            },
            internal_name: preset
                .map_or_else(String::new, |preset| preset.internal_name.to_owned()),
            restore_start: self.restore_start,
            restore_end: self.restore_start.saturating_add(duration_secs),
            reference_time,
            offset_secs: self.offset_secs,
            duration_secs,
            catalog_start: preset.map(|preset| preset.start),
            catalog_end: preset.map(|preset| preset.end),
            acts,
            prize_track: self.prize_track.clone(),
            gameplay_overrides,
            title_screen_package: self.title_screen_package.trim().to_owned(),
            title_screen_policy: self.title_screen_policy,
        }
    }
}

impl ResolvedRestore {
    pub fn state(&self, now: i64) -> RestoreState {
        if !self.enabled {
            RestoreState::Disabled
        } else if !self.issues.is_empty() {
            RestoreState::Invalid
        } else if now < self.restore_start {
            RestoreState::Upcoming
        } else if now < self.restore_end {
            RestoreState::Active
        } else {
            RestoreState::Ended
        }
    }

    pub fn is_active(&self, now: i64) -> bool {
        self.state(now) == RestoreState::Active
    }

    /// Herní čas eventu (unix sekundy) pro reálný čas
    /// `now`; počítá se i mimo okno (přehled), aktivitu
    /// určuje [`Self::state`].
    pub fn event_time_secs(&self, now: i64) -> i64 {
        self.reference_time
            .saturating_add(now.saturating_sub(self.restore_start))
            .saturating_add(self.offset_secs)
    }

    /// Herní čas v milisekundách pro lobby/time; milisekundová
    /// část reálného času se zachová, aby čas plynule běžel.
    pub fn event_time_ms(&self, now_ms: i64) -> i64 {
        let shift_ms = self
            .reference_time
            .saturating_add(self.offset_secs)
            .saturating_sub(self.restore_start)
            .saturating_mul(1000);
        now_ms.saturating_add(shift_ms)
    }

    /// Leží herní čas uvnitř katalogového okna eventu?
    /// `None`, když katalog okno nezná. Mimo okno klient
    /// event nejspíš neuvidí, i když restore běží.
    pub fn event_time_in_catalog_window(&self, now: i64) -> Option<bool> {
        let (start, end) = (self.catalog_start?, self.catalog_end?);
        let event_time = self.event_time_secs(now);
        Some(start <= event_time && event_time < end)
    }

    /// Akt platný v herním čase `now` a následující akt.
    pub fn current_and_next_act(&self, now: i64) -> (Option<&EventAct>, Option<&EventAct>) {
        let event_time = self.event_time_secs(now);
        let current = self
            .acts
            .iter()
            .rev()
            .find(|act| act.starts_at <= event_time);
        let next = self.acts.iter().find(|act| act.starts_at > event_time);
        (current, next)
    }

    /// Má se právě teď potlačit vestavěný Eden title
    /// screen mod, aby se nepral s eventovým?
    pub fn suppress_eden_title_screen(&self, now: i64) -> bool {
        self.is_active(now) && self.title_screen_policy == TitleScreenPolicy::Event
    }

    /// Který title screen se očekává: `event` (z DLC
    /// menu balíčků), `eden` (vestavěný mod) nebo
    /// `original` (původní DLC bez modu). Jen diagnostika,
    /// vizuální ověření v klientovi nenahrazuje.
    pub fn expected_title_screen(&self, now: i64, eden_title_mod_active: bool) -> &'static str {
        if self.is_active(now) {
            match self.title_screen_policy {
                TitleScreenPolicy::Event => "event",
                TitleScreenPolicy::Eden if eden_title_mod_active => "eden",
                TitleScreenPolicy::Eden => "original",
            }
        } else if eden_title_mod_active {
            "eden"
        } else {
            "original"
        }
    }

    /// Checklist obnovy eventu podle zkušeností
    /// z historických eventů (akty, prize track,
    /// rush/spawn rates, úklid po eventu, title
    /// screen). Server hodnotí jen to, co vidí
    /// v deskriptoru; položky `manual` musí
    /// provozovatel ověřit ve svých DLC datech
    /// a v reálném klientovi, server gamescript
    /// sémantiku nehádá. Stav: `ok`, `warn`,
    /// `missing`, `manual`.
    pub fn checklist(&self, now: i64, eden_title_mod_active: bool) -> Vec<ChecklistItem> {
        let item = |key: &'static str, status: &'static str, detail: String| ChecklistItem {
            key,
            status,
            detail,
        };
        if !self.enabled {
            return vec![item(
                "descriptor",
                "missing",
                "event restore je vypnuté".to_owned(),
            )];
        }
        let mut items = Vec::new();
        items.push(if self.issues.is_empty() {
            item("descriptor", "ok", "deskriptor je platný".to_owned())
        } else {
            item(
                "descriptor",
                "missing",
                format!("deskriptor má chyby: {}", self.issues.join("; ")),
            )
        });
        items.push(match self.event_time_in_catalog_window(now) {
            Some(true) => item(
                "catalog_window",
                "ok",
                "herní čas leží v katalogovém okně eventu".to_owned(),
            ),
            Some(false) => item(
                "catalog_window",
                "warn",
                "herní čas je mimo katalogové okno, klient event nejspíš neuvidí".to_owned(),
            ),
            None => item(
                "catalog_window",
                "manual",
                "katalog okno eventu nezná, ověř herní čas ručně".to_owned(),
            ),
        });
        let acts_with_gameplay = self
            .acts
            .iter()
            .filter(|act| !act.gameplay_name.trim().is_empty())
            .count();
        items.push(if self.acts.is_empty() {
            item("acts", "missing", "chybí data aktů".to_owned())
        } else if acts_with_gameplay == 0 {
            item(
                "acts",
                "warn",
                format!(
                    "{} aktů jen v přehledu, bez gameplay položek se klientovi neposílají",
                    self.acts.len()
                ),
            )
        } else {
            item(
                "acts",
                "ok",
                format!(
                    "{} aktů, z toho {acts_with_gameplay} s gameplay položkou",
                    self.acts.len()
                ),
            )
        });
        let prize_with_gameplay = self
            .prize_track
            .iter()
            .filter(|entry| !entry.gameplay_name.trim().is_empty())
            .count();
        items.push(if self.prize_track.is_empty() {
            item(
                "prize_track",
                "missing",
                "chybí prahy prize tracku".to_owned(),
            )
        } else if prize_with_gameplay == 0 {
            item(
                "prize_track",
                "warn",
                format!(
                    "{} prahů jen v přehledu, bez gameplay položek se klientovi neposílají",
                    self.prize_track.len()
                ),
            )
        } else {
            item(
                "prize_track",
                "ok",
                format!(
                    "{} prahů, z toho {prize_with_gameplay} s gameplay položkou",
                    self.prize_track.len()
                ),
            )
        });
        let rate_names: Vec<&str> = self
            .gameplay_overrides
            .iter()
            .map(|entry| entry.name.as_str())
            .filter(|name| {
                let lower = name.to_ascii_lowercase();
                lower.contains("rush") || lower.contains("spawn")
            })
            .collect();
        items.push(if rate_names.is_empty() {
            item(
                "rush_spawn_rates",
                "manual",
                "rush/spawn rates nejsou v gameplay položkách, ověř je v DLC datech eventu"
                    .to_owned(),
            )
        } else {
            item(
                "rush_spawn_rates",
                "ok",
                format!("gameplay položky rates: {}", rate_names.join(", ")),
            )
        });
        items.push(item(
            "shop_cleanup",
            "manual",
            "po eventu ověř úklid obchodu: bundle a kategorie eventu mají z obchodu zmizet"
                .to_owned(),
        ));
        items.push(item(
            "quest_cleanup",
            "manual",
            "po eventu ověř úklid questů eventu a že nezůstávají nedokončitelné questy".to_owned(),
        ));
        items.push(item(
            "past_event_items",
            "manual",
            "ověř přesun předmětů z minulých eventů do Past Event Items".to_owned(),
        ));
        items.push(match self.title_screen_policy {
            TitleScreenPolicy::Event if self.title_screen_package.is_empty() => item(
                "title_screen",
                "warn",
                "politika event, ale chybí title_screen_package pro diagnostiku".to_owned(),
            ),
            TitleScreenPolicy::Event => item(
                "title_screen",
                "ok",
                format!(
                    "politika event, balíček {}, očekávaný title screen {}",
                    self.title_screen_package,
                    self.expected_title_screen(now, eden_title_mod_active)
                ),
            ),
            TitleScreenPolicy::Eden => item(
                "title_screen",
                "warn",
                "politika eden: Eden title screen se může prát s eventovým".to_owned(),
            ),
        });
        items
    }

    /// Přehled pro dashboard API a CLI (JSON). Bez
    /// tajemství; gameplay hodnoty jsou provozovatelova
    /// herní data, v přehledu se ukazují jen názvy položek.
    pub fn status_json(&self, now: i64, eden_title_mod_active: bool) -> serde_json::Value {
        let (current_act, next_act) = self.current_and_next_act(now);
        let act_json = |act: Option<&EventAct>| {
            act.map(|act| {
                serde_json::json!({
                    "name": act.name,
                    "startsAt": act.starts_at,
                })
            })
        };
        serde_json::json!({
            "enabled": self.enabled,
            "state": self.state(now).as_str(),
            "issues": self.issues,
            "eventKey": self.event_key,
            "name": self.name,
            "internalName": self.internal_name,
            "restoreStart": self.restore_start,
            "restoreEnd": self.restore_end,
            "referenceTime": self.reference_time,
            "offsetSecs": self.offset_secs,
            "durationSecs": self.duration_secs,
            "catalogStart": self.catalog_start,
            "catalogEnd": self.catalog_end,
            "eventTimeSecs": self.event_time_secs(now),
            "eventTimeInCatalogWindow": self.event_time_in_catalog_window(now),
            "currentAct": act_json(current_act),
            "nextAct": act_json(next_act),
            "acts": self.acts.iter().map(|act| serde_json::json!({
                "name": act.name,
                "startsAt": act.starts_at,
                "gameplayName": act.gameplay_name,
            })).collect::<Vec<_>>(),
            "prizeTrack": self.prize_track.iter().map(|entry| serde_json::json!({
                "name": entry.name,
                "threshold": entry.threshold,
                "currency": entry.currency,
                "gameplayName": entry.gameplay_name,
            })).collect::<Vec<_>>(),
            "gameplayOverrideNames": self.gameplay_overrides.iter()
                .map(|item| item.name.clone()).collect::<Vec<_>>(),
            "checklist": self.checklist(now, eden_title_mod_active).iter().map(|item| serde_json::json!({
                "key": item.key,
                "status": item.status,
                "detail": item.detail,
            })).collect::<Vec<_>>(),
            "titleScreen": {
                "policy": self.title_screen_policy.as_str(),
                "package": self.title_screen_package,
                "expected": self.expected_title_screen(now, eden_title_mod_active),
                "edenModSuppressed": self.suppress_eden_title_screen(now),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor() -> EventRestoreConfig {
        // abartfuture je v katalogu: start 1723042860,
        // konec 1726671600, 4 akty.
        EventRestoreConfig {
            enabled: true,
            event_key: "abartfuture".to_owned(),
            restore_start: 1_800_000_000,
            ..EventRestoreConfig::default()
        }
    }

    #[test]
    fn catalog_defaults_and_active_window() {
        let resolved = descriptor().resolve();
        assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
        assert_eq!(resolved.name, "A Bart Future");
        assert_eq!(resolved.internal_name, "ABartFuture");
        assert_eq!(resolved.reference_time, 1_723_042_860);
        assert_eq!(resolved.duration_secs, 1_726_671_600 - 1_723_042_860);
        assert_eq!(resolved.acts.len(), 4);
        // Hranice okna: začátek včetně, konec výlučný.
        assert_eq!(resolved.state(1_799_999_999), RestoreState::Upcoming);
        assert_eq!(resolved.state(1_800_000_000), RestoreState::Active);
        assert_eq!(
            resolved.state(resolved.restore_end - 1),
            RestoreState::Active
        );
        assert_eq!(resolved.state(resolved.restore_end), RestoreState::Ended);
        // Herní čas běží stejně rychle jako reálný.
        assert_eq!(resolved.event_time_secs(1_800_000_000), 1_723_042_860);
        assert_eq!(
            resolved.event_time_secs(1_800_000_000 + 86_400),
            1_723_042_860 + 86_400
        );
        assert_eq!(resolved.event_time_ms(1_800_000_000_123), 1_723_042_860_123);
        assert_eq!(
            resolved.event_time_in_catalog_window(1_800_000_000),
            Some(true)
        );
    }

    #[test]
    fn reference_time_and_offset_shift_event_clock() {
        let mut config = descriptor();
        config.reference_time = 1_723_042_860 + 7 * 86_400;
        config.offset_secs = -3600;
        config.duration_secs = 14 * 86_400;
        let resolved = config.resolve();
        assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
        assert_eq!(
            resolved.event_time_secs(1_800_000_000),
            1_723_042_860 + 7 * 86_400 - 3600
        );
        assert_eq!(resolved.restore_end, 1_800_000_000 + 14 * 86_400);
        // Posun před začátek katalogového okna se hlásí.
        config.offset_secs = -30 * 86_400;
        let resolved = config.resolve();
        assert_eq!(
            resolved.event_time_in_catalog_window(1_800_000_000),
            Some(false)
        );
        // Po týdnu herního času platí druhý akt z katalogu.
        let resolved = descriptor().resolve();
        let (current, next) = resolved.current_and_next_act(1_800_000_000 + 10 * 86_400);
        assert_eq!(current.unwrap().name, "Act 2");
        assert_eq!(next.unwrap().name, "Act 3");
    }

    #[test]
    fn invalid_descriptor_never_activates() {
        let mut config = descriptor();
        config.event_key = "neexistujici-event".to_owned();
        let resolved = config.resolve();
        assert_eq!(resolved.state(1_800_000_000), RestoreState::Invalid);
        assert!(!resolved.issues.is_empty());

        let mut config = descriptor();
        config.restore_start = 0;
        assert_eq!(config.resolve().state(1_800_000_000), RestoreState::Invalid);

        // Vypnutý deskriptor se nevaliduje a nikdy neběží.
        let mut config = descriptor();
        config.enabled = false;
        config.event_key = "neexistujici-event".to_owned();
        let resolved = config.resolve();
        assert!(resolved.issues.is_empty());
        assert_eq!(resolved.state(1_800_000_000), RestoreState::Disabled);
    }

    #[test]
    fn acts_prize_track_and_gameplay_overrides() {
        let mut config = descriptor();
        config.acts = vec![
            EventAct {
                name: "Act 1".to_owned(),
                starts_at: 1_723_042_860,
                gameplay_name: "Example_GameConfig:Dates:ActOne".to_owned(),
                gameplay_value: "2024-08-07 8:00".to_owned(),
            },
            EventAct {
                name: "Act 2".to_owned(),
                starts_at: 1_723_820_460,
                ..EventAct::default()
            },
        ];
        config.prize_track = vec![
            PrizeTrackEntry {
                name: "První cena".to_owned(),
                threshold: 100,
                currency: "event currency".to_owned(),
                ..PrizeTrackEntry::default()
            },
            PrizeTrackEntry {
                name: "Druhá cena".to_owned(),
                threshold: 500,
                gameplay_name: "Example_GameConfig:PrizeTrack:Second".to_owned(),
                gameplay_value: "500".to_owned(),
                ..PrizeTrackEntry::default()
            },
        ];
        config.gameplay_overrides = vec![GameplayOverride {
            name: "Example_GameConfig:MTX:Enabled".to_owned(),
            value: "0".to_owned(),
        }];
        let resolved = config.resolve();
        assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
        let names: Vec<&str> = resolved
            .gameplay_overrides
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "Example_GameConfig:Dates:ActOne",
                "Example_GameConfig:PrizeTrack:Second",
                "Example_GameConfig:MTX:Enabled",
            ]
        );
        let status = resolved.status_json(1_800_000_000, true);
        assert_eq!(status["state"], "active");
        assert_eq!(status["prizeTrack"][1]["threshold"], 500);
        assert_eq!(status["currentAct"]["name"], "Act 1");

        // Klesající prahy a duplicitní gameplay klíč jsou chyba.
        config.prize_track[1].threshold = 50;
        assert!(!config.resolve().issues.is_empty());
        config.prize_track[1].threshold = 500;
        config.gameplay_overrides[0].name = "Example_GameConfig:Dates:ActOne".to_owned();
        assert!(!config.resolve().issues.is_empty());
        // Poloviční gameplay dvojice je chyba.
        config.gameplay_overrides[0].name = "Example_GameConfig:MTX:Enabled".to_owned();
        config.acts[1].gameplay_name = "Example_GameConfig:Dates:ActTwo".to_owned();
        assert!(!config.resolve().issues.is_empty());
    }

    #[test]
    fn checklist_covers_acts_prize_rates_cleanup_and_title_screen() {
        // Vypnuté restore: jediná položka missing.
        let mut config = descriptor();
        config.enabled = false;
        let items = config.resolve().checklist(1_800_000_000, true);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].status, "missing");

        // Katalogové akty bez gameplay a bez prize tracku.
        let items = descriptor().resolve().checklist(1_800_000_000, true);
        let by_key = |key: &str| items.iter().find(|item| item.key == key).unwrap();
        assert_eq!(by_key("descriptor").status, "ok");
        assert_eq!(by_key("catalog_window").status, "ok");
        assert_eq!(by_key("acts").status, "warn");
        assert_eq!(by_key("prize_track").status, "missing");
        assert_eq!(by_key("rush_spawn_rates").status, "manual");
        assert_eq!(by_key("shop_cleanup").status, "manual");
        assert_eq!(by_key("quest_cleanup").status, "manual");
        assert_eq!(by_key("past_event_items").status, "manual");
        assert_eq!(by_key("title_screen").status, "warn");

        // Úplný deskriptor: akty, prize track, rates
        // i title screen balíček jsou ok.
        let mut config = descriptor();
        config.acts = vec![EventAct {
            name: "Act 1".to_owned(),
            starts_at: 1_723_042_860,
            gameplay_name: "Example_GameConfig:Dates:ActOne".to_owned(),
            gameplay_value: "2024-08-07 8:00".to_owned(),
        }];
        config.prize_track = vec![PrizeTrackEntry {
            name: "První cena".to_owned(),
            threshold: 100,
            gameplay_name: "Example_GameConfig:PrizeTrack:First".to_owned(),
            gameplay_value: "100".to_owned(),
            ..PrizeTrackEntry::default()
        }];
        config.gameplay_overrides = vec![
            GameplayOverride {
                name: "Example_GameConfig:RushRate".to_owned(),
                value: "1".to_owned(),
            },
            GameplayOverride {
                name: "Example_GameConfig:SpawnRate".to_owned(),
                value: "2".to_owned(),
            },
        ];
        config.title_screen_package = "4_69_EventMenu-iphone.zip".to_owned();
        let resolved = config.resolve();
        assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
        let items = resolved.checklist(1_800_000_000, true);
        let by_key = |key: &str| items.iter().find(|item| item.key == key).unwrap();
        assert_eq!(by_key("acts").status, "ok");
        assert_eq!(by_key("prize_track").status, "ok");
        assert_eq!(by_key("rush_spawn_rates").status, "ok");
        assert_eq!(by_key("title_screen").status, "ok");
        // Checklist je i v JSON přehledu pro dashboard.
        let status = resolved.status_json(1_800_000_000, true);
        assert_eq!(status["checklist"].as_array().unwrap().len(), items.len());
        assert_eq!(status["checklist"][0]["key"], "descriptor");
    }

    #[test]
    fn title_screen_policy_matrix() {
        let resolved = descriptor().resolve();
        let active = 1_800_000_000;
        let before = active - 1;
        // Výchozí politika: během restore eventový title
        // screen a Eden mod se potlačí, mimo okno Eden.
        assert!(resolved.suppress_eden_title_screen(active));
        assert!(!resolved.suppress_eden_title_screen(before));
        assert_eq!(resolved.expected_title_screen(active, true), "event");
        assert_eq!(resolved.expected_title_screen(before, true), "eden");
        assert_eq!(resolved.expected_title_screen(before, false), "original");

        let mut config = descriptor();
        config.title_screen_policy = TitleScreenPolicy::Eden;
        let resolved = config.resolve();
        assert!(!resolved.suppress_eden_title_screen(active));
        assert_eq!(resolved.expected_title_screen(active, true), "eden");
        assert_eq!(resolved.expected_title_screen(active, false), "original");
    }
}
