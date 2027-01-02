# Town viewer interně

Indexace DLC balíčků, dekódování `.rgb`/`.bcell`, cache, pojistky pro aktivně hraná města a práva k městům přátel.

### Town viewer

Admin dashboard má podstránku *Town viewer*
(`/dashboard/townviewer`, výběr hráče) a user dashboard
podstránku *Prohlížeč měst* (`/userdash/townviewer`,
na hlavní stránce jen tlačítko): hráč si vybere
vlastní město (výchozí) nebo město přijatého přítele
(accepted přátelství v obou směrech; čekající pozvánky
města neukazují). Práva kontroluje server na každém
požadavku podle session hráče – cizí město bez přijatého
přátelství vrátí 403, bez přihlášení 401 a v seznamu
měst nejsou žádné e-maily. Prohlížení je jen čtení:
nezapisuje herní návštěvu (`FriendVisits`) ani audit.
Izometrický canvas pohled umí posun myší i dotykem, zoom
kolečkem, pinch i tlačítky, vyhledávání budovy podle názvu,
klik na budovu s detailem, přepínače popisků, silnic/řek,
dekorací a sněhové varianty spritů a reset pohledu.
Kreslí se jen viditelná oblast a sprity se načítají líně.
Viewer ukazuje statický snímek města: UI uvádí „stav z
HH:MM:SS“ a nové uložení aktivně hrajícího hráče se projeví
až po tlačítku *Obnovit*, žádné automatické živé
překreslování. Pojistky pro aktivně hraná města:
rozložení se cachuje podle otisku bajtů města a verze
katalogu/DLC indexu (LRU, strop 32 MiB; API uvádí
`snapshotAtMs`, `snapshotId` a `layoutCache`), parsování
běží mimo async vlákna a současná generování nových
rozložení omezuje semafor (při přetížení 503 +
`Retry-After`, cache zásahy permit nepotřebují),
prohlížení má rate limit (hráč 60/min, admin 180/min,
429 + `Retry-After`) a seznam měst přátel cachuje stav
a úroveň podle mtime+velikosti souboru, takže nezměněná
města se znovu nečtou ani nedekódují.

Sprite katalog a obrázky nejsou součástí Project Eden.
**Stačí mít úplné DLC v `dlc/`** a viewer si sprity vytáhne
sám přímo z DLC balíčků (Game/Menu/BuildDecoGame apod.):
balíčky se zaindexují na pozadí hned po startu serveru
a po přihlášení do hry (pre-cache; dashboard na indexaci
nečeká, UI stav ukazuje
a stejné město samo znovu načítá, dokud indexace běží;
dřív selhané obrázky se při novém rozložení zkusí znovu),
sprite se najde podle
BSv2 názvu z gamescriptů včetně snow/flipped variant,
`.rgb` (RGBA4444 i RGBA8888) a první rámec `.bcell`
kompozice se dekódují vlastním dekodérem na PNG a výsledek
se cachuje do `town_viewer_cache_dir` (výchozí
`cache/town-viewer`, index s otiskem balíčků; do `dlc/` se
nikdy nezapisuje). Bez dodaného katalogu se použije
syntetický katalog z BSv2 názvů a rozměrů obrázků
(geometrie je přibližná: rámec se normalizuje podle tieru
balíčku -25/-50/-100 na 100-res měřítko a origin se
odhaduje z poměru půdorysu).
Pozice a vzhled kreslí viewer podle klienta: izometrická
projekce 68:37, anchor v jihozápadním rohu půdorysu
(půdorys se táhne +x/-y), sprite rámec v authored mřížce
63×33 px, `flipState` 0=SE/1=SW/2=NW/3=NE (1/3 otáčí
půdorys, směrové sprity plotů se vybírají podle směru,
chybějící překlopený sprite se zrcadlí kolem anchoru),
klientské pořadí kreslení s plochými základy pod terénem,
land bloky po 16 grid jednotkách od `landBlockPosition`
a terén dekódovaný jako 4×4 buňky na koupený land blok
(bloky se záporným světovým X – oceán – se vynechávají;
když délka `mapData` blokům neodpovídá, terén se
nekreslí místo hádání rozměrů). Stavějící se budova
(`buildState < 5`) ukazuje schematické lešení, ne hotový
sprite. Vypnout lze volbou
`town_viewer_dlc_enabled = false`.

Dodaná složka spritů je volitelná rychlejší a přesnější
cesta a má přednost před DLC. Provozovatel ji může
zkopírovat například ze složky `webpanel/data` jiného
serveru do `assets/town-viewer/` (volba
`town_viewer_assets_dir` v config.toml, prostředí
`GSR_TOWN_VIEWER_ASSETS_DIR`):

```text
assets/town-viewer/sprite_catalog.json
assets/town-viewer/buildings/<sprite>/<Neutral|Snow>/<Neutral|Snow|Flipped>.webp
assets/town-viewer/lite/            (volitelně)
```

Katalog se přenačítá při změně souboru, restart není
potřeba. UI i API uvádějí zdroj spritů (dodaná složka /
DLC / schematický režim) a stav indexace DLC. Bez
dodaných spritů i bez DLC viewer funguje schematicky
(izometrické půdorysy s názvy) a UI řekne, kam assety
patří. V release balíčcích je jen prázdná složka
`assets/town-viewer/` s README, žádné herní assety.

### Sprite katalog a atlas

Admin dashboard *Herní data* má navíc **Sprite katalog**:
přehled a vyhledávání budov, dekorací, postav, skinů a
dalších spritů ze slovníků a indexu úplného DLC
(`GET …/api/town-viewer/catalog?category=&q=&offset=&limit=`,
stejná práva jako sprite endpoint: admin/moderátor nebo
přihlášený hráč, rate limit). U každé položky je zdroj
(dodaná složka / DLC / indexace / schematický),
varianty snow/flipped, rozměry a balíček. Rozměry postav
s `.bcell` kandidátem se počítají z prvního rámce
kompozice (hlavní obrázek + subcelly), takže katalog
hlásí stejné rozměry, jaké vrací sprite endpoint jako PNG,
ne `null`. Katalog se staví
z generovaných slovníků a indexu DLC provozovatele, žádný
katalog jiného serveru se nekopíruje; bez DLC ukazuje
slovníkové položky schematicky. Skiny se berou z dodaného
katalogu (typ), slovníků a indexu (základy se „skin“ mimo
Skinnera apod.).

**Atlas** seskupí vybrané sprity do PNG stránek
s manifestem obdélníků, aby se nemusely načítat jednotlivě:
`GET …/api/town-viewer/atlas?sprites=a,b,c&snow=&flipped=`
(manifest, ETag/304) a `…/atlas/page?sprites=…&page=0`
(PNG stránka, ETag/304). Limity: nejvýš 64 spritů,
stránka 2048×2048, nejvýš 8 stránek a 32 Mpx celkem;
chybějící nebo příliš velké sprity manifest vyjmenuje
v `missing`. Stránky i manifest se cachují do
`town_viewer_cache_dir/atlas/`, nikdy do `dlc/`. Do atlasu
patří dekódovatelné `.rgb`/`.bcell` sprity z DLC. Jednotlivé sprity dál fungují líně s ETag/304
a diskovou cache jako dřív. `If-None-Match` se u spritů,
atlas manifestu i stránek atlasu porovnává slabě jako
u statických assetů a DLC (prefix `W/`, seznam hodnot
i `*` dají 304) a 304 odpověď nese `ETag`
i `Cache-Control: private, max-age=86400`.

