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
3. Potvrď patchování a stáhni výsledek. Podpis je ve výchozím
   stavu zapnutý a je přímo v patcheru: nic dalšího nepotřebuješ,
   žádný Android SDK, Java ani keystore. Klíč se při prvním podpisu
   vygeneruje a uloží na server do data složky
   (`apk-signing.keystore` a `apk-signing.password`, cestu jde změnit
   konfigurací `apk_signing_keystore`), další verze se podepíšou
   stejným klíčem a půjdou instalovat přes sebe. Oba soubory si
   zálohuj; bez nich aktualizace přes nainstalovanou verzi nepůjde.
   Kdo má vlastní PKCS12 keystore, může ho zadat jako pokročilou
   volbu; heslo se neukládá ani neloguje.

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
  armeabi-v7a, běžná i neon): DLC URL na známém offsetu se přepíše
  na přesně stejnou délku (89 bajtů), kratší adresa se doplní `./`
  segmenty. Instrukce nastavující délku řetězce se **nemění**:
  konstruktor řetězce v klientovi kopíruje literál pevným SIMD
  blokem o původní délce, takže menší alokace podle nové délky by
  přetečela heap a klient by padal na poškození paměti. Dot-segmenty
  v cestě HTTP klient i Project Eden server normalizují. Nová DLC
  URL smí mít nejvýš 89 bajtů. Před patchem patcher ověří, že na
  offsetech opravdu jsou původní délkové instrukce; jinak patch
  odmítne, aby nepoškodil cizí kód (u `armeabi-v7a/libscorpio.so`
  jsou správné offsety o `0x10000` níž, než uvádějí veřejná
  pravidla, a u arm64-neon veřejná pravidla chybně mění cílový
  registr třetí instrukce z `x9` na `x0`).
- Neznámý otisk knihovny patcher odmítne, nikdy nepatchuje naslepo.
  S `--allow-unknown-native` pokračuje, ale DLC adresa v nativním kódu
  zůstane původní a klient DLC z tvého serveru stahovat nebude.
- Původní podpisové soubory (`META-INF/*.SF`, `*.RSA`, `MANIFEST.MF`
  a podobné) se odstraní, protože po úpravě neplatí.

Pravidla pro nativní knihovny (otisky a offsety) vycházejí z veřejného
projektu [d-fens/tstoapkpatcher](https://github.com/d-fens/tstoapkpatcher)
pod licencí MIT; implementace v tomhle repozitáři je vlastní.

## Podpis

Bez podpisu Android APK nenainstaluje, proto patcher podepisuje
sám, v čistém Rustu a bez externích nástrojů: APK Signature
Scheme v1 (JAR signing), v2 i v3 včetně zarovnání položek jako
zipalign (uložené položky na 4 bajty, uložené nativní knihovny
na 4096 bajtů). Žádný Android SDK, Java, keytool ani apksigner
nepotřebuješ a nic se nestahuje.

Klíč: když žádný nemáš, patcher ho vygeneruje (RSA-2048,
samopodepsaný certifikát CN=Project Eden na 30 let) a uloží jako
PKCS12 keystore i s heslem do sousedního `.password` souboru,
jen pro vlastníka. Další verze se podepíšou stejným klíčem, takže
aktualizace půjdou instalovat přes sebe. **Keystore i soubor
s heslem si zálohuj**; bez nich nová verze přes nainstalovanou
nepůjde a hráč by musel hru odinstalovat.

CLI:

```sh
project-eden-apk-patcher tappedout.apk \
  --server http://192.168.1.42:4242 --sign
```

Bez `--keystore` se použije `project-eden-signing.keystore`
v aktuální složce (při prvním použití vygenerovaný, heslo
v `project-eden-signing.password`). Vlastní PKCS12 keystore
z keytoolu/apksigneru zůstává podporovaný:

```sh
PROJECT_EDEN_KS_PASS='heslo' project-eden-apk-patcher tappedout.apk \
  --server http://192.168.1.42:4242 \
  --sign --keystore muj-klic.p12 --key-alias muj-alias
```

Heslo vlastního keystore se předává jen proměnnou prostředí
`PROJECT_EDEN_KS_PASS`, nikdy jako argument, a nikam se neloguje.
Načítání podporuje PBES2 (PBKDF2 + AES/3DES-CBC) i staré PKCS12
PBE SHA1+3DES a ověřuje MAC keystore. Vygenerovaný keystore je
běžný PKCS12 čitelný keytoolem i apksignerem, takže klíč jde
používat i mimo patcher. Volby `--apksigner` a `--zipalign` už
nejsou potřeba; patcher je přijme a upozorní, že podpis
i zarovnání dělá sám.

Podpis je ověřený na reálném APK klienta 4.69.5: patchnuté
a podepsané vlastním kódem (automaticky vygenerovaným klíčem
i existujícím keystore) prochází `apksigner verify` pro v1, v2
i v3, `zipalign -c` i `dexdump` obou dex souborů.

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
  před patchem a vlastním kódem podepsané APK prochází
  `apksigner verify` v1/v2/v3 i `zipalign -c`.

## English summary

`project-eden-apk-patcher` (in `tools/apk-patcher/`) points a
user-supplied Tapped Out APK at a Project Eden server and DLC URL. It
rewrites the known game/director/DLC addresses, rebuilds dex files
in pure Rust (re-sorting string/type/proto/field/method ids and
rewriting every index reference, so no apktool or Java is needed),
patches the four known `libscorpio` builds by SHA-256 fingerprint,
fixes dex headers, strips
the old signature and reports every change. Signing is built in:
APK Signature Scheme v1, v2 and v3 with zipalign-style alignment
in pure Rust, no Android SDK, Java or keytool needed. When you have
no key, the patcher generates an RSA-2048 key with a self-signed
certificate and stores it as a PKCS12 keystore plus a password
file, so later versions are signed with the same key and install
over each other; back up both files. Existing PKCS12 keystores
remain supported. Native patch rules are based on the MIT
licensed d-fens/tstoapkpatcher; the implementation here is original.
