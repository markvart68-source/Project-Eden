# Databáze a formáty dat

SQLite schéma, soubory měst, donuty, měny a bezpečné úpravy dat.

## Adresáře hráčů

Složka každého hráče v `data/` se jmenuje
`data/<email>--<mayhemId>/`, aby bylo poznat, čí město
v ní je; soubory uvnitř si drží jména `<mayhemId>.land`,
`<mayhemId>.currency`, `donuts.txt`, avatar a další.
E-mail se do názvu složky očistí pro Windows (malá
písmena, neplatné znaky `< > : " / \ | ? *` a mezery se
nahradí `_`, max 96 znaků). Anonymní hráči bez e-mailu
mají složku jen `data/<mayhemId>/`.

Staré složky `data/<mayhemId>/` se při startu serveru
bezpečně přejmenují na e-mailový tvar (včetně aktualizace
`LandSavePath`/`CurrencySavePath` v databázi); při změně
e-mailu v user dashboardu nebo admin dashboardu se složka
přejmenuje hned. Když cílový adresář už existuje, soubory
se sloučí bez přepisování a konfliktní soubory zůstanou
v původní složce. Server složku hráče vždy najde podle
přípony `--<mayhemId>`, takže i nepřejmenovaná nebo ručně
přejmenovaná složka dál funguje.

Soubor města z jiného serveru může mít příponu `.pb`
místo `.land` – obojí je stejný raw protobuf
`LandMessage`. Import v admin dashboardu, user
dashboardu i veřejném uploadu přijímá `.land` i `.pb`
a interně město vždy ukládá jako `<mayhemId>.land`;
export umí obě přípony (`?format=pb` u exportu města),
analyzátor (`town analyze`/`town softlock`) přijme
cestu k `.pb` souboru a importér z cizí datové složky
najde i `<mayhemId>.pb`, když `.land` chybí.

## Donuty (donuts.txt)

Zůstatek donutů každého hráče je v čitelném souboru
`data/<email>--<mayhemId>/donuts.txt`, takže jde jednoduše upravit
v textovém editoru i za běhu serveru:

```ini
# Donuty hráče – uprav číslo a ulož, server si ho načte
# při dalším požadavku hry. Neměň názvy klíčů.
balance=1234
total_purchased=0
total_awarded=1234
created_at=1715911362
updated_at=1798068000000
```

Stačí změnit `balance` (případně i `total_awarded`) a uložit –
server soubor načítá při každém požadavku hry i dashboardu, restart
není potřeba. Vedle něj se dál udržuje synchronizovaný protobuf
`<mayhemId>.currency` jako v originálu (kompatibilita/záloha);
herní protokol se nemění. Existujícím hráčům se `donuts.txt`
vytvoří automaticky z jejich `.currency` souboru při prvním
požadavku. Když je `donuts.txt` neplatný (např. nečíselný
`balance`), server zaloguje warning, použije hodnotu z `.currency`
a soubor nepřepíše – po opravě čísla se zase začne používat.

## Databáze a SQL konzole
Podrobný popis správy databáze je níže v převzaté technické sekci.

### Správa databáze a SQL konzole

- Sekce **Databáze** (`/dashboard/database`) je jen pro roli
  `admin` (moderátor dostane `403` na stránce i API;
  `x-admin-key` je plný admin jako jinde). Ukazuje přehled
  `users.db` (soubor, velikost, WAL, tabulky s počty řádků),
  schéma vybrané tabulky a stránkování řádků. Citlivé sloupce
  (tokeny, `UserCred`, hashe hesel, TOTP secret, recovery
  hashe, session hodnoty…) jsou v přehledu řádků maskované.
- **SQL konzole** provede jeden SQL příkaz najednou, včetně
  `INSERT`/`UPDATE`/`DELETE`/DDL. Pojistky: před každým
  zápisem se automaticky vytvoří záloha `pre-sql` (když
  záloha selže, zápis neproběhne), destruktivní příkazy
  (`DELETE`, `DROP`, `ALTER`, `UPDATE` bez `WHERE`, `VACUUM`)
  vyžadují zaškrtnuté potvrzení, výsledek je omezený na
  500 řádků a příkaz na 10 s. Každá operace se zapíše do
  audit logu (kdo, druh příkazu, otisk SQL bez literálů,
  počet ovlivněných řádků, název zálohy). Zápisy běží pod
  maintenance zámkem jako obnova zálohy, takže herní
  požadavky mezitím čekají. Zakázané jsou `ATTACH`/`DETACH`,
  `load_extension`, `VACUUM INTO` a řízení transakcí
  (`BEGIN`/`COMMIT`/… – každý příkaz je atomický sám).
  **Pozor:** výsledky dotazů v konzoli maskované nejsou a
  můžou obsahovat citlivá data.
- Údržba v dashboardu: kontrola integrity, WAL checkpoint,
  `ANALYZE` a `VACUUM` (s potvrzením a zálohou `pre-vacuum`).
- Stejná správa je v terminálu (server se nespouští,
  respektuje `config.toml`, případně `--config <cesta>`):

  ```text
  project-eden-server db status
  project-eden-server db tables
  project-eden-server db schema Friends
  project-eden-server db rows Friends --limit 20
  project-eden-server db query "SELECT * FROM Friends LIMIT 10"
  project-eden-server db query "DELETE FROM Friends WHERE status='pending'" --yes
  project-eden-server db integrity
  project-eden-server db checkpoint
  project-eden-server db analyze
  project-eden-server db vacuum --yes
  project-eden-server db backup
  project-eden-server db help
  ```

  Destruktivní příkazy v CLI vyžadují `--yes`, před zápisem
  vzniká záloha `pre-sql` a operace se audituje (aktér
  `cli`). CLI funguje i při běžícím serveru (WAL +
  busy_timeout zápisy serializuje), ale záloha balí celou
  složku `data/` – pro destruktivní zásahy je jistější
  server nejdřív zastavit.

### Analyzátor města a bezpečné ukládání

- V sekci **Uložená města** je u každého hráče tlačítko
  **Analyzovat město** (admin i moderátor): úroveň,
  zkušenosti, peníze, počty budov (i unikátních typů),
  postav, jobů, questů, inventáře, notifikací a dalších
  částí, rozpad velikosti města podle top-level částí
  (`buildingData`, `gameObjectInfo`, `specialEventsData`…)
  a zdravotní kontroly – počty v hlavičce vs skutečnost,
  duplicitní instance ID, reference jobů na chybějící
  postavy/budovy, `nextInstanceID`, rozměry `landBlocks`
  a terénních map. Analyzátor nic neupravuje. Stejná
  analýza je v terminálu (jen čtení, respektuje
  `config.toml`, případně `--config <cesta>`):

  ```text
  project-eden-server town analyze data/<email>--<mayhemId>/<mayhemId>.land
  project-eden-server town analyze --player <mayhemId>
  project-eden-server town help
  ```

- Analyzátor navíc ukazuje **pojmenované přehledy** ze
  slovníků vygenerovaných z DLC dat (viz Editor měn níže):
  nejčastější typy budov (top 20 + zbytek souhrnně), postavy
  (top 50), aktivní joby včetně postavy a budovy (top 50)
  a questy podle stavu (top 50), vždy s názvem a ID,
  například *Chain Fence (1002)* nebo *Homer (3)*; neznámé
  ID se ukáže jako *Typ <id>* / *ID <id>*. Souhrn udává,
  kolik typů z města má název (budovy/postavy/joby/questy).

- **Bezpečné ukládání města:** každé uložení `.land`
  (herní klient, import v dashboardu i user dashboardu,
  reset timerů, inicializace nového hráče) se nejdřív
  ověří a zapisuje atomicky (dočasný soubor ve stejném
  adresáři + `fsync` + přejmenování). Neprázdné tělo musí
  jít dekódovat jako `LandMessage` a nesmí překročit
  10 MiB; poškozený, useknutý nebo příliš velký upload se
  odmítne a poslední dobré město zůstane beze změny.
  Prázdné tělo se přijme jen pro nového hráče bez města –
  existující město prázdným tělem nikdy nepřepíše.
  Ukládají se raw bajty beze změny, aby se neztratila
  neznámá pole novějšího klienta. Odmítnutá uložení
  počítá metrika `town_save_rejected_total` v `/metrics`.

### Editor měn

V obou dashboardech je editor měn, vždy zapnutý (bez přepínače
v konfiguraci):

- **Admin dashboard** (Uložená města → *Editor měn* u hráče,
  smí i moderátor stejně jako dosavadní nastavení donutů):
  přehled zůstatků a úpravy donutů, herních peněz
  (`userData.money`) i speciálních/eventových měn
  (`spendablesData`) – nastavit přesnou hodnotu, přidat,
  odebrat (nikdy pod 0), u speciálních měn i přidat nový typ
  nebo typ odstranit, včetně `nextTime`.
- **User dashboard** (sekce *Měny*): hráč si stejně upraví
  jen vlastní měny; server si hráče bere z přihlášení, ne
  z parametru, takže cizí účet upravit nejde. Změny mají
  rate limit 30 úprav za 10 minut na hráče.

Speciální měny se v editoru i analyzátoru města ukazují
s názvem a typem, například *Real Estate Value (105000)*;
při přidávání nového typu editor názvy našeptává. Slovník
548 měn (`src/currency_names.rs`) je vygenerovaný z DLC
gamescriptů projektu
[Project-Springfield-DLC](https://github.com/Project-Springfield/Project-Springfield-DLC)
(commit `d78e8af`, licence MIT); neznámý typ se ukáže jako
*Typ <id>*. Přegenerování po aktualizaci DLC dat:

```text
python3 tools/generate_currency_names.py <cesta>/Main/gamescripts
```

Stejným způsobem jsou vygenerované slovníky názvů budov
a dekorací (3 449), postav (1 025), jobů (18 927) a questů
(13 652) v `src/game_names.rs` pro pojmenované přehledy
analyzátoru města:

```text
python3 tools/generate_game_names.py <cesta>/Main/gamescripts
```

Donuty jdou dál přes `donuts.txt` (zdroj pravdy) se
synchronizací `.currency`; nastavení přesné hodnoty zapíše
i `total_awarded`, přidání zvýší obojí, odebrání sníží jen
zůstatek, `total_purchased` se nemění. Peníze a speciální
měny se mění cíleným patchem souboru města (neznámá
protobuf pole zůstanou zachovaná), před zápisem vznikne
záloha `<soubor>.bak-<čas>` a zápis je atomický s validací
jako u bezpečného ukládání města. Každá změna se zapisuje
do audit logu (aktér, hráč, měna/typ, operace, stará a nová
hodnota).

Pozor na běžící hru: když je hráč právě ve hře, herní
klient může peníze a speciální měny při dalším uložení
města přepsat svými hodnotami – editor na to upozorní,
úpravy je bezpečnější dělat mimo hru. Donuty jsou uložené
zvlášť a přepis města se jich netýká. Bez města (nebo
s poškozeným městem) jdou upravit jen donuty, peníze
a speciální měny editor odmítne s vysvětlením.
