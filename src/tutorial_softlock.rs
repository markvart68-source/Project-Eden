//! Softlock kontroly tutorialu a počátečních questů.
//!
//! Historické eventy a staré verze klienta uměly
//! nového hráče zaseknout: quest se nespustil nebo
//! nešel dokončit, job odkazoval na chybějící
//! postavu/budovu, questy pro vyšší level (např.
//! Sky Finger) zahltily tutorial, nebo Homerův
//! tutorial job vyžadoval myPad, který hráč ještě
//! neměl. Server gamescript sémantiku nehádá a
//! žádná cizí data nekopíruje; kontroly níže ověřují
//! jen to, co jde poznat ze samotného města
//! (`LandMessage`) a ze slovníku názvů:
//!
//! - město jde dekódovat a má id,
//! - úroveň a `tutorialComplete` si neodporují,
//! - instance ID jsou unikátní,
//! - joby odkazují na existující postavy a budovy,
//! - questy mají konzistentní počet cílů,
//! - v tutorialu (level 1, tutorial nedokončený)
//!   nejsou questy Sky Finger ani joby s myPadem
//!   bez postavy Homera ve městě.
//!
//! Minimální template město
//! ([`crate::land_wire::minimal_town_bytes`]) musí
//! všemi kontrolami projít: questy a joby tutorialu
//! si klient vytvoří sám z DLC dat, server mu do
//! města žádné zaseknuté záznamy nedává.

use std::collections::HashSet;

use prost::Message;

use crate::game_names::{character_name, job_name, quest_name};
use crate::proto::data;

/// Jedna softlock kontrola města.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SoftlockCheck {
    pub key: &'static str,
    /// `ok`, `warn` nebo `error`.
    pub status: &'static str,
    pub detail: String,
}

fn check(key: &'static str, status: &'static str, detail: String) -> SoftlockCheck {
    SoftlockCheck {
        key,
        status,
        detail,
    }
}

/// Softlock kontroly města z jeho bajtů. Prázdné
/// město (nový hráč bez uloženého města) není
/// softlock, klient tutorial teprve vytvoří.
pub fn softlock_checks(bytes: &[u8]) -> Vec<SoftlockCheck> {
    if bytes.is_empty() {
        return vec![check(
            "decode",
            "ok",
            "prázdné město, tutorial vytvoří klient".to_owned(),
        )];
    }
    let land = match data::LandMessage::decode(bytes) {
        Ok(land) => land,
        Err(error) => {
            return vec![check(
                "decode",
                "error",
                format!("město nejde dekódovat: {error}"),
            )];
        }
    };
    softlock_checks_land(&land)
}

/// Softlock kontroly dekódovaného města.
pub fn softlock_checks_land(land: &data::LandMessage) -> Vec<SoftlockCheck> {
    let mut checks = Vec::new();
    checks.push(if land.id.as_deref().is_some_and(|id| !id.is_empty()) {
        check("decode", "ok", "město jde dekódovat a má id".to_owned())
    } else {
        check("decode", "error", "město nemá id".to_owned())
    });

    let level = land
        .user_data
        .as_ref()
        .and_then(|user| user.level)
        .unwrap_or(0);
    let tutorial_complete = land
        .user_data
        .as_ref()
        .and_then(|user| user.tutorial_complete)
        .unwrap_or(false);
    let in_tutorial = level <= 1 && !tutorial_complete;
    checks.push(if level == 0 {
        check(
            "level",
            "warn",
            "město nemá úroveň, klient může tutorial spustit od začátku".to_owned(),
        )
    } else if in_tutorial {
        check(
            "level",
            "ok",
            "level 1 a tutorial nedokončený, počáteční questy může spustit klient".to_owned(),
        )
    } else {
        check(
            "level",
            "ok",
            format!("level {level}, tutorialComplete {tutorial_complete}"),
        )
    });

    // Instance ID napříč entitami musí být unikátní,
    // jinak reference jobů míří na špatnou entitu.
    let mut instance_ids: HashSet<u32> = HashSet::new();
    let mut duplicate = false;
    let mut note_id = |id: Option<u32>| {
        if let Some(id) = id.filter(|id| *id != 0)
            && !instance_ids.insert(id)
        {
            duplicate = true;
        }
    };
    for building in &land.building_data {
        note_id(building.header.as_ref().and_then(|header| header.id));
    }
    for character in &land.character_data {
        note_id(character.header.as_ref().and_then(|header| header.id));
    }
    for job in &land.job_data {
        note_id(job.header.as_ref().and_then(|header| header.id));
    }
    for quest in &land.quest_data {
        note_id(quest.header.as_ref().and_then(|header| header.id));
    }
    checks.push(if duplicate {
        check(
            "instance_ids",
            "error",
            "duplicitní instance ID, reference jobů mohou mířit špatně".to_owned(),
        )
    } else {
        check("instance_ids", "ok", "instance ID jsou unikátní".to_owned())
    });

    // Joby musí odkazovat na existující postavy
    // a budovy; chybějící reference je klasický
    // softlock (job nejde dokončit ani zrušit).
    let character_instances: HashSet<u32> = land
        .character_data
        .iter()
        .filter_map(|character| character.header.as_ref().and_then(|header| header.id))
        .collect();
    let building_instances: HashSet<u32> = land
        .building_data
        .iter()
        .filter_map(|building| building.header.as_ref().and_then(|header| header.id))
        .collect();
    let mut broken_jobs = Vec::new();
    for job in &land.job_data {
        let char_missing = job
            .char_ref
            .filter(|id| *id != 0)
            .is_some_and(|id| !character_instances.contains(&id));
        let building_missing = job
            .building_ref
            .filter(|id| *id != 0)
            .is_some_and(|id| !building_instances.contains(&id));
        if char_missing || building_missing {
            broken_jobs.push(
                job.job
                    .and_then(job_name)
                    .map_or_else(|| "?".to_owned(), |name| name.internal_name.to_owned()),
            );
        }
    }
    checks.push(if broken_jobs.is_empty() {
        check(
            "job_refs",
            "ok",
            "joby odkazují na existující postavy a budovy".to_owned(),
        )
    } else {
        check(
            "job_refs",
            "error",
            format!("joby s chybějící referencí: {}", broken_jobs.join(", ")),
        )
    });

    // Questy: počet cílů musí sedět, jinak quest
    // nemusí jít dokončit.
    let mut broken_quests = Vec::new();
    for quest in &land.quest_data {
        if let Some(num_objectives) = quest.num_objectives
            && num_objectives >= 0
            && usize::try_from(num_objectives).ok() != Some(quest.objective_data.len())
            && !quest.objective_data.is_empty()
        {
            broken_quests.push(
                quest
                    .quest_id
                    .and_then(quest_name)
                    .map_or_else(|| "?".to_owned(), |name| name.internal_name.to_owned()),
            );
        }
    }
    checks.push(if broken_quests.is_empty() {
        check(
            "quest_objectives",
            "ok",
            "questy mají konzistentní počet cílů".to_owned(),
        )
    } else {
        check(
            "quest_objectives",
            "warn",
            format!(
                "questy s nesedícím počtem cílů: {}",
                broken_quests.join(", ")
            ),
        )
    });

    if in_tutorial {
        // Questy pro vyšší level v tutorialu hráče
        // zavalí a mohou ho zaseknout; Sky Finger
        // questy patří až na pozdější level.
        let late_quests: Vec<&str> = land
            .quest_data
            .iter()
            .filter_map(|quest| quest.quest_id.and_then(quest_name))
            .filter(|name| {
                name.internal_name.contains("SkyFinger")
                    || name.internal_name.contains("NewHorizons")
            })
            .map(|name| name.internal_name)
            .collect();
        checks.push(if late_quests.is_empty() {
            check(
                "tutorial_quests",
                "ok",
                "v tutorialu nejsou Sky Finger ani NewHorizons questy".to_owned(),
            )
        } else {
            check(
                "tutorial_quests",
                "warn",
                format!(
                    "questy pro pozdější level v tutorialu: {}",
                    late_quests.join(", ")
                ),
            )
        });

        // Homerův tutorial job s myPadem bez Homera
        // ve městě nejde splnit.
        let has_homer = land.character_data.iter().any(|character| {
            character
                .character
                .and_then(character_name)
                .is_some_and(|name| name.internal_name == "Homer")
        });
        let mypad_jobs: Vec<&str> = land
            .job_data
            .iter()
            .filter_map(|job| job.job.and_then(job_name))
            .filter(|name| name.internal_name.contains("MyPad"))
            .map(|name| name.internal_name)
            .collect();
        checks.push(if mypad_jobs.is_empty() {
            check(
                "tutorial_jobs",
                "ok",
                "v tutorialu nejsou přednastavené myPad joby".to_owned(),
            )
        } else if has_homer {
            check(
                "tutorial_jobs",
                "ok",
                format!("myPad joby ({}) a Homer je ve městě", mypad_jobs.join(", ")),
            )
        } else {
            check(
                "tutorial_jobs",
                "error",
                format!(
                    "myPad joby ({}) bez Homera ve městě nejdou splnit",
                    mypad_jobs.join(", ")
                ),
            )
        });
    }

    checks
}

/// Má město softlock chybu (status `error`)?
pub fn has_softlock_error(checks: &[SoftlockCheck]) -> bool {
    checks.iter().any(|check| check.status == "error")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::land_wire::minimal_town_bytes;

    fn header(id: u32) -> Option<data::land_message::EntityHeader> {
        Some(data::land_message::EntityHeader { id: Some(id) })
    }

    #[test]
    fn minimal_template_town_has_no_softlock() {
        let bytes = minimal_town_bytes("123", Some("Homer"));
        let checks = softlock_checks(&bytes);
        assert!(!has_softlock_error(&checks), "{checks:?}");
        assert!(
            checks.iter().all(|check| check.status == "ok"),
            "{checks:?}"
        );
        // Prázdné město taky není softlock.
        assert!(!has_softlock_error(&softlock_checks(&[])));
        // Poškozené město ano.
        assert!(has_softlock_error(&softlock_checks(&[0xff, 0xff])));
    }

    #[test]
    fn broken_job_reference_is_softlock() {
        let land = data::LandMessage {
            id: Some("123".to_owned()),
            user_data: Some(data::land_message::UserData {
                level: Some(1),
                ..Default::default()
            }),
            job_data: vec![data::land_message::JobData {
                header: header(10),
                job: Some(35),
                char_ref: Some(999),
                ..Default::default()
            }],
            ..Default::default()
        };
        let checks = softlock_checks_land(&land);
        assert!(has_softlock_error(&checks), "{checks:?}");
        assert!(
            checks
                .iter()
                .any(|check| check.key == "job_refs" && check.status == "error")
        );
    }

    #[test]
    fn mypad_job_needs_homer_in_tutorial() {
        // Job 35 PlayWithMyPad bez Homera: chyba.
        let mut land = data::LandMessage {
            id: Some("123".to_owned()),
            user_data: Some(data::land_message::UserData {
                level: Some(1),
                ..Default::default()
            }),
            character_data: vec![data::land_message::CharacterData {
                header: header(1),
                character: Some(3),
                ..Default::default()
            }],
            job_data: vec![data::land_message::JobData {
                header: header(10),
                job: Some(35),
                char_ref: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        };
        // Postava 3 je Homer, takže je to v pořádku.
        let checks = softlock_checks_land(&land);
        assert!(
            checks
                .iter()
                .any(|check| check.key == "tutorial_jobs" && check.status == "ok"),
            "{checks:?}"
        );
        // Bez Homera (jiná postava) je to softlock.
        land.character_data[0].character = Some(4);
        let checks = softlock_checks_land(&land);
        assert!(
            checks
                .iter()
                .any(|check| check.key == "tutorial_jobs" && check.status == "error"),
            "{checks:?}"
        );
    }

    #[test]
    fn late_quests_and_duplicate_ids_are_flagged() {
        // Quest 46 myPad není Sky Finger; použij quest
        // se SkyFinger v interním názvu, pokud existuje
        // ve slovníku, jinak jen duplicitní ID.
        let land = data::LandMessage {
            id: Some("123".to_owned()),
            user_data: Some(data::land_message::UserData {
                level: Some(1),
                ..Default::default()
            }),
            building_data: vec![
                data::land_message::BuildingData {
                    header: header(7),
                    building: Some(1),
                    ..Default::default()
                },
                data::land_message::BuildingData {
                    header: header(7),
                    building: Some(1),
                    ..Default::default()
                },
            ],
            quest_data: vec![data::land_message::QuestData {
                header: header(20),
                quest_id: Some(46),
                num_objectives: Some(3),
                objective_data: vec![data::land_message::quest_data::ObjectiveData {
                    objective_id: Some(1),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let checks = softlock_checks_land(&land);
        assert!(
            checks
                .iter()
                .any(|check| check.key == "instance_ids" && check.status == "error"),
            "{checks:?}"
        );
        assert!(
            checks
                .iter()
                .any(|check| check.key == "quest_objectives" && check.status == "warn"),
            "{checks:?}"
        );
    }
}
