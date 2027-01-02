# Architektura Project Eden

Technický přehled struktury serveru, modulů a provozních částí. Uživatelský návod je v [README](../README.md), rozcestník dokumentace v [docs/README.md](README.md).

## Stav přepisu

| Fáze | Obsah | Stav |
| --- | --- | --- |
| 1 · Jádro | vstupní bod (tokio+axum), konfigurace (config.toml), databáze uživatelů (SQLite WAL), protobuf zprávy (prost), logování (tracing), sessions | ✅ hotovo |
| 2 · Herní API | land, přátelé, pozvánky, měna, eventy, admin akce, gameplay/client config, uživatelé a statistiky, director/user platform, telemetrie a tracking | ✅ hotovo |
| 3 · Auth a proxy | connect/token, probe, identity proxy, návštěvy přátel | ✅ hotovo |
| 4 · Dashboardy | admin dashboard, user dashboard a dashboard API (askama šablony, zabezpečené admin přihlášení) | ✅ hotovo |
| 5 · Provoz | zálohy, cache souborů/DLC, e-maily, metriky, logování do latest.log | ✅ hotovo |

## Provoz (Fáze 5)

- **Zálohy (modul 24):** ZIP adresáře `data/` včetně
  `data/users.db` + JSON metadata
  `backup_<ISO>_<reason>.{zip,json}` v `backup_directory`,
  formát i názvy jako originál. Automaticky: první záloha 5 s
  po startu (`auto-initial`), pak každých `backup_interval_ms`
  (výchozí 6 h, 0 = vypnuto), rotace na `max_backups`
  nejnovějších. Ručně přes dashboard (Backups) a API
  `/dashboard/api/backups/{list,create,delete,restore}`.
  Před zálohou se dělá WAL checkpoint a `users.db-wal`/`-shm`
  se do archivu nedávají. Originál balil i `user.db`
  z pracovního adresáře; tady je databáze uvnitř `data/`
  (legacy `user.db` v archivu se při obnově zapíše jako
  `data/users.db`). Obnova validuje položky archivu (žádný
  path traversal, symlinky ani cesty mimo `data/`, limity
  proti zip bombám), předem vytvoří zálohu `pre-restore`,
  ostatní požadavky po dobu obnovy čekají (maintenance zámek),
  po výměně dat se databáze znovu otevře a sessions se zruší.
  **Zálohy mimo server (volitelné, výchozí vypnuto):** při
  `backup_remote_type = "webdav"` se po vytvoření lokální
  zálohy (ruční, automatická i pre-update; interní
  `pre-restore` ne) kopie `.zip` + `.json` asynchronně a
  best-effort nahraje na WebDAV (`backup_remote_url`,
  `backup_remote_user`, `backup_remote_password` – maskované
  tajemství, lze i přes `GSR_BACKUP_REMOTE_PASSWORD`,
  `backup_remote_directory` se případně vytvoří přes MKCOL).
  Funguje s Nextcloud/ownCloud, Synology, Hetzner Storage
  Box apod.; doporučeno HTTPS (Basic auth). Selhání uploadu
  lokální zálohu nemaže ani server neshodí – zapíše se do
  logu a audit logu (`backup_remote_upload` /
  `backup_remote_upload_failed`, lokální selhání
  `backup_failed`). SFTP se záměrně nepodporuje: vyžadovalo
  by novou těžkou závislost (SSH klient) a správu ověřování
  host klíčů, WebDAV přes stávající reqwest pokrývá běžné
  případy bezpečněji. Při nastaveném `backup_alert_email`
  a zapnutém SMTP (`use_smtp`) server při selhání zálohy
  (lokální i uploadu) pošle upozornění e-mailem; výchozí
  prázdné = neposílat.
- **Cache souborů / DLC (modul 25):** JSON konfigurace
  (GameplayConfig, ClientConfig, directions) se čtou přes
  cache s LRU (max 1000 položek) a invalidací podle mtime/
  velikosti místo `fs.watch` originálu. DLC se servírují
  z `dlc_directory` pod `local_dlc_folder` (výchozí `/dlc`)
  jako v originálu; navíc se chybějící soubor při nastavené
  `dlc_upstream_url` stáhne jen z této URL (limit 512 MiB)
  a uloží do cache. Cesty se validují proti path traversal.
- **E-maily (modul 26):** ověřovací kód (identity
  `progreg/code` i user dashboard) posílá jeden modul přes
  lettre; předmět i tělo 1:1 jako nodemailer originálu.
  SMTP údaje jdou z konfigurace, nebo z prostředí
  `GSR_SMTP_HOST/PORT/USER/PASS`, `GSR_USE_SMTP` – heslo tak
  nemusí být v `config.toml`. Živé odeslání není ověřené
  (chybí SMTP přístupové údaje), šablona a validace adres
  jsou testované.
- **Kontrola integrity při startu:** po startu na pozadí
  (listening neblokuje) ověří databázi přes
  `PRAGMA integrity_check` a parsovatelnost všech town
  souborů `data/<mayhemId>/*.land` jako protobuf
  `LandMessage`. Výsledek v konzoli: OK zeleně, poškozené
  město žlutě (s cestou), problém databáze červeně; souhrn
  počtů na konci. Nic se nemaže ani automaticky neopravuje
  a server kvůli nálezu nespadne. Vypnout jde volbou
  `integrity_check_on_start = false` (nebo
  `GSR_INTEGRITY_CHECK_ON_START=false`).
- **Cache měst v paměti:** opakované načítání města
  (GET protoland vlastní i přátel, friendData, žebříček,
  export, inspectLand) jde přes LRU cache v paměti
  (výchozí limit 64 MiB, `town_cache_mb`, 0 = vypnuto,
  nebo `GSR_TOWN_CACHE_MB`). Disk zůstává zdrojem pravdy:
  uložení města, import i reset timerů zapisují vždy
  nejdřív na disk a teprve pak aktualizují cache, ruční
  editace town souboru se pozná podle mtime/velikosti,
  po obnově zálohy se cache vyčistí a zálohy i kontrola
  integrity čtou dál přímo z disku. Metriky
  `town_cache_hits_total`/`town_cache_misses_total`/
  `town_cache_entries`/`town_cache_bytes` v `/metrics`.
  U každého cachovaného města se drží i dekódovaný
  souhrn pro friendData (friendData + úroveň z userData),
  takže seznam přátel nedekóduje celá města při každém
  požadavku; souhrn se invaliduje spolu s položkou cache,
  má expiraci 30 minut (souhrn je svázaný s bajty města
  a stat kontrolou, takže běžné uložení ani ruční editace
  nezastará) a po uložení města se vždy zahodí
  (`friend_data_cache_hits_total`/`_misses_total`).
  Pre-cache: po úspěšném přihlášení do hry se na pozadí
  zahřeje město hráče i souhrny přijatých přátel a spustí
  se indexace DLC spritů (ta i předehřátí měst a
  souhrnů běží i hned po startu serveru), aby první GET protoland/friendData ani první
  otevření town vieweru nemusely čekat na disk/dekódování/
  indexaci; přihlášení to nezdržuje, cesty měst se
  resolvují přes adresář hráče (zastaralá `LandSavePath`
  po přejmenování složky nevadí) a disk zůstává zdrojem
  pravdy. Výsledek pre-cache se loguje počty.
  Načtení i uložení města měří fáze do histogramu
  `town_phase_duration_ms` (labely jen operation/phase:
  upload, auth, read, summary, decompress, decode,
  write, cache, encode, total; bez ID, obsahu města
  a tokenů), takže pomalé uložení jde rozlišit na
  nahrávání těla klientem/sítí a serverové fáze.
  Pomalé načtení/uložení od 1 s se loguje s časy fází
  (`town_load_slow_total`/`town_save_slow_total`).
  Herní uložení dekóduje město při validaci jen jednou;
  zápis ověřeného města už znovu nedekóduje.
- **Výkonové přepínače:** bezpečné zrychlení je výchozí
  zapnuté (čtecí pool 2, raw protoland s fallbackem),
  ostatní konzervativní podle provozu a metrik.
  Čtecí pool SQLite (`db_read_pool_size`, výchozí 2,
  strop 16): čistě čtecí dotazy jdou přes dodatečná
  read-only spojení nad WAL a nečekají na zámek hlavního
  spojení během zápisu; zápisy, transakce a SQL konzole
  zůstávají na hlavním spojení a disk je zdrojem pravdy
  (pool nic necachuje). Podklad pro zapnutí je histogram
  `db_lock_wait_ms` (label main/read_pool) a čítač
  `db_read_queries_total` v `/metrics`. Raw protoland
  (`protoland_raw_enabled`, výchozí zapnuté): GET
  vlastního města pošle uložené bajty bez dekódování
  a re-enkódování, jen na úrovni protobuf drátů nahradí
  `id` a `allFriendActionsCount` – neznámá pole
  novějšího klienta se zachovají, poškozený drát spadne
  zpět na dekódovací cestu a návštěva přítele jde dál
  přes dekódování (`protoland_raw_total` hit/fallback).
  Šablona města nového hráče
  (`new_player_town_template`): výchozí `minimal` je
  vlastní minimální město serveru (úroveň 1) místo
  kopie cizího města; `copy` vrací původní chování pro
  vědomě připravené vzorové město, `empty` nechá město
  vytvořit klient. Telemetrie se agreguje pro dashboard
  jen jako souhrny: počty a velikosti těl podle endpointu
  a hrubého typu (`telemetry_body_bytes`), názvy
  událostí/metrik jen při zapnutém
  `telemetry_event_names_enabled` (přísný vzor, strop
  různých názvů, bez hodnot a ID). eaProxy, synergy ani
  refresh-token toky se záměrně neportují od oka.
- **Metriky (modul 27):** `GET /metrics` ve formátu
  Prometheus přes metrics + metrics-exporter-prometheus.
  Názvy a labely jako prom-client originálu:
  `http_requests_total`, `http_request_duration_ms`
  (method/route/status, buckety 10–2000 ms; route je šablona
  routy, ne konkrétní URL) a `connected_users`. Navíc
  `server_uptime_seconds`, `backup_last_success_timestamp_seconds`,
  `file_cache_entries`, `file_cache_hits_total`,
  `backup_remote_uploads_total`,
  `file_cache_misses_total`, `emails_sent_total`,
  `dlc_requests_total`. Default `nodejs_*`/`process_*`
  metriky prom-clientu se neportují. Endpoint je standardně
  chráněný admin autentizací (Prometheus umí hlavičku
  `x-admin-key`), protože labely prozrazují routy a provoz;
  `metrics_require_admin = false` vrací veřejný endpoint
  originálu.
