//! Editor inventáře, questů a kolekcí města pro admin
//! i user dashboard.
//!
//! Data žijí přímo v městě (`LandMessage`):
//! - inventář: opakované pole 13 `inventoryItemData`
//!   (`itemType`, `itemID`, `count`),
//! - questy: opakované pole 11 `questData` (`questID`,
//!   `questState`, `questScriptState`, `timesCompleted`),
//! - kolekce: opakované pole 39 `collectionItemsData`
//!   (`itemID`, `count`, `visualCount`).
//!
//! Úpravy jsou cílené patche raw protobuf bajtů (stejný
//! princip jako [`crate::currency_editor`]): mění se jen
//! dotčené záznamy a počty v `innerLandData`, ostatní pole
//! včetně neznámých polí novějšího klienta zůstanou bajt
//! od bajtu zachovaná. Zápis pak dělá volající přes
//! bezpečné ukládání města (validace, záloha `.bak-<čas>`,
//! atomický zápis, town cache), viz
//! `routes::dashboard_api::write_town_file`.
//!
//! Názvy a známost ID se berou ze slovníků DLC dat
//! ([`crate::game_names`]); neznámé ID editor sám
//! neodmítá, volající API si před zápisem vyžádá
//! potvrzení (varování v UI).
//!
//! Hodnoty `itemType` pro nové položky inventáře
//! (0 = budova/dekorace, 1 = postava) nejsou v proto
//! souboru popsané a zatím nejsou ověřené živě proti
//! reálnému klientovi; existující položka se proto vždy
//! upravuje na místě podle shody typu i ID a před každou
//! úpravou vzniká záloha města.

use prost::Message;
use serde::Serialize;

use crate::currency_editor::{encode_len_field, parse_fields, patch_varint_field};
use crate::game_names::GameName;
use crate::proto::data;
use crate::proto::data::land_message as lm;

/// `itemType` nové budovy/dekorace v inventáři.
pub const ITEM_TYPE_BUILDING: i32 = 0;
/// `itemType` nové postavy v inventáři.
pub const ITEM_TYPE_CHARACTER: i32 = 1;

/// Nejvyšší počet kusů jedné položky, který editor dovolí
/// nastavit (ochrana proti překlepu, ne herní strop).
pub const MAX_COUNT: i64 = 100_000;

/// Kategorie položky inventáře podle `itemType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Building,
    Character,
}

impl ItemKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "building" => Some(Self::Building),
            "character" => Some(Self::Character),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Building => "building",
            Self::Character => "character",
        }
    }

    pub fn item_type(self) -> i32 {
        match self {
            Self::Building => ITEM_TYPE_BUILDING,
            Self::Character => ITEM_TYPE_CHARACTER,
        }
    }

    /// Název ID ve slovníku dané kategorie, pokud je známé.
    pub fn lookup(self, id: u32) -> Option<GameName> {
        match self {
            Self::Building => crate::game_names::building_name(id),
            Self::Character => crate::game_names::character_name(id),
        }
    }
}

/// Jedna položka inventáře s názvem ze slovníku.
#[derive(Debug, Clone, Serialize)]
pub struct InventoryEntry {
    pub instance_id: Option<u32>,
    pub item_type: Option<i32>,
    /// "building" | "character" | "other" (jiný itemType).
    pub kind: &'static str,
    pub item_id: Option<i32>,
    pub count: Option<i32>,
    pub name: Option<&'static str>,
    pub internal_name: Option<&'static str>,
    pub known: bool,
    pub deprecated: bool,
}

/// Jeden quest města s názvem ze slovníku.
#[derive(Debug, Clone, Serialize)]
pub struct QuestEntry {
    pub instance_id: Option<u32>,
    pub quest_id: Option<u32>,
    pub name: Option<&'static str>,
    pub internal_name: Option<&'static str>,
    pub known: bool,
    pub deprecated: bool,
    pub state: Option<i32>,
    pub script_state: Option<i32>,
    pub times_completed: Option<i32>,
    pub objectives: usize,
}

/// Jedna položka kolekce s názvem ze slovníků
/// (budovy, jinak postavy – kolekce nemají vlastní typ).
#[derive(Debug, Clone, Serialize)]
pub struct CollectionEntry {
    pub instance_id: Option<u32>,
    pub item_id: Option<u32>,
    pub name: Option<&'static str>,
    pub internal_name: Option<&'static str>,
    /// Který slovník název našel: "building" | "character".
    pub name_kind: Option<&'static str>,
    pub known: bool,
    pub deprecated: bool,
    pub count: Option<u32>,
    pub visual_count: Option<u32>,
}

/// Obsah města pro editor.
#[derive(Debug, Clone, Serialize)]
pub struct TownEditorData {
    pub inventory: Vec<InventoryEntry>,
    pub quests: Vec<QuestEntry>,
    pub collections: Vec<CollectionEntry>,
}

fn kind_of(item_type: Option<i32>) -> Option<ItemKind> {
    match item_type {
        Some(ITEM_TYPE_BUILDING) => Some(ItemKind::Building),
        Some(ITEM_TYPE_CHARACTER) => Some(ItemKind::Character),
        _ => None,
    }
}

/// Přečte inventář, questy a kolekce z bajtů města.
/// Chyba = město nejde dekódovat (poškozené).
pub fn read_town_editor(bytes: &[u8]) -> Result<TownEditorData, String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let inventory = land
        .inventory_item_data
        .iter()
        .map(|item| {
            let kind = kind_of(item.item_type);
            let known_name = match (kind, item.item_id) {
                (Some(kind), Some(id)) if id >= 0 => kind.lookup(id as u32),
                _ => None,
            };
            InventoryEntry {
                instance_id: item.header.as_ref().and_then(|h| h.id),
                item_type: item.item_type,
                kind: kind.map(ItemKind::as_str).unwrap_or("other"),
                item_id: item.item_id,
                count: item.count,
                name: known_name.map(|n| n.name),
                internal_name: known_name.map(|n| n.internal_name),
                known: known_name.is_some(),
                deprecated: known_name.is_some_and(|n| n.deprecated),
            }
        })
        .collect();
    let quests = land
        .quest_data
        .iter()
        .map(|quest| {
            let known_name = quest.quest_id.and_then(crate::game_names::quest_name);
            QuestEntry {
                instance_id: quest.header.as_ref().and_then(|h| h.id),
                quest_id: quest.quest_id,
                name: known_name.map(|n| n.name),
                internal_name: known_name.map(|n| n.internal_name),
                known: known_name.is_some(),
                deprecated: known_name.is_some_and(|n| n.deprecated),
                state: quest.quest_state,
                script_state: quest.quest_script_state,
                times_completed: quest.times_completed,
                objectives: quest.objective_data.len(),
            }
        })
        .collect();
    let collections = land
        .collection_items_data
        .iter()
        .map(|item| {
            let (known_name, name_kind) = match item.item_id {
                Some(id) => match crate::game_names::building_name(id) {
                    Some(name) => (Some(name), Some("building")),
                    None => (
                        crate::game_names::character_name(id),
                        crate::game_names::character_name(id).map(|_| "character"),
                    ),
                },
                None => (None, None),
            };
            CollectionEntry {
                instance_id: item.header.as_ref().and_then(|h| h.id),
                item_id: item.item_id,
                name: known_name.map(|n| n.name),
                internal_name: known_name.map(|n| n.internal_name),
                name_kind,
                known: known_name.is_some(),
                deprecated: known_name.is_some_and(|n| n.deprecated),
                count: item.count,
                visual_count: item.visual_count,
            }
        })
        .collect();
    Ok(TownEditorData {
        inventory,
        quests,
        collections,
    })
}

/// Známost ID pro validaci v API: (známé, deprecated, název).
pub fn known_id(
    section: &str,
    kind: Option<ItemKind>,
    id: u32,
) -> (bool, bool, Option<&'static str>) {
    let found = match section {
        "inventory" => kind.and_then(|kind| kind.lookup(id)),
        "quest" => crate::game_names::quest_name(id),
        "collection" => {
            crate::game_names::building_name(id).or_else(|| crate::game_names::character_name(id))
        }
        _ => None,
    };
    match found {
        Some(name) => (true, name.deprecated, Some(name.name)),
        None => (false, false, None),
    }
}

// --- Raw patch opakovaných záznamů ---

/// Výsledek jedné úpravy pro audit a odpověď API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorChange {
    /// Stará hodnota (počet kusů / stav questu), -1 = záznam chyběl.
    pub old_value: i64,
    /// Nová hodnota, -1 = záznam odstraněn.
    pub new_value: i64,
}

/// Co udělat s jedním záznamem při průchodu top-level polí.
enum EntryAction {
    /// Záznam nechat bajt od bajtu.
    Keep,
    /// Záznam nahradit novým payloadem.
    Replace(Vec<u8>),
    /// Záznam odstranit.
    Remove,
}

/// Projde top-level pole `field_number`, každý payload
/// předá `decide` a výsledek složí zpět; ostatní pole
/// zůstanou beze změny. `append` se přidá na konec,
/// pokud je `Some`.
fn patch_entries<F>(
    bytes: &[u8],
    field_number: u32,
    mut decide: F,
    append: Option<&[u8]>,
) -> Result<Vec<u8>, String>
where
    F: FnMut(&[u8]) -> Result<EntryAction, String>,
{
    let fields = parse_fields(bytes)?;
    let mut out = Vec::with_capacity(bytes.len() + 64);
    for field in &fields {
        if field.number != field_number || field.wire_type != 2 {
            out.extend_from_slice(&bytes[field.start..field.end]);
            continue;
        }
        let payload = &bytes[field.value_start..field.end];
        match decide(payload)? {
            EntryAction::Keep => out.extend_from_slice(&bytes[field.start..field.end]),
            EntryAction::Replace(new_payload) => {
                encode_len_field(field_number, &new_payload, &mut out)
            }
            EntryAction::Remove => {}
        }
    }
    if let Some(payload) = append {
        encode_len_field(field_number, payload, &mut out);
    }
    Ok(out)
}

/// Další volné instance ID: max(nextInstanceID, nejvyšší
/// použité header ID + 1) přes všechny entity města.
fn next_instance_id(land: &data::LandMessage) -> Result<u32, String> {
    fn ids<'a>(headers: impl Iterator<Item = Option<&'a lm::EntityHeader>>) -> Vec<u32> {
        headers.flatten().filter_map(|h| h.id).collect()
    }
    let mut all = Vec::new();
    all.extend(ids(land.building_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land.character_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land.consumable_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land.job_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land.quest_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land
        .notification_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .inventory_item_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .memorabilia_item_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .premium_unlock_item_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .event_count_list_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .action_limit_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .character_unlocks_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .delayed_action_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land.quest_group_data.iter().map(|e| e.header.as_ref())));
    all.extend(ids(land
        .collection_items_data
        .iter()
        .map(|e| e.header.as_ref())));
    all.extend(ids(land
        .stealable_building_data
        .iter()
        .map(|e| e.header.as_ref())));
    let max_used = all.into_iter().max().unwrap_or(0);
    let declared = land
        .inner_land_data
        .as_ref()
        .and_then(|inner| inner.next_instance_id)
        .unwrap_or(0);
    let next = declared.max(max_used.saturating_add(1)).max(1);
    if next == u32::MAX {
        return Err("instance ID jsou vyčerpaná".to_owned());
    }
    Ok(next)
}

/// Po úpravě srovná počty v `innerLandData`
/// (`numInventoryItems`, `numQuests`) a `nextInstanceID`,
/// ale jen pole, která už v městě existují – chybějící
/// pole se nedoplňují, aby se formát města neměnil víc,
/// než je nutné. Ostatní pole innerLandData včetně
/// neznámých zůstanou zachovaná.
fn sync_inner_counts(bytes: &[u8], allocated: Option<u32>) -> Result<Vec<u8>, String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let Some(inner) = &land.inner_land_data else {
        return Ok(bytes.to_vec());
    };
    let inventory_len = land.inventory_item_data.len() as u64;
    let quest_len = land.quest_data.len() as u64;
    let mut patched_inner: Option<Vec<u8>> = None;
    let fields = parse_fields(bytes)?;
    // Poslední výskyt innerLandData (pole 4) je ten, který
    // prost při dekódování použije.
    let last = fields
        .iter()
        .rposition(|f| f.number == 4 && f.wire_type == 2);
    let Some(last) = last else {
        return Ok(bytes.to_vec());
    };
    let payload = &bytes[fields[last].value_start..fields[last].end];
    let inner_fields = parse_fields(payload)?;
    let has = |number: u32| {
        inner_fields
            .iter()
            .any(|f| f.number == number && f.wire_type == 0)
    };
    let mut current = payload.to_vec();
    if inner.num_inventory_items.is_some() && has(10) {
        current = patch_varint_field(&current, 10, inventory_len)?;
    }
    if inner.num_quests.is_some() && has(8) {
        current = patch_varint_field(&current, 8, quest_len)?;
    }
    if let Some(allocated) = allocated
        && has(3)
        && inner.next_instance_id.unwrap_or(0) <= allocated
    {
        current = patch_varint_field(&current, 3, u64::from(allocated) + 1)?;
    }
    if current != payload {
        patched_inner = Some(current);
    }
    let Some(new_payload) = patched_inner else {
        return Ok(bytes.to_vec());
    };
    let mut out = Vec::with_capacity(bytes.len() + 16);
    for (index, field) in fields.iter().enumerate() {
        if index == last {
            encode_len_field(4, &new_payload, &mut out);
        } else {
            out.extend_from_slice(&bytes[field.start..field.end]);
        }
    }
    Ok(out)
}

/// Ověří výsledek patche dekódováním; chyba = chyba patche,
/// původní město volající nezapíše.
fn finish(bytes: Vec<u8>, allocated: Option<u32>) -> Result<Vec<u8>, String> {
    let synced = sync_inner_counts(&bytes, allocated)?;
    data::LandMessage::decode(synced.as_slice()).map_err(|err| err.to_string())?;
    Ok(synced)
}

fn header(id: u32) -> Option<lm::EntityHeader> {
    Some(lm::EntityHeader { id: Some(id) })
}

/// Operace nad počtem kusů (inventář i kolekce).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountOperation {
    Add,
    Subtract,
    Set,
    Delete,
}

impl CountOperation {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "add" => Some(Self::Add),
            "subtract" => Some(Self::Subtract),
            "set" => Some(Self::Set),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Subtract => "subtract",
            Self::Set => "set",
            Self::Delete => "delete",
        }
    }
}

/// Nový počet po operaci; `None` = záznam odstranit.
/// `amount` je validované volajícím (add/subtract 1..,
/// set 0..). Odečtení pod nulu záznam odstraní.
fn new_count(old: i64, operation: CountOperation, amount: i64) -> Option<i64> {
    let next = match operation {
        CountOperation::Add => old.saturating_add(amount),
        CountOperation::Subtract => old.saturating_sub(amount),
        CountOperation::Set => amount,
        CountOperation::Delete => return None,
    };
    if next <= 0 {
        None
    } else {
        Some(next.min(MAX_COUNT))
    }
}

/// Upraví položku inventáře (shoda `itemType` + `itemID`).
/// Existující položka se mění na místě (první výskyt;
/// `delete` maže všechny výskyty), nová se přidá
/// s čerstvým instance ID. Odebrání neexistující položky
/// je chyba.
pub fn patch_inventory(
    bytes: &[u8],
    kind: ItemKind,
    item_id: u32,
    operation: CountOperation,
    amount: i64,
) -> Result<(Vec<u8>, EditorChange), String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let item_type = kind.item_type();
    let existing: Vec<&lm::InventoryItemData> = land
        .inventory_item_data
        .iter()
        .filter(|item| item.item_type == Some(item_type) && item.item_id == Some(item_id as i32))
        .collect();
    let old_value = existing
        .first()
        .map(|item| i64::from(item.count.unwrap_or(0)))
        .unwrap_or(-1);
    if existing.is_empty() && matches!(operation, CountOperation::Subtract | CountOperation::Delete)
    {
        return Err("položka v inventáři není".to_owned());
    }
    let target = new_count(old_value.max(0), operation, amount);
    let mut allocated = None;
    let append = if existing.is_empty() {
        match target {
            Some(count) => {
                let id = next_instance_id(&land)?;
                allocated = Some(id);
                Some(
                    lm::InventoryItemData {
                        header: header(id),
                        item_type: Some(item_type),
                        item_id: Some(item_id as i32),
                        count: Some(count as i32),
                        ..Default::default()
                    }
                    .encode_to_vec(),
                )
            }
            None => None,
        }
    } else {
        None
    };
    let mut done = false;
    let patched = patch_entries(
        bytes,
        13,
        |payload| {
            let item = lm::InventoryItemData::decode(payload).map_err(|err| err.to_string())?;
            if item.item_type != Some(item_type) || item.item_id != Some(item_id as i32) {
                return Ok(EntryAction::Keep);
            }
            if operation == CountOperation::Delete {
                return Ok(EntryAction::Remove);
            }
            if done {
                return Ok(EntryAction::Keep);
            }
            done = true;
            match target {
                // count je pole 4; ostatní pole záznamu
                // (ownerList, source, neznámá) zůstanou.
                Some(count) => Ok(EntryAction::Replace(patch_varint_field(
                    payload,
                    4,
                    count as u64,
                )?)),
                None => Ok(EntryAction::Remove),
            }
        },
        append.as_deref(),
    )?;
    let change = EditorChange {
        old_value,
        new_value: target.unwrap_or(-1),
    };
    Ok((finish(patched, allocated)?, change))
}

/// Úprava questu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestOperation {
    Add,
    Update,
    Delete,
}

impl QuestOperation {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "add" => Some(Self::Add),
            "update" => Some(Self::Update),
            "delete" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

/// Hodnoty questu pro přidání/úpravu; `None` = neměnit
/// (u přidání se použije 0).
#[derive(Debug, Clone, Copy, Default)]
pub struct QuestValues {
    pub state: Option<i32>,
    pub script_state: Option<i32>,
    pub times_completed: Option<i32>,
}

/// Přidá, upraví nebo smaže quest podle `questID`.
/// Přidání existujícího a úprava/smazání chybějícího
/// questu je chyba. Úprava mění první výskyt a zachová
/// objectiveData i neznámá pole záznamu; smazání maže
/// všechny výskyty.
pub fn patch_quest(
    bytes: &[u8],
    quest_id: u32,
    operation: QuestOperation,
    values: QuestValues,
) -> Result<(Vec<u8>, EditorChange), String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let existing: Vec<&lm::QuestData> = land
        .quest_data
        .iter()
        .filter(|quest| quest.quest_id == Some(quest_id))
        .collect();
    let old_value = existing
        .first()
        .map(|quest| i64::from(quest.quest_state.unwrap_or(0)))
        .unwrap_or(-1);
    match operation {
        QuestOperation::Add if !existing.is_empty() => {
            return Err("quest už v městě je, použij úpravu".to_owned());
        }
        QuestOperation::Update | QuestOperation::Delete if existing.is_empty() => {
            return Err("quest v městě není".to_owned());
        }
        _ => {}
    }
    let mut allocated = None;
    let append = if operation == QuestOperation::Add {
        let id = next_instance_id(&land)?;
        allocated = Some(id);
        Some(
            lm::QuestData {
                header: header(id),
                quest_id: Some(quest_id),
                quest_state: Some(values.state.unwrap_or(0)),
                quest_script_state: Some(values.script_state.unwrap_or(0)),
                num_objectives: Some(0),
                objective_data: Vec::new(),
                times_completed: Some(values.times_completed.unwrap_or(0)),
            }
            .encode_to_vec(),
        )
    } else {
        None
    };
    let mut done = false;
    let patched = patch_entries(
        bytes,
        11,
        |payload| {
            let quest = lm::QuestData::decode(payload).map_err(|err| err.to_string())?;
            if quest.quest_id != Some(quest_id) {
                return Ok(EntryAction::Keep);
            }
            match operation {
                QuestOperation::Delete => Ok(EntryAction::Remove),
                QuestOperation::Add => Ok(EntryAction::Keep),
                QuestOperation::Update => {
                    if done {
                        return Ok(EntryAction::Keep);
                    }
                    done = true;
                    // questState=3, questScriptState=4,
                    // timesCompleted=7; záporné hodnoty se
                    // zapisují jako i32 varint (10 bajtů),
                    // stejně jako je píše klient.
                    let mut current = payload.to_vec();
                    if let Some(state) = values.state {
                        current = patch_varint_field(&current, 3, i64::from(state) as u64)?;
                    }
                    if let Some(script_state) = values.script_state {
                        current = patch_varint_field(&current, 4, i64::from(script_state) as u64)?;
                    }
                    if let Some(times) = values.times_completed {
                        current = patch_varint_field(&current, 7, i64::from(times) as u64)?;
                    }
                    Ok(EntryAction::Replace(current))
                }
            }
        },
        append.as_deref(),
    )?;
    let new_value = match operation {
        QuestOperation::Delete => -1,
        QuestOperation::Add => i64::from(values.state.unwrap_or(0)),
        QuestOperation::Update => i64::from(
            values
                .state
                .unwrap_or_else(|| existing[0].quest_state.unwrap_or(0)),
        ),
    };
    Ok((
        finish(patched, allocated)?,
        EditorChange {
            old_value,
            new_value,
        },
    ))
}

/// Upraví položku kolekce podle `itemID` (počítá se
/// `count`, `visualCount` se srovná na stejný počet,
/// pokud v záznamu existuje; nová položka dostane obojí).
pub fn patch_collection(
    bytes: &[u8],
    item_id: u32,
    operation: CountOperation,
    amount: i64,
) -> Result<(Vec<u8>, EditorChange), String> {
    let land = data::LandMessage::decode(bytes).map_err(|err| err.to_string())?;
    let existing: Vec<&lm::CollectionItemsData> = land
        .collection_items_data
        .iter()
        .filter(|item| item.item_id == Some(item_id))
        .collect();
    let old_value = existing
        .first()
        .map(|item| i64::from(item.count.unwrap_or(0)))
        .unwrap_or(-1);
    if existing.is_empty() && matches!(operation, CountOperation::Subtract | CountOperation::Delete)
    {
        return Err("položka v kolekci není".to_owned());
    }
    let target = new_count(old_value.max(0), operation, amount);
    let mut allocated = None;
    let append = if existing.is_empty() {
        match target {
            Some(count) => {
                let id = next_instance_id(&land)?;
                allocated = Some(id);
                Some(
                    lm::CollectionItemsData {
                        header: header(id),
                        item_id: Some(item_id),
                        count: Some(count as u32),
                        visual_count: Some(count as u32),
                    }
                    .encode_to_vec(),
                )
            }
            None => None,
        }
    } else {
        None
    };
    let mut done = false;
    let patched = patch_entries(
        bytes,
        39,
        |payload| {
            let item = lm::CollectionItemsData::decode(payload).map_err(|err| err.to_string())?;
            if item.item_id != Some(item_id) {
                return Ok(EntryAction::Keep);
            }
            if operation == CountOperation::Delete {
                return Ok(EntryAction::Remove);
            }
            if done {
                return Ok(EntryAction::Keep);
            }
            done = true;
            match target {
                Some(count) => {
                    // count=3, visualCount=4 (jen když existuje).
                    let mut current = patch_varint_field(payload, 3, count as u64)?;
                    if item.visual_count.is_some() {
                        current = patch_varint_field(&current, 4, count as u64)?;
                    }
                    Ok(EntryAction::Replace(current))
                }
                None => Ok(EntryAction::Remove),
            }
        },
        append.as_deref(),
    )?;
    let change = EditorChange {
        old_value,
        new_value: target.unwrap_or(-1),
    };
    Ok((finish(patched, allocated)?, change))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::currency_editor::{encode_len_field as len_field, encode_varint_field};

    fn town_bytes() -> Vec<u8> {
        data::LandMessage {
            id: Some("111".to_owned()),
            inner_land_data: Some(lm::InnerLandData {
                header: header(1),
                next_instance_id: Some(100),
                num_quests: Some(1),
                num_inventory_items: Some(2),
                ..Default::default()
            }),
            user_data: Some(lm::UserData {
                level: Some(9),
                money: Some(1234),
                ..Default::default()
            }),
            quest_data: vec![lm::QuestData {
                header: header(40),
                quest_id: Some(48014),
                quest_state: Some(5),
                quest_script_state: Some(2),
                num_objectives: Some(1),
                objective_data: vec![lm::quest_data::ObjectiveData {
                    objective_id: Some(7),
                    ..Default::default()
                }],
                times_completed: Some(3),
            }],
            inventory_item_data: vec![
                lm::InventoryItemData {
                    header: header(50),
                    item_type: Some(ITEM_TYPE_BUILDING),
                    item_id: Some(1),
                    count: Some(2),
                    source: Some("test".to_owned()),
                    ..Default::default()
                },
                lm::InventoryItemData {
                    header: header(51),
                    item_type: Some(ITEM_TYPE_CHARACTER),
                    item_id: Some(3),
                    count: Some(1),
                    ..Default::default()
                },
            ],
            collection_items_data: vec![lm::CollectionItemsData {
                header: header(60),
                item_id: Some(1),
                count: Some(4),
                visual_count: Some(4),
            }],
            ..Default::default()
        }
        .encode_to_vec()
    }

    fn with_unknown_fields(bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        encode_varint_field(999, 42, &mut out);
        len_field(1000, b"future-field", &mut out);
        out
    }

    fn unknown_tail() -> Vec<u8> {
        let mut tail = Vec::new();
        encode_varint_field(999, 42, &mut tail);
        len_field(1000, b"future-field", &mut tail);
        tail
    }

    #[test]
    fn read_editor_names_and_known_flags() {
        let data = read_town_editor(&town_bytes()).unwrap();
        assert_eq!(data.inventory.len(), 2);
        assert_eq!(data.inventory[0].kind, "building");
        assert_eq!(data.inventory[0].name, Some("Simpson House"));
        assert!(data.inventory[0].known);
        assert_eq!(data.inventory[1].kind, "character");
        assert_eq!(data.inventory[1].name, Some("Homer"));
        assert_eq!(data.quests.len(), 1);
        assert_eq!(data.quests[0].state, Some(5));
        assert_eq!(data.quests[0].objectives, 1);
        assert_eq!(data.collections[0].name, Some("Simpson House"));
        assert_eq!(data.collections[0].name_kind, Some("building"));
        assert!(read_town_editor(&[0xff, 0xff]).is_err());
        // Známost ID pro validaci.
        assert!(known_id("inventory", Some(ItemKind::Building), 1).0);
        assert!(!known_id("inventory", Some(ItemKind::Building), 999_999_999).0);
        assert!(!known_id("quest", None, 999_999_999).0);
        assert!(known_id("collection", None, 3).0);
    }

    #[test]
    fn inventory_add_subtract_set_delete_and_unknown_fields() {
        let bytes = with_unknown_fields(&town_bytes());
        // Přidání kusů existující budovy na místě.
        let (patched, change) =
            patch_inventory(&bytes, ItemKind::Building, 1, CountOperation::Add, 3).unwrap();
        assert_eq!(change.old_value, 2);
        assert_eq!(change.new_value, 5);
        let data = read_town_editor(&patched).unwrap();
        assert_eq!(data.inventory[0].count, Some(5));
        assert_eq!(data.inventory[0].instance_id, Some(50));
        // Source i neznámá pole zůstala.
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.inventory_item_data[0].source.as_deref(), Some("test"));
        assert!(patched.ends_with(&unknown_tail()));

        // Nová postava: čerstvé instance ID z nextInstanceID,
        // počty v innerLandData se srovnají.
        let (patched, change) =
            patch_inventory(&patched, ItemKind::Character, 1, CountOperation::Add, 1).unwrap();
        assert_eq!(change.old_value, -1);
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.inventory_item_data.len(), 3);
        let added = land.inventory_item_data.last().unwrap();
        assert_eq!(added.header.as_ref().unwrap().id, Some(100));
        assert_eq!(added.item_id, Some(1));
        let inner = land.inner_land_data.unwrap();
        assert_eq!(inner.num_inventory_items, Some(3));
        assert_eq!(inner.next_instance_id, Some(101));

        // Odečtení na nulu položku odstraní, set 0 taky.
        let (patched, change) = patch_inventory(
            &patched,
            ItemKind::Character,
            3,
            CountOperation::Subtract,
            5,
        )
        .unwrap();
        assert_eq!(change.new_value, -1);
        assert_eq!(read_town_editor(&patched).unwrap().inventory.len(), 2);
        let (patched, _) =
            patch_inventory(&patched, ItemKind::Building, 1, CountOperation::Set, 0).unwrap();
        assert_eq!(read_town_editor(&patched).unwrap().inventory.len(), 1);
        // Delete a chyby u chybějící položky.
        let (patched, _) =
            patch_inventory(&patched, ItemKind::Character, 1, CountOperation::Delete, 0).unwrap();
        assert!(read_town_editor(&patched).unwrap().inventory.is_empty());
        assert!(
            patch_inventory(&patched, ItemKind::Building, 1, CountOperation::Subtract, 1).is_err()
        );
        assert!(
            patch_inventory(&patched, ItemKind::Building, 1, CountOperation::Delete, 0).is_err()
        );
        // Peníze a úroveň nedotčené po celou dobu.
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.user_data.unwrap().money, Some(1234));
    }

    #[test]
    fn quest_add_update_delete_preserves_objectives() {
        let bytes = with_unknown_fields(&town_bytes());
        // Úprava stavu zachová objectiveData.
        let (patched, change) = patch_quest(
            &bytes,
            48014,
            QuestOperation::Update,
            QuestValues {
                state: Some(6),
                script_state: None,
                times_completed: Some(4),
            },
        )
        .unwrap();
        assert_eq!(change.old_value, 5);
        assert_eq!(change.new_value, 6);
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.quest_data[0].quest_state, Some(6));
        assert_eq!(land.quest_data[0].quest_script_state, Some(2));
        assert_eq!(land.quest_data[0].times_completed, Some(4));
        assert_eq!(land.quest_data[0].objective_data.len(), 1);
        assert!(patched.ends_with(&unknown_tail()));

        // Přidání nového questu + srovnání numQuests.
        let (patched, change) = patch_quest(
            &patched,
            12345,
            QuestOperation::Add,
            QuestValues {
                state: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(change.old_value, -1);
        let land = data::LandMessage::decode(patched.as_slice()).unwrap();
        assert_eq!(land.quest_data.len(), 2);
        assert_eq!(land.inner_land_data.unwrap().num_quests, Some(2));
        // Duplicitní přidání a úprava chybějícího jsou chyby.
        assert!(patch_quest(&patched, 12345, QuestOperation::Add, QuestValues::default()).is_err());
        assert!(
            patch_quest(
                &patched,
                999,
                QuestOperation::Update,
                QuestValues::default()
            )
            .is_err()
        );
        // Smazání.
        let (patched, change) = patch_quest(
            &patched,
            48014,
            QuestOperation::Delete,
            QuestValues::default(),
        )
        .unwrap();
        assert_eq!(change.new_value, -1);
        assert_eq!(read_town_editor(&patched).unwrap().quests.len(), 1);
        assert!(
            patch_quest(
                &patched,
                48014,
                QuestOperation::Delete,
                QuestValues::default()
            )
            .is_err()
        );
    }

    #[test]
    fn collection_add_set_delete() {
        let bytes = with_unknown_fields(&town_bytes());
        let (patched, change) = patch_collection(&bytes, 1, CountOperation::Add, 2).unwrap();
        assert_eq!(change.old_value, 4);
        assert_eq!(change.new_value, 6);
        let data = read_town_editor(&patched).unwrap();
        assert_eq!(data.collections[0].count, Some(6));
        assert_eq!(data.collections[0].visual_count, Some(6));
        assert!(patched.ends_with(&unknown_tail()));

        let (patched, _) = patch_collection(&patched, 3, CountOperation::Set, 2).unwrap();
        let data = read_town_editor(&patched).unwrap();
        assert_eq!(data.collections.len(), 2);
        assert_eq!(data.collections[1].name, Some("Kwik-E-Mart"));
        let (patched, _) = patch_collection(&patched, 1, CountOperation::Delete, 0).unwrap();
        assert_eq!(read_town_editor(&patched).unwrap().collections.len(), 1);
        assert!(patch_collection(&patched, 1, CountOperation::Subtract, 1).is_err());
    }

    #[test]
    fn corrupt_town_is_rejected_without_patch() {
        let corrupt = [0x3a, 0xff, 0xff, 0x03, 0x01];
        assert!(patch_inventory(&corrupt, ItemKind::Building, 1, CountOperation::Add, 1).is_err());
        assert!(patch_quest(&corrupt, 1, QuestOperation::Add, QuestValues::default()).is_err());
        assert!(patch_collection(&corrupt, 1, CountOperation::Add, 1).is_err());
    }
}
