//! Terminálová kontrola DLC: `project-eden-server dlc check`.
//!
//! Porovná složku `dlc_directory` z konfigurace proti
//! manifestu `DLCIndex-Main.xml`. Jen čte, nic neupravuje.

use std::io::Write;
use std::path::PathBuf;

use crate::config::Config;
use crate::dlc_check::check_dlc_directory;

const HELP: &str = "\
Kontrola úplnosti DLC Project Eden

Použití:
  project-eden-server dlc check [--config <config.toml>]
  project-eden-server <config.toml> dlc check

Příkazy:
  check   Porovná dlc/ proti manifestu DLCIndex-Main.xml (jen čtení)
  help    Tato nápověda

Bez --config se použije config.toml v aktuálním adresáři.
Exit kód 0 = DLC v pořádku, 2 = chyba použití,
1 = manifest chybí nebo jsou nálezy.
";

/// Detekce CLI režimu z argumentů serveru.
pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let (config_path, rest) = split_dlc_args(args)?;
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    Some(run(&rest, config_path, &mut out, &mut err))
}

fn split_dlc_args(args: &[String]) -> Option<(PathBuf, Vec<String>)> {
    let (mut config_path, rest): (PathBuf, &[String]) = match args {
        [first, rest @ ..] if first == "dlc" => (PathBuf::from("config.toml"), rest),
        [config, second, rest @ ..] if second == "dlc" => (PathBuf::from(config), rest),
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
    match args {
        [] => {
            let _ = write!(out, "{HELP}");
            0
        }
        [arg] if arg == "help" || arg == "--help" || arg == "-h" => {
            let _ = write!(out, "{HELP}");
            0
        }
        [arg] if arg == "check" => {
            let config = match Config::load_or_create(&config_path) {
                Ok(config) => config,
                Err(config_err) => {
                    let _ = writeln!(err, "Konfiguraci nelze načíst: {config_err}");
                    return 1;
                }
            };
            let report = check_dlc_directory(&config.dlc_directory);
            let _ = writeln!(out, "DLC složka: {}", report.directory);
            if !report.manifest_present {
                let _ = writeln!(
                    out,
                    "Manifest DLCIndex-Main.xml ve složce chybí – úplnost nelze ověřit."
                );
                let _ = writeln!(out, "Souborů ve složce: {}", report.scanned_files);
                return 1;
            }
            let _ = writeln!(
                out,
                "Balíčků v manifestu: {}, v pořádku: {}, souborů ve složce: {}",
                report.manifest_packages, report.ok_files, report.scanned_files
            );
            let mut section = |title: &str, items: &[String]| {
                if !items.is_empty() {
                    let _ = writeln!(out, "{title} ({}):", items.len());
                    for item in items {
                        let _ = writeln!(out, "  {item}");
                    }
                }
            };
            section("Chybějící soubory", &report.missing);
            section("Rozdílná velikost", &report.size_mismatch);
            section("CRC neshody", &report.crc_mismatch);
            section(
                "Neplatné záznamy manifestu",
                &report.invalid_manifest_entries,
            );
            if report.extra_files_total > 0 {
                let _ = writeln!(
                    out,
                    "Soubory navíc ({}): {}",
                    report.extra_files_total,
                    report.extra_files.join(", ")
                );
            }
            let _ = writeln!(
                out,
                "{}",
                if report.ok {
                    "DLC je úplné."
                } else {
                    "DLC není úplné, viz nálezy výše."
                }
            );
            i32::from(!report.ok)
        }
        _ => {
            let _ = write!(err, "{HELP}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_args_variants() {
        let args: Vec<String> = ["dlc", "check"].iter().map(|s| s.to_string()).collect();
        let (config, rest) = split_dlc_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("config.toml"));
        assert_eq!(rest, vec!["check"]);
        let args: Vec<String> = ["x.toml", "dlc", "check", "--config=y.toml"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (config, rest) = split_dlc_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("y.toml"));
        assert_eq!(rest, vec!["check"]);
        assert!(split_dlc_args(&["town".to_owned()]).is_none());
    }
}
