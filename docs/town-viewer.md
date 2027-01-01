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
balíčky se při prvním otevření vieweru zaindexují na
pozadí (dashboard na indexaci nečeká, UI stav ukazuje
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
(geometrie je přibližná). Vypnout lze volbou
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

### Sprite katalog, atlas a sprity z modů (dávka 7)

Admin dashboard *Herní data* má navíc **Sprite katalog**:
přehled a vyhledávání budov, dekorací, postav, skinů a
dalších spritů ze slovníků, indexu úplného DLC a zapnutých
modů (`GET …/api/town-viewer/catalog?category=&q=&offset=&limit=`,
stejná práva jako sprite endpoint: admin/moderátor nebo
přihlášený hráč, rate limit). U každé položky je zdroj
(dodaná složka / mod / DLC / indexace / schematický),
varianty snow/flipped, rozměry a balíček. Rozměry postav
s `.bcell` kandidátem se počítají z prvního rámce
kompozice (hlavní obrázek + subcelly), takže katalog
hlásí stejné rozměry, jaké vrací sprite endpoint jako PNG,
ne `null`. Katalog se staví
z generovaných slovníků a indexu DLC provozovatele, žádný
katalog jiného serveru se nekopíruje; bez DLC ukazuje
slovníkové položky schematicky. Skiny se berou z dodaného
katalogu (typ), slovníků a indexu (základy se „skin“ mimo
Skinnera apod.), nové sprity modů mimo slovníky jsou
v kategorii dalších spritů.

**Atlas** seskupí vybrané sprity do PNG stránek
s manifestem obdélníků, aby se nemusely načítat jednotlivě:
`GET …/api/town-viewer/atlas?sprites=a,b,c&snow=&flipped=`
(manifest, ETag/304) a `…/atlas/page?sprites=…&page=0`
(PNG stránka, ETag/304). Limity: nejvýš 64 spritů,
stránka 2048×2048, nejvýš 8 stránek a 32 Mpx celkem;
chybějící nebo příliš velké sprity manifest vyjmenuje
v `missing`. Stránky i manifest se cachují do
`town_viewer_cache_dir/atlas/`, nikdy do `dlc/`. Do atlasu
patří dekódovatelné `.rgb`/`.bcell` sprity z DLC a modů;
rastrový sprite modu (png/jpg/webp) se servíruje jednotlivě
beze změny. Jednotlivé sprity dál fungují líně s ETag/304
a diskovou cache jako dřív. `If-None-Match` se u spritů,
atlas manifestu i stránek atlasu porovnává slabě jako
u statických assetů a DLC (prefix `W/`, seznam hodnot
i `*` dají 304) a 304 odpověď nese `ETag`
i `Cache-Control: private, max-age=86400`.

**Sprity z modů:** zapnuté mody mají ve vieweru stejnou
prioritu jako při DLC override. Vítězný override balíček
nebo soubor modu (podle priority a složky, jen platné
a zapnuté mody) nahradí DLC položky téhož balíčku/souboru
v indexu, nové balíčky a volné sprite soubory
(`.rgb`/`.bcell`/`.bsv3`/png/jpg/webp) se přidají a při
výběru kandidáta vyhrávají nad DLC; mezi mody rozhoduje
priorita manifestu. Snow varianta z DLC dál vyhrává nad
neutrálním spritem modu, když mod zimní variantu nemá.
Priorita zdrojů celkem: dodaná složka spritů > mod > DLC >
schematický režim. Vypnuté mody (celkově, jednotlivě,
blokované i potlačený title screen mod) overlay vůbec
nevytvářejí a chování se nemění. Bezpečnost cest a přípon
je stejná jako u modů (kanonická cesta uvnitř mods složky,
whitelist přípon, limity počtu zdrojů/položek/velikostí);
do `dlc/` ani do mods složky se nikdy nezapisuje. Zdroj
„mod“ ukazují layout (`spriteSource`, `modEntries`,
`modSources`), katalog, prohlížeč herních dat i hlavička
`x-town-viewer-source` sprite odpovědi. Overlay vyžaduje
zapnutý DLC zdroj spritů (`town_viewer_dlc_enabled`);
bez něj viewer dál kreslí schematicky, resp. z dodané
složky.
