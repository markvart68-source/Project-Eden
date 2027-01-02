//! Dávka 2 z analýzy klienta: nástroje kolem DLC balíčků
//! a modů (jen hlášení, nikdy automatické opravy).
//!
//! - Dynamické hledání balíčku SystemMenus z DLC indexů
//!   provozovatele místo natvrdo staré cesty: úplné DLC
//!   obsahuje mnoho historických revizí, takže rozhodne
//!   nejnovější index a v něm nejvyšší revize, ale jen
//!   mezi balíčky, které v DLC fyzicky existují (záznam
//!   v indexu bez souboru na disku nesmí vyhrát, jinak
//!   title screen mod nemá s čím sloučit a servíruje jen
//!   fallback bez ostatních menu). Chybějící cesta
//!   z nejnovějšího indexu se vrací zvlášť, aby se na ní
//!   servíroval tentýž sloučený balíček, který klient
//!   podle indexu stahuje. Jen shoda verze indexu
//!   i revize na víc existujících cestách je
//!   nejednoznačnost, při které se vestavěný title screen
//!   mod nezapne a důvod se ohlásí (viz [`crate::title_screen_mod`]).
//! - Validátor DLC balíčků jako rozšíření `dlc check`:
//!   BGrm index (položka `0`), vnořený ZIP (položka `1`),
//!   shoda názvů index ↔ disk, duplicity, velikosti,
//!   jazyk textpoolů, verze indexů a počáteční balíčky.
//! - Linter menu definic pro mody (`.mnt`/`.mns`/`.mno`):
//!   vyváženost skupin, známá klíčová slova, odkazy na
//!   grafiku a fonty. Jen varování, mod se kvůli němu
//!   nikdy nezneplatní.
//! - `.rgb` validace a volba formátu: oba sidecary
//!   (volný `.txt` vedle `.rgb` i `.txt` uvnitř balíčku),
//!   logická velikost ze sidecaru vs. hlavičková velikost,
//!   RGBA4444 vs. RGBA8888 podle typu grafiky.
//! - Generování override DLC indexů pro libovolný balíček
//!   a náhled změn (používá manifest modu v2, jen na
//!   výslovnou volbu provozovatele; viz [`crate::mods`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::town_viewer_dlc::{RgbaImage, encode_rgb4444, encode_rgb8888, rgb_dimensions};

/// Největší indexový soubor, který se čte do paměti.
const MAX_INDEX_BYTES: u64 = 64 * 1024 * 1024;
/// Nejvíc balíčků, které validátor otevře (centrální
/// adresář zipu, nic se nerozbaluje na disk).
const MAX_VALIDATED_PACKAGES: usize = 5_000;
/// Nejvíc nálezů v každé kategorii reportu.
const MAX_FINDINGS: usize = 200;
/// Nejhlubší zanoření při hledání balíčků v DLC složce.
const MAX_SCAN_DEPTH: usize = 5;

// ---------------------------------------------------------------------
// Parsování DLC indexů
// ---------------------------------------------------------------------

/// Jeden balíček z DLC indexu (rozšířené pole proti
/// [`crate::dlc_check::ManifestPackage`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexPackage {
    /// Surová hodnota `FileName` (např. `4_62:SystemMenus-….zip`).
    pub file_name: String,
    /// Samotný název souboru bez prefixu před dvojtečkou.
    pub basename: String,
    /// Prefix před dvojtečkou (`Main`, `4_62`, …), pokud je.
    pub prefix: Option<String>,
    /// `LocalDir name="…"`, pokud ho index uvádí.
    pub local_dir: Option<String>,
    pub size: Option<u64>,
    pub uncompressed_size: Option<u64>,
    pub crc32: Option<u32>,
    /// Balíček označený jako počáteční (`<Initial …/>`
    /// nebo atribut `initial`).
    pub initial: bool,
    /// Jazyk z indexu (`<Language …/>`) nebo z názvu
    /// textpool balíčku.
    pub language: Option<String>,
}

/// Jeden přečtený DLC index ze složky provozovatele.
#[derive(Debug, Clone)]
pub struct DlcIndexFile {
    /// Relativní cesta indexu v DLC složce (`dlc/DLCIndex-….zip`).
    pub relative_path: String,
    /// Verze klienta z názvu indexu (`4.69.5`), pokud jde poznat.
    pub version: Option<String>,
    pub packages: Vec<IndexPackage>,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(start) = tag.find(&needle) {
            let start = start + needle.len();
            if let Some(end) = tag[start..].find(quote) {
                return Some(tag[start..start + end].to_owned());
            }
        }
    }
    None
}

fn child_val(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = block.find(&open)?;
    // Jen vlastní tag, ne následující prvky bloku (jinak by
    // LocalDir bez val chytilo val z FileSize).
    let rest = &block[start..];
    let tag_text = &rest[..rest.find('>').map_or(rest.len(), |end| end + 1)];
    attr(tag_text, "val").or_else(|| attr(tag_text, "name"))
}

/// Jazyk z názvu balíčku/složky (`textpools-en`,
/// `Textpool-cs-…`, `…-en.zip` u textpoolu).
fn language_from_name(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    for marker in ["textpools-", "textpool-", "textpools_", "textpool_"] {
        if let Some(rest) = lower.split(marker).nth(1) {
            // `cs-r123` -> cs, `en-us-r123` -> en-us.
            let mut parts = rest.split('-');
            let first = parts.next().unwrap_or_default();
            if (2..=3).contains(&first.len()) && first.chars().all(|c| c.is_ascii_alphabetic()) {
                if let Some(second) = parts.next()
                    && second.len() == 2
                    && second.chars().all(|c| c.is_ascii_alphabetic())
                {
                    return Some(format!("{first}-{second}"));
                }
                return Some(first.to_owned());
            }
        }
    }
    None
}

/// Parsuje balíčky z textu DLC indexu (jen čtení).
pub fn parse_index_packages(text: &str) -> Vec<IndexPackage> {
    let mut packages = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<Package") {
        let Some(end_rel) = rest[start..].find("</Package>") else {
            break;
        };
        let block = &rest[start..start + end_rel];
        if let Some(file_name) = child_val(block, "FileName") {
            let (prefix, basename) = match file_name.rsplit_once(':') {
                Some((prefix, base)) => (Some(prefix.trim().to_owned()), base.trim().to_owned()),
                None => (None, file_name.trim().to_owned()),
            };
            let initial = block.contains("<Initial")
                || attr(block, "initial")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                || child_val(block, "Initial")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
            let language = child_val(block, "Language")
                .map(|v| v.to_ascii_lowercase())
                .or_else(|| language_from_name(&basename));
            packages.push(IndexPackage {
                file_name,
                basename,
                prefix,
                local_dir: child_val(block, "LocalDir"),
                size: child_val(block, "FileSize").and_then(|v| v.parse().ok()),
                uncompressed_size: child_val(block, "UncompressedFileSize")
                    .and_then(|v| v.parse().ok()),
                crc32: child_val(block, "IndexFileCRC").and_then(|v| v.parse().ok()),
                initial,
                language,
            });
        }
        rest = &rest[start + end_rel..];
    }
    packages
}

/// Verze klienta z názvu indexu: `DLCIndex-v4-69-5-….zip`
/// i `DLCIndex-v4_69_….zip` -> `4.69.5` / `4.69`.
fn index_version(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let pos = lower.find("-v").or_else(|| lower.find("_v"))? + 2;
    let mut parts = Vec::new();
    let mut current = String::new();
    for ch in lower[pos..].chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if (ch == '-' || ch == '_' || ch == '.') && !current.is_empty() {
            parts.push(std::mem::take(&mut current));
            if parts.len() >= 3 {
                break;
            }
        } else {
            break;
        }
    }
    if !current.is_empty() && parts.len() < 3 {
        parts.push(current);
    }
    if parts.len() >= 2 {
        Some(parts.join("."))
    } else {
        None
    }
}

fn is_index_file_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("dlcindex") && (lower.ends_with(".zip") || lower.ends_with(".xml"))
}

/// Texty XML uvnitř indexového souboru (`.xml` přímo,
/// `.zip` po položkách). Chyba = prázdný seznam.
fn index_xml_texts(path: &Path) -> Vec<String> {
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    if bytes.len() as u64 > MAX_INDEX_BYTES {
        return Vec::new();
    }
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
    {
        return String::from_utf8(bytes).into_iter().collect();
    }
    let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
        return Vec::new();
    };
    let mut texts = Vec::new();
    for index in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(index) else {
            continue;
        };
        if entry.is_dir() || entry.size() > MAX_INDEX_BYTES {
            continue;
        }
        let mut content = Vec::new();
        if entry
            .by_ref()
            .take(MAX_INDEX_BYTES)
            .read_to_end(&mut content)
            .is_ok()
            && let Ok(text) = String::from_utf8(content)
            && text.contains("<Package")
        {
            texts.push(text);
        }
    }
    texts
}

/// Názvy balíčků uvedených v jednom DLC indexu (zip
/// s XML nebo holé XML); prázdné při nečitelnosti.
/// Atomické skupiny modů podle toho poznají, které
/// balíčky index popisuje.
pub fn index_package_basenames(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = index_xml_texts(path)
        .iter()
        .flat_map(|text| parse_index_packages(text))
        .map(|package| package.basename)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Přečte všechny DLC indexy z kořene DLC složky a její
/// podsložky `dlc/` (tam klient stahuje verzované indexy).
/// Jen čtení; nečitelné indexy se přeskočí.
pub fn read_dlc_indexes(dlc_dir: &Path) -> Vec<DlcIndexFile> {
    let mut indexes = Vec::new();
    for sub in ["", "dlc"] {
        let dir = if sub.is_empty() {
            dlc_dir.to_path_buf()
        } else {
            dlc_dir.join(sub)
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !is_index_file_name(name) || !path.is_file() {
                continue;
            }
            let mut packages = Vec::new();
            for text in index_xml_texts(&path) {
                packages.extend(parse_index_packages(&text));
            }
            indexes.push(DlcIndexFile {
                relative_path: if sub.is_empty() {
                    name.to_owned()
                } else {
                    format!("{sub}/{name}")
                },
                version: index_version(name),
                packages,
            });
        }
    }
    indexes
}

/// Revize balíčku z názvu (`SystemMenus-r489034-….zip`).
pub fn package_revision(name: &str) -> Option<u64> {
    let lower = name.to_ascii_lowercase();
    let mut best = None;
    for (index, _) in lower.match_indices("-r") {
        let digits: String = lower[index + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if digits.len() >= 4
            && let Ok(value) = digits.parse::<u64>()
        {
            best = Some(best.map_or(value, |old: u64| old.max(value)));
        }
    }
    best
}

/// Aktuální revize DLC provozovatele: nejvyšší revize
/// balíčku uvedená v jeho indexech. `None`, když index
/// žádný balíček s revizí neuvádí (rozsah v manifestu
/// modu pak nejde ověřit a jen se varuje).
pub fn current_dlc_revision(dlc_dir: &Path) -> Option<u64> {
    read_dlc_indexes(dlc_dir)
        .iter()
        .flat_map(|index| &index.packages)
        .filter_map(|package| package_revision(&package.basename))
        .max()
}

// ---------------------------------------------------------------------
// Dynamické hledání SystemMenus
// ---------------------------------------------------------------------

/// Výsledek hledání balíčku SystemMenus v DLC provozovatele.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemMenusDiscovery {
    /// Vybraná relativní cesta v DLC složce: balíček
    /// v DLC fyzicky existuje, takže se s ním dá
    /// sloučit override (z nejnovějšího indexu, v něm
    /// nejvyšší revize, mezi existujícími balíčky).
    /// `missing_index_paths` = cesty z indexu se stejnou
    /// nebo vyšší prioritou, jejichž soubor v DLC chybí
    /// (nejnovější index odkazuje na chybějící balíček):
    /// klient podle indexu stahuje právě je, takže se na
    /// nich má servírovat tentýž sloučený balíček
    /// a override indexy se generují i pro ně.
    /// `from_index` = vybranou cestu (nebo stejný název
    /// balíčku) uvádí aspoň jeden DLC index; `false` =
    /// žádný index SystemMenus neuvádí a rozhodla jen
    /// nejvyšší revize na disku (pak nevzniknou override
    /// indexy, servíruje se jen sloučený balíček).
    Found {
        relative_path: String,
        missing_index_paths: Vec<String>,
        from_index: bool,
    },
    /// Víc existujících cest se stejnou nejvyšší verzí
    /// indexu i revizí: nejde poznat, kterou klient
    /// stáhne, mod se nesmí zapnout.
    Ambiguous { candidates: Vec<String> },
    /// Žádný existující kandidát. `unresolved` = názvy
    /// z indexu, jejichž balíček v DLC chybí (nebo
    /// u nich nejde určit složku, protože index neuvádí
    /// `LocalDir`). Prázdné jen když DLC nemá index ani
    /// balíček.
    NotFound { unresolved: Vec<String> },
}

/// Bezpečná relativní cesta ze složky z indexu; odmítne
/// absolutní cesty, `..` a prázdné komponenty.
fn safe_index_dir(dir: &str) -> Option<String> {
    let dir = dir.trim().trim_matches(['/', '\\']);
    if dir.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in dir.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." || part.starts_with('.') {
            return None;
        }
        parts.push(part);
    }
    Some(parts.join("/"))
}

/// Všechny soubory v DLC složce (relativní cesty s `/`),
/// s limity hloubky a počtu; symlinky se nenásledují.
fn scan_dlc_files(dlc_dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut stack = vec![(dlc_dir.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, prefix, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if kind.is_dir() {
                if depth < MAX_SCAN_DEPTH {
                    stack.push((entry.path(), relative, depth + 1));
                }
            } else if kind.is_file() {
                files.push(relative);
                if files.len() >= 50_000 {
                    files.sort();
                    return files;
                }
            }
        }
    }
    files.sort();
    files
}

fn is_system_menus_name(basename: &str) -> bool {
    let lower = basename.to_ascii_lowercase();
    lower.starts_with("systemmenus") && lower.ends_with(".zip")
}

/// Verze indexu jako porovnatelný klíč (`4.69.5` ->
/// `[4, 69, 5]`); chybějící části jsou nuly.
fn index_version_key(version: Option<&str>) -> Option<[u64; 3]> {
    let version = version?;
    let mut key = [0u64; 3];
    for (slot, part) in key.iter_mut().zip(version.split('.')) {
        *slot = part.parse().ok()?;
    }
    Some(key)
}

/// Najde balíček SystemMenus dynamicky z DLC indexů
/// provozovatele (a pro určení složky i ze souborů na
/// disku), místo natvrdo staré cesty.
///
/// Úplné DLC obsahuje mnoho historických revizí
/// SystemMenus (každá verze klienta měla vlastní index),
/// takže víc kandidátů je normální stav, ne chyba.
/// Rozhodne kandidát z **nejnovějšího indexu** (verze
/// klienta v názvu indexu; index bez verze, např. hlavní,
/// je starší než jakýkoli verzovaný), při shodě verze
/// indexu **nejvyšší revize** balíčku (`-rNNNNN`) — ale
/// jen mezi balíčky, které v DLC **fyzicky existují**.
/// Záznam v nejnovějším indexu, jehož soubor na disku
/// chybí, nesmí vyhrát: title screen mod by neměl
/// původní balíček ke sloučení a servíroval by jen
/// fallback bez ostatních menu, který klient stáhne,
/// ale title screen se nezobrazí (živě alpha.26).
/// Místo toho vyhraje nejnovější existující revize
/// a chybějící cesta z indexu se vrátí v
/// `missing_index_paths`, aby se sloučený balíček
/// servíroval i na ní a override indexy se generovaly
/// pro obě revize. Stejný název balíčku existující
/// v jiné složce, než index uvádí, se použije ke
/// sloučení přednostně. Když žádný balíček z indexu
/// neexistuje, rozhodne nejvyšší revize na disku;
/// bez indexu i balíčku je výsledek `NotFound` bez
/// `unresolved`. Nejednoznačnost zůstává jen při shodě
/// verze indexu i revize na víc existujících cestách,
/// kdy nejde poznat, kterou klient stáhne.
pub fn discover_system_menus(dlc_dir: &Path) -> SystemMenusDiscovery {
    let indexes = read_dlc_indexes(dlc_dir);
    let on_disk: Vec<String> = scan_dlc_files(dlc_dir)
        .into_iter()
        .filter(|path| path.rsplit('/').next().is_some_and(is_system_menus_name))
        .collect();
    let on_disk_set: HashSet<&str> = on_disk.iter().map(String::as_str).collect();

    // Kandidát z indexu -> nejlepší (verze indexu,
    // revize), ve které je uvedený. Stejný balíček ve
    // víc indexech je jeden kandidát s nejnovější verzí
    // indexu. Kandidát může na disku chybět; o výběru
    // rozhoduje až existence souboru.
    let mut candidates: BTreeMap<String, (Option<[u64; 3]>, Option<u64>)> = BTreeMap::new();
    let mut unresolved: BTreeSet<String> = BTreeSet::new();
    let note_candidate = |candidates: &mut BTreeMap<String, (Option<[u64; 3]>, Option<u64>)>,
                          path: String,
                          version: Option<[u64; 3]>| {
        let revision = package_revision(path.rsplit('/').next().unwrap_or(&path));
        let entry = candidates.entry(path).or_insert((version, revision));
        if version > entry.0 {
            entry.0 = version;
        }
    };
    for index in &indexes {
        let version = index_version_key(index.version.as_deref());
        for package in &index.packages {
            if !is_system_menus_name(&package.basename) {
                continue;
            }
            // Složka z indexu: `LocalDir` jiný než `dlc`/`Main`
            // je přímo relativní složka balíčku; `dlc` znamená
            // kořen DLC složky (generovaný manifest).
            let from_index = package.local_dir.as_deref().and_then(|dir| {
                if dir.eq_ignore_ascii_case("dlc") {
                    Some(package.basename.clone())
                } else if dir.eq_ignore_ascii_case("main") {
                    None
                } else {
                    safe_index_dir(dir).map(|dir| format!("{dir}/{}", package.basename))
                }
            });
            // Soubory na disku se stejným názvem: ke
            // sloučení se hodí existující balíček, i když
            // leží v jiné složce, než index uvádí.
            let disk_matches: Vec<&String> = on_disk
                .iter()
                .filter(|path| path.rsplit('/').next() == Some(package.basename.as_str()))
                .collect();
            match from_index {
                Some(candidate) => {
                    let exists = on_disk_set.contains(candidate.as_str());
                    note_candidate(&mut candidates, candidate, version);
                    if !exists {
                        for path in disk_matches {
                            note_candidate(&mut candidates, path.clone(), version);
                        }
                    }
                }
                None => {
                    // Složku určí soubor na disku se stejným názvem.
                    if disk_matches.is_empty() {
                        unresolved.insert(package.basename.clone());
                    } else {
                        for path in disk_matches {
                            note_candidate(&mut candidates, path.clone(), version);
                        }
                    }
                }
            }
        }
    }
    // Výběr jen z existujících balíčků z indexu; když
    // žádný neexistuje, nejvyšší revize na disku (pořád
    // dynamicky z DLC provozovatele, ne natvrdo).
    let mut pool: BTreeMap<String, (Option<[u64; 3]>, Option<u64>)> = candidates
        .iter()
        .filter(|(path, _)| on_disk_set.contains(path.as_str()))
        .map(|(path, key)| (path.clone(), *key))
        .collect();
    if pool.is_empty() {
        for path in &on_disk {
            note_candidate(&mut pool, path.clone(), None);
        }
    }
    let Some(best) = pool.values().copied().max() else {
        // Žádný existující balíček: názvy z indexu,
        // jejichž soubor v DLC chybí.
        for path in candidates.keys() {
            unresolved.insert(path.rsplit('/').next().unwrap_or(path).to_owned());
        }
        return SystemMenusDiscovery::NotFound {
            unresolved: unresolved.into_iter().collect(),
        };
    };
    let winners: Vec<String> = pool
        .into_iter()
        .filter(|(_, key)| *key == best)
        .map(|(path, _)| path)
        .collect();
    match winners.len() {
        1 => {
            let relative_path = winners.into_iter().next().expect("jeden vítěz");
            // Chybějící cesty z indexu se stejnou nebo
            // vyšší prioritou než vybraný existující
            // balíček: klient podle nejnovějšího indexu
            // stahuje je, ne vybranou starší revizi.
            let found_from_index = candidates.contains_key(&relative_path);
            // Jen chybějící cesty s nejvyšší prioritou:
            // klient jede podle nejnovějšího indexu, takže
            // servírovat sloučený balíček i na starších
            // chybějících cestách (a generovat pro ně
            // override indexy) je zbytečné a mátlo
            // discovery varování i počet override.
            let missing_best = candidates
                .iter()
                .filter(|(path, key)| {
                    **key >= best && *path != &relative_path && !on_disk_set.contains(path.as_str())
                })
                .map(|(_, key)| *key)
                .max();
            let missing_index_paths: Vec<String> = candidates
                .into_iter()
                .filter(|(path, key)| {
                    Some(*key) == missing_best
                        && path != &relative_path
                        && !on_disk_set.contains(path.as_str())
                })
                .map(|(path, _)| path)
                .collect();
            SystemMenusDiscovery::Found {
                relative_path,
                missing_index_paths,
                from_index: found_from_index,
            }
        }
        _ => SystemMenusDiscovery::Ambiguous {
            candidates: winners,
        },
    }
}

// ---------------------------------------------------------------------
// Validátor DLC balíčků (rozšíření dlc check, jen hlášení)
// ---------------------------------------------------------------------

/// Report validátoru balíčků. `ok` = žádné chyby
/// (varování a informace `ok` nemění; nic se neopravuje).
#[derive(Debug, Clone, Default, Serialize)]
pub struct PackageValidationReport {
    pub indexes_checked: usize,
    pub packages_checked: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub infos: Vec<String>,
    pub ok: bool,
}

fn push_capped(list: &mut Vec<String>, item: String) {
    if list.len() < MAX_FINDINGS && !list.contains(&item) {
        list.push(item);
    }
}

/// Názvy položek z centrálního adresáře ZIPu (surová
/// data). Zip čtečka přesné duplicity názvů tiše sloučí,
/// takže duplicity se hledají tady.
fn central_directory_names(bytes: &[u8]) -> Vec<String> {
    // EOCD: signatura PK\x05\x06, 22 B + komentář.
    let Some(eocd) = bytes.windows(4).rposition(|window| window == b"PK\x05\x06") else {
        return Vec::new();
    };
    if eocd + 22 > bytes.len() {
        return Vec::new();
    }
    let count = u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]) as usize;
    let central_size = u32::from_le_bytes([
        bytes[eocd + 12],
        bytes[eocd + 13],
        bytes[eocd + 14],
        bytes[eocd + 15],
    ]) as usize;
    let central_offset = u32::from_le_bytes([
        bytes[eocd + 16],
        bytes[eocd + 17],
        bytes[eocd + 18],
        bytes[eocd + 19],
    ]) as usize;
    // `bytes` může být jen konec souboru: centrální
    // adresář pak začíná na první signatuře PK\x01\x02.
    let central = match bytes.get(central_offset..central_offset.saturating_add(central_size)) {
        Some(central) if central.starts_with(b"PK\x01\x02") => central,
        _ => {
            let Some(start) = bytes.windows(4).position(|window| window == b"PK\x01\x02") else {
                return Vec::new();
            };
            &bytes[start..eocd.min(bytes.len())]
        }
    };
    let mut names = Vec::new();
    let mut pos = 0usize;
    while pos + 46 <= central.len() && names.len() < count.max(1) {
        if &central[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let name_len = u16::from_le_bytes([central[pos + 28], central[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([central[pos + 30], central[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([central[pos + 32], central[pos + 33]]) as usize;
        let Some(name) = central.get(pos + 46..pos + 46 + name_len) else {
            break;
        };
        names.push(String::from_utf8_lossy(name).into_owned());
        pos += 46 + name_len + extra_len + comment_len;
    }
    names
}

/// Duplicitní názvy (bez ohledu na velikost písmen)
/// z centrálního adresáře.
fn duplicate_names(bytes: &[u8]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for name in central_directory_names(bytes) {
        *counts.entry(name.to_ascii_lowercase()).or_default() += 1;
    }
    counts.into_iter().filter(|(_, count)| *count > 1).collect()
}

/// Kontrola jednoho zip balíčku: BGrm index, vnořený ZIP,
/// duplicity položek a velikosti. Vrací (chyby, varování,
/// velikost vnořeného zipu `1`, pokud existuje).
fn validate_package_zip(path: &Path, label: &str) -> (Vec<String>, Vec<String>, Option<u64>) {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) => {
            errors.push(format!("{label}: nelze otevřít ({err})"));
            return (errors, warnings, None);
        }
    };
    let mut archive = match zip::ZipArchive::new(file) {
        Ok(archive) => archive,
        Err(err) => {
            errors.push(format!("{label}: není platný ZIP ({err})"));
            return (errors, warnings, None);
        }
    };
    if archive.is_empty() {
        errors.push(format!("{label}: prázdný ZIP balíček"));
        return (errors, warnings, None);
    }
    // Přesné duplicity z centrálního adresáře (konec
    // souboru, ne celý balíček).
    {
        use std::io::{Seek, SeekFrom};
        let mut tail_file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(_) => return (errors, warnings, None),
        };
        let len = tail_file.metadata().map(|m| m.len()).unwrap_or(0);
        let tail_len = len.min(8 * 1024 * 1024);
        if tail_file.seek(SeekFrom::Start(len - tail_len)).is_ok() {
            let mut tail = Vec::new();
            if tail_file
                .by_ref()
                .take(tail_len)
                .read_to_end(&mut tail)
                .is_ok()
            {
                // Centrální adresář může začínat před ocasem;
                // pak se duplicity poznají jen z položek níže.
                for (name, count) in duplicate_names(&tail) {
                    errors.push(format!("{label}: duplicitní položka {name} ({count}×)"));
                }
            }
        }
    }
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    let mut outer: BTreeMap<String, (u64, Vec<u8>)> = BTreeMap::new();
    for index in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(index) else {
            errors.push(format!("{label}: nečitelná položka ZIPu #{index}"));
            continue;
        };
        let Ok(name) = entry.name().map(|name| name.into_owned()) else {
            errors.push(format!("{label}: položka ZIPu s neplatným názvem"));
            continue;
        };
        *names.entry(name.to_ascii_lowercase()).or_default() += 1;
        if entry.enclosed_name().is_none() && !entry.is_dir() {
            errors.push(format!("{label}: položka s nebezpečnou cestou {name}"));
        }
        if (name == "0" || name == "1") && !entry.is_dir() {
            // Jen hlavička: BGrm magic / PK vnořeného zipu.
            let mut head = vec![0u8; 8];
            let read = entry.by_ref().take(8).read(&mut head).unwrap_or(0);
            head.truncate(read);
            outer.insert(name, (entry.size(), head));
        }
    }
    for (name, count) in &names {
        if *count > 1 {
            errors.push(format!("{label}: duplicitní položka {name} ({count}×)"));
        }
    }
    let nested_size = outer.get("1").map(|(size, _)| *size);
    match (outer.get("0"), outer.get("1")) {
        (Some((_, head)), Some((_, nested_head))) => {
            if !head.starts_with(b"BGrm") {
                warnings.push(format!(
                    "{label}: položka 0 nezačíná BGrm indexem (začátek: {:?})",
                    String::from_utf8_lossy(head)
                ));
            }
            if !nested_head.starts_with(b"PK") {
                errors.push(format!("{label}: položka 1 není vnořený ZIP (nezačíná PK)"));
            } else if let Some(size) = nested_size {
                // Vnořený ZIP musí jít otevřít a nesmí mít
                // duplicitní/nebezpečné položky.
                if size <= 512 * 1024 * 1024
                    && let Ok(bytes) = std::fs::read(path)
                    && let Ok(mut outer_archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes))
                    && let Ok(mut nested_entry) = outer_archive.by_name("1")
                {
                    let mut nested_bytes = Vec::new();
                    if nested_entry
                        .by_ref()
                        .take(512 * 1024 * 1024)
                        .read_to_end(&mut nested_bytes)
                        .is_ok()
                    {
                        for (name, count) in duplicate_names(&nested_bytes) {
                            errors.push(format!(
                                "{label}: duplicitní vnořená položka {name} ({count}×)"
                            ));
                        }
                        match zip::ZipArchive::new(std::io::Cursor::new(nested_bytes)) {
                            Ok(mut nested) => {
                                let mut inner_names: BTreeMap<String, usize> = BTreeMap::new();
                                for index in 0..nested.len() {
                                    if let Ok(entry) = nested.by_index(index)
                                        && let Ok(name) = entry.name()
                                    {
                                        *inner_names
                                            .entry(name.to_ascii_lowercase())
                                            .or_default() += 1;
                                        if entry.enclosed_name().is_none() && !entry.is_dir() {
                                            errors.push(format!(
                                                "{label}: vnořená položka s nebezpečnou cestou {name}"
                                            ));
                                        }
                                        if entry.size() == 0 && !entry.is_dir() {
                                            warnings.push(format!(
                                                "{label}: vnořená položka {name} má nulovou velikost"
                                            ));
                                        }
                                    }
                                }
                                for (name, count) in inner_names {
                                    if count > 1 {
                                        errors.push(format!(
                                            "{label}: duplicitní vnořená položka {name} ({count}×)"
                                        ));
                                    }
                                }
                            }
                            Err(err) => errors.push(format!(
                                "{label}: vnořený ZIP (položka 1) nelze otevřít ({err})"
                            )),
                        }
                    }
                }
            }
        }
        (Some(_), None) => {
            errors.push(format!(
                "{label}: má BGrm index (položka 0), ale chybí vnořený ZIP (položka 1)"
            ));
        }
        (None, Some(_)) => {
            warnings.push(format!(
                "{label}: má vnořený ZIP (položka 1), ale chybí BGrm index (položka 0)"
            ));
        }
        (None, None) => {
            // Prostý ZIP (gamescripts apod.) je legitimní;
            // jen informace, ať je vidět, že se zkontroloval.
            warnings.push(format!(
                "{label}: prostý ZIP bez BGrm indexu a vnořeného ZIPu (0/1)"
            ));
        }
    }
    (errors, warnings, nested_size)
}

/// Zvaliduje DLC balíčky provozovatele proti jeho indexům
/// a struktuře balíčků. Jen hlášení: nic se nemění,
/// nemaže ani neopravuje.
pub fn validate_dlc_packages(dlc_dir: &Path) -> PackageValidationReport {
    let indexes = read_dlc_indexes(dlc_dir);
    let files = scan_dlc_files(dlc_dir);
    let mut report = PackageValidationReport {
        indexes_checked: indexes.len(),
        ..Default::default()
    };

    // Soubory na disku podle názvu (duplicity názvů v různých
    // složkách jsou nejednoznačnost pro klienta i mody).
    let mut disk_by_basename: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in &files {
        if let Some(base) = file.rsplit('/').next() {
            disk_by_basename
                .entry(base.to_ascii_lowercase())
                .or_default()
                .push(file.clone());
        }
    }
    for (base, paths) in &disk_by_basename {
        if paths.len() > 1 && base.ends_with(".zip") && !is_index_file_name(base) {
            push_capped(
                &mut report.warnings,
                format!(
                    "duplicitní název balíčku {base} ve víc složkách: {}",
                    paths.join(", ")
                ),
            );
        }
    }

    // Balíčky z indexů: duplicity, shoda názvů a velikostí,
    // jazyk, verze, počáteční balíčky.
    let mut index_versions: BTreeSet<String> = BTreeSet::new();
    let mut languages: BTreeSet<String> = BTreeSet::new();
    type IndexSighting = (String, Option<u64>, Option<u32>);
    let mut seen_in_index: BTreeMap<String, Vec<IndexSighting>> = BTreeMap::new();
    let mut initial_names: BTreeSet<String> = BTreeSet::new();
    let mut all_index_basenames: BTreeSet<String> = BTreeSet::new();
    for index in &indexes {
        if let Some(version) = &index.version {
            index_versions.insert(version.clone());
        }
        let mut in_this_index: BTreeMap<String, usize> = BTreeMap::new();
        for package in &index.packages {
            all_index_basenames.insert(package.basename.to_ascii_lowercase());
            *in_this_index
                .entry(package.basename.to_ascii_lowercase())
                .or_default() += 1;
            seen_in_index
                .entry(package.basename.to_ascii_lowercase())
                .or_default()
                .push((index.relative_path.clone(), package.size, package.crc32));
            if let Some(language) = &package.language {
                languages.insert(language.clone());
            }
            if package.initial {
                initial_names.insert(package.basename.clone());
            }
            // Shoda názvu: balíček z indexu musí na disku
            // existovat pod stejným názvem (složku určuje
            // LocalDir, jinak hledáme podle názvu).
            let disk_paths = disk_by_basename.get(&package.basename.to_ascii_lowercase());
            match disk_paths {
                None => push_capped(
                    &mut report.warnings,
                    format!(
                        "{}: balíček {} z indexu na disku chybí (stáhne se z upstreamu, pokud je nastavený)",
                        index.relative_path, package.basename
                    ),
                ),
                Some(paths) => {
                    if let Some(local_dir) = package
                        .local_dir
                        .as_deref()
                        .filter(|dir| !dir.eq_ignore_ascii_case("dlc"))
                        .and_then(safe_index_dir)
                    {
                        let expected = format!("{local_dir}/{}", package.basename);
                        if !paths.contains(&expected) {
                            push_capped(
                                &mut report.warnings,
                                format!(
                                    "{}: {} má být v {expected}, na disku je {}",
                                    index.relative_path,
                                    package.basename,
                                    paths.join(", ")
                                ),
                            );
                        }
                    }
                    if let Some(size) = package.size {
                        for path in paths {
                            if let Ok(metadata) = std::fs::metadata(dlc_dir.join(path))
                                && metadata.len() != size
                            {
                                push_capped(
                                    &mut report.errors,
                                    format!(
                                        "{path}: velikost {} nesedí s indexem {} ({size})",
                                        metadata.len(),
                                        index.relative_path
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
        for (base, count) in in_this_index {
            if count > 1 {
                push_capped(
                    &mut report.errors,
                    format!(
                        "{}: balíček {base} je v indexu {count}× (duplicita)",
                        index.relative_path
                    ),
                );
            }
        }
    }
    // Stejný balíček ve víc indexech s různou velikostí/CRC:
    // klient podle verze dostane jiná data pod stejným názvem.
    for (base, entries) in &seen_in_index {
        let variants: BTreeSet<(Option<u64>, Option<u32>)> =
            entries.iter().map(|(_, size, crc)| (*size, *crc)).collect();
        if entries.len() > 1 && variants.len() > 1 {
            push_capped(
                &mut report.warnings,
                format!(
                    "balíček {base} uvádí víc indexů s různou velikostí/CRC: {}",
                    entries
                        .iter()
                        .map(|(index, size, crc)| format!("{index} size={size:?} crc={crc:?}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            );
        }
    }
    if index_versions.len() > 1 {
        push_capped(
            &mut report.infos,
            format!(
                "verzované indexy pro víc verzí klienta: {}",
                index_versions.into_iter().collect::<Vec<_>>().join(", ")
            ),
        );
    }
    if languages.len() > 1 {
        push_capped(
            &mut report.warnings,
            format!(
                "textpooly ve víc jazycích: {} (klient použije jeden; zkontroluj, že to není omyl)",
                languages.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        );
    } else if let Some(language) = languages.iter().next() {
        push_capped(
            &mut report.infos,
            format!("jazyk textpoolů v indexu: {language}"),
        );
    }
    // Počáteční balíčky: bez SystemMenus/gamescripts/textpoolu
    // se klient nedostane přes title screen a tutoriál.
    if !indexes.is_empty() {
        for (needle, label) in [
            ("systemmenus", "SystemMenus (title screen a login menu)"),
            ("gamescript", "gamescripts"),
            ("textpool", "textpool"),
        ] {
            if !all_index_basenames.iter().any(|base| base.contains(needle)) {
                push_capped(
                    &mut report.warnings,
                    format!("v indexech chybí počáteční balíček {label}"),
                );
            }
        }
        if !initial_names.is_empty() {
            push_capped(
                &mut report.infos,
                format!(
                    "balíčky označené jako počáteční (initial): {}",
                    initial_names.into_iter().collect::<Vec<_>>().join(", ")
                ),
            );
        }
    } else {
        push_capped(
            &mut report.warnings,
            "žádný DLC index (DLCIndex*.xml/.zip) v kořeni ani v dlc/ – balíčky nejde porovnat s indexem"
                .to_owned(),
        );
    }

    // Struktura balíčků na disku (kromě samotných indexů).
    let mut checked = 0usize;
    for file in &files {
        let Some(base) = file.rsplit('/').next() else {
            continue;
        };
        if !base.to_ascii_lowercase().ends_with(".zip") || is_index_file_name(base) {
            continue;
        }
        if checked >= MAX_VALIDATED_PACKAGES {
            push_capped(
                &mut report.warnings,
                format!("validátor zkontroloval jen prvních {MAX_VALIDATED_PACKAGES} balíčků"),
            );
            break;
        }
        checked += 1;
        let (errors, warnings, nested_size) = validate_package_zip(&dlc_dir.join(file), file);
        for error in errors {
            push_capped(&mut report.errors, error);
        }
        for warning in warnings {
            push_capped(&mut report.warnings, warning);
        }
        // UncompressedFileSize v indexu vs. velikost
        // vnořeného ZIPu (položka 1).
        if let Some(nested_size) = nested_size {
            for index in &indexes {
                for package in &index.packages {
                    if package.basename.eq_ignore_ascii_case(base)
                        && let Some(uncompressed) = package.uncompressed_size
                        && uncompressed != nested_size
                    {
                        push_capped(
                            &mut report.warnings,
                            format!(
                                "{file}: UncompressedFileSize {uncompressed} v {} nesedí s velikostí vnořeného ZIPu {nested_size}",
                                index.relative_path
                            ),
                        );
                    }
                }
            }
        }
    }
    report.packages_checked = checked;
    report.ok = report.errors.is_empty();
    report
}

// ---------------------------------------------------------------------
// Linter menu definic (jen varovný)
// ---------------------------------------------------------------------

/// Klíčová slova menu definic, která linter zná. Neznámé
/// první slovo řádku je varování (překlep, nebo novější
/// formát klienta), nikdy chyba.
const MENU_KEYWORDS: [&str; 24] = [
    "StartGroup",
    "EndGroup",
    "StdLayer",
    "WithRootComponent",
    "Graphic",
    "Font",
    "Text",
    "Button",
    "Layer",
    "Group",
    "Image",
    "Sprite",
    "Animation",
    "Sound",
    "Color",
    "Position",
    "Size",
    "Align",
    "Visible",
    "Enabled",
    "Component",
    "RootComponent",
    "Menu",
    "Window",
];

/// Známé fonty klienta mimo vzor `eFont_*`.
const KNOWN_FONTS: [&str; 4] = ["default", "system", "arial", "helvetica"];

/// Lint jedné menu definice. `known_graphics` jsou základy
/// názvů grafiky (malými písmeny, bez přípony) dostupné
/// v modu; grafika z původního DLC v seznamu být nemusí,
/// proto je chybějící odkaz jen varování s touto poznámkou.
pub fn lint_menu_definition(
    name: &str,
    text: &str,
    known_graphics: &HashSet<String>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    // Chybějící grafika se agreguje do jednoho souhrnu
    // na definici: původní menu odkazují na stovky
    // grafik z jiných DLC balíčků a řádek na každý
    // odkaz zaplavil log i dashboard (~200 varování
    // u vestavěného title screen modu na VPS).
    let mut missing_graphics: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut missing_graphic_refs = 0usize;
    let mut unknown_keywords: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut unknown_fonts: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut depth: i64 = 0;
    for (line_index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
            continue;
        }
        let line_no = line_index + 1;
        let keyword = line
            .split(|c: char| c.is_whitespace() || c == '"' || c == ',')
            .next()
            .unwrap_or_default();
        if !MENU_KEYWORDS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(keyword))
        {
            *unknown_keywords.entry(keyword.to_owned()).or_default() += 1;
        }
        if keyword.eq_ignore_ascii_case("StartGroup") {
            depth += 1;
        } else if keyword.eq_ignore_ascii_case("EndGroup") {
            depth -= 1;
            if depth < 0 {
                warnings.push(format!(
                    "{name}:{line_no}: EndGroup bez odpovídajícího StartGroup"
                ));
                depth = 0;
            }
        }
        // Odkazy na grafiku: `Graphic X, soubor.rgb`
        // a `StdLayer "… g NAZEV …"`.
        if keyword.eq_ignore_ascii_case("Graphic")
            && let Some(file) = line.rsplit(',').next().map(str::trim)
        {
            let stem = Path::new(file)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(file)
                .to_ascii_lowercase();
            if !stem.is_empty() && !known_graphics.contains(&stem) {
                missing_graphics.insert(file.to_owned());
                missing_graphic_refs += 1;
            }
        }
        if keyword.eq_ignore_ascii_case("StdLayer")
            && let Some(quoted) = line.split('"').nth(1)
        {
            let tokens: Vec<&str> = quoted.split_whitespace().collect();
            for pair in tokens.windows(2) {
                if pair[0] == "g" {
                    let stem = pair[1].to_ascii_lowercase();
                    if !known_graphics.contains(&stem) {
                        missing_graphics.insert(pair[1].to_owned());
                        missing_graphic_refs += 1;
                    }
                }
            }
        }
        // Odkazy na fonty: `Font X, eFont_…`.
        if keyword.eq_ignore_ascii_case("Font")
            && let Some(font) = line.rsplit(',').next().map(str::trim)
            && !font.is_empty()
            && !font.starts_with("eFont_")
            && !KNOWN_FONTS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(font))
        {
            unknown_fonts.insert(font.to_owned());
        }
    }
    if depth > 0 {
        warnings.push(format!(
            "{name}: nevyvážené skupiny, chybí {depth}× EndGroup"
        ));
    }
    if !missing_graphics.is_empty() {
        let examples: Vec<&str> = missing_graphics
            .iter()
            .take(5)
            .map(String::as_str)
            .collect();
        warnings.push(format!(
            "{name}: grafika {} není v modu ({missing_graphic_refs} odkazů na {} grafik; může být v původním DLC)",
            examples.join(", "),
            missing_graphics.len()
        ));
    }
    for (keyword, count) in unknown_keywords {
        warnings.push(format!(
            "{name}: neznámé klíčové slovo {keyword:?} ({count}×; překlep, nebo novější formát?)"
        ));
    }
    if !unknown_fonts.is_empty() {
        let fonts: Vec<&str> = unknown_fonts.iter().map(String::as_str).collect();
        warnings.push(format!(
            "{name}: neznámý font {} (klient používá eFont_*)",
            fonts.join(", ")
        ));
    }
    warnings
}

// ---------------------------------------------------------------------
// .rgb validace a volba formátu
// ---------------------------------------------------------------------

/// Formát `.rgb` grafiky DLC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RgbFormat {
    /// RGBA4444 (formát 0x20, 2 B/pixel): menu grafika.
    Rgba4444,
    /// RGBA8888 (formát 0x00, 4 B/pixel): sprity a fotky.
    Rgba8888,
}

impl RgbFormat {
    pub fn label(self) -> &'static str {
        match self {
            RgbFormat::Rgba4444 => "RGBA4444",
            RgbFormat::Rgba8888 => "RGBA8888",
        }
    }
}

/// Druh grafiky pro volbu formátu `.rgb`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RgbKind {
    /// Menu/title screen pozadí a logo: v DLC RGBA4444.
    Menu,
    /// Sprite/ikona s jemnou alfou: RGBA8888.
    Sprite,
    /// Fotka/přechody: RGBA8888 (4444 by udělal banding).
    Photo,
    /// Rozhodne heuristika z obsahu.
    Auto,
}

/// Zvolí formát podle typu grafiky; u `Auto` podle počtu
/// barev a úrovní alfy (jemné přechody potřebují 8888,
/// plochá grafika si vystačí s poloviční 4444).
pub fn choose_rgb_format(image: &RgbaImage, kind: RgbKind) -> RgbFormat {
    match kind {
        RgbKind::Menu => RgbFormat::Rgba4444,
        RgbKind::Sprite | RgbKind::Photo => RgbFormat::Rgba8888,
        RgbKind::Auto => {
            let mut colors: HashSet<u32> = HashSet::new();
            let mut alpha_levels: HashSet<u8> = HashSet::new();
            for pixel in image.pixels.as_chunks::<4>().0 {
                if colors.len() <= 8192 {
                    colors.insert(u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]));
                }
                alpha_levels.insert(pixel[3]);
                if colors.len() > 8192 && alpha_levels.len() > 16 {
                    break;
                }
            }
            if colors.len() > 8192 || alpha_levels.len() > 16 {
                RgbFormat::Rgba8888
            } else {
                RgbFormat::Rgba4444
            }
        }
    }
}

/// Zakóduje obrázek do zvoleného `.rgb` formátu.
pub fn encode_rgb(image: &RgbaImage, format: RgbFormat) -> Result<Vec<u8>, String> {
    match format {
        RgbFormat::Rgba4444 => encode_rgb4444(image),
        RgbFormat::Rgba8888 => encode_rgb8888(image),
    }
}

/// Výsledek validace jednoho `.rgb` (a jeho sidecaru).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbReport {
    pub width: u32,
    pub height: u32,
    pub format: Option<RgbFormat>,
    /// Logická velikost ze sidecaru `.txt` (`šířka,výška`).
    pub logical: Option<(u32, u32)>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Parsuje sidecar `.txt` s rozměry (`960,540`).
pub fn parse_rgb_sidecar(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.trim().split([',', 'x', 'X', ';', ' ']);
    let width: u32 = parts.next()?.trim().parse().ok()?;
    let height: u32 = parts.next()?.trim().parse().ok()?;
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Zvaliduje `.rgb` bajty a volitelný sidecar text.
/// Hlavičková velikost je rozměr v hlavičce, logická je
/// rozměr ze sidecaru; shoda, celočíselné měřítko (retina
/// 2×) i neshoda se ohlásí, nic se neopravuje.
pub fn validate_rgb(bytes: &[u8], sidecar: Option<&str>) -> RgbReport {
    let mut report = RgbReport {
        width: 0,
        height: 0,
        format: None,
        logical: sidecar.and_then(parse_rgb_sidecar),
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    if sidecar.is_some() && report.logical.is_none() {
        report
            .warnings
            .push("sidecar .txt nemá čitelné rozměry (čeká se \"šířka,výška\")".to_owned());
    }
    let Some((width, height)) = rgb_dimensions(bytes) else {
        report
            .errors
            .push("neplatná hlavička .rgb (chybí rozměry)".to_owned());
        return report;
    };
    report.width = width;
    report.height = height;
    if bytes[..3] != [0, 0, 0] {
        report
            .warnings
            .push("hlavička .rgb nezačíná třemi nulovými bajty".to_owned());
    }
    let bytes_per_pixel = match bytes[3] {
        0x20 => {
            report.format = Some(RgbFormat::Rgba4444);
            2usize
        }
        0x00 => {
            report.format = Some(RgbFormat::Rgba8888);
            4usize
        }
        other => {
            report.errors.push(format!(
                "neznámý formát .rgb {other:#04x} (čeká se 0x20/0x00)"
            ));
            return report;
        }
    };
    let expected = 8 + width as usize * height as usize * bytes_per_pixel;
    if bytes.len() < expected {
        report.errors.push(format!(
            "zkrácené .rgb: {} B, hlavička {width}×{height} potřebuje {expected} B",
            bytes.len()
        ));
    } else if bytes.len() > expected {
        report.warnings.push(format!(
            ".rgb má {} B navíc za pixely ({} B celkem, čeká se {expected} B)",
            bytes.len() - expected,
            bytes.len()
        ));
    }
    if let Some((logical_w, logical_h)) = report.logical {
        if (logical_w, logical_h) == (width, height) {
            // Shoda logické a hlavičkové velikosti.
        } else if width == logical_w * 2 && height == logical_h * 2
            || logical_w == width * 2 && logical_h == height * 2
        {
            report.warnings.push(format!(
                "logická velikost {logical_w}×{logical_h} vs. hlavičková {width}×{height}: měřítko 2× (retina varianta?)"
            ));
        } else {
            report.warnings.push(format!(
                "logická velikost {logical_w}×{logical_h} ze sidecaru nesedí s hlavičkovou {width}×{height}"
            ));
        }
    }
    report
}

// ---------------------------------------------------------------------
// Override DLC indexů pro libovolný balíček + náhled
// ---------------------------------------------------------------------

/// Velikost v kilobajtech, jak ji uvádí původní DLC
/// index (`FileSize`/`UncompressedFileSize` nejsou
/// v bajtech; hodnota v bajtech by klientovi ukázala
/// balíček tisíckrát větší a nikdy by ho nestáhl).
/// Zaokrouhluje se nahoru, aby uvedená velikost
/// nebyla menší než skutečná.
fn kilobytes(bytes: u64) -> u64 {
    bytes.div_ceil(1024)
}

/// Přepíše v bloku `<Package>…</Package>`, který uvádí
/// daný balíček, velikosti na hodnoty override balíčku
/// v kilobajtech, `IndexFileCRC` na CRC podle původní
/// konvence indexu a zvýší `Version` o 1, aby si klient
/// s cache balíček stáhl znovu. `IndexFileSig` zůstává
/// původní. `None`, když index balíček neuvádí.
///
/// Konvence CRC: původní `IndexFileCRC` odpovídá CRC32
/// položky `0` (BGrm indexu) vnějšího zipu, ne celého
/// souboru balíčku. Zapsané CRC32 celého sloučeného
/// SystemMenus balíčku klient při čisté instalaci
/// odmítl jako `DLC mismatch` vůči indexu r497432
/// (bugreport 2027-01-02, opakované nativní pády), takže
/// se zapisuje CRC32 položky `0` override balíčku;
/// sloučený title screen balíček položku `0` zachovává
/// bajt po bajtu, takže CRC i původní podpis zůstanou
/// konzistentní. Balíček bez položky `0` (prostý zip)
/// použije CRC32 celého souboru.
pub fn patch_index_xml(
    xml: &str,
    package_name: &str,
    size: u64,
    uncompressed: u64,
    crc32: u32,
) -> Option<String> {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    let mut patched = false;
    while let Some(start) = rest.find("<Package") {
        let Some(end_rel) = rest[start..].find("</Package>") else {
            break;
        };
        let end = start + end_rel + "</Package>".len();
        out.push_str(&rest[..start]);
        let block = &rest[start..end];
        if block.contains(package_name) {
            let mut block = block.to_owned();
            let version = child_val(&block, "Version")
                .and_then(|value| value.parse::<u64>().ok())
                .map(|version| version.saturating_add(1));
            for (tag, value) in [
                ("FileSize", Some(kilobytes(size))),
                ("UncompressedFileSize", Some(kilobytes(uncompressed))),
                ("IndexFileCRC", Some(u64::from(crc32))),
                ("Version", version),
            ] {
                let Some(value) = value else { continue };
                if let Some(tag_start) = block.find(&format!("<{tag} "))
                    && let Some(val_rel) = block[tag_start..].find("val=\"")
                {
                    let val_start = tag_start + val_rel + "val=\"".len();
                    if let Some(val_end_rel) = block[val_start..].find('"') {
                        block.replace_range(val_start..val_start + val_end_rel, &value.to_string());
                    }
                }
            }
            out.push_str(&block);
            patched = true;
        } else {
            out.push_str(block);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    patched.then_some(out)
}

/// CRC pro `IndexFileCRC` override indexu podle
/// původní konvence DLC indexu: CRC32 položky `0`
/// (BGrm indexu) vnějšího zipu. Prostý zip bez položky
/// `0` použije CRC32 celého souboru.
pub fn package_index_crc(package: &[u8]) -> u32 {
    if let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(package.to_vec()))
        && let Ok(mut entry) = archive.by_name("0")
    {
        let mut content = Vec::new();
        if entry.read_to_end(&mut content).is_ok() && !content.is_empty() {
            return crate::dlc_check::crc32_bytes(&content);
        }
    }
    crate::dlc_check::crc32_bytes(package)
}

/// Součet rozbalených velikostí vnějších položek
/// balíčku (BGrm index `0` + vnořený ZIP `1`); pro
/// `UncompressedFileSize` v override indexu. Původní
/// index uvádí součet obou položek, ne jen vnořeného
/// ZIPu.
pub fn package_uncompressed_size(package: &[u8]) -> u64 {
    let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(package.to_vec())) else {
        return package.len() as u64;
    };
    let mut total = 0u64;
    for index in 0..archive.len() {
        if let Ok(entry) = archive.by_index(index) {
            total = total.saturating_add(entry.size());
        }
    }
    total
}

fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
    use std::io::Write;
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(name, options).ok()?;
        writer.write_all(bytes).ok()?;
    }
    writer.finish().ok().map(|cursor| cursor.into_inner())
}

/// Jeden vygenerovaný override index (relativní cesta
/// v DLC, obsah, lidský popis změny pro náhled).
#[derive(Debug, Clone)]
pub struct IndexOverride {
    pub relative_path: String,
    pub bytes: Vec<u8>,
    pub preview: String,
}

/// Přepíše záznamy víc balíčků v jednom indexu
/// (viz [`patch_index_xml`]); `None`, když index
/// neuvádí žádný z nich.
fn patch_index_xml_for_packages(
    xml: &str,
    package_basenames: &[String],
    size: u64,
    uncompressed: u64,
    crc32: u32,
) -> Option<String> {
    let mut patched: Option<String> = None;
    for basename in package_basenames {
        let current = patched.as_deref().unwrap_or(xml);
        if let Some(next) = patch_index_xml(current, basename, size, uncompressed, crc32) {
            patched = Some(next);
        }
    }
    patched
}

/// Sestaví override DLC indexů, které uvádějí daný
/// balíček, s novou velikostí override balíčku
/// v kilobajtech, CRC32 jeho položky `0`
/// v `IndexFileCRC` a zvýšenou `Version`;
/// `IndexFileSig` zůstává původní.
/// Hlavní index, který balíček neuvádí, se nepřepisuje
/// (klient by se zasekl, viz alpha.21). Jen čte DLC;
/// zápis/servírování řeší volající a jen na výslovnou
/// volbu provozovatele.
pub fn build_index_overrides(
    dlc_dir: &Path,
    package_basename: &str,
    package: &[u8],
) -> Vec<IndexOverride> {
    build_index_overrides_for_packages(dlc_dir, &[package_basename.to_owned()], package)
}

/// Jako [`build_index_overrides`], ale pro víc názvů
/// balíčku najednou (tentýž sloučený balíček servírovaný
/// pod existující revizí i pod chybějící revizí
/// z nejnovějšího indexu): index, který uvádí víc
/// z nich, se přepíše jednou se všemi záznamy, ne
/// dvakrát přes sebe.
pub fn build_index_overrides_for_packages(
    dlc_dir: &Path,
    package_basenames: &[String],
    package: &[u8],
) -> Vec<IndexOverride> {
    let size = package.len() as u64;
    let uncompressed = package_uncompressed_size(package);
    let crc32 = package_index_crc(package);
    let mut overrides = Vec::new();
    for sub in ["", "dlc"] {
        let dir = if sub.is_empty() {
            dlc_dir.to_path_buf()
        } else {
            dlc_dir.join(sub)
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !is_index_file_name(name) || !path.is_file() {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.len() as u64 > MAX_INDEX_BYTES {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            let patched: Option<Vec<u8>> = if lower.ends_with(".xml") {
                String::from_utf8(bytes).ok().and_then(|xml| {
                    patch_index_xml_for_packages(&xml, package_basenames, size, uncompressed, crc32)
                        .map(String::into_bytes)
                })
            } else {
                let Ok(mut archive) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
                    continue;
                };
                let mut changed = false;
                let mut out_entries: Vec<(String, Vec<u8>)> = Vec::new();
                for index in 0..archive.len() {
                    let Ok(mut entry) = archive.by_index(index) else {
                        continue;
                    };
                    let Ok(entry_name) = entry.name().map(|name| name.into_owned()) else {
                        continue;
                    };
                    let mut content = Vec::new();
                    if entry
                        .by_ref()
                        .take(MAX_INDEX_BYTES)
                        .read_to_end(&mut content)
                        .is_err()
                    {
                        continue;
                    }
                    let patched_entry = String::from_utf8(content.clone()).ok().and_then(|xml| {
                        patch_index_xml_for_packages(
                            &xml,
                            package_basenames,
                            size,
                            uncompressed,
                            crc32,
                        )
                    });
                    match patched_entry {
                        Some(xml) => {
                            changed = true;
                            out_entries.push((entry_name, xml.into_bytes()));
                        }
                        None => out_entries.push((entry_name, content)),
                    }
                }
                if changed {
                    zip_bytes(&out_entries)
                } else {
                    None
                }
            };
            if let Some(bytes) = patched {
                let relative_path = if sub.is_empty() {
                    name.to_owned()
                } else {
                    format!("{sub}/{name}")
                };
                overrides.push(IndexOverride {
                    preview: format!(
                        "{relative_path}: {} velikost {} KB, CRC32 položky 0, Version +1, podpis původní (override indexu)",
                        package_basenames.join(", "),
                        kilobytes(size)
                    ),
                    relative_path,
                    bytes,
                });
            }
        }
    }
    overrides
}

/// Náhled změn override indexů bez generování souborů:
/// stejný výpočet jako [`build_index_overrides`], vrací
/// jen popisy. Volá se jen na výslovnou volbu
/// provozovatele (manifest v2 / CLI náhled).
pub fn preview_index_overrides(
    dlc_dir: &Path,
    package_basename: &str,
    package: &[u8],
) -> Vec<String> {
    build_index_overrides(dlc_dir, package_basename, package)
        .into_iter()
        .map(|index_override| index_override.preview)
        .collect()
}

/// Shoda cesty s vzorem cíle modu: `*` v rámci komponenty,
/// `**` přes komponenty, jinak přesná shoda.
pub fn target_matches(pattern: &str, path: &str) -> bool {
    fn segment_matches(pattern: &str, segment: &str) -> bool {
        // Jednoduchý glob s `*` (libovolný text v komponentě).
        let mut rest = segment;
        let mut parts = pattern.split('*').peekable();
        let mut first = true;
        while let Some(part) = parts.next() {
            if part.is_empty() {
                first = false;
                continue;
            }
            if first {
                let Some(stripped) = rest.strip_prefix(part) else {
                    return false;
                };
                rest = stripped;
            } else if parts.peek().is_none() {
                return rest.ends_with(part);
            } else {
                let Some(pos) = rest.find(part) else {
                    return false;
                };
                rest = &rest[pos + part.len()..];
            }
            first = false;
        }
        pattern.ends_with('*') || rest.is_empty()
    }
    fn match_parts(pattern: &[&str], path: &[&str]) -> bool {
        match pattern.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|skip| match_parts(rest, &path[skip..])),
            Some((head, rest)) => {
                !path.is_empty() && segment_matches(head, path[0]) && match_parts(rest, &path[1..])
            }
        }
    }
    let pattern_parts: Vec<&str> = pattern.split('/').collect();
    let path_parts: Vec<&str> = path.split('/').collect();
    match_parts(&pattern_parts, &path_parts)
}

/// Je vzor cíle bezpečný (relativní, bez `..`)?
pub fn valid_target_pattern(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.len() <= 256
        && !pattern.starts_with('/')
        && !pattern.contains('\\')
        && pattern
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(pattern)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, content) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(content).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    /// Surový ZIP (stored) i s duplicitními názvy, které
    /// ZipWriter odmítá vytvořit.
    fn raw_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content) in entries {
            let offset = out.len() as u32;
            let crc = crate::dlc_check::crc32_bytes(content);
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(content);
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let central_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("eden-dlc-tools-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, content: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    #[test]
    fn parse_index_packages_extended_fields() {
        let xml = "<DlcIndex><Package platform=\"all\">\
            <LocalDir name=\"4_99_Event_ABC\" /><FileSize val=\"10\" />\
            <UncompressedFileSize val=\"20\" /><IndexFileCRC val=\"30\" />\
            <Initial val=\"1\" />\
            <FileName val=\"4_99:SystemMenus-r500000-XYZ.zip\" /></Package>\
            <Package><FileName val=\"Main:Textpools-cs-r1.zip\" /></Package></DlcIndex>";
        let packages = parse_index_packages(xml);
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].basename, "SystemMenus-r500000-XYZ.zip");
        assert_eq!(packages[0].prefix.as_deref(), Some("4_99"));
        assert_eq!(packages[0].local_dir.as_deref(), Some("4_99_Event_ABC"));
        assert_eq!(packages[0].size, Some(10));
        assert_eq!(packages[0].uncompressed_size, Some(20));
        assert!(packages[0].initial);
        assert_eq!(packages[1].language.as_deref(), Some("cs"));
        assert_eq!(
            package_revision("SystemMenus-r500000-XYZ.zip"),
            Some(500000)
        );
        assert_eq!(
            index_version("DLCIndex-v4-69-5-abc.zip"),
            Some("4.69.5".to_owned())
        );
        assert_eq!(index_version("DLCIndex-Main.xml"), None);
    }

    #[test]
    fn discover_system_menus_dynamic_and_many_revisions() {
        let dir = temp_dir("discover");
        // Novější DLC: jiná složka i revize než stará natvrdo cesta.
        let package = zip_of(&[("0", b"BGrm x"), ("1", &zip_of(&[("a.mnt", b"a")]))]);
        write(
            &dir.join("4_99_Event_ABC/SystemMenus-r500000-XYZ.zip"),
            &package,
        );
        let index = zip_of(&[(
            "DLCIndex.xml",
            format!(
                "<DlcIndex><Package><LocalDir name=\"4_99_Event_ABC\" />\
                 <FileSize val=\"{}\" /><FileName val=\"4_99:SystemMenus-r500000-XYZ.zip\" /></Package></DlcIndex>",
                package.len()
            )
            .as_bytes(),
        )]);
        write(&dir.join("dlc/DLCIndex-v4-70-1-abc.zip"), &index);
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "4_99_Event_ABC/SystemMenus-r500000-XYZ.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: true,
            }
        );
        assert_eq!(current_dlc_revision(&dir), Some(500000));

        // Starší revize v hlavním indexu (bez verze) výběr
        // neblokuje: úplné DLC má mnoho historických revizí
        // a rozhodne nejnovější index.
        write(&dir.join("old/SystemMenus-r400000-OLD.zip"), &package);
        write(
            &dir.join("DLCIndex-Main.xml"),
            b"<DlcIndex><Package><FileName val=\"Main:SystemMenus-r400000-OLD.zip\" /></Package></DlcIndex>",
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "4_99_Event_ABC/SystemMenus-r500000-XYZ.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Bez indexu i balíčku: NotFound bez unresolved.
        let empty = temp_dir("discover-empty");
        assert_eq!(
            discover_system_menus(&empty),
            SystemMenusDiscovery::NotFound { unresolved: vec![] }
        );
        // Index uvádí balíček, ale složku nejde určit.
        write(
            &empty.join("DLCIndex-Main.xml"),
            b"<DlcIndex><Package><FileName val=\"9_99:SystemMenus-r1-ABC.zip\" /></Package></DlcIndex>",
        );
        assert_eq!(
            discover_system_menus(&empty),
            SystemMenusDiscovery::NotFound {
                unresolved: vec!["SystemMenus-r1-ABC.zip".to_owned()]
            }
        );
        std::fs::remove_dir_all(&empty).ok();
    }

    #[test]
    fn discover_system_menus_picks_newest_index_then_highest_revision() {
        let package = zip_of(&[("0", b"BGrm x"), ("1", &zip_of(&[("a.mnt", b"a")]))]);

        // Úplné DLC jako na VPS: mnoho historických revizí,
        // každá ve vlastním verzovaném indexu. Vybere se
        // revize z nejnovějšího indexu, mod se neblokuje.
        let dir = temp_dir("discover-many");
        for (version, revision) in [
            ("4-10-0", 309073),
            ("4-30-0", 380000),
            ("4-62-0", 489034),
            ("4-69-5", 489034),
        ] {
            let folder = format!("v{version}");
            let name = format!("SystemMenus-r{revision}-ABC.zip");
            write(&dir.join(&folder).join(&name), &package);
            let index = zip_of(&[(
                "index.xml",
                format!(
                    "<DlcIndex><Package><LocalDir name=\"{folder}\" />\
                     <FileName val=\"Main:{name}\" /></Package></DlcIndex>"
                )
                .as_bytes(),
            )]);
            write(&dir.join(format!("dlc/DLCIndex-v{version}-x.zip")), &index);
        }
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "v4-69-5/SystemMenus-r489034-ABC.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Nejnovější index rozhoduje i proti vyšší revizi
        // ve starším indexu (klient stahuje podle svého
        // indexu); v rámci stejné verze indexu rozhodne
        // nejvyšší revize.
        let dir = temp_dir("discover-newest-index");
        for (folder, name) in [
            ("new", "SystemMenus-r400000-NEW.zip"),
            ("new2", "SystemMenus-r450000-NEW.zip"),
            ("old", "SystemMenus-r500000-OLD.zip"),
        ] {
            write(&dir.join(folder).join(name), &package);
        }
        write(
            &dir.join("dlc/DLCIndex-v4-69-5-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex>\
                  <Package><LocalDir name=\"new\" /><FileName val=\"Main:SystemMenus-r400000-NEW.zip\" /></Package>\
                  <Package><LocalDir name=\"new2\" /><FileName val=\"Main:SystemMenus-r450000-NEW.zip\" /></Package>\
                  </DlcIndex>" as &[u8],
            )]),
        );
        write(
            &dir.join("dlc/DLCIndex-v4-62-0-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"old\" />\
                  <FileName val=\"Main:SystemMenus-r500000-OLD.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "new2/SystemMenus-r450000-NEW.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Shoda verze indexu i revize na víc cestách je
        // jediná skutečná nejednoznačnost.
        let dir = temp_dir("discover-tie");
        for (folder, name) in [
            ("a", "SystemMenus-r500000-XYZ.zip"),
            ("b", "SystemMenus-r500000-ABC.zip"),
        ] {
            write(&dir.join(folder).join(name), &package);
        }
        write(
            &dir.join("DLCIndex-Main.xml"),
            b"<DlcIndex>\
              <Package><FileName val=\"Main:SystemMenus-r500000-XYZ.zip\" /></Package>\
              <Package><FileName val=\"Main:SystemMenus-r500000-ABC.zip\" /></Package>\
              </DlcIndex>",
        );
        match discover_system_menus(&dir) {
            SystemMenusDiscovery::Ambiguous { candidates } => {
                assert_eq!(candidates.len(), 2, "{candidates:?}");
            }
            other => panic!("čekala se nejednoznačnost, je {other:?}"),
        }
        std::fs::remove_dir_all(&dir).ok();

        // Bez indexu rozhodne nejvyšší revize na disku.
        let dir = temp_dir("discover-disk-only");
        for (folder, name) in [
            ("a", "SystemMenus-r300000-OLD.zip"),
            ("b", "SystemMenus-r489034-NEW.zip"),
            ("c", "SystemMenus-r400000-MID.zip"),
        ] {
            write(&dir.join(folder).join(name), &package);
        }
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "b/SystemMenus-r489034-NEW.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: false,
            }
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn discover_system_menus_prefers_existing_over_missing_index_entry() {
        let package = zip_of(&[("0", b"BGrm x"), ("1", &zip_of(&[("a.mnt", b"a")]))]);

        // Živě alpha.26: nejnovější index odkazuje na
        // balíček, který v DLC na disku chybí, starší
        // revize existuje. Vyhraje existující revize
        // (ke sloučení) a chybějící cesta z indexu se
        // vrátí zvlášť, aby se na ní servíroval tentýž
        // sloučený balíček.
        let dir = temp_dir("discover-missing-newest");
        write(&dir.join("old/SystemMenus-r400000-OLD.zip"), &package);
        write(
            &dir.join("dlc/DLCIndex-v4-69-5-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"new\" />\
                  <FileName val=\"Main:SystemMenus-r489034-NEW.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        write(
            &dir.join("dlc/DLCIndex-v4-62-0-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"old\" />\
                  <FileName val=\"Main:SystemMenus-r400000-OLD.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "old/SystemMenus-r400000-OLD.zip".to_owned(),
                missing_index_paths: vec!["new/SystemMenus-r489034-NEW.zip".to_owned()],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Stejný název balíčku existuje v jiné složce,
        // než index uvádí: ke sloučení se použije on,
        // ne starší revize.
        let dir = temp_dir("discover-missing-same-name");
        write(&dir.join("old/SystemMenus-r400000-OLD.zip"), &package);
        write(&dir.join("actual/SystemMenus-r489034-NEW.zip"), &package);
        write(
            &dir.join("dlc/DLCIndex-v4-69-5-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"new\" />\
                  <FileName val=\"Main:SystemMenus-r489034-NEW.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        write(
            &dir.join("dlc/DLCIndex-v4-62-0-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"old\" />\
                  <FileName val=\"Main:SystemMenus-r400000-OLD.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "actual/SystemMenus-r489034-NEW.zip".to_owned(),
                missing_index_paths: vec!["new/SystemMenus-r489034-NEW.zip".to_owned()],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Žádný existující balíček: NotFound s názvem
        // chybějícího balíčku z indexu (mod se nezapne
        // s fallbackem bez ostatních menu).
        let dir = temp_dir("discover-none-existing");
        write(
            &dir.join("dlc/DLCIndex-v4-69-5-x.zip"),
            &zip_of(&[(
                "index.xml",
                b"<DlcIndex><Package><LocalDir name=\"new\" />\
                  <FileName val=\"Main:SystemMenus-r489034-NEW.zip\" /></Package></DlcIndex>"
                    as &[u8],
            )]),
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::NotFound {
                unresolved: vec!["SystemMenus-r489034-NEW.zip".to_owned()]
            }
        );
        std::fs::remove_dir_all(&dir).ok();

        // Shoda revize: existující cesta vyhraje nad
        // chybějící, nejednoznačnost to není; chybějící
        // cesta se servíruje jako alias.
        let dir = temp_dir("discover-tie-missing");
        write(&dir.join("b/SystemMenus-r500000-ABC.zip"), &package);
        write(
            &dir.join("DLCIndex-Main.xml"),
            b"<DlcIndex>\
              <Package><LocalDir name=\"a\" /><FileName val=\"Main:SystemMenus-r500000-XYZ.zip\" /></Package>\
              <Package><LocalDir name=\"b\" /><FileName val=\"Main:SystemMenus-r500000-ABC.zip\" /></Package>\
              </DlcIndex>",
        );
        assert_eq!(
            discover_system_menus(&dir),
            SystemMenusDiscovery::Found {
                relative_path: "b/SystemMenus-r500000-ABC.zip".to_owned(),
                missing_index_paths: vec!["a/SystemMenus-r500000-XYZ.zip".to_owned()],
                from_index: true,
            }
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn validate_packages_reports_structure_and_index_mismatch() {
        let dir = temp_dir("validate");
        let nested = raw_zip(&[("menu.mnt", b"x"), ("menu.mnt", b"y")]);
        let good_nested = zip_of(&[("a.xml", b"a")]);
        let system = zip_of(&[("0", b"BGrm index"), ("1", &nested)]);
        let scripts = zip_of(&[("0", b"BGrm index"), ("1", &good_nested)]);
        let broken = zip_of(&[("0", b"not-bgrm")]);
        write(&dir.join("SystemMenus-r1.zip"), &system);
        write(&dir.join("Gamescripts-r1.zip"), &scripts);
        write(&dir.join("Broken-r1.zip"), &broken);
        write(&dir.join("Textpools-en-r1.zip"), &scripts);
        write(&dir.join("Textpools-cs-r1.zip"), &scripts);
        let manifest = format!(
            "<DlcIndex>\
             <Package><FileSize val=\"{}\" /><FileName val=\"Main:SystemMenus-r1.zip\" /></Package>\
             <Package><FileSize val=\"999\" /><FileName val=\"Main:Gamescripts-r1.zip\" /></Package>\
             <Package><FileName val=\"Main:Gamescripts-r1.zip\" /></Package>\
             <Package><FileName val=\"Main:Textpools-en-r1.zip\" /></Package>\
             <Package><FileName val=\"Main:Textpools-cs-r1.zip\" /></Package>\
             </DlcIndex>",
            system.len()
        );
        write(&dir.join("DLCIndex-Main.xml"), manifest.as_bytes());
        let before = std::fs::read(dir.join("SystemMenus-r1.zip")).unwrap();
        let report = validate_dlc_packages(&dir);
        assert!(!report.ok);
        assert_eq!(report.indexes_checked, 1);
        assert!(report.packages_checked >= 5);
        let errors = report.errors.join("\n");
        assert!(errors.contains("duplicitní vnořená položka"), "{errors}");
        assert!(errors.contains("velikost"), "{errors}");
        assert!(errors.contains("duplicita"), "{errors}");
        assert!(errors.contains("chybí vnořený ZIP"), "{errors}");
        let warnings = report.warnings.join("\n");
        assert!(warnings.contains("víc jazycích"), "{warnings}");
        // Jen hlášení: soubor se nezměnil.
        assert_eq!(
            std::fs::read(dir.join("SystemMenus-r1.zip")).unwrap(),
            before
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn menu_linter_warns_only() {
        let known: HashSet<String> = ["bg".to_owned()].into_iter().collect();
        let ok = "StartGroup \"A\"\n\tStdLayer \"Bg g BG center\", {0,0,1,1}\nEndGroup\n";
        assert!(lint_menu_definition("a.mnt", ok, &known).is_empty());
        let bad = "StartGroup \"A\"\n\tStdLayer \"Bg g Missing center\", {0,0,1,1}\n\
                   \tBogusKeyword x\nWithRootComponent\n\tGraphic Logo, logo.rgb\n\
                   \tFont Title, ComicSans\n";
        let warnings = lint_menu_definition("b.mns", bad, &known);
        let text = warnings.join("\n");
        assert!(text.contains("nevyvážené skupiny"), "{text}");
        assert!(text.contains("neznámé klíčové slovo"), "{text}");
        assert!(text.contains("Missing"), "{text}");
        assert!(text.contains("logo.rgb"), "{text}");
        assert!(text.contains("neznámý font"), "{text}");
        let extra_end = "EndGroup\n";
        assert!(
            lint_menu_definition("c.mnt", extra_end, &known)
                .join("\n")
                .contains("bez odpovídajícího")
        );
    }

    #[test]
    fn menu_linter_aggregates_missing_graphics() {
        let known: HashSet<String> = HashSet::new();
        let mut text = String::from("StartGroup \"A\"\n");
        for i in 0..50 {
            text.push_str(&format!(
                "\tStdLayer \"L g Missing{i} center\", {{0,0,1,1}}\n"
            ));
            text.push_str("\tBogusKeyword x\n");
        }
        text.push_str("EndGroup\n");
        let warnings = lint_menu_definition("big.mnt", &text, &known);
        // Jeden souhrn grafik + jeden souhrn klíčového
        // slova místo 100 řádků.
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].contains("50 odkazů na 50 grafik"),
            "{warnings:?}"
        );
        assert!(warnings[1].contains("50×"), "{warnings:?}");
    }

    #[test]
    fn rgb_validation_sidecars_and_format_choice() {
        let image = RgbaImage {
            width: 2,
            height: 1,
            pixels: vec![255, 0, 0, 255, 0, 255, 0, 128],
        };
        let rgb4444 = encode_rgb(&image, RgbFormat::Rgba4444).unwrap();
        let report = validate_rgb(&rgb4444, Some("2,1"));
        assert_eq!(report.format, Some(RgbFormat::Rgba4444));
        assert!(
            report.errors.is_empty() && report.warnings.is_empty(),
            "{report:?}"
        );
        // Logická vs. hlavičková: měřítko 2× i neshoda.
        let square = RgbaImage {
            width: 2,
            height: 2,
            pixels: vec![255; 16],
        };
        let retina = validate_rgb(
            &encode_rgb(&square, RgbFormat::Rgba4444).unwrap(),
            Some("1,1"),
        );
        assert!(
            retina.warnings.join(" ").contains("měřítko 2×"),
            "{retina:?}"
        );
        let mismatch = validate_rgb(&rgb4444, Some("3,3"));
        assert!(
            mismatch.warnings.join(" ").contains("nesedí"),
            "{mismatch:?}"
        );
        let bad_sidecar = validate_rgb(&rgb4444, Some("abc"));
        assert!(!bad_sidecar.warnings.is_empty());
        // Zkrácené a neznámý formát jsou chyby.
        assert!(!validate_rgb(&rgb4444[..6], None).errors.is_empty());
        let mut unknown = rgb4444.clone();
        unknown[3] = 0x7f;
        assert!(!validate_rgb(&unknown, None).errors.is_empty());
        // Volba podle typu grafiky.
        assert_eq!(
            choose_rgb_format(&image, RgbKind::Menu),
            RgbFormat::Rgba4444
        );
        assert_eq!(
            choose_rgb_format(&image, RgbKind::Sprite),
            RgbFormat::Rgba8888
        );
        assert_eq!(
            choose_rgb_format(&image, RgbKind::Photo),
            RgbFormat::Rgba8888
        );
        assert_eq!(
            choose_rgb_format(&image, RgbKind::Auto),
            RgbFormat::Rgba4444
        );
        let gradient = RgbaImage {
            width: 256,
            height: 1,
            pixels: (0..256u32)
                .flat_map(|i| [i as u8, (255 - i) as u8, i as u8, i as u8])
                .collect(),
        };
        assert_eq!(
            choose_rgb_format(&gradient, RgbKind::Auto),
            RgbFormat::Rgba8888
        );
    }

    #[test]
    fn index_overrides_for_arbitrary_package_and_preview() {
        let dir = temp_dir("index-override");
        let package = zip_of(&[("0", b"BGrm"), ("1", &zip_of(&[("a.xml", b"a")]))]);
        // Tvar reálného indexu: velikosti v KB, CRC,
        // podpis a Version záznamu.
        let index_xml = "<DlcIndex><Package><FileSize val=\"1\" />\
            <UncompressedFileSize val=\"2\" /><IndexFileCRC val=\"3\" />\
            <IndexFileSig val=\"original-sig\" /><Version val=\"1\" />\
            <FileName val=\"Main:Gamescripts-r9.zip\" /></Package></DlcIndex>";
        write(
            &dir.join("dlc/DLCIndex-v4-69-5-x.zip"),
            &zip_of(&[("index.xml", index_xml.as_bytes())]),
        );
        write(&dir.join("DLCIndex-Main.xml"), b"<DlcIndex></DlcIndex>");
        let overrides = build_index_overrides(&dir, "Gamescripts-r9.zip", &package);
        assert_eq!(overrides.len(), 1);
        assert_eq!(overrides[0].relative_path, "dlc/DLCIndex-v4-69-5-x.zip");
        assert!(overrides[0].preview.contains("Gamescripts-r9.zip"));
        let entries = {
            let mut archive =
                zip::ZipArchive::new(std::io::Cursor::new(overrides[0].bytes.clone())).unwrap();
            let mut entry = archive.by_index(0).unwrap();
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            text
        };
        // Velikosti v KB (zaokrouhlené nahoru), CRC
        // položky 0 podle původní konvence indexu,
        // podpis původní, Version zvýšená o 1. CRC
        // celého souboru klient odmítl jako DLC mismatch
        // (bugreport 2027-01-02).
        assert!(
            entries.contains(&format!(
                "FileSize val=\"{}\"",
                (package.len() as u64).div_ceil(1024)
            )),
            "{entries}"
        );
        assert!(
            entries.contains(&format!(
                "IndexFileCRC val=\"{}\"",
                crate::dlc_check::crc32_bytes(b"BGrm")
            )),
            "{entries}"
        );
        assert!(
            entries.contains(&format!(
                "UncompressedFileSize val=\"{}\"",
                package_uncompressed_size(&package).div_ceil(1024)
            )),
            "{entries}"
        );
        assert!(
            entries.contains("IndexFileSig val=\"original-sig\""),
            "{entries}"
        );
        assert!(entries.contains("Version val=\"2\""), "{entries}");
        let preview = preview_index_overrides(&dir, "Gamescripts-r9.zip", &package);
        assert_eq!(preview, vec![overrides[0].preview.clone()]);
        // Balíček, který index neuvádí, override nevytvoří.
        assert!(build_index_overrides(&dir, "Other-r1.zip", &package).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn target_patterns() {
        assert!(target_matches(
            "**/SystemMenus-*.zip",
            "a/b/SystemMenus-r1.zip"
        ));
        assert!(target_matches("SystemMenus-*.zip", "SystemMenus-r1.zip"));
        assert!(!target_matches("SystemMenus-*.zip", "a/SystemMenus-r1.zip"));
        assert!(target_matches(
            "title-screen/**",
            "title-screen/iphone/bg.rgb"
        ));
        assert!(target_matches("DLCIndex*.zip", "DLCIndex-v1.zip"));
        assert!(!target_matches("*.zip", "a/b.zip"));
        assert!(valid_target_pattern("**/SystemMenus-*.zip"));
        assert!(!valid_target_pattern("../evil.zip"));
        assert!(!valid_target_pattern("/abs.zip"));
    }
}
