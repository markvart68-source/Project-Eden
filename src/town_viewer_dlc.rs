//! Přímý zdroj spritů town vieweru z DLC provozovatele.
//!
//! Úplné DLC (balíčky typu `ABartFutureGame-25-*.zip`,
//! `ABartFutureMenu-iphone-*.zip`, BuildDecoGame apod.) obsahuje
//! sprite obrázky v proprietárním formátu `.rgb` a animace
//! `.bcell` / `.bsv3`, typicky ve vnořeném zipu (položka `1`)
//! uvnitř vnějšího zipu (položka `0` je BGrm index). Tenhle modul:
//!
//! - indexuje DLC balíčky v `dlc_directory` (líně, na pozadí,
//!   s limity; index se ukládá do cache adresáře s otiskem
//!   balíčků, takže se při nezměněném DLC neindexuje znovu),
//! - najde sprite podle BSv2 názvu z katalogu/gamescriptů
//!   (`sprite_names`), včetně snow/flipped variant,
//! - dekóduje `.rgb` (RGBA4444 i RGBA8888, ověřeno na vzorcích
//!   z DLC) a skládá první rámec `.bcell` kompozice,
//! - výsledek převádí na PNG a cachuje na disk mimo `dlc/`.
//!
//! Priorita zdrojů řeší volající: 1) dodané sprity
//! v `town_viewer_assets_dir`, 2) sprity z zapnutých modů
//! (overlay nad DLC indexem se stejnou prioritou jako DLC
//! override: vítězný override balíček/soubor nahradí DLC
//! položky téhož balíčku), 3) přímé DLC odsud,
//! 4) schematický režim. Vypnuté mody overlay vůbec
//! nevytvářejí, takže se chování bez modů nemění. Žádné
//! herní assety nejsou součástí
//! Project Eden; čtou se jen z DLC provozovatele. Stejnou
//! pipeline používá i prohlížeč herních dat pro náhledy
//! budov/dekorací a postav (postavy se hledají podle základu
//! interního názvu a jeho idle/stand variant).

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::town_viewer::{SpriteCatalog, SpriteEntry};

/// Verze formátu indexu/cache; změna zneplatní starou cache.
/// Verze 2: index zahrnuje i sprity postav pro prohlížeč
/// herních dat, stará cache indexu se proto postaví znovu.
/// Verze 3: položky nesou původ (DLC/mod) a rastrové
/// přípony (png/jpg/webp) z modů.
const INDEX_VERSION: u32 = 3;
/// Limit počtu DLC balíčků při indexaci.
const MAX_PACKAGES: usize = 20_000;
/// Limit počtu indexovaných sprite položek.
const MAX_INDEX_ENTRIES: usize = 1_000_000;
/// Limit velikosti vnořeného zipu jednoho balíčku.
const MAX_NESTED_ZIP_BYTES: u64 = 512 * 1024 * 1024;
/// Limit velikosti jedné sprite položky (.rgb/.bcell).
const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// Limit rozměrů dekódovaného obrázku.
const MAX_IMAGE_DIMENSION: u32 = 8192;
const MAX_IMAGE_PIXELS: u64 = 32 * 1024 * 1024;
/// Limit počtu override zdrojů modů pro sprite overlay.
pub const MAX_MOD_SPRITE_SOURCES: usize = 2_000;
/// Limit počtu sprite položek z modů v overlayi.
pub const MAX_MOD_SPRITE_ENTRIES: usize = 100_000;
/// Limit položek jednoho override zipu modu při skenu spritů
/// (stejný strop jako validace modů).
const MAX_MOD_ZIP_ENTRIES: usize = 10_000;

// ---------------------------------------------------------------------
// Dekódování .rgb a zápis PNG
// ---------------------------------------------------------------------

/// Dekódovaný obrázek RGBA8888 (řádky shora dolů).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    /// Prázdné průhledné plátno (sprite atlas).
    pub fn blank(width: u32, height: u32) -> Self {
        Self::new(width, height)
    }

    /// Vloží obrázek na pozici (x, y) s alpha blendem
    /// (sprite atlas); mimo plátno se ořízne.
    pub fn paste(&mut self, other: &RgbaImage, x: u32, y: u32) {
        if other.width == 0 || other.height == 0 {
            return;
        }
        self.draw_over(other, x as f32, y as f32, 1.0, 1.0);
    }

    /// Horizontální překlopení (flipped varianta bez vlastního
    /// souboru v DLC).
    pub fn flipped_horizontally(&self) -> Self {
        let mut out = Self::new(self.width, self.height);
        let row = (self.width * 4) as usize;
        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let src = y * row + x * 4;
                let dst = y * row + (self.width as usize - 1 - x) * 4;
                out.pixels[dst..dst + 4].copy_from_slice(&self.pixels[src..src + 4]);
            }
        }
        out
    }

    /// Alpha-blend `other` přes sebe na pozici (dx, dy)
    /// v měřítku `scale` (nejbližší soused) a s násobičem
    /// alfa kanálu `alpha` 0..=1.
    fn draw_over(&mut self, other: &RgbaImage, dx: f32, dy: f32, scale: f32, alpha: f32) {
        if scale <= 0.0 || !scale.is_finite() || alpha <= 0.0 {
            return;
        }
        let scaled_w = (other.width as f32 * scale).round().max(1.0) as i64;
        let scaled_h = (other.height as f32 * scale).round().max(1.0) as i64;
        let start_x = dx.round() as i64;
        let start_y = dy.round() as i64;
        for sy in 0..scaled_h {
            let ty = start_y + sy;
            if ty < 0 || ty >= i64::from(self.height) {
                continue;
            }
            let src_y = ((sy as f32 / scale) as u32).min(other.height - 1);
            for sx in 0..scaled_w {
                let tx = start_x + sx;
                if tx < 0 || tx >= i64::from(self.width) {
                    continue;
                }
                let src_x = ((sx as f32 / scale) as u32).min(other.width - 1);
                let src = ((src_y * other.width + src_x) * 4) as usize;
                let dst = ((ty as u32 * self.width + tx as u32) * 4) as usize;
                let src_a = f32::from(other.pixels[src + 3]) / 255.0 * alpha.clamp(0.0, 1.0);
                if src_a <= 0.0 {
                    continue;
                }
                let dst_a = f32::from(self.pixels[dst + 3]) / 255.0;
                let out_a = src_a + dst_a * (1.0 - src_a);
                if out_a <= 0.0 {
                    continue;
                }
                for channel in 0..3 {
                    let src_c = f32::from(other.pixels[src + channel]);
                    let dst_c = f32::from(self.pixels[dst + channel]);
                    let out_c = (src_c * src_a + dst_c * dst_a * (1.0 - src_a)) / out_a;
                    self.pixels[dst + channel] = out_c.round().clamp(0.0, 255.0) as u8;
                }
                self.pixels[dst + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Hlavička `.rgb`: 3 nulové bajty, bajt formátu, šířka a výška
/// jako u16 little-endian. Formát 0x20 = RGBA4444 (2 B/pixel,
/// nibbly R,G,B,A od nejvyššího), formát 0x00 = RGBA8888
/// (4 B/pixel v pořadí R,G,B,A). Ověřeno na vzorcích
/// z ABartFutureGame/Menu balíčků: velikost souboru je přesně
/// 8 + bpp * šířka * výška a dekódované obrázky mají správné
/// barvy i alfa kanál.
pub fn rgb_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 8 {
        return None;
    }
    let width = u32::from(u16::from_le_bytes([bytes[4], bytes[5]]));
    let height = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    if width == 0 || height == 0 {
        return None;
    }
    Some((width, height))
}

/// Dekóduje `.rgb` obrázek z DLC na RGBA8888.
pub fn decode_rgb(bytes: &[u8]) -> Result<RgbaImage, String> {
    let (width, height) = rgb_dimensions(bytes).ok_or("rgb: bad header")?;
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(format!("rgb: image {width}x{height} too large"));
    }
    let format = bytes[3];
    let bytes_per_pixel = match format {
        0x20 => 2usize,
        0x00 => 4usize,
        other => return Err(format!("rgb: unknown format byte {other:#04x}")),
    };
    let pixel_count = (width * height) as usize;
    let needed = 8 + pixel_count * bytes_per_pixel;
    if bytes.len() < needed {
        return Err(format!(
            "rgb: truncated ({} bytes, need {needed})",
            bytes.len()
        ));
    }
    let mut image = RgbaImage::new(width, height);
    if bytes_per_pixel == 2 {
        for (index, chunk) in bytes[8..needed].as_chunks::<2>().0.iter().enumerate() {
            let value = u16::from_le_bytes([chunk[0], chunk[1]]);
            let dst = index * 4;
            image.pixels[dst] = (((value >> 12) & 0x0f) as u8) * 17;
            image.pixels[dst + 1] = (((value >> 8) & 0x0f) as u8) * 17;
            image.pixels[dst + 2] = (((value >> 4) & 0x0f) as u8) * 17;
            image.pixels[dst + 3] = ((value & 0x0f) as u8) * 17;
        }
    } else {
        image.pixels.copy_from_slice(&bytes[8..needed]);
    }
    Ok(image)
}

/// Zakóduje RGBA8888 obrázek do `.rgb` formátu DLC
/// (hlavička 8 B, formát 0x00 = RGBA8888). Obrácená operace
/// k [`decode_rgb`]; používá ji generátor title screen modu.
pub fn encode_rgb8888(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let width = u16::try_from(image.width).map_err(|_| "rgb: width too large".to_owned())?;
    let height = u16::try_from(image.height).map_err(|_| "rgb: height too large".to_owned())?;
    if width == 0 || height == 0 {
        return Err("rgb: empty image".to_owned());
    }
    let expected = (image.width * image.height * 4) as usize;
    if image.pixels.len() != expected {
        return Err("rgb: pixel buffer size mismatch".to_owned());
    }
    let mut out = Vec::with_capacity(8 + expected);
    out.extend_from_slice(&[0, 0, 0, 0x00]);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&image.pixels);
    Ok(out)
}

/// Zakóduje RGBA8888 obrázek do `.rgb` formátu RGBA4444
/// (formát 0x20, 2 B/pixel, nibbly R,G,B,A od nejvyššího).
/// Poloviční velikost proti RGBA8888 za cenu barevné hloubky;
/// takhle jsou uložené menu grafiky v DLC.
pub fn encode_rgb4444(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let width = u16::try_from(image.width).map_err(|_| "rgb: width too large".to_owned())?;
    let height = u16::try_from(image.height).map_err(|_| "rgb: height too large".to_owned())?;
    if width == 0 || height == 0 {
        return Err("rgb: empty image".to_owned());
    }
    let expected = (image.width * image.height * 4) as usize;
    if image.pixels.len() != expected {
        return Err("rgb: pixel buffer size mismatch".to_owned());
    }
    let mut out = Vec::with_capacity(8 + expected / 2);
    out.extend_from_slice(&[0, 0, 0, 0x20]);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    for pixel in image.pixels.as_chunks::<4>().0 {
        let value = (u16::from(pixel[0] >> 4) << 12)
            | (u16::from(pixel[1] >> 4) << 8)
            | (u16::from(pixel[2] >> 4) << 4)
            | u16::from(pixel[3] >> 4);
        out.extend_from_slice(&value.to_le_bytes());
    }
    Ok(out)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let mut crc = index as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *entry = crc;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for byte in bytes {
        crc = table[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc_data = Vec::with_capacity(4 + data.len());
    crc_data.extend_from_slice(kind);
    crc_data.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_data).to_be_bytes());
}

/// Zapíše RGBA8888 obrázek jako PNG (vlastní enkodér, zlib
/// přes flate2, který už server používá).
pub fn encode_png(image: &RgbaImage) -> Vec<u8> {
    let row_bytes = (image.width * 4) as usize;
    let mut raw = Vec::with_capacity((row_bytes + 1) * image.height as usize);
    for y in 0..image.height as usize {
        raw.push(0);
        raw.extend_from_slice(&image.pixels[y * row_bytes..(y + 1) * row_bytes]);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let _ = encoder.write_all(&raw);
    let compressed = encoder.finish().unwrap_or_default();

    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&image.width.to_be_bytes());
    ihdr.extend_from_slice(&image.height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &compressed);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

// ---------------------------------------------------------------------
// .bcell kompozice
// ---------------------------------------------------------------------

/// Jedna subcell vrstva rámce `.bcell` (např. stín pod postavou
/// nebo část budovy).
#[derive(Debug, Clone, PartialEq)]
pub struct BcellSubcell {
    pub name: String,
    pub image: String,
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub alpha: f32,
}

/// Jeden rámec animace `.bcell`.
#[derive(Debug, Clone, PartialEq)]
pub struct BcellFrame {
    pub image: String,
    pub duration_ms: f32,
    pub subcells: Vec<BcellSubcell>,
}

/// Parsuje `.bcell`: magické `bcell13`, verze, počet rámců u16,
/// rámec = název obrázku (délka včetně NUL), doba trvání f32,
/// 5 neznámých bajtů, počet subcell a subcelly (název, obrázek,
/// 7× f32 transformace: x, y, měřítko, ?, ?, alfa, viditelnost).
/// Ověřeno na všech 124 `.bcell` ze vzorkového balíčku –
/// parsování spotřebuje přesně celý soubor.
pub fn parse_bcell(bytes: &[u8]) -> Result<Vec<BcellFrame>, String> {
    fn take<'a>(bytes: &'a [u8], pos: &mut usize, count: usize) -> Result<&'a [u8], String> {
        let end = pos.checked_add(count).ok_or("bcell: overflow")?;
        let slice = bytes.get(*pos..end).ok_or("bcell: truncated")?;
        *pos = end;
        Ok(slice)
    }
    let mut pos = 0usize;
    if take(bytes, &mut pos, 7)? != b"bcell13" {
        return Err("bcell: bad magic".to_owned());
    }
    let _version = take(bytes, &mut pos, 1)?[0];
    let frame_count = u16::from_le_bytes(take(bytes, &mut pos, 2)?.try_into().unwrap());
    if frame_count == 0 || frame_count > 4096 {
        return Err(format!("bcell: frame count {frame_count}"));
    }
    let read_name = |bytes: &[u8], pos: &mut usize| -> Result<String, String> {
        let len = usize::from(take(bytes, pos, 1)?[0]);
        if len == 0 || len > 255 {
            return Err("bcell: bad name length".to_owned());
        }
        let raw = take(bytes, pos, len)?;
        let name = raw.strip_suffix(&[0]).unwrap_or(raw);
        Ok(String::from_utf8_lossy(name).into_owned())
    };
    let mut frames = Vec::with_capacity(usize::from(frame_count));
    for _ in 0..frame_count {
        let image = read_name(bytes, &mut pos)?;
        let duration_ms = f32::from_le_bytes(take(bytes, &mut pos, 4)?.try_into().unwrap());
        let _unknown = take(bytes, &mut pos, 5)?;
        let subcell_count = take(bytes, &mut pos, 1)?[0];
        let mut subcells = Vec::new();
        for _ in 0..subcell_count {
            let name = read_name(bytes, &mut pos)?;
            let sub_image = read_name(bytes, &mut pos)?;
            let mut transform = [0f32; 7];
            for value in &mut transform {
                *value = f32::from_le_bytes(take(bytes, &mut pos, 4)?.try_into().unwrap());
            }
            if sub_image == "null" || transform[6] == 0.0 {
                continue;
            }
            subcells.push(BcellSubcell {
                name,
                image: sub_image,
                x: transform[0],
                y: transform[1],
                scale: if transform[2].is_finite() && transform[2] > 0.0 {
                    transform[2]
                } else {
                    1.0
                },
                alpha: if transform[5].is_finite() {
                    transform[5].clamp(0.0, 1.0)
                } else {
                    1.0
                },
            });
        }
        frames.push(BcellFrame {
            image,
            duration_ms,
            subcells,
        });
    }
    Ok(frames)
}

/// Složí první rámec `.bcell` do jednoho obrázku. Hlavní obrázek
/// rámce je na (0, 0), subcelly se kreslí podle transformací
/// (stín pod hlavní obrázek, ostatní vrstvy nad něj). Chybějící
/// subcell obrázky (např. sdílený SHADOW.rgb z jiného balíčku,
/// který se nepodařilo najít) se přeskočí.
pub fn compose_bcell(
    bytes: &[u8],
    resolve: impl Fn(&str) -> Option<RgbaImage>,
) -> Result<RgbaImage, String> {
    let frames = parse_bcell(bytes)?;
    let frame = frames.first().ok_or("bcell: no frames")?;
    let main = resolve(&frame.image)
        .ok_or_else(|| format!("bcell: main image {} not found in DLC", frame.image))?;
    let mut layers: Vec<(bool, BcellSubcell, RgbaImage)> = Vec::new();
    let (mut min_x, mut min_y) = (0f32, 0f32);
    let (mut max_x, mut max_y) = (main.width as f32, main.height as f32);
    for subcell in &frame.subcells {
        let Some(image) = resolve(&subcell.image) else {
            continue;
        };
        let is_shadow = subcell.name.eq_ignore_ascii_case("shadow")
            || subcell.image.eq_ignore_ascii_case("shadow.rgb");
        min_x = min_x.min(subcell.x);
        min_y = min_y.min(subcell.y);
        max_x = max_x.max(subcell.x + image.width as f32 * subcell.scale);
        max_y = max_y.max(subcell.y + image.height as f32 * subcell.scale);
        layers.push((is_shadow, subcell.clone(), image));
    }
    let width = (max_x - min_x).ceil().max(1.0) as u32;
    let height = (max_y - min_y).ceil().max(1.0) as u32;
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err("bcell: composed image too large".to_owned());
    }
    let mut canvas = RgbaImage::new(width, height);
    for (is_shadow, subcell, image) in &layers {
        if *is_shadow {
            canvas.draw_over(
                image,
                subcell.x - min_x,
                subcell.y - min_y,
                subcell.scale,
                subcell.alpha,
            );
        }
    }
    canvas.draw_over(&main, -min_x, -min_y, 1.0, 1.0);
    for (is_shadow, subcell, image) in &layers {
        if !*is_shadow {
            canvas.draw_over(
                image,
                subcell.x - min_x,
                subcell.y - min_y,
                subcell.scale,
                subcell.alpha,
            );
        }
    }
    Ok(canvas)
}

// ---------------------------------------------------------------------
// Index DLC balíčků
// ---------------------------------------------------------------------

/// Jedna sprite položka nalezená v DLC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DlcEntry {
    /// Balíček relativně k `dlc_directory` (prázdné = volný
    /// soubor přímo v DLC složce).
    pub package: String,
    /// Položka vnějšího zipu s vnořeným zipem (typicky `1`);
    /// prázdné = položka je přímo ve vnějším zipu / volný soubor.
    pub outer: String,
    /// Název položky uvnitř (např. `simpsonshouse.rgb`), resp.
    /// relativní cesta volného souboru.
    pub inner: String,
    pub size: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Revize z názvu balíčku (`r497432`), 0 = neznámá.
    pub revision: u64,
    /// Balíček vypadá jako zimní (snow/christmas/xmas/winter).
    pub snow_package: bool,
    /// Původ položky: "dlc" (výchozí) nebo "mod" (sprite
    /// z zapnutého modu, viz overlay níže).
    #[serde(default = "default_origin")]
    pub origin: String,
    /// Složka modu pro `origin == "mod"`.
    pub mod_folder: Option<String>,
    /// Priorita modu z manifestu (rozhoduje mezi mody
    /// se stejným spritem v různých balíčcích).
    pub mod_priority: i64,
    /// Absolutní kanonická cesta override souboru modu
    /// (zip balíček nebo volný sprite soubor); čte se jen
    /// z ní, nikdy se do mods složky nezapisuje.
    pub mod_file: Option<String>,
}

fn default_origin() -> String {
    "dlc".to_owned()
}

impl Default for DlcEntry {
    fn default() -> Self {
        Self {
            package: String::new(),
            outer: String::new(),
            inner: String::new(),
            size: 0,
            width: None,
            height: None,
            revision: 0,
            snow_package: false,
            origin: default_origin(),
            mod_folder: None,
            mod_priority: 0,
            mod_file: None,
        }
    }
}

impl DlcEntry {
    /// Položka pochází ze zapnutého modu (ne z DLC).
    pub fn is_mod(&self) -> bool {
        self.origin == "mod"
    }

    /// Štítek zdroje pro API/UI: "mod" nebo "dlc".
    pub fn source_label(&self) -> &'static str {
        if self.is_mod() { "mod" } else { "dlc" }
    }

    /// Základ názvu souboru malými písmeny bez přípony.
    pub fn stem_lower(&self) -> String {
        self.stem()
    }

    fn extension(&self) -> String {
        Path::new(&self.inner)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    }

    fn stem(&self) -> String {
        Path::new(&self.inner)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase()
    }
}

/// Index sprite položek v DLC podle základu názvu souboru
/// (malými písmeny, bez přípony).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcIndex {
    pub fingerprint: String,
    pub packages: usize,
    pub entries_total: usize,
    pub entries: HashMap<String, Vec<DlcEntry>>,
    pub errors: Vec<String>,
    /// Počet položek z modů po overlayi (0 = mody vypnuté
    /// nebo žádný sprite override).
    #[serde(default)]
    pub mod_entries: usize,
    /// Počet override zdrojů modů použitých v overlayi.
    #[serde(default)]
    pub mod_sources: usize,
}

/// Kandidátní základy názvů pro sprite a variantu, v pořadí
/// preference. Snow varianta bývá stejný název v zimním
/// balíčku, případně se sufixem/prefixem snow; flipped bývá
/// `<sprite>flipped` (BSv2 flippedname). Některé sprity
/// v DLC nemají přesný `<sprite>.rgb`, ale jen první rámec
/// nebo klidovou variantu (`<sprite>_image_1`,
/// `<sprite>_idle`, `<sprite>_default` apod.); bez těchto
/// kandidátů se známé ID budovy/dekorace do syntetického
/// katalogu vůbec nedostalo a viewer ho kreslil
/// schematicky, jako by ID neznal.
pub fn candidate_stems(sprite: &str, snow: bool, flipped: bool) -> Vec<String> {
    let sprite = sprite.to_ascii_lowercase();
    let mut stems = Vec::new();
    let mut push = |stem: String| {
        if !stems.contains(&stem) {
            stems.push(stem);
        }
    };
    if flipped && snow {
        push(format!("{sprite}flippedsnow"));
        push(format!("{sprite}snowflipped"));
        push(format!("{sprite}_flipped_snow"));
        push(format!("{sprite}_snow_flipped"));
        push(format!("{sprite}flipped"));
        push(format!("{sprite}_flipped"));
        push(format!("{sprite}_flipped_image_1"));
    } else if flipped {
        push(format!("{sprite}flipped"));
        push(format!("{sprite}_flipped"));
        push(format!("{sprite}flip"));
        push(format!("{sprite}_flipped_image_1"));
        push(format!("{sprite}_image_1_flipped"));
    } else if snow {
        push(format!("{sprite}snow"));
        push(format!("{sprite}_snow"));
        push(format!("snow{sprite}"));
        push(format!("{sprite}_snow_image_1"));
        push(format!("{sprite}_image_1_snow"));
        push(sprite.clone());
        push(format!("{sprite}_neutral"));
        push(format!("{sprite}_image_1"));
    } else {
        push(sprite.clone());
        push(format!("{sprite}_neutral"));
        push(format!("{sprite}neutral"));
        push(format!("{sprite}_normal"));
        push(format!("{sprite}_default"));
        push(format!("{sprite}_idle"));
        push(format!("{sprite}_stand"));
        push(format!("{sprite}_standing"));
        push(format!("{sprite}_image_1"));
        push(format!("{sprite}_image_01"));
        push(format!("{sprite}_front"));
        push(format!("{sprite}_back"));
        push(format!("{sprite}_main"));
    }
    stems
}

fn entry_score(entry: &DlcEntry, snow: bool, stem_index: usize) -> i64 {
    let mut score = (10i64 - stem_index as i64) * 1_000_000;
    let package = entry.package.to_ascii_lowercase();
    if package.contains("builddeco") {
        score += 50_000;
    } else if package.contains("game") {
        score += 10_000;
    }
    if package.contains("menu") {
        score -= 50_000;
    }
    if snow {
        if entry.snow_package {
            score += 500_000;
        } else if entry.stem().contains("snow") {
            score += 400_000;
        }
    } else if entry.snow_package {
        score -= 500_000;
    }
    score += match entry.extension().as_str() {
        "rgb" => 30_000,
        "bcell" => 20_000,
        "png" | "webp" => 15_000,
        "jpg" | "jpeg" => 10_000,
        _ => 0,
    };
    // Sprite z modu vyhrává nad DLC (stejná priorita jako
    // DLC override), ale snow varianta z DLC (bonus výše)
    // dál vyhrává nad neutrálním spritem modu, když mod
    // zimní variantu nemá. Mezi mody rozhoduje priorita
    // manifestu; vítěze téhož balíčku už určil index modů.
    if entry.is_mod() {
        score += 450_000 + entry.mod_priority.clamp(-1_000, 1_000) * 10;
    }
    score += entry.revision.min(999_999) as i64;
    score += i64::from(entry.width.unwrap_or(0)) * 10;
    score
}

impl DlcIndex {
    /// Nejlepší položka pro sprite a variantu. `.bsv3` samotné
    /// se nevrací (bez `.rgb` z něj obrázek nesložíme; když je
    /// vedle něj `.rgb` se stejným názvem, vyhraje `.rgb`).
    pub fn candidate(&self, sprite: &str, snow: bool, flipped: bool) -> Option<&DlcEntry> {
        let mut best: Option<(i64, &DlcEntry)> = None;
        for (stem_index, stem) in candidate_stems(sprite, snow, flipped).iter().enumerate() {
            let Some(entries) = self.entries.get(stem) else {
                continue;
            };
            for entry in entries {
                if entry.extension() == "bsv3" {
                    continue;
                }
                let score = entry_score(entry, snow, stem_index);
                if best.is_none_or(|(best_score, _)| score > best_score) {
                    best = Some((score, entry));
                }
            }
        }
        best.map(|(_, entry)| entry)
    }

    /// Kandidát s náhradami: chybějící flipped varianta se
    /// nahradí neutrální a obrázek se překlopí, chybějící snow
    /// neutrální. Druhá hodnota = obrázek je potřeba překlopit.
    pub fn candidate_with_fallback(
        &self,
        sprite: &str,
        snow: bool,
        flipped: bool,
    ) -> Option<(&DlcEntry, bool)> {
        if let Some(entry) = self.candidate(sprite, snow, flipped) {
            // Snow žádost obsloužená neutrálním balíčkem je
            // v pořádku (lepší než schematický režim), flipped
            // žádost ale musí být skutečně překlopená varianta,
            // jinak raději překlopíme neutrální obrázek sami.
            if !flipped || entry.stem().contains("flip") {
                return Some((entry, false));
            }
        }
        if flipped {
            if let Some(entry) = self.candidate(sprite, snow, false) {
                return Some((entry, true));
            }
            if snow {
                return self.candidate(sprite, false, false).map(|e| (e, true));
            }
        } else if snow {
            return self.candidate(sprite, false, false).map(|e| (e, false));
        }
        None
    }

    /// Nejlepší sprite postavy podle základu interního názvu
    /// (`homer`): přesný základ a idle/stand/default varianty
    /// mají přednost před ostatními `<základ>_…` položkami,
    /// zimní a menu balíčky se penalizují. `.bsv3` samotné
    /// se nevrací stejně jako u budov.
    pub fn candidate_for_character(&self, stem: &str) -> Option<&DlcEntry> {
        let stem = stem.to_ascii_lowercase();
        if stem.is_empty() {
            return None;
        }
        let mut best: Option<(i64, &DlcEntry)> = None;
        for (key, entries) in &self.entries {
            let Some(suffix) = key.strip_prefix(&stem) else {
                continue;
            };
            // Jen samotný základ, `<základ>_…` nebo známá
            // přípona bez podtržítka (homeridle), aby se
            // nechytaly cizí sprity se stejným prefixem.
            let variant_score = match suffix {
                "" => 900_000,
                "_idle" | "idle" => 1_000_000,
                "_stand" | "stand" | "_standing" | "standing" => 950_000,
                "_default" | "default" | "_neutral" | "neutral" => 940_000,
                _ if suffix.starts_with('_') => 100_000,
                _ => continue,
            };
            for entry in entries {
                if entry.extension() == "bsv3" {
                    continue;
                }
                let mut score = variant_score + entry_score(entry, false, 0);
                // Kompozice postavy (.bcell) je celý obrázek,
                // samotné .rgb bývá jen část animace.
                if entry.extension() == "bcell" {
                    score += 40_000;
                }
                if suffix.contains("snow") || suffix.contains("xmas") {
                    score -= 500_000;
                }
                if best.is_none_or(|(best_score, _)| score > best_score) {
                    best = Some((score, entry));
                }
            }
        }
        best.map(|(_, entry)| entry)
    }

    /// Položka přesně podle názvu souboru (subcell obrázky
    /// z `.bcell`, např. `SHADOW.rgb`).
    pub fn entry_for_file(&self, file_name: &str) -> Option<&DlcEntry> {
        let stem = Path::new(file_name)
            .file_stem()
            .and_then(|stem| stem.to_str())?
            .to_ascii_lowercase();
        self.entries
            .get(&stem)?
            .iter()
            .filter(|entry| entry.extension() != "bsv3")
            .max_by_key(|entry| entry_score(entry, false, 0))
    }
}

/// Základy názvů, které má smysl indexovat: BSv2 sprity budov/
/// dekorací ze slovníku, jejich snow/flipped varianty, sprity
/// postav podle interního názvu (náhledy v prohlížeči herních
/// dat), sprity z dodaného katalogu (`extra`) a sdílený stín.
/// Díky tomu index ani při 30 GB DLC nenaroste na miliony
/// položek.
pub fn relevant_stems(extra: &HashSet<String>) -> HashSet<String> {
    let mut stems = HashSet::new();
    fn add_with_variants(stems: &mut HashSet<String>, sprite: &str) {
        for snow in [false, true] {
            for flipped in [false, true] {
                for stem in candidate_stems(sprite, snow, flipped) {
                    stems.insert(stem);
                }
            }
        }
    }
    for row in crate::sprite_names::SPRITE_NAMES {
        add_with_variants(&mut stems, row.1);
        if !row.2.is_empty() {
            stems.insert(row.2.to_owned());
        }
    }
    for sprite in extra {
        add_with_variants(&mut stems, sprite);
    }
    for (_, _, internal, _) in crate::game_names::CHARACTER_NAMES {
        let stem = crate::game_browser::character_sprite_stem(internal);
        if stem.len() >= 2 {
            for suffix in [
                "", "idle", "_idle", "stand", "_stand", "default", "_default",
            ] {
                stems.insert(format!("{stem}{suffix}"));
            }
        }
    }
    stems.insert("shadow".to_owned());
    stems
}

fn is_sprite_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".rgb")
        || lower.ends_with(".bcell")
        || lower.ends_with(".bsv3")
        || lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
}

/// Přípony, které smí nést sprite z modu (stejný whitelist
/// jako override soubory modů, omezený na obrázky/balíčky).
pub fn is_mod_sprite_source(relative: &str) -> bool {
    let lower = relative.to_ascii_lowercase();
    lower.ends_with(".zip") || is_sprite_file(&lower)
}

fn file_stem_lower(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn parse_revision(package: &str) -> u64 {
    let lower = package.to_ascii_lowercase();
    let mut best = 0u64;
    for (index, _) in lower.match_indices('r') {
        let digits: String = lower[index + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if digits.len() >= 5
            && let Ok(value) = digits.parse::<u64>()
        {
            best = best.max(value);
        }
    }
    best
}

fn is_snow_package(package: &str) -> bool {
    let lower = package.to_ascii_lowercase();
    ["snow", "christmas", "xmas", "winter"]
        .iter()
        .any(|hint| lower.contains(hint))
}

fn is_indexable_package(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".zip") {
        return false;
    }
    // Balíčky bez grafiky přeskočíme; ostatní (Game, Menu,
    // BuildDecoGame, eventové…) indexujeme všechny, ať sprite
    // najdeme i v balíčku s nečekaným názvem.
    ![
        "gamescript",
        "textpool",
        "sound",
        "audio",
        "music",
        "voice",
        "shader",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

struct PackageFile {
    relative: String,
    path: PathBuf,
    size: u64,
    modified_secs: u64,
    /// Volný sprite soubor (ne zip balíček).
    plain_sprite: bool,
}

fn scan_dlc_files(dlc_dir: &Path) -> Vec<PackageFile> {
    let mut files = Vec::new();
    let mut stack = vec![(dlc_dir.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if depth < 6 {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let plain_sprite = is_sprite_file(&name);
            if !plain_sprite && !is_indexable_package(&name) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let relative = path
                .strip_prefix(dlc_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            files.push(PackageFile {
                relative,
                path,
                size: metadata.len(),
                modified_secs: metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map_or(0, |duration| duration.as_secs()),
                plain_sprite,
            });
            if files.len() >= MAX_PACKAGES {
                files.sort_by(|a, b| a.relative.cmp(&b.relative));
                return files;
            }
        }
    }
    files.sort_by(|a, b| a.relative.cmp(&b.relative));
    files
}

fn fingerprint(files: &[PackageFile], extra: &HashSet<String>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(INDEX_VERSION.to_be_bytes());
    for file in files {
        hasher.update(file.relative.as_bytes());
        hasher.update(file.size.to_be_bytes());
        hasher.update(file.modified_secs.to_be_bytes());
    }
    let mut extra_sorted: Vec<&String> = extra.iter().collect();
    extra_sorted.sort();
    for stem in extra_sorted {
        hasher.update(stem.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

fn read_rgb_header<R: Read>(reader: &mut R) -> Option<(u32, u32)> {
    let mut header = [0u8; 8];
    reader.read_exact(&mut header).ok()?;
    rgb_dimensions(&header)
}

/// Základní sprite názvy pro prefixové párování: hlavní
/// a subcell obrázky `.bcell` kompozic se jmenují
/// `<sprite>_image_<n>.rgb` apod., takže indexujeme i položky,
/// jejichž základ začíná známým sprite názvem a podtržítkem.
fn base_stems(extra: &HashSet<String>) -> HashSet<String> {
    let mut stems = HashSet::new();
    for row in crate::sprite_names::SPRITE_NAMES {
        stems.insert(row.1.to_owned());
        if !row.2.is_empty() {
            stems.insert(row.2.to_owned());
        }
    }
    for sprite in extra {
        stems.insert(sprite.to_ascii_lowercase());
    }
    // Prefixové párování `<postava>_…` (homer_idle apod.).
    for (_, _, internal, _) in crate::game_names::CHARACTER_NAMES {
        let stem = crate::game_browser::character_sprite_stem(internal);
        if stem.len() >= 2 {
            stems.insert(stem);
        }
    }
    stems.insert("shadow".to_owned());
    stems
}

fn is_relevant(stem: &str, relevant: &HashSet<String>, base: &HashSet<String>) -> bool {
    if relevant.contains(stem) {
        return true;
    }
    // Prefixy před každým podtržítkem: simpsonshouse_image_1
    // -> simpsonshouse, simpsonshouse_image.
    let mut prefix = stem;
    while let Some((head, _)) = prefix.rsplit_once('_') {
        if base.contains(head) {
            return true;
        }
        prefix = head;
    }
    false
}

/// Původ indexovaných položek: DLC (výchozí) nebo konkrétní
/// override zdroj modu.
#[derive(Debug, Clone, Default)]
struct EntryOrigin {
    mod_folder: Option<String>,
    mod_priority: i64,
    mod_file: Option<String>,
}

impl EntryOrigin {
    fn is_mod(&self) -> bool {
        self.mod_file.is_some()
    }

    fn apply(&self, entry: &mut DlcEntry) {
        if self.is_mod() {
            entry.origin = "mod".to_owned();
            entry.mod_folder = self.mod_folder.clone();
            entry.mod_priority = self.mod_priority;
            entry.mod_file = self.mod_file.clone();
        }
    }
}

fn index_zip_entries<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    package: &str,
    outer: &str,
    relevant: Option<&HashSet<String>>,
    base: &HashSet<String>,
    origin: &EntryOrigin,
    index: &mut DlcIndex,
) {
    let revision = parse_revision(package);
    let snow_package = is_snow_package(package);
    for position in 0..archive.len() {
        if index.entries_total >= MAX_INDEX_ENTRIES {
            return;
        }
        let Ok(mut entry) = archive.by_index(position) else {
            continue;
        };
        let Ok(name) = entry.name().map(|name| name.into_owned()) else {
            continue;
        };
        if !is_sprite_file(&name) {
            continue;
        }
        let stem = file_stem_lower(&name);
        // DLC: jen známé základy (index nesmí narůst na
        // miliony). Mod: všechny sprity override balíčku
        // (provozovatel ho zvolil, počet je omezený níže),
        // aby katalog viděl i nové sprity mimo slovníky.
        if let Some(relevant) = relevant
            && !is_relevant(&stem, relevant, base)
        {
            continue;
        }
        if origin.is_mod() && index.mod_entries >= MAX_MOD_SPRITE_ENTRIES {
            return;
        }
        let size = entry.size();
        let (width, height) = if name.to_ascii_lowercase().ends_with(".rgb") {
            match read_rgb_header(&mut entry) {
                Some((w, h)) => (Some(w), Some(h)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let mut dlc_entry = DlcEntry {
            package: package.to_owned(),
            outer: outer.to_owned(),
            inner: name,
            size,
            width,
            height,
            revision,
            snow_package,
            ..Default::default()
        };
        origin.apply(&mut dlc_entry);
        if origin.is_mod() {
            index.mod_entries += 1;
        }
        index.entries.entry(stem).or_default().push(dlc_entry);
        index.entries_total += 1;
    }
}

/// Přečte vnořený zip jen tehdy, když položka opravdu
/// začíná `PK`. Položka `0` v DLC balíčku je BGrm index,
/// ne zip; dřív se při indexaci celá četla do paměti
/// a teprve potom zahodila, což u úplného DLC zbytečně
/// prodlužovalo první indexaci town vieweru.
fn read_nested_zip_bytes<R: Read>(reader: &mut R, size: u64) -> Option<Vec<u8>> {
    if size == 0 || size > MAX_NESTED_ZIP_BYTES {
        return None;
    }
    let mut prefix = [0u8; 2];
    reader.read_exact(&mut prefix).ok()?;
    if prefix != *b"PK" {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    bytes.extend_from_slice(&prefix);
    reader
        .by_ref()
        .take(MAX_NESTED_ZIP_BYTES + 1 - prefix.len() as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= MAX_NESTED_ZIP_BYTES).then_some(bytes)
}

fn index_package(
    file: &PackageFile,
    relevant: &HashSet<String>,
    base: &HashSet<String>,
    index: &mut DlcIndex,
) {
    if file.plain_sprite {
        let stem = file_stem_lower(&file.relative);
        if is_relevant(&stem, relevant, base) {
            let (width, height) = std::fs::File::open(&file.path)
                .ok()
                .and_then(|mut handle| read_rgb_header(&mut handle))
                .map_or((None, None), |(w, h)| (Some(w), Some(h)));
            index.entries.entry(stem).or_default().push(DlcEntry {
                package: String::new(),
                outer: String::new(),
                inner: file.relative.clone(),
                size: file.size,
                width,
                height,
                revision: parse_revision(&file.relative),
                snow_package: is_snow_package(&file.relative),
                ..Default::default()
            });
            index.entries_total += 1;
        }
        return;
    }
    let handle = match std::fs::File::open(&file.path) {
        Ok(handle) => handle,
        Err(err) => {
            push_index_error(index, format!("{}: {err}", file.relative));
            return;
        }
    };
    let mut archive = match zip::ZipArchive::new(handle) {
        Ok(archive) => archive,
        Err(err) => {
            push_index_error(index, format!("{}: {err}", file.relative));
            return;
        }
    };
    // Přímo uložené sprity ve vnějším zipu.
    index_zip_entries(
        &mut archive,
        &file.relative,
        "",
        Some(relevant),
        base,
        &EntryOrigin::default(),
        index,
    );
    // Vnořené zipy (typicky položka "1"; "0" je BGrm index).
    let outer_names: Vec<(String, u64)> = (0..archive.len())
        .filter_map(|position| {
            archive.by_index(position).ok().and_then(|entry| {
                entry
                    .name()
                    .ok()
                    .map(|name| (name.into_owned(), entry.size()))
            })
        })
        .collect();
    for (outer_name, outer_size) in outer_names {
        if is_sprite_file(&outer_name) || outer_size == 0 || outer_size > MAX_NESTED_ZIP_BYTES {
            continue;
        }
        let Ok(mut outer_entry) = archive.by_name(&outer_name) else {
            continue;
        };
        let Some(bytes) = read_nested_zip_bytes(&mut outer_entry, outer_size) else {
            continue;
        };
        match zip::ZipArchive::new(Cursor::new(bytes)) {
            Ok(mut nested) => {
                index_zip_entries(
                    &mut nested,
                    &file.relative,
                    &outer_name,
                    Some(relevant),
                    base,
                    &EntryOrigin::default(),
                    index,
                );
            }
            Err(err) => {
                push_index_error(index, format!("{}!{outer_name}: {err}", file.relative));
            }
        }
        if index.entries_total >= MAX_INDEX_ENTRIES {
            push_index_error(index, "DLC index entry limit reached".to_owned());
            return;
        }
    }
}

fn push_index_error(index: &mut DlcIndex, message: String) {
    if index.errors.len() < 20 {
        index.errors.push(message);
    }
}

/// Postaví index DLC synchronně (volá se na pozadí, ne
/// v requestu). Jen čte; do `dlc_dir` nic nezapisuje.
pub fn build_index(dlc_dir: &Path, extra: &HashSet<String>) -> DlcIndex {
    let files = scan_dlc_files(dlc_dir);
    build_index_from_files(&files, extra)
}

fn build_index_from_files(files: &[PackageFile], extra: &HashSet<String>) -> DlcIndex {
    let relevant = relevant_stems(extra);
    let base = base_stems(extra);
    let mut index = DlcIndex {
        fingerprint: fingerprint(files, extra),
        packages: files.iter().filter(|file| !file.plain_sprite).count(),
        ..Default::default()
    };
    for file in files {
        index_package(file, &relevant, &base, &mut index);
        if index.entries_total >= MAX_INDEX_ENTRIES {
            break;
        }
    }
    index
}

/// Načte index z cache, pokud otisk balíčků sedí; jinak ho
/// postaví a uloží do `cache_dir/dlc-index.json` (atomicky).
/// Selhání zápisu cache indexaci neblokuje.
pub fn load_or_build_index(dlc_dir: &Path, cache_dir: &Path, extra: &HashSet<String>) -> DlcIndex {
    let files = scan_dlc_files(dlc_dir);
    let expected = fingerprint(&files, extra);
    let cache_path = cache_dir.join("dlc-index.json");
    if let Ok(bytes) = std::fs::read(&cache_path)
        && let Ok(cached) = serde_json::from_slice::<DlcIndex>(&bytes)
        && cached.fingerprint == expected
    {
        return cached;
    }
    let index = build_index_from_files(&files, extra);
    if std::fs::create_dir_all(cache_dir).is_ok()
        && let Ok(bytes) = serde_json::to_vec(&index)
    {
        let tmp = cache_dir.join(format!("dlc-index.json.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
        }
    }
    index
}

// ---------------------------------------------------------------------
// Sprity z modů: overlay nad DLC indexem
// ---------------------------------------------------------------------

/// Jeden vítězný override zdroj modu pro sprite overlay
/// (z `ModsManager::active_overrides`, tedy jen zapnuté
/// mody a vítězové podle priority; vypnuté mody sem
/// vůbec nedorazí a chování se nemění).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModSpriteSource {
    /// Relativní DLC cesta override (`a/b.zip`, `x.rgb`).
    pub relative: String,
    /// Kanonická cesta souboru uvnitř mods složky.
    pub path: PathBuf,
    /// Složka modu.
    pub folder: String,
    /// Priorita modu z manifestu.
    pub priority: i64,
}

/// Otisk zdrojů modů (cesta, složka, priorita, velikost,
/// mtime) pro klíč indexace a cache rozložení: změna modu
/// zneplatní index i layout cache, bez modů je prázdný.
pub fn mod_sources_fingerprint(sources: &[ModSpriteSource]) -> String {
    if sources.is_empty() {
        return String::new();
    }
    let mut hasher = Sha256::new();
    for source in sources.iter().take(MAX_MOD_SPRITE_SOURCES) {
        hasher.update(source.relative.as_bytes());
        hasher.update(b"\0");
        hasher.update(source.folder.as_bytes());
        hasher.update(source.priority.to_be_bytes());
        if let Ok(metadata) = std::fs::metadata(&source.path) {
            hasher.update(metadata.len().to_be_bytes());
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_secs());
            hasher.update(modified.to_be_bytes());
        }
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// Naskenuje sprity jednoho override zdroje modu do indexu:
/// zip balíček (včetně vnořeného zipu jako u DLC) nebo volný
/// sprite soubor (`.rgb`/`.bcell`/`.bsv3`/rastrový obrázek).
/// Jen čtení, limity počtu položek i velikostí; neplatný
/// zdroj se zaloguje do chyb indexu a přeskočí.
fn scan_mod_source(source: &ModSpriteSource, index: &mut DlcIndex) {
    let origin = EntryOrigin {
        mod_folder: Some(source.folder.clone()),
        mod_priority: source.priority,
        mod_file: Some(source.path.to_string_lossy().into_owned()),
    };
    let lower = source.relative.to_ascii_lowercase();
    if !lower.ends_with(".zip") {
        // Volný sprite soubor: základ názvu je klíč.
        if !is_sprite_file(&lower) {
            return;
        }
        let stem = file_stem_lower(&source.relative);
        let Ok(metadata) = std::fs::metadata(&source.path) else {
            return;
        };
        if metadata.len() > MAX_ENTRY_BYTES {
            push_index_error(
                index,
                format!(
                    "mod {}: sprite {} too large",
                    source.folder, source.relative
                ),
            );
            return;
        }
        let (width, height) = if lower.ends_with(".rgb") {
            std::fs::File::open(&source.path)
                .ok()
                .and_then(|mut handle| read_rgb_header(&mut handle))
                .map_or((None, None), |(w, h)| (Some(w), Some(h)))
        } else {
            (None, None)
        };
        let mut entry = DlcEntry {
            package: String::new(),
            outer: String::new(),
            inner: source.relative.clone(),
            size: metadata.len(),
            width,
            height,
            revision: parse_revision(&source.relative),
            snow_package: is_snow_package(&source.relative),
            ..Default::default()
        };
        origin.apply(&mut entry);
        index.mod_entries += 1;
        index.entries_total += 1;
        index.entries.entry(stem).or_default().push(entry);
        return;
    }
    let handle = match std::fs::File::open(&source.path) {
        Ok(handle) => handle,
        Err(err) => {
            push_index_error(index, format!("mod {}: {err}", source.relative));
            return;
        }
    };
    let mut archive = match zip::ZipArchive::new(handle) {
        Ok(archive) => archive,
        Err(err) => {
            push_index_error(index, format!("mod {}: {err}", source.relative));
            return;
        }
    };
    if archive.len() > MAX_MOD_ZIP_ENTRIES {
        push_index_error(
            index,
            format!("mod {}: too many zip entries", source.relative),
        );
        return;
    }
    let base = HashSet::new();
    index_zip_entries(
        &mut archive,
        &source.relative,
        "",
        None,
        &base,
        &origin,
        index,
    );
    // Vnořené zipy stejně jako u DLC balíčků.
    let outer_names: Vec<(String, u64)> = (0..archive.len())
        .filter_map(|position| {
            archive.by_index(position).ok().and_then(|entry| {
                entry
                    .name()
                    .ok()
                    .map(|name| (name.into_owned(), entry.size()))
            })
        })
        .collect();
    for (outer_name, outer_size) in outer_names {
        if is_sprite_file(&outer_name) || outer_size == 0 || outer_size > MAX_NESTED_ZIP_BYTES {
            continue;
        }
        let Ok(mut outer_entry) = archive.by_name(&outer_name) else {
            continue;
        };
        let Some(bytes) = read_nested_zip_bytes(&mut outer_entry, outer_size) else {
            continue;
        };
        match zip::ZipArchive::new(Cursor::new(bytes)) {
            Ok(mut nested) => {
                if nested.len() <= MAX_MOD_ZIP_ENTRIES {
                    index_zip_entries(
                        &mut nested,
                        &source.relative,
                        &outer_name,
                        None,
                        &base,
                        &origin,
                        index,
                    );
                }
            }
            Err(err) => {
                push_index_error(
                    index,
                    format!("mod {}!{outer_name}: {err}", source.relative),
                );
            }
        }
        if index.mod_entries >= MAX_MOD_SPRITE_ENTRIES {
            push_index_error(index, "mod sprite entry limit reached".to_owned());
            return;
        }
    }
}

/// Aplikuje sprity zapnutých modů na DLC index se stejnou
/// sémantikou jako DLC override: override balíček/soubor
/// nahradí DLC položky téhož balíčku/souboru (ne jen
/// doplní), nové balíčky/soubory modů se přidají a při
/// výběru kandidáta vyhrávají nad DLC (priorita manifestu
/// rozhoduje mezi mody). Prázdné zdroje (vypnuté mody)
/// index vůbec nemění. Overlay se nedává do diskové cache
/// DLC indexu; počítá se při indexaci na pozadí.
pub fn apply_mod_overlay(index: &mut DlcIndex, sources: &[ModSpriteSource]) {
    let sources: Vec<&ModSpriteSource> = sources
        .iter()
        .filter(|source| is_mod_sprite_source(&source.relative))
        .take(MAX_MOD_SPRITE_SOURCES)
        .collect();
    if sources.is_empty() {
        return;
    }
    // DLC položky z přepsaných balíčků/souborů pryč.
    let overridden_packages: HashSet<String> = sources
        .iter()
        .filter(|source| source.relative.to_ascii_lowercase().ends_with(".zip"))
        .map(|source| source.relative.clone())
        .collect();
    let overridden_files: HashSet<String> = sources
        .iter()
        .filter(|source| !source.relative.to_ascii_lowercase().ends_with(".zip"))
        .map(|source| source.relative.clone())
        .collect();
    let mut removed = 0usize;
    for entries in index.entries.values_mut() {
        let before = entries.len();
        entries.retain(|entry| {
            entry.is_mod()
                || !(overridden_packages.contains(&entry.package)
                    || (entry.package.is_empty() && overridden_files.contains(&entry.inner)))
        });
        removed += before - entries.len();
    }
    index.entries.retain(|_, entries| !entries.is_empty());
    index.entries_total = index.entries_total.saturating_sub(removed);
    index.mod_sources = sources.len();
    for source in &sources {
        scan_mod_source(source, index);
        if index.mod_entries >= MAX_MOD_SPRITE_ENTRIES {
            break;
        }
    }
    // Otisk indexu musí odrážet i mody (layout cache).
    let mut hasher = Sha256::new();
    hasher.update(index.fingerprint.as_bytes());
    hasher.update(b"\0mods\0");
    let owned: Vec<ModSpriteSource> = sources.iter().map(|source| (*source).clone()).collect();
    hasher.update(mod_sources_fingerprint(&owned).as_bytes());
    index.fingerprint = format!("{:x}", hasher.finalize());
}

// ---------------------------------------------------------------------
// Čtení položek a převod na PNG s diskovou cache
// ---------------------------------------------------------------------

fn safe_relative_path(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::Normal(part) => path.push(part),
            _ => return None,
        }
    }
    Some(path)
}

/// Přečte bajty jedné indexované položky z DLC (jen čtení,
/// limity velikosti, ochrana proti cestám mimo DLC).
pub fn read_entry_bytes(dlc_dir: &Path, entry: &DlcEntry) -> Result<Vec<u8>, String> {
    if entry.size > MAX_ENTRY_BYTES {
        return Err(format!("sprite {} too large", entry.inner));
    }
    // Sprite z modu: čte se z kanonického override souboru
    // (zip balíček nebo volný soubor), který určil index
    // modů; přípona musí být obrázková/balíčková a velikost
    // je omezená stejně jako u DLC. Do mods ani dlc/ se
    // nikdy nezapisuje.
    if let Some(mod_file) = &entry.mod_file {
        if !is_mod_sprite_source(&entry.inner) && !entry.package.is_empty() {
            return Err("mod sprite has a disallowed extension".to_owned());
        }
        let path = PathBuf::from(mod_file);
        if entry.package.is_empty() {
            if !is_sprite_file(&entry.inner) {
                return Err("mod sprite has a disallowed extension".to_owned());
            }
            let bytes = std::fs::read(&path).map_err(|err| format!("mod sprite: {err}"))?;
            if bytes.len() as u64 > MAX_ENTRY_BYTES {
                return Err("mod sprite too large".to_owned());
            }
            return Ok(bytes);
        }
        return read_zip_entry(&path, entry, "mod");
    }
    if entry.package.is_empty() {
        let path = safe_relative_path(dlc_dir, &entry.inner)
            .ok_or("DLC sprite path escapes DLC directory")?;
        let bytes = std::fs::read(&path).map_err(|err| format!("DLC sprite: {err}"))?;
        if bytes.len() as u64 > MAX_ENTRY_BYTES {
            return Err("DLC sprite too large".to_owned());
        }
        return Ok(bytes);
    }
    let package_path = safe_relative_path(dlc_dir, &entry.package)
        .ok_or("DLC package path escapes DLC directory")?;
    read_zip_entry(&package_path, entry, "DLC")
}

/// Přečte položku z (případně vnořeného) zip balíčku DLC
/// nebo modu; limity velikosti platí pro obojí.
fn read_zip_entry(package_path: &Path, entry: &DlcEntry, label: &str) -> Result<Vec<u8>, String> {
    let handle = std::fs::File::open(package_path)
        .map_err(|err| format!("{label} package {}: {err}", entry.package))?;
    let mut archive =
        zip::ZipArchive::new(handle).map_err(|err| format!("{label} package: {err}"))?;
    if entry.outer.is_empty() {
        let mut inner = archive
            .by_name(&entry.inner)
            .map_err(|err| format!("{label} sprite {}: {err}", entry.inner))?;
        let mut bytes = Vec::with_capacity(entry.size as usize);
        inner
            .by_ref()
            .take(MAX_ENTRY_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("{label} sprite: {err}"))?;
        if bytes.len() as u64 > MAX_ENTRY_BYTES {
            return Err(format!("{label} sprite too large"));
        }
        return Ok(bytes);
    }
    let nested_bytes = {
        let mut outer = archive
            .by_name(&entry.outer)
            .map_err(|err| format!("{label} package entry {}: {err}", entry.outer))?;
        if outer.size() > MAX_NESTED_ZIP_BYTES {
            return Err(format!("{label} nested package too large"));
        }
        let mut bytes = Vec::with_capacity(outer.size() as usize);
        outer
            .by_ref()
            .take(MAX_NESTED_ZIP_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|err| format!("{label} package: {err}"))?;
        bytes
    };
    let mut nested = zip::ZipArchive::new(Cursor::new(nested_bytes))
        .map_err(|err| format!("{label} nested package: {err}"))?;
    let mut inner = nested
        .by_name(&entry.inner)
        .map_err(|err| format!("{label} sprite {}: {err}", entry.inner))?;
    let mut bytes = Vec::with_capacity(entry.size as usize);
    inner
        .by_ref()
        .take(MAX_ENTRY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| format!("{label} sprite: {err}"))?;
    if bytes.len() as u64 > MAX_ENTRY_BYTES {
        return Err(format!("{label} sprite too large"));
    }
    Ok(bytes)
}

/// Dekóduje položku na obrázek: `.rgb` přímo, `.bcell` jako
/// kompozici prvního rámce (subcell obrázky se hledají
/// v indexu, včetně modů). Rastrové obrázky z modů
/// (png/jpg/webp) se nedekódují – servírují se tak, jak
/// jsou (viz `convert_entry`), do atlasu proto nepatří.
pub fn decode_entry(
    dlc_dir: &Path,
    index: &DlcIndex,
    entry: &DlcEntry,
) -> Result<RgbaImage, String> {
    let bytes = read_entry_bytes(dlc_dir, entry)?;
    match entry.extension().as_str() {
        "rgb" => decode_rgb(&bytes),
        "bcell" => compose_bcell(&bytes, |file_name| {
            let sub_entry = index.entry_for_file(file_name)?;
            let sub_bytes = read_entry_bytes(dlc_dir, sub_entry).ok()?;
            decode_rgb(&sub_bytes).ok()
        }),
        other => Err(format!("sprite .{other} cannot be decoded")),
    }
}

/// Rozměry výsledného obrázku položky bez dekódování
/// pixelů: `.rgb` je má v indexu z hlavičky, `.bcell`
/// kompozice se spočítá z prvního rámce stejně jako
/// v [`compose_bcell`] (hlavní obrázek na (0, 0), subcelly
/// podle transformací; chybějící subcell obrázky se
/// přeskočí, stejně jako při skládání). Sprite katalog
/// tak u postav s `.bcell` kandidátem nemusí hlásit
/// `width`/`height` null, když sprite endpoint PNG
/// o těchto rozměrech vrací. `None` pro rastrové sprity
/// modů a nečitelné/chybějící hlavní obrázky.
pub fn entry_dimensions(dlc_dir: &Path, index: &DlcIndex, entry: &DlcEntry) -> Option<(u32, u32)> {
    if let (Some(width), Some(height)) = (entry.width, entry.height) {
        return Some((width, height));
    }
    if entry.extension() != "bcell" {
        return None;
    }
    let bytes = read_entry_bytes(dlc_dir, entry).ok()?;
    let frames = parse_bcell(&bytes).ok()?;
    let frame = frames.first()?;
    // Stejné hledání obrázků jako decode_entry: položka
    // podle základu názvu, rozměry jen z `.rgb` hlavičky
    // v indexu (jiná položka by při dekódování selhala).
    let image_dimensions = |file_name: &str| {
        let sub_entry = index.entry_for_file(file_name)?;
        match (sub_entry.width, sub_entry.height) {
            (Some(width), Some(height)) => Some((width, height)),
            _ => None,
        }
    };
    let (main_width, main_height) = image_dimensions(&frame.image)?;
    let (mut min_x, mut min_y) = (0f32, 0f32);
    let (mut max_x, mut max_y) = (main_width as f32, main_height as f32);
    for subcell in &frame.subcells {
        let Some((width, height)) = image_dimensions(&subcell.image) else {
            continue;
        };
        min_x = min_x.min(subcell.x);
        min_y = min_y.min(subcell.y);
        max_x = max_x.max(subcell.x + width as f32 * subcell.scale);
        max_y = max_y.max(subcell.y + height as f32 * subcell.scale);
    }
    let width = (max_x - min_x).ceil().max(1.0) as u32;
    let height = (max_y - min_y).ceil().max(1.0) as u32;
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return None;
    }
    Some((width, height))
}

/// Převedený sprite z DLC nebo modu.
pub struct ConvertedSprite {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub etag: String,
    pub cache_hit: bool,
    /// "dlc" nebo "mod" podle původu položky.
    pub source: &'static str,
}

fn converted_cache_key(entry: &DlcEntry, flip: bool) -> String {
    let mut hasher = Sha256::new();
    hasher.update(INDEX_VERSION.to_be_bytes());
    hasher.update(entry.package.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry.outer.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry.inner.as_bytes());
    hasher.update(entry.origin.as_bytes());
    if let Some(mod_file) = &entry.mod_file {
        hasher.update(mod_file.as_bytes());
    }
    hasher.update(entry.mod_priority.to_be_bytes());
    hasher.update(entry.size.to_be_bytes());
    hasher.update([u8::from(flip)]);
    format!("{:x}", hasher.finalize())
}

/// Převede položku na obrázek pro prohlížeč: `.rgb`/`.bcell`
/// na PNG s diskovou cache `cache_dir/sprites/<otisk>.png`,
/// rastrový obrázek z modu (png/jpg/webp) se servíruje
/// beze změny (překlopení bez dekodéru nejde, vrací se
/// původní obrázek). Cache nikdy nezapisuje do `dlc/`
/// ani do mods složky; ETag nese původ (dlc/mod).
pub fn convert_entry(
    dlc_dir: &Path,
    cache_dir: &Path,
    index: &DlcIndex,
    entry: &DlcEntry,
    flip: bool,
) -> Result<ConvertedSprite, String> {
    let key = converted_cache_key(entry, flip);
    let source = entry.source_label();
    let etag = format!("\"{source}-{key}\"");
    let raster_type = match entry.extension().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        _ => None,
    };
    if let Some(content_type) = raster_type {
        let bytes = read_entry_bytes(dlc_dir, entry)?;
        if bytes.len() as u64 > crate::town_viewer::MAX_SPRITE_BYTES {
            return Err("sprite too large".to_owned());
        }
        return Ok(ConvertedSprite {
            bytes,
            content_type,
            etag,
            cache_hit: false,
            source,
        });
    }
    let cache_path = cache_dir.join("sprites").join(format!("{key}.png"));
    if let Ok(png) = std::fs::read(&cache_path)
        && png.starts_with(b"\x89PNG")
    {
        return Ok(ConvertedSprite {
            bytes: png,
            content_type: "image/png",
            etag,
            cache_hit: true,
            source,
        });
    }
    let image = decode_entry(dlc_dir, index, entry)?;
    let image = if flip {
        image.flipped_horizontally()
    } else {
        image
    };
    let png = encode_png(&image);
    if let Some(parent) = cache_path.parent()
        && std::fs::create_dir_all(parent).is_ok()
    {
        let tmp = parent.join(format!("{key}.png.tmp-{}", std::process::id()));
        if std::fs::write(&tmp, &png).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
        }
    }
    Ok(ConvertedSprite {
        bytes: png,
        content_type: "image/png",
        etag,
        cache_hit: false,
        source,
    })
}

// ---------------------------------------------------------------------
// Syntetický katalog z DLC (když provozovatel nedodal katalog)
// ---------------------------------------------------------------------

/// Sestaví sprite katalog z indexu DLC a slovníku BSv2 názvů,
/// aby viewer fungoval i bez dodaného `sprite_catalog.json` –
/// stačí úplné DLC v `dlc/`. Geometrie je přibližná: rámec je
/// 4× rozměr `.rgb` (stejné měřítko jako katalog normal
/// serveru), origin dole uprostřed, půdorys odhadnutý ze šířky
/// obrázku. Dodaný katalog má přednost a je přesnější.
pub fn synthetic_catalog(index: &DlcIndex) -> SpriteCatalog {
    let mut catalog = SpriteCatalog::default();
    for row in crate::sprite_names::SPRITE_NAMES {
        let (id, sprite, _flipped, decoration) = *row;
        let Some(entry) = index.candidate(sprite, false, false) else {
            continue;
        };
        let width = entry.width.unwrap_or(128).max(1) as f64;
        let height = entry.height.unwrap_or(128).max(1) as f64;
        let total_grid = (width / 16.0).round().clamp(2.0, 32.0);
        let grid = (total_grid / 2.0).max(1.0);
        let mut variants = Vec::new();
        let snow_entry = index.candidate(sprite, true, false);
        if snow_entry.is_some_and(|snow| snow.snow_package || snow.stem().contains("snow")) {
            variants.push("snow".to_owned());
        }
        let flipped_entry = index.candidate(sprite, false, true);
        if flipped_entry.is_some_and(|flipped| flipped.stem().contains("flip")) {
            variants.push("flipped_normal".to_owned());
            if variants.iter().any(|variant| variant == "snow") {
                variants.push("flipped_snow".to_owned());
            }
        }
        let internal =
            crate::game_names::building_name(id).map_or(sprite, |known| known.internal_name);
        let sprite_entry = SpriteEntry {
            name: internal.to_owned(),
            entry_type: Some(if decoration { "Decoration" } else { "Building" }.to_owned()),
            sprite: sprite.to_owned(),
            variants,
            grid_w: Some(grid),
            grid_h: Some(grid),
            loc_x: None,
            loc_y: None,
            frame_width: Some(width * 4.0),
            frame_height: Some(height * 4.0),
            frame_origin_x: Some(width * 2.0),
            frame_origin_y: Some(height * 4.0),
            flipped_frame_width: flipped_entry
                .and_then(|flipped| flipped.width)
                .map(|w| f64::from(w) * 4.0),
            flipped_frame_height: flipped_entry
                .and_then(|flipped| flipped.height)
                .map(|h| f64::from(h) * 4.0),
            flipped_frame_origin_x: flipped_entry
                .and_then(|flipped| flipped.width)
                .map(|w| f64::from(w) * 2.0),
            flipped_frame_origin_y: flipped_entry
                .and_then(|flipped| flipped.height)
                .map(|h| f64::from(h) * 4.0),
        };
        if decoration {
            catalog.decorations.insert(id.to_string(), sprite_entry);
        } else {
            catalog.buildings.insert(id.to_string(), sprite_entry);
        }
    }
    catalog
}

// ---------------------------------------------------------------------
// Manažer indexace na pozadí
// ---------------------------------------------------------------------

/// Stav DLC indexu pro API/UI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcIndexStatus {
    /// "disabled" | "idle" | "indexing" | "ready" | "empty" | "error"
    pub state: &'static str,
    pub packages: usize,
    pub entries: usize,
    pub error: Option<String>,
    /// Sprite položky z zapnutých modů (overlay).
    pub mod_entries: usize,
    /// Override zdroje modů použité v overlayi.
    pub mod_sources: usize,
}

impl DlcIndexStatus {
    pub fn disabled() -> Self {
        Self {
            state: "disabled",
            packages: 0,
            entries: 0,
            error: None,
            mod_entries: 0,
            mod_sources: 0,
        }
    }
}

#[derive(Default)]
enum ManagerState {
    #[default]
    Idle,
    Indexing {
        key: String,
    },
    Ready {
        key: String,
        index: Arc<DlcIndex>,
        catalog: Arc<SpriteCatalog>,
    },
    Error {
        key: String,
        message: String,
        retry_after: Instant,
    },
}

/// Líná indexace DLC na pozadí: první požadavek vieweru spustí
/// vlákno, dashboard ani start serveru na indexaci nečekají.
/// Změna DLC adresáře/cache/dodaného katalogu (klíč) spustí
/// novou indexaci; otisk balíčků v cache souboru zabrání
/// opakované práci při nezměněném DLC.
#[derive(Default)]
pub struct DlcIndexManager {
    state: Arc<Mutex<ManagerState>>,
}

fn manager_key(
    dlc_dir: &Path,
    cache_dir: &Path,
    extra: &HashSet<String>,
    mods: &[ModSpriteSource],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(dlc_dir.to_string_lossy().as_bytes());
    hasher.update(b"\0");
    hasher.update(cache_dir.to_string_lossy().as_bytes());
    let mut extra_sorted: Vec<&String> = extra.iter().collect();
    extra_sorted.sort();
    for stem in extra_sorted {
        hasher.update(b"\0");
        hasher.update(stem.as_bytes());
    }
    // Změna zapnutých modů (zdroj, priorita, obsah) spustí
    // novou indexaci s overlayí; bez modů se klíč nemění.
    hasher.update(b"\0mods\0");
    hasher.update(mod_sources_fingerprint(mods).as_bytes());
    format!("{:x}", hasher.finalize())
}

impl DlcIndexManager {
    /// Zajistí indexaci na pozadí a vrátí aktuální stav.
    /// `mods` jsou vítězné override zdroje zapnutých modů
    /// (prázdné = mody vypnuté, overlay se nevytváří).
    pub fn ensure_background(
        &self,
        dlc_dir: &Path,
        cache_dir: &Path,
        extra: &HashSet<String>,
        mods: &[ModSpriteSource],
    ) -> DlcIndexStatus {
        let key = manager_key(dlc_dir, cache_dir, extra, mods);
        {
            let state = self.state.lock().expect("dlc index mutex");
            match &*state {
                ManagerState::Ready {
                    key: ready_key,
                    index,
                    ..
                } if *ready_key == key => {
                    return DlcIndexStatus {
                        state: if index.entries_total == 0 {
                            "empty"
                        } else {
                            "ready"
                        },
                        packages: index.packages,
                        entries: index.entries_total,
                        error: index.errors.first().cloned(),
                        mod_entries: index.mod_entries,
                        mod_sources: index.mod_sources,
                    };
                }
                ManagerState::Indexing { key: indexing_key } if *indexing_key == key => {
                    return DlcIndexStatus {
                        state: "indexing",
                        packages: 0,
                        entries: 0,
                        error: None,
                        mod_entries: 0,
                        mod_sources: 0,
                    };
                }
                ManagerState::Error {
                    key: error_key,
                    message,
                    retry_after,
                } if *error_key == key && Instant::now() < *retry_after => {
                    return DlcIndexStatus {
                        state: "error",
                        packages: 0,
                        entries: 0,
                        error: Some(message.clone()),
                        mod_entries: 0,
                        mod_sources: 0,
                    };
                }
                _ => {}
            }
        }
        {
            let mut state = self.state.lock().expect("dlc index mutex");
            // Mezitím mohlo jiné vlákno indexaci spustit/dokončit.
            match &*state {
                ManagerState::Indexing { key: indexing_key } if *indexing_key == key => {
                    return DlcIndexStatus {
                        state: "indexing",
                        packages: 0,
                        entries: 0,
                        error: None,
                        mod_entries: 0,
                        mod_sources: 0,
                    };
                }
                ManagerState::Ready {
                    key: ready_key,
                    index,
                    ..
                } if *ready_key == key => {
                    return DlcIndexStatus {
                        state: if index.entries_total == 0 {
                            "empty"
                        } else {
                            "ready"
                        },
                        packages: index.packages,
                        entries: index.entries_total,
                        error: index.errors.first().cloned(),
                        mod_entries: index.mod_entries,
                        mod_sources: index.mod_sources,
                    };
                }
                _ => {}
            }
            *state = ManagerState::Indexing { key: key.clone() };
        }
        let state_handle = Arc::clone(&self.state);
        let dlc_dir = dlc_dir.to_path_buf();
        let cache_dir = cache_dir.to_path_buf();
        let extra = extra.clone();
        let mods = mods.to_vec();
        std::thread::spawn(move || {
            let started = Instant::now();
            tracing::info!(
                dlc_directory = %dlc_dir.display(),
                cache_directory = %cache_dir.display(),
                mod_sources = mods.len(),
                "town viewer: indexuji DLC sprity na pozadí"
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut index = load_or_build_index(&dlc_dir, &cache_dir, &extra);
                // Overlay modů až nad DLC indexem z cache;
                // do cache souboru se mody nezapisují.
                apply_mod_overlay(&mut index, &mods);
                let catalog = synthetic_catalog(&index);
                (index, catalog)
            }));
            let mut state = state_handle.lock().expect("dlc index mutex");
            // Klíč se mezitím mohl změnit (jiná konfigurace);
            // výsledek pro starý klíč zahodíme.
            let still_current = matches!(
                &*state,
                ManagerState::Indexing { key: current } if *current == key
            );
            if !still_current {
                return;
            }
            *state = match result {
                Ok((index, catalog)) => {
                    tracing::info!(
                        packages = index.packages,
                        entries = index.entries_total,
                        mod_entries = index.mod_entries,
                        mod_sources = index.mod_sources,
                        catalog_entries = catalog.len(),
                        errors = index.errors.len(),
                        first_error = index.errors.first().map(String::as_str),
                        elapsed_ms = started.elapsed().as_millis(),
                        "town viewer: indexace DLC spritů hotová"
                    );
                    ManagerState::Ready {
                        key,
                        index: Arc::new(index),
                        catalog: Arc::new(catalog),
                    }
                }
                Err(_) => {
                    tracing::warn!(
                        elapsed_ms = started.elapsed().as_millis(),
                        "town viewer: indexace DLC spritů selhala"
                    );
                    ManagerState::Error {
                        key,
                        message: "DLC indexing failed".to_owned(),
                        retry_after: Instant::now() + Duration::from_secs(60),
                    }
                }
            };
        });
        DlcIndexStatus {
            state: "indexing",
            packages: 0,
            entries: 0,
            error: None,
            mod_entries: 0,
            mod_sources: 0,
        }
    }

    /// Hotový index a syntetický katalog, pokud indexace doběhla.
    pub fn ready(&self) -> Option<(Arc<DlcIndex>, Arc<SpriteCatalog>)> {
        let state = self.state.lock().expect("dlc index mutex");
        match &*state {
            ManagerState::Ready { index, catalog, .. } => {
                Some((Arc::clone(index), Arc::clone(catalog)))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb4444(width: u16, height: u16, pixels: &[u16]) -> Vec<u8> {
        let mut bytes = vec![0, 0, 0, 0x20];
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        for pixel in pixels {
            bytes.extend_from_slice(&pixel.to_le_bytes());
        }
        bytes
    }

    fn rgb8888(width: u16, height: u16, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0, 0, 0, 0x00];
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        bytes.extend_from_slice(pixels);
        bytes
    }

    #[test]
    fn decode_rgb4444_and_rgb8888() {
        // R=15,G=14,B=2,A=15 (žlutá), průhledná, poloprůhledná.
        let image = decode_rgb(&rgb4444(3, 1, &[0xfe2f, 0x0000, 0x1118])).unwrap();
        assert_eq!((image.width, image.height), (3, 1));
        assert_eq!(&image.pixels[0..4], &[255, 238, 34, 255]);
        assert_eq!(&image.pixels[4..8], &[0, 0, 0, 0]);
        assert_eq!(&image.pixels[8..12], &[17, 17, 17, 136]);

        let image = decode_rgb(&rgb8888(2, 1, &[255, 202, 26, 255, 1, 2, 3, 4])).unwrap();
        assert_eq!(&image.pixels[0..4], &[255, 202, 26, 255]);
        assert_eq!(&image.pixels[4..8], &[1, 2, 3, 4]);

        assert!(decode_rgb(&[0, 0, 0, 0x7f, 1, 0, 1, 0, 0, 0]).is_err());
        assert!(decode_rgb(&rgb4444(4, 4, &[0; 3])).is_err());
        assert!(decode_rgb(&[]).is_err());
    }

    #[test]
    fn encode_rgb_round_trips_through_decoder() {
        let original = decode_rgb(&rgb8888(
            2,
            2,
            &[255, 202, 26, 255, 1, 2, 3, 4, 0, 0, 0, 0, 17, 34, 51, 136],
        ))
        .unwrap();
        // RGBA8888 je bezeztrátový.
        let encoded = encode_rgb8888(&original).unwrap();
        assert_eq!(decode_rgb(&encoded).unwrap(), original);
        // RGBA4444 kvantuje na nibbly (x >> 4) * 17.
        let encoded = encode_rgb4444(&original).unwrap();
        assert_eq!(encoded.len(), 8 + 2 * 2 * 2);
        let decoded = decode_rgb(&encoded).unwrap();
        assert_eq!(&decoded.pixels[0..4], &[255, 204, 17, 255]);
        assert_eq!(&decoded.pixels[4..8], &[0, 0, 0, 0]);
        assert_eq!(&decoded.pixels[12..16], &[17, 34, 51, 136]);
        // Prázdný obrázek a nesedící buffer se odmítnou.
        let empty = RgbaImage {
            width: 0,
            height: 1,
            pixels: Vec::new(),
        };
        assert!(encode_rgb8888(&empty).is_err());
        assert!(encode_rgb4444(&empty).is_err());
    }

    #[test]
    fn png_encoding_has_header_and_dimensions() {
        let image = decode_rgb(&rgb4444(2, 2, &[0xffff; 4])).unwrap();
        let png = encode_png(&image);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        // IHDR: šířka/výška big-endian na offsetu 16/20.
        assert_eq!(&png[16..20], &2u32.to_be_bytes());
        assert_eq!(&png[20..24], &2u32.to_be_bytes());
        assert!(png.ends_with(b"IEND\xaeB`\x82"));
    }

    fn bcell_bytes() -> Vec<u8> {
        let mut bytes = b"bcell13".to_vec();
        bytes.push(1);
        bytes.extend_from_slice(&1u16.to_le_bytes());
        let name = |bytes: &mut Vec<u8>, value: &str| {
            bytes.push((value.len() + 1) as u8);
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        };
        name(&mut bytes, "main_image_1.rgb");
        bytes.extend_from_slice(&41.666f32.to_le_bytes());
        bytes.extend_from_slice(&[0xf5, 0xff, 0xce, 0xff, 0x00]);
        bytes.push(2);
        // Stín pod hlavním obrázkem.
        name(&mut bytes, "SHADOW");
        name(&mut bytes, "SHADOW.rgb");
        for value in [-1.0f32, 1.0, 1.0, 0.0, 0.0, 0.5, 1.0] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        // null subcell se přeskočí.
        name(&mut bytes, "null");
        name(&mut bytes, "null");
        for value in [f32::NAN; 6] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0f32.to_le_bytes());
        bytes
    }

    #[test]
    fn bcell_parse_and_compose_first_frame() {
        let frames = parse_bcell(&bcell_bytes()).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].image, "main_image_1.rgb");
        assert_eq!(frames[0].subcells.len(), 1);
        assert_eq!(frames[0].subcells[0].name, "SHADOW");

        let main = decode_rgb(&rgb4444(2, 2, &[0xf00f; 4])).unwrap();
        let shadow = decode_rgb(&rgb4444(2, 1, &[0x000f; 2])).unwrap();
        let composed = compose_bcell(&bcell_bytes(), |file| match file {
            "main_image_1.rgb" => Some(main.clone()),
            "SHADOW.rgb" => Some(shadow.clone()),
            _ => None,
        })
        .unwrap();
        // Stín posunutý o (-1, 1) rozšiřuje plátno na 3x2.
        assert_eq!((composed.width, composed.height), (3, 2));
        // Hlavní obrázek (červený) je nad stínem.
        let center = (3 + 1) * 4;
        assert_eq!(&composed.pixels[center..center + 4], &[255, 0, 0, 255]);

        assert!(parse_bcell(b"nope").is_err());
        assert!(compose_bcell(&bcell_bytes(), |_| None).is_err());
    }

    #[test]
    fn entry_dimensions_from_bcell_first_frame() {
        // .bcell položka rozměry v indexu nemá; spočítají
        // se z hlavního obrázku a subcell stejně jako
        // plátno compose_bcell (stín -1,1 -> 3x2).
        let dir = std::env::temp_dir().join(format!("gsr-dims-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("homer_idle.bcell"), bcell_bytes()).unwrap();
        let entry = |inner: &str, width: Option<u32>, height: Option<u32>| DlcEntry {
            inner: inner.to_owned(),
            size: 100,
            width,
            height,
            ..Default::default()
        };
        let mut index = DlcIndex::default();
        index.entries.insert(
            "homer_idle".to_owned(),
            vec![entry("homer_idle.bcell", None, None)],
        );
        index.entries.insert(
            "main_image_1".to_owned(),
            vec![entry("main_image_1.rgb", Some(2), Some(2))],
        );
        index.entries.insert(
            "shadow".to_owned(),
            vec![entry("SHADOW.rgb", Some(2), Some(1))],
        );
        let bcell = index.entries["homer_idle"][0].clone();
        assert_eq!(entry_dimensions(&dir, &index, &bcell), Some((3, 2)));
        // .rgb vrací rozměry z indexu, rastrový mod null.
        let rgb = index.entries["main_image_1"][0].clone();
        assert_eq!(entry_dimensions(&dir, &index, &rgb), Some((2, 2)));
        let raster = entry("novy.png", None, None);
        assert_eq!(entry_dimensions(&dir, &index, &raster), None);
        // Chybějící hlavní obrázek: None, ne panika.
        let mut empty = DlcIndex::default();
        empty
            .entries
            .insert("homer_idle".to_owned(), vec![bcell.clone()]);
        assert_eq!(entry_dimensions(&dir, &empty, &bcell), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn synthetic_dlc() -> (PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("gsr-dlc-{}", uuid::Uuid::new_v4()));
        let dlc = root.join("dlc");
        let cache = root.join("cache");
        std::fs::create_dir_all(dlc.join("4.69")).unwrap();
        let house = rgb4444(4, 2, &[0xfe2f; 8]);
        let house_flipped = rgb4444(4, 2, &[0x0f0f; 8]);
        let shadow = rgb4444(2, 1, &[0x000f; 2]);
        let nested = zip_bytes(&[
            ("simpsonshouse.rgb", &house),
            ("simpsonshouseflipped.rgb", &house_flipped),
            ("SHADOW.rgb", &shadow),
            ("unrelated_character_image_1.rgb", &house),
        ]);
        let package = zip_bytes(&[("0", b"BGrm index"), ("1", &nested)]);
        std::fs::write(
            dlc.join("4.69").join("BuildDecoGame-25-r497432-ABC.zip"),
            package,
        )
        .unwrap();
        // Zimní balíček se stejným názvem sprite.
        let snow_house = rgb4444(4, 2, &[0xffff; 8]);
        let snow_nested = zip_bytes(&[("simpsonshouse.rgb", &snow_house)]);
        let snow_package = zip_bytes(&[("0", b"BGrm"), ("1", &snow_nested)]);
        std::fs::write(
            dlc.join("4.69").join("ChristmasGame-25-r497000-XYZ.zip"),
            snow_package,
        )
        .unwrap();
        // Balíček bez grafiky se neindexuje.
        std::fs::write(
            dlc.join("4.69").join("Gamescripts-r497432.zip"),
            zip_bytes(&[("1", &nested)]),
        )
        .unwrap();
        (dlc, cache)
    }

    #[test]
    fn index_synthetic_dlc_and_convert_with_cache() {
        let (dlc, cache) = synthetic_dlc();
        let extra = HashSet::new();
        let index = load_or_build_index(&dlc, &cache, &extra);
        assert_eq!(index.packages, 2);
        // simpsonshouse (2x), flipped, shadow; unrelated ne.
        assert_eq!(index.entries_total, 4);
        assert!(cache.join("dlc-index.json").is_file());

        // Neutrální varianta z BuildDeco, snow ze zimního balíčku.
        let neutral = index.candidate("simpsonshouse", false, false).unwrap();
        assert!(neutral.package.contains("BuildDecoGame"));
        assert_eq!((neutral.width, neutral.height), (Some(4), Some(2)));
        let snow = index.candidate("simpsonshouse", true, false).unwrap();
        assert!(snow.snow_package);
        let flipped = index.candidate("simpsonshouse", false, true).unwrap();
        assert_eq!(flipped.inner, "simpsonshouseflipped.rgb");

        // Převod + cache hit, nic se nezapisuje do dlc/.
        let first = convert_entry(&dlc, &cache, &index, neutral, false).unwrap();
        assert!(!first.cache_hit);
        assert!(first.bytes.starts_with(b"\x89PNG"));
        let second = convert_entry(&dlc, &cache, &index, neutral, false).unwrap();
        assert!(second.cache_hit);
        assert_eq!(first.bytes, second.bytes);
        assert_eq!(first.etag, second.etag);

        // Index z cache při nezměněném DLC.
        let reloaded = load_or_build_index(&dlc, &cache, &extra);
        assert_eq!(reloaded.fingerprint, index.fingerprint);
        assert_eq!(reloaded.entries_total, index.entries_total);

        // Syntetický katalog bez dodaného sprite_catalog.json.
        let catalog = synthetic_catalog(&index);
        let entry = catalog.entry(1).expect("SimpsonHome in synthetic catalog");
        assert_eq!(entry.sprite, "simpsonshouse");
        assert!(entry.variants.iter().any(|v| v == "snow"));
        assert!(entry.variants.iter().any(|v| v == "flipped_normal"));
        assert_eq!(entry.frame_width, Some(16.0));

        std::fs::remove_dir_all(dlc.parent().unwrap()).ok();
    }

    #[test]
    fn candidate_fallback_flips_neutral_and_uses_neutral_for_snow() {
        let mut index = DlcIndex::default();
        index.entries.insert(
            "kwikemart".to_owned(),
            vec![DlcEntry {
                package: "BuildDecoGame-25-r497432.zip".to_owned(),
                outer: "1".to_owned(),
                inner: "kwikemart.rgb".to_owned(),
                size: 100,
                width: Some(10),
                height: Some(8),
                revision: 497_432,
                snow_package: false,
                ..Default::default()
            }],
        );
        let (entry, flip) = index
            .candidate_with_fallback("kwikemart", false, true)
            .unwrap();
        assert_eq!(entry.inner, "kwikemart.rgb");
        assert!(flip);
        let (_, flip) = index
            .candidate_with_fallback("kwikemart", true, false)
            .unwrap();
        assert!(!flip);
        assert!(
            index
                .candidate_with_fallback("nope", false, false)
                .is_none()
        );
        assert_eq!(
            candidate_stems("simpsonshouse", true, false)[0],
            "simpsonshousesnow"
        );
    }

    #[test]
    fn candidate_finds_first_frame_suffix_and_catalog_keeps_id() {
        // Známé ID 1 (simpsonshouse) má v DLC jen první
        // rámec, ne přesný simpsonshouse.rgb. ID se přesto
        // musí dostat do syntetického katalogu.
        let mut index = DlcIndex::default();
        index.entries.insert(
            "simpsonshouse_image_1".to_owned(),
            vec![DlcEntry {
                package: "BuildDecoGame-25-r497432.zip".to_owned(),
                outer: "1".to_owned(),
                inner: "simpsonshouse_image_1.rgb".to_owned(),
                size: 100,
                width: Some(10),
                height: Some(8),
                revision: 497_432,
                snow_package: false,
                ..Default::default()
            }],
        );
        let entry = index.candidate("simpsonshouse", false, false).unwrap();
        assert_eq!(entry.inner, "simpsonshouse_image_1.rgb");
        let catalog = synthetic_catalog(&index);
        assert_eq!(
            catalog.entry(1).expect("ID 1 v katalogu").sprite,
            "simpsonshouse"
        );
    }

    #[test]
    fn character_candidate_prefers_idle_and_index_covers_characters() {
        let entry = |inner: &str, package: &str, snow_package: bool| DlcEntry {
            package: package.to_owned(),
            outer: "1".to_owned(),
            inner: inner.to_owned(),
            size: 100,
            width: Some(10),
            height: Some(20),
            revision: 497_432,
            snow_package,
            ..Default::default()
        };
        let mut index = DlcIndex::default();
        index.entries.insert(
            "homer_dance".to_owned(),
            vec![entry("homer_dance.rgb", "Game-25.zip", false)],
        );
        index.entries.insert(
            "homer_idle".to_owned(),
            vec![
                entry("homer_idle.rgb", "Menu-25.zip", false),
                entry("homer_idle.bcell", "Game-25.zip", false),
            ],
        );
        index.entries.insert(
            "homer_idle_snow".to_owned(),
            vec![entry("homer_idle_snow.rgb", "ChristmasGame-25.zip", true)],
        );
        // Cizí sprite se stejným prefixem bez podtržítka ne.
        index.entries.insert(
            "homerzilla".to_owned(),
            vec![entry("homerzilla.rgb", "Game-25.zip", false)],
        );
        let best = index.candidate_for_character("homer").unwrap();
        assert_eq!(best.inner, "homer_idle.bcell");
        assert!(index.candidate_for_character("").is_none());
        assert!(index.candidate_for_character("nope").is_none());
        // Indexace zahrnuje základy postav i jejich varianty.
        let relevant = relevant_stems(&HashSet::new());
        assert!(relevant.contains("homer"));
        assert!(relevant.contains("homeridle"));
        assert!(relevant.contains("homer_idle"));
        assert!(base_stems(&HashSet::new()).contains("homer"));
    }

    fn mod_source(
        root: &Path,
        folder: &str,
        relative: &str,
        priority: i64,
        bytes: &[u8],
    ) -> ModSpriteSource {
        let path = root.join(folder).join("dlc").join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        ModSpriteSource {
            relative: relative.to_owned(),
            path,
            folder: folder.to_owned(),
            priority,
        }
    }

    #[test]
    fn mod_overlay_replaces_package_and_wins_over_dlc() {
        let (dlc, cache) = synthetic_dlc();
        let root = dlc.parent().unwrap().to_path_buf();
        let extra = HashSet::new();
        // Bez modů: index beze změny (vypnuté mody).
        let mut index = load_or_build_index(&dlc, &cache, &extra);
        let fingerprint = index.fingerprint.clone();
        apply_mod_overlay(&mut index, &[]);
        assert_eq!(index.fingerprint, fingerprint);
        assert_eq!(index.mod_entries, 0);
        assert_eq!(
            index
                .candidate("simpsonshouse", false, false)
                .unwrap()
                .source_label(),
            "dlc"
        );

        // Mod přepíše BuildDeco balíček: jeho sprity nahradí
        // DLC položky téhož balíčku (flipped z DLC zmizí),
        // snow z jiného DLC balíčku zůstane.
        let mod_house = rgb4444(2, 2, &[0x0f0f; 4]);
        let nested = zip_bytes(&[
            ("simpsonshouse.rgb", &mod_house),
            ("novy_sprite.rgb", &mod_house),
        ]);
        let package = zip_bytes(&[("0", b"BGrm"), ("1", &nested)]);
        let source = mod_source(
            &root,
            "muj-mod",
            "4.69/BuildDecoGame-25-r497432-ABC.zip",
            5,
            &package,
        );
        apply_mod_overlay(&mut index, &[source]);
        assert_eq!(index.mod_sources, 1);
        assert_eq!(index.mod_entries, 2);
        let neutral = index.candidate("simpsonshouse", false, false).unwrap();
        assert!(neutral.is_mod());
        assert_eq!(neutral.mod_folder.as_deref(), Some("muj-mod"));
        assert_eq!((neutral.width, neutral.height), (Some(2), Some(2)));
        // Snow dál z DLC zimního balíčku.
        let snow = index.candidate("simpsonshouse", true, false).unwrap();
        assert!(!snow.is_mod() && snow.snow_package);
        // Flipped z přepsaného balíčku je pryč, fallback
        // překlopí neutrální sprite modu.
        let (flipped, flip) = index
            .candidate_with_fallback("simpsonshouse", false, true)
            .unwrap();
        assert!(flipped.is_mod() && flip);
        // Nový sprite modu mimo slovníky je v indexu.
        assert!(
            index
                .candidate("novy_sprite", false, false)
                .unwrap()
                .is_mod()
        );
        // Převod čte z modu, cache mimo dlc/ i mods.
        let converted = convert_entry(&dlc, &cache, &index, neutral, false).unwrap();
        assert_eq!(converted.source, "mod");
        assert!(converted.etag.contains("mod-"));
        assert!(converted.bytes.starts_with(b"\x89PNG"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn mod_priority_and_loose_raster_sprite() {
        let root = std::env::temp_dir().join(format!("gsr-mod-sprite-{}", uuid::Uuid::new_v4()));
        let dlc = root.join("dlc");
        let cache = root.join("cache");
        std::fs::create_dir_all(&dlc).unwrap();
        let mut index = build_index(&dlc, &HashSet::new());
        // Dva mody, různé balíčky, stejný sprite: vyšší
        // priorita vyhrává. Vítěze téhož balíčku určuje
        // index modů, sem dorazí jen vítězný zdroj.
        let low = rgb4444(2, 1, &[0x000f; 2]);
        let high = rgb4444(3, 1, &[0xffff; 3]);
        let low_pkg = zip_bytes(&[("kwikemart.rgb", &low)]);
        let high_pkg = zip_bytes(&[("kwikemart.rgb", &high)]);
        let sources = vec![
            mod_source(&root, "nizky", "LowGame-1.zip", 1, &low_pkg),
            mod_source(&root, "vysoky", "HighGame-1.zip", 9, &high_pkg),
            // Volný rastrový sprite modu.
            mod_source(&root, "vysoky", "muj_obrazek.png", 9, b"\x89PNG-fake"),
            // Nepovolená přípona se přeskočí.
            mod_source(&root, "vysoky", "zlo.exe", 9, b"MZ"),
        ];
        apply_mod_overlay(&mut index, &sources);
        let winner = index.candidate("kwikemart", false, false).unwrap();
        assert_eq!(winner.mod_folder.as_deref(), Some("vysoky"));
        assert_eq!(winner.width, Some(3));
        let raster = index.candidate("muj_obrazek", false, false).unwrap();
        let converted = convert_entry(&dlc, &cache, &index, raster, false).unwrap();
        assert_eq!(converted.content_type, "image/png");
        assert_eq!(converted.bytes, b"\x89PNG-fake");
        assert_eq!(converted.source, "mod");
        assert!(index.candidate("zlo", false, false).is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn manager_indexes_in_background() {
        let (dlc, cache) = synthetic_dlc();
        let manager = DlcIndexManager::default();
        let status = manager.ensure_background(&dlc, &cache, &HashSet::new(), &[]);
        assert_eq!(status.state, "indexing");
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some((index, catalog)) = manager.ready() {
                assert_eq!(index.entries_total, 4);
                assert!(catalog.entry(1).is_some());
                break;
            }
            assert!(Instant::now() < deadline, "indexing did not finish");
            std::thread::sleep(Duration::from_millis(20));
        }
        let status = manager.ensure_background(&dlc, &cache, &HashSet::new(), &[]);
        assert_eq!(status.state, "ready");
        assert_eq!(status.entries, 4);
        std::fs::remove_dir_all(dlc.parent().unwrap()).ok();
    }
}
