Sem patří mody: každá podsložka je jeden mod s manifestem mod.toml
(name, version, description, priority, enabled) a soubory pod dlc/,
které zrcadlí relativní cesty DLC a přepíšou je (menu/title screen
balíčky, ikony, gamescripts). Původní DLC se nemění.
Mody jsou výchozí vypnuté: zapni mods_enabled = true v config.toml
(nebo v admin dashboardu v sekci Mody). Vyšší priority vyhrává,
při shodě rozhoduje abecední pořadí složky. Mod nesmí přepsat
config, data, databázi, města, tokeny ani spustitelné soubory.
Detail: docs/mods.md. Tento soubor můžeš smazat.

--- English ---
Mods go here: each subfolder is one mod with a mod.toml manifest
(name, version, description, priority, enabled) and files under dlc/
that mirror DLC relative paths and override them (menu/title screen
packages, icons, gamescripts). The original DLC is never changed.
Mods are off by default: set mods_enabled = true in config.toml
(or use the Mods section of the admin dashboard). Higher priority
wins; ties are broken by folder name. A mod cannot override the
config, data, database, towns, tokens or executable files.
Details: docs/mods.md. You can delete this file.
