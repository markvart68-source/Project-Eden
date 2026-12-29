//! Prohlížeč herních dat: vyhledávání ve slovnících
//! z DLC dat (budovy, postavy, joby, questy, měny) podle
//! ID i názvu. Jen čtení statických tabulek. Budovy,
//! dekorace a postavy mají navíc náhled sprite přes town
//! viewer pipeline (dodané sprity, přímé DLC, schematický
//! fallback); zdroj doplní handler podle aktuálního DLC.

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
    /// Budova je dekorace (podle BSv2 slovníku spritů).
    pub decoration: bool,
    /// Zdroj náhledu: "assets" (dodaný sprite), "dlc"
    /// (přímo z DLC), "dlc-indexing" (indexace běží),
    /// "schematic" (sprite chybí) nebo "none" (kategorie
    /// náhled nemá). Základní hodnotu nastaví vyhledávání,
    /// skutečný zdroj doplní handler.
    pub sprite_source: &'static str,
    /// Náhled je hned k dispozici (assets/dlc); UI pak
    /// líně načte obrázek z `…/api/gamedata/sprite`.
    pub has_sprite: bool,
}

/// Základ názvu sprite postavy z interního názvu: malá
/// písmena bez nealfanumerických znaků (`CBGuy` -> `cbguy`).
/// V DLC se pak hledá přesně tenhle základ a jeho varianty
/// (`homer`, `homeridle`, `homer_idle`, …).
pub fn character_sprite_stem(internal_name: &str) -> String {
    internal_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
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
                decoration: crate::sprite_names::sprite_name(*id)
                    .is_some_and(|sprite| sprite.decoration),
                sprite_source: "schematic",
                has_sprite: false,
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
                decoration: false,
                sprite_source: "schematic",
                has_sprite: false,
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
                decoration: false,
                sprite_source: "none",
                has_sprite: false,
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
                decoration: false,
                sprite_source: "none",
                has_sprite: false,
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
                decoration: false,
                sprite_source: "none",
                has_sprite: false,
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
        // Náhledy: budovy/postavy schematický základ, ostatní
        // kategorie bez náhledu; dekorace podle BSv2 slovníku.
        let (results, _) = search(Category::Buildings, "lemon tree", 0, 5);
        let lemon = results.iter().find(|entry| entry.id == 29).unwrap();
        assert!(lemon.decoration);
        assert_eq!(lemon.sprite_source, "schematic");
        assert!(!lemon.has_sprite);
        let (results, _) = search(Category::Currencies, "105000", 0, 5);
        assert_eq!(results[0].sprite_source, "none");
        assert_eq!(character_sprite_stem("CBGuy"), "cbguy");
        assert_eq!(character_sprite_stem("Mr. Burns"), "mrburns");
    }
}
