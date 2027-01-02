//! Databáze uživatelů (SQLite).
//!
//! Náhrada za `src/lib/db.js` + inicializaci v `setup.js` originálu.
//! Schéma tabulek `UserData` a `Friends` i indexy jsou záměrně totožné,
//! aby šla použít existující `users.db`. Místo sqlx je zvolen rusqlite:
//! jedna vestavěná databáze, synchronní API obalené `Mutex`em a volané
//! přes `spawn_blocking` je pro tento server jednodušší a bez nutnosti
//! mít při kompilaci dostupnou databázi pro kontrolu dotazů.
//!
//! Dávka 5 přidává volitelný čtecí pool (`db_read_pool_size`,
//! výchozí 2, 0 = vypnutý): čistě čtecí dotazy (viz `read_lock`)
//! pak běží přes dodatečná read-only spojení a nečekají na
//! mutex hlavního spojení během zápisu. WAL režim (už
//! z originálu) znamená, že čtenáři zapisujícího neblokují
//! a naopak. Zápisy, transakce a SQL konzole jdou dál jen
//! přes hlavní spojení, disk zůstává zdrojem pravdy a pool
//! nic necachuje – každý dotaz čte aktuální stav z WAL.
//! Jestli pool zapnout, ukážou metriky `db_lock_wait_ms`
//! a `db_read_queries_total` v `/metrics`.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::{Connection, OptionalExtension, params};

use crate::admin_auth::AdminRole;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("chyba databáze: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("nelze vytvořit datový adresář {path}: {source}")]
    CreateDir {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Záznam hráče pro migraci adresáře
/// (`<email>--<mayhemId>`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerFolderRecord {
    pub mayhem_id: String,
    pub email: Option<String>,
    pub land_save_path: Option<String>,
    pub currency_save_path: Option<String>,
}

/// Jeden řádek tabulky `UserData` (sloupce jako v originálu).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserRecord {
    pub mayhem_id: Option<String>,
    pub user_id: Option<i64>,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
    pub user_cred: Option<i64>,
    pub user_access_token: Option<String>,
    pub user_access_code: Option<String>,
    pub user_refresh_token: Option<String>,
    pub session_id: Option<String>,
    pub session_key: Option<String>,
    pub whole_land_token: Option<String>,
    pub land_save_path: Option<String>,
    pub currency_save_path: Option<String>,
    pub advertising_id: Option<String>,
    pub last_played_time: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationCodeResult {
    Valid,
    Invalid,
    Missing,
    Expired,
    TooManyAttempts,
}

/// Výsledek externího ověření kódu (TSTO `validateCode`)
/// pro dokončení rezervovaného pokusu v DB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalVerificationOutcome {
    Valid,
    Invalid,
    /// Volání selhalo (síť/odpověď) – pokus se vrátí.
    Rollback,
}

/// Escapuje LIKE vzor pro `ESCAPE '\\'`: `%`, `_` i `\\`
/// ze vstupu ztrácí zástupný význam.
pub fn escape_like_pattern(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strop čtecího poolu; víc spojení pro jeden herní server
/// nedává smysl a každé drží vlastní page cache.
pub const MAX_DB_READ_POOL_SIZE: u32 = 16;

pub struct Database {
    conn: Mutex<Connection>,
    /// Read-only spojení čtecího poolu (dávka 5); prázdné =
    /// pool vypnutý a čtení jde přes hlavní spojení.
    read_pool: Vec<Mutex<Connection>>,
    /// Round-robin výběr spojení z poolu.
    read_counter: AtomicUsize,
    /// Cesta k souboru databáze (None = v paměti); pro reopen
    /// po obnově zálohy, kdy se soubor na disku vymění.
    path: Option<PathBuf>,
}

/// Guard čtecího dotazu: buď hlavní spojení (pool vypnutý),
/// nebo jedno spojení z poolu. Deref na `Connection`, takže
/// čtecí metody vypadají stejně jako dřív.
pub enum DbReadGuard<'a> {
    Main(std::sync::MutexGuard<'a, Connection>),
    Pooled(std::sync::MutexGuard<'a, Connection>),
}

impl std::ops::Deref for DbReadGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        match self {
            DbReadGuard::Main(guard) | DbReadGuard::Pooled(guard) => guard,
        }
    }
}

impl Database {
    /// Otevře (a případně vytvoří) databázi, nastaví pragmy jako originál
    /// a zajistí schéma. Volat mimo async kontext nebo přes `spawn_blocking`.
    pub fn open(path: &Path) -> Result<Self, DbError> {
        Self::open_with_read_pool(path, 0)
    }

    /// Jako [`Self::open`], navíc s čtecím poolem o
    /// `read_pool_size` read-only spojeních (0 = vypnutý,
    /// strop [`MAX_DB_READ_POOL_SIZE`]). Když se pool
    /// nepodaří otevřít, server běží dál bez něj (jen
    /// varování v logu) – výkonová volba nesmí shodit start.
    pub fn open_with_read_pool(path: &Path, read_pool_size: u32) -> Result<Self, DbError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|source| DbError::CreateDir {
                path: parent.to_owned(),
                source,
            })?;
        }
        let conn = Connection::open(path)?;
        let mut db = Self::init(conn, Some(path.to_owned()))?;
        db.read_pool = Self::open_read_pool(path, read_pool_size);
        // Recorder musí běžet dřív, jinak se gauge ztratí
        // (databáze se otevírá před startem HTTP vrstvy).
        crate::metrics::handle();
        metrics::gauge!("db_read_pool_size").set(db.read_pool.len() as f64);
        Ok(db)
    }

    /// Otevře read-only spojení poolu. Hlavní spojení už
    /// běží a databáze je ve WAL, takže read-only otevření
    /// vidí aktuální data včetně WAL. `query_only` je
    /// pojistka navíc: přes pool se nikdy nezapíše, i kdyby
    /// čtecí metoda omylem obsahovala zápis.
    fn open_read_pool(path: &Path, size: u32) -> Vec<Mutex<Connection>> {
        let size = size.min(MAX_DB_READ_POOL_SIZE);
        let mut pool = Vec::new();
        for _ in 0..size {
            let opened = Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .and_then(|conn| {
                conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
                conn.execute_batch(
                    "PRAGMA query_only = ON;
                     PRAGMA cache_size = -16000;
                     PRAGMA temp_store = MEMORY;
                     PRAGMA mmap_size = 30000000;",
                )?;
                Ok(conn)
            });
            match opened {
                Ok(conn) => pool.push(Mutex::new(conn)),
                Err(err) => {
                    tracing::warn!(
                        %err,
                        opened = pool.len(),
                        requested = size,
                        "čtecí pool SQLite se nepodařilo celý otevřít, pokračuji s otevřenou částí"
                    );
                    break;
                }
            }
        }
        if !pool.is_empty() {
            tracing::info!(
                size = pool.len(),
                "čtecí pool SQLite zapnutý (WAL, read-only)"
            );
        }
        pool
    }

    /// Počet spojení čtecího poolu (0 = vypnutý).
    pub fn read_pool_size(&self) -> usize {
        self.read_pool.len()
    }

    /// Databáze v paměti – pro testy.
    pub fn open_in_memory() -> Result<Self, DbError> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, path: Option<PathBuf>) -> Result<Self, DbError> {
        Self::setup(&conn, path.as_deref())?;
        Ok(Self {
            conn: Mutex::new(conn),
            read_pool: Vec::new(),
            read_counter: AtomicUsize::new(0),
            path,
        })
    }

    fn setup(conn: &Connection, path: Option<&Path>) -> Result<(), DbError> {
        conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
        // Stejné pragmy jako db.js originálu.
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -64000;
             PRAGMA temp_store = MEMORY;
             PRAGMA mmap_size = 30000000;
             PRAGMA foreign_keys = ON;",
        )?;
        conn.execute_batch(SCHEMA)?;
        // Migrace pro starší databáze bez LastPlayedTime (jako setup.js).
        let has_column: bool = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('UserData') WHERE name = 'LastPlayedTime'",
            [],
            |row| row.get::<_, i64>(0),
        )? > 0;
        if !has_column {
            conn.execute_batch("ALTER TABLE UserData ADD COLUMN LastPlayedTime INTEGER;")?;
        }
        // Datum vzniku účtu pro statistiky nových účtů. Starší
        // databáze ho nemají – zůstane NULL (neznámé) a statistiky
        // takové účty do nových nepočítají.
        let has_created_at: bool = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('UserData') WHERE name = 'CreatedAt'",
            [],
            |row| row.get::<_, i64>(0),
        )? > 0;
        if !has_created_at {
            conn.execute_batch("ALTER TABLE UserData ADD COLUMN CreatedAt INTEGER;")?;
        }
        // Více admin účtů s rolemi: starší databáze mají
        // AdminAccount bez role/pozvánky a audit bez role
        // aktéra. Migrace je aditivní – stávající účet dostane
        // výchozí roli `admin` (je to první admin) a funguje dál
        // beze změny hesla i 2FA.
        for (table, column, ddl) in [
            (
                "AdminAccount",
                "role",
                "ALTER TABLE AdminAccount ADD COLUMN role TEXT NOT NULL DEFAULT 'admin'",
            ),
            (
                "AdminAccount",
                "invite_token_hash",
                "ALTER TABLE AdminAccount ADD COLUMN invite_token_hash TEXT",
            ),
            (
                "AdminAccount",
                "invite_expires_at",
                "ALTER TABLE AdminAccount ADD COLUMN invite_expires_at INTEGER",
            ),
            (
                "AdminAccount",
                "invited_by",
                "ALTER TABLE AdminAccount ADD COLUMN invited_by TEXT",
            ),
            (
                "AdminAuditLog",
                "role",
                "ALTER TABLE AdminAuditLog ADD COLUMN role TEXT NOT NULL DEFAULT ''",
            ),
            // Veřejný režim: stav schválení účtu. Existující
            // hráči dostanou výchozí 'approved', takže se pro
            // ně nic nemění.
            (
                "PlayerAccess",
                "approval_status",
                "ALTER TABLE PlayerAccess ADD COLUMN approval_status TEXT NOT NULL DEFAULT 'approved'",
            ),
            (
                "PlayerAccess",
                "moderated_by",
                "ALTER TABLE PlayerAccess ADD COLUMN moderated_by TEXT",
            ),
            (
                "PlayerAccess",
                "moderated_at",
                "ALTER TABLE PlayerAccess ADD COLUMN moderated_at INTEGER",
            ),
            // TOS přijetí a moderace avatarů (veřejný režim).
            (
                "PlayerAccess",
                "tos_version",
                "ALTER TABLE PlayerAccess ADD COLUMN tos_version TEXT",
            ),
            (
                "PlayerAccess",
                "tos_accepted_at",
                "ALTER TABLE PlayerAccess ADD COLUMN tos_accepted_at INTEGER",
            ),
            (
                "PlayerAccess",
                "avatar_status",
                "ALTER TABLE PlayerAccess ADD COLUMN avatar_status TEXT NOT NULL DEFAULT 'approved'",
            ),
            (
                "PlayerAccess",
                "avatar_updated_at",
                "ALTER TABLE PlayerAccess ADD COLUMN avatar_updated_at INTEGER",
            ),
            (
                "PlayerAccess",
                "avatar_moderated_by",
                "ALTER TABLE PlayerAccess ADD COLUMN avatar_moderated_by TEXT",
            ),
            (
                "PlayerAccess",
                "avatar_moderated_at",
                "ALTER TABLE PlayerAccess ADD COLUMN avatar_moderated_at INTEGER",
            ),
            // Volba režimu user dashboardu hráče
            // (`simple`/`full`, NULL = bez vlastní volby).
            (
                "PlayerAccess",
                "userdash_mode",
                "ALTER TABLE PlayerAccess ADD COLUMN userdash_mode TEXT",
            ),
            // Poskytovatel ověřovacího kódu: `local` (hash
            // kódu v DB, sendCode/SMTP/fallback) nebo
            // `tsto_generate` (kód drží TSTO, lokálně je
            // jen značka, expirace a limit pokusů).
            (
                "VerificationCodes",
                "provider",
                "ALTER TABLE VerificationCodes ADD COLUMN provider TEXT NOT NULL DEFAULT 'local'",
            ),
        ] {
            let exists: bool = conn.query_row(
                &format!(
                    "SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'"
                ),
                [],
                |row| row.get::<_, i64>(0),
            )? > 0;
            if !exists {
                conn.execute_batch(ddl)?;
            }
        }
        Self::migrate_friends(conn, path)?;
        Ok(())
    }

    /// Dávka 3: jednorázová (idempotentní) migrace tabulky
    /// `Friends` – deduplikace, smazání pozvánek sám sobě
    /// a prázdných řádků, oprava asymetrických vztahů
    /// (accepted jen v jednom směru, pending proti accepted,
    /// vzájemné pending = accepted) a unique index na
    /// (ownerMayhemId, friendMayhemId). Před úpravou řádků
    /// v souborové databázi vytvoří zálohu vedle `users.db`
    /// (`VACUUM INTO`, konzistentní i s WAL); když záloha
    /// selže, migrace se neprovede a server nenastartuje
    /// s polovičatým stavem. Samotné vytvoření indexu nad
    /// čistými daty zálohu nepotřebuje.
    fn migrate_friends(conn: &Connection, path: Option<&Path>) -> Result<(), DbError> {
        let index_exists: bool = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master \
             WHERE type = 'index' AND name = 'idx_friends_owner_friend_unique'",
            [],
            |row| row.get::<_, i64>(0),
        )? > 0;
        let needs_cleanup: i64 = conn.query_row(
            "SELECT
               (SELECT COUNT(*) FROM Friends
                 WHERE ownerMayhemId IS NULL OR friendMayhemId IS NULL
                    OR TRIM(ownerMayhemId) = '' OR TRIM(friendMayhemId) = ''
                    OR ownerMayhemId = friendMayhemId)
             + (SELECT COUNT(*) FROM (
                    SELECT 1 FROM Friends
                    GROUP BY ownerMayhemId, friendMayhemId
                    HAVING COUNT(*) > 1))
             + (SELECT COUNT(*) FROM Friends f
                 WHERE f.status = 'accepted' AND NOT EXISTS (
                    SELECT 1 FROM Friends r
                    WHERE r.ownerMayhemId = f.friendMayhemId
                      AND r.friendMayhemId = f.ownerMayhemId
                      AND r.status = 'accepted'))
             + (SELECT COUNT(*) FROM Friends f
                 WHERE f.status = 'pending' AND EXISTS (
                    SELECT 1 FROM Friends r
                    WHERE r.ownerMayhemId = f.friendMayhemId
                      AND r.friendMayhemId = f.ownerMayhemId
                      AND r.status IN ('accepted', 'pending')))",
            [],
            |row| row.get(0),
        )?;
        if index_exists && needs_cleanup == 0 {
            return Ok(());
        }
        if needs_cleanup > 0
            && let Some(path) = path
        {
            let backup = format!(
                "{}.pre-friends-migration-{}.bak",
                path.display(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            );
            conn.execute("VACUUM INTO ?1", params![backup])?;
            tracing::info!(
                backup,
                findings = needs_cleanup,
                "záloha databáze před migrací Friends"
            );
        }
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "DELETE FROM Friends
              WHERE ownerMayhemId IS NULL OR friendMayhemId IS NULL
                 OR TRIM(ownerMayhemId) = '' OR TRIM(friendMayhemId) = ''
                 OR ownerMayhemId = friendMayhemId;
             UPDATE Friends SET status = LOWER(TRIM(status))
              WHERE status IS NOT NULL;
             DELETE FROM Friends WHERE rowid NOT IN (
                SELECT rowid FROM (
                    SELECT rowid,
                           ROW_NUMBER() OVER (
                               PARTITION BY ownerMayhemId, friendMayhemId
                               ORDER BY CASE status
                                            WHEN 'accepted' THEN 0
                                            WHEN 'pending' THEN 1
                                            ELSE 2 END,
                                        COALESCE(createdAt, 0) ASC,
                                        rowid ASC) AS rn
                    FROM Friends)
                WHERE rn = 1);
             -- Vzájemné pending pozvánky = přijaté přátelství.
             UPDATE Friends SET status = 'accepted'
              WHERE status = 'pending' AND EXISTS (
                    SELECT 1 FROM Friends r
                    WHERE r.ownerMayhemId = Friends.friendMayhemId
                      AND r.friendMayhemId = Friends.ownerMayhemId
                      AND r.status = 'pending');
             -- Pending proti accepted dorovnat na accepted.
             UPDATE Friends SET status = 'accepted'
              WHERE status = 'pending' AND EXISTS (
                    SELECT 1 FROM Friends r
                    WHERE r.ownerMayhemId = Friends.friendMayhemId
                      AND r.friendMayhemId = Friends.ownerMayhemId
                      AND r.status = 'accepted');
             -- Chybějící reciproční accepted řádek doplnit.
             INSERT OR IGNORE INTO Friends
                    (ownerMayhemId, friendMayhemId, status, createdAt)
             SELECT f.friendMayhemId, f.ownerMayhemId, 'accepted', f.createdAt
               FROM Friends f
              WHERE f.status = 'accepted' AND NOT EXISTS (
                    SELECT 1 FROM Friends r
                    WHERE r.ownerMayhemId = f.friendMayhemId
                      AND r.friendMayhemId = f.ownerMayhemId);
             CREATE UNIQUE INDEX IF NOT EXISTS
                    idx_friends_owner_friend_unique
                    ON Friends(ownerMayhemId, friendMayhemId);",
        )?;
        tx.commit()?;
        if needs_cleanup > 0 {
            tracing::info!(
                findings = needs_cleanup,
                "migrace Friends hotová (deduplikace, oprava asymetrie, unique index)"
            );
        }
        Ok(())
    }

    /// WAL checkpoint – před zálohou, aby samotný `users.db`
    /// obsahoval všechna data (WAL/SHM se nezálohují).
    pub fn checkpoint(&self) -> Result<(), DbError> {
        self.lock()
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// Znovu otevře databázi ze souboru – po obnově zálohy,
    /// kdy se `users.db` na disku vyměnil pod otevřeným spojením.
    /// U databáze v paměti nedělá nic.
    pub fn reopen(&self) -> Result<(), DbError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let conn = Connection::open(path)?;
        Self::setup(&conn, Some(path))?;
        *self.lock() = conn;
        // Pool musí číst z vyměněného souboru, ne ze starého
        // inode: každé spojení se otevře znovu. Když se
        // znovuotevření nepodaří, spojení se zahodí a čtení
        // spadne na hlavní spojení (správně, jen pomaleji).
        for slot in &self.read_pool {
            match Self::open_read_pool(path, 1).pop() {
                Some(fresh) => {
                    *slot.lock().expect("databázový mutex je otrávený") =
                        fresh.into_inner().expect("databázový mutex je otrávený");
                }
                None => {
                    tracing::warn!(
                        "spojení čtecího poolu se po obnově zálohy nepodařilo znovu otevřít"
                    );
                }
            }
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        let started = std::time::Instant::now();
        let guard = self.conn.lock().expect("databázový mutex je otrávený");
        crate::metrics::record_db_lock_wait("main", started.elapsed().as_secs_f64() * 1000.0);
        guard
    }

    /// Spojení pro čistě čtecí dotaz (dávka 5): z poolu,
    /// když je zapnutý, jinak hlavní. Jen pro metody bez
    /// zápisu a bez transakce – zápis přes pool by
    /// `query_only` odmítl, transakce přes víc spojení
    /// nedává smysl. Čtení vidí poslední commitnutý stav
    /// (WAL), stejně jako dřív přes hlavní spojení.
    fn read_lock(&self) -> DbReadGuard<'_> {
        if self.read_pool.is_empty() {
            crate::metrics::record_db_read("main");
            return DbReadGuard::Main(self.lock());
        }
        crate::metrics::record_db_read("read_pool");
        let index = self.read_counter.fetch_add(1, Ordering::Relaxed) % self.read_pool.len();
        let started = std::time::Instant::now();
        let guard = self.read_pool[index]
            .lock()
            .expect("databázový mutex je otrávený");
        crate::metrics::record_db_lock_wait("read_pool", started.elapsed().as_secs_f64() * 1000.0);
        DbReadGuard::Pooled(guard)
    }

    /// Cesta k souboru databáze (None = v paměti, testy).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Přístup ke sdílenému připojení pro správu databáze
    /// (viz [`crate::db_admin`]); drží stejný mutex jako
    /// běžný provoz, takže SQL konzole nemůže běžet souběžně
    /// s herními zápisy na stejném připojení.
    pub fn with_connection<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, crate::db_admin::DbAdminError>,
    ) -> Result<T, crate::db_admin::DbAdminError> {
        f(&self.lock())
    }

    /// Jako [`Self::with_connection`], ale s `&mut` (progress
    /// handler timeoutu SQL konzole).
    pub fn with_connection_mut<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, crate::db_admin::DbAdminError>,
    ) -> Result<T, crate::db_admin::DbAdminError> {
        f(&mut self.lock())
    }

    /// Ověří, že databáze odpovídá (pro health endpoint).
    pub fn ping(&self) -> Result<(), DbError> {
        self.read_lock().query_row("SELECT 1", [], |_| Ok(()))?;
        Ok(())
    }

    pub fn journal_mode(&self) -> Result<String, DbError> {
        Ok(self
            .read_lock()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?)
    }

    pub fn user_count(&self) -> Result<i64, DbError> {
        Ok(self
            .read_lock()
            .query_row("SELECT COUNT(*) FROM UserData", [], |row| row.get(0))?)
    }

    /// `PRAGMA integrity_check` – řádky výsledku, `["ok"]` =
    /// databáze v pořádku. Běží na samostatném read-only
    /// spojení, aby dlouhá kontrola velké databáze nedržela
    /// zámek hlavního spojení a neblokovala provoz; jen
    /// databáze v paměti (testy) použije hlavní spojení.
    pub fn integrity_check(&self) -> Result<Vec<String>, DbError> {
        fn run(conn: &Connection) -> Result<Vec<String>, DbError> {
            let mut stmt = conn.prepare_cached("PRAGMA integrity_check")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut messages = Vec::new();
            for row in rows {
                messages.push(row?);
            }
            Ok(messages)
        }
        match &self.path {
            Some(path) => {
                let conn =
                    Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                conn.busy_timeout(std::time::Duration::from_millis(5_000))?;
                run(&conn)
            }
            None => run(&self.lock()),
        }
    }

    pub fn insert_user(&self, user: &UserRecord) -> Result<(), DbError> {
        // CreatedAt (unix sekundy) se plní při vzniku účtu pro
        // statistiky nových účtů; není součástí UserRecord.
        let created_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.lock().execute(
            "INSERT INTO UserData (
                MayhemId, UserId, UserName, UserEmail, UserCred,
                UserAccessToken, UserAccessCode, UserRefreshToken,
                SessionId, SessionKey, WholeLandToken,
                LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime,
                CreatedAt
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                user.mayhem_id,
                user.user_id,
                user.user_name,
                user.user_email,
                user.user_cred,
                user.user_access_token,
                user.user_access_code,
                user.user_refresh_token,
                user.session_id,
                user.session_key,
                user.whole_land_token,
                user.land_save_path,
                user.currency_save_path,
                user.advertising_id,
                user.last_played_time,
                created_at,
            ],
        )?;
        Ok(())
    }

    /// Nastaví datum vzniku účtu (unix sekundy, `None` = neznámé).
    /// Pro testy a případné ruční doplnění u starších účtů.
    pub fn update_user_created_at(
        &self,
        mayhem_id: &str,
        created_at: Option<i64>,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET CreatedAt = ?1 WHERE MayhemId = ?2",
            params![created_at, mayhem_id],
        )?)
    }

    pub fn user_by_mayhem_id(&self, mayhem_id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE MayhemId = ?1",
            params![mayhem_id],
        )
    }

    /// Uživatel podle MayhemId **nebo** UserId (jako dotazy originálu
    /// `WHERE MayhemId = ? OR UserId = ?`).
    pub fn user_by_mayhem_or_user_id(&self, id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE MayhemId = ?1 OR UserId = ?1
             ORDER BY CASE WHEN MayhemId = ?1 THEN 0 ELSE 1 END, MayhemId
             LIMIT 1",
            params![id],
        )
    }

    /// Uživatel podle uživatelského jména bez ohledu na
    /// velikost písmen (avatary v žebříčku a pozvánka ve hře
    /// podle username, kde se MayhemId záměrně neposílá).
    /// Přesná shoda včetně velikosti písmen má přednost,
    /// kdyby existovala jména lišící se jen velikostí.
    pub fn user_by_username(&self, username: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserName = ?1 COLLATE NOCASE
             ORDER BY CASE WHEN UserName = ?1 THEN 0 ELSE 1 END,
                      UserName COLLATE NOCASE, MayhemId
             LIMIT 1",
            params![username.trim()],
        )
    }

    pub fn user_by_user_id(&self, user_id: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserId = ?1",
            params![user_id],
        )
    }

    pub fn user_by_access_token(&self, token: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserAccessToken = ?1 LIMIT 1",
            params![token],
        )
    }

    fn query_user(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Option<UserRecord>, DbError> {
        let conn = self.read_lock();
        let user = conn
            .query_row(sql, params, |row| {
                Ok(UserRecord {
                    mayhem_id: row.get(0)?,
                    user_id: row.get(1)?,
                    user_name: row.get(2)?,
                    user_email: row.get(3)?,
                    user_cred: row.get(4)?,
                    user_access_token: row.get(5)?,
                    user_access_code: row.get(6)?,
                    user_refresh_token: row.get(7)?,
                    session_id: row.get(8)?,
                    session_key: row.get(9)?,
                    whole_land_token: row.get(10)?,
                    land_save_path: row.get(11)?,
                    currency_save_path: row.get(12)?,
                    advertising_id: row.get(13)?,
                    last_played_time: row.get(14)?,
                })
            })
            .optional()?;
        Ok(user)
    }

    /// Rotace/odvolání tokenu hráče (dávka 4): atomicky
    /// nahradí access token i access code novými hodnotami
    /// (generuje volající). Obojí najednou, protože starý
    /// code by přes connect/token vydal nový token a starý
    /// token by dál platil na herních routách. Po rotaci
    /// starý token ani code neplatí; nové hodnoty hráč
    /// dostane při dalším přihlášení přes connect/auth
    /// (e-mail/zařízení), takže odvolání účet nezamkne.
    /// Vrací, jestli hráč existuje.
    pub fn rotate_user_credentials(
        &self,
        mayhem_id: &str,
        new_access_token: &str,
        new_access_code: &str,
    ) -> Result<bool, DbError> {
        let conn = self.lock();
        let changed = conn.execute(
            "UPDATE UserData SET UserAccessToken = ?1, UserAccessCode = ?2
             WHERE MayhemId = ?3",
            params![new_access_token, new_access_code, mayhem_id],
        )?;
        if changed > 0 {
            // Starý token přestal platit všude: evidovaná
            // zařízení hráče jsou odvolaná, dokud se znovu
            // nepřihlásí (session-conflict přehled).
            conn.execute(
                "UPDATE PlayerDeviceSession
                 SET revoked_at = CAST(strftime('%s', 'now') AS INTEGER),
                     conflict = 0, conflict_at = NULL
                 WHERE mayhem_id = ?1 AND revoked_at IS NULL",
                params![mayhem_id],
            )?;
        }
        Ok(changed > 0)
    }

    pub fn update_whole_land_token(&self, mayhem_id: &str, token: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET WholeLandToken = ?1 WHERE MayhemId = ?2",
            params![token, mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_land_save_path(&self, mayhem_id: &str, path: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET LandSavePath = ?1 WHERE MayhemId = ?2",
            params![path, mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_currency_save_path(&self, mayhem_id: &str, path: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET CurrencySavePath = ?1 WHERE MayhemId = ?2",
            params![path, mayhem_id],
        )?;
        Ok(())
    }

    /// Všichni hráči pro migraci adresářů
    /// (`<email>--<mayhemId>`): MayhemId, e-mail
    /// a uložené cesty k městu/měně.
    pub fn player_folder_records(&self) -> Result<Vec<PlayerFolderRecord>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT MayhemId, UserEmail, LandSavePath, CurrencySavePath
             FROM UserData WHERE MayhemId IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PlayerFolderRecord {
                mayhem_id: row.get(0)?,
                email: row.get(1)?,
                land_save_path: row.get(2)?,
                currency_save_path: row.get(3)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    pub fn update_last_played(&self, mayhem_id: &str, when_ms: i64) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET LastPlayedTime = ?1 WHERE MayhemId = ?2",
            params![when_ms, mayhem_id],
        )?;
        Ok(())
    }

    // --- Dashboardy (Fáze 4) ---

    /// Stránkovaný výpis uživatelů pro admin dashboard; `query`
    /// filtruje LIKE přes jméno/e-mail/MayhemId/UserId jako originál.
    pub fn list_users(
        &self,
        page: i64,
        page_size: i64,
        query: &str,
    ) -> Result<Vec<UserRecord>, DbError> {
        let offset = (page.max(1) - 1) * page_size.max(1);
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE ?1 = '' OR UserName LIKE ?2 OR UserEmail LIKE ?2
                OR MayhemId LIKE ?2 OR CAST(UserId AS TEXT) LIKE ?2
             ORDER BY UserId LIMIT ?3 OFFSET ?4",
        )?;
        let like = format!("%{query}%");
        let rows = stmt.query_map(params![query, like, page_size.max(1), offset], |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Výpis měst pro roli town_operator: jen MayhemId
    /// a jméno, hledání jen podle jména/MayhemId (žádné
    /// e-maily ani tokeny, ani jako vyhledávací orákulum).
    pub fn list_towns(
        &self,
        page: i64,
        page_size: i64,
        query: &str,
    ) -> Result<Vec<(String, Option<String>)>, DbError> {
        let offset = (page.max(1) - 1) * page_size.max(1);
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT MayhemId, UserName FROM UserData
             WHERE MayhemId IS NOT NULL
               AND (?1 = '' OR UserName LIKE ?2 OR MayhemId LIKE ?2)
             ORDER BY UserId LIMIT ?3 OFFSET ?4",
        )?;
        let like = format!("%{query}%");
        let rows = stmt.query_map(params![query, like, page_size.max(1), offset], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Update jednoho pole uživatele z admin dashboardu. `field` musí
    /// být z allowlistu volajícího; tady se mapuje na pevný SQL.
    pub fn update_user_field(
        &self,
        mayhem_id: &str,
        field: &str,
        new_value: &str,
    ) -> Result<usize, DbError> {
        let sql = match field {
            "UserName" => "UPDATE UserData SET UserName = ?1 WHERE MayhemId = ?2",
            "UserEmail" => "UPDATE UserData SET UserEmail = ?1 WHERE MayhemId = ?2",
            "MayhemId" => "UPDATE UserData SET MayhemId = ?1 WHERE MayhemId = ?2",
            "UserId" => "UPDATE UserData SET UserId = ?1 WHERE MayhemId = ?2",
            _ => return Ok(0),
        };
        Ok(self.lock().execute(sql, params![new_value, mayhem_id])?)
    }

    /// Přepsání účtu importem z jiného serveru (jen stejné
    /// MayhemId, viz [`crate::importer`]): jméno, e-mail, cred
    /// a poslední hraní. Tokeny/session se nemění ani
    /// neimportují; `None` hodnoty přepíší na NULL jen tam,
    /// kde to dává smysl (jméno/e-mail), cred/čas se při
    /// `None` ponechají.
    pub fn update_imported_user(
        &self,
        mayhem_id: &str,
        user_name: Option<&str>,
        user_email: Option<&str>,
        user_cred: Option<i64>,
        last_played_time: Option<i64>,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserName = ?1, UserEmail = ?2,
                UserCred = COALESCE(?3, UserCred),
                LastPlayedTime = COALESCE(?4, LastPlayedTime)
             WHERE MayhemId = ?5",
            params![
                user_name,
                user_email,
                user_cred,
                last_played_time,
                mayhem_id
            ],
        )?)
    }

    pub fn delete_user_by_mayhem_id(&self, mayhem_id: &str) -> Result<usize, DbError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM VerificationCodes WHERE email IN (
                SELECT LOWER(UserEmail) FROM UserData WHERE MayhemId = ?1
             )",
            params![mayhem_id],
        )?;
        conn.execute(
            "DELETE FROM Friends WHERE ownerMayhemId = ?1 OR friendMayhemId = ?1",
            params![mayhem_id],
        )?;
        // Ban/whitelist smazaného hráče nemá smysl držet; historie
        // přihlášení (PlayerLogins) zůstává jako admin přehled.
        conn.execute(
            "DELETE FROM PlayerAccess WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        conn.execute(
            "DELETE FROM PlayerRewards WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        conn.execute(
            "DELETE FROM PlayerDeviceSession WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        Ok(conn.execute(
            "DELETE FROM UserData WHERE MayhemId = ?1",
            params![mayhem_id],
        )?)
    }

    pub fn update_username_by_token(&self, token: &str, username: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserName = ?1 WHERE UserAccessToken = ?2",
            params![username, token],
        )?)
    }

    pub fn update_email_by_token(&self, token: &str, email: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserEmail = ?1 WHERE UserAccessToken = ?2",
            params![email, token],
        )?)
    }

    /// Přátelé/pending seznamy pro user dashboard (join s UserData).
    pub fn dashboard_friends(
        &self,
        owner_mayhem_id: &str,
        status: &str,
        inbound: bool,
    ) -> Result<Vec<UserRecord>, DbError> {
        let conn = self.read_lock();
        let sql = if inbound {
            "SELECT u.MayhemId, u.UserId, u.UserName, u.UserEmail, u.UserCred,
                    u.UserAccessToken, u.UserAccessCode, u.UserRefreshToken,
                    u.SessionId, u.SessionKey, u.WholeLandToken,
                    u.LandSavePath, u.CurrencySavePath, u.AdvertisingId, u.LastPlayedTime
             FROM UserData u WHERE u.MayhemId IN (
                SELECT ownerMayhemId FROM Friends
                WHERE friendMayhemId = ?1 AND status = ?2)
             ORDER BY u.MayhemId"
        } else {
            "SELECT u.MayhemId, u.UserId, u.UserName, u.UserEmail, u.UserCred,
                    u.UserAccessToken, u.UserAccessCode, u.UserRefreshToken,
                    u.SessionId, u.SessionKey, u.WholeLandToken,
                    u.LandSavePath, u.CurrencySavePath, u.AdvertisingId, u.LastPlayedTime
             FROM UserData u WHERE u.MayhemId IN (
                SELECT friendMayhemId FROM Friends
                WHERE ownerMayhemId = ?1 AND status = ?2)
             ORDER BY u.MayhemId"
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params![owner_mayhem_id, status], |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Hledání uživatelů podle části username
    /// (case-insensitive) pro friend search; vylučuje
    /// hledajícího. LIKE znaky ze vstupu se escapují,
    /// prázdný dotaz nikoho nevrátí a přesná shoda i
    /// začátek jména řadí před ostatní částečné shody.
    pub fn search_users_by_name(
        &self,
        username: &str,
        exclude_mayhem_id: &str,
        limit: i64,
    ) -> Result<Vec<UserRecord>, DbError> {
        let username = username.trim();
        if username.is_empty() {
            return Ok(Vec::new());
        }
        let pattern = format!("%{}%", escape_like_pattern(username));
        let prefix = format!("{}%", escape_like_pattern(username));
        let conn = self.read_lock();
        let mut stmt = conn.prepare(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE UserName LIKE ?1 ESCAPE '\\' AND MayhemId != ?2
             ORDER BY CASE
                        WHEN UserName = ?3 COLLATE NOCASE THEN 0
                        WHEN UserName LIKE ?4 ESCAPE '\\' THEN 1
                        ELSE 2
                      END,
                      UserName COLLATE NOCASE, MayhemId
             LIMIT ?5",
        )?;
        let rows = stmt.query_map(
            params![
                pattern,
                exclude_mayhem_id,
                username,
                prefix,
                limit.clamp(1, 50)
            ],
            |row| {
                Ok(UserRecord {
                    mayhem_id: row.get(0)?,
                    user_id: row.get(1)?,
                    user_name: row.get(2)?,
                    user_email: row.get(3)?,
                    user_cred: row.get(4)?,
                    user_access_token: row.get(5)?,
                    user_access_code: row.get(6)?,
                    user_refresh_token: row.get(7)?,
                    session_id: row.get(8)?,
                    session_key: row.get(9)?,
                    whole_land_token: row.get(10)?,
                    land_save_path: row.get(11)?,
                    currency_save_path: row.get(12)?,
                    advertising_id: row.get(13)?,
                    last_played_time: row.get(14)?,
                })
            },
        )?;
        let mut users = Vec::new();
        for row in rows {
            users.push(row?);
        }
        Ok(users)
    }

    /// První výsledek hledání podle části username.
    pub fn search_user_by_name(
        &self,
        username: &str,
        exclude_mayhem_id: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        Ok(self
            .search_users_by_name(username, exclude_mayhem_id, 1)?
            .into_iter()
            .next())
    }

    // --- Přátelé a pozvánky (tabulka Friends) ---

    pub fn accepted_friends_count(&self, owner_mayhem_id: &str) -> Result<i64, DbError> {
        Ok(self.read_lock().query_row(
            "SELECT COUNT(*) FROM Friends WHERE ownerMayhemId = ?1 AND status = 'accepted'",
            params![owner_mayhem_id],
            |row| row.get(0),
        )?)
    }

    /// Přijatí přátelé vlastníka se stránkováním (friends.controller.js).
    pub fn accepted_friends(
        &self,
        owner_mayhem_id: &str,
        start: i64,
        count: i64,
    ) -> Result<Vec<FriendEntry>, DbError> {
        // Obrana do hloubky: záporný LIMIT znamená v SQLite
        // „bez limitu“, proto stránkování ořezává i DB vrstva.
        let (start, count) = (start.clamp(0, 1_000_000), count.clamp(1, 100));
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.friendMayhemId
             WHERE f.ownerMayhemId = ?1 AND f.status = 'accepted'
             ORDER BY f.createdAt DESC, u.MayhemId ASC LIMIT ?2 OFFSET ?3",
            params![owner_mayhem_id, count, start],
        )
    }

    /// Příchozí čekající pozvánky (owner = odesílatel).
    pub fn inbound_invitations(&self, mayhem_id: &str) -> Result<Vec<FriendEntry>, DbError> {
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.ownerMayhemId
             WHERE f.friendMayhemId = ?1 AND f.status = 'pending'
             ORDER BY f.createdAt DESC, u.MayhemId ASC",
            params![mayhem_id],
        )
    }

    /// Odchozí čekající pozvánky.
    pub fn outbound_invitations(&self, mayhem_id: &str) -> Result<Vec<FriendEntry>, DbError> {
        self.friend_entries(
            "SELECT u.MayhemId, u.UserName, f.createdAt FROM UserData u
             INNER JOIN Friends f ON u.MayhemId = f.friendMayhemId
             WHERE f.ownerMayhemId = ?1 AND f.status = 'pending'
             ORDER BY f.createdAt DESC, u.MayhemId ASC",
            params![mayhem_id],
        )
    }

    fn friend_entries(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<FriendEntry>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| {
            Ok(FriendEntry {
                mayhem_id: row.get(0)?,
                user_name: row.get(1)?,
                created_at: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
            })
        })?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    /// Přijatí přátelé s cestou k land souboru (friendData).
    ///
    /// Deterministicky: nejstarší vztahy první, při shodě
    /// podle MayhemId; strop [`FRIEND_DATA_LIMIT`] (50) je
    /// vědomě zachovaný – klient víc přátel v friendData
    /// nečeká a odpověď by rostla s každým landem. Bere
    /// accepted v obou směrech (asymetrie po starých datech
    /// se sice migrací opravuje, dotaz je ale robustní i
    /// bez ní) a vrací i přátele bez land souboru
    /// (`LandSavePath` NULL/prázdná), aby je klient viděl.
    pub fn accepted_friends_with_land(
        &self,
        owner_mayhem_id: &str,
    ) -> Result<Vec<FriendLandEntry>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT other_id, u.LandSavePath, u.UserName, u.LastPlayedTime, MIN(created_at)
             FROM (
                SELECT friendMayhemId AS other_id, createdAt AS created_at
                  FROM Friends
                 WHERE ownerMayhemId = ?1 AND status = 'accepted'
                UNION ALL
                SELECT ownerMayhemId AS other_id, createdAt AS created_at
                  FROM Friends
                 WHERE friendMayhemId = ?1 AND status = 'accepted'
             )
             INNER JOIN UserData u ON u.MayhemId = other_id
             WHERE other_id != ?1
             GROUP BY other_id
             ORDER BY MIN(created_at) ASC, other_id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner_mayhem_id, FRIEND_DATA_LIMIT], |row| {
            Ok(FriendLandEntry {
                mayhem_id: row.get(0)?,
                land_save_path: row.get(1)?,
                user_name: row.get(2)?,
                last_played_time: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Přijatí přátelé pro town viewer: accepted v obou
    /// směrech (přijetí pozvánky vytváří oba řádky, starší
    /// data můžou mít jen jeden), bez citlivých sloupců.
    pub fn accepted_town_friends(&self, owner_mayhem_id: &str) -> Result<Vec<TownFriend>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT MayhemId, UserName, LandSavePath FROM UserData
             WHERE MayhemId != ?1 AND MayhemId IN (
                SELECT friendMayhemId FROM Friends
                WHERE ownerMayhemId = ?1 AND status = 'accepted'
                UNION
                SELECT ownerMayhemId FROM Friends
                WHERE friendMayhemId = ?1 AND status = 'accepted')
             ORDER BY UserName COLLATE NOCASE, MayhemId",
        )?;
        let rows = stmt.query_map(params![owner_mayhem_id], |row| {
            Ok(TownFriend {
                mayhem_id: row.get(0)?,
                user_name: row.get(1)?,
                land_save_path: row.get(2)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    /// Accepted přátelství v libovolném směru (town viewer;
    /// herní návštěva města používá směr owner → friend,
    /// přijetí pozvánky ale zakládá oba řádky).
    pub fn is_accepted_friend_either_way(&self, a: &str, b: &str) -> Result<bool, DbError> {
        let found: Option<i64> = self
            .read_lock()
            .query_row(
                "SELECT 1 FROM Friends WHERE status = 'accepted' AND \
                 ((ownerMayhemId = ?1 AND friendMayhemId = ?2) \
                  OR (ownerMayhemId = ?2 AND friendMayhemId = ?1)) LIMIT 1",
                params![a, b],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn is_accepted_friend(&self, owner: &str, friend: &str) -> Result<bool, DbError> {
        let found: Option<i64> = self
            .read_lock()
            .query_row(
                "SELECT 1 FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2                  AND status = 'accepted' LIMIT 1",
                params![owner, friend],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// Status vztahu owner → friend, pokud existuje.
    pub fn friend_status(&self, owner: &str, friend: &str) -> Result<Option<String>, DbError> {
        let status = self
            .read_lock()
            .query_row(
                "SELECT status FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 LIMIT 1",
                params![owner, friend],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(status.flatten())
    }

    /// Status vztahu v obou směrech (kontrola duplicity pozvánky).
    pub fn friend_status_either_way(&self, a: &str, b: &str) -> Result<Option<String>, DbError> {
        let status = self
            .read_lock()
            .query_row(
                "SELECT status FROM Friends WHERE (ownerMayhemId = ?1 AND friendMayhemId = ?2)                  OR (ownerMayhemId = ?2 AND friendMayhemId = ?1) LIMIT 1",
                params![a, b],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(status.flatten())
    }

    /// Nízkoúrovňový transakční insert vztahu (import,
    /// testy). Díky unique indexu je idempotentní: existující
    /// řádek se nepřepíše, jen pending se povýší na accepted,
    /// když nový status je accepted. Pozvánky z herního API
    /// jdou přes [`Self::create_pending_invitation`], která
    /// navíc resolvuje ID a odmítá neexistující cíl i sebe.
    pub fn insert_friend(
        &self,
        owner: &str,
        friend: &str,
        status: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(ownerMayhemId, friendMayhemId) DO UPDATE
                SET status = 'accepted'
              WHERE Friends.status = 'pending' AND excluded.status = 'accepted'",
            params![owner, friend, status, created_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn insert_friend_ignore(
        &self,
        owner: &str,
        friend: &str,
        status: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "INSERT OR IGNORE INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)              VALUES (?1, ?2, ?3, ?4)",
            params![owner, friend, status, created_at],
        )?;
        Ok(())
    }

    /// Přijetí pozvánky: pending → accepted. Vrací počet změněných řádků.
    pub fn accept_invitation(&self, from: &str, to: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE Friends SET status = 'accepted'              WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 AND status = 'pending'",
            params![from, to],
        )?)
    }

    pub fn delete_friend(&self, owner: &str, friend: &str, status: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM Friends WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 AND status = ?3",
            params![owner, friend, status],
        )?)
    }

    /// Smazání vztahu v obou směrech (bez ohledu na status).
    pub fn delete_friend_both_ways(&self, a: &str, b: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM Friends WHERE (ownerMayhemId = ?1 AND friendMayhemId = ?2)              OR (ownerMayhemId = ?2 AND friendMayhemId = ?1)",
            params![a, b],
        )?)
    }

    /// Jednotné resolvování ID pozvánek: MayhemId, UserId,
    /// personaId (klient posílá personaId = MayhemId) i
    /// přesné username bez ohledu na velikost písmen se
    /// převedou na MayhemId existujícího účtu. Přesná
    /// shoda MayhemId má přednost před UserId jiného účtu
    /// a ID mají přednost před username.
    /// `None` = účet neexistuje (nebo nemá MayhemId).
    pub fn resolve_mayhem_id(&self, raw_id: &str) -> Result<Option<String>, DbError> {
        let raw_id = raw_id.trim();
        if raw_id.is_empty() {
            return Ok(None);
        }
        if let Some(user) = self.user_by_mayhem_or_user_id(raw_id)? {
            return Ok(user.mayhem_id.filter(|id| !id.is_empty()));
        }
        Ok(self
            .user_by_username(raw_id)?
            .and_then(|user| user.mayhem_id)
            .filter(|id| !id.is_empty()))
    }

    /// Vytvoří pending pozvánku transakčně a jednotně pro
    /// všechny cesty (herní API, identity, legacy, dashboard):
    /// obě ID se resolvují na MayhemId, neexistující odesílatel
    /// i cíl a pozvánka sám sobě se odmítnou, existující vztah
    /// v libovolném směru se vrátí jako `AlreadyExists`.
    /// Vzájemná pending pozvánka (cíl už pozval odesílatele)
    /// se rovnou přijme v obou směrech.
    pub fn create_pending_invitation(
        &self,
        from_raw: &str,
        to_raw: &str,
        created_at: i64,
    ) -> Result<InviteOutcome, DbError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let resolve = |raw: &str| -> Result<Option<String>, DbError> {
            let raw = raw.trim();
            if raw.is_empty() {
                return Ok(None);
            }
            let found: Option<Option<String>> = tx
                .query_row(
                    "SELECT MayhemId FROM UserData
                      WHERE MayhemId = ?1 OR UserId = ?1
                         OR UserName = ?1 COLLATE NOCASE
                      ORDER BY CASE
                                 WHEN MayhemId = ?1 THEN 0
                                 WHEN UserId = ?1 THEN 1
                                 WHEN UserName = ?1 THEN 2
                                 ELSE 3
                               END,
                               MayhemId
                      LIMIT 1",
                    params![raw],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(found.flatten().filter(|id| !id.is_empty()))
        };
        let Some(from) = resolve(from_raw)? else {
            return Ok(InviteOutcome::SenderNotFound);
        };
        let Some(to) = resolve(to_raw)? else {
            return Ok(InviteOutcome::TargetNotFound);
        };
        if from == to {
            return Ok(InviteOutcome::SelfInvite);
        }
        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT ownerMayhemId, status FROM Friends
                  WHERE (ownerMayhemId = ?1 AND friendMayhemId = ?2)
                     OR (ownerMayhemId = ?2 AND friendMayhemId = ?1)
                  ORDER BY CASE WHEN ownerMayhemId = ?1 THEN 0 ELSE 1 END
                  LIMIT 1",
                params![from, to],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((owner, status)) = existing {
            if status == "pending" && owner == to {
                // Vzájemná pozvánka: přijmout obousměrně.
                tx.execute(
                    "UPDATE Friends SET status = 'accepted'
                      WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2",
                    params![to, from],
                )?;
                tx.execute(
                    "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)
                     VALUES (?1, ?2, 'accepted', ?3)
                     ON CONFLICT(ownerMayhemId, friendMayhemId)
                     DO UPDATE SET status = 'accepted'",
                    params![from, to, created_at],
                )?;
                tx.commit()?;
                return Ok(InviteOutcome::AlreadyExists("accepted".to_owned()));
            }
            return Ok(InviteOutcome::AlreadyExists(status));
        }
        tx.execute(
            "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)
             VALUES (?1, ?2, 'pending', ?3)",
            params![from, to, created_at],
        )?;
        tx.commit()?;
        Ok(InviteOutcome::Created)
    }

    /// Přijme pending pozvánku `from_raw` → `acceptor_raw`
    /// transakčně včetně recipročního accepted řádku.
    /// ID se resolvují stejně jako u vytvoření pozvánky.
    pub fn accept_invitation_resolved(
        &self,
        from_raw: &str,
        acceptor_raw: &str,
        created_at: i64,
    ) -> Result<AcceptOutcome, DbError> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        let resolve = |raw: &str| -> Result<Option<String>, DbError> {
            let raw = raw.trim();
            if raw.is_empty() {
                return Ok(None);
            }
            let found: Option<Option<String>> = tx
                .query_row(
                    "SELECT MayhemId FROM UserData
                      WHERE MayhemId = ?1 OR UserId = ?1
                         OR UserName = ?1 COLLATE NOCASE
                      ORDER BY CASE
                                 WHEN MayhemId = ?1 THEN 0
                                 WHEN UserId = ?1 THEN 1
                                 WHEN UserName = ?1 THEN 2
                                 ELSE 3
                               END,
                               MayhemId
                      LIMIT 1",
                    params![raw],
                    |row| row.get(0),
                )
                .optional()?;
            Ok(found.flatten().filter(|id| !id.is_empty()))
        };
        let Some(from) = resolve(from_raw)? else {
            return Ok(AcceptOutcome::SenderNotFound);
        };
        let Some(acceptor) = resolve(acceptor_raw)? else {
            return Ok(AcceptOutcome::TargetNotFound);
        };
        if from == acceptor {
            return Ok(AcceptOutcome::SelfInvite);
        }
        let updated = tx.execute(
            "UPDATE Friends SET status = 'accepted'
              WHERE ownerMayhemId = ?1 AND friendMayhemId = ?2 AND status = 'pending'",
            params![from, acceptor],
        )?;
        if updated == 0 {
            return Ok(AcceptOutcome::NotFound);
        }
        tx.execute(
            "INSERT INTO Friends (ownerMayhemId, friendMayhemId, status, createdAt)
             VALUES (?1, ?2, 'accepted', ?3)
             ON CONFLICT(ownerMayhemId, friendMayhemId)
             DO UPDATE SET status = 'accepted'",
            params![acceptor, from, created_at],
        )?;
        tx.commit()?;
        Ok(AcceptOutcome::Accepted)
    }

    /// Odmítnutí pozvánky / odebrání přítele s resolvováním
    /// ID. `status` = `pending` (decline, jen směr from→to),
    /// `accepted` (remove, jen směr from→to) nebo `None`
    /// (smazat vztah v obou směrech). Vrací počet smazaných
    /// řádků; neexistující účet nebo vztah sám se sebou = 0.
    pub fn delete_friend_resolved(
        &self,
        from_raw: &str,
        to_raw: &str,
        status: Option<&str>,
    ) -> Result<usize, DbError> {
        let (Some(from), Some(to)) = (
            self.resolve_mayhem_id(from_raw)?,
            self.resolve_mayhem_id(to_raw)?,
        ) else {
            return Ok(0);
        };
        if from == to {
            return Ok(0);
        }
        match status {
            Some(status) => self.delete_friend(&from, &to, status),
            None => self.delete_friend_both_ways(&from, &to),
        }
    }

    // --- Auth (connect / identity, Fáze 3) ---

    /// Další volné UserId/MayhemId jako getNextUserId originálu:
    /// poslední uživatel + 1, jinak starting + 1.
    pub fn next_user_ids(
        &self,
        starting_uid: i64,
        starting_mid: &str,
    ) -> Result<(i64, String), DbError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT MayhemId, UserId FROM UserData ORDER BY UserId DESC LIMIT 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<i64>>(1)?,
                    ))
                },
            )
            .optional()?;
        match row {
            Some((mayhem_id, user_id)) => {
                let new_uid = user_id.unwrap_or(starting_uid) + 1;
                let last_mid: i128 = mayhem_id
                    .as_deref()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or_else(|| starting_mid.parse().unwrap_or(0));
                Ok((new_uid, (last_mid + 1).to_string()))
            }
            None => {
                let start_mid: i128 = starting_mid.parse().unwrap_or(0);
                Ok((starting_uid + 1, (start_mid + 1).to_string()))
            }
        }
    }

    pub fn user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE LOWER(UserEmail) = LOWER(?1) LIMIT 1",
            params![email],
        )
    }

    pub fn user_by_access_code(&self, code: &str) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE UserAccessCode = ?1 LIMIT 1",
            params![code],
        )
    }

    pub fn user_by_advertising_id(
        &self,
        advertising_id: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        // Starší verze mohla při EA loginu zapsat stejné
        // zařízení i registrovanému účtu vedle anonymního.
        // Deterministicky preferuj anonymní účet: anonymní
        // přihlášení tak dál vrátí jeho město a vazba
        // registrace nemůže vydat tokeny registrovaného
        // účtu jen podle zařízení. Po sloučení se vazba
        // anonymního účtu smaže a zařízení patří
        // registrovanému účtu.
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData WHERE AdvertisingId = ?1
             ORDER BY CASE WHEN UserEmail IS NULL OR TRIM(UserEmail) = '' THEN 0 ELSE 1 END,
                      UserId DESC
             LIMIT 1",
            params![advertising_id],
        )
    }

    /// Anonymní účet zařízení pro převod/sloučení města.
    /// Registrovaný účet se stejným `advertisingId` se sem
    /// nikdy nevrátí.
    pub fn anonymous_user_by_advertising_id(
        &self,
        advertising_id: &str,
    ) -> Result<Option<UserRecord>, DbError> {
        self.query_user(
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE AdvertisingId = ?1
               AND (UserEmail IS NULL OR TRIM(UserEmail) = '')
             ORDER BY UserId DESC
             LIMIT 1",
            params![advertising_id],
        )
    }

    /// Odpojí zařízení od účtu po sloučení anonymního
    /// města do registrovaného účtu. Samotný anonymní účet
    /// i jeho soubory zůstávají jako záloha pro admina.
    pub fn clear_advertising_id(&self, mayhem_id: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET AdvertisingId = NULL WHERE MayhemId = ?1",
            params![mayhem_id],
        )?;
        Ok(())
    }

    pub fn update_advertising_id_by_email(
        &self,
        email: &str,
        advertising_id: &str,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET AdvertisingId = ?1 WHERE LOWER(UserEmail) = LOWER(?2)",
            params![advertising_id, email],
        )?;
        Ok(())
    }

    pub fn update_cred_by_email(&self, email: &str, cred: i64) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE UserData SET UserCred = ?1 WHERE LOWER(UserEmail) = LOWER(?2)",
            params![cred, email],
        )?;
        Ok(())
    }

    /// Převod anonymního účtu na registrovaný: jediný UPDATE
    /// zachová MayhemId/UserId/tokeny i soubory města, takže
    /// postup hráče zůstane. Podmínka prázdného e-mailu brání
    /// převzetí už registrovaného účtu; unikátní e-mail v DB
    /// zároveň brání duplicitě. Vrací true při převodu.
    pub fn convert_anonymous_account(
        &self,
        mayhem_id: &str,
        email: &str,
        user_name: Option<&str>,
        advertising_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let changed = self.lock().execute(
            "UPDATE UserData
             SET UserEmail = ?1,
                 UserName = COALESCE(NULLIF(UserName, ''), ?2),
                 AdvertisingId = COALESCE(?3, AdvertisingId)
             WHERE MayhemId = ?4
               AND (UserEmail IS NULL OR TRIM(UserEmail) = '')",
            params![email, user_name, advertising_id, mayhem_id],
        )?;
        Ok(changed == 1)
    }

    /// Uloží hash ověřovacího kódu (nikdy kód samotný) a smaže
    /// starý plaintext cred z původního schématu, aby nešel
    /// použít bez expirace. Nový kód nahradí předchozí.
    /// `provider` je `local` (hash kódu v DB) nebo
    /// `tsto_generate` (kód drží TSTO, hash je jen značka
    /// neodpovídající žádnému kódu hráče).
    pub fn store_verification_code(
        &self,
        email: &str,
        code_hash: &str,
        expires_at: i64,
        created_at: i64,
        provider: &str,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO VerificationCodes (email, code_hash, expires_at, attempts, created_at, provider)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)
             ON CONFLICT(email) DO UPDATE SET
                code_hash = excluded.code_hash,
                expires_at = excluded.expires_at,
                attempts = 0,
                created_at = excluded.created_at,
                provider = excluded.provider",
            params![email, code_hash, expires_at, created_at, provider],
        )?;
        conn.execute(
            "UPDATE UserData SET UserCred = NULL WHERE LOWER(UserEmail) = LOWER(?1)",
            params![email],
        )?;
        Ok(())
    }

    /// Ověří hash kódu atomicky pod zámkem DB: správný kód se
    /// spotřebuje (smaže), špatný zvýší počet pokusů a po
    /// dosažení limitu se kód zneplatní. Expirovaný kód se
    /// smaže. Porovnání hashů je konstantní v čase.
    pub fn verify_verification_code(
        &self,
        email: &str,
        code_hash: &str,
        now: i64,
        max_attempts: u32,
    ) -> Result<VerificationCodeResult, DbError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT code_hash, expires_at, attempts FROM VerificationCodes WHERE email = ?1",
                params![email],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((stored_hash, expires_at, attempts)) = row else {
            return Ok(VerificationCodeResult::Missing);
        };
        if expires_at <= now {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            return Ok(VerificationCodeResult::Expired);
        }
        if attempts >= i64::from(max_attempts.max(1)) {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            return Ok(VerificationCodeResult::TooManyAttempts);
        }
        if constant_time_eq(stored_hash.as_bytes(), code_hash.as_bytes()) {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            conn.execute(
                "UPDATE UserData SET UserCred = NULL WHERE LOWER(UserEmail) = LOWER(?1)",
                params![email],
            )?;
            return Ok(VerificationCodeResult::Valid);
        }
        let attempts = attempts + 1;
        if attempts >= i64::from(max_attempts.max(1)) {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            return Ok(VerificationCodeResult::TooManyAttempts);
        }
        conn.execute(
            "UPDATE VerificationCodes SET attempts = ?1 WHERE email = ?2",
            params![attempts, email],
        )?;
        Ok(VerificationCodeResult::Invalid)
    }

    /// Poskytovatel čekajícího kódu (`local` /
    /// `tsto_generate`), pokud nějaký čeká.
    pub fn verification_code_provider(&self, email: &str) -> Result<Option<String>, DbError> {
        let conn = self.read_lock();
        let row = conn
            .query_row(
                "SELECT provider FROM VerificationCodes WHERE email = ?1",
                params![email],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(row)
    }

    /// Rezervuje jeden pokus o externí ověření kódu
    /// (TSTO `validateCode`) atomicky pod zámkem DB:
    /// expirovaný kód se smaže, po limitu pokusů se
    /// zneplatní, jinak se počet pokusů zvýší ještě před
    /// voláním TSTO, aby souběžné pokusy limit neobešly.
    /// `Valid` tu znamená jen „pokus je povolený“;
    /// skutečnou platnost rozhodne až externí ověření a
    /// [`Self::finish_external_verification`].
    pub fn reserve_external_verification_attempt(
        &self,
        email: &str,
        now: i64,
        max_attempts: u32,
    ) -> Result<VerificationCodeResult, DbError> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT expires_at, attempts FROM VerificationCodes \
                 WHERE email = ?1 AND provider = 'tsto_generate'",
                params![email],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((expires_at, attempts)) = row else {
            return Ok(VerificationCodeResult::Missing);
        };
        if expires_at <= now {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            return Ok(VerificationCodeResult::Expired);
        }
        if attempts >= i64::from(max_attempts.max(1)) {
            conn.execute(
                "DELETE FROM VerificationCodes WHERE email = ?1",
                params![email],
            )?;
            return Ok(VerificationCodeResult::TooManyAttempts);
        }
        conn.execute(
            "UPDATE VerificationCodes SET attempts = attempts + 1 WHERE email = ?1",
            params![email],
        )?;
        Ok(VerificationCodeResult::Valid)
    }

    /// Dokončí rezervovaný externí pokus: platný kód se
    /// spotřebuje (smaže značku), neplatný po dosažení
    /// limitu značku zneplatní, jinak zůstává `Invalid`.
    /// Při chybě sítě (`rollback`) se rezervovaný pokus
    /// vrátí, aby výpadek TSTO hráči pokusy neubíral.
    pub fn finish_external_verification(
        &self,
        email: &str,
        outcome: ExternalVerificationOutcome,
        max_attempts: u32,
    ) -> Result<VerificationCodeResult, DbError> {
        let conn = self.lock();
        match outcome {
            ExternalVerificationOutcome::Valid => {
                conn.execute(
                    "DELETE FROM VerificationCodes WHERE email = ?1 AND provider = 'tsto_generate'",
                    params![email],
                )?;
                conn.execute(
                    "UPDATE UserData SET UserCred = NULL WHERE LOWER(UserEmail) = LOWER(?1)",
                    params![email],
                )?;
                Ok(VerificationCodeResult::Valid)
            }
            ExternalVerificationOutcome::Invalid => {
                let attempts: Option<i64> = conn
                    .query_row(
                        "SELECT attempts FROM VerificationCodes \
                         WHERE email = ?1 AND provider = 'tsto_generate'",
                        params![email],
                        |row| row.get(0),
                    )
                    .optional()?;
                let Some(attempts) = attempts else {
                    return Ok(VerificationCodeResult::Missing);
                };
                if attempts >= i64::from(max_attempts.max(1)) {
                    conn.execute(
                        "DELETE FROM VerificationCodes WHERE email = ?1",
                        params![email],
                    )?;
                    return Ok(VerificationCodeResult::TooManyAttempts);
                }
                Ok(VerificationCodeResult::Invalid)
            }
            ExternalVerificationOutcome::Rollback => {
                conn.execute(
                    "UPDATE VerificationCodes SET attempts = MAX(attempts - 1, 0) \
                     WHERE email = ?1 AND provider = 'tsto_generate'",
                    params![email],
                )?;
                Ok(VerificationCodeResult::Missing)
            }
        }
    }

    pub fn clear_verification_code(&self, email: &str) -> Result<(), DbError> {
        self.lock().execute(
            "DELETE FROM VerificationCodes WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    /// Stav čekajícího kódu pro testy/diagnostiku bez hashe:
    /// (expirace, pokusy, poskytovatel).
    pub fn verification_code_state(
        &self,
        email: &str,
    ) -> Result<Option<(i64, i64, String)>, DbError> {
        let conn = self.read_lock();
        let row = conn
            .query_row(
                "SELECT expires_at, attempts, provider FROM VerificationCodes WHERE email = ?1",
                params![email],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Hledání person podle username/e-mailu (identity
    /// /personas, hledání přátel ve hře). Bez wildcardu
    /// najde přesný e-mail i přesné nebo částečné
    /// username, vše bez ohledu na velikost písmen;
    /// částečné hledání username vyžaduje aspoň dva
    /// znaky a e-mail se částečně nehledá. Při
    /// `wildcard` je `*` jediný zástupný znak: `%`, `_`
    /// i `\` ze vstupu se escapují, aby hledání nešlo
    /// zneužít k výpisu všech hráčů. Výsledek je omezený
    /// na 50 person, přesná shoda řadí první.
    pub fn search_personas(&self, value: &str, wildcard: bool) -> Result<Vec<UserRecord>, DbError> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(Vec::new());
        }
        let pattern = if wildcard {
            escape_like_pattern(value).replace('*', "%")
        } else if value.chars().count() >= 2 {
            format!("%{}%", escape_like_pattern(value))
        } else {
            escape_like_pattern(value)
        };
        let prefix = format!("{}%", escape_like_pattern(value.trim_matches('*')));
        let sql = if wildcard {
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE UserEmail LIKE ?1 ESCAPE '\\' OR UserName LIKE ?1 ESCAPE '\\'
             ORDER BY CASE
                        WHEN UserName = ?2 COLLATE NOCASE THEN 0
                        WHEN UserEmail = ?2 COLLATE NOCASE THEN 1
                        ELSE 2
                      END,
                      UserName COLLATE NOCASE, MayhemId LIMIT 50"
        } else {
            "SELECT MayhemId, UserId, UserName, UserEmail, UserCred,
                    UserAccessToken, UserAccessCode, UserRefreshToken,
                    SessionId, SessionKey, WholeLandToken,
                    LandSavePath, CurrencySavePath, AdvertisingId, LastPlayedTime
             FROM UserData
             WHERE UserEmail = ?2 COLLATE NOCASE
                OR UserName LIKE ?1 ESCAPE '\\'
             ORDER BY CASE
                        WHEN UserName = ?2 COLLATE NOCASE THEN 0
                        WHEN UserEmail = ?2 COLLATE NOCASE THEN 1
                        WHEN UserName LIKE ?3 ESCAPE '\\' THEN 2
                        ELSE 3
                      END,
                      UserName COLLATE NOCASE, MayhemId LIMIT 50"
        };
        let conn = self.read_lock();
        let mut stmt = conn.prepare(sql)?;
        let bind: Vec<String> = if wildcard {
            vec![pattern, value.to_owned()]
        } else {
            vec![pattern, value.to_owned(), prefix]
        };
        let rows = stmt.query_map(rusqlite::params_from_iter(bind), |row| {
            Ok(UserRecord {
                mayhem_id: row.get(0)?,
                user_id: row.get(1)?,
                user_name: row.get(2)?,
                user_email: row.get(3)?,
                user_cred: row.get(4)?,
                user_access_token: row.get(5)?,
                user_access_code: row.get(6)?,
                user_refresh_token: row.get(7)?,
                session_id: row.get(8)?,
                session_key: row.get(9)?,
                whole_land_token: row.get(10)?,
                land_save_path: row.get(11)?,
                currency_save_path: row.get(12)?,
                advertising_id: row.get(13)?,
                last_played_time: row.get(14)?,
            })
        })?;
        let mut users = Vec::new();
        for row in rows {
            users.push(row?);
        }
        Ok(users)
    }

    /// Nastaví status vztahu v obou směrech (identity confirmInvitation).
    pub fn set_friend_status_both_ways(
        &self,
        a: &str,
        b: &str,
        status: &str,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE Friends SET status = ?1
             WHERE (ownerMayhemId = ?2 AND friendMayhemId = ?3)
                OR (ownerMayhemId = ?3 AND friendMayhemId = ?2)",
            params![status, a, b],
        )?)
    }

    // --- Návštěvy přátel (friendVisitTracking.js, modul 20) ---
    // Originál tyto tabulky nikdy nevytvářel ani funkce nevolal;
    // schéma je odvozené z dotazů v friendVisitTracking.js.

    pub fn record_friend_visit(
        &self,
        visitor_mayhem_id: &str,
        owner_mayhem_id: &str,
        visit_time: i64,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "INSERT INTO FriendVisits (visitorMayhemId, landOwnerMayhemId, visitTime, actions)
             VALUES (?1, ?2, ?3, 0)
             ON CONFLICT(visitorMayhemId, landOwnerMayhemId)
             DO UPDATE SET visitTime = ?3",
            params![visitor_mayhem_id, owner_mayhem_id, visit_time],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_friend_action(
        &self,
        visitor_mayhem_id: &str,
        visitor_name: &str,
        owner_mayhem_id: &str,
        building_instance: i64,
        action_type: &str,
        is_building: bool,
        action_time: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO FriendActions
             (visitorMayhemId, visitorName, landOwnerMayhemId, buildingInstance,
              actionType, actionTime, isBuilding)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                visitor_mayhem_id,
                visitor_name,
                owner_mayhem_id,
                building_instance,
                action_type,
                action_time,
                i64::from(is_building)
            ],
        )?;
        conn.execute(
            "UPDATE FriendVisits SET actions = actions + 1
             WHERE visitorMayhemId = ?1 AND landOwnerMayhemId = ?2",
            params![visitor_mayhem_id, owner_mayhem_id],
        )?;
        Ok(())
    }

    pub fn friend_visitors(
        &self,
        owner_mayhem_id: &str,
        max_results: i64,
    ) -> Result<Vec<FriendVisit>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT visitorMayhemId, visitTime, actions FROM FriendVisits
             WHERE landOwnerMayhemId = ?1 ORDER BY visitTime DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![owner_mayhem_id, max_results], |row| {
            Ok(FriendVisit {
                visitor_mayhem_id: row.get(0)?,
                visit_time: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                actions: row.get::<_, Option<i64>>(2)?.unwrap_or(0),
            })
        })?;
        let mut visits = Vec::new();
        for row in rows {
            visits.push(row?);
        }
        Ok(visits)
    }

    pub fn friend_actions(
        &self,
        visitor_mayhem_id: Option<&str>,
        owner_mayhem_id: &str,
        max_results: i64,
    ) -> Result<Vec<FriendAction>, DbError> {
        let conn = self.read_lock();
        let (sql, values): (&str, Vec<rusqlite::types::Value>) = match visitor_mayhem_id {
            Some(visitor) => (
                "SELECT visitorName, buildingInstance, actionType, isBuilding, actionTime
                 FROM FriendActions
                 WHERE visitorMayhemId = ?1 AND landOwnerMayhemId = ?2
                 ORDER BY actionTime DESC LIMIT ?3",
                vec![
                    visitor.to_owned().into(),
                    owner_mayhem_id.to_owned().into(),
                    max_results.into(),
                ],
            ),
            None => (
                "SELECT visitorName, buildingInstance, actionType, isBuilding, actionTime
                 FROM FriendActions WHERE landOwnerMayhemId = ?1
                 ORDER BY actionTime DESC LIMIT ?2",
                vec![owner_mayhem_id.to_owned().into(), max_results.into()],
            ),
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok(FriendAction {
                visitor_name: row.get(0)?,
                building_instance: row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                action_type: row.get(2)?,
                is_building: row.get::<_, Option<i64>>(3)?.unwrap_or(1) != 0,
                action_time: row.get::<_, Option<i64>>(4)?.unwrap_or(0),
            })
        })?;
        let mut actions = Vec::new();
        for row in rows {
            actions.push(row?);
        }
        Ok(actions)
    }

    /// (počet akcí, čas poslední akce, počet unikátních návštěvníků)
    pub fn friend_actions_summary(
        &self,
        owner_mayhem_id: &str,
    ) -> Result<(i64, Option<i64>, i64), DbError> {
        Ok(self.read_lock().query_row(
            "SELECT COUNT(*), MAX(actionTime), COUNT(DISTINCT visitorMayhemId)
             FROM FriendActions WHERE landOwnerMayhemId = ?1",
            params![owner_mayhem_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<i64>>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )?)
    }

    pub fn clear_old_friend_visits(&self, cutoff: i64) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM FriendVisits WHERE visitTime < ?1",
            params![cutoff],
        )?)
    }

    pub fn clear_old_friend_actions(&self, cutoff: i64) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM FriendActions WHERE actionTime < ?1",
            params![cutoff],
        )?)
    }

    // --- Účty admin dashboardu (e-mail + heslo + 2FA, role) ---

    /// První (nejstarší) účet – pro setup kontrolu a pro
    /// `x-admin-key` přístup k nastavení zabezpečení.
    /// Stávající účet z doby před rolemi je díky migraci admin.
    pub fn admin_account(&self) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
             ORDER BY created_at ASC, rowid ASC LIMIT 1"
        ))?;
        Ok(stmt.query_row([], admin_account_from_row).optional()?)
    }

    pub fn admin_account_by_email(&self, email: &str) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount WHERE email = ?1"
        ))?;
        Ok(stmt
            .query_row(params![email], admin_account_from_row)
            .optional()?)
    }

    /// Všechny účty dashboardu (nejstarší první), bez hashů
    /// hesel v odpovědi API – ty si hlídá volající.
    pub fn admin_accounts(&self) -> Result<Vec<AdminAccount>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
             ORDER BY created_at ASC, rowid ASC"
        ))?;
        let rows = stmt.query_map([], admin_account_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Vytvoří první admin účet, jen pokud ještě žádný
    /// neexistuje (setup při prvním spuštění). Vrací false,
    /// pokud už účet existuje – setup pak nesmí proběhnout znovu.
    pub fn create_admin_account(
        &self,
        email: &str,
        password_hash: &str,
        created_at: i64,
    ) -> Result<bool, DbError> {
        let conn = self.lock();
        let inserted = conn.execute(
            "INSERT INTO AdminAccount (email, password_hash, created_at, role)
             SELECT ?1, ?2, ?3, 'admin'
             WHERE NOT EXISTS (SELECT 1 FROM AdminAccount)",
            params![email, password_hash, created_at],
        )?;
        Ok(inserted == 1)
    }

    /// Založí pozvaný účet bez hesla (heslo si pozvaný nastaví
    /// sám přes jednorázový odkaz; v DB je jen hash tokenu).
    /// Vrací false, pokud účet s e-mailem už existuje.
    #[allow(clippy::too_many_arguments)]
    pub fn create_invited_admin_account(
        &self,
        email: &str,
        role: AdminRole,
        invite_token_hash: &str,
        invite_expires_at: i64,
        invited_by: &str,
        created_at: i64,
    ) -> Result<bool, DbError> {
        let inserted = self.lock().execute(
            "INSERT OR IGNORE INTO AdminAccount
                 (email, password_hash, created_at, role,
                  invite_token_hash, invite_expires_at, invited_by)
             VALUES (?1, '', ?2, ?3, ?4, ?5, ?6)",
            params![
                email,
                created_at,
                role.as_str(),
                invite_token_hash,
                invite_expires_at,
                invited_by
            ],
        )?;
        Ok(inserted == 1)
    }

    /// Obnoví pozvánku čekajícího účtu (nový token + expirace,
    /// případně nová role). Aktivní účet takto přepsat nejde.
    pub fn refresh_admin_invite(
        &self,
        email: &str,
        role: AdminRole,
        invite_token_hash: &str,
        invite_expires_at: i64,
        invited_by: &str,
    ) -> Result<bool, DbError> {
        let updated = self.lock().execute(
            "UPDATE AdminAccount
             SET role = ?2, invite_token_hash = ?3,
                 invite_expires_at = ?4, invited_by = ?5
             WHERE email = ?1 AND invite_token_hash IS NOT NULL",
            params![
                email,
                role.as_str(),
                invite_token_hash,
                invite_expires_at,
                invited_by
            ],
        )?;
        Ok(updated == 1)
    }

    /// Přijme pozvánku: podle hashe tokenu (nevypršelého)
    /// nastaví heslo a pozvánku spotřebuje. Vrací účet,
    /// nebo `None` pro neplatný/vypršelý/použitý token.
    /// Čtení i zápis pod jedním zámkem – token nejde použít dvakrát.
    pub fn accept_admin_invite(
        &self,
        invite_token_hash: &str,
        password_hash: &str,
        now: i64,
    ) -> Result<Option<AdminAccount>, DbError> {
        let conn = self.lock();
        let account = {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ADMIN_ACCOUNT_COLUMNS} FROM AdminAccount
                 WHERE invite_token_hash = ?1 AND invite_expires_at > ?2"
            ))?;
            stmt.query_row(params![invite_token_hash, now], admin_account_from_row)
                .optional()?
        };
        let Some(account) = account else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE AdminAccount
             SET password_hash = ?2, invite_token_hash = NULL,
                 invite_expires_at = NULL
             WHERE email = ?1 AND invite_token_hash = ?3",
            params![account.email, password_hash, invite_token_hash],
        )?;
        Ok(Some(AdminAccount {
            password_hash: password_hash.to_owned(),
            invite_pending: false,
            invite_expires_at: None,
            ..account
        }))
    }

    /// Změní roli účtu. Posledního admina degradovat nejde
    /// (dashboard by zůstal bez správce).
    pub fn set_admin_role(
        &self,
        email: &str,
        role: AdminRole,
    ) -> Result<AdminAccountChange, DbError> {
        let conn = self.lock();
        let current: Option<String> = conn
            .query_row(
                "SELECT role FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(AdminAccountChange::NotFound);
        };
        if current == "admin" && role != AdminRole::Admin {
            let admins: i64 = conn.query_row(
                "SELECT COUNT(*) FROM AdminAccount WHERE role = 'admin'",
                [],
                |row| row.get(0),
            )?;
            if admins <= 1 {
                return Ok(AdminAccountChange::LastAdmin);
            }
        }
        conn.execute(
            "UPDATE AdminAccount SET role = ?2 WHERE email = ?1",
            params![email, role.as_str()],
        )?;
        Ok(AdminAccountChange::Done)
    }

    /// Smaže jeden účet dashboardu. Posledního admina smazat
    /// nejde; moderátora i čekající pozvánku ano.
    pub fn delete_admin_account_by_email(
        &self,
        email: &str,
    ) -> Result<AdminAccountChange, DbError> {
        let conn = self.lock();
        let current: Option<String> = conn
            .query_row(
                "SELECT role FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(current) = current else {
            return Ok(AdminAccountChange::NotFound);
        };
        if current == "admin" {
            let admins: i64 = conn.query_row(
                "SELECT COUNT(*) FROM AdminAccount WHERE role = 'admin'",
                [],
                |row| row.get(0),
            )?;
            if admins <= 1 {
                return Ok(AdminAccountChange::LastAdmin);
            }
        }
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?;
        conn.execute("DELETE FROM AdminAccount WHERE email = ?1", params![email])?;
        Ok(AdminAccountChange::Done)
    }

    /// Změní heslo účtu a zneplatní všechna jeho
    /// důvěryhodná zařízení (důvěra byla vydaná pod
    /// starým heslem; další přihlášení chce plné 2FA).
    pub fn update_admin_password(&self, email: &str, password_hash: &str) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE AdminAccount SET password_hash = ?2 WHERE email = ?1",
            params![email, password_hash],
        )?;
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    /// Uloží (nepotvrzený) TOTP secret při zapínání 2FA
    /// daného účtu. Změna 2FA zneplatňuje důvěryhodná
    /// zařízení vydaná pod starým nastavením.
    pub fn set_admin_totp_secret(&self, email: &str, secret: &str) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE AdminAccount SET totp_secret = ?2 WHERE email = ?1",
            params![email, secret],
        )?;
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    /// Potvrdí zapnutí 2FA daného účtu a uloží hashe záložních
    /// kódů (JSON pole hex řetězců).
    pub fn enable_admin_totp(
        &self,
        email: &str,
        recovery_codes_hashes: &str,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE AdminAccount
             SET totp_enabled = 1, recovery_codes_hashes = ?2
             WHERE email = ?1",
            params![email, recovery_codes_hashes],
        )?;
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    /// Vypne 2FA daného účtu, smaže secret i záložní kódy
    /// a zneplatní důvěryhodná zařízení (bez 2FA nemají
    /// co obcházet a po opětovném zapnutí nesmí ožít).
    pub fn disable_admin_totp(&self, email: &str) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "UPDATE AdminAccount
             SET totp_secret = NULL, totp_enabled = 0,
                 recovery_codes_hashes = NULL
             WHERE email = ?1",
            params![email],
        )?;
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?;
        Ok(())
    }

    pub fn set_admin_recovery_codes(
        &self,
        email: &str,
        recovery_codes_hashes: &str,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE AdminAccount SET recovery_codes_hashes = ?2 WHERE email = ?1",
            params![email, recovery_codes_hashes],
        )?;
        Ok(())
    }

    /// Spotřebuje záložní kód daného účtu podle hashe
    /// (jednorázový): pokud hash existuje, odstraní ho
    /// a vrátí true. Čtení i zápis pod jedním zámkem spojení.
    pub fn consume_admin_recovery_code(&self, email: &str, hash: &str) -> Result<bool, DbError> {
        let conn = self.lock();
        let stored: Option<Option<String>> = conn
            .query_row(
                "SELECT recovery_codes_hashes FROM AdminAccount WHERE email = ?1",
                params![email],
                |row| row.get(0),
            )
            .optional()?;
        let Some(Some(json)) = stored else {
            return Ok(false);
        };
        let mut hashes: Vec<String> = serde_json::from_str(&json).unwrap_or_default();
        let Some(position) = hashes.iter().position(|h| h == hash) else {
            return Ok(false);
        };
        hashes.remove(position);
        let updated = serde_json::to_string(&hashes).unwrap_or_else(|_| "[]".to_owned());
        conn.execute(
            "UPDATE AdminAccount SET recovery_codes_hashes = ?2 WHERE email = ?1",
            params![email, updated],
        )?;
        Ok(true)
    }

    /// Smaže VŠECHNY účty dashboardu (nouzový reset přes
    /// `admin_reset` v konfiguraci při startu serveru).
    /// Dashboard pak znovu nabídne setup prvního admina.
    /// Důvěryhodná zařízení se mažou s účty.
    pub fn delete_admin_account(&self) -> Result<usize, DbError> {
        let conn = self.lock();
        conn.execute("DELETE FROM AdminTrustedDevice", [])?;
        Ok(conn.execute("DELETE FROM AdminAccount", [])?)
    }

    // --- Důvěryhodná zařízení admin 2FA ---

    /// Vytvoří důvěryhodné zařízení účtu (jen hash tokenu
    /// cookie). Prošlá zařízení účtu se uklidí a nad strop
    /// [`crate::admin_auth::MAX_TRUSTED_DEVICES`] se
    /// nejstarší odvolají. Vrací id nového zařízení.
    pub fn create_admin_trusted_device(
        &self,
        email: &str,
        token_hash: &str,
        label: &str,
        created_at: i64,
        expires_at: i64,
    ) -> Result<i64, DbError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1 AND expires_at <= ?2",
            params![email, created_at],
        )?;
        conn.execute(
            "INSERT INTO AdminTrustedDevice
                 (email, token_hash, label, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![email, token_hash, label, created_at, expires_at],
        )?;
        let id = conn.last_insert_rowid();
        conn.execute(
            "DELETE FROM AdminTrustedDevice
             WHERE email = ?1 AND id NOT IN (
                 SELECT id FROM AdminTrustedDevice
                 WHERE email = ?1 ORDER BY created_at DESC, id DESC LIMIT ?2
             )",
            params![email, crate::admin_auth::MAX_TRUSTED_DEVICES as i64],
        )?;
        Ok(id)
    }

    /// Ověří token důvěryhodného zařízení pro daný účet:
    /// hash musí patřit účtu a nesmí být prošlý. Při
    /// úspěchu aktualizuje `last_used_at` a vrátí id;
    /// prošlé zařízení smaže. Samotné 2FA zapnutí hlídá
    /// volající (účet musí mít `totp_enabled`).
    pub fn use_admin_trusted_device(
        &self,
        email: &str,
        token_hash: &str,
        now: i64,
    ) -> Result<Option<i64>, DbError> {
        let conn = self.lock();
        let row: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, expires_at FROM AdminTrustedDevice
                 WHERE email = ?1 AND token_hash = ?2",
                params![email, token_hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((id, expires_at)) = row else {
            return Ok(None);
        };
        if expires_at <= now {
            conn.execute("DELETE FROM AdminTrustedDevice WHERE id = ?1", params![id])?;
            return Ok(None);
        }
        conn.execute(
            "UPDATE AdminTrustedDevice SET last_used_at = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(Some(id))
    }

    /// Důvěryhodná zařízení účtu (nejnovější první);
    /// prošlá se při čtení uklidí. Hash tokenu se ven
    /// nevystavuje.
    pub fn list_admin_trusted_devices(
        &self,
        email: &str,
        now: i64,
    ) -> Result<Vec<AdminTrustedDevice>, DbError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1 AND expires_at <= ?2",
            params![email, now],
        )?;
        let mut stmt = conn.prepare_cached(
            "SELECT id, email, label, created_at, expires_at, last_used_at
             FROM AdminTrustedDevice WHERE email = ?1
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![email], |row| {
            Ok(AdminTrustedDevice {
                id: row.get(0)?,
                email: row.get(1)?,
                label: row.get(2)?,
                created_at: row.get(3)?,
                expires_at: row.get(4)?,
                last_used_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Odvolá jedno důvěryhodné zařízení účtu (cizí id
    /// neodvolá nic). Vrací, jestli zařízení existovalo.
    pub fn revoke_admin_trusted_device(&self, email: &str, id: i64) -> Result<bool, DbError> {
        let changed = self.lock().execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1 AND id = ?2",
            params![email, id],
        )?;
        Ok(changed > 0)
    }

    /// Odvolá všechna důvěryhodná zařízení účtu; vrací počet.
    pub fn revoke_all_admin_trusted_devices(&self, email: &str) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "DELETE FROM AdminTrustedDevice WHERE email = ?1",
            params![email],
        )?)
    }

    // --- Ban / whitelist hráčů a přehled přihlášení ---

    /// Všechna MayhemId existujících hráčů (pro hromadné akce
    /// „všem“), seřazená podle UserId.
    pub fn all_mayhem_ids(&self) -> Result<Vec<String>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT MayhemId FROM UserData
             WHERE MayhemId IS NOT NULL AND MayhemId != ''
             ORDER BY UserId",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Ban/whitelist stav hráče; hráč bez záznamu = výchozí
    /// (nezabanovaný, mimo whitelist), takže existující databáze
    /// i noví hráči fungují beze změny.
    pub fn player_access(&self, mayhem_id: &str) -> Result<PlayerAccess, DbError> {
        let access = self
            .read_lock()
            .query_row(
                "SELECT mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted,
                        approval_status, moderated_by, moderated_at,
                        tos_version, tos_accepted_at, avatar_status,
                        avatar_updated_at, avatar_moderated_by, avatar_moderated_at, userdash_mode
                 FROM PlayerAccess WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| {
                    Ok(PlayerAccess {
                        mayhem_id: row.get(0)?,
                        banned: row.get::<_, i64>(1)? != 0,
                        ban_reason: row.get(2)?,
                        banned_at: row.get(3)?,
                        banned_by: row.get(4)?,
                        whitelisted: row.get::<_, i64>(5)? != 0,
                        approval_status: row.get(6)?,
                        moderated_by: row.get(7)?,
                        moderated_at: row.get(8)?,
                        tos_version: row.get(9)?,
                        tos_accepted_at: row.get(10)?,
                        avatar_status: row.get(11)?,
                        avatar_updated_at: row.get(12)?,
                        avatar_moderated_by: row.get(13)?,
                        avatar_moderated_at: row.get(14)?,
                        userdash_mode: row.get(15)?,
                    })
                },
            )
            .optional()?;
        Ok(access.unwrap_or_else(|| PlayerAccess {
            mayhem_id: mayhem_id.to_owned(),
            ..Default::default()
        }))
    }

    /// Ban/whitelist stav všech hráčů se záznamem (výpis v dashboardu).
    pub fn all_player_access(&self) -> Result<Vec<PlayerAccess>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted,
                    approval_status, moderated_by, moderated_at,
                        tos_version, tos_accepted_at, avatar_status,
                        avatar_updated_at, avatar_moderated_by, avatar_moderated_at, userdash_mode
             FROM PlayerAccess",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(PlayerAccess {
                mayhem_id: row.get(0)?,
                banned: row.get::<_, i64>(1)? != 0,
                ban_reason: row.get(2)?,
                banned_at: row.get(3)?,
                banned_by: row.get(4)?,
                whitelisted: row.get::<_, i64>(5)? != 0,
                approval_status: row.get(6)?,
                moderated_by: row.get(7)?,
                moderated_at: row.get(8)?,
                tos_version: row.get(9)?,
                tos_accepted_at: row.get(10)?,
                avatar_status: row.get(11)?,
                avatar_updated_at: row.get(12)?,
                avatar_moderated_by: row.get(13)?,
                avatar_moderated_at: row.get(14)?,
                userdash_mode: row.get(15)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Zabanuje hráče (s důvodem a autorem pro audit), nebo ban
    /// zruší (důvod/autor/čas se vyčistí). Whitelist příznak se
    /// nemění. Vrací výsledný stav.
    pub fn set_player_banned(
        &self,
        mayhem_id: &str,
        banned: bool,
        reason: &str,
        actor: &str,
        now: i64,
    ) -> Result<PlayerAccess, DbError> {
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 banned = ?2, ban_reason = ?3, banned_at = ?4,
                 banned_by = ?5, updated_at = ?6",
            params![
                mayhem_id,
                i64::from(banned),
                if banned { Some(reason) } else { None },
                if banned { Some(now) } else { None },
                if banned { Some(actor) } else { None },
                now,
            ],
        )?;
        self.player_access(mayhem_id)
    }

    /// Přidá/odebere hráče z whitelistu. Ban se nemění.
    /// Vrací výsledný stav.
    pub fn set_player_whitelisted(
        &self,
        mayhem_id: &str,
        whitelisted: bool,
        now: i64,
    ) -> Result<PlayerAccess, DbError> {
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted, updated_at)
             VALUES (?1, 0, NULL, NULL, NULL, ?2, ?3)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 whitelisted = ?2, updated_at = ?3",
            params![mayhem_id, i64::from(whitelisted), now],
        )?;
        self.player_access(mayhem_id)
    }

    /// Nastaví stav schválení účtu pro veřejný režim
    /// (`pending` / `approved` / `blocked`). Ban ani
    /// whitelist se nemění. Neplatný stav vrací `None`.
    pub fn set_player_approval(
        &self,
        mayhem_id: &str,
        status: &str,
        actor: &str,
        now: i64,
    ) -> Result<Option<PlayerAccess>, DbError> {
        if !matches!(status, "pending" | "approved" | "blocked") {
            return Ok(None);
        }
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, ban_reason, banned_at, banned_by, whitelisted,
                  approval_status, moderated_by, moderated_at, updated_at)
             VALUES (?1, 0, NULL, NULL, NULL, 0, ?2, ?3, ?4, ?4)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 approval_status = ?2, moderated_by = ?3,
                 moderated_at = ?4, updated_at = ?4",
            params![mayhem_id, status, actor, now],
        )?;
        Ok(Some(self.player_access(mayhem_id)?))
    }

    /// Zaznamená přijetí TOS hráčem (verze + čas). Ban,
    /// whitelist ani schválení se nemění.
    pub fn record_tos_acceptance(
        &self,
        mayhem_id: &str,
        version: &str,
        now: i64,
    ) -> Result<PlayerAccess, DbError> {
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, whitelisted, tos_version, tos_accepted_at, updated_at)
             VALUES (?1, 0, 0, ?2, ?3, ?3)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 tos_version = ?2, tos_accepted_at = ?3, updated_at = ?3",
            params![mayhem_id, version, now],
        )?;
        self.player_access(mayhem_id)
    }

    /// Zaznamená upload avataru: nový stav (`pending` při
    /// moderaci, jinak `approved`) a čas změny pro cooldown.
    /// Neplatný stav vrací `None`.
    pub fn set_avatar_upload(
        &self,
        mayhem_id: &str,
        status: &str,
        now: i64,
    ) -> Result<Option<PlayerAccess>, DbError> {
        if !matches!(status, "pending" | "approved") {
            return Ok(None);
        }
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, whitelisted, avatar_status, avatar_updated_at, updated_at)
             VALUES (?1, 0, 0, ?2, ?3, ?3)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 avatar_status = ?2, avatar_updated_at = ?3, updated_at = ?3",
            params![mayhem_id, status, now],
        )?;
        Ok(Some(self.player_access(mayhem_id)?))
    }

    /// Moderace avataru (`approved` / `rejected`) včetně
    /// aktéra a času. Čas uploadu (cooldown) se nemění.
    /// Neplatný stav vrací `None`.
    pub fn set_avatar_moderation(
        &self,
        mayhem_id: &str,
        status: &str,
        actor: &str,
        now: i64,
    ) -> Result<Option<PlayerAccess>, DbError> {
        if !matches!(status, "approved" | "rejected") {
            return Ok(None);
        }
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, whitelisted, avatar_status,
                  avatar_moderated_by, avatar_moderated_at, updated_at)
             VALUES (?1, 0, 0, ?2, ?3, ?4, ?4)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 avatar_status = ?2, avatar_moderated_by = ?3,
                 avatar_moderated_at = ?4, updated_at = ?4",
            params![mayhem_id, status, actor, now],
        )?;
        Ok(Some(self.player_access(mayhem_id)?))
    }

    /// Uloží volbu režimu user dashboardu hráče
    /// (`simple`/`full`), aby se přenesla mezi zařízeními.
    /// Neplatný režim vrací `None`. Ban, whitelist,
    /// schválení, TOS ani avatar se nemění.
    pub fn set_userdash_mode(
        &self,
        mayhem_id: &str,
        mode: &str,
        now: i64,
    ) -> Result<Option<PlayerAccess>, DbError> {
        if !matches!(mode, "simple" | "full") {
            return Ok(None);
        }
        self.lock().execute(
            "INSERT INTO PlayerAccess
                 (mayhem_id, banned, whitelisted, userdash_mode, updated_at)
             VALUES (?1, 0, 0, ?2, ?3)
             ON CONFLICT(mayhem_id) DO UPDATE SET
                 userdash_mode = ?2, updated_at = ?3",
            params![mayhem_id, mode, now],
        )?;
        Ok(Some(self.player_access(mayhem_id)?))
    }

    /// Oprava účtu: doplní chybějící access token / access
    /// code (jen když jsou NULL/prázdné, existující nikdy
    /// nepřepíše). Vrací (token doplněn, code doplněn).
    /// Hodnoty generuje volající, sem se jen ukládají.
    pub fn repair_user_credentials(
        &self,
        mayhem_id: &str,
        new_token: &str,
        new_code: &str,
    ) -> Result<(bool, bool), DbError> {
        let conn = self.lock();
        let token_fixed = conn.execute(
            "UPDATE UserData SET UserAccessToken = ?1 WHERE MayhemId = ?2
             AND (UserAccessToken IS NULL OR UserAccessToken = '')",
            params![new_token, mayhem_id],
        )? > 0;
        let code_fixed = conn.execute(
            "UPDATE UserData SET UserAccessCode = ?1 WHERE MayhemId = ?2
             AND (UserAccessCode IS NULL OR UserAccessCode = '')",
            params![new_code, mayhem_id],
        )? > 0;
        Ok((token_fixed, code_fixed))
    }

    /// Oprava účtu: doplní chybějící uživatelské jméno
    /// (jen NULL/prázdné). Vrací, jestli se něco změnilo.
    pub fn repair_username(&self, mayhem_id: &str, username: &str) -> Result<bool, DbError> {
        Ok(self.lock().execute(
            "UPDATE UserData SET UserName = ?1 WHERE MayhemId = ?2
             AND (UserName IS NULL OR TRIM(UserName) = '')",
            params![username, mayhem_id],
        )? > 0)
    }

    /// Atomicky si nárokuje uvítací donuty hráče: `true` jen
    /// při prvním nároku (záznam v `PlayerRewards` vznikne,
    /// resp. se doplní `welcome_granted_at`), opakovaně `false`.
    /// Tabulka je aditivní – starší databáze ji nemají a schéma
    /// ji při otevření doplní, originální server ji ignoruje.
    pub fn claim_welcome_reward(&self, mayhem_id: &str, now: i64) -> Result<bool, DbError> {
        let changed = self.lock().execute(
            "INSERT INTO PlayerRewards (mayhem_id, welcome_granted_at)
             VALUES (?1, ?2)
             ON CONFLICT(mayhem_id) DO UPDATE SET welcome_granted_at = ?2
             WHERE PlayerRewards.welcome_granted_at IS NULL",
            params![mayhem_id, now],
        )?;
        Ok(changed > 0)
    }

    /// Uvolní nárok na uvítací donuty (když připsání selhalo),
    /// aby šly připsat při dalším pokusu.
    pub fn release_welcome_reward(&self, mayhem_id: &str) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE PlayerRewards SET welcome_granted_at = NULL WHERE mayhem_id = ?1",
            params![mayhem_id],
        )?;
        Ok(())
    }

    /// Atomicky si nárokuje denní odměnu za den `day`
    /// (`YYYY-MM-DD`, UTC): `Some(předchozí_den)` při prvním
    /// nároku daný den (předchozí hodnota pro případné
    /// uvolnění), `None`, když už hráč dnes (nebo později)
    /// odměnu nárokoval – opakované přihlášení nezdvojuje.
    pub fn claim_daily_reward(
        &self,
        mayhem_id: &str,
        day: &str,
    ) -> Result<Option<Option<String>>, DbError> {
        let conn = self.lock();
        let previous: Option<Option<String>> = conn
            .query_row(
                "SELECT last_daily_reward_day FROM PlayerRewards WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| row.get(0),
            )
            .optional()?;
        match &previous {
            Some(Some(last)) if last.as_str() >= day => return Ok(None),
            _ => {}
        }
        conn.execute(
            "INSERT INTO PlayerRewards (mayhem_id, last_daily_reward_day)
             VALUES (?1, ?2)
             ON CONFLICT(mayhem_id) DO UPDATE SET last_daily_reward_day = ?2",
            params![mayhem_id, day],
        )?;
        Ok(Some(previous.flatten()))
    }

    /// Uvolní nárok na denní odměnu (když připsání selhalo):
    /// vrátí evidenci na předchozí den, jen pokud mezitím
    /// nepřibyl novější nárok.
    pub fn release_daily_reward(
        &self,
        mayhem_id: &str,
        day: &str,
        previous: Option<&str>,
    ) -> Result<(), DbError> {
        self.lock().execute(
            "UPDATE PlayerRewards SET last_daily_reward_day = ?3
             WHERE mayhem_id = ?1 AND last_daily_reward_day = ?2",
            params![mayhem_id, day, previous],
        )?;
        Ok(())
    }

    /// Poslední den denní odměny hráče (`YYYY-MM-DD`, UTC),
    /// pokud nějakou dostal. Pro testy a přehled.
    pub fn last_daily_reward_day(&self, mayhem_id: &str) -> Result<Option<String>, DbError> {
        let day = self
            .read_lock()
            .query_row(
                "SELECT last_daily_reward_day FROM PlayerRewards WHERE mayhem_id = ?1",
                params![mayhem_id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?;
        Ok(day.flatten())
    }

    /// Hráči pro žebříček: jméno, MayhemId a cesta k landu
    /// (MayhemId/cesta jsou jen pro interní načtení úrovně,
    /// do žebříčku se nikdy neposílají). Jen hráči se jménem.
    pub fn leaderboard_players(&self) -> Result<Vec<(String, String, Option<String>)>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT UserName, MayhemId, LandSavePath FROM UserData
             WHERE UserName IS NOT NULL AND TRIM(UserName) != ''
               AND MayhemId IS NOT NULL AND MayhemId != ''",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Zapíše přihlášení hráče do hry (connect auth/token):
    /// kdy, kdo (MayhemId/UserId/jméno), IP pokud je známá,
    /// metoda a výsledek (`ok` / `banned` / `not_whitelisted`).
    /// Nikdy tokeny ani hesla. Drží se posledních
    /// [`PLAYER_LOGINS_KEEP`] záznamů, starší se při zápisu mažou.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_player_login(
        &self,
        mayhem_id: &str,
        user_id: Option<i64>,
        user_name: Option<&str>,
        ip: &str,
        method: &str,
        result: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO PlayerLogins
                 (mayhem_id, user_id, user_name, ip, method, result, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                mayhem_id, user_id, user_name, ip, method, result, created_at
            ],
        )?;
        conn.execute(
            "DELETE FROM PlayerLogins
             WHERE id NOT IN (
                 SELECT id FROM PlayerLogins ORDER BY id DESC LIMIT ?1
             )",
            params![PLAYER_LOGINS_KEEP],
        )?;
        Ok(())
    }

    /// Posledních `limit` přihlášení, nejnovější první;
    /// `mayhem_id` volitelně filtruje na jednoho hráče.
    pub fn list_player_logins(
        &self,
        limit: i64,
        mayhem_id: Option<&str>,
    ) -> Result<Vec<PlayerLogin>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, mayhem_id, user_id, user_name, ip, method, result, created_at
             FROM PlayerLogins
             WHERE ?1 IS NULL OR mayhem_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![mayhem_id, limit.clamp(1, 1000)], |row| {
            Ok(PlayerLogin {
                id: row.get(0)?,
                mayhem_id: row.get(1)?,
                user_id: row.get(2)?,
                user_name: row.get(3)?,
                ip: row.get(4)?,
                method: row.get(5)?,
                result: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // --- Zařízení/session hráčů (session conflict) ---

    /// Zaznamená úspěšné přihlášení zařízení hráče
    /// (jen otisk identifikátoru, viz
    /// [`crate::admin_auth::player_device_hash`]).
    /// Konflikt = jiné neodvolané zařízení téhož účtu
    /// bylo viděno v okně
    /// [`PLAYER_DEVICE_CONFLICT_WINDOW_SECS`]; obě strany
    /// se označí `conflict`. Přihlášení samo se nikdy
    /// neblokuje – model je přehledový a odvolání řeší
    /// rotace tokenu. Nové přihlášení odvolané zařízení
    /// znovu aktivuje (hráč se prokazatelně přihlásil).
    /// Záznamy neviděné přes 180 dní se uklidí.
    pub fn record_player_device_login(
        &self,
        mayhem_id: &str,
        user_id: Option<i64>,
        device_hash: &str,
        source: &str,
        now: i64,
    ) -> Result<PlayerDeviceLogin, DbError> {
        let conn = self.lock();
        conn.execute(
            "DELETE FROM PlayerDeviceSession
             WHERE mayhem_id = ?1 AND last_seen_at < ?2",
            params![mayhem_id, now - 180 * 24 * 3600],
        )?;
        conn.execute(
            "INSERT INTO PlayerDeviceSession
                 (mayhem_id, user_id, device_hash, source,
                  first_seen_at, last_seen_at, login_count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1)
             ON CONFLICT(mayhem_id, device_hash) DO UPDATE SET
                 user_id = excluded.user_id,
                 source = excluded.source,
                 last_seen_at = excluded.last_seen_at,
                 login_count = login_count + 1,
                 revoked_at = NULL",
            params![mayhem_id, user_id, device_hash, source, now],
        )?;
        let device_id: i64 = conn.query_row(
            "SELECT id FROM PlayerDeviceSession
             WHERE mayhem_id = ?1 AND device_hash = ?2",
            params![mayhem_id, device_hash],
            |row| row.get(0),
        )?;
        let other_active: i64 = conn.query_row(
            "SELECT COUNT(*) FROM PlayerDeviceSession
             WHERE mayhem_id = ?1 AND id != ?2
               AND revoked_at IS NULL AND last_seen_at >= ?3",
            params![
                mayhem_id,
                device_id,
                now - PLAYER_DEVICE_CONFLICT_WINDOW_SECS
            ],
            |row| row.get(0),
        )?;
        let conflict = other_active > 0;
        if conflict {
            conn.execute(
                "UPDATE PlayerDeviceSession
                 SET conflict = 1, conflict_at = ?3
                 WHERE mayhem_id = ?1 AND revoked_at IS NULL
                   AND (id = ?2 OR last_seen_at >= ?4)",
                params![
                    mayhem_id,
                    device_id,
                    now,
                    now - PLAYER_DEVICE_CONFLICT_WINDOW_SECS
                ],
            )?;
        }
        Ok(PlayerDeviceLogin {
            device_id,
            conflict,
            other_active: other_active.max(0) as usize,
        })
    }

    /// Zařízení hráčů pro přehled v dashboardu
    /// (nejnověji viděná první); `mayhem_id` volitelně
    /// filtruje na jednoho hráče. Vrací i otisk, volající
    /// z něj ukazuje jen krátký prefix.
    pub fn list_player_device_sessions(
        &self,
        mayhem_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<PlayerDeviceSession>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, mayhem_id, user_id, device_hash, source,
                    first_seen_at, last_seen_at, login_count,
                    conflict, conflict_at, revoked_at
             FROM PlayerDeviceSession
             WHERE ?1 IS NULL OR mayhem_id = ?1
             ORDER BY last_seen_at DESC, id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![mayhem_id, limit.clamp(1, 1000)], |row| {
            Ok(PlayerDeviceSession {
                id: row.get(0)?,
                mayhem_id: row.get(1)?,
                user_id: row.get(2)?,
                device_hash: row.get(3)?,
                source: row.get(4)?,
                first_seen_at: row.get(5)?,
                last_seen_at: row.get(6)?,
                login_count: row.get(7)?,
                conflict: row.get::<_, i64>(8)? != 0,
                conflict_at: row.get(9)?,
                revoked_at: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Odvolá zařízení hráče kromě volitelně ponechaného
    /// (`keep_device_id` musí patřit hráči, jinak vrací
    /// `None` a nic nemění). Konflikt příznaky se čistí.
    /// Samotné odvolání tokenu řeší rotace credentials;
    /// tohle je evidence pro přehled. Vrací počet
    /// odvolaných zařízení.
    pub fn revoke_player_device_sessions(
        &self,
        mayhem_id: &str,
        keep_device_id: Option<i64>,
        now: i64,
    ) -> Result<Option<usize>, DbError> {
        let conn = self.lock();
        if let Some(keep) = keep_device_id {
            let belongs: bool = conn.query_row(
                "SELECT COUNT(*) FROM PlayerDeviceSession
                 WHERE mayhem_id = ?1 AND id = ?2",
                params![mayhem_id, keep],
                |row| row.get::<_, i64>(0),
            )? > 0;
            if !belongs {
                return Ok(None);
            }
            conn.execute(
                "UPDATE PlayerDeviceSession
                 SET revoked_at = NULL, conflict = 0, conflict_at = NULL
                 WHERE mayhem_id = ?1 AND id = ?2",
                params![mayhem_id, keep],
            )?;
        }
        // Počet ostatních zařízení (i těch už označených
        // rotací tokenu, která běží před tímhle voláním).
        let others: i64 = conn.query_row(
            "SELECT COUNT(*) FROM PlayerDeviceSession
             WHERE mayhem_id = ?1 AND (?2 IS NULL OR id != ?2)",
            params![mayhem_id, keep_device_id],
            |row| row.get(0),
        )?;
        conn.execute(
            "UPDATE PlayerDeviceSession
             SET revoked_at = COALESCE(revoked_at, ?2),
                 conflict = 0, conflict_at = NULL
             WHERE mayhem_id = ?1
               AND (?3 IS NULL OR id != ?3)",
            params![mayhem_id, now, keep_device_id],
        )?;
        Ok(Some(others.max(0) as usize))
    }

    /// Přesune záznamy zařízení z anonymního účtu na
    /// registrovaný po sloučení města, aby přehled
    /// i detekce konfliktu pokračovaly na novém účtu.
    /// Stejný otisk na cíli se sloučí (novější časy,
    /// součet přihlášení). Best effort volajícího –
    /// selhání nesmí shodit samotné sloučení města.
    pub fn transfer_player_device_sessions(
        &self,
        from_mayhem_id: &str,
        to_mayhem_id: &str,
        to_user_id: Option<i64>,
    ) -> Result<usize, DbError> {
        if from_mayhem_id == to_mayhem_id {
            return Ok(0);
        }
        let conn = self.lock();
        let moved = conn.execute(
            "INSERT INTO PlayerDeviceSession
                 (mayhem_id, user_id, device_hash, source,
                  first_seen_at, last_seen_at, login_count,
                  conflict, conflict_at, revoked_at)
             SELECT ?2, ?3, device_hash, source,
                    first_seen_at, last_seen_at, login_count,
                    conflict, conflict_at, revoked_at
             FROM PlayerDeviceSession WHERE mayhem_id = ?1
             ON CONFLICT(mayhem_id, device_hash) DO UPDATE SET
                 user_id = excluded.user_id,
                 first_seen_at = MIN(first_seen_at, excluded.first_seen_at),
                 last_seen_at = MAX(last_seen_at, excluded.last_seen_at),
                 login_count = login_count + excluded.login_count",
            params![from_mayhem_id, to_mayhem_id, to_user_id],
        )?;
        conn.execute(
            "DELETE FROM PlayerDeviceSession WHERE mayhem_id = ?1",
            params![from_mayhem_id],
        )?;
        Ok(moved)
    }

    // --- Audit log admin akcí ---

    /// Zapíše záznam do audit logu: kdo (`actor` – e-mail
    /// účtu, `x-admin-key`, nebo `system`), s jakou rolí
    /// (`role` – `admin`/`moderator`/`system`), co (`action`),
    /// kdy (`created_at`, unix sekundy) a detail bez citlivých
    /// dat (nikdy hesla, kódy ani secrety – hlídají volající).
    /// Drží se posledních [`AUDIT_LOG_KEEP`] záznamů, aby
    /// tabulka nerostla donekonečna.
    pub fn insert_audit_log(
        &self,
        actor: &str,
        role: &str,
        action: &str,
        detail: &str,
        created_at: i64,
    ) -> Result<(), DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO AdminAuditLog (actor, role, action, detail, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![actor, role, action, detail, created_at],
        )?;
        conn.execute(
            "DELETE FROM AdminAuditLog
             WHERE id NOT IN (
                 SELECT id FROM AdminAuditLog ORDER BY id DESC LIMIT ?1
             )",
            params![AUDIT_LOG_KEEP],
        )?;
        Ok(())
    }

    /// Posledních `limit` záznamů audit logu, nejnovější první.
    pub fn list_audit_log(&self, limit: i64) -> Result<Vec<AuditEntry>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, actor, role, action, detail, created_at
             FROM AdminAuditLog ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 1000)], |row| {
            Ok(AuditEntry {
                id: row.get(0)?,
                actor: row.get(1)?,
                role: row.get(2)?,
                action: row.get(3)?,
                detail: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // --- Plánované eventy (tabulka EventSchedule) ---

    /// Vytvoří naplánovaný event: v okně `starts_at`..`ends_at`
    /// (unix sekundy) se automaticky použije `lobby_time_ms`
    /// jako herní čas. Vrací id nového záznamu.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_event_schedule(
        &self,
        name: &str,
        lobby_time_ms: i64,
        starts_at: i64,
        ends_at: i64,
        created_by: &str,
        now: i64,
    ) -> Result<i64, DbError> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO EventSchedule
                 (name, lobby_time_ms, starts_at, ends_at, enabled,
                  created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?6)",
            params![name, lobby_time_ms, starts_at, ends_at, created_by, now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Všechny naplánované eventy, seřazené podle začátku.
    pub fn list_event_schedules(&self) -> Result<Vec<EventSchedule>, DbError> {
        let conn = self.read_lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, name, lobby_time_ms, starts_at, ends_at, enabled,
                    created_by, created_at, updated_at
             FROM EventSchedule ORDER BY starts_at, id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(EventSchedule {
                id: row.get(0)?,
                name: row.get(1)?,
                lobby_time_ms: row.get(2)?,
                starts_at: row.get(3)?,
                ends_at: row.get(4)?,
                enabled: row.get::<_, i64>(5)? != 0,
                created_by: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_event_schedule(&self, id: i64) -> Result<usize, DbError> {
        Ok(self
            .lock()
            .execute("DELETE FROM EventSchedule WHERE id = ?1", params![id])?)
    }

    pub fn set_event_schedule_enabled(
        &self,
        id: i64,
        enabled: bool,
        now: i64,
    ) -> Result<usize, DbError> {
        Ok(self.lock().execute(
            "UPDATE EventSchedule SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
            params![i64::from(enabled), now, id],
        )?)
    }

    // --- Statistiky pro dashboard ---

    /// Denní statistiky za posledních `days` dní (včetně dneška,
    /// dny v UTC): aktivní hráči = počet různých MayhemId
    /// s úspěšným přihlášením (`PlayerLogins`, result `ok`)
    /// v daný den, nové účty = účty s `CreatedAt` v daný den
    /// (starší účty bez `CreatedAt` se nepočítají a hlásí se
    /// zvlášť jako `unknown_created_accounts`).
    pub fn daily_stats(&self, days: i64, now: i64) -> Result<DashboardStats, DbError> {
        let days = days.clamp(1, 366);
        let today_start = now.div_euclid(86_400) * 86_400;
        let first_day = today_start - (days - 1) * 86_400;
        let end_exclusive = today_start + 86_400;
        let mut series: Vec<DailyStat> = (0..days)
            .map(|i| DailyStat {
                day_start: first_day + i * 86_400,
                active_players: 0,
                new_accounts: 0,
            })
            .collect();
        let conn = self.read_lock();
        // Aktivní hráči: unikátní MayhemId na den i za celé období.
        let mut per_day: Vec<std::collections::HashSet<String>> =
            (0..days).map(|_| Default::default()).collect();
        let mut distinct_active: std::collections::HashSet<String> = Default::default();
        {
            let mut stmt = conn.prepare_cached(
                "SELECT mayhem_id, created_at FROM PlayerLogins
                 WHERE result = 'ok' AND created_at >= ?1 AND created_at < ?2",
            )?;
            let rows = stmt.query_map(params![first_day, end_exclusive], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (mayhem_id, created_at) = row?;
                let index = ((created_at - first_day) / 86_400) as usize;
                if index < per_day.len() {
                    per_day[index].insert(mayhem_id.clone());
                }
                distinct_active.insert(mayhem_id);
            }
        }
        for (stat, players) in series.iter_mut().zip(per_day.iter()) {
            stat.active_players = players.len() as i64;
        }
        // Nové účty podle CreatedAt.
        {
            let mut stmt = conn.prepare_cached(
                "SELECT CreatedAt FROM UserData
                 WHERE CreatedAt IS NOT NULL AND CreatedAt >= ?1 AND CreatedAt < ?2",
            )?;
            let rows = stmt.query_map(params![first_day, end_exclusive], |row| {
                row.get::<_, i64>(0)
            })?;
            for row in rows {
                let created_at = row?;
                let index = ((created_at - first_day) / 86_400) as usize;
                if index < series.len() {
                    series[index].new_accounts += 1;
                }
            }
        }
        let total_users: i64 =
            conn.query_row("SELECT COUNT(*) FROM UserData", [], |row| row.get(0))?;
        let unknown_created_accounts: i64 = conn.query_row(
            "SELECT COUNT(*) FROM UserData WHERE CreatedAt IS NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(DashboardStats {
            series,
            distinct_active_players: distinct_active.len() as i64,
            total_users,
            unknown_created_accounts,
        })
    }
}

/// Naplánovaný event (tabulka EventSchedule): v okně
/// `starts_at`..`ends_at` (unix sekundy) se jako herní čas
/// (lobby/time) automaticky použije `lobby_time_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct EventSchedule {
    pub id: i64,
    /// Popisek od admina (může být prázdný).
    pub name: String,
    /// Herní čas eventu v milisekundách (jako ruční lobbyTime).
    pub lobby_time_ms: i64,
    /// Začátek okna, unix sekundy.
    pub starts_at: i64,
    /// Konec okna (výlučně), unix sekundy.
    pub ends_at: i64,
    pub enabled: bool,
    /// Kdo plán vytvořil (e-mail admina, nebo `x-admin-key`).
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Jeden den statistik dashboardu (den začíná o půlnoci UTC).
#[derive(Debug, Clone, PartialEq)]
pub struct DailyStat {
    /// Začátek dne, unix sekundy (UTC).
    pub day_start: i64,
    /// Různí hráči s úspěšným přihlášením v daný den.
    pub active_players: i64,
    /// Účty vzniklé v daný den (podle `UserData.CreatedAt`).
    pub new_accounts: i64,
}

/// Denní statistiky + souhrny pro dashboard (viz
/// [`Database::daily_stats`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DashboardStats {
    pub series: Vec<DailyStat>,
    /// Různí aktivní hráči za celé období.
    pub distinct_active_players: i64,
    pub total_users: i64,
    /// Účty bez známého data vzniku (starší než CreatedAt).
    pub unknown_created_accounts: i64,
}

/// Kolik záznamů přehledu přihlášení se drží (starší se při
/// zápisu mažou, stejně jako audit log).
pub const PLAYER_LOGINS_KEEP: i64 = 10_000;

/// Ban/whitelist stav hráče (tabulka PlayerAccess). Hráč bez
/// záznamu má výchozí hodnoty: nezabanovaný, mimo whitelist.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerAccess {
    pub mayhem_id: String,
    pub banned: bool,
    /// Důvod banu zadaný adminem (zobrazí se hráči při odmítnutí).
    pub ban_reason: Option<String>,
    /// Unix sekundy banu.
    pub banned_at: Option<i64>,
    /// Kdo banoval (e-mail admina, nebo `x-admin-key`).
    pub banned_by: Option<String>,
    pub whitelisted: bool,
    /// Stav schválení pro veřejný režim: `approved`
    /// (výchozí i pro existující účty), `pending` (čeká na
    /// schválení) nebo `blocked` (moderátorem blokovaný).
    /// Vynucuje se jen při zapnutém veřejném režimu.
    pub approval_status: String,
    /// Kdo naposledy měnil stav schválení.
    pub moderated_by: Option<String>,
    /// Unix sekundy poslední moderace.
    pub moderated_at: Option<i64>,
    /// Verze TOS, kterou hráč naposledy přijal.
    pub tos_version: Option<String>,
    /// Unix sekundy přijetí TOS.
    pub tos_accepted_at: Option<i64>,
    /// Stav avataru: `approved` (výchozí), `pending`
    /// (čeká na moderaci ve veřejném režimu) nebo
    /// `rejected` (zamítnutý, servíruje se výchozí).
    pub avatar_status: String,
    /// Unix sekundy poslední změny avataru (upload);
    /// základ cooldownu.
    pub avatar_updated_at: Option<i64>,
    /// Kdo naposledy moderoval avatar.
    pub avatar_moderated_by: Option<String>,
    /// Unix sekundy poslední moderace avataru.
    pub avatar_moderated_at: Option<i64>,
    /// Volba režimu user dashboardu hráče (`simple`/`full`);
    /// `None` = hráč si ještě nevybral, platí cookie nebo
    /// výchozí režim z konfigurace.
    pub userdash_mode: Option<String>,
}

impl Default for PlayerAccess {
    fn default() -> Self {
        Self {
            mayhem_id: String::new(),
            banned: false,
            ban_reason: None,
            banned_at: None,
            banned_by: None,
            whitelisted: false,
            approval_status: "approved".to_owned(),
            moderated_by: None,
            moderated_at: None,
            tos_version: None,
            tos_accepted_at: None,
            avatar_status: "approved".to_owned(),
            avatar_updated_at: None,
            avatar_moderated_by: None,
            avatar_moderated_at: None,
            userdash_mode: None,
        }
    }
}

impl PlayerAccess {
    /// Je účet schválený pro veřejný režim? Neznámá/prázdná
    /// hodnota ze starší databáze se bere jako schválená,
    /// aby existující hráči nebyli omylem zamknuti.
    pub fn is_approved(&self) -> bool {
        matches!(self.approval_status.as_str(), "" | "approved")
    }

    /// Přijal hráč právě tuhle verzi TOS?
    pub fn tos_accepted(&self, version: &str) -> bool {
        self.tos_version.as_deref() == Some(version)
    }
}

/// Řádek tabulky PlayerLogins – jedno přihlášení hráče do hry.
/// Bez citlivých dat (žádné tokeny/hesla).
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerLogin {
    pub id: i64,
    pub mayhem_id: String,
    pub user_id: Option<i64>,
    pub user_name: Option<String>,
    /// IP klienta, pokud je známá (jinak prázdná).
    pub ip: String,
    /// `connect_auth` / `connect_token` / `connect_tokeninfo`.
    pub method: String,
    /// `ok` / `banned` / `not_whitelisted`.
    pub result: String,
    /// Unix sekundy.
    pub created_at: i64,
}

/// Důvěryhodné zařízení admin 2FA (tabulka
/// `AdminTrustedDevice`): v DB je jen SHA-256 hash tokenu
/// cookie, nikdy token sám. `label` je hrubý popis
/// prohlížeče/OS pro přehled, ne otisk zařízení.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminTrustedDevice {
    pub id: i64,
    pub email: String,
    pub label: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_used_at: Option<i64>,
}

/// Zařízení/session hráče pro session-conflict model
/// (tabulka `PlayerDeviceSession`): `device_hash` je
/// SHA-256 otisk existujícího identifikátoru
/// (`advertising_id`, případně IP+User-Agent), hodnota
/// sama se neukládá. `conflict` = v okně souběžného
/// přihlášení bylo aktivní i jiné zařízení téhož účtu.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerDeviceSession {
    pub id: i64,
    pub mayhem_id: String,
    pub user_id: Option<i64>,
    pub device_hash: String,
    /// `advertising_id` / `ip_user_agent`.
    pub source: String,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub login_count: i64,
    pub conflict: bool,
    pub conflict_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

/// Výsledek zápisu přihlášení zařízení hráče.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerDeviceLogin {
    pub device_id: i64,
    /// Jiné zařízení téhož účtu bylo aktivní v okně
    /// souběžného přihlášení (session conflict).
    pub conflict: bool,
    /// Počet ostatních aktivních zařízení v okně.
    pub other_active: usize,
}

/// Okno souběžného přihlášení pro session conflict:
/// jiné zařízení viděné v posledních 15 minutách.
pub const PLAYER_DEVICE_CONFLICT_WINDOW_SECS: i64 = 15 * 60;

/// Kolik záznamů audit logu se drží (starší se při zápisu mažou).
pub const AUDIT_LOG_KEEP: i64 = 10_000;

/// Řádek tabulky AdminAuditLog – jedna významná admin akce.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    pub id: i64,
    /// E-mail účtu, `x-admin-key` pro API klienty, nebo `system`.
    pub actor: String,
    /// Role aktéra v době akce (`admin`/`moderator`/`system`;
    /// prázdné u záznamů před zavedením rolí).
    pub role: String,
    pub action: String,
    /// Detail bez citlivých dat (nikdy hesla/kódy/secrety).
    pub detail: String,
    /// Unix sekundy.
    pub created_at: i64,
}

/// Výsledek změny role / smazání účtu dashboardu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminAccountChange {
    Done,
    NotFound,
    /// Posledního admina nelze degradovat ani smazat.
    LastAdmin,
}

/// Sloupce účtu dashboardu pro SELECTy (pořadí musí sedět
/// s [`admin_account_from_row`]).
const ADMIN_ACCOUNT_COLUMNS: &str = "email, password_hash, totp_secret, totp_enabled, \
    recovery_codes_hashes, created_at, role, invite_token_hash, \
    invite_expires_at, invited_by";

fn admin_account_from_row(row: &rusqlite::Row<'_>) -> Result<AdminAccount, rusqlite::Error> {
    Ok(AdminAccount {
        email: row.get(0)?,
        password_hash: row.get(1)?,
        totp_secret: row.get(2)?,
        totp_enabled: row.get::<_, i64>(3)? != 0,
        recovery_codes_hashes: row.get(4)?,
        created_at: row.get(5)?,
        // Neznámá role v DB = nejmenší oprávnění.
        role: AdminRole::parse(&row.get::<_, String>(6)?).unwrap_or(AdminRole::TownOperator),
        invite_pending: row.get::<_, Option<String>>(7)?.is_some(),
        invite_expires_at: row.get(8)?,
        invited_by: row.get(9)?,
    })
}

/// Řádek tabulky AdminAccount – účet admin dashboardu.
/// Heslo je jen argon2 hash (u čekající pozvánky prázdné),
/// záložní kódy jen SHA-256 hashe (JSON pole), TOTP secret
/// base32. Hash pozvánkového tokenu se ven nevystavuje,
/// jen příznak `invite_pending`.
#[derive(Debug, Clone, PartialEq)]
pub struct AdminAccount {
    pub email: String,
    pub password_hash: String,
    pub totp_secret: Option<String>,
    pub totp_enabled: bool,
    pub recovery_codes_hashes: Option<String>,
    /// Unix sekundy vytvoření účtu.
    pub created_at: i64,
    pub role: AdminRole,
    /// Účet čeká na přijetí pozvánky (nemá heslo, nejde se
    /// přihlásit, dokud si ho přes jednorázový odkaz nenastaví).
    pub invite_pending: bool,
    pub invite_expires_at: Option<i64>,
    pub invited_by: Option<String>,
}

/// Řádek tabulky FriendVisits (modul 20).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendVisit {
    pub visitor_mayhem_id: String,
    pub visit_time: i64,
    pub actions: i64,
}

/// Řádek tabulky FriendActions (modul 20).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendAction {
    pub visitor_name: Option<String>,
    pub building_instance: i64,
    pub action_type: Option<String>,
    pub is_building: bool,
    pub action_time: i64,
}

/// Strop počtu přátel ve friendData odpovědi (klient
/// víc nečeká; řazení je deterministické, viz
/// [`Database::accepted_friends_with_land`]).
pub const FRIEND_DATA_LIMIT: i64 = 50;

/// Přijatý přítel pro friendData (i bez land souboru).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendLandEntry {
    pub mayhem_id: String,
    pub land_save_path: Option<String>,
    pub user_name: Option<String>,
    pub last_played_time: Option<i64>,
}

/// Výsledek vytvoření pozvánky
/// ([`Database::create_pending_invitation`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteOutcome {
    Created,
    /// Vztah už existuje (status pending/accepted).
    AlreadyExists(String),
    SelfInvite,
    SenderNotFound,
    TargetNotFound,
}

/// Výsledek přijetí pozvánky
/// ([`Database::accept_invitation_resolved`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptOutcome {
    Accepted,
    /// Pending pozvánka v tomto směru neexistuje.
    NotFound,
    SelfInvite,
    SenderNotFound,
    TargetNotFound,
}

/// Řádek seznamu přátel/pozvánek (join UserData + Friends).
#[derive(Debug, Clone, PartialEq)]
pub struct FriendEntry {
    pub mayhem_id: Option<String>,
    pub user_name: Option<String>,
    /// Unix sekundy (Friends.createdAt).
    pub created_at: i64,
}

/// Přijatý přítel pro town viewer (bez e-mailu a tokenů).
#[derive(Debug, Clone, PartialEq)]
pub struct TownFriend {
    pub mayhem_id: Option<String>,
    pub user_name: Option<String>,
    pub land_save_path: Option<String>,
}

/// Schéma totožné s `setup.js` originálu (včetně názvů indexů).
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS UserData (
    MayhemId TEXT UNIQUE,
    UserId INT UNIQUE,
    UserName TEXT UNIQUE,
    UserEmail TEXT UNIQUE,
    UserCred INT,
    UserAccessToken TEXT UNIQUE,
    UserAccessCode TEXT UNIQUE,
    UserRefreshToken TEXT UNIQUE,
    SessionId TEXT UNIQUE,
    SessionKey TEXT UNIQUE,
    WholeLandToken TEXT,
    LandSavePath TEXT,
    CurrencySavePath TEXT,
    AdvertisingId TEXT,
    LastPlayedTime INTEGER,
    CreatedAt INTEGER
);
CREATE INDEX IF NOT EXISTS idx_userid ON UserData(UserId);
CREATE INDEX IF NOT EXISTS idx_mayhemid ON UserData(MayhemId);
CREATE INDEX IF NOT EXISTS idx_last_played_time ON UserData(LastPlayedTime);
CREATE TABLE IF NOT EXISTS Friends (
    ownerMayhemId TEXT,
    friendMayhemId TEXT,
    status TEXT,
    createdAt INTEGER
);
CREATE INDEX IF NOT EXISTS idx_friends_owner_status ON Friends(ownerMayhemId, status);
CREATE INDEX IF NOT EXISTS idx_friends_friend_status ON Friends(friendMayhemId, status);
CREATE INDEX IF NOT EXISTS idx_friends_created ON Friends(createdAt);
CREATE TABLE IF NOT EXISTS FriendVisits (
    visitorMayhemId TEXT,
    landOwnerMayhemId TEXT,
    visitTime INTEGER,
    actions INTEGER DEFAULT 0,
    PRIMARY KEY (visitorMayhemId, landOwnerMayhemId)
);
CREATE INDEX IF NOT EXISTS idx_friendvisits_owner ON FriendVisits(landOwnerMayhemId, visitTime);
CREATE TABLE IF NOT EXISTS FriendActions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    visitorMayhemId TEXT,
    visitorName TEXT,
    landOwnerMayhemId TEXT,
    buildingInstance INTEGER,
    actionType TEXT,
    actionTime INTEGER,
    isBuilding INTEGER DEFAULT 1
);
CREATE INDEX IF NOT EXISTS idx_friendactions_owner ON FriendActions(landOwnerMayhemId, actionTime);
CREATE INDEX IF NOT EXISTS idx_friendactions_visitor ON FriendActions(visitorMayhemId, landOwnerMayhemId);
CREATE TABLE IF NOT EXISTS AdminAccount (
    email TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    totp_secret TEXT,
    totp_enabled INTEGER NOT NULL DEFAULT 0,
    recovery_codes_hashes TEXT,
    created_at INTEGER NOT NULL,
    role TEXT NOT NULL DEFAULT 'admin',
    invite_token_hash TEXT,
    invite_expires_at INTEGER,
    invited_by TEXT
);
CREATE TABLE IF NOT EXISTS AdminAuditLog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    actor TEXT NOT NULL,
    role TEXT NOT NULL DEFAULT '',
    action TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_admin_audit_log_created
    ON AdminAuditLog(created_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS PlayerAccess (
    mayhem_id TEXT PRIMARY KEY,
    banned INTEGER NOT NULL DEFAULT 0,
    ban_reason TEXT,
    banned_at INTEGER,
    banned_by TEXT,
    whitelisted INTEGER NOT NULL DEFAULT 0,
    approval_status TEXT NOT NULL DEFAULT 'approved',
    moderated_by TEXT,
    moderated_at INTEGER,
    tos_version TEXT,
    tos_accepted_at INTEGER,
    avatar_status TEXT NOT NULL DEFAULT 'approved',
    avatar_updated_at INTEGER,
    avatar_moderated_by TEXT,
    avatar_moderated_at INTEGER,
    userdash_mode TEXT,
    updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS PlayerLogins (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mayhem_id TEXT NOT NULL,
    user_id INTEGER,
    user_name TEXT,
    ip TEXT NOT NULL DEFAULT '',
    method TEXT NOT NULL,
    result TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_player_logins_created
    ON PlayerLogins(created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_player_logins_mayhem
    ON PlayerLogins(mayhem_id, id DESC);
CREATE TABLE IF NOT EXISTS EventSchedule (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL DEFAULT '',
    lobby_time_ms INTEGER NOT NULL,
    starts_at INTEGER NOT NULL,
    ends_at INTEGER NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_by TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_event_schedule_window
    ON EventSchedule(enabled, starts_at, ends_at);
CREATE TABLE IF NOT EXISTS VerificationCodes (
    email TEXT PRIMARY KEY,
    code_hash TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    provider TEXT NOT NULL DEFAULT 'local'
);
CREATE TABLE IF NOT EXISTS PlayerRewards (
    mayhem_id TEXT PRIMARY KEY,
    welcome_granted_at INTEGER,
    last_daily_reward_day TEXT
);
CREATE TABLE IF NOT EXISTS AdminTrustedDevice (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    email TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    last_used_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_admin_trusted_device_email
    ON AdminTrustedDevice(email, expires_at);
CREATE TABLE IF NOT EXISTS PlayerDeviceSession (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    mayhem_id TEXT NOT NULL,
    user_id INTEGER,
    device_hash TEXT NOT NULL,
    source TEXT NOT NULL,
    first_seen_at INTEGER NOT NULL,
    last_seen_at INTEGER NOT NULL,
    login_count INTEGER NOT NULL DEFAULT 1,
    conflict INTEGER NOT NULL DEFAULT 0,
    conflict_at INTEGER,
    revoked_at INTEGER,
    UNIQUE(mayhem_id, device_hash)
);
CREATE INDEX IF NOT EXISTS idx_player_device_mayhem
    ON PlayerDeviceSession(mayhem_id, last_seen_at DESC);
CREATE INDEX IF NOT EXISTS idx_player_device_conflict
    ON PlayerDeviceSession(conflict, last_seen_at DESC);
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_and_user_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        db.ping().unwrap();
        assert_eq!(db.user_count().unwrap(), 0);

        let user = UserRecord {
            mayhem_id: Some("3042000000000000".to_owned()),
            user_id: Some(1_000_000_000_000),
            user_name: Some("homer".to_owned()),
            last_played_time: Some(1_700_000_000_000),
            ..Default::default()
        };
        db.insert_user(&user).unwrap();
        assert_eq!(db.user_count().unwrap(), 1);
        assert_eq!(
            db.user_by_mayhem_id("3042000000000000").unwrap(),
            Some(user)
        );
        assert_eq!(db.user_by_mayhem_id("neexistuje").unwrap(), None);
    }

    #[test]
    fn audit_log_roundtrip_newest_first() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.list_audit_log(10).unwrap().is_empty());
        db.insert_audit_log("admin@example.com", "admin", "login", "", 1_700_000_000)
            .unwrap();
        db.insert_audit_log(
            "x-admin-key",
            "admin",
            "backup_create",
            "backup-1.zip",
            1_700_000_060,
        )
        .unwrap();
        let entries = db.list_audit_log(10).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].action, "backup_create");
        assert_eq!(entries[0].actor, "x-admin-key");
        assert_eq!(entries[0].role, "admin");
        assert_eq!(entries[1].role, "admin");
        assert_eq!(entries[0].detail, "backup-1.zip");
        assert_eq!(entries[1].action, "login");
        assert_eq!(db.list_audit_log(1).unwrap().len(), 1);
    }

    #[test]
    fn player_access_ban_whitelist_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        // Hráč bez záznamu: výchozí stav, přihlášení nic nebrání.
        let access = db.player_access("111").unwrap();
        assert!(!access.banned && !access.whitelisted);

        let access = db
            .set_player_whitelisted("111", true, 1_700_000_000)
            .unwrap();
        assert!(access.whitelisted && !access.banned);

        let access = db
            .set_player_banned("111", true, "podvádění", "admin@example.com", 1_700_000_060)
            .unwrap();
        assert!(access.banned);
        assert_eq!(access.ban_reason.as_deref(), Some("podvádění"));
        assert_eq!(access.banned_by.as_deref(), Some("admin@example.com"));
        assert!(access.whitelisted, "ban nesmí smazat whitelist");

        let access = db
            .set_player_banned("111", false, "", "admin@example.com", 1_700_000_120)
            .unwrap();
        assert!(!access.banned);
        assert_eq!(access.ban_reason, None);
        assert!(access.whitelisted);
        assert_eq!(db.all_player_access().unwrap().len(), 1);
    }

    #[test]
    fn player_logins_roundtrip_and_filter() {
        let db = Database::open_in_memory().unwrap();
        db.insert_player_login(
            "111",
            Some(1001),
            Some("Homer"),
            "127.0.0.1",
            "connect_auth",
            "ok",
            1_700_000_000,
        )
        .unwrap();
        db.insert_player_login(
            "222",
            Some(1002),
            Some("Marge"),
            "",
            "connect_token",
            "banned",
            1_700_000_060,
        )
        .unwrap();
        let all = db.list_player_logins(10, None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].mayhem_id, "222");
        assert_eq!(all[0].result, "banned");
        let filtered = db.list_player_logins(10, Some("111")).unwrap();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].ip, "127.0.0.1");
        assert_eq!(db.list_player_logins(1, None).unwrap().len(), 1);
    }

    #[test]
    fn event_schedule_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.list_event_schedules().unwrap().is_empty());
        let id = db
            .insert_event_schedule(
                "Halloween",
                1_700_000_000_000,
                1_800_000_000,
                1_800_086_400,
                "admin@example.com",
                1_700_000_000,
            )
            .unwrap();
        let schedules = db.list_event_schedules().unwrap();
        assert_eq!(schedules.len(), 1);
        assert_eq!(schedules[0].id, id);
        assert_eq!(schedules[0].name, "Halloween");
        assert!(schedules[0].enabled);
        assert_eq!(
            db.set_event_schedule_enabled(id, false, 1_700_000_060)
                .unwrap(),
            1
        );
        assert!(!db.list_event_schedules().unwrap()[0].enabled);
        assert_eq!(db.delete_event_schedule(id).unwrap(), 1);
        assert_eq!(db.delete_event_schedule(id).unwrap(), 0);
        assert!(db.list_event_schedules().unwrap().is_empty());
    }

    #[test]
    fn daily_stats_active_and_new_accounts() {
        let db = Database::open_in_memory().unwrap();
        // now = 2023-11-14T22:13:20Z; dnešek (UTC) začíná 1699920000.
        let now = 1_700_000_000;
        let today = 1_699_920_000;
        for (mayhem_id, user_id, created_at) in [
            ("111", 1001, Some(today + 3600)),
            ("222", 1002, Some(today - 86_400 + 3600)),
            ("333", 1003, None), // starší účet bez data vzniku
        ] {
            db.insert_user(&UserRecord {
                mayhem_id: Some(mayhem_id.to_owned()),
                user_id: Some(user_id),
                ..Default::default()
            })
            .unwrap();
            db.update_user_created_at(mayhem_id, created_at).unwrap();
        }
        // Aktivní: 111 dvakrát dnes (počítá se jednou), 222 dnes
        // i včera, odmítnuté přihlášení 333 se nepočítá.
        for (mayhem_id, result, at) in [
            ("111", "ok", today + 100),
            ("111", "ok", today + 200),
            ("222", "ok", today + 300),
            ("222", "ok", today - 86_400 + 300),
            ("333", "banned", today + 400),
            ("111", "ok", today - 20 * 86_400), // mimo 14denní okno
        ] {
            db.insert_player_login(mayhem_id, None, None, "", "connect_auth", result, at)
                .unwrap();
        }
        let stats = db.daily_stats(14, now).unwrap();
        assert_eq!(stats.series.len(), 14);
        assert_eq!(stats.series[13].day_start, today);
        assert_eq!(stats.series[13].active_players, 2);
        assert_eq!(stats.series[13].new_accounts, 1);
        assert_eq!(stats.series[12].active_players, 1);
        assert_eq!(stats.series[12].new_accounts, 1);
        assert_eq!(stats.series[0].active_players, 0);
        assert_eq!(stats.distinct_active_players, 2);
        assert_eq!(stats.total_users, 3);
        assert_eq!(stats.unknown_created_accounts, 1);
        assert_eq!(db.daily_stats(30, now).unwrap().series.len(), 30);
    }

    #[test]
    fn file_database_uses_wal() {
        let dir = std::env::temp_dir().join(format!("gsr-db-{}", uuid::Uuid::new_v4()));
        let path = dir.join("data/users.db");
        let db = Database::open(&path).unwrap();
        assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn admin_accounts_roles_invite_and_last_admin_guard() {
        let db = Database::open_in_memory().unwrap();
        // Setup vytvoří prvního admina; druhý setup neprojde.
        assert!(
            db.create_admin_account("a@example.com", "hash-a", 100)
                .unwrap()
        );
        assert!(
            !db.create_admin_account("b@example.com", "hash-b", 101)
                .unwrap()
        );
        let first = db.admin_account().unwrap().unwrap();
        assert_eq!(first.email, "a@example.com");
        assert_eq!(first.role, AdminRole::Admin);
        assert!(!first.invite_pending);

        // Pozvánka moderátora: bez hesla, duplicitní e-mail neprojde.
        assert!(
            db.create_invited_admin_account(
                "m@example.com",
                AdminRole::Moderator,
                "hash-tokenu",
                1_000,
                "a@example.com",
                102,
            )
            .unwrap()
        );
        assert!(
            !db.create_invited_admin_account(
                "m@example.com",
                AdminRole::Admin,
                "jiny",
                1_000,
                "a@example.com",
                103,
            )
            .unwrap()
        );
        let pending = db.admin_account_by_email("m@example.com").unwrap().unwrap();
        assert!(pending.invite_pending);
        assert_eq!(pending.password_hash, "");
        assert_eq!(pending.role, AdminRole::Moderator);
        assert_eq!(pending.invited_by.as_deref(), Some("a@example.com"));

        // Vypršelý / špatný token pozvánku nepřijme, platný ano
        // a podruhé už ne (jednorázový).
        assert!(
            db.accept_admin_invite("hash-tokenu", "hash-m", 1_001)
                .unwrap()
                .is_none()
        );
        assert!(
            db.accept_admin_invite("spatny", "hash-m", 500)
                .unwrap()
                .is_none()
        );
        let accepted = db
            .accept_admin_invite("hash-tokenu", "hash-m", 500)
            .unwrap()
            .unwrap();
        assert_eq!(accepted.email, "m@example.com");
        assert!(!accepted.invite_pending);
        assert!(
            db.accept_admin_invite("hash-tokenu", "hash-x", 500)
                .unwrap()
                .is_none()
        );
        // Aktivní účet nejde "znovu pozvat" (přepsat heslo).
        assert!(
            !db.refresh_admin_invite(
                "m@example.com",
                AdminRole::Admin,
                "novy",
                2_000,
                "a@example.com"
            )
            .unwrap()
        );

        // Posledního admina nelze degradovat ani smazat.
        assert_eq!(
            db.set_admin_role("a@example.com", AdminRole::Moderator)
                .unwrap(),
            AdminAccountChange::LastAdmin
        );
        assert_eq!(
            db.delete_admin_account_by_email("a@example.com").unwrap(),
            AdminAccountChange::LastAdmin
        );
        assert_eq!(
            db.set_admin_role("neexistuje@example.com", AdminRole::Admin)
                .unwrap(),
            AdminAccountChange::NotFound
        );
        // Po povýšení moderátora už degradace/smazání jde.
        assert_eq!(
            db.set_admin_role("m@example.com", AdminRole::Admin)
                .unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(
            db.set_admin_role("a@example.com", AdminRole::Moderator)
                .unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(db.admin_accounts().unwrap().len(), 2);
        assert_eq!(
            db.delete_admin_account_by_email("a@example.com").unwrap(),
            AdminAccountChange::Done
        );
        assert_eq!(db.admin_accounts().unwrap().len(), 1);
    }

    fn seed_friend_user(db: &Database, mayhem: &str, user_id: i64) {
        db.insert_user(&UserRecord {
            mayhem_id: Some(mayhem.to_owned()),
            user_id: Some(user_id),
            user_name: Some(format!("Hrac{mayhem}")),
            ..Default::default()
        })
        .unwrap();
    }

    #[test]
    fn invitation_id_resolution_and_rejections() {
        let db = Database::open_in_memory().unwrap();
        seed_friend_user(&db, "111", 1001);
        seed_friend_user(&db, "222", 1002);
        seed_friend_user(&db, "333", 1003);
        // MayhemId, UserId i personaId (= MayhemId) se resolvují.
        assert_eq!(db.resolve_mayhem_id("222").unwrap().as_deref(), Some("222"));
        assert_eq!(
            db.resolve_mayhem_id("1002").unwrap().as_deref(),
            Some("222")
        );
        assert_eq!(db.resolve_mayhem_id("9999").unwrap(), None);
        // Přesné username bez ohledu na velikost písmen také.
        assert_eq!(
            db.resolve_mayhem_id("hrac222").unwrap().as_deref(),
            Some("222")
        );
        // Pozvánka přes UserId cíle uloží MayhemId.
        assert_eq!(
            db.create_pending_invitation("111", "1002", 10).unwrap(),
            InviteOutcome::Created
        );
        assert_eq!(
            db.friend_status("111", "222").unwrap().as_deref(),
            Some("pending")
        );
        // Duplicita, sám sobě (i přes UserId), neexistující cíl/odesílatel.
        assert_eq!(
            db.create_pending_invitation("111", "222", 11).unwrap(),
            InviteOutcome::AlreadyExists("pending".to_owned())
        );
        assert_eq!(
            db.create_pending_invitation("111", "1001", 11).unwrap(),
            InviteOutcome::SelfInvite
        );
        assert_eq!(
            db.create_pending_invitation("111", "9999", 11).unwrap(),
            InviteOutcome::TargetNotFound
        );
        assert_eq!(
            db.create_pending_invitation("9999", "222", 11).unwrap(),
            InviteOutcome::SenderNotFound
        );
        // Vzájemná pozvánka = accepted obousměrně.
        assert_eq!(
            db.create_pending_invitation("222", "111", 12).unwrap(),
            InviteOutcome::AlreadyExists("accepted".to_owned())
        );
        assert!(db.is_accepted_friend("111", "222").unwrap());
        assert!(db.is_accepted_friend("222", "111").unwrap());
        // Přijetí přes UserId odesílatele, transakčně obousměrně.
        assert_eq!(
            db.create_pending_invitation("333", "111", 13).unwrap(),
            InviteOutcome::Created
        );
        assert_eq!(
            db.accept_invitation_resolved("1003", "111", 14).unwrap(),
            AcceptOutcome::Accepted
        );
        assert!(db.is_accepted_friend("111", "333").unwrap());
        assert_eq!(
            db.accept_invitation_resolved("333", "111", 15).unwrap(),
            AcceptOutcome::NotFound
        );
        // friendData: deterministické řazení, i bez landu.
        let friends = db.accepted_friends_with_land("111").unwrap();
        assert_eq!(
            friends
                .iter()
                .map(|f| f.mayhem_id.as_str())
                .collect::<Vec<_>>(),
            vec!["222", "333"]
        );
        assert!(friends.iter().all(|f| f.land_save_path.is_none()));
    }

    #[test]
    fn friends_migration_dedupes_repairs_and_backs_up() {
        let dir = std::env::temp_dir().join(format!("gsr-db-friends-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE Friends (
                     ownerMayhemId TEXT, friendMayhemId TEXT,
                     status TEXT, createdAt INTEGER);
                 INSERT INTO Friends VALUES
                     ('111','222','pending',100),
                     ('111','222','accepted',90),
                     ('111','111','accepted',80),
                     ('333','111','pending',70),
                     ('111','333','pending',71),
                     ('444','111','accepted',60),
                     ('111','444','pending',61),
                     (NULL,'111','pending',50);",
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        // Duplicita sloučena na accepted + reciproční řádek,
        // self a NULL smazány, vzájemné pending přijaty,
        // pending proti accepted dorovnáno.
        for (a, b) in [
            ("111", "222"),
            ("222", "111"),
            ("111", "333"),
            ("333", "111"),
            ("111", "444"),
            ("444", "111"),
        ] {
            assert!(db.is_accepted_friend(a, b).unwrap(), "{a}->{b}");
        }
        assert_eq!(db.friend_status("111", "111").unwrap(), None);
        // Záloha před migrací existuje vedle databáze.
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("pre-friends-migration")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        // Unique index brání duplicitě i přes insert_friend.
        db.insert_friend("111", "222", "pending", 200).unwrap();
        assert!(db.is_accepted_friend("111", "222").unwrap());
        drop(db);
        // Druhé otevření je idempotentní, bez další zálohy.
        let db = Database::open(&path).unwrap();
        assert!(db.is_accepted_friend("222", "111").unwrap());
        drop(db);
        let backups_after = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("pre-friends-migration")
            })
            .count();
        assert_eq!(backups_after, 1);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn old_database_migrates_existing_account_to_admin() {
        // Databáze před rolemi: AdminAccount/AdminAuditLog bez
        // nových sloupců, jeden účet s 2FA.
        let dir = std::env::temp_dir().join(format!("gsr-db-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE AdminAccount (
                     email TEXT NOT NULL UNIQUE,
                     password_hash TEXT NOT NULL,
                     totp_secret TEXT,
                     totp_enabled INTEGER NOT NULL DEFAULT 0,
                     recovery_codes_hashes TEXT,
                     created_at INTEGER NOT NULL
                 );
                 CREATE TABLE AdminAuditLog (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     actor TEXT NOT NULL,
                     action TEXT NOT NULL,
                     detail TEXT NOT NULL DEFAULT '',
                     created_at INTEGER NOT NULL
                 );
                 INSERT INTO AdminAccount VALUES
                     ('old@example.com', 'hash', 'SECRET', 1, '[\"x\"]', 42);
                 INSERT INTO AdminAuditLog (actor, action, detail, created_at)
                     VALUES ('old@example.com', 'admin_login', '', 43);",
            )
            .unwrap();
        }
        let db = Database::open(&path).unwrap();
        let account = db.admin_account().unwrap().unwrap();
        assert_eq!(account.email, "old@example.com");
        assert_eq!(
            account.role,
            AdminRole::Admin,
            "stávající účet = první admin"
        );
        assert!(account.totp_enabled);
        assert_eq!(account.totp_secret.as_deref(), Some("SECRET"));
        assert!(!account.invite_pending);
        let audit = db.list_audit_log(10).unwrap();
        assert_eq!(audit[0].actor, "old@example.com");
        assert_eq!(audit[0].role, "", "starý záznam bez role");
        // Migrace je idempotentní (druhé otevření).
        drop(db);
        let db = Database::open(&path).unwrap();
        assert_eq!(db.admin_accounts().unwrap().len(), 1);
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn read_pool_reads_see_writes_and_reopen_works() {
        let dir = std::env::temp_dir().join(format!("gsr-db-pool-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users.db");
        // Strop poolu a výchozí vypnutý pool.
        let db = Database::open(&path).unwrap();
        assert_eq!(db.read_pool_size(), 0);
        drop(db);
        let db = Database::open_with_read_pool(&path, 100).unwrap();
        assert_eq!(db.read_pool_size(), MAX_DB_READ_POOL_SIZE as usize);
        drop(db);

        let db = Database::open_with_read_pool(&path, 2).unwrap();
        assert_eq!(db.read_pool_size(), 2);
        assert_eq!(db.journal_mode().unwrap(), "wal");
        db.insert_user(&UserRecord {
            mayhem_id: Some("111".to_owned()),
            user_id: Some(1001),
            user_name: Some("Homer".to_owned()),
            user_access_token: Some("token-a".to_owned()),
            ..Default::default()
        })
        .unwrap();
        // Čtení přes pool vidí zápis hlavního spojení (WAL).
        for _ in 0..4 {
            let user = db.user_by_access_token("token-a").unwrap().unwrap();
            assert_eq!(user.user_name.as_deref(), Some("Homer"));
        }
        assert_eq!(db.user_count().unwrap(), 1);
        assert!(db.accepted_friends_with_land("111").unwrap().is_empty());
        // Zápis po čtení je přes pool hned vidět.
        db.update_last_played("111", 12345).unwrap();
        assert_eq!(
            db.user_by_mayhem_id("111")
                .unwrap()
                .unwrap()
                .last_played_time,
            Some(12345)
        );
        // Reopen (obnova zálohy) znovu otevře i pool.
        db.checkpoint().unwrap();
        db.reopen().unwrap();
        assert_eq!(db.read_pool_size(), 2);
        assert_eq!(
            db.user_by_access_token("token-a")
                .unwrap()
                .unwrap()
                .mayhem_id
                .as_deref(),
            Some("111")
        );
        drop(db);
        std::fs::remove_dir_all(dir).ok();
    }
}
