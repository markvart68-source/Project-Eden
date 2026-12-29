# Jak přidat funkci

1. Najdi nejbližší existující modul v `src/` a drž se jeho vzorů pro chyby, logování, audit a testy.
2. Herní routy patří do `src/routes/`, sdílená logika do samostatného modulu v `src/`, šablony do `templates/`.
3. Změny dat města musí jít přes bezpečné ukládání (`town_store`), zálohu a audit, pokud mění hráčská data.
4. Nová konfigurace patří do `src/config.rs`, `config.example.toml` a dashboardu, pokud ji má provozovatel měnit za běhu.
5. Přidej jednotkové/integrační testy a smoke ověření. Před pushem spusť `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` a `cargo test` pro server i launcher.
6. Uživatelskou změnu popiš v README, technický detail v `docs/` a záznam přidej do `CHANGELOG.md` pod Unreleased.
7. Do snapshot pushe nepatří `.github/workflows/*` ani binární obrázky; workflow a PNG se nahrávají přes GitHub web UI.
