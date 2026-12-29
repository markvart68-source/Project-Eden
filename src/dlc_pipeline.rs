//! DLC pipeline: sestavení nového DLC adresáře z úplného DLC
//! a opravených gamescriptů/textpoolů.
//!
//! Vstupní adresáře se jen čtou a nikdy se nemění. Výstup musí
//! být nový (nebo prázdný) adresář mimo všechny vstupy; nástroj
//! odmítne výstup uvnitř vstupu i vstup uvnitř výstupu, aby
//! nemohl přepsat zdrojové DLC. Po zkopírování se přegeneruje
//! manifest `DLCIndex-Main.xml` (velikosti a CRC32 balíčků,
//! ostatní obsah původního manifestu se zachová) i jeho ZIP
//! podoba `DLCIndex-Main.zip` a výsledek se ověří stejnou
//! kontrolou jako `dlc check` ([`crate::dlc_check`]).
//!
//! Rozložení overlay adresářů:
//!
//! - `--gamescripts <dir>`: soubory se kopírují do
//!   `Main/gamescripts/` ve výstupu. Když adresář obsahuje
//!   `Main/gamescripts/` (nebo `gamescripts/`), použije se
//!   tenhle podadresář jako zdroj.
//! - `--textpools <dir>`: soubory se kopírují do
//!   `Main/textpools-<lang>/` (výchozí `en`). Když adresář
//!   obsahuje podadresáře `textpools-*` (případně pod
//!   `Main/`), zkopíruje se každý pod svým názvem; adresář
//!   pojmenovaný `textpools-<lang>` se použije tak, jak je.
//! - Soubory `*.zip` v kořeni overlay adresáře se berou jako
//!   opravené DLC balíčky a kopírují se do kořene výstupu
//!   (přepíšou balíček stejného názvu z base DLC). Balíčky
//!   se nerozbalují ani nepřepakovávají.
//!
//! Symbolické odkazy ve vstupech nástroj odmítá, aby kopie
//! nemohla uniknout mimo zadané adresáře.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::dlc_check::{
    DlcCheckReport, MANIFEST_NAME, check_dlc_directory, crc32_file, parse_manifest, safe_basename,
};

/// Název ZIP podoby manifestu ve výstupu.
pub const MANIFEST_ZIP_NAME: &str = "DLCIndex-Main.zip";
/// Pojistka proti omylem zadanému obřímu adresáři.
const MAX_FILES: usize = 200_000;

/// Vstupy sestavení DLC.
#[derive(Debug, Clone)]
pub struct DlcBuildOptions {
    /// Úplné DLC (balíčky a případně manifest v kořeni), jen čtení.
    pub base: PathBuf,
    /// Opravené gamescripty, jen čtení.
    pub gamescripts: Option<PathBuf>,
    /// Opravené textpooly, jen čtení.
    pub textpools: Option<PathBuf>,
    /// Jazyk textpoolu, když ho neurčuje název adresáře.
    pub textpool_lang: String,
    /// Nový výstupní adresář (nesmí přepsat žádný vstup).
    pub output: PathBuf,
}

/// Výsledek sestavení včetně ověření úplnosti.
#[derive(Debug, Clone)]
pub struct DlcBuildReport {
    pub output: PathBuf,
    /// Soubory zkopírované z base DLC.
    pub copied_files: usize,
    pub copied_bytes: u64,
    /// Soubory zkopírované z overlay adresářů
    /// (gamescripty, textpooly i opravené balíčky).
    pub overlay_files: usize,
    /// Počet balíčků v přegenerovaném manifestu.
    pub manifest_packages: usize,
    /// Ověření výstupu proti přegenerovanému manifestu.
    pub check: DlcCheckReport,
}

#[derive(Default)]
struct CopyStats {
    files: usize,
    bytes: u64,
}

/// Sestaví nové DLC do `options.output`. Vstupy nemění.
/// Při chybě může ve výstupu zůstat částečná kopie
/// k prohlédnutí; nástroj ji sám nemaže.
pub fn build_dlc(options: &DlcBuildOptions) -> Result<DlcBuildReport, String> {
    let base = canonical_dir(&options.base, "base DLC")?;
    let gamescripts = options
        .gamescripts
        .as_deref()
        .map(|path| canonical_dir(path, "gamescripts"))
        .transpose()?;
    let textpools = options
        .textpools
        .as_deref()
        .map(|path| canonical_dir(path, "textpools"))
        .transpose()?;
    validate_lang(&options.textpool_lang)?;

    let output = resolve_output(&options.output)?;
    for (label, input) in [
        ("base DLC", Some(&base)),
        ("gamescripts", gamescripts.as_ref()),
        ("textpools", textpools.as_ref()),
    ] {
        if let Some(input) = input
            && paths_overlap(&output, input)
        {
            return Err(format!(
                "výstup {} se překrývá se vstupem {label} {}; \
                 zvol nový adresář mimo vstupy, vstupy se nesmí přepsat",
                output.display(),
                input.display()
            ));
        }
    }
    prepare_output(&output)?;

    let mut copied = CopyStats::default();
    copy_tree(&base, &output, &mut copied)?;

    let mut overlay = CopyStats::default();
    if let Some(dir) = &gamescripts {
        let source = gamescripts_source(dir);
        copy_overlay(
            &source,
            &output.join("Main").join("gamescripts"),
            &output,
            &mut overlay,
        )?;
    }
    if let Some(dir) = &textpools {
        for (source, name) in textpool_sources(dir, &options.textpool_lang) {
            copy_overlay(
                &source,
                &output.join("Main").join(name),
                &output,
                &mut overlay,
            )?;
        }
    }

    let manifest_packages = regenerate_manifest(&output)?;
    let check = check_dlc_directory(&output);
    Ok(DlcBuildReport {
        output,
        copied_files: copied.files,
        copied_bytes: copied.bytes,
        overlay_files: overlay.files,
        manifest_packages,
        check,
    })
}

fn canonical_dir(path: &Path, label: &str) -> Result<PathBuf, String> {
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{label} {} nelze otevřít: {e}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{label} {} není adresář", path.display()));
    }
    Ok(canonical)
}

fn validate_lang(lang: &str) -> Result<(), String> {
    if lang.is_empty()
        || lang.len() > 16
        || !lang
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    {
        return Err(format!(
            "neplatný jazyk textpoolu {lang:?}; povolená jsou písmena, číslice a pomlčka"
        ));
    }
    Ok(())
}

/// Absolutní cesta výstupu s vyřešenými symbolickými odkazy
/// existující části, aby šlo spolehlivě porovnat překryv
/// se vstupy i pro zatím neexistující výstup.
fn resolve_output(path: &Path) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("aktuální adresář nelze zjistit: {e}"))?
            .join(path)
    };
    let normalized = normalize(&absolute);
    // Nejbližší existující předek kanonizuj (symlinky),
    // zbytek cesty připoj beze změny.
    let mut ancestor = normalized.as_path();
    let mut suffix: Vec<PathBuf> = Vec::new();
    loop {
        if let Ok(canonical) = ancestor.canonicalize() {
            let mut resolved = canonical;
            for part in suffix.iter().rev() {
                resolved.push(part);
            }
            return Ok(resolved);
        }
        match (ancestor.parent(), ancestor.file_name()) {
            (Some(parent), Some(name)) => {
                suffix.push(PathBuf::from(name));
                ancestor = parent;
            }
            _ => return Ok(normalized),
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn prepare_output(output: &Path) -> Result<(), String> {
    if output.exists() {
        if !output.is_dir() {
            return Err(format!(
                "výstup {} existuje a není adresář",
                output.display()
            ));
        }
        let mut entries = std::fs::read_dir(output)
            .map_err(|e| format!("výstup {} nelze přečíst: {e}", output.display()))?;
        if entries.next().is_some() {
            return Err(format!(
                "výstup {} není prázdný; zvol nový adresář, \
                 existující obsah nástroj nepřepisuje",
                output.display()
            ));
        }
        Ok(())
    } else {
        std::fs::create_dir_all(output)
            .map_err(|e| format!("výstup {} nelze vytvořit: {e}", output.display()))
    }
}

/// Zdroj gamescriptů: `Main/gamescripts`, případně
/// `gamescripts`, jinak adresář samotný.
fn gamescripts_source(dir: &Path) -> PathBuf {
    let nested = dir.join("Main").join("gamescripts");
    if nested.is_dir() {
        return nested;
    }
    if dir.file_name().is_some_and(|name| name == "gamescripts") {
        return dir.to_path_buf();
    }
    let child = dir.join("gamescripts");
    if child.is_dir() {
        return child;
    }
    dir.to_path_buf()
}

/// Zdroje textpoolů jako (adresář, cílový název pod `Main/`).
fn textpool_sources(dir: &Path, lang: &str) -> Vec<(PathBuf, String)> {
    for parent in [dir.join("Main"), dir.to_path_buf()] {
        let mut found: Vec<(PathBuf, String)> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&parent) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_textpool_name(&name) && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    found.push((entry.path(), name));
                }
            }
        }
        if !found.is_empty() {
            found.sort();
            return found;
        }
    }
    if let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned())
        && is_textpool_name(&name)
    {
        return vec![(dir.to_path_buf(), name)];
    }
    vec![(dir.to_path_buf(), format!("textpools-{lang}"))]
}

fn is_textpool_name(name: &str) -> bool {
    name.strip_prefix("textpools-").is_some_and(|lang| {
        !lang.is_empty()
            && lang.len() <= 16
            && lang
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    })
}

/// Kopie overlay adresáře: `*.zip` v kořeni jsou opravené
/// balíčky do kořene výstupu, zbytek loose data do `dest`.
fn copy_overlay(
    source: &Path,
    dest: &Path,
    output: &Path,
    stats: &mut CopyStats,
) -> Result<(), String> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(source)
        .map_err(|e| format!("{} nelze přečíst: {e}", source.display()))?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for entry in entries {
        let name = entry
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_package = entry
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
            && entry
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_file());
        if is_package {
            copy_file(&entry, &output.join(&name), stats)?;
        } else {
            copy_tree(&entry, &dest.join(&name), stats)?;
        }
    }
    Ok(())
}

/// Rekurzivní kopie souboru nebo adresáře. Symbolické odkazy
/// a speciální soubory odmítá.
fn copy_tree(source: &Path, dest: &Path, stats: &mut CopyStats) -> Result<(), String> {
    let metadata = source
        .symlink_metadata()
        .map_err(|e| format!("{} nelze přečíst: {e}", source.display()))?;
    let kind = metadata.file_type();
    if kind.is_symlink() {
        return Err(format!(
            "{} je symbolický odkaz; pipeline odkazy nekopíruje, \
             aby kopie nemohla uniknout mimo vstupní adresáře",
            source.display()
        ));
    }
    if kind.is_dir() {
        std::fs::create_dir_all(dest)
            .map_err(|e| format!("{} nelze vytvořit: {e}", dest.display()))?;
        let mut entries: Vec<PathBuf> = std::fs::read_dir(source)
            .map_err(|e| format!("{} nelze přečíst: {e}", source.display()))?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry.file_name().unwrap_or_default();
            copy_tree(&entry, &dest.join(name), stats)?;
        }
        Ok(())
    } else if kind.is_file() {
        copy_file(source, dest, stats)
    } else {
        Err(format!(
            "{} není soubor ani adresář; pipeline ho neumí zkopírovat",
            source.display()
        ))
    }
}

fn copy_file(source: &Path, dest: &Path, stats: &mut CopyStats) -> Result<(), String> {
    if stats.files >= MAX_FILES {
        return Err(format!(
            "příliš mnoho souborů (limit {MAX_FILES}); zkontroluj vstupní adresáře"
        ));
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("{} nelze vytvořit: {e}", parent.display()))?;
    }
    if dest.is_dir() {
        return Err(format!(
            "cíl {} je adresář, soubor {} do něj nelze zkopírovat",
            dest.display(),
            source.display()
        ));
    }
    let bytes = std::fs::copy(source, dest).map_err(|e| {
        format!(
            "{} nelze zkopírovat do {}: {e}",
            source.display(),
            dest.display()
        )
    })?;
    stats.files += 1;
    stats.bytes += bytes;
    Ok(())
}

/// Přegeneruje `DLCIndex-Main.xml` (a jeho ZIP podobu) ve
/// výstupu: velikosti a CRC32 podle skutečných balíčků.
/// Původní manifest se zachová včetně neznámých prvků, jen
/// se opraví `FileSize`/`IndexFileCRC` a doplní balíčky,
/// které v něm chybí. Chybějící balíček z manifestu se
/// nemaže, aby ho ověření úplnosti ohlásilo.
fn regenerate_manifest(output: &Path) -> Result<usize, String> {
    let manifest_path = output.join(MANIFEST_NAME);
    let existing = std::fs::read_to_string(&manifest_path).ok();
    let listed: Vec<String> = existing
        .as_deref()
        .map(|text| {
            parse_manifest(text)
                .iter()
                .filter_map(|package| safe_basename(&package.file_name))
                .collect()
        })
        .unwrap_or_default();

    // Balíčky: uvedené v manifestu a přítomné ve výstupu,
    // plus všechny top-level *.zip kromě indexů.
    let mut present: BTreeMap<String, (u64, u32)> = BTreeMap::new();
    let mut candidates: HashSet<String> = listed.iter().cloned().collect();
    if let Ok(entries) = std::fs::read_dir(output) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".zip") && !lower.starts_with("dlcindex") {
                candidates.insert(name);
            }
        }
    }
    for name in candidates {
        let path = output.join(&name);
        if path.is_file() {
            let size = std::fs::metadata(&path)
                .map(|meta| meta.len())
                .map_err(|e| format!("{} nelze přečíst: {e}", path.display()))?;
            let crc =
                crc32_file(&path).map_err(|e| format!("{} nelze přečíst: {e}", path.display()))?;
            present.insert(name, (size, crc));
        }
    }

    let text = match &existing {
        Some(original) => rewrite_manifest(original, &listed, &present),
        None => fresh_manifest(&present),
    };
    let packages = parse_manifest(&text).len();
    write_atomic(&manifest_path, text.as_bytes())?;
    write_atomic(
        &output.join(MANIFEST_ZIP_NAME),
        &index_zip(text.as_bytes())?,
    )?;
    Ok(packages)
}

fn package_block(name: &str, size: u64, crc: u32) -> String {
    format!(
        "<Package platform=\"all\"><LocalDir name=\"dlc\" />\
         <FileSize val=\"{size}\" /><IndexFileCRC val=\"{crc}\" />\
         <FileName val=\"Main:{}\" /></Package>",
        escape_attr(name)
    )
}

fn fresh_manifest(present: &BTreeMap<String, (u64, u32)>) -> String {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<DlcIndex>\n");
    for (name, (size, crc)) in present {
        text.push_str(&package_block(name, *size, *crc));
        text.push('\n');
    }
    text.push_str("</DlcIndex>\n");
    text
}

fn rewrite_manifest(
    original: &str,
    listed: &[String],
    present: &BTreeMap<String, (u64, u32)>,
) -> String {
    let listed_set: HashSet<&str> = listed.iter().map(String::as_str).collect();
    let mut out = String::with_capacity(original.len());
    let mut rest = original;
    while let Some(start) = rest.find("<Package") {
        let Some(end) = rest[start..].find("</Package>") else {
            break;
        };
        let block = &rest[start..start + end];
        out.push_str(&rest[..start]);
        let basename = parse_manifest(&format!("{block}</Package>"))
            .first()
            .and_then(|package| safe_basename(&package.file_name));
        match basename.and_then(|name| present.get(&name)) {
            Some((size, crc)) => {
                let block = set_child_val(block, "FileSize", &size.to_string());
                let block = set_child_val(&block, "IndexFileCRC", &crc.to_string());
                out.push_str(&block);
            }
            None => out.push_str(block),
        }
        rest = &rest[start + end..];
    }
    out.push_str(rest);

    let added: Vec<String> = present
        .keys()
        .filter(|name| !listed_set.contains(name.as_str()))
        .map(|name| {
            let (size, crc) = present[name];
            package_block(name, size, crc)
        })
        .collect();
    if added.is_empty() {
        return out;
    }
    let insertion = format!("\n{}\n", added.join("\n"));
    // Nové balíčky patří před uzavírací tag kořene, ne za něj.
    if let Some(close) = out.rfind("</")
        && !out[close..].starts_with("</Package>")
    {
        out.insert_str(close, &insertion);
        out
    } else {
        out.push_str(&insertion);
        out
    }
}

/// Nastaví `val="…"` u `<Tag … />` v bloku; chybějící prvek
/// doplní na konec bloku.
fn set_child_val(block: &str, tag: &str, value: &str) -> String {
    let open = format!("<{tag}");
    let Some(start) = block.find(&open) else {
        return format!("{block}<{tag} val=\"{value}\" />");
    };
    let Some(tag_end) = block[start..].find('>').map(|i| start + i) else {
        return block.to_owned();
    };
    let tag_text = &block[start..tag_end];
    if let Some(val_start) = tag_text.find("val=\"") {
        let value_start = start + val_start + "val=\"".len();
        if let Some(value_end) = block[value_start..].find('"').map(|i| value_start + i) {
            return format!("{}{value}{}", &block[..value_start], &block[value_end..]);
        }
    }
    // Prvek bez val: doplň atribut před konec tagu.
    let insert_at = if block[..tag_end].ends_with('/') {
        tag_end - 1
    } else {
        tag_end
    };
    format!(
        "{} val=\"{value}\"{}",
        &block[..insert_at],
        &block[insert_at..]
    )
}

fn escape_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn index_zip(xml: &[u8]) -> Result<Vec<u8>, String> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    writer
        .start_file(MANIFEST_NAME, options)
        .map_err(|e| format!("ZIP index nelze vytvořit: {e}"))?;
    writer
        .write_all(xml)
        .map_err(|e| format!("ZIP index nelze vytvořit: {e}"))?;
    writer
        .finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|e| format!("ZIP index nelze vytvořit: {e}"))
}

/// Zápis přes dočasný soubor ve stejném adresáři + rename,
/// aby manifest nikdy nezůstal napůl zapsaný.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("tmp-eden-{}", std::process::id()));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{} nelze zapsat: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} nelze zapsat: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "eden-dlc-pipeline-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn write(path: &Path, content: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn options(root: &Path) -> DlcBuildOptions {
        DlcBuildOptions {
            base: root.join("base"),
            gamescripts: Some(root.join("fixed-gamescripts")),
            textpools: Some(root.join("fixed-textpools")),
            textpool_lang: "en".to_owned(),
            output: root.join("out"),
        }
    }

    #[test]
    fn build_merges_overlays_regenerates_manifest_and_verifies() {
        let root = temp_root("merge");
        // Syntetické úplné DLC: dva balíčky, manifest se
        // zastaralou velikostí/CRC a loose gamescript.
        write(&root.join("base/a.zip"), b"aaa");
        write(&root.join("base/Gamescripts-old.zip"), b"old-scripts");
        write(&root.join("base/Main/gamescripts/fixed.xml"), b"<old/>");
        write(
            &root.join("base/DLCIndex-Main.xml"),
            b"<DlcIndex revision=\"7\">\
              <Package platform=\"all\"><FileSize val=\"999\" />\
              <IndexFileCRC val=\"1\" /><FileName val=\"Main:a.zip\" /></Package>\
              </DlcIndex>",
        );
        // Opravené gamescripty + opravený balíček, textpooly.
        write(&root.join("fixed-gamescripts/fixed.xml"), b"<fixed/>");
        write(&root.join("fixed-gamescripts/new.xml"), b"<new/>");
        write(
            &root.join("fixed-gamescripts/Gamescripts-old.zip"),
            b"fixed-scripts",
        );
        write(&root.join("fixed-textpools/texts.xml"), b"<texts/>");

        let report = build_dlc(&options(&root)).unwrap();
        let out = root.join("out");
        assert!(report.check.ok, "{:?}", report.check);
        assert_eq!(report.manifest_packages, 2);
        assert_eq!(report.overlay_files, 4);
        // Overlay přepsal loose soubor jen ve výstupu.
        assert_eq!(
            std::fs::read(out.join("Main/gamescripts/fixed.xml")).unwrap(),
            b"<fixed/>"
        );
        assert_eq!(
            std::fs::read(root.join("base/Main/gamescripts/fixed.xml")).unwrap(),
            b"<old/>"
        );
        assert!(out.join("Main/gamescripts/new.xml").is_file());
        assert!(out.join("Main/textpools-en/texts.xml").is_file());
        // Opravený balíček nahradil starý ve výstupu, ne ve vstupu.
        assert_eq!(
            std::fs::read(out.join("Gamescripts-old.zip")).unwrap(),
            b"fixed-scripts"
        );
        assert_eq!(
            std::fs::read(root.join("base/Gamescripts-old.zip")).unwrap(),
            b"old-scripts"
        );
        // Manifest: opravené velikosti/CRC, zachovaný revision,
        // doplněný balíček, který v něm chyběl.
        let manifest = std::fs::read_to_string(out.join(MANIFEST_NAME)).unwrap();
        assert!(manifest.contains("revision=\"7\""), "{manifest}");
        let packages = parse_manifest(&manifest);
        assert_eq!(packages.len(), 2);
        for package in &packages {
            let name = safe_basename(&package.file_name).unwrap();
            let path = out.join(&name);
            assert_eq!(package.size, Some(std::fs::metadata(&path).unwrap().len()));
            assert_eq!(package.crc32, Some(crc32_file(&path).unwrap()));
        }
        // ZIP podoba indexu obsahuje stejné XML.
        let zip_bytes = std::fs::read(out.join(MANIFEST_ZIP_NAME)).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).unwrap();
        let mut entry = archive.by_name(MANIFEST_NAME).unwrap();
        let mut xml = String::new();
        std::io::Read::read_to_string(&mut entry, &mut xml).unwrap();
        assert_eq!(xml, manifest);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn build_without_manifest_generates_fresh_index() {
        let root = temp_root("fresh");
        write(&root.join("base/b.zip"), b"bb");
        write(&root.join("base/a.zip"), b"a");
        write(
            &root.join("fixed-gamescripts/Main/gamescripts/g.xml"),
            b"<g/>",
        );
        write(&root.join("fixed-textpools/textpools-en/en.xml"), b"<en/>");
        write(&root.join("fixed-textpools/textpools-cs/cs.xml"), b"<cs/>");

        let report = build_dlc(&options(&root)).unwrap();
        let out = root.join("out");
        assert!(report.check.ok, "{:?}", report.check);
        assert_eq!(report.manifest_packages, 2);
        // Rozbalené layouty overlay adresářů.
        assert!(out.join("Main/gamescripts/g.xml").is_file());
        assert!(out.join("Main/textpools-en/en.xml").is_file());
        assert!(out.join("Main/textpools-cs/cs.xml").is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn missing_listed_package_fails_verification_but_keeps_entry() {
        let root = temp_root("missing");
        write(&root.join("base/a.zip"), b"a");
        write(
            &root.join("base/DLCIndex-Main.xml"),
            b"<DlcIndex>\
              <Package><FileSize val=\"1\" /><IndexFileCRC val=\"0\" />\
              <FileName val=\"Main:a.zip\" /></Package>\
              <Package><FileSize val=\"1\" /><IndexFileCRC val=\"0\" />\
              <FileName val=\"Main:missing.zip\" /></Package></DlcIndex>",
        );
        let mut opts = options(&root);
        opts.gamescripts = None;
        opts.textpools = None;
        let report = build_dlc(&opts).unwrap();
        assert!(!report.check.ok);
        assert_eq!(report.check.missing, vec!["missing.zip"]);
        assert_eq!(report.manifest_packages, 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn output_must_not_overlap_inputs_or_be_non_empty() {
        let root = temp_root("guard");
        write(&root.join("base/a.zip"), b"a");
        write(&root.join("fixed-gamescripts/g.xml"), b"<g/>");
        write(&root.join("fixed-textpools/t.xml"), b"<t/>");

        for output in [
            root.join("base"),
            root.join("base/out"),
            root.join("fixed-gamescripts/out"),
            root.clone(),
        ] {
            let mut opts = options(&root);
            opts.output = output.clone();
            assert!(
                build_dlc(&opts).is_err(),
                "výstup {output:?} měl být odmítnut"
            );
        }
        // Neprázdný výstup se nepřepisuje.
        write(&root.join("out/keep.txt"), b"keep");
        assert!(build_dlc(&options(&root)).is_err());
        assert_eq!(std::fs::read(root.join("out/keep.txt")).unwrap(), b"keep");
        // Vstupy zůstaly beze změny.
        assert_eq!(std::fs::read(root.join("base/a.zip")).unwrap(), b"a");
        assert!(!root.join("base/out").exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_in_inputs_are_refused() {
        let root = temp_root("symlink");
        write(&root.join("base/a.zip"), b"a");
        write(&root.join("outside.txt"), b"outside");
        std::os::unix::fs::symlink(root.join("outside.txt"), root.join("base/link.txt")).unwrap();
        let mut opts = options(&root);
        opts.gamescripts = None;
        opts.textpools = None;
        assert!(build_dlc(&opts).is_err());
        std::fs::remove_dir_all(&root).ok();
    }
}
