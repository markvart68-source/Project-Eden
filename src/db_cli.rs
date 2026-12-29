//! Terminálová správa databáze: `project-eden-server db …`.
//!
//! Stejné jádro jako sekce Databáze v dashboardu
//! ([`crate::db_admin`]). CLI respektuje konfiguraci serveru
//! (výchozí `config.toml`, nebo `--config <cesta>`, případně
//! `project-eden-server <config.toml> db …`) a funguje i bez
//! běžícího serveru. Když server běží, databázi nepoškodí:
//! SQLite WAL + busy_timeout serializuje zápisy obou procesů.
//! Záloha před zápisem ale balí celou složku `data/` – při
//! běžícím serveru se města hráčů můžou během balení měnit,
//! pro destruktivní zásahy je proto jistější server zastavit.
//!
//! Pojistky jako v dashboardu: před každým zápisem automatická
//! záloha (`pre-sql`), destruktivní příkazy jen s `--yes`,
//! audit záznam (aktér `cli`) bez SQL literálů.

use std::io::Write;
use std::path::PathBuf;

use crate::backup::BackupManager;
use crate::config::Config;
use crate::db::Database;
use crate::db_admin::{self, DbAction, SqlKind};

const HELP: &str = "\
Správa databáze Project Eden (users.db)

Použití:
  project-eden-server db <příkaz> [--config <config.toml>]
  project-eden-server <config.toml> db <příkaz>

Příkazy:
  status                     Přehled: soubor, velikost, WAL, tabulky
  tables                     Seznam tabulek a počty řádků
  schema <tabulka>           Sloupce a CREATE příkaz tabulky
  rows <tabulka> [--limit N] [--offset N]
                             Řádky tabulky (citlivé sloupce maskované)
  query \"<SQL>\" [--yes]      Jeden SQL příkaz (i zápisy; destruktivní
                             příkazy vyžadují --yes, před zápisem se
                             vytvoří záloha pre-sql)
  integrity                  PRAGMA integrity_check
  checkpoint                 WAL checkpoint
  analyze                    ANALYZE (statistiky plánovače)
  vacuum --yes               VACUUM (předem záloha, vyžaduje --yes)
  backup                     Ruční záloha dat (důvod manual-cli)
  help                       Tato nápověda

Bez --config se použije config.toml v aktuálním adresáři
(stejně jako při startu serveru). Exit kód 0 = úspěch,
2 = odmítnuto/chyba použití, 1 = chyba provedení.
";

/// Detekce CLI režimu z argumentů serveru. Vrací exit kód,
/// pokud šlo o `db` příkaz; jinak None (normální start).
pub fn handle_cli_args(args: &[String]) -> Option<i32> {
    let (config_path, rest) = split_db_args(args)?;
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    Some(run(&rest, config_path, &mut out, &mut err))
}

/// Rozdělí argumenty na cestu ke configu a zbytek po `db`.
/// Podporuje `db …`, `<config.toml> db …` i `--config` uvnitř.
fn split_db_args(args: &[String]) -> Option<(PathBuf, Vec<String>)> {
    let (mut config_path, rest): (PathBuf, &[String]) = match args {
        [first, rest @ ..] if first == "db" => (PathBuf::from("config.toml"), rest),
        [config, second, rest @ ..] if second == "db" => (PathBuf::from(config), rest),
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
    let known = [
        "status",
        "tables",
        "schema",
        "rows",
        "query",
        "integrity",
        "checkpoint",
        "analyze",
        "vacuum",
        "backup",
    ];
    if !known.contains(&command) {
        let _ = writeln!(err, "Neznámý příkaz: {command}\n\n{HELP}");
        return 2;
    }
    let config = match Config::load_or_create(&config_path) {
        Ok(config) => config,
        Err(e) => {
            let _ = writeln!(err, "Konfigurace {}: {e}", config_path.display());
            return 1;
        }
    };
    let db_path = config.database_path();
    let db = match Database::open(&db_path) {
        Ok(db) => db,
        Err(e) => {
            let _ = writeln!(err, "Databáze {}: {e}", db_path.display());
            return 1;
        }
    };
    let backups = BackupManager::new(
        config.data_directory.clone(),
        config.backup_directory.clone(),
        config.max_backups,
        config.backup_interval_ms,
    );
    let rest = &args[1..];
    match command {
        "status" => cmd_status(&db, out, err),
        "tables" => cmd_tables(&db, out, err),
        "schema" => cmd_schema(&db, rest, out, err),
        "rows" => cmd_rows(&db, rest, out, err),
        "query" => cmd_query(&db, &backups, rest, out, err),
        "integrity" | "checkpoint" | "analyze" | "vacuum" => {
            cmd_action(&db, &backups, command, rest, out, err)
        }
        "backup" => cmd_backup(&db, &backups, "manual-cli", out, err),
        _ => unreachable!(),
    }
}

fn fail(err: &mut dyn Write, message: &str) -> i32 {
    let _ = writeln!(err, "Chyba: {message}");
    1
}

fn cmd_status(db: &Database, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match db_admin::overview(db) {
        Ok(overview) => {
            let total_rows: i64 = overview.tables.iter().map(|t| t.row_count.max(0)).sum();
            let _ = writeln!(out, "Databáze: {}", overview.path);
            let _ = writeln!(
                out,
                "Velikost: {} B (WAL {} B), journal_mode={}, stránky {} × {} B, volných stránek {}",
                overview.file_size,
                overview.wal_size,
                overview.journal_mode,
                overview.page_count,
                overview.page_size,
                overview.freelist_count
            );
            let _ = writeln!(
                out,
                "Tabulek: {}, řádků celkem: {}",
                overview.tables.len(),
                total_rows
            );
            for table in &overview.tables {
                let _ = writeln!(
                    out,
                    "  {:<24} {:<6} {}",
                    table.name, table.kind, table.row_count
                );
            }
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn cmd_tables(db: &Database, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match db_admin::overview(db) {
        Ok(overview) => {
            for table in &overview.tables {
                let _ = writeln!(
                    out,
                    "{:<24} {:<6} {}",
                    table.name, table.kind, table.row_count
                );
            }
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn cmd_schema(db: &Database, rest: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(name) = rest.first() else {
        let _ = writeln!(err, "Použití: db schema <tabulka>");
        return 2;
    };
    match db_admin::table_detail(db, name, 1, 0) {
        Ok(detail) => {
            let _ = writeln!(
                out,
                "{} ({}, {} řádků)",
                detail.name, detail.kind, detail.row_count
            );
            for column in &detail.columns {
                let _ = writeln!(
                    out,
                    "  {:<24} {:<12}{}{}{}",
                    column.name,
                    if column.data_type.is_empty() {
                        "-"
                    } else {
                        &column.data_type
                    },
                    if column.primary_key { " PK" } else { "" },
                    if column.not_null { " NOT NULL" } else { "" },
                    if column.sensitive { " (citlivý)" } else { "" }
                );
            }
            if let Some(sql) = &detail.sql {
                let _ = writeln!(out, "\n{sql};");
            }
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

fn parse_usize_flag(rest: &[String], flag: &str) -> Option<usize> {
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().and_then(|v| v.parse().ok());
        }
        if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
            return value.parse().ok();
        }
    }
    None
}

fn format_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "NULL".to_owned(),
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn print_rows(out: &mut dyn Write, columns: &[String], rows: &[Vec<serde_json::Value>]) {
    let _ = writeln!(out, "{}", columns.join("\t"));
    for row in rows {
        let cells: Vec<String> = row.iter().map(format_value).collect();
        let _ = writeln!(out, "{}", cells.join("\t"));
    }
}

fn cmd_rows(db: &Database, rest: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(name) = rest.first().filter(|arg| !arg.starts_with("--")) else {
        let _ = writeln!(err, "Použití: db rows <tabulka> [--limit N] [--offset N]");
        return 2;
    };
    let limit = parse_usize_flag(rest, "--limit").unwrap_or(50);
    let offset = parse_usize_flag(rest, "--offset").unwrap_or(0);
    match db_admin::table_detail(db, name, limit, offset) {
        Ok(detail) => {
            let columns: Vec<String> = detail.columns.iter().map(|c| c.name.clone()).collect();
            print_rows(out, &columns, &detail.rows);
            let _ = writeln!(
                out,
                "({} z {} řádků, limit {}, offset {}; citlivé sloupce jsou maskované)",
                detail.rows.len(),
                detail.row_count,
                detail.limit,
                detail.offset
            );
            0
        }
        Err(e) => fail(err, &e.to_string()),
    }
}

/// Záloha před zápisem; při selhání zápis nepovolí.
fn backup_before_write(
    db: &Database,
    backups: &BackupManager,
    reason: &str,
) -> Result<String, String> {
    db.checkpoint()
        .map_err(|e| format!("WAL checkpoint před zálohou selhal: {e}"))?;
    backups
        .create_backup(reason)
        .map(|backup| backup.name)
        .map_err(|e| format!("záloha před zápisem selhala, zápis neproběhl: {e}"))
}

fn audit_cli(db: &Database, action: &str, detail: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Best effort: když SQL právě smazalo audit tabulku,
    // záznam se prostě nezapíše.
    let _ = db.insert_audit_log("cli", "system", action, detail, now);
}

fn cmd_query(
    db: &Database,
    backups: &BackupManager,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let confirmed = rest.iter().any(|arg| arg == "--yes");
    let sql = rest
        .iter()
        .filter(|arg| *arg != "--yes")
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if sql.trim().is_empty() {
        let _ = writeln!(err, "Použití: db query \"<SQL>\" [--yes]");
        return 2;
    }
    let kind = match db_admin::classify_sql(&sql) {
        Ok(kind) => kind,
        Err(e) => {
            let _ = writeln!(err, "Odmítnuto: {e}");
            return 2;
        }
    };
    if kind == SqlKind::Destructive && !confirmed {
        let _ = writeln!(
            err,
            "Odmítnuto: destruktivní SQL příkaz vyžaduje --yes. Před provedením se vytvoří záloha pre-sql."
        );
        return 2;
    }
    let backup_name = if kind.is_write() {
        match backup_before_write(db, backups, "pre-sql") {
            Ok(name) => Some(name),
            Err(message) => return fail(err, &message),
        }
    } else {
        None
    };
    let fingerprint = db_admin::sql_fingerprint(&sql);
    match db_admin::execute_sql(db, &sql) {
        Ok(result) => {
            audit_cli(
                db,
                "db_sql",
                &format!(
                    "kind={} sha256={} affected={} backup={} ok",
                    kind.as_str(),
                    fingerprint,
                    result.affected,
                    backup_name.as_deref().unwrap_or("-")
                ),
            );
            if let Some(name) = &backup_name {
                let _ = writeln!(out, "Záloha před zápisem: {name}");
            }
            if !result.columns.is_empty() {
                print_rows(out, &result.columns, &result.rows);
                let _ = writeln!(
                    out,
                    "({} řádků{}, {} ms)",
                    result.rows.len(),
                    if result.truncated {
                        ", výsledek zkrácen na limit"
                    } else {
                        ""
                    },
                    result.elapsed_ms
                );
            } else {
                let _ = writeln!(
                    out,
                    "Hotovo. Ovlivněno řádků: {} ({} ms)",
                    result.affected, result.elapsed_ms
                );
            }
            0
        }
        Err(e) => {
            audit_cli(
                db,
                "db_sql",
                &format!(
                    "kind={} sha256={} backup={} error",
                    kind.as_str(),
                    fingerprint,
                    backup_name.as_deref().unwrap_or("-")
                ),
            );
            fail(err, &e.to_string())
        }
    }
}

fn cmd_action(
    db: &Database,
    backups: &BackupManager,
    command: &str,
    rest: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let action = DbAction::parse(command).expect("známá akce");
    let confirmed = rest.iter().any(|arg| arg == "--yes");
    if action.needs_backup() && !confirmed {
        let _ = writeln!(
            err,
            "Odmítnuto: {} vyžaduje --yes. Před provedením se vytvoří záloha.",
            command.to_ascii_uppercase()
        );
        return 2;
    }
    let backup_name = if action.needs_backup() {
        match backup_before_write(db, backups, "pre-vacuum") {
            Ok(name) => Some(name),
            Err(message) => return fail(err, &message),
        }
    } else {
        None
    };
    match db_admin::run_action(db, action) {
        Ok(message) => {
            audit_cli(
                db,
                "db_action",
                &format!(
                    "action={} backup={} ok",
                    action.as_str(),
                    backup_name.as_deref().unwrap_or("-")
                ),
            );
            if let Some(name) = &backup_name {
                let _ = writeln!(out, "Záloha před akcí: {name}");
            }
            let _ = writeln!(out, "{message}");
            0
        }
        Err(e) => {
            audit_cli(
                db,
                "db_action",
                &format!("action={} error", action.as_str()),
            );
            fail(err, &e.to_string())
        }
    }
}

fn cmd_backup(
    db: &Database,
    backups: &BackupManager,
    reason: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match backup_before_write(db, backups, reason) {
        Ok(name) => {
            audit_cli(db, "db_backup", &format!("name={name} reason={reason}"));
            let _ = writeln!(out, "Záloha vytvořena: {name}");
            0
        }
        Err(message) => fail(err, &message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        dir: PathBuf,
        config_path: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn fixture() -> Fixture {
        let dir = std::env::temp_dir().join(format!("gsr-dbcli-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let config = Config {
            data_directory: dir.join("data"),
            backup_directory: dir.join("backups"),
            ..Config::default()
        };
        let config_path = dir.join("config.toml");
        config.save(&config_path).unwrap();
        Fixture { dir, config_path }
    }

    fn run_cli(fx: &Fixture, args: &[&str]) -> (i32, String, String) {
        let mut owned: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        owned.push("--config".to_owned());
        owned.push(fx.config_path.display().to_string());
        let (config_path, rest) = split_db_args(
            &std::iter::once("db".to_owned())
                .chain(owned)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&rest, config_path, &mut out, &mut err);
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    #[test]
    fn cli_status_tables_schema_rows_query_integrity() {
        let fx = fixture();
        let (code, out, _) = run_cli(&fx, &["status"]);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("Friends"), "{out}");

        let (code, out, _) = run_cli(&fx, &["tables"]);
        assert_eq!(code, 0);
        assert!(out.contains("UserData"), "{out}");

        let (code, out, _) = run_cli(&fx, &["schema", "Friends"]);
        assert_eq!(code, 0);
        assert!(out.contains("ownerMayhemId"), "{out}");

        // INSERT je zápis: vznikne záloha pre-sql.
        let (code, out, err) = run_cli(
            &fx,
            &[
                "query",
                "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt) \
                 VALUES ('1', '2', 'pending', 0)",
            ],
        );
        assert_eq!(code, 0, "{out} {err}");
        assert!(out.contains("Záloha před zápisem"), "{out}");
        assert!(out.contains("Ovlivněno řádků: 1"), "{out}");
        let backups = std::fs::read_dir(fx.dir.join("backups")).unwrap().count();
        assert!(backups >= 2, "záloha zip+json, našlo se {backups}");

        let (code, out, _) = run_cli(&fx, &["rows", "Friends", "--limit", "10"]);
        assert_eq!(code, 0);
        assert!(out.contains("pending"), "{out}");

        let (code, out, _) = run_cli(&fx, &["query", "SELECT status FROM Friends"]);
        assert_eq!(code, 0);
        assert!(out.contains("pending"), "{out}");

        let (code, out, _) = run_cli(&fx, &["integrity"]);
        assert_eq!(code, 0);
        assert!(out.contains("ok"), "{out}");

        let (code, _, _) = run_cli(&fx, &["checkpoint"]);
        assert_eq!(code, 0);
        let (code, _, _) = run_cli(&fx, &["analyze"]);
        assert_eq!(code, 0);
        let (code, out, _) = run_cli(&fx, &["backup"]);
        assert_eq!(code, 0);
        assert!(out.contains("Záloha vytvořena"), "{out}");
    }

    #[test]
    fn cli_destructive_requires_yes() {
        let fx = fixture();
        let (code, _, err) = run_cli(&fx, &["query", "DELETE FROM Friends"]);
        assert_eq!(code, 2);
        assert!(err.contains("--yes"), "{err}");

        let (code, _, err) = run_cli(&fx, &["vacuum"]);
        assert_eq!(code, 2);
        assert!(err.contains("--yes"), "{err}");

        let (code, out, err) = run_cli(&fx, &["query", "DELETE FROM Friends", "--yes"]);
        assert_eq!(code, 0, "{out} {err}");

        let (code, out, err) = run_cli(&fx, &["vacuum", "--yes"]);
        assert_eq!(code, 0, "{out} {err}");

        // Více příkazů najednou CLI odmítne.
        let (code, _, _) = run_cli(&fx, &["query", "SELECT 1; SELECT 2"]);
        assert_eq!(code, 2);

        let (code, out, _) = run_cli(&fx, &["help"]);
        assert_eq!(code, 0);
        assert!(out.contains("query \"<SQL>\""), "{out}");
    }

    #[test]
    fn split_args_variants() {
        let args: Vec<String> = ["db", "status"].iter().map(|s| (*s).to_owned()).collect();
        let (config, rest) = split_db_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("config.toml"));
        assert_eq!(rest, vec!["status".to_owned()]);

        let args: Vec<String> = ["muj.toml", "db", "tables"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        let (config, rest) = split_db_args(&args).unwrap();
        assert_eq!(config, PathBuf::from("muj.toml"));
        assert_eq!(rest, vec!["tables".to_owned()]);

        let args: Vec<String> = ["config.toml"].iter().map(|s| (*s).to_owned()).collect();
        assert!(split_db_args(&args).is_none());
    }
}
