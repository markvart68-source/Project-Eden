//! Windows spouštěč Project Eden (ikona čokoládového donutu).
//!
//! Chování jako `start-windows.bat`, jen jako `.exe`:
//! 1. Najde `project-eden-server.exe` (nebo starý `gameserver-reborn.exe`) vedle sebe, případně
//!    v `target\release\`. Když chybí, sestaví server přes
//!    `cargo build --release`.
//! 2. Na Windows před spuštěním zajistí pravidlo Windows
//!    Firewallu pro port serveru (přes skrytý příkaz serveru
//!    `--setup-firewall`, případně s jedním UAC dotazem;
//!    odmítnutí start neblokuje, vypnout jde `GSR_NO_FIREWALL=1`).
//! 3. Spustí server ve stejném adresáři (config.toml, data/ …),
//!    počká, až odpovídá na `/health`, otevře dashboard
//!    v prohlížeči a čeká na ukončení. Ctrl+C server korektně
//!    ukončí.
//! 4. Watchdog: po pádu server znovu spustí s rostoucí
//!    prodlevou a stropem pokusů (config auto_restart_*).
//!    Čisté ukončení (0) watchdog ukončí, úmyslný restart
//!    z dashboardu/autoupdateru (75) restartuje hned a jako
//!    pád se nepočítá. Neočekávané ukončení zapíše crash log.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

fn server_candidates(dir: &Path) -> [PathBuf; 8] {
    [
        dir.join("project-eden-server.exe"),
        dir.join("target")
            .join("release")
            .join("project-eden-server.exe"),
        // Starý název serveru. Pozor: vedle launcheru ho hledat nejde –
        // Windows nerozlišuje velikost písmen, takže `project-eden.exe`
        // by našlo samotný launcher `Project-Eden.exe`.
        dir.join("target").join("release").join("project-eden.exe"),
        dir.join("gameserver-reborn.exe"),
        dir.join("target")
            .join("release")
            .join("gameserver-reborn.exe"),
        // Linux/macOS názvy bez .exe (watchdog funguje i tam).
        dir.join("project-eden-server"),
        dir.join("target")
            .join("release")
            .join("project-eden-server"),
        dir.join("gameserver-reborn"),
    ]
}

fn find_server(dir: &Path) -> Option<PathBuf> {
    server_candidates(dir).into_iter().find(|p| p.is_file())
}

fn build_server(dir: &Path) -> Result<PathBuf, String> {
    println!(
        "Server zatím není sestavený, sestavuji release verzi (první build může chvíli trvat)…"
    );
    let status = Command::new("cargo")
        .args(["build", "--release"])
        .current_dir(dir)
        .status()
        .map_err(|e| {
            format!(
                "Nepodařilo se spustit cargo ({e}). Nainstaluj Rust toolchain z https://rustup.rs a zkus to znovu."
            )
        })?;
    if !status.success() {
        return Err("Build serveru selhal, viz výpis výše.".to_string());
    }
    find_server(dir)
        .ok_or_else(|| "Build proběhl, ale project-eden-server.exe se nenašel.".to_string())
}

/// Hodnota klíče z config.toml (jednoduché `klíč = hodnota`
/// na řádku, bez sekcí – tak config serveru vypadá).
fn config_value(config: &str, key: &str) -> Option<String> {
    config.lines().find_map(|line| {
        let line = line.trim();
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        let value = value.split('#').next()?.trim().trim_matches('"');
        Some(value.to_owned())
    })
}

/// Port serveru: proměnná LISTEN_PORT, jinak listen_port
/// z config.toml, jinak výchozích 4242. Dřív launcher vždy
/// vnutil 4242 a port nastavený v configu ignoroval.
fn server_port(root: &Path) -> u16 {
    if let Ok(port) = std::env::var("LISTEN_PORT")
        && let Ok(port) = port.parse()
    {
        return port;
    }
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    config_value(&config, "listen_port")
        .and_then(|value| value.parse().ok())
        .unwrap_or(4242)
}

/// Porty pro pravidlo firewallu: hlavní + HTTPS, když je
/// v configu zapnuté.
#[cfg(target_os = "windows")]
fn firewall_ports(root: &Path, port: u16) -> Vec<u16> {
    let mut ports = vec![port];
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    if config_value(&config, "https_enabled").as_deref() == Some("true")
        && let Some(https_port) =
            config_value(&config, "https_port").and_then(|value| value.parse::<u16>().ok())
        && https_port != port
    {
        ports.push(https_port);
    }
    ports
}

/// Na Windows zajisti pravidlo firewallu ještě před startem
/// serveru (server to umí přes skrytý příkaz, včetně UAC
/// elevace). Selhání/odmítnutí start neblokuje.
fn setup_firewall(server: &Path, root: &Path, port: u16) {
    #[cfg(target_os = "windows")]
    {
        if std::env::var_os("GSR_NO_FIREWALL").is_some() {
            return;
        }
        let mut command = Command::new(server);
        command.arg("--setup-firewall").current_dir(root);
        for port in firewall_ports(root, port) {
            command.arg(port.to_string());
        }
        match command.status() {
            Ok(status) if status.success() => {}
            _ => eprintln!(
                "Pravidlo Windows Firewallu se nepodařilo nastavit; \
                 server přesto spouštím, port {port} případně povol ručně."
            ),
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (server, root, port);
    }
}

/// Odpovídá server na /health? (Ne jen otevřený port.)
fn server_responds(port: u16) -> bool {
    let Ok(mut stream) =
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    if stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.0 200")
}

fn open_dashboard(port: u16) {
    let url = format!("http://localhost:{port}/dashboard");
    // Počkej, až server skutečně odpovídá (dřív fixní 2 s –
    // při pomalém startu/první záloze se otevřela chybová
    // stránka, případně prohlížeč vůbec nenaběhl). Max 30 s.
    let deadline = Instant::now() + Duration::from_secs(30);
    while !server_responds(port) {
        if Instant::now() >= deadline {
            eprintln!(
                "Server na portu {port} do 30 s neodpověděl, dashboard \
                 neotevírám. Až naběhne, otevři {url} ručně."
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    println!("Otevírám dashboard {url} …");
    #[cfg(target_os = "windows")]
    {
        // rundll32 otevře URL ve výchozím prohlížeči bez
        // cmd shellu a jeho uvozovek (cmd /C start "" url
        // přes Command se na Windows chovalo nespolehlivě).
        let opened = Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", &url])
            .spawn()
            .is_ok();
        if !opened {
            let _ = Command::new("cmd").args(["/C", "start", "", &url]).spawn();
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = Command::new("xdg-open").arg(&url).spawn();
    }
}

/// Exit kód úmyslného restartu (dashboard/autoupdater).
const INTENTIONAL_RESTART_EXIT: i32 = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RestartPolicy {
    enabled: bool,
    max_attempts: u32,
    initial_delay: Duration,
    max_delay: Duration,
    stable: Duration,
}

impl RestartPolicy {
    fn from_config(root: &Path) -> Self {
        let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
        let get = |key: &str| {
            std::env::var(format!("GSR_{}", key.to_ascii_uppercase()))
                .ok()
                .or_else(|| config_value(&config, key))
        };
        let number =
            |key: &str, default: u64| get(key).and_then(|v| v.parse().ok()).unwrap_or(default);
        Self {
            enabled: get("auto_restart_enabled")
                .map(|v| v != "false")
                .unwrap_or(true),
            max_attempts: number("auto_restart_max_attempts", 5) as u32,
            initial_delay: Duration::from_secs(number("auto_restart_initial_delay_secs", 2)),
            max_delay: Duration::from_secs(number("auto_restart_max_delay_secs", 60)),
            stable: Duration::from_secs(number("auto_restart_stable_secs", 60)),
        }
    }

    fn delay_for(&self, attempt: u32) -> Duration {
        let factor = 1u64
            .checked_shl(attempt.saturating_sub(1).min(16))
            .unwrap_or(65_536);
        self.initial_delay
            .saturating_mul(factor as u32)
            .min(self.max_delay)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatchdogAction {
    Stop,
    RestartNow,
    RestartAfter(Duration),
    GiveUp,
}

/// Rozhodnutí watchdogu po ukončení serveru. Čisté ukončení
/// zastaví, úmyslný restart (75) restartuje hned bez počítání
/// pádu, pád restartuje s backoffem do stropu pokusů.
/// Stabilní běh počítadlo pádů nuluje (řeší volající).
fn watchdog_action(
    policy: &RestartPolicy,
    exit_code: Option<i32>,
    attempts: u32,
) -> WatchdogAction {
    match exit_code {
        Some(0) => WatchdogAction::Stop,
        Some(INTENTIONAL_RESTART_EXIT) => WatchdogAction::RestartNow,
        _ if !policy.enabled || policy.max_attempts == 0 => WatchdogAction::Stop,
        _ if attempts >= policy.max_attempts => WatchdogAction::GiveUp,
        _ => WatchdogAction::RestartAfter(policy.delay_for(attempts + 1)),
    }
}

/// Crash log watchdogu pro neočekávané ukončení (signál,
/// tvrdý pád), které si server sám zapsat nestihl.
fn write_watchdog_crash_log(root: &Path, exit_code: Option<i32>, runtime: Duration) {
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    let dir = config_value(&config, "crash_log_directory")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("logs/crashes"));
    let dir = if dir.is_absolute() {
        dir
    } else {
        root.join(dir)
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let path = dir.join(format!(
        "crash-watchdog-{}-{:03}-{}.log",
        now.as_secs(),
        now.subsec_millis(),
        std::process::id()
    ));
    let _ = std::fs::write(
        path,
        format!(
            "Project Eden crash log (watchdog)\nunix_time: {}\nversion: {}\nexit_code: {}\nruntime_secs: {}\nreason: neočekávané ukončení serveru\n",
            now.as_secs(),
            env!("CARGO_PKG_VERSION"),
            exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_owned()),
            runtime.as_secs()
        ),
    );
    // Rotace na crash_log_keep nejnovějších .log souborů.
    let keep = config_value(&config, "crash_log_keep")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(20)
        .max(1);
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "log"))
            .filter_map(|e| {
                e.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map(|t| (t, e.path()))
            })
            .collect();
        files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
        for (_, path) in files.into_iter().skip(keep) {
            std::fs::remove_file(path).ok();
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe
        .parent()
        .ok_or("Nepodařilo se zjistit adresář spouštěče.")?
        .to_path_buf();
    // Když spouštěč leží v launcher/target/… (vývojový build), hledej
    // server o úroveň výš v kořeni projektu.
    let root = if dir.join("Cargo.toml").is_file() || find_server(&dir).is_some() {
        dir.clone()
    } else if let Some(parent) = dir.ancestors().nth(3) {
        if parent.join("Cargo.toml").is_file() {
            parent.to_path_buf()
        } else {
            dir.clone()
        }
    } else {
        dir.clone()
    };

    let server = match find_server(&root) {
        Some(p) => p,
        None => build_server(&root)?,
    };

    let port = server_port(&root);
    setup_firewall(&server, &root, port);
    println!("Spouštím Project Eden…");
    println!("Dashboard: http://localhost:{port}/dashboard");
    println!("Admin klíč najdeš po prvním startu v config.toml (admin_key).");
    println!("Ukončení: Ctrl+C");

    let args: Vec<String> = std::env::args().skip(1).collect();
    // CLI příkaz přes launcher běží jednou, bez watchdogu
    // a bez otevírání dashboardu.
    let cli_mode = args.first().is_some_and(|arg| {
        matches!(
            arg.as_str(),
            "status"
                | "doctor"
                | "config"
                | "backup"
                | "user"
                | "town"
                | "dlc"
                | "update"
                | "logs"
                | "crash"
                | "event"
                | "db"
                | "help"
                | "completions"
                | "--help"
                | "-h"
                | "--version"
                | "-V"
        )
    });
    let policy = RestartPolicy::from_config(&root);
    let mut attempts: u32 = 0;
    let mut first_start = true;
    loop {
        let started = Instant::now();
        let mut child = Command::new(&server)
            .args(&args)
            .current_dir(&root)
            .env("LISTEN_PORT", port.to_string())
            // Firewall už řešil launcher (nebo ho uživatel zakázal),
            // server to nemá dělat podruhé.
            .env("GSR_FIREWALL_DONE", "1")
            .env("PROJECT_EDEN_SUPERVISED", "1")
            .spawn()
            .map_err(|e| format!("Nepodařilo se spustit server {}: {e}", server.display()))?;

        if first_start && !cli_mode && std::env::var_os("GSR_NO_BROWSER").is_none() {
            std::thread::spawn(move || open_dashboard(port));
        }
        first_start = false;

        let status = match child.wait() {
            Ok(status) => status,
            Err(e) => return Err(format!("Chyba při čekání na server: {e}")),
        };
        let runtime = started.elapsed();
        if cli_mode {
            return Ok(ExitCode::from(
                status.code().unwrap_or(1).clamp(0, 255) as u8
            ));
        }
        if runtime >= policy.stable {
            attempts = 0;
        }
        match watchdog_action(&policy, status.code(), attempts) {
            WatchdogAction::Stop => {
                return Ok(ExitCode::from(
                    status.code().unwrap_or(1).clamp(0, 255) as u8
                ));
            }
            WatchdogAction::RestartNow => {
                println!("Úmyslný restart serveru, spouštím znovu…");
                attempts = 0;
            }
            WatchdogAction::RestartAfter(delay) => {
                attempts += 1;
                write_watchdog_crash_log(&root, status.code(), runtime);
                eprintln!(
                    "Server spadl (exit {}), restart {}/{} za {} s…",
                    status
                        .code()
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "signál".to_owned()),
                    attempts,
                    policy.max_attempts,
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
            WatchdogAction::GiveUp => {
                write_watchdog_crash_log(&root, status.code(), runtime);
                eprintln!(
                    "Server opakovaně padá ({} pokusů), autorestart vzdávám. Zkontroluj crash logy.",
                    policy.max_attempts
                );
                return Ok(ExitCode::from(
                    status.code().unwrap_or(1).clamp(1, 255) as u8
                ));
            }
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            // Při spuštění dvojklikem nech okno otevřené, ať je chyba vidět.
            println!("\nStiskni Enter pro zavření…");
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_value_reads_port_and_https() {
        let config = "verbose = true\nlisten_port = 4243 # vlastní\nhttps_enabled = true\nhttps_port = 8443\n";
        assert_eq!(config_value(config, "listen_port").as_deref(), Some("4243"));
        assert_eq!(
            config_value(config, "https_enabled").as_deref(),
            Some("true")
        );
        assert_eq!(config_value(config, "chybi"), None);
    }

    #[test]
    fn watchdog_backoff_cap_and_clean_exit() {
        let policy = RestartPolicy {
            enabled: true,
            max_attempts: 3,
            initial_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(5),
            stable: Duration::from_secs(60),
        };
        assert_eq!(watchdog_action(&policy, Some(0), 0), WatchdogAction::Stop);
        assert_eq!(
            watchdog_action(&policy, Some(INTENTIONAL_RESTART_EXIT), 3),
            WatchdogAction::RestartNow
        );
        assert_eq!(
            watchdog_action(&policy, Some(1), 0),
            WatchdogAction::RestartAfter(Duration::from_secs(2))
        );
        assert_eq!(
            watchdog_action(&policy, None, 1),
            WatchdogAction::RestartAfter(Duration::from_secs(4))
        );
        assert_eq!(
            watchdog_action(&policy, Some(1), 2),
            WatchdogAction::RestartAfter(Duration::from_secs(5))
        );
        assert_eq!(watchdog_action(&policy, Some(1), 3), WatchdogAction::GiveUp);
        let disabled = RestartPolicy {
            enabled: false,
            ..policy
        };
        assert_eq!(watchdog_action(&disabled, Some(1), 0), WatchdogAction::Stop);
    }
}
