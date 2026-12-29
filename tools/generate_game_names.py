#!/usr/bin/env python3
"""Generate src/game_names.rs from DLC gamescript XML files.

Reads only text from gamescript XML files (Project-Springfield-DLC,
MIT licensed) and extracts ``id`` -> ``name`` definitions for
buildings/decorations, characters, jobs and quests into static Rust
tables. Nothing from the DLC directory is executed or imported.

Sources per category (MasterList ``<DataID>`` entries plus the
definition tags themselves):

- buildings:  ``*_buildings*.xml``, ``*_decorations*.xml``,
  ``buildings.xml``, ``decorations.xml`` (``<Building>``), plus
  prize-track buildings in ``*_specialevents.xml``
- characters: ``*_characters*.xml``, ``characters.xml``,
  ``promocharacters.xml`` (``<Character>``)
- jobs:       ``*_jobs*.xml``, ``jobs.xml`` (``<Job>``), plus ``<Job>``
  income jobs nested in building/decoration/special-event files
  and ``farms.xml``
- quests:     ``*_quests*.xml``, ``quests_*.xml``,
  ``*_questlotquests*.xml``, ``feats.xml`` (``<Quest>``)

Usage:
    python3 tools/generate_game_names.py <gamescripts-dir> \
        [--output src/game_names.rs] \
        [--source-commit d78e8af] [--generated-date 2026-12-29]

Conflicts (same id, different name) are reported on stderr; the most
frequent name wins, ties break lexicographically, so the output is
deterministic.
"""

import argparse
import datetime
import html
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generate_currency_names import pretty_name, rust_str  # noqa: E402

ATTR_RE = re.compile(r'(\w+)\s*=\s*"([^"]*)"')
DATAID_RE = re.compile(r"<DataID\b[^>]*?/?>", re.DOTALL)

# category -> (own file patterns, definition tag, extra files that
# only contribute definition tags, not MasterList DataIDs)
CATEGORIES = {
    "buildings": (
        [
            "*_buildings.xml",
            "*_buildings_pt*.xml",
            "*_decorations.xml",
            "*_decorations_pt*.xml",
            "buildings.xml",
            "decorations.xml",
        ],
        "Building",
        # Prize-track buildings defined inside special-event files;
        # their MasterList DataIDs are special events, not buildings.
        ["*_specialevents.xml"],
    ),
    "characters": (
        [
            "*_characters.xml",
            "*_characters_pt*.xml",
            "characters.xml",
            "promocharacters.xml",
        ],
        "Character",
        ["*_specialevents.xml"],
    ),
    "jobs": (
        ["*_jobs.xml", "*_jobs_pt*.xml", "jobs.xml"],
        "Job",
        [
            "*_buildings.xml",
            "*_buildings_pt*.xml",
            "*_decorations.xml",
            "*_decorations_pt*.xml",
            "buildings.xml",
            "decorations.xml",
            "*_specialevents.xml",
            "farms.xml",
        ],
    ),
    "quests": (
        [
            "*_quests.xml",
            "*_quests_*.xml",
            "quests_*.xml",
            "*_questlotquests*.xml",
            "feats.xml",
        ],
        "Quest",
        [],
    ),
}


def _collect(files, tag_re, include_dataid, names):
    definitions = 0
    skipped = 0
    for path in files:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
        tags = tag_re.findall(text)
        if include_dataid:
            tags += DATAID_RE.findall(text)
        for tag in tags:
            attrs = {k: html.unescape(v) for k, v in ATTR_RE.findall(tag)}
            raw_id = attrs.get("id", "").strip()
            name = attrs.get("name", "").strip()
            if not raw_id.isdigit() or not name:
                skipped += 1
                continue
            definitions += 1
            names[int(raw_id)][name] += 1
    return definitions, skipped


def extract_category(gamescripts: Path, category: str):
    """Return (entries, conflicts, stats) for one category.

    entries: dict id -> internal name
    conflicts: dict id -> Counter of names seen
    """
    patterns, tag, extra_patterns = CATEGORIES[category]
    own_files = sorted({p for pat in patterns for p in gamescripts.glob(pat)})
    extra_files = sorted(
        {p for pat in extra_patterns for p in gamescripts.glob(pat)} - set(own_files)
    )
    tag_re = re.compile(r"<%s\b[^>]*?/?>" % tag, re.DOTALL)
    names = defaultdict(Counter)
    definitions, skipped = _collect(own_files, tag_re, True, names)
    extra_defs, extra_skipped = _collect(extra_files, tag_re, False, names)
    entries = {}
    conflicts = {}
    for entry_id, counter in names.items():
        # Most frequent name wins; ties break lexicographically.
        entries[entry_id] = sorted(counter.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
        if len(counter) > 1:
            conflicts[entry_id] = counter
    stats = {
        "files": len(own_files) + len(extra_files),
        "definitions": definitions + extra_defs,
        "skipped": skipped + extra_skipped,
    }
    return entries, conflicts, stats


def extract(gamescripts: Path):
    """Return ({category: entries}, {category: conflicts}, {category: stats})."""
    all_entries, all_conflicts, all_stats = {}, {}, {}
    for category in CATEGORIES:
        entries, conflicts, stats = extract_category(gamescripts, category)
        all_entries[category] = entries
        all_conflicts[category] = conflicts
        all_stats[category] = stats
    return all_entries, all_conflicts, all_stats


TABLES = [
    ("buildings", "BUILDING_NAMES", "building_name", "budov a dekorací",
     "`BuildingData.building`"),
    ("characters", "CHARACTER_NAMES", "character_name", "postav",
     "`CharacterData.character`"),
    ("jobs", "JOB_NAMES", "job_name", "jobů", "`JobData.job`"),
    ("quests", "QUEST_NAMES", "quest_name", "questů", "`QuestData.questID`"),
]


def render(all_entries, source_commit: str, generated_date: str) -> str:
    lines = [
        "//! Názvy budov, postav, jobů a questů podle ID.",
        "//!",
        "//! GENEROVANÝ SOUBOR – needituj ručně. Generátor:",
        "//! `tools/generate_game_names.py`.",
        "//! Zdroj: Project-Springfield/Project-Springfield-DLC",
        f"//! (commit {source_commit}), soubory",
        "//! `Main/gamescripts/*_buildings.xml`, `*_decorations.xml`,",
        "//! `*_characters.xml`, `*_jobs.xml`, `*_quests.xml` a základní",
        "//! `buildings.xml`/`decorations.xml`/`characters.xml`/`jobs.xml`,",
        "//! licence MIT.",
        f"//! Vygenerováno: {generated_date}.",
        "//!",
        "//! Tabulky jsou kompaktní statická pole (id, název, interní",
        "//! název) seřazená podle id; vyhledávání je binární, bez",
        "//! nové závislosti a bez parsování za běhu.",
        "",
        "/// Jeden známý záznam ze slovníku názvů.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct GameName {",
        "    /// ID typu v datech města.",
        "    pub id: u32,",
        "    /// Lidsky čitelný název pro UI.",
        "    pub name: &'static str,",
        "    /// Původní interní název z DLC dat.",
        "    pub internal_name: &'static str,",
        "}",
        "",
        "type NameTable = &'static [(u32, &'static str, &'static str)];",
        "",
        "fn lookup(table: NameTable, id: u32) -> Option<GameName> {",
        "    table",
        "        .binary_search_by_key(&id, |entry| entry.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let (id, name, internal_name) = table[index];",
        "            GameName {",
        "                id,",
        "                name,",
        "                internal_name,",
        "            }",
        "        })",
        "}",
    ]
    for category, table, func, label, field in TABLES:
        entries = all_entries[category]
        lines += [
            "",
            f"/// Slovník {label} seřazený podle id ({len(entries)} záznamů).",
            "#[rustfmt::skip]",
            f"pub static {table}: NameTable = &[",
        ]
        for entry_id in sorted(entries):
            internal = entries[entry_id]
            lines.append(
                "    (%d, %s, %s),"
                % (entry_id, rust_str(pretty_name(internal)), rust_str(internal))
            )
        lines += [
            "];",
            "",
            f"/// Najde název podle id ({field}); `None` pro neznámé id.",
            f"pub fn {func}(id: u32) -> Option<GameName> {{",
            f"    lookup({table}, id)",
            "}",
        ]
    lines += [
        "",
        "#[cfg(test)]",
        "mod tests {",
        "    use super::*;",
        "",
        "    #[test]",
        "    fn known_game_names() {",
        "        assert_eq!(building_name(1).unwrap().name, \"Simpson Home\");",
        "        assert_eq!(building_name(1002).unwrap().name, \"Chain Fence\");",
        "        assert_eq!(character_name(3).unwrap().name, \"Homer\");",
        "        assert_eq!(character_name(1).unwrap().name, \"Bart\");",
        "        assert_eq!(job_name(1006).unwrap().name, \"Income Tax 0\");",
        "        assert_eq!(quest_name(48014).unwrap().name, \"Mutate Listener\");",
        "    }",
        "",
        "    #[test]",
        "    fn unknown_ids_have_no_name() {",
        "        assert!(building_name(999_999_999).is_none());",
        "        assert!(character_name(999_999_999).is_none());",
        "        assert!(job_name(999_999_999).is_none());",
        "        assert!(quest_name(999_999_999).is_none());",
        "    }",
        "",
        "    #[test]",
        "    fn dictionaries_are_sorted_unique_and_large() {",
        "        for (table, min_len) in [",
        "            (BUILDING_NAMES, 3_000),",
        "            (CHARACTER_NAMES, 900),",
        "            (JOB_NAMES, 15_000),",
        "            (QUEST_NAMES, 10_000),",
        "        ] {",
        "            assert!(table.len() > min_len, \"{} <= {min_len}\", table.len());",
        "            for pair in table.windows(2) {",
        "                assert!(pair[0].0 < pair[1].0);",
        "            }",
        "        }",
        "    }",
        "}",
        "",
    ]
    return "\n".join(lines)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gamescripts", type=Path, help="DLC gamescripts directory")
    parser.add_argument("--output", type=Path, default=Path("src/game_names.rs"))
    parser.add_argument("--source-commit", default="d78e8af")
    parser.add_argument(
        "--generated-date", default=datetime.date.today().isoformat()
    )
    args = parser.parse_args(argv)
    if not args.gamescripts.is_dir():
        print(f"Adresář neexistuje: {args.gamescripts}", file=sys.stderr)
        return 2
    all_entries, all_conflicts, all_stats = extract(args.gamescripts)
    if not any(all_entries.values()):
        print("Nenalezeny žádné definice názvů.", file=sys.stderr)
        return 1
    for category in CATEGORIES:
        entries = all_entries[category]
        conflicts = all_conflicts[category]
        stats = all_stats[category]
        for entry_id in sorted(conflicts):
            variants = ", ".join(
                f"{name}×{count}" for name, count in sorted(conflicts[entry_id].items())
            )
            print(
                f"konflikt {category} id {entry_id}: {variants} -> {entries[entry_id]}",
                file=sys.stderr,
            )
        print(
            f"{category}: {stats['files']} souborů, {stats['definitions']} definic, "
            f"{len(entries)} názvů, {len(conflicts)} konfliktů, "
            f"{stats['skipped']} přeskočeno"
        )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        render(all_entries, args.source_commit, args.generated_date), encoding="utf-8"
    )
    print(f"-> {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
