//! Town viewer: rozložení města pro dashboardy a sprite
//! katalog dodaný provozovatelem.
//!
//! Katalog (`sprite_catalog.json`) ani sprite obrázky nejsou
//! součástí Project Eden – provozovatel je může zkopírovat
//! například z `webpanel/data` jiného serveru do adresáře
//! `town_viewer_assets_dir`. Bez dodaných spritů si viewer
//! sprity vytáhne přímo z DLC provozovatele (viz
//! `town_viewer_dlc`), včetně syntetického katalogu z BSv2
//! názvů; bez obojího funguje schematicky: API vrátí názvy
//! ze slovníků a UI kreslí izometrické půdorysy.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use prost::Message;
use serde::{Deserialize, Serialize};

use crate::proto::data::LandMessage;
use crate::proto::data::land_message::{BuildingData, TerrainData};

/// Maximální velikost sprite katalogu (normal server má ~3 MB).
pub const MAX_CATALOG_BYTES: u64 = 32 * 1024 * 1024;
/// Maximální velikost jednoho sprite obrázku.
pub const MAX_SPRITE_BYTES: u64 = 16 * 1024 * 1024;

/// Jedna položka sprite katalogu (budova nebo dekorace).
/// Pole odpovídají formátu `sprite_catalog.json` z normal
/// serveru; neznámá pole se ignorují.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpriteEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub entry_type: Option<String>,
    pub sprite: String,
    pub variants: Vec<String>,
    pub grid_w: Option<f64>,
    pub grid_h: Option<f64>,
    pub loc_x: Option<f64>,
    pub loc_y: Option<f64>,
    pub frame_width: Option<f64>,
    pub frame_height: Option<f64>,
    pub frame_origin_x: Option<f64>,
    pub frame_origin_y: Option<f64>,
    pub flipped_frame_width: Option<f64>,
    pub flipped_frame_height: Option<f64>,
    pub flipped_frame_origin_x: Option<f64>,
    pub flipped_frame_origin_y: Option<f64>,
}

impl SpriteEntry {
    fn is_decoration(&self) -> bool {
        self.entry_type
            .as_deref()
            .is_some_and(|kind| kind.to_ascii_lowercase().contains("decoration"))
    }

    /// Cesta ke sprite obrázku relativně k assets adresáři,
    /// ve struktuře normal serveru:
    /// `buildings/<sprite>/<Season>/<Season|Flipped>.webp`.
    pub fn sprite_path(&self, snow: bool, flipped: bool) -> Option<String> {
        if self.sprite.is_empty()
            || self
                .sprite
                .chars()
                .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
            || self.sprite.contains("..")
        {
            return None;
        }
        let season = if snow { "Snow" } else { "Neutral" };
        let file = if flipped { "Flipped" } else { season };
        Some(format!("buildings/{}/{season}/{file}.webp", self.sprite))
    }
}

/// Načtený sprite katalog.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SpriteCatalog {
    pub buildings: HashMap<String, SpriteEntry>,
    pub decorations: HashMap<String, SpriteEntry>,
}

impl SpriteCatalog {
    pub fn entry(&self, type_id: u32) -> Option<&SpriteEntry> {
        let key = type_id.to_string();
        self.buildings
            .get(&key)
            .or_else(|| self.decorations.get(&key))
    }

    pub fn len(&self) -> usize {
        self.buildings.len() + self.decorations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

struct CachedCatalog {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
    catalog: Option<Arc<SpriteCatalog>>,
    error: Option<String>,
    version: String,
}

/// Cache sprite katalogu s přenačtením při změně souboru
/// (mtime + velikost), aby provozovatel mohl assety přidat
/// bez restartu serveru.
#[derive(Default)]
pub struct TownViewerAssets {
    cache: Mutex<Option<CachedCatalog>>,
}

pub struct CatalogState {
    pub catalog: Option<Arc<SpriteCatalog>>,
    pub error: Option<String>,
    /// Otisk katalogu (obsah souboru, případně chyba/chybění)
    /// pro klíč cache rozložení a základy názvů spritů.
    pub version: String,
}

impl TownViewerAssets {
    pub fn catalog(&self, assets_dir: &Path) -> CatalogState {
        let path = assets_dir.join("sprite_catalog.json");
        let metadata = std::fs::metadata(&path).ok();
        let modified = metadata.as_ref().and_then(|m| m.modified().ok());
        let len = metadata.as_ref().map_or(0, std::fs::Metadata::len);
        let mut cache = self.cache.lock().expect("town viewer cache mutex");
        if let Some(cached) = cache.as_ref()
            && cached.path == path
            && cached.modified == modified
            && cached.len == len
        {
            return CatalogState {
                catalog: cached.catalog.clone(),
                error: cached.error.clone(),
                version: cached.version.clone(),
            };
        }
        let (catalog, error, version) = match metadata {
            None => (None, None, format!("missing:{}", path.display())),
            Some(meta) if meta.len() > MAX_CATALOG_BYTES => (
                None,
                Some(format!(
                    "sprite_catalog.json is larger than {} MiB",
                    MAX_CATALOG_BYTES / 1024 / 1024
                )),
                format!("too-large:{}:{len}", path.display()),
            ),
            Some(_) => match std::fs::read(&path) {
                Ok(bytes) => {
                    use sha2::{Digest, Sha256};
                    let version = format!("{:x}", Sha256::digest(&bytes));
                    match serde_json::from_slice::<SpriteCatalog>(&bytes) {
                        Ok(catalog) => (Some(Arc::new(catalog)), None, version),
                        Err(err) => (None, Some(format!("sprite_catalog.json: {err}")), version),
                    }
                }
                Err(err) => (
                    None,
                    Some(format!("sprite_catalog.json: {err}")),
                    format!("unreadable:{}:{len}", path.display()),
                ),
            },
        };
        *cache = Some(CachedCatalog {
            path,
            modified,
            len,
            catalog: catalog.clone(),
            error: error.clone(),
            version: version.clone(),
        });
        CatalogState {
            catalog,
            error,
            version,
        }
    }
}

/// Bezpečné spojení relativní cesty sprite obrázku
/// s assets adresářem. Odmítá absolutní cesty, `..`,
/// prázdné segmenty i jiné přípony než obrázkové.
pub fn safe_sprite_path(assets_dir: &Path, relative: &str) -> Option<PathBuf> {
    let relative = relative.replace('\\', "/");
    if relative.is_empty()
        || relative.len() > 512
        || relative.starts_with('/')
        || relative.contains("//")
    {
        return None;
    }
    let mut path = assets_dir.to_path_buf();
    let mut segments = 0usize;
    for component in Path::new(&relative).components() {
        match component {
            Component::Normal(part) => {
                let part = part.to_str()?;
                if part.is_empty() || part == "." || part == ".." {
                    return None;
                }
                path.push(part);
                segments += 1;
            }
            _ => return None,
        }
    }
    if segments == 0 {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "webp" | "png" | "jpg" | "jpeg" | "gif") {
        return None;
    }
    Some(path)
}

pub fn sprite_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("webp") => "image/webp",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        _ => "application/octet-stream",
    }
}

/// Geometrie sprite pro jeden typ objektu (sdílená všemi
/// instancemi téhož typu, aby API zůstalo kompaktní).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerSprite {
    pub sprite: String,
    pub variants: Vec<String>,
    pub grid_w: f64,
    pub grid_h: f64,
    pub frame_width: Option<f64>,
    pub frame_height: Option<f64>,
    pub frame_origin_x: Option<f64>,
    pub frame_origin_y: Option<f64>,
    pub flipped_frame_width: Option<f64>,
    pub flipped_frame_height: Option<f64>,
    pub flipped_frame_origin_x: Option<f64>,
    pub flipped_frame_origin_y: Option<f64>,
    /// Relativní cesty obrázků: neutral, snow, flipped,
    /// flippedSnow (jen varianty, které katalog uvádí;
    /// neutral vždy).
    pub paths: BTreeMap<&'static str, String>,
    /// Odkud se sprite vezme: "assets" (dodaná složka),
    /// "mod" (zapnutý mod), "dlc" (přímo z DLC),
    /// "dlc-indexing" (indexace běží) nebo "schematic"
    /// (sprite není k dispozici).
    pub source: &'static str,
}

/// Jeden objekt města (budova/dekorace).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerObject {
    pub instance_id: Option<u32>,
    #[serde(rename = "type")]
    pub type_id: u32,
    pub name: Option<&'static str>,
    pub internal_name: Option<&'static str>,
    pub decoration: bool,
    pub x: f32,
    pub y: f32,
    pub flipped: bool,
    pub build_state: Option<i32>,
    pub skin: Option<i32>,
    pub sub_land_id: Option<u32>,
    pub grid_w: f64,
    pub grid_h: f64,
    pub has_sprite: bool,
}

/// Jedna vrstva terénu (silnice, řeky, oceán, …).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerTerrain {
    pub terrain_type: Option<i32>,
    pub map_data_size: Option<u32>,
    pub map_data: String,
}

/// Rozložení města pro town viewer.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TownLayout {
    /// "ok" | "empty" | "corrupt"
    pub status: &'static str,
    pub level: Option<u32>,
    pub land_block_width: Option<u32>,
    pub land_block_height: Option<u32>,
    pub land_block_position_x: Option<i32>,
    pub land_block_position_y: Option<i32>,
    /// Řetězec '0'/'1' o délce width*height (odemčené bloky).
    pub land_blocks: String,
    pub objects: Vec<ViewerObject>,
    /// Geometrie spritů podle typu (jen typy ve městě).
    pub sprites: BTreeMap<u32, ViewerSprite>,
    pub terrain: Vec<ViewerTerrain>,
    pub bounds: Option<ViewerBounds>,
    pub catalog_installed: bool,
    pub catalog_entries: usize,
    pub catalog_error: Option<String>,
    pub objects_with_sprite: usize,
    /// Celkový zdroj spritů: "assets" | "mod" | "dlc" |
    /// "mixed" | "dlc-indexing" | "schematic".
    pub sprite_source: &'static str,
    /// Stav indexace DLC: "disabled" | "idle" | "indexing" |
    /// "ready" | "empty" | "error".
    pub dlc_index_status: &'static str,
    pub dlc_packages: usize,
    pub dlc_entries: usize,
    pub dlc_error: Option<String>,
    /// Sprite položky z zapnutých modů (overlay nad DLC).
    pub mod_entries: usize,
    /// Override zdroje modů použité v overlayi.
    pub mod_sources: usize,
    /// Čas snímku města (mtime souboru, jinak čas načtení),
    /// unix milisekundy. Viewer ukazuje statický snímek,
    /// ne živý pohled; nové uložení hráče se projeví až
    /// po ručním obnovení.
    pub snapshot_at_ms: i64,
    /// Krátký otisk bajtů města (prvních 16 hex znaků
    /// SHA-256) – verze snímku pro UI/API.
    pub snapshot_id: String,
    /// Velikost snímku města v bajtech.
    pub snapshot_bytes: usize,
    /// "hit" | "miss" – zda rozložení přišlo z cache.
    pub layout_cache: &'static str,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerBounds {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

fn terrain_layer(data: &TerrainData) -> ViewerTerrain {
    ViewerTerrain {
        terrain_type: data.terrain_type,
        map_data_size: data.map_data_size,
        map_data: data.map_data.clone().unwrap_or_default(),
    }
}

fn viewer_sprite(entry: &SpriteEntry) -> ViewerSprite {
    let mut paths = BTreeMap::new();
    if let Some(path) = entry.sprite_path(false, false) {
        paths.insert("neutral", path);
    }
    let has = |variant: &str| entry.variants.iter().any(|v| v == variant);
    if has("snow")
        && let Some(path) = entry.sprite_path(true, false)
    {
        paths.insert("snow", path);
    }
    if has("flipped_normal")
        && let Some(path) = entry.sprite_path(false, true)
    {
        paths.insert("flipped", path);
    }
    if has("flipped_snow")
        && let Some(path) = entry.sprite_path(true, true)
    {
        paths.insert("flippedSnow", path);
    }
    ViewerSprite {
        sprite: entry.sprite.clone(),
        variants: entry.variants.clone(),
        grid_w: entry.grid_w.unwrap_or(2.0),
        grid_h: entry.grid_h.unwrap_or(2.0),
        frame_width: entry.frame_width,
        frame_height: entry.frame_height,
        frame_origin_x: entry.frame_origin_x,
        frame_origin_y: entry.frame_origin_y,
        flipped_frame_width: entry.flipped_frame_width,
        flipped_frame_height: entry.flipped_frame_height,
        flipped_frame_origin_x: entry.flipped_frame_origin_x,
        flipped_frame_origin_y: entry.flipped_frame_origin_y,
        paths,
        source: "schematic",
    }
}

/// Sestaví rozložení města z bajtů `.land` souboru.
/// Poškozené/prázdné město vrátí status, ne chybu.
pub fn town_layout(bytes: &[u8], catalog_state: &CatalogState) -> TownLayout {
    let catalog = catalog_state.catalog.as_ref();
    let mut layout = TownLayout {
        status: "ok",
        level: None,
        land_block_width: None,
        land_block_height: None,
        land_block_position_x: None,
        land_block_position_y: None,
        land_blocks: String::new(),
        objects: Vec::new(),
        sprites: BTreeMap::new(),
        terrain: Vec::new(),
        bounds: None,
        catalog_installed: catalog.is_some_and(|c| !c.is_empty()),
        catalog_entries: catalog.map_or(0, |catalog| catalog.len()),
        catalog_error: catalog_state.error.clone(),
        objects_with_sprite: 0,
        sprite_source: "schematic",
        dlc_index_status: "idle",
        dlc_packages: 0,
        dlc_entries: 0,
        dlc_error: None,
        mod_entries: 0,
        mod_sources: 0,
        snapshot_at_ms: 0,
        snapshot_id: String::new(),
        snapshot_bytes: bytes.len(),
        layout_cache: "miss",
    };
    if bytes.is_empty() {
        layout.status = "empty";
        return layout;
    }
    let land = match LandMessage::decode(bytes) {
        Ok(land) => land,
        Err(_) => {
            layout.status = "corrupt";
            return layout;
        }
    };
    layout.level = land.user_data.as_ref().and_then(|user| user.level);
    if let Some(inner) = &land.inner_land_data {
        layout.land_block_width = inner.land_block_width;
        layout.land_block_height = inner.land_block_height;
        layout.land_block_position_x = inner.land_block_position_x;
        layout.land_block_position_y = inner.land_block_position_y;
        layout.land_blocks = inner.land_blocks.clone().unwrap_or_default();
    }
    for layer in [
        land.roads_data.as_ref(),
        land.rivers_data.as_ref(),
        land.ocean_data.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        layout.terrain.push(terrain_layer(layer));
    }
    if let Some(road_map) = &land.road_map_data_message {
        for layer in &road_map.road_map_list {
            layout.terrain.push(terrain_layer(layer));
        }
    }

    let mut bounds: Option<ViewerBounds> = None;
    let mut add_object = |building: &BuildingData, layout: &mut TownLayout| {
        let Some(type_id) = building.building else {
            return;
        };
        let entry = catalog.and_then(|c| c.entry(type_id));
        let known = crate::game_names::building_name(type_id);
        let grid_w = entry.and_then(|e| e.grid_w).unwrap_or(2.0);
        let grid_h = entry.and_then(|e| e.grid_h).unwrap_or(2.0);
        let x = building.position_x.unwrap_or_default();
        let y = building.position_y.unwrap_or_default();
        if x.is_finite() && y.is_finite() {
            let current = bounds.get_or_insert(ViewerBounds {
                min_x: x,
                min_y: y,
                max_x: x + grid_w as f32,
                max_y: y + grid_h as f32,
            });
            current.min_x = current.min_x.min(x);
            current.min_y = current.min_y.min(y);
            current.max_x = current.max_x.max(x + grid_w as f32);
            current.max_y = current.max_y.max(y + grid_h as f32);
        }
        if let Some(entry) = entry
            && !entry.sprite.is_empty()
        {
            layout.objects_with_sprite += 1;
            layout
                .sprites
                .entry(type_id)
                .or_insert_with(|| viewer_sprite(entry));
        }
        layout.objects.push(ViewerObject {
            instance_id: building.header.as_ref().and_then(|h| h.id),
            type_id,
            name: known.map(|k| k.name),
            internal_name: known.map(|k| k.internal_name),
            decoration: entry.is_some_and(SpriteEntry::is_decoration),
            x,
            y,
            flipped: building.flipped.unwrap_or(false)
                || building.flip_state.is_some_and(|state| state != 0),
            build_state: building.build_state,
            skin: building.skin,
            sub_land_id: building.sub_land_id,
            grid_w,
            grid_h,
            has_sprite: entry.is_some_and(|e| !e.sprite.is_empty()),
        });
    };
    for building in &land.building_data {
        add_object(building, &mut layout);
    }
    for building in &land.stealable_building_data {
        add_object(building, &mut layout);
    }
    layout.bounds = bounds;
    layout
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::data::land_message::{EntityHeader, InnerLandData, UserData};

    fn catalog_json() -> &'static str {
        r#"{"buildings":{"1":{"name":"SimpsonHome","type":"Building",
        "sprite":"simpsonshouse","variants":["snow","flipped_normal","flipped_snow"],
        "gridW":8,"gridH":6,"frameWidth":884,"frameHeight":626,
        "frameOriginX":379.3,"frameOriginY":624.2}},
        "decorations":{"1002":{"name":"ChainFence","type":"Decoration",
        "sprite":"chainfence","variants":[],"gridW":1,"gridH":1}}}"#
    }

    fn town_bytes() -> Vec<u8> {
        LandMessage {
            user_data: Some(UserData {
                level: Some(12),
                ..Default::default()
            }),
            inner_land_data: Some(InnerLandData {
                land_blocks: Some("1100".to_owned()),
                land_block_width: Some(2),
                land_block_height: Some(2),
                ..Default::default()
            }),
            building_data: vec![
                BuildingData {
                    header: Some(EntityHeader { id: Some(10) }),
                    building: Some(1),
                    position_x: Some(4.0),
                    position_y: Some(5.0),
                    flipped: Some(true),
                    build_state: Some(5),
                    ..Default::default()
                },
                BuildingData {
                    header: Some(EntityHeader { id: Some(11) }),
                    building: Some(1002),
                    position_x: Some(14.0),
                    position_y: Some(5.0),
                    build_state: Some(5),
                    ..Default::default()
                },
                BuildingData {
                    header: Some(EntityHeader { id: Some(12) }),
                    building: Some(999_999),
                    position_x: Some(20.0),
                    position_y: Some(5.0),
                    ..Default::default()
                },
            ],
            roads_data: Some(TerrainData {
                map_data_size: Some(4),
                map_data: Some("GGmd".to_owned()),
                terrain_type: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    #[test]
    fn catalog_parsing_and_sprite_paths() {
        let catalog: SpriteCatalog = serde_json::from_str(catalog_json()).unwrap();
        assert_eq!(catalog.len(), 2);
        let home = catalog.entry(1).unwrap();
        assert_eq!(
            home.sprite_path(false, false).as_deref(),
            Some("buildings/simpsonshouse/Neutral/Neutral.webp")
        );
        assert_eq!(
            home.sprite_path(true, true).as_deref(),
            Some("buildings/simpsonshouse/Snow/Flipped.webp")
        );
        assert!(catalog.entry(1002).unwrap().is_decoration());
        assert!(catalog.entry(42).is_none());
    }

    #[test]
    fn layout_with_and_without_catalog() {
        let catalog: SpriteCatalog = serde_json::from_str(catalog_json()).unwrap();
        let state = CatalogState {
            catalog: Some(Arc::new(catalog)),
            error: None,
            version: "test".to_owned(),
        };
        let layout = town_layout(&town_bytes(), &state);
        assert_eq!(layout.status, "ok");
        assert_eq!(layout.level, Some(12));
        assert_eq!(layout.objects.len(), 3);
        assert_eq!(layout.objects_with_sprite, 2);
        assert!(layout.catalog_installed);
        assert_eq!(layout.objects[0].name, Some("Simpson House"));
        assert!(layout.objects[0].flipped);
        assert!(layout.objects[1].decoration);
        assert_eq!(layout.sprites[&1].paths.len(), 4);
        assert_eq!(layout.terrain.len(), 1);
        assert!(layout.bounds.is_some());

        // Bez katalogu: schematický režim, názvy ze slovníků.
        let empty = CatalogState {
            catalog: None,
            error: None,
            version: "empty".to_owned(),
        };
        let layout = town_layout(&town_bytes(), &empty);
        assert!(!layout.catalog_installed);
        assert_eq!(layout.objects_with_sprite, 0);
        assert_eq!(layout.objects[0].name, Some("Simpson House"));

        assert_eq!(town_layout(&[], &empty).status, "empty");
        assert_eq!(town_layout(&[0x3a, 0xff], &empty).status, "corrupt");
    }

    #[test]
    fn catalog_cache_reloads_on_change() {
        let dir = std::env::temp_dir().join(format!("gsr-tv-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let assets = TownViewerAssets::default();
        assert!(assets.catalog(&dir).catalog.is_none());
        std::fs::write(dir.join("sprite_catalog.json"), catalog_json()).unwrap();
        let state = assets.catalog(&dir);
        assert_eq!(state.catalog.as_ref().map(|catalog| catalog.len()), Some(2));
        // Poškozený katalog: chyba, ne pád.
        std::fs::write(dir.join("sprite_catalog.json"), "{oops").unwrap();
        let state = assets.catalog(&dir);
        assert!(state.catalog.is_none());
        assert!(state.error.is_some());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sprite_path_traversal_rejected() {
        let dir = Path::new("assets/town-viewer");
        assert!(safe_sprite_path(dir, "buildings/x/Neutral/Neutral.webp").is_some());
        assert!(safe_sprite_path(dir, "lite/buildings/x.png").is_some());
        for bad in [
            "../secret.webp",
            "buildings/../../secret.webp",
            "/etc/passwd.webp",
            "buildings/x/config.toml",
            "",
            "buildings//x.webp",
        ] {
            assert!(safe_sprite_path(dir, bad).is_none(), "{bad}");
        }
    }
}
