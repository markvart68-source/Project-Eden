//! Avatary hráčů.
//!
//! Hráč si avatar nahraje v user dashboardu; ukládá se do
//! `data/<mayhemId>/avatar.<ext>`, takže ho zálohy dat vezmou
//! automaticky. Servíruje ho `GET /avatar/<mayhemId>` jako čtvercové PNG
//! ve velikostech [`AVATAR_SIZES`] (`?size=`), výchozí
//! avatar je PNG s iniciálou
//! (viz [`crate::routes::avatar`]); hernímu klientovi se adresa
//! avatar služby přepisuje na tento server v directions
//! (`avatars.url`) a ClientConfig (`OriginAvatarsUrl`), místo
//! původního EA Origin (`m.avatar.dm.origin.com`), kde naši
//! hráči neexistují. Vypnout jde přes `avatars_enabled = false`
//! v konfiguraci – pak se adresy nechají původní a endpoint
//! vrací 404.
//!
//! Přesný formát cesty, jakou herní klient avatar vyžádá,
//! zatím neznáme (ověří se až při reálném testu s klientem);
//! catch-all routa pod `/avatar/` proto každou takovou cestu
//! zaloguje a pokusí se z ní vytáhnout ID hráče.

use std::path::{Path, PathBuf};

/// Max. velikost nahraného avataru (1 MiB).
pub const MAX_AVATAR_BYTES: usize = 1_048_576;

/// Podporované formáty avataru (podle magic bytes, ne přípony).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarKind {
    Png,
    Jpeg,
    WebP,
}

impl AvatarKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::WebP => "webp",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::WebP => "image/webp",
        }
    }

    const ALL: [Self; 3] = [Self::Png, Self::Jpeg, Self::WebP];
}

/// Rozpozná formát obrázku podle magic bytes. Přípona ani
/// deklarovaný Content-Type se nekontrolují – rozhoduje obsah,
/// takže přejmenovaný neobrázek neprojde.
pub fn detect_kind(bytes: &[u8]) -> Option<AvatarKind> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some(AvatarKind::Png)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(AvatarKind::Jpeg)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(AvatarKind::WebP)
    } else {
        None
    }
}

/// MayhemId smí do cesty na disku, jen když je bezpečné
/// (žádné `..`, lomítka apod.). Jedna validace pro celý
/// server je v [`crate::mayhem_id`].
pub fn safe_mayhem_id(id: &str) -> bool {
    crate::mayhem_id::is_valid_mayhem_id(id)
}

fn avatar_file(data_directory: &Path, mayhem_id: &str, kind: AvatarKind) -> PathBuf {
    crate::mayhem_id::player_dir(data_directory, mayhem_id)
        .map(|dir| dir.join(format!("avatar.{}", kind.extension())))
        .unwrap_or_default()
}

/// Existující avatar hráče na disku, pokud nějaký má.
pub fn existing_avatar(data_directory: &Path, mayhem_id: &str) -> Option<(PathBuf, AvatarKind)> {
    if !safe_mayhem_id(mayhem_id) {
        return None;
    }
    AvatarKind::ALL.into_iter().find_map(|kind| {
        let path = avatar_file(data_directory, mayhem_id, kind);
        path.is_file().then_some((path, kind))
    })
}

pub fn has_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    existing_avatar(data_directory, mayhem_id).is_some()
}

#[derive(Debug, thiserror::Error)]
pub enum AvatarError {
    #[error("avatar je prázdný")]
    Empty,
    #[error("avatar je větší než {MAX_AVATAR_BYTES} bajtů")]
    TooLarge,
    #[error("nepodporovaný formát avataru (jen PNG, JPEG nebo WebP)")]
    UnsupportedFormat,
    #[error("neplatné MayhemId")]
    InvalidId,
    #[error("uložení avataru selhalo: {0}")]
    Io(#[from] std::io::Error),
}

/// Ověří a uloží avatar hráče. Předchozí avatar (i v jiném
/// formátu) se nahradí; zápis jde přes dočasný soubor, aby
/// přerušený upload nenechal poškozený obrázek.
pub fn store_avatar(
    data_directory: &Path,
    mayhem_id: &str,
    bytes: &[u8],
) -> Result<AvatarKind, AvatarError> {
    if !safe_mayhem_id(mayhem_id) {
        return Err(AvatarError::InvalidId);
    }
    if bytes.is_empty() {
        return Err(AvatarError::Empty);
    }
    if bytes.len() > MAX_AVATAR_BYTES {
        return Err(AvatarError::TooLarge);
    }
    let kind = detect_kind(bytes).ok_or(AvatarError::UnsupportedFormat)?;
    let dir =
        crate::mayhem_id::player_dir(data_directory, mayhem_id).ok_or(AvatarError::InvalidId)?;
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join("avatar.upload.tmp");
    std::fs::write(&tmp, bytes)?;
    let target = avatar_file(data_directory, mayhem_id, kind);
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    // Starý avatar v jiném formátu by jinak zůstal a mohl
    // se servírovat místo nového.
    for other in AvatarKind::ALL {
        if other != kind {
            let _ = std::fs::remove_file(avatar_file(data_directory, mayhem_id, other));
        }
    }
    Ok(kind)
}

/// Smaže avatar hráče (všechny formáty). Vrací, jestli nějaký
/// existoval.
pub fn delete_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    if !safe_mayhem_id(mayhem_id) {
        return false;
    }
    let mut removed = false;
    for kind in AvatarKind::ALL {
        if std::fs::remove_file(avatar_file(data_directory, mayhem_id, kind)).is_ok() {
            removed = true;
        }
    }
    removed
}

/// Velikosti (strana čtverce v px), ve kterých se avatar
/// servíruje jako PNG. Požadovaná velikost (`?size=` nebo
/// segment cesty typu `128x128`) se zaokrouhlí na nejbližší
/// z nich, aby cache i klient dostávali jen pár variant.
pub const AVATAR_SIZES: [u32; 5] = [32, 64, 128, 256, 512];

/// Výchozí velikost avataru bez udané `size`.
pub const DEFAULT_AVATAR_SIZE: u32 = 256;

/// Nejbližší podporovaná velikost avataru.
pub fn normalize_avatar_size(requested: Option<u32>) -> u32 {
    let Some(requested) = requested.filter(|size| *size > 0) else {
        return DEFAULT_AVATAR_SIZE;
    };
    AVATAR_SIZES
        .into_iter()
        .min_by_key(|size| size.abs_diff(requested))
        .unwrap_or(DEFAULT_AVATAR_SIZE)
}

/// Nahraný PNG avatar jako čtvercové PNG o dané straně:
/// středový ořez na čtverec a převzorkování (průměr plochy
/// při zmenšování, nejbližší soused při zvětšování).
/// `None`, když PNG neumíme dekódovat (jiný než 8bit
/// RGB/RGBA neprokládaný formát, obří rozměry) – volající
/// pak servíruje původní soubor beze změny. JPEG/WebP se
/// bez další závislosti dekódovat nedají a servírují se
/// vždy v původní podobě.
pub fn square_png(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    // Rozměry z IHDR ještě před dekódováním: 1 MiB upload
    // by jinak mohl deklarovat obří plátno (dekompresní
    // bomba v paměti).
    if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return None;
    }
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return None;
    }
    let image = crate::title_screen_mod::decode_png(bytes).ok()?;
    let side = image.width.min(image.height);
    let offset_x = (image.width - side) / 2;
    let offset_y = (image.height - side) / 2;
    let mut out = crate::town_viewer_dlc::RgbaImage {
        width: size,
        height: size,
        pixels: vec![0; (size * size * 4) as usize],
    };
    for y in 0..size {
        // Zdrojový interval řádku v ořezaném čtverci.
        let src_y0 = y * side / size;
        let src_y1 = (((y + 1) * side).div_ceil(size)).max(src_y0 + 1).min(side);
        for x in 0..size {
            let src_x0 = x * side / size;
            let src_x1 = (((x + 1) * side).div_ceil(size)).max(src_x0 + 1).min(side);
            let mut sums = [0u64; 4];
            let mut count = 0u64;
            for sy in src_y0..src_y1 {
                for sx in src_x0..src_x1 {
                    let src = (((offset_y + sy) * image.width + offset_x + sx) * 4) as usize;
                    for (channel, sum) in sums.iter_mut().enumerate() {
                        *sum += u64::from(image.pixels[src + channel]);
                    }
                    count += 1;
                }
            }
            let dst = ((y * size + x) * 4) as usize;
            for (channel, sum) in sums.iter().enumerate() {
                out.pixels[dst + channel] = (sum / count.max(1)) as u8;
            }
        }
    }
    Some(crate::town_viewer_dlc::encode_png(&out))
}

/// Barva pozadí výchozího avataru (deterministicky podle
/// jména, stejná paleta jako dřívější SVG).
fn default_avatar_color(name: &str) -> [u8; 3] {
    let mut hash: u32 = 5381;
    for byte in name.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(u32::from(byte));
    }
    const COLORS: [[u8; 3]; 8] = [
        [0x2e, 0x7d, 0x32],
        [0x15, 0x65, 0xc0],
        [0x6a, 0x1b, 0x9a],
        [0xad, 0x14, 0x57],
        [0xef, 0x6c, 0x00],
        [0x00, 0x83, 0x8f],
        [0x4e, 0x34, 0x2e],
        [0x37, 0x47, 0x4f],
    ];
    COLORS[(hash as usize) % COLORS.len()]
}

/// Bitmapové písmo 5x7 pro iniciálu výchozího avataru
/// (A–Z, 0–9, jinak `?`). Řádky shora dolů, `#` = pixel.
fn glyph(initial: char) -> [&'static str; 7] {
    match initial {
        'A' => [
            ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
        'B' => [
            "####.", "#...#", "#...#", "####.", "#...#", "#...#", "####.",
        ],
        'C' => [
            ".####", "#....", "#....", "#....", "#....", "#....", ".####",
        ],
        'D' => [
            "####.", "#...#", "#...#", "#...#", "#...#", "#...#", "####.",
        ],
        'E' => [
            "#####", "#....", "#....", "####.", "#....", "#....", "#####",
        ],
        'F' => [
            "#####", "#....", "#....", "####.", "#....", "#....", "#....",
        ],
        'G' => [
            ".####", "#....", "#....", "#.###", "#...#", "#...#", ".###.",
        ],
        'H' => [
            "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
        ],
        'I' => [
            ".###.", "..#..", "..#..", "..#..", "..#..", "..#..", ".###.",
        ],
        'J' => [
            "..###", "...#.", "...#.", "...#.", "...#.", "#..#.", ".##..",
        ],
        'K' => [
            "#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#",
        ],
        'L' => [
            "#....", "#....", "#....", "#....", "#....", "#....", "#####",
        ],
        'M' => [
            "#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#",
        ],
        'N' => [
            "#...#", "##..#", "#.#.#", "#..##", "#...#", "#...#", "#...#",
        ],
        'O' => [
            ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
        'P' => [
            "####.", "#...#", "#...#", "####.", "#....", "#....", "#....",
        ],
        'Q' => [
            ".###.", "#...#", "#...#", "#...#", "#.#.#", "#..#.", ".##.#",
        ],
        'R' => [
            "####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#",
        ],
        'S' => [
            ".####", "#....", "#....", ".###.", "....#", "....#", "####.",
        ],
        'T' => [
            "#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#..",
        ],
        'U' => [
            "#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
        ],
        'V' => [
            "#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#..",
        ],
        'W' => [
            "#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#",
        ],
        'X' => [
            "#...#", ".#.#.", "..#..", "..#..", "..#..", ".#.#.", "#...#",
        ],
        'Y' => [
            "#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#..",
        ],
        'Z' => [
            "#####", "....#", "...#.", "..#..", ".#...", "#....", "#####",
        ],
        '0' => [
            ".###.", "#..##", "#.#.#", "##..#", "#...#", "#...#", ".###.",
        ],
        '1' => [
            "..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###.",
        ],
        '2' => [
            ".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####",
        ],
        '3' => [
            "####.", "....#", "....#", ".###.", "....#", "....#", "####.",
        ],
        '4' => [
            "...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#.",
        ],
        '5' => [
            "#####", "#....", "####.", "....#", "....#", "#...#", ".###.",
        ],
        '6' => [
            ".###.", "#....", "#....", "####.", "#...#", "#...#", ".###.",
        ],
        '7' => [
            "#####", "....#", "...#.", "..#..", "..#..", "..#..", "..#..",
        ],
        '8' => [
            ".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###.",
        ],
        '9' => [
            ".###.", "#...#", "#...#", ".####", "....#", "....#", ".###.",
        ],
        _ => [
            ".###.", "#...#", "....#", "...#.", "..#..", ".....", "..#..",
        ],
    }
}

/// Výchozí avatar pro hráče bez vlastního obrázku: čtvercové
/// PNG s počátečním písmenem jména na barevném pozadí
/// (barva deterministicky podle jména). Dřív SVG – herní
/// klient ale čeká rastrový obrázek, PNG mu sedí líp.
/// Hra i dashboard tak nikdy neukážou rozbitý obrázek.
pub fn default_avatar_png(username: Option<&str>, size: u32) -> Vec<u8> {
    let name = username.unwrap_or("").trim();
    // Diakritika se složí na základní písmeno bitmapového
    // fontu (Š -> S), zbytek mimo A-Z/0-9 je otazník.
    let initial = name
        .chars()
        .next()
        .map(|c| {
            let upper = c.to_uppercase().next().unwrap_or('?');
            match upper {
                'Á' | 'À' | 'Â' | 'Ä' => 'A',
                'Č' | 'Ć' => 'C',
                'Ď' => 'D',
                'É' | 'Ě' | 'È' | 'Ê' | 'Ë' => 'E',
                'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
                'Ľ' | 'Ĺ' => 'L',
                'Ň' | 'Ń' => 'N',
                'Ó' | 'Ò' | 'Ô' | 'Ö' => 'O',
                'Ŕ' | 'Ř' => 'R',
                'Š' | 'Ś' => 'S',
                'Ť' => 'T',
                'Ú' | 'Ù' | 'Û' | 'Ü' | 'Ů' => 'U',
                'Ý' => 'Y',
                'Ž' | 'Ź' | 'Ż' => 'Z',
                other => other,
            }
        })
        .unwrap_or('?');
    let color = default_avatar_color(name);
    let size = size.max(8);
    let mut image = crate::town_viewer_dlc::RgbaImage {
        width: size,
        height: size,
        pixels: vec![0; (size * size * 4) as usize],
    };
    for pixel in image.pixels.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[color[0], color[1], color[2], 255]);
    }
    // Iniciála bíle, výška ~55 % strany, vycentrovaná.
    let glyph = glyph(initial);
    let glyph_h = (size * 55 / 100).max(7);
    let glyph_w = glyph_h * 5 / 7;
    let origin_x = (size - glyph_w) / 2;
    let origin_y = (size - glyph_h) / 2;
    for y in 0..glyph_h {
        let row = glyph[(y * 7 / glyph_h) as usize];
        for x in 0..glyph_w {
            if row.as_bytes()[(x * 5 / glyph_w.max(1)) as usize] == b'#' {
                let dst = (((origin_y + y) * size + origin_x + x) * 4) as usize;
                image.pixels[dst..dst + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
    }
    crate::town_viewer_dlc::encode_png(&image)
}

/// Kandidáti na ID hráče z cesty/query požadavku herního
/// klienta: souvislé číselné řady, nejdelší první (MayhemId
/// má 16 číslic, UserId 13; rozměry typu `128x128` jsou
/// krátké a skončí vzadu). Řady kratší než 6 číslic se
/// ignorují. Volající kandidáty ověří proti databázi.
pub fn id_candidates(text: &str) -> Vec<String> {
    let mut candidates: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in text.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else {
            if current.len() >= 6 && !candidates.contains(&current) {
                candidates.push(current.clone());
            }
            current.clear();
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.len()));
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-png";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0rest-of-jpeg";
    const WEBP: &[u8] = b"RIFF\x10\x00\x00\x00WEBPrest";

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-avatar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn detect_kind_by_magic_bytes() {
        assert_eq!(detect_kind(PNG), Some(AvatarKind::Png));
        assert_eq!(detect_kind(JPEG), Some(AvatarKind::Jpeg));
        assert_eq!(detect_kind(WEBP), Some(AvatarKind::WebP));
        // Přejmenovaný text / GIF / prázdno neprojde.
        assert_eq!(detect_kind(b"GIF89a...."), None);
        assert_eq!(detect_kind(b"not an image"), None);
        assert_eq!(detect_kind(b""), None);
        assert_eq!(detect_kind(b"RIFF\x10\x00\x00\x00WAVE"), None);
    }

    #[test]
    fn store_replace_and_delete_avatar() {
        let dir = temp_dir();
        assert!(!has_avatar(&dir, "111"));
        assert_eq!(store_avatar(&dir, "111", PNG).unwrap(), AvatarKind::Png);
        assert!(has_avatar(&dir, "111"));
        let (path, kind) = existing_avatar(&dir, "111").unwrap();
        assert_eq!(kind, AvatarKind::Png);
        assert_eq!(std::fs::read(&path).unwrap(), PNG);

        // Nový formát nahradí starý soubor, nezůstanou oba.
        assert_eq!(store_avatar(&dir, "111", JPEG).unwrap(), AvatarKind::Jpeg);
        assert!(!dir.join("111/avatar.png").exists());
        assert!(dir.join("111/avatar.jpg").exists());

        assert!(delete_avatar(&dir, "111"));
        assert!(!has_avatar(&dir, "111"));
        assert!(!delete_avatar(&dir, "111"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn store_avatar_validates_size_format_and_id() {
        let dir = temp_dir();
        assert!(matches!(
            store_avatar(&dir, "111", b""),
            Err(AvatarError::Empty)
        ));
        let big = vec![0u8; MAX_AVATAR_BYTES + 1];
        assert!(matches!(
            store_avatar(&dir, "111", &big),
            Err(AvatarError::TooLarge)
        ));
        assert!(matches!(
            store_avatar(&dir, "111", b"plain text"),
            Err(AvatarError::UnsupportedFormat)
        ));
        assert!(matches!(
            store_avatar(&dir, "../evil", PNG),
            Err(AvatarError::InvalidId)
        ));
        assert!(!has_avatar(&dir, "111"));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn default_avatar_png_is_square_png_with_initial() {
        let png = default_avatar_png(Some("homer"), 128);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[16..20], &128u32.to_be_bytes());
        assert_eq!(&png[20..24], &128u32.to_be_bytes());
        // Stejné jméno = stejný obrázek, jiné jméno jiný.
        assert_eq!(png, default_avatar_png(Some("homer"), 128));
        assert_ne!(png, default_avatar_png(Some("Bart"), 128));
        // Bez jména i s diakritikou vznikne platné PNG.
        assert!(default_avatar_png(None, 64).starts_with(b"\x89PNG"));
        assert!(default_avatar_png(Some("Šimon"), 64).starts_with(b"\x89PNG"));
        assert_eq!(normalize_avatar_size(None), 256);
        assert_eq!(normalize_avatar_size(Some(100)), 128);
        assert_eq!(normalize_avatar_size(Some(10_000)), 512);
        assert_eq!(normalize_avatar_size(Some(0)), 256);
    }

    #[test]
    fn square_png_crops_and_resizes() {
        // 4x2 RGBA obrázek: levá polovina červená, pravá modrá.
        let mut pixels = Vec::new();
        for _y in 0..2 {
            for x in 0..4 {
                pixels.extend_from_slice(if x < 2 {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        let image = crate::town_viewer_dlc::RgbaImage {
            width: 4,
            height: 2,
            pixels,
        };
        let png = crate::town_viewer_dlc::encode_png(&image);
        // Středový ořez 2x2 (sloupec 1 červený, 2 modrý),
        // zmenšeno na 32x32.
        let square = square_png(&png, 32).unwrap();
        let decoded = crate::title_screen_mod::decode_png(&square).unwrap();
        assert_eq!((decoded.width, decoded.height), (32, 32));
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);
        let right = (31 * 4) as usize;
        assert_eq!(&decoded.pixels[right..right + 4], &[0, 0, 255, 255]);
        // Nedekódovatelné / ne-PNG vstupy vrací None.
        assert!(square_png(b"not a png", 32).is_none());
        assert!(square_png(JPEG, 32).is_none());
    }

    #[test]
    fn id_candidates_prefers_longest_digit_run() {
        let candidates = id_candidates("/avatar/128x128/3042000000000001.png?size=64");
        assert_eq!(candidates, vec!["3042000000000001".to_owned()]);
        let candidates = id_candidates("/1000000000001/persona/3042000000000002");
        assert_eq!(
            candidates,
            vec!["3042000000000002".to_owned(), "1000000000001".to_owned()]
        );
        assert!(id_candidates("/avatar/default.png").is_empty());
    }
}
