# DLC data a generátory slovníků

Jak Project Eden používá DLC gamescripty, textpooly a generované slovníky názvů. Celé DLC ani textpooly se do repozitáře nekopírují; generují se jen malé faktické tabulky ID a názvů.

### Herní data z DLC: názvy, prohlížeč, eventy a kontrola DLC

Názvy měn, budov, postav, jobů a questů jsou skutečné
zobrazované názvy z anglického textpoolu DLC dat (například
*Simpson House* místo interního `SimpsonHome`), kde textpool
název chybí, použije se humanizovaný interní název.
Generátory berou volitelně cestu k textpoolu:

```text
python3 tools/generate_currency_names.py <cesta>/Main/gamescripts --textpool-dir <cesta>/Main/textpools-en
python3 tools/generate_game_names.py <cesta>/Main/gamescripts --textpool-dir <cesta>/Main/textpools-en
python3 tools/generate_game_data.py <cesta>/Main/gamescripts
```

- **Analyzátor města** navíc hlásí neznámá ID (mimo DLC
  data), deprecated ID a částky měn nad stropem z DLC dat
  (například Real Estate Value má maximum 2 000 000 000).
  Jen hlášení, nic se nemaže ani neopravuje.
- **Editor měn** u měny se stropem varuje a nastavení nad
  strop vyžaduje potvrzení navíc (API bez potvrzení odmítne
  s `needs_confirmation`).
- **Katalog historických eventů** (146 eventů) je v sekci
  Event jako předvolby plánování: výběr eventu předvyplní
  název plánu, herní čas a délku okna podle původního
  eventu včetně aktů. Preset vzniká z více zdrojů
  (gameconfig, dates, specialevents, menuconfig,
  notifications) a začátek/konec/akty jsou **odhad**, ne
  záruka chování klienta; u presetu je předkontrola, jestli
  provozovatelovo DLC obsahuje stopy eventu
  (`found`/`not-found`/`unknown`).
- **Prohlížeč herních dat** (admin dashboard *Herní data*,
  v user dashboardu sekce *Prohlížeč herních dat*) umí
  vyhledávat budovy, postavy, joby, questy a měny podle ID
  i názvu (částečná shoda, bez diakritiky) a ukáže detail –
  cenu, prodejní cenu, unikátnost, dobu stavby, požadovaný
  level, odměny jobu, set postavy, strop měny a zdrojový
  event. Jen čtení; detaily a katalog eventů generuje
  `tools/generate_game_data.py` do `src/game_data.rs`.
- **Kontrola úplnosti DLC** (admin dashboard *DLC* nebo
  `project-eden-server dlc check`) porovná složku `dlc/`
  proti manifestu `DLCIndex-Main.xml`: chybějící soubory,
  rozdílné velikosti, CRC neshody a soubory navíc. Jen
  čtení; když manifest chybí, kontrola to srozumitelně
  ohlásí. Exit kód CLI 0 = DLC úplné, 1 = nálezy/chybí
  manifest, 2 = chyba použití.

- **Validátor balíčků** (rozšíření `dlc check`, dashboard
  *DLC* i CLI): BGrm index (položka `0`, magic `BGrm`),
  vnořený ZIP (položka `1`, musí jít otevřít), shoda
  názvů index ↔ disk včetně složky z `LocalDir`,
  duplicity (v indexu, názvů balíčků ve víc složkách
  i položek včetně přesných duplicit z centrálního
  adresáře), velikosti (`FileSize` i
  `UncompressedFileSize` vs. vnořený ZIP), jazyk
  textpoolů, verze verzovaných indexů a počáteční
  balíčky (SystemMenus/gamescripts/textpool, případně
  označené `initial`). **Jen hlášení** (chyby/varování/
  informace v reportu), nikdy automatické opravy;
  význam `ok` (úplnost proti manifestu) a exit kódu
  se nemění.
- **Pozorovatelnost stahování DLC**: dokončená
  a přerušená stažení (stream pozná nedoslaný zbytek),
  `404` na verzované indexy podle názvu a detekce
  smyčky opakovaného stahování (5 plných stažení téhož
  balíčku za 10 minut = klient balíček pravděpodobně
  odmítá kvůli velikosti/CRC a stahuje dokola).
  Agreguje se jen podle názvu souboru, **bez IP**;
  souhrn je v admin dashboardu *General* a v `/metrics`
  (`dlc_downloads_total`, `dlc_download_loops_total`).

### Servírování DLC a cache hlavičky

Soubory z `dlc/` server servíruje pod `/dlc/...` (případně
pod `local_dlc_folder`) streamovaně s `Content-Length` a nově
i s cache hlavičkami:

- `ETag` (silný, z velikosti, času změny včetně nanosekund
  a na Unixu i inode/ctime, takže i nahrazení balíčku se
  stejnou velikostí a zachovaným mtime ho zneplatní),
  `Last-Modified` a `Cache-Control` — balíčky
  `public, max-age=86400, must-revalidate` (den), indexové
  soubory `DLCIndex-*` `no-cache, must-revalidate`, protože
  index určuje, co klient stáhne a špatná odpověď nesmí
  zůstat v cache klienta.
- `304` bez těla vrací jen shodný `If-None-Match`.
  `If-Modified-Since` samo o sobě `304` nedává: má sekundové
  rozlišení, takže balíček nahrazený ve stejné sekundě by
  klientovi nechal starou verzi; bez ETagu odejde plná
  odpověď. DLC odpovědi se nikdy negzipují, aby seděly
  délky, rozsahy i ETag.
- Přerušené stahování lze obnovit: `Range: bytes=…` vrací
  `206` s `Content-Range`, `Accept-Ranges: bytes` a přesnou
  délkou zbytku; `If-Range` (ETag nebo datum) hlídá, že se
  soubor mezitím nezměnil — při neshodě odejde celá nová
  verze (`200`), ne slepenec staré a nové. Nesplnitelný
  rozsah vrací `416`. Stream se omezuje na deklarovanou
  délku, takže změna souboru během odesílání nevytvoří
  odpověď delší než `Content-Length` a zkrácení přeruší
  spojení místo tiše neúplného balíčku.
- Úplnost proti indexu: lokální balíček, jehož velikost
  nesedí s manifestem `DLCIndex-Main.xml`, se z cache
  neservíruje (zkusí se upstream, jinak `502` místo části
  DLC). Stažení z `dlc_upstream_url` se do cache uloží
  (atomicky, unikátní tmp + fsync + rename), jen když délka
  sedí s deklarovaným `Content-Length` upstreamu a velikost
  i CRC32 s manifestem, je-li v něm balíček uvedený;
  zkrácený nebo změněný balíček se necacheuje ani nepošle.
  Totéž platí pro cache hlavičky právě stažených souborů;
  další požadavek už trefí lokální soubor a jeho ETag.
- Kontrola `dlc check` navíc hlásí balíčky bez velikosti
  i CRC v manifestu jako neověřitelné (`unverified`) a
  nepočítá je jako OK; zkrácený balíček se projeví jako
  neshoda velikosti i CRC, změněný stejné velikosti jako
  neshoda CRC.

Když klient žádá index pro svou verzi (například
`DLCIndex-v4-69-5-….zip`), který na serveru chybí, server
vrátí `404` s `Cache-Control: no-store`, i když hlavní index
existuje. Živý test alpha.21 ukázal, že obsloužení hlavního
indexu pod verzovaným názvem klienta zasekne před načtením
města: nikdy nevyžádá odkazovaný index ani balíčky. `404`
z alpha.19 ho naopak nechá pokračovat přes hlavní index,
který se servíruje jen pod svým vlastním názvem. Při
nastavené `dlc_upstream_url` se chybějící soubor nejdřív
zkusí stáhnout z upstreamu.

### DLC pipeline: sestavení nového DLC adresáře (`dlc build`)

`dlc build` spojí úplné DLC s opravenými gamescripty a
textpooly do **nového** výstupního adresáře, přegeneruje
manifest/index a ověří úplnost proti němu. Slouží k přípravě
opraveného DLC mimo běžící server; žádné DLC data se tím
nedostávají do repozitáře ani do release.

```text
project-eden-server dlc build --base <úplné-dlc> --output <nový-adresář> \
    [--gamescripts <adresář>] [--textpools <adresář>] \
    [--textpool-lang <lang>]
```

- `--base` je adresář úplného DLC (balíčky a případně
  `DLCIndex-Main.xml` v kořeni). Zkopíruje se celý včetně
  podadresářů.
- `--gamescripts` se kopíruje do `Main/gamescripts/` ve
  výstupu. Když adresář obsahuje `Main/gamescripts/`
  (nebo `gamescripts/`), použije se ten podadresář.
- `--textpools` se kopíruje do `Main/textpools-<lang>/`
  (výchozí `en`, mění `--textpool-lang`). Když adresář
  obsahuje podadresáře `textpools-*` (případně pod `Main/`),
  zkopíruje se každý pod svým názvem; adresář pojmenovaný
  `textpools-<lang>` se použije tak, jak je.
- Soubory `*.zip` v kořeni overlay adresáře jsou opravené
  DLC balíčky: kopírují se do kořene výstupu a přepíšou
  balíček stejného názvu z base DLC. Balíčky se nerozbalují
  ani nepřepakovávají; loose gamescripty/textpooly zůstávají
  jako soubory pod `Main/`.
- Manifest `DLCIndex-Main.xml` se přegeneruje podle
  skutečných balíčků ve výstupu: opraví se `FileSize` a
  `IndexFileCRC`, balíčky chybějící v manifestu se doplní
  a zbytek původního manifestu se zachová. Když manifest
  v base DLC chybí, vytvoří se nový ze všech top-level
  `*.zip` balíčků (kromě indexů). Zároveň se zapíše ZIP
  podoba `DLCIndex-Main.zip`. Balíček uvedený v manifestu,
  který ve výstupu chybí, se z manifestu nemaže, aby ho
  ověření ohlásilo.
- Nakonec proběhne stejná kontrola úplnosti jako
  `dlc check` nad výstupem. Exit kód 0 = DLC úplné,
  1 = nálezy nebo chyba sestavení, 2 = chyba použití.
  Loose overlay soubory pod `Main/` se hlásí jako soubory
  navíc mimo manifest; samy o sobě chybu nedělají.

Bezpečnostní pravidla: vstupní adresáře se jen čtou a nikdy
se nemění. Výstup musí být nový nebo prázdný adresář mimo
všechny vstupy — výstup uvnitř vstupu, vstup uvnitř výstupu
i neprázdný výstup nástroj odmítne, takže nemůže přepsat
zdrojové ani běžící DLC. Symbolické odkazy ve vstupech se
odmítají, aby kopie nemohla uniknout mimo zadané adresáře.
Při chybě uprostřed kopírování může ve výstupu zůstat
částečná kopie k prohlédnutí; nástroj ji sám nemaže.
