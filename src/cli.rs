//! Sjednocené CLI serveru: `project-eden-server <příkaz> …`.
//!
//! Registr příkazů a nápověda jsou v [`crate::commands`]
//! (stejný zdroj jako dashboard a shell completions).
//! Příkazy respektují `--config <cesta>` i tvar
//! `project-eden-server <config.toml> <příkaz> …` a fungují
//! i bez běžícího serveru. Destruktivní příkazy vyžadují
//! `--yes` a předem vytvoří zálohu. Exit kódy: 0 úspěch,
//! 2 chyba použití/odmítnuto, 1 chyba provedení.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::backup::BackupManager;
use crate::commands;
use crate::config::Config;
use crate::db::Database;

const TOP_LEVEL: &[&str] = &[
    "status",
    "doctor",
    "config",
    "backup",
    "user",
    "town",
    "import",
    "dlc",
    "update",
    "logs",
    "crash",
    "event",
    "db",
    "mods",
    "rgb",
    "help",
    "completions",
];

struct Parsed {
    config_path: PathBuf,
    english: bool,
    args: Vec<String>,
}

fn is_config_like(value: &str) -> bool {
    value.ends_with(".toml") || Path::new(value).is_file()
}

/// Detekce CLI režimu. `None` = normální start serveru
/// (bez argumentů, nebo jen cesta ke configu).
pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let first = args.first()?.as_str();
    if first == "--simulate-crash" {
        return None;
    }
    let is_command = TOP_LEVEL.contains(&first)
        || matches!(first, "--help" | "-h" | "--version" | "-V")
        || (args.len() > 1 && is_config_like(first) && TOP_LEVEL.contains(&args[1].as_str()));
    if !is_command {
        if first.starts_with('-') || !is_config_like(first) {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "Neznámý příkaz: {first}\n");
            let _ = write!(err, "{}", commands::render_help(&[], false));
            return Some(2);
        }
        return None;
    }
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    Some(run(args, &mut out, &mut err))
}

fn parse_args(args: &[String]) -> Parsed {
    let mut config_path = PathBuf::from("config.toml");
    let mut rest: &[String] = args;
    if args.len() > 1 && is_config_like(&args[0]) && TOP_LEVEL.contains(&args[1].as_str()) {
        config_path = PathBuf::from(&args[0]);
        rest = &args[1..];
    }
    let mut english = std::env::var("GSR_LANG")
        .map(|v| v.eq_ignore_ascii_case("en"))
        .unwrap_or(false);
    let mut cleaned = Vec::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            if let Some(path) = iter.next() {
                config_path = PathBuf::from(path);
            }
        } else if let Some(path) = arg.strip_prefix("--config=") {
            config_path = PathBuf::from(path);
        } else if arg == "--lang" {
            if let Some(lang) = iter.next() {
                english = lang.eq_ignore_ascii_case("en");
            }
        } else if let Some(lang) = arg.strip_prefix("--lang=") {
            english = lang.eq_ignore_ascii_case("en");
        } else {
            cleaned.push(arg.clone());
        }
    }
    Parsed {
        config_path,
        english,
        args: cleaned,
    }
}

fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == name {
            return iter.next().map(String::as_str);
        }
        if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
            return Some(value);
        }
    }
    None
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn positional(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg.starts_with("--") {
            if !arg.contains('=')
                && matches!(
                    arg.as_str(),
                    "--limit"
                        | "--offset"
                        | "--lines"
                        | "--reason"
                        | "--player"
                        | "--input"
                        | "--output"
                        | "--name"
                        | "--lobby-time"
                        | "--from"
                        | "--to"
                        | "--source"
                        | "--format"
                        | "--kind"
                        | "--mods-dir"
                        | "--txt"
                )
            {
                skip_next = true;
            }
            continue;
        }
        out.push(arg.as_str());
    }
    out
}

fn fail(err: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(err, "Chyba: {message}");
    1
}

fn usage(err: &mut dyn Write, path: &[&str], english: bool) -> i32 {
    let _ = write!(err, "{}", commands::render_help(path, english));
    2
}

fn load_config(parsed: &Parsed, err: &mut dyn Write) -> Result<Config, i32> {
    Config::load(&parsed.config_path).map_err(|e| {
        let _ = writeln!(err, "Konfigurace {}: {e}", parsed.config_path.display());
        1
    })
}

fn backups(config: &Config) -> BackupManager {
    BackupManager::new(
        config.data_directory.clone(),
        config.backup_directory.clone(),
        config.max_backups,
        config.backup_interval_ms,
    )
}

fn open_db(config: &Config, err: &mut dyn Write) -> Result<Database, i32> {
    let path = config.database_path();
    Database::open(&path).map_err(|e| {
        let _ = writeln!(err, "Databáze {}: {e}", path.display());
        1
    })
}

fn backup_before(
    config: &Config,
    db: &Database,
    reason: &str,
    err: &mut dyn Write,
) -> Result<String, i32> {
    db.checkpoint()
        .map_err(|e| fail(err, &format!("WAL checkpoint před zálohou selhal: {e}")))?;
    backups(config)
        .create_backup(reason)
        .map(|backup| backup.name)
        .map_err(|e| {
            fail(
                err,
                &format!("záloha před příkazem selhala, příkaz neproběhl: {e}"),
            )
        })
}

fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let parsed = parse_args(args);
    let english = parsed.english;
    let args = &parsed.args;
    let Some(command) = args.first().map(String::as_str) else {
        let _ = write!(out, "{}", commands::render_help(&[], english));
        return 0;
    };
    match command {
        "--help" | "-h" => {
            let _ = write!(out, "{}", commands::render_help(&[], english));
            0
        }
        "--version" | "-V" => {
            let _ = writeln!(out, "project-eden-server {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "help" => {
            let path: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            if path.is_empty()
                || commands::find(&path).is_some()
                || !commands::children(&path).is_empty()
            {
                let _ = write!(out, "{}", commands::render_help(&path, english));
                0
            } else {
                let _ = writeln!(err, "Neznámý příkaz: {}\n", path.join(" "));
                let _ = write!(err, "{}", commands::render_help(&[], english));
                2
            }
        }
        "completions" => cmd_completions(&args[1..], out, err, english),
        // Existující příkazy mají vlastní handlery; nápovědu
        // ale dává registr, aby byla konzistentní.
        "db" | "town" | "dlc"
            if args
                .get(1)
                .is_some_and(|a| matches!(a.as_str(), "help" | "--help" | "-h"))
                || args.len() == 1 =>
        {
            let _ = write!(out, "{}", commands::render_help(&[command], english));
            0
        }
        "db" => {
            if args
                .get(2)
                .is_some_and(|a| matches!(a.as_str(), "--help" | "-h"))
            {
                let _ = write!(
                    out,
                    "{}",
                    commands::render_help(&["db", args[1].as_str()], english)
                );
                return 0;
            }
            let mut delegated = vec![parsed.config_path.to_string_lossy().into_owned()];
            delegated.extend(args.iter().cloned());
            crate::db_cli::handle_cli_args(&delegated).unwrap_or(2)
        }
        "town"
            if matches!(
                args.get(1).map(String::as_str),
                Some("analyze" | "softlock")
            ) =>
        {
            if args
                .get(2)
                .is_some_and(|a| matches!(a.as_str(), "--help" | "-h"))
            {
                let _ = write!(
                    out,
                    "{}",
                    commands::render_help(&["town", args[1].as_str()], english)
                );
                return 0;
            }
            let mut delegated = vec![parsed.config_path.to_string_lossy().into_owned()];
            delegated.extend(args.iter().cloned());
            crate::town_cli::handle_cli_args(&delegated).unwrap_or(2)
        }
        "dlc" if matches!(args.get(1).map(String::as_str), Some("check" | "build")) => {
            if args
                .get(2)
                .is_some_and(|a| matches!(a.as_str(), "--help" | "-h"))
            {
                let _ = write!(
                    out,
                    "{}",
                    commands::render_help(&["dlc", args[1].as_str()], english)
                );
                return 0;
            }
            let mut delegated = vec![parsed.config_path.to_string_lossy().into_owned()];
            delegated.extend(args.iter().cloned());
            crate::dlc_cli::handle_cli_args(&delegated).unwrap_or(2)
        }
        "import" if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) => {
            let _ = write!(out, "{}", commands::render_help(&["import"], english));
            0
        }
        _ => {
            if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
                let path: Vec<&str> = args
                    .iter()
                    .take_while(|a| !a.starts_with('-'))
                    .map(String::as_str)
                    .collect();
                let _ = write!(out, "{}", commands::render_help(&path, english));
                return 0;
            }
            run_command(&parsed, out, err)
        }
    }
}

/// `rgb check <soubor.rgb> [--txt <sidecar.txt>]`: validace
/// hlavičky, formátu a logické velikosti ze sidecaru
/// (výchozí sidecar je `<soubor>.txt` vedle `.rgb`).
fn cmd_rgb_check(args: &[String], out: &mut dyn Write, err: &mut dyn Write, english: bool) -> i32 {
    let Some(path) = positional(args).first().copied() else {
        return usage(err, &["rgb", "check"], english);
    };
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) => return fail(err, &format!("{path}: {e}")),
    };
    let sidecar_path = option(args, "--txt")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(path).with_extension("txt"));
    let sidecar = std::fs::read_to_string(&sidecar_path).ok();
    if sidecar.is_none() {
        let _ = writeln!(
            out,
            "varování: chybí sidecar {} s rozměry",
            sidecar_path.display()
        );
    }
    let report = crate::dlc_tools::validate_rgb(&bytes, sidecar.as_deref());
    let _ = writeln!(
        out,
        "{path}: {}x{} {} logická velikost {:?}",
        report.width,
        report.height,
        report.format.map_or("neznámý formát", |f| f.label()),
        report.logical
    );
    for warning in &report.warnings {
        let _ = writeln!(out, "varování: {warning}");
    }
    for error in &report.errors {
        let _ = writeln!(out, "CHYBA: {error}");
    }
    i32::from(!report.errors.is_empty())
}

/// `rgb encode <vstup.png> <výstup.rgb> [--format auto|4444|8888]
/// [--kind menu|sprite|photo|auto]`: PNG (8bit RGB/RGBA)
/// na DLC `.rgb` + sidecar `.txt` s rozměry. Formát se
/// volí podle typu grafiky (menu 4444, sprite/foto 8888).
fn cmd_rgb_encode(args: &[String], out: &mut dyn Write, err: &mut dyn Write, english: bool) -> i32 {
    let positional = positional(args);
    let (Some(input), Some(output)) = (positional.first(), positional.get(1)) else {
        return usage(err, &["rgb", "encode"], english);
    };
    let png = match std::fs::read(input) {
        Ok(bytes) => bytes,
        Err(e) => return fail(err, &format!("{input}: {e}")),
    };
    let image = match crate::title_screen_mod::decode_png(&png) {
        Ok(image) => image,
        Err(message) => return fail(err, &message),
    };
    let kind = match option(args, "--kind").unwrap_or("auto") {
        "menu" | "title" | "background" | "logo" => crate::dlc_tools::RgbKind::Menu,
        "sprite" | "icon" => crate::dlc_tools::RgbKind::Sprite,
        "photo" => crate::dlc_tools::RgbKind::Photo,
        "auto" => crate::dlc_tools::RgbKind::Auto,
        other => {
            return fail(
                err,
                &format!("neznámý --kind {other} (menu|sprite|photo|auto)"),
            );
        }
    };
    let format = match option(args, "--format").unwrap_or("auto") {
        "4444" => crate::dlc_tools::RgbFormat::Rgba4444,
        "8888" => crate::dlc_tools::RgbFormat::Rgba8888,
        "auto" => crate::dlc_tools::choose_rgb_format(&image, kind),
        other => return fail(err, &format!("neznámý --format {other} (auto|4444|8888)")),
    };
    let rgb = match crate::dlc_tools::encode_rgb(&image, format) {
        Ok(bytes) => bytes,
        Err(message) => return fail(err, &message),
    };
    if let Err(e) = std::fs::write(output, &rgb) {
        return fail(err, &format!("{output}: {e}"));
    }
    let sidecar = Path::new(output).with_extension("txt");
    if let Err(e) = std::fs::write(&sidecar, format!("{},{}", image.width, image.height)) {
        return fail(err, &format!("{}: {e}", sidecar.display()));
    }
    let _ = writeln!(
        out,
        "{output}: {}x{} {} ({} B) + sidecar {}",
        image.width,
        image.height,
        format.label(),
        rgb.len(),
        sidecar.display()
    );
    0
}

/// `rgb decode <vstup.rgb> <výstup.png>`: DLC `.rgb` na PNG.
fn cmd_rgb_decode(args: &[String], out: &mut dyn Write, err: &mut dyn Write, english: bool) -> i32 {
    let positional = positional(args);
    let (Some(input), Some(output)) = (positional.first(), positional.get(1)) else {
        return usage(err, &["rgb", "decode"], english);
    };
    let bytes = match std::fs::read(input) {
        Ok(bytes) => bytes,
        Err(e) => return fail(err, &format!("{input}: {e}")),
    };
    let image = match crate::town_viewer_dlc::decode_rgb(&bytes) {
        Ok(image) => image,
        Err(message) => return fail(err, &message),
    };
    let png = crate::town_viewer_dlc::encode_png(&image);
    if let Err(e) = std::fs::write(output, &png) {
        return fail(err, &format!("{output}: {e}"));
    }
    let _ = writeln!(
        out,
        "{output}: {}x{} PNG ({} B)",
        image.width,
        image.height,
        png.len()
    );
    0
}

fn cmd_completions(
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    match args {
        [shell] => match commands::completions(shell) {
            Some(script) => {
                let _ = write!(out, "{script}");
                0
            }
            None => usage(err, &["completions"], english),
        },
        [install, shell] if install == "install" => {
            let Some(script) = commands::completions(shell) else {
                return usage(err, &["completions", "install"], english);
            };
            match install_completions(shell, &script) {
                Ok((path, next_step)) => {
                    let _ = writeln!(out, "Autocomplete nainstalováno: {}", path.display());
                    let _ = writeln!(out, "{next_step}");
                    0
                }
                Err(e) => fail(err, &e),
            }
        }
        _ => usage(err, &["completions"], english),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn install_completions(shell: &str, script: &str) -> Result<(PathBuf, String), String> {
    let home = home_dir().ok_or("nelze zjistit domovský adresář (HOME/USERPROFILE)")?;
    let (path, next_step) = match shell {
        "bash" => (
            home.join(".local/share/bash-completion/completions/project-eden-server"),
            "Otevři nový terminál; bash-completion skript načte sám.".to_owned(),
        ),
        "zsh" => (
            home.join(".zfunc/_project-eden-server"),
            "Přidej do ~/.zshrc: fpath=(~/.zfunc $fpath); autoload -Uz compinit; compinit".to_owned(),
        ),
        "fish" => (
            home.join(".config/fish/completions/project-eden-server.fish"),
            "Otevři nový fish terminál.".to_owned(),
        ),
        "powershell" => (
            home.join(".config/powershell/project-eden-server-completions.ps1"),
            "Přidej do PowerShell profilu ($PROFILE) řádek: . \"$HOME/.config/powershell/project-eden-server-completions.ps1\"".to_owned(),
        ),
        _ => return Err(format!("neznámý shell {shell}")),
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, script).map_err(|e| e.to_string())?;
    Ok((path, next_step))
}

fn health_probe(port: u16) -> Option<serde_json::Value> {
    let mut stream =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(700))
            .ok()?;
    stream
        .set_read_timeout(Some(Duration::from_millis(700)))
        .ok()?;
    stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    let body = response.split("\r\n\r\n").nth(1)?;
    serde_json::from_str(body).ok()
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata() {
                total += if meta.is_dir() {
                    dir_size(&entry.path())
                } else {
                    meta.len()
                };
            }
        }
    }
    total
}

fn run_command(parsed: &Parsed, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let args = &parsed.args;
    let english = parsed.english;
    let command = args[0].as_str();
    let sub = args.get(1).map(String::as_str).unwrap_or("");
    let rest = if args.len() > 2 { &args[2..] } else { &[] };
    let config = match load_config(parsed, err) {
        Ok(config) => config,
        Err(code) => return code,
    };
    match (command, sub) {
        ("import", _) => cmd_import(&config, &args[1..], out, err, english),
        ("status", _) => cmd_status(&config, out),
        ("doctor", _) => cmd_doctor(parsed, &config, out),
        ("config", "validate") => {
            let issues = config.validate();
            if issues.is_empty() {
                let _ = writeln!(
                    out,
                    "Konfigurace {} je v pořádku.",
                    parsed.config_path.display()
                );
                0
            } else {
                for issue in &issues {
                    let _ = writeln!(out, "Nález: {issue}");
                }
                1
            }
        }
        ("config", "show") => {
            let _ = writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(&config.redacted_json()).unwrap_or_default()
            );
            0
        }
        ("config", _) => usage(err, &["config"], english),
        ("backup", "create") => {
            let db = match open_db(&config, err) {
                Ok(db) => db,
                Err(code) => return code,
            };
            if let Err(e) = db.checkpoint() {
                return fail(err, &format!("WAL checkpoint selhal: {e}"));
            }
            let reason = option(rest, "--reason").unwrap_or("manual-cli");
            match backups(&config).create_backup(reason) {
                Ok(backup) => {
                    let _ = writeln!(out, "Záloha vytvořena: {} ({} B)", backup.name, backup.size);
                    0
                }
                Err(e) => fail(err, &e.to_string()),
            }
        }
        ("backup", "list") => {
            let list = backups(&config).list_backups();
            if list.is_empty() {
                let _ = writeln!(out, "Žádné zálohy v {}.", config.backup_directory.display());
            }
            for backup in list {
                let _ = writeln!(
                    out,
                    "{}  {}  {} B  {}{}",
                    backup.name,
                    backup.created,
                    backup.size,
                    backup.reason,
                    if backup.protected {
                        format!("  [chráněná: {}]", backup.protected_by)
                    } else {
                        String::new()
                    }
                );
            }
            0
        }
        ("backup", "verify") => {
            let manager = backups(&config);
            let name = match positional(rest).first() {
                Some(name) => (*name).to_owned(),
                None => match manager.list_backups().first() {
                    Some(backup) => backup.name.clone(),
                    None => return fail(err, "žádná záloha k ověření"),
                },
            };
            match manager.verify_backup(&name) {
                Ok((metadata, entries, bytes)) => {
                    let _ = writeln!(
                        out,
                        "Záloha {} je v pořádku: {} položek, {} B rozbaleno, vytvořena {}.",
                        metadata.name, entries, bytes, metadata.created
                    );
                    0
                }
                Err(e) => fail(err, &e.to_string()),
            }
        }
        ("backup", "protect") | ("backup", "unprotect") => {
            let protected = args.get(1).map(String::as_str) == Some("protect");
            let Some(name) = positional(rest).first().copied() else {
                return usage(err, &["backup"], english);
            };
            match backups(&config).set_backup_protected(name, protected, "cli") {
                Ok(backup) => {
                    let _ = writeln!(
                        out,
                        "Záloha {} {}.",
                        backup.name,
                        if protected {
                            "je chráněná proti rotaci a smazání"
                        } else {
                            "už není chráněná"
                        }
                    );
                    0
                }
                Err(e) => fail(err, &e.to_string()),
            }
        }
        ("backup", _) => usage(err, &["backup"], english),
        ("user", "list") => cmd_user_list(&config, rest, "", out, err),
        ("user", "search") => {
            let Some(query) = positional(rest).first().copied() else {
                return usage(err, &["user", "search"], english);
            };
            cmd_user_list(&config, rest, query, out, err)
        }
        ("user", "ban") => cmd_user_ban(&config, rest, true, out, err, english),
        ("user", "unban") => cmd_user_ban(&config, rest, false, out, err, english),
        ("user", _) => usage(err, &["user"], english),
        ("town", "safety") => cmd_town_safety(&config, out),
        ("town", "export") => cmd_town_export(&config, rest, out, err, english),
        ("town", "import") => cmd_town_import(&config, rest, out, err, english),
        ("town", _) => usage(err, &["town"], english),
        ("dlc", "index") => {
            let supplied = crate::town_viewer::TownViewerAssets::default()
                .catalog(&config.town_viewer_assets_dir);
            let extra = crate::town_viewer_guard::TownViewerGuard::default()
                .catalog_stems(&supplied.version, supplied.catalog.as_deref());
            let index = crate::town_viewer_dlc::load_or_build_index(
                &config.dlc_directory,
                &config.town_viewer_cache_dir,
                &extra,
            );
            let _ = writeln!(
                out,
                "DLC index hotový: {} balíčků, {} položek, {} spritů, cache {}.",
                index.packages,
                index.entries_total,
                index.entries.len(),
                config.town_viewer_cache_dir.display()
            );
            if !index.errors.is_empty() {
                for error in &index.errors {
                    let _ = writeln!(out, "Varování: {error}");
                }
                1
            } else {
                0
            }
        }
        ("dlc", _) => usage(err, &["dlc"], english),
        ("mods", "install-title-screen") => {
            let mods_dir = option(rest, "--mods-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| config.mods_directory.clone());
            match crate::title_screen_mod::install_title_screen_mod_from_dlc(
                &mods_dir,
                Some(&config.dlc_directory),
            ) {
                Ok((mod_dir, count)) => {
                    let _ = writeln!(
                        out,
                        "Title screen mod nainstalován do {} ({count} souborů) a je zapnutý. Stačí mods_enabled = true (při zapnutí mods se nainstaluje i sám); samostatně ho jde vypnout v dashboardu v sekci Mody.",
                        mod_dir.display()
                    );
                    0
                }
                Err(message) => {
                    let _ = writeln!(err, "Instalace title screen modu selhala: {message}");
                    1
                }
            }
        }
        ("mods", "preview") => {
            let Some(folder) = positional(rest).first().copied() else {
                return usage(err, &["mods", "preview"], english);
            };
            let mods_dir = option(rest, "--mods-dir")
                .map(PathBuf::from)
                .unwrap_or_else(|| config.mods_directory.clone());
            match crate::mods::preview_mod(&mods_dir, &config.dlc_directory, folder) {
                Ok(lines) => {
                    for line in lines {
                        let _ = writeln!(out, "{line}");
                    }
                    0
                }
                Err(message) => fail(err, &message),
            }
        }
        ("mods", _) => usage(err, &["mods"], english),
        ("rgb", "check") => cmd_rgb_check(rest, out, err, english),
        ("rgb", "encode") => cmd_rgb_encode(rest, out, err, english),
        ("rgb", "decode") => cmd_rgb_decode(rest, out, err, english),
        ("rgb", _) => usage(err, &["rgb"], english),
        ("update", "check") => cmd_update_check(&config, out, err),
        ("update", _) => usage(err, &["update"], english),
        ("logs", "tail") => {
            let lines: usize = option(rest, "--lines")
                .and_then(|v| v.parse().ok())
                .unwrap_or(100)
                .clamp(1, 10_000);
            let path = crate::logging::log_file_path();
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let all: Vec<&str> = text.lines().collect();
                    for line in all.iter().skip(all.len().saturating_sub(lines)) {
                        let _ = writeln!(out, "{line}");
                    }
                    0
                }
                Err(e) => fail(err, &format!("log {} nelze přečíst: {e}", path.display())),
            }
        }
        ("logs", _) => usage(err, &["logs"], english),
        ("crash", "list") => {
            let files = crate::crash::list_crash_files(&config);
            if files.is_empty() {
                let _ = writeln!(out, "Žádné crash logy ani dumpy.");
            }
            for file in files {
                let _ = writeln!(out, "{}  {}  {} B", file.name, file.kind, file.size);
            }
            0
        }
        ("crash", "show") => {
            let Some(name) = positional(rest).first().copied() else {
                return usage(err, &["crash", "show"], english);
            };
            match crate::crash::read_crash_file(&config, name) {
                Some(text) => {
                    let _ = write!(out, "{text}");
                    if !text.ends_with('\n') {
                        let _ = writeln!(out);
                    }
                    0
                }
                None => fail(err, "crash log/dump nenalezen nebo neplatný název"),
            }
        }
        ("crash", "dump") => {
            match crate::crash::write_diagnostic_dump(&config, "manual CLI dump") {
                Some(path) => {
                    let _ = writeln!(out, "Diagnostický dump vytvořen: {}", path.display());
                    0
                }
                None => fail(err, "dump se nepodařilo vytvořit"),
            }
        }
        ("crash", _) => usage(err, &["crash"], english),
        ("event", "list") => cmd_event_list(&config, out, err),
        ("event", "restore") => cmd_event_restore(&config, out),
        ("event", "schedule") => cmd_event_schedule(&config, rest, out, err, english),
        ("event", _) => usage(err, &["event"], english),
        _ => usage(err, &[], english),
    }
}

fn cmd_status(config: &Config, out: &mut dyn Write) -> i32 {
    let _ = writeln!(out, "Project Eden {}", env!("CARGO_PKG_VERSION"));
    match health_probe(config.listen_port) {
        Some(health) => {
            let _ = writeln!(
                out,
                "Server: běží na {}:{} (verze {}, uptime {} s, databáze {})",
                config.ip,
                config.listen_port,
                health["version"].as_str().unwrap_or("?"),
                health["uptime_secs"].as_u64().unwrap_or(0),
                health["database"].as_str().unwrap_or("?")
            );
            let _ = writeln!(
                out,
                "Hráči: {} účtů, {} aktivních sessions",
                health["user_count"].as_i64().unwrap_or(-1),
                health["active_sessions"].as_u64().unwrap_or(0)
            );
        }
        None => {
            let _ = writeln!(
                out,
                "Server: na {}:{} neodpovídá (neběží, nebo jiný port)",
                config.ip, config.listen_port
            );
            if config.database_path().is_file() {
                if let Ok(db) = Database::open(&config.database_path()) {
                    let _ = writeln!(
                        out,
                        "Hráči: {} účtů v databázi",
                        db.user_count().unwrap_or(-1)
                    );
                }
            } else {
                let _ = writeln!(out, "Hráči: databáze zatím neexistuje");
            }
        }
    }
    let _ = writeln!(
        out,
        "Porty: HTTP {}, proxy {}, HTTPS {} ({})",
        config.listen_port,
        config.proxy_port,
        config.https_port,
        if config.https_enabled {
            "zapnuté"
        } else {
            "vypnuté"
        }
    );
    let dlc = crate::dlc_check::check_dlc_directory(&config.dlc_directory);
    let _ = writeln!(
        out,
        "DLC: {} ({} souborů, manifest {}, {})",
        config.dlc_directory.display(),
        dlc.scanned_files,
        if dlc.manifest_present {
            "přítomen"
        } else {
            "chybí"
        },
        if dlc.ok {
            "úplné"
        } else {
            "neúplné/neověřeno"
        }
    );
    let list = backups(config).list_backups();
    match list.first() {
        Some(backup) => {
            let _ = writeln!(
                out,
                "Zálohy: {} v {}, nejnovější {} ({})",
                list.len(),
                config.backup_directory.display(),
                backup.name,
                backup.created
            );
        }
        None => {
            let _ = writeln!(out, "Zálohy: žádné v {}", config.backup_directory.display());
        }
    }
    let bak = crate::town_backup::bak_stats(&config.data_directory);
    let _ = writeln!(
        out,
        "Kopie měst (.bak): {} souborů, {} B, {} hráčů (strop {} na hráče, {} dní)",
        bak.files, bak.bytes, bak.players, config.town_backup_keep, config.town_backup_max_age_days
    );
    let _ = writeln!(
        out,
        "Autorestart: {} (max {} pokusů), crash logy: {}, memory dump: {}",
        if config.auto_restart_enabled {
            "zapnutý"
        } else {
            "vypnutý"
        },
        config.auto_restart_max_attempts,
        config.crash_log_directory.display(),
        if config.memory_dump_enabled {
            "zapnutý"
        } else {
            "vypnutý"
        }
    );
    0
}

fn check_dir(out: &mut dyn Write, label: &str, path: &Path, issues: &mut usize) {
    if path.is_dir() {
        let _ = writeln!(
            out,
            "OK   {label}: {} ({} B)",
            path.display(),
            dir_size(path)
        );
    } else {
        *issues += 1;
        let _ = writeln!(
            out,
            "CHYBA {label}: {} neexistuje – vytvoř složku, nebo oprav cestu v configu.",
            path.display()
        );
    }
}

fn cmd_doctor(parsed: &Parsed, config: &Config, out: &mut dyn Write) -> i32 {
    let mut issues = 0usize;
    let _ = writeln!(out, "Project Eden doctor {}", env!("CARGO_PKG_VERSION"));
    if parsed.config_path.is_file() {
        let _ = writeln!(out, "OK   konfigurace: {}", parsed.config_path.display());
    } else {
        issues += 1;
        let _ = writeln!(
            out,
            "CHYBA konfigurace {} neexistuje – při startu serveru se vytvoří výchozí.",
            parsed.config_path.display()
        );
    }
    for issue in config.validate() {
        issues += 1;
        let _ = writeln!(out, "CHYBA konfigurace: {issue}");
    }
    if config.validate().is_empty() {
        let _ = writeln!(out, "OK   hodnoty konfigurace");
    }
    // Port: obsazený zdravým serverem je v pořádku, obsazený
    // něčím jiným je nález, volný je v pořádku pro start.
    if health_probe(config.listen_port).is_some() {
        let _ = writeln!(
            out,
            "OK   port {}: běží na něm Project Eden",
            config.listen_port
        );
    } else {
        match std::net::TcpListener::bind((config.ip.as_str(), config.listen_port)) {
            Ok(listener) => {
                drop(listener);
                let _ = writeln!(
                    out,
                    "OK   port {} je volný pro start serveru",
                    config.listen_port
                );
            }
            Err(e) => {
                issues += 1;
                let _ = writeln!(
                    out,
                    "CHYBA port {}:{} nelze obsadit ({e}) – běží tam jiný program, nebo chybí oprávnění.",
                    config.ip, config.listen_port
                );
            }
        }
    }
    check_dir(out, "data", &config.data_directory, &mut issues);
    check_dir(out, "configs", &config.configs_directory, &mut issues);
    check_dir(out, "directions", &config.directions_directory, &mut issues);
    check_dir(out, "DLC", &config.dlc_directory, &mut issues);
    check_dir(out, "zálohy", &config.backup_directory, &mut issues);
    let bak = crate::town_backup::bak_stats(&config.data_directory);
    let _ = writeln!(
        out,
        "OK   kopie měst (.bak): {} souborů, {} B, {} hráčů (strop {} na hráče, {} dní; úklid při vzniku kopie a při startu)",
        bak.files, bak.bytes, bak.players, config.town_backup_keep, config.town_backup_max_age_days
    );
    // Zápis do dat a záloh (právě tam server píše nejvíc).
    for (label, path) in [
        ("data", &config.data_directory),
        ("zálohy", &config.backup_directory),
    ] {
        if path.is_dir() {
            let probe = path.join(".eden-doctor-write-test");
            match std::fs::write(&probe, b"ok") {
                Ok(()) => {
                    std::fs::remove_file(&probe).ok();
                    let _ = writeln!(out, "OK   zápis do složky {label}");
                }
                Err(e) => {
                    issues += 1;
                    let _ = writeln!(out, "CHYBA zápis do složky {label} {}: {e}", path.display());
                }
            }
        }
    }
    if config.database_path().is_file() {
        match Database::open(&config.database_path()) {
            Ok(db) => {
                match crate::db_admin::run_action(&db, crate::db_admin::DbAction::Integrity) {
                    Ok(message) => {
                        let _ = writeln!(
                            out,
                            "OK   databáze: {message}, {} účtů",
                            db.user_count().unwrap_or(-1)
                        );
                    }
                    Err(e) => {
                        issues += 1;
                        let _ = writeln!(out, "CHYBA databáze integrity: {e}");
                    }
                }
            }
            Err(e) => {
                issues += 1;
                let _ = writeln!(out, "CHYBA databázi nelze otevřít: {e}");
            }
        }
    } else {
        let _ = writeln!(
            out,
            "INFO databáze zatím neexistuje, vznikne při prvním startu"
        );
    }
    let dlc = crate::dlc_check::check_dlc_directory(&config.dlc_directory);
    if dlc.ok {
        let _ = writeln!(out, "OK   DLC je úplné ({} balíčků)", dlc.manifest_packages);
    } else if !dlc.manifest_present {
        let _ = writeln!(
            out,
            "INFO DLC manifest chybí – úplnost nelze ověřit; nahraj úplné DLC do {}.",
            config.dlc_directory.display()
        );
    } else {
        issues += 1;
        let _ = writeln!(
            out,
            "CHYBA DLC není úplné: chybí {}, jiná velikost {}, CRC {}. Spusť dlc check pro detail.",
            dlc.missing.len(),
            dlc.size_mismatch.len(),
            dlc.crc_mismatch.len()
        );
    }
    if config.https_enabled
        && (!config.https_cert_path.is_file() || !config.https_key_path.is_file())
    {
        issues += 1;
        let _ = writeln!(
            out,
            "CHYBA HTTPS je zapnuté, ale certifikát nebo klíč chybí."
        );
    }
    if !config.auto_restart_enabled {
        let _ = writeln!(
            out,
            "INFO autorestart je vypnutý; po pádu server sám nenaběhne."
        );
    }
    if crate::updater::in_docker() {
        let _ = writeln!(
            out,
            "INFO Docker: restart řeší restart policy, ne launcher."
        );
    }
    let _ = writeln!(
        out,
        "{}",
        if issues == 0 {
            "Doctor: bez nálezů.".to_owned()
        } else {
            format!("Doctor: {issues} nálezů, viz výše.")
        }
    );
    i32::from(issues > 0)
}

fn cmd_user_list(
    config: &Config,
    rest: &[String],
    query: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    let limit: i64 = option(rest, "--limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(50)
        .clamp(1, 1000);
    match db.list_users(1, limit, query) {
        Ok(users) => {
            if users.is_empty() {
                let _ = writeln!(out, "Žádní hráči.");
            }
            for user in users {
                let mayhem = user.mayhem_id.as_deref().unwrap_or("-");
                let banned = db
                    .player_access(mayhem)
                    .map(|access| access.banned)
                    .unwrap_or(false);
                let _ = writeln!(
                    out,
                    "{}  {}  {}  {}{}",
                    mayhem,
                    user.user_id
                        .map(|id| id.to_string())
                        .unwrap_or_else(|| "-".to_owned()),
                    user.user_name.as_deref().unwrap_or("-"),
                    user.user_email.as_deref().unwrap_or("-"),
                    if banned { "  [BAN]" } else { "" }
                );
            }
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn resolve_user(db: &Database, query: &str) -> Option<crate::db::UserRecord> {
    if let Ok(Some(user)) = db.user_by_mayhem_id(query) {
        return Some(user);
    }
    if let Ok(Some(user)) = db.user_by_username(query) {
        return Some(user);
    }
    db.list_users(1, 20, query).ok().and_then(
        |mut users| {
            if users.len() == 1 { users.pop() } else { None }
        },
    )
}

fn cmd_user_ban(
    config: &Config,
    rest: &[String],
    banned: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    let path: &[&str] = if banned {
        &["user", "ban"]
    } else {
        &["user", "unban"]
    };
    let Some(query) = positional(rest).first().copied() else {
        return usage(err, path, english);
    };
    if !flag(rest, "--yes") {
        let _ = writeln!(
            err,
            "Destruktivní příkaz vyžaduje --yes (předem se vytvoří záloha)."
        );
        return 2;
    }
    let reason = option(rest, "--reason").unwrap_or("");
    if banned && reason.trim().is_empty() {
        let _ = writeln!(err, "Ban vyžaduje --reason <důvod>.");
        return 2;
    }
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    let Some(user) = resolve_user(&db, query) else {
        return fail(err, "hráč nenalezen nebo dotaz není jednoznačný");
    };
    let Some(mayhem_id) = user.mayhem_id.clone() else {
        return fail(err, "hráč nemá MayhemId");
    };
    let backup = match backup_before(config, &db, "pre-cli-user", err) {
        Ok(name) => name,
        Err(code) => return code,
    };
    match db.set_player_banned(
        &mayhem_id,
        banned,
        reason,
        "cli",
        crate::routes::common::now_secs(),
    ) {
        Ok(_) => {
            let _ = db.insert_audit_log(
                "cli",
                "admin",
                if banned { "user_ban" } else { "user_unban" },
                &format!("mayhemId={mayhem_id} backup={backup}"),
                crate::routes::common::now_secs(),
            );
            let _ = writeln!(
                out,
                "Hráč {} ({}) {} (záloha {backup}).",
                user.user_name.as_deref().unwrap_or("-"),
                mayhem_id,
                if banned { "zabanován" } else { "odbanován" }
            );
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn town_path(config: &Config, mayhem_id: &str) -> Option<PathBuf> {
    crate::mayhem_id::player_file(&config.data_directory, mayhem_id, "land")
}

/// Přehled karantény a pending fronty měst (dávka 6),
/// jen čtení. Akce (obnova/smazání/schválení) řeší
/// dashboard jen pro plného admina s auditem.
fn cmd_town_safety(config: &Config, out: &mut dyn Write) -> i32 {
    let quarantine = crate::town_safety::list_all_quarantine(&config.data_directory);
    let _ = writeln!(out, "Karanténa měst: {} položek", quarantine.len());
    for (mayhem_id, entry) in &quarantine {
        let _ = writeln!(
            out,
            "  {}  hráč {}  {}  {} B  sha256={}  zdroj={}",
            entry.id,
            mayhem_id,
            entry.reason.as_str(),
            entry.size_bytes,
            entry.sha256,
            entry.source
        );
    }
    let pending = crate::town_safety::list_pending(&config.data_directory);
    let _ = writeln!(out, "Pending fronta měst: {} položek", pending.len());
    for entry in &pending {
        let _ = writeln!(
            out,
            "  {}  hráč {}  {}  {} B  sha256={}",
            entry.id,
            entry.mayhem_id,
            entry.source.as_str(),
            entry.size_bytes,
            entry.sha256
        );
    }
    let protected_backups = backups(config)
        .list_backups()
        .iter()
        .filter(|backup| backup.protected)
        .count();
    let _ = writeln!(out, "Chráněné zálohy: {protected_backups}");
    0
}

fn cmd_town_export(
    config: &Config,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    let (Some(player), Some(output)) = (option(rest, "--player"), option(rest, "--output")) else {
        return usage(err, &["town", "export"], english);
    };
    let Some(source) = town_path(config, player) else {
        return fail(err, "neplatné mayhemId");
    };
    let output = PathBuf::from(output);
    if output.exists() && !flag(rest, "--yes") {
        let _ = writeln!(err, "Výstupní soubor existuje; přepis vyžaduje --yes.");
        return 2;
    }
    match std::fs::copy(&source, &output) {
        Ok(bytes) => {
            let _ = writeln!(
                out,
                "Město hráče {player} exportováno do {} ({bytes} B).",
                output.display()
            );
            0
        }
        Err(e) => fail(err, &format!("export selhal: {e}")),
    }
}

fn cmd_town_import(
    config: &Config,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    let (Some(player), Some(input)) = (option(rest, "--player"), option(rest, "--input")) else {
        return usage(err, &["town", "import"], english);
    };
    let Some(target) = town_path(config, player) else {
        return fail(err, "neplatné mayhemId");
    };
    let bytes = match std::fs::read(input) {
        Ok(bytes) => bytes,
        Err(e) => return fail(err, &format!("vstupní město nelze přečíst: {e}")),
    };
    if let Err(e) = crate::town_store::validate_town(&bytes) {
        return fail(err, &format!("město není platné, import neproběhl: {e}"));
    }
    let analysis = crate::town_analysis::analyze_town(&bytes);
    let _ = writeln!(
        out,
        "Náhled importu pro hráče {player}: úroveň {}, {} budov, {} postav, {} B.",
        analysis.level.unwrap_or(0),
        analysis.buildings,
        analysis.characters,
        bytes.len()
    );
    if !flag(rest, "--yes") {
        let _ = writeln!(
            out,
            "Jen náhled. Pro import přidej --yes (původní město se zálohuje)."
        );
        return 0;
    }
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    let backup = match backup_before(config, &db, "pre-cli-town-import", err) {
        Ok(name) => name,
        Err(code) => return code,
    };
    // Karanténa poškozeného současného města (dávka 6).
    if config.town_quarantine_enabled
        && let Err(e) = crate::town_safety::quarantine_unparseable_current(&target, "cli_import")
    {
        return fail(err, &format!("karanténa poškozeného města selhala: {e}"));
    }
    match crate::town_backup::backup_town_file(
        &target,
        config.town_backup_keep,
        config.town_backup_max_age_days,
    ) {
        Ok(Some(aside)) => {
            let _ = writeln!(out, "Původní město zálohováno do {}.", aside.display());
        }
        Ok(None) => {}
        Err(e) => {
            return fail(err, &format!("záloha původního města selhala: {e}"));
        }
    }
    match crate::town_store::save_town(&target, &bytes) {
        Ok(_) => {
            let _ = writeln!(
                out,
                "Město hráče {player} importováno (záloha dat {backup})."
            );
            0
        }
        Err(e) => fail(err, &format!("import selhal, původní město zůstává: {e}")),
    }
}

/// Import z jiného serveru (viz [`crate::importer`]): bez
/// `--yes` jen náhled (dry-run), `--overwrite` dovolí přepsat
/// existující účet/město/avatar se stejným MayhemId. Před
/// skutečným importem se vytvoří záloha dat.
fn cmd_import(
    config: &Config,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    let source = option(rest, "--source")
        .map(str::to_owned)
        .or_else(|| positional(rest).first().map(|v| (*v).to_owned()));
    let Some(source) = source else {
        return usage(err, &["import"], english);
    };
    let dry_run = !flag(rest, "--yes");
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    let manager = backups(config);
    match crate::importer::run_import(
        &db,
        &config.data_directory,
        Some(&manager),
        Path::new(&source),
        crate::importer::ImportOptions {
            overwrite: flag(rest, "--overwrite"),
        },
        dry_run,
        "cli",
        "system",
    ) {
        Ok(report) => {
            if flag(rest, "--json") {
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
                let _ = write!(out, "{}", crate::importer::render_report(&report));
                if dry_run {
                    let _ = writeln!(
                        out,
                        "Jen náhled. Pro import přidej --yes (předem se vytvoří záloha; existující data přepíše jen --overwrite)."
                    );
                }
            }
            if report.errors.is_empty() { 0 } else { 1 }
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn cmd_update_check(config: &Config, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => return fail(err, &e.to_string()),
    };
    let result = runtime.block_on(async {
        let releases = crate::updater::fetch_releases().await?;
        let current =
            crate::updater::Version::parse(env!("CARGO_PKG_VERSION")).ok_or_else(|| {
                crate::updater::UpdateError::Other("neplatná vlastní verze".to_owned())
            })?;
        Ok::<_, crate::updater::UpdateError>(crate::updater::select_update(
            &releases,
            config.update_channel,
            &current,
            crate::updater::package_suffix(),
        ))
    });
    match result {
        Ok(Some(update)) => {
            let _ = writeln!(
                out,
                "Je dostupná nová verze {} (současná {}): {}",
                update.version,
                env!("CARGO_PKG_VERSION"),
                update.html_url
            );
            0
        }
        Ok(None) => {
            let _ = writeln!(
                out,
                "Žádná novější verze pro kanál {} (současná {}).",
                config.update_channel.as_str(),
                env!("CARGO_PKG_VERSION")
            );
            0
        }
        Err(e) => fail(err, &format!("kontrola aktualizací selhala: {e}")),
    }
}

fn parse_time(value: &str) -> Option<i64> {
    if let Ok(number) = value.parse::<i64>() {
        return Some(crate::event_schedule::normalize_window_secs(number));
    }
    // ISO UTC tvar 2026-12-30T00:00:00Z (bez časových zón).
    let value = value.trim().trim_end_matches('Z');
    let (date, time) = value.split_once('T')?;
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    let mut time_parts = time.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next().unwrap_or("0").parse().ok()?;
    let second: i64 = time_parts.next().unwrap_or("0").parse().ok()?;
    // Dny od epochy (algoritmus Howarda Hinnanta, obrácený).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

fn cmd_event_list(config: &Config, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    match db.list_event_schedules() {
        Ok(schedules) => {
            if schedules.is_empty() {
                let _ = writeln!(out, "Žádné naplánované eventy.");
            }
            let now = crate::routes::common::now_secs();
            for schedule in schedules {
                let _ = writeln!(
                    out,
                    "#{} {} [{}] {} – {} lobbyTime={} ({})",
                    schedule.id,
                    if schedule.name.is_empty() {
                        "(bez názvu)"
                    } else {
                        &schedule.name
                    },
                    crate::event_schedule::schedule_state(&schedule, now),
                    crate::routes::common::iso8601_utc(schedule.starts_at),
                    crate::routes::common::iso8601_utc(schedule.ends_at),
                    schedule.lobby_time_ms,
                    crate::event_schedule::event_name_for(schedule.lobby_time_ms)
                        .unwrap_or_else(|| "neznámý event".to_owned())
                );
            }
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

/// Přehled obnoveného eventu z deskriptoru v konfiguraci;
/// funguje i bez běžícího serveru a databáze. Očekávaný
/// title screen vychází z konfigurace modů (živý stav
/// modu ukazuje dashboard).
fn cmd_event_restore(config: &Config, out: &mut dyn Write) -> i32 {
    let restore = config.event_restore.resolve();
    let now = crate::routes::common::now_secs();
    let iso = crate::routes::common::iso8601_utc;
    if !restore.enabled {
        let _ = writeln!(
            out,
            "Event restore je vypnuté ([event_restore] enabled = false)."
        );
        return 0;
    }
    let _ = writeln!(
        out,
        "Obnovený event: {} ({}) [{}]",
        if restore.name.is_empty() {
            &restore.event_key
        } else {
            &restore.name
        },
        restore.event_key,
        restore.state(now).as_str()
    );
    for issue in &restore.issues {
        let _ = writeln!(out, "  chyba: {issue}");
    }
    let _ = writeln!(
        out,
        "Okno (reálný čas): {} – {}",
        iso(restore.restore_start),
        iso(restore.restore_end)
    );
    let _ = writeln!(
        out,
        "Herní čas: {} (reference {}, offset {} s{})",
        iso(restore.event_time_secs(now)),
        iso(restore.reference_time),
        restore.offset_secs,
        if restore.event_time_in_catalog_window(now) == Some(false) {
            ", mimo katalogové okno!"
        } else {
            ""
        }
    );
    let (current, next) = restore.current_and_next_act(now);
    let _ = writeln!(
        out,
        "Akt: {}{}",
        current.map_or("-", |act| act.name.as_str()),
        next.map_or_else(String::new, |act| format!(
            " → {} ({})",
            act.name,
            iso(act.starts_at)
        ))
    );
    if !restore.prize_track.is_empty() {
        let thresholds: Vec<String> = restore
            .prize_track
            .iter()
            .map(|entry| {
                if entry.currency.is_empty() {
                    entry.threshold.to_string()
                } else {
                    format!("{} {}", entry.threshold, entry.currency)
                }
            })
            .collect();
        let _ = writeln!(out, "Prize track prahy: {}", thresholds.join(", "));
    }
    if !restore.gameplay_overrides.is_empty() {
        let names: Vec<&str> = restore
            .gameplay_overrides
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        let _ = writeln!(out, "Gameplay položky: {}", names.join(", "));
    }
    let _ = writeln!(
        out,
        "Title screen: očekávaný {} (politika {}{})",
        restore.expected_title_screen(now, config.mods_enabled),
        restore.title_screen_policy.as_str(),
        if restore.title_screen_package.is_empty() {
            String::new()
        } else {
            format!(", balíček {}", restore.title_screen_package)
        }
    );
    let _ = writeln!(out, "Checklist obnovy eventu:");
    for item in restore.checklist(now, config.mods_enabled) {
        let mark = match item.status {
            "ok" => "✓",
            "warn" => "!",
            "missing" => "✗",
            _ => "○",
        };
        let _ = writeln!(out, "  {mark} {}: {}", item.key, item.detail);
    }
    if restore.issues.is_empty() { 0 } else { 1 }
}

fn cmd_event_schedule(
    config: &Config,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
    english: bool,
) -> i32 {
    let (Some(lobby), Some(from), Some(to)) = (
        option(rest, "--lobby-time"),
        option(rest, "--from"),
        option(rest, "--to"),
    ) else {
        return usage(err, &["event", "schedule"], english);
    };
    let (Some(lobby_raw), Some(starts_at), Some(ends_at)) =
        (lobby.parse::<i64>().ok(), parse_time(from), parse_time(to))
    else {
        let _ = writeln!(err, "Neplatný čas; použij unix sekundy/ms nebo ISO UTC.");
        return 2;
    };
    let lobby_time_ms = crate::event_schedule::normalize_lobby_time_ms(lobby_raw);
    let name = option(rest, "--name").unwrap_or("");
    let now = crate::routes::common::now_secs();
    let name = match crate::event_schedule::validate_schedule(
        name,
        lobby_time_ms,
        starts_at,
        ends_at,
        now,
    ) {
        Ok(name) => name,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            return 2;
        }
    };
    let db = match open_db(config, err) {
        Ok(db) => db,
        Err(code) => return code,
    };
    match db.insert_event_schedule(&name, lobby_time_ms, starts_at, ends_at, "cli", now) {
        Ok(id) => {
            let _ = db.insert_audit_log(
                "cli",
                "admin",
                "event_schedule_create",
                &format!("id={id} lobbyTime={lobby_time_ms}"),
                now,
            );
            let _ = writeln!(out, "Event naplánován jako #{id}.");
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_text(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn help_and_completions() {
        let (code, out, _) = run_text(&["--help"]);
        assert_eq!(code, 0);
        assert!(out.contains("doctor"));
        let (code, out, _) = run_text(&["help", "db", "query", "--lang", "en"]);
        assert_eq!(code, 0);
        assert!(out.contains("Example:"));
        let (code, out, _) = run_text(&["completions", "fish"]);
        assert_eq!(code, 0);
        assert!(out.contains("doctor"));
        let (code, _, _) = run_text(&["completions", "tcsh"]);
        assert_eq!(code, 2);
    }

    #[test]
    fn parse_time_variants() {
        assert_eq!(parse_time("1700000000"), Some(1_700_000_000));
        assert_eq!(parse_time("1700000000000"), Some(1_700_000_000));
        assert_eq!(parse_time("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(parse_time("2026-12-30T00:00:00Z"), Some(1_798_588_800));
    }

    #[test]
    fn config_show_masks_secrets() {
        let dir = std::env::temp_dir().join(format!("eden-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        let config = Config {
            admin_key: "super-secret-value".to_owned(),
            ..Config::default()
        };
        config.save(&config_path).unwrap();
        let (code, out, _) =
            run_text(&["config", "show", "--config", config_path.to_str().unwrap()]);
        assert_eq!(code, 0);
        assert!(!out.contains("super-secret-value"));
        assert!(out.contains("<redacted>"));
        std::fs::remove_dir_all(dir).ok();
    }
    #[test]
    fn event_restore_overview() {
        let dir = std::env::temp_dir().join(format!("eden-cli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("config.toml");
        // Vypnuté restore: přehled to řekne a skončí 0.
        Config::default().save(&config_path).unwrap();
        let (code, out, _) = run_text(&[
            "event",
            "restore",
            "--config",
            config_path.to_str().unwrap(),
        ]);
        assert_eq!(code, 0);
        assert!(out.contains("vypnuté"), "{out}");
        // Aktivní deskriptor: stav, akt, prahy, title screen.
        let now = crate::routes::common::now_secs();
        let config = Config {
            event_restore: crate::event_restore::EventRestoreConfig {
                enabled: true,
                event_key: "abartfuture".to_owned(),
                restore_start: now - 60,
                prize_track: vec![crate::event_restore::PrizeTrackEntry {
                    name: "První cena".to_owned(),
                    threshold: 100,
                    ..crate::event_restore::PrizeTrackEntry::default()
                }],
                ..crate::event_restore::EventRestoreConfig::default()
            },
            ..Config::default()
        };
        config.save(&config_path).unwrap();
        let (code, out, _) = run_text(&[
            "event",
            "restore",
            "--config",
            config_path.to_str().unwrap(),
        ]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("A Bart Future"), "{out}");
        assert!(out.contains("[active]"), "{out}");
        assert!(out.contains("Act 1"), "{out}");
        assert!(out.contains("100"), "{out}");
        assert!(out.contains("očekávaný event"), "{out}");
        std::fs::remove_dir_all(dir).ok();
    }
}
