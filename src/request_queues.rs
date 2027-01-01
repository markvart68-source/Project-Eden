//! Doménové fronty požadavků (provozní dávka z analýzy
//! jiného serveru, vlastní implementace podle vzorů
//! `dashboard_guard`/`game_guard`).
//!
//! Herní a těžké dashboard požadavky se podle cesty řadí do
//! domén (land, friends, auth, identity, user, game, slow).
//! Každá doména má vlastní semafor souběžnosti a vlastní
//! frontu čekajících, takže zahlcení jedné domény (např.
//! ukládání měst) nevyčerpá místa ostatním (přihlášení,
//! přátelé) – globální `game_max_concurrent_requests`
//! zůstává jako pojistka nad doménami. Požadavek, který se
//! nevejde do fronty, dostane hned 503 + `Retry-After`;
//! požadavek, který ve frontě čeká déle než deadline
//! domény, dostane 503 + `Retry-After` taky (overload, ne
//! nekonečné čekání). Deadline je celkový, tedy čekání ve
//! frontě i zpracování: když zpracování deadline překročí,
//! odpověď je 504 + `Retry-After` jako u
//! `game_request_timeout_secs` a handler future se zahodí
//! (případná `spawn_blocking` práce doběhne na pozadí).
//!
//! Výchozí deadline landu je 120 s jako dosavadní
//! `game_request_timeout_secs`, takže pomalé uložení města
//! se nově neusekne dřív než dosud – jen se do deadline
//! počítá i čekání ve frontě. Kdo má pomalé ukládání
//! (velké město, pomalý disk/síť), zvýší
//! `queue_land_deadline_secs` (a případně
//! `game_request_timeout_secs`), nebo deadline vypne
//! hodnotou 0. Slow doména (těžké dashboard operace) má
//! deadline výchozí 0, protože kontrola DLC, záloha nebo
//! patchování APK legitimně trvají minuty; souběžnost
//! jednotlivých operací dál hlídá `dashboard_guard`.
//!
//! Statistiky drží jen počty a časy podle domény – žádné
//! cesty, ID, IP adresy ani tokeny. Background úlohy
//! (zálohy podle plánu, snímky historie města, indexace
//! DLC) HTTP frontou neprocházejí a doménu nemají.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::Config;

/// Doména požadavku pro frontu a statistiky.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueueDomain {
    /// Město: protoland (čtení i ukládání), WholeLandToken,
    /// extraLandUpdate, inspectLand.
    Land,
    /// Přátelé a pozvánky na všech mountech včetně
    /// friend eventů a dashboard friends API.
    Friends,
    /// Přihlášení a ověřovací kódy: connect, probe,
    /// progreg/code, login/signup/sendCode dashboardů,
    /// veřejná registrace.
    Auth,
    /// Identity proxy (personas, geo, links) mimo
    /// přátelé/pozvánky a odesílání kódů.
    Identity,
    /// Uživatelské a platformní endpointy: mh/users,
    /// userstats, director/user API, avatar, účet
    /// v userdashi.
    User,
    /// Ostatní herní API: měna, gameplay config, lobby,
    /// telemetrie, eventy, admin herního API.
    Game,
    /// Těžké dashboard operace (viz `dashboard_guard`)
    /// a upload města/avataru ve veřejném režimu.
    Slow,
}

impl QueueDomain {
    pub const ALL: [Self; 7] = [
        Self::Land,
        Self::Friends,
        Self::Auth,
        Self::Identity,
        Self::User,
        Self::Game,
        Self::Slow,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::Friends => "friends",
            Self::Auth => "auth",
            Self::Identity => "identity",
            Self::User => "user",
            Self::Game => "game",
            Self::Slow => "slow",
        }
    }

    /// (max. souběžně, deadline v sekundách) z konfigurace;
    /// 0 u souběžnosti = doména bez limitu, 0 u deadline =
    /// bez deadline.
    fn limits(self, config: &Config) -> (u32, u64) {
        match self {
            Self::Land => (
                config.queue_land_max_concurrent,
                config.queue_land_deadline_secs,
            ),
            Self::Friends => (
                config.queue_friends_max_concurrent,
                config.queue_friends_deadline_secs,
            ),
            Self::Auth => (
                config.queue_auth_max_concurrent,
                config.queue_auth_deadline_secs,
            ),
            Self::Identity => (
                config.queue_identity_max_concurrent,
                config.queue_identity_deadline_secs,
            ),
            Self::User => (
                config.queue_user_max_concurrent,
                config.queue_user_deadline_secs,
            ),
            Self::Game => (
                config.queue_game_max_concurrent,
                config.queue_game_deadline_secs,
            ),
            Self::Slow => (
                config.queue_slow_max_concurrent,
                config.queue_slow_deadline_secs,
            ),
        }
    }
}

/// Klasifikace požadavku podle metody a cesty. `None` =
/// bez doménové fronty (dashboard stránky a běžné dashboard
/// API včetně queue-stats, DLC stahování, health, metriky,
/// status, veřejné stránky) – admin se na statistiky musí
/// dostat i při přetížení a DLC stahování je dlouhé.
pub fn classify(method: &str, path: &str) -> Option<QueueDomain> {
    // Těžké dashboard operace mají vlastní guard a patří
    // do slow domény, i když jsou pod userdash mountem.
    if crate::dashboard_guard::classify(method, path).is_some()
        || path == "/public/api/town/upload"
        || path == "/userdash/api/uploadAvatar"
    {
        return Some(QueueDomain::Slow);
    }
    // Auth před identity/friends: progreg/code je pod
    // /proxy/identity, ale je to odesílání kódu.
    if path.starts_with("/connect/")
        || path == "/probe"
        || path.starts_with("/probe/")
        || path == "/proxy/identity/progreg/code"
        || path == "/proxy/identity/progreg/code/"
        || path == "/dashboard/login"
        || path == "/dashboard/login/totp"
        || matches!(
            path,
            "/userdash/api/login"
                | "/userdash/api/signup"
                | "/userdash/api/sendCode"
                | "/public/api/register"
        )
    {
        return Some(QueueDomain::Auth);
    }
    // Land před friends/game: protoland je i v cestě
    // friend eventů (.../event/{id}/protoland), ty patří
    // přátelům, proto se event kontroluje dřív.
    if path.contains("/bg_gameserver_plugin/event/") && path.contains("/protoland") {
        return Some(QueueDomain::Friends);
    }
    if path.contains("/bg_gameserver_plugin/protoland/")
        || path.contains("/bg_gameserver_plugin/protoWholeLandToken/")
        || path.contains("/bg_gameserver_plugin/checkToken/")
        || path.contains("/bg_gameserver_plugin/deleteToken/")
        || path.contains("/bg_gameserver_plugin/extraLandUpdate/")
        || path.contains("/admin/inspectLand/")
    {
        return Some(QueueDomain::Land);
    }
    if path.contains("/bg_gameserver_plugin/friendData")
        || path.starts_with("/friends/")
        || path.contains("/invitations")
        || path.contains("/friend/invite")
        || path.contains("/friend/accept")
        || path.contains("/friend/decline")
        || path.contains("/friend/remove")
        || path.starts_with("/proxy/identity/friends/")
        || path.starts_with("/dashboard/api/friends/")
        || path.starts_with("/userdash/api/friends/")
        || (path.starts_with("/2/users/") && path.contains("/friends"))
        || (path.contains("/2/users/") && path.contains("/friends"))
    {
        return Some(QueueDomain::Friends);
    }
    if path.starts_with("/proxy/identity/") || path.starts_with("/rest/agerequirements") {
        return Some(QueueDomain::Identity);
    }
    if path.starts_with("/mh/users")
        || path.starts_with("/mh/userstats")
        || path.starts_with("/2/users")
        || path.starts_with("/user/api")
        || path.starts_with("/director/api")
        || path.starts_with("/mh/link/")
        || path == "/avatar"
        || path.starts_with("/avatar/")
        || matches!(
            path,
            "/userdash/api/getAccountInfo"
                | "/userdash/api/logout"
                | "/userdash/api/rotateToken"
                | "/userdash/api/logoutAll"
                | "/userdash/api/revokeToken"
                | "/userdash/api/leaderboard"
                | "/userdash/api/changeUsername"
                | "/userdash/api/changeEmail"
                | "/userdash/api/deleteAccount"
                | "/userdash/api/deleteAvatar"
                | "/public/api/terms"
                | "/public/api/terms/accept"
        )
    {
        return Some(QueueDomain::User);
    }
    if crate::rate_limit::is_game_api_path(path)
        || path.starts_with("/mh/clienttelemetry")
        || path.starts_with("/gameplayconfig/")
        || path.starts_with("/games/bg_gameserver_plugin/")
    {
        return Some(QueueDomain::Game);
    }
    None
}

/// Důvod odmítnutí ve frontě (obojí overload 503).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueRejection {
    /// Fronta domény je plná (`queue_max_waiting`).
    Full,
    /// Čekání ve frontě překročilo deadline domény.
    Deadline,
}

impl QueueRejection {
    pub fn retry_after_secs(self) -> u64 {
        2
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Deadline => "deadline",
        }
    }
}

#[derive(Debug, Default)]
struct DomainStats {
    active: usize,
    waiting: usize,
    completed_total: u64,
    rejected_total: u64,
    timeouts_total: u64,
    wait_count: u64,
    wait_total_ms: f64,
    wait_max_ms: f64,
    duration_total_ms: f64,
    duration_max_ms: f64,
}

/// Snímek jedné domény pro queue-stats endpoint; jen
/// počty, limity a časy, žádná citlivá data.
#[derive(Debug, Clone, Serialize)]
pub struct DomainSnapshot {
    pub domain: &'static str,
    pub max_concurrent: u32,
    pub deadline_secs: u64,
    pub active: usize,
    pub waiting: usize,
    pub completed_total: u64,
    pub rejected_total: u64,
    pub timeouts_total: u64,
    pub avg_wait_ms: f64,
    pub max_wait_ms: f64,
    pub avg_duration_ms: f64,
    pub max_duration_ms: f64,
}

/// Snímek všech domén pro queue-stats endpoint.
#[derive(Debug, Clone, Serialize)]
pub struct QueueSnapshot {
    pub enabled: bool,
    pub max_waiting_per_domain: usize,
    pub domains: Vec<DomainSnapshot>,
}

struct DomainQueue {
    domain: QueueDomain,
    max_concurrent: u32,
    deadline_secs: u64,
    max_waiting: usize,
    semaphore: Option<Arc<Semaphore>>,
    stats: Mutex<DomainStats>,
}

impl DomainQueue {
    fn lock_stats(&self) -> std::sync::MutexGuard<'_, DomainStats> {
        self.stats
            .lock()
            .expect("mutex statistik fronty je otrávený")
    }

    fn publish_gauges(&self, stats: &DomainStats) {
        let labels = [("domain", self.domain.as_str().to_owned())];
        metrics::gauge!("request_queue_active", &labels).set(stats.active as f64);
        metrics::gauge!("request_queue_waiting", &labels).set(stats.waiting as f64);
    }

    fn record_wait(&self, wait: Duration) {
        let wait_ms = wait.as_secs_f64() * 1000.0;
        {
            let mut stats = self.lock_stats();
            stats.wait_count += 1;
            stats.wait_total_ms += wait_ms;
            stats.wait_max_ms = stats.wait_max_ms.max(wait_ms);
        }
        let labels = [("domain", self.domain.as_str().to_owned())];
        metrics::histogram!("request_queue_wait_ms", &labels).record(wait_ms);
    }

    fn record_rejected(&self) {
        {
            let mut stats = self.lock_stats();
            stats.rejected_total += 1;
        }
        let labels = [("domain", self.domain.as_str().to_owned())];
        metrics::counter!("request_queue_rejected_total", &labels).increment(1);
    }

    fn record_timeout(&self) {
        {
            let mut stats = self.lock_stats();
            stats.timeouts_total += 1;
        }
        let labels = [("domain", self.domain.as_str().to_owned())];
        metrics::counter!("request_queue_timeouts_total", &labels).increment(1);
    }

    fn snapshot(&self) -> DomainSnapshot {
        let stats = self.lock_stats();
        DomainSnapshot {
            domain: self.domain.as_str(),
            max_concurrent: self.max_concurrent,
            deadline_secs: self.deadline_secs,
            active: stats.active,
            waiting: stats.waiting,
            completed_total: stats.completed_total,
            rejected_total: stats.rejected_total,
            timeouts_total: stats.timeouts_total,
            avg_wait_ms: if stats.wait_count > 0 {
                stats.wait_total_ms / stats.wait_count as f64
            } else {
                0.0
            },
            max_wait_ms: stats.wait_max_ms,
            avg_duration_ms: if stats.completed_total > 0 {
                stats.duration_total_ms / stats.completed_total as f64
            } else {
                0.0
            },
            max_duration_ms: stats.duration_max_ms,
        }
    }
}

/// Čekání ve frontě: při zrušení future (odpojení klienta)
/// se počet čekajících sníží v `Drop`, aby statistiky
/// neleakovaly.
struct WaitingGuard {
    queue: Arc<DomainQueue>,
    armed: bool,
}

impl WaitingGuard {
    fn disarm(&mut self) {
        self.armed = false;
        let mut stats = self.queue.lock_stats();
        stats.waiting = stats.waiting.saturating_sub(1);
        self.queue.publish_gauges(&stats);
    }
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        if self.armed {
            self.disarm();
        }
    }
}

/// Permit zpracování; drž po dobu handleru. `finish`
/// zaznamená dobu zpracování, `Drop` bez `finish`
/// (zrušení future) ji zaznamená taky, aby aktivní počet
/// nikdy neleakoval.
pub struct QueuePermit {
    queue: Arc<DomainQueue>,
    _permit: Option<OwnedSemaphorePermit>,
    started: Instant,
    finished: bool,
}

impl QueuePermit {
    /// Ukončí zpracování a zaznamená dobu; `timed_out`
    /// navíc počítá timeout domény.
    pub fn finish(mut self, timed_out: bool) {
        self.record(timed_out);
    }

    fn record(&mut self, timed_out: bool) {
        if self.finished {
            return;
        }
        self.finished = true;
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        {
            let mut stats = self.queue.lock_stats();
            stats.active = stats.active.saturating_sub(1);
            stats.completed_total += 1;
            stats.duration_total_ms += duration_ms;
            stats.duration_max_ms = stats.duration_max_ms.max(duration_ms);
            self.queue.publish_gauges(&stats);
        }
        let labels = [("domain", self.queue.domain.as_str().to_owned())];
        metrics::histogram!("request_queue_duration_ms", &labels).record(duration_ms);
        if timed_out {
            self.queue.record_timeout();
        }
    }
}

impl Drop for QueuePermit {
    fn drop(&mut self) {
        self.record(false);
    }
}

/// Fronty všech domén v `AppState`; limity se čtou
/// z konfigurace při startu (změna platí po restartu jako
/// ostatní limity souběžnosti).
pub struct RequestQueues {
    enabled: bool,
    max_waiting: usize,
    domains: HashMap<QueueDomain, Arc<DomainQueue>>,
}

impl RequestQueues {
    pub fn from_config(config: &Config) -> Self {
        Self::with_limits(
            config.request_queues_enabled,
            config.queue_max_waiting as usize,
            &QueueDomain::ALL.map(|domain| {
                let (max_concurrent, deadline_secs) = domain.limits(config);
                (domain, max_concurrent, deadline_secs)
            }),
        )
    }

    fn with_limits(enabled: bool, max_waiting: usize, limits: &[(QueueDomain, u32, u64)]) -> Self {
        let domains = QueueDomain::ALL
            .into_iter()
            .map(|domain| {
                let (max_concurrent, deadline_secs) = limits
                    .iter()
                    .find(|(candidate, _, _)| *candidate == domain)
                    .map(|(_, concurrent, deadline)| (*concurrent, *deadline))
                    .unwrap_or((0, 0));
                let queue = Arc::new(DomainQueue {
                    domain,
                    max_concurrent,
                    deadline_secs,
                    max_waiting,
                    semaphore: (max_concurrent > 0)
                        .then(|| Arc::new(Semaphore::new(max_concurrent as usize))),
                    stats: Mutex::new(DomainStats::default()),
                });
                (domain, queue)
            })
            .collect();
        Self {
            enabled,
            max_waiting,
            domains,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Deadline domény, nebo `None` při 0 (bez deadline).
    pub fn deadline(&self, domain: QueueDomain) -> Option<Duration> {
        let queue = self.domains.get(&domain)?;
        (queue.deadline_secs > 0).then(|| Duration::from_secs(queue.deadline_secs))
    }

    /// Zařadí požadavek do fronty domény a počká na permit
    /// nejdéle do `deadline` (celkový deadline požadavku).
    /// Plná fronta i vypršení deadline při čekání jsou
    /// overload odmítnutí (503), ne chyba serveru.
    pub async fn acquire(
        &self,
        domain: QueueDomain,
        deadline: Option<Instant>,
    ) -> Result<QueuePermit, QueueRejection> {
        let queue = Arc::clone(self.domains.get(&domain).expect("fronta domény existuje"));
        let wait_started = Instant::now();
        let Some(semaphore) = &queue.semaphore else {
            // Doména bez limitu souběžnosti: jen statistiky.
            queue.record_wait(Duration::ZERO);
            {
                let mut stats = queue.lock_stats();
                stats.active += 1;
                queue.publish_gauges(&stats);
            }
            return Ok(QueuePermit {
                queue,
                _permit: None,
                started: Instant::now(),
                finished: false,
            });
        };
        let permit = match Arc::clone(semaphore).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                {
                    let mut stats = queue.lock_stats();
                    if stats.waiting >= queue.max_waiting {
                        drop(stats);
                        queue.record_rejected();
                        return Err(QueueRejection::Full);
                    }
                    stats.waiting += 1;
                    queue.publish_gauges(&stats);
                }
                let mut waiting = WaitingGuard {
                    queue: Arc::clone(&queue),
                    armed: true,
                };
                let acquire = Arc::clone(semaphore).acquire_owned();
                let acquired = match deadline {
                    Some(deadline) => {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        match tokio::time::timeout(remaining, acquire).await {
                            Ok(result) => result,
                            Err(_) => {
                                waiting.disarm();
                                queue.record_timeout();
                                return Err(QueueRejection::Deadline);
                            }
                        }
                    }
                    None => acquire.await,
                };
                waiting.disarm();
                match acquired {
                    Ok(permit) => permit,
                    // Semafor se nikdy nezavírá; kdyby ano,
                    // chovej se jako plná fronta.
                    Err(_) => {
                        queue.record_rejected();
                        return Err(QueueRejection::Full);
                    }
                }
            }
        };
        queue.record_wait(wait_started.elapsed());
        {
            let mut stats = queue.lock_stats();
            stats.active += 1;
            queue.publish_gauges(&stats);
        }
        Ok(QueuePermit {
            queue,
            _permit: Some(permit),
            started: Instant::now(),
            finished: false,
        })
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            enabled: self.enabled,
            max_waiting_per_domain: self.max_waiting,
            domains: QueueDomain::ALL
                .into_iter()
                .map(|domain| {
                    self.domains
                        .get(&domain)
                        .expect("fronta domény existuje")
                        .snapshot()
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queues(max_waiting: usize, limits: &[(QueueDomain, u32, u64)]) -> RequestQueues {
        RequestQueues::with_limits(true, max_waiting, limits)
    }

    #[test]
    fn classify_domains() {
        use QueueDomain::*;
        for (method, path, expected) in [
            (
                "POST",
                "/mh/games/bg_gameserver_plugin/protoland/123",
                Some(Land),
            ),
            (
                "GET",
                "/mh/games/bg_gameserver_plugin/protoland/123/",
                Some(Land),
            ),
            (
                "POST",
                "/mh/games/bg_gameserver_plugin/protoWholeLandToken/123",
                Some(Land),
            ),
            (
                "POST",
                "/mh/games/bg_gameserver_plugin/extraLandUpdate/123/protoland",
                Some(Land),
            ),
            (
                "GET",
                "/mh/games/bg_gameserver_plugin/friendData/origin",
                Some(Friends),
            ),
            ("GET", "/friends/123/friends", Some(Friends)),
            ("GET", "/2/users/123/invitations/inbound", Some(Friends)),
            (
                "GET",
                "/friends/2/users/123/invitations/inbound",
                Some(Friends),
            ),
            (
                "GET",
                "/mh/games/bg_gameserver_plugin/event/456/protoland/",
                Some(Friends),
            ),
            (
                "POST",
                "/proxy/identity/friends/inviteFriend",
                Some(Friends),
            ),
            ("POST", "/dashboard/api/friends/list", Some(Friends)),
            ("POST", "/connect/token", Some(Auth)),
            ("GET", "/probe", Some(Auth)),
            ("POST", "/proxy/identity/progreg/code", Some(Auth)),
            ("POST", "/userdash/api/sendCode", Some(Auth)),
            ("POST", "/dashboard/login", Some(Auth)),
            ("GET", "/proxy/identity/personas", Some(Identity)),
            ("GET", "/proxy/identity/links", Some(Identity)),
            ("PUT", "/mh/users/", Some(User)),
            ("GET", "/director/api/android/getDeviceID", Some(User)),
            ("GET", "/avatar/123", Some(User)),
            (
                "GET",
                "/mh/games/bg_gameserver_plugin/protocurrency/123",
                Some(Game),
            ),
            ("GET", "/mh/games/lobby/time", Some(Game)),
            ("POST", "/mh/clienttelemetry", Some(Game)),
            ("POST", "/pinEvents", Some(Game)),
            ("GET", "/dashboard/api/dlc/check", Some(Slow)),
            ("POST", "/dashboard/api/database/query", Some(Slow)),
            ("POST", "/userdash/api/currencies/update", Some(Slow)),
            // Bez fronty: admin statistiky, DLC, health.
            ("GET", "/dashboard/api/queue-stats", None),
            ("GET", "/dashboard", None),
            ("GET", "/dashboard/api/players/current", None),
            ("GET", "/dlc/some/file.zip", None),
            ("GET", "/health", None),
            ("GET", "/metrics", None),
        ] {
            assert_eq!(classify(method, path), expected, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn full_queue_rejects_and_domains_do_not_block_each_other() {
        // Land souběžnost 1, fronta 1; friends/auth vlastní.
        let queues = queues(
            1,
            &[
                (QueueDomain::Land, 1, 60),
                (QueueDomain::Friends, 1, 60),
                (QueueDomain::Auth, 1, 60),
            ],
        );
        let land = queues
            .acquire(QueueDomain::Land, None)
            .await
            .expect("první land projde");
        // Druhý land čeká ve frontě (neblokuje test, běží
        // na pozadí), třetí se do fronty nevejde.
        let waiting_queues = Arc::new(queues);
        let waiter = {
            let queues = Arc::clone(&waiting_queues);
            tokio::spawn(async move { queues.acquire(QueueDomain::Land, None).await })
        };
        // Počkej, až čekající skutečně stojí ve frontě.
        for _ in 0..100 {
            if waiting_queues.snapshot().domains[0].waiting == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(waiting_queues.snapshot().domains[0].waiting, 1);
        assert_eq!(
            waiting_queues.acquire(QueueDomain::Land, None).await.err(),
            Some(QueueRejection::Full)
        );
        // Plný land neblokuje friends ani auth nad jejich
        // vlastní limit.
        let friends = waiting_queues
            .acquire(QueueDomain::Friends, None)
            .await
            .expect("friends projde i při plném landu");
        let auth = waiting_queues
            .acquire(QueueDomain::Auth, None)
            .await
            .expect("auth projde i při plném landu");
        friends.finish(false);
        auth.finish(false);
        // Uvolnění landu pustí čekajícího.
        land.finish(false);
        let second = waiter
            .await
            .expect("čekající task doběhne")
            .expect("čekající dostane permit");
        second.finish(false);
        let snapshot = waiting_queues.snapshot();
        let land_stats = &snapshot.domains[0];
        assert_eq!(land_stats.domain, "land");
        assert_eq!(land_stats.active, 0);
        assert_eq!(land_stats.waiting, 0);
        assert_eq!(land_stats.completed_total, 2);
        assert_eq!(land_stats.rejected_total, 1);
        assert_eq!(land_stats.timeouts_total, 0);
        assert!(land_stats.max_wait_ms >= land_stats.avg_wait_ms);
    }

    #[tokio::test]
    async fn waiting_past_deadline_is_overload_timeout() {
        let queues = queues(4, &[(QueueDomain::Land, 1, 60)]);
        let held = queues.acquire(QueueDomain::Land, None).await.unwrap();
        let deadline = Instant::now() + Duration::from_millis(30);
        assert_eq!(
            queues
                .acquire(QueueDomain::Land, Some(deadline))
                .await
                .err(),
            Some(QueueRejection::Deadline)
        );
        let snapshot = queues.snapshot();
        assert_eq!(snapshot.domains[0].waiting, 0);
        assert_eq!(snapshot.domains[0].timeouts_total, 1);
        assert_eq!(snapshot.domains[0].rejected_total, 0);
        held.finish(false);
    }

    #[tokio::test]
    async fn zero_concurrency_is_unlimited_but_tracked() {
        let queues = queues(0, &[(QueueDomain::Game, 0, 0)]);
        let mut permits = Vec::new();
        for _ in 0..10 {
            permits.push(queues.acquire(QueueDomain::Game, None).await.unwrap());
        }
        let game = queues
            .snapshot()
            .domains
            .into_iter()
            .find(|d| d.domain == "game")
            .unwrap();
        assert_eq!(game.active, 10);
        assert_eq!(game.max_concurrent, 0);
        for permit in permits {
            permit.finish(false);
        }
        let game = queues
            .snapshot()
            .domains
            .into_iter()
            .find(|d| d.domain == "game")
            .unwrap();
        assert_eq!(game.active, 0);
        assert_eq!(game.completed_total, 10);
    }

    #[tokio::test]
    async fn cancelled_waiter_does_not_leak_waiting_count() {
        let queues = Arc::new(queues(4, &[(QueueDomain::Auth, 1, 60)]));
        let held = queues.acquire(QueueDomain::Auth, None).await.unwrap();
        let waiter = {
            let queues = Arc::clone(&queues);
            tokio::spawn(async move { queues.acquire(QueueDomain::Auth, None).await })
        };
        for _ in 0..100 {
            if queues
                .snapshot()
                .domains
                .iter()
                .find(|d| d.domain == "auth")
                .is_some_and(|d| d.waiting == 1)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        waiter.abort();
        let _ = waiter.await;
        let auth = queues
            .snapshot()
            .domains
            .into_iter()
            .find(|d| d.domain == "auth")
            .unwrap();
        assert_eq!(auth.waiting, 0);
        held.finish(false);
    }
}
