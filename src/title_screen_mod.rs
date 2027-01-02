//! Vestavěný mod title screenu Project Eden.
//!
//! Návrh (Simpsonovi a Eden, nápis PROJECT EDEN TSO
//! SERVER) je v repozitáři jako base64 PNG v
//! `examples/mods/project-eden-title-screen/source/` — celý
//! návrh, pozadí bez UI prvků a samotné logo. Stačí
//! zapnout `mods_enabled`: server mod sám nainstaluje
//! a zapne (viz [`crate::mods::ModsManager`]), ruční příkaz
//! `mods install-title-screen` zůstává jako volitelná
//! předinstalace. Generuje se manifest, `.rgb` grafika ve
//! variantách pro zařízení, `titlescreen.mnt`/`.mns`
//! a override balíček SystemMenus. Při sloučení se původní
//! `titlescreen.mnt`/`.mns` zachovají (klient podle nich
//! hledá skutečné komponenty tlačítek, jména, levelu,
//! progressu a větví) a Eden pozadí/logo se do nich jen
//! vloží jako první vrstvy; samostatný vymyšlený layout
//! zůstává jen pro fallback bez původního balíčku.
//!
//! Override balíček se **sloučí s původním balíčkem**
//! SystemMenus z DLC složky: ostatní menu (login, vytvoření
//! účtu…) zůstanou a položka `0` (BGrm index) se
//! regeneruje pro skutečný obsah vnořeného zipu, aby
//! klient našel i nové Eden grafiky (starý index je
//! neuváděl, takže se dál kreslil původní title screen).
//! Ke sloučení
//! se použije balíček, který v DLC fyzicky existuje:
//! když nejnovější index odkazuje na chybějící balíček,
//! sloučí se nejnovější existující revize a tentýž
//! sloučený balíček se servíruje i na chybějící cestě
//! z indexu, kterou klient stahuje (fallback jen
//! s title screen komponentami klient sice stáhl, ale
//! title screen se nezobrazil, živě alpha.26). Když
//! v DLC neexistuje žádný SystemMenus balíček, mod se
//! nezapne a důvod se zaloguje; fallback jen
//! s komponentami zůstává pro DLC bez indexu
//! i balíčku (čerstvá instalace).
//! Zároveň se vygenerují override DLC indexů, které balíček
//! uvádějí, s novou velikostí v kilobajtech, CRC32
//! položky `0` v `IndexFileCRC` podle původní konvence
//! indexu a zvýšenou `Version` (podpis zůstává původní),
//! aby klient override přijal a stáhl. CRC32 celého
//! sloučeného souboru klient při čisté instalaci odmítl
//! jako `DLC mismatch` (bugreport 2027-01-02);
//! hlavní MasterDLCIndex
//! se nikdy nepřepisuje pod cizím názvem (viz alpha.21).
//! Samostatné vypnutí modu v dashboardu se pamatuje
//! (opt-out marker), takže opětovné zapnutí mods ho
//! znovu nezapne proti vůli provozovatele.
//!
//! Cesta balíčku SystemMenus se hledá dynamicky z DLC
//! indexů provozovatele ([`crate::dlc_tools::discover_system_menus`]),
//! ne natvrdo: novější DLC má jinou složku/revizi a úplné
//! DLC obsahuje mnoho historických revizí, takže rozhodne
//! nejnovější index a v něm nejvyšší revize mezi
//! balíčky, které v DLC existují. Jen při
//! skutečné nejednoznačnosti (shoda verze indexu i revize
//! na víc existujících cestách) se mod nezapne, důvod se zaloguje,
//! zapíše do markeru a dashboard ho ukáže jako blokovaný.
//! Stará cesta
//! [`SYSTEM_MENUS_PACKAGE`] je jen fallback, když DLC
//! žádný index ani balíček nemá (čerstvá instalace).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;

use crate::town_viewer_dlc::{RgbaImage, decode_rgb, encode_rgb4444};

/// Název složky modu v mods adresáři.
pub const MOD_FOLDER: &str = "project-eden-title-screen";
/// Stará relativní DLC cesta override balíčku SystemMenus
/// (DLC index 4.69). Použije se jen jako fallback, když
/// DLC provozovatele žádný index ani balíček SystemMenus
/// nemá; jinak rozhodne dynamické hledání z indexu.
pub const SYSTEM_MENUS_PACKAGE: &str =
    "4_62_FoodWars_K7U9NJ6IH37B/SystemMenus-r489034-ZQF3WHG4.zip";

/// Marker skutečně nejednoznačného SystemMenus balíčku
/// (shoda verze indexu i revize na víc cestách) v kořeni
/// mods složky (obsah = důvod pro dashboard). Dokud
/// existuje, vestavěný mod se neservíruje.
pub const AMBIGUOUS_MARKER: &str = ".project-eden-title-screen-ambiguous";

const BACKGROUND_PNG_B64: &str =
    include_str!("../examples/mods/project-eden-title-screen/source/background.png.b64");
const LOGO_PNG_B64: &str =
    include_str!("../examples/mods/project-eden-title-screen/source/logo.png.b64");

/// Manifest generovaného modu. Mod je zapnutý: stačí
/// zapnout `mods_enabled` a title screen se použije.
/// Samostatně ho jde vypnout v dashboardu (opt-out se
/// pamatuje, viz [`crate::mods`]).
pub const MANIFEST_TOML: &str = "\
name = \"Project Eden title screen\"
version = \"1.0\"
description = \"Vlastní title screen Project Eden TSO Server (pozadí a logo jako .rgb, layout titlescreen.mnt). Součást zapnutých mods: nainstaluje a zapne se sám při mods_enabled = true, samostatně jde vypnout v dashboardu.\"
priority = 10
enabled = true
manifest_version = 2
targets = [\"**/SystemMenus-*.zip\", \"title-screen/**\", \"DLCIndex*.zip\", \"dlc/DLCIndex*.zip\", \"DLCIndex*.xml\", \"dlc/DLCIndex*.xml\"]
";

/// Marker samostatného vypnutí title screen modu
/// v kořeni mods složky. Když existuje, zapnutí
/// `mods_enabled` mod znovu nezapne.
pub const OPT_OUT_MARKER: &str = ".project-eden-title-screen-opt-out";

/// Layout title screenu pro klienta (`.mnt`): pozadí a logo
/// z modu, tlačítka/jméno/level/progress vykresluje klient
/// dynamicky. Souřadnice jsou v návrhovém prostoru 960×640
/// jako ostatní menu definice v gamescripts.
pub const TITLESCREEN_MNT: &str = "\
StartGroup \"TitleScreen 960 640 resize\"\n\
\tStdLayer \"Background g BSE_EDEN_TitleBackground center\", {0,0,960,640}\n\
\tStdLayer \"Logo g BSE_EDEN_TitleLogo center\", {230,16,730,124}\n\
\tStdLayer \"PlayerNameText t\", {24,20,300,52}\n\
\tStdLayer \"PlayerLevelText t\", {24,52,300,84}\n\
\tStartGroup \"LoginButton b\"\n\
\t\tStdLayer \"set area\", {28,470,300,530}\n\
\tEndGroup\n\
\tStartGroup \"AnonymousButton b\"\n\
\t\tStdLayer \"set area\", {28,540,300,600}\n\
\tEndGroup\n\
\tStartGroup \"TapToContinue b\"\n\
\t\tStdLayer \"set area\", {330,540,760,600}\n\
\tEndGroup\n\
\tStdLayer \"DownloadProgressBar r\", {330,606,760,626}\n\
EndGroup\n";

/// Styly title screenu (`.mns`): mapování grafiky modu
/// a fontů klienta.
pub const TITLESCREEN_MNS: &str = "\
WithRootComponent\n\
\tGraphic Background, BSE_EDEN_TitleBackground.rgb\n\
\tGraphic Logo, BSE_EDEN_TitleLogo.rgb\n\
\tFont PlayerNameText, eFont_LegalNormalBold\n\
\tFont PlayerLevelText, eFont_LegalSmall\n";

/// Varianty grafiky podle zařízení (název, šířka, výška
/// pozadí). Logo se škáluje ve stejném poměru.
const VARIANTS: [(&str, u32, u32); 4] = [
    ("iphone", 960, 540),
    ("ipad", 1024, 576),
    ("ipad3", 2048, 1152),
    ("retina", 1920, 1080),
];

/// Dekóduje base64 PNG (8bit RGB/RGBA, bez prokládání)
/// na RGBA8888. Stačí pro vlastní návrhy v repozitáři;
/// obecný PNG dekodér server nepotřebuje.
pub fn decode_png(bytes: &[u8]) -> Result<RgbaImage, String> {
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("png: bad signature".to_owned());
    }
    let mut pos = 8usize;
    let (mut width, mut height, mut color_type) = (0u32, 0u32, 0u8);
    let mut idat = Vec::new();
    while pos + 8 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        let data = bytes
            .get(pos + 8..pos + 8 + len)
            .ok_or("png: truncated chunk")?;
        match kind {
            b"IHDR" => {
                if len < 13 {
                    return Err("png: short IHDR".to_owned());
                }
                width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                if data[8] != 8 || !matches!(data[9], 2 | 6) || data[12] != 0 {
                    return Err("png: only 8-bit RGB/RGBA non-interlaced".to_owned());
                }
                color_type = data[9];
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos += 8 + len + 4;
    }
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err("png: bad dimensions".to_owned());
    }
    let channels = if color_type == 6 { 4usize } else { 3usize };
    let stride = width as usize * channels;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&idat[..])
        .read_to_end(&mut raw)
        .map_err(|err| format!("png: zlib: {err}"))?;
    if raw.len() < (stride + 1) * height as usize {
        return Err("png: truncated image data".to_owned());
    }
    let mut image = RgbaImage {
        width,
        height,
        pixels: vec![0; (width * height * 4) as usize],
    };
    let mut prev = vec![0u8; stride];
    for y in 0..height as usize {
        let row_start = y * (stride + 1);
        let filter = raw[row_start];
        let mut row = raw[row_start + 1..row_start + 1 + stride].to_vec();
        for x in 0..stride {
            let left = if x >= channels { row[x - channels] } else { 0 };
            let up = prev[x];
            let up_left = if x >= channels { prev[x - channels] } else { 0 };
            let predictor = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => {
                    let p = i32::from(left) + i32::from(up) - i32::from(up_left);
                    let (pa, pb, pc) = (
                        (p - i32::from(left)).abs(),
                        (p - i32::from(up)).abs(),
                        (p - i32::from(up_left)).abs(),
                    );
                    if pa <= pb && pa <= pc {
                        left
                    } else if pb <= pc {
                        up
                    } else {
                        up_left
                    }
                }
                other => return Err(format!("png: unknown filter {other}")),
            };
            row[x] = row[x].wrapping_add(predictor);
        }
        for x in 0..width as usize {
            let src = x * channels;
            let dst = (y * width as usize + x) * 4;
            image.pixels[dst..dst + 3].copy_from_slice(&row[src..src + 3]);
            image.pixels[dst + 3] = if channels == 4 { row[src + 3] } else { 255 };
        }
        prev = row;
    }
    Ok(image)
}

fn decode_b64_png(text: &str) -> Result<RgbaImage, String> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(compact)
        .map_err(|err| format!("base64: {err}"))?;
    decode_png(&bytes)
}

/// Bilineární změna velikosti (varianty pro zařízení).
fn resize(image: &RgbaImage, width: u32, height: u32) -> RgbaImage {
    if image.width == width && image.height == height {
        return image.clone();
    }
    let mut out = RgbaImage {
        width,
        height,
        pixels: vec![0; (width * height * 4) as usize],
    };
    for y in 0..height {
        let src_y = (f64::from(y) + 0.5) * f64::from(image.height) / f64::from(height) - 0.5;
        let y0 = src_y.floor().max(0.0) as u32;
        let y1 = (y0 + 1).min(image.height - 1);
        let fy = (src_y - f64::from(y0)).clamp(0.0, 1.0);
        for x in 0..width {
            let src_x = (f64::from(x) + 0.5) * f64::from(image.width) / f64::from(width) - 0.5;
            let x0 = src_x.floor().max(0.0) as u32;
            let x1 = (x0 + 1).min(image.width - 1);
            let fx = (src_x - f64::from(x0)).clamp(0.0, 1.0);
            let dst = ((y * width + x) * 4) as usize;
            for channel in 0..4 {
                let sample = |sx: u32, sy: u32| {
                    f64::from(image.pixels[((sy * image.width + sx) * 4) as usize + channel])
                };
                let value = sample(x0, y0) * (1.0 - fx) * (1.0 - fy)
                    + sample(x1, y0) * fx * (1.0 - fy)
                    + sample(x0, y1) * (1.0 - fx) * fy
                    + sample(x1, y1) * fx * fy;
                out.pixels[dst + channel] = value.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Jeden soubor generovaného modu (relativní cesta v modu,
/// obsah).
#[derive(Clone)]
pub struct ModFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// Komponenty title screenu do override balíčku
/// (layout, styly, retina pozadí a logo s rozměry).
fn title_package_entries() -> Result<Vec<(String, Vec<u8>)>, String> {
    let background = decode_b64_png(BACKGROUND_PNG_B64)?;
    let logo = decode_b64_png(LOGO_PNG_B64)?;
    let mut entries = vec![
        (
            "titlescreen.mnt".to_owned(),
            TITLESCREEN_MNT.as_bytes().to_vec(),
        ),
        (
            "titlescreen.mns".to_owned(),
            TITLESCREEN_MNS.as_bytes().to_vec(),
        ),
    ];
    for (name, image) in [
        ("BSE_EDEN_TitleBackground", &background),
        ("BSE_EDEN_TitleLogo", &logo),
    ] {
        let rgb = encode_rgb4444(image)?;
        let decoded = decode_rgb(&rgb)?;
        if decoded.width != image.width || decoded.height != image.height {
            return Err(format!("rgb round-trip failed for {name}"));
        }
        entries.push((format!("{name}.rgb"), rgb));
        entries.push((
            format!("{name}.txt"),
            format!("{},{}", image.width, image.height).into_bytes(),
        ));
    }
    Ok(entries)
}

/// Základní soubory modu bez override balíčku a indexů:
/// manifest, `.rgb` varianty pro zařízení, layout.
/// Sestavení (resize + encode) se cachuje, protože se mod
/// generuje při každém zapnutí mods.
fn base_mod_files() -> Result<Vec<ModFile>, String> {
    static CACHE: std::sync::OnceLock<Result<Vec<ModFile>, String>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let background = decode_b64_png(BACKGROUND_PNG_B64)?;
            let logo = decode_b64_png(LOGO_PNG_B64)?;
            let mut files = vec![ModFile {
                path: PathBuf::from("mod.toml"),
                bytes: MANIFEST_TOML.as_bytes().to_vec(),
            }];
            for (variant, width, height) in VARIANTS {
                let bg = resize(&background, width, height);
                let logo_width = (logo.width * width / background.width).max(1);
                let logo_height = (logo.height * height / background.height).max(1);
                let logo_variant = resize(&logo, logo_width, logo_height);
                for (name, image) in [
                    ("BSE_EDEN_TitleBackground", &bg),
                    ("BSE_EDEN_TitleLogo", &logo_variant),
                ] {
                    let rgb = encode_rgb4444(image)?;
                    let decoded = decode_rgb(&rgb)?;
                    if decoded.width != image.width || decoded.height != image.height {
                        return Err(format!("rgb round-trip failed for {name}-{variant}"));
                    }
                    files.push(ModFile {
                        path: PathBuf::from(format!("dlc/title-screen/{variant}/{name}.rgb")),
                        bytes: rgb,
                    });
                    files.push(ModFile {
                        path: PathBuf::from(format!("dlc/title-screen/{variant}/{name}.txt")),
                        bytes: format!("{},{}", image.width, image.height).into_bytes(),
                    });
                }
            }
            files.push(ModFile {
                path: PathBuf::from("dlc/title-screen/titlescreen.mnt"),
                bytes: TITLESCREEN_MNT.as_bytes().to_vec(),
            });
            files.push(ModFile {
                path: PathBuf::from("dlc/title-screen/titlescreen.mns"),
                bytes: TITLESCREEN_MNS.as_bytes().to_vec(),
            });
            Ok(files)
        })
        .clone()
}

/// Jedna položka zipu s kompresní metodou původního
/// balíčku, aby merge měnil jen nutné položky a ostatní
/// zachoval včetně pořadí a komprese.
#[derive(Clone)]
struct ZipEntry {
    name: String,
    bytes: Vec<u8>,
    compression: zip::CompressionMethod,
}

#[allow(dead_code)]
fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let entries: Vec<ZipEntry> = entries
        .iter()
        .map(|(name, bytes)| ZipEntry {
            name: name.clone(),
            bytes: bytes.clone(),
            compression: zip::CompressionMethod::Deflated,
        })
        .collect();
    zip_entries_bytes(&entries)
}

fn zip_entries_bytes(entries: &[ZipEntry]) -> Result<Vec<u8>, String> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for entry in entries {
        let options =
            zip::write::SimpleFileOptions::default().compression_method(entry.compression);
        writer
            .start_file(&entry.name, options)
            .map_err(|err| format!("zip: {err}"))?;
        writer
            .write_all(&entry.bytes)
            .map_err(|err| format!("zip: {err}"))?;
    }
    Ok(writer
        .finish()
        .map_err(|err| format!("zip: {err}"))?
        .into_inner())
}

/// Přečte položky zipu (název, obsah, komprese) v původním
/// pořadí s limity proti zip bombě; adresáře přeskočí.
fn read_zip_entry_list(bytes: &[u8]) -> Result<Vec<ZipEntry>, String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec()))
        .map_err(|err| format!("zip: {err}"))?;
    if archive.len() > 10_000 {
        return Err("zip má příliš mnoho položek".to_owned());
    }
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("zip: {err}"))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map(|name| name.into_owned())
            .map_err(|err| format!("zip: neplatný název položky: {err}"))?;
        let compression = entry.compression();
        total = total.saturating_add(entry.size());
        if total > 2 * 1024 * 1024 * 1024 {
            return Err("zip je rozbaleně příliš velký".to_owned());
        }
        let mut content = Vec::new();
        entry
            .by_ref()
            .take(512 * 1024 * 1024)
            .read_to_end(&mut content)
            .map_err(|err| format!("zip: {err}"))?;
        entries.push(ZipEntry {
            name,
            bytes: content,
            compression,
        });
    }
    Ok(entries)
}

/// Přečte položky zipu (název, obsah) s limity proti
/// zip bombě; adresáře přeskočí.
#[allow(dead_code)]
fn read_zip_entries(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    Ok(read_zip_entry_list(bytes)?
        .into_iter()
        .map(|entry| (entry.name, entry.bytes))
        .collect())
}

/// Validace položky `0` (BGrm index) původního balíčku:
/// právě jedna a parsovatelná včetně CRC patičky.
/// Merge pak index regeneruje pro nový obsah vnořeného
/// zipu; neplatná položka `0` znamená fallback, ne
/// sloučený balíček se zastaralým indexem.
fn validate_bgrm_entry(outer: &[ZipEntry]) -> Result<(), String> {
    let zeros: Vec<&ZipEntry> = outer.iter().filter(|entry| entry.name == "0").collect();
    match zeros.as_slice() {
        [] => Err("původní balíček nemá položku 0 (BGrm index)".to_owned()),
        [zero] if zero.bytes.is_empty() => {
            Err("položka 0 (BGrm index) původního balíčku je prázdná".to_owned())
        }
        [zero] => parse_bgrm(&zero.bytes).map(|_| ()),
        _ => Err("původní balíček má víc položek 0 (BGrm index)".to_owned()),
    }
}

/// Jeden záznam BGrm indexu (položka `0`): název souboru
/// ve vnořeném zipu, jeho velikost a měřítko balíčku.
/// Formát ověřený na reálných balíčcích (SystemMenus,
/// menu, gamescripts): hlavička `BGrm`, celková velikost,
/// název balíčku, CRC32 vnořeného zipu, počet záznamů;
/// záznam = délka, jméno s NUL, přípona s NUL, jméno
/// znovu, velikost (u32 BE), měřítko a nula (u16 BE);
/// patička = CRC32 BE všeho před ní.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BgrmRecord {
    name: String,
    size: u32,
    scale: u16,
}

#[derive(Clone, Debug)]
struct BgrmIndex {
    /// Hlavička před záznamy (včetně názvu balíčku);
    /// neznámá pole se zachovají, přepíše se jen celková
    /// velikost, CRC vnořeného zipu a počet záznamů.
    header: Vec<u8>,
    inner_crc_offset: usize,
    count_offset: usize,
    records: Vec<BgrmRecord>,
}

fn parse_bgrm(bytes: &[u8]) -> Result<BgrmIndex, String> {
    if bytes.len() < 14 + 14 + 4 || &bytes[..4] != b"BGrm" {
        return Err("položka 0 není BGrm index".to_owned());
    }
    let total = u32::from_be_bytes(bytes[6..10].try_into().unwrap()) as usize;
    if total != bytes.len() {
        return Err("BGrm index má nesouhlasnou celkovou velikost".to_owned());
    }
    let footer = u32::from_be_bytes(bytes[bytes.len() - 4..].try_into().unwrap());
    if footer != crate::dlc_check::crc32_bytes(&bytes[..bytes.len() - 4]) {
        return Err("BGrm index má neplatnou CRC patičku".to_owned());
    }
    let name_len = u16::from_be_bytes(bytes[12..14].try_into().unwrap()) as usize;
    let inner_crc_offset = 14 + name_len + 8;
    let count_offset = inner_crc_offset + 4;
    if count_offset + 2 > bytes.len() - 4 {
        return Err("BGrm index je useknutý v hlavičce".to_owned());
    }
    let count = u16::from_be_bytes(bytes[count_offset..count_offset + 2].try_into().unwrap());
    let mut pos = count_offset + 2;
    let header = bytes[..pos].to_vec();
    let mut records = Vec::new();
    for _ in 0..count {
        if pos + 2 > bytes.len() - 4 {
            return Err("BGrm index je useknutý v záznamu".to_owned());
        }
        let record_len = u16::from_be_bytes(bytes[pos..pos + 2].try_into().unwrap()) as usize;
        let record = bytes
            .get(pos + 2..pos + 2 + record_len)
            .ok_or("BGrm záznam přesahuje index")?;
        let mut q = 0usize;
        let read_name = |record: &[u8], q: &mut usize| -> Result<String, String> {
            let len = *record.get(*q).ok_or("BGrm záznam je useknutý")? as usize;
            *q += 1;
            if len == 0 || *q + len > record.len() || record[*q + len - 1] != 0 {
                return Err("BGrm záznam má neplatný název".to_owned());
            }
            let name = std::str::from_utf8(&record[*q..*q + len - 1])
                .map_err(|_| "BGrm záznam má neplatný název".to_owned())?
                .to_owned();
            *q += len;
            Ok(name)
        };
        let name = read_name(record, &mut q)?;
        let _extension = read_name(record, &mut q)?;
        let name_again = read_name(record, &mut q)?;
        if name != name_again || q + 8 != record.len() {
            return Err("BGrm záznam má nesouhlasný obsah".to_owned());
        }
        let size = u32::from_be_bytes(record[q..q + 4].try_into().unwrap());
        let scale = u16::from_be_bytes(record[q + 4..q + 6].try_into().unwrap());
        records.push(BgrmRecord { name, size, scale });
        pos += 2 + record_len;
    }
    if pos != bytes.len() - 4 {
        return Err("BGrm index má data navíc za záznamy".to_owned());
    }
    Ok(BgrmIndex {
        header,
        inner_crc_offset,
        count_offset,
        records,
    })
}

/// Regeneruje BGrm index pro skutečný obsah vnořeného
/// zipu: záznam pro každou položku (v jejím pořadí),
/// velikosti podle obsahu, CRC vnořeného zipu a patička
/// přepočítané. Bez toho klient nové soubory v balíčku
/// nenajde, i když ve vnořeném zipu fyzicky jsou.
fn rebuild_bgrm(original: &[u8], inner: &[u8], entries: &[ZipEntry]) -> Result<Vec<u8>, String> {
    let index = parse_bgrm(original)?;
    let default_scale = index.records.first().map_or(1000, |record| record.scale);
    let mut out = index.header.clone();
    for entry in entries {
        let base = entry.name.rsplit('/').next().unwrap_or(&entry.name);
        if base.len() > 254 {
            return Err(format!("název {base} je pro BGrm index příliš dlouhý"));
        }
        let extension = base.rsplit_once('.').map_or("", |(_, ext)| ext);
        let scale = index
            .records
            .iter()
            .find(|record| record.name == entry.name)
            .map_or(default_scale, |record| record.scale);
        let mut record = Vec::new();
        for text in [entry.name.as_str(), extension, entry.name.as_str()] {
            record.push((text.len() + 1) as u8);
            record.extend_from_slice(text.as_bytes());
            record.push(0);
        }
        record.extend_from_slice(&(entry.bytes.len() as u32).to_be_bytes());
        record.extend_from_slice(&scale.to_be_bytes());
        record.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&(record.len() as u16).to_be_bytes());
        out.extend_from_slice(&record);
    }
    let total = (out.len() + 4) as u32;
    out[6..10].copy_from_slice(&total.to_be_bytes());
    let inner_crc = crate::dlc_check::crc32_bytes(inner);
    out[index.inner_crc_offset..index.inner_crc_offset + 4]
        .copy_from_slice(&inner_crc.to_be_bytes());
    out[index.count_offset..index.count_offset + 2]
        .copy_from_slice(&(entries.len() as u16).to_be_bytes());
    let footer = crate::dlc_check::crc32_bytes(&out);
    out.extend_from_slice(&footer.to_be_bytes());
    Ok(out)
}

/// Je balíček sloučený s původním SystemMenus (obsahuje
/// title screen komponenty i login menu), fallback jen
/// s title komponentami, nebo nejde určit? Pro dashboard:
/// aktivní override znamená jen nabídnuto serverem, ne
/// staženo ani zobrazeno klientem.
pub fn package_is_merged(package: &[u8]) -> Option<bool> {
    let outer = read_zip_entry_list(package).ok()?;
    let inner = outer.iter().find(|entry| entry.name == "1")?;
    let entries = read_zip_entry_list(&inner.bytes).ok()?;
    let has_title = entries.iter().any(|entry| {
        entry
            .name
            .rsplit('/')
            .next()
            .is_some_and(|base| base.eq_ignore_ascii_case("titlescreen.mnt"))
    });
    if !has_title {
        return None;
    }
    let has_login = entries.iter().any(|entry| {
        let base = entry
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&entry.name)
            .to_ascii_lowercase();
        base.contains("login") || base.contains("createaccount") || base.contains("account")
    });
    Some(has_login && validate_bgrm_entry(&outer).is_ok())
}

/// Je položka původního balíčku title screen komponenta,
/// kterou mod nahrazuje?
fn is_replaced_component(name: &str) -> bool {
    let base = name.rsplit('/').next().unwrap_or(name);
    base.eq_ignore_ascii_case("titlescreen.mnt")
        || base.eq_ignore_ascii_case("titlescreen.mns")
        || base.starts_with("BSE_EDEN_Title")
}

/// Ověření sestaveného title screen balíčku před
/// servírováním: struktura `0`/`1`, title komponenty,
/// grafika pozadí/loga se sidecary a (u sloučeného
/// balíčku) zachované login menu. Vrací seznam chyb;
/// prázdný = balíček je konzistentní. Vizuální zobrazení
/// v klientovi tím potvrzené není, jen že server
/// servíruje úplný a čitelný balíček.
pub fn verify_title_screen_package(package: &[u8], expect_merged: bool) -> Vec<String> {
    let mut errors = Vec::new();
    let outer = match read_zip_entry_list(package) {
        Ok(outer) => outer,
        Err(err) => return vec![format!("vnější zip nelze přečíst: {err}")],
    };
    if let Err(err) = validate_bgrm_entry(&outer) {
        // Fallback bez původního balíčku položku 0 nemá;
        // u sloučeného je to chyba.
        if expect_merged {
            errors.push(err);
        }
    }
    let Some(inner) = outer.iter().find(|entry| entry.name == "1") else {
        errors.push("balíček nemá položku 1 (vnořený zip)".to_owned());
        return errors;
    };
    let entries = match read_zip_entry_list(&inner.bytes) {
        Ok(entries) => entries,
        Err(err) => {
            errors.push(format!("vnořený zip nelze přečíst: {err}"));
            return errors;
        }
    };
    let names: std::collections::HashSet<String> = entries
        .iter()
        .map(|entry| {
            entry
                .name
                .rsplit('/')
                .next()
                .unwrap_or(&entry.name)
                .to_ascii_lowercase()
        })
        .collect();
    for required in title_package_entry_names() {
        if !names.contains(&required) {
            errors.push(format!("chybí title komponenta {required}"));
        }
    }
    // Layout odkazuje na grafiku modu; odkazy musí
    // odpovídat přítomným .rgb souborům.
    if let Some(mnt) = entries.iter().find(|entry| {
        entry
            .name
            .rsplit('/')
            .next()
            .is_some_and(|base| base.eq_ignore_ascii_case("titlescreen.mnt"))
    }) {
        let text = String::from_utf8_lossy(&mnt.bytes);
        for graphic in ["BSE_EDEN_TitleBackground", "BSE_EDEN_TitleLogo"] {
            if !text.contains(graphic) {
                errors.push(format!("titlescreen.mnt neodkazuje na {graphic}"));
            }
        }
    }
    if expect_merged {
        // BGrm záznamy musí sedět se skutečným obsahem
        // vnořeného zipu, jinak klient nové grafiky nenajde.
        match outer.iter().find(|entry| entry.name == "0") {
            Some(zero) => match parse_bgrm(&zero.bytes) {
                Ok(index) => {
                    let expected: Vec<BgrmRecord> = entries
                        .iter()
                        .map(|entry| BgrmRecord {
                            name: entry.name.clone(),
                            size: entry.bytes.len() as u32,
                            scale: index
                                .records
                                .iter()
                                .find(|record| record.name == entry.name)
                                .map_or(1000, |record| record.scale),
                        })
                        .collect();
                    if index.records != expected {
                        errors.push("BGrm index nesedí s obsahem vnořeného zipu".to_owned());
                    }
                    let inner_crc = u32::from_be_bytes(
                        zero.bytes[index.inner_crc_offset..index.inner_crc_offset + 4]
                            .try_into()
                            .unwrap(),
                    );
                    if inner_crc != crate::dlc_check::crc32_bytes(&inner.bytes) {
                        errors.push("BGrm index má zastaralé CRC vnořeného zipu".to_owned());
                    }
                }
                Err(err) => errors.push(err),
            },
            None => errors.push("sloučený balíček nemá položku 0 (BGrm index)".to_owned()),
        }
    }
    if expect_merged && package_is_merged(package) != Some(true) {
        errors.push("sloučený balíček neobsahuje login menu původního SystemMenus".to_owned());
    }
    errors
}

/// Vloží Eden pozadí a logo do původního layoutu title
/// screenu jako první vrstvy. Původní definice se jinak
/// nemění: klient v ní hledá skutečné komponenty
/// (OriginLogin, TapToContinue, UserNameText, větve
/// IsAnonymously/DLC_Downloader…), které vymyšlený
/// samostatný layout neměl, takže dál kreslil původní
/// pozadí z APK. Pozadí/logo v původní definici vůbec
/// nejsou, proto stačí přidat vrstvy na začátek.
fn inject_eden_layers(original_mnt: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(original_mnt).ok()?;
    if text.contains("BSE_EDEN_TitleBackground") {
        return Some(original_mnt.to_vec());
    }
    let (first_line, rest) = text.split_once('\n')?;
    if !first_line.contains("TitleScreen") {
        return None;
    }
    Some(
        format!(
            "{first_line}\n\tStdLayer \"EdenTitleBackground g BSE_EDEN_TitleBackground center\", {{0,0,960,640}}\n\tStdLayer \"EdenTitleLogo g BSE_EDEN_TitleLogo center\", {{230,8,730,116}}\n{rest}"
        )
        .into_bytes(),
    )
}

/// Doplní mapování Eden grafiky do původních stylů title
/// screenu; původní fonty a grafika tlačítek zůstanou.
fn inject_eden_styles(original_mns: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(original_mns).ok()?;
    if text.contains("BSE_EDEN_TitleBackground") {
        return Some(original_mns.to_vec());
    }
    Some(
        format!(
            "{text}\n\tGraphic EdenTitleBackground, BSE_EDEN_TitleBackground.rgb\n\tGraphic EdenTitleLogo, BSE_EDEN_TitleLogo.rgb\n"
        )
        .into_bytes(),
    )
}

/// Sestaví override balíček SystemMenus: sloučí původní
/// balíček z DLC (ostatní menu i původní layout title
/// screenu s vloženým Eden pozadím/logem, BGrm index
/// regenerovaný pro nový obsah) s grafikou modu. Změny
/// jsou minimální: pořadí i komprese položek se zachovají,
/// nahrazené komponenty zůstanou na původní pozici a
/// nové se přidají na konec. Bez původního balíčku
/// (nebo při neplatné položce `0`) vrátí fallback jen
/// s komponentami modu a `merged = false`.
/// Vrací (balíček, délka vnořeného zipu, sloučeno).
pub fn build_override_package(original: Option<&[u8]>) -> Result<(Vec<u8>, u64, bool), String> {
    let mut title_entries = title_package_entries()?;
    let mut outer_entries: Vec<ZipEntry> = Vec::new();
    let mut inner_entries: Vec<ZipEntry> = Vec::new();
    let mut merged = false;
    if let Some(original) = original {
        match read_zip_entry_list(original) {
            Ok(outer) => {
                let inner_bytes = outer
                    .iter()
                    .find(|entry| entry.name == "1")
                    .map(|entry| entry.bytes.clone());
                match inner_bytes {
                    Some(inner_bytes) => match validate_bgrm_entry(&outer) {
                        Ok(()) => match read_zip_entry_list(&inner_bytes) {
                            Ok(entries) => {
                                outer_entries = outer;
                                inner_entries = entries;
                                merged = true;
                            }
                            Err(err) => {
                                tracing::warn!(%err, "vnořený zip původního SystemMenus nelze přečíst, title screen mod použije fallback bez ostatních menu");
                            }
                        },
                        Err(err) => {
                            tracing::warn!(%err, "položka 0 původního SystemMenus není platná, title screen mod použije fallback bez ostatních menu");
                        }
                    },
                    None => {
                        // Prostý zip bez struktury 0/1: položky
                        // jsou přímo komponenty.
                        inner_entries = outer;
                        merged = true;
                    }
                }
            }
            Err(err) => {
                tracing::warn!(%err, "původní SystemMenus balíček nelze přečíst, title screen mod použije fallback bez ostatních menu");
            }
        }
    }
    // Původní layout/styly title screenu zachovat a Eden
    // pozadí/logo do nich jen vložit; vymyšlený layout
    // z modu je jen fallback bez původního balíčku.
    if merged {
        for entry in &inner_entries {
            let base = entry.name.rsplit('/').next().unwrap_or(&entry.name);
            let injected = if base.eq_ignore_ascii_case("titlescreen.mnt") {
                inject_eden_layers(&entry.bytes)
            } else if base.eq_ignore_ascii_case("titlescreen.mns") {
                inject_eden_styles(&entry.bytes)
            } else {
                None
            };
            if let Some(bytes) = injected
                && let Some(slot) = title_entries
                    .iter_mut()
                    .find(|(name, _)| name.eq_ignore_ascii_case(base))
            {
                slot.1 = bytes;
            }
        }
    }
    // Nahrazené komponenty na původní pozici, nové na konec;
    // ostatní položky beze změny obsahu, pořadí i komprese.
    let mut remaining: Vec<(String, Vec<u8>)> = title_entries;
    for entry in &mut inner_entries {
        if is_replaced_component(&entry.name)
            && let Some(position) = remaining
                .iter()
                .position(|(name, _)| name.eq_ignore_ascii_case(&entry.name))
        {
            let (_, bytes) = remaining.remove(position);
            entry.bytes = bytes;
        }
    }
    inner_entries.retain(|entry| {
        !is_replaced_component(&entry.name)
            || title_package_entry_names().contains(&entry.name.to_ascii_lowercase())
    });
    for (name, bytes) in remaining {
        inner_entries.push(ZipEntry {
            name,
            bytes,
            compression: zip::CompressionMethod::Deflated,
        });
    }
    let inner = zip_entries_bytes(&inner_entries)?;
    let inner_len = inner.len() as u64;
    // BGrm index regenerovat pro skutečný obsah: starý
    // index nové Eden grafiky neuváděl, klient je proto
    // nenašel a dál kreslil původní title screen.
    if let Some(zero) = outer_entries.iter_mut().find(|entry| entry.name == "0") {
        zero.bytes = rebuild_bgrm(&zero.bytes.clone(), &inner, &inner_entries)?;
    }
    if outer_entries.is_empty() {
        outer_entries.push(ZipEntry {
            name: "1".to_owned(),
            bytes: inner,
            compression: zip::CompressionMethod::Deflated,
        });
    } else if let Some(entry) = outer_entries.iter_mut().find(|entry| entry.name == "1") {
        entry.bytes = inner;
    } else {
        outer_entries.push(ZipEntry {
            name: "1".to_owned(),
            bytes: inner,
            compression: zip::CompressionMethod::Deflated,
        });
    }
    Ok((zip_entries_bytes(&outer_entries)?, inner_len, merged))
}

fn title_package_entry_names() -> Vec<String> {
    [
        "titlescreen.mnt",
        "titlescreen.mns",
        "bse_eden_titlebackground.rgb",
        "bse_eden_titlebackground.txt",
        "bse_eden_titlelogo.rgb",
        "bse_eden_titlelogo.txt",
    ]
    .iter()
    .map(|name| (*name).to_owned())
    .collect()
}

/// Vygeneruje override DLC indexů z DLC složky, které
/// uvádějí daný SystemMenus balíček, s novou
/// velikostí/CRC override balíčku (cache-busting: klient
/// pak override přijme místo opakovaného stahování
/// původního). Index, který balíček neuvádí (např.
/// hlavní MasterDLCIndex), se nepřepisuje.
pub fn build_index_overrides(
    dlc_dir: &Path,
    package_basenames: &[String],
    package: &[u8],
) -> Vec<ModFile> {
    let overrides =
        crate::dlc_tools::build_index_overrides_for_packages(dlc_dir, package_basenames, package);
    if !overrides.is_empty() {
        tracing::info!(
            indexes = overrides.len(),
            "title screen mod přepisuje DLC indexy (nová velikost/CRC SystemMenus)"
        );
    }
    overrides
        .into_iter()
        .map(|index_override| ModFile {
            path: PathBuf::from("dlc").join(&index_override.relative_path),
            bytes: index_override.bytes,
        })
        .collect()
}

/// Sestaví všechny soubory title screen modu v paměti:
/// manifest (zapnutý), `.rgb` varianty, layout, override
/// balíček SystemMenus sloučený s původním balíčkem
/// z DLC složky a override DLC indexů s novou
/// velikostí/CRC. Cesta balíčku se hledá dynamicky
/// z DLC indexů provozovatele (nejnovější index, v něm
/// nejvyšší revize mezi existujícími balíčky; chybějící
/// cesta z nejnovějšího indexu dostane tentýž sloučený
/// balíček); při skutečné nejednoznačnosti (nebo když
/// v DLC neexistuje žádný balíček ke sloučení) vrátí
/// chybu a mod se nezapne.
pub fn build_title_screen_mod_from_dlc(dlc_dir: Option<&Path>) -> Result<Vec<ModFile>, String> {
    let mut files = base_mod_files()?;
    let (package_path, missing_index_paths): (String, Vec<String>) = match dlc_dir {
        None => (SYSTEM_MENUS_PACKAGE.to_owned(), Vec::new()),
        Some(dir) => match crate::dlc_tools::discover_system_menus(dir) {
            crate::dlc_tools::SystemMenusDiscovery::Found {
                relative_path,
                missing_index_paths,
                from_index,
            } => {
                if from_index {
                    tracing::info!(
                        package = %relative_path,
                        "SystemMenus balíček nalezen dynamicky z DLC indexu provozovatele"
                    );
                } else {
                    // Žádný index SystemMenus neuvádí (živě
                    // VPS: 126 indexů bez záznamu): rozhodla
                    // nejvyšší revize na disku a override
                    // indexy nevzniknou, protože není co
                    // přepsat. Sloučený balíček se servíruje
                    // na své cestě; klient si o něj řekne
                    // jen podle vlastní logiky, index ho
                    // k stažení nenavede.
                    tracing::warn!(
                        package = %relative_path,
                        "žádný DLC index SystemMenus balíček neuvádí, ke sloučení se použije nejvyšší revize na disku; override indexy se negenerují, servíruje se jen sloučený balíček na této cestě"
                    );
                }
                if !missing_index_paths.is_empty() {
                    // Ošetřený stav (sloučený balíček se
                    // servíruje i na chybějící cestě a
                    // override indexy se generují), proto
                    // info, ne varování při každém startu.
                    tracing::info!(
                        missing = %missing_index_paths.join(", "),
                        package = %relative_path,
                        "nejnovější DLC index odkazuje na SystemMenus balíček, který v DLC chybí; ke sloučení se použije nejnovější existující revize a sloučený balíček se bude servírovat i na chybějící cestě z indexu"
                    );
                }
                (relative_path, missing_index_paths)
            }
            crate::dlc_tools::SystemMenusDiscovery::Ambiguous { candidates } => {
                return Err(format!(
                    "nejednoznačný SystemMenus balíček v DLC ({}): víc existujících cest se stejnou nejvyšší revizí, title screen mod se nezapne; nech v DLC jen jeden z nich",
                    candidates.join(", ")
                ));
            }
            crate::dlc_tools::SystemMenusDiscovery::NotFound { unresolved } => {
                if unresolved.is_empty() {
                    tracing::warn!(
                        package = SYSTEM_MENUS_PACKAGE,
                        "DLC nemá index ani SystemMenus balíček, title screen mod použije starou cestu jako fallback"
                    );
                    (SYSTEM_MENUS_PACKAGE.to_owned(), Vec::new())
                } else {
                    return Err(format!(
                        "SystemMenus balíček {} je v DLC indexu, ale v DLC fyzicky chybí a žádná jiná revize ke sloučení neexistuje; title screen mod se nezapne (fallback jen s title screen komponentami by klient stáhl, ale title screen se nezobrazí a login menu může chybět)",
                        unresolved.join(", ")
                    ));
                }
            }
        },
    };
    let original = dlc_dir.and_then(|dir| {
        let path = dir.join(&package_path);
        match std::fs::read(&path) {
            Ok(bytes) if bytes.len() <= 512 * 1024 * 1024 => Some(bytes),
            Ok(_) => {
                tracing::warn!(path = %path.display(), "původní SystemMenus balíček je příliš velký, title screen mod použije fallback");
                None
            }
            Err(_) => None,
        }
    });
    if dlc_dir.is_some() && original.is_none() {
        tracing::warn!(
            package = %package_path,
            "původní SystemMenus balíček v DLC chybí, title screen mod použije fallback jen s title screen komponentami (login menu může chybět)"
        );
    }
    let (package, _inner_len, merged) = build_override_package(original.as_deref())?;
    if merged {
        tracing::info!(
            "title screen mod sloučen s původním SystemMenus balíčkem (ostatní menu zachována)"
        );
    }
    let verify_errors = verify_title_screen_package(&package, merged);
    if verify_errors.is_empty() {
        tracing::info!(
            merged,
            package_bytes = package.len(),
            "title screen balíček ověřen (struktura 0/1, title komponenty, grafika se sidecary)"
        );
    } else {
        tracing::warn!(
            errors = %verify_errors.join("; "),
            "title screen balíček neprošel ověřením, klient ho nemusí zobrazit"
        );
    }
    // Sloučený balíček na cestě existující revize i na
    // chybějících cestách z nejnovějšího indexu, které
    // klient podle indexu skutečně stahuje.
    let mut package_paths = vec![package_path];
    package_paths.extend(missing_index_paths);
    let mut package_basenames: Vec<String> = Vec::new();
    for path in &package_paths {
        let basename = path.rsplit('/').next().unwrap_or(path).to_owned();
        if !package_basenames.contains(&basename) {
            package_basenames.push(basename);
        }
        files.push(ModFile {
            path: PathBuf::from("dlc").join(path),
            bytes: package.clone(),
        });
    }
    if let Some(dlc_dir) = dlc_dir {
        // Override indexů pro existující i chybějící
        // revizi, aby si klient sloučený balíček stáhl
        // znovu, ať už jede podle kteréhokoli indexu.
        let index_overrides = build_index_overrides(dlc_dir, &package_basenames, &package);
        if index_overrides.is_empty() {
            tracing::warn!(
                packages = %package_basenames.join(", "),
                "žádný DLC index SystemMenus balíček neuvádí, override indexy title screen modu nevznikly; původní indexy se servírují beze změny a sloučený balíček jen na své cestě"
            );
        }
        files.extend(index_overrides);
    }
    Ok(files)
}

/// Sestaví mod bez DLC složky (fallback balíček jen
/// s title screen komponentami, bez override indexů).
pub fn build_title_screen_mod() -> Result<Vec<ModFile>, String> {
    build_title_screen_mod_from_dlc(None)
}

fn write_mod_files(mods_dir: &Path, files: &[ModFile]) -> Result<PathBuf, String> {
    let mod_dir = mods_dir.join(MOD_FOLDER);
    // Úklid zastaralých generovaných souborů: po změně
    // DLC (jiná cesta/revize SystemMenus, jiné indexy) by
    // starý override balíček dál přepisoval špatnou cestu.
    let keep: std::collections::HashSet<PathBuf> =
        files.iter().map(|file| mod_dir.join(&file.path)).collect();
    fn cleanup_stale(dir: &Path, keep: &std::collections::HashSet<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                cleanup_stale(&path, keep);
            } else if path.is_file() && !keep.contains(&path) {
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if (lower.starts_with("systemmenus") && lower.ends_with(".zip"))
                    || lower.starts_with("dlcindex")
                {
                    std::fs::remove_file(&path).ok();
                }
            }
        }
    }
    cleanup_stale(&mod_dir.join("dlc"), &keep);
    for file in files {
        let target = mod_dir.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        // Atomický zápis: klient ani indexace nikdy neuvidí
        // rozepsaný balíček.
        let tmp = target.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, &file.bytes)
            .and_then(|()| std::fs::rename(&tmp, &target))
            .map_err(|err| {
                std::fs::remove_file(&tmp).ok();
                format!("{}: {err}", target.display())
            })?;
    }
    Ok(mod_dir)
}

/// Nainstaluje (nebo obnoví) title screen mod do mods
/// složky sloučený s DLC z `dlc_dir`, zapnutý. Existující
/// soubory modu přepíše, cizí soubory nechá být. Vrací
/// cestu modu a počet zapsaných souborů.
pub fn install_title_screen_mod_from_dlc(
    mods_dir: &Path,
    dlc_dir: Option<&Path>,
) -> Result<(PathBuf, usize), String> {
    let files = match build_title_screen_mod_from_dlc(dlc_dir) {
        Ok(files) => files,
        Err(reason) => {
            // Nejednoznačnost se ohlásí a mod se nezapne:
            // marker drží důvod pro dashboard a scan ho
            // blokuje, i kdyby na disku ležela starší verze.
            std::fs::create_dir_all(mods_dir).ok();
            if let Err(err) = std::fs::write(mods_dir.join(AMBIGUOUS_MARKER), format!("{reason}\n"))
            {
                tracing::warn!(%err, "marker nejednoznačného SystemMenus nelze uložit");
            }
            tracing::warn!(%reason, "vestavěný title screen mod se nezapne");
            return Err(reason);
        }
    };
    std::fs::remove_file(mods_dir.join(AMBIGUOUS_MARKER)).ok();
    let count = files.len();
    Ok((write_mod_files(mods_dir, &files)?, count))
}

/// Nainstaluje title screen mod bez DLC složky (fallback).
pub fn install_title_screen_mod(mods_dir: &Path) -> Result<(PathBuf, usize), String> {
    install_title_screen_mod_from_dlc(mods_dir, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town_viewer_dlc::encode_png;

    #[test]
    fn verify_title_screen_package_checks_structure() {
        let (package, _len, merged) = build_override_package(None).unwrap();
        assert!(!merged);
        assert!(verify_title_screen_package(&package, false).is_empty());
        // Sloučený balíček bez login menu ověřením neprojde.
        assert!(!verify_title_screen_package(&package, true).is_empty());
        assert!(!verify_title_screen_package(b"not a zip", false).is_empty());
    }

    #[test]
    fn png_decoder_round_trips_own_encoder() {
        let image = RgbaImage {
            width: 3,
            height: 2,
            pixels: vec![
                255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12,
            ],
        };
        assert_eq!(decode_png(&encode_png(&image)).unwrap(), image);
        assert!(decode_png(b"not a png").is_err());
    }

    #[test]
    fn embedded_design_decodes() {
        let background = decode_b64_png(BACKGROUND_PNG_B64).unwrap();
        assert_eq!((background.width, background.height), (1280, 720));
        let logo = decode_b64_png(LOGO_PNG_B64).unwrap();
        assert_eq!((logo.width, logo.height), (700, 440));
        // Logo má průhledné pozadí (ne obdélník oblohy),
        // aby na pozadí nebyly vidět hrany výřezu.
        let alpha = |x: u32, y: u32| logo.pixels[((y * logo.width + x) * 4 + 3) as usize];
        assert_eq!(alpha(0, 0), 0);
        assert_eq!(alpha(logo.width - 1, 0), 0);
        assert_eq!(alpha(0, logo.height - 1), 0);
        assert_eq!(alpha(logo.width - 1, logo.height - 1), 0);
        let transparent = logo
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] == 0)
            .count();
        assert!(transparent > (logo.width * logo.height / 10) as usize);
    }

    #[test]
    fn mod_files_have_manifest_variants_and_package() {
        let files = build_title_screen_mod().unwrap();
        let paths: Vec<String> = files
            .iter()
            .map(|file| file.path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(paths.contains(&"mod.toml".to_owned()));
        for variant in ["iphone", "ipad", "ipad3", "retina"] {
            assert!(paths.contains(&format!(
                "dlc/title-screen/{variant}/BSE_EDEN_TitleBackground.rgb"
            )));
            assert!(paths.contains(&format!(
                "dlc/title-screen/{variant}/BSE_EDEN_TitleLogo.txt"
            )));
        }
        assert!(paths.contains(&"dlc/title-screen/titlescreen.mnt".to_owned()));
        assert!(paths.contains(&format!("dlc/{SYSTEM_MENUS_PACKAGE}")));
        // Manifest je platný a mod je zapnutý: stačí
        // zapnout mods_enabled.
        let manifest = files.iter().find(|f| f.path.ends_with("mod.toml")).unwrap();
        let text = String::from_utf8(manifest.bytes.clone()).unwrap();
        assert!(text.contains("enabled = true"));
        // .rgb varianty jdou dekódovat vlastním dekodérem
        // a .txt rozměry sedí.
        let rgb = files
            .iter()
            .find(|f| f.path.ends_with("iphone/BSE_EDEN_TitleBackground.rgb"))
            .unwrap();
        let decoded = decode_rgb(&rgb.bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (960, 540));
        let txt = files
            .iter()
            .find(|f| f.path.ends_with("iphone/BSE_EDEN_TitleBackground.txt"))
            .unwrap();
        assert_eq!(txt.bytes, b"960,540");
        // Balíček má vnořený zip s title screen komponentami.
        let package = files
            .iter()
            .find(|f| f.path.ends_with("SystemMenus-r489034-ZQF3WHG4.zip"))
            .unwrap();
        let mut outer = zip::ZipArchive::new(std::io::Cursor::new(package.bytes.clone())).unwrap();
        let mut inner_bytes = Vec::new();
        outer
            .by_name("1")
            .unwrap()
            .read_to_end(&mut inner_bytes)
            .unwrap();
        let inner = zip::ZipArchive::new(std::io::Cursor::new(inner_bytes)).unwrap();
        let names: Vec<String> = inner
            .file_names()
            .map(|name| name.unwrap().into_owned())
            .collect();
        assert!(names.iter().any(|name| name == "titlescreen.mnt"));
        assert!(
            names
                .iter()
                .any(|name| name == "BSE_EDEN_TitleBackground.rgb")
        );
    }

    fn fake_bgrm(inner: &[u8], entries: &[(String, Vec<u8>)]) -> Vec<u8> {
        // Tvar reálného BGrm indexu z DLC balíčků.
        let mut out = Vec::new();
        out.extend_from_slice(b"BGrm");
        out.extend_from_slice(&[3, 2]);
        out.extend_from_slice(&0u32.to_be_bytes()); // celková velikost
        out.extend_from_slice(&73u16.to_be_bytes());
        let package_name = b"systemmenus/1\0";
        out.extend_from_slice(&(package_name.len() as u16).to_be_bytes());
        out.extend_from_slice(package_name);
        out.extend_from_slice(&[0, 1, 0, 8, 2, b'1', 0, 1]);
        out.extend_from_slice(&crate::dlc_check::crc32_bytes(inner).to_be_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for (name, bytes) in entries {
            let extension = name.rsplit_once('.').map_or("", |(_, ext)| ext);
            let mut record = Vec::new();
            for text in [name.as_str(), extension, name.as_str()] {
                record.push((text.len() + 1) as u8);
                record.extend_from_slice(text.as_bytes());
                record.push(0);
            }
            record.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            record.extend_from_slice(&1000u16.to_be_bytes());
            record.extend_from_slice(&0u16.to_be_bytes());
            out.extend_from_slice(&(record.len() as u16).to_be_bytes());
            out.extend_from_slice(&record);
        }
        let total = (out.len() + 4) as u32;
        out[6..10].copy_from_slice(&total.to_be_bytes());
        let footer = crate::dlc_check::crc32_bytes(&out);
        out.extend_from_slice(&footer.to_be_bytes());
        out
    }

    fn fake_original_package() -> Vec<u8> {
        let entries = vec![
            (
                "titlescreen.mnt".to_owned(),
                b"StartGroup \"TitleScreen 960 640 resize\"\n\tStartGroup \"OriginLogin b\"\n\tEndGroup\nEndGroup\n"
                    .to_vec(),
            ),
            (
                "titlescreen.mns".to_owned(),
                b"WithRootComponent\n\tFont LoginText, eFont_LegalXSBold\n".to_vec(),
            ),
            ("welcometoorigin.mnt".to_owned(), b"login".to_vec()),
            ("tntcreateaccount.mnt".to_owned(), b"create".to_vec()),
            ("BSE_TITL_Old.rgb".to_owned(), b"old-rgb".to_vec()),
        ];
        let inner = zip_bytes(&entries).unwrap();
        let bgrm = fake_bgrm(&inner, &entries);
        zip_bytes(&[("0".to_owned(), bgrm), ("1".to_owned(), inner)]).unwrap()
    }

    #[test]
    fn override_package_merges_original_menus() {
        let original = fake_original_package();
        let (package, _inner_len, merged) = build_override_package(Some(&original)).unwrap();
        assert!(merged);
        let outer = read_zip_entries(&package).unwrap();
        // Položka 0 (BGrm index) se regenerovala pro nový
        // obsah včetně Eden grafik, jinak by je klient
        // v balíčku nenašel.
        let zero = outer.iter().find(|(name, _)| name == "0").unwrap();
        let bgrm = parse_bgrm(&zero.1).unwrap();
        assert!(
            bgrm.records
                .iter()
                .any(|record| record.name == "BSE_EDEN_TitleBackground.rgb")
        );
        assert!(verify_title_screen_package(&package, true).is_empty());
        let inner_bytes = outer
            .iter()
            .find(|(name, _)| name == "1")
            .map(|(_, bytes)| bytes.clone())
            .unwrap();
        let inner = read_zip_entries(&inner_bytes).unwrap();
        let names: Vec<&str> = inner.iter().map(|(name, _)| name.as_str()).collect();
        // Login a vytvoření účtu z původního balíčku zůstaly.
        assert!(names.contains(&"welcometoorigin.mnt"), "{names:?}");
        assert!(names.contains(&"tntcreateaccount.mnt"), "{names:?}");
        assert!(names.contains(&"BSE_TITL_Old.rgb"), "{names:?}");
        // Původní layout zůstal (klient v něm hledá
        // skutečné komponenty) a Eden pozadí/logo jsou
        // v něm vložené jako první vrstvy.
        let layout = inner
            .iter()
            .find(|(name, _)| name == "titlescreen.mnt")
            .map(|(_, bytes)| String::from_utf8(bytes.clone()).unwrap())
            .unwrap();
        assert!(layout.contains("OriginLogin"), "{layout}");
        assert!(layout.contains("BSE_EDEN_TitleBackground"), "{layout}");
        assert!(layout.contains("BSE_EDEN_TitleLogo"), "{layout}");
        let styles = inner
            .iter()
            .find(|(name, _)| name == "titlescreen.mns")
            .map(|(_, bytes)| String::from_utf8(bytes.clone()).unwrap())
            .unwrap();
        assert!(styles.contains("LoginText"), "{styles}");
        assert!(styles.contains("EdenTitleBackground"), "{styles}");
        assert!(names.contains(&"BSE_EDEN_TitleBackground.rgb"));
        // Bez původního balíčku fallback jen s komponentami.
        let (package, _, merged) = build_override_package(None).unwrap();
        assert!(!merged);
        let outer = read_zip_entries(&package).unwrap();
        assert!(!outer.iter().any(|(name, _)| name == "0"));
    }

    #[test]
    fn index_overrides_patch_size_kb_crc_and_keep_sig() {
        let dir = std::env::temp_dir().join(format!("eden-title-index-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        // Původní balíček v DLC.
        let package_path = dlc.join(SYSTEM_MENUS_PACKAGE);
        std::fs::create_dir_all(package_path.parent().unwrap()).unwrap();
        std::fs::write(&package_path, fake_original_package()).unwrap();
        // Verzovaný index uvádí balíček se starou velikostí/CRC.
        // Tvar reálného indexu: velikosti v KB, CRC,
        // podpis a Version záznamu.
        let index_xml = "<DlcIndex><Package><FileSize val=\"111\" />\
            <UncompressedFileSize val=\"222\" /><IndexFileCRC val=\"333\" />\
            <IndexFileSig val=\"original-sig\" /><Version val=\"1\" />\
            <FileName val=\"4_62:SystemMenus-r489034-ZQF3WHG4.zip\" /></Package>\
            <Package><FileSize val=\"5\" /><FileName val=\"Main:other.zip\" /></Package></DlcIndex>";
        let index_zip = zip_bytes(&[(
            "DLCIndex-v4_69.xml".to_owned(),
            index_xml.as_bytes().to_vec(),
        )])
        .unwrap();
        std::fs::write(
            dlc.join("dlc/DLCIndex-v4_69_UNTROUBLEDVASES_PATCH2-r1.zip"),
            &index_zip,
        )
        .unwrap();
        // Hlavní MasterDLCIndex balíček neuvádí: nepřepíše se.
        let master = zip_bytes(&[(
            "DLCIndex.xml".to_owned(),
            b"<DlcIndex><Package><FileName val=\"Main:DLCIndex-v4_69.zip\" /></Package></DlcIndex>"
                .to_vec(),
        )])
        .unwrap();
        std::fs::write(dlc.join("DLCIndex.zip"), &master).unwrap();

        let files = build_title_screen_mod_from_dlc(Some(&dlc)).unwrap();
        let package = files
            .iter()
            .find(|f| f.path.ends_with("SystemMenus-r489034-ZQF3WHG4.zip"))
            .unwrap();
        let index_override = files
            .iter()
            .find(|f| {
                f.path
                    .to_string_lossy()
                    .replace('\\', "/")
                    .ends_with("dlc/dlc/DLCIndex-v4_69_UNTROUBLEDVASES_PATCH2-r1.zip")
            })
            .expect("override verzovaného indexu");
        let entries = read_zip_entries(&index_override.bytes).unwrap();
        let xml = String::from_utf8(entries[0].1.clone()).unwrap();
        // Velikost v KB, ne v bajtech (klient by jinak
        // viděl balíček tisíckrát větší a nestáhl ho).
        assert!(
            xml.contains(&format!(
                "FileSize val=\"{}\"",
                (package.bytes.len() as u64).div_ceil(1024)
            )),
            "{xml}"
        );
        assert!(
            !xml.contains(&format!("FileSize val=\"{}\"", package.bytes.len())),
            "{xml}"
        );
        // CRC musí být CRC32 položky 0 podle původní
        // konvence indexu: CRC celého sloučeného souboru
        // klient při čisté instalaci odmítl jako
        // DLC mismatch (bugreport 2027-01-02). Podpis
        // zůstává původní, Version +1 kvůli cache.
        assert!(
            xml.contains(&format!(
                "IndexFileCRC val=\"{}\"",
                crate::dlc_check::crc32_bytes(
                    &read_zip_entries(&package.bytes)
                        .unwrap()
                        .iter()
                        .find(|(name, _)| name == "0")
                        .unwrap()
                        .1,
                )
            )),
            "{xml}"
        );
        assert!(!xml.contains("IndexFileCRC val=\"333\""), "{xml}");
        assert!(
            !xml.contains(&format!(
                "IndexFileCRC val=\"{}\"",
                crate::dlc_check::crc32_bytes(&package.bytes)
            )),
            "{xml}"
        );
        assert!(xml.contains("IndexFileSig val=\"original-sig\""), "{xml}");
        assert!(xml.contains("Version val=\"2\""), "{xml}");
        // Ostatní balíčky v indexu se nemění.
        assert!(xml.contains("FileSize val=\"5\""), "{xml}");
        // Master index override nevznikl.
        assert!(
            !files.iter().any(|f| f.path.ends_with("dlc/DLCIndex.zip")),
            "{:?}",
            files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dynamic_system_menus_path_from_operator_index() {
        let dir = std::env::temp_dir().join(format!("eden-title-dynamic-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        // Novější DLC než stará natvrdo cesta.
        let package_path = dlc.join("4_99_Event_ABC/SystemMenus-r500000-XYZ.zip");
        std::fs::create_dir_all(package_path.parent().unwrap()).unwrap();
        std::fs::write(&package_path, fake_original_package()).unwrap();
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        let index_xml = "<DlcIndex><Package><LocalDir name=\"4_99_Event_ABC\" />            <FileSize val=\"1\" /><UncompressedFileSize val=\"2\" />            <IndexFileCRC val=\"3\" />            <FileName val=\"4_99:SystemMenus-r500000-XYZ.zip\" /></Package></DlcIndex>";
        std::fs::write(
            dlc.join("dlc/DLCIndex-v4-70-1-x.zip"),
            zip_bytes(&[("index.xml".to_owned(), index_xml.as_bytes().to_vec())]).unwrap(),
        )
        .unwrap();
        let files = build_title_screen_mod_from_dlc(Some(&dlc)).unwrap();
        let paths: Vec<String> = files
            .iter()
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(
            paths.contains(&"dlc/4_99_Event_ABC/SystemMenus-r500000-XYZ.zip".to_owned()),
            "{paths:?}"
        );
        assert!(
            !paths.iter().any(|path| path.contains("r489034")),
            "stará cesta se nesmí použít: {paths:?}"
        );
        assert!(
            paths.contains(&"dlc/dlc/DLCIndex-v4-70-1-x.zip".to_owned()),
            "{paths:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn system_menus_without_index_record_merges_and_serves() {
        // Scénář z VPS: DLC indexy existují, ale žádný
        // SystemMenus neuvádí; balíček leží jen na disku
        // (víc revizí). Discovery vezme nejvyšší revizi
        // z disku, mod se sloučí a override se servíruje
        // na jeho cestě; override indexy nevzniknou,
        // protože žádný index balíček neuvádí (původní
        // indexy chodí beze změny). Neservírování pak
        // může způsobit jen potlačení event restore
        // politikou `event`, samostatné vypnutí modu
        // nebo vypnuté mody – ne discovery/merge.
        let dir = std::env::temp_dir().join(format!("eden-title-noindex-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        let original = fake_original_package();
        for (folder, name) in [
            ("old", "SystemMenus-r400000-OLD.zip"),
            ("new", "SystemMenus-r489034-NEW.zip"),
        ] {
            let path = dlc.join(folder).join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &original).unwrap();
        }
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        for index_name in ["DLCIndex-v4-69-5-x.zip", "DLCIndex-v4-62-0-x.zip"] {
            let index_xml = "<DlcIndex><Package><LocalDir name=\"new\" />\
                <FileName val=\"Main:Gamescripts-r489034-ABC.zip\" /></Package></DlcIndex>";
            std::fs::write(
                dlc.join("dlc").join(index_name),
                zip_bytes(&[("index.xml".to_owned(), index_xml.as_bytes().to_vec())]).unwrap(),
            )
            .unwrap();
        }
        assert_eq!(
            crate::dlc_tools::discover_system_menus(&dlc),
            crate::dlc_tools::SystemMenusDiscovery::Found {
                relative_path: "new/SystemMenus-r489034-NEW.zip".to_owned(),
                missing_index_paths: vec![],
                from_index: false,
            }
        );
        let mods_dir = dir.join("mods");
        let manager = crate::mods::ModsManager::new(true, mods_dir, dlc.clone());
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == MOD_FOLDER)
            .expect("title screen mod v seznamu");
        assert!(info.valid && info.enabled, "{info:?}");
        assert!(info.blocked_reason.is_none(), "{info:?}");
        assert!(
            info.active_overrides
                .iter()
                .any(|path| path == "new/SystemMenus-r489034-NEW.zip"),
            "{:?}",
            info.active_overrides
        );
        // Žádný override indexu: indexy balíček neuvádějí.
        assert!(
            !info
                .active_overrides
                .iter()
                .any(|path| path.contains("DLCIndex")),
            "{:?}",
            info.active_overrides
        );
        let override_path = manager
            .override_path(Path::new("new/SystemMenus-r489034-NEW.zip"))
            .expect("sloučený override se servíruje");
        let merged = std::fs::read(&override_path).unwrap();
        assert_ne!(merged, original);
        let outer = read_zip_entries(&merged).unwrap();
        assert!(outer.iter().any(|(name, _)| name == "0"));
        let inner = read_zip_entries(&outer.iter().find(|(n, _)| n == "1").unwrap().1).unwrap();
        let names: Vec<&str> = inner.iter().map(|(name, _)| name.as_str()).collect();
        assert!(names.contains(&"welcometoorigin.mnt"), "{names:?}");
        assert!(names.contains(&"titlescreen.mnt"), "{names:?}");
        // Potlačení event restore (politika `event` při
        // aktivním eventu) override schová; po skončení
        // se zase servíruje.
        assert!(manager.set_title_screen_suppressed(true));
        assert!(
            manager
                .override_path(Path::new("new/SystemMenus-r489034-NEW.zip"))
                .is_none()
        );
        assert!(manager.set_title_screen_suppressed(false));
        assert!(
            manager
                .override_path(Path::new("new/SystemMenus-r489034-NEW.zip"))
                .is_some()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_system_menus_revisions_install_highest() {
        // Úplné DLC s mnoha historickými revizemi (jako na
        // VPS, 17 revizí) mod neblokuje: nainstaluje se
        // override nejvyšší revize z nejnovějšího indexu.
        let dir = std::env::temp_dir().join(format!("eden-title-many-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        for (folder, name) in [
            ("old", "SystemMenus-r309073-OLD.zip"),
            ("mid", "SystemMenus-r400000-MID.zip"),
            ("new", "SystemMenus-r489034-NEW.zip"),
        ] {
            let path = dlc.join(folder).join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, fake_original_package()).unwrap();
        }
        std::fs::write(
            dlc.join("DLCIndex-Main.xml"),
            b"<DlcIndex>\
              <Package><FileName val=\"Main:SystemMenus-r309073-OLD.zip\" /></Package>\
              <Package><FileName val=\"Main:SystemMenus-r400000-MID.zip\" /></Package>\
              <Package><FileName val=\"Main:SystemMenus-r489034-NEW.zip\" /></Package>\
              </DlcIndex>",
        )
        .unwrap();
        let mods_dir = dir.join("mods");
        install_title_screen_mod_from_dlc(&mods_dir, Some(&dlc)).unwrap();
        assert!(!mods_dir.join(AMBIGUOUS_MARKER).exists());
        let manager = crate::mods::ModsManager::new(true, mods_dir.clone(), dlc.clone());
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == MOD_FOLDER)
            .expect("title screen mod v seznamu");
        assert!(info.blocked_reason.is_none(), "{info:?}");
        assert!(
            info.active_overrides
                .iter()
                .any(|path| path == "new/SystemMenus-r489034-NEW.zip"),
            "{:?}",
            info.active_overrides
        );
        assert!(
            manager
                .override_path(Path::new("new/SystemMenus-r489034-NEW.zip"))
                .is_some()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_newest_system_menus_merges_existing_revision() {
        // Živě alpha.26: nejnovější index odkazuje na
        // balíček, který v DLC chybí, klient fallback jen
        // s title screen komponentami stáhl, ale title
        // screen se nezobrazil. Teď se sloučí nejnovější
        // existující revize a tentýž sloučený balíček se
        // servíruje i na chybějící cestě z indexu;
        // override indexy vzniknou pro obě revize.
        let dir = std::env::temp_dir().join(format!("eden-title-missing-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        let old_path = dlc.join("old/SystemMenus-r400000-OLD.zip");
        std::fs::create_dir_all(old_path.parent().unwrap()).unwrap();
        std::fs::write(&old_path, fake_original_package()).unwrap();
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        for (index_name, local_dir, basename) in [
            (
                "DLCIndex-v4-69-5-x.zip",
                "new",
                "SystemMenus-r489034-NEW.zip",
            ),
            (
                "DLCIndex-v4-62-0-x.zip",
                "old",
                "SystemMenus-r400000-OLD.zip",
            ),
        ] {
            let index_xml = format!(
                "<DlcIndex><Package><LocalDir name=\"{local_dir}\" />\
                 <FileSize val=\"1\" /><UncompressedFileSize val=\"2\" />\
                 <IndexFileCRC val=\"3\" /><IndexFileSig val=\"sig\" />\
                 <Version val=\"1\" />\
                 <FileName val=\"Main:{basename}\" /></Package></DlcIndex>"
            );
            std::fs::write(
                dlc.join("dlc").join(index_name),
                zip_bytes(&[("index.xml".to_owned(), index_xml.into_bytes())]).unwrap(),
            )
            .unwrap();
        }
        let files = build_title_screen_mod_from_dlc(Some(&dlc)).unwrap();
        let paths: Vec<String> = files
            .iter()
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .collect();
        // Sloučený balíček na existující i chybějící cestě.
        for expected in [
            "dlc/old/SystemMenus-r400000-OLD.zip",
            "dlc/new/SystemMenus-r489034-NEW.zip",
            "dlc/dlc/DLCIndex-v4-69-5-x.zip",
            "dlc/dlc/DLCIndex-v4-62-0-x.zip",
        ] {
            assert!(paths.contains(&expected.to_owned()), "{paths:?}");
        }
        // Oba balíčky jsou sloučené: login menu i položka
        // 0 z původního balíčku zůstaly, title screen je
        // nový. Žádný fallback jen s komponentami.
        for basename in ["SystemMenus-r400000-OLD.zip", "SystemMenus-r489034-NEW.zip"] {
            let package = files.iter().find(|f| f.path.ends_with(basename)).unwrap();
            let outer = read_zip_entries(&package.bytes).unwrap();
            assert!(
                outer.iter().any(|(name, _)| name == "0"),
                "{basename}: chybí položka 0"
            );
            let inner_bytes = &outer.iter().find(|(name, _)| name == "1").unwrap().1;
            let inner = read_zip_entries(inner_bytes).unwrap();
            let names: Vec<&str> = inner.iter().map(|(name, _)| name.as_str()).collect();
            assert!(
                names.contains(&"welcometoorigin.mnt"),
                "{basename}: {names:?}"
            );
            assert!(names.contains(&"titlescreen.mnt"), "{basename}: {names:?}");
            assert!(
                names.contains(&"BSE_EDEN_TitleBackground.rgb"),
                "{basename}: {names:?}"
            );
        }
        // Metadata obou override indexů sedí se
        // sloučeným balíčkem servírovaným na obou
        // cestách: velikost i uncompressed v KB,
        // IndexFileCRC = CRC32 položky 0, Version +1.
        let merged = files
            .iter()
            .find(|f| f.path.ends_with("SystemMenus-r489034-NEW.zip"))
            .unwrap();
        for index_name in ["DLCIndex-v4-69-5-x.zip", "DLCIndex-v4-62-0-x.zip"] {
            let index_override = files.iter().find(|f| f.path.ends_with(index_name)).unwrap();
            let entries = read_zip_entries(&index_override.bytes).unwrap();
            let xml = String::from_utf8(entries[0].1.clone()).unwrap();
            assert!(
                xml.contains(&format!(
                    "FileSize val=\"{}\"",
                    (merged.bytes.len() as u64).div_ceil(1024)
                )),
                "{index_name}: {xml}"
            );
            assert!(
                xml.contains(&format!(
                    "UncompressedFileSize val=\"{}\"",
                    crate::dlc_tools::package_uncompressed_size(&merged.bytes).div_ceil(1024)
                )),
                "{index_name}: {xml}"
            );
            assert!(
                xml.contains(&format!(
                    "IndexFileCRC val=\"{}\"",
                    crate::dlc_tools::package_index_crc(&merged.bytes)
                )),
                "{index_name}: {xml}"
            );
            assert!(xml.contains("Version val=\"2\""), "{index_name}: {xml}");
            assert!(
                xml.contains("IndexFileSig val=\"sig\""),
                "{index_name}: {xml}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);

        // Žádný existující balíček ke sloučení: mod se
        // nezapne místo fallbacku bez ostatních menu.
        let dir = std::env::temp_dir().join(format!("eden-title-none-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        std::fs::create_dir_all(dlc.join("dlc")).unwrap();
        let index_xml = "<DlcIndex><Package><LocalDir name=\"new\" />\
            <FileName val=\"Main:SystemMenus-r489034-NEW.zip\" /></Package></DlcIndex>";
        std::fs::write(
            dlc.join("dlc/DLCIndex-v4-69-5-x.zip"),
            zip_bytes(&[("index.xml".to_owned(), index_xml.as_bytes().to_vec())]).unwrap(),
        )
        .unwrap();
        let err = match build_title_screen_mod_from_dlc(Some(&dlc)) {
            Ok(_) => panic!("mod se bez existujícího balíčku nesmí sestavit"),
            Err(err) => err,
        };
        assert!(err.contains("chybí"), "{err}");
        assert!(err.contains("nezapne"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ambiguous_system_menus_disables_mod_and_reports() {
        let dir =
            std::env::temp_dir().join(format!("eden-title-ambiguous-{}", uuid::Uuid::new_v4()));
        let dlc = dir.join("dlc");
        for (folder, name) in [
            ("a", "SystemMenus-r500000-XYZ.zip"),
            ("b", "SystemMenus-r500000-OLD.zip"),
        ] {
            let path = dlc.join(folder).join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, fake_original_package()).unwrap();
        }
        std::fs::write(
            dlc.join("DLCIndex-Main.xml"),
            b"<DlcIndex>              <Package><FileName val=\"Main:SystemMenus-r500000-XYZ.zip\" /></Package>              <Package><FileName val=\"Main:SystemMenus-r500000-OLD.zip\" /></Package>              </DlcIndex>",
        )
        .unwrap();
        let mods_dir = dir.join("mods");
        // Nejdřív platná instalace bez DLC, pak DLC se shodou
        // nejvyšší revize na dvou cestách:
        // mod se musí přestat servírovat a důvod být vidět.
        install_title_screen_mod(&mods_dir).unwrap();
        let err = install_title_screen_mod_from_dlc(&mods_dir, Some(&dlc)).unwrap_err();
        assert!(err.contains("nejednoznačný"), "{err}");
        assert!(mods_dir.join(AMBIGUOUS_MARKER).is_file());
        let manager = crate::mods::ModsManager::new(true, mods_dir.clone(), dlc.clone());
        let snapshot = manager.snapshot();
        let info = snapshot
            .mods
            .iter()
            .find(|m| m.folder == MOD_FOLDER)
            .expect("title screen mod v seznamu");
        assert!(info.blocked_reason.is_some(), "{info:?}");
        assert!(
            info.active_overrides.is_empty(),
            "{:?}",
            info.active_overrides
        );
        assert!(
            manager
                .override_path(Path::new(SYSTEM_MENUS_PACKAGE))
                .is_none()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_writes_mod_enabled_and_serving() {
        let dir =
            std::env::temp_dir().join(format!("eden-title-screen-mod-{}", uuid::Uuid::new_v4()));
        let (mod_dir, count) = install_title_screen_mod(&dir).unwrap();
        assert!(count > 10);
        assert!(mod_dir.join("mod.toml").is_file());
        // Zapnuté mods: mod je platný, zapnutý a servíruje se.
        let manager = crate::mods::ModsManager::new(true, dir.clone(), dir.join("dlc"));
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mods.len(), 1);
        let info = &snapshot.mods[0];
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
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn merge_regenerates_bgrm_and_rejects_empty_bgrm() {
        let original = fake_original_package();
        let (package, _, merged) = build_override_package(Some(&original)).unwrap();
        assert!(merged);
        assert_eq!(package_is_merged(&package), Some(true));
        let outer = read_zip_entry_list(&package).unwrap();
        assert_eq!(outer[0].name, "0");
        // BGrm se regeneruje pro nový obsah, pořadí 0/1 zůstává.
        assert!(parse_bgrm(&outer[0].bytes).is_ok());
        assert_ne!(outer[0].bytes, b"bgrm-index");
        assert_eq!(outer[1].name, "1");
        // Prázdná položka 0 = fallback, ne sloučený balíček.
        let inner = zip_bytes(&[("welcometoorigin.mnt".to_owned(), b"login".to_vec())]).unwrap();
        let bad = zip_bytes(&[("0".to_owned(), Vec::new()), ("1".to_owned(), inner)]).unwrap();
        let (package, _, merged) = build_override_package(Some(&bad)).unwrap();
        assert!(!merged);
        assert_eq!(package_is_merged(&package), Some(false));
    }
}
