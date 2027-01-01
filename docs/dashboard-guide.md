# Průvodce dashboardy

Obrázky jsou pořízené na lokálním testovacím serveru se syntetickými hráči Homer, Marge, Bart a Lisa. Neobsahují reálné účty ani města. Po nahrání obrázků do repozitáře jsou cesty `docs/images/*.png`.

## Admin dashboard

![Admin dashboard a menu](images/admin-dashboard.png)

Vlevo je hlavní menu. **Přehled** ukazuje stav serveru, průvodce prvním spuštěním, verzi a aktualizace. Pod nimi jsou neznámé cesty, telemetrie, stahování DLC a **fronty požadavků podle domén** (land/friends/auth/identity/user/game/slow: aktivní, čekající, odmítnuté, timeouty a průměr/max čekání a zpracování; jen počty a časy, detail v [operations.md](operations.md), strojově `GET /dashboard/api/queue-stats`).

![Uložená města](images/admin-savefiles.png)

**Uložená města** slouží k vyhledání hráče a otevření analyzátoru, editoru měn, editoru inventáře a questů, historie verzí města, resetu timerů nebo smazání města.

![Analyzátor města](images/admin-town-analyzer.png)

**Analyzátor města** ukazuje úroveň, peníze, budovy, postavy, joby, questy, měny, velikost částí a zdravotní kontroly. Nic nemaže ani neopravuje automaticky.

![Editor měn v admin dashboardu](images/admin-currency-editor.png)

**Editor měn** nastavuje, přidává a odebírá donuty, peníze a speciální měny. Před úpravou peněz a speciálních měn vzniká záloha města.

**Editor inventáře a questů** (tlačítko u hráče v Uložených městech) přidává a odebírá budovy a postavy v inventáři, upravuje questy (stav, scriptState, počet dokončení) a kolekce. Názvy pocházejí z DLC slovníků, neznámé ID vyžaduje potvrzení navíc a deprecated ID je označené. Před každou úpravou vzniká záloha města, zápis je atomický a změna jde do audit logu. Když je hráč online, editor varuje, že klient může úpravu při dalším uložení města přepsat. Moderátor má stejná práva jako u editoru měn.

**Historie verzí města** (tlačítko u hráče v Uložených městech) ukazuje dřívější verze města s časem, velikostí a zdrojem uložení (herní uložení, import, editor měn, editor inventáře a questů, obnova, záloha `.bak`). Snímky vznikají po uložení města; herní uložení se snímkuje nejvýš jednou za `town_history_min_interval_secs` (výchozích 600 s), drží se `town_history_keep` verzí (výchozích 20) a nejvýš `town_history_max_age_days` dní (výchozích 30), nejnovější verze ani současné město se nemaže. Obnova přepíše celé město jako import, proto ji smí jen plný admin a town operator (moderátor přehled jen čte); současné město se před obnovou zálohuje jako `.bak` i jako verze „před obnovou“, takže obnovu jde vrátit zpět, a akce jde do audit logu. Když je hráč online, dashboard varuje a obnova vyžaduje potvrzení navíc, protože klient může obnovené město při dalším uložení přepsat.

**Karanténa a pending fronta měst** (sekce nahoře v Uložených městech) ukazuje poškozená/konfliktní města v karanténě (`<město>.quarantine/`, důvod `unparseable`/`conflict`, čas, velikost, SHA-256) a města čekající na schválení v pending frontě (`data/.pending-towns/`). Poškozené současné město se před přepsáním platným městem (hra, import, editory, obnova) vždy zkopíruje do karantény, pokud je `town_quarantine_enabled` zapnuté (výchozí); konfliktní herní uložení při zapnutém `town_pending_game_conflict_enabled` současné město nepřepíše, ale zařadí se do pending fronty a kopie jde i do karantény. Veřejný upload při `public_town_upload_require_approval = true` čeká ve frontě stejně. Přehled smí staff i town operator; obnovení/smazání karantény a schválení/zamítnutí pending položky smí jen plný admin a zapisuje se do audit logu. Obnovit/schválit jde jen platné město (validace přes town_store), současné město se před zápisem zálohuje a při online hráči je potřeba potvrzení navíc. Fronta má stropy `town_pending_max_per_player`/`town_pending_max_total`/`town_pending_max_total_mb` a expiraci `town_pending_ttl_days`; přehled označuje, když se současné město od zařazení změnilo. Smazání města se odmítne, dokud má hráč karanténní/pending položky nebo chráněné verze. Přehled z terminálu: `town safety`.

**Chráněné zálohy a verze** – celou zálohu jde v sekci Zálohy označit jako chráněnou (staff), verzi města (historie i `.bak`) v historii verzí (admin/town operator). Chráněnou zálohu/verzi rotace ani úklid nikdy nesmaže a nepočítá se do stropů; chráněnou zálohu nesmaže ani ruční smazání. Zrušit ochranu smí jen plný admin, obojí s auditem. Z terminálu: `backup list` (ukazuje ochranu), `backup protect <název>`, `backup unprotect <název>`.

![SQL konzole](images/admin-sql-console.png)

**Databáze / SQL konzole** je jen pro admina. Před zápisem se vytvoří záloha a destruktivní příkazy vyžadují potvrzení.

![Prohlížeč herních dat](images/admin-gamedata-search.png)

**Herní data** vyhledávají budovy, postavy, joby, questy a měny podle ID i názvu. Budovy, dekorace a postavy mají v obou dashboardech náhled sprite (líně načítaný, s cache prohlížeče) z dodaných spritů, jinak přímo z DLC přes town viewer pipeline; detail ukazuje větší náhled. Když DLC nebo sprite chybí, místo obrázku je zástupný text a stránka funguje dál. Náhled smí jen přihlášený admin/moderátor nebo hráč a endpoint má rate limit. Sprity ze zapnutých modů mají přednost před DLC a zdroj se ukazuje jako „sprite z modu“. Stránka má navíc **Sprite katalog** (budovy, dekorace, postavy, skiny a další sprity z modů) s přehledem zdrojů a tlačítkem atlasu aktuální stránky.

![Kontrola DLC](images/admin-dlc-check.png)

**DLC** porovná složku DLC s manifestem a hlásí chybějící soubory, velikosti a CRC.

**Mody** (jen plný admin) ukazují mody z `mods/` složky, jejich prioritu, konflikty a co přepisují; jednotlivé mody i celé zapnutí (`mods_enabled`) jdou přepnout hned bez restartu a index obnovit. Detail: [mods.md](mods.md).

![Town viewer v admin dashboardu](images/admin-town-viewer.png)

**Town viewer** je samostatná podstránka z menu (`/dashboard/townviewer`): nejdřív vyhledá hráče, pak tlačítkem **Zobrazit** otevře město. Uvnitř jde hledat budovu, zoomovat, přepínat popisky, silnice, dekorace a sníh a obnovit snímek.

![Plánování eventů](images/admin-events.png)

**Event** nastavuje herní čas, historické předvolby a plánované eventy a ukazuje přehled obnoveného eventu z `[event_restore]` (stav, okno, herní čas, akty, prize track, očekávaný title screen; viz [event-restore.md](event-restore.md)).

![Konfigurace](images/admin-config.png)

**Konfigurace** upravuje nastavení serveru. Některé změny platí až po restartu; stránka to u polí uvádí.

![Živá konzole](images/admin-console.png)

**Konzole** ukazuje logy v reálném čase s filtry podle úrovně a hledáním.

![APK patcher](images/admin-apk-patcher.png)

**APK patcher** (jen plný admin) přesměruje nahrané Tapped Out APK na tento server a DLC: nahraješ APK, zkontroluješ náhled změn, potvrdíš patch a stáhneš výsledek. Výsledek je nepodepsaný, pokud nezapneš podpis apksignerem; podrobnosti v [apk-patcher.md](apk-patcher.md).

## User dashboard

![User dashboard](images/user-dashboard.png)

Hráč vidí účet, avatar, město, historii verzí města, žebříček, přátele, měny, inventář a questy a herní data. Prohlížeč měst je pod tlačítkem **Otevřít prohlížeč měst** jako samostatná podstránka (`/userdash/townviewer`) se zpětným tlačítkem a přepínačem režimu; hlavní stránka tak nenačítá rozložení města ani sprity.

**Zjednodušený a plný režim:** v horní liště si hráč přepíná režim dashboardu. Zjednodušený režim (výchozí pro nové hráče, provozovatel ho může změnit konfigurací `userdash_default_mode = "simple"|"full"`) nechá účet, město, avatar, přátele, základní prohlížeč měst, žebříček a odkazy na podmínky používání a zásady soukromí. Editor měn, editor města (inventář a questy), historie verzí města, herní data a pokročilé ovládání prohlížeče měst (hledání, vrstvy) jsou jen v plném režimu a ve zjednodušeném se ani nenačítají přes API. Volba se ukládá do účtu hráče i do cookie `dash_ud_mode`, takže se přenese mezi telefonem a počítačem; volba v účtu má přednost před cookie a obě před výchozí hodnotou z konfigurace. Skrytí je jen vizuální – API oprávnění, rate limity, audit, zálohy města a moderace se nemění a právní a bezpečnostní akce (přijetí podmínek, stav moderace avataru, import města, odhlášení, smazání účtu) jsou vidět v obou režimech. Na telefonu je přepínač ve sticky horní liště s dotykovým cílem aspoň 48 px a stránka vodorovně nepřetéká ani na šířkách 390 a 320 px.

![Editor měn hráče](images/user-currency-editor.png)

Hráč upravuje jen vlastní donuty, peníze a speciální měny.

**Inventář a questy** hráče: stejný editor jako v admin dashboardu, ale vždy jen pro vlastní město přihlášeného hráče (cizí MayhemId v požadavku se ignoruje). Před každou úpravou vzniká záloha města a změna jde do audit logu.

**Historie verzí města** hráče: dřívější verze vlastního města se stejnými údaji jako v admin dashboardu. Hráč obnovuje vždy jen vlastní město (cizí MayhemId v požadavku se ignoruje a cizí ID verze neprojde), současné město se před obnovou zálohuje, obnova má rate limit a jde do audit logu. Když je hráč právě ve hře, dashboard varuje a vyžaduje potvrzení navíc.

![Prohlížeč měst hráče](images/user-town-viewer.png)

Hráč prohlíží vlastní město a města přijatých přátel. Prohlížení je jen čtení a nezapisuje herní návštěvu.

## English captions

- `admin-dashboard.png` — admin overview, first-run guide, version and updates.
- `admin-savefiles.png` — saved towns and per-player actions.
- `admin-town-analyzer.png` — town analysis and health checks.
- `admin-currency-editor.png` — admin currency editor.
- `admin-sql-console.png` — database overview and SQL console.
- `admin-gamedata-search.png` — game-data browser search.
- `admin-dlc-check.png` — DLC completeness check.
- `admin-town-viewer.png` — admin town viewer.
- `admin-events.png` — event time, presets and schedules.
- `admin-config.png` — server configuration.
- `admin-console.png` — live server console.
- `admin-apk-patcher.png` — APK patcher (full admin only).
- `user-dashboard.png` — player dashboard.
- `user-currency-editor.png` — player currency editor.
- `user-town-viewer.png` — player town viewer for own and accepted friends' towns.


## Jazyk a vzhled

Admin i user dashboard mají češtinu a angličtinu a světlý, tmavý
a automatický režim podle systému. Volby se ukládají do cookies
`dash_lang` a `dash_theme`; automatický režim respektuje
`prefers-color-scheme`. Překlady UI jsou ve společném slovníku
`src/routes/dashboard_ui.rs` a testy hlídají stejné neprázdné
klíče pro češtinu i angličtinu a platné odkazy ze šablon.
Obsah logů, audit logu a některé chybové odpovědi API zůstávají
v původním jazyce serveru.


## Mobilní použití

Admin i user dashboard jsou responzivní bez externích CDN.
Na úzkém displeji se admin menu otevírá tlačítkem **Menu**
jako spodní panel s popisky, přepínači jazyka/vzhledu a
odhlášením; zavře se výběrem položky, klepnutím mimo nebo
klávesou Escape. Tabulky se posouvají uvnitř karty, formuláře
a akce se skládají pod sebe a tlačítka, odkazy menu a vstupy
mají nejméně 48 px dotykovou výšku. Rozložení používá
container queries podle šířky obsahu, fluidní velikosti přes
`clamp()`, dynamické jednotky viewportu a safe-area okraje
telefonů s výřezem. Animace respektují
`prefers-reduced-motion`; světlý, tmavý i automatický režim
a čeština/angličtina zůstávají beze změny. V user dashboardu
mají vstupy pro uživatelské jméno, e-mail, hledání a měny
odpovídající mobilní klávesnice a autocomplete.
Všechny stránky obou dashboardů byly zkontrolované na
šířkách 390 a 320 px v češtině i angličtině a ve světlém
i tmavém režimu. Formulářová pole v popiscích (včetně APK
patcheru a konfigurace) se vejdou do karty, checkboxy mají
48px řádek, příkazy se na mobilu skládají do bloků, SQL
našeptávání má 48px položky, editor měn drží akce viditelné
bez drcení textu a ovládání town vieweru má 48px tlačítka
i v user dashboardu. Široké datové tabulky se dál posouvají
uvnitř své karty, stránka samotná vodorovně nepřetéká.
