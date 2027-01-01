//! Právní šablony veřejného režimu (Terms of Use a Privacy
//! Policy) v češtině a angličtině.
//!
//! Zdroj pravdy jsou Markdown soubory v `docs/legal/`, které
//! se do binárky vkládají přes `include_str!`, takže veřejný
//! dashboard servíruje přesně tytéž texty jako repozitář.
//! Zástupné údaje provozovatele (`{{operator_name}}` apod.)
//! se doplní z konfigurace; prázdná hodnota zůstane viditelná
//! jako `[DOPLNIT: …]` / `[COMPLETE: …]`, aby provozovatel
//! šablonu před veřejným provozem dokončil. Dokumenty jsou
//! šablony, ne právní rada.

use crate::config::Config;

/// Výchozí verze podmínek použití. Změna textu šablony má
/// zvýšit verzi, aby hráči přijali aktuální znění.
pub const TERMS_VERSION: &str = "2027-01-01";
/// Výchozí verze zásad soukromí.
pub const PRIVACY_VERSION: &str = "2027-01-01";
/// Výchozí datum účinnosti právních šablon.
pub const EFFECTIVE_DATE: &str = "2027-01-01";

const TERMS_CS: &str = include_str!("../docs/legal/terms-of-use.cs.md");
const TERMS_EN: &str = include_str!("../docs/legal/terms-of-use.en.md");
const PRIVACY_CS: &str = include_str!("../docs/legal/privacy-policy.cs.md");
const PRIVACY_EN: &str = include_str!("../docs/legal/privacy-policy.en.md");

/// Jazyk právního dokumentu. Neznámá hodnota = čeština.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegalLanguage {
    Czech,
    English,
}

impl LegalLanguage {
    pub fn from_query(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(value) if value.eq_ignore_ascii_case("en") => Self::English,
            _ => Self::Czech,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Czech => "cs",
            Self::English => "en",
        }
    }
}

/// Druh právního dokumentu.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegalDocument {
    Terms,
    Privacy,
}

fn placeholder(
    config_value: &str,
    language: LegalLanguage,
    label_cs: &str,
    label_en: &str,
) -> String {
    let value = config_value.trim();
    if !value.is_empty() {
        return value.to_owned();
    }
    match language {
        LegalLanguage::Czech => format!("[DOPLNIT: {label_cs}]"),
        LegalLanguage::English => format!("[COMPLETE: {label_en}]"),
    }
}

/// Text dokumentu se zástupnými údaji doplněnými z konfigurace.
/// Verze podmínek/soukromí se berou z konfigurace, aby API,
/// stránka dokumentu a přijetí TOS mluvily o stejné verzi.
pub fn document_text(config: &Config, document: LegalDocument, language: LegalLanguage) -> String {
    let template = match (document, language) {
        (LegalDocument::Terms, LegalLanguage::Czech) => TERMS_CS,
        (LegalDocument::Terms, LegalLanguage::English) => TERMS_EN,
        (LegalDocument::Privacy, LegalLanguage::Czech) => PRIVACY_CS,
        (LegalDocument::Privacy, LegalLanguage::English) => PRIVACY_EN,
    };
    let terms_version = if config.public_tos_version.trim().is_empty() {
        TERMS_VERSION.to_owned()
    } else {
        config.public_tos_version.trim().to_owned()
    };
    let privacy_version = if config.public_privacy_version.trim().is_empty() {
        PRIVACY_VERSION.to_owned()
    } else {
        config.public_privacy_version.trim().to_owned()
    };
    let effective_date = if config.public_legal_effective_date.trim().is_empty() {
        EFFECTIVE_DATE.to_owned()
    } else {
        config.public_legal_effective_date.trim().to_owned()
    };
    template
        .replace("{{terms_version}}", &terms_version)
        .replace("{{privacy_version}}", &privacy_version)
        .replace("{{effective_date}}", &effective_date)
        .replace(
            "{{operator_name}}",
            &placeholder(
                &config.public_operator_name,
                language,
                "jméno/název provozovatele",
                "operator name",
            ),
        )
        .replace(
            "{{operator_contact}}",
            &placeholder(
                &config.public_operator_contact,
                language,
                "kontaktní e-mail provozovatele",
                "operator contact e-mail",
            ),
        )
        .replace(
            "{{operator_jurisdiction}}",
            &placeholder(
                &config.public_operator_jurisdiction,
                language,
                "stát/jurisdikce provozovatele",
                "operator country/jurisdiction",
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_cover_eu_topics_and_non_affiliation() {
        let config = Config::default();
        for language in [LegalLanguage::Czech, LegalLanguage::English] {
            let terms = document_text(&config, LegalDocument::Terms, language);
            let privacy = document_text(&config, LegalDocument::Privacy, language);
            for text in [&terms, &privacy] {
                assert!(text.contains("EA"), "{text}");
                assert!(text.contains("Disney"), "{text}");
                assert!(text.contains("Fox"), "{text}");
                assert!(
                    text.contains("fanouškovský") || text.contains("fan project"),
                    "{text}"
                );
                assert!(!text.contains("{{"), "{text}");
            }
            assert!(terms.contains("GDPR"), "{terms}");
            assert!(privacy.contains("GDPR"), "{privacy}");
            assert!(privacy.contains("72"), "{privacy}");
        }
    }

    #[test]
    fn operator_placeholders_are_visible_until_completed() {
        let mut config = Config::default();
        let text = document_text(&config, LegalDocument::Terms, LegalLanguage::Czech);
        assert!(text.contains("[DOPLNIT:"), "{text}");
        config.public_operator_name = "Example Operator".to_owned();
        config.public_operator_contact = "operator@example.test".to_owned();
        config.public_operator_jurisdiction = "Czechia".to_owned();
        let text = document_text(&config, LegalDocument::Privacy, LegalLanguage::English);
        assert!(text.contains("Example Operator"), "{text}");
        assert!(text.contains("operator@example.test"), "{text}");
        assert!(text.contains("Czechia"), "{text}");
        assert!(!text.contains("[COMPLETE:"), "{text}");
    }
}
