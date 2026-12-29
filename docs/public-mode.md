# Veřejný režim

Volitelný režim pro veřejně dostupný server: veřejný dashboard,
registrace hráčů, town uploader, moderace a oprava účtů.
Ve výchozím stavu je **vypnutý** (`public_mode_enabled = false`) –
endpointy `/public` pak vrací 404 a chování serveru se nemění.
Změny konfigurace platí po restartu; volby jdou upravit i v admin
dashboardu v sekci **Konfigurace** nebo proměnnými prostředí
(`GSR_PUBLIC_MODE_ENABLED` apod.).

## Konfigurace

| Volba | Výchozí | Význam |
| --- | --- | --- |
| `public_mode_enabled` | `false` | zapne celý veřejný režim (`/public`) |
| `public_registration_enabled` | `true` | registrace hráčů na `/public` |
| `public_require_approval` | `false` | nový účet čeká na schválení moderátorem |
| `public_town_upload_enabled` | `true` | town uploader pro přihlášeného hráče |
| `rate_limit_public_per_minute` | `120` | max. čtení `/public` za minutu z jedné IP (0 = vypnuto) |
| `rate_limit_public_registration_per_hour` | `5` | max. registrací za hodinu z jedné IP (0 = vypnuto) |
| `rate_limit_public_upload_per_hour` | `10` | max. uploadů města za hodinu na hráče+IP (0 = vypnuto) |

Pro veřejný provoz zapni HTTPS (`https_enabled`, nebo HTTPS reverse
proxy) a ověřovací kódy přes SMTP/TSTO (`use_smtp` / `use_tsto_api`),
jinak se kód při přihlášení do user dashboardu neposílá ani
nekontroluje (jako dosud).

## Veřejný dashboard

- `GET /public` – HTML stránka: název serveru, online stav, počty
  hráčů, verze, žebříček (jméno + úroveň), formulář registrace
  a uploadu města.
- `GET /public/api/status` – JSON stav serveru.
- `GET /public/api/players` – JSON žebříček schválených,
  nezabanovaných hráčů (respektuje `leaderboard_enabled`).

Ven se nikdy neposílají e-maily, tokeny, MayhemId ani cesty
k souborům. Stránka i API posílají stejné bezpečnostní hlavičky
včetně CSP jako dashboardy a platí na ně rate limit čtení.
Při vypnutém herním serveru (dashboard Stop) veřejný dashboard
nahlásí offline stav; registrace a upload vrací `503`.

## Registrace

`POST /public/api/register` s JSON `{email, username?}` vytvoří
běžný hráčský účet (stejná ID a tokeny jako userdash signup,
prázdné město, měna se `starting_donuts`, uvítací donuty podle
konfigurace). Odpověď obsahuje jen stav účtu a jméno hráče –
nikdy token ani e-mail. Kolize e-mailu/jména vrací generickou
`409` odpověď, která neprozradí, co přesně existuje; formulář
má honeypot pole proti botům a registrace má vlastní rate limit.

Při `public_require_approval = true` je nový účet ve stavu
`pending`: nepřihlásí se do hry (connect vrací `403`), není ve
veřejném žebříčku a nenahraje město, dokud ho moderátor/admin
neschválí. Platí to i pro účet vzniklý přes userdash signup
a první connect, aby nešlo schvalování obejít. Existující účty
jsou vždy schválené.

## Town uploader

`POST /public/api/town/upload` (multipart pole `town`, cookie
`userToken` z přihlášení v user dashboardu). Nahrát smí jen
schválený a nezabanovaný účet, jen vlastní město. Soubor se
validuje přes `town_store` (platný protobuf `LandMessage`,
max. 10 MiB), původní město se zálohuje jako `.bak-<čas>`
a zápis je atomický; neplatné nebo prázdné město se odmítne
(`400`) a původní zůstane beze změny. Platí rate limit uploadu
a každý úspěšný upload jde do audit logu.

## Moderace a oprava účtů (admin dashboard API)

- `GET /dashboard/api/users/moderation` – fronta účtů čekajících
  na schválení a blokovaných účtů (jméno, MayhemId, stav;
  bez e-mailů a tokenů). Admin i moderátor.
- `POST /dashboard/api/users/moderation` `{mayhemId, status}` –
  `approved` / `pending` / `blocked`. Admin i moderátor jako
  ban/whitelist; blokování a pending ukončí aktivní session.
  Stav se ukládá do tabulky `PlayerAccess` (aditivní sloupce
  `approval_status`, `moderated_by`, `moderated_at`) a vynucuje
  se jen při zapnutém veřejném režimu; nastavit jde i předem.
  Ban a whitelist fungují nezávisle jako dosud.
- `POST /dashboard/api/users/repair` `{mayhemId}` – oprava účtu,
  jen plný admin. Doplní chybějící access token/code, jméno,
  cesty k městu/měně a chybějící soubory města/měny. Existující
  hodnoty ani platné město nikdy nepřepíše; neplatné město jen
  nahlásí v `issues` (`townInvalid`). Odpověď ani audit log
  neobsahují tokeny ani e-mail.
- Výpis uživatelů (`users/get`) nově obsahuje `ApprovalStatus`
  a `publicModeEnabled`.

Registrace, uploady, moderace i opravy se zapisují do audit logu
(`public_register`, `public_town_upload`, `user_approve`,
`user_block`, `user_pending`, `account_repair`) bez citlivých dat.
