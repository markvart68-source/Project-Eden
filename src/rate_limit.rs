//! Rate limiting herního API a odesílání ověřovacích kódů.
//!
//! Jednoduché klouzavé okno v paměti (jeden proces = jeden
//! server, stejně jako sessions a login rate limiter v
//! [`crate::admin_auth`]). Limity jsou záměrně vysoko nad běžným
//! hraním – herní klient dělá hodně requestů a cílem je jen
//! zastavit zneužití (spam kódů, záplava requestů), ne omezovat
//! hráče. Hodnota 0 limit vypne. Nastavuje se v `config.toml`
//! (`rate_limit_*`), viz `config.example.toml` a README.
//!
//! Neomezuje se dashboard (včetně statiky), DLC stahování ani
//! health/metrics – jen herní API a odesílání ověřovacích kódů
//! (`progreg/code` a userdash `sendCode`).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::extract::ConnectInfo;
use axum::http::HeaderMap;

/// Okno limitu herního API.
pub const GAME_WINDOW: Duration = Duration::from_secs(60);
/// Okno limitu odesílání ověřovacích kódů.
pub const CODE_WINDOW: Duration = Duration::from_secs(10 * 60);

/// Klouzavé okno: pro každý klíč (IP / e-mail) časové značky
/// posledních requestů. Staré záznamy se průběžně mažou, takže
/// paměť roste jen s počtem aktivních klíčů v okně.
#[derive(Debug, Default)]
pub struct SlidingWindowLimiter {
    entries: HashMap<String, VecDeque<Instant>>,
}

impl SlidingWindowLimiter {
    /// Zaznamená request pro klíč. Vrací `None`, pokud je v
    /// limitu, jinak dobu, za kterou se okno uvolní (pro
    /// hlavičku `Retry-After`). `limit == 0` znamená vypnuto
    /// a nic se nezaznamenává.
    pub fn check(&mut self, key: &str, limit: u32, window: Duration) -> Option<Duration> {
        self.check_at(key, limit, window, Instant::now())
    }

    fn check_at(
        &mut self,
        key: &str,
        limit: u32,
        window: Duration,
        now: Instant,
    ) -> Option<Duration> {
        if limit == 0 {
            return None;
        }
        // Úklid klíčů, kterým celé okno vypršelo (jinak by mapa
        // rostla s každou IP/e-mailem navždy). Běží jen občas,
        // aby se při každém requestu neprocházela celá mapa.
        if self.entries.len() > 1024 {
            self.entries.retain(|_, stamps| {
                stamps
                    .back()
                    .is_some_and(|last| now.duration_since(*last) < window)
            });
        }
        let stamps = self.entries.entry(key.to_owned()).or_default();
        while let Some(oldest) = stamps.front() {
            if now.duration_since(*oldest) >= window {
                stamps.pop_front();
            } else {
                break;
            }
        }
        if stamps.len() >= limit as usize {
            // Request nad limit se nezaznamenává, aby se okno
            // uvolnilo podle nejstaršího povoleného requestu.
            let oldest = stamps.front().copied().unwrap_or(now);
            let retry_after = window
                .checked_sub(now.duration_since(oldest))
                .unwrap_or(Duration::from_secs(1));
            return Some(retry_after.max(Duration::from_secs(1)));
        }
        stamps.push_back(now);
        None
    }
}

/// Je záznam `trusted_proxies` platný: IP adresa, nebo CIDR
/// rozsah `adresa/prefix` (IPv4 i IPv6).
pub fn is_valid_trusted_proxy(entry: &str) -> bool {
    parse_trusted_proxy(entry).is_some()
}

fn parse_trusted_proxy(entry: &str) -> Option<(std::net::IpAddr, u32)> {
    let entry = entry.trim();
    if let Ok(ip) = entry.parse::<std::net::IpAddr>() {
        let bits = if ip.is_ipv4() { 32 } else { 128 };
        return Some((ip, bits));
    }
    let (ip, prefix) = entry.split_once('/')?;
    let ip = ip.trim().parse::<std::net::IpAddr>().ok()?;
    let prefix: u32 = prefix.trim().parse().ok()?;
    let bits = if ip.is_ipv4() { 32 } else { 128 };
    (prefix <= bits).then_some((ip, prefix))
}

fn ip_in_trusted(peer: std::net::IpAddr, trusted_proxies: &str) -> bool {
    trusted_proxies
        .split(',')
        .filter_map(parse_trusted_proxy)
        .any(|(network, prefix)| {
            let (peer_bits, network_bits, total) = match (peer, network) {
                (std::net::IpAddr::V4(p), std::net::IpAddr::V4(n)) => {
                    (u128::from(u32::from(p)), u128::from(u32::from(n)), 32)
                }
                (std::net::IpAddr::V6(p), std::net::IpAddr::V6(n)) => {
                    (u128::from(p), u128::from(n), 128)
                }
                _ => return false,
            };
            if prefix == 0 {
                return true;
            }
            let shift = total - prefix;
            (peer_bits >> shift) == (network_bits >> shift)
        })
}

/// Smí se od adresy spojení věřit `x-forwarded-for`?
/// Důvěryhodná je proxy uvedená v `trusted_proxies`
/// (IP/CIDR) a – pro typickou lokální proxy bez dalšího
/// nastavování – loopback, privátní a link-local adresa.
/// Veřejná adresa přímého klienta důvěryhodná není, takže
/// si hlavičkou IP pro rate limity podvrhnout nemůže;
/// proxy s veřejnou adresou patří do `trusted_proxies`.
pub fn is_trusted_proxy(peer: std::net::IpAddr, trusted_proxies: &str) -> bool {
    let local = match peer {
        std::net::IpAddr::V4(ip) => {
            ip.is_loopback() || ip.is_private() || ip.is_link_local() || ip.is_unspecified()
        }
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                // Unique-local fc00::/7 a link-local fe80::/10
                // (is_unique_local/is_unicast_link_local nejsou
                // na všech podporovaných verzích stabilní).
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    };
    local || ip_in_trusted(peer, trusted_proxies)
}

/// IP klienta pro rate limiting a přehled přihlášení:
/// první adresa z `x-forwarded-for`, ale jen když spojení
/// přichází z důvěryhodné proxy (viz [`is_trusted_proxy`]
/// a config `trusted_proxies`); jinak skutečná adresa
/// spojení, jinak `"direct"` (testy bez spojení – produkční
/// server ConnectInfo vždy nastavuje). Za proxy by bez
/// `x-forwarded-for` všichni hráči sdíleli IP proxy a limit
/// by je omezoval společně.
pub fn client_ip(
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
    trusted_proxies: &str,
) -> String {
    let peer = connect_info.map(|info| info.0.ip());
    // Bez adresy spojení (jen testy) se hlavička bere jako
    // dosud; v produkci peer vždy existuje a rozhoduje
    // důvěryhodnost proxy.
    let trust_forwarded = peer.is_none_or(|ip| is_trusted_proxy(ip, trusted_proxies));
    if trust_forwarded
        && let Some(forwarded) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    {
        return forwarded.to_owned();
    }
    match peer {
        Some(ip) => ip.to_string(),
        None => "direct".to_owned(),
    }
}

/// Cesty herního API, na které platí limit herního API.
/// Dashboard, userdash, DLC, health ani metriky sem nepatří.
/// Odesílání ověřovacích kódů má vlastní přísnější limit.
pub fn is_game_api_path(path: &str) -> bool {
    if path == "/proxy/identity/progreg/code" || path == "/proxy/identity/progreg/code/" {
        return false;
    }
    // Telemetrie klienta mimo /mh: pinEvents a registrace
    // zařízení mají stejný limit jako herní API.
    if path == "/pinEvents"
        || path.starts_with("/pinEvents/")
        || (path.starts_with("/games/") && path.contains("/devices"))
    {
        return true;
    }
    const PREFIXES: [&str; 10] = [
        "/mh/",
        "/friends/",
        "/2/users",
        "/director/",
        "/user/api",
        "/tracking/",
        "/connect/",
        "/proxy/identity/",
        "/probe",
        "/probe/",
    ];
    PREFIXES.iter().any(|prefix| path.starts_with(prefix))
}

/// Cesty odesílání ověřovacího kódu e-mailem (přísný limit).
pub fn is_code_send_path(path: &str) -> bool {
    matches!(
        path,
        "/proxy/identity/progreg/code"
            | "/proxy/identity/progreg/code/"
            | "/userdash/api/sendCode"
            | "/userdash/api/signup"
    )
}

/// Kontrola limitu odeslání kódu na e-mail (volají handlery
/// `progreg/code` a userdash `sendCode` až po validaci, aby
/// neplatné requesty neubíraly kvótu). Vrací dobu do uvolnění
/// okna, pokud je limit překročený.
pub fn check_code_email_limit(state: &crate::app::AppState, email: &str) -> Option<Duration> {
    let limit = state.config.rate_limit_code_email_per_10_minutes;
    let key = format!("code-email:{}", email.trim().to_lowercase());
    state
        .code_rate_limiter
        .lock()
        .expect("code rate limiter mutex je otrávený")
        .check(&key, limit, CODE_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_window_allows_up_to_limit_then_blocks() {
        let mut limiter = SlidingWindowLimiter::default();
        let now = Instant::now();
        let window = Duration::from_secs(60);
        for _ in 0..3 {
            assert!(limiter.check_at("ip:1.2.3.4", 3, window, now).is_none());
        }
        let retry = limiter
            .check_at("ip:1.2.3.4", 3, window, now)
            .expect("4. request má být nad limit");
        assert!(retry <= window && retry >= Duration::from_secs(1));
        // Jiný klíč limit nesdílí.
        assert!(limiter.check_at("ip:5.6.7.8", 3, window, now).is_none());
        // Po vypršení okna se limit uvolní.
        let later = now + window + Duration::from_secs(1);
        assert!(limiter.check_at("ip:1.2.3.4", 3, window, later).is_none());
    }

    #[test]
    fn zero_limit_disables() {
        let mut limiter = SlidingWindowLimiter::default();
        for _ in 0..100 {
            assert!(
                limiter
                    .check("ip:1.2.3.4", 0, Duration::from_secs(60))
                    .is_none()
            );
        }
    }

    #[test]
    fn blocked_requests_do_not_extend_window() {
        let mut limiter = SlidingWindowLimiter::default();
        let start = Instant::now();
        let window = Duration::from_secs(60);
        assert!(limiter.check_at("k", 1, window, start).is_none());
        // Opakované pokusy nad limit okno neprodlužují.
        for secs in [10, 30, 59] {
            assert!(
                limiter
                    .check_at("k", 1, window, start + Duration::from_secs(secs))
                    .is_some()
            );
        }
        assert!(
            limiter
                .check_at("k", 1, window, start + Duration::from_secs(61))
                .is_none()
        );
    }

    #[test]
    fn game_api_paths_exclude_dashboard_dlc_and_codes() {
        for path in [
            "/mh/games/lobby/time",
            "/mh/users/",
            "/friends/123",
            "/2/users/123",
            "/director/api/android/getDeviceID",
            "/user/api/android/getAnonUid",
            "/tracking/api/core/logEvent",
            "/connect/token",
            "/proxy/identity/personas",
            "/probe",
            "/pinEvents",
            "/pinEvents/",
            "/games/48302/devices",
            "/games/48302/devices/",
            "/mh/link/111/users",
        ] {
            assert!(is_game_api_path(path), "{path}");
        }
        for path in [
            "/",
            "/health",
            "/metrics",
            "/dashboard",
            "/dashboard/api/users/get",
            "/dashboard/assets/dashboard.css",
            "/userdash",
            "/userdash/api/sendCode",
            "/dlc/some/big/file.zip",
            "/proxy/identity/progreg/code",
        ] {
            assert!(!is_game_api_path(path), "{path}");
        }
        assert!(is_code_send_path("/proxy/identity/progreg/code"));
        assert!(is_code_send_path("/userdash/api/sendCode"));
        assert!(!is_code_send_path("/userdash/api/login"));
    }

    #[test]
    fn client_ip_prefers_forwarded_for_then_connection() {
        let mut headers = HeaderMap::new();
        let addr: SocketAddr = "10.0.0.9:4242".parse().unwrap();
        // Privátní adresa spojení = lokální proxy, hlavičce se věří.
        assert_eq!(
            client_ip(&headers, Some(&ConnectInfo(addr)), ""),
            "10.0.0.9"
        );
        assert_eq!(client_ip(&headers, None, ""), "direct");
        headers.insert("x-forwarded-for", "1.2.3.4, 5.6.7.8".parse().unwrap());
        assert_eq!(client_ip(&headers, Some(&ConnectInfo(addr)), ""), "1.2.3.4");
        // Veřejná adresa přímého klienta hlavičku podvrhnout nemůže.
        let public: SocketAddr = "203.0.113.9:4242".parse().unwrap();
        assert_eq!(
            client_ip(&headers, Some(&ConnectInfo(public)), ""),
            "203.0.113.9"
        );
        // ... ledaže je uvedená v trusted_proxies (IP i CIDR).
        assert_eq!(
            client_ip(&headers, Some(&ConnectInfo(public)), "203.0.113.9"),
            "1.2.3.4"
        );
        assert_eq!(
            client_ip(&headers, Some(&ConnectInfo(public)), "203.0.113.0/24"),
            "1.2.3.4"
        );
        assert_eq!(
            client_ip(&headers, Some(&ConnectInfo(public)), "198.51.100.0/24"),
            "203.0.113.9"
        );
        assert!(is_valid_trusted_proxy("203.0.113.9"));
        assert!(is_valid_trusted_proxy("2001:db8::/32"));
        assert!(!is_valid_trusted_proxy("203.0.113.0/33"));
        assert!(!is_valid_trusted_proxy("proxy.example.com"));
    }
}
