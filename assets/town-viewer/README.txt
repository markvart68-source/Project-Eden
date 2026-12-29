Sem patří sprite katalog a obrázky pro town viewer v dashboardech.
Project Eden žádné herní assety neobsahuje. Pokud je máš z jiného
serveru (například složka webpanel/data), zkopíruj sem:

  sprite_catalog.json
  buildings/<sprite>/<Neutral|Snow>/<Neutral|Snow|Flipped>.webp
  lite/ (volitelně)

Cestu lze změnit volbou town_viewer_assets_dir v config.toml.
Bez katalogu a obrázků viewer funguje schematicky.
Tento soubor můžeš smazat.

--- English ---

Put the sprite catalog and images for the dashboard town viewer here.
Project Eden ships no game assets. If you have them from another
server (for example its webpanel/data folder), copy here:

  sprite_catalog.json
  buildings/<sprite>/<Neutral|Snow>/<Neutral|Snow|Flipped>.webp
  lite/ (optional)

The path can be changed with town_viewer_assets_dir in config.toml.
Without a catalog and images the viewer draws schematically.
You can delete this file.
