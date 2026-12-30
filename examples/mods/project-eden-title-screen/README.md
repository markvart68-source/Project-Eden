# Project Eden title screen (vestavěný mod)

Vlastní title screen s nápisem **PROJECT EDEN TSO SERVER**
(Springfield propletený zahradou Edenu, donutový strom
poznání s hadem). Zdrojový obrázek dodal provozovatel
projektu a podtitul je upravený na TSO SERVER; mod
neobsahuje žádná DLC data ani grafiku EA.

## Instalace

Stačí zapnout mods: `mods_enabled = true` v `config.toml`
(nebo v admin dashboardu v sekci **Mody**). Mod se sám
nainstaluje do `mods/project-eden-title-screen/` a zapne;
vypnutí `mods_enabled` ho zase vypne. Samostatně ho jde
vypnout v dashboardu a volba se pamatuje (opt-out marker
`.project-eden-title-screen-opt-out`), takže opětovné
zapnutí mods ho znovu nezapne.

Volitelná předinstalace příkazem:

```sh
project-eden-server mods install-title-screen
```

(cestu jde změnit `--mods-dir <cesta>`, výchozí je
`mods_directory` z konfigurace). Vygeneruje:

```text
mods/project-eden-title-screen/
  mod.toml                  # enabled = true
  dlc/
    title-screen/
      titlescreen.mnt       # layout (tlačítka/jméno/level/progress dynamicky)
      titlescreen.mns       # mapování grafiky a fontů
      iphone/  ipad/  ipad3/  retina/
        BSE_EDEN_TitleBackground.rgb + .txt (rozměry)
        BSE_EDEN_TitleLogo.rgb + .txt (rozměry)
    <složka-z-DLC-indexu>/
      SystemMenus-<revize-z-indexu>.zip  # override balíček (dynamicky z indexu)
```

Pozadí je návrh bez zapečených tlačítek, jména, levelu
a progress baru — ty vykresluje klient dynamicky podle
`titlescreen.mnt`. Logo je samostatná `.rgb` grafika.
Grafika je ve formátu DLC `.rgb` (RGBA4444) ve variantách
pro zařízení, každá s doprovodným `.txt` s rozměry
(`šířka,výška`), stejně jako menu grafiky v DLC.

Zdroj je v `source/` jako base64 PNG (`background.png.b64`
pozadí bez UI a loga, `logo.png.b64` logo s nápisem),
aby šel upravovat bez binárních souborů v repozitáři.
Celý původní návrh se do repozitáře nebalí.

## Sloučení s DLC a omezení

Cesta balíčku SystemMenus se hledá dynamicky z DLC
indexů provozovatele (složka i revize); při víc různých
SystemMenus balíčcích se mod nezapne a důvod se ohlásí
v logu i dashboardu. Override balíček se při
instalaci/obnově sloučí s původním balíčkem z DLC složky: ostatní menu
(login, vytvoření účtu) zůstanou, nahradí se jen title
screen komponenty a položka `0` (BGrm index) se
převezme. Když původní balíček v DLC chybí, použije se
fallback jen s title screen komponentami a zaloguje se
varování (login menu pak může chybět).

Zároveň se vygenerují override DLC indexů, které
balíček uvádějí, s novou velikostí a CRC32, aby klient
override přijal místo opakovaného stahování; hlavní
MasterDLCIndex se nepřepisuje. Override odpovědi mají
`Cache-Control: no-cache` (revalidace přes ETag).

Zbývající omezení k živému ověření v reálném klientovi:

- Layout v `titlescreen.mnt` je vlastní návrh podle
  formátu menu definic z gamescripts; přesné názvy
  komponent, které klient na title screenu hledá, nejsou
  ověřené. Tlačítka/jméno/level/progress proto zatím
  nemusí sedět na dynamické prvky klienta.
- Splash screen před připojením se nemění, ten je v APK
  klienta a mění ho jen APK patcher.

Ověř v klientovi: stažení balíčku, zobrazení pozadí
a loga, funkční login/anonymní hraní a tap to continue.

## English summary

Built-in mod with the Project Eden TSO Server title
screen (own artwork, no DLC/EA assets). Just enable mods
(`mods_enabled = true`): the mod installs itself into
`mods/project-eden-title-screen/` and turns on; turning
mods off stops serving it, and disabling it separately
in the dashboard is remembered (opt-out marker). The
SystemMenus override package is merged with the original
package from the DLC folder (login/account menus kept,
entry `0` preserved; title-screen-only fallback with a
warning when missing) and DLC index overrides with the
new size/CRC32 are generated. Buttons, player name,
level and progress are not baked into the background;
the client draws them dynamically. Layout component
names are not yet verified against a real client.
