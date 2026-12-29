//! Project Eden APK patcher.
//!
//! Přesměruje Tapped Out klienta (APK dodané uživatelem) na vlastní
//! Project Eden server a DLC. Patcher neobsahuje ani nestahuje herní
//! klient ani DLC a vstupní APK nikdy nepřepisuje.
//!
//! Nativní pravidla pro `libscorpio.so` (známé SHA-256 otisky,
//! offsety a délkové instrukce) vycházejí z veřejného projektu
//! d-fens/tstoapkpatcher (MIT, viz docs/apk-patcher.md); implementace
//! je vlastní, psaná pro tenhle nástroj.

#![forbid(unsafe_code)]

use sha1::Digest as _;
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Známé původní adresy v klientovi a jejich náhrady.
const GAME_SERVER_URL: &str = "https://prod.simpsons-ea.com";
const DIRECTOR_URL: &str = "https://syn-dir.sn.eamobile.com";
const DLC_URL: &str =
    "https://oct2018-4-35-0-uam5h44a.tstodlc.eamobile.com/netstorage/gameasset/direct/simpsons/";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    input: PathBuf,
    server: String,
    dlc: String,
    output: Option<PathBuf>,
    dry_run: bool,
    allow_unknown_native: bool,
    sign: bool,
    apksigner: Option<PathBuf>,
    zipalign: Option<PathBuf>,
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
}

#[derive(Debug, Default)]
struct Report {
    entries_total: usize,
    entries_changed: Vec<(String, usize)>,
    replacements: usize,
    native_patched: Vec<String>,
    native_unknown: Vec<String>,
    signatures_removed: usize,
    dex_fixed: usize,
    warnings: Vec<String>,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Chyba / Error: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", help_cs());
        print!("\n{}", help_en());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help-en") {
        print!("{}", help_en());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help-cs") {
        print!("{}", help_cs());
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("project-eden-apk-patcher {VERSION}");
        return Ok(());
    }
    let options = parse_args(&args)?;
    let report = patch_apk(&options)?;
    print_report(&options, &report);
    Ok(())
}

fn help_cs() -> String {
    format!(
        "project-eden-apk-patcher {VERSION} – přesměruje Tapped Out APK na Project Eden server\n\
         \n\
         Použití:\n\
         \x20 project-eden-apk-patcher <vstup.apk> --server <URL> [volby]\n\
         \n\
         Volby:\n\
         \x20 --server <URL>          adresa Project Eden serveru, např. http://192.168.1.42:4242\n\
         \x20 --dlc <URL>             adresa DLC (výchozí <server>/dlc/)\n\
         \x20 --output <soubor>       výstupní APK (výchozí <vstup>-patched.apk)\n\
         \x20 --dry-run, --check      jen zkontrolovat a vypsat report, nic nezapisovat\n\
         \x20 --allow-unknown-native  pokračovat i při neznámé verzi libscorpio.so\n\
         \x20                         (DLC adresa v nativním kódu se pak nepřepíše)\n\
         \x20 --sign                  po zabalení podepsat externím apksignerem\n\
         \x20 --apksigner <cesta>     cesta k apksigner (výchozí hledat v PATH)\n\
         \x20 --zipalign <cesta>      cesta k zipalign (výchozí hledat v PATH)\n\
         \x20 --keystore <soubor>     keystore pro podpis (heslo přes proměnnou\n\
         \x20                         PROJECT_EDEN_KS_PASS, nikdy jako argument)\n\
         \x20 --key-alias <alias>     alias klíče v keystore\n\
         \x20 --help, --help-cs, --help-en, --version\n\
         \n\
         Vstupní APK se nikdy nepřepisuje. Bez --sign je výstup nepodepsaný\n\
         a Android ho nenainstaluje, dokud ho nepodepíšeš (apksigner).\n"
    )
}

fn help_en() -> String {
    format!(
        "project-eden-apk-patcher {VERSION} – point a Tapped Out APK at a Project Eden server\n\
         \n\
         Usage:\n\
         \x20 project-eden-apk-patcher <input.apk> --server <URL> [options]\n\
         \n\
         Options:\n\
         \x20 --server <URL>          Project Eden server URL, e.g. http://192.168.1.42:4242\n\
         \x20 --dlc <URL>             DLC URL (default <server>/dlc/)\n\
         \x20 --output <file>         output APK (default <input>-patched.apk)\n\
         \x20 --dry-run, --check      only check and print the report, write nothing\n\
         \x20 --allow-unknown-native  continue with an unknown libscorpio.so version\n\
         \x20                         (the native DLC URL is then left unchanged)\n\
         \x20 --sign                  sign with an external apksigner after packing\n\
         \x20 --apksigner <path>      apksigner path (default: search PATH)\n\
         \x20 --zipalign <path>       zipalign path (default: search PATH)\n\
         \x20 --keystore <file>       signing keystore (password via the\n\
         \x20                         PROJECT_EDEN_KS_PASS environment variable)\n\
         \x20 --key-alias <alias>     key alias in the keystore\n\
         \x20 --help, --help-cs, --help-en, --version\n\
         \n\
         The input APK is never overwritten. Without --sign the output is\n\
         unsigned and Android will not install it until you sign it.\n"
    )
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut input: Option<PathBuf> = None;
    let mut server: Option<String> = None;
    let mut dlc: Option<String> = None;
    let mut output: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut allow_unknown_native = false;
    let mut sign = false;
    let mut apksigner: Option<PathBuf> = None;
    let mut zipalign: Option<PathBuf> = None;
    let mut keystore: Option<PathBuf> = None;
    let mut key_alias: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let mut take_value = |name: &str| -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| {
                format!("volba {name} potřebuje hodnotu / option {name} needs a value")
            })
        };
        match arg.as_str() {
            "--server" => server = Some(take_value("--server")?),
            "--dlc" => dlc = Some(take_value("--dlc")?),
            "--output" | "-o" => output = Some(PathBuf::from(take_value("--output")?)),
            "--dry-run" | "--check" => dry_run = true,
            "--allow-unknown-native" => allow_unknown_native = true,
            "--sign" => sign = true,
            "--apksigner" => apksigner = Some(PathBuf::from(take_value("--apksigner")?)),
            "--zipalign" => zipalign = Some(PathBuf::from(take_value("--zipalign")?)),
            "--keystore" => keystore = Some(PathBuf::from(take_value("--keystore")?)),
            "--key-alias" => key_alias = Some(take_value("--key-alias")?),
            other if other.starts_with('-') => {
                return Err(format!(
                    "neznámá volba {other} (viz --help) / unknown option {other} (see --help)"
                ));
            }
            other => {
                if input.is_some() {
                    return Err(format!(
                        "neočekávaný argument {other} / unexpected argument {other}"
                    ));
                }
                input = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }

    let input = input.ok_or("chybí vstupní APK (viz --help) / missing input APK (see --help)")?;
    let server =
        server.ok_or("chybí --server <URL> (viz --help) / missing --server <URL> (see --help)")?;
    let server = validate_url(&server, "--server")?;
    let server = server.trim_end_matches('/').to_owned();
    let dlc = match dlc {
        Some(url) => validate_url(&url, "--dlc")?,
        None => format!("{server}/dlc/"),
    };
    let dlc = if dlc.ends_with('/') {
        dlc
    } else {
        format!("{dlc}/")
    };
    if sign && keystore.is_none() {
        return Err(
            "--sign potřebuje --keystore <soubor> / --sign needs --keystore <file>".to_owned(),
        );
    }
    Ok(Options {
        input,
        server,
        dlc,
        output,
        dry_run,
        allow_unknown_native,
        sign,
        apksigner,
        zipalign,
        keystore,
        key_alias,
    })
}

/// Ověří URL: jen http/https, host povinný, bez uživatelského jména,
/// dotazu a fragmentu. Vrací URL beze změny.
fn validate_url(url: &str, option: &str) -> Result<String, String> {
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

fn default_output(input: &Path) -> PathBuf {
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
        url_offset: 0x0030_0c08,
        patches: &[
            (0x011c_1398, Instr::Arm32MovR0Buffer),
            (0x011c_13c8, Instr::Arm32AddR0Buffer),
            (0x011c_13e4, Instr::Arm32MovR2String),
            (0x011c_13f4, Instr::Arm32AddR0String),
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
    let original = &data[rule.url_offset..rule.url_offset + DLC_URL.len().min(16)];
    if !original.starts_with(b"https://") {
        return Err(format!(
            "na offsetu DLC URL v {} není původní adresa, patch odmítnut",
            rule.name
        ));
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

fn read_apk(path: &Path) -> Result<Vec<Entry>, String> {
    let file = File::open(path).map_err(|err| {
        format!(
            "nelze otevřít {}: {err} / cannot open input APK",
            path.display()
        )
    })?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|err| format!("{} není platné APK/ZIP: {err}", path.display()))?;
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|err| format!("nelze přečíst položku APK: {err}"))?;
        let name = entry.name().map_err(|err| err.to_string())?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry
            .read_to_end(&mut data)
            .map_err(|err| format!("nelze přečíst {name}: {err}"))?;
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

fn patch_entries(options: &Options, entries: &mut [Entry]) -> Result<Report, String> {
    let mut report = Report {
        entries_total: entries.len(),
        ..Report::default()
    };
    let replacements: [(&str, &str); 3] = [
        (GAME_SERVER_URL, &options.server),
        (DIRECTOR_URL, &options.server),
        (DLC_URL, &options.dlc),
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
                    patch_native_library(&mut entry.data, rule, &options.dlc)?;
                    report.native_patched.push(entry.name.clone());
                    report.entries_changed.push((entry.name.clone(), 1));
                }
                None => {
                    report.native_unknown.push(entry.name.clone());
                    if !options.allow_unknown_native {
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
        for (original, new_url) in &replacements {
            let found = count_occurrences(&entry.data, original.as_bytes());
            if found == 0 {
                continue;
            }
            let replacement: Vec<u8> = if text {
                new_url.as_bytes().to_vec()
            } else {
                same_length_replacement(original, new_url)
                    .map_err(|err| format!("{}: {err}", entry.name))?
            };
            changed += replace_all(&mut entry.data, original.as_bytes(), &replacement);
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
    let file =
        File::create(path).map_err(|err| format!("nelze vytvořit {}: {err}", path.display()))?;
    let mut writer = zip::ZipWriter::new(file);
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
    writer
        .finish()
        .map_err(|err| format!("nelze dokončit APK: {err}"))?;
    Ok(())
}

fn find_tool(explicit: &Option<PathBuf>, name: &str) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.clone());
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
/// nepodepsaný soubor zůstane na disku.
fn sign_apk(options: &Options, apk: &Path) -> Result<(), String> {
    let keystore = options.keystore.as_ref().expect("ověřeno v parse_args");
    if !keystore.is_file() {
        return Err(format!(
            "keystore {} neexistuje / keystore does not exist",
            keystore.display()
        ));
    }
    let aligned = apk.with_extension("aligned.apk");
    if let Some(zipalign) = find_tool(&options.zipalign, "zipalign") {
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
    let apksigner = find_tool(&options.apksigner, "apksigner").ok_or(
        "apksigner nenalezen v PATH; nainstaluj Android SDK build-tools, nebo \
         předej --apksigner <cesta>. Nepodepsané APK zůstává na disku",
    )?;
    let mut command = std::process::Command::new(&apksigner);
    command
        .arg("sign")
        .arg("--ks")
        .arg(keystore)
        .args(["--ks-pass", "env:PROJECT_EDEN_KS_PASS"]);
    if let Some(alias) = &options.key_alias {
        command.arg("--ks-key-alias").arg(alias);
    }
    let status = command
        .arg(apk)
        .status()
        .map_err(|err| format!("apksigner se nepodařilo spustit: {err}"))?;
    if !status.success() {
        return Err(
            "apksigner selhal; zkontroluj keystore, alias a proměnnou PROJECT_EDEN_KS_PASS"
                .to_owned(),
        );
    }
    Ok(())
}

fn patch_apk(options: &Options) -> Result<Report, String> {
    if !options.input.is_file() {
        return Err(format!(
            "vstupní APK {} neexistuje / input APK does not exist",
            options.input.display()
        ));
    }
    let output = options
        .output
        .clone()
        .unwrap_or_else(|| default_output(&options.input));
    if !options.dry_run
        && output
            .canonicalize()
            .ok()
            .zip(options.input.canonicalize().ok())
            .is_some_and(|(out, input)| out == input)
    {
        return Err(
            "výstup nesmí být stejný soubor jako vstup; vstupní APK se nikdy nepřepisuje"
                .to_owned(),
        );
    }

    let mut entries = read_apk(&options.input)?;
    let report = patch_entries(options, &mut entries)?;
    if options.dry_run {
        return Ok(report);
    }
    write_apk(&output, &entries)?;
    if options.sign {
        sign_apk(options, &output)?;
    }
    Ok(report)
}

fn print_report(options: &Options, report: &Report) {
    let output = options
        .output
        .clone()
        .unwrap_or_else(|| default_output(&options.input));
    println!("Vstup / Input:   {}", options.input.display());
    println!("Server:          {}", options.server);
    println!("DLC:             {}", options.dlc);
    println!(
        "Položek v APK / Entries: {}, změněno / changed: {}",
        report.entries_total,
        report.entries_changed.len()
    );
    for (name, count) in &report.entries_changed {
        println!("  - {name} ({count}×)");
    }
    println!("Náhrad adres / URL replacements: {}", report.replacements);
    if report.native_patched.is_empty() {
        println!("Nativní patch / Native patch: ne / no");
    } else {
        println!(
            "Nativní patch / Native patch: {}",
            report.native_patched.join(", ")
        );
    }
    if report.dex_fixed > 0 {
        println!(
            "Opravených dex hlaviček / Dex headers fixed: {}",
            report.dex_fixed
        );
    }
    if report.signatures_removed > 0 {
        println!(
            "Odstraněných podpisových souborů / Signature files removed: {}",
            report.signatures_removed
        );
    }
    for warning in &report.warnings {
        println!("Varování / Warning: {warning}");
    }
    if options.dry_run {
        println!("Dry-run: nic se nezapsalo / nothing was written.");
    } else if options.sign {
        println!("Výstup / Output: {} (podepsáno / signed)", output.display());
    } else {
        println!(
            "Výstup / Output: {} (NEPODEPSÁNO – před instalací podepiš apksignerem, \
             nebo použij --sign / UNSIGNED – sign before installing)",
            output.display()
        );
    }
}

// Pomocné typy pro testy a budoucí rozšíření.
#[allow(dead_code)]
fn entry_map(entries: &[Entry]) -> BTreeMap<&str, &[u8]> {
    entries
        .iter()
        .map(|e| (e.name.as_str(), e.data.as_slice()))
        .collect()
}

#[allow(dead_code)]
fn read_apk_bytes(bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec()))
        .map_err(|err| format!("neplatné APK/ZIP: {err}"))?;
    let mut entries = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|err| err.to_string())?;
        let mut data = Vec::new();
        entry
            .read_to_end(&mut data)
            .map_err(|err| err.to_string())?;
        entries.push(Entry {
            name: entry.name().map_err(|err| err.to_string())?.into_owned(),
            stored: entry.compression() == zip::CompressionMethod::Stored,
            unix_mode: entry.unix_mode(),
            data,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            input: PathBuf::from("input.apk"),
            server: "http://192.168.1.42:4242".to_owned(),
            dlc: "http://192.168.1.42:4242/dlc/".to_owned(),
            output: None,
            dry_run: false,
            allow_unknown_native: false,
            sign: false,
            apksigner: None,
            zipalign: None,
            keystore: None,
            key_alias: None,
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
    fn parse_args_defaults_dlc_from_server() {
        let opts = parse_args(&[
            "game.apk".to_owned(),
            "--server".to_owned(),
            "http://192.168.1.42:4242/".to_owned(),
        ])
        .unwrap();
        assert_eq!(opts.server, "http://192.168.1.42:4242");
        assert_eq!(opts.dlc, "http://192.168.1.42:4242/dlc/");
        assert!(parse_args(&["game.apk".to_owned()]).is_err());
        assert!(parse_args(&["--server".to_owned(), "http://h".to_owned()]).is_err());
        assert!(
            parse_args(&[
                "game.apk".to_owned(),
                "--server".to_owned(),
                "http://h".to_owned(),
                "--nope".to_owned(),
            ])
            .is_err()
        );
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

    #[test]
    fn native_rule_patches_url_and_lengths() {
        // Syntetická knihovna ve tvaru pravidla arm64: původní URL na
        // offsetu, délkové instrukce na svých offsetech.
        let rule = NATIVE_RULES[0];
        let mut data = vec![0u8; 0x012c_e000];
        data[rule.url_offset..rule.url_offset + DLC_URL.len()].copy_from_slice(DLC_URL.as_bytes());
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
    fn native_rule_rejects_long_url_and_wrong_content() {
        let rule = NATIVE_RULES[0];
        let mut data = vec![0u8; 0x012c_e000];
        data[rule.url_offset..rule.url_offset + DLC_URL.len()].copy_from_slice(DLC_URL.as_bytes());
        let long = format!("http://{}/dlc/", "a".repeat(100));
        assert!(patch_native_library(&mut data.clone(), &rule, &long).is_err());
        let mut wrong = vec![0u8; 0x012c_e000];
        assert!(patch_native_library(&mut wrong, &rule, "http://h/dlc/").is_err());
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
        // Vstupní APK zapisujeme přímo, aby obsahovalo i podpisový
        // soubor (write_apk ho záměrně vynechává).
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

        // Dry-run nic nezapíše a vstup nemění.
        let mut opts = options();
        opts.input = input.clone();
        opts.output = Some(output.clone());
        opts.dry_run = true;
        let report = patch_apk(&opts).unwrap();
        assert_eq!(report.replacements, 1);
        assert!(!output.exists());
        assert_eq!(std::fs::read(&input).unwrap(), input_before);

        // Ostrý běh vytvoří nový soubor bez podpisů a se novou adresou.
        opts.dry_run = false;
        let report = patch_apk(&opts).unwrap();
        assert_eq!(report.signatures_removed, 1);
        assert_eq!(std::fs::read(&input).unwrap(), input_before);
        let out_entries = read_apk(&output).unwrap();
        let map = entry_map(&out_entries);
        assert!(!map.contains_key("META-INF/CERT.SF"));
        let config = String::from_utf8(map["assets/config.json"].to_vec()).unwrap();
        assert!(config.contains("http://192.168.1.42:4242"));
        assert!(!config.contains("eamobile.com"));

        // Výstup = vstup je odmítnut.
        opts.output = Some(input.clone());
        assert!(patch_apk(&opts).is_err());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_input_is_an_error() {
        let mut opts = options();
        opts.input = PathBuf::from("/nonexistent/game.apk");
        assert!(patch_apk(&opts).is_err());
    }
}
