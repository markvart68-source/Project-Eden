# Project Eden

**Čeština** | [English](README.en.md)

Soukromý server pro The Simpsons™: Tapped Out v Rustu, bez Node.js.
Vlastní verze projektu
[StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
pod licencí **GPL-3.0** (viz `LICENSE`).

Technická a vývojová dokumentace je v [`docs/`](docs/README.md).
GitHub Wiki je rozcestník pro provozovatele, hráče i vývojáře a odkazuje
do `docs/`, kde je zdroj pravdy verzovaný spolu s kódem.

## Alpha release v0.1.0-alpha.35

Aktuální alpha verze (1. 1. 2027) je zkompilovaná a zabalená pro Windows
i Ubuntu, bez nutnosti instalovat Rust:

- `Project-Eden-v0.1.0-alpha.35-windows-x64.zip` – rozbal a dvojklik
  na `Project-Eden.exe`, dashboard se otevře v prohlížeči.
- `Project-Eden-v0.1.0-alpha.35-ubuntu-x64.tar.gz` – rozbal a spusť
  `./start-ubuntu.sh`.
- `SHA256SUMS.txt` – kontrolní součty balíčků.
- `sbom-server.cdx.json` a `sbom-launcher.cdx.json` – SBOM;
  balíčky i SBOM mají GitHub atestaci původu.

Balíčky jsou v sekci Releases:
[v0.1.0-alpha.35](https://github.com/markvart68-source/Project-Eden/releases/tag/v0.1.0-alpha.35).
Změny a známá omezení popisuje [CHANGELOG.md](CHANGELOG.md).

Novinky alpha.35: módy z dev buildu 2a16ebf — discovery SystemMenus servíruje sloučený title screen balíček jen na nejvyšší chybějící cestě z indexu, ošetřený chybějící balíček se loguje jako info, menu linter agreguje chybějící grafiku/klíčová slova/fonty do souhrnu (jeden řádek logu na mod, úplný seznam v dashboardu Mody) a sestavený title screen balíček se před servírováním ověří. Alpha.34 předtím opravila sprity town vieweru v admin i user dashboardu (město se během indexace DLC samo znovu načte a sprity se objeví bez ručního obnovení). Alpha.33 předtím přinesla mobilní dashboardy a zjednodušený režim user dashboardu, složky hráčů `data/<email>--<mayhemId>/`, právní šablony EU pro veřejný režim, checklist event restore a softlock testy tutorialu, bezpečné zrychlení načítání a ukládání měst, TSTO partner režim generateCode s team name z konfigurace a zrobustnění módů (atomické skupiny balíček + indexy, loop breaker a pravdivější dashboard Mody). Alpha.32 předtím opravila duplicitní přátele: přátelé se ve hře už nezobrazují dvakrát jako sousedé a zároveň Origin Friends not in game a avatar se váže na souseda. Alpha.31 předtím přinesla sedm dávek poznatků z analýzy
klienta a provozu. Rychlé výhry (custom config aliasy,
prázdné offers, telemetrylog a přehled neznámých cest
s časem posledního výskytu), zrušení odeslané pozvánky
přes DELETE, snímek historie města na pozadí a měření
fází pomalého ukládání, event restore deskriptor
s referenčním časem a fake friend bez HTTP 400.
Veřejný režim má podmínky použití (TOS), cooldown
a moderaci avatarů, roli Town Operator, opravu účtu
a přehled posledních přihlášení; provozní fronty
s queue-stats chrání server před zahlcením jedné
domény. Admin 2FA umí důvěryhodná zařízení, hráčská
zařízení se sledují kvůli session konfliktům,
poškozená města jdou do karantény, konfliktní nahrání
do pending fronty a zálohy lze chránit před rotací.
Town viewer má katalog spritů, atlas a sprity z modů.
Refresh token se bez důkazu z reálného klienta
neimplementoval, jen se zachycuje tvar požadavku bez
hodnot. Alpha.30 předtím přinesla dvoufázový
Origin protokol avatarů, který herní klient skutečně používá.
Klient na `/avatar/user/<id>/avatars` nečeká obrázek,
ale XML seznam avatarů, a teprve z něj si podle
odkazu stáhne `avatar.jpg` jako druhý požadavek;
server předtím vracel rovnou PNG, které klient
zkusil parsovat jako XML a tiše zahodil. Teď vrací
XML s odkazem, více ID oddělených středníkem pro
seznam přátel a obrázek jako čtvercové PNG 256×256.
Alpha.29 předtím přinesla převzetí anonymního města
při přihlášení existujícím e-mailovým účtem
a převod nahraných avatarů na čtvercové PNG. Klient při registraci
neposílá informace o zařízení, prozradí je až
zakódované `sig` při přihlášení; server podle něj
teď po ověření kódu sloučí anonymní město včetně
měny, donutů a avataru do registrovaného účtu,
původní město před přepisem zálohuje a dvě
pokročilá města tiše nepřepíše. Nahrané PNG/JPEG/WebP
avatary se dekódují na serveru, oříznou na čtverec
a servírují jako PNG v požadované velikosti, základní
URL už nemá dvojité `/avatar` a `size=1` se mapuje
jako výčtová velikost. Alpha.28 předtím opravila
smyčku stahování SystemMenus
title screen modu a heap chybu APK patcheru. Override
indexy nesly původní `IndexFileCRC` ke sloučenému
balíčku s jinými bajty, takže klient balíček odmítal
a stahoval dokola (živě alpha.27 31×, klient se
nedostal do města); teď nesou skutečné CRC32 balíčku
a pojistka při detekované smyčce přestane override
servírovat, aby klient dostal původní DLC a dostal se
do města. Patcher už nezkracuje alokaci nativní DLC
URL v `libscorpio.so`, která přetékala heap a shazovala
klienta na poškození paměti; URL se zapisuje na
původní délku literálu doplněnou `./` segmenty
a server takové cesty přijímá. Alpha.27 předtím
opravila sloučení title screen modu,
když nejnovější DLC index odkazuje na SystemMenus
balíček, který v DLC na disku chybí. Mod předtím
servíroval fallback jen s title screen komponentami,
klient ho stáhl, ale title screen se nezobrazil a login
menu mohlo chybět. Teď se ke sloučení použije nejnovější
revize, která v DLC fyzicky existuje, tentýž sloučený
balíček se servíruje i na chybějící cestě z indexu
a override indexy vzniknou pro obě revize; když
v DLC neexistuje žádný SystemMenus balíček, mod se
nezapne a důvod ohlásí. Alpha.26 předtím opravila výběr
SystemMenus na úplném DLC s mnoha historickými
revizemi a alpha.25 přinesla pět dávek z analýzy
reálného klienta: chybějící endpoint a aliasy cest,
agregaci neznámých cest a telemetrie, validátor DLC
a linter menu definic, manifest modů v2, robustní
přátele a eventy, avatary jako PNG, rotaci tokenu hráče
a výkonové přepínače (čtecí pool SQLite, raw GET
protoland), výchozí vypnuté. Samostatná CLI binárka
patcheru v balíčcích není, staví se přes cargo (viz
`docs/apk-patcher.md`).

> Reálný klient 4.69.5 byl ověřený živě: asi 12 minut hraní,
> město opakovaně načtené i uložené. Zobrazení title screen
> modu v klientovi a doručení ověřovacích kódů přes
> SMTP/TSTO zatím nejsou ověřené živě.

## Ukázky

Admin dashboard – přehled serveru, průvodce prvním spuštěním a aktualizace:

![Admin dashboard](docs/images/admin-dashboard.png)

Town viewer – izometrický pohled na město, sprity přímo z DLC:

![Town viewer](docs/images/admin-town-viewer.png)

User dashboard pro hráče:

![User dashboard](docs/images/user-dashboard.png)

Další aktuální obrázky a orientace v dashboardech jsou v
[průvodci dashboardy](docs/dashboard-guide.md).

## Spuštění

### Windows

1. Stáhni Windows balíček z Releases a rozbal ho.
2. Dvojklikni na **`Project-Eden.exe`**.
3. Při prvním spuštění se může objevit jeden UAC dotaz kvůli pravidlu
   Windows Firewallu. Odmítnutí server nezastaví, jen může být potřeba
   port povolit ručně.
4. Dashboard se otevře na `http://localhost:4242/dashboard`.
5. V setup formuláři vytvoř první admin účet e-mailem a heslem.

Vypnutí automatického firewall pravidla: `windows_firewall = false`
v `config.toml` nebo `GSR_NO_FIREWALL=1`.

### Ubuntu / Linux

```sh
chmod +x setup-ubuntu.sh start-ubuntu.sh
./setup-ubuntu.sh   # jednorázově: závislosti + Rust + release build
./start-ubuntu.sh   # spuštění serveru
```

Pro běh jako systemd služba je připravený `deploy/project-eden.service`;
návod k instalaci je v hlavičce souboru.

### Docker

```bash
mkdir -p data dlc backups
touch config.toml
chmod -R a+rwX data dlc backups config.toml
docker compose up -d --build
```

Dashboard pak běží na `http://<adresa-serveru>:4242/dashboard`.
Data hráčů jsou v `data/`, DLC v `dlc/` a zálohy v `backups/`.

### Ručně ze zdrojáků

```sh
cargo build --release
./target/release/project-eden-server
```

Při prvním startu se vytvoří `config.toml`, databáze `data/users.db`
a složky pro data a DLC. Ukázka konfigurace je v `config.example.toml`.

## Patchování klienta a připojení hráče

Project Eden neobsahuje herní klient, ale má vlastní APK patcher
v Rustu (`tools/apk-patcher/`, binárka `project-eden-apk-patcher`).
Klient musí být upravený tak, aby jeho director, herní API a DLC
adresy mířily na tvůj server, typicky:

```text
Server: http://<adresa-serveru>:4242
DLC:    http://<adresa-serveru>:4242/dlc/
```

Nejjednodušší je stránka **APK patcher** v admin dashboardu (jen pro
plného admina): nahraješ APK, zkontroluješ náhled změn, potvrdíš
patch a stáhneš výsledek. Stejný patcher jde použít i z příkazové
řádky (podrobnosti a podpis v [docs/apk-patcher.md](docs/apk-patcher.md)):

```sh
cd tools/apk-patcher && cargo build --release
./target/release/project-eden-apk-patcher tappedout.apk \
  --server http://<adresa-serveru>:4242
```

Výstup je nepodepsaný; před instalací ho podepiš `apksignerem`
z Android SDK build-tools, nebo použij volbu `--sign` s vlastním
keystore. Podporované jsou čtyři známé verze nativní knihovny
klienta; neznámou verzi patcher odmítne. Po spuštění serveru ověř:

- `GET /health` vrací JSON se stavem serveru,
- admin dashboard se otevře na `/dashboard`,
- user dashboard se otevře na `/userdash`,
- DLC soubory jsou ve složce `dlc/` a kontrola DLC v dashboardu je
  hlásí jako úplné.

Hráč se registruje e-mailem a ověřovacím kódem přímo ve hře i v user
dashboardu; stejný účet funguje na obou místech a anonymní město se při
registraci ve hře převede na registrovaný účet. Kód posílá TSTO API
(`use_tsto_api`) nebo SMTP (`use_smtp`), platí omezenou dobu
(`verification_code_ttl_secs`), jde použít jen jednou a po limitu
špatných pokusů (`verification_code_max_attempts`) se zneplatní; v DB je
jen jeho hash. Pro testování a výpadek služeb jde nastavit
`verification_fallback_code` (výchozí prázdný/vypnutý): když není
nastavené SMTP ani TSTO, nebo odeslání selže, přijme se tento kód.
Je to sdílené tajemství všech hráčů, pro veřejný provoz zapni SMTP
nebo TSTO API. iOS klient může blokovat prosté HTTP kvůli
ATS; pro něj počítej s volitelným HTTPS nebo reverzní proxy.

## Konfigurace

Hlavní nastavení je v `config.toml`, ukázka s komentáři v
`config.example.toml`. Časté volby:

| Volba | Význam |
| --- | --- |
| `listen_port = 4242` | port serveru a dashboardů |
| `ip = "0.0.0.0"` | adresa, na které server naslouchá |
| `data_directory = "data"` | databáze a data hráčů |
| `dlc_directory = "dlc"` | úplné DLC pro klienta a town viewer |
| `starting_donuts`, `welcome_donuts`, `daily_reward_donuts` | donuty pro nové a vracející se hráče |
| `use_smtp`, `use_tsto_api`, `verification_fallback_code` | odesílání ověřovacích kódů a fallback kód pro testování/výpadek |
| `https_enabled`, `https_port` | volitelné HTTPS vedle HTTP |
| `auto_update`, `update_channel` | kontrola a instalace aktualizací |
| `town_viewer_assets_dir`, `town_viewer_dlc_enabled` | sprity town vieweru |
| `town_backup_keep`, `town_backup_max_age_days` | strop `.bak` kopií měst na hráče |
| `town_history_enabled`, `town_history_keep`, `town_history_max_age_days`, `town_history_min_interval_secs` | historie verzí měst a obnova dřívější verze |
| `public_mode_enabled` | volitelný veřejný režim `/public` (výchozí vypnutý) |
| `client_disconnect_tracking_enabled`, `client_disconnect_max_requests`, `client_disconnect_max_records`, `client_disconnect_max_age_days`, `client_disconnect_idle_secs` | sledování odpojení/pádů klienta v dashboardu (jen v paměti, bez tokenů a e-mailů) |
| `age_requirements_ip_alias_enabled` | neověřený alias `/rest/agerequirements/ip` (výchozí vypnutý) |
| `friend_read_auth_mode` | autentizace čtení přátel/pozvánek: `log` (výchozí) / `enforce` / `off` |
| `userdash_session_ttl_secs` | platnost cookie user dashboardu (výchozí 48 h, 0 = do zavření prohlížeče) |
| `enforce_whole_land_token_on_save` | vynucení WholeLandToken při ukládání města (výchozí vypnuté) |
| `trusted_proxies` | důvěryhodné proxy pro `x-forwarded-for` (IP/CIDR; prázdné = jen lokální/privátní) |
| `game_request_timeout_secs`, `game_max_concurrent_requests` | timeout a limit souběžnosti herních požadavků (0 = vypnuto) |
| `request_queues_enabled`, `queue_max_waiting`, `queue_*_max_concurrent`, `queue_*_deadline_secs` | doménové fronty land/friends/auth/identity/user/game/slow: vlastní souběžnost, fronta a deadline, overload 503 + `Retry-After` (0 = vypnuto; statistiky v dashboardu General a `/dashboard/api/queue-stats`) |
| `db_read_pool_size` | čtecí pool SQLite přes WAL pro čtecí dotazy (výchozí 0 = vypnutý, zapni podle metrik `db_lock_wait_ms`) |
| `protoland_raw_enabled` | vlastní město bez dekódování/re-enkódování, zachová neznámá pole (výchozí vypnuté) |
| `new_player_town_template` | šablona města nového hráče: `minimal` (výchozí, vlastní minimální) / `copy` (kopie prvního města) / `empty` |
| `telemetry_event_names_enabled` | agregace názvů telemetrických událostí v dashboardu/metrikách (výchozí vypnuté, jen počty a velikosti) |

Mnoho voleb jde upravit i v admin dashboardu v sekci **Konfigurace**.
Některé změny platí až po restartu. `admin_key` drž v tajnosti; slouží
jen pro API hlavičku `x-admin-key`, do dashboardu se přihlašuje
e-mailem a heslem.

## Správa přes dashboardy

### Admin dashboard

Adresa: `/dashboard`. Hlavní sekce:

- **Přehled** – stav, průvodce prvním spuštěním a aktualizace.
- **Event** – herní čas, historické předvolby, plánování eventů a přehled obnoveného eventu (`[event_restore]`, viz [docs/event-restore.md](docs/event-restore.md)).
- **Uživatelé a Hráči** – účty, role, bany, whitelist a přihlášení.
- **Uložená města** – analyzátor města, editor měn, editor
  inventáře a questů, historie verzí města, reset timerů.
- **Town viewer** – prohlížení měst hráčů.
- **Databáze** – přehled tabulek, řádky a SQL konzole jen pro admina.
- **Herní data** – prohlížeč budov, postav, jobů, questů a měn
  s náhledy spritů budov, dekorací a postav (dodané sprity,
  jinak přímo z DLC; chybějící sprite/DLC ukáže zástupný text).
- **DLC** – kontrola úplnosti DLC proti manifestu.
- **Pády klienta** – poslední požadavky před odpojením herní
  session a podezřelé vzorce (opakované chyby, po načtení
  města/DLC/uložení, časté odpojení verze klienta).
- **Zálohy, Konfigurace, Logy, Konzole, Zabezpečení, Audit log,
  Hromadné akce, Statistiky**.

Obrázky a orientace: [průvodce dashboardy](docs/dashboard-guide.md).

### User dashboard

Adresa: `/userdash`. Hráč tam spravuje účet a avatar, importuje a
exportuje město, vrací se k dřívějším verzím vlastního města,
upravuje vlastní měny, inventář, questy a kolekce,
prohlíží vlastní město i města
přijatých přátel, vidí žebříček, přátele a prohlížeč herních dat.

### Veřejný režim (volitelný)

Ve výchozím stavu vypnutý (`public_mode_enabled = false`, `/public`
vrací 404 a chování serveru se nemění). Po zapnutí běží na `/public`
veřejný dashboard jen s bezpečnými údaji (název, online stav, počty,
žebříček jmen/úrovní – žádné e-maily ani tokeny), registrace hráčů
a town uploader pro přihlášeného hráče (město se validuje, původní
zálohuje). Volitelně jde vyžadovat schválení nového účtu moderátorem
(`public_require_approval`). Podmínky použití (TOS) s verzí
(`public_tos_version`) musí hráč přijmout při registraci a před
uploadem i hrou, avatary mají ve veřejném režimu cooldown
a moderaci schvalování, dashboard má roli `town_operator` jen
na města a stránka Users tlačítka moderace, opravy účtu
a přehled posledních přihlášení. Registrace, upload i čtení mají
rate limity a akce jdou do audit logu. Detail:
[docs/public-mode.md](docs/public-mode.md).

## Funkce

- Herní API kompatibilní s původním GameServer-Reborn, SQLite databáze
  a existující `users.db` jde použít dál.
- Editor měn v admin i user dashboardu: donuty, peníze a speciální
  měny se skutečnými názvy z DLC dat.
- Editor inventáře a questů v obou dashboardech: budovy a postavy
  v inventáři, questy a kolekce s názvy z DLC dat, varováním
  u neznámých ID, zálohou města před každou úpravou a audit logem.
  Hráč upravuje jen vlastní město.
- Analyzátor města a bezpečné ukládání: validace, atomický zápis,
  záloha před úpravou a zdravotní kontroly.
- Historie verzí města v obou dashboardech: snímky po herním
  uložení, importu a úpravách v editorech (i staré `.bak` kopie)
  s časem, velikostí a zdrojem, stropy počtu/stáří a návrat
  k dřívější verzi se zálohou současného města. Hráč obnovuje
  jen vlastní město, v admin dashboardu obnovu smí plný admin
  a přehled i moderátor.
- Town viewer se sprity přímo z DLC, městy přátel a pojistkami pro
  aktivně hraná města.
- SQL konzole, prohlížeč herních dat s náhledy spritů budov,
  dekorací a postav z town viewer pipeline, katalog historických
  eventů a kontrola úplnosti DLC.
- Plánování eventů, uvítací a denní odměny, žebříček, avatary,
  přátelé a návštěvy.
- Zálohy, volitelný WebDAV upload záloh, metriky, živá konzole,
  audit log a rate limiting.
- Autoupdater z oficiálního GitHub repozitáře, volitelné HTTPS a
  Discord Rich Presence.

## DLC

Úplné DLC nahraj do složky `dlc/`. Server ho servíruje klientovi pod
`/dlc/...` a town viewer i prohlížeč herních dat si z něj umí
vytáhnout sprity (jen čtení, cache mimo `dlc/`). Dodané sprity
postav pro prohlížeč patří do
`town_viewer_assets_dir/characters/<interní-název>/Neutral/Neutral.webp`,
budovy/dekorace používají strukturu town vieweru. Chybějící
soubory se při nastavené `dlc_upstream_url` stáhnou jen z ní do cache.
Balíčky i index nesou cache hlavičky (`ETag`, `Last-Modified`,
`Cache-Control`), `304` vrací jen shodný `ETag` a přerušené
stahování lze obnovit přes `Range` (`206`). Zkrácený balíček
v cache ani z upstreamu se klientovi nikdy nepošle: úplnost se
ověřuje proti manifestu (velikost a CRC32). Když klient žádá
index pro svou verzi (`DLCIndex-v4-69-5-….zip`), který na serveru
chybí, vrátí se `404` jako v alpha.19 a klient pokračuje přes
hlavní index; hlavní index se pod cizím názvem neservíruje,
protože to klienta zaseklo před načtením města.

Kontrola v admin dashboardu v sekci **DLC** porovná složku proti
`DLCIndex-Main.xml`. Příkaz `dlc build` sestaví nové DLC z úplného
DLC a opravených gamescriptů/textpoolů do nového adresáře,
přegeneruje manifest a ověří úplnost; vstupy jen čte a výstup je
nesmí přepsat. Technické detaily jsou v
[docs/dlc-data.md](docs/dlc-data.md) a
[docs/town-viewer.md](docs/town-viewer.md).

## Mody

Vybrané DLC komponenty (menu/title screen balíčky, ikony,
gamescripts) jdou přepsat mody ze složky `mods/`, aniž by se
původní DLC měnilo. Mody jsou výchozí vypnuté
(`mods_enabled = false`); každý mod je podsložka s manifestem
`mod.toml` a soubory pod `dlc/`, které zrcadlí relativní cesty
DLC. Vyšší `priority` vyhrává, při shodě abecední pořadí složky.
V admin dashboardu v sekci **Mody** (jen plný admin) je seznam
modů, konflikty, přepínání jednotlivých modů i celku a obnova
indexu bez restartu, včetně varování linteru menu, náhledu
změn a důvodu blokování (závislosti/revize/nejednoznačný
SystemMenus z DLC indexu). Mod nesmí přepsat config, data, databázi,
města, tokeny ani spustitelné soubory. Detail:
[docs/mods.md](docs/mods.md).

## Příkazy a odolnost

Server má příkazy pro terminál i bez běžícího serveru:
`project-eden-server --help`, `status`, `doctor`,
`config validate|show`, `backup create|list|verify`,
`user list|search|ban|unban`, `town export|import|analyze`, `import`,
`dlc check|index|build`, `mods preview`, `rgb check|encode|decode`, `update check`, `logs tail`,
`crash list|show|dump`, `event list|schedule|restore` a `db …`.
Autocomplete pro bash, zsh, fish a PowerShell nainstaluje
`project-eden-server completions install <shell>`. Stejná
nápověda je v admin dashboardu v sekci **Příkazy** a SQL
konzole našeptává klíčová slova, tabulky a sloupce.

Po pádu server znovu spustí watchdog (Windows launcher,
Linux `start-ubuntu.sh`, systemd nebo Docker restart policy)
s rostoucí prodlevou a stropem pokusů; úmyslný restart
z dashboardu ani autoupdater se jako pád nepočítá. Crash
logy se ukládají do `logs/crashes/` a jsou vidět v admin
dashboardu. Volitelný diagnostický memory dump je výchozí
vypnutý a zůstává jen lokálně. Detail:
[docs/commands.md](docs/commands.md) a
[docs/operations.md](docs/operations.md).

Přesun z jiného serveru: `project-eden-server import <cesta>`
naimportuje účty, města, přátele a avatary z kopie složky
jiného serveru (`data/users.db`) nebo JSON exportu. Bez
`--yes` jen náhled s konflikty a neplatnými položkami; před
importem se vytvoří záloha, existující data se nepřepíšou bez
`--overwrite` a tokeny/hesla se nikdy neimportují. Totéž umí
admin dashboard v sekci Zálohy. Detail:
[docs/import.md](docs/import.md).

## Řešení častých problémů

- **Dashboard se neotevře:** zkontroluj, že server běží, port 4242 je
  volný a firewall ho pouští. Ověř `http://localhost:4242/health`.
- **Hráč se nepřipojí:** klient musí mířit na správnou adresu serveru
  i DLC. Zkontroluj logy a živou konzoli v dashboardu.
- **Ověřovací kód nepřijde:** zapni SMTP nebo TSTO API a ověř klíč
  tlačítkem v dashboardu. Bez obojího se kód neposílá.
- **Town viewer kreslí schematicky:** chybí úplné DLC v `dlc/` nebo
  dodané sprity v `town_viewer_assets_dir`. Po nahrání DLC použij
  tlačítko Obnovit.
- **DLC kontrola hlásí chybějící soubory:** porovnej manifest a složku
  `dlc/`; chybějící balíčky doplň, poškozené nahraď.
- **Aktualizace se nenabízí:** dokud vycházejí alpha verze, nastav
  `update_channel = "alpha"`.

## Známá omezení

- Reálný end-to-end test s herním klientem zatím neproběhl.
- SMTP ani TSTO odeslání kódů není ověřené živě.
- iOS ATS může blokovat prosté HTTP.
- Podpisový klíč `id_token` má výchozí veřejnou hodnotu z originálu,
  kterou klient očekává; změna může rozbít login.
- Pro veřejný provoz použij HTTPS nebo HTTPS reverzní proxy a zapni
  SMTP/TSTO pro ověřovací kódy.

## Dokumentace a vývoj

- [Technická dokumentace](docs/README.md)
- [Průvodce dashboardy](docs/dashboard-guide.md)
- [Architektura](docs/architecture.md)
- [Vývoj a testování](docs/development.md)
- [CI a vydávání](docs/release-process.md)
- [CHANGELOG](CHANGELOG.md)

GitHub Wiki slouží jako vstupní rozcestník. Zdroj pravdy pro technické
detaily je složka `docs/` v tomto repozitáři.
