# Příkazy Project Eden

Příkazy se spouštějí binárkou serveru bez spuštění samotného
serveru. Registr příkazů v `src/commands.rs` je jediný zdroj
pravdy pro CLI nápovědu, shell autocomplete i stránku
**Příkazy** v admin dashboardu.

```sh
project-eden-server --help
project-eden-server help db query
project-eden-server help db query --lang en
project-eden-server status
project-eden-server doctor
```

Bez `--config <cesta>` se použije `config.toml` v aktuálním
adresáři. Funguje i tvar
`project-eden-server <config.toml> <příkaz> …`.
Exit kódy: `0` úspěch, `2` chyba použití nebo odmítnutý
destruktivní příkaz, `1` chyba provedení.

## Autocomplete

```sh
project-eden-server completions bash
project-eden-server completions install zsh
```

Podporované shelly: bash, zsh, fish a PowerShell.
`completions install` zapíše skript do uživatelského adresáře
shellu a vypíše další krok (u zsh a PowerShellu řádek do
profilu). Generátor je vlastní a bez nové závislosti; příkazy
jsou statické, takže clap/clap_complete by přidaly závislost
a přepis parseru bez odpovídajícího přínosu.

## Přehled

| Příkaz | Účel |
| --- | --- |
| `status` | Verze, běh serveru přes `/health`, hráči, porty, DLC, zálohy, autorestart. |
| `doctor` | Diagnostika konfigurace, portů, databáze, DLC, práv složek a častých chyb s návrhy oprav. |
| `config validate` | Sémantická kontrola účinné konfigurace včetně env override. |
| `config show` | Účinná konfigurace jako JSON, tajemství maskovaná. |
| `update check` | Kontrola nové verze na GitHubu bez spuštění serveru; nic neinstaluje. |
| `logs tail [--lines N]` | Posledních N řádků `latest.log`. |
| `crash list` / `crash show <název>` | Crash logy a diagnostické dumpy. |
| `crash dump` | Ruční lokální diagnostický dump bez tajemství. |
| `backup create/list/verify` | Záloha, seznam a ověření archivu bez obnovy. |
| `user list/search` | Hráči bez tokenů a tajemství. |
| `user ban/unban` | Destruktivní: `--yes`, důvod u banu, záloha předem, audit. |
| `town analyze/softlock/export/import` | Analýza města, softlock kontroly tutorialu, export a import města; import bez `--yes` jen náhled, s `--yes` záloha původního města a validovaný atomický zápis. |
| `town safety` | Přehled karantény měst, pending fronty a chráněných záloh (jen čtení). |
| `backup protect/unprotect <název>` | Označení zálohy jako chráněné proti rotaci/smazání a zrušení ochrany. |
| `dlc check/index/build` | Kontrola úplnosti DLC včetně validátoru balíčků (BGrm, vnořený ZIP, názvy, duplicity, velikosti, jazyk, verze, počáteční balíčky; jen hlášení), předindexování spritů town vieweru a sestavení nového DLC z úplného DLC + opravených gamescriptů/textpoolů do nového adresáře s přegenerovaným manifestem a ověřením úplnosti (vstupy jen čtení, výstup je nesmí přepsat). |
| `mods install-title-screen/preview` | Předinstalace vestavěného title screen modu; náhled změn modu bez zápisu. |
| `rgb check/encode/decode` | Validace a převod DLC `.rgb` grafiky (sidecar `.txt`, RGBA4444 pro menu, RGBA8888 pro sprity/foto). |
| `event list/schedule/restore` | Plány eventů (časy unix sekundy/ms nebo ISO UTC) a přehled obnoveného eventu z `[event_restore]`. |
| `db status/tables/schema/rows/query/integrity/checkpoint/analyze/vacuum/backup` | Správa databáze; zápisy zálohují předem, destruktivní vyžadují `--yes`. |

## SQL konzole

Admin dashboard → Databáze → SQL konzole našeptává klíčová
slova, tabulky a sloupce z aktuálního schématu
(`GET /dashboard/api/database/completions`, jen plný admin,
žádné hodnoty). Ovládání: šipky nahoru/dolů, Tab nebo Enter
vloží, Esc zavře. Po tečce za názvem tabulky nabízí jen
sloupce té tabulky. Bez externího CDN, v rámci CSP dashboardu.

## Bezpečnost příkazů

- Destruktivní příkazy (`user ban/unban`, `town import`, `import`,
  `db query` zápisy, `db vacuum`) vyžadují `--yes` a předem
  vytvoří zálohu; když záloha selže, příkaz neproběhne.
- Výpisy nikdy neobsahují tokeny, hesla ani klíče;
  `config show` tajemství maskuje.
- CLI běží i při běžícím serveru (SQLite WAL serializuje
  zápisy), ale pro destruktivní zásahy je jistější server
  zastavit, protože záloha balí celou složku `data/`.
