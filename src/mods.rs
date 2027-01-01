//! Mody: volitelné přepsání vybraných DLC komponent.
//!
//! Každý mod je podsložka adresáře `mods_directory` s manifestem
//! `mod.toml` a soubory pod `dlc/`, které zrcadlí relativní cesty
//! DLC (např. `mods/muj-mod/dlc/Gamescripts-r1.zip` přepíše
//! `/dlc/Gamescripts-r1.zip`). Override má přednost před lokálním
//! DLC i upstreamem, původní DLC se nikdy nemění. Vypnuté mody
//! (`mods_enabled = false`, výchozí) chování serveru nemění:
//! index se sice načte pro dashboard, ale nic se z něj neservíruje.
//!
//! Vestavěný title screen mod Project Eden se při zapnutí
//! `mods_enabled` sám nainstaluje a zapne (stačí zapnout
//! mods); samostatné vypnutí v dashboardu se pamatuje
//! opt-out markerem a opětovné zapnutí mods ho nepřepíše.
//! Vypnutí `mods_enabled` přestane servírovat všechny mody
//! včetně title screenu.
//!
//! Bezpečnost: povolené jsou jen bezpečné relativní cesty
//! a přípony herních DLC komponent; config, data, databáze,
//! města, tokeny ani spustitelné soubory přepsat nejdou.
//! Symlinky vedoucí ven z mods složky (resp. ven z vlastního
//! modu) se ignorují a zip balíčky se při indexaci kontrolují
//! proti zip bombě (počet položek, rozbalená velikost, poměr).
//! Neplatný soubor modu se ignoruje a zaloguje, server kvůli
//! němu nespadne.
//!
//! Dávka 2: manifest v2 (`manifest_version = 2`) umí cílové
//! balíčky (`targets`), rozsah revizí DLC
//! (`dlc_revision_min`/`dlc_revision_max`), závislosti
//! (`dependencies`) a generování override DLC indexů pro
//! libovolný balíček včetně náhledu změn
//! (`generate_index_overrides = true`, jen na výslovnou
//! volbu provozovatele; náhled bez generování dá příkaz
//! `mods preview`). Menu definice procházejí varovným
//! linterem a `.rgb` grafikou validací sidecarů
//! (viz [`crate::dlc_tools`]); varování mod nezneplatní.
//! Whitelist přípon zahrnuje i `.mno`, `.btp`, `.bga`
//! a `.wav` (nejvýš 64 MiB, musí začínat RIFF/WAVE).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Obsah `mods/README.txt` (vytvoří se při startu, pokud chybí;
/// stejný soubor je i v repozitáři, hlídá to test).
pub const README_TEXT: &str = "\
Sem patří mody: každá podsložka je jeden mod s manifestem mod.toml
(name, version, description, priority, enabled; manifest v2 navíc
targets, dlc_revision_min/max, dependencies,
generate_index_overrides) a soubory pod dlc/,
které zrcadlí relativní cesty DLC a přepíšou je (menu/title screen
balíčky, ikony, gamescripts). Původní DLC se nemění.
Mody jsou výchozí vypnuté: zapni mods_enabled = true v config.toml
(nebo v admin dashboardu v sekci Mody). Vestavěný title screen
mod Project Eden se pak sám nainstaluje a zapne; samostatně ho
jde vypnout v dashboardu a volba se pamatuje. Vyšší priority vyhrává,
při shodě rozhoduje abecední pořadí složky. Mod nesmí přepsat
config, data, databázi, města, tokeny ani spustitelné soubory.
Detail: docs/mods.md. Tento soubor můžeš smazat.

--- English ---
Mods go here: each subfolder is one mod with a mod.toml manifest
(name, version, description, priority, enabled; manifest v2 also
targets, dlc_revision_min/max, dependencies,
generate_index_overrides) and files under dlc/
that mirror DLC relative paths and override them (menu/title screen
packages, icons, gamescripts). The original DLC is never changed.
Mods are off by default: set mods_enabled = true in config.toml
(or use the Mods section of the admin dashboard). The built-in
Project Eden title screen mod then installs and enables itself;
it can be disabled separately in the dashboard and that choice
is remembered. Higher priority
wins; ties are broken by folder name. A mod cannot override the
config, data, database, towns, tokens or executable files.
Details: docs/mods.md. You can delete this file.
";

/// Povolené přípony override souborů (herní DLC komponenty).
const ALLOWED_EXTENSIONS: [&str; 19] = [
    "zip", "xml", "txt", "json", "rgb", "bcell", "bsv2", "bsv3", "png", "jpg", "jpeg", "webp",
    "mnt", "mns", "svg", "mno", "btp", "bga", "wav",
];

/// Největší `.wav` override (zvuky menu/efektů; delší
/// hudba do modu nepatří a klient ji stahuje jako balíček).
const MAX_WAV_BYTES: u64 = 64 * 1024 * 1024;

/// Přípony, které nesmí být ani uvnitř override zip balíčku
/// (spustitelné soubory, config, databáze, města, měna).
const FORBIDDEN_ZIP_EXTENSIONS: [&str; 24] = [
    "exe", "dll", "so", "dylib", "sh", "bat", "cmd", "ps1", "com", "msi", "apk", "jar", "toml",
    "db", "sqlite", "sqlite3", "land", "currency", "keystore", "pem", "key", "p12", "pfx", "der",
];

/// První složka relativní DLC cesty, kterou mod nesmí přepsat.
const FORBIDDEN_FIRST_COMPONENTS: [&str; 8] = [
    "config",
    "configs",
    "data",
    "directions",
    "backups",
    "mods",
    "cache",
    "logs",
];

/// Největší override soubor (stejný strop jako DLC z upstreamu).
const MAX_MOD_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Nejvíc položek v override zip balíčku.
const MAX_ZIP_ENTRIES: usize = 10_000;
/// Největší celková rozbalená velikost override zip balíčku.
const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Nejvíc override souborů v jednom modu.
const MAX_MOD_FILES: usize = 10_000;
/// Nejhlubší zanoření override cest pod `dlc/`.
const MAX_MOD_DEPTH: usize = 16;

/// Manifest modu (`mod.toml` v jeho složce).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModManifest {
    /// Zobrazovaný název modu (povinný, neprázdný).
    pub name: String,
    /// Verze modu (jen informativní).
    pub version: String,
    /// Popis modu (jen informativní).
    pub description: String,
    /// Priorita při konfliktu: vyšší vyhrává, při shodě
    /// rozhoduje abecední pořadí názvu složky.
    pub priority: i64,
    /// Zapnutý mod (výchozí true); přepíná i dashboard,
    /// který hodnotu uloží zpět do manifestu.
    pub enabled: bool,
    /// Verze formátu manifestu: 1 (výchozí) nebo 2.
    /// Pole v2 níže vyžadují `manifest_version = 2`.
    pub manifest_version: u32,
    /// Cílové balíčky/cesty, které mod smí přepsat
    /// (vzory s `*`/`**`, např. `**/SystemMenus-*.zip`).
    /// Prázdné = bez omezení; soubor mimo cíle se
    /// neservíruje a ohlásí se jako varování.
    pub targets: Vec<String>,
    /// Nejnižší revize DLC, pro kterou je mod určený
    /// (revize balíčku `-rNNNNN` z indexu provozovatele).
    pub dlc_revision_min: Option<u64>,
    /// Nejvyšší revize DLC, pro kterou je mod určený.
    pub dlc_revision_max: Option<u64>,
    /// Složky/názvy modů, které musí být zapnuté a platné,
    /// jinak se tento mod neservíruje.
    pub dependencies: Vec<String>,
    /// Generovat override DLC indexů (velikost v KB, Version +1)
    /// pro override balíčky modu a ukazovat náhled změn.
    /// Výchozí false: jen na výslovnou volbu provozovatele.
    pub generate_index_overrides: bool,
}

impl Default for ModManifest {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: String::new(),
            description: String::new(),
            priority: 0,
            enabled: true,
            manifest_version: 1,
            targets: Vec::new(),
            dlc_revision_min: None,
            dlc_revision_max: None,
            dependencies: Vec::new(),
            generate_index_overrides: false,
        }
    }
}

impl ModManifest {
    /// Sémantická validace manifestu; chyba = neplatný mod.
    fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("manifest nemá vyplněné name".to_owned());
        }
        if self.name.chars().count() > 128 {
            return Err("name v manifestu je delší než 128 znaků".to_owned());
        }
        if self.version.chars().count() > 64 {
            return Err("version v manifestu je delší než 64 znaků".to_owned());
        }
        if self.description.chars().count() > 1024 {
            return Err("description v manifestu je delší než 1024 znaků".to_owned());
        }
        if !(-100_000..=100_000).contains(&self.priority) {
            return Err("priority v manifestu je mimo rozsah -100000..100000".to_owned());
        }
        if !matches!(self.manifest_version, 1 | 2) {
            return Err("manifest_version musí být 1 nebo 2".to_owned());
        }
        let uses_v2 = !self.targets.is_empty()
            || self.dlc_revision_min.is_some()
            || self.dlc_revision_max.is_some()
            || !self.dependencies.is_empty()
            || self.generate_index_overrides;
        if uses_v2 && self.manifest_version != 2 {
            return Err(
                "targets/dlc_revision_*/dependencies/generate_index_overrides vyžadují manifest_version = 2"
                    .to_owned(),
            );
        }
        if self.targets.len() > 64
            || self
                .targets
                .iter()
                .any(|target| !crate::dlc_tools::valid_target_pattern(target))
        {
            return Err("neplatný vzor v targets (relativní cesta s */**, bez ..)".to_owned());
        }
        if let (Some(min), Some(max)) = (self.dlc_revision_min, self.dlc_revision_max)
            && min > max
        {
            return Err("dlc_revision_min je větší než dlc_revision_max".to_owned());
        }
        if self.dependencies.len() > 32
            || self
                .dependencies
                .iter()
                .any(|dep| dep.trim().is_empty() || dep.chars().count() > 128)
        {
            return Err("neplatná dependencies v manifestu".to_owned());
        }
        Ok(())
    }
}

/// Jeden mod v indexu (pro dashboard).
#[derive(Debug, Clone, Serialize)]
pub struct ModInfo {
    /// Název složky modu v mods adresáři.
    pub folder: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub priority: i64,
    /// `enabled` z manifestu.
    pub enabled: bool,
    /// Manifest je platný (jinak se mod nikdy neservíruje).
    pub valid: bool,
    /// Důvod neplatnosti manifestu/složky, pokud je.
    pub error: Option<String>,
    /// Všechny platné override cesty (relativně k DLC).
    pub overrides: Vec<String>,
    /// Override cesty, které tento mod skutečně vyhrává
    /// a servírují se z něj (jen zapnuté mody při zapnutých
    /// modech celkově).
    pub active_overrides: Vec<String>,
    /// Ignorované soubory modu s důvodem (`cesta: důvod`).
    pub invalid_files: Vec<String>,
    /// Vestavěný mod serveru (title screen): při zapnutých
    /// mods se sám nainstaluje a zapne, dashboard to ukazuje.
    pub builtin: bool,
    /// Verze manifestu (1/2).
    pub manifest_version: u32,
    /// Cílové balíčky z manifestu v2.
    pub targets: Vec<String>,
    /// Závislosti z manifestu v2.
    pub dependencies: Vec<String>,
    pub dlc_revision_min: Option<u64>,
    pub dlc_revision_max: Option<u64>,
    /// Generování override indexů zapnuté v manifestu v2.
    pub generate_index_overrides: bool,
    /// Varování linteru menu, `.rgb` validace, cílů
    /// a revizí; mod kvůli nim dál funguje.
    pub warnings: Vec<String>,
    /// Náhled změn (override indexy apod.); plní se jen
    /// při `generate_index_overrides = true`.
    pub preview: Vec<String>,
    /// Důvod, proč se zapnutý mod neservíruje (chybějící
    /// závislost, revize DLC mimo rozsah, skutečně
    /// nejednoznačný SystemMenus balíček).
    pub blocked_reason: Option<String>,
    /// Override DLC balíčky (zip mimo DLCIndex), které mod
    /// nabízí; dashboard je ukazuje zvlášť od indexů, aby
    /// bylo vidět atomickou skupinu balíček + indexy.
    pub package_overrides: Vec<String>,
    /// Override DLC indexů, které mod nabízí.
    pub index_overrides: Vec<String>,
    /// Zdroj discovery vestavěného title screen modu:
    /// cesta SystemMenus balíčku a zda existují override
    /// indexů. `None` u ostatních modů.
    pub discovery_source: Option<String>,
    /// Vestavěný SystemMenus balíček je sloučený s původním
    /// DLC balíčkem (obsahuje title screen i login menu);
    /// `Some(false)` = fallback jen s title komponentami,
    /// `None` = nejde určit / není vestavěný mod.
    pub merged_package: Option<bool>,
}

/// Konflikt: víc zapnutých modů přepisuje stejnou DLC cestu.
#[derive(Debug, Clone, Serialize)]
pub struct ModConflict {
    /// Relativní DLC cesta.
    pub path: String,
    /// Složka modu, který vyhrává.
    pub winner: String,
    /// Složky modů, které prohrály (v pořadí priority).
    pub shadowed: Vec<String>,
}

/// Atomická skupina balíček + indexy zablokovaná kvůli
/// neshodě vítězů: index popisuje jiný balíček, než by se
/// servíroval, takže se neservíruje ani balíček, ani indexy
/// skupiny a klient dostane původní DLC.
#[derive(Debug, Clone, Serialize)]
pub struct ModBlockedGroup {
    /// Cesty skupiny (balíčky a indexy), které se
    /// neservírují.
    pub paths: Vec<String>,
    /// Složky modů, které v skupině vyhrávaly jednotlivé
    /// soubory.
    pub mods: Vec<String>,
    /// Důvod zablokování pro dashboard.
    pub reason: String,
}

/// Poslední skutečné stažení override souboru klientem
/// (dashboard; aktivní override znamená jen nabídnuto,
/// ne staženo ani zobrazeno).
#[derive(Debug, Clone, Serialize)]
pub struct ModOverrideDownload {
    pub path: String,
    pub count: u64,
    pub last_seen: i64,
    pub downloads_in_window: u64,
    pub loop_active: bool,
}

/// Načtený index modů.
#[derive(Debug, Clone, Default)]
pub struct ModIndex {
    pub mods: Vec<ModInfo>,
    pub conflicts: Vec<ModConflict>,
    /// Atomické skupiny balíček + indexy zablokované
    /// kvůli neshodě vítězů.
    pub blocked_groups: Vec<ModBlockedGroup>,
    /// Vítězný override: relativní DLC cesta (s `/`) ->
    /// kanonická cesta souboru v modu.
    winners: BTreeMap<String, PathBuf>,
    /// Složka modu, ze kterého vítězný override pochází
    /// (relativní DLC cesta -> složka); potřebuje potlačení
    /// vestavěného title screen modu během event restore.
    winner_sources: BTreeMap<String, String>,
    /// Kanonický kořen mods adresáře (kontrola symlinků
    /// při servírování); `None`, když adresář neexistuje.
    canonical_root: Option<PathBuf>,
}

/// Vítězný override soubor zapnutého modu (pro town viewer
/// sprite katalog: sprity z modů mají stejnou prioritu jako
/// DLC override, tedy vítěz podle priority a složky).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveOverride {
    /// Relativní DLC cesta (`a/b.zip`) s `/`.
    pub relative: String,
    /// Kanonická cesta souboru uvnitř mods složky.
    pub path: PathBuf,
    /// Složka modu, ze kterého override pochází.
    pub folder: String,
    /// Priorita modu z manifestu.
    pub priority: i64,
}

/// Stav modů pro dashboard API.
#[derive(Debug, Clone, Serialize)]
pub struct ModsSnapshot {
    /// Celkové zapnutí modů (`mods_enabled`, živý stav).
    pub enabled: bool,
    /// Adresář modů z konfigurace.
    pub directory: String,
    /// Vestavěný Eden title screen mod se právě neservíruje,
    /// protože běží obnovený event s politikou eventového
    /// title screenu (viz `event_restore`).
    pub title_screen_suppressed: bool,
    pub mods: Vec<ModInfo>,
    pub conflicts: Vec<ModConflict>,
    /// Atomické skupiny balíček + indexy zablokované
    /// kvůli neshodě vítězů.
    pub blocked_groups: Vec<ModBlockedGroup>,
    /// Aktivní loop breaker pro override balíčky
    /// (plní dashboard API z diagnostiky stahování).
    pub loop_breaker: Vec<ModOverrideDownload>,
    /// Poslední skutečná stažení override souborů
    /// (plní dashboard API z diagnostiky stahování).
    pub last_downloads: Vec<ModOverrideDownload>,
}

struct ModsInner {
    enabled: bool,
    index: ModIndex,
    /// Potlačení vestavěného title screen modu během
    /// aktivního event restore; řídí plánovač eventů.
    title_screen_suppressed: bool,
}

/// Správce modů: drží živý stav zapnutí a index override
/// souborů. Index se načte při startu a dashboard ho umí
/// obnovit bez restartu (včetně přepnutí modů i celku).
pub struct ModsManager {
    directory: PathBuf,
    /// DLC složka pro sloučení vestavěného title screen
    /// modu s původním SystemMenus balíčkem a indexy.
    dlc_directory: PathBuf,
    inner: Mutex<ModsInner>,
}

impl ModsManager {
    /// Načte index z adresáře (chybějící adresář = prázdný
    /// index, vytvoří ho až start serveru v `main`). Při
    /// zapnutých mods se vestavěný title screen mod sám
    /// nainstaluje a zapne, pokud ho provozovatel dřív
    /// samostatně nevypnul (opt-out marker).
    pub fn new(enabled: bool, directory: PathBuf, dlc_directory: PathBuf) -> Self {
        if enabled {
            ensure_title_screen_mod(&directory, &dlc_directory);
        }
        let index = scan_mods(&directory, &dlc_directory, enabled);
        if enabled {
            tracing::info!(
                directory = %directory.display(),
                mods = index.mods.len(),
                overrides = index.winners.len(),
                conflicts = index.conflicts.len(),
                "mody zapnuté, index načten"
            );
        }
        Self {
            directory,
            dlc_directory,
            inner: Mutex::new(ModsInner {
                enabled,
                index,
                title_screen_suppressed: false,
            }),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().expect("mods mutex je otrávený").enabled
    }

    /// Zapne/vypne potlačení vestavěného Eden title screen
    /// modu: po dobu aktivního event restore s politikou
    /// `event` se jeho override (SystemMenus balíček
    /// i generované indexy najednou) neservírují, aby se
    /// Eden title screen nepral s eventovým z DLC menu
    /// balíčků a CRC v indexu sedělo s původním balíčkem.
    /// Ostatní mody se servírují dál. Vrací true při změně.
    pub fn set_title_screen_suppressed(&self, suppressed: bool) -> bool {
        let mut inner = self.inner.lock().expect("mods mutex je otrávený");
        let changed = inner.title_screen_suppressed != suppressed;
        inner.title_screen_suppressed = suppressed;
        changed
    }

    pub fn title_screen_suppressed(&self) -> bool {
        self.inner
            .lock()
            .expect("mods mutex je otrávený")
            .title_screen_suppressed
    }

    /// Servíruje se právě vestavěný Eden title screen mod
    /// (mody zapnuté, mod platný/zapnutý/neblokovaný, vyhrává
    /// aspoň jeden override a není potlačený event restore)?
    pub fn eden_title_screen_active(&self) -> bool {
        let inner = self.inner.lock().expect("mods mutex je otrávený");
        inner.enabled
            && !inner.title_screen_suppressed
            && inner.index.mods.iter().any(|module| {
                module.folder == crate::title_screen_mod::MOD_FOLDER
                    && module.valid
                    && module.enabled
                    && module.blocked_reason.is_none()
                    && !module.active_overrides.is_empty()
            })
    }

    /// Živě zapne/vypne mody jako celek a přepočítá index
    /// (perzistenci do configu řeší volající dashboard).
    /// Zapnutí samo nainstaluje a zapne vestavěný title
    /// screen mod (kromě pamatovaného opt-outu); vypnutí
    /// přestane servírovat všechny mody včetně něj.
    pub fn set_enabled(&self, enabled: bool) {
        if enabled {
            ensure_title_screen_mod(&self.directory, &self.dlc_directory);
        }
        let index = scan_mods(&self.directory, &self.dlc_directory, enabled);
        let mut inner = self.inner.lock().expect("mods mutex je otrávený");
        inner.enabled = enabled;
        inner.index = index;
    }

    /// Obnoví index z disku bez restartu; vrací nový stav.
    /// Při zapnutých mods zároveň obnoví vestavěný title
    /// screen mod (sloučení s aktuálním DLC/indexy).
    pub fn reload(&self) -> ModsSnapshot {
        let enabled = self.is_enabled();
        if enabled {
            ensure_title_screen_mod(&self.directory, &self.dlc_directory);
        }
        let index = scan_mods(&self.directory, &self.dlc_directory, enabled);
        {
            let mut inner = self.inner.lock().expect("mods mutex je otrávený");
            inner.index = index;
        }
        self.snapshot()
    }

    pub fn snapshot(&self) -> ModsSnapshot {
        let inner = self.inner.lock().expect("mods mutex je otrávený");
        ModsSnapshot {
            enabled: inner.enabled,
            directory: self.directory.display().to_string(),
            title_screen_suppressed: inner.title_screen_suppressed,
            mods: inner.index.mods.clone(),
            conflicts: inner.index.conflicts.clone(),
            blocked_groups: inner.index.blocked_groups.clone(),
            loop_breaker: Vec::new(),
            last_downloads: Vec::new(),
        }
    }

    /// Vítězný override soubor pro relativní DLC cestu, jen
    /// při zapnutých modech. Cesta se při servírování znovu
    /// kanonizuje a ověří uvnitř mods složky, aby symlink
    /// vyměněný po indexaci nemohl vést ven.
    pub fn override_path(&self, relative: &Path) -> Option<PathBuf> {
        let key = relative_key(relative)?;
        let (path, root) = {
            let inner = self.inner.lock().expect("mods mutex je otrávený");
            if !inner.enabled {
                return None;
            }
            if inner.title_screen_suppressed
                && (is_system_menus_or_index_key(&key)
                    || inner
                        .index
                        .winner_sources
                        .get(&key)
                        .is_some_and(|folder| folder == crate::title_screen_mod::MOD_FOLDER))
            {
                return None;
            }
            (
                inner.index.winners.get(&key)?.clone(),
                inner.index.canonical_root.clone()?,
            )
        };
        match path.canonicalize() {
            Ok(canonical) if canonical.starts_with(&root) && canonical.is_file() => Some(canonical),
            _ => {
                tracing::warn!(
                    path = %path.display(),
                    "override soubor modu zmizel nebo vede ven z mods složky, servíruje se DLC"
                );
                None
            }
        }
    }

    /// Složka modu, ze kterého pochází vítězný override
    /// dané DLC cesty (loop breaker indexů se váže jen na
    /// stejný mod jako odmítaný balíček).
    pub fn override_source(&self, relative: &Path) -> Option<String> {
        let key = relative_key(relative)?;
        let inner = self.inner.lock().expect("mods mutex je otrávený");
        if !inner.enabled {
            return None;
        }
        inner.index.winner_sources.get(&key).cloned()
    }

    /// Všechny vítězné override soubory právě servírovaných
    /// modů (town viewer sprite katalog/atlas). Vypnuté mody
    /// jako celek i potlačený vestavěný title screen mod
    /// vrací prázdný seznam, takže se chování vieweru bez
    /// zapnutých modů vůbec nemění. Cesty se znovu
    /// kanonizují a ověří uvnitř mods složky stejně jako
    /// při servírování DLC override.
    pub fn active_overrides(&self) -> Vec<ActiveOverride> {
        let (winners, sources, priorities, root) = {
            let inner = self.inner.lock().expect("mods mutex je otrávený");
            if !inner.enabled {
                return Vec::new();
            }
            let priorities: BTreeMap<String, i64> = inner
                .index
                .mods
                .iter()
                .map(|module| (module.folder.clone(), module.priority))
                .collect();
            (
                inner.index.winners.clone(),
                inner.index.winner_sources.clone(),
                priorities,
                inner.index.canonical_root.clone(),
            )
        };
        let Some(root) = root else {
            return Vec::new();
        };
        let suppressed = self.title_screen_suppressed();
        let mut out = Vec::new();
        for (relative, path) in winners {
            let Some(folder) = sources.get(&relative) else {
                continue;
            };
            if suppressed
                && (folder == crate::title_screen_mod::MOD_FOLDER
                    || is_system_menus_or_index_key(&relative))
            {
                continue;
            }
            match path.canonicalize() {
                Ok(canonical) if canonical.starts_with(&root) && canonical.is_file() => {
                    out.push(ActiveOverride {
                        relative,
                        path: canonical,
                        folder: folder.clone(),
                        priority: priorities.get(folder).copied().unwrap_or(0),
                    });
                }
                _ => {
                    tracing::warn!(
                        path = %path.display(),
                        "override soubor modu zmizel nebo vede ven z mods složky, viewer ho přeskočí"
                    );
                }
            }
        }
        out
    }

    /// Zapne/vypne jeden mod: hodnotu uloží do jeho
    /// `mod.toml` (ostatní pole manifestu zachová) a obnoví
    /// index. Chyba = český důvod pro dashboard.
    pub fn set_mod_enabled(&self, folder: &str, enabled: bool) -> Result<ModsSnapshot, String> {
        if !valid_folder_name(folder) {
            return Err("neplatný název složky modu".to_owned());
        }
        let root = self
            .directory
            .canonicalize()
            .map_err(|_| "mods složka neexistuje".to_owned())?;
        let mod_dir = self.directory.join(folder);
        let canonical_mod = mod_dir
            .canonicalize()
            .map_err(|_| format!("mod {folder} neexistuje"))?;
        if !canonical_mod.starts_with(&root) || canonical_mod == root {
            return Err("složka modu vede ven z mods složky".to_owned());
        }
        let manifest_path = canonical_mod.join("mod.toml");
        let canonical_manifest = manifest_path
            .canonicalize()
            .map_err(|_| format!("mod {folder} nemá mod.toml"))?;
        if !canonical_manifest.starts_with(&root) {
            return Err("mod.toml vede ven z mods složky".to_owned());
        }
        let text = std::fs::read_to_string(&canonical_manifest)
            .map_err(|err| format!("mod.toml nelze přečíst: {err}"))?;
        // Neplatný manifest se nepřepisuje naslepo: nejdřív
        // musí jít naparsovat i validovat jako při indexaci.
        let manifest: ModManifest =
            toml::from_str(&text).map_err(|err| format!("neplatný mod.toml: {err}"))?;
        manifest.validate()?;
        let mut table: toml::Table =
            toml::from_str(&text).map_err(|err| format!("neplatný mod.toml: {err}"))?;
        table.insert("enabled".to_owned(), toml::Value::Boolean(enabled));
        let updated = toml::to_string_pretty(&table)
            .map_err(|err| format!("mod.toml nelze uložit: {err}"))?;
        // Atomický zápis přes dočasný soubor ve složce modu;
        // rename přepíše i případný symlink samotný, ne jeho cíl.
        let tmp_path = canonical_mod.join(format!(".mod.toml.tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp_path, updated)
            .and_then(|()| std::fs::rename(&tmp_path, &manifest_path))
            .map_err(|err| {
                std::fs::remove_file(&tmp_path).ok();
                format!("mod.toml nelze uložit: {err}")
            })?;
        // Vestavěný title screen: samostatné vypnutí se
        // pamatuje opt-out markerem, aby ho zapnutí mods
        // znovu nezapnulo; zapnutí marker smaže a mod
        // obnoví sloučený s aktuálním DLC.
        if folder == crate::title_screen_mod::MOD_FOLDER {
            let marker = self.directory.join(crate::title_screen_mod::OPT_OUT_MARKER);
            if enabled {
                std::fs::remove_file(&marker).ok();
                ensure_title_screen_mod(&self.directory, &self.dlc_directory);
            } else if let Err(err) = std::fs::write(
                &marker,
                "Title screen mod byl samostatně vypnut v dashboardu.\n",
            ) {
                tracing::warn!(%err, "opt-out marker title screen modu nelze uložit");
            }
        }
        Ok(self.reload())
    }
}

/// Nainstaluje/obnoví vestavěný title screen mod zapnutý,
/// pokud ho provozovatel samostatně nevypnul (opt-out
/// marker v kořeni mods složky). Chyba instalace se jen
/// zaloguje: zapnutí mods kvůli ní nesmí spadnout.
fn ensure_title_screen_mod(directory: &Path, dlc_directory: &Path) {
    if directory
        .join(crate::title_screen_mod::OPT_OUT_MARKER)
        .exists()
    {
        // Bez logu vypadá samostatné vypnutí jako mod,
        // který se tiše nenainstaloval/nesloučil.
        tracing::info!(
            "vestavěný title screen mod je samostatně vypnutý (opt-out marker), při zapnutých modech se nenainstaluje ani neservíruje; zapnout jde v dashboardu Mods"
        );
        return;
    }
    if let Err(err) = ensure_mods_directory(directory) {
        tracing::warn!(%err, directory = %directory.display(), "mods složku nelze vytvořit, title screen mod se nenainstaluje");
        return;
    }
    match crate::title_screen_mod::install_title_screen_mod_from_dlc(directory, Some(dlc_directory))
    {
        Ok((mod_dir, count)) => tracing::info!(
            mod_dir = %mod_dir.display(),
            files = count,
            "vestavěný title screen mod nainstalován a zapnutý (stačí mods_enabled)"
        ),
        Err(err) => {
            tracing::warn!(%err, "vestavěný title screen mod se nepodařilo nainstalovat")
        }
    }
}

/// Vytvoří mods složku a README v ní (existující README
/// nepřepisuje). Volá se při startu serveru bez ohledu na
/// zapnutí modů, stejně jako se vytváří DLC složka.
pub fn ensure_mods_directory(directory: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(directory)?;
    let readme = directory.join("README.txt");
    if !readme.exists() {
        std::fs::write(readme, README_TEXT)?;
    }
    Ok(())
}

/// Název složky modu: jedna bezpečná komponenta cesty.
fn valid_folder_name(folder: &str) -> bool {
    !folder.is_empty()
        && !folder.starts_with('.')
        && Path::new(folder).components().count() == 1
        && matches!(
            Path::new(folder).components().next(),
            Some(Component::Normal(_))
        )
}

/// Klíč relativní DLC cesty pro index (`a/b.zip`); `None`
/// pro cesty s `..`, absolutní apod.
fn relative_key(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Důvod odmítnutí override cesty, nebo `None`, když je
/// povolená. Hlídá přípony i zakázané cíle (config/data/
/// databáze/města/tokeny/měna).
fn override_rejection(relative: &Path) -> Option<String> {
    let parts: Vec<String> = relative
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_string_lossy().into_owned(),
            _ => String::new(),
        })
        .collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || part.starts_with('.'))
    {
        return Some("nebezpečná cesta".to_owned());
    }
    if parts.len() > MAX_MOD_DEPTH {
        return Some("příliš hluboká cesta".to_owned());
    }
    let first = parts[0].to_ascii_lowercase();
    if FORBIDDEN_FIRST_COMPONENTS.contains(&first.as_str()) {
        return Some(format!("složku {first} mod přepsat nesmí"));
    }
    let file_name = parts.last().expect("neprázdná cesta").to_ascii_lowercase();
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name.as_str(), |(stem, _)| stem);
    if stem == "config"
        || stem == "users"
        || stem == "donuts"
        || stem == "currency"
        || stem.contains("token")
        || stem.contains("password")
        || stem.contains("secret")
    {
        return Some("tento soubor mod přepsat nesmí".to_owned());
    }
    let extension = relative
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some(ext) if ALLOWED_EXTENSIONS.contains(&ext) => None,
        _ => Some("nepovolená přípona".to_owned()),
    }
}

/// Validace override zip balíčku proti zip bombě a zakázaným
/// položkám; čte jen centrální adresář, nic nerozbaluje.
fn validate_zip(path: &Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|err| format!("zip nelze otevřít: {err}"))?;
    let compressed = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let mut archive =
        zip::ZipArchive::new(file).map_err(|err| format!("neplatný zip balíček: {err}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(format!(
            "zip má víc než {MAX_ZIP_ENTRIES} položek (zip bomb?)"
        ));
    }
    let mut total_uncompressed: u64 = 0;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|err| format!("neplatná položka zipu: {err}"))?;
        // enclosed_name odmítne absolutní cesty i `..` ven.
        let Some(entry_path) = entry.enclosed_name() else {
            return Err(format!(
                "položka zipu s nebezpečnou cestou: {}",
                entry.name().unwrap_or_default()
            ));
        };
        if entry.is_dir() {
            continue;
        }
        let extension = entry_path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase);
        if let Some(ext) = extension.as_deref()
            && FORBIDDEN_ZIP_EXTENSIONS.contains(&ext)
        {
            return Err(format!(
                "zip obsahuje zakázanou položku {}",
                entry_path.display()
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(entry.size());
        if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
            return Err("rozbalená velikost zipu přesahuje limit (zip bomb?)".to_owned());
        }
    }
    // Poměr komprese: legitní herní balíčky se takhle
    // nekomprimují, zip bomba ano.
    if compressed > 0 && total_uncompressed > compressed.saturating_mul(100) + 10 * 1024 * 1024 {
        return Err("podezřelý kompresní poměr zipu (zip bomb?)".to_owned());
    }
    Ok(())
}

/// Jeden naskenovaný mod před určením vítězů konfliktů.
struct ScannedMod {
    info: ModInfo,
    /// Platné override soubory: klíč cesty -> kanonická cesta.
    files: BTreeMap<String, PathBuf>,
    /// Manifest pro zpracování v2 (cíle, revize, závislosti).
    manifest: Option<ModManifest>,
}

/// Je klíč DLC cesty override indexu (`DLCIndex*.zip/xml`)?
fn is_index_override_key(key: &str) -> bool {
    let base = key.rsplit('/').next().unwrap_or(key).to_ascii_lowercase();
    base.starts_with("dlcindex") && (base.ends_with(".zip") || base.ends_with(".xml"))
}

/// Je klíč override DLC balíčku (zip mimo index)?
fn is_package_override_key(key: &str) -> bool {
    key.to_ascii_lowercase().ends_with(".zip") && !is_index_override_key(key)
}

/// SystemMenus balíček nebo DLC index: při potlačení
/// eventovým title screenem se neservíruje od žádného
/// modu, ne jen vestavěného.
fn is_system_menus_or_index_key(key: &str) -> bool {
    let base = key.rsplit('/').next().unwrap_or(key).to_ascii_lowercase();
    base.starts_with("systemmenus") || is_index_override_key(key)
}

/// Načte index modů z adresáře. Nikdy nepanikaří: neplatné
/// mody/soubory se zalogují a přeskočí.
fn scan_mods(directory: &Path, dlc_directory: &Path, mods_enabled: bool) -> ModIndex {
    let Ok(canonical_root) = directory.canonicalize() else {
        return ModIndex::default();
    };
    if !canonical_root.is_dir() {
        tracing::warn!(
            directory = %directory.display(),
            "mods_directory není složka, mody se nenačtou"
        );
        return ModIndex::default();
    }
    let mut folders: Vec<String> = Vec::new();
    match std::fs::read_dir(&canonical_root) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // README a skryté soubory/složky nejsou mody.
                if name.starts_with('.') || !valid_folder_name(&name) {
                    continue;
                }
                let path = entry.path();
                // Symlink na složku uvnitř mods se pozná až
                // po kanonizaci ve scan_one_mod; tady stačí,
                // že cíl existuje a je to složka.
                if path.is_dir() {
                    folders.push(name);
                }
            }
        }
        Err(err) => {
            tracing::warn!(%err, directory = %directory.display(), "mods složku nelze přečíst");
            return ModIndex::default();
        }
    }
    folders.sort();

    let mut scanned: Vec<ScannedMod> = folders
        .iter()
        .map(|folder| scan_one_mod(&canonical_root, folder))
        .collect();

    apply_manifest_v2(&canonical_root, dlc_directory, &mut scanned);

    // Vítězové konfliktů: jen platné, zapnuté a neblokované
    // mody, vyšší
    // priority vyhrává, při shodě abecedně dřívější složka.
    let mut candidates: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, module) in scanned.iter().enumerate() {
        if !module.info.valid || !module.info.enabled || module.info.blocked_reason.is_some() {
            continue;
        }
        for key in module.files.keys() {
            candidates.entry(key.clone()).or_default().push(index);
        }
    }
    let mut winners: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut winner_sources: BTreeMap<String, String> = BTreeMap::new();
    let mut conflicts: Vec<ModConflict> = Vec::new();
    for (key, mut indexes) in candidates {
        indexes.sort_by(|a, b| {
            scanned[*b]
                .info
                .priority
                .cmp(&scanned[*a].info.priority)
                .then_with(|| scanned[*a].info.folder.cmp(&scanned[*b].info.folder))
        });
        let winner = indexes[0];
        if let Some(path) = scanned[winner].files.get(&key) {
            winners.insert(key.clone(), path.clone());
            winner_sources.insert(key.clone(), scanned[winner].info.folder.clone());
        }
        if mods_enabled {
            scanned[winner].info.active_overrides.push(key.clone());
        }
        if indexes.len() > 1 {
            let conflict = ModConflict {
                path: key,
                winner: scanned[winner].info.folder.clone(),
                shadowed: indexes[1..]
                    .iter()
                    .map(|index| scanned[*index].info.folder.clone())
                    .collect(),
            };
            tracing::warn!(
                path = %conflict.path,
                winner = %conflict.winner,
                shadowed = %conflict.shadowed.join(","),
                "konflikt modů: stejnou DLC cestu přepisuje víc modů"
            );
            conflicts.push(conflict);
        }
    }
    // Atomické skupiny balíček + indexy: když index
    // popisuje balíček, který vyhrává jiný mod než index,
    // index by popisoval jiný balíček, než se servíruje
    // (velikost/CRC), a klient by balíček odmítal nebo
    // stahoval dokola. Taková skupina se zablokuje celá
    // a klient dostane původní DLC; nesouvisející
    // balíčky/indexy jiných modů se servírují dál.
    let mut blocked_groups: Vec<ModBlockedGroup> = Vec::new();
    {
        let index_keys: Vec<String> = winners
            .keys()
            .filter(|key| is_index_override_key(key))
            .cloned()
            .collect();
        let mut blocked_paths: BTreeSet<String> = BTreeSet::new();
        let mut blocked_mods: BTreeSet<String> = BTreeSet::new();
        for index_key in &index_keys {
            let Some(index_path) = winners.get(index_key) else {
                continue;
            };
            let Some(index_source) = winner_sources.get(index_key) else {
                continue;
            };
            let referenced = crate::dlc_tools::index_package_basenames(index_path);
            for package_key in winners
                .keys()
                .filter(|key| is_package_override_key(key))
                .cloned()
                .collect::<Vec<_>>()
            {
                let basename = package_key.rsplit('/').next().unwrap_or(&package_key);
                if !referenced.iter().any(|name| name == basename) {
                    continue;
                }
                let Some(package_source) = winner_sources.get(&package_key) else {
                    continue;
                };
                if package_source != index_source {
                    blocked_paths.insert(index_key.clone());
                    blocked_paths.insert(package_key);
                    blocked_mods.insert(index_source.clone());
                    blocked_mods.insert(package_source.clone());
                }
            }
        }
        if !blocked_paths.is_empty() {
            let paths: Vec<String> = blocked_paths.iter().cloned().collect();
            let mods: Vec<String> = blocked_mods.iter().cloned().collect();
            let reason = format!(
                "atomická skupina balíček + indexy zablokována: balíčky a indexy vyhrávají různé mody ({}), index by popisoval jiný balíček, než se servíruje; servíruje se původní DLC",
                mods.join(", ")
            );
            tracing::warn!(
                paths = %paths.join(","),
                mods = %mods.join(","),
                "atomická skupina balíček + indexy zablokována kvůli neshodě vítězů"
            );
            for path in &paths {
                winners.remove(path);
                winner_sources.remove(path);
            }
            for module in &mut scanned {
                if blocked_mods.contains(&module.info.folder) {
                    module
                        .info
                        .active_overrides
                        .retain(|path| !paths.contains(path));
                    module.info.warnings.push(reason.clone());
                }
            }
            blocked_groups.push(ModBlockedGroup {
                paths,
                mods,
                reason,
            });
        }
    }
    for module in &mut scanned {
        module.info.overrides = module.files.keys().cloned().collect();
        module.info.overrides.sort();
        module.info.active_overrides.sort();
        module.info.invalid_files.sort();
        module.info.warnings.sort();
        module.info.warnings.dedup();
        module.info.preview.sort();
        module.info.preview.dedup();
        module.info.package_overrides = module
            .info
            .overrides
            .iter()
            .filter(|key| is_package_override_key(key))
            .cloned()
            .collect();
        module.info.index_overrides = module
            .info
            .overrides
            .iter()
            .filter(|key| is_index_override_key(key))
            .cloned()
            .collect();
        if module.info.builtin {
            let packages: Vec<String> = module
                .info
                .package_overrides
                .iter()
                .filter(|key| {
                    key.rsplit('/')
                        .next()
                        .is_some_and(|base| base.to_ascii_lowercase().starts_with("systemmenus"))
                })
                .cloned()
                .collect();
            if let Some(package) = packages.first() {
                module.info.discovery_source = Some(format!(
                    "SystemMenus balíček {package}; override indexů: {}",
                    module.info.index_overrides.len()
                ));
                module.info.merged_package = module
                    .files
                    .get(package)
                    .and_then(|path| std::fs::read(path).ok())
                    .and_then(|bytes| crate::title_screen_mod::package_is_merged(&bytes));
            }
        }
    }
    ModIndex {
        mods: scanned.into_iter().map(|module| module.info).collect(),
        conflicts,
        blocked_groups,
        winners,
        winner_sources,
        canonical_root: Some(canonical_root),
    }
}

/// Naskenuje jeden mod: manifest + override soubory pod `dlc/`.
fn scan_one_mod(canonical_root: &Path, folder: &str) -> ScannedMod {
    let mut info = ModInfo {
        folder: folder.to_owned(),
        name: folder.to_owned(),
        version: String::new(),
        description: String::new(),
        priority: 0,
        enabled: false,
        valid: false,
        error: None,
        overrides: Vec::new(),
        active_overrides: Vec::new(),
        invalid_files: Vec::new(),
        builtin: folder == crate::title_screen_mod::MOD_FOLDER,
        manifest_version: 1,
        targets: Vec::new(),
        dlc_revision_min: None,
        dlc_revision_max: None,
        dependencies: Vec::new(),
        generate_index_overrides: false,
        warnings: Vec::new(),
        preview: Vec::new(),
        blocked_reason: None,
        package_overrides: Vec::new(),
        index_overrides: Vec::new(),
        discovery_source: None,
        merged_package: None,
    };
    let invalid = |info: ModInfo, error: String| {
        tracing::warn!(folder, %error, "neplatný mod se ignoruje");
        ScannedMod {
            info: ModInfo {
                error: Some(error),
                ..info
            },
            files: BTreeMap::new(),
            manifest: None,
        }
    };

    let mod_dir = canonical_root.join(folder);
    let canonical_mod = match mod_dir.canonicalize() {
        Ok(path) if path.starts_with(canonical_root) && path != canonical_root => path,
        _ => return invalid(info, "složka modu vede ven z mods složky".to_owned()),
    };

    let manifest_path = canonical_mod.join("mod.toml");
    let canonical_manifest = match manifest_path.canonicalize() {
        Ok(path) if path.starts_with(canonical_root) => path,
        Ok(_) => return invalid(info, "mod.toml vede ven z mods složky".to_owned()),
        Err(_) => return invalid(info, "chybí mod.toml".to_owned()),
    };
    let text = match std::fs::read_to_string(&canonical_manifest) {
        Ok(text) => text,
        Err(err) => return invalid(info, format!("mod.toml nelze přečíst: {err}")),
    };
    let manifest: ModManifest = match toml::from_str(&text) {
        Ok(manifest) => manifest,
        Err(err) => return invalid(info, format!("neplatný mod.toml: {err}")),
    };
    if let Err(error) = manifest.validate() {
        return invalid(info, error);
    }
    info.name = manifest.name.trim().to_owned();
    info.version = manifest.version.clone();
    info.description = manifest.description.clone();
    info.priority = manifest.priority;
    info.enabled = manifest.enabled;
    info.valid = true;
    info.manifest_version = manifest.manifest_version;
    info.targets = manifest.targets.clone();
    info.dependencies = manifest.dependencies.clone();
    info.dlc_revision_min = manifest.dlc_revision_min;
    info.dlc_revision_max = manifest.dlc_revision_max;
    info.generate_index_overrides = manifest.generate_index_overrides;

    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    let dlc_dir = canonical_mod.join("dlc");
    if dlc_dir.exists() {
        match dlc_dir.canonicalize() {
            Ok(canonical_dlc) if canonical_dlc.starts_with(&canonical_mod) => {
                collect_override_files(
                    &canonical_mod,
                    &canonical_dlc,
                    Path::new(""),
                    &mut files,
                    &mut info.invalid_files,
                );
            }
            _ => info
                .invalid_files
                .push("dlc/: složka vede ven z modu".to_owned()),
        }
    }
    info.overrides = files.keys().cloned().collect();
    for invalid_file in &info.invalid_files {
        tracing::warn!(folder, file = %invalid_file, "neplatný soubor modu se ignoruje");
    }
    // Varovný linter menu definic a validace .rgb sidecarů:
    // nikdy mod nezneplatní, jen se ohlásí v dashboardu/logu.
    info.warnings = collect_mod_warnings(&files);
    if !info.warnings.is_empty() {
        // Jeden souhrnný řádek místo varování na řádek:
        // úplný seznam zůstává v dashboardu, log se
        // nezaplaví stovkami linter hlášek původních menu.
        tracing::warn!(
            folder,
            warnings = info.warnings.len(),
            first = %info.warnings[0],
            "varování modu (linter/validace; úplný seznam v dashboardu Mody)"
        );
    }
    // Skutečně nejednoznačný SystemMenus (shoda verze
    // indexu i revize na víc cestách): vestavěný mod se
    // nezapne a důvod je vidět. Mnoho historických revizí
    // v úplném DLC neblokuje, vybere se nejnovější.
    if info.builtin {
        let marker = canonical_root.join(crate::title_screen_mod::AMBIGUOUS_MARKER);
        if let Ok(reason) = std::fs::read_to_string(&marker) {
            info.blocked_reason = Some(reason.trim().to_owned());
        }
    }
    ScannedMod {
        info,
        files,
        manifest: Some(manifest),
    }
}

/// Zpracování manifestu v2 po naskenování všech modů:
/// cílové balíčky, rozsah revizí DLC, závislosti a
/// generování override indexů s náhledem (jen při
/// `generate_index_overrides = true`).
fn apply_manifest_v2(canonical_root: &Path, dlc_directory: &Path, scanned: &mut [ScannedMod]) {
    let current_revision = crate::dlc_tools::current_dlc_revision(dlc_directory);
    for module in scanned.iter_mut() {
        let Some(manifest) = &module.manifest else {
            continue;
        };
        if !module.info.valid {
            continue;
        }
        // Cílové balíčky: soubor mimo deklarované cíle se
        // neservíruje a ohlásí se.
        if !manifest.targets.is_empty() {
            let targets = manifest.targets.clone();
            module.files.retain(|key, _| {
                let matches = targets
                    .iter()
                    .any(|target| crate::dlc_tools::target_matches(target, key));
                if !matches {
                    module.info.warnings.push(format!(
                        "{key}: mimo cílové balíčky manifestu (targets), neservíruje se"
                    ));
                }
                matches
            });
        }
        // Rozsah revizí DLC.
        if manifest.dlc_revision_min.is_some() || manifest.dlc_revision_max.is_some() {
            match current_revision {
                Some(revision) => {
                    let below = manifest.dlc_revision_min.is_some_and(|min| revision < min);
                    let above = manifest.dlc_revision_max.is_some_and(|max| revision > max);
                    if below || above {
                        module.info.blocked_reason = Some(format!(
                            "revize DLC {revision} je mimo rozsah modu ({}..={}), mod se neservíruje",
                            manifest
                                .dlc_revision_min
                                .map_or("-".to_owned(), |v| v.to_string()),
                            manifest
                                .dlc_revision_max
                                .map_or("-".to_owned(), |v| v.to_string()),
                        ));
                    }
                }
                None => module.info.warnings.push(
                    "rozsah revizí DLC nejde ověřit: index provozovatele neuvádí revizi balíčku"
                        .to_owned(),
                ),
            }
        }
    }
    // Závislosti (iterativně, aby se blokování šířilo).
    loop {
        let states: std::collections::BTreeMap<String, bool> = scanned
            .iter()
            .flat_map(|module| {
                let usable = module.info.valid
                    && module.info.enabled
                    && module.info.blocked_reason.is_none();
                [
                    (module.info.folder.clone(), usable),
                    (module.info.name.clone(), usable),
                ]
            })
            .collect();
        let mut changed = false;
        for module in scanned.iter_mut() {
            if !module.info.valid || module.info.blocked_reason.is_some() {
                continue;
            }
            let Some(manifest) = &module.manifest else {
                continue;
            };
            for dependency in &manifest.dependencies {
                if states.get(dependency) != Some(&true) {
                    module.info.blocked_reason = Some(format!(
                        "závislost {dependency} chybí, je vypnutá, neplatná nebo blokovaná; mod se neservíruje"
                    ));
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Generování override indexů + náhled: jen výslovná volba.
    for module in scanned.iter_mut() {
        let Some(manifest) = &module.manifest else {
            continue;
        };
        if !manifest.generate_index_overrides
            || !module.info.valid
            || !module.info.enabled
            || module.info.blocked_reason.is_some()
        {
            continue;
        }
        let generated_dir = canonical_root.join(".generated").join(&module.info.folder);
        // Staré generované indexy se zahodí, ať se neservíruje
        // zastaralá velikost/Version po změně balíčku.
        std::fs::remove_dir_all(&generated_dir).ok();
        let packages: Vec<(String, PathBuf)> = module
            .files
            .iter()
            .filter(|(key, _)| {
                key.to_ascii_lowercase().ends_with(".zip")
                    && !key
                        .rsplit('/')
                        .next()
                        .is_some_and(|base| base.to_ascii_lowercase().starts_with("dlcindex"))
            })
            .map(|(key, path)| (key.clone(), path.clone()))
            .collect();
        for (key, path) in packages {
            let Some(basename) = key.rsplit('/').next().map(str::to_owned) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() as u64 > MAX_MOD_FILE_BYTES {
                continue;
            }
            // Náhled změny proti původnímu DLC balíčku.
            let original = dlc_directory.join(&key);
            let original_size = std::fs::metadata(&original).map(|m| m.len()).ok();
            module.info.preview.push(match original_size {
                Some(size) => format!(
                    "{key}: override {} B nahradí DLC balíček {size} B",
                    bytes.len()
                ),
                None => format!(
                    "{key}: override {} B (původní balíček v DLC chybí)",
                    bytes.len()
                ),
            });
            for index_override in
                crate::dlc_tools::build_index_overrides(dlc_directory, &basename, &bytes)
            {
                module.info.preview.push(index_override.preview.clone());
                let target = generated_dir.join(&index_override.relative_path);
                if let Some(parent) = target.parent()
                    && std::fs::create_dir_all(parent).is_ok()
                {
                    let tmp = target.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
                    if std::fs::write(&tmp, &index_override.bytes)
                        .and_then(|()| std::fs::rename(&tmp, &target))
                        .is_ok()
                        && let Ok(canonical) = target.canonicalize()
                        && canonical.starts_with(canonical_root)
                    {
                        module
                            .files
                            .insert(index_override.relative_path.clone(), canonical);
                    } else {
                        std::fs::remove_file(&tmp).ok();
                        module.info.warnings.push(format!(
                            "override indexu {} se nepodařilo vygenerovat",
                            index_override.relative_path
                        ));
                    }
                }
            }
        }
    }
}

/// Náhled změn jednoho modu na výslovnou žádost
/// provozovatele (CLI `mods preview`): override balíčky
/// proti DLC a override indexy, které by se vygenerovaly.
/// Nic nezapisuje a nic nezapíná.
pub fn preview_mod(
    mods_directory: &Path,
    dlc_directory: &Path,
    folder: &str,
) -> Result<Vec<String>, String> {
    if !valid_folder_name(folder) {
        return Err("neplatný název složky modu".to_owned());
    }
    let canonical_root = mods_directory
        .canonicalize()
        .map_err(|_| "mods složka neexistuje".to_owned())?;
    let module = scan_one_mod(&canonical_root, folder);
    if !module.info.valid {
        return Err(module
            .info
            .error
            .unwrap_or_else(|| "neplatný mod".to_owned()));
    }
    let mut lines = Vec::new();
    if let Some(reason) = &module.info.blocked_reason {
        lines.push(format!("blokováno: {reason}"));
    }
    for warning in &module.info.warnings {
        lines.push(format!("varování: {warning}"));
    }
    for (key, path) in &module.files {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let original_size = std::fs::metadata(dlc_directory.join(key))
            .map(|m| m.len())
            .ok();
        lines.push(match original_size {
            Some(original) => format!("{key}: override {size} B nahradí DLC balíček {original} B"),
            None => format!("{key}: override {size} B (původní v DLC chybí)"),
        });
        if key.to_ascii_lowercase().ends_with(".zip")
            && let Some(basename) = key.rsplit('/').next()
            && let Ok(bytes) = std::fs::read(path)
        {
            lines.extend(crate::dlc_tools::preview_index_overrides(
                dlc_directory,
                basename,
                &bytes,
            ));
        }
    }
    if lines.is_empty() {
        lines.push("mod nemá žádné override soubory".to_owned());
    }
    Ok(lines)
}

/// Varování z linteru menu definic a validace `.rgb`:
/// volné soubory modu i položky override balíčků (včetně
/// vnořeného ZIPu), oba sidecary (`.txt` vedle `.rgb`
/// i uvnitř balíčku). Jen varování.
fn collect_mod_warnings(files: &BTreeMap<String, PathBuf>) -> Vec<String> {
    use std::io::Read as _;
    let mut warnings = Vec::new();
    let mut graphics: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut menus: Vec<(String, String)> = Vec::new();
    let mut rgb_files: Vec<(String, Vec<u8>, Option<String>)> = Vec::new();
    let mut budget: usize = 16 * 1024 * 1024;

    let stem_of = |name: &str| {
        Path::new(name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let ext_of = |name: &str| {
        Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    };

    // Volné soubory: grafika, menu, .rgb + sidecar vedle něj.
    for (key, path) in files {
        graphics.insert(stem_of(key));
        match ext_of(key).as_str() {
            "mnt" | "mns" | "mno" => {
                if let Ok(text) = std::fs::read_to_string(path)
                    && text.len() <= 1024 * 1024
                {
                    menus.push((key.clone(), text));
                }
            }
            "rgb" => {
                let sidecar_key = format!("{}.txt", key.trim_end_matches(".rgb"));
                let sidecar = files
                    .get(&sidecar_key)
                    .and_then(|sidecar_path| std::fs::read_to_string(sidecar_path).ok());
                if sidecar.is_none() {
                    warnings.push(format!(
                        "{key}: chybí sidecar .txt s rozměry (logická velikost)"
                    ));
                }
                if let Ok(bytes) = std::fs::read(path)
                    && bytes.len() <= budget
                {
                    budget -= bytes.len();
                    rgb_files.push((key.clone(), bytes, sidecar));
                }
            }
            "zip" => {
                // Položky balíčku (a vnořeného ZIPu 1).
                let Ok(file) = std::fs::File::open(path) else {
                    continue;
                };
                let Ok(mut archive) = zip::ZipArchive::new(file) else {
                    continue;
                };
                let mut entry_sets: Vec<Vec<(String, Vec<u8>)>> = Vec::new();
                let mut outer_entries: Vec<(String, Vec<u8>)> = Vec::new();
                for index in 0..archive.len() {
                    let Ok(mut entry) = archive.by_index(index) else {
                        continue;
                    };
                    let Ok(name) = entry.name().map(|name| name.into_owned()) else {
                        continue;
                    };
                    if entry.is_dir() || entry.size() > 2 * 1024 * 1024 {
                        // Vnořený ZIP může být větší; čte se níže zvlášť.
                        if name != "1" {
                            graphics.insert(stem_of(&name));
                            continue;
                        }
                    }
                    let mut content = Vec::new();
                    if entry
                        .by_ref()
                        .take(64 * 1024 * 1024)
                        .read_to_end(&mut content)
                        .is_ok()
                    {
                        outer_entries.push((name, content));
                    }
                }
                if let Some((_, nested_bytes)) = outer_entries.iter().find(|(name, _)| name == "1")
                    && let Ok(mut nested) =
                        zip::ZipArchive::new(std::io::Cursor::new(nested_bytes.clone()))
                {
                    let mut nested_entries = Vec::new();
                    for index in 0..nested.len() {
                        let Ok(mut entry) = nested.by_index(index) else {
                            continue;
                        };
                        let Ok(name) = entry.name().map(|name| name.into_owned()) else {
                            continue;
                        };
                        if entry.is_dir() || entry.size() > 2 * 1024 * 1024 {
                            graphics.insert(stem_of(&name));
                            continue;
                        }
                        let mut content = Vec::new();
                        if entry
                            .by_ref()
                            .take(2 * 1024 * 1024)
                            .read_to_end(&mut content)
                            .is_ok()
                        {
                            nested_entries.push((name, content));
                        }
                    }
                    entry_sets.push(nested_entries);
                }
                entry_sets.push(outer_entries);
                for entries in entry_sets {
                    let sidecars: std::collections::BTreeMap<String, String> = entries
                        .iter()
                        .filter(|(name, _)| ext_of(name) == "txt")
                        .filter_map(|(name, content)| {
                            String::from_utf8(content.clone())
                                .ok()
                                .map(|text| (stem_of(name), text))
                        })
                        .collect();
                    for (name, content) in entries {
                        graphics.insert(stem_of(&name));
                        match ext_of(&name).as_str() {
                            "mnt" | "mns" | "mno" => {
                                if let Ok(text) = String::from_utf8(content) {
                                    menus.push((format!("{key}!{name}"), text));
                                }
                            }
                            "rgb" if content.len() <= budget => {
                                budget -= content.len();
                                rgb_files.push((
                                    format!("{key}!{name}"),
                                    content,
                                    sidecars.get(&stem_of(&name)).cloned(),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for (name, text) in &menus {
        warnings.extend(crate::dlc_tools::lint_menu_definition(
            name, text, &graphics,
        ));
    }
    for (name, bytes, sidecar) in &rgb_files {
        let report = crate::dlc_tools::validate_rgb(bytes, sidecar.as_deref());
        for error in report.errors {
            warnings.push(format!("{name}: {error}"));
        }
        for warning in report.warnings {
            warnings.push(format!("{name}: {warning}"));
        }
    }
    // Deduplikace při zachování pořadí a souhrn místo
    // tichého oříznutí na 100 varování.
    let mut seen = std::collections::HashSet::new();
    warnings.retain(|warning| seen.insert(warning.clone()));
    if warnings.len() > 100 {
        let hidden = warnings.len() - 99;
        warnings.truncate(99);
        warnings.push(format!(
            "… a dalších {hidden} varování (souhrn linteru/validace)"
        ));
    }
    warnings
}

/// Rekurzivně posbírá override soubory pod `dlc/` modu.
/// Symlinky na složky se nenásledují; symlink na soubor musí
/// po kanonizaci zůstat uvnitř vlastního modu.
fn collect_override_files(
    canonical_mod: &Path,
    dir: &Path,
    relative_prefix: &Path,
    files: &mut BTreeMap<String, PathBuf>,
    invalid_files: &mut Vec<String>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            invalid_files.push(format!(
                "{}: nelze přečíst ({err})",
                relative_prefix.display()
            ));
            return;
        }
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let relative = relative_prefix.join(file_name);
        let relative_display = relative_key(&relative).unwrap_or_else(|| file_name.to_owned());
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            // Symlink na složku se nikdy nenásleduje (cykly,
            // únik ven); symlink na soubor jen uvnitř modu.
            match path.canonicalize() {
                Ok(canonical) if canonical.is_file() && canonical.starts_with(canonical_mod) => {
                    add_override_file(canonical, &relative, files, invalid_files);
                }
                _ => invalid_files.push(format!(
                    "{relative_display}: symlink vede ven z modu nebo na složku"
                )),
            }
        } else if metadata.is_dir() {
            if relative.components().count() >= MAX_MOD_DEPTH {
                invalid_files.push(format!("{relative_display}: příliš hluboká cesta"));
            } else {
                collect_override_files(canonical_mod, &path, &relative, files, invalid_files);
            }
        } else if metadata.is_file() {
            match path.canonicalize() {
                Ok(canonical) if canonical.starts_with(canonical_mod) => {
                    add_override_file(canonical, &relative, files, invalid_files);
                }
                _ => invalid_files.push(format!("{relative_display}: soubor mimo mod")),
            }
        }
        if files.len() + invalid_files.len() > MAX_MOD_FILES {
            invalid_files.push("příliš mnoho souborů v modu, zbytek se ignoruje".to_owned());
            return;
        }
    }
}

/// Ověří jeden override soubor (cesta, velikost, zip) a přidá
/// ho do indexu, nebo zaznamená důvod odmítnutí.
fn add_override_file(
    canonical: PathBuf,
    relative: &Path,
    files: &mut BTreeMap<String, PathBuf>,
    invalid_files: &mut Vec<String>,
) {
    let key = relative_key(relative).unwrap_or_default();
    if let Some(reason) = override_rejection(relative) {
        invalid_files.push(format!("{key}: {reason}"));
        return;
    }
    match std::fs::metadata(&canonical) {
        Ok(metadata) if metadata.len() > MAX_MOD_FILE_BYTES => {
            invalid_files.push(format!("{key}: soubor je větší než 512 MiB"));
            return;
        }
        Ok(_) => {}
        Err(err) => {
            invalid_files.push(format!("{key}: nelze přečíst ({err})"));
            return;
        }
    }
    let is_zip = relative
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
    if is_zip && let Err(reason) = validate_zip(&canonical) {
        invalid_files.push(format!("{key}: {reason}"));
        return;
    }
    // .wav jen s limitem a hlavičkou RIFF/WAVE, ať se pod
    // zvukovou příponou neservíruje cokoli jiného.
    let is_wav = relative
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"));
    if is_wav {
        use std::io::Read as _;
        let size = std::fs::metadata(&canonical).map(|m| m.len()).unwrap_or(0);
        if size > MAX_WAV_BYTES {
            invalid_files.push(format!("{key}: .wav je větší než 64 MiB"));
            return;
        }
        let mut head = [0u8; 12];
        let valid = std::fs::File::open(&canonical)
            .and_then(|mut file| file.read_exact(&mut head))
            .is_ok()
            && &head[0..4] == b"RIFF"
            && &head[8..12] == b"WAVE";
        if !valid {
            invalid_files.push(format!("{key}: .wav nezačíná RIFF/WAVE hlavičkou"));
            return;
        }
    }
    files.insert(key, canonical);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempMods {
        dir: PathBuf,
    }

    impl Drop for TempMods {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn temp_mods() -> TempMods {
        let dir = std::env::temp_dir().join(format!("gsr-mods-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        TempMods { dir }
    }

    fn write_mod(root: &Path, folder: &str, manifest: &str, files: &[(&str, &[u8])]) {
        let mod_dir = root.join(folder);
        std::fs::create_dir_all(mod_dir.join("dlc")).unwrap();
        std::fs::write(mod_dir.join("mod.toml"), manifest).unwrap();
        for (relative, content) in files {
            let path = mod_dir.join("dlc").join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn readme_matches_repository_file() {
        let repo_readme = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("mods/README.txt");
        assert_eq!(std::fs::read_to_string(repo_readme).unwrap(), README_TEXT);
    }

    #[test]
    fn ensure_directory_creates_readme_once() {
        let tmp = temp_mods();
        let mods = tmp.dir.join("mods");
        ensure_mods_directory(&mods).unwrap();
        assert_eq!(
            std::fs::read_to_string(mods.join("README.txt")).unwrap(),
            README_TEXT
        );
        std::fs::write(mods.join("README.txt"), "vlastní").unwrap();
        ensure_mods_directory(&mods).unwrap();
        assert_eq!(
            std::fs::read_to_string(mods.join("README.txt")).unwrap(),
            "vlastní"
        );
    }

    #[test]
    fn priority_and_alphabetical_tiebreak_with_conflicts() {
        let tmp = temp_mods();
        write_mod(
            &tmp.dir,
            "b-mod",
            "name = \"B\"\npriority = 10\n",
            &[("Package-1.zip", &zip_bytes(&[("a.xml", b"b")]))],
        );
        write_mod(
            &tmp.dir,
            "a-mod",
            "name = \"A\"\npriority = 10\n",
            &[("Package-1.zip", &zip_bytes(&[("a.xml", b"a")]))],
        );
        write_mod(
            &tmp.dir,
            "c-mod",
            "name = \"C\"\npriority = 99\n",
            &[("Other-1.zip", &zip_bytes(&[("a.xml", b"c")]))],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        // Shodná priorita: abecedně dřívější složka vyhrává.
        let winner = manager
            .override_path(Path::new("Package-1.zip"))
            .expect("override");
        assert!(winner.ends_with("a-mod/dlc/Package-1.zip"), "{winner:?}");
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.conflicts.len(), 1);
        assert_eq!(snapshot.conflicts[0].winner, "a-mod");
        assert_eq!(snapshot.conflicts[0].shadowed, vec!["b-mod"]);
        let a_mod = snapshot.mods.iter().find(|m| m.folder == "a-mod").unwrap();
        assert_eq!(a_mod.active_overrides, vec!["Package-1.zip"]);

        // Vyšší priorita přebije abecední pořadí.
        write_mod(
            &tmp.dir,
            "b-mod",
            "name = \"B\"\npriority = 11\n",
            &[("Package-1.zip", &zip_bytes(&[("a.xml", b"b")]))],
        );
        manager.reload();
        let winner = manager
            .override_path(Path::new("Package-1.zip"))
            .expect("override");
        assert!(winner.ends_with("b-mod/dlc/Package-1.zip"), "{winner:?}");
    }

    #[test]
    fn disabled_mods_and_disabled_mod_do_not_serve() {
        let tmp = temp_mods();
        write_mod(&tmp.dir, "mod", "name = \"M\"\n", &[("icon.png", b"png")]);
        let manager = ModsManager::new(false, tmp.dir.clone(), tmp.dir.join("dlc"));
        assert!(manager.override_path(Path::new("icon.png")).is_none());
        assert!(manager.snapshot().mods[0].active_overrides.is_empty());
        manager.set_enabled(true);
        assert!(manager.override_path(Path::new("icon.png")).is_some());
        // Vypnutí jednotlivého modu přes manifest.
        let snapshot = manager.set_mod_enabled("mod", false).unwrap();
        assert!(!snapshot.mods[0].enabled);
        assert!(manager.override_path(Path::new("icon.png")).is_none());
        let manifest = std::fs::read_to_string(tmp.dir.join("mod/mod.toml")).unwrap();
        assert!(manifest.contains("enabled = false"), "{manifest}");
        assert!(manifest.contains("name = \"M\""), "{manifest}");
        manager.set_mod_enabled("mod", true).unwrap();
        assert!(manager.override_path(Path::new("icon.png")).is_some());
    }

    #[test]
    fn manifest_validation() {
        let tmp = temp_mods();
        // Chybějící manifest.
        std::fs::create_dir_all(tmp.dir.join("bez-manifestu/dlc")).unwrap();
        // Neplatný TOML.
        write_mod(&tmp.dir, "rozbity", "name = [", &[]);
        // Chybějící name.
        write_mod(&tmp.dir, "bez-jmena", "version = \"1\"\n", &[]);
        // Neznámý klíč (překlep) se nahlásí, ne tiše ignoruje.
        write_mod(&tmp.dir, "prekle", "name = \"X\"\npriorty = 5\n", &[]);
        // Platný minimální manifest: enabled/priority výchozí.
        write_mod(&tmp.dir, "ok", "name = \"OK\"\n", &[("a.txt", b"a")]);
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        let snapshot = manager.snapshot();
        let by_folder = |folder: &str| {
            snapshot
                .mods
                .iter()
                .find(|module| module.folder == folder)
                .unwrap()
        };
        assert!(!by_folder("bez-manifestu").valid);
        assert!(!by_folder("rozbity").valid);
        assert!(!by_folder("bez-jmena").valid);
        assert!(!by_folder("prekle").valid);
        assert!(by_folder("ok").valid);
        assert!(by_folder("ok").enabled);
        assert_eq!(by_folder("ok").priority, 0);
        assert!(manager.override_path(Path::new("a.txt")).is_some());
        // Neplatný mod nejde přepnout přes dashboard API vrstvu.
        assert!(manager.set_mod_enabled("rozbity", true).is_err());
        assert!(manager.set_mod_enabled("../ven", true).is_err());
    }

    #[test]
    fn forbidden_paths_and_extensions_are_ignored() {
        let tmp = temp_mods();
        write_mod(
            &tmp.dir,
            "mod",
            "name = \"M\"\n",
            &[
                ("ok.zip", &zip_bytes(&[("a.xml", b"a")])),
                ("evil.exe", b"MZ"),
                ("script.sh", b"#!/bin/sh"),
                ("config.toml", b"x"),
                ("users.db", b"x"),
                ("town.land", b"x"),
                ("currency.txt", b"x"),
                ("token.txt", b"x"),
                ("data/secret.txt", b"x"),
                ("config/settings.txt", b"x"),
                ("noext", b"x"),
            ],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        let snapshot = manager.snapshot();
        let module = &snapshot.mods[0];
        assert_eq!(module.overrides, vec!["ok.zip"]);
        assert_eq!(module.invalid_files.len(), 10, "{:?}", module.invalid_files);
        for path in ["evil.exe", "config.toml", "data/secret.txt", "token.txt"] {
            assert!(manager.override_path(Path::new(path)).is_none(), "{path}");
        }
        // Path traversal v požadavku nikdy netrefí override.
        assert!(manager.override_path(Path::new("../ok.zip")).is_none());
        assert!(manager.override_path(Path::new("/etc/passwd")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_outside_mod_are_ignored() {
        let tmp = temp_mods();
        let outside = tmp.dir.join("outside.txt");
        std::fs::write(&outside, b"secret").unwrap();
        write_mod(&tmp.dir, "mod", "name = \"M\"\n", &[("real.txt", b"real")]);
        std::os::unix::fs::symlink(&outside, tmp.dir.join("mod/dlc/link.txt")).unwrap();
        std::os::unix::fs::symlink(&tmp.dir, tmp.dir.join("mod/dlc/dirlink")).unwrap();
        // Symlink uvnitř modu na vlastní soubor je v pořádku.
        std::os::unix::fs::symlink(
            tmp.dir.join("mod/dlc/real.txt"),
            tmp.dir.join("mod/dlc/alias.txt"),
        )
        .unwrap();
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        assert!(manager.override_path(Path::new("link.txt")).is_none());
        assert!(
            manager
                .override_path(Path::new("dirlink/outside.txt"))
                .is_none()
        );
        assert!(manager.override_path(Path::new("alias.txt")).is_some());
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mods[0].invalid_files.len(), 2);
    }

    #[test]
    fn zip_bomb_and_forbidden_zip_entries_are_ignored() {
        let tmp = temp_mods();
        // Zip bomba: vysoce komprimovatelný velký obsah.
        let bomb = zip_bytes(&[("big.xml", &vec![0u8; 64 * 1024 * 1024])]);
        let evil = zip_bytes(&[("../evil.xml", b"x"), ("run.exe", b"MZ")]);
        let good = zip_bytes(&[("menu/title.rgb", b"rgb"), ("gamescript.xml", b"<x/>")]);
        write_mod(
            &tmp.dir,
            "mod",
            "name = \"M\"\n",
            &[
                ("Bomb-1.zip", &bomb),
                ("Evil-1.zip", &evil),
                ("Good-1.zip", &good),
                ("Broken-1.zip", b"not a zip"),
            ],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        assert!(manager.override_path(Path::new("Bomb-1.zip")).is_none());
        assert!(manager.override_path(Path::new("Evil-1.zip")).is_none());
        assert!(manager.override_path(Path::new("Broken-1.zip")).is_none());
        assert!(manager.override_path(Path::new("Good-1.zip")).is_some());
        assert_eq!(manager.snapshot().mods[0].invalid_files.len(), 3);
    }

    #[test]
    fn enabling_mods_installs_and_enables_title_screen() {
        let tmp = temp_mods();
        let mods_dir = tmp.dir.join("mods");
        // Vypnuté mods: title screen se neinstaluje.
        let manager = ModsManager::new(false, mods_dir.clone(), tmp.dir.join("dlc"));
        assert!(manager.snapshot().mods.is_empty());
        assert!(!mods_dir.join(crate::title_screen_mod::MOD_FOLDER).exists());
        // Zapnutí mods stačí: mod se sám nainstaluje, zapne
        // a servíruje override balíček.
        manager.set_enabled(true);
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .expect("title screen mod po zapnutí mods");
        assert!(info.valid, "error: {:?}", info.error);
        assert!(info.enabled);
        assert!(info.builtin);
        assert!(
            info.active_overrides
                .iter()
                .any(|path| path.ends_with("SystemMenus-r489034-ZQF3WHG4.zip")),
            "{:?}",
            info.active_overrides
        );
        assert!(
            manager
                .override_path(Path::new(crate::title_screen_mod::SYSTEM_MENUS_PACKAGE))
                .is_some()
        );
        // Vypnutí mods_enabled mod zase vypne (neservíruje se).
        manager.set_enabled(false);
        assert!(
            manager
                .override_path(Path::new(crate::title_screen_mod::SYSTEM_MENUS_PACKAGE))
                .is_none()
        );
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .unwrap();
        assert!(info.active_overrides.is_empty());
    }

    #[test]
    fn title_screen_suppression_covers_package_and_indexes() {
        // Event restore: Eden title screen mod se po dobu
        // aktivního eventu neservíruje (balíček ani indexy),
        // ostatní mody ano; po skončení se zase servíruje.
        let tmp = temp_mods();
        let mods_dir = tmp.dir.join("mods");
        write_mod(
            &mods_dir,
            "jiny-mod",
            "name = \"Jiný\"\n",
            &[("Other-1.zip", &zip_bytes(&[("a.xml", b"x")]))],
        );
        let manager = ModsManager::new(true, mods_dir, tmp.dir.join("dlc"));
        let package = Path::new(crate::title_screen_mod::SYSTEM_MENUS_PACKAGE);
        assert!(manager.override_path(package).is_some());
        assert!(manager.eden_title_screen_active());
        let index_override = manager
            .snapshot()
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .and_then(|m| {
                m.active_overrides
                    .iter()
                    .find(|path| path.contains("DLCIndex"))
                    .cloned()
            });

        assert!(manager.set_title_screen_suppressed(true));
        assert!(!manager.set_title_screen_suppressed(true));
        assert!(manager.title_screen_suppressed());
        assert!(manager.snapshot().title_screen_suppressed);
        assert!(manager.override_path(package).is_none());
        if let Some(index) = &index_override {
            assert!(manager.override_path(Path::new(index)).is_none(), "{index}");
        }
        assert!(!manager.eden_title_screen_active());
        // Jiný mod se servíruje dál.
        assert!(manager.override_path(Path::new("Other-1.zip")).is_some());

        assert!(manager.set_title_screen_suppressed(false));
        assert!(manager.override_path(package).is_some());
        assert!(manager.eden_title_screen_active());
    }

    #[test]
    fn whitelist_mno_btp_bga_and_wav_with_limits() {
        let tmp = temp_mods();
        let wav = {
            let mut bytes = b"RIFF".to_vec();
            bytes.extend_from_slice(&36u32.to_le_bytes());
            bytes.extend_from_slice(b"WAVEfmt ");
            bytes.extend_from_slice(&[0u8; 16]);
            bytes
        };
        write_mod(
            &tmp.dir,
            "mod",
            "name = \"M\"\n",
            &[
                ("menu.mno", b"StartGroup \"A\"\nEndGroup\n"),
                ("anim.btp", b"btp"),
                ("anim.bga", b"bga"),
                ("sound.wav", &wav),
                ("fake.wav", b"not a wav"),
            ],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        let snapshot = manager.snapshot();
        let module = snapshot.mods.iter().find(|m| m.folder == "mod").unwrap();
        for path in ["menu.mno", "anim.btp", "anim.bga", "sound.wav"] {
            assert!(
                module.overrides.contains(&path.to_owned()),
                "{path}: {:?}",
                module.overrides
            );
            assert!(manager.override_path(Path::new(path)).is_some(), "{path}");
        }
        assert!(manager.override_path(Path::new("fake.wav")).is_none());
        assert!(
            module.invalid_files.iter().any(|f| f.contains("RIFF/WAVE")),
            "{:?}",
            module.invalid_files
        );
    }

    #[test]
    fn manifest_v2_targets_dependencies_revision_and_index_generation() {
        let tmp = temp_mods();
        let dlc = tmp.dir.join("dlc");
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        // Index provozovatele: revize 500000, balíček Gamescripts.
        let index_xml = "<DlcIndex><Package><FileSize val=\"1\" />            <UncompressedFileSize val=\"2\" /><IndexFileCRC val=\"3\" />            <FileName val=\"Main:Gamescripts-r500000.zip\" /></Package></DlcIndex>";
        std::fs::write(
            dlc.join("dlc/DLCIndex-v4-70-1-x.zip"),
            zip_bytes(&[("index.xml", index_xml.as_bytes())]),
        )
        .unwrap();
        std::fs::write(dlc.join("Gamescripts-r500000.zip"), b"original").unwrap();

        write_mod(
            &tmp.dir,
            "base-mod",
            "name = \"Base\"\n",
            &[("base.txt", b"base")],
        );
        write_mod(
            &tmp.dir,
            "v2-mod",
            "name = \"V2\"\nmanifest_version = 2\n             targets = [\"Gamescripts-*.zip\"]\n             dlc_revision_min = 400000\ndlc_revision_max = 600000\n             dependencies = [\"base-mod\"]\n             generate_index_overrides = true\n",
            &[
                ("Gamescripts-r500000.zip", &zip_bytes(&[("a.xml", b"a")])),
                ("Other-r1.zip", &zip_bytes(&[("b.xml", b"b")])),
            ],
        );
        // Závislost na chybějícím modu blokuje.
        write_mod(
            &tmp.dir,
            "orphan",
            "name = \"Orphan\"\nmanifest_version = 2\ndependencies = [\"chybi\"]\n",
            &[("orphan.txt", b"x")],
        );
        // Revize mimo rozsah blokuje.
        write_mod(
            &tmp.dir,
            "old-mod",
            "name = \"Old\"\nmanifest_version = 2\ndlc_revision_max = 1000\n",
            &[("old.txt", b"x")],
        );
        // V2 pole bez manifest_version = 2 je neplatné.
        write_mod(
            &tmp.dir,
            "bad-v2",
            "name = \"Bad\"\ntargets = [\"*.zip\"]\n",
            &[("bad.txt", b"x")],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), dlc.clone());
        let snapshot = manager.snapshot();
        let by_folder = |folder: &str| snapshot.mods.iter().find(|m| m.folder == folder).unwrap();
        let v2 = by_folder("v2-mod");
        assert!(v2.valid, "{:?}", v2.error);
        assert_eq!(v2.manifest_version, 2);
        assert!(v2.blocked_reason.is_none(), "{:?}", v2.blocked_reason);
        // Soubor mimo targets se neservíruje a varuje.
        assert!(manager.override_path(Path::new("Other-r1.zip")).is_none());
        assert!(
            v2.warnings.iter().any(|w| w.contains("mimo cílové")),
            "{:?}",
            v2.warnings
        );
        // Generovaný override indexu se servíruje a náhled ho ukazuje.
        assert!(
            manager
                .override_path(Path::new("dlc/DLCIndex-v4-70-1-x.zip"))
                .is_some(),
            "aktivní: {:?}",
            v2.active_overrides
        );
        assert!(
            v2.preview
                .iter()
                .any(|line| line.contains("DLCIndex-v4-70-1-x.zip")),
            "{:?}",
            v2.preview
        );
        assert!(by_folder("orphan").blocked_reason.is_some());
        assert!(manager.override_path(Path::new("orphan.txt")).is_none());
        assert!(by_folder("old-mod").blocked_reason.is_some());
        assert!(!by_folder("bad-v2").valid);
        // Náhled na výslovnou žádost nic nezapisuje do modu.
        let preview = preview_mod(&tmp.dir, &dlc, "v2-mod").unwrap();
        assert!(
            preview
                .iter()
                .any(|line| line.contains("Gamescripts-r500000.zip")),
            "{preview:?}"
        );
    }

    #[test]
    fn menu_linter_and_rgb_sidecar_warnings_do_not_invalidate() {
        let tmp = temp_mods();
        let rgb = crate::town_viewer_dlc::encode_rgb4444(&crate::town_viewer_dlc::RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![255; 16],
        })
        .unwrap();
        write_mod(
            &tmp.dir,
            "mod",
            "name = \"M\"\n",
            &[
                (
                    "titlescreen.mnt",
                    b"StartGroup \"A\"\nStdLayer \"Bg g Missing center\", {0,0,1,1}\n",
                ),
                ("bg.rgb", &rgb),
                ("bg.txt", b"3,3"),
                ("logo.rgb", &rgb),
            ],
        );
        let manager = ModsManager::new(true, tmp.dir.clone(), tmp.dir.join("dlc"));
        let snapshot = manager.snapshot();
        let module = snapshot.mods.iter().find(|m| m.folder == "mod").unwrap();
        assert!(module.valid);
        assert!(
            manager
                .override_path(Path::new("titlescreen.mnt"))
                .is_some()
        );
        let warnings = module.warnings.join("\n");
        assert!(warnings.contains("nevyvážené skupiny"), "{warnings}");
        assert!(warnings.contains("Missing"), "{warnings}");
        assert!(warnings.contains("nesedí s hlavičkovou"), "{warnings}");
        assert!(warnings.contains("chybí sidecar"), "{warnings}");
    }

    #[test]
    fn separate_title_screen_disable_is_remembered() {
        let tmp = temp_mods();
        let mods_dir = tmp.dir.join("mods");
        let manager = ModsManager::new(true, mods_dir.clone(), tmp.dir.join("dlc"));
        // Samostatné vypnutí v dashboardu.
        let snapshot = manager
            .set_mod_enabled(crate::title_screen_mod::MOD_FOLDER, false)
            .unwrap();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .unwrap();
        assert!(!info.enabled);
        assert!(info.active_overrides.is_empty());
        // Vypnutí a opětovné zapnutí mods ho znovu nezapne.
        manager.set_enabled(false);
        manager.set_enabled(true);
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .unwrap();
        assert!(!info.enabled, "opt-out se musí pamatovat");
        assert!(
            manager
                .override_path(Path::new(crate::title_screen_mod::SYSTEM_MENUS_PACKAGE))
                .is_none()
        );
        // Ruční zapnutí opt-out smaže a mod zase servíruje.
        let snapshot = manager
            .set_mod_enabled(crate::title_screen_mod::MOD_FOLDER, true)
            .unwrap();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == crate::title_screen_mod::MOD_FOLDER)
            .unwrap();
        assert!(info.enabled);
        assert!(
            manager
                .override_path(Path::new(crate::title_screen_mod::SYSTEM_MENUS_PACKAGE))
                .is_some()
        );
    }
    #[test]
    fn atomic_package_index_group_blocks_mismatched_winners() {
        let tmp = temp_mods();
        let mods_dir = tmp.dir.join("mods");
        // Balíček vyhrává a-mod, index popisující tentýž
        // balíček vyhrává b-mod: skupina se zablokuje celá.
        write_mod(
            &mods_dir,
            "a-mod",
            "name = \"A\"\npriority = 20\n",
            &[("SystemMenus-r1.zip", &zip_bytes(&[("a.xml", b"a")]))],
        );
        let index_xml =
            "<DlcIndex><Package><FileName val=\"Main:SystemMenus-r1.zip\" /></Package></DlcIndex>";
        write_mod(
            &mods_dir,
            "b-mod",
            "name = \"B\"\npriority = 20\n",
            &[(
                "dlc/DLCIndex-v4-69-1-x.zip",
                &zip_bytes(&[("index.xml", index_xml.as_bytes())]),
            )],
        );
        // Nesouvisející soubor se servíruje dál.
        write_mod(
            &mods_dir,
            "c-mod",
            "name = \"C\"\n",
            &[("icon.png", b"png")],
        );
        let manager = ModsManager::new(true, mods_dir, tmp.dir.join("dlc"));
        assert!(
            manager
                .override_path(Path::new("SystemMenus-r1.zip"))
                .is_none()
        );
        assert!(
            manager
                .override_path(Path::new("dlc/DLCIndex-v4-69-1-x.zip"))
                .is_none()
        );
        assert!(manager.override_path(Path::new("icon.png")).is_some());
        let snapshot = manager.snapshot();
        assert_eq!(
            snapshot.blocked_groups.len(),
            1,
            "{:?}",
            snapshot.blocked_groups
        );
        assert!(
            snapshot.blocked_groups[0]
                .mods
                .contains(&"a-mod".to_owned())
        );
        assert!(
            snapshot.blocked_groups[0]
                .mods
                .contains(&"b-mod".to_owned())
        );
        // Event suppression kryje i cizí SystemMenus/index.
        manager.set_title_screen_suppressed(true);
        assert!(manager.override_path(Path::new("icon.png")).is_some());
    }

    #[test]
    fn event_suppression_covers_foreign_system_menus() {
        let tmp = temp_mods();
        let mods_dir = tmp.dir.join("mods");
        write_mod(
            &mods_dir,
            "foreign",
            "name = \"Foreign\"\npriority = 99\n",
            &[("SystemMenus-r9.zip", &zip_bytes(&[("a.xml", b"x")]))],
        );
        let manager = ModsManager::new(true, mods_dir, tmp.dir.join("dlc"));
        assert!(
            manager
                .override_path(Path::new("SystemMenus-r9.zip"))
                .is_some()
        );
        manager.set_title_screen_suppressed(true);
        assert!(
            manager
                .override_path(Path::new("SystemMenus-r9.zip"))
                .is_none()
        );
    }
}
