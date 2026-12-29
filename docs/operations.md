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
