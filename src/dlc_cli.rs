//! Terminálové příkazy DLC: `dlc check` a `dlc build`.
//!
//! `check` porovná složku `dlc_directory` z konfigurace proti
//! manifestu `DLCIndex-Main.xml`, jen čte. `build` sestaví
//! nové DLC z úplného DLC a opravených gamescriptů/textpoolů
//! do nového adresáře (viz [`crate::dlc_pipeline`]); vstupy
//! jen čte a výstup nesmí žádný vstup přepsat.

use std::io::Write;
use std::path::PathBuf;

use crate::config::Config;
use crate::dlc_check::check_dlc_directory;
use crate::dlc_pipeline::{DlcBuildOptions, build_dlc};

const HELP: &str = "\
DLC nástroje Project Eden

Použití:
  project-eden-server dlc check [--config <config.toml>]
  project-eden-server <config.toml> dlc check
  project-eden-server dlc build --base <dlc> --output <nový-adresář>
      [--gamescripts <adresář>] [--textpools <adresář>]
      [--textpool-lang <lang>]

Příkazy:
  check   Porovná dlc/ proti manifestu DLCIndex-Main.xml a
          zvaliduje balíčky (BGrm index, vnořený ZIP, shoda
          názvů, duplicity, velikosti, jazyk, verze indexů,
          počáteční balíčky). Jen čtení a hlášení, nic se
          neopravuje.
  build   Sestaví nové DLC: zkopíruje úplné DLC z --base, přes něj
          opravené gamescripty (do Main/gamescripts) a textpooly
          (do Main/textpools-<lang>, výchozí en), přegeneruje
          manifest DLCIndex-Main.xml/.zip a ověří úplnost.
          Vstupy jen čte; výstup musí být nový/prázdný adresář
          mimo vstupy. Soubory *.zip v kořeni overlay adresáře
          se kopírují jako opravené balíčky do kořene výstupu.
  help    Tato nápověda

Bez --config se použije config.toml v aktuálním adresáři.
Exit kód 0 = DLC v pořádku, 2 = chyba použití,
1 = manifest chybí, jsou nálezy nebo sestavení selhalo.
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
                print_validation(out, &report.validation);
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
            print_validation(out, &report.validation);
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
        [arg, rest @ ..] if arg == "build" => cmd_build(rest, out, err),
        _ => {
            let _ = write!(err, "{HELP}");
            2
        }
    }
}

/// Výpis validátoru balíčků (jen hlášení).
fn print_validation(out: &mut dyn Write, validation: &crate::dlc_tools::PackageValidationReport) {
    let _ = writeln!(
        out,
        "Validátor balíčků: {} indexů, {} balíčků, {} chyb, {} varování",
        validation.indexes_checked,
        validation.packages_checked,
        validation.errors.len(),
        validation.warnings.len()
    );
    for error in &validation.errors {
        let _ = writeln!(out, "  CHYBA {error}");
    }
    for warning in &validation.warnings {
        let _ = writeln!(out, "  varování {warning}");
    }
    for info in &validation.infos {
        let _ = writeln!(out, "  info {info}");
    }
}

fn parse_build_args(args: &[String]) -> Result<DlcBuildOptions, String> {
    let mut base: Option<PathBuf> = None;
    let mut gamescripts: Option<PathBuf> = None;
    let mut textpools: Option<PathBuf> = None;
    let mut textpool_lang = "en".to_owned();
    let mut output: Option<PathBuf> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        let value = |iter: &mut std::slice::Iter<'_, String>| -> Result<String, String> {
            match &inline {
                Some(value) => Ok(value.clone()),
                None => iter
                    .next()
                    .cloned()
                    .ok_or_else(|| format!("volba {name} potřebuje hodnotu")),
            }
        };
        match name {
            "--base" => base = Some(PathBuf::from(value(&mut iter)?)),
            "--gamescripts" => gamescripts = Some(PathBuf::from(value(&mut iter)?)),
            "--textpools" => textpools = Some(PathBuf::from(value(&mut iter)?)),
            "--textpool-lang" => textpool_lang = value(&mut iter)?,
            "--output" => output = Some(PathBuf::from(value(&mut iter)?)),
            _ => return Err(format!("neznámá volba {arg}")),
        }
    }
    Ok(DlcBuildOptions {
        base: base.ok_or("chybí --base <úplné-dlc>")?,
        gamescripts,
        textpools,
        textpool_lang,
        output: output.ok_or("chybí --output <nový-adresář>")?,
    })
}

fn cmd_build(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let options = match parse_build_args(args) {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(err, "Chyba použití: {message}\n");
            let _ = write!(err, "{HELP}");
            return 2;
        }
    };
    match build_dlc(&options) {
        Ok(report) => {
            let _ = writeln!(out, "Výstup: {}", report.output.display());
            let _ = writeln!(
                out,
                "Zkopírováno z base DLC: {} souborů ({} B), z overlay: {} souborů",
                report.copied_files, report.copied_bytes, report.overlay_files
            );
            let _ = writeln!(
                out,
                "Manifest DLCIndex-Main.xml/.zip přegenerován: {} balíčků",
                report.manifest_packages
            );
            let check = &report.check;
            let mut section = |title: &str, items: &[String]| {
                if !items.is_empty() {
                    let _ = writeln!(out, "{title} ({}):", items.len());
                    for item in items {
                        let _ = writeln!(out, "  {item}");
                    }
                }
            };
            section("Chybějící soubory", &check.missing);
            section("Rozdílná velikost", &check.size_mismatch);
            section("CRC neshody", &check.crc_mismatch);
            section(
                "Neplatné záznamy manifestu",
                &check.invalid_manifest_entries,
            );
            if check.extra_files_total > 0 {
                let _ = writeln!(
                    out,
                    "Soubory navíc mimo manifest ({}): loose overlay data a další soubory",
                    check.extra_files_total
                );
            }
            print_validation(out, &check.validation);
            let _ = writeln!(
                out,
                "{}",
                if check.ok {
                    "Ověření úplnosti: DLC je úplné."
                } else {
                    "Ověření úplnosti: DLC není úplné, viz nálezy výše."
                }
            );
            i32::from(!check.ok)
        }
        Err(message) => {
            let _ = writeln!(err, "Sestavení DLC selhalo: {message}");
            1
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

    #[test]
    fn parse_build_args_variants() {
        let args: Vec<String> = [
            "--base",
            "dlc-full",
            "--gamescripts=fixed-gs",
            "--textpools",
            "fixed-tp",
            "--textpool-lang",
            "cs",
            "--output",
            "dlc-out",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let options = parse_build_args(&args).unwrap();
        assert_eq!(options.base, PathBuf::from("dlc-full"));
        assert_eq!(options.gamescripts, Some(PathBuf::from("fixed-gs")));
        assert_eq!(options.textpools, Some(PathBuf::from("fixed-tp")));
        assert_eq!(options.textpool_lang, "cs");
        assert_eq!(options.output, PathBuf::from("dlc-out"));
        // Chybějící povinné volby a neznámá volba jsou chyba použití.
        assert!(parse_build_args(&["--output".to_owned(), "x".to_owned()]).is_err());
        assert!(parse_build_args(&["--base".to_owned(), "x".to_owned()]).is_err());
        assert!(parse_build_args(&["--nope".to_owned()]).is_err());
        assert!(parse_build_args(&["--base".to_owned()]).is_err());
    }
}
