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
`bsv3`, `png`, `jpg`, `jpeg`, `webp`, `mnt`, `mns`, `svg`, `mno`, `btp`, `bga` a `wav`
(nejvýš 64 MiB a musí začínat RIFF/WAVE hlavičkou).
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
menu (login, vytvoření účtu) i původní
`titlescreen.mnt`/`.mns` zůstanou: klient v nich hledá
skutečné komponenty (OriginLogin, TapToContinue,
UserNameText, větve IsAnonymously/DLC_Downloader), které
vymyšlený samostatný layout neměl, takže dál kreslil
původní pozadí. Eden pozadí a logo se do původní
definice jen vloží jako první vrstvy a mapování grafiky
do stylů. Položka `0` (BGrm index) se parsuje
(včetně CRC patičky) a regeneruje pro skutečný obsah
vnořeného zipu: starý index nové Eden grafiky neuváděl,
klient je proto v balíčku nenašel. Merge jinak
minimalizuje změny: pořadí i komprese položek se
zachovají, nahrazené komponenty zůstanou na původní
pozici. Neplatná položka `0` znamená fallback bez
ostatních menu. Ke sloučení se použije balíček, který v DLC
fyzicky existuje: když nejnovější index odkazuje na
chybějící balíček, sloučí se nejnovější existující
revize a tentýž sloučený balíček se servíruje i na
chybějící cestě z indexu, kterou klient stahuje, včetně
override indexů pro obě revize. Když v DLC neexistuje
žádný SystemMenus balíček, mod se nezapne a důvod je
v logu i dashboardu; fallback jen s title screen
komponentami zůstává pro DLC bez indexu i balíčku. Zároveň se vygenerují override DLC indexů,
které balíček uvádějí (kořen DLC a `dlc/dlc/`), s novou
velikostí v kilobajtech (index velikosti v bajtech
neuvádí), CRC32 položky `0` v `IndexFileCRC` podle
původní konvence indexu a zvýšenou `Version` záznamu,
aby si klient s cache balíček stáhl znovu a přijal ho.
CRC32 celého sloučeného souboru klient při čisté
instalaci odmítl jako `DLC mismatch` vůči indexu
r497432 (bugreport 2027-01-02, opakované nativní pády);
regenerovaný BGrm index má vlastní CRC a override index
uvádí právě je, podpis zůstává původní. Když žádný DLC index SystemMenus
neuvádí, ke sloučení se použije nejvyšší revize na
disku, override indexy nevzniknou (není co přepsat,
původní indexy chodí beze změny) a sloučený balíček se
servíruje na své cestě; obojí se jasně zaloguje.
Samostatné vypnutí modu (opt-out) i potlačení aktivním
event restore se také logují s důvodem, aby
neservírování nevypadalo jako tichá chyba instalace. Pojistka:
když server detekuje smyčku opakovaného stahování
override balíčku, přestane dočasně servírovat override
balíček i override indexů a klient dostane původní
DLC jako bez modu, aby se dostal do města. Hlavní MasterDLCIndex se nikdy
nepřepisuje pod cizím názvem. Override odpovědi mají
`Cache-Control: no-cache`, takže po zapnutí/vypnutí
modu klient revaliduje přes ETag. Detail:
`examples/mods/project-eden-title-screen/README.md`.

## Manifest v2, linter a .rgb validace

Manifest verze 2 (`manifest_version = 2`) přidává:

```toml
manifest_version = 2
targets = ["**/SystemMenus-*.zip"]  # jen tyto balíčky smí mod přepsat
dlc_revision_min = 400000           # rozsah revizí DLC (-rNNNNN z indexu)
dlc_revision_max = 600000
dependencies = ["jiny-mod"]         # složka/název; musí být zapnutý a platný
generate_index_overrides = true     # generovat override indexů + náhled
```

Soubor mimo `targets` se neservíruje a ohlásí se jako
varování. Chybějící/vypnutá/blokovaná závislost nebo
revize DLC mimo rozsah mod blokuje (důvod v dashboardu,
neservíruje se); když index provozovatele revizi
neuvádí, rozsah se jen varovně neověří.
`generate_index_overrides = true` je výslovná volba
provozovatele: pro každý override balíček se vygenerují
override DLC indexů, které balíček uvádějí (nová
velikost v KB, CRC32 položky `0` a `Version` +1, podpis původní,
do `mods/.generated/`), a dashboard ukáže
náhled změn proti původnímu DLC. Bez volby se nic
negeneruje; náhled bez generování dá příkaz
`project-eden-server mods preview <složka-modu>`.

Menu definice (`.mnt`/`.mns`/`.mno`, volné i uvnitř
balíčků) procházejí **varovným linterem**: vyváženost
`StartGroup`/`EndGroup`, známá klíčová slova, odkazy na
grafiku dostupnou v modu a fonty (`eFont_*`). Varování
je vidět v dashboardu a logu, mod kvůli němu dál funguje
(grafika může být v původním DLC). Chybějící grafika,
neznámá klíčová slova a fonty se agregují do souhrnu
na definici a log hlásí jeden souhrnný řádek na mod,
aby původní menu nezaplavila log stovkami varování.
Sestavený title screen balíček se před servírováním
ověří (struktura `0`/`1`, title komponenty, grafika se
sidecary, u sloučeného balíčku zachované login menu)
a výsledek se zaloguje; vizuální zobrazení v klientovi
tím potvrzené není.

`.rgb` grafika se validuje včetně **obou sidecarů**
(volný `.txt` vedle `.rgb` i `.txt` uvnitř balíčku):
logická velikost ze sidecaru vs. hlavičková velikost,
měřítko 2× (retina) se ohlásí zvlášť. Nástroj:

```sh
project-eden-server rgb check pozadi.rgb
project-eden-server rgb encode pozadi.png pozadi.rgb --kind menu
project-eden-server rgb decode pozadi.rgb pozadi.png
```

Formát se volí podle typu grafiky: menu/title screen
RGBA4444, sprite/ikona a foto RGBA8888, `--kind auto`
rozhodne podle počtu barev a úrovní alfy; `--format
4444|8888` volbu přepíše. Encode zapíše i sidecar `.txt`.

Cesta SystemMenus balíčku vestavěného title screen modu
se hledá **dynamicky z DLC indexů provozovatele**
(složka i revize), ne natvrdo. Úplné DLC obsahuje mnoho
historických revizí SystemMenus, takže rozhodne
**nejnovější index** (verze klienta v názvu indexu)
a v něm **nejvyšší revize** balíčku, ale jen mezi
balíčky, které v DLC fyzicky existují; záznam v indexu
bez souboru na disku nesmí vyhrát. Bez existujícího
balíčku z indexu rozhodne nejvyšší revize na disku.
Mod se **nezapne** při skutečné nejednoznačnosti
(shoda verze indexu i revize na víc existujících
cestách) nebo když v DLC neexistuje žádný balíček ke
sloučení, důvod je pak v logu i dashboardu (blokovaný
mod). Stará cesta je jen fallback pro DLC bez indexu
i balíčku; zastaralé override balíčky/indexy se při
obnově uklidí.

## Omezení

- Mod mění jen to, co klient stahuje z `/dlc/...`. Herní logika,
  města, měna ani účty se modem měnit nedají.
- Klient si balíčky ověřuje proti DLC indexu (velikost/CRC).
  U vestavěného title screen modu server override indexů
  s novou velikostí v KB, CRC32 položky `0` a zvýšenou
  `Version` (podpis původní) generuje sám; u vlastních modů
  override balíček s jinou velikostí než v indexu může
  klient odmítnout nebo stahovat dokola, pak je potřeba
  přepsat i odpovídající index modem.
- Town viewer, sprite katalog/atlas a prohlížeč herních
  dat čtou sprity ze zapnutých modů se stejnou prioritou
  jako DLC override (vítězný balíček/soubor nahradí DLC
  položky, zdroj se ukazuje jako „mod“); vypnuté mody
  chování vieweru nemění. Detail: docs/town-viewer.md.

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
account creation menus and the original
`titlescreen.mnt`/`.mns` are kept: the client looks up
the real components (OriginLogin, TapToContinue,
UserNameText, IsAnonymously/DLC_Downloader branches) in
them, which an invented standalone layout did not have,
so it kept drawing the original background. The Eden
background and logo are only injected as the first
layers, with their graphic mappings added to the styles.
Entry `0` (the BGrm index) is parsed, including its CRC
footer, and regenerated for the actual nested-zip
contents: the old index did not list the new Eden
artwork, so the client could not find it in the package).
The merge uses a package that physically exists in the
DLC: when the newest index points at a missing package,
the newest existing revision is merged and the same
merged package is also served at the missing index path
the client downloads, with index overrides for both
revisions; when no SystemMenus package exists in the
DLC at all, the mod does not enable itself and reports
why. DLC index overrides with the new package size in
KB, the CRC32 of outer-zip entry `0` in `IndexFileCRC`
(the original index convention) and `Version` +1
(signature kept original) are generated so the client
accepts the override. The CRC32 of the whole merged
file made the client reject the package as
`DLC mismatch` on a clean install (bugreport
2027-01-02); the regenerated BGrm index has its own CRC
and the index override carries exactly that, with the
original signature kept. When no
DLC index lists SystemMenus at all, the highest revision
on disk is merged, no index overrides are generated
(original indexes are served unchanged) and the merged
package is served at its own path; both facts are logged
explicitly, as are a separate opt-out disable and
suppression by an active event restore. A loop
breaker temporarily stops serving the override package
and index overrides when a re-download loop is
detected, so the client falls back to the original DLC
and reaches the town. The
SystemMenus path is found dynamically from the
operator's DLC indexes: a complete DLC holds many
historical SystemMenus revisions, so the newest index
(client version in the index name) and, within it, the
highest package revision win, but only among packages
that exist in the DLC; an index entry without a file on
disk must not win. Without an existing indexed package
the highest revision on disk wins. Only a true tie
(same index version and revision on several existing
paths), or no package to merge with, keeps the mod from
enabling itself, with the reason reported. Manifest v2
adds target packages, a DLC revision range, dependencies
and opt-in index-override generation with a change
preview (`mods preview` previews without generating).
Menu definitions get a warning-only linter with
aggregated missing-graphics/keyword/font summaries (one
log line per mod), the built title screen package is
verified before serving (0/1 structure, title
components, artwork with sidecars, preserved login
menu when merged), and `.rgb`
artwork is validated with both sidecars, and
`rgb check|encode|decode` converts artwork choosing
RGBA4444 for menus and RGBA8888 for sprites/photos.
The whitelist also allows `.mno`, `.btp`, `.bga` and
`.wav` (max 64 MiB, RIFF/WAVE header).

## Endpoint moding (mimo DLC)

Klient nebo loader se může serveru přímo zeptat na módy
mimo DLC mechanismus:

- `GET /mods/api/v1/manifest` – JSON manifest zapnutých
  modů: složka, název, verze, priorita a soubory s cestou,
  kategorií (`title_screen`, `menu`, `gamescripts`,
  `graphics`, `audio`, `config`, `data`, `other`),
  velikostí, SHA-256 a URL ke stažení.
- `GET /mods/api/v1/files/<složka>/<cesta>` – stažení
  souboru modu (`ETag` = SHA-256, `If-None-Match` vrací
  304).
- `GET /mods/api/v1/title-screen` – zkratka jen pro
  soubory kategorie `title_screen`.

Soubory pro endpoint moding patří do
`mods/<mod>/endpoint/**` (např.
`endpoint/title-screen/config.json`,
`endpoint/gamescripts/custom.xml`,
`endpoint/menu/hud.mnt`), manifest vedle nich uvádí i
aktivní DLC override soubory modu (`kind: "dlc"`).
Povolené jsou jen bezpečné přípony (json, xml, txt, toml,
mnt, mns, mno, rgb, png, jpg, webp, bcell, bsv2, bsv3,
proto, wav, ogg, mp3, zip), nejvýš 64 MiB na soubor;
cesty mimo složku modu a `mod.toml` se neservírují. Při
vypnutých modech manifest vrací `enabled: false` a prázdný
seznam a soubory 404.

Poznámka: původní klient endpoint sám nevolá; endpoint
použije upravený klient/loader, který si manifest stáhne
před startem a soubory podle kategorií načte. Title
screen tak jde měnit ze serveru bez DLC balíčku.
