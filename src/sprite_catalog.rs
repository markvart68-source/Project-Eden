//! Sprite katalog a atlas pro town viewer a prohlížeč
//! herních dat.
//!
//! Katalog se staví z generovaných slovníků (budovy,
//! dekorace, postavy), z indexu úplného DLC provozovatele
//! (včetně overlaye zapnutých modů, viz `town_viewer_dlc`)
//! a z případného dodaného `sprite_catalog.json`. Žádný
//! katalog ani assety jiného serveru se nekopírují; bez DLC
//! katalog ukazuje slovníkové položky jako schematické.
//! Kategorie: `buildings`, `decorations`, `characters`,
//! `skins` (skiny ze slovníků/indexu/dodaného katalogu) a
//! `sprites` (další sprity z indexu, typicky nové sprity
//! modů mimo slovníky).
//!
//! Atlas seskupí vybrané dekódované sprity (`.rgb`/`.bcell`
//! z DLC/modů) do PNG stránek s manifestem obdélníků, aby
//! katalog/dashboard nemusel načítat desítky obrázků zvlášť.
//! Limity: počet spritů, rozměr stránky, celkový počet
//! pixelů; výsledek cachuje volající mimo `dlc/` s ETagem.
//! Rastrové sprity modů (png/jpg/webp) do atlasu nepatří
//! (nedekódují se), servírují se jednotlivě.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::town_viewer::SpriteCatalog;
use crate::town_viewer_dlc::{DlcEntry, DlcIndex, RgbaImage, encode_png};

/// Kategorie sprite katalogu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogCategory {
    All,
    Buildings,
    Decorations,
    Characters,
    Skins,
    Sprites,
}

impl CatalogCategory {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" | "" => Some(Self::All),
            "buildings" => Some(Self::Buildings),
            "decorations" => Some(Self::Decorations),
            "characters" => Some(Self::Characters),
            "skins" => Some(Self::Skins),
            "sprites" => Some(Self::Sprites),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Buildings => "buildings",
            Self::Decorations => "decorations",
            Self::Characters => "characters",
            Self::Skins => "skins",
            Self::Sprites => "sprites",
        }
    }
}

/// Jedna položka sprite katalogu.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogEntry {
    pub category: &'static str,
    /// ID ze slovníku; `None` pro sprity jen z indexu/modů.
    pub id: Option<u32>,
    pub name: String,
    pub internal_name: String,
    /// Základ názvu sprite souboru (malými písmeny).
    pub sprite: String,
    pub decoration: bool,
    pub deprecated: bool,
    /// Zdroj obrázku: "assets" (dodaný katalog), "mod"
    /// (zapnutý mod), "dlc" (přímé DLC), "dlc-indexing"
    /// nebo "schematic" (obrázek není k dispozici).
    pub source: &'static str,
    pub has_sprite: bool,
    /// Varianty nalezené v indexu/katalogu: snow, flipped.
    pub variants: Vec<&'static str>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Balíček, ze kterého sprite pochází (DLC/mod).
    pub package: Option<String>,
    /// Složka modu pro `source == "mod"`.
    pub mod_folder: Option<String>,
}

/// Souhrn katalogu podle kategorií a zdrojů.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogSummary {
    pub total: usize,
    pub buildings: usize,
    pub decorations: usize,
    pub characters: usize,
    pub skins: usize,
    pub sprites: usize,
    pub with_sprite: usize,
    pub from_mods: usize,
    pub from_dlc: usize,
    pub from_assets: usize,
}

fn is_skin_name(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("skin")
        && !lower.contains("skinner")
        && !lower.contains("skinny")
        && !lower.contains("asking")
        && !lower.contains("mattressking")
        && !lower.contains("kevinskindling")
}

fn variants_of(index: Option<&DlcIndex>, sprite: &str) -> Vec<&'static str> {
    let mut variants = Vec::new();
    if let Some(index) = index {
        if index
            .candidate(sprite, true, false)
            .is_some_and(|entry| entry.snow_package || entry.stem_lower().contains("snow"))
        {
            variants.push("snow");
        }
        if index
            .candidate(sprite, false, true)
            .is_some_and(|entry| entry.stem_lower().contains("flip"))
        {
            variants.push("flipped");
        }
    }
    variants
}

fn entry_from_candidate(
    mut entry: CatalogEntry,
    candidate: Option<&DlcEntry>,
    supplied: bool,
    indexing: bool,
    dimensions: &dyn Fn(&DlcEntry) -> Option<(u32, u32)>,
) -> CatalogEntry {
    match candidate {
        Some(found) => {
            entry.source = found.source_label();
            entry.has_sprite = true;
            // `.bcell` kandidát (typicky postava) rozměry
            // v indexu nemá; doplní je resolver z prvního
            // rámce kompozice, ať katalog nehlásí null,
            // když sprite endpoint PNG rozměry vrací.
            let resolved = match (found.width, found.height) {
                (Some(width), Some(height)) => Some((width, height)),
                _ => dimensions(found),
            };
            entry.width = resolved.map(|(width, _)| width);
            entry.height = resolved.map(|(_, height)| height);
            entry.package = if found.package.is_empty() {
                None
            } else {
                Some(found.package.clone())
            };
            entry.mod_folder = found.mod_folder.clone();
        }
        None if supplied => {
            entry.source = "assets";
            entry.has_sprite = true;
        }
        None if indexing => {
            entry.source = "dlc-indexing";
        }
        None => {}
    }
    entry
}

fn blank_entry(
    category: &'static str,
    id: Option<u32>,
    name: String,
    internal_name: String,
    sprite: String,
) -> CatalogEntry {
    CatalogEntry {
        category,
        id,
        name,
        internal_name,
        sprite,
        decoration: category == "decorations",
        deprecated: false,
        source: "schematic",
        has_sprite: false,
        variants: Vec::new(),
        width: None,
        height: None,
        package: None,
        mod_folder: None,
    }
}

/// Postaví celý sprite katalog. `index` je hotový index DLC
/// s overlayí modů (`None`, když indexace běží nebo je DLC
/// zdroj vypnutý), `supplied` dodaný katalog provozovatele,
/// `indexing` říká, že indexace právě běží (zdroj položek
/// bez obrázku je pak "dlc-indexing", ne "schematic").
pub fn build_catalog(
    index: Option<&DlcIndex>,
    supplied: Option<&SpriteCatalog>,
    indexing: bool,
) -> Vec<CatalogEntry> {
    build_catalog_with_dimensions(index, supplied, indexing, &|_| None)
}

/// Jako [`build_catalog`], ale kandidátům bez rozměrů
/// v indexu (`.bcell` kompozice postav) je doplní
/// resolver volajícího (čte DLC, viz
/// `town_viewer_dlc::entry_dimensions`). Volá se jen pro
/// vybraného kandidáta položky, ne pro celý index.
pub fn build_catalog_with_dimensions(
    index: Option<&DlcIndex>,
    supplied: Option<&SpriteCatalog>,
    indexing: bool,
    dimensions: &dyn Fn(&DlcEntry) -> Option<(u32, u32)>,
) -> Vec<CatalogEntry> {
    let mut entries: Vec<CatalogEntry> = Vec::new();
    let mut seen_sprites: HashSet<String> = HashSet::new();

    // Budovy a dekorace ze slovníku BSv2 spritů.
    for row in crate::sprite_names::SPRITE_NAMES {
        let (id, sprite, _flipped, decoration) = *row;
        let known = crate::game_names::building_name(id);
        let supplied_entry = supplied.and_then(|catalog| catalog.entry(id));
        let sprite_name = supplied_entry
            .map(|entry| entry.sprite.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| sprite.to_owned());
        let category = if supplied_entry
            .and_then(|entry| entry.entry_type.as_deref())
            .is_some_and(is_skin_name)
        {
            "skins"
        } else if decoration {
            "decorations"
        } else {
            "buildings"
        };
        let mut entry = blank_entry(
            category,
            Some(id),
            known.map_or_else(|| sprite.to_owned(), |known| known.name.to_owned()),
            known.map_or_else(|| sprite.to_owned(), |known| known.internal_name.to_owned()),
            sprite_name.clone(),
        );
        entry.decoration = decoration;
        entry.deprecated = known.is_some_and(|known| known.deprecated);
        entry.variants = variants_of(index, &sprite_name);
        let candidate = index.and_then(|index| {
            index
                .candidate_with_fallback(&sprite_name, false, false)
                .map(|(entry, _)| entry)
        });
        entries.push(entry_from_candidate(
            entry,
            candidate,
            supplied_entry.is_some_and(|entry| !entry.sprite.is_empty()),
            indexing,
            dimensions,
        ));
        seen_sprites.insert(sprite_name.to_ascii_lowercase());
        seen_sprites.insert(sprite.to_owned());
    }

    // Postavy ze slovníku; skin postavy (jméno se "Skin"
    // mimo Skinnera apod.) patří do kategorie skins.
    for (id, name, internal, deprecated) in crate::game_names::CHARACTER_NAMES {
        let stem = crate::game_browser::character_sprite_stem(internal);
        if stem.is_empty() {
            continue;
        }
        let category = if is_skin_name(internal) {
            "skins"
        } else {
            "characters"
        };
        let mut entry = blank_entry(
            category,
            Some(*id),
            (*name).to_owned(),
            (*internal).to_owned(),
            stem.clone(),
        );
        entry.deprecated = *deprecated;
        let candidate = index.and_then(|index| index.candidate_for_character(&stem));
        entries.push(entry_from_candidate(
            entry, candidate, false, indexing, dimensions,
        ));
        seen_sprites.insert(stem);
    }

    // Dodaný katalog: položky mimo slovníky (včetně skinů
    // podle typu) se přidají, aby šly vyhledat i zobrazit.
    if let Some(supplied) = supplied {
        let mut supplied_rows: Vec<(&String, &crate::town_viewer::SpriteEntry)> = supplied
            .buildings
            .iter()
            .chain(supplied.decorations.iter())
            .collect();
        supplied_rows.sort_by(|a, b| a.0.cmp(b.0));
        for (key, supplied_entry) in supplied_rows {
            if supplied_entry.sprite.is_empty()
                || seen_sprites.contains(&supplied_entry.sprite.to_ascii_lowercase())
            {
                continue;
            }
            let id = key.parse::<u32>().ok();
            if id.is_some_and(|id| crate::sprite_names::sprite_name(id).is_some()) {
                continue;
            }
            let category = if supplied_entry
                .entry_type
                .as_deref()
                .is_some_and(is_skin_name)
                || is_skin_name(&supplied_entry.sprite)
            {
                "skins"
            } else if supplied_entry
                .entry_type
                .as_deref()
                .is_some_and(|kind| kind.to_ascii_lowercase().contains("decoration"))
            {
                "decorations"
            } else {
                "buildings"
            };
            let mut entry = blank_entry(
                category,
                id,
                if supplied_entry.name.is_empty() {
                    supplied_entry.sprite.clone()
                } else {
                    supplied_entry.name.clone()
                },
                supplied_entry.name.clone(),
                supplied_entry.sprite.clone(),
            );
            entry.variants = variants_of(index, &supplied_entry.sprite);
            let candidate = index.and_then(|index| {
                index
                    .candidate_with_fallback(&supplied_entry.sprite, false, false)
                    .map(|(entry, _)| entry)
            });
            entries.push(entry_from_candidate(
                entry, candidate, true, indexing, dimensions,
            ));
            seen_sprites.insert(supplied_entry.sprite.to_ascii_lowercase());
        }
    }

    // Sprity jen z indexu (nové sprity modů, skiny a další
    // základy mimo slovníky). Subcell obrázky kompozic
    // (`<sprite>_image_1`) a stín do katalogu nepatří.
    if let Some(index) = index {
        let mut stems: Vec<&String> = index.entries.keys().collect();
        stems.sort();
        for stem in stems {
            if seen_sprites.contains(stem)
                || stem == "shadow"
                || stem.contains("_image")
                || stem.ends_with("flipped")
                || stem.ends_with("_flipped")
                || stem.ends_with("snow") && seen_sprites.contains(stem.trim_end_matches("snow"))
            {
                continue;
            }
            let Some(candidate) = index
                .candidate_with_fallback(stem, false, false)
                .map(|(e, _)| e)
            else {
                continue;
            };
            // Z DLC indexu bereme navíc jen skiny a sprity
            // z modů; ostatní základy jsou varianty slovníkových
            // spritů a katalog by zaplavily.
            let skin = is_skin_name(stem);
            if !skin && !candidate.is_mod() {
                continue;
            }
            let category = if skin { "skins" } else { "sprites" };
            let mut entry = blank_entry(category, None, stem.clone(), stem.clone(), stem.clone());
            entry.variants = variants_of(Some(index), stem);
            entries.push(entry_from_candidate(
                entry,
                Some(candidate),
                false,
                indexing,
                dimensions,
            ));
            seen_sprites.insert(stem.clone());
        }
    }

    entries.sort_by(|a, b| {
        a.category
            .cmp(b.category)
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    entries
}

/// Souhrn katalogu pro přehled v dashboardu.
pub fn summarize(entries: &[CatalogEntry]) -> CatalogSummary {
    let mut summary = CatalogSummary {
        total: entries.len(),
        ..Default::default()
    };
    for entry in entries {
        match entry.category {
            "buildings" => summary.buildings += 1,
            "decorations" => summary.decorations += 1,
            "characters" => summary.characters += 1,
            "skins" => summary.skins += 1,
            _ => summary.sprites += 1,
        }
        if entry.has_sprite {
            summary.with_sprite += 1;
        }
        match entry.source {
            "mod" => summary.from_mods += 1,
            "dlc" => summary.from_dlc += 1,
            "assets" => summary.from_assets += 1,
            _ => {}
        }
    }
    summary
}

/// Vyhledá v katalogu podle kategorie a textu (jméno,
/// interní název, sprite, ID); vrací stránku a celkový počet.
pub fn search_catalog(
    entries: &[CatalogEntry],
    category: CatalogCategory,
    query: &str,
    offset: usize,
    limit: usize,
) -> (Vec<CatalogEntry>, usize) {
    let limit = limit.clamp(1, 200);
    let needle = crate::game_browser::normalize(query.trim());
    let mut page = Vec::new();
    let mut total = 0usize;
    for entry in entries {
        if category != CatalogCategory::All && entry.category != category.as_str() {
            continue;
        }
        if !needle.is_empty() {
            // Číselný dotaz hledá jen podle ID (stejně jako
            // prohlížeč herních dat), jinak podle názvů.
            let numeric = query.trim().chars().all(|c| c.is_ascii_digit());
            let id_matches = entry
                .id
                .is_some_and(|id| id.to_string().starts_with(query.trim()));
            let text_matches = !numeric
                && (crate::game_browser::normalize(&entry.name).contains(&needle)
                    || crate::game_browser::normalize(&entry.internal_name).contains(&needle)
                    || crate::game_browser::normalize(&entry.sprite).contains(&needle));
            if !id_matches && !text_matches {
                continue;
            }
        }
        if total >= offset && page.len() < limit {
            page.push(entry.clone());
        }
        total += 1;
    }
    (page, total)
}

// ---------------------------------------------------------------------
// Sprite atlas
// ---------------------------------------------------------------------

/// Nejvíc spritů v jednom atlasu.
pub const MAX_ATLAS_SPRITES: usize = 64;
/// Největší rozměr stránky atlasu.
pub const MAX_ATLAS_PAGE: u32 = 2048;
/// Nejvíc stránek atlasu.
pub const MAX_ATLAS_PAGES: usize = 8;
/// Největší celkový počet pixelů atlasu.
pub const MAX_ATLAS_PIXELS: u64 = 32 * 1024 * 1024;

/// Umístění jednoho sprite v atlasu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AtlasRect {
    pub sprite: String,
    pub page: usize,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// Zdroj sprite: "dlc" nebo "mod".
    pub source: &'static str,
}

/// Hotový atlas: PNG stránky a manifest obdélníků.
#[derive(Debug, Clone)]
pub struct SpriteAtlas {
    pub pages: Vec<Vec<u8>>,
    pub rects: Vec<AtlasRect>,
    /// Sprity, které se do atlasu nevešly nebo chybí.
    pub missing: Vec<String>,
}

/// Zabalí dekódované sprity do PNG stránek (shelf packing
/// podle výšky). Vstup: (sprite, zdroj, obrázek). Sprity
/// větší než stránka nebo nad limity skončí v `missing`,
/// atlas kvůli nim nespadne.
pub fn pack_atlas(sprites: Vec<(String, &'static str, RgbaImage)>) -> SpriteAtlas {
    let mut missing: Vec<String> = Vec::new();
    let mut usable: Vec<(String, &'static str, RgbaImage)> = Vec::new();
    let mut total_pixels: u64 = 0;
    for (sprite, source, image) in sprites.into_iter().take(MAX_ATLAS_SPRITES) {
        let pixels = u64::from(image.width) * u64::from(image.height);
        if image.width == 0
            || image.height == 0
            || image.width > MAX_ATLAS_PAGE
            || image.height > MAX_ATLAS_PAGE
            || total_pixels + pixels > MAX_ATLAS_PIXELS
        {
            missing.push(sprite);
            continue;
        }
        total_pixels += pixels;
        usable.push((sprite, source, image));
    }
    // Nejvyšší první: police se lépe zaplní.
    usable.sort_by_key(|(_, _, image)| std::cmp::Reverse(image.height));

    let mut pages: Vec<RgbaImage> = Vec::new();
    let mut rects: Vec<AtlasRect> = Vec::new();
    // Stav balení aktuální stránky: (x, y, výška police).
    let mut shelf_x: u32 = 0;
    let mut shelf_y: u32 = 0;
    let mut shelf_height: u32 = 0;
    for (sprite, source, image) in usable {
        if pages.is_empty() {
            pages.push(RgbaImage::blank(MAX_ATLAS_PAGE, MAX_ATLAS_PAGE));
        }
        if shelf_x + image.width > MAX_ATLAS_PAGE {
            shelf_y += shelf_height;
            shelf_x = 0;
            shelf_height = 0;
        }
        if shelf_y + image.height > MAX_ATLAS_PAGE {
            if pages.len() >= MAX_ATLAS_PAGES {
                missing.push(sprite);
                continue;
            }
            pages.push(RgbaImage::blank(MAX_ATLAS_PAGE, MAX_ATLAS_PAGE));
            shelf_x = 0;
            shelf_y = 0;
            shelf_height = 0;
        }
        let page = pages.len() - 1;
        pages[page].paste(&image, shelf_x, shelf_y);
        rects.push(AtlasRect {
            sprite,
            page,
            x: shelf_x,
            y: shelf_y,
            width: image.width,
            height: image.height,
            source,
        });
        shelf_x += image.width;
        shelf_height = shelf_height.max(image.height);
    }
    // Oříznout prázdné stránky a zmenšit poslední použitou
    // výšku podle obsahu (menší PNG, stejné souřadnice).
    let mut png_pages = Vec::new();
    for (page_index, page) in pages.into_iter().enumerate() {
        let used_height = rects
            .iter()
            .filter(|rect| rect.page == page_index)
            .map(|rect| rect.y + rect.height)
            .max()
            .unwrap_or(0);
        if used_height == 0 {
            continue;
        }
        let used_width = rects
            .iter()
            .filter(|rect| rect.page == page_index)
            .map(|rect| rect.x + rect.width)
            .max()
            .unwrap_or(0);
        let mut cropped = RgbaImage::blank(used_width.max(1), used_height);
        cropped.paste(&page, 0, 0);
        png_pages.push(encode_png(&cropped));
    }
    SpriteAtlas {
        pages: png_pages,
        rects,
        missing,
    }
}

/// Validuje seznam spritů pro atlas z dotazu (čárkami
/// oddělené základy názvů): bezpečné znaky, deduplikace,
/// limit počtu. `None` = neplatný vstup.
pub fn parse_atlas_sprites(raw: &str) -> Option<Vec<String>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut sprites = Vec::new();
    for part in raw.split(',') {
        let sprite = part.trim().to_ascii_lowercase();
        if sprite.is_empty() {
            continue;
        }
        if sprite.len() > 128
            || !sprite
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            || sprite.contains("..")
        {
            return None;
        }
        if seen.insert(sprite.clone()) {
            sprites.push(sprite);
        }
        if sprites.len() > MAX_ATLAS_SPRITES {
            return None;
        }
    }
    if sprites.is_empty() {
        None
    } else {
        Some(sprites)
    }
}

/// Otisk požadavku na atlas pro ETag a diskovou cache:
/// sprity, varianta a otisk indexu (DLC + mody).
pub fn atlas_key(sprites: &[String], snow: bool, flipped: bool, index_fingerprint: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(index_fingerprint.as_bytes());
    hasher.update([u8::from(snow), u8::from(flipped)]);
    for sprite in sprites {
        hasher.update(sprite.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

/// Mapa sprite -> obdélník pro rychlé hledání v UI/API.
pub fn rects_by_sprite(atlas: &SpriteAtlas) -> HashMap<String, AtlasRect> {
    atlas
        .rects
        .iter()
        .map(|rect| (rect.sprite.clone(), rect.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::town_viewer_dlc::DlcEntry;

    fn index_with(entries: &[(&str, &str, bool)]) -> DlcIndex {
        let mut index = DlcIndex::default();
        for (stem, inner, is_mod) in entries {
            let mut entry = DlcEntry {
                package: "BuildDecoGame-25-r497432.zip".to_owned(),
                outer: "1".to_owned(),
                inner: (*inner).to_owned(),
                size: 100,
                width: Some(10),
                height: Some(8),
                revision: 497_432,
                ..Default::default()
            };
            if *is_mod {
                entry.origin = "mod".to_owned();
                entry.mod_folder = Some("muj-mod".to_owned());
                entry.mod_priority = 5;
                entry.mod_file = Some("/mods/muj-mod/dlc/BuildDecoGame-25-r497432.zip".to_owned());
            }
            index
                .entries
                .entry((*stem).to_owned())
                .or_default()
                .push(entry);
            index.entries_total += 1;
        }
        index
    }

    #[test]
    fn catalog_from_dictionaries_and_index() {
        let index = index_with(&[
            ("simpsonshouse", "simpsonshouse.rgb", false),
            ("kwikemart", "kwikemart.rgb", true),
            ("homer_idle", "homer_idle.rgb", false),
            ("homer_donutskin", "homer_donutskin.rgb", true),
            ("novy_sprite_modu", "novy_sprite_modu.rgb", true),
            ("simpsonshouse_image_1", "simpsonshouse_image_1.rgb", false),
        ]);
        let catalog = build_catalog(Some(&index), None, false);
        let summary = summarize(&catalog);
        assert!(summary.buildings > 100);
        assert!(summary.decorations > 100);
        assert!(summary.characters > 100);
        assert!(summary.from_mods >= 2);
        let home = catalog.iter().find(|entry| entry.id == Some(1)).unwrap();
        assert_eq!(home.category, "buildings");
        assert_eq!(home.source, "dlc");
        assert!(home.has_sprite);
        let kwik = catalog
            .iter()
            .find(|entry| entry.sprite == "kwikemart")
            .unwrap();
        assert_eq!(kwik.source, "mod");
        assert_eq!(kwik.mod_folder.as_deref(), Some("muj-mod"));
        // Skin a nový sprite modu z indexu, subcell ne.
        assert!(
            catalog
                .iter()
                .any(|entry| entry.category == "skins" && entry.sprite == "homer_donutskin")
        );
        assert!(
            catalog
                .iter()
                .any(|entry| entry.category == "sprites" && entry.sprite == "novy_sprite_modu")
        );
        assert!(!catalog.iter().any(|entry| entry.sprite.contains("_image")));
        // Skinner není skin.
        assert!(!is_skin_name("SkinnerHouse"));
        assert!(is_skin_name("HomerDonutSkin"));

        // Vyhledávání a stránkování.
        let (page, total) = search_catalog(&catalog, CatalogCategory::Buildings, "simpson", 0, 5);
        assert!(total >= 1);
        assert!(page.iter().all(|entry| entry.category == "buildings"));
        let (page, total) = search_catalog(&catalog, CatalogCategory::Buildings, "1", 0, 200);
        assert!(total > 200);
        assert!(
            page.iter()
                .all(|entry| entry.id.is_some_and(|id| id.to_string().starts_with('1')))
        );
        let (page, _) = search_catalog(&catalog, CatalogCategory::Buildings, "simpsonshouse", 0, 5);
        assert!(page.iter().any(|entry| entry.id == Some(1)));
        let (_, total) = search_catalog(&catalog, CatalogCategory::Skins, "", 0, 5);
        assert!(total >= 1);
    }

    #[test]
    fn catalog_bcell_candidate_dimensions_from_resolver() {
        // Postava s .bcell kandidátem bez rozměrů v indexu:
        // bez resolveru null, s resolverem rozměry rámce.
        let mut index = index_with(&[("homer_idle", "homer_idle.bcell", false)]);
        index.entries.get_mut("homer_idle").unwrap()[0].width = None;
        index.entries.get_mut("homer_idle").unwrap()[0].height = None;
        let catalog = build_catalog(Some(&index), None, false);
        let homer = catalog
            .iter()
            .find(|entry| entry.category == "characters" && entry.id == Some(3))
            .unwrap();
        assert!(homer.has_sprite);
        assert_eq!((homer.width, homer.height), (None, None));
        let catalog = build_catalog_with_dimensions(Some(&index), None, false, &|entry| {
            entry.inner.ends_with(".bcell").then_some((7, 3))
        });
        let homer = catalog
            .iter()
            .find(|entry| entry.category == "characters" && entry.id == Some(3))
            .unwrap();
        assert_eq!((homer.width, homer.height), (Some(7), Some(3)));
    }

    #[test]
    fn catalog_without_index_is_schematic_or_indexing() {
        let catalog = build_catalog(None, None, false);
        assert!(catalog.iter().all(|entry| entry.source == "schematic"));
        assert!(catalog.iter().all(|entry| !entry.has_sprite));
        let catalog = build_catalog(None, None, true);
        assert!(catalog.iter().all(|entry| entry.source == "dlc-indexing"));
    }

    #[test]
    fn atlas_packing_limits_and_manifest() {
        let image = |width: u32, height: u32| {
            let mut image = RgbaImage::blank(width, height);
            for pixel in image.pixels.as_chunks_mut::<4>().0 {
                pixel.copy_from_slice(&[255, 0, 0, 255]);
            }
            image
        };
        let atlas = pack_atlas(vec![
            ("a".to_owned(), "dlc", image(100, 50)),
            ("b".to_owned(), "mod", image(100, 50)),
            ("huge".to_owned(), "dlc", image(MAX_ATLAS_PAGE + 1, 10)),
        ]);
        assert_eq!(atlas.pages.len(), 1);
        assert!(atlas.pages[0].starts_with(b"\x89PNG"));
        assert_eq!(atlas.rects.len(), 2);
        assert_eq!(atlas.missing, vec!["huge".to_owned()]);
        let by_sprite = rects_by_sprite(&atlas);
        assert_eq!(by_sprite["b"].source, "mod");
        assert!(by_sprite["a"].x != by_sprite["b"].x || by_sprite["a"].y != by_sprite["b"].y);

        assert_eq!(
            parse_atlas_sprites("simpsonshouse, kwikemart,simpsonshouse"),
            Some(vec!["simpsonshouse".to_owned(), "kwikemart".to_owned()])
        );
        assert!(parse_atlas_sprites("../secret").is_none());
        assert!(parse_atlas_sprites("").is_none());
        assert_ne!(
            atlas_key(&["a".to_owned()], false, false, "fp1"),
            atlas_key(&["a".to_owned()], false, false, "fp2")
        );
    }
}
