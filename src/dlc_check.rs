//! Kontrola úplnosti DLC složky proti manifestu
//! `DLCIndex-Main.xml` (jen čtení).
//!
//! Dávka 2 přidává validátor balíčků
//! ([`crate::dlc_tools::validate_dlc_packages`]): BGrm
//! index, vnořený ZIP, shoda názvů, duplicity, velikosti,
//! jazyk, verze indexů a počáteční balíčky. Jen hlášení
//! v poli `validation`, nic se neopravuje a význam `ok`
//! (úplnost proti manifestu) se nemění.
//!
//! Manifest obsahuje balíčky (`<Package>`) s názvem souboru
//! (`Main:<soubor>`), velikostí a CRC32. Kontrola porovná
//! složku `dlc/` s manifestem: chybějící soubory, rozdílné
//! velikosti, CRC neshody a soubory navíc. Cesty z manifestu
//! se nikdy nepoužijí mimo DLC složku (jen bezpečný basename).

use std::collections::HashSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

/// Název manifestu v DLC složce.
pub const MANIFEST_NAME: &str = "DLCIndex-Main.xml";
/// Limit počtu souborů při skenu složky.
const MAX_SCAN_FILES: usize = 10_000;
/// Limit výpisu jednotlivých nálezů v reportu.
const MAX_REPORT_ITEMS: usize = 200;

/// Jeden balíček z manifestu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestPackage {
    pub file_name: String,
    pub size: Option<u64>,
    pub crc32: Option<u32>,
}

/// Výsledek kontroly DLC složky.
#[derive(Debug, Clone, Serialize)]
pub struct DlcCheckReport {
    pub directory: String,
    pub manifest_present: bool,
    pub manifest_packages: usize,
    pub ok_files: usize,
    pub missing: Vec<String>,
    pub size_mismatch: Vec<String>,
    pub crc_mismatch: Vec<String>,
    pub invalid_manifest_entries: Vec<String>,
    pub extra_files: Vec<String>,
    pub extra_files_total: usize,
    /// Balíčky bez velikosti i CRC v manifestu: úplnost
    /// nelze ověřit, takže se nepočítají jako OK.
    pub unverified: Vec<String>,
    pub scanned_files: usize,
    /// True, když manifest existuje a nejsou žádné nálezy
    /// (soubory navíc samy o sobě chybu nedělají).
    pub ok: bool,
    /// Validátor balíčků (dávka 2): jen hlášení, `ok`
    /// výše nemění.
    pub validation: crate::dlc_tools::PackageValidationReport,
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].to_owned())
}

fn child_val(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag} ");
    let start = block.find(&open)?;
    attr(&block[start..], "val")
}

/// Parsuje manifest DLCIndex (text XML, jen čtení).
pub fn parse_manifest(text: &str) -> Vec<ManifestPackage> {
    let mut packages = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("<Package") {
        let block_start = start;
        let Some(end) = rest[block_start..].find("</Package>") else {
            break;
        };
        let block = &rest[block_start..block_start + end];
        if let Some(file_name) = child_val(block, "FileName") {
            packages.push(ManifestPackage {
                file_name,
                size: child_val(block, "FileSize").and_then(|v| v.parse().ok()),
                crc32: child_val(block, "IndexFileCRC").and_then(|v| v.parse().ok()),
            });
        }
        rest = &rest[block_start + end..];
    }
    packages
}

/// Bezpečný basename souboru z manifestu (`Main:soubor.zip`
/// -> `soubor.zip`); cokoli s cestou/`..` odmítne.
pub(crate) fn safe_basename(file_name: &str) -> Option<String> {
    let base = file_name.rsplit(':').next()?.trim();
    if base.is_empty() || base.contains('/') || base.contains('\\') || base == "." || base == ".." {
        return None;
    }
    let path = Path::new(base);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(name)), None) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    }
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    crc
}

/// CRC32 (IEEE) bajtů v paměti (ověření staženého balíčku).
pub fn crc32_bytes(bytes: &[u8]) -> u32 {
    !crc32_update(0xFFFF_FFFF, bytes)
}

/// CRC32 (IEEE) souboru, čtené po částech.
pub fn crc32_file(path: &Path) -> std::io::Result<u32> {
    let mut file = std::fs::File::open(path)?;
    let mut crc: u32 = 0xFFFF_FFFF;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        crc = crc32_update(crc, &buffer[..read]);
    }
    Ok(!crc)
}

fn scan_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![directory.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if files.len() >= MAX_SCAN_FILES {
                return files;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => stack.push(path),
                Ok(kind) if kind.is_file() => files.push(path),
                _ => {}
            }
        }
    }
    files
}

/// Zkontroluje DLC složku proti manifestu v ní. Nikdy nic
/// nemění; chybějící manifest vrátí `manifest_present: false`.
pub fn check_dlc_directory(directory: &Path) -> DlcCheckReport {
    let manifest_path = directory.join(MANIFEST_NAME);
    let manifest_text = std::fs::read_to_string(&manifest_path).ok();
    let packages = manifest_text
        .as_deref()
        .map(parse_manifest)
        .unwrap_or_default();

    let scanned = scan_files(directory);
    let scanned_names: HashSet<String> = scanned
        .iter()
        .filter_map(|path| {
            path.strip_prefix(directory)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        })
        .collect();

    let mut report = DlcCheckReport {
        directory: directory.to_string_lossy().into_owned(),
        manifest_present: manifest_text.is_some(),
        manifest_packages: packages.len(),
        ok_files: 0,
        missing: Vec::new(),
        size_mismatch: Vec::new(),
        crc_mismatch: Vec::new(),
        invalid_manifest_entries: Vec::new(),
        extra_files: Vec::new(),
        extra_files_total: 0,
        unverified: Vec::new(),
        scanned_files: scanned.len(),
        ok: false,
        validation: crate::dlc_tools::validate_dlc_packages(directory),
    };

    let mut expected: HashSet<String> = HashSet::new();
    expected.insert(MANIFEST_NAME.to_owned());
    for package in &packages {
        let Some(base) = safe_basename(&package.file_name) else {
            if report.invalid_manifest_entries.len() < MAX_REPORT_ITEMS {
                report
                    .invalid_manifest_entries
                    .push(package.file_name.clone());
            }
            continue;
        };
        expected.insert(base.clone());
        let path = directory.join(&base);
        let Ok(metadata) = std::fs::metadata(&path) else {
            if report.missing.len() < MAX_REPORT_ITEMS {
                report.missing.push(base);
            }
            continue;
        };
        let mut file_ok = true;
        if package.size.is_none() && package.crc32.is_none() {
            file_ok = false;
            if report.unverified.len() < MAX_REPORT_ITEMS {
                report.unverified.push(base.clone());
            }
        }
        if let Some(size) = package.size
            && metadata.len() != size
        {
            file_ok = false;
            if report.size_mismatch.len() < MAX_REPORT_ITEMS {
                report
                    .size_mismatch
                    .push(format!("{base}: {} != {size}", metadata.len()));
            }
        }
        if let Some(expected_crc) = package.crc32 {
            match crc32_file(&path) {
                Ok(actual) if actual == expected_crc => {}
                Ok(actual) => {
                    file_ok = false;
                    if report.crc_mismatch.len() < MAX_REPORT_ITEMS {
                        report
                            .crc_mismatch
                            .push(format!("{base}: {actual} != {expected_crc}"));
                    }
                }
                Err(_) => {
                    file_ok = false;
                    if report.crc_mismatch.len() < MAX_REPORT_ITEMS {
                        report.crc_mismatch.push(format!("{base}: unreadable"));
                    }
                }
            }
        }
        if file_ok {
            report.ok_files += 1;
        }
    }

    let mut extra: Vec<String> = scanned_names
        .into_iter()
        .filter(|name| {
            !expected.contains(name) && !name.ends_with("README.txt") && !name.ends_with(".gitkeep")
        })
        .collect();
    extra.sort();
    report.extra_files_total = extra.len();
    extra.truncate(MAX_REPORT_ITEMS);
    report.extra_files = extra;

    report.ok = report.manifest_present
        && report.missing.is_empty()
        && report.size_mismatch.is_empty()
        && report.crc_mismatch.is_empty()
        && report.invalid_manifest_entries.is_empty()
        && report.unverified.is_empty();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(packages: &[(&str, &[u8])]) -> String {
        // Unikátní temp soubor pro každý balíček: testy
        // běží paralelně ve stejném procesu, sdílený název
        // jen s PID si navzájem přepisovaly/mazaly (flaky).
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut text = String::from("<DlcIndex revision=\"1\">\n");
        for (name, content) in packages {
            let crc = {
                let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let dir = std::env::temp_dir();
                let path = dir.join(format!("eden-crc-test-{}-{unique}", std::process::id()));
                std::fs::write(&path, content).unwrap();
                let crc = crc32_file(&path).unwrap();
                std::fs::remove_file(&path).ok();
                crc
            };
            text.push_str(&format!(
                "<Package platform=\"all\"><LocalDir name=\"dlc\" />\
                 <FileSize val=\"{}\" /><IndexFileCRC val=\"{crc}\" />\
                 <FileName val=\"Main:{name}\" /></Package>\n",
                content.len()
            ));
        }
        text.push_str("</DlcIndex>");
        text
    }

    #[test]
    fn crc32_known_value() {
        let dir = std::env::temp_dir().join(format!("eden-crc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.bin");
        std::fs::write(&path, b"123456789").unwrap();
        assert_eq!(crc32_file(&path).unwrap(), 0xCBF4_3926);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn check_ok_missing_size_crc_extra_and_invalid() {
        let dir = std::env::temp_dir().join(format!("eden-dlc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.zip"), b"aaa").unwrap();
        std::fs::write(dir.join("b.zip"), b"bb").unwrap();
        std::fs::write(dir.join("extra.txt"), b"x").unwrap();
        let mut text = manifest(&[("a.zip", b"aaa"), ("b.zip", b"bbb"), ("c.zip", b"c")]);
        text = text.replace(
            "</DlcIndex>",
            "<Package><FileName val=\"Main:../evil.zip\" /></Package></DlcIndex>",
        );
        std::fs::write(dir.join(MANIFEST_NAME), text).unwrap();

        let report = check_dlc_directory(&dir);
        assert!(report.manifest_present);
        assert_eq!(report.manifest_packages, 4);
        assert_eq!(report.ok_files, 1);
        assert_eq!(report.missing, vec!["c.zip"]);
        assert_eq!(report.size_mismatch.len(), 1);
        assert_eq!(report.crc_mismatch.len(), 1);
        assert_eq!(report.invalid_manifest_entries.len(), 1);
        assert_eq!(report.extra_files, vec!["extra.txt"]);
        assert!(!report.ok);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncated_changed_and_unverified_packages_reported() {
        let dir = std::env::temp_dir().join(format!("eden-dlc-trunc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Zkrácený balíček (jen část stažená) a změněný balíček
        // stejné velikosti; třetí bez velikosti/CRC v manifestu.
        std::fs::write(dir.join("trunc.zip"), b"12345").unwrap();
        std::fs::write(dir.join("changed.zip"), b"XYZ").unwrap();
        std::fs::write(dir.join("plain.zip"), b"data").unwrap();
        let mut text = manifest(&[("trunc.zip", b"123456789"), ("changed.zip", b"abc")]);
        text = text.replace(
            "</DlcIndex>",
            "<Package><FileName val=\"Main:plain.zip\" /></Package></DlcIndex>",
        );
        std::fs::write(dir.join(MANIFEST_NAME), text).unwrap();
        let report = check_dlc_directory(&dir);
        assert_eq!(report.ok_files, 0);
        assert_eq!(report.size_mismatch, vec!["trunc.zip: 5 != 9"]);
        assert_eq!(report.crc_mismatch.len(), 2);
        assert_eq!(report.unverified, vec!["plain.zip"]);
        assert!(!report.ok);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_manifest_reported() {
        let dir = std::env::temp_dir().join(format!("eden-dlc-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let report = check_dlc_directory(&dir);
        assert!(!report.manifest_present);
        assert!(!report.ok);
        std::fs::remove_dir_all(&dir).ok();
    }
}
