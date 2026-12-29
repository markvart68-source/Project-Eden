//! Terminálový analyzátor města: `project-eden-server town …`.
//!
//! `town analyze <cesta>` analyzuje soubor města,
//! `town analyze --player <mayhemId>` město hráče podle
//! konfigurace (`data_directory`). Jen čte, nic neupravuje.

use std::io::Write;
use std::path::PathBuf;

use crate::config::Config;
use crate::town_analysis::{TownAnalysis, TownStatus, analyze_town};

const HELP: &str = "\
Analyzátor města Project Eden

Použití:
  project-eden-server town analyze <cesta-k-městu.land>
  project-eden-server town analyze --player <mayhemId> [--config <config.toml>]
  project-eden-server <config.toml> town analyze --player <mayhemId>

Příkazy:
  analyze   Statistiky města a zdravotní kontroly (jen čtení)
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
    if command != "analyze" {
        let _ = writeln!(err, "Neznámý příkaz: {command}\n\n{HELP}");
        return 2;
    }
    let rest = &args[1..];
    let path = if let Some(pos) = rest.iter().position(|arg| arg == "--player") {
        let Some(mayhem_id) = rest.get(pos + 1) else {
            let _ = writeln!(err, "Použití: town analyze --player <mayhemId>");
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
        config
            .data_directory
            .join(mayhem_id)
            .join(format!("{mayhem_id}.land"))
    } else if let Some(path) = rest.first() {
        PathBuf::from(path)
    } else {
        let _ = writeln!(err, "Použití: town analyze <cesta> | --player <mayhemId>");
        return 2;
    };

    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = writeln!(err, "Město {} nelze přečíst: {e}", path.display());
            return 1;
        }
    };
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
        _ => "Kontrola",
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
