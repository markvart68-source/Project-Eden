//! Jedna validace MayhemId a pojmenování adresářů hráčů.
//!
//! Adresář hráče pod `data_directory` se jmenuje
//! `<email>--<mayhemId>` (e-mail očištěný pro Windows),
//! aby provozovatel poznal, čí město ve složce je.
//! Anonymní hráči bez e-mailu mají adresář jen
//! `<mayhemId>`. Staré adresáře `<mayhemId>` i adresáře
//! po změně e-mailu se dál najdou podle přípony
//! `--<mayhemId>` a při startu / změně e-mailu se
//! bezpečně přejmenují (viz [`migrate_player_folder`]).
//! Soubory uvnitř si drží jména `<mayhemId>.land` atd.
//!
//! MayhemId do cesty smí jen v bezpečném tvaru
//! (písmena/číslice/`-`/`_`, max 64 znaků) a e-mail se
//! do názvu složky dostane jen očištěný, takže vstup
//! z URL/těla požadavku nemůže uniknout z datového
//! adresáře (path traversal). Všechna místa, která
//! z MayhemId skládají cestu, mají jít přes
//! [`player_dir`] nebo [`player_file`].

use std::path::{Path, PathBuf};

/// Je MayhemId bezpečné jako jeden segment cesty?
pub fn is_valid_mayhem_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Očistí e-mail pro název složky na Windows: malá
/// písmena, povolené jen písmena/číslice a `.@-_+`,
/// vše ostatní (včetně `< > : " / \ | ? *`, mezer
/// a řídicích znaků) se nahradí `_`. Výsledek nikdy
/// nezačíná ani nekončí tečkou/mezerou a má max 96
/// znaků; prázdný/nepoužitelný e-mail vrátí `None`.
pub fn sanitize_email_for_folder(email: &str) -> Option<String> {
    let mut out: String = email
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '@' | '-' | '_' | '+') {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    while out.starts_with(['.', '_']) {
        out.remove(0);
    }
    while out.ends_with(['.', '_']) {
        out.pop();
    }
    // Musí zůstat něco rozpoznatelného (písmeno/číslice),
    // jinak složka pojmenovaná podle e-mailu nedává smysl.
    out.chars()
        .any(|c| c.is_ascii_alphanumeric())
        .then_some(out)
}

/// Název adresáře hráče: `<email>--<mayhemId>`, bez
/// použitelného e-mailu jen `<mayhemId>`.
pub fn player_folder_name(email: Option<&str>, mayhem_id: &str) -> Option<String> {
    if !is_valid_mayhem_id(mayhem_id) {
        return None;
    }
    match email.and_then(sanitize_email_for_folder) {
        Some(email) => Some(format!("{email}--{mayhem_id}")),
        None => Some(mayhem_id.to_owned()),
    }
}

/// MayhemId z názvu adresáře hráče (`<mayhemId>` i
/// `<email>--<mayhemId>`); cizí názvy vrátí `None`.
pub fn mayhem_id_from_folder_name(name: &str) -> Option<&str> {
    if is_valid_mayhem_id(name) {
        return Some(name);
    }
    let (_, id) = name.rsplit_once("--")?;
    is_valid_mayhem_id(id).then_some(id)
}

/// Existující adresáře hráče v datovém adresáři
/// (starý `<mayhemId>` i `<email>--<mayhemId>`),
/// deterministicky seřazené, e-mailové před starým.
fn existing_player_dirs(data_directory: &Path, mayhem_id: &str) -> Vec<PathBuf> {
    let suffix = format!("--{mayhem_id}");
    let mut email_dirs: Vec<PathBuf> = Vec::new();
    let mut legacy: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(data_directory) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == mayhem_id {
                legacy = Some(entry.path());
            } else if name.ends_with(&suffix) {
                email_dirs.push(entry.path());
            }
        }
    }
    email_dirs.sort();
    if let Some(legacy) = legacy {
        email_dirs.push(legacy);
    }
    email_dirs
}

/// Adresář hráče: existující `<email>--<mayhemId>`
/// (nebo starý `<mayhemId>`), jinak výchozí
/// `data_directory/<mayhemId>` pro nového hráče.
/// Jen pro platné MayhemId.
pub fn player_dir(data_directory: &Path, mayhem_id: &str) -> Option<PathBuf> {
    if !is_valid_mayhem_id(mayhem_id) {
        return None;
    }
    Some(
        existing_player_dirs(data_directory, mayhem_id)
            .into_iter()
            .next()
            .unwrap_or_else(|| data_directory.join(mayhem_id)),
    )
}

/// Cílový adresář hráče podle e-mailu (pro nové účty
/// a migraci), bez ohledu na existující složky.
pub fn player_dir_for_email(
    data_directory: &Path,
    email: Option<&str>,
    mayhem_id: &str,
) -> Option<PathBuf> {
    player_folder_name(email, mayhem_id).map(|name| data_directory.join(name))
}

/// Soubor hráče `<adresář hráče>/<mayhemId>.<ext>`,
/// jen pro platné MayhemId. `extension` je pevný
/// řetězec z kódu (`land`, `events`, …), ne vstup
/// od klienta.
pub fn player_file(data_directory: &Path, mayhem_id: &str, extension: &str) -> Option<PathBuf> {
    player_dir(data_directory, mayhem_id).map(|dir| dir.join(format!("{mayhem_id}.{extension}")))
}

/// Vyřeší cestu k souboru hráče s ohledem na uloženou
/// cestu z DB (`LandSavePath`/`CurrencySavePath`):
/// existující uložený soubor má přednost, jinak se
/// použije soubor v nalezeném adresáři hráče
/// (`<email>--<mayhemId>` i starý `<mayhemId>`), takže
/// dashboardy, town viewer i měny fungují i se
/// zastaralou cestou v DB po přejmenování složky.
pub fn resolve_player_file(
    data_directory: &Path,
    mayhem_id: &str,
    extension: &str,
    stored: Option<&str>,
) -> Option<PathBuf> {
    let candidate = player_file(data_directory, mayhem_id, extension);
    let stored = stored
        .filter(|path| !path.trim().is_empty())
        .map(PathBuf::from);
    if let Some(path) = &stored
        && path.is_file()
    {
        return stored;
    }
    if let Some(path) = &candidate
        && path.parent().is_some_and(Path::is_dir)
    {
        return candidate;
    }
    stored.or(candidate)
}

/// Výsledek migrace adresáře jednoho hráče.
#[derive(Debug, Default)]
pub struct FolderMigration {
    /// Adresář, který se má dál používat.
    pub dir: PathBuf,
    /// Starý adresář byl přejmenován na cílový.
    pub renamed: bool,
    /// Počet souborů přesunutých při slučování.
    pub merged_files: usize,
    /// Soubory, které v cíli už existovaly a zůstaly
    /// v původním adresáři (nic se nepřepsalo).
    pub conflicts: usize,
}

/// Bezpečně přejmenuje adresář hráče na
/// `<email>--<mayhemId>`: existující starý adresář se
/// přejmenuje, při existujícím cíli se soubory sloučí
/// bez přepisování (konflikty zůstanou v původním
/// adresáři). Bez e-mailu (anonymní hráč) se nic
/// nepřejmenovává. Chyba přejmenování (např. zamčený
/// adresář na Windows) nechá data na místě a vrátí
/// původní adresář, migrace se zkusí znovu při
/// dalším startu.
pub fn migrate_player_folder(
    data_directory: &Path,
    email: Option<&str>,
    mayhem_id: &str,
) -> Option<FolderMigration> {
    let target = player_dir_for_email(data_directory, email, mayhem_id)?;
    let existing = existing_player_dirs(data_directory, mayhem_id);
    if email.and_then(sanitize_email_for_folder).is_none() {
        // Anonymní hráč: složka jen s MayhemId, nic se
        // nepřejmenovává (existující e-mailová složka po
        // odebrání e-mailu se dál najde podle přípony).
        return Some(FolderMigration {
            dir: existing
                .into_iter()
                .next()
                .unwrap_or_else(|| data_directory.join(mayhem_id)),
            ..Default::default()
        });
    }
    let mut report = FolderMigration {
        dir: target.clone(),
        ..Default::default()
    };
    let sources: Vec<PathBuf> = existing.into_iter().filter(|dir| dir != &target).collect();
    if sources.is_empty() {
        return Some(report);
    }
    if !target.exists() && sources.len() == 1 {
        match std::fs::rename(&sources[0], &target) {
            Ok(()) => {
                report.renamed = true;
                return Some(report);
            }
            Err(err) => {
                tracing::warn!(
                    %err,
                    mayhem_id,
                    "přejmenování adresáře hráče na email--mayhemId selhalo, data zůstávají na místě"
                );
                report.dir = sources.into_iter().next().unwrap_or(target);
                return Some(report);
            }
        }
    }
    // Cíl už existuje (nebo je zdrojů víc): sloučit bez
    // přepisování, konflikty nechat v původním adresáři.
    if let Err(err) = std::fs::create_dir_all(&target) {
        tracing::warn!(
            %err,
            mayhem_id,
            "vytvoření cílového adresáře hráče selhalo, data zůstávají na místě"
        );
        report.dir = sources.into_iter().next().unwrap_or(target);
        return Some(report);
    }
    for source in &sources {
        merge_dir(source, &target, &mut report);
        remove_empty_dirs(source);
    }
    Some(report)
}

/// Rekurzivně přesune soubory ze `source` do `target`
/// bez přepisování existujících souborů.
fn merge_dir(source: &Path, target: &Path, report: &mut FolderMigration) {
    let Ok(entries) = std::fs::read_dir(source) else {
        return;
    };
    for entry in entries.flatten() {
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            if to.exists() && !to.is_dir() {
                report.conflicts += 1;
                continue;
            }
            if std::fs::create_dir_all(&to).is_ok() {
                merge_dir(&from, &to, report);
            } else {
                report.conflicts += 1;
            }
        } else if to.exists() {
            report.conflicts += 1;
        } else if std::fs::rename(&from, &to).is_ok() {
            report.merged_files += 1;
        } else {
            report.conflicts += 1;
        }
    }
}

/// Odstraní prázdné adresáře po sloučení (zdroj
/// s konfliktními soubory zůstává).
fn remove_empty_dirs(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                remove_empty_dirs(&entry.path());
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_data() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "project-eden-player-folder-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn valid_ids_pass_and_traversal_is_rejected() {
        for ok in ["111", "3042000000000000", "abc-DEF_123"] {
            assert!(is_valid_mayhem_id(ok), "{ok}");
        }
        for bad in [
            "",
            "..",
            "../111",
            "..\\111",
            "111/222",
            "/etc/passwd",
            "111.land",
            "a b",
            "a@b.cz",
            ".hidden",
        ] {
            assert!(!is_valid_mayhem_id(bad), "{bad}");
            assert!(player_dir(Path::new("data"), bad).is_none(), "{bad}");
            assert!(
                player_file(Path::new("data"), bad, "events").is_none(),
                "{bad}"
            );
        }
        assert!(!is_valid_mayhem_id(&"1".repeat(65)));
        assert_eq!(
            player_file(Path::new("data"), "111", "events"),
            Some(PathBuf::from("data/111/111.events"))
        );
    }

    #[test]
    fn folder_name_uses_email_and_mayhem_id() {
        assert_eq!(
            player_folder_name(Some("Markvart68@Gmail.com"), "111").as_deref(),
            Some("markvart68@gmail.com--111")
        );
        // Anonymní hráč bez e-mailu: jen MayhemId.
        assert_eq!(player_folder_name(None, "111").as_deref(), Some("111"));
        assert_eq!(player_folder_name(Some(""), "111").as_deref(), Some("111"));
        assert_eq!(
            player_folder_name(Some("   "), "111").as_deref(),
            Some("111")
        );
        // Windows neplatné znaky a traversal se očistí.
        assert_eq!(
            player_folder_name(Some("a<b>c:d\"e/f\\g|h?i*j@x.cz"), "111").as_deref(),
            Some("a_b_c_d_e_f_g_h_i_j@x.cz--111")
        );
        assert_eq!(
            player_folder_name(Some("../../etc/passwd"), "111").as_deref(),
            Some("etc_passwd--111")
        );
        assert_eq!(
            player_folder_name(Some("con@x.cz"), "111").as_deref(),
            Some("con@x.cz--111")
        );
        // Dlouhý e-mail se zkrátí, MayhemId zůstává celý.
        let long = format!("{}@example.com", "a".repeat(200));
        let name = player_folder_name(Some(&long), "111").unwrap();
        assert!(name.ends_with("--111") && name.len() <= 96 + 5, "{name}");
        assert_eq!(
            mayhem_id_from_folder_name("markvart68@gmail.com--111"),
            Some("111")
        );
        assert_eq!(mayhem_id_from_folder_name("111"), Some("111"));
        assert_eq!(mayhem_id_from_folder_name("backups"), Some("backups"));
        assert_eq!(mayhem_id_from_folder_name(".."), None);
        assert_eq!(mayhem_id_from_folder_name("a@b.cz--"), None);
    }

    #[test]
    fn migration_renames_legacy_folder_and_player_dir_finds_it() {
        let data = temp_data();
        let legacy = data.join("111");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("111.land"), b"town").unwrap();

        let report = migrate_player_folder(&data, Some("a@b.cz"), "111").unwrap();
        assert!(report.renamed);
        assert_eq!(report.dir, data.join("a@b.cz--111"));
        assert_eq!(
            std::fs::read(data.join("a@b.cz--111/111.land")).unwrap(),
            b"town"
        );
        assert!(!legacy.exists());
        assert_eq!(player_dir(&data, "111"), Some(data.join("a@b.cz--111")));
        assert_eq!(
            player_file(&data, "111", "land"),
            Some(data.join("a@b.cz--111/111.land"))
        );
        // Opakovaná migrace je no-op.
        let again = migrate_player_folder(&data, Some("a@b.cz"), "111").unwrap();
        assert!(!again.renamed && again.merged_files == 0 && again.conflicts == 0);
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn migration_after_email_change_and_anonymous_stays() {
        let data = temp_data();
        let old = data.join("old@b.cz--111");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("111.land"), b"town").unwrap();
        let report = migrate_player_folder(&data, Some("new@b.cz"), "111").unwrap();
        assert!(report.renamed);
        assert!(data.join("new@b.cz--111/111.land").is_file());
        assert!(!old.exists());

        // Anonymní hráč se nepřejmenovává.
        let anon = data.join("222");
        std::fs::create_dir_all(&anon).unwrap();
        let report = migrate_player_folder(&data, None, "222").unwrap();
        assert!(!report.renamed);
        assert_eq!(report.dir, anon);
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn resolve_player_file_survives_stale_db_path() {
        let data = temp_data();
        let dir = data.join("a@b.cz--111");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("111.land"), b"town").unwrap();
        // Zastaralá cesta v DB na starou složku.
        let stale = data.join("111/111.land");
        assert_eq!(
            resolve_player_file(&data, "111", "land", Some(&stale.to_string_lossy())),
            Some(dir.join("111.land"))
        );
        // Existující uložený soubor má přednost.
        let custom = data.join("custom.land");
        std::fs::write(&custom, b"custom").unwrap();
        assert_eq!(
            resolve_player_file(&data, "111", "land", Some(&custom.to_string_lossy())),
            Some(custom)
        );
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn migration_merges_without_overwriting() {
        let data = temp_data();
        let legacy = data.join("111");
        let target = data.join("a@b.cz--111");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(legacy.join("111.land"), b"old").unwrap();
        std::fs::write(legacy.join("donuts.txt"), b"donuts").unwrap();
        std::fs::write(target.join("111.land"), b"new").unwrap();

        let report = migrate_player_folder(&data, Some("a@b.cz"), "111").unwrap();
        assert_eq!(report.merged_files, 1);
        assert_eq!(report.conflicts, 1);
        // Cíl se nepřepsal, konflikt zůstal v původní složce.
        assert_eq!(std::fs::read(target.join("111.land")).unwrap(), b"new");
        assert_eq!(std::fs::read(target.join("donuts.txt")).unwrap(), b"donuts");
        assert_eq!(std::fs::read(legacy.join("111.land")).unwrap(), b"old");
        assert_eq!(player_dir(&data, "111"), Some(target));
        std::fs::remove_dir_all(&data).unwrap();
    }
}
