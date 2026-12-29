# Herní protokol a kompatibilita

Poznámky ke kompatibilitě s původním GameServer-Reborn a herním klientem.

## Poznámky ke kompatibilitě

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
- Ověřovací kód z `progreg/code` se odesílá přes TSTO API
  (`use_tsto_api`, reqwest, `POST https://tsto.app/api/auth/sendCode`
  dle dokumentace tsto.app; kód z odpovědi se ukládá a ověřuje
  lokálně) nebo SMTP (`use_smtp`, lettre); bez obojího endpoint
  jen validuje jako originál. Platnost TSTO klíče jde ověřit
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
