//! Integrace s Project Springfield / TSTO API
//! (https://tsto.app/docs).
//!
//! Používáme `POST /api/auth/sendCode`, protože odpověď podle
//! dokumentace obsahuje kód; ten se nikdy neukládá v čitelné
//! podobě, jen jako hash s expirací a limitem pokusů (viz
//! [`crate::verification`]). Dokumentace nabízí i
//! `generateCode` + `validateCode` bez vrácení kódu, ale
//! sendCode umožňuje ověření i při výpadku TSTO API a stejný
//! životní cyklus kódu jako SMTP. API klíč se nikdy neloguje
//! (chyby reqwestu se logují bez URL). Živý test 2027-01-01
//! ukázal, že sendCode přijímá parametry jen v query
//! (`apikey`, `emailAddress`, `teamName`, `username`);
//! JSON i form-urlencoded tělo vrací 400 Missing
//! emailAddress. Branding e-mailu (Kind regards, …) určuje
//! šablona TSTO a partner schválení klíče, ne formát.

use serde_json::Value;

use crate::app::AppState;

pub const TSTO_BASE_URL: &str = "https://tsto.app";
const TIMEOUT_SECS: u64 = 15;

#[derive(Debug, thiserror::Error)]
pub enum TstoError {
    #[error("TSTO API není správně nastavené")]
    NotConfigured,
    #[error("TSTO API vrátila HTTP {0}")]
    Http(u16),
    #[error("TSTO API odpověď neobsahuje kód")]
    MissingCode,
    #[error("volání TSTO API selhalo")]
    Network,
}

/// Základní URL z konfigurace, očištěná od koncového lomítka.
/// Klíč se posílá jen přes HTTPS, případně HTTP na localhost
/// pro lokální mock v testech.
pub fn base_url(configured: &str) -> Option<String> {
    let value = configured.trim().trim_end_matches('/');
    if value.is_empty() || value.contains(['?', '#', '@']) {
        return None;
    }
    let rest = if let Some(rest) = value.strip_prefix("https://") {
        rest
    } else {
        let rest = value.strip_prefix("http://")?;
        let host = rest.split(['/', ':']).next().unwrap_or_default();
        if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            return None;
        }
        rest
    };
    if rest.is_empty() || rest.contains(char::is_whitespace) {
        return None;
    }
    Some(value.to_owned())
}

/// Query parametry sendCode. Všechny parametry jdou v query,
/// tělo se neposílá; název týmu je z konfigurace
/// provozovatele.
pub fn send_code_params<'a>(
    api_key: &'a str,
    email: &'a str,
    team: &'a str,
    username: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        ("apikey", api_key),
        ("emailAddress", email),
        ("teamName", team),
        ("username", username),
    ]
}

/// Query parametry wipeNotice (bez apikey, endpoint ho nemá).
/// Konzervativně query jako sendCode; živý test těla by
/// poslal skutečný e-mail o smazání účtu.
pub fn wipe_notice_params<'a>(
    email: &'a str,
    wiped_by: &'a str,
    source: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        ("emailAddress", email),
        ("wipedBy", wiped_by),
        ("source", source),
        ("deletedItems", "Town save data,Login tokens"),
    ]
}

/// Vytáhne kód z odpovědi sendCode (`code` jako číslo i string).
pub fn parse_send_code_response(data: &Value) -> Option<i64> {
    data.get("code").and_then(|c| {
        c.as_i64()
            .or_else(|| c.as_str().and_then(|s| s.trim().parse().ok()))
    })
}

/// Platnost klíče z odpovědi handshake (`{"valid": true}`).
pub fn parse_handshake_response(data: &Value) -> Option<bool> {
    data.get("valid").and_then(Value::as_bool)
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

fn log_err(err: reqwest::Error, what: &str) {
    // without_url: URL obsahuje apikey v query, nesmí do logu.
    tracing::error!(error = %err.without_url(), "{what}");
}

/// Pošle ověřovací kód přes TSTO API a vrátí ho volajícímu,
/// který uloží jen hash. Chyba se vrací, ne jen loguje.
pub async fn send_code(state: &AppState, email: &str) -> Result<i64, TstoError> {
    let base = base_url(&state.config.tsto_api_base_url).ok_or(TstoError::NotConfigured)?;
    if state.config.tsto_api_key.trim().is_empty() || state.config.tsto_api_team.trim().is_empty() {
        return Err(TstoError::NotConfigured);
    }
    let username = {
        let db = state.db.clone();
        let email_owned = email.to_owned();
        tokio::task::spawn_blocking(move || {
            db.user_by_email(&email_owned)
                .ok()
                .flatten()
                .and_then(|u| u.user_name)
                .filter(|n| !n.trim().is_empty())
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| email.split('@').next().unwrap_or("player").to_owned())
    };
    let response = client()
        .post(format!("{base}/api/auth/sendCode"))
        .query(&send_code_params(
            state.config.tsto_api_key.trim(),
            email,
            state.config.tsto_api_team.trim(),
            &username,
        ))
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| {
            log_err(err, "volání TSTO API (sendCode) selhalo");
            TstoError::Network
        })?;
    let status = response.status();
    if !status.is_success() {
        tracing::error!(%status, "TSTO API sendCode odmítla");
        return Err(TstoError::Http(status.as_u16()));
    }
    let data: Value = response.json().await.map_err(|err| {
        log_err(err, "TSTO API vrátila neplatnou odpověď");
        TstoError::Network
    })?;
    // Dokumentace vrací i `status` v těle; nesouhlas s HTTP
    // úspěchem znamená, že kód nebyl odeslán.
    if let Some(inner) = data.get("status").and_then(Value::as_u64)
        && !(200..300).contains(&inner)
    {
        tracing::error!(inner, "TSTO API sendCode odmítla v těle odpovědi");
        return Err(TstoError::Http(u16::try_from(inner).unwrap_or(502)));
    }
    parse_send_code_response(&data).ok_or_else(|| {
        tracing::error!(%status, "TSTO API odpověď neobsahuje kód");
        TstoError::MissingCode
    })
}

/// Ověří platnost API klíče přes GET /api/handshake.
/// Ok(true/false) = klíč platný/neplatný, Err = síť/odpověď.
pub async fn handshake(api_key: &str) -> Result<bool, String> {
    handshake_at(TSTO_BASE_URL, api_key).await
}

pub async fn handshake_at(base: &str, api_key: &str) -> Result<bool, String> {
    let base = base_url(base).ok_or_else(|| "neplatná tsto_api_base_url".to_owned())?;
    let response = client()
        .get(format!("{base}/api/handshake"))
        .query(&[("apikey", api_key.trim())])
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| err.without_url().to_string())?;
    let status = response.status();
    let data: Value = response
        .json()
        .await
        .map_err(|err| err.without_url().to_string())?;
    if !status.is_success() && parse_handshake_response(&data) != Some(false) {
        return Err(format!("handshake vrátil HTTP {status}"));
    }
    parse_handshake_response(&data)
        .ok_or_else(|| format!("neočekávaná odpověď handshake (HTTP {status})"))
}

/// Best-effort upozornění na smazání účtu (wipeNotice).
/// Selhání se jen loguje, smazání účtu nikdy neblokuje.
pub async fn wipe_notice(state: &AppState, email: &str, wiped_by: &str) {
    if !state.config.use_tsto_api || !state.config.tsto_wipe_notice_enabled {
        return;
    }
    let Some(base) = base_url(&state.config.tsto_api_base_url) else {
        tracing::warn!("neplatná tsto_api_base_url, wipeNotice se neposílá");
        return;
    };
    let team = state.config.tsto_api_team.trim();
    let source = if team.is_empty() {
        state.config.server_name.trim().to_owned()
    } else {
        team.to_owned()
    };
    let result = client()
        .post(format!("{base}/api/account/wipeNotice"))
        .query(&wipe_notice_params(email, wiped_by, &source))
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await;
    match result {
        Ok(response) if response.status().is_success() => {
            tracing::info!("TSTO wipeNotice odesláno");
        }
        Ok(response) => {
            tracing::warn!(status = %response.status(), "TSTO wipeNotice odmítnuto");
        }
        Err(err) => log_err(err, "TSTO wipeNotice selhalo"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn send_code_params_are_all_query() {
        // Živý test: tělo vrací 400 Missing emailAddress,
        // fungují jen všechny parametry v query.
        assert_eq!(
            send_code_params("key", "a@b.cz", "Projekt Eden", "homer"),
            [
                ("apikey", "key"),
                ("emailAddress", "a@b.cz"),
                ("teamName", "Projekt Eden"),
                ("username", "homer"),
            ]
        );
        assert_eq!(
            wipe_notice_params("a@b.cz", "admin", "Projekt Eden"),
            [
                ("emailAddress", "a@b.cz"),
                ("wipedBy", "admin"),
                ("source", "Projekt Eden"),
                ("deletedItems", "Town save data,Login tokens"),
            ]
        );
    }

    #[test]
    fn parse_send_code_mock_responses() {
        let docs = json!({"status":200,"message":"Authentication code sent successfully","target":"email","code":"12345"});
        assert_eq!(parse_send_code_response(&docs), Some(12345));
        assert_eq!(
            parse_send_code_response(&json!({"code": 67890})),
            Some(67890)
        );
        assert_eq!(
            parse_send_code_response(&json!({"status":401,"message":"Invalid API key"})),
            None
        );
        assert_eq!(parse_send_code_response(&json!({})), None);
    }

    #[test]
    fn parse_handshake_mock_responses() {
        assert_eq!(
            parse_handshake_response(&json!({"valid": true})),
            Some(true)
        );
        assert_eq!(
            parse_handshake_response(&json!({"valid": false})),
            Some(false)
        );
        assert_eq!(parse_handshake_response(&json!({"error": "x"})), None);
    }

    #[test]
    fn base_url_requires_https_except_localhost() {
        assert_eq!(
            base_url("https://tsto.app/").as_deref(),
            Some("https://tsto.app")
        );
        assert_eq!(
            base_url("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(base_url("http://example.com"), None);
        assert_eq!(base_url("https://user:pass@tsto.app"), None);
        assert_eq!(base_url(""), None);
    }
}
