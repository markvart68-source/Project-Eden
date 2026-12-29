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
- **Katalog historických eventů** (146 eventů z DLC
  gameconfig dat) je v sekci Event jako předvolby
  plánování: výběr eventu předvyplní název plánu, herní čas
  a délku okna podle původního eventu včetně aktů.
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

### Servírování DLC, cache hlavičky a fallback indexu

Soubory z `dlc/` server servíruje pod `/dlc/...` (případně
pod `local_dlc_folder`) streamovaně s `Content-Length` a nově
i s cache hlavičkami:

- `ETag` (slabý, z velikosti a času změny souboru),
  `Last-Modified` a `Cache-Control: public, …, must-revalidate`
  — balíčky `max-age=86400` (den), indexové soubory
  `DLCIndex-*` jen `max-age=300` (5 minut), protože index
  určuje, co klient stáhne.
- Podmíněné požadavky `If-None-Match` a `If-Modified-Since`
  vrací `304` bez těla, takže klient ani proxy balíčky
  nestahují znovu, dokud se nezmění. `If-None-Match` má
  přednost před `If-Modified-Since`.
- Totéž platí pro soubory právě stažené z `dlc_upstream_url`
  do cache; další požadavek už trefí lokální soubor a jeho
  ETag.

Když klient žádá index pro svou verzi (například
`DLCIndex-v4-69-5-….zip`), který na serveru chybí, ale hlavní
index existuje, server místo `404` obslouží hlavní index ve
formátu, který klient žádá, a klient DLC dál stáhne podle něj:

- Hledá se `DLCIndex-Main.zip` / `DLCIndex-Main.xml`
  (případně `DLCIndex.zip` / `.xml` nebo index jiné verze)
  nejdřív ve stejném adresáři, pak v kořeni `dlc/` a nakonec
  v bezprostředních podadresářích kořene (layout `dlc/4.69/…`).
- Žádá-li klient ZIP a hlavní index je XML, ZIP se vygeneruje
  v paměti a obsahuje `DLCIndex-Main.xml` i alias podle
  žádaného názvu (`DLCIndex-v4-69-5-….xml`). Naopak při
  žádosti o XML se XML vytáhne z hlavního ZIP indexu.
- Odpověď z fallbacku poznáš podle hlavičky
  `x-project-eden-dlc-index-fallback: main-index` a v logu;
  cache hlavičky i `304` fungují stejně jako u přesného
  souboru.
- Přesný lokální soubor má vždy přednost. Při nastavené
  `dlc_upstream_url` se nejdřív zkusí upstream a fallback
  nastupuje až po jeho selhání. Když žádný hlavní index
  neexistuje, zůstává `404` jako dosud.
