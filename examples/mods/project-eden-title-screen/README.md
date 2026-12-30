# Project Eden title screen (ukázkový mod)

Vlastní title screen s nápisem **PROJECT EDEN TSO SERVER**
(Springfield propletený zahradou Edenu, donutový strom
poznání s hadem). Zdrojový obrázek dodal provozovatel
projektu a podtitul je upravený na TSO SERVER; mod
neobsahuje žádná DLC data ani grafiku EA.

## Instalace

```sh
project-eden-server mods install-title-screen
```

Příkaz vygeneruje mod do `mods/project-eden-title-screen/`
(cestu jde změnit `--mods-dir <cesta>`, výchozí je
`mods_directory` z konfigurace):

```text
mods/project-eden-title-screen/
  mod.toml                  # enabled = false
  dlc/
    title-screen/
      titlescreen.mnt       # layout (tlačítka/jméno/level/progress dynamicky)
      titlescreen.mns       # mapování grafiky a fontů
      iphone/  ipad/  ipad3/  retina/
        BSE_EDEN_TitleBackground.rgb + .txt (rozměry)
        BSE_EDEN_TitleLogo.rgb + .txt (rozměry)
    4_62_FoodWars_K7U9NJ6IH37B/
      SystemMenus-r489034-ZQF3WHG4.zip   # override balíček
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

## Zapnutí a omezení

Mod se instaluje **vypnutý** a mody celkově jsou výchozí
vypnuté (`mods_enabled = false`). Zapnutí:

1. `mods_enabled = true` v `config.toml` (nebo dashboard).
2. V admin dashboardu v sekci **Mody** zapnout
   „Project Eden title screen“ (platí hned, bez restartu).

Omezení, kvůli kterým je mod výchozí vypnutý:

- Override balíček SystemMenus obsahuje jen title screen
  komponenty (`titlescreen.mnt/.mns`, pozadí, logo), ne
  ostatní menu z původního balíčku (login, vytvoření
  účtu). Klient může chybějící menu postrádat.
- Klient si balíčky ověřuje proti DLC indexu
  (velikost/CRC); override s jinou velikostí může
  odmítnout nebo stahovat dokola. Pak je potřeba přepsat
  i odpovídající index, viz `docs/mods.md`.
- Balíček má strukturu DLC balíčků (vnější zip, položka
  `1` = vnořený zip komponent), ale bez položky `0`
  (BGrm index). Jestli ji klient vyžaduje, ukáže až živý
  test.
- Layout v `titlescreen.mnt` je vlastní návrh podle
  formátu menu definic z gamescripts; přesné názvy
  komponent, které klient na title screenu hledá, nejsou
  ověřené. Tlačítka/jméno/level/progress proto zatím
  nemusí sedět na dynamické prvky klienta.
- Splash screen před připojením se nemění, ten je v APK
  klienta a mění ho jen APK patcher.

Před zapnutím na veřejném serveru ověř v reálném
klientovi: stažení balíčku, zobrazení pozadí a loga,
funkční login/anonymní hraní a tap to continue.

## English summary

Example mod with the Project Eden TSO Server title screen
(own artwork, no DLC/EA assets). Install with
`project-eden-server mods install-title-screen`; it
generates `mods/project-eden-title-screen/` with a
manifest (disabled by default), `.rgb` background/logo in
device variants with `.txt` dimensions, `titlescreen.mnt`
/`.mns`, and a SystemMenus override package. Buttons,
player name, level and progress are not baked into the
background; the client draws them dynamically. Enable
only after verifying in a real client: the override
package contains only title screen components, the client
verifies packages against the DLC index (size/CRC), the
BGrm index entry is not generated, and the layout
component names are not yet verified against the client.
