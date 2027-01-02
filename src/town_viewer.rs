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
    pub trans_image_x: Option<f64>,
    pub trans_image_y: Option<f64>,
    pub height3d: Option<f64>,
    pub flat_building: Option<bool>,
    pub flat: Option<bool>,
    pub grid_type: Option<String>,
    pub directional_sprites: BTreeMap<String, DirectionalSprite>,
}

/// Směrová varianta sprite (ploty apod.): klient podle
/// `flipState` 0=SE, 1=SW, 2=NW, 3=NE kreslí jiný sprite
/// s vlastním půdorysem a originem, ne zrcadlený neutrální.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DirectionalSprite {
    pub sprite: String,
    pub grid_w: Option<f64>,
    pub grid_h: Option<f64>,
    pub frame_width: Option<f64>,
    pub frame_height: Option<f64>,
    pub frame_origin_x: Option<f64>,
    pub frame_origin_y: Option<f64>,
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

    pub fn is_flat(&self) -> bool {
        if self.flat_building == Some(true) || self.flat == Some(true) {
            return true;
        }
        // Ploché základy (boardwalk/pier/ocean apod.) klient
        // kreslí v samostatném průchodu pod terénem; čistě
        // oceánské objekty (lodě) zůstávají v normálním
        // pořadí, aby se řadily proti molům.
        let Some(grid_type) = self.grid_type.as_deref() else {
            return false;
        };
        let types: Vec<&str> = grid_type.split('|').map(str::trim).collect();
        types.iter().any(|kind| {
            matches!(
                kind.to_ascii_lowercase().as_str(),
                "boardwalk" | "boardwalkedge" | "pier" | "pieredge" | "shoreline" | "beach"
            )
        })
    }
}

pub fn sprite_path_for(sprite: &str, snow: bool) -> Option<String> {
    if sprite.is_empty()
        || sprite
            .chars()
            .any(|c| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        || sprite.contains("..")
    {
        return None;
    }
    let season = if snow { "Snow" } else { "Neutral" };
    Some(format!("buildings/{sprite}/{season}/{season}.webp"))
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
    pub loc_x: Option<f64>,
    pub loc_y: Option<f64>,
    pub height3d: Option<f64>,
    pub flat: bool,
    pub directional: BTreeMap<String, ViewerDirectionalSprite>,
    /// Relativní cesty obrázků: neutral, snow, flipped,
    /// flippedSnow (jen varianty, které katalog uvádí;
    /// neutral vždy).
    pub paths: BTreeMap<&'static str, String>,
    /// Odkud se sprite vezme: "assets" (dodaná složka),
    /// "dlc" (přímo z DLC),
    /// "dlc-indexing" (indexace běží) nebo "schematic"
    /// (sprite není k dispozici).
    pub source: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerDirectionalSprite {
    pub sprite: String,
    pub grid_w: f64,
    pub grid_h: f64,
    pub frame_width: Option<f64>,
    pub frame_height: Option<f64>,
    pub frame_origin_x: Option<f64>,
    pub frame_origin_y: Option<f64>,
    pub path: Option<String>,
    pub snow_path: Option<String>,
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
    /// Klientský `flipState`: 0=SE, 1=SW, 2=NW, 3=NE.
    /// Nesmí se slévat do `flipped`: 1/3 otáčí půdorys,
    /// směrové sprity vybírají variantu a 2 není zrcadlení.
    pub flip_state: u32,
    pub flat: bool,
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
    /// Dekódované buňky terénu v souřadnicích města
    /// (x/y = levý horní roh buňky 4×4 v grid jednotkách,
    /// code = znak sousedství z mapData). Prázdné, když
    /// délka mapData neodpovídá koupeným blokům – viewer
    /// pak terén nekreslí místo hádání rozměrů.
    pub cells: Vec<ViewerTerrainCell>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewerTerrainCell {
    pub x: i32,
    pub y: i32,
    pub code: char,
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
    /// Celkový zdroj spritů: "assets" | "dlc" |
    /// "mixed" | "dlc-indexing" | "schematic".
    pub sprite_source: &'static str,
    /// Stav indexace DLC: "disabled" | "idle" | "indexing" |
    /// "ready" | "empty" | "error".
    pub dlc_index_status: &'static str,
    pub dlc_packages: usize,
    pub dlc_entries: usize,
    pub dlc_error: Option<String>,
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

/// Dekóduje `mapData` terénu na buňky města.
///
/// Formát ověřený na reálných městech: `mapData` není
/// obdélníková mřížka přes celé město, ale 4×4 buňky
/// (buňka = 4 grid jednotky, blok = 16) pro každý koupený
/// land blok v pořadí `landBlocks`, přičemž bloky se
/// zápornou světovou souřadnicí X (oceán) se vynechávají.
/// U velkého města 318 bloků × 16 = 5088 znaků a znaky
/// sousedství sedí na sousední buňky (řeky 100 %, silnice
/// 94 %; zbytek jsou pavement přechody). Když délka
/// nesedí, vrátí prázdno – hádat rozměry z poměru stran
/// města kreslilo silnice na špatné místo.
fn terrain_cells(
    map_data: &str,
    land_blocks: &str,
    block_width: u32,
    block_position_x: i32,
    block_position_y: i32,
) -> Vec<ViewerTerrainCell> {
    if block_width == 0 {
        return Vec::new();
    }
    let purchased: Vec<(i32, i32)> = land_blocks
        .chars()
        .enumerate()
        .filter(|(_, block)| *block == '1')
        .map(|(index, _)| {
            let bx = (index as u32 % block_width) as i32;
            let by = (index as u32 / block_width) as i32;
            (bx, by)
        })
        .filter(|(bx, _)| block_position_x + bx >= 0)
        .collect();
    let chars: Vec<char> = map_data.chars().collect();
    if purchased.is_empty() || chars.len() != purchased.len() * 16 {
        return Vec::new();
    }
    let mut cells = Vec::new();
    for (block_index, (bx, by)) in purchased.iter().enumerate() {
        for cell in 0..16 {
            let code = chars[block_index * 16 + cell];
            if code == 'G' || code == '0' {
                continue;
            }
            cells.push(ViewerTerrainCell {
                x: (block_position_x + bx) * 16 + (cell % 4) as i32 * 4,
                y: (block_position_y + by) * 16 + (cell / 4) as i32 * 4,
                code,
            });
        }
    }
    cells
}

fn terrain_layer(
    data: &TerrainData,
    land_blocks: &str,
    block_width: u32,
    block_position_x: i32,
    block_position_y: i32,
) -> ViewerTerrain {
    let map_data = data.map_data.clone().unwrap_or_default();
    let cells = terrain_cells(
        &map_data,
        land_blocks,
        block_width,
        block_position_x,
        block_position_y,
    );
    ViewerTerrain {
        terrain_type: data.terrain_type,
        map_data_size: data.map_data_size,
        map_data,
        cells,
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
        loc_x: entry.loc_x,
        loc_y: entry.loc_y,
        height3d: entry.height3d,
        flat: entry.is_flat(),
        directional: entry
            .directional_sprites
            .iter()
            .map(|(direction, sprite)| {
                (
                    direction.clone(),
                    ViewerDirectionalSprite {
                        sprite: sprite.sprite.clone(),
                        grid_w: sprite.grid_w.unwrap_or(entry.grid_w.unwrap_or(2.0)),
                        grid_h: sprite.grid_h.unwrap_or(entry.grid_h.unwrap_or(2.0)),
                        frame_width: sprite.frame_width,
                        frame_height: sprite.frame_height,
                        frame_origin_x: sprite.frame_origin_x,
                        frame_origin_y: sprite.frame_origin_y,
                        path: sprite_path_for(&sprite.sprite, false),
                        snow_path: sprite_path_for(&sprite.sprite, true),
                    },
                )
            })
            .collect(),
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
    let block_width = layout.land_block_width.unwrap_or(0);
    let block_position_x = layout.land_block_position_x.unwrap_or(0);
    let block_position_y = layout.land_block_position_y.unwrap_or(0);
    for layer in [
        land.roads_data.as_ref(),
        land.rivers_data.as_ref(),
        land.ocean_data.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        layout.terrain.push(terrain_layer(
            layer,
            &layout.land_blocks,
            block_width,
            block_position_x,
            block_position_y,
        ));
    }
    if let Some(road_map) = &land.road_map_data_message {
        for layer in &road_map.road_map_list {
            layout.terrain.push(terrain_layer(
                layer,
                &layout.land_blocks,
                block_width,
                block_position_x,
                block_position_y,
            ));
        }
    }

    let mut bounds: Option<ViewerBounds> = None;
    let mut add_object = |building: &BuildingData, layout: &mut TownLayout| {
        let Some(type_id) = building.building else {
            return;
        };
        let entry = catalog.and_then(|c| c.entry(type_id));
        let known = crate::game_names::building_name(type_id);
        let flip_state = building.flip_state.unwrap_or(0) % 4;
        // Směrový sprite má vlastní půdorys; jinak klient
        // na flipState 1/3 půdorys otáčí (prohodí w/h).
        let directional = entry.and_then(|e| {
            e.directional_sprites
                .get(["se", "sw", "nw", "ne"][flip_state as usize])
        });
        let (mut grid_w, mut grid_h) = match directional {
            Some(sprite) => (
                sprite
                    .grid_w
                    .unwrap_or_else(|| entry.and_then(|e| e.grid_w).unwrap_or(2.0)),
                sprite
                    .grid_h
                    .unwrap_or_else(|| entry.and_then(|e| e.grid_h).unwrap_or(2.0)),
            ),
            None => (
                entry.and_then(|e| e.grid_w).unwrap_or(2.0),
                entry.and_then(|e| e.grid_h).unwrap_or(2.0),
            ),
        };
        if directional.is_none() && matches!(flip_state, 1 | 3) {
            std::mem::swap(&mut grid_w, &mut grid_h);
        }
        let x = building.position_x.unwrap_or_default();
        let y = building.position_y.unwrap_or_default();
        if x.is_finite() && y.is_finite() {
            // Anchor je jihozápadní roh půdorysu; půdorys
            // se táhne +x a -y (klientské GetCorners).
            let current = bounds.get_or_insert(ViewerBounds {
                min_x: x,
                min_y: y - grid_h as f32,
                max_x: x + grid_w as f32,
                max_y: y,
            });
            current.min_x = current.min_x.min(x);
            current.min_y = current.min_y.min(y - grid_h as f32);
            current.max_x = current.max_x.max(x + grid_w as f32);
            current.max_y = current.max_y.max(y);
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
            flipped: building.flipped.unwrap_or(false),
            flip_state,
            flat: entry.is_some_and(SpriteEntry::is_flat),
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
        "gridW":8,"gridH":6,"locX":4,"locY":1,"frameWidth":884,"frameHeight":626,
        "frameOriginX":379.3,"frameOriginY":624.2}},
        "decorations":{"1002":{"name":"ChainFence","type":"Decoration",
        "sprite":"boardwalkfencene","variants":[],"gridW":1,"gridH":2,
        "directionalSprites":{"se":{"sprite":"boardwalkfencese","gridW":2,"gridH":1,
        "frameWidth":132,"frameHeight":117,"frameOriginX":5,"frameOriginY":132}}}}}"#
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
                    flip_state: Some(1),
                    build_state: Some(5),
                    ..Default::default()
                },
                BuildingData {
                    header: Some(EntityHeader { id: Some(11) }),
                    building: Some(1002),
                    position_x: Some(14.0),
                    position_y: Some(5.0),
                    flip_state: Some(0),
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
        assert_eq!(layout.objects[0].flip_state, 1);
        // flipState 1 otáčí půdorys 8×6 na 6×8.
        assert_eq!(
            (layout.objects[0].grid_w, layout.objects[0].grid_h),
            (6.0, 8.0)
        );
        assert!(layout.objects[1].decoration);
        // Směrový sprite SE má vlastní půdorys 2×1.
        assert_eq!(
            (layout.objects[1].grid_w, layout.objects[1].grid_h),
            (2.0, 1.0)
        );
        assert_eq!(
            layout.sprites[&1002].directional["se"].path.as_deref(),
            Some("buildings/boardwalkfencese/Neutral/Neutral.webp")
        );
        // Bounds: půdorys se táhne +x/-y od anchoru.
        let bounds = layout.bounds.unwrap();
        assert_eq!(bounds.min_y, -3.0);
        assert_eq!(bounds.max_y, 5.0);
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
    fn terrain_cells_decode_per_purchased_block() {
        // 2 koupené bloky, z toho jeden se záporným
        // světovým X (oceán) – mapData má jen 16 znaků
        // pro blok (1,0) při pozici (-1,0).
        let cells = terrain_cells("bdddGGGGGGGGGGGG", "11", 2, -1, 0);
        assert_eq!(cells.len(), 4);
        assert_eq!((cells[0].x, cells[0].y, cells[0].code), (0, 0, 'b'));
        assert_eq!((cells[3].x, cells[3].y), (12, 0));
        // Délka neodpovídající blokům se nehádá.
        assert!(terrain_cells("GGGG", "11", 2, 0, 0).is_empty());
        assert!(terrain_cells("", "11", 2, 0, 0).is_empty());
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
