# Obnovený event (event restore)

Descriptor-driven obnova jednoho historického eventu: provozovatel
popíše event jako data v sekci `[event_restore]` v `config.toml`,
server z deskriptoru počítá herní čas, posílá klientovi výslovně
zadané gameplayconfig položky a hlídá konflikt title screenů.
Výchozí je vypnuté; změna konfigurace platí po restartu. Přehled
je v admin dashboardu (sekce **Event**) a přes příkaz
`project-eden-server event restore`.

Katalog historických eventů (dashboard Event → katalog, API
`/dashboard/api/event/presets`) obsahuje přes 140 presetů
z DLC dat: klíč, název, interní název, odhad začátku/konce
a aktů. Časy z katalogu jsou odhad, ne záruka chování klienta;
jestli DLC vůbec obsahuje stopy eventu, ukazuje předkontrola
u presetu (`found` / `not-found` / `unknown`). Bez úplného DLC
s eventovými definicemi a menu balíčky event ve hře nepoběží,
i když je deskriptor správně.

## Deskriptor

```toml
[event_restore]
enabled = true
# Klíč eventu z katalogu (nebo interní název).
event_key = "abartfuture"
# Název pro přehled; prázdný = název z katalogu.
name = ""
# Reálný začátek obnoveného okna (unix sekundy, povinné).
restore_start = 1800000000
# Historický herní čas v okamžiku restore_start;
# 0 = začátek eventu z katalogu.
reference_time = 0
# Další posun herního času v sekundách (i záporný).
offset_secs = 0
# Délka okna v reálných sekundách; 0 = délka z katalogu.
duration_secs = 0
# Referenční relativní cesta menu balíčku eventu v DLC
# (jen diagnostika, server ji nemění).
title_screen_package = ""
# "event" (výchozí) nebo "eden", viz Title screen níže.
title_screen_policy = "event"

# Akty; prázdné = akty z katalogu (jen přehled).
[[event_restore.acts]]
name = "Act 1"
starts_at = 1723042860
# Volitelná přesná name/value položka gameplayconfigu,
# opsaná z vlastních DLC dat; prázdné = jen přehled.
gameplay_name = ""
gameplay_value = ""

# Prahy prize tracku v rostoucím pořadí.
[[event_restore.prize_track]]
name = "První cena"
threshold = 100
currency = ""
gameplay_name = ""
gameplay_value = ""

# Obecné gameplayconfig položky pro aktivní okno
# (historická data eventu, MTX přepínače apod.).
[[event_restore.gameplay_overrides]]
name = "<GameConfig>:Dates:<klíč>"
value = "<hodnota z DLC dat>"
```

Neplatný deskriptor (neznámý `event_key`, chybějící
`restore_start`, neseřazené akty, nerostoucí prahy, duplicitní
gameplay klíč, poloviční gameplay dvojice) se **neaktivuje**
a důvod je vidět v dashboardu, v `event restore` i v
`config validate`. Vypnutý deskriptor se nevaliduje, takže
rozpracované hodnoty smí v configu zůstat. Zapnutí/vypnutí jde
i přes prostředí `GSR_EVENT_RESTORE_ENABLED`.

## Časový model a precedence

Herní čas eventu běží stejně rychle jako reálný:

```
event_time(now) = reference_time + (now - restore_start) + offset_secs
```

Aktivní je restore v reálném okně
`[restore_start, restore_start + duration_secs)`. V aktivním
okně má obnovený event přednost před naplánovaným eventem
i ručním lobby časem (dashboard ukazuje `effectiveSource`:
`restore` / `schedule` / `manual` / `now`); mimo okno platí
dosavadní pravidla beze změny. `restore_start` je povinný
reálný čas právě proto, aby se herní čas po restartu serveru
nevracel na začátek eventu.

Lobby/time v aktivním okně vrací čerstvě spočítaný herní čas
(včetně milisekund), takže klient vidí event v aktivním okně
a akty se přepínají podle herního času. Když posun
(reference + offset) dostane herní čas mimo katalogové okno
eventu, server to zaloguje jako varování a přehled ukazuje
`eventTimeInCatalogWindow: false` – klient pak event nejspíš
neuvidí, i když restore běží.

## Co se posílá klientovi

Jen známými cestami a jen výslovně zadaná data:

- **Lobby čas** – herní čas podle vzorce výše.
- **Gameplayconfig** – položky `gameplay_name`/`gameplay_value`
  z aktů, prize tracku a `gameplay_overrides` přepíšou
  stejnojmenné položky `GameplayConfig.json` (nebo se přidají)
  po dobu aktivního okna. Tvar name/value je přesně ten, který
  gameplayconfig už používá; klíče i hodnoty musí provozovatel
  opsat ze svých DLC dat (např. historická data eventu nebo
  MTX přepínače). Server žádné gamescript klíče ani hodnoty
  nehádá – bez zadané položky se akty ani prize track
  klientovi neposílají, jsou jen v přehledu. Při zapnutém
  restore se gameplayconfig odpověď necachuje (`no-cache`),
  aby klient po začátku/konci okna nedostával starý config.

Nepoužívá se:

- **Event protoland** (`/bg_gameserver_plugin/event/...`) nese
  akce přátel uložené v `.events` souboru, ne sezónní event.
- **`pinEvents`** je příchozí telemetrie klienta, server přes
  něj nic neposílá.

Postup hráče v prize tracku, crafting, daily/weekly challenges,
community goals, odměny, menu a questy řeší klient a gamescripty
z DLC podle herního času a gameplayconfigu; server je sám
nepočítá ani neověřuje. Přehled proto ukazuje prahy prize
tracku, ale ne dosažený postup hráče.

## Title screen

Eventový title screen řeší eventové definice a původní menu
balíčky z úplného DLC, ne override SystemMenus vestavěného
Eden title screen modu. Aby se oba nepraly:

- `title_screen_policy = "event"` (výchozí): po dobu aktivního
  restore se override vestavěného Eden title screen modu
  neservírují – balíček SystemMenus i generované override
  indexy najednou, jinak by CRC v indexu nesedělo s původním
  balíčkem a klient by stahoval dokola. Ostatní mody se
  servírují dál. Očekává se eventový title screen z DLC.
- `title_screen_policy = "eden"`: Eden mod se servíruje dál
  i během restore; eventový title screen se nemusí zobrazit.

`title_screen_package` je jen referenční cesta menu balíčku
eventu v DLC pro diagnostiku; server ji nepřepisuje ani
negeneruje, původní balíček servíruje DLC cesta jako dosud.
Který title screen se očekává (`event` / `eden` / `original`),
hlásí log při přechodu stavu restore, přehled v dashboardu
i `event restore`. Při potlačení log výslovně říká, že se
Eden title screen mod neservíruje kvůli aktivnímu restore
s politikou `event` a původní SystemMenus i indexy chodí
beze změny – neservírování override během eventu tedy
není chyba modu, ale řízená politika; pro Eden title
screen i během eventu nastav `title_screen_policy = "eden"`. Je to diagnostika očekávání, ne vizuální
ověření – to musí proběhnout v reálném klientovi s úplným DLC.

## Přehled a log

Dashboard Event ukazuje stav (`disabled` / `invalid` /
`upcoming` / `active` / `ended`), okno, herní čas, aktuální
a následující akt, prahy prize tracku, názvy gameplay položek,
očekávaný title screen a případné chyby deskriptoru. Stejný
přehled tiskne `event restore` (funguje i bez běžícího
serveru; očekávaný title screen tam vychází z konfigurace
modů, živý stav modu ukazuje dashboard). Přechody
aktivace/konce se zapisují do audit logu jako
`event_restore_started` / `event_restore_ended` (actor
`system`) a do logu serveru včetně očekávaného title screenu.

## English summary

Descriptor-driven restore of one historical event: the operator
describes the event as data in the `[event_restore]` section of
`config.toml` (off by default, applies after restart; overview
in the admin dashboard Event section and via `event restore`).
The descriptor references the historical event catalog by
`event_key`; name, reference time, duration and acts default
from the catalog (estimates from DLC data, not a guarantee of
client behaviour). Game time runs at real speed:
`reference_time + (now - restore_start) + offset_secs`, active
in `[restore_start, restore_start + duration_secs)`, taking
precedence over scheduled events and the manual lobby time.
Only known client paths carry data: lobby/time and explicitly
configured gameplayconfig name/value items (from acts, prize
track thresholds and `gameplay_overrides`, copied by the
operator from their DLC data – the server never guesses
gamescript keys). Friend-event protoland and `pinEvents`
telemetry are not seasonal-event channels and are not used.
With the default `title_screen_policy = "event"` the built-in
Eden title screen mod overrides (package and generated indexes
together) are not served while the restore is active, so the
event title screen from the original DLC menu packages can
show; the log states this suppression reason explicitly
(original SystemMenus and indexes are served unchanged),
so not serving the override during an event is controlled
policy, not a mod failure. The expected title screen is
also shown in the overview, but visual verification still
needs the real client
with complete DLC. An invalid descriptor never activates and
reports its issues in the dashboard, CLI and `config validate`.

## Checklist obnovy eventu

Dashboard Event i `event restore` ukazují checklist
obnovy eventu podle zkušeností z historických eventů.
Server hodnotí jen deskriptor; položky `manual` musí
provozovatel ověřit ve svých DLC datech a v reálném
klientovi, server gamescript sémantiku nehádá:

- `descriptor` – deskriptor je platný a aktivuje se,
- `catalog_window` – herní čas leží v katalogovém
  okně eventu,
- `acts` – data aktů a jejich gameplay položky,
- `prize_track` – prahy prize tracku a jejich
  gameplay položky,
- `rush_spawn_rates` – rush/spawn rates v gameplay
  položkách, jinak ruční ověření v DLC datech,
- `shop_cleanup` – po eventu mají bundle a kategorie
  eventu zmizet z obchodu (ruční ověření),
- `quest_cleanup` – po eventu nemají zůstávat
  nedokončitelné questy eventu (ruční ověření),
- `past_event_items` – přesun předmětů z minulých
  eventů do Past Event Items (ruční ověření),
- `title_screen` – politika title screenu a
  referenční menu balíček eventu.

Stav položky je `ok`, `warn`, `missing` nebo
`manual`; checklist je i v JSON přehledu dashboardu
jako `checklist`.

## Softlock kontroly tutorialu

`project-eden-server town softlock <cesta>` (nebo
`--player <mayhemId>`) ověří město na softlocky
tutorialu a počátečních questů, jen ke čtení:
dekódovatelnost a id, úroveň vůči
`tutorialComplete`, unikátní instance ID, reference
jobů na existující postavy a budovy, konzistentní
počet cílů questů a v tutorialu (level 1, tutorial
nedokončený) Sky Finger/NewHorizons questy pro
pozdější level a myPad joby bez Homera ve městě.
Minimální template město nového hráče všemi
kontrolami prochází; questy a joby tutorialu si
klient vytvoří sám z DLC dat. Exit kód 1 znamená
softlock chybu, varování exit kód nemění.
