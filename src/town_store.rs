//! Bezpečné ukládání města (`.land` souboru).
//!
//! Herní klient i import posílají celé město jako raw protobuf
//! `LandMessage`. Dřív se tělo požadavku zapisovalo přímo přes
//! původní soubor, takže useknutý nebo poškozený upload mohl
//! zničit poslední dobré město. Teď platí:
//!
//! - neprázdné tělo musí jít dekódovat jako `LandMessage`
//!   a nesmí překročit [`MAX_TOWN_BYTES`], jinak se odmítne
//!   a původní soubor zůstane nedotčený;
//! - prázdné tělo se přijme jen tehdy, když žádné neprázdné
//!   město neexistuje (nový hráč); existující město prázdným
//!   tělem nikdy nepřepíše;
//! - zápis je atomický: unikátní dočasný soubor ve stejném
//!   adresáři, `fsync`, `rename` přes cíl a `fsync` adresáře
//!   (kde to platforma dovolí);
//! - ukládají se raw bajty beze změny, aby se neztratila
//!   neznámá pole novějšího klienta.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use prost::Message;

use crate::proto::data;

/// Největší přijímané město. Reálné velké město má stovky KB;
/// 10 MiB je velká rezerva a zároveň brání zahlcení disku
/// (dřív platil obecný 50 MiB limit protobuf těl).
pub const MAX_TOWN_BYTES: usize = 10 * 1024 * 1024;

/// Proč bylo uložení města odmítnuto / selhalo.
#[derive(Debug)]
pub enum TownSaveError {
    /// Tělo je větší než [`MAX_TOWN_BYTES`].
    TooLarge(usize),
    /// Prázdné tělo nad existujícím neprázdným městem.
    EmptyOverExisting,
    /// Neprázdné tělo nejde dekódovat jako LandMessage.
    Invalid(String),
    /// Chyba zápisu na disk.
    Io(std::io::Error),
}

impl std::fmt::Display for TownSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TownSaveError::TooLarge(size) => {
                write!(
                    f,
                    "město je příliš velké ({size} B, limit {MAX_TOWN_BYTES} B)"
                )
            }
            TownSaveError::EmptyOverExisting => {
                write!(f, "prázdné tělo nesmí přepsat existující město")
            }
            TownSaveError::Invalid(err) => write!(f, "neplatný LandMessage: {err}"),
            TownSaveError::Io(err) => write!(f, "zápis města selhal: {err}"),
        }
    }
}

impl std::error::Error for TownSaveError {}

/// Ověří neprázdné město: limit velikosti + dekódovatelnost.
/// Vrací dekódovanou zprávu (volající ji může použít, raw
/// bajty se ukládají beze změny).
pub fn validate_town(bytes: &[u8]) -> Result<data::LandMessage, TownSaveError> {
    if bytes.len() > MAX_TOWN_BYTES {
        return Err(TownSaveError::TooLarge(bytes.len()));
    }
    data::LandMessage::decode(bytes).map_err(|err| TownSaveError::Invalid(err.to_string()))
}

/// Atomický zápis bajtů do souboru: unikátní tmp ve stejném
/// adresáři + fsync + rename + fsync adresáře (best effort).
/// Při selhání tmp uklidí a cíl zůstane beze změny.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), TownSaveError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(TownSaveError::Io)?;
    }
    let tmp = unique_tmp_path(path);
    let result = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        sync_parent_dir(path);
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(TownSaveError::Io)
}

fn unique_tmp_path(path: &Path) -> PathBuf {
    // PID + náhodné UUID: dva paralelní zápisy stejného města
    // (ani dva procesy) si tmp soubor nepřepíšou.
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "town.land".to_owned());
    let tmp_name = format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

fn sync_parent_dir(path: &Path) {
    // Na Unixu fsync adresáře potvrdí rename i po výpadku
    // napájení; na Windows adresář takhle otevřít nejde,
    // tam je to best effort bez chyby.
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
            && let Ok(dir) = File::open(parent)
        {
            let _ = dir.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Bezpečně uloží město na `path` podle pravidel modulu.
/// Vrací `true`, když šlo o neprázdné platné město.
pub fn save_town(path: &Path, bytes: &[u8]) -> Result<bool, TownSaveError> {
    if bytes.is_empty() {
        let existing_nonempty = std::fs::metadata(path)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if existing_nonempty {
            return Err(TownSaveError::EmptyOverExisting);
        }
        atomic_write(path, bytes)?;
        return Ok(false);
    }
    validate_town(bytes)?;
    atomic_write(path, bytes)?;
    Ok(true)
}

/// Jako [`save_town`], ale pro neprázdné město, které
/// volající právě ověřil přes [`validate_town`] (herní
/// uložení ho dekóduje kvůli konfliktům a karanténě).
/// Dekódování celého města podruhé je zbytečná práce;
/// limit velikosti se kontroluje znovu a zápis je
/// stejný atomický jako u [`save_town`]. Prázdné tělo
/// jde stejnou cestou jako u [`save_town`].
pub fn save_town_prevalidated(path: &Path, bytes: &[u8]) -> Result<bool, TownSaveError> {
    if bytes.is_empty() {
        return save_town(path, bytes);
    }
    if bytes.len() > MAX_TOWN_BYTES {
        return Err(TownSaveError::TooLarge(bytes.len()));
    }
    atomic_write(path, bytes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("gsr-town-store-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn town_bytes(level: u32) -> Vec<u8> {
        data::LandMessage {
            id: Some("111".to_owned()),
            user_data: Some(data::land_message::UserData {
                level: Some(level),
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec()
    }

    #[test]
    fn valid_town_saved_raw_and_no_tmp_left() {
        let dir = fixture_dir();
        let path = dir.join("111.land");
        let bytes = town_bytes(7);
        assert!(save_town(&path, &bytes).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["111.land".to_owned()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_and_empty_do_not_overwrite_existing() {
        let dir = fixture_dir();
        let path = dir.join("111.land");
        let good = town_bytes(7);
        save_town(&path, &good).unwrap();

        // Useknutý protobuf (délka větší než zbytek těla).
        let truncated = [0x3a, 0xff, 0xff, 0x03, 0x01];
        assert!(matches!(
            save_town(&path, &truncated),
            Err(TownSaveError::Invalid(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), good);

        assert!(matches!(
            save_town(&path, &[]),
            Err(TownSaveError::EmptyOverExisting)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), good);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_allowed_for_new_player() {
        let dir = fixture_dir();
        let path = dir.join("sub").join("222.land");
        assert!(!save_town(&path, &[]).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), Vec::<u8>::new());
        // A platné město pak jde uložit normálně.
        assert!(save_town(&path, &town_bytes(1)).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn too_large_rejected() {
        let dir = fixture_dir();
        let path = dir.join("111.land");
        let big = vec![0u8; MAX_TOWN_BYTES + 1];
        assert!(matches!(
            save_town(&path, &big),
            Err(TownSaveError::TooLarge(_))
        ));
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn concurrent_writes_leave_valid_file() {
        let dir = fixture_dir();
        let path = dir.join("111.land");
        let mut handles = Vec::new();
        for level in 0..8u32 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                save_town(&path, &town_bytes(level)).unwrap();
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        let land = data::LandMessage::decode(bytes.as_slice()).unwrap();
        assert!(land.user_data.unwrap().level.unwrap() < 8);
        // Žádné tmp soubory nezůstaly.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
    #[test]
    fn prevalidated_save_matches_save_town_rules() {
        let dir = fixture_dir();
        let path = dir.join("111.land");
        let bytes = town_bytes(7);
        validate_town(&bytes).unwrap();
        assert!(save_town_prevalidated(&path, &bytes).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        // Prázdné tělo nad existujícím městem odmítne
        // stejně jako save_town a limit velikosti platí.
        assert!(matches!(
            save_town_prevalidated(&path, &[]),
            Err(TownSaveError::EmptyOverExisting)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let big = vec![0u8; MAX_TOWN_BYTES + 1];
        assert!(matches!(
            save_town_prevalidated(&path, &big),
            Err(TownSaveError::TooLarge(_))
        ));
        std::fs::remove_dir_all(dir).ok();
    }
}
