//! Prohlížeč herních dat: vyhledávání ve slovnících
//! z DLC dat (budovy, postavy, joby, questy, měny) podle
//! ID i názvu. Jen čtení statických tabulek.

use serde::Serialize;

/// Kategorie prohlížeče.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    All,
    Buildings,
    Characters,
    Jobs,
    Quests,
    Currencies,
}

impl Category {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "all" | "" => Some(Category::All),
            "buildings" => Some(Category::Buildings),
            "characters" => Some(Category::Characters),
            "jobs" => Some(Category::Jobs),
            "quests" => Some(Category::Quests),
            "currencies" => Some(Category::Currencies),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Category::All => "all",
            Category::Buildings => "buildings",
            Category::Characters => "characters",
            Category::Jobs => "jobs",
            Category::Quests => "quests",
            Category::Currencies => "currencies",
        }
    }
}

/// Jeden výsledek vyhledávání.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserEntry {
    pub category: &'static str,
    pub id: u32,
    pub name: &'static str,
    pub internal_name: &'static str,
    pub deprecated: bool,
}

/// Normalizace pro vyhledávání: malá písmena, bez diakritiky
/// a bez nealfanumerických znaků (Simpson-House ~ simpsonhouse).
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let mapped = match ch {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'č' | 'ć' | 'Č' | 'Ć' => 'c',
            'ď' | 'Ď' => 'd',
            'é' | 'ě' | 'è' | 'ë' | 'É' | 'Ě' | 'È' | 'Ë' => 'e',
            'í' | 'ì' | 'Í' | 'Ì' => 'i',
            'ň' | 'ń' | 'Ň' | 'Ń' => 'n',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ř' | 'Ř' => 'r',
            'š' | 'ś' | 'Š' | 'Ś' => 's',
            'ť' | 'Ť' => 't',
            'ú' | 'ů' | 'ù' | 'ü' | 'Ú' | 'Ů' | 'Ù' | 'Ü' => 'u',
            'ý' | 'ÿ' | 'Ý' => 'y',
            'ž' | 'ź' | 'ż' | 'Ž' | 'Ź' | 'Ż' => 'z',
            'ß' => 's',
            other => other,
        };
        if mapped.is_alphanumeric() {
            out.extend(mapped.to_lowercase());
        }
    }
    out
}

fn matches(query: &str, id: u32, name: &str, internal_name: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if query.chars().all(|c| c.is_ascii_digit()) {
        return id.to_string().starts_with(query);
    }
    let needle = normalize(query);
    !needle.is_empty()
        && (normalize(name).contains(&needle) || normalize(internal_name).contains(&needle))
}

/// Vyhledá záznamy; vrací (stránka výsledků, celkový počet).
/// `limit` se ořízne na 1..=200.
pub fn search(
    category: Category,
    query: &str,
    offset: usize,
    limit: usize,
) -> (Vec<BrowserEntry>, usize) {
    let limit = limit.clamp(1, 200);
    let query = query.trim();
    let mut results = Vec::new();
    let mut total = 0usize;
    let mut consider = |entry: BrowserEntry| {
        if matches(query, entry.id, entry.name, entry.internal_name) {
            if total >= offset && results.len() < limit {
                results.push(entry);
            }
            total += 1;
        }
    };
    if matches!(category, Category::All | Category::Buildings) {
        for (id, name, internal, deprecated) in crate::game_names::BUILDING_NAMES {
            consider(BrowserEntry {
                category: "buildings",
                id: *id,
                name,
                internal_name: internal,
                deprecated: *deprecated,
            });
        }
    }
    if matches!(category, Category::All | Category::Characters) {
        for (id, name, internal, deprecated) in crate::game_names::CHARACTER_NAMES {
            consider(BrowserEntry {
                category: "characters",
                id: *id,
                name,
                internal_name: internal,
                deprecated: *deprecated,
            });
        }
    }
    if matches!(category, Category::All | Category::Jobs) {
        for (id, name, internal, deprecated) in crate::game_names::JOB_NAMES {
            consider(BrowserEntry {
                category: "jobs",
                id: *id,
                name,
                internal_name: internal,
                deprecated: *deprecated,
            });
        }
    }
    if matches!(category, Category::All | Category::Quests) {
        for (id, name, internal, deprecated) in crate::game_names::QUEST_NAMES {
            consider(BrowserEntry {
                category: "quests",
                id: *id,
                name,
                internal_name: internal,
                deprecated: *deprecated,
            });
        }
    }
    if matches!(category, Category::All | Category::Currencies) {
        for entry in crate::currency_names::CURRENCY_NAMES {
            consider(BrowserEntry {
                category: "currencies",
                id: entry.spendable_type,
                name: entry.name,
                internal_name: entry.internal_name,
                deprecated: entry.deprecated,
            });
        }
    }
    (results, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_by_name_id_and_diacritics() {
        let (results, total) = search(Category::Buildings, "simpson house", 0, 10);
        assert!(total >= 1);
        assert!(results.iter().any(|entry| entry.id == 1));
        let (results, _) = search(Category::Currencies, "105000", 0, 10);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Real Estate Value");
        let (results, total) = search(Category::Characters, "homer", 0, 5);
        assert!(total > 5);
        assert_eq!(results.len(), 5);
        // Stránkování: druhá stránka se nepřekrývá s první.
        let (page2, _) = search(Category::Characters, "homer", 5, 5);
        assert!(page2.iter().all(|entry| !results.contains(entry)));
        assert_eq!(normalize("Příliš žluťoučký"), "priliszlutoucky");
        let (_, total) = search(Category::All, "zzzqqq", 0, 10);
        assert_eq!(total, 0);
    }
}
