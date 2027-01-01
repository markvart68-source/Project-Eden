//! Integrace s Project Springfield / TSTO API
//! (https://tsto.app/docs).
//!
//! Dva režimy ověřovacích kódů (`tsto_code_mode`):
//! `send` (výchozí) používá `POST /api/auth/sendCode`,
//! odpověď obsahuje kód a ten se nikdy neukládá v čitelné
//! podobě, jen jako hash s expirací a limitem pokusů (viz
//! [`crate::verification`]); ověření pak funguje i při
//! výpadku TSTO API a má stejný životní cyklus jako SMTP.
//! `generate` používá partner režim
//! `POST /api/auth/generateCode` + `POST /api/auth/validateCode`:
//! kód se serveru nevrací, schválený partner klíč použije
//! partner e-mail šablonu a `teamName` se v ní ukáže;
//! platnost i ověření drží TSTO, lokálně zůstává jen
//! značka poskytovatele, expirace a limit pokusů.
//! `teamName` se v obou režimech bere výhradně
//! z konfigurace provozovatele (`tsto_api_team`), nikdy
//! není hardcoded; prázdný název týmu odeslání blokuje.
//! API klíč se nikdy neloguje (chyby reqwestu se logují
//! bez URL). Živý test 2027-01-01 ukázal, že sendCode
//! přijímá parametry jen v query (`apikey`,
//! `emailAddress`, `teamName`, `username`); JSON i
//! form-urlencoded tělo vrací 400 Missing emailAddress.
//! Dokumentace uvádí query parametry i pro generateCode
//! (`apikey`, `email`, `username`, `teamName`,
//! `skipCooldown`) a validateCode (`apikey`, `email`,
//! `code`). Branding e-mailu (Kind regards, …) určuje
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
    /// 429 z generateCode (náhrada kódu přes skipCooldown
    /// je omezená na jednou za 10 minut na příjemce);
    /// `retry_after_secs` je z těla odpovědi (`retryAfter`)
    /// nebo hlavičky `Retry-After`, pokud je TSTO pošle.
    #[error("TSTO API vrátila HTTP 429 (retryAfter: {retry_after_secs:?} s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("TSTO API odpověď neobsahuje kód")]
    MissingCode,
    #[error("volání TSTO API selhalo")]
    Network,
}

/// Výsledek generateCode bez kódu samotného (ten se
/// serveru nevrací): diagnostika partner režimu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenerateCodeResult {
    pub generated: bool,
    pub active: bool,
    pub replaced: bool,
    /// true = schválený partner klíč, e-mail šel přes
    /// partner šablonu s `teamName` z konfigurace.
    pub partner: bool,
    /// Platnost kódu v minutách podle TSTO (`lasts`).
    pub lasts_minutes: Option<u64>,
    pub delivery_sent: Option<bool>,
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

/// Query parametry generateCode podle dokumentace.
/// `teamName` je vždy z konfigurace provozovatele,
/// nikdy hardcoded; prázdný tým volající zablokuje.
pub fn generate_code_params<'a>(
    api_key: &'a str,
    email: &'a str,
    username: &'a str,
    team: &'a str,
    skip_cooldown: bool,
) -> [(&'static str, String); 5] {
    [
        ("apikey", api_key.to_owned()),
        ("email", email.to_owned()),
        ("username", username.to_owned()),
        ("teamName", team.to_owned()),
        ("skipCooldown", skip_cooldown.to_string()),
    ]
}

/// Query parametry validateCode podle dokumentace.
pub fn validate_code_params<'a>(
    api_key: &'a str,
    email: &'a str,
    code: &'a str,
) -> [(&'static str, &'a str); 3] {
    [("apikey", api_key), ("email", email), ("code", code)]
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

fn bool_field(data: &Value, name: &str) -> Option<bool> {
    data.get(name).and_then(Value::as_bool)
}

fn u64_field(data: &Value, name: &str) -> Option<u64> {
    data.get(name).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    })
}

/// Vnitřní `status` z těla odpovědi, pokud ho TSTO pošle.
fn inner_status(data: &Value) -> Option<u16> {
    u64_field(data, "status").and_then(|s| u16::try_from(s).ok())
}

/// Diagnostika z odpovědi generateCode. `None`, když
/// odpověď nevypadá jako úspěšné vygenerování
/// (`generated`/`active` chybí nebo jsou false).
pub fn parse_generate_code_response(data: &Value) -> Option<GenerateCodeResult> {
    let generated = bool_field(data, "generated").unwrap_or(false);
    let active = bool_field(data, "active").unwrap_or(false);
    if !generated && !active {
        return None;
    }
    Some(GenerateCodeResult {
        generated,
        active,
        replaced: bool_field(data, "replaced").unwrap_or(false),
        partner: bool_field(data, "partner").unwrap_or(false),
        lasts_minutes: u64_field(data, "lasts"),
        delivery_sent: data.get("delivery").and_then(|d| bool_field(d, "sent")),
    })
}

/// Platnost kódu z odpovědi validateCode (`valid`).
pub fn parse_validate_code_response(data: &Value) -> Option<bool> {
    bool_field(data, "valid")
}

/// `retryAfter` (sekundy) z těla 429 odpovědi.
pub fn parse_retry_after(data: &Value) -> Option<u64> {
    u64_field(data, "retryAfter").or_else(|| u64_field(data, "retry_after"))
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

/// Základní URL + klíč + tým z konfigurace. Tým se bere
/// výhradně z `tsto_api_team`; prázdný tým (nebo klíč)
/// odeslání blokuje, žádný hardcoded fallback není.
fn configured(state: &AppState) -> Result<(String, &str, &str), TstoError> {
    let base = base_url(&state.config.tsto_api_base_url).ok_or(TstoError::NotConfigured)?;
    let key = state.config.tsto_api_key.trim();
    let team = state.config.tsto_api_team.trim();
    if key.is_empty() || team.is_empty() {
        return Err(TstoError::NotConfigured);
    }
    Ok((base, key, team))
}

async fn username_for_email(state: &AppState, email: &str) -> String {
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
}

/// Pošle ověřovací kód přes TSTO API a vrátí ho volajícímu,
/// který uloží jen hash. Chyba se vrací, ne jen loguje.
pub async fn send_code(state: &AppState, email: &str) -> Result<i64, TstoError> {
    let (base, key, team) = configured(state)?;
    let username = username_for_email(state, email).await;
    let response = client()
        .post(format!("{base}/api/auth/sendCode"))
        .query(&send_code_params(key, email, team, &username))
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
    if let Some(inner) = inner_status(&data)
        && !(200..300).contains(&inner)
    {
        tracing::error!(inner, "TSTO API sendCode odmítla v těle odpovědi");
        return Err(TstoError::Http(inner));
    }
    parse_send_code_response(&data).ok_or_else(|| {
        tracing::error!(%status, "TSTO API odpověď neobsahuje kód");
        TstoError::MissingCode
    })
}

/// Partner režim: TSTO vygeneruje a pošle kód, serveru
/// ho nevrací. `teamName` je výhradně z konfigurace
/// (`tsto_api_team`); prázdný tým odeslání blokuje.
/// Diagnostika (partner/lasts/replaced/delivery) se
/// loguje bez e-mailu a klíče; 429 vrací retryAfter.
pub async fn generate_code(state: &AppState, email: &str) -> Result<GenerateCodeResult, TstoError> {
    let (base, key, team) = configured(state)?;
    let username = username_for_email(state, email).await;
    let skip_cooldown = state.config.tsto_generate_skip_cooldown;
    let response = client()
        .post(format!("{base}/api/auth/generateCode"))
        .query(&generate_code_params(
            key,
            email,
            &username,
            team,
            skip_cooldown,
        ))
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| {
            log_err(err, "volání TSTO API (generateCode) selhalo");
            TstoError::Network
        })?;
    let status = response.status();
    let retry_after_header = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let data: Value = response.json().await.unwrap_or(Value::Null);
    let inner = inner_status(&data);
    if status.as_u16() == 429 || inner == Some(429) {
        let retry_after_secs = parse_retry_after(&data).or(retry_after_header);
        tracing::warn!(
            ?retry_after_secs,
            skip_cooldown,
            "TSTO API generateCode vrátila 429 (cooldown náhrady kódu)"
        );
        return Err(TstoError::RateLimited { retry_after_secs });
    }
    if !status.is_success() {
        tracing::error!(%status, "TSTO API generateCode odmítla");
        return Err(TstoError::Http(status.as_u16()));
    }
    if let Some(inner) = inner
        && !(200..300).contains(&inner)
    {
        tracing::error!(inner, "TSTO API generateCode odmítla v těle odpovědi");
        return Err(TstoError::Http(inner));
    }
    let result = parse_generate_code_response(&data).ok_or_else(|| {
        tracing::error!(%status, "TSTO API generateCode odpověď nehlásí aktivní kód");
        TstoError::MissingCode
    })?;
    if result.partner {
        tracing::info!(
            generated = result.generated,
            active = result.active,
            replaced = result.replaced,
            partner = result.partner,
            lasts_minutes = ?result.lasts_minutes,
            delivery_sent = ?result.delivery_sent,
            "TSTO generateCode: kód odeslán přes partner šablonu"
        );
    } else {
        tracing::warn!(
            generated = result.generated,
            active = result.active,
            replaced = result.replaced,
            partner = result.partner,
            lasts_minutes = ?result.lasts_minutes,
            delivery_sent = ?result.delivery_sent,
            "TSTO generateCode: klíč není partner, e-mail šel přes výchozí šablonu TSTO (teamName z konfigurace se v ní nemusí ukázat)"
        );
    }
    Ok(result)
}

/// Ověří kód z generateCode režimu přes TSTO
/// `validateCode`. Ok(true/false) = platný/neplatný,
/// Err = konfigurace/síť/odpověď (pokus se pak vrátí).
pub async fn validate_code(state: &AppState, email: &str, code: &str) -> Result<bool, TstoError> {
    let base = base_url(&state.config.tsto_api_base_url).ok_or(TstoError::NotConfigured)?;
    let key = state.config.tsto_api_key.trim();
    if key.is_empty() {
        return Err(TstoError::NotConfigured);
    }
    let response = client()
        .post(format!("{base}/api/auth/validateCode"))
        .query(&validate_code_params(key, email, code.trim()))
        .timeout(std::time::Duration::from_secs(TIMEOUT_SECS))
        .send()
        .await
        .map_err(|err| {
            log_err(err, "volání TSTO API (validateCode) selhalo");
            TstoError::Network
        })?;
    let status = response.status();
    let data: Value = response.json().await.unwrap_or(Value::Null);
    if let Some(valid) = parse_validate_code_response(&data) {
        // I neúspěšné HTTP s explicitním valid=false je
        // odpověď „kód neplatí“, ne chyba sítě.
        if status.is_success() || !valid {
            return Ok(valid);
        }
    }
    if !status.is_success() {
        tracing::error!(%status, "TSTO API validateCode odmítla");
        return Err(TstoError::Http(status.as_u16()));
    }
    if let Some(inner) = inner_status(&data)
        && !(200..300).contains(&inner)
    {
        tracing::error!(inner, "TSTO API validateCode odmítla v těle odpovědi");
        return Err(TstoError::Http(inner));
    }
    tracing::error!(%status, "TSTO API validateCode odpověď neobsahuje valid");
    Err(TstoError::Network)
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
    // Název týmu výhradně z konfigurace, žádný fallback;
    // bez něj se wipeNotice neposílá.
    let team = state.config.tsto_api_team.trim();
    if team.is_empty() {
        tracing::warn!("chybí tsto_api_team, wipeNotice se neposílá");
        return;
    }
    let source = team.to_owned();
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
    fn generate_and_validate_params_team_from_config() {
        // teamName je vždy hodnota z konfigurace, kterou
        // sem volající předá; žádný hardcoded fallback.
        assert_eq!(
            generate_code_params("key", "a@b.cz", "homer", "Projekt Eden", true),
            [
                ("apikey", "key".to_owned()),
                ("email", "a@b.cz".to_owned()),
                ("username", "homer".to_owned()),
                ("teamName", "Projekt Eden".to_owned()),
                ("skipCooldown", "true".to_owned()),
            ]
        );
        assert_eq!(
            generate_code_params("key", "a@b.cz", "homer", "Jiny Tym", false)[3],
            ("teamName", "Jiny Tym".to_owned())
        );
        assert_eq!(
            validate_code_params("key", "a@b.cz", "12345"),
            [("apikey", "key"), ("email", "a@b.cz"), ("code", "12345")]
        );
    }

    #[test]
    fn parse_generate_validate_and_retry_after() {
        let docs = json!({"status":200,"generated":true,"active":true,"replaced":false,
            "partner":true,"message":"Authentication code generated","target":"email",
            "lasts":120,"delivery":{"requested":"email","actual":"email","sent":true,
            "attempts":1,"fallback":false}});
        assert_eq!(
            parse_generate_code_response(&docs),
            Some(GenerateCodeResult {
                generated: true,
                active: true,
                replaced: false,
                partner: true,
                lasts_minutes: Some(120),
                delivery_sent: Some(true),
            })
        );
        assert_eq!(
            parse_generate_code_response(&json!({"status":401,"message":"Invalid API key"})),
            None
        );
        assert_eq!(
            parse_validate_code_response(&json!({"status":200,"valid":true,"active":false})),
            Some(true)
        );
        assert_eq!(
            parse_validate_code_response(&json!({"status":200,"valid":false})),
            Some(false)
        );
        assert_eq!(parse_validate_code_response(&json!({})), None);
        assert_eq!(
            parse_retry_after(&json!({"status":429,"retryAfter":600})),
            Some(600)
        );
        assert_eq!(parse_retry_after(&json!({"status":429})), None);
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
