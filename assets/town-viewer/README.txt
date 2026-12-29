Sem patří sprite katalog a obrázky pro town viewer v dashboardech.
Project Eden žádné herní assety neobsahuje. Pokud je máš z jiného
serveru (například složka webpanel/data), zkopíruj sem:

  sprite_catalog.json
  buildings/<sprite>/<Neutral|Snow>/<Neutral|Snow|Flipped>.webp
  lite/ (volitelně)

Cestu lze změnit volbou town_viewer_assets_dir v config.toml.
Tato složka je volitelná: stačí mít úplné DLC ve složce dlc/
a town viewer si sprity vytáhne přímo z DLC balíčků sám.
Dodané sprity odsud mají přednost a přesnější geometrii.
Bez dodaných spritů i bez DLC viewer funguje schematicky.
Tento soubor můžeš smazat.

--- English ---

Put the sprite catalog and images for the dashboard town viewer here.
Project Eden ships no game assets. If you have them from another
server (for example its webpanel/data folder), copy here:

  sprite_catalog.json
  buildings/<sprite>/<Neutral|Snow>/<Neutral|Snow|Flipped>.webp
  lite/ (optional)

The path can be changed with town_viewer_assets_dir in config.toml.
This folder is optional: complete DLC in the dlc/ folder is
enough and the town viewer pulls sprites directly from the
DLC packages itself. Sprites supplied here win and have more
precise geometry. Without supplied sprites and without DLC
the viewer draws schematically.
You can delete this file.
