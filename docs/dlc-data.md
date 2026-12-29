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
