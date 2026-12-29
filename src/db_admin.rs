//! Správa databáze pro admin dashboard a terminálové CLI.
//!
//! Sdílené jádro sekce Databáze (`/dashboard/database`) a
//! příkazů `project-eden-server db …`: přehled tabulek,
//! schéma, stránkování řádků s maskováním citlivých sloupců,
//! plná SQL konzole (jeden příkaz, limity, timeout) a údržba
//! (integrity/checkpoint/ANALYZE/VACUUM).
//!
//! Bezpečnostní pojistky řeší volající (dashboard/CLI):
//! jen plný admin, záloha před každým zápisem, potvrzení
//! destruktivních příkazů a audit. Tady je klasifikace SQL,
//! podle které se volající rozhoduje. Zakázané jsou jen
//! příkazy, které by obešly zálohu/audit nebo sáhly mimo
//! databázi: ATTACH/DETACH, `load_extension`, `VACUUM INTO`
//! a řízení transakcí (BEGIN/COMMIT/… – každý příkaz je
//! atomický sám o sobě, otevřená transakce by blokovala
//! sdílené připojení serveru).

use std::time::{Duration, Instant};

use rusqlite::types::ValueRef;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::db::{Database, DbError};

/// Max. řádků vrácených z SQL konzole / procházení tabulky.
pub const MAX_ROWS: usize = 500;
/// Max. délka textové hodnoty v odpovědi (delší se zkrátí).
pub const MAX_VALUE_CHARS: usize = 2_000;
/// Max. délka SQL příkazu z konzole.
pub const MAX_SQL_BYTES: usize = 64 * 1024;
/// Timeout jednoho SQL příkazu (progress handler SQLite).
pub const SQL_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum DbAdminError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("chyba databáze: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

fn msg(text: impl Into<String>) -> DbAdminError {
    DbAdminError::Message(text.into())
}

/// Druh SQL příkazu pro pojistky (záloha/potvrzení).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SqlKind {
    /// Jen čte (SELECT, PRAGMA bez přiřazení, EXPLAIN, VALUES).
    Read,
    /// Zapisuje, ale není destruktivní (INSERT, UPDATE s WHERE,
    /// CREATE, REPLACE, PRAGMA s přiřazením…).
    Write,
    /// Destruktivní: DELETE, DROP, ALTER, UPDATE bez WHERE,
    /// VACUUM, REINDEX, TRUNCATE (SQLite ho nemá, ale pro jistotu).
    Destructive,
}

impl SqlKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SqlKind::Read => "read",
            SqlKind::Write => "write",
            SqlKind::Destructive => "destructive",
        }
    }

    pub fn is_write(self) -> bool {
        self != SqlKind::Read
    }
}

/// Tokeny SQL mimo řetězce/komentáře/quotované identifikátory,
/// velkými písmeny. Slouží klasifikaci a detekci více příkazů.
fn sql_tokens(sql: &str) -> Vec<String> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            // Řetězec '…' ('' je escapovaná uvozovka).
            b'\'' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            // Quotovaný identifikátor "…" / `…` / […].
            b'"' | b'`' => {
                let quote = b;
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                tokens.push("IDENT".to_owned());
            }
            b'[' => {
                while i < bytes.len() && bytes[i] != b']' {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                tokens.push("IDENT".to_owned());
            }
            // Komentáře -- … a /* … */.
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
            }
            b';' => {
                tokens.push(";".to_owned());
                i += 1;
            }
            b'=' => {
                tokens.push("=".to_owned());
                i += 1;
            }
            _ if b.is_ascii_alphabetic() || b == b'_' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(sql[start..i].to_ascii_uppercase());
            }
            _ => {
                i += 1;
            }
        }
    }
    tokens
}

/// Ověří jeden SQL příkaz a vrátí jeho druh. Více příkazů
/// najednou, prázdný vstup a zakázané příkazy odmítne.
pub fn classify_sql(sql: &str) -> Result<SqlKind, DbAdminError> {
    if sql.len() > MAX_SQL_BYTES {
        return Err(msg(format!(
            "SQL příkaz je moc dlouhý (max. {MAX_SQL_BYTES} B)."
        )));
    }
    let tokens = sql_tokens(sql);
    // Středník smí být jen na konci (jeden příkaz).
    if let Some(pos) = tokens.iter().position(|t| t == ";")
        && pos + 1 != tokens.len()
    {
        return Err(msg(
            "Zadej jen jeden SQL příkaz najednou (bez řetězení přes středník).",
        ));
    }
    let words: Vec<&str> = tokens
        .iter()
        .map(String::as_str)
        .filter(|t| *t != ";")
        .collect();
    let Some(first) = words.first().copied() else {
        return Err(msg("SQL příkaz je prázdný."));
    };
    if words.contains(&"LOAD_EXTENSION") {
        return Err(msg("load_extension není v SQL konzoli povolené."));
    }
    match first {
        "ATTACH" | "DETACH" => Err(msg(
            "ATTACH/DETACH není povolené – konzole pracuje jen s databází serveru.",
        )),
        "BEGIN" | "COMMIT" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" | "END" => Err(msg(
            "Řízení transakcí není povolené – každý příkaz se provede atomicky sám.",
        )),
        "SELECT" | "VALUES" | "EXPLAIN" => Ok(SqlKind::Read),
        "PRAGMA" => {
            // PRAGMA x = y zapisuje nastavení; PRAGMA x(y) může
            // taky (např. wal_checkpoint) – bereme jako zápis
            // jen při přiřazení, checkpoint má vlastní akci.
            if words.contains(&"=") {
                Ok(SqlKind::Write)
            } else {
                Ok(SqlKind::Read)
            }
        }
        "INSERT" | "REPLACE" | "CREATE" => Ok(SqlKind::Write),
        "UPDATE" => {
            if words.contains(&"WHERE") {
                Ok(SqlKind::Write)
            } else {
                Ok(SqlKind::Destructive)
            }
        }
        "DELETE" | "DROP" | "ALTER" | "TRUNCATE" | "REINDEX" => Ok(SqlKind::Destructive),
        "VACUUM" => {
            if words.contains(&"INTO") {
                Err(msg(
                    "VACUUM INTO není povolené (zápis do souboru mimo zálohu); použij akci VACUUM.",
                ))
            } else {
                Ok(SqlKind::Destructive)
            }
        }
        "ANALYZE" => Ok(SqlKind::Write),
        "WITH" => {
            // CTE může končit SELECT i INSERT/UPDATE/DELETE.
            if words.contains(&"DELETE")
                || words.contains(&"DROP")
                || words.contains(&"ALTER")
                || (words.contains(&"UPDATE") && !words.contains(&"WHERE"))
            {
                Ok(SqlKind::Destructive)
            } else if words.contains(&"INSERT")
                || words.contains(&"UPDATE")
                || words.contains(&"REPLACE")
            {
                Ok(SqlKind::Write)
            } else {
                Ok(SqlKind::Read)
            }
        }
        _ => Err(msg(format!(
            "Nepodporovaný začátek SQL příkazu: {first}. Povolené jsou SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, ALTER, PRAGMA a další běžné příkazy SQLite."
        ))),
    }
}

/// Krátký otisk SQL pro audit log (bez literálů/tajemství).
pub fn sql_fingerprint(sql: &str) -> String {
    let digest = Sha256::digest(sql.trim().as_bytes());
    digest[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()
}

/// Je sloupec citlivý (v přehledu řádků se maskuje)?
pub fn is_sensitive_column(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "token",
        "cred",
        "password",
        "secret",
        "recovery",
        "session",
        "accesscode",
        "hash",
        "wholeland",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

#[derive(Debug, Clone, Serialize)]
pub struct TableInfo {
    pub name: String,
    pub kind: String,
    pub row_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Overview {
    /// Cesta k souboru, nebo „v paměti“ u testovací databáze.
    pub path: String,
    pub file_size: u64,
    pub wal_size: u64,
    pub journal_mode: String,
    pub page_count: i64,
    pub page_size: i64,
    pub freelist_count: i64,
    pub tables: Vec<TableInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColumnInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub data_type: String,
    pub not_null: bool,
    pub primary_key: bool,
    pub default_value: Option<String>,
    pub sensitive: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableDetail {
    pub name: String,
    pub kind: String,
    pub sql: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub row_count: i64,
    pub limit: usize,
    pub offset: usize,
    pub rows: Vec<Vec<serde_json::Value>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SqlResult {
    pub kind: SqlKind,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    /// True, když výsledek měl víc než [`MAX_ROWS`] řádků.
    pub truncated: bool,
    /// Počet ovlivněných řádků u zápisů (u čtení 0).
    pub affected: u64,
    pub elapsed_ms: u64,
}

/// Data pro autocomplete SQL konzole: klíčová slova,
/// tabulky a sloupce z aktuálního schématu. Žádné hodnoty.
#[derive(Debug, Clone, Serialize)]
pub struct SqlCompletions {
    pub keywords: Vec<&'static str>,
    pub tables: Vec<String>,
    pub columns: std::collections::BTreeMap<String, Vec<String>>,
}

pub fn schema_completions(db: &Database) -> Result<SqlCompletions, DbAdminError> {
    db.with_connection(|conn| {
        let mut stmt = conn.prepare(
            "SELECT name FROM sqlite_master
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
             ORDER BY name",
        )?;
        let tables = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut columns = std::collections::BTreeMap::new();
        for table in &tables {
            let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
            let names = stmt
                .query_map([table], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            columns.insert(table.clone(), names);
        }
        Ok(SqlCompletions {
            keywords: crate::commands::SQL_KEYWORDS.to_vec(),
            tables,
            columns,
        })
    })
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn value_json(value: ValueRef<'_>, mask: bool) -> serde_json::Value {
    if mask && !matches!(value, ValueRef::Null) {
        return serde_json::Value::String("••••••".to_owned());
    }
    match value {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Integer(n) => serde_json::json!(n),
        ValueRef::Real(f) => serde_json::json!(f),
        ValueRef::Text(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            if text.chars().count() > MAX_VALUE_CHARS {
                let cut: String = text.chars().take(MAX_VALUE_CHARS).collect();
                serde_json::Value::String(format!("{cut}… (zkráceno)"))
            } else {
                serde_json::Value::String(text.into_owned())
            }
        }
        ValueRef::Blob(bytes) => serde_json::Value::String(format!("<blob {} B>", bytes.len())),
    }
}

fn pragma_i64(conn: &rusqlite::Connection, name: &str) -> i64 {
    conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
        .unwrap_or(0)
}

/// Přehled databáze: soubor, velikosti, tabulky s počty řádků.
pub fn overview(db: &Database) -> Result<Overview, DbAdminError> {
    let (path, file_size, wal_size) = match db.path() {
        Some(path) => {
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            let wal = path.with_extension("db-wal");
            let wal_size = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
            (path.display().to_string(), size, wal_size)
        }
        None => ("v paměti".to_owned(), 0, 0),
    };
    db.with_connection(|conn| {
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap_or_else(|_| "?".to_owned());
        let mut stmt = conn.prepare(
            "SELECT type, name FROM sqlite_master
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
             ORDER BY type, name",
        )?;
        let entries = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let mut tables = Vec::new();
        for (kind, name) in entries {
            let row_count: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {}", quote_ident(&name)),
                    [],
                    |row| row.get(0),
                )
                .unwrap_or(-1);
            tables.push(TableInfo {
                name,
                kind,
                row_count,
            });
        }
        Ok(Overview {
            path,
            file_size,
            wal_size,
            journal_mode,
            page_count: pragma_i64(conn, "page_count"),
            page_size: pragma_i64(conn, "page_size"),
            freelist_count: pragma_i64(conn, "freelist_count"),
            tables,
        })
    })
}

/// Schéma tabulky a stránka řádků (citlivé sloupce maskované).
pub fn table_detail(
    db: &Database,
    name: &str,
    limit: usize,
    offset: usize,
) -> Result<TableDetail, DbAdminError> {
    let limit = limit.clamp(1, MAX_ROWS);
    db.with_connection(|conn| {
        let (kind, sql): (String, Option<String>) = conn
            .query_row(
                "SELECT type, sql FROM sqlite_master
                 WHERE name = ?1 AND type IN ('table', 'view')",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| msg(format!("Tabulka {name} neexistuje.")))?;
        let mut stmt = conn.prepare(
            "SELECT name, type, \"notnull\", dflt_value, pk
             FROM pragma_table_info(?1) ORDER BY cid",
        )?;
        let columns = stmt
            .query_map([name], |row| {
                let col_name: String = row.get(0)?;
                Ok(ColumnInfo {
                    sensitive: is_sensitive_column(&col_name),
                    name: col_name,
                    data_type: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    not_null: row.get::<_, i64>(2)? != 0,
                    default_value: row.get(3)?,
                    primary_key: row.get::<_, i64>(4)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let row_count: i64 = conn.query_row(
            &format!("SELECT COUNT(*) FROM {}", quote_ident(name)),
            [],
            |row| row.get(0),
        )?;
        // Stabilní řazení podle rowid, kde existuje.
        let without_rowid = sql
            .as_deref()
            .is_some_and(|s| s.to_ascii_uppercase().contains("WITHOUT ROWID"));
        let order = if kind == "table" && !without_rowid {
            " ORDER BY rowid"
        } else {
            ""
        };
        let mut stmt = conn.prepare(&format!(
            "SELECT * FROM {}{order} LIMIT ?1 OFFSET ?2",
            quote_ident(name)
        ))?;
        let mut rows_iter = stmt.query(rusqlite::params![limit as i64, offset as i64])?;
        let mut rows = Vec::new();
        while let Some(row) = rows_iter.next()? {
            let mut values = Vec::with_capacity(columns.len());
            for (idx, column) in columns.iter().enumerate() {
                values.push(value_json(row.get_ref(idx)?, column.sensitive));
            }
            rows.push(values);
        }
        Ok(TableDetail {
            name: name.to_owned(),
            kind,
            sql,
            columns,
            row_count,
            limit,
            offset,
            rows,
        })
    })
}

/// Provede jeden SQL příkaz na sdíleném připojení databáze.
/// Volající před zápisem řeší zálohu/potvrzení/audit.
pub fn execute_sql(db: &Database, sql: &str) -> Result<SqlResult, DbAdminError> {
    let kind = classify_sql(sql)?;
    let started = Instant::now();
    db.with_connection_mut(|conn| {
        let deadline = started + SQL_TIMEOUT;
        conn.progress_handler(1_000, Some(move || Instant::now() > deadline))?;
        let result = run_statement(conn, sql, kind, started);
        // Handler zase vypnout, ať neovlivní běžný provoz.
        let _ = conn.progress_handler(0, None::<fn() -> bool>);
        result
    })
}

fn run_statement(
    conn: &rusqlite::Connection,
    sql: &str,
    kind: SqlKind,
    started: Instant,
) -> Result<SqlResult, DbAdminError> {
    let mut stmt = conn.prepare(sql)?;
    let columns: Vec<String> = stmt.column_names().map(str::to_owned).collect();
    if columns.is_empty() {
        let affected = stmt.execute([])? as u64;
        return Ok(SqlResult {
            kind,
            columns,
            rows: Vec::new(),
            truncated: false,
            affected,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }
    let mut rows_iter = stmt.query([])?;
    let mut rows = Vec::new();
    let mut truncated = false;
    while let Some(row) = rows_iter.next()? {
        if rows.len() >= MAX_ROWS {
            truncated = true;
            break;
        }
        let mut values = Vec::with_capacity(columns.len());
        for idx in 0..columns.len() {
            values.push(value_json(row.get_ref(idx)?, false));
        }
        rows.push(values);
    }
    Ok(SqlResult {
        kind,
        columns,
        rows,
        truncated,
        affected: 0,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// Údržbové akce dashboardu/CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DbAction {
    Integrity,
    Checkpoint,
    Analyze,
    Vacuum,
}

impl DbAction {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "integrity" => Some(Self::Integrity),
            "checkpoint" => Some(Self::Checkpoint),
            "analyze" => Some(Self::Analyze),
            "vacuum" => Some(Self::Vacuum),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integrity => "integrity",
            Self::Checkpoint => "checkpoint",
            Self::Analyze => "analyze",
            Self::Vacuum => "vacuum",
        }
    }

    /// VACUUM přepisuje celý soubor – vyžaduje potvrzení a zálohu.
    pub fn needs_backup(self) -> bool {
        self == Self::Vacuum
    }
}

/// Provede údržbovou akci; vrací lidsky čitelný výsledek.
pub fn run_action(db: &Database, action: DbAction) -> Result<String, DbAdminError> {
    match action {
        DbAction::Integrity => {
            let messages = db.integrity_check()?;
            if messages.len() == 1 && messages[0] == "ok" {
                Ok("integrity_check: ok".to_owned())
            } else {
                Ok(format!(
                    "integrity_check našel problémy:\n{}",
                    messages.join("\n")
                ))
            }
        }
        DbAction::Checkpoint => {
            db.checkpoint()?;
            Ok("WAL checkpoint hotový.".to_owned())
        }
        DbAction::Analyze => db.with_connection(|conn| {
            conn.execute_batch("ANALYZE;")?;
            Ok("ANALYZE hotové (statistiky pro plánovač dotazů).".to_owned())
        }),
        DbAction::Vacuum => db.with_connection(|conn| {
            conn.execute_batch("VACUUM;")?;
            Ok("VACUUM hotové (soubor databáze přepsán bez volných stránek).".to_owned())
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::UserRecord;

    fn db_with_user() -> Database {
        let db = Database::open_in_memory().unwrap();
        db.insert_user(&UserRecord {
            mayhem_id: Some("111".to_owned()),
            user_id: Some(1001),
            user_name: Some("Homer".to_owned()),
            user_email: Some("homer@example.test".to_owned()),
            user_access_token: Some("secret-token".to_owned()),
            ..Default::default()
        })
        .unwrap();
        db
    }

    #[test]
    fn classify_read_write_destructive() {
        assert_eq!(classify_sql("SELECT 1").unwrap(), SqlKind::Read);
        assert_eq!(
            classify_sql("  -- poznámka\n select * from Friends;").unwrap(),
            SqlKind::Read
        );
        assert_eq!(
            classify_sql("PRAGMA table_info(Friends)").unwrap(),
            SqlKind::Read
        );
        assert_eq!(
            classify_sql("PRAGMA user_version = 3").unwrap(),
            SqlKind::Write
        );
        assert_eq!(
            classify_sql("INSERT INTO Friends VALUES ('1','2','pending',0)").unwrap(),
            SqlKind::Write
        );
        assert_eq!(
            classify_sql("UPDATE Friends SET status='accepted' WHERE ownerMayhemId='1'").unwrap(),
            SqlKind::Write
        );
        assert_eq!(
            classify_sql("UPDATE Friends SET status='accepted'").unwrap(),
            SqlKind::Destructive
        );
        assert_eq!(
            classify_sql("DELETE FROM Friends WHERE ownerMayhemId='1'").unwrap(),
            SqlKind::Destructive
        );
        assert_eq!(
            classify_sql("DROP TABLE Friends").unwrap(),
            SqlKind::Destructive
        );
        assert_eq!(
            classify_sql("ALTER TABLE Friends ADD COLUMN x TEXT").unwrap(),
            SqlKind::Destructive
        );
        assert_eq!(
            classify_sql("WITH x AS (SELECT 1) DELETE FROM Friends").unwrap(),
            SqlKind::Destructive
        );
        assert_eq!(
            classify_sql("WITH x AS (SELECT 1) SELECT * FROM x").unwrap(),
            SqlKind::Read
        );
        // Středník v řetězci není druhý příkaz.
        assert_eq!(classify_sql("SELECT ';'").unwrap(), SqlKind::Read);
    }

    #[test]
    fn classify_rejects_multiple_and_forbidden() {
        assert!(classify_sql("SELECT 1; SELECT 2").is_err());
        assert!(classify_sql("SELECT 1; DROP TABLE Friends").is_err());
        assert!(classify_sql("").is_err());
        assert!(classify_sql("ATTACH 'x.db' AS x").is_err());
        assert!(classify_sql("BEGIN").is_err());
        assert!(classify_sql("VACUUM INTO 'x.db'").is_err());
        assert!(classify_sql("SELECT load_extension('x')").is_err());
    }

    #[test]
    fn overview_and_table_detail_mask_sensitive() {
        let db = db_with_user();
        let overview = overview(&db).unwrap();
        let friends = overview
            .tables
            .iter()
            .find(|t| t.name == "Friends")
            .expect("tabulka Friends");
        assert_eq!(friends.row_count, 0);
        let users = overview
            .tables
            .iter()
            .find(|t| t.name == "UserData")
            .expect("tabulka UserData");
        assert_eq!(users.row_count, 1);

        let detail = table_detail(&db, "UserData", 10, 0).unwrap();
        assert_eq!(detail.rows.len(), 1);
        let token_idx = detail
            .columns
            .iter()
            .position(|c| c.name == "UserAccessToken")
            .unwrap();
        assert!(detail.columns[token_idx].sensitive);
        assert_eq!(detail.rows[0][token_idx], serde_json::json!("••••••"));
        let name_idx = detail
            .columns
            .iter()
            .position(|c| c.name == "UserName")
            .unwrap();
        assert_eq!(detail.rows[0][name_idx], serde_json::json!("Homer"));
        assert!(table_detail(&db, "Neexistuje", 10, 0).is_err());
    }

    #[test]
    fn table_detail_pagination() {
        let db = db_with_user();
        for i in 0..5 {
            execute_sql(
                &db,
                &format!(
                    "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt) \
                     VALUES ('111', '20{i}', 'pending', {i})"
                ),
            )
            .unwrap();
        }
        let page1 = table_detail(&db, "Friends", 2, 0).unwrap();
        let page2 = table_detail(&db, "Friends", 2, 2).unwrap();
        assert_eq!(page1.row_count, 5);
        assert_eq!(page1.rows.len(), 2);
        assert_eq!(page2.rows.len(), 2);
        assert_ne!(page1.rows[0], page2.rows[0]);
    }

    #[test]
    fn execute_sql_select_insert_update_delete_and_limit() {
        let db = db_with_user();
        let result = execute_sql(&db, "SELECT UserName FROM UserData").unwrap();
        assert_eq!(result.kind, SqlKind::Read);
        assert_eq!(result.rows[0][0], serde_json::json!("Homer"));

        let result = execute_sql(
            &db,
            "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt) \
             VALUES ('111', '222', 'pending', 1)",
        )
        .unwrap();
        assert_eq!(result.affected, 1);
        let result = execute_sql(
            &db,
            "UPDATE Friends SET status='accepted' WHERE friendMayhemId='222'",
        )
        .unwrap();
        assert_eq!(result.affected, 1);
        let result = execute_sql(&db, "DELETE FROM Friends WHERE friendMayhemId='222'").unwrap();
        assert_eq!(result.affected, 1);

        // Limit řádků: rekurzivní CTE přes MAX_ROWS.
        let result = execute_sql(
            &db,
            "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x < 600) \
             SELECT x FROM n",
        )
        .unwrap();
        assert_eq!(result.rows.len(), MAX_ROWS);
        assert!(result.truncated);
    }

    #[test]
    fn actions_integrity_checkpoint_analyze() {
        let db = db_with_user();
        assert!(run_action(&db, DbAction::Integrity).unwrap().contains("ok"));
        run_action(&db, DbAction::Checkpoint).unwrap();
        run_action(&db, DbAction::Analyze).unwrap();
        run_action(&db, DbAction::Vacuum).unwrap();
    }

    #[test]
    fn sensitive_column_detection() {
        for name in [
            "UserAccessToken",
            "UserCred",
            "password_hash",
            "totp_secret",
            "recovery_codes_hashes",
            "invite_token_hash",
            "SessionId",
            "WholeLandToken",
            "UserAccessCode",
        ] {
            assert!(is_sensitive_column(name), "{name}");
        }
        for name in ["UserName", "UserEmail", "MayhemId", "status"] {
            assert!(!is_sensitive_column(name), "{name}");
        }
    }
}
