# Changelog

## Unreleased

Dev build 2027-01-02 (4c6e85c) z větve dev:
hledání přátel podle username ve hře i dashboardu;
předchozí dev build 0086778 přidal friendData hned
po aktivitě (pozvánka, přijetí, návštěva, akce
přítele); předchozí dev build
2cc4689 opravil Town viewer pozice a vzhled objektů
podle klienta;
předchozí dev build d8e8144 přidal kompatibilitu `.pb`
(import i export města, indikace stavu uploadu) a
notifikace, f6eb258 opravil pre-cache DLC, přátel a
města včetně předehřívání při startu serveru a DLC
indexů.

### Fixed

- Town viewer positions and appearance now follow the
  client: isometric projection 68:37 instead of a mirrored
  2:1 view, sprites anchored at the footprint's south-west
  corner with the authored 63×33 frame grid instead of the
  footprint centre at a fixed 0.25 scale, `flipState`
  (0=SE, 1=SW, 2=NW, 3=NE) no longer collapsed into
  `flipped` (1/3 rotate the footprint, directional fence
  sprites are selected per direction, missing flipped art
  is mirrored around the anchor), client draw order with
  flat bases under the terrain, land blocks at 16 grid
  units from `landBlockPosition`, and terrain decoded as
  4×4 cells per purchased land block (ocean blocks
  skipped) instead of guessing grid dimensions from the
  town aspect ratio. The synthetic DLC catalog now
  normalizes sprite frames by package tier (-25-/iphone,
  -50-/retina, -100-/ipad3) instead of always multiplying
  by four, and estimates the frame origin from the
  footprint ratio instead of bottom-centre. Buildings
  still under construction no longer show the finished
  sprite.
- Pre-cache now actually pre-caches: the DLC sprite index
  starts in the background at server startup (together
  with town/friend-summary and DLC index
  (manifest + versioned indexes) warm-up) and after
  game login instead of only when the town viewer is first
  opened, login also pre-computes friendData summaries for
  accepted friends (not just the player's own town), town
  and friend paths resolve through the player-folder
  resolver so a stale `LandSavePath` after the
  `<email>--<mayhemId>` folder rename no longer silently
  misses, and friend summaries live 30 minutes (still
  invalidated with the town bytes) so they survive a long
  client DLC download after login.

### Added

- Friend search by username in the game and the user
  dashboard: the identity personas search now finds
  exact and partial usernames (and exact e-mail)
  case-insensitively instead of only an exact,
  case-sensitive match, with exact matches first and
  LIKE characters escaped. Invitations can be sent by
  exact username as well as by MayhemId/UserId/
  personaId. The user dashboard returns a list of
  username matches (each with its relationship status)
  instead of only the first one, and an empty query or
  a bare `%`/`_` no longer lists a random player.
- friendData right after friend activity: the server
  cannot push data to the client without a request
  (HTTP request/response, no push channel), so the
  activity responses the client expects as 204 with
  no body (invite, accept, cancel, remove) stay
  unchanged; instead both players' friendData
  summaries are pre-computed immediately after the
  activity (invite, accept, decline, cancel, remove,
  visit, friend action), so the next GET friendData
  returns fresh data instantly without decoding
  towns. A town visit also carries the visited
  player's completed `LandMessage.friendData` (name
  from the account, level, last played) directly in
  the visit response, even when the stored town has
  no friendData. An invitation is visible in the
  recipient's inbound list immediately and after
  accepting, both sides immediately get each other's
  friendData. Verified by a client-sequence
  integration test; live verification on a phone
  after deployment is still pending.

- Notification handling clarified and counted: local
  notifications (finished jobs/buildings) are scheduled
  by the client itself via AlarmManager from the saved
  town, so the server needs no implementation for them.
  Remote push is EA ENS over FCM and cannot be delivered
  by a private server without EA FCM credentials; the
  device registration stays accepted-and-discarded
  (tokens are never stored) and client push requests in
  `ExtraLandMessage.pushNotification` are now counted in
  diagnostics (`pushNotification`/`requested`) without
  storing recipient, template or message.
- Town files with the `.pb` extension are now accepted
  everywhere a `.land` town can be imported (admin
  dashboard, user dashboard and the public upload form):
  both extensions carry the same raw protobuf
  `LandMessage`, so a `.pb` export from another server
  imports unchanged and is stored internally as `.land`
  as before. Town export can also produce `.pb`
  (`exportTown?format=pb` in the user dashboard, the
  `.pb` link next to each player in the admin dashboard),
  the town analyzer/softlock CLI accepts a `.pb` path,
  and the importer also finds `<mayhemId>.pb` in a source
  data folder when no `.land` file exists. Town upload in
  both dashboards and the public form now shows an upload
  status line (file name, size and progress percent while
  uploading, then done/failed with the server reply) and
  disables the file picker until the upload finishes.

## v0.1.0-alpha.36 — 2027-01-02

Z dev buildu b71c84b: bezpečné zrychlení (raw
protoland a SQLite read pool výchozí zapnuté, sdílený
HTTP klient, prepare_cached) po kompletním odstranění
módů včetně DLC overwrite a endpoint modingu
(ca14aad) a přesunu town vieweru na podstránku.


### Removed

- Mods were removed completely, everywhere: the `mods/`
  folder and `mod.toml` manifests, DLC overwrite
  (override packages and generated override indexes),
  endpoint moding (`/mods/api/v1/*` manifest, files and
  title-screen endpoints), the built-in Eden title
  screen mod, the dashboard Mods section and its API,
  mod sprites in the town viewer and sprite catalog,
  the `mods` CLI commands, and the `mods_enabled` /
  `mods_directory` / `title_screen_policy` config keys
  (old config files with those keys still load; the
  keys are ignored). DLC is now always served as the
  original local DLC or the configured upstream cache,
  with no server-side content override.

### Changed

- Safe speedups are now on by default: SQLite read pool
  (`db_read_pool_size = 2`, 0 disables) and raw own-town
  protoland (`protoland_raw_enabled = true`, damaged wire
  still falls back to decoding). Outbound TSTO API and DLC
  upstream calls share one HTTP client (connection pool /
  TLS reuse), and repeated static SQLite queries use
  `prepare_cached`. Existing config files keep their
  explicit values.
- Town viewer is now a subpage behind a button in both
  dashboards: the admin dashboard keeps its
  `/dashboard/townviewer` page from the menu, and the
  user dashboard main page only shows an
  "Open town viewer" button leading to the new
  `/userdash/townviewer` subpage (with a back button and
  the simple/full mode switch). In simple mode the
  subpage shows only the basic viewer controls
  (zoom/reset/refresh); building search and layer
  toggles stay in full mode. The main user dashboard no
  longer loads the town layout or sprites.

## v0.1.0-alpha.35 — 2027-01-01

### Fixed

- Mods: SystemMenus discovery now serves the merged
  title screen package only on the highest-priority
  missing index path, handled missing-package state is
  logged as info, the menu linter aggregates missing
  graphics/keywords/fonts into summaries (one log line
  per mod), and the built title screen package is
  verified before serving.

## v0.1.0-alpha.34 — 2027-01-01

### Fixed

- Town viewer sprites no longer stay schematic in the
  admin and user dashboards while the DLC sprite index
  is still building: the same town now reloads itself
  until indexing finishes, previously failed sprite
  images are retried on the new layout, schematic and
  indexing sprites are not requested as broken images,
  and sprites load even when the whole town is fitted
  at a small zoom. DLC sprite lookup also accepts
  first-frame and idle/default file names
  (`<sprite>_image_1`, `<sprite>_idle`,
  `<sprite>_default`, …), so a known building or
  decoration ID is not dropped from the synthetic DLC
  catalog just because the package has no exact
  `<sprite>.rgb`. Indexing start, finish (packages,
  entries, catalog size, errors, duration) and failure
  are now logged, and the BGrm entry `0` of DLC
  packages is no longer read whole during indexing.

## v0.1.0-alpha.33 — 2027-01-01

### Added

- Mods research follow-up: package and index overrides
  now form an atomic group — when different mods win the
  packages and the indexes, the whole group is blocked
  and the original DLC is served instead of an index
  describing a different package. The download loop
  breaker counts only completed full downloads of
  override packages (original DLC downloaded by many
  players no longer triggers it) and binds to the
  rejected package and indexes of the same mod. The
  Mods dashboard shows blocked groups, loop breaker
  state, last real override downloads, SystemMenus
  discovery, merged vs fallback package and event
  suppression; active override means offered by the
  server, not downloaded or shown by the client. Event
  restore suppression now covers SystemMenus and
  indexes from every mod. The title screen merge
  validates entry `0` (exactly one, non-empty; BGrm is
  not parsed or regenerated), preserves it byte for
  byte and minimizes package changes (entry order and
  compression kept, replaced components stay in place).

- Player folders are now named
  `data/<email>--<mayhemId>/` so the operator can tell
  whose town is in each folder; files inside keep their
  `<mayhemId>.land` / `<mayhemId>.currency` names. The
  e-mail is sanitized for Windows (lowercase, invalid
  characters and spaces become `_`, max 96 characters).
  Anonymous players without an e-mail keep
  `data/<mayhemId>/`. Existing `data/<mayhemId>/` folders
  are safely renamed at server start (including
  `LandSavePath`/`CurrencySavePath` updates in the
  database), an e-mail change in the user or admin
  dashboard renames the folder immediately, and merging
  never overwrites existing files (conflicts stay in the
  original folder). The server always finds a player
  folder by its `--<mayhemId>` suffix, so legacy or
  manually renamed folders keep working.


### Fixed

- TSTO `validateCode` now sends only `apikey` in query
  parameters and `email`/`code` as a JSON body, like
  `generateCode`; the documented query format returned
  live HTTP 400 Missing email with `valid: false`, so
  generated codes could not be verified. A non-success
  HTTP status from `validateCode` is now treated as a
  request error (the attempt is rolled back) instead
  of an invalid code; a wrong code is HTTP 200 with
  `valid: false`.

- TSTO `generateCode` now sends only `apikey` in query
  parameters and `email`, `username`, `teamName` (only
  from `tsto_api_team` config) and `skipCooldown` as a
  JSON body, matching the API developers and the
  Postman example; the documented query format returned
  live HTTP 400 after restart with no `partner=true` in
  the log. `sendCode` stays all-query (JSON/form bodies
  return 400 Missing emailAddress). Generate and
  validate error bodies are logged only redacted,
  without the API key, e-mail or code.

### Added

- Optional TSTO partner code mode
  (`tsto_code_mode = "send"|"generate"`, default
  `"send"`, env `GSR_TSTO_CODE_MODE`): `generate` uses
  `POST /api/auth/generateCode` + `validateCode` per
  https://tsto.app/docs, the code is not returned to
  the server and an approved partner key uses the
  partner e-mail template. `teamName` is taken only
  from `tsto_api_team` config (no hardcoded fallback,
  empty team blocks sending). Diagnostics log
  `partner`/`lasts`/`replaced`/`delivery`, 429 surfaces
  `retryAfter`, and `tsto_generate_skip_cooldown`
  (default false) controls `skipCooldown`. Locally only
  a `tsto_generate` provider marker, expiry from
  `lasts` and the attempt limit are kept; a correct
  code consumes the marker. SMTP and the fallback code
  are unchanged (fallback is not used on 429). The
  dashboard TSTO check reports the code mode and team,
  and config diagnostics warn about the generate mode.


- TSTO integration rechecked against https://tsto.app/docs
  and live: `handshake` (GET, only `apikey`), `sendCode`
  (POST, all parameters in query: `apikey`, `emailAddress`,
  `teamName` from `tsto_api_team`, `username`; JSON and
  form-urlencoded bodies return 400 Missing emailAddress)
  and `wipeNotice` (POST query `emailAddress`, `wipedBy`,
  `source` from `tsto_api_team`, `deletedItems`);
  `generateCode`/`validateCode`, quotes,
  sprites and town upload e-mails are not used. Hardening:
  the handshake key and wipeNotice source are trimmed like
  `sendCode`, a non-success HTTP status is no longer masked
  by a JSON parse error, and an inner non-2xx `status` in a
  `sendCode` body is treated as rejection.

- TSTO API env overrides `GSR_USE_TSTO_API`,
  `GSR_TSTO_API_KEY` and `GSR_TSTO_API_TEAM` (the team
  name from `tsto_api_team` is sent as `teamName` in the
  `sendCode` query parameters, trimmed; the handshake
  endpoint takes only the API key per the TSTO docs).
  The dashboard TSTO check now also reports a missing
  `tsto_api_team` instead of only validating the key.

- Simple/full mode switch for the user dashboard: the top
  bar switch (Czech/English, light/dark/auto unchanged)
  keeps account, town, avatar, friends, basic town viewer,
  leaderboard and legal links in simple mode and hides the
  currency editor, town editor, town version history, game
  data and advanced town-viewer controls in full mode only
  (advanced APIs are not even loaded in simple mode). The
  choice is stored in the player account
  (`PlayerAccess.userdash_mode`) and the `dash_ud_mode`
  cookie, so it carries between phone and computer;
  account choice wins over the cookie, both win over the
  new `userdash_default_mode = "simple"|"full"` config
  (default `simple`, env `GSR_USERDASH_DEFAULT_MODE`).
  Hiding is visual only: API permissions, rate limits,
  audit, town backups and moderation are unchanged and
  legal/safety actions (terms acceptance, avatar
  moderation status, town import, logout, account
  deletion) stay visible in both modes. On phones the
  switch sits in the sticky top bar with at least 48 px
  touch targets and no horizontal overflow at 390/320 px.
  Mobile check also fixed the sticky top bar scrolling
  away on phones (`overflow-x: clip` instead of `hidden`
  on html/body in both dashboards).

- Safe town load/save speedups: phase timing for town
  loading and saving including client body upload
  (`town_phase_duration_ms` by operation/phase, slow
  load/save logs from 1 s with phase times, no town
  content or tokens), town cache warm-up in the
  background after successful game login
  (`town_cache_warm_total`, disk stays the source of
  truth), a 60-second expiry for the decoded friendData
  summary cache on top of invalidation on town save,
  and single-decode validation on game town save (the
  write of an already validated town no longer decodes
  it a second time). Raw protoland stays opt-in
  (`protoland_raw_enabled`, default off) with fallback
  to the decoding path on malformed wire format and
  unknown-field preservation covered by tests. No gzip
  town response, delta save, range-resume upload,
  HTTP/2 for the game, zstd or write-behind queue.

### Fixed

- Dashboard configuration form now shows the saved
  `config.toml` values it edits instead of the startup
  effective configuration: after saving, the form no
  longer redisplays the old values, and manual edits of
  `config.toml` while the server runs are visible.
  Environment overrides and the live mods state are
  reported separately, and nested `event_restore`
  values (including `title_screen_policy`) are shown
  read-only instead of being hidden.

### Added

- Event restore checklist in the admin dashboard Event
  section, in `event restore` CLI output and as
  `checklist` in the dashboard JSON: descriptor
  validity, catalog window, act data, prize track
  thresholds, rush/spawn rates, shop cleanup, quest
  cleanup, Past Event Items and title screen policy.
  The server only judges the descriptor; `manual`
  items must be verified by the operator in their DLC
  data and the real client.
- Tutorial softlock checks for towns
  (`town softlock <path>|--player <mayhemId>`,
  read-only): decode/id, level vs `tutorialComplete`,
  unique instance IDs, job references to existing
  characters/buildings, quest objective counts, and
  in the tutorial Sky Finger/NewHorizons quests and
  myPad jobs without Homer in town. The minimal
  new-player template town passes all checks.

- EU legal templates for public mode: Czech and English
  Terms of Use and Privacy Policy in `docs/legal/`, served
  at `/public/terms` and `/public/privacy` (`?lang=en` for
  English) and linked from the public dashboard and user
  dashboard signup. The templates cover GDPR, ePrivacy
  cookies, Digital Services Act moderation/notices,
  consumer and digital-content rules, copyright/trade
  marks, children, security, retention and data-subject
  rights, with operator name/contact/jurisdiction/effective
  date placeholders from config. Project Eden is stated as
  an unofficial fan project with no affiliation, sponsorship,
  endorsement or support from EA, Disney or Fox, and the
  operator must not claim otherwise. The default TOS and
  privacy version is `2027-01-01`, so players who accepted
  the old `"1"` terms must accept the new version.

### Fixed

- Dashboard asset loading verified in a headless browser
  (admin and user dashboards, Czech/English, light/dark,
  desktop and mobile widths): no external CDN requests
  and no broken images. The town viewer no longer throws
  `api is not defined` on load, the user dashboard signup
  page no longer gets a 404 from `/public/api/terms`
  when public mode is off (it now answers
  `required: false`), static dashboard assets (CSS,
  events JSON, banner image, favicon) carry a strong
  ETag and answer `If-None-Match` with 304, and the
  donut favicon is served at `/favicon.ico` instead of
  a 404.
- DLC asset loading verification fixes: the `dlc_check`
  tests no longer share one temp file per process (flaky
  under parallel tests); unknown paths under
  `/dashboard/`, `/userdash/` and `/public/` return 404
  with the dashboard security headers (CSP included)
  instead of a bare plain-text 404, and a bare
  `/dashboard/` redirects to `/dashboard` (same for
  userdash/public, query preserved). Sprite, atlas
  manifest and atlas page responses now compare
  `If-None-Match` weakly like static assets and DLC
  (`W/` prefix, value lists and `*` all give 304) and
  their 304 answers carry `Cache-Control` as well as
  the ETag. The sprite catalog reports real
  width/height for characters whose candidate is a
  `.bcell` composition (computed from the first frame,
  matching the PNG the sprite endpoint returns) instead
  of `null`. Title screen mod diagnostics: when no DLC
  index lists SystemMenus, the highest revision on disk
  is merged and served at its own path with no index
  overrides (original indexes unchanged), and that, a
  separate opt-out disable, and suppression by an active
  event restore with `title_screen_policy = "event"` are
  now logged with the explicit reason, so the original
  SystemMenus being served during an event no longer
  looks like a silently broken mod. The override index
  `IndexFileCRC` convention (CRC32 of the whole merged
  file, not of outer-zip entry `0`) is documented and
  pinned by tests; it stopped the download loop live in
  alpha.28 and is unchanged.

### Changed

- Dashboards are adapted for mobile use on the dev branch:
  admin navigation becomes a bottom sheet with a visible
  Menu button, tables scroll within their cards, forms and
  actions stack, and interactive elements use at least
  48 px touch targets. Layouts use container queries,
  fluid `clamp()` sizing, dynamic viewport units and
  safe-area insets; reduced-motion and touch-only devices
  are respected. The external Google Fonts import is gone,
  so dashboards use the system font and need no CDN.
  User dashboard inputs also declare autocomplete,
  input modes and enter-key hints for mobile keyboards.
  A follow-up audit of every admin and user dashboard page
  at 390 px and 320 px in Czech/English and light/dark
  fixed form fields overflowing their card (APK patcher,
  config), checkbox rows, the commands table, SQL
  completion touch targets, currency editor column
  crushing, game-data thumbnails and the town viewer
  controls in the user dashboard. Wide data tables still
  scroll inside their card; the page itself no longer
  overflows horizontally.

## v0.1.0-alpha.32 — 2026-12-31

### Fixed

- Friends no longer show twice in game (Neighbor and
  Origin Friends not in game at the same time):
  `friendData` pairs now carry `externalId` equal to the
  friend's MayhemId, matching `userId`/`personaId` in the
  friends list, so the client can pair the Origin friend
  with the in-game neighbor. Both `friendData` and the
  friends list also deduplicate by MayhemId.

## v0.1.0-alpha.31 — 2026-12-31

### Fixed

- Fake friend no longer gets HTTP 400 from event
  protoland. The client asks for friend events also for
  the fake friend, who has no account on the server
  (`fakeFriendData` in the stored town is client
  passthrough only; the server never creates or fills
  it). `GET .../event/{id}/protoland/` with a valid
  token and an id that does not resolve to an account
  now returns an empty `EventsMessage` instead of
  `400 bad_token`, posting an action to such a target
  is silently discarded as before, and
  `GET .../protoland/{unknown}` keeps returning an
  empty town without invented `fakeFriendData`. No
  rewards are granted and an existing other player's
  events still require the owner token.

- Cancelling a sent friend invitation works:
  `DELETE .../invitations/outbound/{toUserId}` on every
  mount (including `/friends/2/users/...`, the path the
  client actually calls) deletes only the pending
  owner → target row, never an accepted friendship, and
  is idempotent (204 on repeats and unknown ids)
  instead of returning 405. The owner token is checked
  under `friend_read_auth_mode` like the other friend
  reads (default log-only, because the client does not
  always send a valid owner token on friend routes).
- Town saving no longer waits for the version-history
  snapshot: after a game save the snapshot (a second
  atomic write with fsync plus history pruning) runs in
  the background, since the town itself is already safely
  on disk. Slow saves are now diagnosable: a save whose
  handler phases (auth, decompression, write with fsync,
  cache) take at least 1 s logs a warning with phase
  timings and sizes (never town content or tokens) and
  increments `town_save_slow_total`. The client body
  upload time is not part of the handler phases, so a
  long request with fast phases points at the upload.

### Added

- Sprite catalog, atlas and mod sprites for the town
  viewer (batch 7). The game-data browser gains a sprite
  catalog (buildings, decorations, characters, skins and
  other/mod sprites from the generated dictionaries, the
  operator's DLC index and enabled mods, with source,
  variants, dimensions and package per entry) and a sprite
  atlas endpoint that packs up to 64 selected sprites into
  PNG pages (2048×2048, max 8 pages / 32 Mpx) with a rect
  manifest, ETag/304 and disk cache outside `dlc/`.
  Enabled mods now feed the town viewer, catalog, atlas
  and game-data previews with the same priority as DLC
  overrides: the winning override package/file replaces
  the DLC entries of that package/file, new mod packages
  and loose sprite files (`.rgb`/`.bcell`/`.bsv3`/png/jpg/
  webp) are added and win over DLC, manifest priority
  decides between mods, and disabled mods change nothing.
  Source priority is supplied folder > mod > DLC >
  schematic; the layout, catalog and sprite responses
  report the `mod` source. No catalog or assets are copied
  from another server and nothing is written to `dlc/` or
  the mods folder.


- Town quarantine, pending upload queue and protected
  backups. A corrupt current town is copied to
  `<town>.quarantine/` with reason (`unparseable` /
  `conflict`), time, size and SHA-256 before any valid
  town overwrites it (`town_quarantine_enabled`, on by
  default; if quarantining fails the town is not
  overwritten), and cleanup never deletes quarantine.
  Public town uploads
  (`public_town_upload_require_approval`) and
  conflicting game saves
  (`town_pending_game_conflict_enabled`; session
  conflict or a mismatched WholeLandToken) can wait in
  `data/.pending-towns/` instead of overwriting, with
  per-player/total/byte caps and expiry
  (`town_pending_*`). The Saved towns dashboard section
  lists quarantine and the queue (including whether
  the current town changed since enqueue); restore/
  delete and approve/reject are full-admin only with
  audit, approval validates via town_store and backs
  up the current town before writing, and deleting a
  town is refused while quarantine, pending or
  protected entries exist. Whole backups and town
  versions/`.bak` copies can be marked protected:
  rotation and cleanup never delete them and they do
  not count toward caps, a protected backup cannot be
  deleted manually either, and only a full admin can
  unprotect (audited). CLI: `town safety`,
  `backup protect|unprotect`, protection shown in
  `backup list`.

- Trusted devices for admin 2FA (opt-in): after a
  successful TOTP step the account may explicitly mark
  the device ("Remember this device" on the login form)
  and skip the code step for
  `admin_trusted_device_ttl_days` (default 30 days,
  0 disables the feature). Trust is never created after
  a recovery code. The `adminTrustedDevice` cookie
  carries a random token (HttpOnly, SameSite=Strict,
  Secure with HTTPS); only its SHA-256 hash and a coarse
  browser/OS label are stored (`AdminTrustedDevice`),
  at most 10 devices per account, expired ones are
  pruned. Devices are listed and revoked (one or all)
  in Security, each role only its own
  (`GET /dashboard/api/security/trusted-devices`,
  `POST .../trusted-devices/revoke|revoke-all`).
  Changing the password, enabling/disabling 2FA or
  deleting the account invalidates all devices; logout
  does not. Creation, use and revocation are audited
  without token values and the login rate limit still
  applies.
- Player device sessions and session-conflict model:
  successful game logins (connect auth/token) record
  the account's device in `PlayerDeviceSession` as a
  SHA-256 fingerprint of an existing identifier only
  (`advertisingId`, else IP + User-Agent; the value is
  never stored or logged). Another non-revoked device
  of the same account seen within 15 minutes marks both
  as conflict and writes a `session_conflict` audit
  entry (short fingerprint and count only); logins are
  never blocked and anonymous-town merge/conversion
  keeps working, with device records transferred to the
  registered account. Overview on the dashboard Logins
  page and `GET /dashboard/api/users/device-sessions`
  (admin/moderator only). `POST
  /dashboard/api/users/logout-others` `{mayhemId,
  keepDeviceId?}` rotates the access token and code and
  marks the other devices revoked (the kept device must
  log in again too, since the player has one shared
  token; a fresh login reactivates it in the records).
  Token rotation from userdash/dashboard also revokes
  recorded devices. Records unseen for 180 days are
  pruned.
- Refresh-token evidence capture instead of guessing:
  `/connect/token` still returns
  `refresh_token: "NotImplemented"`, the
  `UserRefreshToken` column is never written and no
  refresh grant has been observed from the real client,
  so an unknown `grant_type` keeps returning 400 and
  now logs only the request shape (grant name, parameter
  names, whether a `refresh_token` parameter was
  present — never values) so a future implementation
  can follow evidence. See `docs/security.md`.

- Per-domain request queues with queue stats
  (`request_queues`, on by default; see
  `docs/operations.md`). Land, friends, auth, identity,
  user, game and slow (heavy dashboard operations) each
  have their own concurrency limit
  (`queue_*_max_concurrent`), waiting queue
  (`queue_max_waiting`, default 64 per domain) and total
  deadline including queue waiting
  (`queue_*_deadline_secs`), so one overloaded domain no
  longer blocks the others; the global game concurrency
  and timeout stay as a backstop and rate limits still
  run first. A full queue or waiting past the deadline
  returns 503 + `Retry-After`, processing past the
  deadline 504 + `Retry-After`. Game-domain concurrency
  sums to the global 256 and the land deadline defaults
  to the previous 120 s game timeout, so a slow town
  save is not cut earlier than before (queue waiting now
  counts towards it; raise `queue_land_deadline_secs`
  with `game_request_timeout_secs` or set it to 0 for
  slow saves, a land deadline under 30 s warns in the
  dashboard). Slow has no deadline by default because
  DLC checks, backups and APK patching take minutes.
  0 disables a domain limit/deadline, `queue_max_waiting
  = 0` disables waiting and `request_queues_enabled =
  false` disables the queues entirely. Stats (active,
  waiting, completed, rejected, timeouts, average/max
  wait and processing time per domain, counts and times
  only) show on the admin dashboard General page, at
  `GET /dashboard/api/queue-stats` (admin/moderator
  only, not queued itself) and in `/metrics` as
  `request_queue_*` with a `domain` label. DLC
  downloads, health, metrics and normal dashboard pages
  are not queued; background jobs have no HTTP queue.
- Quick wins from the static client analysis: `/custom`
  variants of the gameplay and client configs
  (`/mh/gameplayconfig/custom`,
  `/mh/games/bg_gameserver_plugin/protoClientConfig/custom`
  and the same paths without the `/mh` prefix) alias the
  existing config handlers instead of returning 404.
  `offers/` under `bg_gameserver_plugin` (with and
  without `/mh`) returns an empty `OffersResponseMessage`
  and `telemetrylog/` is accepted and discarded like the
  other telemetry endpoints; purchases, gamble,
  matchmaking, migrateLand and upgradeland stay
  unimplemented rather than guessed. The unknown-route
  aggregation in the dashboard now also shows when each
  unknown path was last seen (method, normalized path
  without ids or query, count, last seen).
- Descriptor-driven event restore (`[event_restore]` in
  `config.toml`, off by default, applies after restart;
  see `docs/event-restore.md`). The descriptor references
  the historical event catalog by `event_key` and carries
  the real restore window start, reference time, offset,
  duration, acts, prize track thresholds, an optional
  title screen menu package reference and explicit
  gameplayconfig name/value items. While active, game
  time runs at real speed from the reference time plus
  offset, takes precedence over scheduled events and the
  manual lobby time, and the configured gameplay items
  override the gameplay config response (uncached while
  restore is enabled); no gamescript keys are guessed,
  and friend-event protoland/`pinEvents` are not used as
  seasonal-event channels. With the default
  `title_screen_policy = "event"` the built-in Eden title
  screen mod overrides (package and generated indexes
  together) are not served during the active window so
  the event title screen from the original DLC menu
  packages can show; the expected title screen is logged
  on transitions and shown in the dashboard Event
  overview and `event restore` CLI. An invalid descriptor
  never activates and reports its issues in the
  dashboard, CLI and `config validate`. Live verification
  with the real client and complete DLC is still pending.

- Public mode terms, avatar moderation, Town Operator
  role and moderation UI (see `docs/public-mode.md`).
  Terms of service: `public_tos_version` (default `"1"`,
  empty disables) and `public_tos_text` in config; players
  must accept the current version at public registration
  and userdash signup and before town/avatar upload and
  game login (accounts with an e-mail), acceptance
  (version + time) is stored and audited (`tos_accept`),
  bumping the version forces re-acceptance via
  `GET /public/api/terms` + `POST /public/api/terms/accept`
  and the checkbox/button on `/public`. Avatars in public
  mode get a change cooldown
  (`public_avatar_cooldown_secs`, default 300, 429 +
  Retry-After), decodable-image validation and, with
  `public_avatar_moderation_enabled` (default on), a
  moderator approval queue: the pending avatar is never
  served to players, approval moves it into place,
  rejection removes it and the previous avatar so the
  default avatar shows; uploads, approvals, rejections
  and content violations are audited. Outside public
  mode avatars still apply immediately. New dashboard
  role `town_operator` can only work with towns (list
  without e-mails/donuts, viewer, editor, analysis,
  export/import, history and restore) and its own
  account; accounts, tokens, SQL console, config,
  moderation, logins and audit stay forbidden, and
  moderators gain no new rights. The Users page now has
  account/avatar moderation queues with approve/block/
  reject buttons, an account-repair button (admin only)
  and a latest-logins overview without e-mails or
  tokens.

## v0.1.0-alpha.30 — 2026-12-31

### Fixed

- Player avatars now follow the two-step Origin protocol
  the game client actually uses. `GET
  /avatar/user/<id>/avatars?size=1` (and the legacy doubled
  path) no longer returns the image itself, which the
  client tried to parse as XML and silently dropped, but
  an XML avatar list (`text/xml`, no-store cache headers)
  with a `<link>` to `/avatar/user/<id>/avatar.jpg`; the
  client then downloads the image as a second request.
  Multiple ids separated by semicolons return one `<user>`
  record each for the friend list, an empty id before
  login gets a record pointing at the default image, and
  `size` is ignored in the XML step. `avatar.jpg` serves
  the square 256x256 PNG (default initial image for
  accounts without an avatar, never 404). Live
  verification in the client is still pending.

## v0.1.0-alpha.29 — 2026-12-31

### Fixed

- Player avatars now show in the game client. An uploaded
  progressive JPEG (960x939 on the live server) was served
  to the client in its original form because only PNG was
  cropped/resized; the client requested it and got HTTP
  200, but never displayed it. Uploaded PNG/JPEG/WebP are
  now decoded on the server with pure-Rust decoders
  (zune-jpeg without SIMD features and with unsafe paths
  disabled, image-webp), centre-cropped and served as
  square PNG at the requested size; on decode failure the
  default initial PNG is served instead of the original
  file. The avatar service base URL rewritten for the
  client (directions `avatars.url`, ClientConfig
  `OriginAvatarsUrl`) is now the server root without a
  path, like the original Origin address, so the client
  builds `/avatar/user/<id>/avatars?size=…` instead of the
  doubled `/avatar/avatar/user/…`; the legacy doubled path
  and an empty id before login are still served. Small
  `size=1`–`5` values are treated as Origin enum sizes
  (32–512 px in order), not pixels. Live verification in
  the client is still pending.

- Logging in with an existing email account now takes
  over the anonymous town from the same device. The real
  client sends no `sig`/`advertisingId` with `prog_reg`,
  so registration of an existing email correctly returns
  409, the verification code arrives, but the following
  `mobile_ea_account` login only rewrote the device
  binding and the player landed in the registered
  account's empty/new town while the anonymous town was
  orphaned. After the code is verified, the device
  (`advertisingId` from the encoded `sig`) anonymous town
  is merged into the registered account, including
  currency, donuts and avatar, when the registered town
  is missing/empty/minimal or a fresh level-2-or-lower
  town created after the more advanced anonymous town
  was last saved; the previous registered town is backed
  up first. Two advanced towns are never silently
  overwritten: the device binding stays with the
  anonymous account and the conflict is logged/audited.
  After a merge the device binding moves to the
  registered account, so anonymous login returns it
  instead of the orphaned town.

## v0.1.0-alpha.28 — 2026-12-31

### Fixed

- Title screen mod no longer sends the client into a
  SystemMenus re-download loop. The generated DLC index
  overrides kept the original `IndexFileCRC` while
  serving a merged package with different bytes, so the
  client rejected the download and fetched it again and
  again (live alpha.27: 31 downloads, the client never
  reached the town). Index overrides now carry the
  merged package's real CRC32 in `IndexFileCRC` and an
  `UncompressedFileSize` covering both outer package
  entries (BGrm index and nested ZIP), on both the
  existing-revision path and the missing path from the
  newest index; `IndexFileSig` stays original. A loop
  breaker also stops serving the override package and
  index overrides while a re-download loop is detected,
  so the client falls back to the original DLC and
  reaches the town instead of looping. Live
  verification of the title screen in the client is
  still pending.
- APK patcher no longer corrupts the client heap: the
  native DLC URL in `libscorpio.so` is now written at
  exactly the original literal length, padded with `./`
  path segments, and the length instructions stay
  original. The string constructor copies the literal
  with a fixed-size SIMD block, so shrinking the
  allocation to the new URL length overflowed the heap
  and crashed the client with memory corruption; the
  public rules also changed the arm64-neon end-pointer
  register from `x9` to `x0`. The DLC handler accepts
  `./` segments in request paths for clients that do
  not normalize them away.

## v0.1.0-alpha.27 — 2026-12-31

### Fixed

- Title screen mod merge no longer uses a SystemMenus
  package that only exists as an entry in the newest DLC
  index: on the live server that package file was
  missing from the DLC on disk, so the mod served a
  title-screen-only fallback package. The client
  downloaded it, but the new title screen never showed
  and the login menu could be missing. The dynamic
  lookup now picks the newest SystemMenus revision that
  physically exists in the DLC for the merge (a package
  with the same name in a different folder than the
  index says is used first), serves the same merged
  package at the missing path from the newest index
  that the client actually downloads, and generates
  index overrides for both revisions. When no
  SystemMenus package exists in the DLC at all, the mod
  no longer enables itself with the fallback and
  reports the reason in the log and dashboard; the
  title-screen-only fallback remains only for a DLC
  with neither an index nor a package (fresh install).
  A tie between an existing and a missing path with
  the same revision is no longer ambiguity — the
  existing package wins and the missing path is served
  as an alias. Live verification of the title screen
  in the client is still pending.

## v0.1.0-alpha.26 — 2026-12-30

### Fixed

- Title screen mod no longer refuses to enable itself on
  a complete DLC: such a DLC holds many historical
  SystemMenus revisions (17 on the live server), and the
  dynamic lookup treated several candidates as ambiguity,
  so the mod stayed off and the client never downloaded
  the override package. The lookup now picks the
  SystemMenus package from the newest DLC index (client
  version in the index name; an unversioned main index
  counts as older) and, within the same index version,
  the highest package revision; without an index the
  highest revision on disk wins. Only a true tie — same
  index version and same revision on several paths —
  still blocks the mod with the reason in the log and
  dashboard. Together with the alpha.25 DLC index
  override fix (sizes in KB, original CRC/signature,
  `Version` +1) the client should now download the
  merged SystemMenus override and show the Project Eden
  title screen; live verification in the client is still
  pending.

## v0.1.0-alpha.25 — 2026-12-30

### Added

- Client-analysis batch 5 (performance, only where
  operation shows the need, behind switches; disk stays
  the source of truth): optional SQLite read pool over
  WAL (`db_read_pool_size`, default 0 = off, max 16;
  pure reads use extra read-only connections, writes,
  transactions and the SQL console stay on the main
  connection; decide from the new `db_lock_wait_ms`
  histogram and `db_read_queries_total` in `/metrics`).
  Own-town GET protoland without decode/re-encode
  (`protoland_raw_enabled`, default off): stored bytes
  are sent as-is with only `id` and
  `allFriendActionsCount` patched at the protobuf wire
  level, preserving unknown newer-client fields;
  malformed wire falls back to the decoding path and
  friend visits still decode
  (`protoland_raw_total` hit/fallback). Decoded
  friendData is cached with the town cache entry
  (invalidated together with the town), so the friend
  list no longer decodes whole towns per request
  (`friend_data_cache_hits_total`/`_misses_total`).
  New players get the server's own minimal town
  template (level 1) instead of a copy of someone
  else's town (`new_player_town_template`: `minimal`
  default, `copy` restores the original behaviour for
  a deliberately prepared template town, `empty` lets
  the client create the town; public registration
  never copies). Telemetry aggregates for the
  dashboard: counts plus total/max body sizes by
  endpoint and coarse kind (`telemetry_body_bytes`),
  and event/metric names only behind
  `telemetry_event_names_enabled` (default off, strict
  name pattern and a cap on distinct names, never
  values or IDs). eaProxy, synergy and refresh-token
  flows are deliberately not ported by guesswork.

- Client-analysis batch 4 (registration, avatars and
  security behind switches; all defaults keep current
  behaviour): `GET /rest/agerequirements/ip` alias behind
  `age_requirements_ip_alias_enabled` (default off – the
  response shape is unverified against the original server
  and the client; when enabled it returns the same
  `geoAgeRequirements` response and logs every call).
  Avatars are served as square PNGs in 32/64/128/256/512 px
  (`?size=` or a `128x128` path segment; uploaded PNGs are
  center-cropped and resampled, JPEG/WebP and unsupported
  PNG encodings are served as-is), the default avatar is a
  PNG with the initial instead of SVG, and responses carry
  an `ETag` with `Cache-Control: public, max-age=300`
  (`If-None-Match` → 304). Friend/invitation reads check
  the owner's token per `friend_read_auth_mode` (config and
  dashboard, default `log` = log but allow, `enforce` =
  401, `off`; friend-event reads keep always enforcing).
  Player token rotation/revocation: userdash
  `api/rotateToken` and `api/logoutAll` (alias
  `api/revokeToken`), admin `users/rotate-token` – access
  token and access code rotate together, the game session
  ends, and the player gets fresh credentials at next
  login. Configurable userdash cookie lifetime
  (`userdash_session_ttl_secs`, default 48 h, 0 = browser
  session). Optional WholeLandToken enforcement on town
  save (`enforce_whole_land_token_on_save`, default off;
  mismatches are logged for verification first). CORS is
  narrowed to game paths and avatars, `x-forwarded-for` is
  only trusted from `trusted_proxies` (IP/CIDR) or a
  loopback/private peer, and game requests have a timeout
  (`game_request_timeout_secs`, default 120, 504) and a
  concurrency limit (`game_max_concurrent_requests`,
  default 256, 503); DLC and dashboards are not limited.

- Client-analysis batch 3 (friends and events): friend
  invitations in every path (game API, identity, legacy,
  dashboard) now resolve MayhemId/UserId/personaId to
  MayhemId in one place, reject a nonexistent target and
  inviting yourself, and are created transactionally (a
  mutual invitation is accepted both ways at once). The
  `Friends` table is migrated on startup (deduplication,
  self/empty rows removed, asymmetric accepted/pending
  relationships repaired, a
  `users.db.pre-friends-migration-*.bak` backup written
  before any row is touched) and gains a unique index on
  the player pair. Friend events (`.events`) are written
  atomically under a per-player lock with caps (200 events
  and 1 MiB per player, 64 KiB per event) and a 30-day
  TTL; a corrupt file is quarantined as
  `.events.corrupt-<time>` instead of being silently
  dropped. Reading events requires the owner's token and
  posting requires the sender's token matching
  `fromPlayerId`. friendData is deterministic (oldest
  relationships first, cap 50 kept), includes friends
  without a land/friendData with minimal data, and the
  friend-action count is now filled for the town owner
  too; friend visits/actions in the DB are cleaned up
  after 90 days. The historical event catalog now combines
  gameconfig, dates, specialevents, menuconfig and
  notifications per preset, labels its start/end/acts as
  an estimate, and pre-checks whether the operator's DLC
  contains traces of the event
  (`found`/`not-found`/`unknown`).

- Client-analysis batch 2 (DLC and mods): the built-in
  title screen mod now finds the SystemMenus package
  dynamically from the operator's DLC indexes (folder and
  revision) instead of the hardcoded old path; with
  several different SystemMenus packages it does not
  enable itself and reports the ambiguity in the log and
  the dashboard (the old path is only a fallback when the
  DLC has no index or package at all, and stale overrides
  are cleaned up). `dlc check` gained a package validator
  (BGrm index entry `0`, nested ZIP entry `1`, index/disk
  name match, duplicates including exact duplicates from
  the central directory, sizes, textpool language, index
  versions, initial packages) that only reports and never
  fixes anything. Mods: warning-only menu-definition
  linter (`.mnt`/`.mns`/`.mno` group balance, known
  keywords, graphic/font references, loose and inside
  packages), `.rgb` validation of both sidecars (loose
  `.txt` and inside packages, logical vs. header size,
  2x scale note) with `rgb check|encode|decode` CLI
  choosing RGBA4444 for menu artwork and RGBA8888 for
  sprites/photos, whitelist extended with `.mno`, `.btp`,
  `.bga` and `.wav` (max 64 MiB, RIFF/WAVE header), and
  manifest v2 (`manifest_version = 2`): target packages,
  DLC revision range, dependencies (missing/disabled/
  blocked dependency or out-of-range revision blocks the
  mod with a dashboard reason) and opt-in
  `generate_index_overrides` generating index overrides
  for any package plus a change preview (preview without
  generating via `mods preview`). DLC download
  observability: completed/interrupted downloads, 404s
  on versioned indexes and re-download loop detection
  (5 full downloads of one package in 10 minutes),
  aggregated by file name only (no IPs) on the dashboard
  General page and in `/metrics`
  (`dlc_downloads_total`, `dlc_download_loops_total`).

- Client-analysis batch 1 (cheap fixes): `POST
  /mh/link/{mayhemId}/users` stub returning the original
  XML `<URI>OK</URI>` with no state change; trailing-slash
  aliases for the game routes the client calls with a
  trailing slash (lobby/time, friendData, connect,
  identity, director/user platform, friends and
  invitations); unknown-route aggregation (method,
  normalized path without IDs or query, count) and
  telemetry counters by endpoint and coarse kind (no body
  content) on the admin dashboard General page and in
  `/metrics` (`unknown_routes_total`,
  `telemetry_requests_total`); configuration warnings on
  the dashboard and in the startup log (verification code
  not checked without SMTP/TSTO/fallback, TSTO API
  without a team name, dashboard over HTTP, fallback code
  enabled); the game-API rate limit now also covers
  `pinEvents` and `/games/{id}/devices`.

### Fixed

- DLC index override of the built-in title screen mod
  now writes `FileSize`/`UncompressedFileSize` in
  kilobytes like the original index (bytes made the
  client see a package a thousand times larger, so it
  never downloaded it) and keeps the original
  `IndexFileCRC`/`IndexFileSig`. The package record
  `Version` is bumped by 1 so a client with the old
  package cached downloads it again.

- Friends paging is clamped (`start` 0–1 000 000, `count`
  1–100, also in the DB layer so a negative SQLite LIMIT
  can no longer mean "no limit"); persona search escapes
  LIKE metacharacters (`%`, `_`, `\` – `*` is the only
  wildcard), returns at most 50 personas, rejects a
  wildcard-only query and never returns an e-mail address
  as `displayName`. One shared MayhemId validation
  (`src/mayhem_id.rs`) now guards every file path built
  from a MayhemId, mainly friend events, so URL/body
  input cannot escape the data directory (path
  traversal).

## v0.1.0-alpha.24 — 2026-12-30

### Fixed

- `progreg/code` no longer rejects the real client's
  registration flow with 400: client 4.69.5 calls it with the
  anonymous device token while the e-mail account was just
  created/converted, so an anonymous token may now request a
  code for a registered e-mail (the code only reaches the
  mailbox owner and rate limits apply, as in the original,
  which never checked token/e-mail match). A token belonging
  to a different registered account is still rejected.
  Gzip/deflate JSON bodies and game auth headers
  (`nucleus_token` etc.) are accepted, `codeType` is
  case-insensitive, and every rejection logs a redacted
  reason (`missing_token`, `invalid_json`,
  `invalid_code_type`, `missing_email`, `invalid_email`,
  `invalid_token`, `unknown_email`, `token_email_mismatch`)
  without token, e-mail or code values.

- Docker build fixed: the builder stage now copies the
  built-in title screen artwork
  (`examples/mods/project-eden-title-screen/source/*.b64`)
  that `src/title_screen_mod.rs` embeds with `include_str!`;
  without it the CI docker job failed to compile since the
  title screen mod landed. Release packages now also ship
  `mods/README.txt` and the package verifier expects it.

### Added

- Built-in title screen mod: just enabling mods
  (`mods_enabled = true`) installs and enables the
  Project Eden TSO Server title screen mod
  (`mods/project-eden-title-screen/`, own artwork, no
  DLC/EA assets) with no manual command or extra dashboard
  toggle; turning mods off stops serving it. The dashboard
  Mods section shows it as built-in and it can be disabled
  separately, which is remembered (opt-out marker) so
  re-enabling mods does not turn it back on. Background
  and logo are DLC `.rgb` (RGBA4444) in
  `iphone`/`ipad`/`ipad3`/`retina` variants with `.txt`
  dimensions and a `titlescreen.mnt`/`.mns` layout
  (buttons, player name, level and progress drawn
  dynamically by the client, not baked into the
  background). The SystemMenus override package is merged
  with the original package from the DLC folder so login
  and account-creation menus keep working (entry `0`
  preserved; title-screen-only fallback with a warning
  when the original is missing), DLC index overrides with
  the new package size/CRC32 are generated so the client
  accepts the override, and mod override responses carry
  `Cache-Control: no-cache`. `mods install-title-screen`
  remains as an optional pre-install. Source artwork
  lives as base64 PNG in
  `examples/mods/project-eden-title-screen/source/`; see
  its README. The `.rgb` encoder (RGBA8888 and RGBA4444)
  round-trips through the existing decoder.

- Mods: optional override of selected DLC components from a
  `mods/` folder (off by default, `mods_enabled = false`;
  also `GSR_MODS_ENABLED`/`GSR_MODS_DIRECTORY`). Each mod is a
  subfolder with a `mod.toml` manifest (`name`, `version`,
  `description`, `priority`, `enabled`) and files under `dlc/`
  mirroring DLC relative paths (menu/title screen packages,
  icons, gamescripts); overrides win over local DLC and the
  upstream, the original DLC is never changed, and
  `ETag`/`Range` behavior matches DLC serving. Higher priority
  wins, ties are broken by folder name; conflicts are logged
  and shown in the new admin dashboard **Mods** section (full
  admin only, Czech/English, light/dark), where mods and the
  whole feature can be toggled live without a restart and the
  index reloaded, all audited. Only safe relative paths and DLC
  component extensions are allowed: config, data, database,
  towns, tokens and executables cannot be overridden, symlinks
  escaping the mods folder are ignored, and override zip
  packages are checked against zip bombs at index time. See
  `docs/mods.md`.

## v0.1.0-alpha.23 — 2026-12-30

### Added

- Registration in the game and the user dashboard now share
  one verification-code path: in-game `prog_reg` registration
  deduplicates by normalized e-mail, converts the anonymous
  device account (keeping its town) instead of creating a
  second account, and sends a code; the user dashboard signup
  form gained a code step (Czech/English, light/dark) and
  initializes the town. Codes are sent via the TSTO API
  (`sendCode` per https://tsto.app/docs) or SMTP, stored only
  as a hash with expiry (`verification_code_ttl_secs`,
  default 900) and a wrong-attempt limit
  (`verification_code_max_attempts`, default 5), and are
  single-use in both `mobile_ea_account` and user-dashboard
  login. `progreg/code` now requires the token to belong to
  the same account and returns a clear 503 instead of an
  empty 200 when no delivery is configured. For testing and
  service outages, `verification_fallback_code` (empty/off by
  default, editable and masked in the admin dashboard) is
  accepted when neither SMTP nor TSTO is configured or
  sending fails, with dashboard/log warnings, rate limits and
  audit entries that never contain the code or e-mail.
  Sensitive query parameters (e-mail, date of birth, sig,
  tokens) are redacted in request logs.

## v0.1.0-alpha.22 — 2026-12-30

### Fixed

- DLC index fallback removed: a missing versioned index
  (`DLCIndex-v4-69-5-….zip`) returns `404` with
  `Cache-Control: no-store` again like alpha.19, instead of
  serving the main index under the versioned name. The live
  alpha.21 test showed the client then never requested the
  linked index or packages and stalled before loading the
  town. Index files now carry `Cache-Control: no-cache,
  must-revalidate` so a wrong answer does not stay in the
  client cache; packages keep their day-long cache and
  `304`/`Range` behavior.

## v0.1.0-alpha.21 — 2026-12-29

### Added

- Client disconnect/crash tracking in the admin dashboard
  (**Client crashes**, admin and moderator): the server
  remembers the last requests of each game session
  (endpoint template, status, time, session length and
  client version from headers when known) and, once a
  session goes silent for `client_disconnect_idle_secs`
  (default 300), lists it as a disconnect with suspicious
  patterns – repeated 400/404/500, disconnect after a town
  load, after DLC, after a town save, a failed last
  request, and client versions with frequent disconnects
  (summary counts included). Sessions are keyed by a hash
  of the access token (tokenless DLC requests join the
  latest session from the same IP hash); tokens, IPs,
  e-mails, query strings and town content are never
  stored or shown, and path IDs are redacted. Records live
  only in memory (a restart clears them) with
  `client_disconnect_max_requests` (default 20),
  `client_disconnect_max_records` (default 200) and
  `client_disconnect_max_age_days` (default 7) caps;
  `client_disconnect_tracking_enabled = false` turns it
  off. `GET /dashboard/api/client-disconnects` is
  rate limited like other statistics endpoints; clearing
  records (`POST …/client-disconnects/clear`) is full
  admin only and audit-logged
  (`client_disconnects_clear`). A normal quit looks the
  same as a crash, so patterns are a hint, not proof.
  Czech/English in light and dark themes.

### Added

- Town version history and restore in both dashboards:
  after a town save (game client, import, currency and
  inventory/quest editors) a snapshot of the new state is
  stored in `<town>.history/` next to the town, and old
  `.bak-<time>` copies are listed as versions too. The
  overview shows time, size and save source (never town
  content) and marks the version matching the current
  town. Game saves are snapshotted at most once per
  `town_history_min_interval_secs` (default 600, imports
  and editors always, identical content is not stored
  twice); cleanup keeps `town_history_keep` versions
  (default 20) up to `town_history_max_age_days` old
  (default 30) like the `.bak` caps, and never deletes
  the current town or the newest version.
  `town_history_enabled = false` stops new snapshots while
  existing versions stay restorable. Restoring validates
  the version through the town store, backs the current
  town up as a `.bak` copy and a `pre_restore` version
  first (so a restore can be undone), writes atomically,
  is audit-logged (`town_history_restore`) and rate
  limited as a heavy dashboard endpoint (players also
  10 restores/10 min). Permissions follow the existing
  patterns: the admin list
  (`GET /dashboard/api/savefiles/town-history`) is open to
  admin and moderator, restoring
  (`POST …/savefiles/town-history/restore`) overwrites the
  whole town like an import so it is full-admin only, and
  players only ever list/restore their own town from the
  session (`GET/POST /userdash/api/town-history[/restore]`,
  any `mayhemId` in the body is ignored and a foreign
  version ID is not found). When the player is online both
  dashboards warn and the restore needs extra confirmation
  (`confirmOnline`, otherwise 409), because the game
  client may overwrite the restored town on the next save.
  Czech/English in light and dark themes.

- Inventory, quest and collection editor in both dashboards:
  add/remove buildings and characters in the town inventory
  (`inventoryItemData`), edit quests (`questData` state,
  script state and times completed, add/delete) and
  collections (`collectionItemsData` count/visual count),
  with real names from the DLC dictionaries. Unknown IDs
  need extra confirmation (`needs_confirmation`), deprecated
  IDs are flagged, and every change backs the town up
  (`.bak-<time>`) and writes it atomically through the
  validated town store, preserving unknown protobuf fields;
  `innerLandData` counts and `nextInstanceID` are kept in
  sync. Admin/moderator endpoints
  (`GET/POST /dashboard/api/savefiles/town-editor[/update]`)
  match the currency editor permissions; players only ever
  edit their own town from the session
  (`GET/POST /userdash/api/town-editor[/update]`, any
  `mayhemId` in the body is ignored). Both warn when the
  player is online, are audit-logged (`town_editor_update`),
  rate limited as heavy dashboard endpoints (players also
  30 changes/10 min) and localized Czech/English in light
  and dark themes. Note: `itemType` values for newly added
  inventory items (0 = building/decoration, 1 = character)
  are not documented in the proto file and are not yet
  verified against a real client; existing items are always
  edited in place and a backup is taken before every change.

- Game-data browser sprite previews in both dashboards:
  buildings, decorations and characters show a lazily loaded
  thumbnail (and a larger preview in the detail) through the
  existing town viewer sprite pipeline – supplied sprites in
  `town_viewer_assets_dir` first (characters under
  `characters/<internal-name>/Neutral/Neutral.webp`), then
  sprites converted directly from the operator DLC, with a
  clear placeholder when the DLC or sprite is missing or the
  DLC index is still building. Search/detail results carry
  `sprite_source`/`has_sprite` (detail: `spriteSource`/
  `hasSprite`), the new `GET …/api/gamedata/sprite` endpoint
  requires the same login as the browser (admin/moderator or
  player), is rate limited as a heavy dashboard endpoint,
  sends ETag/private browser-cache headers and never writes
  to `dlc/`. The DLC sprite index now also covers character
  sprites (idle/stand variants preferred; the cached index
  rebuilds once). Czech/English, light/dark themes. The
  detail button now passes the category key instead of the
  localized label, so details open in both languages.


- Public mode (optional, off by default): with
  `public_mode_enabled = true` the server serves a public
  dashboard at `/public` (safe data only – server name, online
  state, player counts, version and a name/level leaderboard;
  never e-mails, tokens or MayhemIds), player registration
  (`POST /public/api/register`, generic collision errors,
  honeypot, optional moderator approval via
  `public_require_approval` – pending accounts cannot log in
  to the game, appear on the leaderboard or upload a town
  until approved) and a town uploader for logged-in approved
  players (`POST /public/api/town/upload`, town validated via
  town_store, original backed up, atomic write; invalid towns
  are rejected and the original is kept). Registration, upload
  and public reads are rate limited
  (`rate_limit_public_*`, `429` + `Retry-After`), the public
  pages send the same CSP/security headers as the dashboards,
  and registrations, uploads, moderation and repairs are
  audit-logged without sensitive data. Moderation
  (`GET/POST /dashboard/api/users/moderation`, admin and
  moderator: approve/pending/block, stored in `PlayerAccess`
  and enforced only while public mode is on) and account
  repair (`POST /dashboard/api/users/repair`, full admin:
  fills in missing tokens, username, town/currency paths and
  files, never overwrites existing values or a valid town,
  reports an invalid town instead) are available in the admin
  dashboard API. With public mode off (the default) `/public`
  returns 404 and server behaviour is unchanged. See
  `docs/public-mode.md`.

### Added

- Importer from another server: `project-eden-server import
  <path>` (and the admin dashboard Backups section /
  `POST /dashboard/api/import`, full admin only, rate
  limited) imports accounts, towns, friends and avatars
  from a read-only copy of another server folder
  (`data/users.db` + `<mayhemId>/…`, schema-compatible with
  the original GameServer-Reborn) or a generic JSON export
  with base64 towns/avatars. Without `--yes` / confirmation
  it only previews: counts of accounts, towns, friends and
  avatars, conflicts with existing data and invalid items.
  A backup is created before importing, existing accounts,
  towns and avatars are never overwritten without explicit
  `--overwrite` (same MayhemId only; name/e-mail/UserId
  collisions with another account are always skipped),
  towns are validated and stored atomically via town_store,
  and tokens, sessions, access codes and passwords are
  never imported or logged. Every run is audit-logged.
  See `docs/import.md` for the export format and limits.

### Fixed

- DLC download completeness and resume: packages and the index
  now support `Range` requests (`206` with `Content-Range` and
  `Accept-Ranges: bytes`, `416` for unsatisfiable ranges), so an
  interrupted download can resume instead of restarting or
  appending a full response to a partial file. `If-Range` (ETag
  or date) guards the resume: if the package changed meanwhile,
  the whole new version is sent instead of splicing old and new
  bytes. `304` is returned only for a matching `ETag`
  (`If-Modified-Since` alone no longer yields `304`, since its
  one-second resolution could leave the client with a stale
  package replaced within the same second), and the strong ETag
  now also covers inode/ctime on Unix, so replacing a package
  with the same size and preserved mtime still invalidates it.
  DLC responses are never gzipped, keeping `Content-Length`,
  ranges and the ETag exact, and the file stream is capped at
  the declared length. A cached package whose size disagrees
  with `DLCIndex-Main.xml` is never served (the upstream is
  tried, otherwise `502` instead of a partial package), and an
  upstream download is cached (atomically, unique tmp + fsync +
  rename) only when its length matches the declared
  `Content-Length` and its size and CRC32 match the manifest;
  truncated or altered packages are neither cached nor sent.
  `dlc check` now also reports packages with neither size nor
  CRC in the manifest as `unverified` instead of counting them
  as OK.

### Added

- DLC pipeline tool `dlc build`: assembles a new DLC folder
  from a complete DLC (`--base`) plus fixed gamescripts
  (`--gamescripts`, copied to `Main/gamescripts/`) and
  textpools (`--textpools`, copied to
  `Main/textpools-<lang>/`, default `en`) into a new output
  folder (`--output`). Top-level `*.zip` files in an overlay
  folder are treated as fixed packages and copied to the
  output root. The `DLCIndex-Main.xml` manifest is
  regenerated from the actual packages (sizes and CRC32
  fixed, missing packages added, the rest of the original
  manifest preserved; a fresh manifest is created when the
  base has none), `DLCIndex-Main.zip` is written alongside,
  and the result is verified with the same completeness
  check as `dlc check`. Inputs are read-only: the output
  must be a new or empty folder outside every input, and
  symlinks in inputs are refused, so a build can never
  overwrite the source or the running DLC. No DLC data is
  added to the repository or any release.

- DLC cache headers and index fallback: DLC packages and index
  files are now served with `ETag`, `Last-Modified` and
  `Cache-Control` (packages one day, index files five minutes,
  both `must-revalidate`), and conditional requests
  (`If-None-Match`) return `304` instead of resending the file. When the client asks for a versioned
  index that is missing on the server (for example
  `DLCIndex-v4-69-5-….zip`) but a main index
  (`DLCIndex-Main.xml` / `.zip`) exists, the main index is
  served in the format the client asked for — a ZIP is
  generated from the XML index in memory and vice versa —
  instead of `404`, so the client can still download DLC.
  An exact local file always wins, and with
  `dlc_upstream_url` configured the upstream is tried first;
  the fallback only steps in after it fails.


### Added

- Built-in APK signing in pure Rust, so users do not have to
  find or install anything: APK Signature Scheme v1 (JAR
  signing), v2 and v3 with zipalign-style entry alignment, no
  Android SDK, Java, keytool or apksigner. When the user has no
  key, the patcher generates an RSA-2048 key with a self-signed
  CN=Project Eden certificate and stores it as a PKCS12 keystore
  plus a password file (owner-only), so later versions are
  signed with the same key and install over each other; the
  dashboard explains where the key lives and why to back it up,
  and signing is on by default there. Existing PKCS12 keystores
  remain supported (PBES2 PBKDF2+AES/3DES-CBC and legacy
  SHA1+3DES PBE, MAC verified), and generated keystores are
  standard PKCS12 readable by keytool and apksigner. Verified on
  the real 4.69.5 APK signed by our code with both a generated
  key and an existing keystore: `apksigner verify` passes v1,
  v2 and v3, `zipalign -c` and `dexdump` pass.

### Fixed

- APK patcher now rebuilds dex files in pure Rust instead of
  refusing when the new server address breaks `string_ids`
  ordering. Strings are re-sorted by content, type/proto/field/
  method ids are re-sorted by their new indices, and every index
  reference is rewritten (id tables, class defs, code
  instructions, debug info, annotations, encoded values, class
  data and exception handlers), with `map_list`, SHA-1 and
  Adler-32 recomputed. The dashboard patcher shares the same
  library, so it can now patch the real 4.69.5 client to an
  arbitrary server address without apktool or Java. Verified on
  the real APK: `dexdump` accepts both dex files, string ids are
  sorted, and the type/proto/field/method/class tables resolve to
  the same names as before the patch. Unsupported or corrupt dex
  structures are rejected with an explanation instead of
  producing a broken file.

## v0.1.0-alpha.19 — 2026-12-29

### Fixed

- Real client 4.69.5 town saving and telemetry: the client sends
  protobuf bodies gzip-compressed, which the original Express
  `raw()` inflated automatically but Axum `Bytes` did not, so
  `POST protoland/` was rejected with 400 (`invalid wire type
  value: 7`) and `POST trackinglog/` failed with 500. Request
  bodies are now decompressed (gzip/deflate, including magic-byte
  detection without the header) with decompressed-size limits
  before validation and saving; an invalid or corrupt body still
  returns 400 and never overwrites the existing town. The same
  decompression applies to `deleteToken`, friend events and
  `extraLandUpdate`. Telemetry never returns 500 anymore:
  undecodable `trackinglog` bodies are logged, accepted and
  discarded. `POST /mh/clienttelemetry/` with the trailing slash
  the client actually calls is now accepted instead of 404.

- Real client 4.69.5 device registration after town load:
  `POST /games/48302/devices` (and the trailing-slash variant)
  is now accepted with a JSON `{"status":"ok"}` response
  instead of returning 404. The original server has no such
  endpoint; registration data is accepted and discarded, the
  server sends no push notifications.

## v0.1.0-alpha.18 — 2026-12-29

### Fixed

- Real client 4.69.5 startup endpoints: trailing-slash variants
  of `protoWholeLandToken` (including `?force=1`), `protoland`,
  `protocurrency`, `trackinglog` and `trackingmetrics` now match
  instead of returning 404, `POST /pinEvents` telemetry is
  accepted with the OK resources response, and
  `GET /proxy/identity/pids//personas` with an empty pid returns
  an empty persona list instead of 404. DLC packages are now
  streamed in blocks with `Content-Length` instead of being read
  whole into memory, and zip/octet-stream responses are excluded
  from gzip compression so large DLC packages are not recompressed.

- APK patcher startup crash fixes found on a real device: the
  `armeabi-v7a/libscorpio.so` length-instruction offsets were
  `0x10000` too high (public rules), so the patch overwrote
  register-move instructions instead of the length immediates;
  the patcher now verifies the original length instructions at
  every offset and refuses to patch foreign code. Game, director
  and DLC addresses in the binary `AndroidManifest.xml` string
  pool are now rewritten in exact form without slash padding
  (`http://host//////`), using their length prefixes and zeroed
  slack, so client URL parsing sees the same address shape as
  the original. Dex string data must keep its exact length
  (zeroed slack fails ART verification) and string_ids must stay
  sorted by content, so dex addresses are padded with leading
  port zeros (`http://host:00000080`) and a replacement that
  would break string order is refused with an explanation
  instead of producing an APK that crashes on launch; such a
  dex needs an apktool/smali rebuild that reorders strings and
  rewrites references.
- Dashboard English translation completed and dark mode audited:
  80 previously hardcoded Czech/English UI messages (bulk actions,
  events, updates, users, security, login/setup/invite, players,
  config, SQL console, town analyzer summary, APK patcher and
  statistics) now use the shared Czech/English dictionary, game
  data categories and command placeholders are localized, and
  automated tests verify identical non-empty CS/EN keys and that
  templates only reference existing texts. Dark-mode contrast was
  fixed for links, success/danger actions, faint text, SQL
  autocomplete (it could stay white), dynamic tables/reports,
  the 2FA QR code and statistics SVG labels (invisible in light
  mode); language/theme choices keep using the existing
  `dash_lang`/`dash_theme` cookies and `auto` follows the system.

## v0.1.0-alpha.17 — 2026-12-29

### Fixed

- APK patcher verified against a real client 4.69.5 APK: the
  native DLC address uses HTTP (the patcher required HTTPS and
  refused), the `armeabi-v7a/libscorpio.so` URL offset is
  `0x2f0c08` (was `0x300c08`), and game/DLC addresses in the
  binary `AndroidManifest.xml` are UTF-16LE and are now rewritten
  with the same character count so the string pool stays valid.
  Dry-run and a real patch pass: 3 URL replacements, all four
  native libraries patched, dex header fixed, signatures removed,
  no old address left in UTF-8 or UTF-16.

### Added

- APK patcher in the admin dashboard (`/dashboard/apkpatcher`,
  full admin only): upload an APK, preview the changes (changed
  files, replacement count, native patch, warnings), confirm and
  download the patched result, optionally signed with an external
  `apksigner` (keystore path on the server, password never stored
  or logged). The dashboard and the CLI tool now share one patcher
  library (`tools/apk-patcher/src/lib.rs`). Uploads are capped at
  512 MiB, patching runs off the async threads with concurrency 1
  and a rate limit, zip bombs and path traversal in the APK are
  rejected, jobs live in `apk_patcher_temp_dir`
  (default `cache/apk-patcher`), are deleted after download and
  expire after 30 minutes, and actions are audit-logged without
  APK contents.


- Heavy dashboard endpoint limits and town `.bak` cleanup,
  following the dashboard load measurement (normal clicking
  does not slow the game, unlimited heavy calls did):
  SQL console, town analyzer, currency editor, DLC check,
  backups, town import/export, game data browser, updates
  and statistics now have per-actor rate limits plus a
  concurrency semaphore (`429`/`503` + `Retry-After`, message
  in the UI), like the town viewer guard. Town `.bak-<time>`
  copies (town import, currency editor, CLI import) are
  pruned to `town_backup_keep = 5` newest and
  `town_backup_max_age_days = 30` per player on creation and
  at startup; the newest copy and the current town are never
  deleted, `status`/`doctor` report copy count and size.
  The pre-sql/pre-vacuum full backup now runs before the
  maintenance write lock, so it no longer blocks game
  requests for seconds (measured p99 2.5 s); the lock only
  covers the SQL statement itself.


- Own Rust APK patcher in `tools/apk-patcher/`
  (`project-eden-apk-patcher`): points a user-supplied Tapped Out APK
  at a Project Eden server and DLC URL (`--server`, `--dlc`,
  `--output`, `--dry-run`/`--check`, Czech and English help). It
  rewrites the known game/director/DLC addresses (same-length padded
  replacement in binary files, direct replacement in text files),
  fixes dex header checksums, patches the four known `libscorpio`
  builds by SHA-256 fingerprint (rules based on the MIT licensed
  d-fens/tstoapkpatcher, original implementation), rejects unknown
  native builds instead of patching blindly, strips the old signature
  and reports every change. Signing is optional via an external
  `apksigner`/`zipalign` from Android SDK build-tools (`--sign`,
  keystore password only via environment); nothing is downloaded and
  the input APK is never overwritten. The standalone CLI binary is
  not in the release packages (build it with cargo, see
  `docs/apk-patcher.md`); patching from the admin dashboard is part
  of the server. Verified against a real 4.69.5 APK (see Fixed
  above); installing and running the patched client end-to-end is
  not yet verified.

- Command and resilience bundle: one command registry
  (`src/commands.rs`) drives CLI `--help`/`help` (Czech and
  English), shell completions for bash/zsh/fish/PowerShell
  (`completions <shell>|install`, own generator, no new
  dependency) and the new admin dashboard **Commands** page
  with search and copy buttons. SQL console autocomplete
  suggests keywords, tables and columns from the live schema
  (admin-only completions API, keyboard navigation, no CDN).
  New commands: `status`, `doctor`, `config validate|show`
  (secrets masked), `backup create|list|verify`,
  `user list|search|ban|unban`, `town export|import`
  (preview without `--yes`, backup plus validated atomic
  import with it), `dlc index`, `update check`, `logs tail`,
  `crash list|show|dump` and `event list|schedule`.
  Destructive commands require `--yes` and back up first.
- Autorestart watchdog in the Windows launcher and
  `start-ubuntu.sh` (systemd/Docker keep their restart
  policies): exponential backoff, attempt cap, stable-run
  reset, clean exit stops, intentional dashboard/auto-updater
  restart uses exit code 75 and does not count as a crash.
  Crash logs (panic, startup/runtime error, watchdog-recorded
  unexpected termination) with time, version, reason and
  backtrace, secret redaction and rotation, visible in the
  admin dashboard. Optional diagnostic memory dump, off by
  default, local JSON state snapshot without secrets with
  size/count limits; a full process dump is deliberately not
  implemented without unsafe code or external tools.

### Changed

- Documentation split: root README files are now operator/player
  guides (installation, client patching, configuration, dashboard
  management, features, troubleshooting), while technical and
  developer documentation moved to `docs/` (architecture, protocol
  compatibility, data formats, DLC dictionaries, town viewer
  internals, security, development, CI/releases) with a dashboard
  guide using fresh screenshots from a synthetic test server. The
  GitHub Wiki is prepared as a landing page linking into `docs/`.

## v0.1.0-alpha.16 — 2026-12-29

### Added

- Town viewer safeguards for actively played towns: layout
  cache keyed by town byte fingerprint plus catalog/DLC
  index version (LRU, 32 MiB cap, hit/miss metrics),
  layout generation off the async threads and limited by a
  semaphore (503 + `Retry-After` when busy, cache hits need
  no permit), viewing rate limits (player 60/min, admin
  180/min, 429 + `Retry-After`), snapshot version in the
  API (`snapshotAtMs`, `snapshotId`, `snapshotBytes`,
  `layoutCache`) with "state as of HH:MM:SS" and a manual
  Refresh button in the UI (no automatic live redraw),
  friends' town summaries cached by file mtime+size, and
  supplied-sprite source checks cached briefly instead of
  stat-ing hundreds of files per request. Concurrent
  save/view consistency is covered by a deterministic test.

- Town viewer in both dashboards (admin *Town viewer* page
  with player picker, user dashboard *Town viewer* with a
  picker for the player's own town and accepted friends'
  towns – accepted in either direction, pending invitations
  expose nothing, server-side permission check per request,
  403 for strangers, 401 logged out, no e-mails in the town
  list, and viewing records no in-game `FriendVisits` visit
  or audit entry): own
  isometric canvas renderer with pan/zoom/pinch, building
  search and click detail, label/road/decoration/snow
  toggles and view reset. Sprites come from the operator's
  `town_viewer_assets_dir` (default `assets/town-viewer`,
  `sprite_catalog.json` + `buildings/…` images in the
  normal-server layout, catalog reloads on change, sprite
  serving with path-traversal protection, ETag and cache
  headers); without assets it draws schematically.
  Packages contain only an empty `assets/town-viewer/`
  folder with a README. Sprites can also be loaded
  directly from the operator's DLC: complete DLC in
  `dlc_directory` is enough, packages (Game/Menu/
  BuildDecoGame, nested zip entry `1`) are indexed lazily
  in the background with limits and a fingerprinted index
  cache in `town_viewer_cache_dir` (default
  `cache/town-viewer`, nothing is written into `dlc/`),
  sprites are found by BSv2 name from the gamescripts
  (`src/sprite_names.rs`, generated by
  `tools/generate_sprite_names.py`, 3,420 mapped ids)
  including snow/flipped variants with neutral/flip
  fallbacks, `.rgb` (RGBA4444/RGBA8888) is decoded and the
  first `.bcell` frame composed by a built-in decoder to
  PNG with a disk cache, and a synthetic catalog is built
  when no catalog is supplied. Source priority is supplied
  sprites, then DLC, then schematic; the UI/API report the
  source and indexing state. Disable with
  `town_viewer_dlc_enabled = false`.

- DLC data quick wins: real display names from the English
  textpool for currencies/buildings/characters/jobs/quests
  (451/548 currencies, 3,153/3,449 buildings, 896/1,025
  characters, 16,477/18,927 jobs, 3,855/13,652 quests;
  humanized internal name as fallback), unknown/deprecated
  ID and over-maximum findings in the town analyzer,
  currency maximum enforcement in the currency editor
  (extra confirmation above the DLC cap, API
  `needs_confirmation`), a historical event catalog
  (146 presets with acts) for event scheduling, a read-only
  game data browser in both dashboards (search by ID/name,
  details from `src/game_data.rs` generated by
  `tools/generate_game_data.py`), and a DLC completeness
  check against `DLCIndex-Main.xml` (admin dashboard *DLC*
  page, `GET /dashboard/api/dlc/check` and
  `project-eden-server dlc check` CLI). Generators gained
  `--textpool-dir`; dictionaries carry `deprecated` flags
  and currency `maximum` caps.

- Building/character/job/quest names from DLC data: the
  town analyzer (dashboard panel, API and `town analyze`
  CLI) now shows named overviews – most common building
  types (top 20 + summary of the rest), characters
  (top 50), active jobs with their character and building
  (top 50), and quests by state (top 50), always with name
  and ID (for example *Chain Fence (1002)*, *Homer (3)*);
  unknown IDs stay *Type <id>* / *ID <id>*, and a summary
  reports named-type coverage
  (buildings/characters/jobs/quests). The dictionaries
  (`src/game_names.rs`: 3,449 buildings/decorations, 1,025
  characters, 18,927 jobs, 13,652 quests) are generated by
  `tools/generate_game_names.py` from the gamescripts of
  Project-Springfield/Project-Springfield-DLC (commit
  `d78e8af`, MIT license) as compact static tables with
  binary search and no new dependency. The analysis API
  gained backwards-compatible fields (`top_buildings`,
  `top_characters`, `active_jobs`, `named_quests`,
  `other_*`, `named_*_types`, `character_types`,
  `job_types`, `quest_types`).

- Currency names from DLC data: special/event currencies
  now show a human name next to the numeric type (for
  example *Real Estate Value (105000)*) in the currency
  editor of both dashboards, in the town analyzer
  (dashboard and `town analyze` CLI, which now lists the
  town's special currencies with amounts), and the editor
  suggests known types when adding a new one. The
  dictionary of 548 currencies (`src/currency_names.rs`)
  is generated by `tools/generate_currency_names.py` from
  the `*spendables*.xml` gamescripts of
  Project-Springfield/Project-Springfield-DLC (commit
  `d78e8af`, MIT license); unknown types stay *Type <id>*.
  Balances/analysis APIs gained backwards-compatible
  `name`/`internalName` fields.

- Currency editor in both dashboards, always enabled (no
  configuration switch). Admin dashboard (Saved towns →
  Currency editor, moderators included like set-donuts) and
  the user dashboard (Currencies section, own account only,
  taken from the login session) can set/add/subtract donuts,
  in-game money (`userData.money`) and special/event
  currencies (`spendablesData`), including adding/removing
  special currency types with `nextTime`. Donuts keep going
  through `donuts.txt` with `.currency` sync (set also writes
  `total_awarded`, add increases both, subtract lowers only
  the balance). Money/special currencies are patched in the
  town file preserving unknown protobuf fields, with a
  `<file>.bak-<time>` backup before the atomic validated
  write and town-cache update. Every change is audit-logged
  (actor, player, currency/type, operation, old/new value);
  user edits are rate limited (30 per 10 minutes). The editor
  warns when the player is online, because the game client
  may overwrite money/special currencies on the next town
  save; without a town only donuts can be edited.

- **Analyzátor města a bezpečné ukládání města**: v sekci
  Uložená města přibylo tlačítko Analyzovat město (admin
  i moderátor) – úroveň, peníze, počty budov/postav/jobů/
  questů a dalších částí, rozpad velikosti podle top-level
  částí LandMessage a zdravotní kontroly (počty v hlavičce
  vs skutečnost, duplicitní instance ID, reference jobů,
  nextInstanceID, landBlocks, terén). Stejná analýza
  v terminálu: `project-eden-server town analyze <cesta>`
  nebo `town analyze --player <mayhemId>` (jen čtení).
  Ukládání města (herní klient, import, reset timerů,
  inicializace hráče) je nově validované a atomické
  (tmp soubor + fsync + rename): poškozený/usknutý/příliš
  velký upload (limit 10 MiB) se odmítne a poslední dobré
  město zůstane beze změny, prázdné tělo existující město
  nepřepíše (přijme se jen pro nového hráče), raw bajty se
  ukládají beze změny. Metrika odmítnutých uložení
  `town_save_rejected_total`.

- **Správa databáze a plná SQL konzole**: nová sekce
  Databáze v admin dashboardu (`/dashboard/database`, jen
  role `admin`) s přehledem `users.db`, schématem tabulek,
  stránkováním řádků s maskováním citlivých sloupců,
  SQL konzolí (jeden příkaz, i INSERT/UPDATE/DELETE/DDL)
  a údržbou (integrity, WAL checkpoint, ANALYZE, VACUUM).
  Pojistky: záloha `pre-sql` před každým zápisem, potvrzení
  destruktivních příkazů, limit 500 řádků a timeout 10 s,
  audit každé operace bez SQL literálů, zápisy pod
  maintenance zámkem. Stejná správa v terminálu:
  `project-eden-server db status|tables|schema|rows|query|
  integrity|checkpoint|analyze|vacuum|backup|help`
  (destruktivní jen s `--yes`, záloha před zápisem).
  rusqlite nově s feature `hooks` (progress handler pro
  timeout konzole), žádná nová závislost.

- **LRU cache měst v paměti**: opakované načítání města
  (GET protoland vlastní i přátel, friendData, žebříček,
  export, inspectLand) nově jde přes LRU cache v paměti
  s konfigurovatelným limitem (`town_cache_mb`, výchozí
  64 MiB, 0 = vypnuto, env `GSR_TOWN_CACHE_MB`). Disk
  zůstává zdrojem pravdy: uložení, import i reset timerů
  zapisují vždy nejdřív na disk a pak aktualizují cache
  (write-through), ruční editace town souboru se pozná
  podle mtime/velikosti, smazání účtu/města položku
  invaliduje, po obnově zálohy se cache celá vyčistí
  a zálohy i kontrola integrity čtou dál z disku.
  Metriky hit/miss/entries/bytes v `/metrics`. Vlastní
  implementace bez nové závislosti.

## v0.1.0-alpha.15 — 2026-12-25

- **Dávka 4 – SBOM a atestace release**: release workflow nově
  ke každému vydání přikládá SBOM soubory
  `sbom-server.cdx.json` a `sbom-launcher.cdx.json` (CycloneDX
  seznam závislostí přes `cargo-cyclonedx`), zahrnuje je do
  `SHA256SUMS.txt` a balíčky i SBOM opatřuje GitHub atestací
  původu (`actions/attest-build-provenance`); ověření:
  `gh attestation verify <soubor> -R markvart68-source/Project-Eden`.
  Mimalloc jako globální alokátor změřen a **nenasazen**:
  propustnost `/health` stejná v rámci šumu (~4 200 req/s),
  ale RSS po startu ~22–23 MB místo ~15 MB a binárka o ~0,5 MB
  větší – pro malý server se nevyplatí. PGO posouzeno a odloženo:
  dvoufázový build s profdata v release workflow (vč. Windows)
  je složitý a ověřitelný až při vydání; přínos u I/O-bound
  serveru nejistý.

- **Dávka 3 – toolchain a kvalita kódu**: `rust-toolchain.toml`
  pinuje Rust 1.100.1 pro lokální vývoj i CI (platí i pro
  launcher; Docker image soubor nekopíruje a používá Rust
  z `rust:1-slim-trixie`), tokio už nepoužívá features `full`,
  jen reálně potřebné (`fs`, `io-util`, `macros`, `net`,
  `rt-multi-thread`, `signal`, `sync`, `time`), a CI navíc
  pouští clippy `pedantic` + `nursery` jen jako warn
  (hlučné dokumentační linty povolené, CI neshodí).
  Triviální pedantic nálezy opraveny, chování beze změny.

- **Bezpečnostní dávka 2**: server i launcher mají
  `#![forbid(unsafe_code)]` (jediné unsafe `set_var` ve
  firewallu nahrazeno předáním `GSR_FIREWALL_DONE` jen
  restartovanému procesu), dashboardy posílají bezpečnostní
  hlavičky (CSP zakazující externí zdroje a vkládání do
  rámu, `nosniff`, `Referrer-Policy`, `Permissions-Policy`;
  herní API bez nich) a hesla/kódy/TOTP secret se v paměti
  drží jako `Zeroizing` a po použití přepíšou; Debug výpis
  konfigurace tajemství rediguje.

- **Bezpečnostní kontroly v CI**: nový job `cargo audit` +
  `cargo deny check` (pravidla v `deny.toml` – zranitelnosti,
  licence, jen crates.io) + `cargo machete` pro server i launcher,
  Dependabot pro týdenní aktualizace závislostí a GitHub Actions
  pinované na plné SHA. Jediný nález: neudržovaný `basic-toml`
  jako tranzitivní závislost askama (jen build-time), zdokumentovaná
  výjimka v `deny.toml`.

## v0.1.0-alpha.14 — 2026-12-25

- **Kontrola integrity při startu**: po startu na pozadí
  ověří databázi (`PRAGMA integrity_check`, samostatné
  read-only spojení) a parsovatelnost town souborů
  `data/<mayhemId>/*.land`; výsledek v barevné konzoli
  (OK zeleně, poškozené město žlutě, problém databáze
  červeně). Start neblokuje, nic nemaže/neopravuje, server
  kvůli nálezu nespadne. Vypnutí:
  `integrity_check_on_start = false` /
  `GSR_INTEGRITY_CHECK_ON_START=false`.

## v0.1.0-alpha.13 — 2026-12-25

- **Oprava Docker buildu**: Dockerfile nově kopíruje
  `launcher/assets/donut.ico.b64`, kterou server `build.rs` od
  alpha.11 potřebuje pro ikonu Windows exe; bez ní image
  nešla sestavit.

- **Automatické ověření balíčků v CI/release**: po zabalení se
  archiv zkontroluje skriptem `.github/scripts/verify_package.py` –
  musí obsahovat všechny očekávané soubory (server, na Windows i
  launcher `Project-Eden.exe`, start skripty, `configs/`,
  `directions/`, `dlc/README.txt`, `data/README.txt`,
  `config.example.toml`, README, CHANGELOG, LICENSE; na Ubuntu i
  systemd službu), nesmí obsahovat položky lišící se jen velikostí
  písmen (na Windows by se přepsaly – bug z alpha.9) ani zakázané
  soubory (`config.toml`, `data/users.db`, `latest.log`, `*.old`).
  Následuje smoke test: balíček se rozbalí do čistého adresáře,
  server se spustí na nestandardním portu, ověří se `GET /health`
  a vytvoření `config.toml`, `data/` a `dlc/`. V release workflow
  běží ověření pro oba balíčky před nahráním assetů, v CI při
  každém pushi self-test ověření (syntetické archivy) a ověření
  Ubuntu balíčku.

## v0.1.0-alpha.12 — 2026-12-24

- **Barevná konzole**: řádky živé konzole v dashboardu i
  terminálového výstupu serveru jsou barevné podle kategorie –
  zelená = běžné zprávy, které lze ignorovat, žlutá =
  varování, modrá = přátelé, červená = chyby a selhání,
  bílá = ostatní (debug/trace, ve světlém režimu tmavý
  ekvivalent). Priorita error > warn > friends > info.
  Nad konzolí je legenda barev a filtr „Jen přátelé“; SSE
  payload nově nese pole `category`. Terminál barví jen na
  TTY a respektuje `NO_COLOR`, `latest.log` i JSON výstup
  zůstávají bez barev.

## v0.1.0-alpha.11 — 2026-12-24

- **Windows Firewall se nastaví sám**: při spuštění přes launcher
  i přímo `project-eden-server.exe` se zkontroluje příchozí TCP
  pravidlo „Project Eden (<port>)“ pro `listen_port` (a
  `https_port` při zapnutém HTTPS) a když chybí, přidá se přes
  `netsh`, bez práv správce s jedním UAC dotazem. Odmítnutí
  start neblokuje, existující pravidlo = žádný dotaz. Vypnout
  jde `windows_firewall = false` v configu nebo
  `GSR_NO_FIREWALL=1`; jako služba se přeskočí.
- **Donut ikona i v server exe**: `project-eden-server.exe` dřív
  žádnou ikonu neměl (měla ji jen launcher `Project-Eden.exe`),
  takže se ukazovala generická Windows ikona. Teď mají donut
  ikonu i verzi oba exe.
- **Dashboard se otevírá spolehlivě**: launcher dřív čekal fixní
  2 s a otevíral přes `cmd /C start`, takže při pomalém startu
  naskočila chybová stránka, případně se neotevřelo nic. Teď
  čeká, až server odpoví na `/health` (max 30 s), otevírá přes
  `rundll32` a port bere z `config.toml` místo natvrdo 4242.

## v0.1.0-alpha.10 — 2026-12-24

- Oprava Windows balíčku: server se teď jmenuje
  `project-eden-server.exe`, protože `project-eden.exe` se na
  Windows (nerozlišuje velikost písmen) přepisoval s launcherem
  `Project-Eden.exe` a v balíčku tak donut launcher chyběl.
  Balíček nově obsahuje oba exe; launcher, skripty i autoupdater
  nový název znají a staré názvy berou jako fallback. Na Linuxu
  se binárka jmenuje `project-eden-server`.

## v0.1.0-alpha.9 — 2026-12-24

- Složka `data/` je teď v repozitáři i v balíčcích stejně jako
  `dlc/` (s `data/README.txt` česky i anglicky), takže je hned po
  rozbalení vidět, kam server ukládá `users.db` a složky hráčů.
  Server si ji dál vytváří sám při prvním startu, pokud chybí.

## v0.1.0-alpha.8 — 2026-12-24

- **Anglická verze README** (`README.en.md`) jako plné zrcadlo
  českého README s přepínačem jazyků nahoře; anglické komentáře
  přidané i do `config.example.toml` a `dlc/README.txt`.
- **Discord aplikace je vestavěná v projektu**: ID oficiální
  aplikace Project Eden (1585536383026466908) i text aktivity
  „Hosting Project Eden TSTO server by Avariss“ jsou
  hardcodované natvrdo, takže pro Rich Presence stačí zapnout
  `discord_presence_enabled = true` – jediný přepínač,
  provozovatel nemusí zakládat vlastní aplikaci ani nic
  dalšího nastavovat. Staré klíče `discord_app_id` a
  `discord_presence_text` v konfiguraci se ignorují. Funkce
  zůstává výchozí vypnutá.
- Oprava hlavičky user dashboardu: po nahrání avataru se už
  vedle něj neukazuje i kolečko s počátečním písmenem jména
  (CSS `.ud-avatar` přebíjelo atribut `hidden`). Ukázky
  v README jsou pořízené znovu v tmavém režimu a s avatary
  demo hráčů.

## v0.1.0-alpha.7 — 2026-12-24

- **Avatary hráčů** i pro hru: hráč si v user dashboardu
  (sekce Účet) nahraje vlastní obrázek (PNG/JPEG/WebP podle
  magic bytes, max. 1 MB) do `data/<mayhemId>/avatar.<ext>`
  (zálohy ho vezmou automaticky), může ho smazat a vidí
  náhled. Server avatar servíruje na `GET /avatar/<mayhemId>`
  (bez vlastního obrázku výchozí SVG s iniciálou, takže hra
  ani dashboard neukážou rozbitý obrázek) a ukazuje ho
  v hlavičce user dashboardu, žebříčku, přátelích a admin
  správě hráčů (Hráči i Uživatelé). Hernímu klientovi se
  adresa avatar služby přepisuje na tento server
  (`<server>/avatar`) v directions (`avatars.url`)
  i ClientConfig (`OriginAvatarsUrl`) místo EA Origin, kde
  naši hráči neexistují; neznámý tvar cesty pod `/avatar/`
  se zaloguje a ID hráče se z ní zkusí vytáhnout, takže při
  reálném testu s klientem uvidíme v konzoli přesný formát.
  Vypnout jde přes `avatars_enabled = false` (pak endpoint
  vrací 404 a adresy zůstanou původní Origin URL).

## v0.1.0-alpha.6 — 2026-12-24

- **Předělaný user dashboard** (`/userdash` včetně přihlášení
  a registrace): místo textu přes celostránkový obrázek pozadí
  jsou sekce v kartách s pevným pozadím ve stylu admin
  dashboardu (hlavička s uživatelem – obrázek jen jako banner
  s překryvem, Účet, Moje město s exportem/importem, Žebříček,
  Přátelé a vizuálně oddělená nebezpečná zóna se smazáním
  účtu). Čeština/angličtina a světlý/tmavý režim přes stejné
  cookies `dash_lang` / `dash_theme` a přepínače jako admin
  dashboard, mobilně responzivní. Funkce, formuláře, endpointy
  i názvy polí beze změny.

## v0.1.0-alpha.5 — 2026-12-24

- **Živá konzole** v admin dashboardu (`/dashboard/console`):
  živý stream log řádků přes SSE
  (`GET /dashboard/api/console/stream`, jen přihlášený účet
  dashboardu) z tracing layeru – při připojení posledních
  500 řádků z ring bufferu, pak nové řádky v reálném čase.
  Filtr podle úrovně (chyby / varování a chyby / info
  a výše), hledání v textu, pauza s počtem čekajících
  řádků, automatické posouvání (ruční odscrollování ho
  vypne) a vymazání zobrazení jen v prohlížeči. Bez
  příkazového vstupu. Čeština/angličtina a světlý/tmavý
  režim jako zbytek dashboardu, mobilně responzivní.
  Pomalý klient o řádky přijde a dostane hlášku
  o vynechání – logování ani server nikdy neblokuje.

## v0.1.0-alpha.4 — 2026-12-24

- **Přejmenování na Project Eden** (původně GameServer-Reborn-Rust):
  binárka `project-eden`, launcher `Project-Eden.exe`, balíčky
  `Project-Eden-<verze>-...`, repozitář `markvart68-source/Project-Eden`.
  Config klíče, `GSR_*` env proměnné i datové formáty zůstávají
  kompatibilní; autoupdater zvládne i staré názvy binárek/balíčků.

- Discord Rich Presence (volitelné, výchozí vypnuto):
  `discord_presence_enabled = true` + `discord_app_id` (ID
  vlastní aplikace z Discord Developer Portal, její název se
  ukáže jako název aktivity) nastaví přes lokální Discord IPC
  (unix socket `discord-ipc-0..9`, Windows named pipe) aktivitu
  v Discord klientovi na stejném počítači – `details` z
  `discord_presence_text` (výchozí „Hosting Project Eden TSTO
  server by Avariss“), `state` = počet online hráčů a verze
  serveru, aktualizace každých 30 s a při změně počtu hráčů,
  reconnect s rostoucím odstupem. Protokol je implementovaný
  ručně bez nové závislosti; neběžící Discord ani špatné app ID
  server nikdy neshodí ani nezpomalí, jen se zaloguje bez spamu.

- Více účtů admin dashboardu s rolemi: `admin` smí vše,
  `moderator` jen čtení a bezpečné akce (ban/whitelist,
  donuty, reset timerů, event a jeho plánování, vytvoření
  zálohy, vlastní heslo/2FA) – konfigurace, restore/mazání,
  hromadné akce, start/stop/restart, aktualizace a správa
  účtů vrací moderátorovi 403 (vynuceno na serveru, menu
  a tlačítka se mu navíc skryjí). Stávající účet se aditivní
  migrací `AdminAccount` stane prvním adminem (heslo i 2FA
  beze změny). Admin přidává účty v Zabezpečení pozvánkou
  s jednorázovým odkazem `/dashboard/invite?token=…`
  (platnost 7 dní, v DB jen SHA-256 hash tokenu), heslo si
  pozvaný nastaví sám; tamtéž mění role a odebírá účty
  (vlastní roli/účet změnit nelze, posledního admina nelze
  degradovat ani smazat, změny platí okamžitě i pro
  existující session). 2FA i heslo per účet, `x-admin-key`
  má práva plného admina, audit log nově nese aktéra i roli
  (včetně pozvánek a změn účtů). Setup funguje dál jen bez
  jakéhokoli účtu; `admin_reset = true` při startu smaže
  všechny účty a nabídne nový setup.

- Volitelné HTTPS (výchozí vypnuto, HTTP pro herního klienta
  beze změny): `https_enabled = true` přidá druhý TLS listener
  (rustls) na `https_port` (výchozí 8443, musí se lišit od
  `listen_port`) se stejnými routami, HTTP běží dál.
  Certifikát a klíč v PEM přes `https_cert_path` /
  `https_key_path` (i přes `GSR_HTTPS_*` prostředí); chybějící
  nebo neplatný certifikát/klíč = srozumitelná chyba při
  startu, žádný tichý fallback na HTTP. Cookies dashboardů
  (`adminSession`, `adminPending2fa`, `userToken`) mají při
  zapnutém HTTPS příznak `Secure`, bez HTTPS jako dosud.
  V Dockeru stačí odkomentovat port 8443 a mount certifikátů
  v `docker-compose.yml`.

- Zálohy mimo server (volitelné, výchozí vypnuto):
  `backup_remote_type = "webdav"` nahraje po vytvoření lokální
  zálohy (ruční, automatická i pre-update) kopii `.zip` +
  `.json` asynchronně a best-effort na WebDAV
  (`backup_remote_url`/`_user`/`_password`/`_directory`,
  heslo maskované v config API a zadatelné přes
  `GSR_BACKUP_REMOTE_PASSWORD`, chybějící vzdálený adresář se
  zkusí vytvořit přes MKCOL). Selhání uploadu lokální zálohu
  ani běh serveru neovlivní – log, audit
  (`backup_remote_upload`/`_failed`, lokální selhání
  `backup_failed`) a metrika `backup_remote_uploads_total`.
  SFTP záměrně nepodporováno (nová těžká závislost + správa
  host klíčů; WebDAV přes stávající reqwest stačí). Při
  nastaveném `backup_alert_email` a zapnutém SMTP server při
  selhání zálohy (lokální i uploadu) pošle upozornění
  e-mailem; výchozí prázdné = neposílat.

- Pohodlí dashboardu: čeština/angličtina v admin dashboardu
  (přepínač v menu, cookie `dash_lang`, výchozí čeština;
  přeložené menu, nadpisy, tlačítka, hlavní popisky a úvodní
  texty všech admin stránek včetně login/setup, průvodce
  prvním spuštěním a hlavní dynamická tlačítka v tabulkách;
  odpovědi API, názvy config klíčů, obsah logů/auditu a některé
  JS hlášky zůstávají nepřeložené) a světlý/tmavý režim
  (přepínač, cookie `dash_theme`, CSS proměnné; výchozí
  automaticky podle `prefers-color-scheme`). Import města
  z originálu jedním kliknutím v sekci Uložená města
  u vybraného hráče (i v user dashboardu pro vlastní město)
  s návodem: soubor `.land` se před uložením ověří jako platný
  `LandMessage` (max. 50 MiB, neplatný se odmítne a původní
  město zůstane), původní město se zálohuje vedle něj jako
  `<soubor>.bak-<čas>` a zápis je atomický.

- Hráči: uvítací donuty (`welcome_donuts`, výchozí `0` =
  vypnuto; jednou při vytvoření účtu přes connect i userdash
  signup, navíc ke `starting_donuts`, přes `currency_store`),
  denní odměna (`daily_reward_donuts`, výchozí `0` = vypnuto;
  za první přihlášení v daný den UTC do hry i user
  dashboardu, opakované přihlášení nezdvojí) a žebříček
  hráčů v user dashboardu (`leaderboard_enabled`, výchozí
  zapnuto; API `GET /userdash/api/leaderboard` jen pro
  přihlášené, top 50, jen jméno + úroveň z land dat
  `userData.level`/`friendData.level`, bez landu zástupná
  úroveň 1, žádné e-maily/MayhemId). Evidence odměn je
  v nové aditivní tabulce `PlayerRewards` v `users.db`
  (kompatibilní se staršími databázemi); připsání je
  best-effort a nikdy neblokuje přihlášení ani vytvoření
  účtu.

- Plánování eventů od–do v dashboardu **Event**
  (`/dashboard/event`, API `GET|POST /dashboard/api/event/schedules`,
  `POST .../event/schedules/delete` a `.../toggle`, jen admin):
  plán (event + okno začátek–konec) se ukládá do tabulky
  `EventSchedule` v `users.db` a přežije restart. Server okno
  každých 30 s kontroluje, v okně automaticky zapne naplánovaný
  herní čas a po skončení obnoví ručně nastavený čas – ruční
  event funguje jako dosud, aktivní plán má jen přednost
  (`event/get` a `event/set` nově vrací `manualLobbyTime`,
  `activeScheduleId`, `overridden`). Při překryvu vyhrává plán
  s nejpozdějším začátkem; vypnutí/smazání aktivního plánu hned
  obnoví ruční čas. Vytvoření/přepnutí/smazání i automatické
  zapnutí/vypnutí (actor `system`) se zapisuje do audit logu.
- Statistiky v dashboardu **Statistiky** (`/dashboard/stats`,
  API `GET /dashboard/api/stats?days=14|30`, jen admin): denní
  aktivní hráči (různí hráči s úspěšným přihlášením, z tabulky
  `PlayerLogins`) a nové účty za posledních 14/30 dní jako
  jednoduché SVG sloupcové grafy generované na serveru bez JS
  knihoven, plus souhrny. Nové účty se počítají z nového sloupce
  `UserData.CreatedAt` (plní se při vytvoření účtu; starší účty
  bez data vzniku se nepočítají a stránka to poznamená).
  Dny jsou v UTC.

- TSTO integrace ověřena proti dokumentaci tsto.app: sendCode
  posílá i parametr `username`, endpoint je `https://tsto.app`
  (dřív `api.tsto.app`), API klíč se nikdy neloguje. Nově
  tlačítko „Ověřit TSTO klíč“ v dashboardu (handshake, jen
  admin, cache 5 min) a wipeNotice e-mail při smazání účtu
  (`tsto_wipe_notice_enabled`, výchozí zapnuto s TSTO API,
  best-effort). Tvrdý ban: banovaný hráč nesmí volat ani
  herní API s dříve vydaným tokenem (403).

- Hromadné admin akce (dashboard **Hromadné akce**
  `/dashboard/bulk`, API `/dashboard/api/bulk/donuts`
  a `/dashboard/api/bulk/reset-timers`, jen admin, audit log):
  přidat/odebrat/nastavit donuty všem hráčům, nebo vybraným
  (seznam MayhemId), a reset denních friend timerů všem/
  vybraným. Donuty jdou přes `currency_store` (`donuts.txt`
  je zdroj pravdy). Akce vyžaduje potvrzení (`confirm: true`),
  validuje vstupy a výsledek hlásí, kolika hráčů se dotkla
  a u kterých selhala (částečné chyby ostatní nezastaví).
- Ban a whitelist hráčů (tabulka `PlayerAccess` v `users.db`,
  dashboard Users): ban s povinným důvodem ukončí session
  hráče a connect login (`/connect/auth`, `/connect/token`
  i `tokeninfo`) mu vrací 403 s důvodem, dokud admin ban
  nezruší. Whitelist režim `whitelist_enabled` v configu
  (výchozí `false` = přihlášení beze změny; `true` = do hry
  se přihlásí jen hráči na whitelistu, příznak jde nastavit
  předem). Nový anonymní účet při zapnutém whitelistu vznikne,
  ale nepřihlásí se, dokud ho admin na whitelist nepřidá.
- Přehled přihlášení hráčů (tabulka `PlayerLogins`, dashboard
  **Přihlášení** `/dashboard/logins`, API
  `GET /dashboard/api/logins?limit=200&mayhemId=...`, jen
  admin): kdy, kdo (MayhemId/UserId/jméno), IP pokud je známá
  (`x-forwarded-for`, jinak adresa spojení), metoda
  (connect auth/token) a výsledek (`ok` / `banned` /
  `not_whitelisted`), s filtrem podle hráče. Bez tokenů
  a hesel; drží se posledních 10 000 záznamů.

- Veřejná status stránka `/status` (JSON na `/status.json` nebo
  `/status?format=json`): název serveru (`server_name`
  v configu), online/offline stav, počet připojených hráčů,
  verze a uptime. Bez citlivých dat a bez dotazu do databáze.
  Vypnutí přes `status_page_enabled = false` (endpoint pak
  vrací 404); výchozí je zapnuto. Vypnutý server (dashboard
  Stop) stránka nahlásí jako offline.
- Průvodce prvním spuštěním v admin dashboardu: checklist na
  hlavní stránce (General) – admin účet vytvořen, SMTP/TSTO
  nastaveno, DLC složka existuje a obsahuje soubory, zálohy
  zapnuté a poslední záloha proběhla, autoupdate režim/kanál.
  U nesplněných položek je návod a odkaz na příslušnou sekci;
  po splnění všeho se zobrazí jen potvrzení, že je hotovo.
- Rate limiting herního API a ověřovacích kódů (konfigurovatelné
  v `config.toml`, 0 = vypnuto): herní API max. 600 requestů/min
  na IP (`rate_limit_game_per_minute`, vysoko nad běžným hraním),
  odesílání ověřovacích kódů (progreg/code + userdash sendCode)
  max. 5 kódů/10 min na e-mail a 20/10 min na IP
  (`rate_limit_code_email_per_10_minutes`,
  `rate_limit_code_ip_per_10_minutes`). Při překročení 429
  s `Retry-After`. Dashboard, DLC stahování ani `/health`
  se neomezují.
- Audit log admin akcí: tabulka `AdminAuditLog` v `users.db`
  (kdo – e-mail admina nebo `x-admin-key`, co, kdy, detail bez
  citlivých dat; drží se posledních 10 000 záznamů). Loguje se
  setup/login/logout, změna hesla a 2FA, změny konfigurace
  (jen názvy klíčů), start/stop/restart, zálohy
  (create/delete/restore), update check/apply, uživatelské
  akce (úprava, mazání, donuty, reset timerů, savefiles)
  a změny eventu. Zobrazení v dashboardu v sekci Audit log
  (`/dashboard/audit`, API `/dashboard/api/audit`).
- Přihlášení do admin dashboardu e-mailem a heslem místo
  `admin_key`: setup admin účtu při prvním spuštění (heslo jen
  jako argon2id hash v `users.db`), volitelné dvoufázové ověření
  TOTP (QR kód, secret, 8 jednorázových záložních kódů), změna
  hesla a správa 2FA v sekci Zabezpečení, rate limiting
  přihlášení (zámek IP i e-mailu po 5 neúspěších).
  `admin_key` zůstává jen pro API hlavičku `x-admin-key`;
  nouzový reset účtu přes `admin_reset = true` v configu.
- Autoupdater: kontrola nové verze na GitHubu jednou po spuštění
  serveru (ne periodicky). Režimy `auto_update = "off" | "check" |
  "auto"` (výchozí `check` – jen upozornění v logu a dashboardu),
  kanály `update_channel = "stable" | "alpha"`. Repozitář je
  veřejný, takže žádný GitHub token není potřeba. Režim `auto`
  stáhne balíček, ověří SHA256, zálohuje data, nahradí binárku
  a restartuje server; v Dockeru se chová jako `check`.
  Ruční kontrola a aktualizace v admin dashboardu (General).

## v0.1.0-alpha.3 — 2026-12-24

- Donuty v editovatelném `data/<mayhemId>/donuts.txt`
  (klíč=hodnota): ruční úprava `balance` se projeví bez restartu,
  `.currency` protobuf se dál udržuje synchronizovaný a existující
  hráči se migrují automaticky. Neplatný txt server neshodí.
- Docker: `Dockerfile` (multi-stage, neprivilegovaný uživatel,
  healthcheck) a `docker-compose.yml` s volumes pro data, dlc,
  backups a config.toml – `docker compose up -d --build`.
  Builder i runtime jsou pinované na Debian trixie
  (`rust:1-slim-trixie` + `debian:trixie-slim`); s bookworm
  runtime binárka padala na chybějící verzi glibc.
- GitHub Actions CI (fmt, clippy, testy při pushi na main a v PR)
  a automatické release: po pushi tagu `v*` se sami zkompilují
  Windows/Ubuntu balíčky a publikuje GitHub Release.

## v0.1.0-alpha.2 — 2026-12-24

- Přidána složka `dlc/` do repozitáře i do obou balíčků (v alpha.1
  chyběla); sem patří DLC soubory hry, server je servíruje na `/dlc/...`.
- Server si DLC složku (`dlc_directory` z configu) při startu sám vytvoří,
  pokud neexistuje a `serve_dlcs_locally = true`.

## v0.1.0-alpha.1 — 2026-12-23

První alpha vydání vlastní verze GameServer-Reborn přepsané do Rustu bez
Node.js. Přepis je kompletní (27/27 modulů originálu v 5 fázích):

- **Fáze 1 · Jádro** — tokio + axum server, `config.toml`, SQLite databáze
  uživatelů (WAL, schéma kompatibilní s originálem), protobuf zprávy (prost),
  logování (tracing), sessions.
- **Fáze 2 · Herní API** — land, přátelé, pozvánky, měna a odměny, eventy,
  admin herní akce, gameplay/client config, uživatelé a statistiky,
  director/user platform, telemetrie a tracking.
- **Fáze 3 · Auth a proxy** — connect/token přihlášení (tokeny jako originál,
  id_token jako HS256 JWT), probe, identity proxy, sledování návštěv přátel.
- **Fáze 4 · Dashboardy** — admin dashboard na `/dashboard`, user dashboard
  na `/userdash` a sdílené dashboard API; zabezpečené admin přihlášení přes
  `admin_key` a server-side session cookie.
- **Fáze 5 · Provoz** — zálohy (ZIP + metadata, plánovač, rotace, bezpečná
  obnova), cache souborů a DLC, e-mailový modul, Prometheus metriky na
  `/metrics`, logování do `latest.log` s rotací.

### Spouštěče a balíčky

- Windows: `GameServer-Reborn.exe` (spouštěč s ikonou čokoládového donutu)
  a `start-windows.bat`.
- Ubuntu: `setup-ubuntu.sh`, `start-ubuntu.sh` a systemd služba
  `deploy/gameserver-reborn.service`.
- Balíčky: `GameServer-Reborn-v0.1.0-alpha.1-windows-x64.zip` a
  `GameServer-Reborn-v0.1.0-alpha.1-ubuntu-x64.tar.gz` (+ `SHA256SUMS.txt`).

Při prvním startu si server sám vytvoří `config.toml` s vygenerovaným
`admin_key` a databázi `data/users.db`. Dashboard běží na
http://localhost:4242/dashboard.

### Známá omezení

- Zatím neproběhl reálný end-to-end test s herním klientem.
- Odesílání ověřovacích kódů přes SMTP ani TSTO API není ověřené živě;
  bez zapnutého SMTP/TSTO se kód neposílá ani nekontroluje (jako v originálu).
- Pro veřejný provoz je potřeba HTTPS reverse proxy (cookies nemají příznak
  `Secure`, aby dashboard fungoval i lokálně přes HTTP), tajný `admin_key`
  a zapnuté SMTP/TSTO.
- Výchozí `jwt_secret` je veřejná hodnota z originálu, kterou herní klient
  očekává; její změna může rozbít přihlášení.
