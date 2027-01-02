# Herní protokol a kompatibilita

Poznámky ke kompatibilitě s původním GameServer-Reborn a herním klientem.

## Poznámky ke kompatibilitě

- `/custom` varianty configů (`/mh/gameplayconfig/custom`,
  `/mh/games/bg_gameserver_plugin/protoClientConfig/custom`
  i bez `/mh` prefixu) jsou aliasy na stejné handlery;
  vlastní custom config server nemá. `offers/` pod
  `bg_gameserver_plugin` vrací prázdnou
  `OffersResponseMessage` a `telemetrylog/` se přijme
  a zahodí jako ostatní telemetrie. Nákupy, gamble,
  matchmaking, migrateLand a upgradeland se nehádají
  a zůstávají neimplementované. Neznámé herní cesty
  agreguje dashboard (metoda, normalizovaná cesta bez
  ID a query, počet, poslední výskyt).

- Notifikace: lokální (hotové práce a budovy) plánuje
  klient 4.69.5 sám přes AlarmManager
  (`NimbleLocalNotifications`, `DelayedNotificationService`)
  z uloženého města; server město jen ukládá a vrací
  včetně `notificationData`/`pushNotificationsData`.
  Zvuk kanálu určuje klient, systémové nastavení zvuku
  aplikace má přednost. Vzdálený push je EA ENS přes
  FCM: klient se registruje `POST /games/{id}/devices`
  a požadavky posílá i v `ExtraLandMessage.pushNotification`,
  ale token patří do EA Firebase projektu a soukromý
  server bez EA FCM credentials push doručit nemůže.
  Registrace se proto přijme a zahodí (token se
  neukládá) a push požadavky se jen spočítají do
  diagnostiky bez příjemce, šablony a zprávy.

- Schéma SQLite (`UserData`, `Friends`, indexy) je totožné s originálem.
- `TappedOut.proto` používá proto2 sémantiku (enumy nezačínají nulou,
  vlastní default hodnoty), kterou protobufjs toleroval; pro protoc je
  soubor označen jako proto2 a polím bez labelu doplněno `optional`.
  Wire formát se nemění.
- Konfigurační klíče odpovídají `config.json` originálu, jen v snake_case
  a v TOML místo JSON.
- Chybové XML, protobuf payloady i překlep „AcessToken“ v currency
  a GET protoland jsou zachované 1:1 podle originálu.
- Access token/code nejsou JWT, ale
  `base64url(prefix + 16 náhodných bajtů + userId)` jako v originálu;
  JWT (HS256) je jen `id_token` z `/connect/token`, claims 1:1
  včetně expirace 368435455 s. Podpisový klíč je v konfiguraci
  (`jwt_secret` / `GSR_JWT_SECRET`); výchozí hodnota je veřejný klíč
  z originálu, který herní klient očekává – jeho změna může rozbít
  přihlášení klienta. Herní routy ověřují `UserAccessToken`
  z hlaviček `nucleus_token` / `mh_auth_params` proti DB jako
  originál (JWT se na nich nekontroluje).
- Registrace ve hře (`/connect/auth?prog_reg=true&email=…`)
  deduplikuje podle normalizovaného e-mailu, anonymní účet
  zařízení (token/advertisingId) převede na registrovaný se
  zachováním města a pošle ověřovací kód. Opakovaná registrace
  bez vazby na existující účet vrací 409 a tokeny nevydá.
  Reálný klient 4.69.5 při `prog_reg` neposílá `sig` ani
  `advertisingId`; zařízení prozradí až zakódované `sig`
  (`email`, `cred`, `advertisingId`) při
  `mobile_ea_account` přihlášení. Když už registrovaný účet
  existuje zvlášť, po ověření kódu se anonymní město
  zařízení sloučí do registrovaného účtu (včetně měny,
  donutů a avataru), pokud registrované město chybí, je
  prázdné/minimální, nebo jde o čerstvé město do úrovně 2
  vzniklé po posledním uložení pokročilejšího anonymního
  města; původní registrované město se před přepisem
  zálohuje do historie. Dvě pokročilá města se tiše
  nepřepíšou: vazba zařízení zůstane anonymnímu účtu a
  konflikt se zaloguje/audituje pro ruční řešení. Po
  sloučení se `advertisingId` od anonymního účtu odpojí,
  takže anonymní přihlášení zařízení vrátí registrovaný
  účet; anonymní účet i soubory zůstávají jako záloha.
  Ověřovací kód z `progreg/code` se odesílá přes TSTO API
  (`use_tsto_api`, reqwest, dle dokumentace
  https://tsto.app/docs; režim `tsto_code_mode = "send"`
  výchozí používá `sendCode` a z odpovědi ukládá jen hash
  kódu, partner režim `"generate"` používá
  `generateCode`/`validateCode` bez vrácení kódu serveru)
  nebo SMTP
  (`use_smtp`, lettre). Token progreg smí být anonymní token zařízení
  (klient 4.69.5 ho posílá při registraci, kód jde jen
  vlastníkovi schránky) nebo token účtu se stejným
  e-mailem; token jiného registrovaného účtu se odmítne.
  Tělo může být gzip/deflate a token i v herních
  hlavičkách; odmítnutí se loguje s redigovaným důvodem
  bez hodnot tokenů, e-mailů a kódů. Bez SMTP/TSTO, nebo při selhání odeslání,
  se použije `verification_fallback_code` z konfigurace
  (výchozí prázdný/vypnutý, pro testování a výpadek služeb);
  bez něj explicitní žádost o kód vrací 503 místo prázdného
  200 originálu. Platnost TSTO klíče jde ověřit
  tlačítkem „Ověřit TSTO klíč“ v dashboardu (handshake) a při
  smazání účtu se posílá wipeNotice e-mail
  (`tsto_wipe_notice_enabled`). Cred se při
  EA loginu porovnává textově (originál striktně číslo vs řetězec,
  takže kód ze SMTP nikdy neseděl).
- Geo/age hodnoty identity proxy jsou v konfiguraci
  (`geo_country`, `geo_min_age_with_consent`,
  `geo_min_legal_contact_age`, `geo_min_legal_reg_age`),
  výchozí jako hardcoded originál.
- Návštěvy přátel: originál měl `friendVisitTracking.js` jako mrtvý
  kód (tabulky ani nevytvářel). Tady tabulky `FriendVisits`/
  `FriendActions` existují a tracking je napojený na GET protoland
  přítele a POST event; souhrn akcí plní `allFriendActionsCount`.
- Chybějící `response_type`, neznámý `grant_type` a chybějící
  Authorization hlavička vrací 400 (originál spadl/neodpověděl).
- Admin routy (`/mh/games/admin/resetTimers/...` a
  `admin/inspectLand/...`) už nejsou veřejné jako v originálu:
  vyžadují session z dashboardu (admin i moderátor – reset
  timerů je bezpečná akce), nebo hlavičku `x-admin-key`.
- Vědomé opravy bugů originálu: currency používá `starting_donuts`
  i v GET (originál četl neexistující `initialDonutAmount`),
  extraLandUpdate pracuje s právě odvozenou cestou k měně (originál
  spadl na prázdné `CurrencySavePath`), adresáře hráčů se vytváří
  rekurzivně a DELETE přítele maže obousměrně bez SQL precedenčního
  bugu. Druhá (nedosažitelná) GET event routa originálu není portovaná.
- `inspectLand` převádí LandMessage na JSON přes prost-reflect;
  nenastavená optional skalární pole se na rozdíl od protobufjs
  `defaults: true` vynechávají.

- Dávka 1 z analýzy klienta: `POST /mh/link/{mayhemId}/users`
  je stub jako originál (XML `<URI>OK</URI>`, bez změny stavu).
  Herní routy, které klient volá i s koncovým lomítkem
  (lobby/time, friendData, connect, identity, director/user
  platform, přátelé a pozvánky), mají trailing-slash aliasy.
  Stránkování přátel je ořezané (`start` 0–1 000 000,
  `count` 1–100). Hledání přátel ve hře
  (`GET /proxy/identity/personas?displayName=…`, aliasy
  `username`/`name`/`search`) najde přesné i částečné
  username a přesný e-mail bez ohledu na velikost
  písmen; escapuje LIKE znaky (`%`, `_`, `\`; jediný
  zástupný znak je `*`), vrací nejvýše 50 person
  (přesná shoda první) a nikdy e-mail jako
  `displayName`. Pozvánku lze poslat i jen podle
  přesného username. Stejné hledání podle username
  (seznam výsledků) má i user dashboard.
  MayhemId do cest k souborům (hlavně eventy přátel) prochází
  jednou validací (`src/mayhem_id.rs`), takže vstup z URL
  ani z těla eventu nemůže uniknout z datového adresáře.
- Dávka 3 z analýzy klienta (přátelé a eventy): pozvánky
  ve všech cestách (herní API, identity, legacy, dashboard)
  jednotně resolvují MayhemId/UserId/personaId i přesné username na MayhemId,
  odmítají neexistující cíl i pozvánku sám sobě a vznikají
  transakčně; vzájemná pozvánka se rovnou přijme. Tabulka
  `Friends` má po migraci (deduplikace, oprava asymetrických
  vztahů, před úpravou záloha `users.db.pre-friends-migration-*.bak`)
  unique index na dvojici hráčů. Eventy přátel (`.events`)
  se zapisují atomicky pod zámkem hráče, se stropem
  200 eventů / 1 MiB na hráče, 64 KiB na event a TTL
  30 dní; poškozený soubor jde do karantény
  `.events.corrupt-<čas>`. GET eventů vyžaduje token
  vlastníka a POST token odesílatele shodného
  s `fromPlayerId`. Výjimka fake friend: GET event
  protoland s platným tokenem na neresolvovatelné id
  (falešný přítel bez účtu na serveru) vrací prázdný
  `EventsMessage` místo 400, POST na takový cíl se tiše
  zahodí a GET protoland neexistujícího id vrací prázdné
  město; `fakeFriendData` v uloženém městě je jen
  passthrough klientových dat, server ho nikdy nevytváří
  ani neplní a žádné odměny za fake friend nevznikají.
  Existující cizí hráč své eventy dál vydá jen vlastníkovi. friendData je deterministická
  (nejstarší vztahy první, strop 50), deduplikuje podle
  MayhemId a `externalId` plní stejným MayhemId jako
  `userId`/`personaId` seznamu přátel, aby klient přítele
  nespárovaného neukázal zároveň jako Neighbor i Origin
  Friends not in game; seznam přátel deduplikuje taky.
  Vrací i přátele bez
  landu/friendData s minimálními daty a počet akcí přátel
  (`allFriendActionsCount`) se plní i vlastníkovi; návštěvy
  a akce v DB se po 90 dnech uklízejí. Zrušení odeslané
  pozvánky `DELETE .../invitations/outbound/{toUserId}`
  (všechny mounty včetně `/friends/2/users/...`, kterou
  klient volá živě) maže jen pending řádek vlastník → cíl,
  přijaté přátelství nikdy, a je idempotentní (204 i při
  opakování). FriendData hned po aktivitě: server
  klientovi bez požadavku nic poslat nemůže (HTTP
  request/response, žádný push kanál), takže odpovědi
  aktivit, které klient čeká jako 204 bez těla
  (pozvánka, přijetí, zrušení, odebrání), se nemění;
  místo toho se hned po aktivitě předpočítají souhrny
  friendData obou hráčů (`friend_data_activity_warm_total`
  v metrikách, log „friendData předpočítána hned po
  aktivitě“), aby následující GET friendData vrátil
  čerstvá data okamžitě a bez dekódování měst.
  Návštěva města navíc nese doplněnou
  `LandMessage.friendData` navštíveného přímo
  v odpovědi (jméno z účtu, úroveň, poslední hraní),
  i když uložené město friendData nemá. Pozvánka je
  příjemci vidět v inbound seznamu hned po odeslání
  a po přijetí obě strany hned dostanou friendData
  toho druhého; ověřeno integračním testem sekvence
  klient–server, živé ověření na telefonu po nasazení
  ještě chybí. Uložení města měří fáze handleru (auth,
  dekomprese, zápis s fsync, cache); nad 1 s se zaloguje
  varování s časy a velikostmi bez obsahu města a snímek
  historie verzí po herním uložení běží na pozadí, aby
  druhý atomický zápis s fsync nezdržoval odpověď klientovi.

## Reference: TSTO API

- Dokumentace TSTO API: <https://tsto.app/docs> a příklady
  <https://tsto.app/docs/examples> (uloženo jako reference
  2027-01-01; obsah se sem nekopíruje, platí vždy aktuální
  znění na webu). Příklady ukazují jen `sendCode` jako
  POST s parametry v query stringu (Node/Python/C++),
  což odpovídá implementaci; příklad `teamName` na
  stránce je jen ukázková hodnota, Eden bere název týmu
  výhradně z konfigurace. Pro `generateCode`/
  `validateCode` příklady na stránce nejsou, platí
  hlavní dokumentace.
- Project Eden z ní používá tato volání:
  - `GET /api/handshake` – ověření platnosti API klíče,
    posílá se jen `apikey` (tlačítko „Ověřit TSTO klíč“
    v dashboardu).
  - `POST /api/auth/sendCode` – odeslání ověřovacího kódu;
    všechny parametry v query (`apikey`, `emailAddress`,
    `teamName`, `username`), tělo se neposílá. Živý test
    2027-01-01: JSON i form-urlencoded tělo vrací 400
    Missing emailAddress, funguje jen query formát.
    `teamName` se bere vždy z konfigurace provozovatele
    (`tsto_api_team`, případně `GSR_TSTO_API_TEAM`), nikdy
    není natvrdo „Project Springfield“; prázdný název týmu
    odeslání zablokuje. Z odpovědi se ukládá jen hash kódu.
    Branding e-mailu (podpis Kind regards, …) určuje
    šablona TSTO a partner schválení klíče u TSTO, ne
    formát požadavku.
  - `POST /api/auth/generateCode` + `POST /api/auth/validateCode`
    – partner režim (`tsto_code_mode = "generate"`, výchozí
    je `"send"`): generateCode bere jen `apikey` v query a
    `email`, `username`, `teamName`, `skipCooldown`
    (`tsto_generate_skip_cooldown`, výchozí false) jako
    JSON body. Dokumentace sice uvádí query parametry,
    živý test po restartu 2027-01-01 ale pro query formát
    vrátil 400 bez `partner=true`; body data potvrzují
    vývojáři API i Postman příklad.
    `teamName` se bere výhradně z konfigurace
    (`tsto_api_team` / `GSR_TSTO_API_TEAM`), žádný
    hardcoded fallback; prázdný tým odeslání blokuje.
    Kód se serveru nevrací, schválený partner klíč použije
    partner e-mail šablonu s názvem týmu; diagnostika
    `partner`/`lasts`/`replaced`/`delivery` se loguje a
    429 vrací `retryAfter` (náhrada přes skipCooldown je
    omezená na jednou za 10 minut na příjemce, nový kód
    platí 5 minut). Lokálně je jen značka poskytovatele
    `tsto_generate`, expirace podle `lasts` a limit
    pokusů; ověření jde přes `validateCode` (jen
    `apikey` v query, `email` a `code` jako JSON body;
    dokumentace uvádí query, živý test 2027-01-01 ale
    pro query formát vrátil 400 Missing email
    s `valid: false`, JSON body odpovědělo 200
    Incorrect authentication code; příklady
    generate/validate neukazují), správný kód značku
    spotřebuje. Neúspěšné HTTP z validateCode je chyba
    požadavku, ne neplatný kód, takže se pokus vrátí
    a nespálí. Chybové tělo generate/validate se loguje
    jen redigované, bez klíče, e-mailu a kódu. SMTP a
    fallback kód se nemění, fallback se na 429 nepoužije.
  - `POST /api/account/wipeNotice` – upozornění na smazání
    účtu (`tsto_wipe_notice_enabled`); konzervativně
    query parametry `emailAddress`, `wipedBy`, `source`
    (název týmu z `tsto_api_team`) a `deletedItems`.
- Ostatní endpointy z dokumentace (quotes, sprites,
  town upload e-maily) Project Eden nepoužívá. Poznámka
  k body data: vývojáři TSTO API uvádějí apikey
  v parametrech a email/username/teamName v body data.
  Pro `sendCode` to živě neplatí (JSON i form body 400
  Missing emailAddress, query funguje), pro
  `generateCode` naopak query formát živě vrátil 400,
  takže generateCode i validateCode posílají JSON
  body (jen `apikey` v query).
