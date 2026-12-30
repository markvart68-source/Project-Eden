//! Jedna validace MayhemId pro vstupy do cest k souborům.
//!
//! MayhemId se používá jako název adresáře hráče pod
//! `data_directory`. Do cesty smí jen bezpečný tvar
//! (písmena/číslice/`-`/`_`, max 64 znaků): žádné `..`,
//! lomítka, absolutní cesty ani prázdná hodnota, takže
//! vstup z URL/těla požadavku nemůže uniknout z datového
//! adresáře (path traversal). Všechna místa, která z
//! MayhemId skládají cestu, mají jít přes [`player_dir`]
//! nebo [`player_file`], ne přes vlastní kontrolu.

use std::path::{Path, PathBuf};

/// Je MayhemId bezpečné jako jeden segment cesty?
pub fn is_valid_mayhem_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Adresář hráče `data_directory/<mayhemId>`, jen pro
/// platné MayhemId.
pub fn player_dir(data_directory: &Path, mayhem_id: &str) -> Option<PathBuf> {
    is_valid_mayhem_id(mayhem_id).then(|| data_directory.join(mayhem_id))
}

/// Soubor hráče `data_directory/<mayhemId>/<mayhemId>.<ext>`,
/// jen pro platné MayhemId. `extension` je pevný řetězec
/// z kódu (`land`, `events`, …), ne vstup od klienta.
pub fn player_file(data_directory: &Path, mayhem_id: &str, extension: &str) -> Option<PathBuf> {
    player_dir(data_directory, mayhem_id).map(|dir| dir.join(format!("{mayhem_id}.{extension}")))
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
