//! Ověřovací kódy pro registraci a přihlášení.
//!
//! Jedna cesta pro hru (`progreg/code`, `mobile_ea_account`)
//! i user dashboard: kód pošle TSTO API (viz
//! https://tsto.app/docs), nebo SMTP. V režimu
//! `tsto_code_mode = "send"` (výchozí) je v DB jen SHA-256
//! hash kódu s pepperem z konfigurace, expirace a počet
//! pokusů; správný kód se spotřebuje, po limitu pokusů
//! zneplatní. V partner režimu `"generate"` kód drží
//! TSTO (`generateCode`/`validateCode`, teamName výhradně
//! z `tsto_api_team`), lokálně je jen značka poskytovatele
//! `tsto_generate`, expirace podle `lasts` a stejný limit
//! pokusů; správný kód značku spotřebuje.
//! Bez SMTP/TSTO, nebo při selhání jejich odeslání, může
//! provozovatel nastavit fallback kód v konfiguraci
//! (`verification_fallback_code`, výchozí prázdný/vypnutý)
//! pro testování a výpadek služeb; platí stejná expirace,
//! limit pokusů, rate limit a audit bez hodnoty kódu. Bez
//! ničeho se kód nekontroluje (kompatibilita soukromého
//! serveru) a explicitní žádost o kód vrací jasnou chybu
//! místo prázdného 200.

use sha2::{Digest, Sha256};

use crate::app::AppState;
use crate::config::TstoCodeMode;
use crate::db::{ExternalVerificationOutcome, VerificationCodeResult};
use crate::routes::common::now_secs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Tsto,
    TstoGenerate,
    Smtp,
    Fallback,
    Unconfigured,
}

impl Delivery {
    pub fn audit_result(self) -> &'static str {
        match self {
            Delivery::Fallback => "sent_fallback",
            Delivery::TstoGenerate => "sent_tsto_generate",
            _ => "sent",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum VerificationError {
    #[error("odesílání ověřovacích kódů není nastavené (zapni SMTP nebo TSTO API)")]
    Unconfigured,
    #[error("odeslání ověřovacího kódu selhalo")]
    DeliveryFailed,
    /// TSTO generateCode cooldown (429); retryAfter
    /// v sekundách, pokud ho TSTO poslalo. Fallback se
    /// na 429 nepoužije, aktivní kód může dál platit.
    #[error("odeslání ověřovacího kódu je dočasně omezené (retryAfter: {retry_after_secs:?} s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("uložení ověřovacího kódu selhalo")]
    StorageFailed,
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Praktická validace e-mailu pro registraci: jeden zavináč,
/// neprázdná lokální část a doména s tečkou, bez mezer a
/// řídicích znaků, rozumná délka. Doručitelnost ověří až kód.
pub fn valid_email(email: &str) -> bool {
    let email = normalize_email(email);
    if email.len() < 3
        || email.len() > 254
        || email.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with(['.', '-'])
        || domain.ends_with(['.', '-'])
        || domain.contains("..")
    {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-')
    })
}

pub fn delivery(state: &AppState) -> Delivery {
    delivery_for_config(&state.config)
}

/// Doručovací cesta jen z konfigurace (varování dashboardu
/// a logu při startu, viz `diagnostics::config_warnings`).
pub fn delivery_for_config(config: &crate::config::Config) -> Delivery {
    if config.use_tsto_api
        && !config.tsto_api_key.trim().is_empty()
        && !config.tsto_api_team.trim().is_empty()
        && crate::tsto::base_url(&config.tsto_api_base_url).is_some()
    {
        return match config.tsto_code_mode {
            TstoCodeMode::Send => Delivery::Tsto,
            TstoCodeMode::Generate => Delivery::TstoGenerate,
        };
    }
    if config.use_smtp
        && !config.smtp_host.trim().is_empty()
        && config.smtp_host != "mail.example.com"
        && !config.smtp_user.trim().is_empty()
        && !config.smtp_pass.is_empty()
    {
        return Delivery::Smtp;
    }
    if fallback_code_for_config(config).is_some() {
        return Delivery::Fallback;
    }
    Delivery::Unconfigured
}

/// Platný fallback kód z konfigurace, pokud je nastavený.
pub fn fallback_code(state: &AppState) -> Option<String> {
    fallback_code_for_config(&state.config)
}

/// Platný fallback kód jen z konfigurace.
pub fn fallback_code_for_config(config: &crate::config::Config) -> Option<String> {
    let code = config.verification_fallback_code.trim();
    (code.len() >= 4 && code.len() <= 12 && code.chars().all(|c| c.is_ascii_digit()))
        .then(|| code.to_owned())
}

pub fn configured(state: &AppState) -> bool {
    delivery(state) != Delivery::Unconfigured
}

fn code_hash(state: &AppState, email: &str, code: &str) -> String {
    // Pepper z jwt_secret (provozovatel ho může změnit) +
    // e-mail, aby stejný kód pro různé účty neměl stejný hash.
    let mut hasher = Sha256::new();
    hasher.update(state.config.jwt_secret.as_bytes());
    hasher.update(b"\0");
    hasher.update(email.as_bytes());
    hasher.update(b"\0");
    hasher.update(code.trim().as_bytes());
    format!("{:x}", hasher.finalize())
}

async fn store_code(state: &AppState, email: &str, code: &str) -> Result<(), VerificationError> {
    store_code_with(
        state,
        email,
        code,
        state.config.verification_code_ttl_secs.max(1),
        "local",
    )
    .await
}

async fn store_code_with(
    state: &AppState,
    email: &str,
    code: &str,
    ttl_secs: u64,
    provider: &str,
) -> Result<(), VerificationError> {
    let hash = code_hash(state, email, code);
    let now = now_secs();
    let expires = now + i64::try_from(ttl_secs.max(1)).unwrap_or(900);
    let db = state.db.clone();
    let email = email.to_owned();
    let provider = provider.to_owned();
    tokio::task::spawn_blocking(move || {
        db.store_verification_code(&email, &hash, expires, now, &provider)
    })
    .await
    .map_err(|_| VerificationError::StorageFailed)?
    .map_err(|err| {
        tracing::error!(%err, "uložení hashe ověřovacího kódu selhalo");
        VerificationError::StorageFailed
    })
}

async fn clear_code(state: &AppState, email: &str) {
    let db = state.db.clone();
    let email = email.to_owned();
    let _ = tokio::task::spawn_blocking(move || db.clear_verification_code(&email)).await;
}

async fn send_fallback(state: &AppState, email: &str) -> Result<Delivery, VerificationError> {
    let Some(code) = fallback_code(state) else {
        return Err(VerificationError::Unconfigured);
    };
    tracing::warn!(
        "ověřovací kód se neposílá e-mailem: používá se fallback kód z konfigurace (testování/výpadek služeb)"
    );
    store_code(state, email, &code).await?;
    Ok(Delivery::Fallback)
}

/// Pošle kód nastavenou cestou a uloží jeho hash. Při selhání
/// SMTP/TSTO a nastaveném fallback kódu se použije fallback;
/// jinak žádný použitelný kód nezůstane a vrátí se chyba.
pub async fn send_code(state: &AppState, email: &str) -> Result<Delivery, VerificationError> {
    let email = normalize_email(email);
    let primary = match delivery(state) {
        Delivery::Unconfigured => return Err(VerificationError::Unconfigured),
        Delivery::Fallback => return send_fallback(state, &email).await,
        Delivery::Tsto => match crate::tsto::send_code(state, &email).await {
            Ok(code) => match store_code(state, &email, &code.to_string()).await {
                Ok(()) => Ok(Delivery::Tsto),
                Err(err) => {
                    clear_code(state, &email).await;
                    Err(err)
                }
            },
            Err(_) => Err(VerificationError::DeliveryFailed),
        },
        Delivery::TstoGenerate => match crate::tsto::generate_code(state, &email).await {
            Ok(result) => {
                // Kód drží TSTO; lokálně jen značka
                // poskytovatele (hash sentinel hodnoty,
                // kterou hráč nezadá), expirace podle
                // `lasts` a limit pokusů při validateCode.
                let ttl_secs = result
                    .lasts_minutes
                    .filter(|m| *m > 0)
                    .map(|m| m.saturating_mul(60))
                    .unwrap_or_else(|| state.config.verification_code_ttl_secs.max(1));
                match store_code_with(state, &email, "\0tsto-generate", ttl_secs, "tsto_generate")
                    .await
                {
                    Ok(()) => Ok(Delivery::TstoGenerate),
                    Err(err) => {
                        clear_code(state, &email).await;
                        Err(err)
                    }
                }
            }
            Err(crate::tsto::TstoError::RateLimited { retry_after_secs }) => {
                Err(VerificationError::RateLimited { retry_after_secs })
            }
            Err(_) => Err(VerificationError::DeliveryFailed),
        },
        Delivery::Smtp => {
            let code = crate::email::generate_code();
            match store_code(state, &email, &code.to_string()).await {
                Ok(()) => {
                    if crate::email::send_verification_code(&state.config, &email, code)
                        .await
                        .is_err()
                    {
                        clear_code(state, &email).await;
                        Err(VerificationError::DeliveryFailed)
                    } else {
                        Ok(Delivery::Smtp)
                    }
                }
                Err(err) => Err(err),
            }
        }
    };
    match primary {
        Ok(delivery) => Ok(delivery),
        // 429 není výpadek: aktivní kód může dál platit,
        // fallback by cooldown obešel a retryAfter ztratil.
        Err(err @ VerificationError::RateLimited { .. }) => Err(err),
        Err(err) => {
            if fallback_code(state).is_some() {
                tracing::warn!(
                    "odeslání ověřovacího kódu přes SMTP/TSTO selhalo, zkouším fallback kód z konfigurace"
                );
                send_fallback(state, &email).await
            } else {
                Err(err)
            }
        }
    }
}

/// Ověří kód z přihlášení. Bez nastavené služby vrací Valid
/// (kompatibilita), jinak rozhoduje DB záznam: jednorázovost,
/// expirace a limit pokusů. Značka `tsto_generate` se ověří
/// přes TSTO `validateCode` (pokus se rezervuje v DB ještě
/// před voláním, chyba sítě pokus vrátí).
pub async fn verify_code(state: &AppState, email: &str, code: &str) -> VerificationCodeResult {
    if !configured(state) {
        return VerificationCodeResult::Valid;
    }
    let email = normalize_email(email);
    let max_attempts = state.config.verification_code_max_attempts.max(1);
    let provider = {
        let db = state.db.clone();
        let email = email.clone();
        tokio::task::spawn_blocking(move || db.verification_code_provider(&email))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    };
    if provider.as_deref() == Some("tsto_generate") {
        let reserved = {
            let db = state.db.clone();
            let email = email.clone();
            tokio::task::spawn_blocking(move || {
                db.reserve_external_verification_attempt(&email, now_secs(), max_attempts)
            })
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(VerificationCodeResult::Missing)
        };
        if reserved != VerificationCodeResult::Valid {
            return reserved;
        }
        let outcome = match crate::tsto::validate_code(state, &email, code).await {
            Ok(true) => ExternalVerificationOutcome::Valid,
            Ok(false) => ExternalVerificationOutcome::Invalid,
            Err(_) => ExternalVerificationOutcome::Rollback,
        };
        let db = state.db.clone();
        return tokio::task::spawn_blocking(move || {
            db.finish_external_verification(&email, outcome, max_attempts)
        })
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(VerificationCodeResult::Missing);
    }
    let hash = code_hash(state, &email, code);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        db.verify_verification_code(&email, &hash, now_secs(), max_attempts)
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(VerificationCodeResult::Missing)
}

/// Audit registrace/odeslání kódu bez e-mailu, kódu a tokenů:
/// jen mayhemId (když je známé), zdroj a výsledek.
pub fn audit(state: &AppState, action: &str, source: &str, mayhem_id: Option<&str>, result: &str) {
    let detail = format!(
        "source={source} mayhemId={} result={result}",
        mayhem_id.unwrap_or_default()
    );
    if let Err(err) = state
        .db
        .insert_audit_log("system", "system", action, &detail, now_secs())
    {
        tracing::error!(%err, action, "zápis auditu registrace selhal");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_validation_and_normalization() {
        assert_eq!(normalize_email("  Homer@Example.CZ "), "homer@example.cz");
        for ok in ["a@b.cz", "homer.simpson+test@example.co.uk"] {
            assert!(valid_email(ok), "{ok}");
        }
        for bad in [
            "",
            "homer",
            "homer@",
            "@example.cz",
            "homer@example",
            "a b@example.cz",
            "a@@example.cz",
            ".a@example.cz",
            "a@example..cz",
        ] {
            assert!(!valid_email(bad), "{bad}");
        }
    }
}
