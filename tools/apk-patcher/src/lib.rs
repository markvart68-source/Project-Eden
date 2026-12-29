//! Sdílená knihovna Project Eden APK patcheru.
//!
//! Přesměruje Tapped Out klienta (APK dodané uživatelem) na vlastní
//! Project Eden server a DLC. Používá ji CLI nástroj
//! `project-eden-apk-patcher` i admin dashboard serveru, aby pravidla
//! existovala jen jednou. Patcher neobsahuje ani nestahuje herní
//! klient ani DLC a vstupní APK nikdy nepřepisuje.
//!
//! Nativní pravidla pro `libscorpio.so` (známé SHA-256 otisky,
//! offsety a délkové instrukce) vycházejí z veřejného projektu
//! d-fens/tstoapkpatcher (MIT, viz docs/apk-patcher.md); implementace
//! je vlastní, psaná pro tenhle nástroj.

#![forbid(unsafe_code)]

use sha1::Digest as _;
use sha2::Digest as _;
use std::collections::HashSet;
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Známé původní adresy v klientovi a jejich náhrady.
const GAME_SERVER_URL: &str = "https://prod.simpsons-ea.com";
const DIRECTOR_URL: &str = "https://syn-dir.sn.eamobile.com";
const DLC_URL: &str =
    "https://oct2018-4-35-0-uam5h44a.tstodlc.eamobile.com/netstorage/gameasset/direct/simpsons/";
/// Nativní knihovny reálného klienta 4.69.5 nesou DLC adresu přes HTTP.
const DLC_HTTP_URL: &str =
    "http://oct2018-4-35-0-uam5h44a.tstodlc.eamobile.com/netstorage/gameasset/direct/simpsons/";

/// Požadavek na patch: nové adresy serveru a DLC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchRequest {
    pub server: String,
    pub dlc: String,
    /// Pokračovat i při neznámé verzi libscorpio.so (nativní DLC
    /// adresa pak zůstane původní). Výchozí false = odmítnout.
    pub allow_unknown_native: bool,
}

/// Limity proti zip bombám a absurdně velkým archivům. Výchozí
/// hodnoty jsou vysoko nad reálným APK klienta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatchLimits {
    pub max_entries: usize,
    pub max_total_uncompressed: u64,
    pub max_entry_uncompressed: u64,
}

impl Default for PatchLimits {
    fn default() -> Self {
        Self {
            max_entries: 20_000,
            max_total_uncompressed: 2 * 1024 * 1024 * 1024,
            max_entry_uncompressed: 1024 * 1024 * 1024,
        }
    }
}

/// Report patche / náhledu (dry-run).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub entries_total: usize,
    pub entries_changed: Vec<(String, usize)>,
    pub replacements: usize,
    pub native_patched: Vec<String>,
    pub native_unknown: Vec<String>,
    pub signatures_removed: usize,
    pub dex_fixed: usize,
    pub warnings: Vec<String>,
}

/// Ověří a normalizuje adresy: server bez koncového lomítka, DLC
/// s koncovým lomítkem (výchozí `<server>/dlc/`).
pub fn normalize_urls(server: &str, dlc: Option<&str>) -> Result<(String, String), String> {
    let server = validate_url(server.trim(), "--server")?;
    let server = server.trim_end_matches('/').to_owned();
    let dlc = match dlc.map(str::trim).filter(|url| !url.is_empty()) {
        Some(url) => validate_url(url, "--dlc")?,
        None => format!("{server}/dlc/"),
    };
    let dlc = if dlc.ends_with('/') {
        dlc
    } else {
        format!("{dlc}/")
    };
    Ok((server, dlc))
}

/// Ověří URL: jen http/https, host povinný, bez uživatelského jména,
/// dotazu a fragmentu. Vrací URL beze změny.
pub fn validate_url(url: &str, option: &str) -> Result<String, String> {
    let bad =
        |why: &str| format!("neplatná URL pro {option}: {url} ({why}) / invalid URL for {option}");
    if url.chars().any(char::is_whitespace) {
        return Err(bad("obsahuje mezery / contains whitespace"));
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| {
            bad("musí začínat http:// nebo https:// / must start with http:// or https://")
        })?;
    if rest.contains('@') || rest.contains('?') || rest.contains('#') {
        return Err(bad(
            "nesmí obsahovat @, ? ani # / must not contain @, ? or #",
        ));
    }
    let host_port = rest.split('/').next().unwrap_or("");
    if host_port.is_empty() {
        return Err(bad("chybí host / missing host"));
    }
    if let Some((host, port)) = host_port.rsplit_once(':') {
        if host.is_empty() {
            return Err(bad("chybí host / missing host"));
        }
        match port.parse::<u32>() {
            Ok(p) if (1..=65535).contains(&p) => {}
            _ => return Err(bad("neplatný port / invalid port")),
        }
    }
    Ok(url.to_owned())
}

pub fn default_output(input: &Path) -> PathBuf {
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "patched".to_owned());
    input.with_file_name(format!("{stem}-patched.apk"))
}

// ---------------------------------------------------------------------------
// Nativní patch libscorpio.so
//
// Pravidla (otisky, offsety) vycházejí z veřejného d-fens/tstoapkpatcher
// (MIT). Každá známá verze knihovny má DLC URL na pevném offsetu a tři
// až čtyři instrukce, které nastavují délku alokovaného řetězce; ty se
// přepíšou na délku nové URL. Neznámý otisk se nikdy nepatchuje naslepo.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arch {
    Arm64,
    Arm32,
}

#[derive(Debug, Clone, Copy)]
struct NativeRule {
    sha256: &'static str,
    name: &'static str,
    arch: Arch,
    url_offset: usize,
    /// Offsety instrukcí: (offset, druh) – druh určuje zakódování délky.
    patches: &'static [(usize, Instr)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Instr {
    /// arm64: mov w0, #buffer_size
    Arm64MovW0Buffer,
    /// arm64: add x9, x0, #buffer_size
    Arm64AddX9Buffer,
    /// arm64: add x9, x0, #string_size
    Arm64AddX9String,
    /// arm64: add x0, x0, #string_size
    Arm64AddX0String,
    /// arm32: mov r0, #buffer_size
    Arm32MovR0Buffer,
    /// arm32: add r0, r5, #buffer_size
    Arm32AddR0Buffer,
    /// arm32: mov r2, #string_size
    Arm32MovR2String,
    /// arm32: add r0, r5, #string_size
    Arm32AddR0String,
}

const NATIVE_RULES: &[NativeRule] = &[
    NativeRule {
        sha256: "8137faf7a4349043e6e0b0516249c673eb402cf96012c87d805c969cdccae3c2",
        name: "lib/arm64-v8a/libscorpio.so",
        arch: Arch::Arm64,
        url_offset: 0x0037_3230,
        patches: &[
            (0x012c_d644, Instr::Arm64MovW0Buffer),
            (0x012c_d674, Instr::Arm64AddX9Buffer),
            (0x012c_d6b4, Instr::Arm64AddX9String),
        ],
    },
    NativeRule {
        sha256: "5b6bf2e4ee386a825e58c3e12aae923d66db8b6fbdd21df05b81b4e1edeb44ae",
        name: "lib/arm64-v8a/libscorpio-neon.so",
        arch: Arch::Arm64,
        url_offset: 0x0037_3227,
        patches: &[
            (0x012c_c6fc, Instr::Arm64MovW0Buffer),
            (0x012c_c72c, Instr::Arm64AddX9Buffer),
            (0x012c_c76c, Instr::Arm64AddX0String),
        ],
    },
    NativeRule {
        sha256: "9eae61f7ae7ae3a8880809e7ffab33e5ae63582d6ad2d941d539d65639a6a47a",
        name: "lib/armeabi-v7a/libscorpio.so",
        arch: Arch::Arm32,
        url_offset: 0x002f_0c08,
        // Pozor: veřejná pravidla mají tyhle offsety o 0x10000 výš;
        // na reálném APK 4.69.5 tam nejsou délkové instrukce, ale
        // přesuny registrů, a jejich přepsání knihovnu poškodí.
        // Správné instrukce (mov/add s hodnotami 90/90/89/89) jsou
        // o 0x10000 níž, stejně jako URL oproti veřejným pravidlům.
        patches: &[
            (0x011b_1398, Instr::Arm32MovR0Buffer),
            (0x011b_13c8, Instr::Arm32AddR0Buffer),
            (0x011b_13e4, Instr::Arm32MovR2String),
            (0x011b_13f4, Instr::Arm32AddR0String),
        ],
    },
    NativeRule {
        sha256: "7f4d355773c8a7328c9ee405f11b8795ca95fd2dbf7755fa686ea900593cbee3",
        name: "lib/armeabi-v7a/libscorpio-neon.so",
        arch: Arch::Arm32,
        url_offset: 0x002f_0c08,
        patches: &[
            (0x011b_daac, Instr::Arm32MovR0Buffer),
            (0x011b_dadc, Instr::Arm32AddR0Buffer),
            (0x011b_daf8, Instr::Arm32MovR2String),
            (0x011b_db08, Instr::Arm32AddR0String),
        ],
    },
];

/// Maximální délka nové DLC URL v nativní knihovně. Původní řetězec má
/// v bufferu místo na 90 bajtů; delší URL by přepsala další data.
const NATIVE_URL_MAX: usize = 89;

fn encode_instr(instr: Instr, buffer_size: u32, string_size: u32) -> Result<u32, String> {
    // arm64 immediate: mov w0,#imm16 = 0x52800000|imm<<5,
    // add xd,xn,#imm12 = 0x91000000|imm<<10|xn<<5|xd.
    // arm32 (ARM) immediate < 256: mov rd,#imm = 0xe3a00000|rd<<12|imm,
    // add rd,rn,#imm = 0xe2800000|rn<<16|rd<<12|imm.
    let word = match instr {
        Instr::Arm64MovW0Buffer => 0x5280_0000 | (buffer_size << 5),
        Instr::Arm64AddX9Buffer => 0x9100_0000 | (buffer_size << 10) | 9,
        Instr::Arm64AddX9String => 0x9100_0000 | (string_size << 10) | 9,
        Instr::Arm64AddX0String => 0x9100_0000 | (string_size << 10),
        Instr::Arm32MovR0Buffer => {
            if buffer_size > 0xff {
                return Err("DLC URL je pro arm32 knihovnu moc dlouhá".to_owned());
            }
            0xe3a0_0000 | buffer_size
        }
        Instr::Arm32AddR0Buffer => {
            if buffer_size > 0xff {
                return Err("DLC URL je pro arm32 knihovnu moc dlouhá".to_owned());
            }
            0xe285_0000 | buffer_size
        }
        Instr::Arm32MovR2String => {
            if string_size > 0xff {
                return Err("DLC URL je pro arm32 knihovnu moc dlouhá".to_owned());
            }
            0xe3a0_2000 | string_size
        }
        Instr::Arm32AddR0String => {
            if string_size > 0xff {
                return Err("DLC URL je pro arm32 knihovnu moc dlouhá".to_owned());
            }
            0xe285_0000 | string_size
        }
    };
    Ok(word)
}

/// Přepíše DLC URL a délkové instrukce v jedné známé knihovně.
fn patch_native_library(data: &mut [u8], rule: &NativeRule, dlc_url: &str) -> Result<(), String> {
    if dlc_url.len() > NATIVE_URL_MAX {
        return Err(format!(
            "DLC URL má {} bajtů, do nativní knihovny se vejde nejvýš {NATIVE_URL_MAX}",
            dlc_url.len()
        ));
    }
    let end = rule.url_offset + dlc_url.len() + 1;
    if end > data.len() {
        return Err(format!("{} je kratší, než pravidla čekají", rule.name));
    }
    // Na offsetu musí být původní DLC URL, jinak otisk sedí, ale soubor
    // není to, co čekáme – radši skončit než poškodit data.
    let at_offset = &data[rule.url_offset..];
    let original_len = if at_offset.starts_with(DLC_URL.as_bytes()) {
        DLC_URL.len()
    } else if at_offset.starts_with(DLC_HTTP_URL.as_bytes()) {
        DLC_HTTP_URL.len()
    } else {
        return Err(format!(
            "na offsetu DLC URL v {} není původní adresa, patch odmítnut",
            rule.name
        ));
    };
    // Na offsetech instrukcí musí být původní délkové instrukce pro
    // původní URL. Kdyby tam bylo něco jiného (špatný offset
    // v pravidlech), přepsání by poškodilo cizí kód a klient by
    // padal při startu – radši patch odmítnout.
    for (offset, instr) in rule.patches {
        if offset + 4 > data.len() {
            return Err(format!("{} je kratší, než pravidla čekají", rule.name));
        }
        // U arm64-neon je původní třetí instrukce add x9, x0, #89,
        // patch ji podle pravidel mění na add x0, x0, #délka.
        let expected = if *instr == Instr::Arm64AddX0String {
            0x9100_0000 | ((original_len as u32) << 10) | 9
        } else {
            encode_instr(*instr, (original_len + 1) as u32, original_len as u32)?
        };
        let actual = u32::from_le_bytes(data[*offset..*offset + 4].try_into().unwrap());
        if actual != expected {
            return Err(format!(
                "na offsetu {offset:#x} v {} není očekávaná délková instrukce \
                 ({actual:#010x} místo {expected:#010x}), patch odmítnut",
                rule.name
            ));
        }
    }
    data[rule.url_offset..rule.url_offset + dlc_url.len()].copy_from_slice(dlc_url.as_bytes());
    data[rule.url_offset + dlc_url.len()] = 0;
    let buffer_size = (dlc_url.len() + 1) as u32;
    let string_size = dlc_url.len() as u32;
    for (offset, instr) in rule.patches {
        if offset + 4 > data.len() {
            return Err(format!("{} je kratší, než pravidla čekají", rule.name));
        }
        let word = encode_instr(*instr, buffer_size, string_size)?;
        data[*offset..*offset + 4].copy_from_slice(&word.to_le_bytes());
    }
    let _ = rule.arch;
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = sha2::Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_native_library(name: &str) -> bool {
    name.starts_with("lib/")
        && (name.ends_with("/libscorpio.so") || name.ends_with("/libscorpio-neon.so"))
}

fn is_signature_file(name: &str) -> bool {
    if !name.starts_with("META-INF/") {
        return false;
    }
    let upper = name.to_ascii_uppercase();
    upper == "META-INF/MANIFEST.MF"
        || upper.ends_with(".SF")
        || upper.ends_with(".RSA")
        || upper.ends_with(".DSA")
        || upper.ends_with(".EC")
}

/// Textové soubory smí změnit délku; binární (dex, .so, binární XML)
/// jen náhradu stejné délky, jinak by se rozbily offsety uvnitř.
fn is_text_entry(name: &str, data: &[u8]) -> bool {
    let lower = name.to_ascii_lowercase();
    let text_ext = [
        ".json",
        ".txt",
        ".properties",
        ".js",
        ".html",
        ".htm",
        ".css",
        ".ini",
        ".cfg",
        ".xml",
        ".plist",
        ".yaml",
        ".yml",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext));
    if !text_ext {
        return false;
    }
    // Binární Android XML začíná magickým číslem 03 00 08 00.
    if data.starts_with(&[0x03, 0x00, 0x08, 0x00]) {
        return false;
    }
    std::str::from_utf8(data).is_ok()
}

/// Náhrada stejné délky pro binární soubory: kratší URL se doplní
/// lomítky na konci cesty. Delší URL v binárním souboru nejde.
fn same_length_replacement(original: &str, new_url: &str) -> Result<Vec<u8>, String> {
    if new_url.len() > original.len() {
        return Err(format!(
            "nová adresa {new_url} ({} bajtů) je delší než původní {original} ({} bajtů); \
             v binárních souborech APK ji nelze bezpečně přepsat, použij kratší adresu",
            new_url.len(),
            original.len()
        ));
    }
    let mut out = new_url.as_bytes().to_vec();
    out.resize(original.len(), b'/');
    Ok(out)
}

fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Náhrada stejného počtu znaků v UTF-16LE pro binární Android XML.
/// String pool ukládá délku řetězce zvlášť, takže délka v znacích se
/// nesmí změnit; kratší URL se doplní lomítky jako u UTF-8 binární
/// náhrady. Delší URL se odmítne.
fn same_length_replacement_utf16(original: &str, new_url: &str) -> Result<Vec<u8>, String> {
    if new_url.chars().count() > original.chars().count() {
        return Err(format!(
            "nová adresa {new_url} ({} znaků) je delší než původní {original} ({} znaků); \
             v binárním AndroidManifest.xml ji nelze bezpečně přepsat, použij kratší adresu",
            new_url.chars().count(),
            original.chars().count()
        ));
    }
    let mut padded = new_url.to_owned();
    while padded.chars().count() < original.chars().count() {
        padded.push('/');
    }
    Ok(utf16le(&padded))
}

fn read_u16(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|bytes| u16::from_le_bytes(bytes.try_into().unwrap()))
}

fn read_u32(data: &[u8], offset: usize) -> Option<u32> {
    data.get(offset..offset + 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
}

/// Přepíše známé adresy v string poolu binárního Android XML na
/// přesný tvar nové adresy, bez paddingu lomítky. Řetězce v poolu
/// mají vlastní délkový prefix a offsety se nemění: kratší adresa
/// se zapíše na stejné místo, ukončí nulou a zbytek původního
/// řetězce se vynuluje. Padding lomítky (`http://host//////`)
/// klientova parsování adres nemusí přežít, přesný tvar ano.
/// Vrací None, když soubor není binární XML s UTF-16 string
/// poolem; volající pak použije obecnou náhradu.
fn patch_binary_xml_strings(
    data: &mut [u8],
    replacements: &[(&str, &str)],
) -> Option<Result<usize, String>> {
    if !data.starts_with(&[0x03, 0x00, 0x08, 0x00]) {
        return None;
    }
    let mut chunk = 8usize;
    while chunk + 8 <= data.len() {
        let chunk_type = read_u16(data, chunk)?;
        let header_size = read_u16(data, chunk + 2)? as usize;
        let chunk_size = read_u32(data, chunk + 4)? as usize;
        if chunk_size < 8 || chunk + chunk_size > data.len() {
            return None;
        }
        if chunk_type == 0x0001 {
            // ResStringPool_header: stringCount, styleCount, flags,
            // stringsStart, stylesStart za hlavičkou chun-ku.
            if header_size < 28 {
                return None;
            }
            let string_count = read_u32(data, chunk + 8)? as usize;
            let flags = read_u32(data, chunk + 16)?;
            let strings_start = read_u32(data, chunk + 20)? as usize;
            if flags & 0x100 != 0 {
                // UTF-8 string pool necháváme obecné náhradě.
                return None;
            }
            let mut changed = 0usize;
            for index in 0..string_count {
                let relative = read_u32(data, chunk + header_size + index * 4)? as usize;
                let start = chunk + strings_start + relative;
                let first = read_u16(data, start)?;
                let (length, prefix) = if first & 0x8000 != 0 {
                    let second = read_u16(data, start + 2)?;
                    ((((first & 0x7fff) as usize) << 16) | second as usize, 4)
                } else {
                    (first as usize, 2)
                };
                let text_start = start + prefix;
                let text_end = text_start + length * 2;
                if text_end + 2 > chunk + chunk_size {
                    return None;
                }
                let units: Vec<u16> = data[text_start..text_end]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|bytes| u16::from_le_bytes(*bytes))
                    .collect();
                let Ok(text) = String::from_utf16(&units) else {
                    continue;
                };
                let Some((_, new_url)) = replacements
                    .iter()
                    .find(|(original, _)| *original == text.as_str())
                else {
                    continue;
                };
                if new_url.chars().count() > length {
                    return Some(Err(format!(
                        "nová adresa {new_url} je delší než původní {text}; \
                         v binárním AndroidManifest.xml ji nelze bezpečně \
                         přepsat, použij kratší adresu"
                    )));
                }
                let encoded = utf16le(new_url);
                data[start..start + 2]
                    .copy_from_slice(&(new_url.chars().count() as u16).to_le_bytes());
                if prefix == 4 {
                    data[start + 2..start + 4].copy_from_slice(&[0, 0]);
                }
                data[text_start..text_start + encoded.len()].copy_from_slice(&encoded);
                for byte in &mut data[text_start + encoded.len()..text_end + 2] {
                    *byte = 0;
                }
                changed += 1;
            }
            return Some(Ok(changed));
        }
        chunk += chunk_size;
    }
    None
}

/// Doplní URL na přesnou délku původního dex řetězce nulami
/// před portem (`http://host:00000080`), což URL parsery čtou
/// jako stejný port. Dex string_data nesmí mít nulový slack:
/// ART verifier prochází položky souvisle a zkrácený řetězec
/// s vynulovaným zbytkem odmítne („String longer than indicated
/// size 0“). Když port doplnit nejde, doplní lomítka na konec.
fn pad_dex_url(new_url: &str, target_len: usize) -> String {
    if new_url.len() >= target_len {
        return new_url.to_owned();
    }
    let filler = target_len - new_url.len();
    if let Some(scheme_end) = new_url.find("://") {
        let authority_start = scheme_end + 3;
        let authority_end = new_url[authority_start..]
            .find('/')
            .map(|pos| authority_start + pos)
            .unwrap_or(new_url.len());
        let authority = &new_url[authority_start..authority_end];
        // Port je za posledním dvojtečkou mimo IPv6 závorky.
        let port_colon = if authority.starts_with('[') {
            authority.find("]:").map(|pos| authority_start + pos + 1)
        } else {
            authority.rfind(':').map(|pos| authority_start + pos)
        };
        if let Some(colon) = port_colon {
            let mut out = String::with_capacity(target_len);
            out.push_str(&new_url[..=colon]);
            out.extend(std::iter::repeat_n('0', filler));
            out.push_str(&new_url[colon + 1..]);
            return out;
        }
        let default_port = if new_url.starts_with("https://") {
            "443"
        } else {
            "80"
        };
        if filler > default_port.len() {
            let mut out = String::with_capacity(target_len);
            out.push_str(&new_url[..authority_end]);
            out.push(':');
            out.extend(std::iter::repeat_n('0', filler - 1 - default_port.len()));
            out.push_str(default_port);
            out.push_str(&new_url[authority_end..]);
            return out;
        }
    }
    let mut out = new_url.to_owned();
    out.extend(std::iter::repeat_n('/', filler));
    out
}

/// Dekóduje MUTF-8 string_data na UTF-16 jednotky pro porovnání
/// pořadí string_ids. Neplatné sekvence vrací None.
fn mutf8_units(data: &[u8]) -> Option<Vec<u16>> {
    let mut units = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        if byte < 0x80 {
            units.push(u16::from(byte));
            i += 1;
        } else if byte & 0xe0 == 0xc0 {
            let second = *data.get(i + 1)?;
            if second & 0xc0 != 0x80 {
                return None;
            }
            units.push((u16::from(byte & 0x1f) << 6) | u16::from(second & 0x3f));
            i += 2;
        } else if byte & 0xf0 == 0xe0 {
            let second = *data.get(i + 1)?;
            let third = *data.get(i + 2)?;
            if second & 0xc0 != 0x80 || third & 0xc0 != 0x80 {
                return None;
            }
            units.push(
                (u16::from(byte & 0x0f) << 12)
                    | (u16::from(second & 0x3f) << 6)
                    | u16::from(third & 0x3f),
            );
            i += 3;
        } else {
            return None;
        }
    }
    Some(units)
}

/// Přečte jeden dex řetězec podle indexu: (offset dat, UTF-16
/// délka z prefixu, bajty textu bez terminátoru).
fn dex_string(data: &[u8], string_ids_off: usize, index: usize) -> Option<(usize, usize, &[u8])> {
    let offset = read_u32(data, string_ids_off + index * 4)? as usize;
    let mut pos = offset;
    let mut utf16_len = 0usize;
    let mut shift = 0;
    loop {
        let byte = *data.get(pos)?;
        pos += 1;
        utf16_len |= ((byte & 0x7f) as usize) << shift;
        if byte & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
    let end = data[pos..].iter().position(|byte| *byte == 0)?;
    Some((pos, utf16_len, &data[pos..pos + end]))
}

/// Přepíše známé adresy v string datech dex souboru při zachování
/// přesné délky řetězce (viz pad_dex_url). String_ids musí zůstat
/// seřazené podle obsahu, jinak ART dex odmítne („Out-of-order
/// string_ids“) a klient padá před kontaktem se serverem; když
/// nová adresa pořadí rozbije, patch se odmítne a je potřeba
/// dex přestavět apktool/smali metodou, která řetězce přeřadí
/// a přepíše odkazy. Vrací None, když soubor není platný dex;
/// volající pak použije obecnou náhradu.
fn patch_dex_strings(
    data: &mut [u8],
    replacements: &[(&str, &str)],
) -> Option<Result<usize, String>> {
    if data.len() < 112 || !data.starts_with(b"dex\n") {
        return None;
    }
    let string_ids_size = read_u32(data, 56)? as usize;
    let string_ids_off = read_u32(data, 60)? as usize;
    if string_ids_off + string_ids_size * 4 > data.len() {
        return None;
    }
    let mut changed = 0usize;
    for index in 0..string_ids_size {
        let (text_start, utf16_len, raw) = dex_string(data, string_ids_off, index)?;
        let text_end = text_start + raw.len();
        let Ok(text) = std::str::from_utf8(raw) else {
            continue;
        };
        let Some((_, new_url)) = replacements.iter().find(|(original, _)| *original == text) else {
            continue;
        };
        if new_url.len() > raw.len() || new_url.chars().count() > utf16_len {
            return Some(Err(format!(
                "nová adresa {new_url} je delší než původní {text}; \
                 v dex souboru ji nelze bezpečně přepsat, použij kratší adresu"
            )));
        }
        let padded = pad_dex_url(new_url, raw.len());
        let padded_units: Vec<u16> = padded.encode_utf16().collect();
        // Pořadí string_ids podle obsahu musí zůstat zachované.
        for neighbor in [
            index.checked_sub(1),
            Some(index + 1).filter(|n| *n < string_ids_size),
        ] {
            let Some(neighbor) = neighbor else { continue };
            let (_, _, neighbor_raw) = dex_string(data, string_ids_off, neighbor)?;
            let Some(neighbor_units) = mutf8_units(neighbor_raw) else {
                continue;
            };
            let out_of_order = if neighbor < index {
                neighbor_units > padded_units
            } else {
                padded_units > neighbor_units
            };
            if out_of_order {
                return Some(Err(format!(
                    "nová adresa {new_url} by v dex souboru rozbila pořadí \
                     string_ids (původní {text}); ART takový dex odmítne a \
                     klient padá při startu. Dex je potřeba přestavět \
                     apktool/smali metodou, která řetězce přeřadí"
                )));
            }
        }
        data[text_start..text_end].copy_from_slice(padded.as_bytes());
        changed += 1;
    }
    Some(Ok(changed))
}

fn replace_all(data: &mut Vec<u8>, from: &[u8], to: &[u8]) -> usize {
    if from.is_empty() || data.len() < from.len() {
        return 0;
    }
    let mut count = 0;
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
            count += 1;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    if count > 0 {
        *data = out;
    }
    count
}

fn count_occurrences(data: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || data.len() < needle.len() {
        return 0;
    }
    data.windows(needle.len()).filter(|w| *w == needle).count()
}

/// Po úpravě .dex přepočítá SHA-1 podpis a Adler-32 kontrolní součet
/// v hlavičce, jinak Android dex odmítne.
fn fix_dex_header(data: &mut [u8]) -> bool {
    if data.len() < 36 || !data.starts_with(b"dex\n") {
        return false;
    }
    let signature = sha1::Sha1::digest(&data[32..]);
    data[12..32].copy_from_slice(&signature);
    let checksum = adler32(&data[12..]);
    data[8..12].copy_from_slice(&checksum.to_le_bytes());
    true
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

struct Entry {
    name: String,
    data: Vec<u8>,
    stored: bool,
    unix_mode: Option<u32>,
}

fn read_apk(path: &Path, limits: &PatchLimits) -> Result<Vec<Entry>, String> {
    let file = File::open(path).map_err(|err| {
        format!(
            "nelze otevřít {}: {err} / cannot open input APK",
            path.display()
        )
    })?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("{} není platné APK/ZIP: {err}", path.display()))?;
    read_archive(&mut archive, limits)
}

/// Přečte položky archivu s limity a kontrolou názvů (path
/// traversal, duplicity, zip bomby podle deklarované velikosti
/// i skutečně přečtených bajtů).
fn read_archive<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    limits: &PatchLimits,
) -> Result<Vec<Entry>, String> {
    if archive.len() > limits.max_entries {
        return Err(format!(
            "APK má {} položek, limit je {} / too many entries",
            archive.len(),
            limits.max_entries
        ));
    }
    let mut entries = Vec::new();
    let mut names: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| format!("nelze přečíst položku APK: {err}"))?;
        let name = entry.name().map_err(|err| err.to_string())?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        validate_entry_name(&name)?;
        if !names.insert(name.clone()) {
            return Err(format!("APK obsahuje duplicitní položku {name}"));
        }
        let size = entry.size();
        if size > limits.max_entry_uncompressed {
            return Err(format!(
                "položka {name} má po rozbalení {size} bajtů, limit je {}",
                limits.max_entry_uncompressed
            ));
        }
        total = total.saturating_add(size);
        if total > limits.max_total_uncompressed {
            return Err(format!(
                "APK má po rozbalení přes {} bajtů, limit je {} (zip bomba?)",
                total, limits.max_total_uncompressed
            ));
        }
        // Zip bomba: obrovský kompresní poměr u velké položky.
        let compressed = entry.compressed_size();
        if size > 16 * 1024 * 1024 && compressed > 0 && size / compressed > 100 {
            return Err(format!(
                "položka {name} má podezřelý kompresní poměr (zip bomba?)"
            ));
        }
        let mut data = Vec::new();
        // Čteme nejvýš o bajt víc, než deklaruje hlavička/limit,
        // aby lživá hlavička nenafoukla paměť.
        let cap = size.min(limits.max_entry_uncompressed) + 1;
        entry
            .by_ref()
            .take(cap)
            .read_to_end(&mut data)
            .map_err(|err| format!("nelze přečíst {name}: {err}"))?;
        if data.len() as u64 > size {
            return Err(format!(
                "položka {name} je větší, než deklaruje hlavička APK"
            ));
        }
        entries.push(Entry {
            stored: entry.compression() == zip::CompressionMethod::Stored,
            unix_mode: entry.unix_mode(),
            name,
            data,
        });
    }
    if entries.is_empty() {
        return Err("APK neobsahuje žádné soubory / APK contains no files".to_owned());
    }
    Ok(entries)
}

/// Název položky nesmí utéct z archivu (absolutní cesta, `..`,
/// zpětná lomítka, prázdné komponenty).
fn validate_entry_name(name: &str) -> Result<(), String> {
    let bad = name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..");
    if bad {
        return Err(format!("podezřelý název položky v APK: {name:?}"));
    }
    Ok(())
}

fn patch_entries(request: &PatchRequest, entries: &mut [Entry]) -> Result<Report, String> {
    let mut report = Report {
        entries_total: entries.len(),
        ..Report::default()
    };
    let replacements: [(&str, &str); 4] = [
        (GAME_SERVER_URL, request.server.as_str()),
        (DIRECTOR_URL, request.server.as_str()),
        (DLC_URL, request.dlc.as_str()),
        (DLC_HTTP_URL, request.dlc.as_str()),
    ];

    for entry in entries.iter_mut() {
        if is_signature_file(&entry.name) {
            report.signatures_removed += 1;
            continue;
        }
        if is_native_library(&entry.name) {
            let hash = sha256_hex(&entry.data);
            match NATIVE_RULES.iter().find(|rule| rule.sha256 == hash) {
                Some(rule) => {
                    patch_native_library(&mut entry.data, rule, &request.dlc)?;
                    report.native_patched.push(entry.name.clone());
                    report.entries_changed.push((entry.name.clone(), 1));
                }
                None => {
                    report.native_unknown.push(entry.name.clone());
                    if !request.allow_unknown_native {
                        return Err(format!(
                            "neznámá verze {} (SHA-256 {hash}); DLC adresu v nativním kódu \
                             nelze bezpečně přepsat. Použij podporovanou verzi klienta, nebo \
                             --allow-unknown-native, pokud víš, co děláš",
                            entry.name
                        ));
                    }
                    report.warnings.push(format!(
                        "{} má neznámý otisk, nativní DLC adresa zůstává původní",
                        entry.name
                    ));
                }
            }
            continue;
        }

        let text = is_text_entry(&entry.name, &entry.data);
        let mut changed = 0usize;
        // Manifest a dex mají řetězce s délkovými prefixy: adresy
        // přepíšeme na přesný tvar bez paddingu lomítky.
        let exact = if entry.name == "AndroidManifest.xml" {
            patch_binary_xml_strings(&mut entry.data, &replacements)
        } else if entry.name.ends_with(".dex") {
            patch_dex_strings(&mut entry.data, &replacements)
        } else {
            None
        };
        if let Some(result) = exact {
            changed = result.map_err(|err| format!("{}: {err}", entry.name))?;
        }
        let exact_handled = changed > 0;
        for (original, new_url) in &replacements {
            if exact_handled {
                break;
            }
            if count_occurrences(&entry.data, original.as_bytes()) > 0 {
                let replacement: Vec<u8> = if text {
                    new_url.as_bytes().to_vec()
                } else {
                    same_length_replacement(original, new_url)
                        .map_err(|err| format!("{}: {err}", entry.name))?
                };
                changed += replace_all(&mut entry.data, original.as_bytes(), &replacement);
            }
            // Binární AndroidManifest.xml drží adresy v UTF-16LE.
            if !text {
                let original16 = utf16le(original);
                if count_occurrences(&entry.data, &original16) > 0 {
                    let replacement16 = same_length_replacement_utf16(original, new_url)
                        .map_err(|err| format!("{}: {err}", entry.name))?;
                    changed += replace_all(&mut entry.data, &original16, &replacement16);
                }
            }
        }
        if changed > 0 {
            if entry.name.ends_with(".dex") && fix_dex_header(&mut entry.data) {
                report.dex_fixed += 1;
            }
            report.replacements += changed;
            report.entries_changed.push((entry.name.clone(), changed));
        }
    }

    if report.replacements == 0 && report.native_patched.is_empty() {
        report.warnings.push(
            "v APK se nenašla žádná známá adresa; možná je klient už patchnutý \
             nebo jde o jinou verzi"
                .to_owned(),
        );
    }
    Ok(report)
}

fn write_apk(path: &Path, entries: &[Entry]) -> Result<(), String> {
    let bytes = write_apk_bytes(entries)?;
    std::fs::write(path, bytes).map_err(|err| format!("nelze vytvořit {}: {err}", path.display()))
}

fn write_apk_bytes(entries: &[Entry]) -> Result<Vec<u8>, String> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for entry in entries {
        if is_signature_file(&entry.name) {
            continue;
        }
        // Nekomprimované položky (nativní knihovny, resources) necháváme
        // nekomprimované, jak je Android čeká; zip crate je zarovná.
        let method = if entry.stored {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        let mut options = zip::write::SimpleFileOptions::default().compression_method(method);
        if let Some(mode) = entry.unix_mode {
            options = options.unix_permissions(mode);
        }
        writer
            .start_file(&entry.name, options)
            .map_err(|err| format!("nelze zapsat {}: {err}", entry.name))?;
        writer
            .write_all(&entry.data)
            .map_err(|err| format!("nelze zapsat {}: {err}", entry.name))?;
    }
    let cursor = writer
        .finish()
        .map_err(|err| format!("nelze dokončit APK: {err}"))?;
    Ok(cursor.into_inner())
}

/// Najde externí nástroj (apksigner/zipalign) podle explicitní
/// cesty, jinak v PATH. Nic nestahuje.
pub fn find_tool(name: &str, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        let exe = dir.join(format!("{name}.exe"));
        if exe.is_file() {
            return Some(exe);
        }
        let bat = dir.join(format!("{name}.bat"));
        if bat.is_file() {
            return Some(bat);
        }
    }
    None
}

/// Volitelný podpis externími nástroji z Android SDK build-tools.
/// Nic se nestahuje; když nástroje chybí, skončíme s návodem a
/// nepodepsaný soubor zůstane na disku. Heslo ke keystore se
/// předává jen přes prostředí child procesu a nikam se neloguje;
/// `None` znamená vzít ho z proměnné `PROJECT_EDEN_KS_PASS`.
pub fn sign_apk_file(
    apk: &Path,
    keystore: &Path,
    key_alias: Option<&str>,
    apksigner: Option<&Path>,
    zipalign: Option<&Path>,
    keystore_password: Option<&str>,
) -> Result<(), String> {
    if !keystore.is_file() {
        return Err(format!(
            "keystore {} neexistuje / keystore does not exist",
            keystore.display()
        ));
    }
    let aligned = apk.with_extension("aligned.apk");
    if let Some(zipalign) = find_tool("zipalign", zipalign) {
        let status = std::process::Command::new(&zipalign)
            .args(["-f", "-p", "4"])
            .arg(apk)
            .arg(&aligned)
            .status()
            .map_err(|err| format!("zipalign se nepodařilo spustit: {err}"))?;
        if !status.success() {
            return Err("zipalign selhal / zipalign failed".to_owned());
        }
        std::fs::rename(&aligned, apk)
            .map_err(|err| format!("nelze nahradit APK zarovnanou verzí: {err}"))?;
    }
    let apksigner = find_tool("apksigner", apksigner).ok_or(
        "apksigner nenalezen v PATH; nainstaluj Android SDK build-tools, nebo \
         předej --apksigner <cesta>. Nepodepsané APK zůstává na disku",
    )?;
    let mut command = std::process::Command::new(&apksigner);
    command
        .arg("sign")
        .arg("--ks")
        .arg(keystore)
        .args(["--ks-pass", "env:PROJECT_EDEN_KS_PASS"]);
    if let Some(password) = keystore_password {
        command.env("PROJECT_EDEN_KS_PASS", password);
    }
    if let Some(alias) = key_alias {
        command.arg("--ks-key-alias").arg(alias);
    }
    let status = command
        .arg(apk)
        .status()
        .map_err(|err| format!("apksigner se nepodařilo spustit: {err}"))?;
    if !status.success() {
        return Err("apksigner selhal; zkontroluj keystore, alias a heslo ke keystore".to_owned());
    }
    Ok(())
}

/// Náhled (dry-run) nad bajty APK: vrátí report, nic nezapisuje.
pub fn inspect_apk_bytes(
    input: &[u8],
    request: &PatchRequest,
    limits: &PatchLimits,
) -> Result<Report, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(input))
        .map_err(|err| format!("neplatné APK/ZIP: {err}"))?;
    let mut entries = read_archive(&mut archive, limits)?;
    patch_entries(request, &mut entries)
}

/// Patch nad bajty APK: vrátí nové APK a report. Vstupní bajty
/// se nemění.
pub fn patch_apk_bytes(
    input: &[u8],
    request: &PatchRequest,
    limits: &PatchLimits,
) -> Result<(Vec<u8>, Report), String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(input))
        .map_err(|err| format!("neplatné APK/ZIP: {err}"))?;
    let mut entries = read_archive(&mut archive, limits)?;
    let report = patch_entries(request, &mut entries)?;
    let bytes = write_apk_bytes(&entries)?;
    Ok((bytes, report))
}

/// Náhled (dry-run) souboru APK.
pub fn inspect_apk_file(
    input: &Path,
    request: &PatchRequest,
    limits: &PatchLimits,
) -> Result<Report, String> {
    if !input.is_file() {
        return Err(format!(
            "vstupní APK {} neexistuje / input APK does not exist",
            input.display()
        ));
    }
    let mut entries = read_apk(input, limits)?;
    patch_entries(request, &mut entries)
}

/// Patch souboru APK do nového souboru. Vstup se nikdy
/// nepřepisuje; výstup = vstup je odmítnut.
pub fn patch_apk_file(
    input: &Path,
    output: &Path,
    request: &PatchRequest,
    limits: &PatchLimits,
) -> Result<Report, String> {
    if !input.is_file() {
        return Err(format!(
            "vstupní APK {} neexistuje / input APK does not exist",
            input.display()
        ));
    }
    if output
        .canonicalize()
        .ok()
        .zip(input.canonicalize().ok())
        .is_some_and(|(out, input)| out == input)
    {
        return Err(
            "výstup nesmí být stejný soubor jako vstup; vstupní APK se nikdy nepřepisuje"
                .to_owned(),
        );
    }
    let mut entries = read_apk(input, limits)?;
    let report = patch_entries(request, &mut entries)?;
    write_apk(output, &entries)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> PatchRequest {
        PatchRequest {
            server: "http://192.168.1.42:4242".to_owned(),
            dlc: "http://192.168.1.42:4242/dlc/".to_owned(),
            allow_unknown_native: false,
        }
    }

    fn entry(name: &str, data: Vec<u8>) -> Entry {
        Entry {
            name: name.to_owned(),
            data,
            stored: false,
            unix_mode: None,
        }
    }

    #[test]
    fn validate_url_rejects_nonsense() {
        assert!(validate_url("http://192.168.1.42:4242", "--server").is_ok());
        assert!(validate_url("https://example.com", "--server").is_ok());
        assert!(validate_url("192.168.1.42:4242", "--server").is_err());
        assert!(validate_url("ftp://example.com", "--server").is_err());
        assert!(validate_url("http://", "--server").is_err());
        assert!(validate_url("http://host:99999", "--server").is_err());
        assert!(validate_url("http://host:abc", "--server").is_err());
        assert!(validate_url("http://user@host", "--server").is_err());
        assert!(validate_url("http://ho st", "--server").is_err());
        assert!(validate_url("http://host/?x=1", "--server").is_err());
    }

    #[test]
    fn normalize_urls_defaults_dlc_from_server() {
        let (server, dlc) = normalize_urls("http://192.168.1.42:4242/", None).unwrap();
        assert_eq!(server, "http://192.168.1.42:4242");
        assert_eq!(dlc, "http://192.168.1.42:4242/dlc/");
        let (_, dlc) = normalize_urls("http://h:4242", Some("http://h:4242/custom")).unwrap();
        assert_eq!(dlc, "http://h:4242/custom/");
        assert!(normalize_urls("not-a-url", None).is_err());
    }

    #[test]
    fn text_entry_replacement_changes_length() {
        let mut entries = vec![entry(
            "assets/config.json",
            format!("{{\"server\":\"{GAME_SERVER_URL}\",\"dlc\":\"{DLC_URL}\"}}").into_bytes(),
        )];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.replacements, 2);
        let text = String::from_utf8(entries[0].data.clone()).unwrap();
        assert!(text.contains("http://192.168.1.42:4242"));
        assert!(text.contains("http://192.168.1.42:4242/dlc/"));
        assert!(!text.contains("eamobile.com"));
    }

    #[test]
    fn binary_entry_replacement_keeps_length() {
        let mut data = b"\x00\x01".to_vec();
        data.extend_from_slice(GAME_SERVER_URL.as_bytes());
        data.extend_from_slice(b"\x00\x02");
        let original_len = data.len();
        let mut entries = vec![entry("classes.dex", data)];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.replacements, 1);
        assert_eq!(entries[0].data.len(), original_len);
        assert!(count_occurrences(&entries[0].data, b"http://192.168.1.42:4242") == 1);
        assert_eq!(count_occurrences(&entries[0].data, b"simpsons-ea.com"), 0);
    }

    #[test]
    fn binary_entry_rejects_too_long_url() {
        let mut opts = options();
        opts.server = "http://a-very-long-hostname.example.com:4242".to_owned();
        let mut entries = vec![entry(
            "classes.dex",
            format!("x{GAME_SERVER_URL}y").into_bytes(),
        )];
        assert!(patch_entries(&opts, &mut entries).is_err());
    }

    #[test]
    fn dex_header_is_fixed_after_patch() {
        let mut data = vec![0u8; 200];
        data[..4].copy_from_slice(b"dex\n");
        data[4..8].copy_from_slice(b"035\0");
        let url_at = 100;
        data[url_at..url_at + GAME_SERVER_URL.len()].copy_from_slice(GAME_SERVER_URL.as_bytes());
        let mut entries = vec![entry("classes.dex", data)];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.dex_fixed, 1);
        let dex = &entries[0].data;
        let expected_sig = sha1::Sha1::digest(&dex[32..]);
        assert_eq!(&dex[12..32], expected_sig.as_slice());
        let checksum = u32::from_le_bytes(dex[8..12].try_into().unwrap());
        assert_eq!(checksum, adler32(&dex[12..]));
    }

    #[test]
    fn unknown_native_library_is_rejected() {
        let mut entries = vec![entry(
            "lib/arm64-v8a/libscorpio.so",
            b"fake library".to_vec(),
        )];
        assert!(patch_entries(&options(), &mut entries).is_err());

        let mut opts = options();
        opts.allow_unknown_native = true;
        let mut entries = vec![entry(
            "lib/arm64-v8a/libscorpio.so",
            b"fake library".to_vec(),
        )];
        let report = patch_entries(&opts, &mut entries).unwrap();
        assert_eq!(report.native_unknown.len(), 1);
        assert!(report.native_patched.is_empty());
    }

    fn plant_native(data: &mut [u8], rule: &NativeRule, original_url: &str) {
        data[rule.url_offset..rule.url_offset + original_url.len()]
            .copy_from_slice(original_url.as_bytes());
        for (offset, instr) in rule.patches {
            let word = encode_instr(
                *instr,
                (original_url.len() + 1) as u32,
                original_url.len() as u32,
            )
            .unwrap();
            data[*offset..*offset + 4].copy_from_slice(&word.to_le_bytes());
        }
    }

    #[test]
    fn native_rule_patches_url_and_lengths() {
        // Syntetická knihovna ve tvaru pravidla arm64: původní URL na
        // offsetu, délkové instrukce na svých offsetech.
        let rule = NATIVE_RULES[0];
        let mut data = vec![0u8; 0x012c_e000];
        plant_native(&mut data, &rule, DLC_URL);
        patch_native_library(&mut data, &rule, "http://192.168.1.42:4242/dlc/").unwrap();
        let url = &data[rule.url_offset..rule.url_offset + 29];
        assert_eq!(url, b"http://192.168.1.42:4242/dlc/");
        assert_eq!(data[rule.url_offset + 29], 0);
        // mov w0, #30 (buffer = délka + 1)
        let word = u32::from_le_bytes(data[0x012c_d644..0x012c_d648].try_into().unwrap());
        assert_eq!(word, 0x5280_0000 | (30 << 5));
        // add x9, x0, #29 (string)
        let word = u32::from_le_bytes(data[0x012c_d6b4..0x012c_d6b8].try_into().unwrap());
        assert_eq!(word, 0x9100_0000 | (29 << 10) | 9);
    }

    #[test]
    fn native_rule_accepts_http_dlc_url() {
        // Reálný klient 4.69.5: nativní DLC adresa je přes HTTP a
        // armeabi-v7a/libscorpio.so ji má na offsetu 0x2f0c08.
        let rule = NATIVE_RULES
            .iter()
            .find(|rule| rule.name == "lib/armeabi-v7a/libscorpio.so")
            .unwrap();
        assert_eq!(rule.url_offset, 0x002f_0c08);
        // Délkové instrukce jsou o 0x10000 níž, než uvádějí veřejná
        // pravidla; na jejich offsetech jsou přesuny registrů.
        assert_eq!(rule.patches[0].0, 0x011b_1398);
        let mut data = vec![0u8; 0x011c_2000];
        plant_native(&mut data, rule, DLC_HTTP_URL);
        patch_native_library(&mut data, rule, "http://192.168.1.42:4242/dlc/").unwrap();
        assert_eq!(
            &data[rule.url_offset..rule.url_offset + 29],
            b"http://192.168.1.42:4242/dlc/"
        );
    }

    #[test]
    fn utf16_manifest_replacement_keeps_length() {
        let mut data = vec![0x03, 0x00, 0x08, 0x00];
        data.extend_from_slice(&utf16le(GAME_SERVER_URL));
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&utf16le(DLC_URL));
        let original_len = data.len();
        let mut entries = vec![entry("AndroidManifest.xml", data)];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.replacements, 2);
        assert_eq!(entries[0].data.len(), original_len);
        assert_eq!(
            count_occurrences(&entries[0].data, &utf16le(GAME_SERVER_URL)),
            0
        );
        assert_eq!(count_occurrences(&entries[0].data, &utf16le(DLC_URL)), 0);
        assert_eq!(
            count_occurrences(&entries[0].data, &utf16le("http://192.168.1.42:4242")),
            2
        );
    }

    #[test]
    fn binary_xml_strings_are_exact_without_slash_padding() {
        // Minimální binární XML: hlavička souboru + UTF-16 string
        // pool se dvěma adresami.
        let strings = [DLC_URL, GAME_SERVER_URL];
        let header_size = 28usize;
        let offsets_at = 8 + header_size;
        let strings_start = header_size + strings.len() * 4;
        let mut pool = Vec::new();
        pool.extend_from_slice(&1u16.to_le_bytes());
        pool.extend_from_slice(&(header_size as u16).to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes()); // velikost doplníme
        pool.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes()); // styleCount
        pool.extend_from_slice(&0u32.to_le_bytes()); // flags UTF-16
        pool.extend_from_slice(&(strings_start as u32).to_le_bytes());
        pool.extend_from_slice(&0u32.to_le_bytes()); // stylesStart
        let mut body = Vec::new();
        for text in strings {
            pool.extend_from_slice(&(body.len() as u32).to_le_bytes());
            body.extend_from_slice(&(text.chars().count() as u16).to_le_bytes());
            body.extend_from_slice(&utf16le(text));
            body.extend_from_slice(&[0, 0]);
        }
        pool.extend_from_slice(&body);
        let pool_size = pool.len() as u32;
        pool[4..8].copy_from_slice(&pool_size.to_le_bytes());
        let mut data = Vec::new();
        data.extend_from_slice(&[0x03, 0x00, 0x08, 0x00]);
        data.extend_from_slice(&((8 + pool.len()) as u32).to_le_bytes());
        data.extend_from_slice(&pool);
        let _ = offsets_at;

        let mut entries = vec![entry("AndroidManifest.xml", data)];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.replacements, 2);
        let patched = &entries[0].data;
        // Přesné adresy s délkou v prefixu, žádné lomítkové paddingy.
        assert_eq!(
            count_occurrences(patched, &utf16le("http://192.168.1.42:4242/dlc/")),
            1
        );
        assert_eq!(
            count_occurrences(patched, &utf16le("http://192.168.1.42:4242////")),
            0
        );
        let dlc_at = patched
            .windows(2)
            .position(|w| w == [29, 0])
            .expect("délkový prefix nové DLC adresy");
        assert!(patched[dlc_at + 2..].starts_with(&utf16le("http://192.168.1.42:4242/dlc/")));
    }

    #[test]
    fn dex_strings_keep_length_with_port_zero_padding() {
        // Minimální dex: hlavička, jeden string_id a string data
        // s director adresou.
        let mut data = vec![0u8; 200];
        data[..4].copy_from_slice(b"dex\n");
        data[4..8].copy_from_slice(b"035\0");
        data[56..60].copy_from_slice(&1u32.to_le_bytes());
        data[60..64].copy_from_slice(&112u32.to_le_bytes());
        let string_at = 120usize;
        data[112..116].copy_from_slice(&(string_at as u32).to_le_bytes());
        data[string_at] = DIRECTOR_URL.len() as u8;
        data[string_at + 1..string_at + 1 + DIRECTOR_URL.len()]
            .copy_from_slice(DIRECTOR_URL.as_bytes());
        let mut entries = vec![entry("classes.dex", data)];
        let report = patch_entries(&options(), &mut entries).unwrap();
        assert_eq!(report.replacements, 1);
        assert_eq!(report.dex_fixed, 1);
        let dex = &entries[0].data;
        // Délka řetězce i prefix zůstávají původní (31), port je
        // doplněný nulami; žádný nulový slack ani lomítkový padding.
        assert_eq!(dex[string_at], 31);
        assert_eq!(
            &dex[string_at + 1..string_at + 32],
            b"http://192.168.1.42:00000004242"
        );
        assert_eq!(dex[string_at + 32], 0);
    }

    #[test]
    fn dex_string_order_violation_is_rejected() {
        // Reálný klient 4.69.5: director adresa sedí mezi
        // https://plus.google.com/ a https://www.example.com,
        // nová http adresa by pořadí string_ids rozbila a ART
        // dex odmítne. Patcher musí odmítnout, ne vyrobit
        // padající APK.
        let strings = [
            "https://plus.google.com/",
            DIRECTOR_URL,
            "https://www.example.com",
        ];
        let mut data = vec![0u8; 400];
        data[..4].copy_from_slice(b"dex\n");
        data[4..8].copy_from_slice(b"035\0");
        data[56..60].copy_from_slice(&(strings.len() as u32).to_le_bytes());
        data[60..64].copy_from_slice(&112u32.to_le_bytes());
        let mut at = 140usize;
        for (index, text) in strings.iter().enumerate() {
            data[112 + index * 4..116 + index * 4].copy_from_slice(&(at as u32).to_le_bytes());
            data[at] = text.len() as u8;
            data[at + 1..at + 1 + text.len()].copy_from_slice(text.as_bytes());
            at += 1 + text.len() + 1;
        }
        let mut entries = vec![entry("classes.dex", data)];
        let err = patch_entries(&options(), &mut entries).unwrap_err();
        assert!(err.contains("string_ids"), "{err}");
    }

    #[test]
    fn utf16_manifest_rejects_too_long_url() {
        let mut opts = options();
        opts.server = "http://a-very-long-hostname.example.com:4242".to_owned();
        let mut data = vec![0x03, 0x00, 0x08, 0x00];
        data.extend_from_slice(&utf16le(GAME_SERVER_URL));
        let mut entries = vec![entry("AndroidManifest.xml", data)];
        assert!(patch_entries(&opts, &mut entries).is_err());
    }

    #[test]
    fn native_rule_rejects_long_url_and_wrong_content() {
        let rule = NATIVE_RULES[0];
        let mut data = vec![0u8; 0x012c_e000];
        plant_native(&mut data, &rule, DLC_URL);
        let long = format!("http://{}/dlc/", "a".repeat(100));
        assert!(patch_native_library(&mut data.clone(), &rule, &long).is_err());
        let mut wrong = vec![0u8; 0x012c_e000];
        assert!(patch_native_library(&mut wrong, &rule, "http://h/dlc/").is_err());
        // Správná URL, ale cizí instrukce na délkových offsetech:
        // patch se musí odmítnout, ne poškodit kód.
        let mut wrong_instr = vec![0u8; 0x012c_e000];
        wrong_instr[rule.url_offset..rule.url_offset + DLC_URL.len()]
            .copy_from_slice(DLC_URL.as_bytes());
        assert!(patch_native_library(&mut wrong_instr, &rule, "http://h/dlc/").is_err());
    }

    #[test]
    fn arm32_instruction_encoding() {
        assert_eq!(
            encode_instr(Instr::Arm32MovR0Buffer, 30, 29).unwrap(),
            0xe3a0_001e
        );
        assert_eq!(
            encode_instr(Instr::Arm32AddR0Buffer, 30, 29).unwrap(),
            0xe285_001e
        );
        assert_eq!(
            encode_instr(Instr::Arm32MovR2String, 30, 29).unwrap(),
            0xe3a0_201d
        );
        assert_eq!(
            encode_instr(Instr::Arm64MovW0Buffer, 30, 29).unwrap(),
            0x5280_03c0
        );
    }

    #[test]
    fn signature_files_are_detected() {
        assert!(is_signature_file("META-INF/MANIFEST.MF"));
        assert!(is_signature_file("META-INF/CERT.SF"));
        assert!(is_signature_file("META-INF/CERT.RSA"));
        assert!(!is_signature_file("META-INF/services/com.example.Plugin"));
        assert!(!is_signature_file("assets/config.json"));
    }

    #[test]
    fn synthetic_apk_roundtrip_and_dry_run() {
        let dir = std::env::temp_dir().join(format!(
            "project-eden-apk-patcher-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("game.apk");
        let output = dir.join("game-patched.apk");
        let entries = vec![
            entry(
                "assets/config.json",
                format!("{{\"director\":\"{DIRECTOR_URL}\"}}").into_bytes(),
            ),
            entry("META-INF/CERT.SF", b"signature".to_vec()),
            entry("AndroidManifest.xml", vec![0x03, 0x00, 0x08, 0x00, 1, 2, 3]),
        ];
        {
            let file = File::create(&input).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            for e in &entries {
                writer
                    .start_file(&e.name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(&e.data).unwrap();
            }
            writer.finish().unwrap();
        }
        let input_before = std::fs::read(&input).unwrap();
        let limits = PatchLimits::default();

        // Dry-run nic nezapíše a vstup nemění.
        let report = inspect_apk_file(&input, &options(), &limits).unwrap();
        assert_eq!(report.replacements, 1);
        assert!(!output.exists());
        assert_eq!(std::fs::read(&input).unwrap(), input_before);

        // Ostrý běh vytvoří nový soubor bez podpisů a s novou adresou.
        let report = patch_apk_file(&input, &output, &options(), &limits).unwrap();
        assert_eq!(report.signatures_removed, 1);
        assert_eq!(std::fs::read(&input).unwrap(), input_before);
        let out_entries = read_apk(&output, &limits).unwrap();
        let map: std::collections::BTreeMap<&str, &[u8]> = out_entries
            .iter()
            .map(|e| (e.name.as_str(), e.data.as_slice()))
            .collect();
        assert!(!map.contains_key("META-INF/CERT.SF"));
        let config = String::from_utf8(map["assets/config.json"].to_vec()).unwrap();
        assert!(config.contains("http://192.168.1.42:4242"));
        assert!(!config.contains("eamobile.com"));

        // Výstup = vstup je odmítnut.
        assert!(patch_apk_file(&input, &input, &options(), &limits).is_err());

        // Bajty API: náhled i patch bez souborů.
        let report = inspect_apk_bytes(&input_before, &options(), &limits).unwrap();
        assert_eq!(report.replacements, 1);
        let (patched, _) = patch_apk_bytes(&input_before, &options(), &limits).unwrap();
        assert!(!patched.is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn zip_bomb_and_traversal_are_rejected() {
        // Path traversal v názvu položky.
        assert!(validate_entry_name("../evil.so").is_err());
        assert!(validate_entry_name("/abs/path").is_err());
        assert!(validate_entry_name("lib\\evil.so").is_err());
        assert!(validate_entry_name("lib/arm64-v8a/libscorpio.so").is_ok());

        // Zip bomba: velká položka s obrovským kompresním poměrem.
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("assets/big.bin", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&vec![0u8; 20 * 1024 * 1024]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(inspect_apk_bytes(&bytes, &options(), &PatchLimits::default()).is_err());

        // Limit celkové rozbalené velikosti.
        let limits = PatchLimits {
            max_total_uncompressed: 1024,
            ..PatchLimits::default()
        };
        assert!(inspect_apk_bytes(&bytes, &options(), &limits).is_err());
    }

    #[test]
    fn missing_input_is_an_error() {
        assert!(
            inspect_apk_file(
                Path::new("/nonexistent/game.apk"),
                &options(),
                &PatchLimits::default()
            )
            .is_err()
        );
    }
}
