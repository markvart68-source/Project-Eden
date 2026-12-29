# Vývoj a testování

Lokální vývoj, testy, Docker, autoupdater a volitelné integrace.

## Vývoj

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Protobuf typy se generují při buildu z `proto/TappedOut.proto` pomocí
prost-build a vendored protoc, takže není potřeba nic instalovat navíc.

## Docker

Nejjednodušší nasazení (třeba na VPS):

```bash
mkdir -p data dlc backups
touch config.toml
chmod -R a+rwX data dlc backups config.toml   # kontejner běží jako neprivilegovaný uživatel
docker compose up -d --build
```

- Server pak běží na portu **4242**, dashboard na
  `http://<adresa-serveru>:4242/dashboard`.
- **Admin klíč** najdeš po prvním startu v `config.toml`
  (položka `admin_key`) – soubor se mountuje z hostitele, takže
  úpravy konfigurace přežijí rebuild a stačí `docker compose restart`.
- **DLC soubory** nahraj do složky `dlc/` vedle `docker-compose.yml`.
- **Data hráčů** jsou v `data/`, **zálohy** v `backups/` – obojí
  na hostiteli, takže o ně při aktualizaci nepřijdeš.
- Stav: `docker compose ps` (healthcheck na `/health`),
  logy: `docker compose logs -f`.
- **Aktualizace:** `git pull && docker compose up -d --build`.
- Pro veřejný provoz zapni volitelné HTTPS (viz níže; v
  `docker-compose.yml` odkomentuj port 8443 a mount certifikátů),
  nebo dej před server HTTPS reverse proxy (např. Caddy), a
  nastav SMTP/TSTO v `config.toml`.

## Autoupdater

Server umí po spuštění zkontrolovat, jestli na GitHubu není novější
release, a případně se sám aktualizovat. Kontrola proběhne **jen
jednou po startu** (asi 15 s po rozjezdu), za běhu se periodicky
nekontroluje – další kontrolu lze kdykoli spustit ručně v admin
dashboardu (General → Aktualizace → *Zkontrolovat aktualizace*,
případně *Aktualizovat nyní*).

Nastavení v `config.toml`:

```toml
auto_update = "check"      # "off" | "check" | "auto"
update_channel = "stable"  # "stable" | "alpha"
```

- **`check`** (výchozí) – na novou verzi jen upozorní v logu
  a v dashboardu. Výchozí je proto, že server se nemá sám
  restartovat bez souhlasu provozovatele.
- **`auto`** – balíček pro aktuální OS se stáhne, ověří se jeho
  SHA256 proti `SHA256SUMS.txt` z release, vytvoří se záloha dat
  (`pre-update`), binárka se nahradí (na Windows přes přejmenování
  běžícího exe na `.old`, uklidí se při příštím startu; aktualizuje
  se i donut launcher) a server se graceful restartuje. Config,
  data, DLC ani zálohy se aktualizací nemění.
- **`off`** – nekontroluje se nic (ruční kontrola z dashboardu
  funguje dál).
- **Kanál `stable`** bere jen stabilní release, **`alpha`** i
  pre-release (alpha/beta/rc). Dokud vycházejí jen alpha verze,
  je pro aktualizace potřeba kanál `alpha`.
- Aktualizace se stahují vždy jen z oficiálního repozitáře
  `markvart68-source/Project-Eden`, který je pevně
  zadrátovaný v kódu a v konfiguraci nejde změnit.
- Repozitář je **veřejný**, takže aktualizace fungují bez
  jakéhokoli GitHub tokenu – uživatel nic nenastavuje.
- V **Dockeru** se binárka neaktualizuje (režim `auto` se chová
  jako `check`) – aktualizace patří do nového image:
  `git pull && docker compose up -d --build`.
- Chyba kontroly/instalace server nikdy neshodí, jen se zaloguje
  a ukáže v dashboardu. Stažené balíčky se rozbalují do
  `updates/<verze>/`.

## Discord Rich Presence

Volitelné, výchozí vypnuté. Když server běží na počítači, kde
běží i Discord klient, umí v něm nastavit Rich Presence aktivitu
(„Playing …“ u tvého profilu): vestavěný text aktivity a jako stav
počet online hráčů a verzi serveru, s časem od startu serveru.
Aktualizuje se každých 30 s a při změně počtu hráčů. Komunikace
jde přes lokální Discord IPC (unix socket `discord-ipc-0..9`,
na Windows named pipe `\\.\pipe\discord-ipc-N`), žádný token
ani bot není potřeba. V Dockeru nebo na vzdáleném serveru bez
Discord klienta nemá zapnutí smysl.

Nastavení v `config.toml`:

```toml
discord_presence_enabled = true
```

Discord aplikace i text aktivity („Hosting Project Eden TSTO
server by Avariss“) jsou vestavěné přímo v projektu
(hardcodované), takže stačí zapnout
`discord_presence_enabled = true` (lze i přes prostředí
`GSR_DISCORD_PRESENCE_ENABLED`), restartovat server a mít
spuštěný Discord klient na stejném počítači (a v Discordu
zapnuté „Display current activity“). Staré klíče
`discord_app_id` a `discord_presence_text` ve starším
`config.toml` se ignorují, ničemu nevadí.

Selhání nikdy neovlivní běh serveru: neběžící Discord se jen
zaloguje (bez opakovaného spamu)
a připojení se zkouší znovu s rostoucím odstupem, takže po
spuštění Discordu se aktivita nastaví sama.
