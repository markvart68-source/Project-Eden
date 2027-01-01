//! Jednotný registr příkazů Project Eden.
//!
//! Je to jediný zdroj pravdy pro CLI nápovědu (`--help`),
//! shell autocomplete (bash/zsh/fish/PowerShell) i stránku
//! Příkazy v admin dashboardu, aby se popisy nerozešly.
//! Generátory completions jsou vlastní a bez nové závislosti:
//! příkazy jsou statické, takže clap/clap_complete by přidaly
//! závislost a přepis parseru bez odpovídajícího přínosu.

use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CommandSpec {
    /// Cesta příkazu, např. `["db", "query"]`.
    pub path: &'static [&'static str],
    pub category_cs: &'static str,
    pub category_en: &'static str,
    pub usage: &'static str,
    pub description_cs: &'static str,
    pub description_en: &'static str,
    pub example: &'static str,
    /// Destruktivní příkaz vyžaduje `--yes` a zálohu.
    pub destructive: bool,
}

impl CommandSpec {
    pub fn name(&self) -> String {
        self.path.join(" ")
    }
    pub fn description(&self, english: bool) -> &'static str {
        if english {
            self.description_en
        } else {
            self.description_cs
        }
    }
    pub fn category(&self, english: bool) -> &'static str {
        if english {
            self.category_en
        } else {
            self.category_cs
        }
    }
    /// Použití s přeloženými zástupnými názvy pro anglickou
    /// nápovědu a dashboard; samotné příkazy a volby zůstávají.
    pub fn usage(&self, english: bool) -> std::borrow::Cow<'static, str> {
        if english {
            std::borrow::Cow::Owned(
                self.usage
                    .replace("<název>", "<name>")
                    .replace("<důvod>", "<reason>")
                    .replace("<dotaz>", "<query>")
                    .replace("jméno", "username")
                    .replace("<cesta>", "<path>")
                    .replace("<tabulka>", "<table>")
                    .replace("příkaz", "command"),
            )
        } else {
            std::borrow::Cow::Borrowed(self.usage)
        }
    }
    pub fn example(&self, english: bool) -> std::borrow::Cow<'static, str> {
        if english {
            std::borrow::Cow::Owned(
                self.example
                    .replace("podvádění", "cheating")
                    .replace("Vánoce", "Christmas"),
            )
        } else {
            std::borrow::Cow::Borrowed(self.example)
        }
    }
}

macro_rules! cmd {
    ($cat_cs:literal, $cat_en:literal, [$($path:literal),+], $usage:literal, $cs:literal, $en:literal, $example:literal) => {
        CommandSpec {
            path: &[$($path),+],
            category_cs: $cat_cs,
            category_en: $cat_en,
            usage: $usage,
            description_cs: $cs,
            description_en: $en,
            example: $example,
            destructive: false,
        }
    };
    (destructive $cat_cs:literal, $cat_en:literal, [$($path:literal),+], $usage:literal, $cs:literal, $en:literal, $example:literal) => {
        CommandSpec {
            path: &[$($path),+],
            category_cs: $cat_cs,
            category_en: $cat_en,
            usage: $usage,
            description_cs: $cs,
            description_en: $en,
            example: $example,
            destructive: true,
        }
    };
}

pub const COMMANDS: &[CommandSpec] = &[
    cmd!(
        "Server",
        "Server",
        ["status"],
        "status [--config <config.toml>]",
        "Verze, běh serveru, hráči, porty, DLC a zálohy.",
        "Version, server run state, players, ports, DLC and backups.",
        "project-eden-server status"
    ),
    cmd!(
        "Server",
        "Server",
        ["doctor"],
        "doctor [--config <config.toml>]",
        "Diagnostika konfigurace, portů, databáze, DLC, práv složek a častých chyb s návrhy oprav.",
        "Diagnose configuration, ports, database, DLC, folder permissions and common mistakes, with fix suggestions.",
        "project-eden-server doctor"
    ),
    cmd!(
        "Server",
        "Server",
        ["config", "validate"],
        "config validate [--config <config.toml>]",
        "Ověří účinnou konfiguraci včetně proměnných prostředí.",
        "Validate the effective configuration including environment overrides.",
        "project-eden-server config validate"
    ),
    cmd!(
        "Server",
        "Server",
        ["config", "show"],
        "config show [--config <config.toml>]",
        "Vypíše účinnou konfiguraci; tajemství jsou maskovaná.",
        "Print the effective configuration with secrets masked.",
        "project-eden-server config show"
    ),
    cmd!(
        "Server",
        "Server",
        ["update", "check"],
        "update check [--config <config.toml>]",
        "Zkontroluje novou verzi na GitHubu bez spuštění serveru; nic neinstaluje.",
        "Check GitHub for a newer version without starting the server; installs nothing.",
        "project-eden-server update check"
    ),
    cmd!(
        "Server",
        "Server",
        ["logs", "tail"],
        "logs tail [--lines N] [--config <config.toml>]",
        "Vypíše posledních N řádků latest.log (výchozí 100).",
        "Print the last N lines of latest.log (default 100).",
        "project-eden-server logs tail --lines 50"
    ),
    cmd!(
        "Odolnost",
        "Resilience",
        ["crash", "list"],
        "crash list [--config <config.toml>]",
        "Seznam crash logů a diagnostických dumpů.",
        "List crash logs and diagnostic dumps.",
        "project-eden-server crash list"
    ),
    cmd!(
        "Odolnost",
        "Resilience",
        ["crash", "show"],
        "crash show <název> [--config <config.toml>]",
        "Vypíše jeden crash log nebo diagnostický dump.",
        "Print one crash log or diagnostic dump.",
        "project-eden-server crash show crash-20261229-120000-123.log"
    ),
    cmd!(
        "Odolnost",
        "Resilience",
        ["crash", "dump"],
        "crash dump [--config <config.toml>]",
        "Vytvoří lokální diagnostický dump stavu (bez tajemství), i když je dump při pádu vypnutý.",
        "Create a local diagnostic state dump (no secrets), even if crash dumps are disabled.",
        "project-eden-server crash dump"
    ),
    cmd!(
        "Zálohy",
        "Backups",
        ["backup", "create"],
        "backup create [--reason <důvod>] [--config <config.toml>]",
        "Vytvoří zálohu dat a zrotuje staré zálohy.",
        "Create a data backup and rotate old backups.",
        "project-eden-server backup create --reason manual-cli"
    ),
    cmd!(
        "Zálohy",
        "Backups",
        ["backup", "list"],
        "backup list [--config <config.toml>]",
        "Seznam záloh, nejnovější první.",
        "List backups, newest first.",
        "project-eden-server backup list"
    ),
    cmd!(
        "Zálohy",
        "Backups",
        ["backup", "verify"],
        "backup verify [<název>] [--config <config.toml>]",
        "Ověří archiv zálohy a metadata bez obnovy; bez názvu nejnovější.",
        "Verify a backup archive and metadata without restoring; newest by default.",
        "project-eden-server backup verify"
    ),
    cmd!(
        "Zálohy",
        "Backups",
        ["backup", "protect"],
        "backup protect <název> [--config <config.toml>]",
        "Označí zálohu jako chráněnou proti rotaci a smazání.",
        "Mark a backup as protected against rotation and deletion.",
        "project-eden-server backup protect backup_2026-01-01_manual"
    ),
    cmd!(
        "Zálohy",
        "Backups",
        ["backup", "unprotect"],
        "backup unprotect <název> [--config <config.toml>]",
        "Zruší ochranu zálohy; teprve pak ji jde smazat a rotace ji může odstranit.",
        "Remove backup protection; only then can it be deleted or rotated away.",
        "project-eden-server backup unprotect backup_2026-01-01_manual"
    ),
    cmd!(
        "Města",
        "Towns",
        ["town", "safety"],
        "town safety [--config <config.toml>]",
        "Přehled karantény měst, pending fronty a chráněných záloh (jen čtení).",
        "Overview of town quarantine, the pending queue and protected backups (read-only).",
        "project-eden-server town safety"
    ),
    cmd!(
        "Hráči",
        "Players",
        ["user", "list"],
        "user list [--limit N] [--config <config.toml>]",
        "Seznam hráčů bez tokenů a dalších tajemství.",
        "List players without tokens or other secrets.",
        "project-eden-server user list --limit 20"
    ),
    cmd!(
        "Hráči",
        "Players",
        ["user", "search"],
        "user search <dotaz> [--config <config.toml>]",
        "Hledá hráče podle jména, e-mailu, MayhemId nebo UserId.",
        "Search players by name, e-mail, MayhemId or UserId.",
        "project-eden-server user search Homer"
    ),
    cmd!(destructive "Hráči", "Players", ["user", "ban"], "user ban <mayhemId|jméno> --reason <důvod> --yes [--config <config.toml>]", "Zabanuje hráče; vyžaduje důvod, --yes a předem vytvoří zálohu.", "Ban a player; requires a reason, --yes and creates a backup first.", "project-eden-server user ban 123 --reason podvádění --yes"),
    cmd!(destructive "Hráči", "Players", ["user", "unban"], "user unban <mayhemId|jméno> --yes [--config <config.toml>]", "Zruší ban hráče; vyžaduje --yes a předem vytvoří zálohu.", "Remove a player ban; requires --yes and creates a backup first.", "project-eden-server user unban 123 --yes"),
    cmd!(
        "Města",
        "Towns",
        ["town", "analyze"],
        "town analyze <cesta>|--player <mayhemId> [--config <config.toml>]",
        "Statistiky města a zdravotní kontroly, jen čtení.",
        "Town statistics and health checks, read-only.",
        "project-eden-server town analyze --player 123"
    ),
    cmd!(
        "Města",
        "Towns",
        ["town", "softlock"],
        "town softlock <cesta>|--player <mayhemId> [--config <config.toml>]",
        "Softlock kontroly tutorialu a počátečních questů města, jen čtení.",
        "Tutorial and early-quest softlock checks for a town, read-only.",
        "project-eden-server town softlock --player 123"
    ),
    cmd!(
        "Města",
        "Towns",
        ["town", "export"],
        "town export --player <mayhemId> --output <soubor.land> [--config <config.toml>]",
        "Zkopíruje město hráče do souboru; existující soubor nepřepíše bez --yes.",
        "Copy a player town to a file; will not overwrite without --yes.",
        "project-eden-server town export --player 123 --output homer.land"
    ),
    cmd!(destructive "Města", "Towns", ["town", "import"], "town import --player <mayhemId> --input <soubor.land> [--yes] [--config <config.toml>]", "Bez --yes jen náhled analýzy; s --yes zálohuje původní město a atomicky importuje validované město.", "Without --yes only an analysis preview; with --yes backs up the old town and atomically imports a validated town.", "project-eden-server town import --player 123 --input homer.land --yes"),
    cmd!(destructive "Hráči", "Players", ["import"], "import <cesta> [--yes] [--overwrite] [--json] [--config <config.toml>]", "Import účtů, měst, přátel a avatarů z kopie složky jiného serveru (data/users.db) nebo JSON exportu. Bez --yes jen náhled s konflikty a neplatnými položkami; s --yes nejdřív záloha, existující data se nepřepíšou bez --overwrite a tokeny/hesla se nikdy neimportují.", "Import accounts, towns, friends and avatars from a copy of another server folder (data/users.db) or a JSON export. Without --yes only a preview with conflicts and invalid items; with --yes a backup is made first, existing data is not overwritten without --overwrite, and tokens/passwords are never imported.", "project-eden-server import ../normal-copy --yes"),
    cmd!(
        "DLC",
        "DLC",
        ["dlc", "check"],
        "dlc check [--config <config.toml>]",
        "Porovná DLC složku proti manifestu DLCIndex-Main.xml a zvaliduje balíčky (BGrm, vnořený ZIP, názvy, duplicity, velikosti, jazyk, verze, počáteční balíčky), jen čtení a hlášení.",
        "Compare the DLC folder against the DLCIndex-Main.xml manifest and validate packages (BGrm, nested ZIP, names, duplicates, sizes, language, versions, initial packages), read-only report.",
        "project-eden-server dlc check"
    ),
    cmd!(
        "DLC",
        "DLC",
        ["dlc", "build"],
        "dlc build --base <cesta> --output <cesta> [--gamescripts <cesta>] [--textpools <cesta>] [--textpool-lang <lang>]",
        "Sestaví nové DLC z úplného DLC a opravených gamescriptů/textpoolů do nového adresáře, přegeneruje manifest DLCIndex-Main.xml/.zip a ověří úplnost; vstupy jen čte a výstup je nesmí přepsat.",
        "Build a new DLC from a complete DLC plus fixed gamescripts/textpools into a new folder, regenerate the DLCIndex-Main.xml/.zip manifest and verify completeness; inputs are read-only and the output must not overwrite them.",
        "project-eden-server dlc build --base dlc-full --gamescripts fixed-gamescripts --textpools fixed-textpools --output dlc-out"
    ),
    cmd!(
        "DLC",
        "DLC",
        ["dlc", "index"],
        "dlc index [--config <config.toml>]",
        "Předindexuje DLC balíčky pro sprity town vieweru do cache adresáře.",
        "Pre-index DLC packages for town viewer sprites into the cache folder.",
        "project-eden-server dlc index"
    ),
    cmd!(
        "Mody",
        "Mods",
        ["mods", "install-title-screen"],
        "mods install-title-screen [--mods-dir <cesta>] [--config <config.toml>]",
        "Nainstaluje ukázkový mod title screenu Project Eden (pozadí a logo jako .rgb ve variantách pro zařízení, titlescreen.mnt/.mns a override balíček SystemMenus) do mods složky. Mod je zapnutý a při zapnutí mods_enabled se nainstaluje i sám; příkaz je jen předinstalace.",
        "Install the example Project Eden title screen mod (background and logo as .rgb in device variants, titlescreen.mnt/.mns and a SystemMenus override package) into the mods folder. The mod is enabled and also installs itself when mods_enabled is turned on; this command is only a pre-install.",
        "project-eden-server mods install-title-screen"
    ),
    cmd!(
        "Mody",
        "Mods",
        ["mods", "preview"],
        "mods preview <název> [--mods-dir <cesta>] [--config <config.toml>]",
        "Náhled změn modu na výslovnou žádost: override balíčky proti DLC a override indexy, které by se vygenerovaly. Nic nezapisuje ani nezapíná.",
        "Preview a mod's changes on explicit request: override packages vs. the DLC and the index overrides that would be generated. Writes and enables nothing.",
        "project-eden-server mods preview muj-mod"
    ),
    cmd!(
        "DLC",
        "DLC",
        ["rgb", "check"],
        "rgb check <cesta> [--txt <cesta>]",
        "Zvaliduje DLC .rgb grafiku: hlavička, formát RGBA4444/8888, velikost a logická velikost ze sidecaru .txt. Jen hlášení.",
        "Validate DLC .rgb artwork: header, RGBA4444/8888 format, size and logical size from the .txt sidecar. Report only.",
        "project-eden-server rgb check pozadi.rgb"
    ),
    cmd!(
        "DLC",
        "DLC",
        ["rgb", "encode"],
        "rgb encode <cesta> <cesta> [--kind menu|sprite|photo|auto] [--format auto|4444|8888]",
        "Převede PNG na DLC .rgb + sidecar .txt; formát se volí podle typu grafiky (menu RGBA4444, sprite/foto RGBA8888).",
        "Convert a PNG to DLC .rgb plus a .txt sidecar; the format follows the artwork kind (menu RGBA4444, sprite/photo RGBA8888).",
        "project-eden-server rgb encode pozadi.png pozadi.rgb --kind menu"
    ),
    cmd!(
        "DLC",
        "DLC",
        ["rgb", "decode"],
        "rgb decode <cesta> <cesta>",
        "Převede DLC .rgb grafiku na PNG.",
        "Convert DLC .rgb artwork to PNG.",
        "project-eden-server rgb decode pozadi.rgb pozadi.png"
    ),
    cmd!(
        "Eventy",
        "Events",
        ["event", "list"],
        "event list [--config <config.toml>]",
        "Seznam naplánovaných eventů a jejich stav.",
        "List scheduled events and their state.",
        "project-eden-server event list"
    ),
    cmd!(
        "Eventy",
        "Events",
        ["event", "restore"],
        "event restore [--config <config.toml>]",
        "Přehled obnoveného eventu z [event_restore]: stav, okno, herní čas, akty, prize track, gameplay položky a očekávaný title screen.",
        "Restored event overview from [event_restore]: state, window, game time, acts, prize track, gameplay items and expected title screen.",
        "project-eden-server event restore"
    ),
    cmd!(
        "Eventy",
        "Events",
        ["event", "schedule"],
        "event schedule --lobby-time <unix|ms> --from <unix|ISO> --to <unix|ISO> [--name <název>] [--config <config.toml>]",
        "Naplánuje event v okně od–do; čas lze zadat unix sekundami/ms nebo ISO UTC.",
        "Schedule an event in a from–to window; times may be unix seconds/ms or ISO UTC.",
        "project-eden-server event schedule --lobby-time 1700000000 --from 2026-12-30T00:00:00Z --to 2027-01-06T00:00:00Z --name Vánoce"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "status"],
        "db status [--config <config.toml>]",
        "Přehled databáze: soubor, velikost, WAL a tabulky.",
        "Database overview: file, size, WAL and tables.",
        "project-eden-server db status"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "tables"],
        "db tables [--config <config.toml>]",
        "Seznam tabulek a počty řádků.",
        "List tables and row counts.",
        "project-eden-server db tables"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "schema"],
        "db schema <tabulka> [--config <config.toml>]",
        "Sloupce a CREATE příkaz tabulky.",
        "Table columns and CREATE statement.",
        "project-eden-server db schema Friends"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "rows"],
        "db rows <tabulka> [--limit N] [--offset N] [--config <config.toml>]",
        "Řádky tabulky; citlivé sloupce jsou maskované.",
        "Table rows; sensitive columns are masked.",
        "project-eden-server db rows Friends --limit 20"
    ),
    cmd!(destructive "Databáze", "Database", ["db", "query"], "db query \"<SQL>\" [--yes] [--config <config.toml>]", "Jeden SQL příkaz; zápisy zálohují předem, destruktivní vyžadují --yes.", "One SQL statement; writes back up first, destructive ones require --yes.", "project-eden-server db query \"SELECT COUNT(*) FROM Friends\""),
    cmd!(
        "Databáze",
        "Database",
        ["db", "integrity"],
        "db integrity [--config <config.toml>]",
        "PRAGMA integrity_check databáze.",
        "Run PRAGMA integrity_check on the database.",
        "project-eden-server db integrity"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "checkpoint"],
        "db checkpoint [--config <config.toml>]",
        "WAL checkpoint databáze.",
        "WAL checkpoint of the database.",
        "project-eden-server db checkpoint"
    ),
    cmd!(
        "Databáze",
        "Database",
        ["db", "analyze"],
        "db analyze [--config <config.toml>]",
        "ANALYZE, statistiky plánovače dotazů.",
        "ANALYZE, query planner statistics.",
        "project-eden-server db analyze"
    ),
    cmd!(destructive "Databáze", "Database", ["db", "vacuum"], "db vacuum --yes [--config <config.toml>]", "VACUUM databáze; vyžaduje --yes a předem zálohuje.", "VACUUM the database; requires --yes and backs up first.", "project-eden-server db vacuum --yes"),
    cmd!(
        "Databáze",
        "Database",
        ["db", "backup"],
        "db backup [--config <config.toml>]",
        "Ruční záloha dat, důvod manual-cli.",
        "Manual data backup, reason manual-cli.",
        "project-eden-server db backup"
    ),
    cmd!(
        "Nápověda",
        "Help",
        ["help"],
        "help [příkaz…] [--lang cs|en]",
        "Nápověda k serveru nebo konkrétnímu příkazu.",
        "Help for the server or a specific command.",
        "project-eden-server help db query"
    ),
    cmd!(
        "Nápověda",
        "Help",
        ["completions"],
        "completions <bash|zsh|fish|powershell>",
        "Vypíše shell autocomplete skript pro zvolený shell.",
        "Print the shell completion script for the chosen shell.",
        "project-eden-server completions bash"
    ),
    cmd!(
        "Nápověda",
        "Help",
        ["completions", "install"],
        "completions install <bash|zsh|fish|powershell>",
        "Nainstaluje autocomplete do uživatelského adresáře shellu a vypíše další krok.",
        "Install completions into the user shell folder and print the next step.",
        "project-eden-server completions install zsh"
    ),
];

pub fn find(path: &[&str]) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| spec.path == path)
}

/// Příkazy pod danou cestou (pro `help db` a completions).
pub fn children(path: &[&str]) -> Vec<&'static CommandSpec> {
    COMMANDS
        .iter()
        .filter(|spec| spec.path.len() > path.len() && spec.path[..path.len()] == *path)
        .collect()
}

fn top_level_names() -> Vec<&'static str> {
    let mut names: Vec<&str> = Vec::new();
    for spec in COMMANDS {
        if !names.contains(&spec.path[0]) {
            names.push(spec.path[0]);
        }
    }
    names
}

pub fn render_help(path: &[&str], english: bool) -> String {
    if let Some(spec) = find(path) {
        return format!(
            "{}\n\n{}:\n  project-eden-server {}\n\n{}:\n  {}\n{}\n{}: 0 = {}, 2 = {}, 1 = {}.\n",
            spec.description(english),
            if english { "Usage" } else { "Použití" },
            spec.usage(english),
            if english { "Example" } else { "Příklad" },
            spec.example(english),
            if spec.destructive {
                if english {
                    "Destructive command: requires --yes and creates a backup first.\n"
                } else {
                    "Destruktivní příkaz: vyžaduje --yes a předem vytvoří zálohu.\n"
                }
            } else {
                ""
            },
            if english { "Exit codes" } else { "Exit kódy" },
            if english { "success" } else { "úspěch" },
            if english {
                "usage error / refused"
            } else {
                "chyba použití / odmítnuto"
            },
            if english {
                "execution error"
            } else {
                "chyba provedení"
            },
        );
    }
    let mut out = String::new();
    if path.is_empty() {
        out.push_str(if english {
            "Project Eden – private TSTO server in Rust\n\nUsage:\n  project-eden-server [config.toml]\n  project-eden-server <command> [options] [--config <config.toml>]\n  project-eden-server help [command…] [--lang cs|en]\n\nCommands:\n"
        } else {
            "Project Eden – soukromý TSTO server v Rustu\n\nPoužití:\n  project-eden-server [config.toml]\n  project-eden-server <příkaz> [volby] [--config <config.toml>]\n  project-eden-server help [příkaz…] [--lang cs|en]\n\nPříkazy:\n"
        });
    } else {
        out.push_str(&format!(
            "{} {}:\n\n{}:\n  project-eden-server {} <{}>\n\n",
            if english {
                "Commands under"
            } else {
                "Příkazy pod"
            },
            path.join(" "),
            if english { "Usage" } else { "Použití" },
            path.join(" "),
            if english { "command" } else { "příkaz" },
        ));
    }
    let mut category = "";
    for spec in COMMANDS {
        if !path.is_empty() && !(spec.path.len() > path.len() && spec.path[..path.len()] == *path) {
            continue;
        }
        let cat = spec.category(english);
        if cat != category {
            category = cat;
            out.push_str(&format!("\n  {cat}:\n"));
        }
        out.push_str(&format!(
            "    {:<22} {}\n",
            spec.name(),
            spec.description(english)
        ));
    }
    out.push_str(if english {
        "\nWithout --config, config.toml in the current folder is used.\nExit codes: 0 = success, 2 = usage error / refused, 1 = execution error.\n"
    } else {
        "\nBez --config se použije config.toml v aktuálním adresáři.\nExit kódy: 0 = úspěch, 2 = chyba použití / odmítnuto, 1 = chyba provedení.\n"
    });
    out
}

fn words_at(depth: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for spec in COMMANDS {
        if spec.path.len() > depth {
            let word = spec.path[depth].to_owned();
            if !words.contains(&word) {
                words.push(word);
            }
        }
    }
    words
}

/// Shell autocomplete skript z registru příkazů.
pub fn completions(shell: &str) -> Option<String> {
    let top = top_level_names().join(" ");
    let mut second: Vec<String> = Vec::new();
    for name in top_level_names() {
        let subs = words_at(1)
            .into_iter()
            .filter(|_| {
                COMMANDS
                    .iter()
                    .any(|s| s.path.len() > 1 && s.path[0] == name)
            })
            .collect::<Vec<_>>();
        let _ = subs;
        let mut subs: Vec<&str> = Vec::new();
        for spec in COMMANDS {
            if spec.path.len() > 1 && spec.path[0] == name && !subs.contains(&spec.path[1]) {
                subs.push(spec.path[1]);
            }
        }
        if !subs.is_empty() {
            second.push(format!("{name}:{}", subs.join(" ")));
        }
    }
    match shell {
        "bash" => Some(format!(
            "# Project Eden bash completions\n_project_eden_server() {{\n  local cur prev words cword\n  _init_completion -n : 2>/dev/null || {{ cur=\"${{COMP_WORDS[COMP_CWORD]}}\"; prev=\"${{COMP_WORDS[COMP_CWORD-1]}}\"; }}\n  local top=\"{top} --help -h --version -V\"\n  local opts=\"--config --yes --help -h --lang --limit --offset --lines --reason --player --input --output --name --lobby-time --from --to\"\n  if [[ $COMP_CWORD -eq 1 ]]; then COMPREPLY=( $(compgen -W \"$top\" -- \"$cur\") ); return; fi\n  case \"${{COMP_WORDS[1]}}\" in\n{}\n  esac\n  COMPREPLY=( $(compgen -W \"$opts\" -- \"$cur\") )\n}}\ncomplete -F _project_eden_server project-eden-server\n",
            second
                .iter()
                .map(|entry| {
                    let (name, subs) = entry.split_once(':').unwrap();
                    format!("    {name}) if [[ $COMP_CWORD -eq 2 ]]; then COMPREPLY=( $(compgen -W \"{subs} --help -h\" -- \"$cur\") ); return; fi ;;")
                })
                .collect::<Vec<_>>()
                .join("\n")
        )),
        "zsh" => Some(format!(
            "#compdef project-eden-server\n# Project Eden zsh completions\n_project_eden_server() {{\n  local -a top sub\n  top=({})\n  if (( CURRENT == 2 )); then _describe 'command' top; return; fi\n  case \"${{words[2]}}\" in\n{}\n  esac\n  _arguments '--config[config file]:file:_files' '--yes[confirm destructive command]' '--help[show help]' '-h[show help]' '--lang[language]:lang:(cs en)' '--limit[limit]:number:' '--offset[offset]:number:' '--lines[lines]:number:' '--reason[reason]:text:' '--player[player mayhemId]:id:' '--input[input file]:file:_files' '--output[output file]:file:_files' '--name[name]:text:' '--lobby-time[event time]:time:' '--from[start]:time:' '--to[end]:time:' '*:file:_files'\n}}\n_project_eden_server \"$@\"\n",
            top.split(' ')
                .map(|w| format!("'{w}'"))
                .collect::<Vec<_>>()
                .join(" "),
            second
                .iter()
                .map(|entry| {
                    let (name, subs) = entry.split_once(':').unwrap();
                    format!(
                        "    {name}) if (( CURRENT == 3 )); then sub=({}); _describe 'subcommand' sub; return; fi ;;",
                        subs.split(' ')
                            .map(|w| format!("'{w}'"))
                            .collect::<Vec<_>>()
                            .join(" ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        )),
        "fish" => {
            let mut out = String::from("# Project Eden fish completions\n");
            for name in top_level_names() {
                let desc = COMMANDS
                    .iter()
                    .find(|s| s.path[0] == name)
                    .map(|s| s.description_en)
                    .unwrap_or("");
                out.push_str(&format!(
                    "complete -c project-eden-server -n '__fish_use_subcommand' -a '{name}' -d '{}'\n",
                    desc.replace('\'', "")
                ));
            }
            for spec in COMMANDS {
                if spec.path.len() > 1 {
                    out.push_str(&format!(
                        "complete -c project-eden-server -n '__fish_seen_subcommand_from {}' -a '{}' -d '{}'\n",
                        spec.path[0],
                        spec.path[1],
                        spec.description_en.replace('\'', "")
                    ));
                }
            }
            for opt in [
                "config", "yes", "help", "lang", "limit", "offset", "lines", "reason", "player",
                "input", "output", "name", "lobby-time", "from", "to",
            ] {
                out.push_str(&format!(
                    "complete -c project-eden-server -l {opt}\n"
                ));
            }
            Some(out)
        }
        "powershell" => Some(format!(
            "# Project Eden PowerShell completions\nRegister-ArgumentCompleter -CommandName project-eden-server -ScriptBlock {{\n  param($wordToComplete, $commandAst, $cursorPosition)\n  $top = @({})\n  $sub = @{{ {} }}\n  $words = @($commandAst.CommandElements | ForEach-Object {{ $_.ToString() }})\n  $candidates = if ($words.Count -le 2) {{ $top }} elseif ($sub.ContainsKey($words[1]) -and $words.Count -eq 3) {{ $sub[$words[1]] }} else {{ @('--config','--yes','--help','-h','--lang','--limit','--offset','--lines','--reason','--player','--input','--output','--name','--lobby-time','--from','--to') }}\n  $candidates | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }}\n}}\n",
            top.split(' ')
                .map(|w| format!("'{w}'"))
                .collect::<Vec<_>>()
                .join(","),
            second
                .iter()
                .map(|entry| {
                    let (name, subs) = entry.split_once(':').unwrap();
                    format!(
                        "'{name}' = @({})",
                        subs.split(' ')
                            .map(|w| format!("'{w}'"))
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                })
                .collect::<Vec<_>>()
                .join("; ")
        )),
        _ => None,
    }
}

/// SQL klíčová slova pro autocomplete v SQL konzoli.
pub const SQL_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "INSERT",
    "INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE",
    "CREATE",
    "TABLE",
    "INDEX",
    "DROP",
    "ALTER",
    "ADD",
    "COLUMN",
    "JOIN",
    "LEFT",
    "RIGHT",
    "INNER",
    "OUTER",
    "ON",
    "GROUP",
    "BY",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "COUNT",
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "DISTINCT",
    "AS",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS",
    "IN",
    "LIKE",
    "BETWEEN",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "UNION",
    "ALL",
    "EXISTS",
    "PRIMARY",
    "KEY",
    "UNIQUE",
    "DEFAULT",
    "CHECK",
    "REFERENCES",
    "FOREIGN",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "PRAGMA",
    "VACUUM",
    "ANALYZE",
    "EXPLAIN",
    "QUERY",
    "PLAN",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_help_has_no_czech_placeholders() {
        for spec in COMMANDS {
            let usage = spec.usage(true);
            let example = spec.example(true);
            assert!(
                !usage.chars().any(|c| "áčďéěíňóřšťúůýž".contains(c)),
                "{}: {usage}",
                spec.name()
            );
            assert!(
                !example.chars().any(|c| "áčďéěíňóřšťúůýž".contains(c)),
                "{}: {example}",
                spec.name()
            );
            assert!(!spec.description_en.is_empty(), "{}", spec.name());
            assert!(!spec.category_en.is_empty(), "{}", spec.name());
        }
    }

    #[test]
    fn registry_covers_new_and_existing_commands() {
        for path in [
            &["status"][..],
            &["doctor"][..],
            &["config", "show"][..],
            &["backup", "verify"][..],
            &["user", "ban"][..],
            &["town", "import"][..],
            &["import"][..],
            &["dlc", "index"][..],
            &["dlc", "build"][..],
            &["update", "check"][..],
            &["logs", "tail"][..],
            &["crash", "show"][..],
            &["event", "schedule"][..],
            &["db", "query"][..],
            &["completions", "install"][..],
        ] {
            assert!(find(path).is_some(), "chybí {path:?}");
        }
        assert!(find(&["user", "ban"]).unwrap().destructive);
    }

    #[test]
    fn help_cs_en_and_specific() {
        assert!(render_help(&[], false).contains("Příkazy:"));
        assert!(render_help(&[], true).contains("Commands:"));
        assert!(render_help(&["db"], false).contains("db query"));
        let specific = render_help(&["db", "query"], false);
        assert!(specific.contains("Příklad:"));
        assert!(specific.contains("--yes"));
    }

    #[test]
    fn completions_all_shells() {
        for shell in ["bash", "zsh", "fish", "powershell"] {
            let script = completions(shell).unwrap();
            assert!(script.contains("project-eden-server"), "{shell}");
            assert!(script.contains("doctor"), "{shell}");
            assert!(script.contains("completions"), "{shell}");
        }
        assert!(completions("tcsh").is_none());
    }
}
