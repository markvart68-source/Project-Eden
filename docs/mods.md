# Mody

Mody přepisují vybrané komponenty DLC (menu/title screen balíčky,
ikony, gamescripts apod.), aniž by se původní DLC měnilo. Jsou
**výchozí vypnuté** (`mods_enabled = false`): vypnuté mody chování
serveru nijak nemění.

## Zapnutí

V `config.toml`:

```toml
mods_enabled = true
mods_directory = "mods"
```

Totéž jde nastavit proměnnými prostředí `GSR_MODS_ENABLED` a
`GSR_MODS_DIRECTORY`, nebo v admin dashboardu v sekci **Mody**
(jen plný admin, stejně jako konfigurace; moderátor dostane 403).
Přepnutí v dashboardu platí **hned bez restartu** a zapíše se do
audit logu; změna `mods_directory` platí po restartu. Složka modů
se vytvoří při startu serveru i s `README.txt`, i když jsou mody
vypnuté.

## Struktura modu

Každý mod je podsložka mods složky s manifestem `mod.toml` a
override soubory pod `dlc/`, které zrcadlí relativní cesty DLC:

```text
mods/
  README.txt
  muj-title-screen/
    mod.toml
    dlc/
      TitleScreen-1.zip
      icons/logo.png
```

`mods/muj-title-screen/dlc/TitleScreen-1.zip` se pak servíruje
místo `dlc/TitleScreen-1.zip` na `/dlc/TitleScreen-1.zip`.
Override má přednost před lokálním DLC i před
`dlc_upstream_url`; původní DLC se nikdy nemění. Odpovědi mají
stejné `ETag`/`Range` chování jako DLC.

Manifest `mod.toml`:

```toml
name = "Můj title screen"   # povinné
version = "1.0"             # informativní
description = "Nový vzhled menu"
priority = 10               # vyšší vyhrává (výchozí 0)
enabled = true              # výchozí true
```

Neplatný manifest (chybějící, rozbitý TOML, prázdné `name`,
neznámý klíč) mod zneplatní: neservíruje se a důvod je vidět
v dashboardu i v logu.

## Priorita a konflikty

Když stejnou DLC cestu přepisuje víc zapnutých modů, vyhrává
vyšší `priority`; při shodě rozhoduje abecední pořadí názvu
složky (dřívější vyhrává). Konflikty se logují a dashboard
v sekci **Mody** ukazuje vítěze, poražené, co každý mod přepisuje
a co se z něj skutečně servíruje. Jednotlivé mody jdou v
dashboardu zapnout/vypnout (hodnota se uloží do jejich
`mod.toml`, audit záznam) a index modů jde obnovit bez restartu
tlačítkem **Obnovit index modů** (nové/změněné soubory na disku).

## Co mod přepsat nemůže

Povolené jsou jen bezpečné relativní cesty a přípony herních DLC
komponent: `zip`, `xml`, `txt`, `json`, `rgb`, `bcell`, `bsv2`,
`bsv3`, `png`, `jpg`, `jpeg`, `webp`, `mnt`, `mns`, `svg`.
Zakázané jsou mimo jiné:

- cesty do `config/`, `configs/`, `data/`, `directions/`,
  `backups/`, `mods/`, `cache/`, `logs/` a soubory `config.*`,
  `users.*`, `donuts.*`, `currency.*` a názvy obsahující
  `token`/`password`/`secret`,
- spustitelné a citlivé přípony (`exe`, `dll`, `so`, `sh`,
  `bat`, `toml`, `db`, `land`, `keystore`, …), a to i uvnitř
  override zip balíčku,
- path traversal (`..`, absolutní cesty) a symlinky vedoucí ven
  z mods složky, resp. ven z vlastního modu (symlink na složku
  se nikdy nenásleduje).

Neplatný soubor modu se ignoruje a zaloguje, zbytek modu funguje
dál. Override zip balíčky se při indexaci kontrolují proti zip
bombě: nejvíc 10 000 položek, rozbaleně nejvíc 2 GiB, podezřelý
kompresní poměr a zakázané položky balíček zneplatní. Jeden
override soubor smí mít nejvíc 512 MiB.

## Vestavěný mod: Project Eden title screen

Stačí zapnout mods (`mods_enabled = true` v configu, env
nebo dashboard): vestavěný mod `project-eden-title-screen`
se sám nainstaluje do mods složky a zapne, bez ručního
příkazu i bez dalšího zapínání v dashboardu. Vypnutí
`mods_enabled` ho zase vypne (přestane se servírovat).
V dashboardu v sekci **Mody** je vidět jako vestavěný
součást zapnutých mods a jde ho samostatně vypnout;
samostatné vypnutí se pamatuje (opt-out marker
`.project-eden-title-screen-opt-out` v mods složce),
takže opětovné zapnutí mods ho znovu nezapne. Ruční
zapnutí v dashboardu opt-out smaže. Příkaz
`project-eden-server mods install-title-screen` zůstává
jako volitelná předinstalace.

Mod obsahuje vlastní title screen PROJECT EDEN TSO
SERVER: pozadí a logo jako `.rgb` (RGBA4444) ve
variantách `iphone`/`ipad`/`ipad3`/`retina` s `.txt`
rozměry, `titlescreen.mnt`/`.mns` a override balíček
SystemMenus. Tlačítka, jméno, level a progress nejsou
zapečené do pozadí, vykresluje je klient dynamicky.

Override balíček se při instalaci/obnově **sloučí
s původním balíčkem SystemMenus z DLC složky**: ostatní
menu (login, vytvoření účtu) zůstanou, nahradí se jen
title screen komponenty a položka `0` (BGrm index) se
převezme. Když původní balíček v DLC chybí, použije se
fallback jen s title screen komponentami a zaloguje se
varování. Zároveň se vygenerují override DLC indexů,
které balíček uvádějí (kořen DLC a `dlc/dlc/`), s novou
velikostí a CRC32, aby klient override přijal místo
opakovaného stahování; hlavní MasterDLCIndex se nikdy
nepřepisuje pod cizím názvem. Override odpovědi mají
`Cache-Control: no-cache`, takže po zapnutí/vypnutí
modu klient revaliduje přes ETag. Detail:
`examples/mods/project-eden-title-screen/README.md`.

## Omezení

- Mod mění jen to, co klient stahuje z `/dlc/...`. Herní logika,
  města, měna ani účty se modem měnit nedají.
- Klient si balíčky ověřuje proti DLC indexu (velikost/CRC).
  U vestavěného title screen modu server override indexů
  s novou velikostí/CRC generuje sám; u vlastních modů
  override balíček s jinou velikostí než v indexu může
  klient odmítnout nebo stahovat dokola, pak je potřeba
  přepsat i odpovídající index modem.
- Town viewer a prohlížeč herních dat dál čtou sprity z
  původního DLC, ne z modů.

## English summary

Mods override selected DLC components with files from
`mods/<mod>/dlc/` (manifest `mod.toml`: `name`, `version`,
`description`, `priority`, `enabled`) without changing the
original DLC. They are off by default (`mods_enabled = false`,
also `GSR_MODS_ENABLED` / `GSR_MODS_DIRECTORY` or the admin
dashboard **Mods** section, full admin only). Higher priority
wins, ties are broken by folder name; conflicts, per-mod
toggles and index reload work live without a restart and are
audited. Only safe relative paths and DLC component extensions
are allowed; config, data, database, towns, tokens and
executables can never be overridden, symlinks escaping the mods
folder are ignored, and override zip packages are checked
against zip bombs at index time.

The built-in Project Eden title screen mod installs and
enables itself when mods are turned on (`mods_enabled`);
turning mods off stops serving it. It can be disabled
separately in the dashboard and that choice is remembered
(opt-out marker), so re-enabling mods does not turn it
back on. Its SystemMenus override package is merged with
the original package from the DLC folder (login and
account creation menus are kept, entry `0` preserved),
with a title-screen-only fallback and a warning when the
original package is missing, and DLC index overrides with
the new package size/CRC32 are generated so the client
accepts the override.
