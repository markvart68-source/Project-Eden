# CI a vydávání releasů

Automatické kontroly, balíčky, SBOM, atestace a postup vydání.

## CI a vydávání

- **CI** (`.github/workflows/ci.yml`): při každém pushi na `main`
  a v pull requestech GitHub Actions spustí `cargo fmt --check`,
  `cargo clippy --all-targets -- -D warnings` a `cargo test`,
  self-test ověření balíčků a sestaví + ověří Ubuntu balíček
  (obsah archivu a smoke test rozbaleného serveru) a bezpečnostní
  kontroly závislostí (`cargo audit`, `cargo deny` dle `deny.toml`,
  `cargo machete`). Závislosti týdně aktualizuje Dependabot,
  GitHub Actions jsou pinované na plné SHA a verze Rustu je
  pinovaná v `rust-toolchain.toml` (CI ji respektuje; Docker
  image používá Rust z `rust:1-slim-trixie`). Clippy
  `pedantic` + `nursery` běží v CI jen jako warn.
- **Release** (`.github/workflows/release.yml`): stačí vytvořit
  a pushnout tag verze, např. `v0.1.0-alpha.26` (nebo tag vytvořit
  v GitHub UI v sekci Releases → Draft a new release), a Actions
  sám zkompiluje Windows i Ubuntu balíčky, oba ověří skriptem
  `.github/scripts/verify_package.py` (očekávané soubory vč.
  launcheru, žádné položky lišící se jen velikostí písmen, žádné
  zakázané soubory jako `config.toml`/`data/users.db`, plus smoke
  test rozbaleného balíčku přes `GET /health`), spočítá `SHA256SUMS.txt`
  a publikuje GitHub Release (tagy s `alpha`/`beta`/`rc` jako
  pre-release, poznámky vezme ze sekce dané verze v `CHANGELOG.md`).
  Před vydáním nezapomeň zvýšit verzi v `Cargo.toml`
  a `launcher/Cargo.toml` a doplnit sekci do `CHANGELOG.md`.
- **Ověření původu balíčků**: ke každému release jsou přiložené
  SBOM soubory `sbom-server.cdx.json` a `sbom-launcher.cdx.json`
  (CycloneDX seznam závislostí) a balíčky i SBOM mají GitHub
  atestaci původu. Stažený balíček ověříš příkazem
  `gh attestation verify <soubor> -R markvart68-source/Project-Eden`
  (vyžaduje [GitHub CLI](https://cli.github.com/)); kontrolní
  součty jsou navíc v `SHA256SUMS.txt`.
