# Dokumentace Project Eden

Technická a vývojová dokumentace je v této složce a verzuje se spolu s kódem. Návod pro provozovatele a hráče je v [README](../README.md) a [README.en.md](../README.en.md). GitHub Wiki je vstupní rozcestník a odkazuje sem; zdroj pravdy je `docs/`.

## Provoz a dashboardy

- [Průvodce dashboardy](dashboard-guide.md) — aktuální obrázky a orientace v admin i user dashboardu.
- [Příkazy](commands.md) — CLI nápověda, autocomplete, SQL konzole a nové příkazy.
- [Provoz a odolnost](operations.md) — autorestart, crash logy a diagnostický memory dump.
- [APK patcher](apk-patcher.md) — vlastní Rust patcher klienta, podpis a omezení.
- [Import z jiného serveru](import.md) — náhled, konflikty, záloha a pravidla importu účtů/měst/přátel/avatarů.
- [Právní šablony EU](legal/README.md) — Terms of Use, Privacy Policy, checklist provozovatele a právní rámec.
- [Veřejný režim](public-mode.md) — veřejný dashboard, registrace, town uploader, TOS, moderace avatarů a účtů, role Town Operator a oprava účtů.
- [Obnovený event](event-restore.md) — descriptor-driven restore historického eventu, časový model, gameplay položky a title screen politika.
- [Mody](mods.md) — přepsání vybraných DLC komponent z mods/ složky, priorita, konflikty a bezpečnostní pravidla.

## Technická dokumentace

- [Architektura](architecture.md)
- [Herní protokol a kompatibilita](protocol-compatibility.md)
- [Databáze a formáty dat](data-formats.md)
- [DLC data a generátory slovníků](dlc-data.md)
- [Town viewer interně](town-viewer.md)
- [Bezpečnostní model](security.md)
- [Vývoj a testování](development.md)
- [CI a vydávání releasů](release-process.md)
- [Jak přidat funkci](adding-features.md)

## English summary

`docs/` is the versioned technical documentation for Project Eden: architecture, protocol compatibility, database and town data formats, DLC dictionaries, town viewer internals, security, development, CI/releases and contribution notes. Operator and player instructions stay in the root README files. The GitHub Wiki is a landing page that links here.
