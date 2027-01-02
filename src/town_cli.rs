//! Terminálový analyzátor města: `project-eden-server town …`.
//!
//! `town analyze <cesta>` analyzuje soubor města,
//! `town analyze --player <mayhemId>` město hráče podle
//! konfigurace (`data_directory`). Jen čte, nic neupravuje.

use std::io::Write;
use std::path::PathBuf;

use crate::config::Config;
use crate::town_analysis::{TownAnalysis, TownEntityRef, TownNamedCount, TownStatus, analyze_town};

const HELP: &str = "\
Analyzátor města Project Eden

Použití:
  project-eden-server town analyze <cesta-k-městu.land|.pb>
  project-eden-server town analyze --player <mayhemId> [--config <config.toml>]
  project-eden-server town softlock <cesta-k-městu.land|.pb>
  project-eden-server town softlock --player <mayhemId> [--config <config.toml>]
  project-eden-server <config.toml> town analyze --player <mayhemId>

Příkazy:
  analyze   Statistiky města a zdravotní kontroly (jen čtení)
  softlock  Softlock kontroly tutorialu a počátečních questů (jen čtení)
  help      Tato nápověda

Bez --config se použije config.toml v aktuálním adresáři.
Exit kód 0 = město v pořádku, 2 = chyba použití,
1 = soubor nelze přečíst / město je poškozené.
";

/// Detekce CLI režimu z argumentů serveru.
pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let (config_path, rest) = split_town_args(args)?;
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    Some(run(&rest, config_path, &mut out, &mut err))
}

fn split_town_args(args: &[String]) -> Option<(PathBuf, Vec<String>)> {
    let (mut config_path, rest): (PathBuf, &[String]) = match args {
        [first, rest @ ..] if first == "town" => (PathBuf::from("config.toml"), rest),
        [config, second, rest @ ..] if second == "town" => (PathBuf::from(config), rest),
        _ => return None,
    };
    let mut cleaned = Vec::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            if let Some(path) = iter.next() {
                config_path = PathBuf::from(path);
            }
        } else if let Some(path) = arg.strip_prefix("--config=") {
            config_path = PathBuf::from(path);
        } else {
            cleaned.push(arg.clone());
        }
    }
    Some((config_path, cleaned))
}

fn run(args: &[String], config_path: PathBuf, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        let _ = write!(out, "{HELP}");
        return 0;
    };
    if matches!(command, "help" | "--help" | "-h") {
        let _ = write!(out, "{HELP}");
        return 0;
    }
    if !matches!(command, "analyze" | "softlock") {
        let _ = writeln!(err, "Neznámý příkaz: {command}\n\n{HELP}");
        return 2;
    }
    let rest = &args[1..];
    let path = if let Some(pos) = rest.iter().position(|arg| arg == "--player") {
        let Some(mayhem_id) = rest.get(pos + 1) else {
            let _ = writeln!(err, "Použití: town {command} --player <mayhemId>");
            return 2;
        };
        // MayhemId jde do cesty – povol jen bezpečné znaky.
        if mayhem_id.is_empty()
            || !mayhem_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            let _ = writeln!(err, "Neplatné mayhemId: {mayhem_id}");
            return 2;
        }
        let config = match Config::load_or_create(&config_path) {
            Ok(config) => config,
            Err(e) => {
                let _ = writeln!(err, "Konfigurace {}: {e}", config_path.display());
                return 1;
            }
        };
        crate::mayhem_id::player_file(&config.data_directory, mayhem_id, "land").unwrap_or_else(
            || {
                config
                    .data_directory
                    .join(mayhem_id)
                    .join(format!("{mayhem_id}.land"))
            },
        )
    } else if let Some(path) = rest.first() {
        PathBuf::from(path)
    } else {
        let _ = writeln!(err, "Použití: town {command} <cesta> | --player <mayhemId>");
        return 2;
    };

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = writeln!(err, "Město {} nelze přečíst: {e}", path.display());
            return 1;
        }
    };
    if command == "softlock" {
        let checks = crate::tutorial_softlock::softlock_checks(&bytes);
        for check in &checks {
            let mark = match check.status {
                "ok" => "✓",
                "warn" => "!",
                _ => "✗",
            };
            let _ = writeln!(out, "{mark} {}: {}", check.key, check.detail);
        }
        return if crate::tutorial_softlock::has_softlock_error(&checks) {
            1
        } else {
            0
        };
    }
    let analysis = analyze_town(&bytes);
    print_analysis(&analysis, out);
    match analysis.status {
        TownStatus::Ok if analysis.error_count() == 0 => 0,
        _ => 1,
    }
}

/// Český popis kontroly podle strojového kódu.
pub fn check_text_cs(code: &str) -> &'static str {
    match code {
        "decode_ok" => "Město jde dekódovat jako LandMessage",
        "decode_failed" => "Město nejde dekódovat (poškozený soubor)",
        "empty_town" => "Město je prázdné (nový hráč bez uloženého města)",
        "town_too_large" => "Město je větší než limit pro ukládání",
        "inner_counts_ok" => "Počty v hlavičce města sedí se skutečností",
        "inner_counts_mismatch" => "Počty v hlavičce města nesedí",
        "instance_ids_unique" => "Instance ID jsou unikátní",
        "instance_ids_duplicate" => "Duplicitní instance ID",
        "job_refs_ok" => "Reference jobů na postavy a budovy existují",
        "job_refs_missing" => "Joby odkazují na chybějící postavy/budovy",
        "next_instance_id_ok" => "nextInstanceID je nad použitými ID",
        "next_instance_id_low" => "nextInstanceID není nad použitými ID",
        "land_blocks_ok" => "Rozměry landBlocks sedí",
        "land_blocks_mismatch" => "Rozměry landBlocks nesedí",
        "terrain_ok" => "Velikosti terénních map sedí",
        "terrain_mismatch" => "Velikosti terénních map nesedí",
        "unknown_ids_ok" => "Všechna ID jsou známá v DLC datech",
        "unknown_ids" => "Neznámá ID mimo DLC data",
        "deprecated_ids_ok" => "Žádná deprecated ID",
        "deprecated_ids" => "Deprecated ID ve městě",
        "currency_over_maximum" => "Částka měny nad stropem z DLC dat",
        _ => "Kontrola",
    }
}

fn named_label(name: Option<&str>, id: u32) -> String {
    match name {
        Some(name) => format!("{name} ({id})"),
        None => format!("Typ {id}"),
    }
}

fn entity_label(entity: &TownEntityRef) -> String {
    match (entity.name, entity.type_id) {
        (Some(name), Some(id)) => format!("{name} ({id})"),
        (_, Some(id)) => format!("Typ {id}"),
        _ => format!("instance {}", entity.instance_id),
    }
}

fn print_named_counts(
    out: &mut dyn Write,
    title: &str,
    rows: &[TownNamedCount],
    other_types: usize,
    other_count: usize,
) {
    if rows.is_empty() {
        return;
    }
    let _ = writeln!(out, "{title}:");
    for row in rows {
        let _ = writeln!(out, "  {}: {}×", named_label(row.name, row.id), row.count);
    }
    if other_types > 0 {
        let _ = writeln!(out, "  … a dalších {other_types} typů ({other_count}×)");
    }
}

fn print_analysis(analysis: &TownAnalysis, out: &mut dyn Write) {
    let status = match analysis.status {
        TownStatus::Ok => "v pořádku",
        TownStatus::Empty => "prázdné",
        TownStatus::Corrupt => "poškozené",
    };
    let _ = writeln!(out, "Stav města: {status}");
    let _ = writeln!(
        out,
        "Velikost: {} B (gzip {} B)",
        analysis.size_bytes, analysis.gzip_bytes
    );
    if let Some(level) = analysis.level {
        let _ = writeln!(
            out,
            "Úroveň: {level}, zkušenosti: {}, peníze: {}",
            analysis.experience.unwrap_or(0),
            analysis.money.unwrap_or(0)
        );
    }
    let _ = writeln!(
        out,
        "Budovy: {} ({} typů), postavy: {}, joby: {}, questy: {}",
        analysis.buildings,
        analysis.building_types,
        analysis.characters,
        analysis.jobs,
        analysis.quests
    );
    let _ = writeln!(
        out,
        "Inventář: {}, notifikace: {}, memorabilia: {}, premium unlocky: {}, \
         character unlocky: {}, consumables: {}",
        analysis.inventory_items,
        analysis.notifications,
        analysis.memorabilia_items,
        analysis.premium_unlocks,
        analysis.character_unlocks,
        analysis.consumables
    );
    let _ = writeln!(
        out,
        "Přátelé v souboru: {}, game objekty: {}, speciální eventy: {}",
        analysis.friend_list_entries, analysis.game_objects, analysis.special_events
    );
    if let (Some(w), Some(h)) = (analysis.land_block_width, analysis.land_block_height) {
        let _ = writeln!(
            out,
            "Mapa: {w}×{h} bloků, odemčeno {}",
            analysis.land_blocks_unlocked.unwrap_or(0)
        );
    }
    let _ = writeln!(
        out,
        "Pojmenované typy: budovy {}/{}, postavy {}/{}, joby {}/{}, questy {}/{}",
        analysis.named_building_types,
        analysis.building_types,
        analysis.named_character_types,
        analysis.character_types,
        analysis.named_job_types,
        analysis.job_types,
        analysis.named_quest_types,
        analysis.quest_types
    );
    print_named_counts(
        out,
        "Nejčastější budovy",
        &analysis.top_buildings,
        analysis.other_building_types,
        analysis.other_buildings,
    );
    print_named_counts(
        out,
        "Postavy",
        &analysis.top_characters,
        analysis.other_character_types,
        analysis.other_characters,
    );
    if !analysis.active_jobs.is_empty() {
        let _ = writeln!(out, "Aktivní joby:");
        for job in &analysis.active_jobs {
            let label = match (job.name, job.job_id) {
                (Some(name), Some(id)) => format!("{name} ({id})"),
                (_, Some(id)) => format!("ID {id}"),
                _ => "ID ?".to_owned(),
            };
            let mut line = format!("  {label}");
            if let Some(character) = &job.character {
                line.push_str(&format!(" – {}", entity_label(character)));
            }
            if let Some(building) = &job.building {
                line.push_str(&format!(" @ {}", entity_label(building)));
            }
            if let Some(state) = job.state {
                line.push_str(&format!(" (stav {state})"));
            }
            let _ = writeln!(out, "{line}");
        }
        if analysis.other_jobs > 0 {
            let _ = writeln!(out, "  … a dalších {} jobů", analysis.other_jobs);
        }
    }
    if !analysis.named_quests.is_empty() {
        let _ = writeln!(out, "Questy:");
        for quest in &analysis.named_quests {
            let label = match (quest.name, quest.quest_id) {
                (Some(name), Some(id)) => format!("{name} ({id})"),
                (_, Some(id)) => format!("ID {id}"),
                _ => "ID ?".to_owned(),
            };
            let _ = writeln!(out, "  {label}: stav {}", quest.state.unwrap_or_default());
        }
        if analysis.other_quests > 0 {
            let _ = writeln!(out, "  … a dalších {} questů", analysis.other_quests);
        }
    }
    if !analysis.spendables.is_empty() {
        let _ = writeln!(out, "Speciální měny:");
        for spendable in &analysis.spendables {
            let label = match spendable.name {
                Some(name) => format!("{name} ({})", spendable.spendable_type),
                None => format!("Typ {}", spendable.spendable_type),
            };
            let _ = writeln!(out, "  {label}: {}", spendable.amount);
        }
    }
    if !analysis.parts.is_empty() {
        let _ = writeln!(out, "Největší části města:");
        for part in analysis.parts.iter().take(12) {
            let _ = writeln!(
                out,
                "  {:<28} {:>8} B  {:>5.1} %  ({}×)",
                part.name, part.bytes, part.percent, part.count
            );
        }
    }
    let _ = writeln!(out, "Kontroly:");
    for check in &analysis.checks {
        let mark = match check.level {
            "ok" => "OK  ",
            "warn" => "WARN",
            _ => "CHYBA",
        };
        if check.detail.is_empty() {
            let _ = writeln!(out, "  [{mark}] {}", check_text_cs(check.code));
        } else {
            let _ = writeln!(
                out,
                "  [{mark}] {} ({})",
                check_text_cs(check.code),
                check.detail
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn split_args_variants() {
        let args: Vec<String> = ["town", "analyze", "mesto.land"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let (config, rest) = split_town_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("config.toml"));
        assert_eq!(rest, vec!["analyze", "mesto.land"]);

        let args: Vec<String> = ["muj.toml", "town", "analyze", "--player", "111"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let (config, rest) = split_town_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("muj.toml"));
        assert_eq!(rest, vec!["analyze", "--player", "111"]);

        let args: Vec<String> = ["town", "analyze", "--player", "111", "--config=x.toml"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let (config, _) = split_town_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("x.toml"));

        assert!(split_town_args(&["config.toml".to_owned()]).is_none());
    }

    #[test]
    fn analyze_file_and_errors() {
        let dir = std::env::temp_dir().join(format!("gsr-town-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let land = crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(3),
                ..Default::default()
            }),
            building_data: vec![crate::proto::data::land_message::BuildingData {
                header: Some(crate::proto::data::land_message::EntityHeader { id: Some(10) }),
                building: Some(1002),
                ..Default::default()
            }],
            character_data: vec![crate::proto::data::land_message::CharacterData {
                header: Some(crate::proto::data::land_message::EntityHeader { id: Some(20) }),
                character: Some(3),
                ..Default::default()
            }],
            job_data: vec![crate::proto::data::land_message::JobData {
                header: Some(crate::proto::data::land_message::EntityHeader { id: Some(30) }),
                job: Some(1006),
                char_ref: Some(20),
                building_ref: Some(10),
                state: Some(1),
                ..Default::default()
            }],
            quest_data: vec![crate::proto::data::land_message::QuestData {
                header: Some(crate::proto::data::land_message::EntityHeader { id: Some(40) }),
                quest_id: Some(48014),
                quest_state: Some(5),
                ..Default::default()
            }],
            spendables_data: Some(crate::proto::data::land_message::SpendablesData {
                header: None,
                spendable: vec![crate::proto::data::SpendableElement {
                    r#type: Some(105_000),
                    amount: Some(42),
                    ..Default::default()
                }],
            }),
            ..Default::default()
        };
        let path = dir.join("111.land");
        std::fs::write(&path, land.encode_to_vec()).unwrap();

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &["analyze".to_owned(), path.display().to_string()],
            PathBuf::from("config.toml"),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Úroveň: 3"), "{text}");
        assert!(text.contains("Real Estate Value (105000): 42"), "{text}");
        assert!(text.contains("Chain Fence (1002): 1×"), "{text}");
        assert!(text.contains("Homer (3): 1×"), "{text}");
        assert!(
            text.contains("Income Tax (1006) – Homer (3) @ Chain Fence (1002)"),
            "{text}"
        );
        assert!(text.contains("Mutate Listener (48014): stav 5"), "{text}");

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(
            &[
                "analyze".to_owned(),
                dir.join("chybi.land").display().to_string(),
            ],
            PathBuf::from("config.toml"),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 1);

        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(
            run(
                &["nesmysl".to_owned()],
                PathBuf::from("config.toml"),
                &mut out,
                &mut err
            ),
            2
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
