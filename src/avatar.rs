//! Avatary hráčů.
//!
//! Hráč si avatar nahraje v user dashboardu; ukládá se do
//! `data/<mayhemId>/avatar.<ext>`, takže ho zálohy dat vezmou
//! automaticky. Servíruje ho `GET /avatar/<mayhemId>` jako čtvercové PNG
//! ve velikostech [`AVATAR_SIZES`] (`?size=`), výchozí
//! avatar je PNG s iniciálou
//! (viz [`crate::routes::avatar`]); hernímu klientovi se adresa
//! avatar služby přepisuje na kořen tohoto serveru v directions
//! (`avatars.url`) a ClientConfig (`OriginAvatarsUrl`), místo
//! původního EA Origin (`m.avatar.dm.origin.com`), kde naši
//! hráči neexistují. Klient si k základu sám přidá
//! `/avatar/user/<id>/avatars?size=…`, kde klient čeká XML
//! seznam avatarů s odkazem na `/avatar/user/<id>/avatar.jpg`
//! (dvoufázový Origin protokol, viz [`crate::routes::avatar`]);
//! legacy dvojitá cesta `/avatar/avatar/user/<id>/avatars`
//! ze starších základen se obsluhuje taky. Vypnout jde přes `avatars_enabled = false`
//! v konfiguraci – pak se adresy nechají původní a endpoint
//! vrací 404.
//!
//! Nahrané PNG/JPEG/WebP se dekódují na serveru a vždy se
//! servírují jako čtvercové PNG o požadované straně; když
//! dekódování selže, servíruje se výchozí PNG, nikdy původní
//! soubor (klient progresivní JPEG v jiném než čtvercovém
//! rozměru ve hře nezobrazil).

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

fn pending_avatar_file(data_directory: &Path, mayhem_id: &str, kind: AvatarKind) -> PathBuf {
    crate::mayhem_id::player_dir(data_directory, mayhem_id)
        .map(|dir| dir.join(format!("avatar.pending.{}", kind.extension())))
        .unwrap_or_default()
}

/// Avatar čekající na moderaci (veřejný režim), pokud
/// nějaký je. Neservíruje se hráčům, jen moderátorovi
/// jako náhled.
pub fn existing_pending_avatar(
    data_directory: &Path,
    mayhem_id: &str,
) -> Option<(PathBuf, AvatarKind)> {
    if !safe_mayhem_id(mayhem_id) {
        return None;
    }
    AvatarKind::ALL.into_iter().find_map(|kind| {
        let path = pending_avatar_file(data_directory, mayhem_id, kind);
        path.is_file().then_some((path, kind))
    })
}

pub fn has_pending_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    existing_pending_avatar(data_directory, mayhem_id).is_some()
}

/// Uloží avatar do moderace (`avatar.pending.<ext>`);
/// schválený avatar zůstává beze změny, dokud moderátor
/// pending neschválí. Validace jako [`store_avatar`].
pub fn store_pending_avatar(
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
    let tmp = dir.join("avatar.pending.upload.tmp");
    std::fs::write(&tmp, bytes)?;
    let target = pending_avatar_file(data_directory, mayhem_id, kind);
    if let Err(err) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    for other in AvatarKind::ALL {
        if other != kind {
            let _ = std::fs::remove_file(pending_avatar_file(data_directory, mayhem_id, other));
        }
    }
    Ok(kind)
}

/// Schválí pending avatar: přesune ho na místo schváleného
/// (starý schválený v jiném formátu smaže). Vrací false,
/// když žádný pending avatar není.
pub fn approve_pending_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    let Some((path, kind)) = existing_pending_avatar(data_directory, mayhem_id) else {
        return false;
    };
    let target = avatar_file(data_directory, mayhem_id, kind);
    if std::fs::rename(&path, &target).is_err() {
        // Přesun mezi souborovými systémy apod.: kopie+smazání.
        if std::fs::copy(&path, &target).is_err() {
            return false;
        }
        let _ = std::fs::remove_file(&path);
    }
    for other in AvatarKind::ALL {
        if other != kind {
            let _ = std::fs::remove_file(avatar_file(data_directory, mayhem_id, other));
            let _ = std::fs::remove_file(pending_avatar_file(data_directory, mayhem_id, other));
        }
    }
    true
}

/// Smaže pending avatar (všechny formáty).
pub fn delete_pending_avatar(data_directory: &Path, mayhem_id: &str) -> bool {
    if !safe_mayhem_id(mayhem_id) {
        return false;
    }
    let mut removed = false;
    for kind in AvatarKind::ALL {
        if std::fs::remove_file(pending_avatar_file(data_directory, mayhem_id, kind)).is_ok() {
            removed = true;
        }
    }
    removed
}

/// Jde avatar skutečně dekódovat v bezpečných limitech
/// rozměrů? Ve veřejném režimu se nedekódovatelný upload
/// odmítá rovnou (moderátor by viděl jen výchozí obrázek).
pub fn avatar_decodable(bytes: &[u8]) -> bool {
    detect_kind(bytes).is_some_and(|kind| decode_avatar(bytes, kind).is_some())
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

/// Podporovaná velikost avataru pro požadavek klienta.
/// Malé hodnoty 1–5 nejsou pixely, ale výčtové velikosti
/// Origin avatar služby (živý klient posílá `?size=1`):
/// mapují se po řadě na [`AVATAR_SIZES`], takže `size=1`
/// je nejmenší 32 px, ne 1 px. Větší hodnoty jsou pixely
/// a zaokrouhlí se na nejbližší podporovanou stranu.
pub fn normalize_avatar_size(requested: Option<u32>) -> u32 {
    let Some(requested) = requested.filter(|size| *size > 0) else {
        return DEFAULT_AVATAR_SIZE;
    };
    if requested <= AVATAR_SIZES.len() as u32 {
        return AVATAR_SIZES[(requested - 1) as usize];
    }
    AVATAR_SIZES
        .into_iter()
        .min_by_key(|size| size.abs_diff(requested))
        .unwrap_or(DEFAULT_AVATAR_SIZE)
}

/// Max. strana nahraného avataru po dekódování; větší
/// obrázky se neservírují (dekompresní bomba v paměti:
/// 1 MiB upload by jinak mohl deklarovat obří plátno).
const MAX_AVATAR_DIMENSION: u32 = 4096;
/// Max. počet pixelů nahraného avataru po dekódování.
const MAX_AVATAR_PIXELS: u64 = 16_777_216;

fn avatar_dimensions_ok(width: u32, height: u32) -> bool {
    width > 0
        && height > 0
        && width <= MAX_AVATAR_DIMENSION
        && height <= MAX_AVATAR_DIMENSION
        && u64::from(width) * u64::from(height) <= MAX_AVATAR_PIXELS
}

/// Dekódovaný avatar jako RGBA obrázek, `None` při
/// nepodporovaném kódování, poškozených datech nebo
/// překročení limitů rozměrů.
fn decode_avatar(bytes: &[u8], kind: AvatarKind) -> Option<crate::town_viewer_dlc::RgbaImage> {
    match kind {
        AvatarKind::Png => {
            // Rozměry z IHDR ještě před dekódováním.
            if bytes.len() < 24 || &bytes[12..16] != b"IHDR" {
                return None;
            }
            let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
            let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
            if !avatar_dimensions_ok(width, height) {
                return None;
            }
            let image = crate::title_screen_mod::decode_png(bytes).ok()?;
            (image.width == width && image.height == height).then_some(image)
        }
        AvatarKind::Jpeg => {
            // Čistě Rust dekodér bez SIMD features; unsafe
            // cesty se navíc vypínají volbou, aby se
            // neporušilo forbid(unsafe_code) projektu.
            // Progresivní JPEG (SOF2) dekóduje stejně jako
            // baseline.
            use zune_jpeg::zune_core::{
                bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions,
            };
            let options = DecoderOptions::default()
                .jpeg_set_out_colorspace(ColorSpace::RGBA)
                .set_max_width(MAX_AVATAR_DIMENSION as usize)
                .set_max_height(MAX_AVATAR_DIMENSION as usize)
                .set_use_unsafe(false);
            let mut decoder =
                zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
            decoder.decode_headers().ok()?;
            let info = decoder.info()?;
            let (width, height) = (u32::from(info.width), u32::from(info.height));
            if !avatar_dimensions_ok(width, height) {
                return None;
            }
            let pixels = decoder.decode().ok()?;
            let expected = (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?;
            (pixels.len() == expected).then_some(crate::town_viewer_dlc::RgbaImage {
                width,
                height,
                pixels,
            })
        }
        AvatarKind::WebP => {
            // Čistě Rust dekodér (image-rs), lossy i lossless,
            // animovaný WebP dá první snímek.
            let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
            let (width, height) = decoder.dimensions();
            if !avatar_dimensions_ok(width, height) {
                return None;
            }
            let has_alpha = decoder.has_alpha();
            let mut raw = vec![0; decoder.output_buffer_size()?];
            decoder.read_image(&mut raw).ok()?;
            let pixels = if has_alpha {
                raw
            } else {
                // RGB -> RGBA s neprůhlednou alfou.
                let mut rgba = Vec::with_capacity(raw.len() / 3 * 4);
                for rgb in raw.as_chunks::<3>().0 {
                    rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
                }
                rgba
            };
            let expected = (width as usize)
                .checked_mul(height as usize)?
                .checked_mul(4)?;
            (pixels.len() == expected).then_some(crate::town_viewer_dlc::RgbaImage {
                width,
                height,
                pixels,
            })
        }
    }
}

/// Středový ořez dekódovaného obrázku na čtverec a
/// převzorkování na danou stranu (průměr plochy při
/// zmenšování, nejbližší soused při zvětšování), zakódované
/// jako PNG.
fn square_rgba_png(image: &crate::town_viewer_dlc::RgbaImage, size: u32) -> Vec<u8> {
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
    crate::town_viewer_dlc::encode_png(&out)
}

/// Nahraný avatar (PNG/JPEG/WebP) jako čtvercové PNG o dané
/// straně. `None`, když obrázek neumíme dekódovat
/// (nepodporované kódování, poškozená data, obří rozměry) –
/// volající pak servíruje výchozí PNG, nikdy původní soubor.
pub fn square_avatar_png(bytes: &[u8], kind: AvatarKind, size: u32) -> Option<Vec<u8>> {
    let image = decode_avatar(bytes, kind)?;
    Some(square_rgba_png(&image, size))
}

/// Nahraný PNG avatar jako čtvercové PNG o dané straně
/// (zkratka pro [`square_avatar_png`] s PNG vstupem).
pub fn square_png(bytes: &[u8], size: u32) -> Option<Vec<u8>> {
    square_avatar_png(bytes, AvatarKind::Png, size)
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
    fn normalize_avatar_size_maps_origin_enum() {
        // Origin výčtové velikosti, ne pixely: živý klient
        // posílá ?size=1 a čeká nejmenší avatar, ne 1 px.
        assert_eq!(normalize_avatar_size(Some(1)), 32);
        assert_eq!(normalize_avatar_size(Some(2)), 64);
        assert_eq!(normalize_avatar_size(Some(3)), 128);
        assert_eq!(normalize_avatar_size(Some(4)), 256);
        assert_eq!(normalize_avatar_size(Some(5)), 512);
        // Pixely se dál zaokrouhlují na nejbližší stranu.
        assert_eq!(normalize_avatar_size(Some(64)), 64);
        assert_eq!(normalize_avatar_size(Some(100)), 128);
    }

    fn decode_fixture(base64: &str) -> Vec<u8> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD
            .decode(base64)
            .unwrap()
    }

    #[test]
    fn square_avatar_png_decodes_progressive_jpeg_and_webp() {
        // 8x4 obrázek, levá polovina červená, pravá modrá;
        // středový ořez 4x4 má vlevo červenou, vpravo modrou.
        // Progresivní JPEG (SOF2) jako nahraný avatar z VPS,
        // který klient v původní podobě nezobrazil.
        let jpeg = decode_fixture(
            "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAIBAQEBAQIBAQECAgICAgQDAgICAgUEBAMEBgUGBgYFBgYGBwkIBgcJBwYGCAsICQoKCgoKBggLDAsKDAkKCgr/2wBDAQICAgICAgUDAwUKBwYHCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgr/wgARCAAEAAgDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAj/xAAVAQEBAAAAAAAAAAAAAAAAAAAGCP/aAAwDAQACEAMQAAABmgVSg//EABUQAQEAAAAAAAAAAAAAAAAAAAAG/9oACAEBAAEFAqp//8QAGhEAAAcAAAAAAAAAAAAAAAAAAAMEBzeDs//aAAgBAwEBPwF35EW15Fj/xAAaEQAABwAAAAAAAAAAAAAAAAAAAwQHN4Oz/9oACAECAQE/AWSjFBbsYP/EABcQAAMBAAAAAAAAAAAAAAAAAAADgsH/2gAIAQEABj8CRWH/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/IX//2gAMAwEAAgADAAAAEAP/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAEDAQE/ED3/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAECAQE/EDf/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/EAf/2Q==",
        );
        assert_eq!(detect_kind(&jpeg), Some(AvatarKind::Jpeg));
        let square = square_avatar_png(&jpeg, AvatarKind::Jpeg, 32).unwrap();
        let decoded = crate::title_screen_mod::decode_png(&square).unwrap();
        assert_eq!((decoded.width, decoded.height), (32, 32));
        // JPEG je ztrátový, barvy jen přibližně.
        assert!(
            decoded.pixels[0] > 200 && decoded.pixels[2] < 80,
            "{:?}",
            &decoded.pixels[0..4]
        );
        let right = (31 * 4) as usize;
        assert!(
            decoded.pixels[right] < 80 && decoded.pixels[right + 2] > 200,
            "{:?}",
            &decoded.pixels[right..right + 4]
        );

        // WebP lossless (s alfou) i lossy (bez alfy).
        for fixture in [
            "UklGRh4AAABXRUJQVlA4TBIAAAAvB8AAAA8Q87//8x8O+hDR/wA=",
            "UklGRl4AAABXRUJQVlA4IFIAAABwAwCdASoIAAQAAIAIJagCdLoB+AH6gUoD8AK7/3AAEYHcmAAA/v9JZ/+9/yT/+qLerD79ye5js1nnkH/+6z//3o7K5GJyvGZWZsfKrz+3wAAA",
        ] {
            let webp = decode_fixture(fixture);
            assert_eq!(detect_kind(&webp), Some(AvatarKind::WebP));
            let square = square_avatar_png(&webp, AvatarKind::WebP, 64).unwrap();
            let decoded = crate::title_screen_mod::decode_png(&square).unwrap();
            assert_eq!((decoded.width, decoded.height), (64, 64));
            assert!(decoded.pixels[0] > 200 && decoded.pixels[2] < 80);
            assert_eq!(decoded.pixels[3], 255);
        }

        // Poškozené JPEG/WebP vrací None (volající servíruje
        // výchozí PNG, ne původní soubor).
        assert!(square_avatar_png(JPEG, AvatarKind::Jpeg, 32).is_none());
        assert!(square_avatar_png(WEBP, AvatarKind::WebP, 32).is_none());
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
