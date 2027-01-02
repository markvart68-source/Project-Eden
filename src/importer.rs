//! Importér účtů, měst, přátel a avatarů z jiného serveru.
//!
//! Zdroj zadává admin a čte se **jen pro čtení** (složka běžícího
//! „normal“ serveru se nikdy nemění – admin importuje z kopie
//! nebo exportu). Podporované zdroje:
//!
//! 1. **Kopie složky serveru** (Project Eden i původní
//!    GameServer-Reborn – schéma `users.db` je záměrně totožné):
//!    buď kořen serveru s `data/users.db` a `data/<mayhemId>/…`,
//!    nebo rovnou datový adresář s `users.db` a `<mayhemId>/…`.
//!    Město se hledá jako `<mayhemId>/<mayhemId>.land`, případně
//!    podle `LandSavePath`, pokud míří dovnitř zdrojové složky.
//!    Avatar jako `<mayhemId>/avatar.{png,jpg,jpeg,webp}`.
//! 2. **Obecný JSON export** (`*.json` soubor, nebo
//!    `project-eden-export.json` / `export.json` ve složce):
//!    `{"accounts":[{"mayhem_id","user_id","user_name",
//!    "user_email","user_cred","last_played_time",
//!    "town_base64","avatar_base64","friends":[mayhemId…]}],
//!    "friends":[{"owner","friend","status","created_at"}]}`.
//!    Přijímají se i názvy sloupců originálu (`MayhemId` apod.).
//!
//! Bezpečnostní pravidla:
//!
//! - **Tokeny, session, přístupové kódy ani hesla se nikdy
//!   neimportují** (ze zdrojové DB se ani nečtou) a nikdy se
//!   nelogují; hráči se po importu přihlásí znovu.
//! - Bez výslovného `overwrite` se existující účet, neprázdné
//!   město ani avatar nepřepíše – jen se doplní chybějící.
//!   Přepsat jde jen účet se stejným MayhemId; kolize jména /
//!   e-mailu / UserId s **jiným** účtem se vždy přeskočí.
//! - Před skutečným importem se vytvoří záloha dat
//!   ([`crate::backup::BackupManager`]); bez zálohy se
//!   neimportuje. Města se ukládají atomicky přes
//!   [`crate::town_store::save_town`] po validaci LandMessage.
//! - Dry-run (náhled) nic nemění a vrátí report: počty účtů,
//!   měst, přátel a avatarů, konflikty a neplatné položky.
//! - Každý běh (i dry-run) se zapíše do audit logu bez
//!   citlivých dat (jen počty a název zálohy).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use base64::Engine;
use serde::Serialize;

use crate::avatar;
use crate::backup::BackupManager;
use crate::db::{Database, UserRecord};
use crate::town_store;

/// Strop počtu účtů v jednom importu (ochrana paměti/času).
pub const MAX_IMPORT_ACCOUNTS: usize = 100_000;
/// Strop počtu řádků přátel v jednom importu.
pub const MAX_IMPORT_FRIENDS: usize = 1_000_000;
/// Strop velikosti JSON exportu.
pub const MAX_EXPORT_BYTES: u64 = 256 * 1024 * 1024;
/// Kolik detailních řádků konfliktů/neplatných položek report nese.
const MAX_REPORT_DETAILS: usize = 100;

#[derive(Debug, Clone, Copy, Default)]
pub struct ImportOptions {
    /// Přepsat existující účet/město/avatar se stejným MayhemId.
    pub overwrite: bool,
}

/// Report náhledu i skutečného importu (JSON pro dashboard,
/// text pro CLI). Neobsahuje e-maily ani žádná tajemství.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportReport {
    /// `server-folder` nebo `json-export`.
    pub source_kind: String,
    pub dry_run: bool,
    pub overwrite: bool,
    pub accounts_total: usize,
    pub accounts_new: usize,
    pub accounts_update: usize,
    pub accounts_conflict: usize,
    pub accounts_invalid: usize,
    pub towns_total: usize,
    pub towns_new: usize,
    pub towns_overwrite: usize,
    pub towns_conflict: usize,
    pub towns_invalid: usize,
    pub friends_total: usize,
    pub friends_new: usize,
    pub friends_conflict: usize,
    pub friends_invalid: usize,
    pub avatars_total: usize,
    pub avatars_new: usize,
    pub avatars_overwrite: usize,
    pub avatars_conflict: usize,
    pub avatars_invalid: usize,
    /// Skutečně provedené změny (u dry-runu nuly).
    pub imported_accounts: usize,
    pub updated_accounts: usize,
    pub imported_towns: usize,
    pub imported_friends: usize,
    pub imported_avatars: usize,
    /// Název zálohy vytvořené před importem, pokud vznikla.
    pub backup_name: Option<String>,
    /// Detaily konfliktů (mayhemId + důvod, bez e-mailů).
    pub conflicts: Vec<String>,
    /// Detaily neplatných položek.
    pub invalid_items: Vec<String>,
    /// Chyby při provádění jednotlivých položek.
    pub errors: Vec<String>,
}

impl ImportReport {
    fn conflict(&mut self, detail: String) {
        if self.conflicts.len() < MAX_REPORT_DETAILS {
            self.conflicts.push(detail);
        }
    }
    fn invalid(&mut self, detail: String) {
        if self.invalid_items.len() < MAX_REPORT_DETAILS {
            self.invalid_items.push(detail);
        }
    }
    fn error(&mut self, detail: String) {
        if self.errors.len() < MAX_REPORT_DETAILS {
            self.errors.push(detail);
        }
    }
    /// Kolik změn by import provedl / provedl.
    pub fn planned_changes(&self) -> usize {
        self.accounts_new
            + self.accounts_update
            + self.towns_new
            + self.towns_overwrite
            + self.friends_new
            + self.avatars_new
            + self.avatars_overwrite
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("zdroj importu neexistuje: {0}")]
    SourceMissing(PathBuf),
    #[error(
        "ve zdroji není users.db ani JSON export (project-eden-export.json / export.json): {0}"
    )]
    SourceUnknown(PathBuf),
    #[error("zdroj importu nesmí být vlastní datový adresář serveru")]
    SourceIsTarget,
    #[error("zdrojová databáze nemá tabulku UserData")]
    NoUserTable,
    #[error(
        "příliš mnoho položek v importu (limit účtů {MAX_IMPORT_ACCOUNTS}, přátel {MAX_IMPORT_FRIENDS})"
    )]
    TooMany,
    #[error("JSON export je příliš velký (limit {MAX_EXPORT_BYTES} B)")]
    ExportTooLarge,
    #[error("neplatný JSON export: {0}")]
    BadJson(String),
    #[error("záloha před importem selhala, import neproběhl: {0}")]
    Backup(String),
    #[error("chyba databáze: {0}")]
    Db(#[from] crate::db::DbError),
    #[error("chyba čtení zdroje: {0}")]
    Io(#[from] std::io::Error),
    #[error("chyba zdrojové databáze: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Obsah města/avataru: ze složky cestou (čte se až při
/// validaci/zápisu, aby velký import nedržel vše v paměti),
/// z JSON exportu bajty.
enum Blob {
    File(PathBuf),
    Bytes(Vec<u8>),
}

impl Blob {
    fn read_capped(&self, cap: usize) -> Result<Vec<u8>, String> {
        match self {
            Blob::Bytes(bytes) => {
                if bytes.len() > cap {
                    Err(format!("{} B nad limitem {cap} B", bytes.len()))
                } else {
                    Ok(bytes.clone())
                }
            }
            Blob::File(path) => {
                let len = std::fs::metadata(path)
                    .map(|m| m.len())
                    .map_err(|e| e.to_string())?;
                if len > cap as u64 {
                    return Err(format!("{len} B nad limitem {cap} B"));
                }
                std::fs::read(path).map_err(|e| e.to_string())
            }
        }
    }
}

struct SourceAccount {
    mayhem_id: String,
    user_id: Option<i64>,
    user_name: Option<String>,
    user_email: Option<String>,
    user_cred: Option<i64>,
    last_played_time: Option<i64>,
    town: Option<Blob>,
    avatar: Option<Blob>,
}

struct SourceFriend {
    owner: String,
    friend: String,
    status: String,
    created_at: i64,
}

struct SourceData {
    kind: &'static str,
    accounts: Vec<SourceAccount>,
    friends: Vec<SourceFriend>,
    invalid: Vec<String>,
}

fn clean(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Kanonická cesta, pokud existuje (pro porovnání zdroj × cíl
/// a ochranu proti čtení mimo zdrojovou složku).
fn canonical(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok()
}

/// Načte zdroj (jen čtení). `data_directory` je cíl – zdroj
/// nesmí být on sám ani jeho podadresář/nadadresář s vlastní DB.
fn load_source(source: &Path, data_directory: &Path) -> Result<SourceData, ImportError> {
    if !source.exists() {
        return Err(ImportError::SourceMissing(source.to_owned()));
    }
    if let (Some(src), Some(dst)) = (canonical(source), canonical(data_directory))
        && (src == dst || src.starts_with(&dst) || dst.starts_with(&src))
    {
        // Výjimka: JSON export uložený vedle dat by spadl do
        // dst.starts_with(src) jen u nadadresáře; soubor exportu
        // uvnitř dat ale odmítáme taky – patří mimo data/.
        return Err(ImportError::SourceIsTarget);
    }
    if source.is_file() {
        return load_json_export(source);
    }
    // Složka serveru: data/users.db, nebo rovnou users.db.
    for (db_path, data_root) in [
        (source.join("data").join("users.db"), source.join("data")),
        (source.join("users.db"), source.to_owned()),
    ] {
        if db_path.is_file() {
            return load_server_folder(source, &db_path, &data_root);
        }
    }
    for name in ["project-eden-export.json", "export.json"] {
        let path = source.join(name);
        if path.is_file() {
            return load_json_export(&path);
        }
    }
    Err(ImportError::SourceUnknown(source.to_owned()))
}

/// Cesta uvnitř zdroje: kanonický soubor musí ležet pod
/// kanonickým kořenem zdroje (symlinky ven se nečtou).
fn inside_source(source_root: &Path, candidate: &Path) -> Option<PathBuf> {
    let root = canonical(source_root)?;
    let file = canonical(candidate)?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}

fn load_server_folder(
    source: &Path,
    db_path: &Path,
    data_root: &Path,
) -> Result<SourceData, ImportError> {
    // Read-only spojení: zdroj se nikdy nemění (ani WAL).
    let conn =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
    let columns = table_columns(&conn, "UserData")?;
    if columns.is_empty() {
        return Err(ImportError::NoUserTable);
    }
    // Jen necitlivé sloupce; tokeny/session/kódy se ani nečtou.
    let col = |name: &str| {
        if columns.contains(name) {
            name.to_owned()
        } else {
            "NULL".to_owned()
        }
    };
    let sql = format!(
        "SELECT {}, {}, {}, {}, {}, {}, {} FROM UserData",
        col("MayhemId"),
        col("UserId"),
        col("UserName"),
        col("UserEmail"),
        col("UserCred"),
        col("LandSavePath"),
        col("LastPlayedTime"),
    );
    let mut accounts = Vec::new();
    let mut invalid = Vec::new();
    {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })?;
        for row in rows {
            let (mayhem, user_id, name, email, cred, land_path, last_played) = row?;
            if accounts.len() >= MAX_IMPORT_ACCOUNTS {
                return Err(ImportError::TooMany);
            }
            let Some(mayhem_id) = clean(mayhem) else {
                invalid.push("účet bez MayhemId".to_owned());
                continue;
            };
            let town =
                town_file(source, data_root, &mayhem_id, land_path.as_deref()).map(Blob::File);
            let avatar = avatar_file(source, data_root, &mayhem_id).map(Blob::File);
            accounts.push(SourceAccount {
                mayhem_id,
                user_id,
                user_name: clean(name),
                user_email: clean(email),
                user_cred: cred,
                last_played_time: last_played,
                town,
                avatar,
            });
        }
    }
    let mut friends = Vec::new();
    if !table_columns(&conn, "Friends")?.is_empty() {
        let mut stmt =
            conn.prepare("SELECT ownerMayhemId, friendMayhemId, status, createdAt FROM Friends")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?;
        for row in rows {
            let (owner, friend, status, created_at) = row?;
            if friends.len() >= MAX_IMPORT_FRIENDS {
                return Err(ImportError::TooMany);
            }
            match (clean(owner), clean(friend)) {
                (Some(owner), Some(friend)) => friends.push(SourceFriend {
                    owner,
                    friend,
                    status: clean(status).unwrap_or_else(|| "accepted".to_owned()),
                    created_at: created_at.unwrap_or(0),
                }),
                _ => invalid.push("řádek přátel bez ID".to_owned()),
            }
        }
    }
    Ok(SourceData {
        kind: "server-folder",
        accounts,
        friends,
        invalid,
    })
}

fn table_columns(conn: &rusqlite::Connection, table: &str) -> Result<HashSet<String>, ImportError> {
    let mut stmt = conn.prepare(&format!("SELECT name FROM pragma_table_info('{table}')"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    let mut out = HashSet::new();
    for row in rows {
        out.insert(row?);
    }
    Ok(out)
}

fn town_file(
    source: &Path,
    data_root: &Path,
    mayhem_id: &str,
    land_save_path: Option<&str>,
) -> Option<PathBuf> {
    if avatar::safe_mayhem_id(mayhem_id) {
        // Interní jméno je `<mayhemId>.land`; zdroj z jiného
        // serveru může mít stejný raw LandMessage jako `.pb`.
        for extension in ["land", "pb"] {
            let standard = crate::mayhem_id::player_file(data_root, mayhem_id, extension)
                .unwrap_or_else(|| {
                    data_root
                        .join(mayhem_id)
                        .join(format!("{mayhem_id}.{extension}"))
                });
            if let Some(path) = inside_source(source, &standard) {
                return Some(path);
            }
        }
    }
    // LandSavePath z cizí DB je nedůvěryhodná: přijme se jen
    // soubor uvnitř zdrojové složky (relativní vůči zdroji
    // i datovému kořenu, absolutní jen pod zdrojem).
    let raw = clean(land_save_path.map(str::to_owned))?;
    let raw = raw.replace('\\', "/");
    let candidates = if Path::new(&raw).is_absolute() {
        vec![PathBuf::from(&raw)]
    } else {
        vec![source.join(&raw), data_root.join(&raw)]
    };
    candidates
        .iter()
        .find_map(|candidate| inside_source(source, candidate))
}

fn avatar_file(source: &Path, data_root: &Path, mayhem_id: &str) -> Option<PathBuf> {
    if !avatar::safe_mayhem_id(mayhem_id) {
        return None;
    }
    for ext in ["png", "jpg", "jpeg", "webp"] {
        let candidate = crate::mayhem_id::player_dir(data_root, mayhem_id)
            .unwrap_or_else(|| data_root.join(mayhem_id))
            .join(format!("avatar.{ext}"));
        if let Some(path) = inside_source(source, &candidate) {
            return Some(path);
        }
    }
    None
}

fn json_str(value: &serde_json::Value, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        value.get(name).and_then(|v| {
            v.as_str()
                .map(str::to_owned)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
    })
}

fn json_i64(value: &serde_json::Value, names: &[&str]) -> Option<i64> {
    names.iter().find_map(|name| {
        value.get(name).and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        })
    })
}

fn json_blob(
    value: &serde_json::Value,
    names: &[&str],
    cap: usize,
    invalid: &mut Vec<String>,
    mayhem_id: &str,
    what: &str,
) -> Option<Blob> {
    let encoded = json_str(value, names)?;
    match base64::engine::general_purpose::STANDARD.decode(encoded.trim()) {
        Ok(bytes) if bytes.len() <= cap => Some(Blob::Bytes(bytes)),
        Ok(bytes) => {
            invalid.push(format!(
                "{what} účtu {mayhem_id} je příliš velký ({} B)",
                bytes.len()
            ));
            None
        }
        Err(_) => {
            invalid.push(format!("{what} účtu {mayhem_id} není platné base64"));
            None
        }
    }
}

fn load_json_export(path: &Path) -> Result<SourceData, ImportError> {
    let len = std::fs::metadata(path)?.len();
    if len > MAX_EXPORT_BYTES {
        return Err(ImportError::ExportTooLarge);
    }
    let text = std::fs::read_to_string(path)?;
    let root: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| ImportError::BadJson(e.to_string()))?;
    let accounts_json = root
        .get("accounts")
        .or_else(|| root.get("users"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| ImportError::BadJson("chybí pole accounts".to_owned()))?;
    if accounts_json.len() > MAX_IMPORT_ACCOUNTS {
        return Err(ImportError::TooMany);
    }
    let mut accounts = Vec::new();
    let mut friends = Vec::new();
    let mut invalid = Vec::new();
    for entry in accounts_json {
        let Some(mayhem_id) = clean(json_str(entry, &["mayhem_id", "MayhemId", "mayhemId"])) else {
            invalid.push("účet bez MayhemId".to_owned());
            continue;
        };
        let town = json_blob(
            entry,
            &["town_base64", "land_base64"],
            town_store::MAX_TOWN_BYTES,
            &mut invalid,
            &mayhem_id,
            "město",
        );
        let avatar = json_blob(
            entry,
            &["avatar_base64"],
            avatar::MAX_AVATAR_BYTES,
            &mut invalid,
            &mayhem_id,
            "avatar",
        );
        if let Some(list) = entry.get("friends").and_then(|v| v.as_array()) {
            for friend in list {
                if let Some(friend_id) = friend
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| json_str(friend, &["mayhem_id", "MayhemId", "friend"]))
                {
                    friends.push(SourceFriend {
                        owner: mayhem_id.clone(),
                        friend: friend_id,
                        status: json_str(friend, &["status"])
                            .unwrap_or_else(|| "accepted".to_owned()),
                        created_at: json_i64(friend, &["created_at", "createdAt"]).unwrap_or(0),
                    });
                }
            }
        }
        accounts.push(SourceAccount {
            mayhem_id,
            user_id: json_i64(entry, &["user_id", "UserId", "userId"]),
            user_name: clean(json_str(entry, &["user_name", "UserName", "userName"])),
            user_email: clean(json_str(entry, &["user_email", "UserEmail", "userEmail"])),
            user_cred: json_i64(entry, &["user_cred", "UserCred"]),
            last_played_time: json_i64(entry, &["last_played_time", "LastPlayedTime"]),
            town,
            avatar,
        });
    }
    if let Some(list) = root.get("friends").and_then(|v| v.as_array()) {
        for entry in list {
            match (
                clean(json_str(
                    entry,
                    &["owner", "ownerMayhemId", "owner_mayhem_id"],
                )),
                clean(json_str(
                    entry,
                    &["friend", "friendMayhemId", "friend_mayhem_id"],
                )),
            ) {
                (Some(owner), Some(friend)) => friends.push(SourceFriend {
                    owner,
                    friend,
                    status: json_str(entry, &["status"]).unwrap_or_else(|| "accepted".to_owned()),
                    created_at: json_i64(entry, &["created_at", "createdAt"]).unwrap_or(0),
                }),
                _ => invalid.push("řádek přátel bez ID".to_owned()),
            }
        }
    }
    if friends.len() > MAX_IMPORT_FRIENDS {
        return Err(ImportError::TooMany);
    }
    Ok(SourceData {
        kind: "json-export",
        accounts,
        friends,
        invalid,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum AccountAction {
    New,
    Update,
    /// Účet existuje (stejné MayhemId), nepřepisuje se; chybějící
    /// město/avatar se i tak doplní.
    KeepExisting,
    /// Kolize s jiným účtem / duplicitní ve zdroji: přeskočit vše.
    Skip,
}

#[derive(Clone, Copy, PartialEq)]
enum BlobAction {
    None,
    New,
    Overwrite,
    Conflict,
    Invalid,
}

struct PlannedAccount {
    account: SourceAccount,
    action: AccountAction,
    town_action: BlobAction,
    avatar_action: BlobAction,
}

struct PlannedFriend {
    friend: SourceFriend,
    action: BlobAction, // New / Conflict / Invalid
}

fn target_town_path(data_directory: &Path, mayhem_id: &str) -> PathBuf {
    crate::mayhem_id::player_file(data_directory, mayhem_id, "land").unwrap_or_else(|| {
        data_directory
            .join(mayhem_id)
            .join(format!("{mayhem_id}.land"))
    })
}

fn existing_nonempty(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() > 0)
        .unwrap_or(false)
}

/// Náhled i provedení importu. Při `dry_run` se nic nemění
/// (kromě audit záznamu). Při provedení se před první změnou
/// vytvoří záloha přes `backups` (povinné, jinak chyba) a
/// města se ukládají atomicky přes town_store. `actor`/`role`
/// jdou do audit logu (CLI: `cli`/`system`).
#[allow(clippy::too_many_arguments)]
pub fn run_import(
    db: &Database,
    data_directory: &Path,
    backups: Option<&BackupManager>,
    source: &Path,
    options: ImportOptions,
    dry_run: bool,
    actor: &str,
    role: &str,
) -> Result<ImportReport, ImportError> {
    let data = load_source(source, data_directory)?;
    let mut report = ImportReport {
        source_kind: data.kind.to_owned(),
        dry_run,
        overwrite: options.overwrite,
        ..Default::default()
    };
    for item in &data.invalid {
        report.invalid(item.clone());
    }

    // --- Plán účtů, měst a avatarů ---
    let mut planned: Vec<PlannedAccount> = Vec::new();
    let mut seen_mayhem: HashSet<String> = HashSet::new();
    let mut seen_user_id: HashSet<i64> = HashSet::new();
    let mut seen_name: HashSet<String> = HashSet::new();
    let mut seen_email: HashSet<String> = HashSet::new();
    // MayhemId, které po importu budou existovat (pro přátele).
    let mut available: HashSet<String> = HashSet::new();

    for account in data.accounts {
        report.accounts_total += 1;
        let mayhem = account.mayhem_id.clone();
        let mut invalid_reason: Option<String> = None;
        if !avatar::safe_mayhem_id(&mayhem) {
            invalid_reason = Some(format!("neplatné MayhemId {mayhem:?}"));
        } else if account.user_id.is_none_or(|id| id <= 0) {
            invalid_reason = Some(format!("účet {mayhem} bez platného UserId"));
        } else if account
            .user_email
            .as_deref()
            .is_some_and(|email| !email.contains('@'))
        {
            invalid_reason = Some(format!("účet {mayhem} má neplatný e-mail"));
        } else if !seen_mayhem.insert(mayhem.clone()) {
            invalid_reason = Some(format!("duplicitní MayhemId {mayhem} ve zdroji"));
        } else if let Some(user_id) = account.user_id
            && !seen_user_id.insert(user_id)
        {
            invalid_reason = Some(format!("duplicitní UserId u účtu {mayhem} ve zdroji"));
        } else if let Some(name) = &account.user_name
            && !seen_name.insert(name.to_lowercase())
        {
            invalid_reason = Some(format!("duplicitní jméno u účtu {mayhem} ve zdroji"));
        } else if let Some(email) = &account.user_email
            && !seen_email.insert(email.to_lowercase())
        {
            invalid_reason = Some(format!("duplicitní e-mail u účtu {mayhem} ve zdroji"));
        }
        if let Some(reason) = invalid_reason {
            report.accounts_invalid += 1;
            report.invalid(reason);
            if account.town.is_some() {
                report.towns_total += 1;
                report.towns_invalid += 1;
            }
            if account.avatar.is_some() {
                report.avatars_total += 1;
                report.avatars_invalid += 1;
            }
            continue;
        }

        let existing = db.user_by_mayhem_id(&mayhem)?;
        // Kolize s jiným účtem (jiné MayhemId) se nikdy nepřepisuje.
        let mut foreign_conflict: Option<&str> = None;
        if let Some(user_id) = account.user_id
            && let Some(other) = db.user_by_user_id(&user_id.to_string())?
            && other.mayhem_id.as_deref() != Some(mayhem.as_str())
        {
            foreign_conflict = Some("UserId patří jinému účtu");
        }
        if foreign_conflict.is_none()
            && let Some(name) = &account.user_name
            && let Some(other) = db.user_by_username(name)?
            && other.mayhem_id.as_deref() != Some(mayhem.as_str())
        {
            foreign_conflict = Some("jméno patří jinému účtu");
        }
        if foreign_conflict.is_none()
            && let Some(email) = &account.user_email
            && let Some(other) = db.user_by_email(email)?
            && other.mayhem_id.as_deref() != Some(mayhem.as_str())
        {
            foreign_conflict = Some("e-mail patří jinému účtu");
        }

        let action = if let Some(reason) = foreign_conflict {
            report.accounts_conflict += 1;
            report.conflict(format!("účet {mayhem}: {reason}"));
            AccountAction::Skip
        } else if existing.is_some() {
            if options.overwrite {
                report.accounts_update += 1;
                AccountAction::Update
            } else {
                report.accounts_conflict += 1;
                report.conflict(format!("účet {mayhem} už existuje"));
                AccountAction::KeepExisting
            }
        } else {
            report.accounts_new += 1;
            AccountAction::New
        };
        if action != AccountAction::Skip {
            available.insert(mayhem.clone());
        }

        // Město
        let town_action = match &account.town {
            None => BlobAction::None,
            Some(blob) => {
                report.towns_total += 1;
                if action == AccountAction::Skip {
                    report.towns_conflict += 1;
                    BlobAction::Conflict
                } else {
                    match blob.read_capped(town_store::MAX_TOWN_BYTES) {
                        Ok(bytes) if !bytes.is_empty() => match town_store::validate_town(&bytes) {
                            Ok(_) => {
                                if existing_nonempty(&target_town_path(data_directory, &mayhem)) {
                                    if options.overwrite {
                                        report.towns_overwrite += 1;
                                        BlobAction::Overwrite
                                    } else {
                                        report.towns_conflict += 1;
                                        report.conflict(format!("město účtu {mayhem} už existuje"));
                                        BlobAction::Conflict
                                    }
                                } else {
                                    report.towns_new += 1;
                                    BlobAction::New
                                }
                            }
                            Err(err) => {
                                report.towns_invalid += 1;
                                report.invalid(format!("město účtu {mayhem}: {err}"));
                                BlobAction::Invalid
                            }
                        },
                        Ok(_) => {
                            report.towns_invalid += 1;
                            report.invalid(format!("město účtu {mayhem} je prázdné"));
                            BlobAction::Invalid
                        }
                        Err(err) => {
                            report.towns_invalid += 1;
                            report.invalid(format!("město účtu {mayhem}: {err}"));
                            BlobAction::Invalid
                        }
                    }
                }
            }
        };

        // Avatar
        let avatar_action = match &account.avatar {
            None => BlobAction::None,
            Some(blob) => {
                report.avatars_total += 1;
                if action == AccountAction::Skip {
                    report.avatars_conflict += 1;
                    BlobAction::Conflict
                } else {
                    match blob.read_capped(avatar::MAX_AVATAR_BYTES) {
                        Ok(bytes) if avatar::detect_kind(&bytes).is_some() => {
                            if avatar::has_avatar(data_directory, &mayhem) {
                                if options.overwrite {
                                    report.avatars_overwrite += 1;
                                    BlobAction::Overwrite
                                } else {
                                    report.avatars_conflict += 1;
                                    report.conflict(format!("avatar účtu {mayhem} už existuje"));
                                    BlobAction::Conflict
                                }
                            } else {
                                report.avatars_new += 1;
                                BlobAction::New
                            }
                        }
                        Ok(_) => {
                            report.avatars_invalid += 1;
                            report.invalid(format!("avatar účtu {mayhem} není PNG/JPEG/WebP"));
                            BlobAction::Invalid
                        }
                        Err(err) => {
                            report.avatars_invalid += 1;
                            report.invalid(format!("avatar účtu {mayhem}: {err}"));
                            BlobAction::Invalid
                        }
                    }
                }
            }
        };

        planned.push(PlannedAccount {
            account,
            action,
            town_action,
            avatar_action,
        });
    }

    // --- Plán přátel ---
    let mut planned_friends: Vec<PlannedFriend> = Vec::new();
    let mut seen_friends: HashSet<(String, String)> = HashSet::new();
    for friend in data.friends {
        report.friends_total += 1;
        let status = friend.status.to_lowercase();
        let mut action = BlobAction::New;
        if !avatar::safe_mayhem_id(&friend.owner)
            || !avatar::safe_mayhem_id(&friend.friend)
            || friend.owner == friend.friend
        {
            report.friends_invalid += 1;
            report.invalid(format!(
                "neplatný řádek přátel {} → {}",
                friend.owner, friend.friend
            ));
            action = BlobAction::Invalid;
        } else if status != "accepted" && status != "pending" {
            report.friends_invalid += 1;
            report.invalid(format!(
                "přátelé {} → {}: neznámý status {status:?}",
                friend.owner, friend.friend
            ));
            action = BlobAction::Invalid;
        } else if !seen_friends.insert((friend.owner.clone(), friend.friend.clone())) {
            report.friends_conflict += 1;
            action = BlobAction::Conflict;
        } else {
            // Oba účty musí po importu existovat (nové, ponechané,
            // nebo už v databázi mimo zdroj).
            let owner_ok =
                available.contains(&friend.owner) || db.user_by_mayhem_id(&friend.owner)?.is_some();
            let friend_ok = available.contains(&friend.friend)
                || db.user_by_mayhem_id(&friend.friend)?.is_some();
            if !owner_ok || !friend_ok {
                report.friends_invalid += 1;
                report.invalid(format!(
                    "přátelé {} → {}: účet ve zdroji ani v databázi neexistuje",
                    friend.owner, friend.friend
                ));
                action = BlobAction::Invalid;
            } else if db.friend_status(&friend.owner, &friend.friend)?.is_some() {
                report.friends_conflict += 1;
                action = BlobAction::Conflict;
            } else if let Some(reverse) = db.friend_status(&friend.friend, &friend.owner)?
                && reverse != status
            {
                report.friends_conflict += 1;
                report.conflict(format!(
                    "přátelé {} → {}: opačný směr má status {reverse}",
                    friend.owner, friend.friend
                ));
                action = BlobAction::Conflict;
            } else {
                report.friends_new += 1;
            }
        }
        planned_friends.push(PlannedFriend {
            friend: SourceFriend { status, ..friend },
            action,
        });
    }

    if dry_run {
        audit_import(db, actor, role, "import_dry_run", &report);
        return Ok(report);
    }

    // --- Provedení: nejdřív záloha, pak změny ---
    if report.planned_changes() > 0 {
        let Some(backups) = backups else {
            return Err(ImportError::Backup("chybí správce záloh".to_owned()));
        };
        std::fs::create_dir_all(data_directory)?;
        db.checkpoint()
            .map_err(|e| ImportError::Backup(e.to_string()))?;
        let backup = backups
            .create_backup("pre-import")
            .map_err(|e| ImportError::Backup(e.to_string()))?;
        report.backup_name = Some(backup.name);
    }

    for item in &planned {
        let account = &item.account;
        let mayhem = &account.mayhem_id;
        match item.action {
            AccountAction::Skip => continue,
            AccountAction::New => {
                let town_path = target_town_path(data_directory, mayhem);
                let record = UserRecord {
                    mayhem_id: Some(mayhem.clone()),
                    user_id: account.user_id,
                    user_name: account.user_name.clone(),
                    user_email: account.user_email.clone(),
                    user_cred: account.user_cred,
                    // Tokeny/session/kódy se záměrně neimportují.
                    land_save_path: Some(town_path.to_string_lossy().into_owned()),
                    last_played_time: account.last_played_time,
                    ..Default::default()
                };
                match db.insert_user(&record) {
                    Ok(()) => report.imported_accounts += 1,
                    Err(err) => {
                        report.error(format!("účet {mayhem}: {err}"));
                        continue;
                    }
                }
            }
            AccountAction::Update => {
                match db.update_imported_user(
                    mayhem,
                    account.user_name.as_deref(),
                    account.user_email.as_deref(),
                    account.user_cred,
                    account.last_played_time,
                ) {
                    Ok(_) => report.updated_accounts += 1,
                    Err(err) => report.error(format!("účet {mayhem}: {err}")),
                }
            }
            AccountAction::KeepExisting => {}
        }

        if matches!(item.town_action, BlobAction::New | BlobAction::Overwrite)
            && let Some(blob) = &account.town
        {
            let target = target_town_path(data_directory, mayhem);
            // Pojistka proti souběhu: bez overwrite mezitím vzniklé
            // neprázdné město nepřepisovat.
            if item.town_action == BlobAction::New && existing_nonempty(&target) {
                report.conflict(format!("město účtu {mayhem} mezitím vzniklo"));
            } else {
                match blob.read_capped(town_store::MAX_TOWN_BYTES) {
                    Ok(bytes) => {
                        // Karanténa poškozeného současného města
                        // (dávka 6); když selže, město se nepřepíše.
                        if let Err(err) =
                            crate::town_safety::quarantine_unparseable_current(&target, "import")
                        {
                            report.error(format!(
                                "město účtu {mayhem}: karanténa poškozeného města selhala: {err}"
                            ));
                            continue;
                        }
                        // Původní město navíc vedle sebe jako .bak.
                        let _ = crate::town_backup::backup_town_file(&target, 5, 30);
                        match town_store::save_town(&target, &bytes) {
                            Ok(_) => {
                                report.imported_towns += 1;
                                let _ = db.update_land_save_path(mayhem, &target.to_string_lossy());
                            }
                            Err(err) => report.error(format!("město účtu {mayhem}: {err}")),
                        }
                    }
                    Err(err) => report.error(format!("město účtu {mayhem}: {err}")),
                }
            }
        }

        if matches!(item.avatar_action, BlobAction::New | BlobAction::Overwrite)
            && let Some(blob) = &account.avatar
        {
            if item.avatar_action == BlobAction::New && avatar::has_avatar(data_directory, mayhem) {
                report.conflict(format!("avatar účtu {mayhem} mezitím vznikl"));
            } else {
                match blob.read_capped(avatar::MAX_AVATAR_BYTES) {
                    Ok(bytes) => match avatar::store_avatar(data_directory, mayhem, &bytes) {
                        Ok(_) => report.imported_avatars += 1,
                        Err(err) => report.error(format!("avatar účtu {mayhem}: {err}")),
                    },
                    Err(err) => report.error(format!("avatar účtu {mayhem}: {err}")),
                }
            }
        }
    }

    for item in &planned_friends {
        if item.action != BlobAction::New {
            continue;
        }
        let friend = &item.friend;
        // Účty mohly při importu selhat – pak řádek přeskočit.
        let both_exist = matches!(db.user_by_mayhem_id(&friend.owner), Ok(Some(_)))
            && matches!(db.user_by_mayhem_id(&friend.friend), Ok(Some(_)));
        if !both_exist {
            report.error(format!(
                "přátelé {} → {}: účet po importu chybí",
                friend.owner, friend.friend
            ));
            continue;
        }
        match db.insert_friend(
            &friend.owner,
            &friend.friend,
            &friend.status,
            friend.created_at,
        ) {
            Ok(()) => report.imported_friends += 1,
            Err(err) => report.error(format!(
                "přátelé {} → {}: {err}",
                friend.owner, friend.friend
            )),
        }
    }

    audit_import(db, actor, role, "import_apply", &report);
    tracing::info!(
        accounts = report.imported_accounts,
        updated = report.updated_accounts,
        towns = report.imported_towns,
        friends = report.imported_friends,
        avatars = report.imported_avatars,
        conflicts = report.accounts_conflict
            + report.towns_conflict
            + report.friends_conflict
            + report.avatars_conflict,
        "import z jiného serveru dokončen"
    );
    Ok(report)
}

fn audit_import(db: &Database, actor: &str, role: &str, action: &str, report: &ImportReport) {
    let detail = format!(
        "source={} overwrite={} accounts={}/{} towns={} friends={} avatars={} conflicts={} invalid={} backup={}",
        report.source_kind,
        report.overwrite,
        report.imported_accounts,
        report.updated_accounts,
        report.imported_towns,
        report.imported_friends,
        report.imported_avatars,
        report.accounts_conflict
            + report.towns_conflict
            + report.friends_conflict
            + report.avatars_conflict,
        report.accounts_invalid
            + report.towns_invalid
            + report.friends_invalid
            + report.avatars_invalid,
        report.backup_name.as_deref().unwrap_or("-"),
    );
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if let Err(err) = db.insert_audit_log(actor, role, action, &detail, now) {
        tracing::error!(%err, action, "zápis audit logu importu selhal");
    }
}

/// Textový report pro CLI.
pub fn render_report(report: &ImportReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "{} importu ze zdroje {} (overwrite: {}):\n",
        if report.dry_run {
            "Náhled"
        } else {
            "Výsledek"
        },
        report.source_kind,
        if report.overwrite { "ano" } else { "ne" },
    ));
    out.push_str(&format!(
        "  účty:    {} celkem, {} nových, {} k přepsání, {} konfliktů, {} neplatných\n",
        report.accounts_total,
        report.accounts_new,
        report.accounts_update,
        report.accounts_conflict,
        report.accounts_invalid,
    ));
    out.push_str(&format!(
        "  města:   {} celkem, {} nových, {} k přepsání, {} konfliktů, {} neplatných\n",
        report.towns_total,
        report.towns_new,
        report.towns_overwrite,
        report.towns_conflict,
        report.towns_invalid,
    ));
    out.push_str(&format!(
        "  přátelé: {} celkem, {} nových, {} konfliktů, {} neplatných\n",
        report.friends_total, report.friends_new, report.friends_conflict, report.friends_invalid,
    ));
    out.push_str(&format!(
        "  avatary: {} celkem, {} nových, {} k přepsání, {} konfliktů, {} neplatných\n",
        report.avatars_total,
        report.avatars_new,
        report.avatars_overwrite,
        report.avatars_conflict,
        report.avatars_invalid,
    ));
    if !report.dry_run {
        out.push_str(&format!(
            "  provedeno: {} účtů, {} přepsaných účtů, {} měst, {} přátel, {} avatarů\n",
            report.imported_accounts,
            report.updated_accounts,
            report.imported_towns,
            report.imported_friends,
            report.imported_avatars,
        ));
        if let Some(backup) = &report.backup_name {
            out.push_str(&format!("  záloha před importem: {backup}\n"));
        }
    }
    for conflict in &report.conflicts {
        out.push_str(&format!("  konflikt: {conflict}\n"));
    }
    for invalid in &report.invalid_items {
        out.push_str(&format!("  neplatné: {invalid}\n"));
    }
    for error in &report.errors {
        out.push_str(&format!("  chyba: {error}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-import-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn town_bytes(level: u32) -> Vec<u8> {
        crate::proto::data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(crate::proto::data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    fn png_bytes() -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        bytes.extend_from_slice(&[0u8; 32]);
        bytes
    }

    /// Vzorová kopie „normal“ serveru: data/users.db + města/avatary.
    fn make_source(root: &Path) {
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let db = Database::open(&data.join("users.db")).unwrap();
        for (mayhem, user_id, name, email) in [
            ("111", 1001, "homer", "homer@example.com"),
            ("222", 1002, "marge", "marge@example.com"),
            ("333", 1003, "bart", "bart@example.com"),
        ] {
            db.insert_user(&UserRecord {
                mayhem_id: Some(mayhem.to_owned()),
                user_id: Some(user_id),
                user_name: Some(name.to_owned()),
                user_email: Some(email.to_owned()),
                user_access_token: Some(format!("secret-token-{mayhem}")),
                ..Default::default()
            })
            .unwrap();
            let dir = data.join(mayhem);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{mayhem}.land")), town_bytes(5)).unwrap();
        }
        // Poškozené město barta a avatar homera.
        std::fs::write(data.join("333").join("333.land"), [0x3a, 0xff, 0xff, 0x03]).unwrap();
        std::fs::write(data.join("111").join("avatar.png"), png_bytes()).unwrap();
        db.insert_friend("111", "222", "accepted", 100).unwrap();
        db.insert_friend("222", "111", "accepted", 100).unwrap();
        db.insert_friend("111", "999", "accepted", 100).unwrap();
        db.checkpoint().unwrap();
    }

    fn target(root: &Path) -> (Database, PathBuf, BackupManager) {
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let db = Database::open(&data.join("users.db")).unwrap();
        let backups = BackupManager::new(data.clone(), root.join("backups"), 10, 0);
        (db, data, backups)
    }

    #[test]
    fn dry_run_reports_without_changes() {
        let src = temp_dir("src");
        make_source(&src);
        let dst = temp_dir("dst");
        let (db, data, backups) = target(&dst);
        // Existující účet 222 s vlastním městem = konflikt.
        db.insert_user(&UserRecord {
            mayhem_id: Some("222".to_owned()),
            user_id: Some(2002),
            user_name: Some("marge2".to_owned()),
            ..Default::default()
        })
        .unwrap();
        let town = target_town_path(&data, "222");
        town_store::save_town(&town, &town_bytes(9)).unwrap();

        let report = run_import(
            &db,
            &data,
            Some(&backups),
            &src,
            ImportOptions::default(),
            true,
            "cli",
            "system",
        )
        .unwrap();
        assert_eq!(report.source_kind, "server-folder");
        assert_eq!(report.accounts_total, 3);
        assert_eq!(report.accounts_new, 2);
        assert_eq!(report.accounts_conflict, 1);
        assert_eq!(report.towns_total, 3);
        assert_eq!(report.towns_new, 1);
        assert_eq!(report.towns_conflict, 1);
        assert_eq!(report.towns_invalid, 1);
        assert_eq!(report.friends_total, 3);
        assert_eq!(report.friends_new, 2);
        assert_eq!(report.friends_invalid, 1);
        assert_eq!(report.avatars_total, 1);
        assert_eq!(report.avatars_new, 1);
        // Nic se nezměnilo a žádná záloha nevznikla.
        assert_eq!(db.user_count().unwrap(), 1);
        assert!(backups.list_backups().is_empty());
        assert!(!target_town_path(&data, "111").exists());
        // Audit záznam dry-runu bez tajemství.
        let audit = db.list_audit_log(10).unwrap();
        assert_eq!(audit[0].action, "import_dry_run");
        assert!(!audit[0].detail.contains("secret"));
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn import_applies_with_backup_and_skips_conflicts() {
        let src = temp_dir("src");
        make_source(&src);
        let dst = temp_dir("dst");
        let (db, data, backups) = target(&dst);
        db.insert_user(&UserRecord {
            mayhem_id: Some("222".to_owned()),
            user_id: Some(2002),
            user_name: Some("marge2".to_owned()),
            ..Default::default()
        })
        .unwrap();
        let existing_town = town_bytes(9);
        town_store::save_town(&target_town_path(&data, "222"), &existing_town).unwrap();

        let report = run_import(
            &db,
            &data,
            Some(&backups),
            &src,
            ImportOptions::default(),
            false,
            "cli",
            "system",
        )
        .unwrap();
        assert_eq!(report.imported_accounts, 2);
        assert_eq!(report.imported_towns, 1);
        assert_eq!(report.imported_friends, 2);
        assert_eq!(report.imported_avatars, 1);
        assert!(report.backup_name.is_some());
        assert_eq!(backups.list_backups().len(), 1);
        // Existující účet i město beze změny, token se neimportoval.
        let marge = db.user_by_mayhem_id("222").unwrap().unwrap();
        assert_eq!(marge.user_name.as_deref(), Some("marge2"));
        assert_eq!(
            std::fs::read(target_town_path(&data, "222")).unwrap(),
            existing_town
        );
        let homer = db.user_by_mayhem_id("111").unwrap().unwrap();
        assert_eq!(homer.user_access_token, None);
        assert_eq!(
            std::fs::read(target_town_path(&data, "111")).unwrap(),
            town_bytes(5)
        );
        assert!(avatar::has_avatar(&data, "111"));
        assert_eq!(
            db.friend_status("111", "222").unwrap().as_deref(),
            Some("accepted")
        );
        let audit = db.list_audit_log(10).unwrap();
        assert_eq!(audit[0].action, "import_apply");
        // Zdroj zůstal nedotčený.
        assert!(src.join("data").join("users.db").is_file());
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn overwrite_replaces_same_mayhem_only() {
        let src = temp_dir("src");
        make_source(&src);
        let dst = temp_dir("dst");
        let (db, data, backups) = target(&dst);
        db.insert_user(&UserRecord {
            mayhem_id: Some("222".to_owned()),
            user_id: Some(2002),
            user_name: Some("marge2".to_owned()),
            ..Default::default()
        })
        .unwrap();
        town_store::save_town(&target_town_path(&data, "222"), &town_bytes(9)).unwrap();
        // Cizí účet se jménem barta: kolize se nepřepíše ani s overwrite.
        db.insert_user(&UserRecord {
            mayhem_id: Some("777".to_owned()),
            user_id: Some(2007),
            user_name: Some("bart".to_owned()),
            ..Default::default()
        })
        .unwrap();

        let report = run_import(
            &db,
            &data,
            Some(&backups),
            &src,
            ImportOptions { overwrite: true },
            false,
            "cli",
            "system",
        )
        .unwrap();
        assert_eq!(report.updated_accounts, 1);
        assert_eq!(report.accounts_conflict, 1);
        let marge = db.user_by_mayhem_id("222").unwrap().unwrap();
        assert_eq!(marge.user_name.as_deref(), Some("marge"));
        assert_eq!(
            std::fs::read(target_town_path(&data, "222")).unwrap(),
            town_bytes(5)
        );
        assert!(db.user_by_mayhem_id("333").unwrap().is_none());
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn json_export_import_and_invalid_items() {
        let src = temp_dir("json");
        let export = serde_json::json!({
            "accounts": [
                {"mayhem_id": "111", "user_id": 1001, "user_name": "homer",
                 "town_base64": base64::engine::general_purpose::STANDARD.encode(town_bytes(3)),
                 "avatar_base64": base64::engine::general_purpose::STANDARD.encode(png_bytes()),
                 "friends": ["222"]},
                {"mayhem_id": "222", "user_id": 1002, "user_name": "marge"},
                {"mayhem_id": "../evil", "user_id": 1003},
                {"user_id": 1004}
            ],
            "friends": [{"owner": "222", "friend": "111", "status": "accepted"}]
        });
        let path = src.join("export.json");
        std::fs::write(&path, export.to_string()).unwrap();
        let dst = temp_dir("dst");
        let (db, data, backups) = target(&dst);

        let report = run_import(
            &db,
            &data,
            Some(&backups),
            &path,
            ImportOptions::default(),
            false,
            "cli",
            "system",
        )
        .unwrap();
        assert_eq!(report.source_kind, "json-export");
        assert_eq!(report.accounts_total, 3);
        assert_eq!(report.accounts_invalid, 1);
        assert_eq!(report.imported_accounts, 2);
        assert_eq!(report.imported_towns, 1);
        assert_eq!(report.imported_avatars, 1);
        assert_eq!(report.imported_friends, 2);
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }

    #[test]
    fn source_must_not_be_target_and_backup_required() {
        let dst = temp_dir("dst");
        let (db, data, _backups) = target(&dst);
        let err = run_import(
            &db,
            &data,
            None,
            &data,
            ImportOptions::default(),
            true,
            "cli",
            "system",
        )
        .unwrap_err();
        assert!(matches!(err, ImportError::SourceIsTarget));

        let src = temp_dir("src");
        make_source(&src);
        let err = run_import(
            &db,
            &data,
            None,
            &src,
            ImportOptions::default(),
            false,
            "cli",
            "system",
        )
        .unwrap_err();
        assert!(matches!(err, ImportError::Backup(_)));
        assert_eq!(db.user_count().unwrap(), 0);
        std::fs::remove_dir_all(&src).ok();
        std::fs::remove_dir_all(&dst).ok();
    }
}
