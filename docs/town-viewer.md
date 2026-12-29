# Town viewer interně

Indexace DLC balíčků, dekódování `.rgb`/`.bcell`, cache, pojistky pro aktivně hraná města a práva k městům přátel.

### Town viewer

Admin dashboard má stránku *Town viewer* (výběr hráče),
user dashboard sekci *Prohlížeč měst*: hráč si vybere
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
a samo se po doběhnutí znovu načte), sprite se najde podle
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
