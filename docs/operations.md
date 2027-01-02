# Provoz: autorestart, crash logy a memory dump

## Autorestart

Watchdog po pádu server znovu spustí s rostoucí prodlevou
a stropem pokusů proti smyčce pádů:

- Windows: launcher `Project-Eden.exe`.
- Linux: `start-ubuntu.sh`.
- systemd: `Restart=on-failure` v `deploy/project-eden.service`.
- Docker: `restart: unless-stopped` v `docker-compose.yml`;
  launcher se v Dockeru nepoužívá.
- Přímé spuštění `project-eden-server` bez watchdogu
  autorestart nemá; `doctor` na vypnutý autorestart upozorní.

Chování podle exit kódu serveru:

| Exit kód | Význam | Watchdog |
| --- | --- | --- |
| `0` | Čisté ukončení (Ctrl+C, SIGTERM) | Zastaví se. |
| `75` | Úmyslný restart z dashboardu nebo po autoupdateru | Restartuje hned, nepočítá se jako pád. |
| jiný / signál | Pád | Crash log a restart s backoffem do stropu pokusů. |

Po stabilním běhu (`auto_restart_stable_secs`) se počítadlo
pádů vynuluje. Konfigurace:

```toml
auto_restart_enabled = true
auto_restart_max_attempts = 5
auto_restart_initial_delay_secs = 2
auto_restart_max_delay_secs = 60
auto_restart_stable_secs = 60
```

Stejné hodnoty jdou přepsat proměnnými `GSR_AUTO_RESTART_*`.
Změna platí po restartu watchdogu.

## Crash logy

Při pádu (panic, chyba startu/běhu) server zapíše textový
crash log s časem, verzí, PID, OS, uptimem, důvodem
a backtrace. Neočekávané ukončení, které si server zapsat
nestihne (signál, tvrdý pád), zapíše watchdog. Tajemství se
z textu redakcí odstraňují.

```toml
crash_log_directory = "logs/crashes"
crash_log_keep = 20
```

Starší logy nad `crash_log_keep` se mažou. Zobrazení:
admin dashboard → **Crash logy** (jen plný admin) nebo
`project-eden-server crash list|show`.

## Memory dump

Volitelný, výchozí vypnutý, jen lokální:

```toml
memory_dump_enabled = false
memory_dump_directory = "logs/dumps"
memory_dump_max_mb = 16
memory_dump_keep = 5
```

Při zapnutí se při pádu uloží **diagnostický snímek stavu**
v JSON: čas, verze, uptime, hráči online, počty účtů, town
cache, zálohy, stav updateru, metriky a konfigurace bez
tajemství. Nikdy se sám nikam neposílá, má limit velikosti
a rotaci počtu. Ručně jde vytvořit příkazem
`project-eden-server crash dump`.

Omezení: není to plný procesní memory dump (Windows
minidump / Linux core). Ten by vyžadoval unsafe kód nebo
externí nástroje a obsahoval by tajemství z paměti; projekt
má `#![forbid(unsafe_code)]` a záměrně ho neporušuje.
Kdo potřebuje plný dump, může na Linuxu zapnout core dumpy
systému (`ulimit -c`) a na Windows WER LocalDumps; server
jim nebrání, jen je sám nevytváří.

## Odpojení a pády herního klienta

Admin dashboard → **Pády klienta** (admin i moderátor)
ukazuje poslední požadavky herní session před odpojením:
endpoint (šablona routy, ID z cesty jsou redigovaná), stav,
čas, délku session a verzi klienta z hlaviček, pokud je
známá. Session se pozná podle otisku přístupového tokenu
(DLC požadavky bez tokenu se připojí k nejnovější session
ze stejné IP); tokeny, IP adresy, e-maily, query řetězce
ani obsah města se neukládají ani nezobrazují.

Session se bere jako odpojená po
`client_disconnect_idle_secs` sekundách ticha (výchozích
300). Záznam zvýrazní vzorce: opakované 400/404/500,
odpojení po načtení města, po DLC nebo po uložení města,
chybu jako poslední požadavek a verze klienta s častým
odpojením (souhrn podle verze). Běžné ukončení hry vypadá
stejně jako pád, takže vzorce jsou vodítko pro hledání
problému, ne důkaz pádu.

Záznamy žijí jen v paměti (restart serveru je smaže)
s limity `client_disconnect_max_requests` (výchozích 20
na session), `client_disconnect_max_records` (200)
a `client_disconnect_max_age_days` (7). Vypnutí:
`client_disconnect_tracking_enabled = false`. Smazání
záznamů z dashboardu smí jen plný admin a zapisuje se do
audit logu (`client_disconnects_clear`).

## Diagnostika: neznámé cesty, telemetrie a varování

Admin dashboard na stránce **General** ukazuje od startu
serveru:

- **Varování z konfigurace** – ověřovací kód se nekontroluje
  bez SMTP/TSTO/fallback kódu, TSTO API bez názvu týmu
  (`tsto_api_team`), dashboard přes HTTP při vypnutém
  `https_enabled` a zapnutý fallback ověřovací kód. Stejná
  varování se při startu píšou do logu.
- **Neznámé cesty** – agregace požadavků na cesty, které
  server nezná: metoda, normalizovaná cesta (ID, e-maily
  a tokeny v segmentech nahrazené `{id}`, query se nečte)
  a počet. V `/metrics` jako `unknown_routes_total`.
- **Telemetrie** – jen počty podle endpointu a hrubého
  typu (clienttelemetry, trackinglog podle severity,
  trackingmetrics counter/histogram, logEvent, pinEvents,
  devices, pushNotification requested), bez obsahu těla.
  Požadavky klienta na vzdálený push z `extraLandUpdate`
  se jen spočítají; příjemce, šablona ani zpráva se
  neukládají a server push neposílá (doručení je EA
  ENS/FCM, lokální notifikace plánuje klient sám). V `/metrics` jako
  `telemetry_requests_total`. Na `pinEvents` a
  `/games/{id}/devices` platí stejný rate limit jako na
  herní API.

Agregace je jen v paměti a počet různých klíčů je omezený,
takže skenování internetu nenafoukne paměť ani kardinalitu
metrik; po restartu začíná znovu.

## Doménové fronty požadavků a queue-stats

Požadavky se podle cesty řadí do domén s vlastní frontou,
limitem souběžnosti a deadline, aby zahlcení jedné oblasti
neblokovalo ostatní (např. vlna ukládání měst přihlášení
ani seznam přátel). Globální `game_max_concurrent_requests`
a `game_request_timeout_secs` zůstávají pojistkou nad
doménami; rate limity běží před frontou (429 má přednost).

| Doména | Co sem patří | Souběžně | Deadline |
| --- | --- | ---: | ---: |
| `land` | protoland (čtení i ukládání města), WholeLandToken, extraLandUpdate, inspectLand | 64 | 120 s |
| `friends` | přátelé, pozvánky a friend eventy na všech mountech, dashboard friends API | 32 | 60 s |
| `auth` | connect, probe, ověřovací kódy, přihlášení/registrace dashboardů a veřejného režimu | 32 | 90 s |
| `identity` | identity proxy (personas, geo, links) mimo přátelé a kódy | 32 | 60 s |
| `user` | mh/users, userstats, director/user API, avatar, účet v userdashi | 32 | 60 s |
| `game` | ostatní herní API (měna, configy, lobby, telemetrie, eventy) | 64 | 60 s |
| `slow` | těžké dashboard operace (SQL konzole, analyzátor, zálohy, kontrola DLC, APK patcher…) a upload města/avataru | 32 | 0 = bez deadline |

Součet souběžnosti herních domén je 256 jako výchozí
globální limit, takže žádná doména sama nevyčerpá všechna
místa. V každé doméně navíc čeká nejvýše
`queue_max_waiting` požadavků (výchozí 64). Plná fronta
i čekání přes deadline vrací **503 + `Retry-After`**;
zpracování, které deadline překročí, vrací **504 +
`Retry-After`** a handler se zahodí (případná práce
v `spawn_blocking` doběhne na pozadí, stejně jako
u dosavadního herního timeoutu). Deadline je celkový:
počítá se čekání ve frontě i zpracování.

Konfigurace (`config.toml`, stejné hodnoty i přes
`GSR_REQUEST_QUEUES_ENABLED` a `GSR_QUEUE_*`, platí po
restartu):

```toml
request_queues_enabled = true
queue_max_waiting = 64
queue_land_max_concurrent = 64
queue_land_deadline_secs = 120
queue_friends_max_concurrent = 32
queue_friends_deadline_secs = 60
queue_auth_max_concurrent = 32
queue_auth_deadline_secs = 90
queue_identity_max_concurrent = 32
queue_identity_deadline_secs = 60
queue_user_max_concurrent = 32
queue_user_deadline_secs = 60
queue_game_max_concurrent = 64
queue_game_deadline_secs = 60
queue_slow_max_concurrent = 32
queue_slow_deadline_secs = 0
```

0 u `queue_*_max_concurrent` znamená doménu bez limitu
souběžnosti (statistiky se dál měří), 0 u
`queue_*_deadline_secs` bez deadline, `queue_max_waiting
= 0` bez fronty (při plné souběžnosti hned 503) a
`request_queues_enabled = false` fronty vypne úplně
(zůstanou jen dosavadní globální limity a dashboard
guard). DLC stahování, health, metriky, status a běžné
dashboard stránky frontou neprocházejí. Background úlohy
(zálohy podle plánu, snímky historie města, indexace DLC)
HTTP frontu nemají; těžké dashboard operace dál navíc
omezuje per-actor dashboard guard podle kategorií.

**Pomalé ukládání města:** výchozí land deadline 120 s je
stejný jako dosavadní `game_request_timeout_secs`, takže
uložení se nově neusekne dřív než dosud – nově se ale do
deadline počítá i čekání ve frontě landu. Když je město
velké, disk/síť pomalé a fronta plná, může uložení dostat
503 (čekání přes deadline, uložení vůbec nezačalo) nebo
504 (zpracování přes deadline; atomický zápis na pozadí
může přesto doběhnout a klient uložení zopakuje). Pro
pomalé ukládání zvyš `queue_land_deadline_secs` spolu
s `game_request_timeout_secs`, nebo land deadline vypni
hodnotou 0. Deadline landu pod 30 s dashboard hlásí jako
varování z konfigurace. Fáze pomalého uložení dál měří
`town_save_slow_total` a log (auth/decode/save/cache).

**Statistiky:** admin dashboard → **General** → Fronty
požadavků podle domén, nebo `GET
/dashboard/api/queue-stats` (jen admin/moderátor, endpoint
sám frontou neprochází, aby šel přečíst i při přetížení):
aktivní, čekající, dokončené, odmítnuté (plná fronta),
timeouty a průměr/max čekání a zpracování podle domény.
Jen počty a časy, žádné cesty, ID, IP ani tokeny. V
`/metrics` totéž jako `request_queue_active`,
`request_queue_waiting`, `request_queue_rejected_total`,
`request_queue_timeouts_total`, `request_queue_wait_ms`
a `request_queue_duration_ms` s labelem `domain`.
Statistiky žijí jen v paměti, po restartu začínají znovu.
