//! Konfigurace serveru.
//!
//! Náhrada za `config.json` + `setup.js` originálu. Hodnoty se berou
//! v pořadí: výchozí → `config.toml` → proměnné prostředí (`GSR_*`,
//! pro port navíc kompatibilní `LISTEN_PORT` jako v originálu).

use std::path::{Path, PathBuf};

use rand::RngExt;
use serde::{Deserialize, Serialize};

/// Režim automatických aktualizací z GitHubu (viz `updater`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoUpdateMode {
    /// Nekontrolovat vůbec.
    Off,
    /// Jen kontrolovat a upozornit (log + dashboard), nic nestahovat.
    Check,
    /// Stáhnout, ověřit, zálohovat, nahradit binárku a restartovat.
    Auto,
}

impl std::str::FromStr for AutoUpdateMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "check" => Ok(Self::Check),
            "auto" => Ok(Self::Auto),
            other => Err(format!("neznámý auto_update režim {other:?}")),
        }
    }
}

impl AutoUpdateMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Check => "check",
            Self::Auto => "auto",
        }
    }
}

/// Kanál aktualizací: jen stabilní release, nebo i pre-release (alpha/beta/rc).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    Stable,
    Alpha,
}

impl std::str::FromStr for UpdateChannel {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Self::Stable),
            "alpha" => Ok(Self::Alpha),
            other => Err(format!("neznámý update_channel {other:?}")),
        }
    }
}

impl UpdateChannel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Alpha => "alpha",
        }
    }
}

/// Vzdálené úložiště záloh (viz `backup_remote`): po vytvoření
/// lokální zálohy se její kopie best-effort nahraje mimo server.
/// SFTP se záměrně nepodporuje – vyžadovalo by novou těžkou
/// závislost a správu ověřování host klíčů; WebDAV (Nextcloud,
/// ownCloud, Synology, Hetzner Storage Box aj.) pokrývá běžné
/// případy přes stávající reqwest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackupRemoteType {
    /// Nenahrávat (výchozí, chování jako dosud).
    Off,
    /// Upload přes WebDAV (HTTP PUT + Basic auth).
    Webdav,
}

impl std::str::FromStr for BackupRemoteType {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "webdav" => Ok(Self::Webdav),
            other => Err(format!("neznámý backup_remote_type {other:?}")),
        }
    }
}

impl BackupRemoteType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Webdav => "webdav",
        }
    }
}

/// Režim ověřovacích kódů přes TSTO API (viz `tsto`):
/// `send` (výchozí) používá `sendCode`, kód se vrátí
/// serveru a ukládá se jen jeho hash s lokální expirací
/// a limitem pokusů. `generate` používá partner režim
/// `generateCode` + `validateCode`: kód se serveru
/// nevrací, schválený partner klíč použije partner
/// e-mail šablonu s `teamName` z konfigurace a platnost
/// i ověření drží TSTO (lokálně zůstává jen značka
/// poskytovatele, expirace a limit pokusů).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TstoCodeMode {
    Send,
    Generate,
}

impl std::str::FromStr for TstoCodeMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "send" => Ok(Self::Send),
            "generate" => Ok(Self::Generate),
            other => Err(format!("neznámý tsto_code_mode {other:?}")),
        }
    }
}

impl TstoCodeMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Generate => "generate",
        }
    }
}

/// Režim user dashboardu: `simple` (zjednodušený, výchozí
/// pro nové hráče) nechá účet, město, avatar, přátele,
/// základní prohlížeč měst, žebříček a právní odkazy;
/// `full` navíc ukáže editor měn, editor města, historii
/// verzí a herní data. Hráč si režim přepíná sám (volba
/// v účtu a cookie), `userdash_default_mode` v konfiguraci
/// je jen výchozí hodnota pro hráče bez vlastní volby.
/// Skrytí je jen vizuální – API oprávnění se nemění.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UserdashMode {
    Simple,
    Full,
}

impl std::str::FromStr for UserdashMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "simple" => Ok(Self::Simple),
            "full" => Ok(Self::Full),
            other => Err(format!("neznámý userdash režim {other:?}")),
        }
    }
}

impl UserdashMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Full => "full",
        }
    }

    /// Režim z uložené hodnoty (účet/cookie); neplatná
    /// hodnota znamená žádnou volbu.
    pub fn parse_stored(value: Option<&str>) -> Option<Self> {
        value.and_then(|v| v.parse().ok())
    }
}

/// Režim autentizace čtení přátel a pozvánek (dávka 4):
/// endpointy, které dřív četly seznam přátel/pozvánek jen
/// podle ID v cestě bez tokenu. `log` (výchozí) = chybějící
/// nebo cizí token se jen zaloguje a požadavek projde jako
/// dosud, aby šlo z logu ověřit, že klient token posílá;
/// `enforce` = bez platného tokenu vlastníka 401; `off` =
/// nekontrolovat ani nelogovat (chování originálu). Čtení
/// friend eventů (`.events`) už od dávky 3 vynucuje token
/// vždy a tímto přepínačem se neoslabuje.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FriendReadAuthMode {
    Off,
    Log,
    Enforce,
}

impl std::str::FromStr for FriendReadAuthMode {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "log" => Ok(Self::Log),
            "enforce" => Ok(Self::Enforce),
            other => Err(format!("neznámý friend_read_auth_mode {other:?}")),
        }
    }
}

impl FriendReadAuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Log => "log",
            Self::Enforce => "enforce",
        }
    }
}

/// Šablona města pro nového hráče (dávka 5): `minimal`
/// (výchozí) = vlastní minimální `LandMessage` serveru
/// (jen id, friendData a userData na úrovni 1) – nový hráč
/// už nedostane kopii města jiného hráče. `copy` = původní
/// chování originálu (zkopíruje první nalezené město
/// z `data/`; hodí se, jen když si provozovatel vědomě
/// připravil vzorové město jako prvního hráče – jinak nový
/// hráč zdědí cizí město včetně jména a postupu).
/// `empty` = prázdný land soubor, město si vytvoří klient
/// (jako dosud veřejná registrace a server bez template).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NewPlayerTownTemplate {
    Minimal,
    Copy,
    Empty,
}

impl std::str::FromStr for NewPlayerTownTemplate {
    type Err = String;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "minimal" => Ok(Self::Minimal),
            "copy" => Ok(Self::Copy),
            "empty" => Ok(Self::Empty),
            other => Err(format!("neznámý new_player_town_template {other:?}")),
        }
    }
}

impl NewPlayerTownTemplate {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Copy => "copy",
            Self::Empty => "empty",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub verbose: bool,
    pub ip: String,
    pub listen_port: u16,
    pub proxy_port: u16,
    /// Volitelné HTTPS (viz `tls`): false (výchozí) = jen HTTP
    /// na `listen_port` jako dosud, protože herní klient
    /// očekává HTTP. true = navíc druhý, TLS listener na
    /// `https_port` se stejnými routami (dashboard i API);
    /// HTTP listener běží dál, takže zapnutí HTTPS hru
    /// nerozbije. Cookies dashboardů pak dostanou příznak
    /// `Secure`, takže se do dashboardu přihlašuj přes HTTPS
    /// adresu. Změna platí po restartu.
    pub https_enabled: bool,
    /// Port HTTPS listeneru (jen při `https_enabled`); musí
    /// se lišit od `listen_port`, jinak server při startu
    /// skončí s chybou. Výchozích 8443 nevyžaduje root/admin
    /// práva jako 443.
    pub https_port: u16,
    /// Certifikát (řetěz) v PEM formátu pro HTTPS, např.
    /// `fullchain.pem` z Let's Encrypt. Relativní cesta je
    /// vůči pracovnímu adresáři serveru.
    pub https_cert_path: PathBuf,
    /// Privátní klíč v PEM formátu (PKCS#8/RSA/EC, bez
    /// hesla) patřící k `https_cert_path`. Drž ho v tajnosti
    /// a mimo zálohy dat; v config API se neukazuje obsah,
    /// jen cesta.
    pub https_key_path: PathBuf,
    /// Automatické pravidlo Windows Firewallu: true (výchozí)
    /// při interaktivním spuštění na Windows zkontroluje/přidá
    /// příchozí TCP pravidlo „Project Eden (<port>)“ pro
    /// listen_port (a https_port při zapnutém HTTPS), případně
    /// s jedním UAC dotazem na práva správce. Odmítnutí start
    /// neblokuje. false = firewall si spravuje provozovatel sám.
    /// Na Linuxu nemá vliv.
    pub windows_firewall: bool,
    pub data_directory: PathBuf,
    /// Adresář s herními JSON konfiguracemi (ClientConfig/GameplayConfig);
    /// v originálu pevně `configs/` relativně k pracovnímu adresáři.
    pub configs_directory: PathBuf,
    /// Adresář s directions JSON pro director API (originál: `directions/`).
    pub directions_directory: PathBuf,
    pub starting_donuts: i64,
    pub starting_uid: i64,
    pub starting_mid: String,
    pub admin_key: String,
    /// Nouzový reset účtů dashboardu: true při startu smaže
    /// VŠECHNY účty (adminy i moderátory, e-mail/heslo/2FA)
    /// a dashboard znovu nabídne setup prvního admina. Po
    /// resetu volbu zase vypnout, jinak se účty smažou při
    /// každém startu.
    pub admin_reset: bool,
    /// Podpisový klíč id_token JWT (HS256) z connect/token.
    /// Výchozí hodnota je veřejný klíč z originálu, který herní
    /// klient očekává; lze přepsat v config.toml / GSR_JWT_SECRET.
    /// Změna může rozbít přihlášení klienta, viz README.
    pub jwt_secret: String,
    /// Geo/age odpověď identity proxy (v originálu hardcoded).
    pub geo_country: String,
    pub geo_min_age_with_consent: String,
    pub geo_min_legal_contact_age: u32,
    pub geo_min_legal_reg_age: u32,
    pub use_tsto_api: bool,
    /// Základní URL TSTO API. Výchozí https://tsto.app podle
    /// dokumentace; jiná hodnota je pro testy/mock a musí být
    /// HTTPS (HTTP jen localhost), jinak se klíč neodešle.
    pub tsto_api_base_url: String,
    pub tsto_api_key: String,
    pub tsto_api_team: String,
    /// Režim ověřovacích kódů přes TSTO API: `send`
    /// (výchozí, `sendCode`) nebo `generate` (partner
    /// režim `generateCode` + `validateCode`, vyžaduje
    /// schválený partner klíč pro partner e-mail šablonu).
    pub tsto_code_mode: TstoCodeMode,
    /// Jen pro `tsto_code_mode = "generate"`: posílat
    /// `skipCooldown=true`, tedy aktivní kód nahradit
    /// novým pětiminutovým. Výchozí false; náhrada je
    /// u TSTO omezená na jednou za 10 minut na příjemce
    /// (jinak 429 s `retryAfter`).
    pub tsto_generate_skip_cooldown: bool,
    /// Při smazání hráčského účtu poslat přes TSTO API
    /// wipeNotice e-mail (jen když je use_tsto_api zapnuté).
    pub tsto_wipe_notice_enabled: bool,
    pub use_smtp: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_secure: bool,
    pub smtp_user: String,
    pub smtp_pass: String,
    /// Plaintext SMTP jen pro localhost (lokální relay/mock
    /// v testech). Výchozí false; pro jiný host se ignoruje,
    /// aby heslo ani kód nešly otevřeně přes síť.
    pub smtp_plaintext_localhost: bool,
    /// Platnost ověřovacího kódu v sekundách (výchozí 900).
    pub verification_code_ttl_secs: u64,
    /// Max. špatných pokusů o ověření kódu (výchozí 5).
    pub verification_code_max_attempts: u32,
    /// Fallback ověřovací kód pro testování a výpadek služeb:
    /// když není nastavené SMTP ani TSTO API, nebo jejich
    /// odeslání selže, registrace ve hře i userdashi přijme
    /// tento kód. Výchozí prázdný = vypnuto. Platný tvar je
    /// 4–12 číslic; platí stejná expirace, limit pokusů, rate
    /// limit a audit bez hodnoty kódu. Je to sdílené tajemství
    /// všech hráčů, v dashboardu se maskuje.
    pub verification_fallback_code: String,
    pub serve_dlcs_locally: bool,
    pub local_dlc_folder: String,
    /// Adresář na disku s DLC soubory (originál: `"." +
    /// local_dlc_folder`, tedy `./dlc`).
    pub dlc_directory: PathBuf,
    /// Volitelný upstream pro stahování chybějících DLC souborů
    /// do lokální cache (originál uměl jen statické servírování).
    /// Prázdné = nestahovat; stahuje se jen z této URL.
    pub dlc_upstream_url: String,
    /// Mody (viz `mods`): false (výchozí) = chování serveru
    /// se nemění a override soubory z `mods_directory` se
    /// neservírují. true = zapnuté mody přepíšou vybrané DLC
    /// komponenty (soubory pod `<mod>/dlc/` zrcadlí relativní
    /// cesty DLC), původní DLC se nemění. Přepnutí v admin
    /// dashboardu (sekce Mody i konfigurace) platí hned,
    /// změna v config.toml po restartu.
    pub mods_enabled: bool,
    /// Adresář modů vedle serveru (výchozí `mods`); vytvoří
    /// se při startu i s README. Změna platí po restartu.
    pub mods_directory: PathBuf,
    pub backup_directory: PathBuf,
    pub backup_interval_ms: u64,
    pub max_backups: u32,
    /// `/metrics` jen pro admina (originál ho měl veřejný;
    /// false vrací původní chování).
    pub metrics_require_admin: bool,
    /// Autoupdater: "off" | "check" | "auto". Výchozí "check" –
    /// server na novou verzi jen upozorní, sám se bez souhlasu
    /// nerestartuje (viz README, sekce Autoupdater).
    pub auto_update: AutoUpdateMode,
    /// Kanál aktualizací: "stable" (jen stabilní) nebo
    /// "alpha" (včetně pre-release).
    pub update_channel: UpdateChannel,
    /// Rate limit herního API: max. requestů za minutu z jedné
    /// IP (0 = vypnuto). Výchozích 600/min je vysoko nad běžným
    /// hraním; dashboard, DLC ani health se neomezují.
    pub rate_limit_game_per_minute: u32,
    /// Rate limit odesílání ověřovacích kódů e-mailem
    /// (progreg/code + userdash sendCode): max. kódů za
    /// 10 minut na jeden e-mail (0 = vypnuto).
    pub rate_limit_code_email_per_10_minutes: u32,
    /// Totéž na jednu IP (chrání před rozesíláním kódů na
    /// mnoho adres; vyšší než e-mailový limit kvůli sdíleným
    /// IP domácností/NAT). 0 = vypnuto.
    pub rate_limit_code_ip_per_10_minutes: u32,
    /// Veřejná status stránka `/status` (+ `/status.json`):
    /// online stav, počet hráčů, verze a uptime. Neobsahuje
    /// žádná citlivá data. false = endpoint vrací 404.
    pub status_page_enabled: bool,
    /// Název serveru zobrazený na veřejné status stránce.
    pub server_name: String,
    /// Whitelist režim: false (výchozí) = přihlásí se každý
    /// hráč jako dosud; true = do hry se přes connect přihlásí
    /// jen hráči, které admin přidal na whitelist (dashboard
    /// Users). Zabanovaní hráči se nepřihlásí nikdy, bez ohledu
    /// na whitelist. Změna platí po restartu.
    pub whitelist_enabled: bool,
    /// Uvítací donuty pro nového hráče: přičtou se jednou při
    /// vytvoření účtu (navíc ke `starting_donuts`). 0 (výchozí)
    /// nebo záporná hodnota = vypnuto, chování jako dosud.
    pub welcome_donuts: i64,
    /// Denní odměna: donuty za první přihlášení hráče v daný
    /// den (UTC), ať už do hry přes connect, nebo do user
    /// dashboardu. 0 (výchozí) nebo záporná hodnota = vypnuto.
    pub daily_reward_donuts: i64,
    /// Žebříček hráčů v user dashboardu (jen jméno + úroveň
    /// z land dat, žádné e-maily ani MayhemId). Výchozí true;
    /// false sekci i API žebříčku skryje (bez dat).
    pub leaderboard_enabled: bool,
    /// Výchozí režim user dashboardu pro hráče bez vlastní
    /// volby: `simple` (výchozí) nebo `full`. Hráč si režim
    /// přepne v horní liště user dashboardu; volba se drží
    /// v účtu a cookie a má přednost před touhle hodnotou.
    /// Změna platí po restartu.
    pub userdash_default_mode: UserdashMode,
    /// Avatary hráčů: true (výchozí) = hráč si v user
    /// dashboardu nahraje vlastní obrázek (`data/<mayhemId>/
    /// avatar.<ext>`), server ho servíruje na
    /// `GET /avatar/<mayhemId>` a hernímu klientovi přepíše
    /// adresu avatar služby (directions `avatars.url`,
    /// ClientConfig `OriginAvatarsUrl`) na tento server místo
    /// EA Origin. false = upload i endpoint vypnuté (404)
    /// a adresy zůstanou původní Origin URL jako dosud.
    /// Změna platí po restartu.
    pub avatars_enabled: bool,
    /// Vzdálené úložiště záloh: "off" (výchozí) nebo "webdav".
    /// Po vytvoření lokální zálohy (ruční, automatická,
    /// pre-update) se kopie `.zip` + `.json` asynchronně a
    /// best-effort nahraje mimo server; selhání uploadu lokální
    /// zálohu ani běh serveru neovlivní, jen se zaloguje,
    /// zapíše do auditu a případně pošle e-mail (viz níže).
    pub backup_remote_type: BackupRemoteType,
    /// Základní WebDAV URL (např.
    /// `https://cloud.example.com/remote.php/dav/files/user`).
    /// Bez přihlašovacích údajů v URL a bez query/fragmentu;
    /// doporučeno HTTPS (Basic auth jinak jde v otevřené podobě).
    pub backup_remote_url: String,
    /// Uživatel pro WebDAV Basic auth (prázdné = bez auth).
    pub backup_remote_user: String,
    /// Heslo/app password pro WebDAV. V config API dashboardu
    /// se maskuje jako ostatní tajemství; lze zadat přes
    /// prostředí `GSR_BACKUP_REMOTE_PASSWORD`, aby nemuselo
    /// být v `config.toml`.
    pub backup_remote_password: String,
    /// Vzdálený adresář pod `backup_remote_url` (např.
    /// `"gameserver-backups"`; chybějící se zkusí vytvořit
    /// přes MKCOL). Prázdné = přímo do základní URL.
    pub backup_remote_directory: String,
    /// E-mail pro upozornění na selhání zálohy (lokální i
    /// uploadu). Prázdné (výchozí) = neposílat; posílá se jen
    /// když je zároveň zapnuté SMTP (`use_smtp`).
    pub backup_alert_email: String,
    /// Discord Rich Presence (viz `discord_presence`): false
    /// (výchozí) = nic; true = server přes lokální Discord IPC
    /// nastaví aktivitu v běžícím Discord klientovi na stejném
    /// počítači. ID Discord aplikace i text aktivity
    /// („Hosting Project Eden TSTO server by Avariss“) jsou
    /// hardcodované (`discord_presence::APP_ID` /
    /// `PRESENCE_TEXT`), tohle je jediný přepínač; selhání
    /// (Discord neběží) běh serveru nikdy neovlivní. Staré
    /// klíče `discord_app_id` a `discord_presence_text`
    /// v configu se ignorují.
    pub discord_presence_enabled: bool,
    /// Kontrola integrity při startu: true (výchozí) = po
    /// startu na pozadí ověří databázi (`PRAGMA
    /// integrity_check`) a parsovatelnost town souborů
    /// (`data/<mayhemId>/*.land`), výsledek zaloguje do
    /// konzole. Start neblokuje, nic nemaže ani neopravuje
    /// a server kvůli nálezu nespadne. false = nekontrolovat.
    pub integrity_check_on_start: bool,
    /// LRU cache měst v paměti v MiB (viz `town_cache`):
    /// výchozích 64 = opakované načítání města (protoland,
    /// friendData, žebříček, export) nemusí číst disk; disk
    /// zůstává zdrojem pravdy, zápisy jdou vždy na disk
    /// a ruční editace souboru se pozná podle mtime/velikosti.
    /// 0 = cache vypnutá (čte se vždy z disku jako dřív).
    /// Změna platí po restartu.
    pub town_cache_mb: u64,
    /// Adresář se sprite katalogem a obrázky pro town viewer
    /// v dashboardech (`sprite_catalog.json` + `buildings/…`,
    /// `lite/…` ve struktuře normal serveru). Assety nejsou
    /// součástí Project Eden; dodané sprity mají přednost před
    /// DLC, bez obojího viewer kreslí schematicky. Změna platí
    /// po restartu.
    pub town_viewer_assets_dir: PathBuf,
    /// Přímý zdroj spritů town vieweru z DLC: true (výchozí) =
    /// viewer si sprity vytáhne sám z balíčků v `dlc_directory`
    /// (indexace na pozadí, převod `.rgb`/`.bcell` na PNG),
    /// stačí úplné DLC. Dodaná složka spritů je volitelná
    /// rychlejší/přesnější cesta. false = jen dodané sprity,
    /// jinak schematický režim. Změna platí po restartu.
    pub town_viewer_dlc_enabled: bool,
    /// Cache adresář town vieweru pro index DLC balíčků
    /// a převedené PNG sprity. Nikdy se nezapisuje do DLC
    /// složky. Změna platí po restartu.
    pub town_viewer_cache_dir: PathBuf,
    /// Dočasný adresář APK patcheru v admin dashboardu:
    /// nahrané APK a výsledek patchování tu čekají na stažení
    /// (job se po stažení nebo po 30 minutách smaže).
    /// Změna platí po restartu.
    pub apk_patcher_temp_dir: PathBuf,
    /// Keystore podpisového klíče APK patcheru. Prázdné =
    /// `apk-signing.keystore` v data_directory; při prvním
    /// podpisu se klíč vygeneruje a uloží i s heslem do
    /// sousedního `.password` souboru. Změna platí po restartu.
    pub apk_signing_keystore: PathBuf,
    /// Autorestart po pádu přes launcher/watchdog (Windows
    /// Project-Eden.exe, Linux start-ubuntu.sh): true (výchozí)
    /// = watchdog server po nenulovém ukončení znovu spustí
    /// s rostoucí prodlevou a stropem pokusů. Čisté ukončení
    /// (exit 0) a úmyslný restart (exit 75) se jako pád
    /// nepočítají. Přímé spuštění serveru bez watchdogu
    /// autorestart nemá; v Dockeru restartuje restart policy
    /// a v systemd jednotka. Změna platí po restartu watchdogu.
    pub auto_restart_enabled: bool,
    /// Nejvíc po sobě jdoucích restartů po pádu, než watchdog
    /// vzdá další pokusy. 0 = autorestart fakticky vypnutý.
    pub auto_restart_max_attempts: u32,
    /// První prodleva před restartem po pádu v sekundách;
    /// každá další se zdvojnásobí až do maxima níže.
    pub auto_restart_initial_delay_secs: u64,
    /// Nejdelší prodleva před restartem po pádu v sekundách.
    pub auto_restart_max_delay_secs: u64,
    /// Jak dlouho musí server běžet, aby se počítadlo pádů
    /// vynulovalo (stabilní běh).
    pub auto_restart_stable_secs: u64,
    /// Adresář crash logů po pádu (panic i neočekávané
    /// ukončení). Relativní cesta je vůči pracovnímu adresáři.
    pub crash_log_directory: PathBuf,
    /// Kolik nejnovějších crash logů se drží; starší se mažou.
    pub crash_log_keep: u32,
    /// Diagnostický memory dump při pádu: false (výchozí) =
    /// žádný dump. true = při pádu se lokálně uloží bezpečný
    /// diagnostický snímek stavu (metriky, cache, připojení,
    /// konfigurace bez tajemství), nikdy se sám neposílá.
    /// Plný procesní dump bez unsafe kódu/externích nástrojů
    /// projekt záměrně nedělá, viz docs/operations.md.
    pub memory_dump_enabled: bool,
    /// Adresář diagnostických dumpů (jen lokální soubory).
    pub memory_dump_directory: PathBuf,
    /// Největší velikost jednoho dumpu v MiB; větší se ořízne.
    pub memory_dump_max_mb: u64,
    /// Kolik nejnovějších dumpů se drží; starší se mažou.
    pub memory_dump_keep: u32,
    /// Strop počtu `.bak-<čas>` kopií města na hráče
    /// (import města, editor měn). Výchozích 5; nejnovější
    /// kopie se nemaže nikdy, 0 = strop počtu vypnutý.
    pub town_backup_keep: u32,
    /// Stáří `.bak` kopií města ve dnech, po kterém se mažou
    /// (nejnovější kopie zůstává vždy). Výchozích 30,
    /// 0 = podle stáří nemazat.
    pub town_backup_max_age_days: u32,
    /// Historie verzí města: true (výchozí) = po uložení
    /// města (hra, import, editory) se uloží snímek verze
    /// do `<město>.history/` a z dashboardu jde vrátit se
    /// k dřívější verzi. false = nové verze se netvoří;
    /// existující verze i `.bak` kopie jdou dál prohlížet
    /// a obnovit.
    pub town_history_enabled: bool,
    /// Strop počtu verzí města v historii na hráče.
    /// Výchozích 20; nejnovější verze se nemaže nikdy,
    /// 0 = strop počtu vypnutý.
    pub town_history_keep: u32,
    /// Stáří verzí města ve dnech, po kterém se mažou
    /// (nejnovější verze zůstává vždy). Výchozích 30,
    /// 0 = podle stáří nemazat.
    pub town_history_max_age_days: u32,
    /// Minimální rozestup snímků z herního uložení
    /// v sekundách (klient ukládá často). Výchozích 600,
    /// 0 = snímkuj každé herní uložení. Import a editory
    /// se snímkuje vždy.
    pub town_history_min_interval_secs: u64,
    /// Karanténa měst (dávka 6, viz `town_safety`): true
    /// (výchozí) = poškozené současné město se před
    /// přepsáním platným městem zkopíruje do
    /// `<město>.quarantine/` s důvodem, časem a SHA-256
    /// a konfliktní herní uložení se tam uloží také;
    /// karanténu maže/obnovuje jen plný admin z dashboardu
    /// s auditem a úklid ji nikdy nemaže. false = vědomé
    /// vypnutí ochrany (přepsání jako dosud).
    pub town_quarantine_enabled: bool,
    /// Veřejné nahrání města do pending fronty (dávka 6):
    /// true = upload na `/public` město hned nepřepíše,
    /// ale zařadí do `data/.pending-towns/` ke schválení
    /// adminem v dashboardu (schválení validuje přes
    /// town_store a před zápisem zálohuje současné město).
    /// false (výchozí) = upload platí hned jako dosud.
    /// Jen při zapnutém veřejném režimu a uploaderu.
    pub public_town_upload_require_approval: bool,
    /// Herní uložení při konfliktu do pending fronty
    /// (dávka 6): true = když je u účtu aktivní session
    /// konflikt (jiné zařízení v okně 15 minut) nebo
    /// klient pošle nesouhlasící WholeLandToken, uložení
    /// současné město nepřepíše, ale zařadí se do pending
    /// fronty a kopie jde i do karantény (`conflict`);
    /// klient dostane běžnou odpověď uložení. false
    /// (výchozí) = ukládá se jako dosud. Zapínej vědomě:
    /// schválení čeká na admina a hráč mezitím hraje
    /// ze starého města.
    pub town_pending_game_conflict_enabled: bool,
    /// Strop pending položek na hráče (výchozích 3,
    /// 0 = bez stropu).
    pub town_pending_max_per_player: u32,
    /// Strop pending položek celkem (výchozích 100,
    /// 0 = bez stropu).
    pub town_pending_max_total: u32,
    /// Strop celkových bajtů pending fronty v MiB
    /// (výchozích 100, 0 = bez stropu).
    pub town_pending_max_total_mb: u64,
    /// Expirace pending položky ve dnech (výchozích 7,
    /// 0 = neexpiruje). Expirovaná položka se uklidí při
    /// zařazení/výpisu; současné město se nikdy nemaže.
    pub town_pending_ttl_days: u32,
    /// Veřejný režim: false (výchozí) = chování serveru se
    /// nemění a `/public` vrací 404. true = veřejný dashboard
    /// na `/public` (jen bezpečné údaje: název, online stav,
    /// počty a žebříček jmen/úrovní – nikdy e-maily, tokeny
    /// ani MayhemId), registrace hráčů a town uploader podle
    /// přepínačů níže. Pro veřejný provoz zapni HTTPS (nebo
    /// HTTPS reverse proxy) a SMTP/TSTO ověřovací kódy.
    /// Změna platí po restartu.
    pub public_mode_enabled: bool,
    /// Registrace hráčů na `/public` (jen při zapnutém
    /// veřejném režimu). true (výchozí) = registrace
    /// povolená, false = veřejný dashboard je jen ke čtení.
    pub public_registration_enabled: bool,
    /// Schvalování nových účtů moderátorem/adminem (jen
    /// veřejný režim): true = nový účet (registrace,
    /// userdash signup i první connect) čeká ve stavu
    /// `pending` a do hry ani k uploadu města se dostane až
    /// po schválení v dashboardu (Users → moderace).
    /// Existující účty jsou schválené. false (výchozí) =
    /// nový účet je hned schválený.
    pub public_require_approval: bool,
    /// Town uploader na `/public` pro přihlášeného hráče
    /// (cookie user dashboardu, jen schválený a nezabanovaný
    /// účet; město se validuje přes town_store a původní
    /// zálohuje). Jen při zapnutém veřejném režimu.
    pub public_town_upload_enabled: bool,
    /// Rate limit veřejných endpointů `/public` (čtení):
    /// max. requestů za minutu z jedné IP (0 = vypnuto).
    pub rate_limit_public_per_minute: u32,
    /// Rate limit registrace: max. registrací za hodinu
    /// z jedné IP (0 = vypnuto).
    pub rate_limit_public_registration_per_hour: u32,
    /// Rate limit uploadu města: max. uploadů za hodinu
    /// na hráče i IP (0 = vypnuto).
    pub rate_limit_public_upload_per_hour: u32,
    /// Verze podmínek použití (TOS) veřejného režimu.
    /// Neprázdná (výchozí právní šablona `2027-01-01`) =
    /// hráč musí aktuální verzi
    /// přijmout při registraci a před použitím veřejného
    /// režimu (upload města/avataru, přihlášení do hry
    /// účtem s e-mailem); přijetí se ukládá s verzí a časem.
    /// Změna verze vynutí nové přijetí. Prázdná = TOS se
    /// nevynucuje. Jen při zapnutém veřejném režimu.
    pub public_tos_version: String,
    /// Krátký text podmínek použití zobrazený na `/public`
    /// a v `GET /public/api/terms`. Úplné znění servíruje
    /// `/public/terms` ze šablony `docs/legal/`; provozovatel
    /// si nastaví vlastní shrnutí a při změně zvýší
    /// `public_tos_version`.
    pub public_tos_text: String,
    /// Verze zásad soukromí veřejného režimu zobrazená na
    /// `/public/privacy` a v `GET /public/api/terms`.
    pub public_privacy_version: String,
    /// Právní jméno/název provozovatele pro právní šablony.
    /// Prázdné = dokument viditelně ukáže `[DOPLNIT: …]`.
    pub public_operator_name: String,
    /// Veřejný kontaktní e-mail provozovatele pro podmínky,
    /// soukromí, hlášení obsahu a odvolání.
    pub public_operator_contact: String,
    /// Stát/jurisdikce provozovatele pro právní šablony.
    pub public_operator_jurisdiction: String,
    /// Datum účinnosti právních dokumentů (např. 2027-01-01).
    pub public_legal_effective_date: String,
    /// Moderace avatarů ve veřejném režimu: true (výchozí)
    /// = nahraný avatar čeká ve frontě na schválení
    /// moderátorem/adminem a do té doby se servíruje starý,
    /// resp. výchozí avatar. false = avatar platí hned i ve
    /// veřejném režimu. Mimo veřejný režim platí avatar
    /// vždy hned jako dosud.
    pub public_avatar_moderation_enabled: bool,
    /// Cooldown změny avataru ve veřejném režimu
    /// v sekundách (výchozí 300; 0 = vypnuto). Mimo veřejný
    /// režim se cooldown neuplatňuje.
    pub public_avatar_cooldown_secs: u64,
    /// Sledování odpojení (možných pádů) herního klienta
    /// (viz `client_disconnect`): true (výchozí) = server si
    /// pro herní session pamatuje poslední požadavky
    /// (endpoint, stav, čas, verze klienta) a po zmlknutí
    /// session je ukáže v dashboardu s podezřelými vzorci.
    /// Bez tokenů, e-mailů a obsahu města, jen v paměti.
    /// false = nic se nezaznamenává.
    pub client_disconnect_tracking_enabled: bool,
    /// Kolik posledních požadavků se drží na session
    /// (ring buffer, tvrdý strop 100).
    pub client_disconnect_max_requests: u32,
    /// Kolik záznamů odpojení se drží (nejnovější;
    /// 0 = jen tvrdý strop 5000).
    pub client_disconnect_max_records: u32,
    /// Stáří záznamů odpojení ve dnech (0 = podle stáří
    /// nemazat, platí jen strop počtu).
    pub client_disconnect_max_age_days: u32,
    /// Po kolika sekundách ticha se session bere jako
    /// odpojená (výchozích 300 jako timeout herní session).
    pub client_disconnect_idle_secs: u64,
    /// Alias `GET /rest/agerequirements/ip` (dávka 4):
    /// false (výchozí) = 404 jako dosud. Tvar odpovědi
    /// nelze ověřit z původního serveru (endpoint tam není)
    /// ani z klienta, takže zapnutý alias vrací stejnou
    /// `geoAgeRequirements` odpověď jako
    /// `/proxy/identity/geoagerequirements` a každé volání
    /// zaloguje – zapni jen pro ověření s reálným klientem
    /// a podle logu/chování klienta případně vypni.
    pub age_requirements_ip_alias_enabled: bool,
    /// Autentizace čtení přátel a pozvánek: "log" (výchozí,
    /// loguj ale povol), "enforce" (401 bez tokenu
    /// vlastníka) nebo "off". Viz [`FriendReadAuthMode`].
    /// Mění se v config.toml i v dashboardu (Konfigurace),
    /// platí po restartu.
    pub friend_read_auth_mode: FriendReadAuthMode,
    /// Platnost cookie user dashboardu (`userToken`)
    /// v sekundách (Max-Age). Výchozích 172800 = 48 h jako
    /// dosud; 0 = cookie bez Max-Age (do zavření
    /// prohlížeče). Cookie nese samotný access token hráče,
    /// takže server-side odvolání řeší rotace tokenu /
    /// „odhlásit všude“ v userdashi, ne tahle expirace.
    pub userdash_session_ttl_secs: u64,
    /// Důvěryhodná zařízení admin 2FA: po úspěšném TOTP
    /// si účet může zařízení výslovně označit (opt-in
    /// checkbox při přihlášení) a po tuto dobu pak stačí
    /// heslo bez druhého kroku. Výchozích 30 dní;
    /// 0 = funkce vypnutá (checkbox se nenabízí a dřív
    /// vydané cookie neplatí). V DB je jen SHA-256 hash
    /// tokenu cookie, zařízení jde odvolat v sekci
    /// Zabezpečení a změna hesla/2FA je zneplatní všechna.
    /// Hodnoty nad 90 dní `config validate` hlásí.
    pub admin_trusted_device_ttl_days: u64,
    /// Vynucení WholeLandToken při ukládání města
    /// (protoland): false (výchozí) = jako originál, token
    /// z hlavičky `land-update-token` se neověřuje (neshoda
    /// a chybějící hlavička se jen zalogují, aby šlo ověřit,
    /// že ho klient posílá konzistentně). true = uložení
    /// bez platného tokenu se odmítne 400; zapínej až po
    /// ověření v logu, jinak klient město neuloží.
    pub enforce_whole_land_token_on_save: bool,
    /// Důvěryhodné reverse proxy pro `x-forwarded-for`:
    /// čárkou oddělené IP adresy a/nebo CIDR rozsahy
    /// (např. `"203.0.113.10, 198.51.100.0/24"`), od kterých
    /// se hlavička přijímá. Prázdné (výchozí) = hlavička se
    /// přijímá jen od loopback/privátní/link-local adresy
    /// spojení (typická lokální proxy); od veřejné adresy
    /// přímého klienta se ignoruje, takže si IP pro rate
    /// limity a přehled přihlášení nemůže podvrhnout.
    /// Proxy s veřejnou adresou sem přidej.
    pub trusted_proxies: String,
    /// Timeout jednoho herního požadavku v sekundách
    /// (dávka 4): po překročení 504. Výchozích 120 je vysoko
    /// nad běžným hraním včetně ukládání města; DLC
    /// stahování ani dashboardy se neomezují. 0 = vypnuto.
    pub game_request_timeout_secs: u64,
    /// Max. souběžných herních požadavků: nad limit 503
    /// s `Retry-After`. Výchozích 256; DLC ani dashboardy se
    /// neomezují. 0 = vypnuto.
    pub game_max_concurrent_requests: u32,
    /// Doménové fronty požadavků (viz `request_queues`):
    /// true (výchozí) = land/friends/auth/identity/user/
    /// game/slow mají vlastní limit souběžnosti, frontu
    /// čekajících a deadline, takže zahlcení jedné domény
    /// neblokuje ostatní. false = fronty se vůbec
    /// neuplatňují (jen dosavadní globální limity).
    /// Platí po restartu.
    pub request_queues_enabled: bool,
    /// Max. čekajících požadavků ve frontě jedné domény;
    /// nad limit hned 503 + `Retry-After`. Výchozích 64;
    /// 0 = bez fronty (při plné souběžnosti hned 503).
    pub queue_max_waiting: u32,
    /// Doména land (protoland, WholeLandToken): max.
    /// souběžně (0 = bez limitu) a celkový deadline
    /// požadavku včetně čekání ve frontě v sekundách
    /// (0 = bez deadline). Výchozích 64 a 120 s; 120 s je
    /// dosavadní `game_request_timeout_secs`, takže pomalé
    /// uložení města se neusekne dřív než dosud, jen se do
    /// deadline počítá i čekání ve frontě. Pro pomalé
    /// ukládání deadline zvyš (i `game_request_timeout_secs`),
    /// nebo nastav 0.
    pub queue_land_max_concurrent: u32,
    pub queue_land_deadline_secs: u64,
    /// Doména friends (přátelé, pozvánky, friend eventy):
    /// max. souběžně a deadline v sekundách (0 = vypnuto).
    pub queue_friends_max_concurrent: u32,
    pub queue_friends_deadline_secs: u64,
    /// Doména auth (connect, probe, ověřovací kódy,
    /// přihlášení): max. souběžně a deadline v sekundách
    /// (0 = vypnuto). Výchozí deadline 90 s nechává prostor
    /// odeslání kódu přes SMTP/TSTO.
    pub queue_auth_max_concurrent: u32,
    pub queue_auth_deadline_secs: u64,
    /// Doména identity (personas, geo, links): max.
    /// souběžně a deadline v sekundách (0 = vypnuto).
    pub queue_identity_max_concurrent: u32,
    pub queue_identity_deadline_secs: u64,
    /// Doména user (mh/users, platformní API, avatar,
    /// účet v userdashi): max. souběžně a deadline
    /// v sekundách (0 = vypnuto).
    pub queue_user_max_concurrent: u32,
    pub queue_user_deadline_secs: u64,
    /// Doména game (ostatní herní API: měna, configy,
    /// lobby, telemetrie): max. souběžně a deadline
    /// v sekundách (0 = vypnuto).
    pub queue_game_max_concurrent: u32,
    pub queue_game_deadline_secs: u64,
    /// Doména slow (těžké dashboard operace): max.
    /// souběžně a deadline v sekundách. Výchozí deadline
    /// 0 = bez deadline, protože kontrola DLC, záloha
    /// nebo patchování APK trvají minuty; souběžnost
    /// jednotlivých operací dál hlídá dashboard guard.
    pub queue_slow_max_concurrent: u32,
    pub queue_slow_deadline_secs: u64,
    /// Čtecí pool SQLite (dávka 5): počet dodatečných
    /// read-only spojení, přes která jdou čistě čtecí
    /// dotazy (uživatel podle tokenu/ID, přátelé, pozvánky,
    /// žebříček…), aby nečekaly na mutex hlavního spojení,
    /// když běží zápis. WAL režim už server používá, takže
    /// čtenáři zapisujícího neblokují. 0 (výchozí) = pool
    /// vypnutý, vše jako dosud přes jedno spojení; zapni
    /// (typicky 2–4, strop 16) až když metriky
    /// `db_lock_wait_ms` ukážou čekání na zámek. Disk
    /// zůstává zdrojem pravdy, pool nic necachuje.
    /// Platí po restartu.
    pub db_read_pool_size: u32,
    /// GET protoland vlastního města bez dekódování
    /// a re-enkódování celého `LandMessage` (dávka 5):
    /// uložené bajty se pošlou jak jsou, jen se na úrovni
    /// protobuf drátů nahradí `id` a `allFriendActionsCount`
    /// (neznámá pole novějšího klienta se tak zachovají).
    /// false (výchozí) = dosavadní dekódování a re-enkódování;
    /// zapni po ověření s reálným klientem. Návštěva města
    /// přítele jde dál přes dekódování (doplňuje se seznam
    /// návštěvníků) a poškozený drátový formát spadne zpět
    /// na dekódovací cestu.
    pub protoland_raw_enabled: bool,
    /// Šablona města nového hráče, viz
    /// [`NewPlayerTownTemplate`]. Výchozí `minimal`.
    pub new_player_town_template: NewPlayerTownTemplate,
    /// Agregace názvů telemetrických událostí (dávka 5):
    /// false (výchozí) = dashboard a metriky ukazují jen
    /// počty a velikosti podle endpointu a hrubého typu,
    /// bez jakéhokoli obsahu. true = navíc se počítají
    /// názvy událostí/metrik klienta (logEvent, pinEvents,
    /// trackingmetrics), přísně omezené na vzor
    /// `[A-Za-z0-9_.-]{1,64}` a strop různých názvů;
    /// hodnoty, ID hráčů ani texty se nikdy neukládají.
    pub telemetry_event_names_enabled: bool,
    /// Descriptor-driven obnova historického eventu
    /// (viz `event_restore`): sekce `[event_restore]`
    /// v config.toml, výchozí vypnutá. Aktivní obnovený
    /// event určuje herní čas lobby/time, posílá klientovi
    /// výslovně zadané gameplayconfig položky a podle
    /// politiky title screenu potlačí vestavěný Eden mod.
    /// Změna platí po restartu; přehled je v dashboardu
    /// (Event) a přes `event restore`. Musí být poslední
    /// pole, aby se tabulka v TOML serializovala správně.
    pub event_restore: crate::event_restore::EventRestoreConfig,
}

/// Debug záměrně nevypisuje tajemství (admin_key, jwt_secret,
/// tsto_api_key, smtp_pass, backup_remote_password), aby se
/// nedostala do logů ani chybových hlášek. Pole zůstávají
/// String kvůli serializaci do config.toml a generickému
/// dashboardu; zeroize se používá pro lokální kopie hesel/
/// kódů/secretů (viz admin_auth a dashboard), Drop pro
/// Config by rozbil struct-update syntaxi v celém kódu.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("listen_port", &self.listen_port)
            .field("https_enabled", &self.https_enabled)
            .field("admin_key", &"<redacted>")
            .field("jwt_secret", &"<redacted>")
            .field("tsto_api_key", &"<redacted>")
            .field("smtp_pass", &"<redacted>")
            .field("backup_remote_password", &"<redacted>")
            .field("verification_fallback_code", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    /// Výchozí hodnoty přesně podle `DEFAULT_CONFIG` v `setup.js` originálu.
    fn default() -> Self {
        Self {
            verbose: true,
            ip: "0.0.0.0".to_owned(),
            listen_port: 4242,
            proxy_port: 8080,
            https_enabled: false,
            https_port: 8443,
            https_cert_path: PathBuf::from("cert.pem"),
            https_key_path: PathBuf::from("key.pem"),
            windows_firewall: true,
            data_directory: PathBuf::from("data"),
            configs_directory: PathBuf::from("configs"),
            directions_directory: PathBuf::from("directions"),
            starting_donuts: 0,
            starting_uid: 1_000_000_000_000,
            starting_mid: "3042000000000000".to_owned(),
            admin_key: String::new(),
            admin_reset: false,
            // Veřejný kompatibilní klíč z connect.controller.js originálu.
            jwt_secret: "2Tok8RykmQD41uWDv5mI7JTZ7NIhcZAIPtiBm4Z5".to_owned(),
            geo_country: "NO".to_owned(),
            geo_min_age_with_consent: "3".to_owned(),
            geo_min_legal_contact_age: 13,
            geo_min_legal_reg_age: 13,
            use_tsto_api: false,
            tsto_api_base_url: "https://tsto.app".to_owned(),
            tsto_api_key: String::new(),
            tsto_api_team: String::new(),
            tsto_code_mode: TstoCodeMode::Send,
            tsto_generate_skip_cooldown: false,
            tsto_wipe_notice_enabled: true,
            use_smtp: false,
            smtp_host: "mail.example.com".to_owned(),
            smtp_port: 465,
            smtp_secure: true,
            smtp_user: "user".to_owned(),
            smtp_pass: "pass".to_owned(),
            smtp_plaintext_localhost: false,
            verification_code_ttl_secs: 900,
            verification_code_max_attempts: 5,
            verification_fallback_code: String::new(),
            serve_dlcs_locally: true,
            local_dlc_folder: "/dlc".to_owned(),
            dlc_directory: PathBuf::from("dlc"),
            dlc_upstream_url: String::new(),
            mods_enabled: false,
            mods_directory: PathBuf::from("mods"),
            backup_directory: PathBuf::from("backups"),
            backup_interval_ms: 21_600_000,
            max_backups: 10,
            metrics_require_admin: true,
            auto_update: AutoUpdateMode::Check,
            update_channel: UpdateChannel::Stable,
            rate_limit_game_per_minute: 600,
            rate_limit_code_email_per_10_minutes: 5,
            rate_limit_code_ip_per_10_minutes: 20,
            status_page_enabled: true,
            server_name: "Project Eden".to_owned(),
            whitelist_enabled: false,
            welcome_donuts: 0,
            daily_reward_donuts: 0,
            leaderboard_enabled: true,
            userdash_default_mode: UserdashMode::Simple,
            avatars_enabled: true,
            backup_remote_type: BackupRemoteType::Off,
            backup_remote_url: String::new(),
            backup_remote_user: String::new(),
            backup_remote_password: String::new(),
            backup_remote_directory: String::new(),
            backup_alert_email: String::new(),
            discord_presence_enabled: false,
            integrity_check_on_start: true,
            town_cache_mb: 64,
            town_viewer_assets_dir: PathBuf::from("assets/town-viewer"),
            town_viewer_dlc_enabled: true,
            town_viewer_cache_dir: PathBuf::from("cache/town-viewer"),
            apk_patcher_temp_dir: PathBuf::from("cache/apk-patcher"),
            apk_signing_keystore: PathBuf::new(),
            auto_restart_enabled: true,
            auto_restart_max_attempts: 5,
            auto_restart_initial_delay_secs: 2,
            auto_restart_max_delay_secs: 60,
            auto_restart_stable_secs: 60,
            crash_log_directory: PathBuf::from("logs/crashes"),
            crash_log_keep: 20,
            memory_dump_enabled: false,
            memory_dump_directory: PathBuf::from("logs/dumps"),
            memory_dump_max_mb: 16,
            memory_dump_keep: 5,
            town_backup_keep: 5,
            town_backup_max_age_days: 30,
            town_history_enabled: true,
            town_history_keep: 20,
            town_history_max_age_days: 30,
            town_history_min_interval_secs: 600,
            // Dávka 6: karanténa výchozí zapnutá (ochrana
            // poškozeného města), pending fronta jen na
            // vědomé zapnutí provozovatele.
            town_quarantine_enabled: true,
            public_town_upload_require_approval: false,
            town_pending_game_conflict_enabled: false,
            town_pending_max_per_player: 3,
            town_pending_max_total: 100,
            town_pending_max_total_mb: 100,
            town_pending_ttl_days: 7,
            public_mode_enabled: false,
            public_registration_enabled: true,
            public_require_approval: false,
            public_town_upload_enabled: true,
            rate_limit_public_per_minute: 120,
            rate_limit_public_registration_per_hour: 5,
            rate_limit_public_upload_per_hour: 10,
            public_tos_version: crate::legal::TERMS_VERSION.to_owned(),
            public_tos_text: "Úplné podmínky použití jsou na /public/terms \
                a zásady soukromí na /public/privacy. Žádný nevhodný obsah \
                (včetně avatarů), žádné podvádění ani zneužívání chyb, \
                respekt k ostatním hráčům. / Full Terms of Use are at \
                /public/terms?lang=en and the Privacy Policy at \
                /public/privacy?lang=en. No inappropriate content \
                (including avatars), no cheating or exploiting bugs, \
                respect other players."
                .to_owned(),
            public_privacy_version: crate::legal::PRIVACY_VERSION.to_owned(),
            public_operator_name: String::new(),
            public_operator_contact: String::new(),
            public_operator_jurisdiction: String::new(),
            public_legal_effective_date: crate::legal::EFFECTIVE_DATE.to_owned(),
            public_avatar_moderation_enabled: true,
            public_avatar_cooldown_secs: 300,
            client_disconnect_tracking_enabled: true,
            client_disconnect_max_requests: 20,
            client_disconnect_max_records: 200,
            client_disconnect_max_age_days: 7,
            client_disconnect_idle_secs: 300,
            // Dávka 4: neověřený alias vypnutý, čtení přátel
            // loguj-ale-povol, WholeLandToken nevynucovat.
            age_requirements_ip_alias_enabled: false,
            friend_read_auth_mode: FriendReadAuthMode::Log,
            userdash_session_ttl_secs: 48 * 3600,
            admin_trusted_device_ttl_days: 30,
            enforce_whole_land_token_on_save: false,
            trusted_proxies: String::new(),
            game_request_timeout_secs: 120,
            game_max_concurrent_requests: 256,
            // Doménové fronty: součet souběžnosti herních
            // domén je 256 jako globální limit, takže žádná
            // doména sama nevyčerpá všechna místa. Deadline
            // landu 120 s = dosavadní game timeout, slow
            // bez deadline (dlouhé dashboard operace).
            request_queues_enabled: true,
            queue_max_waiting: 64,
            queue_land_max_concurrent: 64,
            queue_land_deadline_secs: 120,
            queue_friends_max_concurrent: 32,
            queue_friends_deadline_secs: 60,
            queue_auth_max_concurrent: 32,
            queue_auth_deadline_secs: 90,
            queue_identity_max_concurrent: 32,
            queue_identity_deadline_secs: 60,
            queue_user_max_concurrent: 32,
            queue_user_deadline_secs: 60,
            queue_game_max_concurrent: 64,
            queue_game_deadline_secs: 60,
            queue_slow_max_concurrent: 32,
            queue_slow_deadline_secs: 0,
            // Dávka 5: výkonové přepínače výchozí vypnuté
            // (pool i raw protoland), šablona města
            // minimální vlastní, názvy telemetrie ne.
            db_read_pool_size: 0,
            protoland_raw_enabled: false,
            new_player_town_template: NewPlayerTownTemplate::Minimal,
            telemetry_event_names_enabled: false,
            event_restore: crate::event_restore::EventRestoreConfig::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("nelze přečíst konfiguraci {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("chybná konfigurace {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error("nelze uložit konfiguraci {path}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("chybná hodnota proměnné prostředí {name}: {value:?}")]
    Env { name: String, value: String },
}

impl Config {
    /// Stropy historie verzí města, nebo `None`, když je
    /// historie vypnutá (nové verze se pak netvoří).
    pub fn town_history_limits(&self) -> Option<crate::town_history::TownHistoryLimits> {
        self.town_history_enabled
            .then_some(crate::town_history::TownHistoryLimits {
                keep: self.town_history_keep,
                max_age_days: self.town_history_max_age_days,
                min_interval_secs: self.town_history_min_interval_secs,
            })
    }

    /// Stropy pending fronty měst (dávka 6, viz
    /// [`crate::town_safety::PendingLimits`]).
    pub fn town_pending_limits(&self) -> crate::town_safety::PendingLimits {
        crate::town_safety::PendingLimits {
            max_per_player: self.town_pending_max_per_player,
            max_total: self.town_pending_max_total,
            max_total_bytes: self.town_pending_max_total_mb.saturating_mul(1024 * 1024),
            ttl_days: self.town_pending_ttl_days,
        }
    }

    /// Načte konfiguraci ze souboru (pokud existuje) a přepíše ji
    /// proměnnými prostředí. Soubor nevytváří ani nemění.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let mut config = Self::load_file(path)?;
        config.apply_env()?;
        Ok(config)
    }

    /// Načte jen souborovou konfiguraci bez env přepisů
    /// (dashboard ji ukazuje jako uložený stav po restartu).
    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        if path.exists() {
            let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
                path: path.to_owned(),
                source,
            })?;
            toml::from_str(&text).map_err(|source| ConfigError::Parse {
                path: path.to_owned(),
                source,
            })
        } else {
            Ok(Self::default())
        }
    }

    /// Jako [`Config::load`], ale navíc jako `setup.js` originálu:
    /// chybějící soubor vytvoří a prázdný `admin_key` vygeneruje
    /// (32 náhodných bajtů v hexu) a uloží zpět do souboru.
    pub fn load_or_create(path: &Path) -> Result<Self, ConfigError> {
        let existed = path.exists();
        // Ukládá se jen souborová konfigurace – env override do ní nepatří.
        let mut config = Self::load_file(path)?;
        if config.admin_key.is_empty() {
            config.admin_key = generate_admin_key();
            config.save(path)?;
            if existed {
                tracing::info!(path = %path.display(), "admin_key vygenerován a uložen");
            } else {
                tracing::info!(
                    path = %path.display(),
                    "vytvořena výchozí konfigurace – před spuštěním ji zkontroluj"
                );
            }
        } else if !existed {
            config.save(path)?;
        }
        config.apply_env()?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let text = toml::to_string_pretty(self).expect("Config je vždy serializovatelná");
        std::fs::write(path, text).map_err(|source| ConfigError::Write {
            path: path.to_owned(),
            source,
        })
    }

    /// Aktuální verze TOS, pokud se má vynucovat: veřejný
    /// režim zapnutý a `public_tos_version` neprázdná.
    pub fn public_tos_required_version(&self) -> Option<&str> {
        if !self.public_mode_enabled {
            return None;
        }
        let version = self.public_tos_version.trim();
        (!version.is_empty()).then_some(version)
    }

    /// Cesta k databázi uživatelů – stejně jako originál `data/users.db`.
    pub fn database_path(&self) -> PathBuf {
        self.data_directory.join("users.db")
    }

    /// Sémantická kontrola účinné konfigurace pro `config
    /// validate` a `doctor`: vrací české nálezy (prázdné =
    /// v pořádku). Nikdy nevypisuje hodnoty tajemství.
    pub fn validate(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if self.listen_port == 0 {
            issues.push("listen_port nesmí být 0".to_owned());
        }
        if self.https_enabled && self.https_port == self.listen_port {
            issues.push("https_port se musí lišit od listen_port".to_owned());
        }
        if self.ip.parse::<std::net::IpAddr>().is_err() {
            issues.push(format!("ip {:?} není platná IP adresa", self.ip));
        }
        if self.admin_key.is_empty() {
            issues.push("admin_key je prázdný (při startu se vygeneruje)".to_owned());
        }
        if self.mods_enabled && self.mods_directory.as_os_str().is_empty() {
            issues.push("mods_enabled je zapnuté, ale mods_directory je prázdné".to_owned());
        }
        if self.use_smtp && self.smtp_host.trim().is_empty() {
            issues.push("use_smtp je zapnuté, ale smtp_host je prázdný".to_owned());
        }
        if self.verification_code_ttl_secs == 0 {
            issues.push("verification_code_ttl_secs nesmí být 0".to_owned());
        }
        if self.admin_trusted_device_ttl_days > 90 {
            issues.push(
                "admin_trusted_device_ttl_days je přes 90 dní; důvěryhodné zařízení \
                 admin 2FA tak dlouho obchází druhý faktor"
                    .to_owned(),
            );
        }
        if self.verification_code_max_attempts == 0 {
            issues.push("verification_code_max_attempts nesmí být 0".to_owned());
        }
        let fallback = self.verification_fallback_code.trim();
        if !fallback.is_empty()
            && !(fallback.len() >= 4
                && fallback.len() <= 12
                && fallback.chars().all(|c| c.is_ascii_digit()))
        {
            issues.push("verification_fallback_code musí být prázdný, nebo 4–12 číslic".to_owned());
        }
        if self.use_tsto_api
            && (self.tsto_api_key.trim().is_empty() || self.tsto_api_team.trim().is_empty())
        {
            issues.push(
                "use_tsto_api je zapnuté, ale chybí tsto_api_key nebo tsto_api_team".to_owned(),
            );
        }
        if self.auto_restart_enabled && self.auto_restart_max_attempts == 0 {
            issues.push(
                "auto_restart_enabled je zapnuté, ale auto_restart_max_attempts = 0".to_owned(),
            );
        }
        if self.auto_restart_max_delay_secs < self.auto_restart_initial_delay_secs {
            issues.push(
                "auto_restart_max_delay_secs je menší než auto_restart_initial_delay_secs"
                    .to_owned(),
            );
        }
        if self.crash_log_keep == 0 {
            issues.push("crash_log_keep = 0 smaže i právě zapsaný crash log".to_owned());
        }
        if self.memory_dump_enabled && self.memory_dump_max_mb == 0 {
            issues.push("memory_dump_enabled je zapnuté, ale memory_dump_max_mb = 0".to_owned());
        }
        if self.memory_dump_enabled && self.memory_dump_keep == 0 {
            issues.push("memory_dump_enabled je zapnuté, ale memory_dump_keep = 0".to_owned());
        }
        issues.extend(self.event_restore.resolve().issues);
        for entry in self.trusted_proxies.split(',').map(str::trim) {
            if !entry.is_empty() && !crate::rate_limit::is_valid_trusted_proxy(entry) {
                issues.push(format!(
                    "trusted_proxies: {entry:?} není platná IP adresa ani CIDR rozsah"
                ));
            }
        }
        issues
    }

    /// Účinná konfigurace jako JSON s maskovanými tajemstvími
    /// (pro `config show`, doctor i diagnostický dump).
    pub fn redacted_json(&self) -> serde_json::Value {
        let mut value = serde_json::to_value(self).unwrap_or_else(|_| serde_json::json!({}));
        if let Some(object) = value.as_object_mut() {
            for field in [
                "admin_key",
                "jwt_secret",
                "tsto_api_key",
                "smtp_pass",
                "backup_remote_password",
                "verification_fallback_code",
            ] {
                if object.contains_key(field) {
                    object.insert(field.to_owned(), serde_json::json!("<redacted>"));
                }
            }
        }
        value
    }

    fn apply_env(&mut self) -> Result<(), ConfigError> {
        // Kompatibilita s originálem: LISTEN_PORT má přednost před configem.
        if let Ok(port) = std::env::var("LISTEN_PORT") {
            self.listen_port = parse_env("LISTEN_PORT", &port)?;
        }
        if let Ok(v) = std::env::var("GSR_LISTEN_PORT") {
            self.listen_port = parse_env("GSR_LISTEN_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_IP") {
            self.ip = v;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_ENABLED") {
            self.https_enabled = parse_env("GSR_HTTPS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_PORT") {
            self.https_port = parse_env("GSR_HTTPS_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_CERT_PATH") {
            self.https_cert_path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_HTTPS_KEY_PATH") {
            self.https_key_path = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_WINDOWS_FIREWALL") {
            self.windows_firewall = parse_env("GSR_WINDOWS_FIREWALL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DATA_DIRECTORY") {
            self.data_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_CONFIGS_DIRECTORY") {
            self.configs_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_DIRECTIONS_DIRECTORY") {
            self.directions_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_ADMIN_KEY") {
            self.admin_key = v;
        }
        if let Ok(v) = std::env::var("GSR_ADMIN_RESET") {
            self.admin_reset = parse_env("GSR_ADMIN_RESET", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_JWT_SECRET") {
            self.jwt_secret = v;
        }
        if let Ok(v) = std::env::var("GSR_VERBOSE") {
            self.verbose = parse_env("GSR_VERBOSE", &v)?;
        }
        // Tajemství a provozní hodnoty z prostředí (Fáze 5).
        if let Ok(v) = std::env::var("GSR_SMTP_HOST") {
            self.smtp_host = v;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_PORT") {
            self.smtp_port = parse_env("GSR_SMTP_PORT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_USER") {
            self.smtp_user = v;
        }
        if let Ok(v) = std::env::var("GSR_SMTP_PASS") {
            self.smtp_pass = v;
        }
        if let Ok(v) = std::env::var("GSR_USE_SMTP") {
            self.use_smtp = parse_env("GSR_USE_SMTP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_USE_TSTO_API") {
            self.use_tsto_api = parse_env("GSR_USE_TSTO_API", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_API_KEY") {
            self.tsto_api_key = v;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_API_TEAM") {
            self.tsto_api_team = v;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_API_BASE_URL") {
            self.tsto_api_base_url = v;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_CODE_MODE") {
            self.tsto_code_mode = parse_env("GSR_TSTO_CODE_MODE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_GENERATE_SKIP_COOLDOWN") {
            self.tsto_generate_skip_cooldown = parse_env("GSR_TSTO_GENERATE_SKIP_COOLDOWN", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_VERIFICATION_CODE_TTL_SECS") {
            self.verification_code_ttl_secs = parse_env("GSR_VERIFICATION_CODE_TTL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_VERIFICATION_CODE_MAX_ATTEMPTS") {
            self.verification_code_max_attempts =
                parse_env("GSR_VERIFICATION_CODE_MAX_ATTEMPTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_VERIFICATION_FALLBACK_CODE") {
            self.verification_fallback_code = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_DIRECTORY") {
            self.backup_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_INTERVAL_MS") {
            self.backup_interval_ms = parse_env("GSR_BACKUP_INTERVAL_MS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MAX_BACKUPS") {
            self.max_backups = parse_env("GSR_MAX_BACKUPS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DLC_UPSTREAM_URL") {
            self.dlc_upstream_url = v;
        }
        if let Ok(v) = std::env::var("GSR_MODS_ENABLED") {
            self.mods_enabled = parse_env("GSR_MODS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MODS_DIRECTORY") {
            self.mods_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_METRICS_REQUIRE_ADMIN") {
            self.metrics_require_admin = parse_env("GSR_METRICS_REQUIRE_ADMIN", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_UPDATE") {
            self.auto_update = parse_env("GSR_AUTO_UPDATE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_UPDATE_CHANNEL") {
            self.update_channel = parse_env("GSR_UPDATE_CHANNEL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_GAME_PER_MINUTE") {
            self.rate_limit_game_per_minute = parse_env("GSR_RATE_LIMIT_GAME_PER_MINUTE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_CODE_EMAIL_PER_10_MINUTES") {
            self.rate_limit_code_email_per_10_minutes =
                parse_env("GSR_RATE_LIMIT_CODE_EMAIL_PER_10_MINUTES", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_CODE_IP_PER_10_MINUTES") {
            self.rate_limit_code_ip_per_10_minutes =
                parse_env("GSR_RATE_LIMIT_CODE_IP_PER_10_MINUTES", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_STATUS_PAGE_ENABLED") {
            self.status_page_enabled = parse_env("GSR_STATUS_PAGE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_SERVER_NAME") {
            self.server_name = v;
        }
        if let Ok(v) = std::env::var("GSR_TSTO_WIPE_NOTICE_ENABLED") {
            self.tsto_wipe_notice_enabled = parse_env("GSR_TSTO_WIPE_NOTICE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_WHITELIST_ENABLED") {
            self.whitelist_enabled = parse_env("GSR_WHITELIST_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_WELCOME_DONUTS") {
            self.welcome_donuts = parse_env("GSR_WELCOME_DONUTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DAILY_REWARD_DONUTS") {
            self.daily_reward_donuts = parse_env("GSR_DAILY_REWARD_DONUTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_LEADERBOARD_ENABLED") {
            self.leaderboard_enabled = parse_env("GSR_LEADERBOARD_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_USERDASH_DEFAULT_MODE") {
            self.userdash_default_mode = parse_env("GSR_USERDASH_DEFAULT_MODE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AVATARS_ENABLED") {
            self.avatars_enabled = parse_env("GSR_AVATARS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_TYPE") {
            self.backup_remote_type = parse_env("GSR_BACKUP_REMOTE_TYPE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_URL") {
            self.backup_remote_url = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_USER") {
            self.backup_remote_user = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_PASSWORD") {
            self.backup_remote_password = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_REMOTE_DIRECTORY") {
            self.backup_remote_directory = v;
        }
        if let Ok(v) = std::env::var("GSR_BACKUP_ALERT_EMAIL") {
            self.backup_alert_email = v;
        }
        if let Ok(v) = std::env::var("GSR_DISCORD_PRESENCE_ENABLED") {
            self.discord_presence_enabled = parse_env("GSR_DISCORD_PRESENCE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_INTEGRITY_CHECK_ON_START") {
            self.integrity_check_on_start = parse_env("GSR_INTEGRITY_CHECK_ON_START", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_CACHE_MB") {
            self.town_cache_mb = parse_env("GSR_TOWN_CACHE_MB", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_VIEWER_ASSETS_DIR") {
            self.town_viewer_assets_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_TOWN_VIEWER_DLC_ENABLED") {
            self.town_viewer_dlc_enabled = parse_env("GSR_TOWN_VIEWER_DLC_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_VIEWER_CACHE_DIR") {
            self.town_viewer_cache_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_APK_PATCHER_TEMP_DIR") {
            self.apk_patcher_temp_dir = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_APK_SIGNING_KEYSTORE") {
            self.apk_signing_keystore = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_TOWN_BACKUP_KEEP") {
            self.town_backup_keep = parse_env("GSR_TOWN_BACKUP_KEEP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_BACKUP_MAX_AGE_DAYS") {
            self.town_backup_max_age_days = parse_env("GSR_TOWN_BACKUP_MAX_AGE_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_HISTORY_ENABLED") {
            self.town_history_enabled = parse_env("GSR_TOWN_HISTORY_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_HISTORY_KEEP") {
            self.town_history_keep = parse_env("GSR_TOWN_HISTORY_KEEP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_HISTORY_MAX_AGE_DAYS") {
            self.town_history_max_age_days = parse_env("GSR_TOWN_HISTORY_MAX_AGE_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_HISTORY_MIN_INTERVAL_SECS") {
            self.town_history_min_interval_secs =
                parse_env("GSR_TOWN_HISTORY_MIN_INTERVAL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_QUARANTINE_ENABLED") {
            self.town_quarantine_enabled = parse_env("GSR_TOWN_QUARANTINE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_TOWN_UPLOAD_REQUIRE_APPROVAL") {
            self.public_town_upload_require_approval =
                parse_env("GSR_PUBLIC_TOWN_UPLOAD_REQUIRE_APPROVAL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_PENDING_GAME_CONFLICT_ENABLED") {
            self.town_pending_game_conflict_enabled =
                parse_env("GSR_TOWN_PENDING_GAME_CONFLICT_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_PENDING_MAX_PER_PLAYER") {
            self.town_pending_max_per_player = parse_env("GSR_TOWN_PENDING_MAX_PER_PLAYER", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_PENDING_MAX_TOTAL") {
            self.town_pending_max_total = parse_env("GSR_TOWN_PENDING_MAX_TOTAL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_PENDING_MAX_TOTAL_MB") {
            self.town_pending_max_total_mb = parse_env("GSR_TOWN_PENDING_MAX_TOTAL_MB", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TOWN_PENDING_TTL_DAYS") {
            self.town_pending_ttl_days = parse_env("GSR_TOWN_PENDING_TTL_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_RESTART_ENABLED") {
            self.auto_restart_enabled = parse_env("GSR_AUTO_RESTART_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_RESTART_MAX_ATTEMPTS") {
            self.auto_restart_max_attempts = parse_env("GSR_AUTO_RESTART_MAX_ATTEMPTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_RESTART_INITIAL_DELAY_SECS") {
            self.auto_restart_initial_delay_secs =
                parse_env("GSR_AUTO_RESTART_INITIAL_DELAY_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_RESTART_MAX_DELAY_SECS") {
            self.auto_restart_max_delay_secs = parse_env("GSR_AUTO_RESTART_MAX_DELAY_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AUTO_RESTART_STABLE_SECS") {
            self.auto_restart_stable_secs = parse_env("GSR_AUTO_RESTART_STABLE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CRASH_LOG_DIRECTORY") {
            self.crash_log_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_CRASH_LOG_KEEP") {
            self.crash_log_keep = parse_env("GSR_CRASH_LOG_KEEP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MEMORY_DUMP_ENABLED") {
            self.memory_dump_enabled = parse_env("GSR_MEMORY_DUMP_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MEMORY_DUMP_DIRECTORY") {
            self.memory_dump_directory = PathBuf::from(v);
        }
        if let Ok(v) = std::env::var("GSR_MEMORY_DUMP_MAX_MB") {
            self.memory_dump_max_mb = parse_env("GSR_MEMORY_DUMP_MAX_MB", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_MEMORY_DUMP_KEEP") {
            self.memory_dump_keep = parse_env("GSR_MEMORY_DUMP_KEEP", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_MODE_ENABLED") {
            self.public_mode_enabled = parse_env("GSR_PUBLIC_MODE_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_REGISTRATION_ENABLED") {
            self.public_registration_enabled = parse_env("GSR_PUBLIC_REGISTRATION_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_REQUIRE_APPROVAL") {
            self.public_require_approval = parse_env("GSR_PUBLIC_REQUIRE_APPROVAL", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_TOWN_UPLOAD_ENABLED") {
            self.public_town_upload_enabled = parse_env("GSR_PUBLIC_TOWN_UPLOAD_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_PUBLIC_PER_MINUTE") {
            self.rate_limit_public_per_minute = parse_env("GSR_RATE_LIMIT_PUBLIC_PER_MINUTE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_PUBLIC_REGISTRATION_PER_HOUR") {
            self.rate_limit_public_registration_per_hour =
                parse_env("GSR_RATE_LIMIT_PUBLIC_REGISTRATION_PER_HOUR", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_RATE_LIMIT_PUBLIC_UPLOAD_PER_HOUR") {
            self.rate_limit_public_upload_per_hour =
                parse_env("GSR_RATE_LIMIT_PUBLIC_UPLOAD_PER_HOUR", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_TOS_VERSION") {
            self.public_tos_version = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_TOS_TEXT") {
            self.public_tos_text = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_PRIVACY_VERSION") {
            self.public_privacy_version = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_OPERATOR_NAME") {
            self.public_operator_name = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_OPERATOR_CONTACT") {
            self.public_operator_contact = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_OPERATOR_JURISDICTION") {
            self.public_operator_jurisdiction = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_LEGAL_EFFECTIVE_DATE") {
            self.public_legal_effective_date = v;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_AVATAR_MODERATION_ENABLED") {
            self.public_avatar_moderation_enabled =
                parse_env("GSR_PUBLIC_AVATAR_MODERATION_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PUBLIC_AVATAR_COOLDOWN_SECS") {
            self.public_avatar_cooldown_secs = parse_env("GSR_PUBLIC_AVATAR_COOLDOWN_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CLIENT_DISCONNECT_TRACKING_ENABLED") {
            self.client_disconnect_tracking_enabled =
                parse_env("GSR_CLIENT_DISCONNECT_TRACKING_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CLIENT_DISCONNECT_MAX_REQUESTS") {
            self.client_disconnect_max_requests =
                parse_env("GSR_CLIENT_DISCONNECT_MAX_REQUESTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CLIENT_DISCONNECT_MAX_RECORDS") {
            self.client_disconnect_max_records =
                parse_env("GSR_CLIENT_DISCONNECT_MAX_RECORDS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CLIENT_DISCONNECT_MAX_AGE_DAYS") {
            self.client_disconnect_max_age_days =
                parse_env("GSR_CLIENT_DISCONNECT_MAX_AGE_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_CLIENT_DISCONNECT_IDLE_SECS") {
            self.client_disconnect_idle_secs = parse_env("GSR_CLIENT_DISCONNECT_IDLE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_AGE_REQUIREMENTS_IP_ALIAS_ENABLED") {
            self.age_requirements_ip_alias_enabled =
                parse_env("GSR_AGE_REQUIREMENTS_IP_ALIAS_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_FRIEND_READ_AUTH_MODE") {
            self.friend_read_auth_mode = parse_env("GSR_FRIEND_READ_AUTH_MODE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_USERDASH_SESSION_TTL_SECS") {
            self.userdash_session_ttl_secs = parse_env("GSR_USERDASH_SESSION_TTL_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_ADMIN_TRUSTED_DEVICE_TTL_DAYS") {
            self.admin_trusted_device_ttl_days =
                parse_env("GSR_ADMIN_TRUSTED_DEVICE_TTL_DAYS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_ENFORCE_WHOLE_LAND_TOKEN_ON_SAVE") {
            self.enforce_whole_land_token_on_save =
                parse_env("GSR_ENFORCE_WHOLE_LAND_TOKEN_ON_SAVE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TRUSTED_PROXIES") {
            self.trusted_proxies = v;
        }
        if let Ok(v) = std::env::var("GSR_GAME_REQUEST_TIMEOUT_SECS") {
            self.game_request_timeout_secs = parse_env("GSR_GAME_REQUEST_TIMEOUT_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_GAME_MAX_CONCURRENT_REQUESTS") {
            self.game_max_concurrent_requests = parse_env("GSR_GAME_MAX_CONCURRENT_REQUESTS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_REQUEST_QUEUES_ENABLED") {
            self.request_queues_enabled = parse_env("GSR_REQUEST_QUEUES_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_MAX_WAITING") {
            self.queue_max_waiting = parse_env("GSR_QUEUE_MAX_WAITING", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_LAND_MAX_CONCURRENT") {
            self.queue_land_max_concurrent = parse_env("GSR_QUEUE_LAND_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_LAND_DEADLINE_SECS") {
            self.queue_land_deadline_secs = parse_env("GSR_QUEUE_LAND_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_FRIENDS_MAX_CONCURRENT") {
            self.queue_friends_max_concurrent = parse_env("GSR_QUEUE_FRIENDS_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_FRIENDS_DEADLINE_SECS") {
            self.queue_friends_deadline_secs = parse_env("GSR_QUEUE_FRIENDS_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_AUTH_MAX_CONCURRENT") {
            self.queue_auth_max_concurrent = parse_env("GSR_QUEUE_AUTH_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_AUTH_DEADLINE_SECS") {
            self.queue_auth_deadline_secs = parse_env("GSR_QUEUE_AUTH_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_IDENTITY_MAX_CONCURRENT") {
            self.queue_identity_max_concurrent =
                parse_env("GSR_QUEUE_IDENTITY_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_IDENTITY_DEADLINE_SECS") {
            self.queue_identity_deadline_secs = parse_env("GSR_QUEUE_IDENTITY_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_USER_MAX_CONCURRENT") {
            self.queue_user_max_concurrent = parse_env("GSR_QUEUE_USER_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_USER_DEADLINE_SECS") {
            self.queue_user_deadline_secs = parse_env("GSR_QUEUE_USER_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_GAME_MAX_CONCURRENT") {
            self.queue_game_max_concurrent = parse_env("GSR_QUEUE_GAME_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_GAME_DEADLINE_SECS") {
            self.queue_game_deadline_secs = parse_env("GSR_QUEUE_GAME_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_SLOW_MAX_CONCURRENT") {
            self.queue_slow_max_concurrent = parse_env("GSR_QUEUE_SLOW_MAX_CONCURRENT", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_QUEUE_SLOW_DEADLINE_SECS") {
            self.queue_slow_deadline_secs = parse_env("GSR_QUEUE_SLOW_DEADLINE_SECS", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_DB_READ_POOL_SIZE") {
            self.db_read_pool_size = parse_env("GSR_DB_READ_POOL_SIZE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_PROTOLAND_RAW_ENABLED") {
            self.protoland_raw_enabled = parse_env("GSR_PROTOLAND_RAW_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_NEW_PLAYER_TOWN_TEMPLATE") {
            self.new_player_town_template = parse_env("GSR_NEW_PLAYER_TOWN_TEMPLATE", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_TELEMETRY_EVENT_NAMES_ENABLED") {
            self.telemetry_event_names_enabled =
                parse_env("GSR_TELEMETRY_EVENT_NAMES_ENABLED", &v)?;
        }
        if let Ok(v) = std::env::var("GSR_EVENT_RESTORE_ENABLED") {
            self.event_restore.enabled = parse_env("GSR_EVENT_RESTORE_ENABLED", &v)?;
        }
        Ok(())
    }
}

fn parse_env<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, ConfigError> {
    value.parse().map_err(|_| ConfigError::Env {
        name: name.to_owned(),
        value: value.to_owned(),
    })
}

fn generate_admin_key() -> String {
    let bytes: [u8; 32] = rand::rng().random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_original_setup_js() {
        let c = Config::default();
        assert_eq!(c.listen_port, 4242);
        assert_eq!(c.proxy_port, 8080);
        // HTTPS je výchozí vypnuté (herní klient = HTTP).
        assert!(!c.https_enabled);
        assert_eq!(c.https_port, 8443);
        assert_eq!(c.https_cert_path, PathBuf::from("cert.pem"));
        assert_eq!(c.https_key_path, PathBuf::from("key.pem"));
        assert_eq!(c.starting_uid, 1_000_000_000_000);
        assert_eq!(c.starting_mid, "3042000000000000");
        assert_eq!(c.backup_interval_ms, 21_600_000);
        assert_eq!(c.rate_limit_game_per_minute, 600);
        assert_eq!(c.rate_limit_code_email_per_10_minutes, 5);
        assert_eq!(c.rate_limit_code_ip_per_10_minutes, 20);
        assert!(c.status_page_enabled);
        assert_eq!(c.server_name, "Project Eden");
        assert!(!c.whitelist_enabled);
        assert_eq!(c.welcome_donuts, 0);
        assert_eq!(c.daily_reward_donuts, 0);
        assert!(c.leaderboard_enabled);
        assert_eq!(c.userdash_default_mode, UserdashMode::Simple);
        assert_eq!(c.tsto_code_mode, TstoCodeMode::Send);
        assert!(!c.tsto_generate_skip_cooldown);
        assert!(c.avatars_enabled);
        assert_eq!(c.backup_remote_type, BackupRemoteType::Off);
        assert!(c.backup_remote_url.is_empty());
        assert!(c.backup_remote_password.is_empty());
        assert!(c.backup_alert_email.is_empty());
        assert!(!c.discord_presence_enabled);
        // Mody jsou výchozí vypnuté (chování beze změny).
        assert!(!c.mods_enabled);
        assert_eq!(c.mods_directory, PathBuf::from("mods"));
        assert!(c.integrity_check_on_start);
        assert_eq!(c.town_cache_mb, 64);
        assert_eq!(
            c.town_viewer_assets_dir,
            PathBuf::from("assets/town-viewer")
        );
        assert!(c.town_viewer_dlc_enabled);
        assert_eq!(c.town_viewer_cache_dir, PathBuf::from("cache/town-viewer"));
        assert_eq!(c.database_path(), PathBuf::from("data/users.db"));
        // Veřejný režim je výchozí vypnutý.
        assert!(!c.public_mode_enabled);
        assert!(c.public_registration_enabled);
        assert!(!c.public_require_approval);
        assert!(c.public_town_upload_enabled);
        assert_eq!(c.rate_limit_public_per_minute, 120);
        assert_eq!(c.rate_limit_public_registration_per_hour, 5);
        assert_eq!(c.rate_limit_public_upload_per_hour, 10);
        assert_eq!(c.public_tos_version, crate::legal::TERMS_VERSION);
        assert_eq!(c.public_privacy_version, crate::legal::PRIVACY_VERSION);
        assert!(c.public_operator_name.is_empty());
        assert!(!c.public_tos_text.is_empty());
        assert!(c.public_avatar_moderation_enabled);
        assert_eq!(c.public_avatar_cooldown_secs, 300);
        assert!(c.client_disconnect_tracking_enabled);
        assert_eq!(c.client_disconnect_max_requests, 20);
        assert_eq!(c.client_disconnect_max_records, 200);
        assert_eq!(c.client_disconnect_max_age_days, 7);
        assert_eq!(c.client_disconnect_idle_secs, 300);
    }

    #[test]
    fn debug_redacts_secrets() {
        let c = Config {
            admin_key: "tajny-admin-klic".to_owned(),
            smtp_pass: "tajne-smtp-heslo".to_owned(),
            tsto_api_key: "tajny-tsto-klic".to_owned(),
            ..Config::default()
        };
        let debug = format!("{c:?}");
        assert!(!debug.contains("tajny-admin-klic"), "{debug}");
        assert!(!debug.contains("tajne-smtp-heslo"), "{debug}");
        assert!(!debug.contains("tajny-tsto-klic"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn partial_toml_keeps_other_defaults() {
        let dir = std::env::temp_dir().join(format!("gsr-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "listen_port = 9999\nip = \"127.0.0.1\"\n").unwrap();

        let c = Config::load(&path).unwrap();
        assert_eq!(c.listen_port, 9999);
        assert_eq!(c.ip, "127.0.0.1");
        assert_eq!(c.proxy_port, 8080);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_or_create_generates_and_persists_admin_key() {
        let dir = std::env::temp_dir().join(format!("gsr-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let first = Config::load_or_create(&path).unwrap();
        assert_eq!(first.admin_key.len(), 64);
        assert!(first.admin_key.chars().all(|c| c.is_ascii_hexdigit()));

        let second = Config::load_or_create(&path).unwrap();
        assert_eq!(first.admin_key, second.admin_key);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn https_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "https_enabled = true\n\
             https_port = 9443\n\
             https_cert_path = \"tls/fullchain.pem\"\n\
             https_key_path = \"tls/privkey.pem\"\n",
        )
        .unwrap();
        assert!(config.https_enabled);
        assert_eq!(config.https_port, 9443);
        assert_eq!(config.https_cert_path, PathBuf::from("tls/fullchain.pem"));
        assert_eq!(config.https_key_path, PathBuf::from("tls/privkey.pem"));
        // Starý config bez HTTPS klíčů dál funguje (výchozí HTTP).
        let old: Config = toml::from_str("listen_port = 4242\n").unwrap();
        assert!(!old.https_enabled);
    }

    #[test]
    fn backup_remote_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "backup_remote_type = \"webdav\"\n\
             backup_remote_url = \"https://cloud.example.com/dav\"\n\
             backup_alert_email = \"admin@example.com\"\n",
        )
        .unwrap();
        assert_eq!(config.backup_remote_type, BackupRemoteType::Webdav);
        assert_eq!(config.backup_remote_url, "https://cloud.example.com/dav");
        assert_eq!(config.backup_alert_email, "admin@example.com");
        assert!("off".parse::<BackupRemoteType>().is_ok());
        assert!("sftp".parse::<BackupRemoteType>().is_err());
    }

    #[test]
    fn discord_presence_config_parses_from_toml() {
        let config: Config = toml::from_str(
            "discord_presence_enabled = true\n\
             discord_app_id = \"123456789012345678\"\n\
             discord_presence_text = \"Můj TSTO server\"\n",
        )
        .unwrap();
        assert!(config.discord_presence_enabled);
        // Starý config bez Discord klíčů: výchozí vypnuto.
        let old: Config = toml::from_str("listen_port = 4242\n").unwrap();
        assert!(!old.discord_presence_enabled);
        // Staré klíče discord_app_id (i prázdný) a
        // discord_presence_text se ignorují, parsování kvůli
        // nim nesmí spadnout – ID i text jsou hardcodované
        // v discord_presence::APP_ID / PRESENCE_TEXT.
        let legacy: Config = toml::from_str(
            "discord_presence_enabled = true\n\
             discord_app_id = \"\"\n\
             discord_presence_text = \"Cokoliv\"\n",
        )
        .unwrap();
        assert!(legacy.discord_presence_enabled);
    }
    #[test]
    fn event_restore_descriptor_parses_from_toml() {
        let config: Config = toml::from_str(
            "[event_restore]\n\
             enabled = true\n\
             event_key = \"abartfuture\"\n\
             restore_start = 1800000000\n\
             offset_secs = -3600\n\
             title_screen_package = \"example/EventMenus-1.zip\"\n\
             [[event_restore.prize_track]]\n\
             name = \"První cena\"\n\
             threshold = 100\n\
             [[event_restore.gameplay_overrides]]\n\
             name = \"Example_GameConfig:MTX:Enabled\"\n\
             value = \"0\"\n",
        )
        .unwrap();
        assert!(config.event_restore.enabled);
        assert_eq!(config.event_restore.event_key, "abartfuture");
        assert_eq!(config.event_restore.prize_track[0].threshold, 100);
        assert!(
            config
                .validate()
                .iter()
                .all(|i| !i.contains("event_restore")),
            "{:?}",
            config.validate()
        );
        // Uložení celého configu s vnořenou tabulkou musí
        // projít a jít znovu načíst (dashboard config save).
        let text = toml::to_string_pretty(&config).unwrap();
        let reloaded: Config = toml::from_str(&text).unwrap();
        assert_eq!(reloaded.event_restore.restore_start, 1_800_000_000);
        assert_eq!(reloaded.event_restore.gameplay_overrides.len(), 1);
        // Starý config bez sekce: restore vypnuté.
        let old: Config = toml::from_str("listen_port = 4242\n").unwrap();
        assert!(!old.event_restore.enabled);
    }
}
