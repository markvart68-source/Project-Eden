//! Ukázkový mod title screenu Project Eden.
//!
//! Návrh (Simpsonovi a Eden, nápis PROJECT EDEN TSO
//! SERVER) je v repozitáři jako base64 PNG v
//! `examples/mods/project-eden-title-screen/source/` — celý
//! návrh, pozadí bez UI prvků a samotné logo. Příkaz
//! `mods install-title-screen` z něj vygeneruje hotový mod
//! do mods složky: manifest, `.rgb` grafiku ve variantách
//! pro zařízení, `titlescreen.mnt`/`.mns` a override balíček
//! SystemMenus. Tlačítka, jméno, level a progress v návrhu
//! nejsou zapečené do pozadí, vykresluje je klient dynamicky
//! podle layoutu v `.mnt`.
//!
//! Mod se instaluje **vypnutý** (`enabled = false`):
//! override balíček SystemMenus obsahuje jen title screen
//! komponenty, ne ostatní menu z původního balíčku
//! (login/vytvoření účtu), a klient si balíčky ověřuje proti
//! DLC indexu (velikost/CRC). Zapnutí proto patří až po
//! živém ověření v reálném klientovi; viz
//! `examples/mods/project-eden-title-screen/README.md`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;

use crate::town_viewer_dlc::{RgbaImage, decode_rgb, encode_rgb4444};

/// Název složky modu v mods adresáři.
pub const MOD_FOLDER: &str = "project-eden-title-screen";
/// Relativní DLC cesta override balíčku SystemMenus
/// (stejná, jakou klient stahuje podle DLC indexu 4.69).
pub const SYSTEM_MENUS_PACKAGE: &str =
    "4_62_FoodWars_K7U9NJ6IH37B/SystemMenus-r489034-ZQF3WHG4.zip";

const BACKGROUND_PNG_B64: &str =
    include_str!("../examples/mods/project-eden-title-screen/source/background.png.b64");
const LOGO_PNG_B64: &str =
    include_str!("../examples/mods/project-eden-title-screen/source/logo.png.b64");

/// Manifest generovaného modu (vypnutý, dokud ho provozovatel
/// po živém ověření nezapne v dashboardu nebo ručně).
pub const MANIFEST_TOML: &str = "\
name = \"Project Eden title screen\"
version = \"1.0\"
description = \"Vlastní title screen Project Eden TSO Server (pozadí a logo jako .rgb, layout titlescreen.mnt). Experimentální: zapnout až po ověření v klientovi.\"
priority = 10
enabled = false
";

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
pub struct ModFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
}

/// Sestaví všechny soubory title screen modu v paměti:
/// manifest, `.rgb` pozadí a logo ve variantách pro
/// zařízení (každé s `.txt` rozměry), `titlescreen.mnt/.mns`
/// a override balíček SystemMenus (vnější zip s položkami
/// `0` a `1` jako DLC balíčky; `1` je vnořený zip
/// s komponentami v kořenu).
pub fn build_title_screen_mod() -> Result<Vec<ModFile>, String> {
    let background = decode_b64_png(BACKGROUND_PNG_B64)?;
    let logo = decode_b64_png(LOGO_PNG_B64)?;
    let mut files = vec![ModFile {
        path: PathBuf::from("mod.toml"),
        bytes: MANIFEST_TOML.as_bytes().to_vec(),
    }];
    let mut package_entries: Vec<(String, Vec<u8>)> = vec![
        (
            "titlescreen.mnt".to_owned(),
            TITLESCREEN_MNT.as_bytes().to_vec(),
        ),
        (
            "titlescreen.mns".to_owned(),
            TITLESCREEN_MNS.as_bytes().to_vec(),
        ),
    ];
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
            // Round-trip kontrola vlastním dekodérem.
            let decoded = decode_rgb(&rgb)?;
            if decoded.width != image.width || decoded.height != image.height {
                return Err(format!("rgb round-trip failed for {name}-{variant}"));
            }
            let dimensions = format!("{},{}", image.width, image.height);
            files.push(ModFile {
                path: PathBuf::from(format!("dlc/title-screen/{variant}/{name}.rgb")),
                bytes: rgb.clone(),
            });
            files.push(ModFile {
                path: PathBuf::from(format!("dlc/title-screen/{variant}/{name}.txt")),
                bytes: dimensions.clone().into_bytes(),
            });
            if variant == "retina" {
                package_entries.push((format!("{name}.rgb"), rgb));
                package_entries.push((format!("{name}.txt"), dimensions.into_bytes()));
            }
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
    // Override balíček SystemMenus ve struktuře DLC balíčků:
    // vnější zip s položkou 1 (vnořený zip komponent).
    // Položka 0 (BGrm index) se negeneruje; klient ji podle
    // dosavadních vzorků používá jako index položek a její
    // absence patří k věcem k živému ověření.
    let mut inner = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in &package_entries {
        inner
            .start_file(name, options)
            .map_err(|err| format!("zip: {err}"))?;
        inner
            .write_all(bytes)
            .map_err(|err| format!("zip: {err}"))?;
    }
    let inner = inner
        .finish()
        .map_err(|err| format!("zip: {err}"))?
        .into_inner();
    let mut outer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    outer
        .start_file("1", options)
        .map_err(|err| format!("zip: {err}"))?;
    outer
        .write_all(&inner)
        .map_err(|err| format!("zip: {err}"))?;
    let outer = outer
        .finish()
        .map_err(|err| format!("zip: {err}"))?
        .into_inner();
    files.push(ModFile {
        path: PathBuf::from("dlc").join(SYSTEM_MENUS_PACKAGE),
        bytes: outer,
    });
    Ok(files)
}

/// Nainstaluje title screen mod do mods složky
/// (`<mods_dir>/project-eden-title-screen/`). Existující
/// soubory modu přepíše, cizí soubory nechá být. Vrací
/// cestu modu a počet zapsaných souborů.
pub fn install_title_screen_mod(mods_dir: &Path) -> Result<(PathBuf, usize), String> {
    let files = build_title_screen_mod()?;
    let mod_dir = mods_dir.join(MOD_FOLDER);
    for file in &files {
        let target = mod_dir.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        std::fs::write(&target, &file.bytes)
            .map_err(|err| format!("{}: {err}", target.display()))?;
    }
    Ok((mod_dir, files.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town_viewer_dlc::encode_png;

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
        // Manifest je platný a mod je výchozí vypnutý.
        let manifest = files.iter().find(|f| f.path.ends_with("mod.toml")).unwrap();
        let text = String::from_utf8(manifest.bytes.clone()).unwrap();
        assert!(text.contains("enabled = false"));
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

    #[test]
    fn install_writes_mod_and_index_sees_it_disabled() {
        let dir =
            std::env::temp_dir().join(format!("eden-title-screen-mod-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mod_dir, count) = install_title_screen_mod(&dir).unwrap();
        assert!(count > 10);
        assert!(mod_dir.join("mod.toml").is_file());
        // Index modů mod vidí, je platný, ale vypnutý,
        // takže se z něj nic neservíruje ani při zapnutých
        // modech celkově.
        let manager = crate::mods::ModsManager::new(true, dir.clone());
        let snapshot = manager.snapshot();
        assert_eq!(snapshot.mods.len(), 1);
        let info = &snapshot.mods[0];
        assert!(info.valid, "error: {:?}", info.error);
        assert!(!info.enabled);
        assert!(info.active_overrides.is_empty());
        assert!(
            info.overrides
                .iter()
                .any(|path| path.ends_with("SystemMenus-r489034-ZQF3WHG4.zip"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
