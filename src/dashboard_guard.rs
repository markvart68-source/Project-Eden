//! Limity těžkých dashboard endpointů.
//!
//! Měření zátěže ukázalo, že běžné klikání v dashboardu hru
//! nezpomaluje, ale endpointy bez limitu (SQL konzole,
//! analyzátor města, editor měn, editor inventáře/questů, kontrola DLC, zálohy) jdou
//! volat neomezeně rychle a při umělém maximu zvednou odezvu
//! herního API. Stejně jako town viewer proto mají rate limit
//! na aktéra (session/klíč/IP) a semafor souběžnosti; při
//! překročení se vrací 429/503 + `Retry-After`, ne fronta.
//! Limity jsou konstanty vysoko nad běžným klikáním.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::rate_limit::SlidingWindowLimiter;

/// Kategorie těžké dashboard operace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeavyCategory {
    /// SQL konzole – čtení (přehled, tabulky, našeptávání).
    SqlRead,
    /// SQL konzole – dotaz/akce (může zapisovat, pre-sql záloha).
    SqlWrite,
    /// Analyzátor města.
    TownAnalysis,
    /// Editor měn admina/moderátora + hromadné akce.
    CurrencyAdmin,
    /// Editor měn hráče (navíc vlastní limit 30/10 min v handleru).
    CurrencyUser,
    /// Editor inventáře/questů/kolekcí admina/moderátora.
    TownEditorAdmin,
    /// Editor inventáře/questů/kolekcí hráče (navíc
    /// vlastní limit 30/10 min v handleru).
    TownEditorUser,
    /// Kontrola úplnosti DLC (CRC celého DLC může trvat minuty).
    DlcCheck,
    /// Záloha/obnova/smazání zálohy.
    Backup,
    /// Import/export/smazání města, reset timerů.
    TownFile,
    /// Prohlížeč herních dat.
    GameData,
    /// Náhledy spritů v prohlížeči herních dat (stránka
    /// výsledků jich líně načte desítky, proto vyšší limit
    /// než vyhledávání, ale převod z DLC je těžký).
    GameDataSprite,
    /// Kontrola/aplikace aktualizace.
    Update,
    /// Statistiky, přehledy přihlášení a logy.
    Statistics,
    /// APK patcher v admin dashboardu (nahrání + patchování).
    ApkPatcher,
}

impl HeavyCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SqlRead => "sql_read",
            Self::SqlWrite => "sql_write",
            Self::TownAnalysis => "town_analysis",
            Self::CurrencyAdmin => "currency_admin",
            Self::CurrencyUser => "currency_user",
            Self::TownEditorAdmin => "town_editor_admin",
            Self::TownEditorUser => "town_editor_user",
            Self::DlcCheck => "dlc_check",
            Self::Backup => "backup",
            Self::TownFile => "town_file",
            Self::GameData => "game_data",
            Self::GameDataSprite => "game_data_sprite",
            Self::Update => "update",
            Self::Statistics => "statistics",
            Self::ApkPatcher => "apk_patcher",
        }
    }

    /// (limit požadavků, okno, max. souběžně) na aktéra.
    /// Souběžnost je globální pro kategorii, ne na aktéra.
    fn limits(self) -> (u32, Duration, usize) {
        let minute = Duration::from_secs(60);
        match self {
            // Čtení schématu/tabulek je levné, ale ne neomezené.
            Self::SqlRead => (180, minute, 2),
            // Dotaz může zapisovat a před zápisem vzniká záloha.
            Self::SqlWrite => (60, minute, 1),
            Self::TownAnalysis => (60, minute, 2),
            Self::CurrencyAdmin => (120, minute, 2),
            // Hráč má navíc 30 úprav/10 min v handleru.
            Self::CurrencyUser => (60, minute, 2),
            Self::TownEditorAdmin => (120, minute, 2),
            // Hráč má navíc 30 úprav/10 min v handleru.
            Self::TownEditorUser => (60, minute, 2),
            // Plné DLC má desítky GB; jedna kontrola najednou.
            Self::DlcCheck => (12, minute, 1),
            Self::Backup => (12, minute, 1),
            Self::TownFile => (60, minute, 2),
            Self::GameData => (180, minute, 2),
            // 50 náhledů na stránku + detail; cache prohlížeče
            // opakované zobrazení nezatíží. Souběžnost 8, aby
            // paralelní <img> požadavky nepadaly na 503.
            Self::GameDataSprite => (1200, minute, 8),
            Self::Update => (12, minute, 1),
            Self::Statistics => (180, minute, 2),
            // Patchování APK je těžké na CPU i disk; jedno
            // najednou, náhled i patch sdílí limit.
            Self::ApkPatcher => (30, minute, 1),
        }
    }
}

/// Klasifikace požadavku podle metody a cesty. `None` =
/// běžný endpoint bez těžkého limitu (stránky, herní API,
/// town viewer má vlastní guard).
pub fn classify(method: &str, path: &str) -> Option<HeavyCategory> {
    // Dashboard API se mountuje pod /dashboard/api i
    // /userdash/api; SQL konzole jen pod /dashboard/api.
    let api = path
        .strip_prefix("/dashboard/api")
        .or_else(|| path.strip_prefix("/userdash/api"));
    if let Some(rest) = api {
        return classify_api(method, rest, path.starts_with("/dashboard/"));
    }
    if let Some(rest) = path.strip_prefix("/userdash/api") {
        return classify_api(method, rest, false);
    }
    None
}

fn classify_api(method: &str, rest: &str, admin_mount: bool) -> Option<HeavyCategory> {
    let post = method == "POST";
    match rest {
        "/database/overview" | "/database/table" | "/database/completions" if admin_mount => {
            Some(HeavyCategory::SqlRead)
        }
        "/database/query" | "/database/action" if post && admin_mount => {
            Some(HeavyCategory::SqlWrite)
        }
        "/savefiles/town-analysis" => Some(HeavyCategory::TownAnalysis),
        "/savefiles/currencies" if !post => Some(HeavyCategory::CurrencyAdmin),
        "/savefiles/currencies/update" | "/savefiles/setDonuts" if post => {
            Some(HeavyCategory::CurrencyAdmin)
        }
        "/bulk/donuts" | "/bulk/reset-timers" if post => Some(HeavyCategory::CurrencyAdmin),
        "/currencies" if !post && !admin_mount => Some(HeavyCategory::CurrencyUser),
        "/currencies/update" if post && !admin_mount => Some(HeavyCategory::CurrencyUser),
        "/savefiles/town-editor" if !post => Some(HeavyCategory::TownEditorAdmin),
        "/savefiles/town-editor/update" if post => Some(HeavyCategory::TownEditorAdmin),
        "/town-editor" if !post && !admin_mount => Some(HeavyCategory::TownEditorUser),
        "/town-editor/update" if post && !admin_mount => Some(HeavyCategory::TownEditorUser),
        "/dlc/check" => Some(HeavyCategory::DlcCheck),
        "/backups/create" | "/backups/restore" | "/backups/delete" if post => {
            Some(HeavyCategory::Backup)
        }
        "/savefiles/upload"
        | "/savefiles/export"
        | "/savefiles/delete"
        | "/savefiles/get"
        | "/savefiles/town-history"
        | "/savefiles/town-history/restore" => Some(HeavyCategory::TownFile),
        "/uploadTown" | "/exportTown" if !admin_mount => Some(HeavyCategory::TownFile),
        "/town-history" | "/town-history/restore" if !admin_mount => Some(HeavyCategory::TownFile),
        "/gamedata/search" | "/gamedata/detail" => Some(HeavyCategory::GameData),
        "/gamedata/sprite" => Some(HeavyCategory::GameDataSprite),
        "/apk-patcher/inspect" | "/apk-patcher/patch" if post && admin_mount => {
            Some(HeavyCategory::ApkPatcher)
        }
        "/update/check" | "/update/apply" if post => Some(HeavyCategory::Update),
        "/players/statistics"
        | "/general/statistics"
        | "/stats"
        | "/logins"
        | "/logs"
        | "/audit"
        | "/client-disconnects"
        | "/client-disconnects/clear" => Some(HeavyCategory::Statistics),
        _ => None,
    }
}

/// Důvod odmítnutí těžkého požadavku.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardRejection {
    /// Překročený rate limit; zkusit znovu za danou dobu.
    RateLimited(Duration),
    /// Vyčerpaná souběžnost kategorie.
    Busy,
}

impl GuardRejection {
    pub fn retry_after(self) -> Duration {
        match self {
            Self::RateLimited(retry) => retry.max(Duration::from_secs(1)),
            Self::Busy => Duration::from_secs(2),
        }
    }
}

/// Společný guard těžkých dashboard endpointů v `AppState`.
pub struct DashboardGuard {
    rate_limiter: Mutex<SlidingWindowLimiter>,
    semaphores: HashMap<HeavyCategory, Arc<Semaphore>>,
}

impl Default for DashboardGuard {
    fn default() -> Self {
        let categories = [
            HeavyCategory::SqlRead,
            HeavyCategory::SqlWrite,
            HeavyCategory::TownAnalysis,
            HeavyCategory::CurrencyAdmin,
            HeavyCategory::CurrencyUser,
            HeavyCategory::TownEditorAdmin,
            HeavyCategory::TownEditorUser,
            HeavyCategory::DlcCheck,
            HeavyCategory::Backup,
            HeavyCategory::TownFile,
            HeavyCategory::GameData,
            HeavyCategory::GameDataSprite,
            HeavyCategory::Update,
            HeavyCategory::Statistics,
            HeavyCategory::ApkPatcher,
        ];
        Self {
            rate_limiter: Mutex::new(SlidingWindowLimiter::default()),
            semaphores: categories
                .into_iter()
                .map(|category| {
                    let (_, _, concurrency) = category.limits();
                    (category, Arc::new(Semaphore::new(concurrency.max(1))))
                })
                .collect(),
        }
    }
}

impl DashboardGuard {
    /// Zkontroluje rate limit aktéra a vezme permit
    /// souběžnosti. Permit drž po dobu zpracování požadavku.
    pub fn check(
        &self,
        category: HeavyCategory,
        actor_key: &str,
    ) -> Result<OwnedSemaphorePermit, GuardRejection> {
        let (limit, window, _) = category.limits();
        let key = format!("dashboard:{}:{actor_key}", category.as_str());
        let retry = self
            .rate_limiter
            .lock()
            .expect("dashboard rate limiter mutex je otrávený")
            .check(&key, limit, window);
        if let Some(retry) = retry {
            metrics::counter!(
                "dashboard_heavy_rate_limited_total",
                "category" => category.as_str()
            )
            .increment(1);
            return Err(GuardRejection::RateLimited(retry));
        }
        let semaphore = self
            .semaphores
            .get(&category)
            .expect("semafor kategorie existuje");
        Arc::clone(semaphore).try_acquire_owned().map_err(|_| {
            metrics::counter!(
                "dashboard_heavy_busy_total",
                "category" => category.as_str()
            )
            .increment(1);
            GuardRejection::Busy
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_heavy_endpoints() {
        assert_eq!(
            classify("POST", "/dashboard/api/database/query"),
            Some(HeavyCategory::SqlWrite)
        );
        assert_eq!(
            classify("GET", "/dashboard/api/database/table"),
            Some(HeavyCategory::SqlRead)
        );
        // SQL konzole pod userdash mountem neexistuje.
        assert_eq!(classify("POST", "/userdash/api/database/query"), None);
        assert_eq!(
            classify("GET", "/dashboard/api/savefiles/town-analysis"),
            Some(HeavyCategory::TownAnalysis)
        );
        assert_eq!(
            classify("GET", "/userdash/api/savefiles/town-analysis"),
            Some(HeavyCategory::TownAnalysis)
        );
        assert_eq!(
            classify("POST", "/userdash/api/currencies/update"),
            Some(HeavyCategory::CurrencyUser)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/savefiles/currencies/update"),
            Some(HeavyCategory::CurrencyAdmin)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/savefiles/town-editor/update"),
            Some(HeavyCategory::TownEditorAdmin)
        );
        assert_eq!(
            classify("GET", "/userdash/api/town-editor"),
            Some(HeavyCategory::TownEditorUser)
        );
        assert_eq!(
            classify("POST", "/userdash/api/town-editor/update"),
            Some(HeavyCategory::TownEditorUser)
        );
        assert_eq!(
            classify("GET", "/dashboard/api/dlc/check"),
            Some(HeavyCategory::DlcCheck)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/backups/restore"),
            Some(HeavyCategory::Backup)
        );
        assert_eq!(
            classify("GET", "/dashboard/api/savefiles/town-history"),
            Some(HeavyCategory::TownFile)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/savefiles/town-history/restore"),
            Some(HeavyCategory::TownFile)
        );
        assert_eq!(
            classify("GET", "/userdash/api/town-history"),
            Some(HeavyCategory::TownFile)
        );
        assert_eq!(
            classify("POST", "/userdash/api/town-history/restore"),
            Some(HeavyCategory::TownFile)
        );
        assert_eq!(
            classify("GET", "/dashboard/api/client-disconnects"),
            Some(HeavyCategory::Statistics)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/client-disconnects/clear"),
            Some(HeavyCategory::Statistics)
        );
        assert_eq!(
            classify("GET", "/dashboard/api/gamedata/sprite"),
            Some(HeavyCategory::GameDataSprite)
        );
        assert_eq!(
            classify("GET", "/userdash/api/gamedata/sprite"),
            Some(HeavyCategory::GameDataSprite)
        );
        assert_eq!(
            classify("POST", "/dashboard/api/apk-patcher/patch"),
            Some(HeavyCategory::ApkPatcher)
        );
        // APK patcher pod userdash mountem neexistuje.
        assert_eq!(classify("POST", "/userdash/api/apk-patcher/patch"), None);
        // Běžné stránky a herní API limit nemají.
        assert_eq!(classify("GET", "/dashboard"), None);
        assert_eq!(classify("GET", "/dashboard/api/players/current"), None);
        assert_eq!(
            classify("POST", "/mh/games/bg_gameserver_plugin/protoland/1"),
            None
        );
    }

    #[test]
    fn rate_limit_and_concurrency() {
        let guard = DashboardGuard::default();
        // DLC kontrola: souběžnost 1, druhý požadavek je busy.
        let permit = guard
            .check(HeavyCategory::DlcCheck, "actor-a")
            .expect("první projde");
        assert_eq!(
            guard.check(HeavyCategory::DlcCheck, "actor-b").err(),
            Some(GuardRejection::Busy)
        );
        drop(permit);
        assert!(guard.check(HeavyCategory::DlcCheck, "actor-b").is_ok());
        // Rate limit záloh: 12/min na aktéra.
        for _ in 0..12 {
            let permit = guard
                .check(HeavyCategory::Backup, "actor-c")
                .expect("v limitu");
            drop(permit);
        }
        match guard.check(HeavyCategory::Backup, "actor-c") {
            Err(GuardRejection::RateLimited(retry)) => {
                assert!(retry >= Duration::from_secs(1));
            }
            other => panic!("čekal rate limit, dostal {other:?}"),
        }
        // Jiný aktér limit nesdílí.
        assert!(guard.check(HeavyCategory::Backup, "actor-d").is_ok());
    }
}
