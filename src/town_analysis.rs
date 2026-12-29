//! Analyzátor města: statistiky a zdravotní kontroly
//! `LandMessage` bez jakýchkoli úprav dat.
//!
//! Používá ho sekce Uložená města v dashboardu (API
//! `savefiles/town-analysis`) a CLI `town analyze`.
//! Kontroly mají strojový kód + jazykově neutrální detail
//! (čísla), překlad řeší dashboard (cs/en) a CLI (cs).

use std::collections::{BTreeMap, HashSet};
use std::io::Write;

use prost::Message;
use serde::Serialize;

use crate::proto::data;
use crate::town_store::MAX_TOWN_BYTES;

/// Stav analyzovaného města.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TownStatus {
    Ok,
    Empty,
    Corrupt,
}

/// Jedna zdravotní kontrola.
#[derive(Debug, Clone, Serialize)]
pub struct TownCheck {
    /// Strojový kód kontroly (překlad v UI/CLI).
    pub code: &'static str,
    /// "ok" | "warn" | "error"
    pub level: &'static str,
    /// Jazykově neutrální detail (čísla, názvy polí).
    pub detail: String,
}

/// Velikost jedné top-level části města.
#[derive(Debug, Clone, Serialize)]
pub struct TownPart {
    pub field: u32,
    pub name: String,
    pub count: usize,
    pub bytes: usize,
    pub percent: f64,
}

/// Jedna speciální měna města s názvem ze slovníku
/// (`currency_names`), pokud je typ známý.
#[derive(Debug, Clone, Serialize)]
pub struct TownSpendable {
    #[serde(rename = "type")]
    pub spendable_type: u32,
    pub name: Option<&'static str>,
    pub internal_name: Option<&'static str>,
    pub amount: u32,
    pub next_time: Option<i64>,
}

/// Výsledek analýzy města.
#[derive(Debug, Clone, Serialize)]
pub struct TownAnalysis {
    pub status: TownStatus,
    pub size_bytes: usize,
    pub gzip_bytes: usize,
    pub level: Option<u32>,
    pub experience: Option<u32>,
    pub money: Option<u32>,
    pub buildings: usize,
    pub building_types: usize,
    pub building_states: BTreeMap<String, usize>,
    pub characters: usize,
    pub jobs: usize,
    pub quests: usize,
    pub quest_states: BTreeMap<String, usize>,
    pub inventory_items: usize,
    pub notifications: usize,
    pub memorabilia_items: usize,
    pub premium_unlocks: usize,
    pub character_unlocks: usize,
    pub consumables: usize,
    pub friend_list_entries: usize,
    pub game_objects: usize,
    pub special_events: usize,
    pub spendables: Vec<TownSpendable>,
    pub land_block_width: Option<u32>,
    pub land_block_height: Option<u32>,
    pub land_blocks_unlocked: Option<usize>,
    pub parts: Vec<TownPart>,
    pub checks: Vec<TownCheck>,
}

impl TownAnalysis {
    fn empty(size_bytes: usize, status: TownStatus) -> Self {
        TownAnalysis {
            status,
            size_bytes,
            gzip_bytes: gzip_len(&[]),
            level: None,
            experience: None,
            money: None,
            buildings: 0,
            building_types: 0,
            building_states: BTreeMap::new(),
            characters: 0,
            jobs: 0,
            quests: 0,
            quest_states: BTreeMap::new(),
            inventory_items: 0,
            notifications: 0,
            memorabilia_items: 0,
            premium_unlocks: 0,
            character_unlocks: 0,
            consumables: 0,
            friend_list_entries: 0,
            game_objects: 0,
            special_events: 0,
            spendables: Vec::new(),
            land_block_width: None,
            land_block_height: None,
            land_blocks_unlocked: None,
            parts: Vec::new(),
            checks: Vec::new(),
        }
    }

    pub fn error_count(&self) -> usize {
        self.checks.iter().filter(|c| c.level == "error").count()
    }

    pub fn warn_count(&self) -> usize {
        self.checks.iter().filter(|c| c.level == "warn").count()
    }
}

fn gzip_len(bytes: &[u8]) -> usize {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    if encoder.write_all(bytes).is_err() {
        return bytes.len();
    }
    encoder.finish().map(|v| v.len()).unwrap_or(bytes.len())
}

/// Názvy top-level polí LandMessage podle .proto.
fn field_name(field: u32) -> String {
    let name = match field {
        1 => "id",
        2 => "friendData",
        3 => "userData",
        4 => "innerLandData",
        5 => "roadsData",
        6 => "riversData",
        7 => "buildingData",
        8 => "characterData",
        9 => "consumableData",
        10 => "jobData",
        11 => "questData",
        12 => "notificationData",
        13 => "inventoryItemData",
        14 => "memorabiliaItemData",
        15 => "premiumUnlockItemData",
        16 => "eventCountListData",
        17 => "actionLimitData",
        18 => "sidebarData",
        19 => "characterSetsData",
        20 => "pushNotificationsData",
        21 => "timedScriptData",
        22 => "bonusUnlocksData",
        23 => "characterUnlocksData",
        24 => "skinUnlocksData",
        25 => "delayedActionData",
        26 => "spendablesData",
        27 => "specialEventsData",
        28 => "fakeFriendData",
        29 => "questGroupData",
        30 => "purchases",
        31 => "processedPurchaseData",
        32 => "customFriendActionData",
        33 => "debugLand",
        34 => "oceanData",
        35 => "gameObjectInfo",
        36 => "subLandData",
        37 => "minigameData",
        38 => "stealableBuildingData",
        39 => "collectionItemsData",
        40 => "friendListData",
        41 => "allFriendActionsCount",
        42 => "friendListDataIsCreatedAndSaved",
        43 => "objectVariables",
        44 => "recommendations",
        45 => "amazonDimensionSet",
        46 => "dailyTaskDataList",
        47 => "roadMapDataMessage",
        48 => "adHocObjectData",
        49 => "countryCode",
        50 => "timerData",
        51 => "jobCensusDataMessage",
        52 => "dnaMessage",
        53 => "groupStorageBundleMessage",
        _ => return format!("unknownField{field}"),
    };
    name.to_owned()
}

/// Rozpad velikosti podle top-level protobuf polí (wire
/// formát, takže zahrnuje i neznámá pole novějšího klienta).
fn part_sizes(bytes: &[u8]) -> Vec<TownPart> {
    let mut by_field: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    let mut pos = 0usize;
    let read_varint = |bytes: &[u8], pos: &mut usize| -> Option<u64> {
        let mut value: u64 = 0;
        let mut shift = 0;
        loop {
            let byte = *bytes.get(*pos)?;
            *pos += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
            shift += 7;
            if shift >= 64 {
                return None;
            }
        }
    };
    while pos < bytes.len() {
        let start = pos;
        let Some(key) = read_varint(bytes, &mut pos) else {
            break;
        };
        let field = (key >> 3) as u32;
        let wire = key & 7;
        let ok = match wire {
            0 => read_varint(bytes, &mut pos).is_some(),
            1 => {
                pos += 8;
                pos <= bytes.len()
            }
            2 => match read_varint(bytes, &mut pos) {
                Some(len) => {
                    pos += len as usize;
                    pos <= bytes.len()
                }
                None => false,
            },
            5 => {
                pos += 4;
                pos <= bytes.len()
            }
            _ => false,
        };
        if !ok || field == 0 {
            break;
        }
        let entry = by_field.entry(field).or_default();
        entry.0 += 1;
        entry.1 += pos - start;
    }
    let total = bytes.len().max(1) as f64;
    let mut parts: Vec<TownPart> = by_field
        .into_iter()
        .map(|(field, (count, size))| TownPart {
            field,
            name: field_name(field),
            count,
            bytes: size,
            percent: (size as f64 / total * 1000.0).round() / 10.0,
        })
        .collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.bytes));
    parts
}

fn check(code: &'static str, level: &'static str, detail: String) -> TownCheck {
    TownCheck {
        code,
        level,
        detail,
    }
}

fn duplicates(ids: impl Iterator<Item = u32>) -> usize {
    let mut seen = HashSet::new();
    let mut dup = 0;
    for id in ids {
        if !seen.insert(id) {
            dup += 1;
        }
    }
    dup
}

/// Analyzuje raw bajty města. Nikdy nepanikaří ani nic
/// neupravuje; poškozený vstup vrátí status Corrupt.
pub fn analyze_town(bytes: &[u8]) -> TownAnalysis {
    if bytes.is_empty() {
        let mut analysis = TownAnalysis::empty(0, TownStatus::Empty);
        analysis
            .checks
            .push(check("empty_town", "warn", String::new()));
        return analysis;
    }
    let land = match data::LandMessage::decode(bytes) {
        Ok(land) => land,
        Err(err) => {
            let mut analysis = TownAnalysis::empty(bytes.len(), TownStatus::Corrupt);
            analysis.gzip_bytes = gzip_len(bytes);
            analysis
                .checks
                .push(check("decode_failed", "error", err.to_string()));
            return analysis;
        }
    };

    let mut checks = vec![check("decode_ok", "ok", String::new())];
    if bytes.len() > MAX_TOWN_BYTES {
        checks.push(check(
            "town_too_large",
            "warn",
            format!("{} B > {} B", bytes.len(), MAX_TOWN_BYTES),
        ));
    }

    let building_types: HashSet<u32> = land
        .building_data
        .iter()
        .filter_map(|b| b.building)
        .collect();
    let mut building_states: BTreeMap<String, usize> = BTreeMap::new();
    for building in &land.building_data {
        *building_states
            .entry(building.build_state.unwrap_or_default().to_string())
            .or_default() += 1;
    }
    let mut quest_states: BTreeMap<String, usize> = BTreeMap::new();
    for quest in &land.quest_data {
        *quest_states
            .entry(quest.quest_state.unwrap_or_default().to_string())
            .or_default() += 1;
    }

    let inner = land.inner_land_data.as_ref();
    // Počty v hlavičce vs skutečné kolekce.
    let count_pairs: [(&str, Option<u32>, usize); 10] = [
        (
            "numBuildings",
            inner.and_then(|i| i.num_buildings),
            land.building_data.len(),
        ),
        (
            "numChars",
            inner.and_then(|i| i.num_chars),
            land.character_data.len(),
        ),
        (
            "numJobs",
            inner.and_then(|i| i.num_jobs),
            land.job_data.len(),
        ),
        (
            "numQuests",
            inner.and_then(|i| i.num_quests),
            land.quest_data.len(),
        ),
        (
            "numNotices",
            inner.and_then(|i| i.num_notices),
            land.notification_data.len(),
        ),
        (
            "numInventoryItems",
            inner.and_then(|i| i.num_inventory_items),
            land.inventory_item_data.len(),
        ),
        (
            "numMemorabiliaItems",
            inner.and_then(|i| i.num_memorabilia_items),
            land.memorabilia_item_data.len(),
        ),
        (
            "numEventCountLists",
            inner.and_then(|i| i.num_event_count_lists),
            land.event_count_list_data.len(),
        ),
        (
            "numQuestGroups",
            inner.and_then(|i| i.num_quest_groups),
            land.quest_group_data.len(),
        ),
        (
            "numSavedFriends",
            inner.and_then(|i| i.num_saved_friends),
            land.friend_list_data.len(),
        ),
    ];
    let mut mismatches = Vec::new();
    for (name, declared, actual) in count_pairs {
        if let Some(declared) = declared
            && declared as usize != actual
        {
            mismatches.push(format!("{name}: {declared} != {actual}"));
        }
    }
    if mismatches.is_empty() {
        checks.push(check("inner_counts_ok", "ok", String::new()));
    } else {
        checks.push(check(
            "inner_counts_mismatch",
            "warn",
            mismatches.join(", "),
        ));
    }

    // Duplicitní instance ID.
    let dup_groups: [(&str, usize); 6] = [
        (
            "buildingData",
            duplicates(
                land.building_data
                    .iter()
                    .filter_map(|b| b.header.as_ref().and_then(|h| h.id)),
            ),
        ),
        (
            "characterData",
            duplicates(
                land.character_data
                    .iter()
                    .filter_map(|c| c.header.as_ref().and_then(|h| h.id)),
            ),
        ),
        (
            "jobData",
            duplicates(
                land.job_data
                    .iter()
                    .filter_map(|j| j.header.as_ref().and_then(|h| h.id)),
            ),
        ),
        (
            "questData",
            duplicates(
                land.quest_data
                    .iter()
                    .filter_map(|q| q.header.as_ref().and_then(|h| h.id)),
            ),
        ),
        (
            "notificationData",
            duplicates(
                land.notification_data
                    .iter()
                    .filter_map(|n| n.header.as_ref().and_then(|h| h.id)),
            ),
        ),
        (
            "inventoryItemData",
            duplicates(
                land.inventory_item_data
                    .iter()
                    .filter_map(|i| i.header.as_ref().and_then(|h| h.id)),
            ),
        ),
    ];
    let dup_detail: Vec<String> = dup_groups
        .iter()
        .filter(|(_, dup)| *dup > 0)
        .map(|(name, dup)| format!("{name}: {dup}"))
        .collect();
    if dup_detail.is_empty() {
        checks.push(check("instance_ids_unique", "ok", String::new()));
    } else {
        checks.push(check(
            "instance_ids_duplicate",
            "error",
            dup_detail.join(", "),
        ));
    }

    // Reference jobů na postavy a budovy.
    let character_ids: HashSet<u32> = land
        .character_data
        .iter()
        .filter_map(|c| c.header.as_ref().and_then(|h| h.id))
        .collect();
    let building_ids: HashSet<u32> = land
        .building_data
        .iter()
        .filter_map(|b| b.header.as_ref().and_then(|h| h.id))
        .collect();
    let missing_chars = land
        .job_data
        .iter()
        .filter_map(|j| j.char_ref)
        .filter(|id| !character_ids.contains(id))
        .count();
    let missing_buildings = land
        .job_data
        .iter()
        .filter_map(|j| j.building_ref)
        .filter(|id| !building_ids.contains(id))
        .count();
    if missing_chars == 0 && missing_buildings == 0 {
        checks.push(check("job_refs_ok", "ok", String::new()));
    } else {
        checks.push(check(
            "job_refs_missing",
            "warn",
            format!("characters: {missing_chars}, buildings: {missing_buildings}"),
        ));
    }

    // nextInstanceID nad maximem použitých ID.
    let max_id = character_ids
        .iter()
        .chain(building_ids.iter())
        .chain(
            land.job_data
                .iter()
                .filter_map(|j| j.header.as_ref().and_then(|h| h.id))
                .collect::<Vec<_>>()
                .iter(),
        )
        .max()
        .copied();
    if let (Some(next), Some(max)) = (inner.and_then(|i| i.next_instance_id), max_id) {
        if next > max {
            checks.push(check(
                "next_instance_id_ok",
                "ok",
                format!("{next} > {max}"),
            ));
        } else {
            checks.push(check(
                "next_instance_id_low",
                "warn",
                format!("{next} <= {max}"),
            ));
        }
    }

    // Land blocks: rozměry a odemčené bloky ('1').
    let (land_blocks_unlocked, blocks_detail) = match inner {
        Some(inner) => {
            let blocks = inner.land_blocks.as_deref().unwrap_or_default();
            let unlocked = blocks.bytes().filter(|b| *b == b'1').count();
            let expected = match (inner.land_block_width, inner.land_block_height) {
                (Some(w), Some(h)) => Some(w as usize * h as usize),
                _ => None,
            };
            let detail = match expected {
                Some(expected) if expected != blocks.len() => {
                    Some(format!("landBlocks: {} != {expected}", blocks.len()))
                }
                _ => None,
            };
            (Some(unlocked), detail)
        }
        None => (None, None),
    };
    match blocks_detail {
        None => checks.push(check("land_blocks_ok", "ok", String::new())),
        Some(detail) => checks.push(check("land_blocks_mismatch", "warn", detail)),
    }

    // Terén: mapDataSize vs délka mapData.
    let mut terrain_detail = Vec::new();
    for (name, terrain) in [
        ("roadsData", land.roads_data.as_ref()),
        ("riversData", land.rivers_data.as_ref()),
        ("oceanData", land.ocean_data.as_ref()),
    ] {
        if let Some(terrain) = terrain
            && let (Some(size), Some(map)) = (terrain.map_data_size, terrain.map_data.as_ref())
            && size as usize != map.len()
        {
            terrain_detail.push(format!("{name}: {size} != {}", map.len()));
        }
    }
    if terrain_detail.is_empty() {
        checks.push(check("terrain_ok", "ok", String::new()));
    } else {
        checks.push(check("terrain_mismatch", "warn", terrain_detail.join(", ")));
    }

    TownAnalysis {
        status: TownStatus::Ok,
        size_bytes: bytes.len(),
        gzip_bytes: gzip_len(bytes),
        level: land.user_data.as_ref().and_then(|u| u.level).or_else(|| {
            land.friend_data
                .as_ref()
                .and_then(|f| f.level)
                .map(|l| l.max(0) as u32)
        }),
        experience: land.user_data.as_ref().and_then(|u| u.experience),
        money: land.user_data.as_ref().and_then(|u| u.money),
        buildings: land.building_data.len(),
        building_types: building_types.len(),
        building_states,
        characters: land.character_data.len(),
        jobs: land.job_data.len(),
        quests: land.quest_data.len(),
        quest_states,
        inventory_items: land.inventory_item_data.len(),
        notifications: land.notification_data.len(),
        memorabilia_items: land.memorabilia_item_data.len(),
        premium_unlocks: land.premium_unlock_item_data.len(),
        character_unlocks: land.character_unlocks_data.len(),
        consumables: land.consumable_data.len(),
        friend_list_entries: land.friend_list_data.len(),
        game_objects: land
            .game_object_info
            .as_ref()
            .map(|info| info.game_object.len())
            .unwrap_or(0),
        special_events: land
            .special_events_data
            .as_ref()
            .map(|events| events.special_event.len())
            .unwrap_or(0),
        spendables: land
            .spendables_data
            .as_ref()
            .map(|data| {
                data.spendable
                    .iter()
                    .map(|element| {
                        let spendable_type = element.r#type.unwrap_or(0);
                        let known = crate::currency_names::currency_name(spendable_type);
                        TownSpendable {
                            spendable_type,
                            name: known.map(|entry| entry.name),
                            internal_name: known.map(|entry| entry.internal_name),
                            amount: element.amount.unwrap_or(0),
                            next_time: element.next_time,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        land_block_width: inner.and_then(|i| i.land_block_width),
        land_block_height: inner.and_then(|i| i.land_block_height),
        land_blocks_unlocked,
        parts: part_sizes(bytes),
        checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use data::land_message as lm;

    fn header(id: u32) -> Option<lm::EntityHeader> {
        Some(lm::EntityHeader { id: Some(id) })
    }

    fn synthetic_town() -> Vec<u8> {
        let land = data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(lm::UserData {
                level: Some(12),
                experience: Some(345),
                money: Some(6789),
                ..Default::default()
            }),
            inner_land_data: Some(lm::InnerLandData {
                land_blocks: Some("1100".to_owned()),
                next_instance_id: Some(100),
                num_chars: Some(1),
                num_buildings: Some(2),
                num_jobs: Some(1),
                num_quests: Some(1),
                num_notices: Some(0),
                num_inventory_items: Some(1),
                num_memorabilia_items: Some(0),
                num_event_count_lists: Some(0),
                num_quest_groups: Some(0),
                num_saved_friends: Some(1),
                land_block_width: Some(2),
                land_block_height: Some(2),
                ..Default::default()
            }),
            roads_data: Some(lm::TerrainData {
                map_data_size: Some(4),
                map_data: Some("GGGG".to_owned()),
                ..Default::default()
            }),
            building_data: vec![
                lm::BuildingData {
                    header: header(10),
                    building: Some(1002),
                    build_state: Some(5),
                    ..Default::default()
                },
                lm::BuildingData {
                    header: header(11),
                    building: Some(1002),
                    build_state: Some(5),
                    ..Default::default()
                },
            ],
            character_data: vec![lm::CharacterData {
                header: header(20),
                character: Some(3),
                ..Default::default()
            }],
            job_data: vec![lm::JobData {
                header: header(30),
                job: Some(1006),
                char_ref: Some(20),
                building_ref: Some(10),
                ..Default::default()
            }],
            quest_data: vec![lm::QuestData {
                header: header(40),
                quest_id: Some(48014),
                quest_state: Some(5),
                ..Default::default()
            }],
            inventory_item_data: vec![lm::InventoryItemData {
                header: header(50),
                ..Default::default()
            }],
            friend_list_data: vec![lm::FriendListData {
                header: header(0),
                friend_id: Some("222".to_owned()),
                ..Default::default()
            }],
            spendables_data: Some(lm::SpendablesData {
                header: header(60),
                spendable: vec![
                    data::SpendableElement {
                        r#type: Some(105_000),
                        amount: Some(1234),
                        ..Default::default()
                    },
                    data::SpendableElement {
                        r#type: Some(999_999_999),
                        amount: Some(7),
                        ..Default::default()
                    },
                ],
            }),
            ..Default::default()
        };
        land.encode_to_vec()
    }

    #[test]
    fn synthetic_town_analysis() {
        let bytes = synthetic_town();
        let analysis = analyze_town(&bytes);
        assert_eq!(analysis.status, TownStatus::Ok);
        assert_eq!(analysis.level, Some(12));
        assert_eq!(analysis.money, Some(6789));
        assert_eq!(analysis.buildings, 2);
        assert_eq!(analysis.building_types, 1);
        assert_eq!(analysis.characters, 1);
        assert_eq!(analysis.jobs, 1);
        assert_eq!(analysis.quests, 1);
        assert_eq!(analysis.land_blocks_unlocked, Some(2));
        assert_eq!(analysis.spendables.len(), 2);
        assert_eq!(analysis.spendables[0].spendable_type, 105_000);
        assert_eq!(analysis.spendables[0].name, Some("Real Estate Value"));
        assert_eq!(analysis.spendables[0].amount, 1234);
        assert_eq!(analysis.spendables[1].name, None);
        assert_eq!(analysis.error_count(), 0);
        assert_eq!(analysis.warn_count(), 0);
        assert!(analysis.gzip_bytes > 0);
        assert!(!analysis.parts.is_empty());
        let parts_total: usize = analysis.parts.iter().map(|p| p.bytes).sum();
        assert_eq!(parts_total, bytes.len());
    }

    #[test]
    fn duplicate_ids_and_missing_refs_reported() {
        let mut land = data::LandMessage::decode(synthetic_town().as_slice()).unwrap();
        land.building_data[1].header = header(10);
        land.job_data[0].char_ref = Some(999);
        land.inner_land_data.as_mut().unwrap().num_buildings = Some(99);
        let analysis = analyze_town(&land.encode_to_vec());
        assert!(
            analysis
                .checks
                .iter()
                .any(|c| c.code == "instance_ids_duplicate" && c.level == "error")
        );
        assert!(
            analysis
                .checks
                .iter()
                .any(|c| c.code == "job_refs_missing" && c.level == "warn")
        );
        assert!(
            analysis
                .checks
                .iter()
                .any(|c| c.code == "inner_counts_mismatch")
        );
    }

    #[test]
    fn empty_and_corrupt_town() {
        assert_eq!(analyze_town(&[]).status, TownStatus::Empty);
        let corrupt = analyze_town(&[0x3a, 0xff, 0xff, 0x03, 0x01]);
        assert_eq!(corrupt.status, TownStatus::Corrupt);
        assert_eq!(corrupt.error_count(), 1);
    }
}
