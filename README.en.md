# Project Eden

[Čeština](README.md) | **English**

A private server for The Simpsons™: Tapped Out in Rust, without Node.js.
A custom version of
[StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
under the **GPL-3.0** license (see `LICENSE`).

Technical and developer documentation lives in [`docs/`](docs/README.md).
The GitHub Wiki is a landing page for operators, players and developers
and links into `docs/`, the versioned source of truth.

## Alpha release v0.1.0-alpha.35

The current alpha (1 Jan 2027) is compiled and packaged for Windows and
Ubuntu, with no need to install Rust:

- `Project-Eden-v0.1.0-alpha.35-windows-x64.zip` – unzip and double-click
  `Project-Eden.exe`; the dashboard opens in your browser.
- `Project-Eden-v0.1.0-alpha.35-ubuntu-x64.tar.gz` – unzip and run
  `./start-ubuntu.sh`.
- `SHA256SUMS.txt` – package checksums.
- `sbom-server.cdx.json` and `sbom-launcher.cdx.json` – SBOM files;
  packages and SBOMs carry GitHub build-provenance attestation.

Packages are in Releases:
[v0.1.0-alpha.35](https://github.com/markvart68-source/Project-Eden/releases/tag/v0.1.0-alpha.35).
Changes and known limitations are in [CHANGELOG.md](CHANGELOG.md).

New in alpha.35: mods from dev build 2a16ebf — SystemMenus discovery serves the merged title screen package only on the highest-priority missing index path, a handled missing package is logged as info, the menu linter aggregates missing graphics/keywords/fonts into summaries (one log line per mod, full list in the Mods dashboard), and the built title screen package is verified before serving. Alpha.34 before it fixed town viewer sprites in the admin and user dashboards (the town reloads itself while DLC indexing runs and sprites appear without a manual refresh). Alpha.33 before it brought mobile dashboards and a simple mode for the user dashboard, player folders `data/<email>--<mayhemId>/`, EU legal templates for public mode, an event restore checklist and tutorial softlock checks, safe town load/save speedups, the TSTO generateCode partner mode with the team name from config, and mods hardening (atomic package + index groups, loop breaker and a truthful Mods dashboard). Alpha.32 before it fixed duplicate friends: friends no longer show twice in game as neighbors and Origin Friends not in game at the same time, and the avatar binds to the neighbor. Alpha.31 before it brought seven batches of findings from
client analysis and operations. Quick wins (custom
config aliases, empty offers, telemetrylog and an
unknown-path overview with last-seen times),
cancelling a sent invitation via DELETE, background
town-history snapshots with slow-save phase timings,
a descriptor-driven event restore with a reference
time, and the fake friend no longer getting HTTP 400.
Public mode gains terms of service, avatar cooldown
and moderation, the Town Operator role, account
repair and a latest-logins overview; per-domain
request queues with queue stats keep one overloaded
domain from blocking the rest. Admin 2FA supports
trusted devices, player devices are tracked for
session conflicts, corrupt towns go to quarantine,
conflicting uploads wait in a pending queue and
backups can be protected from rotation. The town
viewer gains a sprite catalog, atlas and mod sprites.
No refresh token was implemented without evidence
from the real client; only the request shape is
captured, never values. Alpha.30 before it brought
the two-step Origin avatar protocol the game client actually uses.
The client
does not expect an image at `/avatar/user/<id>/avatars`
but an XML avatar list, and only then downloads
`avatar.jpg` from the link as a second request; the
server previously returned the PNG itself, which the
client tried to parse as XML and silently dropped.
It now returns XML with the link, multiple
semicolon-separated ids for the friend list, and the
image as a square 256x256 PNG. Alpha.29 before it
brought anonymous-town takeover when logging in with
an existing email account and conversion of uploaded
avatars to square PNG. The client sends
no device info with registration and only reveals it
in the encoded `sig` at login; after the code is
verified the server now merges the anonymous town,
including currency, donuts and avatar, into the
registered account, backs up the previous town first
and never silently overwrites two advanced towns.
Uploaded PNG/JPEG/WebP avatars are decoded on the
server, centre-cropped and served as square PNG at
the requested size, the base URL no longer doubles
`/avatar`, and `size=1` maps as an enum size.
Alpha.28 before it fixed the SystemMenus re-download loop in
the title screen mod and the APK patcher heap bug.
Index overrides kept the original `IndexFileCRC` for a
merged package with different bytes, so the client
rejected it and downloaded it over and over (live
alpha.27: 31 downloads, the client never reached the
town); they now carry the package's real CRC32, and a
loop breaker stops serving the override while a loop
is detected so the client falls back to the original
DLC and reaches the town. The patcher no longer
shrinks the native DLC URL allocation in
`libscorpio.so`, which overflowed the heap and crashed
the client with memory corruption; the URL is written
at the original literal length padded with `./`
segments, and the server accepts such paths. Alpha.27
before it fixed title screen mod merging when the
newest DLC index points at a SystemMenus package that
is missing from the DLC on disk. The mod previously
served a title-screen-only fallback package; the client
downloaded it, but the title screen never showed and
the login menu could be missing. Now the newest
revision that physically exists in the DLC is merged,
the same merged package is also served at the missing
index path, and index overrides are generated for both
revisions; when no SystemMenus package exists in the
DLC at all, the mod does not enable itself and reports
why. Alpha.26 before it fixed SystemMenus selection on
a complete DLC with many historical revisions, and
alpha.25 brought five batches from analysing the real
client: the missing endpoint and path aliases,
unknown-route and telemetry aggregation, a DLC package
validator and menu linter, mod manifest v2, robust
friends and events, PNG avatars, player token rotation
and performance switches (SQLite read pool, raw GET
protoland), off by default. The standalone patcher CLI binary is not in the packages;
build it with cargo (see `docs/apk-patcher.md`).

> The real 4.69.5 client was verified live: about 12 minutes
> of gameplay, town repeatedly loaded and saved. The title
> screen mod in the client and delivering verification codes
> via SMTP/TSTO have not been verified live yet.

## Screenshots

Admin dashboard – server overview, first-run guide and updates:

![Admin dashboard](docs/images/admin-dashboard.png)

Town viewer – isometric town view, sprites directly from DLC:

![Town viewer](docs/images/admin-town-viewer.png)

Player dashboard:

![User dashboard](docs/images/user-dashboard.png)

More current screenshots and dashboard orientation are in the
[dashboard guide](docs/dashboard-guide.md).

## Running

### Windows

1. Download and unzip the Windows package from Releases.
2. Double-click **`Project-Eden.exe`**.
3. On first start you may get one UAC prompt for the Windows Firewall
   rule. Declining does not stop the server; you may need to allow the
   port manually.
4. The dashboard opens at `http://localhost:4242/dashboard`.
5. Create the first admin account in the setup form.

Disable the automatic firewall rule with `windows_firewall = false`
in `config.toml` or `GSR_NO_FIREWALL=1`.

### Ubuntu / Linux

```sh
chmod +x setup-ubuntu.sh start-ubuntu.sh
./setup-ubuntu.sh   # once: dependencies + Rust + release build
./start-ubuntu.sh   # start the server
```

For a systemd service, use `deploy/project-eden.service`; installation
notes are in the file header.

### Docker

```bash
mkdir -p data dlc backups
touch config.toml
chmod -R a+rwX data dlc backups config.toml
docker compose up -d --build
```

The dashboard runs at `http://<server-address>:4242/dashboard`.
Player data is in `data/`, DLC in `dlc/`, backups in `backups/`.

### From source

```sh
cargo build --release
./target/release/project-eden-server
```

On first start the server creates `config.toml`, `data/users.db`, and
the data and DLC folders. See `config.example.toml` for a commented
example configuration.

## Client patching and player connection

Project Eden does not include a game client, but it ships its own
Rust APK patcher (`tools/apk-patcher/`, binary
`project-eden-apk-patcher`). The client must be patched so its
director, game API and DLC addresses point at your server, typically:

```text
Server: http://<server-address>:4242
DLC:    http://<server-address>:4242/dlc/
```

The easiest route is the **APK patcher** page in the admin dashboard
(full admin only): upload the APK, review the preview of changes,
confirm the patch and download the result. The same patcher also
works from the command line (details and signing in
[docs/apk-patcher.md](docs/apk-patcher.md)):

```sh
cd tools/apk-patcher && cargo build --release
./target/release/project-eden-apk-patcher tappedout.apk \
  --server http://<server-address>:4242
```

The output is unsigned; sign it with `apksigner` from Android SDK
build-tools before installing, or use `--sign` with your own keystore.
Four known native library builds are supported; unknown builds are
rejected. After starting the server, verify:

- `GET /health` returns server status JSON,
- the admin dashboard opens at `/dashboard`,
- the user dashboard opens at `/userdash`,
- DLC files are in `dlc/` and the dashboard DLC check reports them
  complete.

Players register with e-mail and a verification code in the game and in
the user dashboard; the same account works in both places and an
anonymous town is converted to the registered account when registering
in the game. Codes are sent by the TSTO API (`use_tsto_api`) or SMTP
(`use_smtp`), expire (`verification_code_ttl_secs`), are single-use and
are invalidated after too many wrong attempts
(`verification_code_max_attempts`); only their hash is stored. For
testing and service outages, `verification_fallback_code` can be set
(empty/off by default): when neither SMTP nor TSTO is configured, or
sending fails, that code is accepted. It is a secret shared by all
players; enable SMTP or the TSTO API for public operation. iOS may block plain HTTP
through ATS; plan on optional HTTPS or a reverse proxy there.

## Configuration

Main settings live in `config.toml`; see the commented
`config.example.toml`. Common options:

| Option | Meaning |
| --- | --- |
| `listen_port = 4242` | server and dashboard port |
| `ip = "0.0.0.0"` | listen address |
| `data_directory = "data"` | database and player data |
| `dlc_directory = "dlc"` | complete DLC for client and town viewer |
| `starting_donuts`, `welcome_donuts`, `daily_reward_donuts` | donuts for new and returning players |
| `use_smtp`, `use_tsto_api`, `verification_fallback_code` | verification-code delivery and fallback code for testing/outages |
| `https_enabled`, `https_port` | optional HTTPS next to HTTP |
| `auto_update`, `update_channel` | update checks and installation |
| `town_viewer_assets_dir`, `town_viewer_dlc_enabled` | town viewer sprites |
| `town_backup_keep`, `town_backup_max_age_days` | cap on `.bak` town copies per player |
| `town_history_enabled`, `town_history_keep`, `town_history_max_age_days`, `town_history_min_interval_secs` | town version history and restoring an earlier version |
| `client_disconnect_tracking_enabled`, `client_disconnect_max_requests`, `client_disconnect_max_records`, `client_disconnect_max_age_days`, `client_disconnect_idle_secs` | client disconnect/crash tracking in the dashboard (in memory only, no tokens or e-mails) |
| `age_requirements_ip_alias_enabled` | unverified `/rest/agerequirements/ip` alias (off by default) |
| `friend_read_auth_mode` | friend/invitation read auth: `log` (default) / `enforce` / `off` |
| `userdash_session_ttl_secs` | user dashboard cookie lifetime (default 48 h, 0 = browser session) |
| `enforce_whole_land_token_on_save` | enforce the WholeLandToken on town save (off by default) |
| `trusted_proxies` | trusted proxies for `x-forwarded-for` (IP/CIDR; empty = local/private only) |
| `game_request_timeout_secs`, `game_max_concurrent_requests` | game request timeout and concurrency limit (0 = off) |
| `request_queues_enabled`, `queue_max_waiting`, `queue_*_max_concurrent`, `queue_*_deadline_secs` | per-domain queues land/friends/auth/identity/user/game/slow: own concurrency, queue and deadline, overload 503 + `Retry-After` (0 = off; stats in dashboard General and `/dashboard/api/queue-stats`) |
| `db_read_pool_size` | SQLite read pool over WAL for read queries (default 0 = off, enable based on `db_lock_wait_ms` metrics) |
| `protoland_raw_enabled` | own town without decode/re-encode, preserves unknown fields (off by default) |
| `new_player_town_template` | new-player town template: `minimal` (default, own minimal town) / `copy` (copy of the first town) / `empty` |
| `telemetry_event_names_enabled` | aggregate telemetry event names in dashboard/metrics (off by default, counts and sizes only) |

Many options can also be edited in the admin dashboard under
**Configuration**. Some changes apply after restart. Keep `admin_key`
secret; it is only for the `x-admin-key` API header, while dashboard
login uses e-mail and password.

## Dashboard management

### Admin dashboard

Address: `/dashboard`. Main sections:

- **Overview** – status, first-run guide and updates.
- **Event** – game time, historical presets, event schedules and the restored-event overview (`[event_restore]`, see [docs/event-restore.md](docs/event-restore.md)).
- **Users and Players** – accounts, roles, bans, whitelist and logins.
- **Saved towns** – town analyzer, currency editor, inventory
  & quest editor, town version history, timer reset.
- **Town viewer** – browse player towns.
- **Database** – tables, rows and an admin-only SQL console.
- **Game data** – browser for buildings, characters, jobs, quests and
  currencies, with sprite previews of buildings, decorations and
  characters (supplied sprites, otherwise directly from the DLC;
  a missing sprite/DLC shows a placeholder).
- **DLC** – completeness check against the manifest.
- **Client crashes** – last requests before a game session
  disconnects and suspicious patterns (repeated errors, after
  town load/DLC/save, frequent disconnects per client version).
- **Backups, Configuration, Logs, Console, Security, Audit log, Bulk
  actions, Statistics**.

Screenshots and orientation: [dashboard guide](docs/dashboard-guide.md).

### User dashboard

Address: `/userdash`. Players manage their account and avatar, import
and export their town, restore earlier versions of their own town,
edit their own currencies, inventory, quests
and collections, view their own town
and accepted friends' towns, and use the leaderboard, friends and
game-data browser.

### Public mode (optional)

Off by default (`public_mode_enabled = false`; `/public` returns 404
and server behaviour is unchanged). When enabled, `/public` serves a
public dashboard with safe data only (name, online state, counts,
name/level leaderboard – no e-mails or tokens), player registration
and a town uploader for logged-in players (towns are validated, the
original is backed up). New accounts can optionally require moderator
approval (`public_require_approval`). Versioned terms of service
(`public_tos_version`) must be accepted at registration and before
uploads and playing, avatars get a change cooldown and approval
moderation in public mode, the dashboard has a towns-only
`town_operator` role, and the Users page has moderation and
account-repair buttons plus a latest-logins overview. Registration,
uploads and reads are rate limited and actions are audit-logged.
Details: [docs/public-mode.md](docs/public-mode.md) (Czech).

## Features

- Game API compatible with the original GameServer-Reborn, SQLite
  database, existing `users.db` can be reused.
- Currency editor in both dashboards: donuts, money and special
  currencies with real names from DLC data.
- Inventory & quest editor in both dashboards: buildings and
  characters in the inventory, quests and collections with DLC
  names, warnings for unknown IDs, a town backup before every
  change and an audit log. Players only edit their own town.
- Town analyzer and safe town saving: validation, atomic writes,
  backups before edits and health checks.
- Town version history in both dashboards: snapshots after game
  saves, imports and editor changes (plus old `.bak` copies)
  with time, size and source, count/age caps and restoring an
  earlier version with a backup of the current town. Players
  only restore their own town; in the admin dashboard restoring
  is full-admin and town-operator only, moderators can view the list.
- Town viewer with sprites directly from DLC, friends' towns and
  safeguards for actively played towns.
- SQL console, game-data browser with building, decoration and
  character sprite previews from the town viewer pipeline,
  historical event catalog and DLC completeness check.
- Event scheduling, welcome and daily rewards, leaderboard, avatars,
  friends and visits.
- Backups, optional WebDAV backup upload, metrics, live console, audit
  log and rate limiting.
- Autoupdater from the official GitHub repository, optional HTTPS and
  Discord Rich Presence.

## DLC

Put the complete DLC in `dlc/`. The server serves it to the client under
`/dlc/...`, and the town viewer and game-data browser extract sprites
from it (read-only, cache outside `dlc/`). Supplied character sprites
for the browser go to
`town_viewer_assets_dir/characters/<internal-name>/Neutral/Neutral.webp`;
buildings/decorations use the town viewer layout. Missing files
are downloaded only from `dlc_upstream_url` when configured. Packages
and the index carry cache headers (`ETag`, `Last-Modified`,
`Cache-Control`), only a matching `ETag` returns `304`, and an
interrupted download can resume with `Range` (`206`). A truncated
package from the cache or the upstream is never sent to the
client: completeness is verified against the manifest (size and
CRC32). When the client
asks for a versioned index (`DLCIndex-v4-69-5-….zip`) that is missing
on the server, it gets `404` like in alpha.19 and continues via the
main index; the main index is never served under another name,
because that stalled the client before loading the town.

The admin dashboard **DLC** section compares the folder against
`DLCIndex-Main.xml`. The `dlc build` command assembles a new DLC
from a complete DLC plus fixed gamescripts/textpools into a new
folder, regenerates the manifest and verifies completeness; inputs
are read-only and the output must not overwrite them. Technical
details are in
[docs/dlc-data.md](docs/dlc-data.md) and
[docs/town-viewer.md](docs/town-viewer.md).

## Mods

Selected DLC components (menu/title screen packages, icons,
gamescripts) can be overridden by mods from the `mods/` folder
without changing the original DLC. Mods are off by default
(`mods_enabled = false`); each mod is a subfolder with a
`mod.toml` manifest and files under `dlc/` mirroring DLC
relative paths. Higher `priority` wins, ties are broken by
folder name. The admin dashboard **Mods** section (full admin
only) lists mods and conflicts and toggles individual mods,
the whole feature and index reloads live without a restart.
A mod cannot override the config, data, database, towns, tokens
or executable files. Details: [docs/mods.md](docs/mods.md).

## Commands and resilience

The server has terminal commands that also work without a
running server: `project-eden-server --help`, `status`,
`doctor`, `config validate|show`, `backup create|list|verify`,
`user list|search|ban|unban`, `town export|import|analyze`, `import`,
`dlc check|index|build`, `mods preview`, `rgb check|encode|decode`, `update check`, `logs tail`,
`crash list|show|dump`, `event list|schedule|restore` and `db …`.
Install bash, zsh, fish or PowerShell completions with
`project-eden-server completions install <shell>`. The same
help is in the admin dashboard **Commands** section, and the
SQL console autocompletes keywords, tables and columns.

After a crash a watchdog restarts the server with growing
delay and an attempt cap (Windows launcher, Linux
`start-ubuntu.sh`, systemd or the Docker restart policy);
intentional dashboard/auto-updater restarts do not count as
crashes. Crash logs go to `logs/crashes/` and are visible in
the admin dashboard. The optional diagnostic memory dump is
off by default and stays local. Details:
[docs/commands.md](docs/commands.md) and
[docs/operations.md](docs/operations.md).

Moving from another server: `project-eden-server import <path>`
imports accounts, towns, friends and avatars from a copy of
another server folder (`data/users.db`) or a JSON export.
Without `--yes` it only previews conflicts and invalid items;
a backup is created before importing, existing data is not
overwritten without `--overwrite`, and tokens/passwords are
never imported. The admin dashboard Backups section offers
the same. Details: [docs/import.md](docs/import.md).

## Troubleshooting

- **Dashboard does not open:** check the server is running, port 4242 is
  free and the firewall allows it. Verify `http://localhost:4242/health`.
- **Player cannot connect:** the client must point at the correct server
  and DLC addresses. Check logs and the live console.
- **Verification code does not arrive:** enable SMTP or the TSTO API and
  verify the key in the dashboard. Without either, no code is sent.
- **Town viewer draws schematically:** complete DLC in `dlc/` or supplied
  sprites in `town_viewer_assets_dir` are missing. After adding DLC, use
  Refresh.
- **DLC check reports missing files:** compare the manifest with `dlc/`;
  add missing packages and replace damaged ones.
- **No update offered:** while only alpha releases exist, set
  `update_channel = "alpha"`.

## Known limitations

- No real end-to-end game-client test yet.
- SMTP and TSTO code delivery are not verified live.
- iOS ATS may block plain HTTP.
- The `id_token` signing key defaults to the original public value the
  client expects; changing it may break login.
- For public operation use HTTPS or an HTTPS reverse proxy and enable
  SMTP/TSTO for verification codes.

## Documentation and development

- [Technical documentation](docs/README.md)
- [Dashboard guide](docs/dashboard-guide.md)
- [Architecture](docs/architecture.md)
- [Development and testing](docs/development.md)
- [CI and releases](docs/release-process.md)
- [CHANGELOG](CHANGELOG.md)

The GitHub Wiki is a landing page. The source of truth for technical
details is the `docs/` folder in this repository.
