# Bezpečnostní model

Admin a hráčské účty, oprávnění, rate limiting, audit a HTTPS.

## Dashboardy a zabezpečení (Fáze 4)

- Šablony jsou vlastní, čisté askama 0.16 šablony v `templates/`
  (ne pixelová kopie Pug originálu); původní CSS, `events.json`
  a obrázek user dashboardu jsou převzaté pod GPL-3.0 v `assets/`
  a vložené do binárky. Cesty `/dashboard`, `/userdash` a tvary
  většiny JSON odpovědí zůstávají kompatibilní s originálem.
- Přihlášení do admin dashboardu je e-mailem a heslem. Při prvním
  spuštění bez účtu dashboard nabídne setup formulář
  (e-mail, heslo aspoň 10 znaků); setup endpoint funguje, jen
  dokud žádný účet neexistuje, a vytvoří prvního admina. Heslo
  se ukládá jen jako argon2id hash v tabulce `AdminAccount`
  v `users.db`. V sekci **Zabezpečení** (`/dashboard/security`)
  jde vlastní heslo změnit a zapnout dvoufázové ověření (2FA):
  TOTP kód z autentizační aplikace (QR kód i ruční zadání
  secretu) a 8 jednorázových záložních kódů, které se zobrazí
  jen jednou (v DB jsou jen jejich SHA-256 hashe). Heslo i 2FA
  má každý účet vlastní. Přihlášení s 2FA má druhý krok pro
  6místný kód, nebo záložní kód. Neúspěšná přihlášení omezuje
  rate limiter: po 5 neúspěších se IP i e-mail zamknou na
  15 minut. Cookie `adminSession` obsahuje jen náhodný
  server-side session token (platnost 48 h), je HttpOnly a
  SameSite=Strict; logout session na serveru ruší.
- **Důvěryhodná zařízení admin 2FA** (opt-in): po úspěšném
  TOTP kroku si účet může zařízení výslovně označit
  checkboxem při přihlášení („Zapamatovat si toto
  zařízení“); po `admin_trusted_device_ttl_days` (výchozí
  30 dní, 0 = funkce vypnutá) pak na něm stačí heslo bez
  kódu z aplikace. Po záložním kódu důvěra nevzniká.
  Cookie `adminTrustedDevice` nese náhodný token
  (HttpOnly, SameSite=Strict, `Secure` s HTTPS), v DB
  (tabulka `AdminTrustedDevice`) je jen jeho SHA-256 hash
  a hrubý popisek prohlížeče/OS – únik DB token
  neprozradí. Strop je 10 zařízení na účet (nejstarší se
  odvolají), prošlá se mažou. Přehled a odvolání (jedno
  i všechna) je v sekci **Zabezpečení**, každá role jen
  svá zařízení; API `GET
  /dashboard/api/security/trusted-devices`, `POST
  .../trusted-devices/revoke|revoke-all`. Změna hesla,
  zapnutí/vypnutí 2FA i smazání účtu všechna zařízení
  zneplatní a cookie se smaže; logout důvěru neruší
  (od toho je odvolání). Vznik, použití i odvolání se
  auditují bez hodnot tokenů, rate limit přihlášení
  platí dál a špatné heslo důvěra nezachrání.
- **Více účtů s rolemi**: účtů dashboardu může být víc, každý
  s rolí `admin` (smí vše), `moderator` (jen čtení
  a bezpečné akce: ban/odbanování a whitelist hráčů, nastavení
  donutů, reset timerů, event a plánování eventů, vytvoření
  zálohy, vlastní heslo a 2FA) nebo `town_operator` (jen
  města: výpis bez e-mailů/donutů, town viewer, editor,
  analýza, export/import, historie a její obnova, vlastní
  heslo a 2FA; bez účtů hráčů, tokenů, moderace, měn,
  latest logins, auditu, SQL konzole a konfigurace).
  Moderátor nesmí konfiguraci
  (ani číst), obnovu ani mazání záloh, mazání hráčů/měst/logů,
  úpravu identity hráče, import města, hromadné akce,
  start/stop/restart serveru, aktualizace ani správu účtů –
  vynuceno na serveru (API i stránky vrací `403`, menu položky
  se moderátorovi navíc skryjí). Stávající účet z doby před
  rolemi se při migraci databáze stane prvním adminem (heslo
  i 2FA fungují dál). Další účty přidává admin v sekci
  **Zabezpečení → Účty dashboardu** pozvánkou: server vytvoří
  jednorázový odkaz `/dashboard/invite?token=…` (platnost
  7 dní, v DB je jen SHA-256 hash tokenu, odkaz se ukáže jen
  jednou), který admin pozvanému předá bezpečnou cestou;
  pozvaný si na odkazu nastaví vlastní heslo (admin ho nikdy
  nevidí) a je rovnou přihlášený. Čekající pozvánku jde
  obnovit novým odkazem; aktivnímu účtu pozvánka heslo
  nepřepíše. Admin tamtéž mění role a odebírá účty – vlastní
  roli/účet si změnit nemůže a posledního admina nelze
  degradovat ani smazat. Role se při každém požadavku čte
  z databáze, takže povýšení/degradace/odebrání platí okamžitě
  i pro existující session. API: `GET
  /dashboard/api/security/accounts`, `POST
  .../accounts/invite|role|delete` (jen admin), `POST
  /dashboard/invite/accept` (přijetí pozvánky).
- `admin_key` z konfigurace už neslouží k přihlášení v prohlížeči,
  zůstává jen pro API klienty přes hlavičku `x-admin-key`
  (skripty, metriky), porovnává se v konstantním čase a má práva
  plného admina (v auditu jako actor `x-admin-key`, role
  `admin`; nastavení zabezpečení přes klíč míří na první admin
  účet). Původní cookie `adminKey` už nefunguje. Nouzový reset
  (zapomenuté heslo i 2FA): v `config.toml` nastav
  `admin_reset = true` a restartuj server – při startu se smažou
  **všechny** účty dashboardu (admini i moderátoři) a dashboard
  znovu nabídne setup prvního admina. Po vytvoření nového účtu
  `admin_reset` zase vypni, jinak se účty smažou při každém
  startu.
- User dashboard používá cookie `userToken` s `UserAccessToken`
  hráče (HttpOnly, SameSite=Strict) jako originál. Ověřovací kód
  se při loginu kontroluje, když je nastavené SMTP, TSTO API,
  nebo fallback kód (originál při samotném TSTO kód
  nekontroloval). Kód je jednorázový, expirovaný po
  `verification_code_ttl_secs` a zneplatněný po
  `verification_code_max_attempts` špatných pokusech; v DB je
  jen SHA-256 hash s pepperem, starý plaintext `UserCred` se
  při odeslání/ověření maže. Fallback kód
  (`verification_fallback_code`, výchozí prázdný) je sdílené
  tajemství pro testování/výpadek služeb, dashboard i log na
  něj varují a audit zaznamenává jen použití, ne hodnotu.
  Když není nastavené nic, kód se nekontroluje jako
  v originálu – pro veřejný provoz SMTP nebo TSTO API zapni.
  Citlivé query parametry (e-mail, datum narození, sig,
  tokeny) se v logu redigují.
- Dashboardy posílají bezpečnostní hlavičky: CSP (jen vlastní
  zdroje, žádný cizí rám – clickjacking; inline skripty šablon
  jsou povolené), `X-Content-Type-Options: nosniff`,
  `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY`
  a střídmou `Permissions-Policy`. Hlavičky nesou i 404
  odpovědi na neznámé cesty pod `/dashboard/`, `/userdash/`
  a `/public/` (fallback je doplní, vnořený router je
  neobslouží) a přesměrování holého `/dashboard/` na
  `/dashboard` (stejně userdash/public, query se zachová).
  Herní API je nemá, aby se nerozbil klient. Hesla, kódy a TOTP secret se v paměti drží
  jako `Zeroizing` a po použití přepíšou; kód serveru
  i launcheru zakazuje `unsafe` (`#![forbid(unsafe_code)]`).
- Cookies mají příznak `Secure` jen při zapnutém HTTPS
  (`https_enabled`, viz sekce Volitelné HTTPS níže), aby
  dashboard fungoval i lokálně přes HTTP. Při veřejném provozu
  HTTPS zapni (nebo server postav za HTTPS reverse proxy)
  a `admin_key` drž v tajnosti; CORS zůstává permisivní kvůli
  hernímu klientovi jako v originálu.
- Konfigurace v dashboardu používá snake_case klíče TOML
  konfigurace (originál měl camelCase JSON). `GET
  /dashboard/api/config/get` nikdy nevrací tajemství (`admin_key`,
  `jwt_secret`, `tsto_api_key`, `smtp_pass`,
  `backup_remote_password`, `verification_fallback_code`
  jsou prázdné) a update
  prázdnou hodnotu tajemství chápe jako „ponechat“. Mění se jen
  známé klíče v config souboru; běžící proces se nepřenačítá,
  změny platí po restartu (tlačítko restartu spouští stejnou
  binárku se stejnými argumenty jako originál).
- Jazyk a vzhled admin dashboardu: přepínač v postranním menu
  (na login/setup stránce nahoře) volí češtinu (výchozí), nebo
  angličtinu (cookie `dash_lang`) a vzhled automaticky podle
  systému (`prefers-color-scheme`, výchozí), světlý, nebo tmavý
  (cookie `dash_theme`; CSS proměnné v `assets/dashboard.css`).
  Přeložené jsou menu, nadpisy, tlačítka, hlavní popisky a úvodní
  texty všech admin stránek včetně login/setup, průvodce prvním
  spuštěním a hlavní dynamická tlačítka v tabulkách. Nepřeložené
  zůstávají odpovědi a chybové zprávy API (tvar kompatibilní
  s originálem), názvy konfiguračních klíčů, obsah logů a audit
  logu a některé potvrzovací hlášky v JS. Stejný jazyk a vzhled
  (včetně přepínačů v horní liště) má i user dashboard.
- Import města z originálu jedním kliknutím: v admin dashboardu
  v sekci **Uložená města** u vybraného hráče tlačítko
  *Importovat město* (v user dashboardu totéž pro vlastní
  město) – vybere se soubor `.land` nebo `.pb` exportovaný
  z původního serveru (tam tlačítko Export town, případně
  soubor `data/<mayhemId>/<mayhemId>.land`; `.pb` je
  stejný raw `LandMessage`, jen jiná přípona). Soubor se před uložením
  ověří jako platný protobuf `LandMessage` (max. 50 MiB);
  neplatný soubor se odmítne (`400 Invalid town file`) a původní
  město zůstane beze změny. Před přepsáním se původní město
  zálohuje vedle něj jako `<soubor>.bak-<unix čas>` a zápis je
  atomický. Hráč by při importu neměl být ve hře.
- Zálohy a logy viz sekce „Provoz (Fáze 5)“ níže.
- Další vědomé odchylky: `friends/debug/all-users` vyžaduje admina
  (originál přijímal jakýkoli neověřený token), mazání měst/účtů
  validuje MayhemId proti path traversal, smazání uživatele maže
  i řádky přátelství v obou směrech, `event/set` vrací odpověď
  jen jednou (originál měl double-response bug) a
  `general/statistics.connectedUsers` počítá aktivní herní
  sessions. `players/count` zůstává veřejný jako v originálu,
  vrací ale jen počet aktivních hráčů.


### Rate limiting a audit log

- **Rate limiting** chrání proti zneužití, neomezuje běžné
  hraní (limity jdou změnit v `config.toml`, 0 = vypnuto,
  změny platí po restartu):
  - herní API: `rate_limit_game_per_minute = 600` requestů za
    minutu z jedné IP,
  - odesílání ověřovacích kódů (`progreg/code`, userdash
    `signup` a `sendCode`):
    `rate_limit_code_email_per_10_minutes = 5` na jeden e-mail
    a `rate_limit_code_ip_per_10_minutes = 20` na jednu IP
    za 10 minut.
  Při překročení server vrací `429` s hlavičkou `Retry-After`.
  Statika dashboardu, DLC stahování ani `/health` se
  neomezují. IP klienta se bere z `x-forwarded-for`
  (server za reverse proxy/tunelem), jinak ze skutečné
  adresy spojení.
- **Limity těžkých dashboard endpointů** (`dashboard_guard`):
  měření zátěže ukázalo, že běžné klikání hru nezpomaluje,
  ale těžké operace šly volat neomezeně rychle. Každá
  kategorie má rate limit na aktéra (otisk session cookie
  nebo admin klíče, jinak IP) a globální semafor
  souběžnosti; překročení vrací `429`, vyčerpaná souběžnost
  `503`, obojí s `Retry-After` a hláškou v UI. Limity jsou
  konstanty vysoko nad běžným klikáním:
  SQL čtení 180/min (2 souběžně), SQL dotaz/akce 60/min (1),
  analyzátor města 60/min (2), editor měn admina 120/min (2),
  editor měn hráče 60/min (2; navíc 30 úprav/10 min na
  hráče v handleru), kontrola DLC 12/min (1), záloha/obnova
  12/min (1), import/export města 60/min (2), prohlížeč
  herních dat 180/min (2), aktualizace 12/min (1),
  statistiky/logy 180/min (2). Town viewer má vlastní
  guard (cache, semafor, 60/180 prohlížení za minutu).
- **Kopie měst `.bak-<čas>`** (import města, editor měn)
  se uklízejí podle `town_backup_keep = 5` (nejnovějších
  kopií na hráče) a `town_backup_max_age_days = 30`;
  nejnovější kopie a aktuální město se nikdy nemažou,
  0 daný strop vypne. Úklid běží při vzniku nové kopie
  a při startu serveru; `status`/`doctor` hlásí počet
  a velikost kopií.
- **Historie verzí měst** (`<město>.history/`, snímky po
  herním uložení, importu a úpravách v editorech) se uklízí
  podle `town_history_keep = 20` a
  `town_history_max_age_days = 30`; nejnovější verze ani
  současné město se nikdy nemažou a herní snímky mají
  minimální rozestup `town_history_min_interval_secs = 600`.
  Obnova verze validuje město přes town_store, současné
  město před ní zálohuje (`.bak` i verze `pre_restore`),
  zapisuje atomicky a jde do audit logu bez obsahu města.
  Přehled verzí smí admin, moderátor i town operator,
  obnovu v admin dashboardu plný admin a town operator
  (přepisuje celé město jako import) a hráč jen vlastní
  město ze session – cizí
  MayhemId v těle se ignoruje a cizí ID verze se nenajde.
  Při online hráči obnova vyžaduje potvrzení navíc.
- **Karanténa a pending fronta měst** (`town_safety`):
  poškozené současné město se před přepsáním platným
  městem kopíruje do `<město>.quarantine/` s důvodem
  (`unparseable`/`conflict`), časem, velikostí a SHA-256
  (`town_quarantine_enabled`, výchozí zapnuté; při selhání
  karantény se nepřepisuje). Veřejný upload
  (`public_town_upload_require_approval`) a konfliktní
  herní uložení (`town_pending_game_conflict_enabled`;
  session konflikt nebo nesouhlasící WholeLandToken)
  můžou místo přepsání jít do `data/.pending-towns/`
  se stropy počtu/bajtů a expirací
  (`town_pending_*`). Přehled smí staff i town operator,
  obnovení/smazání karantény a schválení/zamítnutí
  pending položky jen plný admin s auditem; schválení
  validuje přes town_store a před zápisem zálohuje
  současné město. Obsah města se do API ani audit logu
  neposílá, jen metadata a hashe. Smazání města se
  odmítne, dokud existují karanténní/pending položky
  nebo chráněné verze hráče.
- **Chráněné zálohy a verze**: celá záloha
  (`protected` v metadatech) i verze města/`.bak` kopie
  (marker `<soubor>.protected`) jde označit jako
  chráněná; rotace/úklid ji nikdy nemaže, nepočítá se
  do stropů a chráněnou zálohu nesmaže ani ruční
  smazání. Označit smí staff (záloha) resp. admin/town
  operator (verze), zrušit ochranu jen plný admin,
  obojí s auditem; CLI `backup protect|unprotect`
  je lokálně důvěryhodné.
- **Pre-sql záloha** před zápisem z SQL konzole (a před
  VACUUM) vzniká před maintenance write zámkem, takže
  plná záloha neblokuje herní požadavky; zámek drží jen
  samotný SQL příkaz. Záloha je stav těsně před zápisem.
- **Audit log admin akcí** v tabulce `AdminAuditLog`
  v `users.db`: kdo (e-mail účtu, `x-admin-key` pro API
  klienty, nebo `system`), s jakou rolí (`admin`/`moderator`/
  `town_operator`/`system`; starší záznamy roli nemají), co,
  kdy a detail bez
  citlivých dat (nikdy hesla, kódy, secrety ani pozvánkové
  tokeny; u změn konfigurace jen názvy klíčů). Loguje se
  setup/login/logout, pozvánky, přijetí pozvánky, změny rolí
  a odebrání účtů, změna hesla a 2FA,
  změny konfigurace, start/stop/restart serveru, zálohy
  (vytvoření/smazání/obnova), kontrola a instalace
  aktualizace, uživatelské akce (úprava, mazání, donuty,
  reset timerů, upload/export/mazání savefile), hromadné
  akce (donuty, reset timerů), ban/odbanování a whitelist
  hráčů, vyčištění logů, změny eventu a plánování eventů
  (včetně automatického zapnutí/vypnutí plánem, actor `system`). Drží se posledních 10 000 záznamů.
  Zobrazení: sekce **Audit log** v dashboardu
  (`/dashboard/audit`), API `GET /dashboard/api/audit?limit=200`
  (přihlášený účet libovolné role, nebo `x-admin-key`).


## Volitelné HTTPS

Výchozí je jen HTTP na `listen_port` (4242), protože herní
klient očekává HTTP – tak to zůstává, dokud HTTPS výslovně
nezapneš. Se zapnutým HTTPS přibude **druhý listener** na
`https_port` se stejnými routami (dashboard i API) a HTTP
běží dál, takže zapnutí HTTPS hru nerozbije:

```toml
https_enabled = true
https_port = 8443                 # musí se lišit od listen_port
https_cert_path = "cert.pem"      # řetěz certifikátů v PEM (fullchain.pem)
https_key_path = "key.pem"        # privátní klíč v PEM bez hesla (privkey.pem)
```

- Dashboard pak používej přes `https://<server>:8443/dashboard`.
  Cookies dashboardů (`adminSession`, `adminPending2fa`,
  `userToken`) mají při zapnutém HTTPS příznak `Secure`, takže
  přes HTTP adresu prohlížeč přihlášení neudrží – to je záměr.
- Certifikát si obstarej sám, např. Let's Encrypt (certbot)
  pro svou doménu; server certifikáty sám nevydává ani
  neobnovuje. Po obnově certifikátu server restartuj.
  Self-signed certifikát funguje taky, prohlížeč na něj ale
  bude varovat.
- Chybějící nebo neplatný certifikát/klíč při zapnutém HTTPS
  znamená **chybu při startu** se srozumitelnou hláškou –
  server nenastartuje vůbec, žádný tichý fallback na HTTP.
- Klíč drž v tajnosti a mimo zálohy dat (`data/`); cesty lze
  zadat i přes prostředí `GSR_HTTPS_ENABLED`, `GSR_HTTPS_PORT`,
  `GSR_HTTPS_CERT_PATH`, `GSR_HTTPS_KEY_PATH`. Změna platí po
  restartu. TLS běží přes rustls (HTTP/1.1); autoupdater,
  dashboard i Docker fungují dál jako dosud.
- V Dockeru odkomentuj v `docker-compose.yml` port `8443`
  a mount složky s certifikáty a cesty v `config.toml` nastav
  na mountnuté soubory. Healthcheck dál kontroluje HTTP
  `/health` uvnitř kontejneru.

## Dávka 4: registrace, avatary a bezpečnost za přepínačem

Všechny nové přepínače jsou v `config.toml` i v admin
dashboardu (Konfigurace), platí po restartu a výchozí
hodnoty chování hry nemění:

- `age_requirements_ip_alias_enabled = false` – alias
  `GET /rest/agerequirements/ip` je výchozí vypnutý (404),
  protože tvar odpovědi nelze ověřit z původního serveru
  (endpoint tam není) ani z klienta. Zapnutý vrací stejnou
  `geoAgeRequirements` odpověď jako
  `/proxy/identity/geoagerequirements` (země z konfigurace,
  ne podle IP) a každé volání zaloguje; dashboard na
  zapnutý alias upozorní varováním.
- Avatary se servírují jako čtvercové PNG ve velikostech
  32/64/128/256/512 px (`GET /avatar/<mayhemId>?size=128`,
  případně segment cesty `128x128`). Nahrané PNG/JPEG/WebP
  se dekóduje čistě Rust dekodéry (zune-jpeg bez SIMD
  features a s vypnutými unsafe cestami, image-webp),
  ořízne na čtverec a převzorkuje; při selhání dekódování
  se servíruje výchozí PNG s iniciálou, nikdy původní
  soubor. Základna avatar služby pro herního klienta je
  kořen serveru bez cesty jako původní Origin adresa,
  klient si sám přidá `/avatar/user/<id>/avatars?size=…`.
  Na této cestě klient nečeká obrázek, ale XML seznam
  avatarů (dvoufázový Origin protokol): server vrací
  `text/xml` s `Cache-Control: no-cache, no-store,
  must-revalidate` a `<link>` na
  `/avatar/user/<id>/avatar.jpg`, odkud si klient obrázek
  stáhne jako druhý požadavek (čtvercové PNG 256×256,
  pro účet bez avataru výchozí obrázek, ne 404). Více ID
  oddělených středníkem vrátí XML s více `<user>` záznamy
  pro seznam přátel, `size` se v XML kroku ignoruje,
  legacy dvojitá cesta `/avatar/avatar/user/…` se
  obsluhuje taky a prázdné ID před přihlášením dostane
  záznam s odkazem na výchozí obrázek. Malé hodnoty
  `size=1`–`5` u přímého endpointu `/avatar/<mayhemId>`
  jsou výčtové velikosti Origin služby (po řadě
  32–512 px), ne pixely. Obrázková odpověď má `ETag` a
  `Cache-Control: public, max-age=300`, `If-None-Match`
  vrací 304.
- `friend_read_auth_mode = "log"` – čtení seznamu přátel a
  pozvánek (cesty s ID hráče) kontroluje token vlastníka
  (`nucleus_token`, `mh_auth_params`, `Authorization:
  Bearer`, `x-auth-token`). Výchozí `log` chybějící/cizí
  token jen zaloguje a povolí jako dosud; po ověření v logu
  přepni na `"enforce"` (401 bez platného tokenu), `"off"`
  nekontroluje. Čtení friend eventů token vynucuje vždy
  (dávka 3) a přepínačem se neoslabuje.
- Rotace a odvolání tokenu hráče: v userdashi
  `POST /userdash/api/rotateToken` (nový token do cookie,
  ostatní zařízení a hra se musí přihlásit znovu) a
  `POST /userdash/api/logoutAll` (alias `revokeToken`;
  token se zrotuje na neznámou hodnotu, cookie se smaže),
  admin/moderátor `POST /dashboard/api/users/rotate-token`
  `{mayhemId}`. Rotuje se access token i access code
  najednou a herní session skončí; nový token hráč dostane
  při dalším přihlášení, účet se nezamkne. Akce se auditují
  bez hodnot tokenů.
- **Zařízení hráčů a session conflict**: úspěšné
  přihlášení do hry (connect auth/token) eviduje zařízení
  účtu v tabulce `PlayerDeviceSession` jen jako SHA-256
  otisk existujícího identifikátoru – přednostně
  `advertisingId`, bez něj IP + User-Agent (zdroj je
  u záznamu vidět; sdílená IP/NAT může zařízení splést).
  Hodnota identifikátoru se neukládá ani neloguje.
  Když bylo jiné neodvolané zařízení téhož účtu viděno
  v posledních 15 minutách, obě se označí jako konflikt
  a zapíše se audit `session_conflict` (jen krátký otisk
  a počet). Přihlášení se kvůli konfliktu nikdy
  neblokuje a převod/sloučení anonymního města evidenci
  přesune na registrovaný účet. Přehled je v dashboardu
  na stránce **Přihlášení** a přes `GET
  /dashboard/api/users/device-sessions?mayhemId=…`
  (jen admin/moderátor, town operator ne). Odhlášení
  ostatních zařízení: `POST
  /dashboard/api/users/logout-others` `{mayhemId,
  keepDeviceId?}` zrotuje access token i code a ostatní
  zařízení označí odvolaná; protože hráč má jeden sdílený
  token, i ponechané zařízení se musí přihlásit znovu
  (nové přihlášení ho v evidenci znovu aktivuje). Rotace
  tokenu z userdashe i dashboardu evidovaná zařízení
  odvolá také. Záznamy neviděné přes 180 dní se mažou.
- **Refresh token hráče se neimplementuje od oka**:
  odpověď `/connect/token` dál nese
  `refresh_token: "NotImplemented"` jako originál,
  sloupec `UserRefreshToken` existuje ve schématu, ale
  nikdy se nezapisuje, v proto ani v zachyceném provozu
  reálného klienta není ověřený `grant_type` pro obnovu
  (známé granty jsou `authorization_code`,
  `add_authenticator`, `remove_authenticator`). Neznámý
  grant proto vrací 400 jako dosud a do logu zapíše jen
  tvar požadavku – název grantu, názvy parametrů a zda
  byl přítomen parametr `refresh_token`, nikdy hodnoty.
  Až log takový požadavek reálného klienta ukáže, půjde
  grant implementovat podle důkazu (rotace, expirace,
  vazba na zařízení) místo hádání.
- `userdash_session_ttl_secs = 172800` – platnost cookie
  user dashboardu (48 h jako dosud; 0 = do zavření
  prohlížeče). Cookie nese samotný access token, takže
  server-side odvolání řeší rotace/odhlásit všude, ne
  expirace cookie.
- `enforce_whole_land_token_on_save = false` – WholeLandToken
  (hlavička `land-update-token`) se při ukládání města
  výchozí neověřuje jako v originálu, chybějící/nesouhlasící
  se jen zaloguje. `true` uložení bez platného tokenu
  odmítne 400; zapínej až po ověření v logu, že ho klient
  posílá konzistentně.
- CORS je jen na herních cestách a avatarech
  (`Access-Control-Allow-Origin: *` jako originál);
  dashboardy, userdash, public, DLC, health ani metriky
  CORS hlavičky nemají (běží na stejném originu).
- `trusted_proxies = ""` – `x-forwarded-for` se přijímá jen
  od důvěryhodné proxy: uvedené IP/CIDR, nebo loopback/
  privátní/link-local adresy spojení (typická lokální
  proxy). Přímý klient s veřejnou adresou si IP pro rate
  limity a přehled přihlášení podvrhnout nemůže; proxy
  s veřejnou adresou do `trusted_proxies` přidej.
- `game_request_timeout_secs = 120` a
  `game_max_concurrent_requests = 256` – timeout (504) a
  limit souběžnosti (503 s `Retry-After`) herních
  požadavků; 0 daný limit vypne. DLC stahování ani
  dashboardy se neomezují.
- Doménové fronty požadavků (`request_queues_enabled`,
  výchozí zapnuté): land/friends/auth/identity/user/game/
  slow mají vlastní limit souběžnosti
  (`queue_*_max_concurrent`), frontu čekajících
  (`queue_max_waiting`, výchozí 64 na doménu) a celkový
  deadline včetně čekání (`queue_*_deadline_secs`).
  Plná fronta i čekání přes deadline vrací 503
  s `Retry-After`, zpracování přes deadline 504. Zahlcená
  doména tak neblokuje ostatní (např. ukládání měst
  přihlášení ani přátele); globální limit výše zůstává
  pojistkou. 0 u souběžnosti/deadline daný limit vypne,
  `queue_max_waiting = 0` vypne frontu a
  `request_queues_enabled = false` fronty úplně. DLC
  stahování, health, metriky a běžné dashboard stránky
  frontou neprocházejí. Statistiky (aktivní, čekající,
  odmítnuté, timeouty, průměr/max čekání a zpracování
  podle domény, bez cest a ID) jsou v admin dashboardu
  na General, přes `GET /dashboard/api/queue-stats`
  (jen admin/moderátor) a v `/metrics` jako
  `request_queue_*`. Detail a dopad na pomalé ukládání
  města: [operations.md](operations.md).
