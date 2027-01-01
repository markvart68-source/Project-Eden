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
| `public_town_upload_require_approval` | `false` | upload čeká v pending frontě na schválení adminem (stropy/expirace `town_pending_*`) |
| `rate_limit_public_per_minute` | `120` | max. čtení `/public` za minutu z jedné IP (0 = vypnuto) |
| `rate_limit_public_registration_per_hour` | `5` | max. registrací za hodinu z jedné IP (0 = vypnuto) |
| `rate_limit_public_upload_per_hour` | `10` | max. uploadů města za hodinu na hráče+IP (0 = vypnuto) |
| `public_tos_version` | `"2027-01-01"` | verze podmínek použití; prázdná = TOS se nevynucuje |
| `public_tos_text` | krátké shrnutí | text podmínek na `/public` a v API |
| `public_privacy_version` | `"2027-01-01"` | verze zásad soukromí |
| `public_operator_name` | prázdné | právní jméno/název provozovatele do právních šablon |
| `public_operator_contact` | prázdné | veřejný kontakt pro podmínky, soukromí, hlášení a odvolání |
| `public_operator_jurisdiction` | prázdné | stát/jurisdikce provozovatele |
| `public_legal_effective_date` | `"2027-01-01"` | datum účinnosti právních dokumentů |
| `public_avatar_moderation_enabled` | `true` | avatar ve veřejném režimu čeká na schválení moderátorem |
| `public_avatar_cooldown_secs` | `300` | cooldown změny avataru ve veřejném režimu (0 = vypnuto) |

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

## Podmínky použití (TOS)

Při neprázdné `public_tos_version` musí hráč aktuální
verzi podmínek přijmout:

- při registraci na `/public` (checkbox; API
  `POST /public/api/register` s `acceptTerms: true`
  a `tosVersion` rovnou aktuální verzi, jinak `403`
  s `code: "tos_required"`) i při userdash signup
  (stejná pole, checkbox se ukáže automaticky),
- před uploadem města a avataru,
- před přihlášením do hry účtem s e-mailem (connect
  vrátí `403` s textem o podmínkách; anonymní účet bez
  e-mailu se na web přihlásit nemůže, ten brána
  neblokuje).

Úplné právní šablony v češtině a angličtině jsou
v `docs/legal/` a server je servíruje na `/public/terms`,
`/public/terms?lang=en`, `/public/privacy`
a `/public/privacy?lang=en`. Zástupné údaje provozovatele
se doplní z konfigurace; prázdné zůstanou viditelné jako
`[DOPLNIT: …]`. Project Eden je neoficiální fanouškovský
projekt bez spojení, sponzorství, schválení nebo podpory
EA, Disney či Fox a provozovatel nesmí tvrdit opak.
Text a verzi vrací `GET /public/api/terms` (s cookie
user dashboardu i `accepted` a čas přijetí; navíc verzi
soukromí, odkazy na dokumenty, datum účinnosti a údaje
provozovatele), přijetí
pro přihlášeného hráče je `POST /public/api/terms/accept`
`{tosVersion}` (tlačítko na `/public` i v user
dashboardu). Přijetí se ukládá do `PlayerAccess`
(`tos_version`, `tos_accepted_at`) a audituje jako
`tos_accept` bez citlivých dat. Zvýšení
`public_tos_version` (a restart) vynutí nové přijetí
u všech hráčů; prázdná verze TOS vypne. Výchozí verze
právní šablony je `2027-01-01`, takže přechod ze staré
verze `"1"` vynutí nové přijetí. Provozovatel si nastaví
vlastní shrnutí `public_tos_text`, údaje provozovatele
a šablony v `docs/legal/` přizpůsobí skutečnému provozu.

## Avatary: cooldown a moderace

Ve veřejném režimu navíc platí pro upload avataru
(user dashboard):

- účet musí být schválený, nezabanovaný a mít přijaté
  TOS,
- obrázek musí jít skutečně dekódovat v bezpečných
  limitech rozměrů (jinak `400`),
- cooldown změny `public_avatar_cooldown_secs`
  (výchozí 300 s; překročení `429` + `Retry-After`),
- při `public_avatar_moderation_enabled` (výchozí)
  avatar čeká ve frontě (`avatar.pending.<ext>`,
  stav `pending`) a hráčům se neservíruje – do
  schválení platí starý, resp. výchozí avatar.
  Schválení avatar přesune na místo schváleného,
  zamítnutí smaže pending i dosavadní avatar, takže
  se servíruje výchozí avatar s iniciálou. Stav vidí
  hráč v user dashboardu (`avatarStatus`).

Mimo veřejný režim (nebo s moderací vypnutou) platí
avatar hned jako dosud a cooldown se neuplatňuje.
Audit: `avatar_upload_pending`,
`avatar_upload_approved` (okamžité i moderátorem),
`avatar_rejected`, `avatar_content_violation`
(zamítnutí s důvodem porušení pravidel),
`avatar_deleted` – vždy jen MayhemId a režim, bez
obsahu obrázku. Automatická kontrola obsahu se
neprovádí, jen limity a ruční moderace.

## Role Town Operator

Účet admin dashboardu může mít roli `town_operator`
(pozvánka i změna role v sekci Zabezpečení, vedle
`admin` a `moderator`). Town operator smí jen města
a vlastní účet:

- stránky Savefiles, Town viewer a Zabezpečení
  (hlavní stránka ho přesměruje na Savefiles, ostatní
  sekce vrací 403 a v menu se schovají),
- výpis měst bez e-mailů a donutů (hledání jen podle
  jména/MayhemId), town editor, analýza, layout,
  export, import města a historie včetně obnovy,
- vlastní heslo a 2FA.

Nesmí účty hráčů, tokeny, moderaci, avatary, měny,
mazání města, latest logins, audit, logy, zálohy,
SQL konzoli ani konfiguraci. Moderátorovi se práva
nemění (import města a obnova historie pro něj dál
nejsou). Neznámá role v DB se bere jako
`town_operator` (nejmenší oprávnění).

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
- Výpis uživatelů (`users/get`) nově obsahuje `ApprovalStatus`,
  `TosVersion`, `AvatarStatus` a `publicModeEnabled`.
- `GET /dashboard/api/avatars/moderation` – fronta avatarů
  čekajících na schválení (jméno, MayhemId, čas uploadu;
  bez e-mailů/tokenů), admin i moderátor.
  `GET /dashboard/api/avatars/pending?mayhemId=…` vrací
  náhled pending avataru (PNG) jen pro staff.
  `POST /dashboard/api/avatars/moderation`
  `{mayhemId, action: approve|reject, reason?}` avatar
  schválí, nebo zamítne (výchozí avatar; `reason:
  "content_violation"` se audituje zvlášť).
- `GET /dashboard/api/logins?limit=20` – poslední
  přihlášení (kdy, hráč, MayhemId, IP, metoda, výsledek;
  bez e-mailů a tokenů), admin i moderátor.

V admin dashboardu na stránce **Users** jsou tlačítka
moderace účtů (schválit/blokovat/zpět do fronty, fronta
pending a blokovaných), fronta moderace avatarů
s náhledem a tlačítky schválit/zamítnout, tlačítko
**Opravit účet** u každého hráče (jen plný admin;
moderátor ho nevidí a API mu vrátí 403) a přehled
posledních přihlášení.

Registrace, uploady, moderace, přijetí TOS, avatary
i opravy se zapisují do audit logu (`public_register`,
`public_town_upload`, `user_approve`, `user_block`,
`user_pending`, `account_repair`, `tos_accept`,
`avatar_upload_pending`, `avatar_upload_approved`,
`avatar_rejected`, `avatar_content_violation`,
`avatar_deleted`) bez citlivých dat.
