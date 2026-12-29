# APK patcher

Project Eden má vlastní APK patcher v Rustu:
`tools/apk-patcher/`, binárka `project-eden-apk-patcher`. Přesměruje
Tapped Out klienta (APK, které dodá uživatel) na vlastní Project Eden
server a DLC. Patcher neobsahuje ani nestahuje herní klient ani DLC,
nic nikam neposílá a vstupní APK nikdy nepřepisuje.

## V admin dashboardu

Stránka **APK patcher** v admin dashboardu (`/dashboard/apkpatcher`,
jen pro plného admina, moderátor nemá přístup) používá stejnou
sdílenou knihovnu jako CLI nástroj:

1. Nahraj APK a zkontroluj adresu serveru (předvyplní se podle
   aktuálního serveru a portu, jde přepsat) a DLC adresu (prázdná =
   `<server>/dlc/`).
2. Náhled změn ukáže report: změněné soubory, počet náhrad,
   nativní patch ano/ne a varování. Neznámá verze `libscorpio.so`
   se odmítne už v náhledu.
3. Potvrď patchování a stáhni výsledek. Výsledek je nepodepsaný,
   pokud nezapneš podpis apksignerem (Android SDK na serveru, cesta
   ke keystore na serveru, heslo se neukládá ani neloguje).

Limity a bezpečnost: nahrání nejvýš 512 MiB, patchování běží mimo
hlavní vlákna s limitem souběžnosti 1 a rate limitem, ochrana proti
zip bombám a path traversal v APK, kód z APK se nespouští. Nahrané
APK i výsledek čekají v dočasné složce `apk_patcher_temp_dir`
(výchozí `cache/apk-patcher`), po stažení se job smaže a po
30 minutách expiruje. Akce se zapisují do audit logu bez obsahu APK.

## Použití z příkazové řádky

Sestavení:

```sh
cd tools/apk-patcher
cargo build --release
```

Patch:

```sh
project-eden-apk-patcher tappedout.apk --server http://192.168.1.42:4242
```

DLC adresa se odvodí jako `<server>/dlc/`; jinou lze zadat přes
`--dlc <URL>`. Výstup je `<vstup>-patched.apk`, nebo soubor z
`--output`. `--dry-run` (alias `--check`) jen vypíše report, co by se
změnilo, a nic nezapíše. Nápověda je česky i anglicky (`--help`,
`--help-cs`, `--help-en`).

Report vypíše změněné soubory, počet náhrad adres, zda proběhl nativní
patch, opravené dex hlavičky a odstraněné podpisové soubory.

## Co patcher mění

- Známé adresy herního serveru (`https://prod.simpsons-ea.com`),
  director API (`https://syn-dir.sn.eamobile.com`) a DLC serveru se
  přepíšou na zadané adresy.
- V textových souborech (JSON, XML, properties a podobné) se adresa
  nahradí přímo. Adresy ve string poolu binárního
  `AndroidManifest.xml` (UTF-16LE) se přepisují na přesný tvar nové
  adresy bez paddingu: řetězce tam mají vlastní délkové prefixy,
  takže kratší adresa se zapíše na stejné místo a zbytek se
  vynuluje, offsety se nemění. Dex soubory patcher přestaví celé
  vlastní Rust implementací, bez apktool a Javy: řetězce se po
  náhradě adresy znovu seřadí podle obsahu (string_ids musí být
  seřazené, jinak ART dex odmítne a klient padá při startu),
  podle nových indexů se přeřadí i type_ids, proto_ids,
  field_ids a method_ids a všechny odkazy na indexy se přepíšou
  — v id tabulkách, class_defs, instrukcích code items, debug
  info, anotacích, encoded values, class data i handlerech
  výjimek. Sekce se skládají ve stejném pořadí jako v původním
  souboru a map_list, SHA-1 i Adler-32 se přepočítají.
  Nepodporovanou nebo poškozenou strukturu dexu patcher odmítne
  s vysvětlením místo výroby vadného souboru. V ostatních
  binárních souborech musí mít nová adresa stejnou délku jako
  původní, jinak by se rozbily offsety uvnitř souboru; kratší
  adresa se doplní lomítky na konci cesty. Delší adresa než původní
  se v binárních souborech odmítne s vysvětlením — použij kratší
  hostitele nebo IP adresu.
- Po úpravě `.dex` se přepočítá SHA-1 podpis a Adler-32 kontrolní
  součet v hlavičce.
- Nativní knihovny `libscorpio.so` a `libscorpio-neon.so` se patchují
  podle přesných SHA-256 otisků čtyř známých verzí (arm64-v8a a
  armeabi-v7a, běžná i neon): přepíše se DLC URL na známém offsetu a
  instrukce nastavující délku řetězce. Nová DLC URL smí mít nejvýš
  89 bajtů. Původní nativní DLC adresa může být přes HTTP i HTTPS;
  obě varianty patcher pozná a přepíše. Před patchem ověří, že na
  offsetech opravdu jsou původní délkové instrukce; jinak patch
  odmítne, aby nepoškodil cizí kód (u `armeabi-v7a/libscorpio.so`
  jsou správné offsety o `0x10000` níž, než uvádějí veřejná
  pravidla).
- Neznámý otisk knihovny patcher odmítne, nikdy nepatchuje naslepo.
  S `--allow-unknown-native` pokračuje, ale DLC adresa v nativním kódu
  zůstane původní a klient DLC z tvého serveru stahovat nebude.
- Původní podpisové soubory (`META-INF/*.SF`, `*.RSA`, `MANIFEST.MF`
  a podobné) se odstraní, protože po úpravě neplatí.

Pravidla pro nativní knihovny (otisky a offsety) vycházejí z veřejného
projektu [d-fens/tstoapkpatcher](https://github.com/d-fens/tstoapkpatcher)
pod licencí MIT; implementace v tomhle repozitáři je vlastní.

## Podpis

Bez podpisu Android APK nenainstaluje. Plný APK Signature Scheme
(v1/v2/v3) podpis čistě v Rustu bez externích nástrojů patcher zatím
neumí; místo toho umí po zabalení zavolat `zipalign` a `apksigner`
z Android SDK build-tools, pokud jsou nainstalované:

```sh
PROJECT_EDEN_KS_PASS='heslo' project-eden-apk-patcher tappedout.apk \
  --server http://192.168.1.42:4242 \
  --sign --keystore muj-klic.jks --key-alias muj-alias
```

Heslo keystore se předává jen proměnnou prostředí
`PROJECT_EDEN_KS_PASS`, nikdy jako argument. Cesty k nástrojům lze
přepsat přes `--apksigner` a `--zipalign`. Nic se samo nestahuje;
když nástroje chybí, patcher skončí s návodem a nepodepsané APK
zůstane na disku. Vlastní debug klíč si vytvoříš například přes
`keytool -genkeypair` z JDK.

## Omezení

- Podporované jsou jen čtyři známé verze `libscorpio` knihoven; jiná
  verze klienta potřebuje nová pravidla.
- Adresy delší než původní v binárních souborech nejdou; typická
  LAN adresa `http://192.168.1.42:4242` je kratší a funguje.
- CLI patcher zatím není součástí release balíčků serveru; staví se
  ze zdrojů přes cargo. V admin dashboardu je patcher součástí
  serveru.
- Patcher je ověřený na reálném APK klienta 4.69.5
  (`com.ea.game.simpsons4_row`): přestavěný dex prochází
  `dexdump` ověřením, string_ids jsou seřazené a tabulky typů,
  prototypů, polí, metod i tříd odkazují na stejná jména jako
  před patchem. Instalace a běh takto patchnutého klienta proti
  serveru end-to-end ověřené zatím nejsou.

## English summary

`project-eden-apk-patcher` (in `tools/apk-patcher/`) points a
user-supplied Tapped Out APK at a Project Eden server and DLC URL. It
rewrites the known game/director/DLC addresses, rebuilds dex files
in pure Rust (re-sorting string/type/proto/field/method ids and
rewriting every index reference, so no apktool or Java is needed),
patches the four known `libscorpio` builds by SHA-256 fingerprint,
fixes dex headers, strips
the old signature and reports every change. Signing uses an external
`apksigner`/`zipalign` from Android SDK build-tools when `--sign` is
given; nothing is downloaded. Native patch rules are based on the MIT
licensed d-fens/tstoapkpatcher; the implementation here is original.
