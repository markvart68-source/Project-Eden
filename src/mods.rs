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

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// Obsah `mods/README.txt` (vytvoří se při startu, pokud chybí;
/// stejný soubor je i v repozitáři, hlídá to test).
pub const README_TEXT: &str = "\
Sem patří mody: každá podsložka je jeden mod s manifestem mod.toml
(name, version, description, priority, enabled) a soubory pod dlc/,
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
(name, version, description, priority, enabled) and files under dlc/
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
const ALLOWED_EXTENSIONS: [&str; 15] = [
    "zip", "xml", "txt", "json", "rgb", "bcell", "bsv2", "bsv3", "png", "jpg", "jpeg", "webp",
    "mnt", "mns", "svg",
];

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
}

impl Default for ModManifest {
    fn default() -> Self {
        Self {
            name: String::new(),
            version: String::new(),
            description: String::new(),
            priority: 0,
            enabled: true,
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

/// Načtený index modů.
#[derive(Debug, Clone, Default)]
pub struct ModIndex {
    pub mods: Vec<ModInfo>,
    pub conflicts: Vec<ModConflict>,
    /// Vítězný override: relativní DLC cesta (s `/`) ->
    /// kanonická cesta souboru v modu.
    winners: BTreeMap<String, PathBuf>,
    /// Kanonický kořen mods adresáře (kontrola symlinků
    /// při servírování); `None`, když adresář neexistuje.
    canonical_root: Option<PathBuf>,
}

/// Stav modů pro dashboard API.
#[derive(Debug, Clone, Serialize)]
pub struct ModsSnapshot {
    /// Celkové zapnutí modů (`mods_enabled`, živý stav).
    pub enabled: bool,
    /// Adresář modů z konfigurace.
    pub directory: String,
    pub mods: Vec<ModInfo>,
    pub conflicts: Vec<ModConflict>,
}

struct ModsInner {
    enabled: bool,
    index: ModIndex,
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
        let index = scan_mods(&directory, enabled);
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
            inner: Mutex::new(ModsInner { enabled, index }),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.lock().expect("mods mutex je otrávený").enabled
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
        let index = scan_mods(&self.directory, enabled);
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
        let index = scan_mods(&self.directory, enabled);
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
            mods: inner.index.mods.clone(),
            conflicts: inner.index.conflicts.clone(),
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
}

/// Načte index modů z adresáře. Nikdy nepanikaří: neplatné
/// mody/soubory se zalogují a přeskočí.
fn scan_mods(directory: &Path, mods_enabled: bool) -> ModIndex {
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

    // Vítězové konfliktů: jen platné a zapnuté mody, vyšší
    // priority vyhrává, při shodě abecedně dřívější složka.
    let mut candidates: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, module) in scanned.iter().enumerate() {
        if !module.info.valid || !module.info.enabled {
            continue;
        }
        for key in module.files.keys() {
            candidates.entry(key.clone()).or_default().push(index);
        }
    }
    let mut winners: BTreeMap<String, PathBuf> = BTreeMap::new();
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
    for module in &mut scanned {
        module.info.overrides.sort();
        module.info.active_overrides.sort();
        module.info.invalid_files.sort();
    }
    ModIndex {
        mods: scanned.into_iter().map(|module| module.info).collect(),
        conflicts,
        winners,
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
    };
    let invalid = |info: ModInfo, error: String| {
        tracing::warn!(folder, %error, "neplatný mod se ignoruje");
        ScannedMod {
            info: ModInfo {
                error: Some(error),
                ..info
            },
            files: BTreeMap::new(),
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
    info.version = manifest.version;
    info.description = manifest.description;
    info.priority = manifest.priority;
    info.enabled = manifest.enabled;
    info.valid = true;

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
    ScannedMod { info, files }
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
}
