# Import z jiného serveru

Importer přenese účty, města, přátele a avatary z jiného
serveru (např. „normal“ serveru jiného projektu) do Project
Eden. Zdroj zadává admin a čte se **jen pro čtení** – složka
běžícího cizího serveru se nikdy nemění. Importuj z kopie
složky (ideálně pořízené při zastaveném zdrojovém serveru,
aby byla `users.db` konzistentní) nebo z JSON exportu.

## Zdroje

1. **Kopie složky serveru** – buď kořen serveru
   (`data/users.db` + `data/<mayhemId>/…`), nebo rovnou
   datový adresář (`users.db` + `<mayhemId>/…`). Schéma
   `users.db` Project Eden je záměrně totožné s původním
   GameServer-Reborn, takže funguje i jeho kopie. Město se
   hledá jako `<mayhemId>/<mayhemId>.land`, případně podle
   `LandSavePath`, pokud míří dovnitř zdrojové složky
   (cesty ven a symlinky ven se nečtou). Avatar jako
   `<mayhemId>/avatar.{png,jpg,jpeg,webp}`.
2. **Obecný JSON export** – soubor `*.json`, nebo
   `project-eden-export.json` / `export.json` ve složce:

   ```json
   {
     "accounts": [
       {
         "mayhem_id": "111",
         "user_id": 1001,
         "user_name": "homer",
         "user_email": "homer@example.com",
         "user_cred": 0,
         "last_played_time": 1700000000000,
         "town_base64": "<base64 LandMessage>",
         "avatar_base64": "<base64 PNG/JPEG/WebP>",
         "friends": ["222"]
       }
     ],
     "friends": [
       {"owner": "222", "friend": "111", "status": "accepted", "created_at": 0}
     ]
   }
   ```

   Přijímají se i názvy sloupců originálu (`MayhemId`,
   `UserId`, …). Limity: 100 000 účtů, 1 000 000 řádků
   přátel, export max 256 MiB, město max 10 MiB, avatar
   max 1 MiB.

## Použití

CLI (bez `--yes` jen náhled):

```text
project-eden-server import <cesta> [--yes] [--overwrite] [--json] [--config <config.toml>]
```

Admin dashboard: sekce **Zálohy** → *Import z jiného
serveru* (jen plný admin, rate limit 10 běhů / 10 minut na
aktéra), případně API `POST /dashboard/api/import` s tělem
`{"source": "<cesta>", "dryRun": true, "overwrite": false}`;
skutečný import vyžaduje `dryRun: false` a `confirm: true`.

## Pravidla

- **Náhled (dry-run)** nic nemění a vrátí report: počty
  účtů/měst/přátel/avatarů, kolik je nových, kolik
  v konfliktu s existujícími daty a kolik neplatných
  (včetně důvodů, bez e-mailů a tajemství).
- **Bez `--overwrite`** se existující účet, neprázdné město
  ani avatar nepřepíše – jen se doplní chybějící město či
  avatar. S `--overwrite` se přepíše jen účet/město/avatar
  se **stejným MayhemId**; kolize jména, e-mailu nebo UserId
  s jiným účtem se vždy přeskočí.
- Před skutečným importem se vytvoří **záloha dat**
  (`pre-import`); bez zálohy se neimportuje. Přepisované
  město se navíc kopíruje vedle sebe jako `.bak-<čas>`.
- Města se validují jako `LandMessage` a ukládají
  **atomicky** přes town_store; poškozené město se přeskočí
  a původní zůstane.
- **Tokeny, session, přístupové kódy ani hesla se nikdy
  neimportují** (ze zdrojové DB se ani nečtou) a nelogují.
  Hráči se po importu přihlásí znovu svým účtem/e-mailem.
- Přátelé se importují jen mezi účty, které po importu
  existují; status musí být `accepted` nebo `pending`.
  Existující řádek se nepřepisuje.
- Každý běh (i náhled) se zapíše do **audit logu**
  (`import_dry_run` / `import_apply`) jen s počty a názvem
  zálohy.
- Zdroj nesmí být vlastní datový adresář serveru ani
  složka, která ho obsahuje.

## Omezení

- Formát cizího („normal“) serveru není veřejně popsaný;
  importer spoléhá na shodu schématu s GameServer-Reborn.
  Pokud má cizí server jiné schéma, použij JSON export.
- Neimportují se měny ze samostatných currency souborů,
  historie návštěv/akcí přátel, odměny, bany ani admin
  účty dashboardu.
- Import za běhu serveru je možný (dashboard), ale pro
  velké přesuny je bezpečnější importovat přes CLI při
  zastaveném serveru.
