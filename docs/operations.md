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
  devices), bez obsahu těla. V `/metrics` jako
  `telemetry_requests_total`. Na `pinEvents` a
  `/games/{id}/devices` platí stejný rate limit jako na
  herní API.

Agregace je jen v paměti a počet různých klíčů je omezený,
takže skenování internetu nenafoukne paměť ani kardinalitu
metrik; po restartu začíná znovu.
