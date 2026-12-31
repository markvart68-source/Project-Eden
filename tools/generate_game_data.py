#!/usr/bin/env python3
"""Generate src/game_data.rs (details + event catalog) from DLC XML.

Reads only text from gamescript XML files (Project-Springfield-DLC,
MIT licensed) and extracts compact factual details for the game
data browser and historical event presets:

- building details: cost (money/donuts), sell values, unique,
  build time, required level, source file (event)
- character details: set, unlock XP, source file
- job details: duration, rewards, character, location, source
- quest details: character, tags, source file
- event catalog: name, start/end and act starts from
  ``*_gameconfig.xml`` date attributes, enriched from the
  other per-event sources (``*_dates.xml`` date names,
  ``*_specialevents.xml`` special events,
  ``*_menuconfig.xml`` presence, ``*_notifications.xml``
  notifications). Start/end semantics are an estimate
  derived from those files, not a guarantee of how the
  client behaves at that lobbyTime.

Nothing from the DLC directory is executed or imported; XML is
parsed as data with ElementTree. Unknown/unparseable values are
stored as -1 / empty.

Usage:
    python3 tools/generate_game_data.py <gamescripts-dir> \
        [--output src/game_data.rs] \
        [--source-commit d78e8af] [--generated-date 2026-12-29]
"""

import argparse
import datetime
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generate_currency_names import pretty_name, rust_str  # noqa: E402

BUILDING_FILES = [
    "*_buildings.xml", "*_buildings_pt*.xml",
    "*_decorations.xml", "*_decorations_pt*.xml",
    "buildings.xml", "decorations.xml", "*_specialevents.xml",
]
CHARACTER_FILES = [
    "*_characters.xml", "*_characters_pt*.xml",
    "characters.xml", "promocharacters.xml", "*_specialevents.xml",
]
JOB_FILES = [
    "*_jobs.xml", "*_jobs_pt*.xml", "jobs.xml",
    "*_buildings.xml", "*_buildings_pt*.xml",
    "*_decorations.xml", "*_decorations_pt*.xml",
    "buildings.xml", "decorations.xml", "*_specialevents.xml",
    "farms.xml",
]
QUEST_FILES = [
    "*_quests.xml", "*_quests_*.xml", "quests_*.xml",
    "*_questlotquests*.xml", "feats.xml",
]


def parse_xml(path: Path):
    try:
        return ET.fromstring(path.read_bytes())
    except ET.ParseError:
        return None


def files_for(gamescripts: Path, patterns):
    return sorted({p for pat in patterns for p in gamescripts.glob(pat)})


def source_of(path: Path) -> str:
    """Event/source prefix of a gamescript file name."""
    stem = path.stem
    for suffix in ("_buildings", "_decorations", "_characters",
                   "_jobs", "_quests", "_specialevents", "_gameconfig"):
        if stem.endswith(suffix):
            return stem[: -len(suffix)]
    return stem


def int_or(value, default=-1):
    try:
        return int(str(value).strip())
    except (TypeError, ValueError):
        return default


def duration_secs(value):
    """'6' -> 6, '4h' -> 14400, '30m' -> 1800, '2d' -> 172800."""
    if value is None:
        return -1
    text = str(value).strip().lower()
    match = re.fullmatch(r"(\d+(?:\.\d+)?)\s*([smhd]?)", text)
    if not match:
        return -1
    amount = float(match.group(1))
    factor = {"": 1, "s": 1, "m": 60, "h": 3600, "d": 86400}[match.group(2)]
    return int(amount * factor)


def child(elem, tag):
    for node in elem:
        if node.tag == tag:
            return node
    return None


def extract_buildings(gamescripts: Path):
    details = {}
    for path in files_for(gamescripts, BUILDING_FILES):
        root = parse_xml(path)
        if root is None:
            continue
        for elem in root.iter("Building"):
            building_id = int_or(elem.get("id"))
            if building_id < 0 or not elem.get("name"):
                continue
            cost = child(elem, "Cost")
            sell = child(elem, "Sell")
            unique = child(elem, "Unique")
            build_time = child(elem, "BuildTime")
            level = -1
            requirements = child(elem, "Requirements")
            if requirements is not None:
                for req in requirements.iter("Requirement"):
                    if req.get("type") == "level":
                        level = int_or(req.get("level"))
            sell_money = -1
            if sell is not None:
                try:
                    # Sell money is a fraction of cost (0.25) or
                    # an absolute amount in some definitions.
                    sell_money = round(float(sell.get("money")) * 100)
                except (TypeError, ValueError):
                    sell_money = -1
            entry = {
                "cost_money": int_or(cost.get("money")) if cost is not None else -1,
                "cost_donuts": int_or(cost.get("donuts")) if cost is not None else -1,
                "sell_money_pct": sell_money,
                "sell_donuts": int_or(sell.get("donuts")) if sell is not None else -1,
                "sell_allowed": (
                    sell is None or sell.get("allowed", "true") != "false"
                ),
                "unique": unique is not None and unique.get("value") == "true",
                "build_time": duration_secs(
                    build_time.get("time") if build_time is not None else None
                ),
                "level": level,
                "source": source_of(path),
            }
            # Prefer the entry with the most known facts.
            score = sum(1 for v in entry.values() if v not in (-1, "", False))
            if building_id not in details or score > details[building_id][0]:
                details[building_id] = (score, entry)
    return {bid: entry for bid, (_, entry) in details.items()}


def extract_characters(gamescripts: Path):
    details = {}
    for path in files_for(gamescripts, CHARACTER_FILES):
        root = parse_xml(path)
        if root is None:
            continue
        for elem in root.iter("Character"):
            character_id = int_or(elem.get("id"))
            if character_id < 0 or not elem.get("name"):
                continue
            set_elem = child(elem, "Set")
            entry = {
                "set": set_elem.get("name", "") if set_elem is not None else "",
                "unlock_xp": int_or(elem.get("unlockXP")),
                "source": source_of(path),
            }
            score = sum(1 for v in entry.values() if v not in (-1, ""))
            if character_id not in details or score > details[character_id][0]:
                details[character_id] = (score, entry)
    return {cid: entry for cid, (_, entry) in details.items()}


def extract_jobs(gamescripts: Path):
    details = {}
    for path in files_for(gamescripts, JOB_FILES):
        root = parse_xml(path)
        if root is None:
            continue
        for elem in root.iter("Job"):
            job_id = int_or(elem.get("id"))
            if job_id < 0 or not elem.get("name"):
                continue
            reward = child(elem, "Reward")
            character = child(elem, "Character")
            location = child(elem, "Location")
            entry = {
                "time": duration_secs(elem.get("time")),
                "reward_money": int_or(reward.get("money")) if reward is not None else -1,
                "reward_xp": int_or(reward.get("xp")) if reward is not None else -1,
                "reward_donuts": int_or(reward.get("donuts")) if reward is not None else -1,
                "character": character.get("name", "") if character is not None else "",
                "location": location.get("name", "") if location is not None else "",
                "source": source_of(path),
            }
            score = sum(1 for v in entry.values() if v not in (-1, ""))
            if job_id not in details or score > details[job_id][0]:
                details[job_id] = (score, entry)
    return {jid: entry for jid, (_, entry) in details.items()}


def extract_quests(gamescripts: Path):
    details = {}
    for path in files_for(gamescripts, QUEST_FILES):
        root = parse_xml(path)
        if root is None:
            continue
        for elem in root.iter("Quest"):
            quest_id = int_or(elem.get("id"))
            if quest_id < 0 or not elem.get("name"):
                continue
            entry = {
                "character": elem.get("character", ""),
                "tags": elem.get("tags", ""),
                "source": source_of(path),
            }
            score = sum(1 for v in entry.values() if v)
            if quest_id not in details or score > details[quest_id][0]:
                details[quest_id] = (score, entry)
    return {qid: entry for qid, (_, entry) in details.items()}


DATE_VALUE_RE = re.compile(r"^(\d{4})-(\d{2})-(\d{2})[ T](\d{1,2}):(\d{2})")


def parse_date(value):
    match = DATE_VALUE_RE.match(str(value or "").strip())
    if not match:
        return None
    year, month, day, hour, minute = (int(part) for part in match.groups())
    try:
        moment = datetime.datetime(
            year, month, day, hour, minute, tzinfo=datetime.timezone.utc
        )
    except ValueError:
        return None
    return int(moment.timestamp())


def event_sources(gamescripts: Path, key: str):
    """Per-event source files beyond gameconfig.

    Returns which of dates/specialevents/menuconfig/
    notifications exist for the event key plus counts
    (date names, special events, notifications). Only
    file names and element counts are read; semantics
    stay an estimate for the preset catalog.
    """
    sources = ["gameconfig"]
    date_count = 0
    dates_path = gamescripts / f"{key}_dates.xml"
    if dates_path.exists():
        sources.append("dates")
        root = parse_xml(dates_path)
        if root is not None:
            date_count = sum(1 for _ in root.iter("Date"))
    special_event_count = 0
    special_path = gamescripts / f"{key}_specialevents.xml"
    if special_path.exists():
        sources.append("specialevents")
        root = parse_xml(special_path)
        if root is not None:
            special_event_count = sum(
                1 for _ in root.iter("SpecialEvent"))
    has_menu_config = (gamescripts / f"{key}_menuconfig.xml").exists()
    if has_menu_config:
        sources.append("menuconfig")
    notification_count = 0
    notifications_path = gamescripts / f"{key}_notifications.xml"
    if notifications_path.exists():
        sources.append("notifications")
        root = parse_xml(notifications_path)
        if root is not None:
            notification_count = sum(
                1 for _ in root.iter("Notification"))
    return {
        "sources": sources,
        "date_count": date_count,
        "special_event_count": special_event_count,
        "has_menu_config": has_menu_config,
        "notification_count": notification_count,
    }


def extract_events(gamescripts: Path):
    """Historical events from *_gameconfig.xml date attributes."""
    events = []
    for path in sorted(gamescripts.glob("*_gameconfig.xml")):
        root = parse_xml(path)
        if root is None:
            continue
        dates = {}
        for elem in root.iter("Attribute"):
            name = elem.get("name", "")
            moment = parse_date(elem.get("value"))
            if name and moment is not None:
                dates.setdefault(name, moment)
        if not dates:
            continue
        # Event prefix = most common prefix before the first '_'
        # among *_Start / *_StartDate attributes.
        starts = {
            name: moment
            for name, moment in dates.items()
            if re.search(r"_(Start|StartDate)$", name)
            and "_MERCH_" not in name
            and "Early" not in name
        }
        if not starts:
            continue
        # Main start: prefix with the most dates under it
        # (the event itself, not a sub-promo like Maggie in
        # xmas2015); ties break by shorter name.
        def prefix_score(name):
            candidate = re.sub(r"_(Start|StartDate)$", "", name)
            count = sum(
                1 for date_name in dates
                if date_name.startswith(candidate + "_")
            )
            return (-count, len(name), name)

        start_name = min(starts, key=prefix_score)
        prefix = re.sub(r"_(Start|StartDate)$", "", start_name)
        start = starts[start_name]
        end = None
        for suffix in ("_End", "_EndDate", "_Kill", "_KillDate"):
            candidate = dates.get(prefix + suffix)
            if candidate is not None and candidate > start:
                end = candidate
                break
        if end is None:
            # Some source dates are inconsistent (end before
            # start); fall back to a two-week window.
            end = start + 14 * 86400
        acts = []
        for name, moment in sorted(dates.items()):
            match = re.fullmatch(
                re.escape(prefix) + r"_(Act\w+?)(Start|_Start)?", name
            )
            if match and start <= moment <= end:
                acts.append((pretty_name(match.group(1)), moment))
        acts = sorted(set(acts), key=lambda item: item[1])
        key = source_of(path)
        events.append({
            "key": key,
            # No year in the name: DLC dates for old events are
            # shifted (XMASFifteen starts in 2014 game time),
            # the preset dates themselves are what matters.
            "name": pretty_name(prefix),
            "internal": prefix,
            "start": start,
            "end": end,
            "acts": acts,
            **event_sources(gamescripts, key),
        })
    events.sort(key=lambda event: event["start"])
    return events


def render(buildings, characters, jobs, quests, events,
           source_commit, generated_date):
    lines = [
        "//! Detaily herních dat a katalog historických eventů",
        "//! z DLC dat (pro prohlížeč herních dat a předvolby",
        "//! plánování eventů).",
        "//!",
        "//! GENEROVANÝ SOUBOR – needituj ručně. Generátor:",
        "//! `tools/generate_game_data.py`.",
        "//! Zdroj: Project-Springfield/Project-Springfield-DLC",
        f"//! (commit {source_commit}), `Main/gamescripts/*.xml`,",
        "//! licence MIT. Neznámé hodnoty jsou -1 / prázdné.",
        f"//! Vygenerováno: {generated_date}.",
        "",
        "/// Detaily budovy/dekorace (cena, prodej, unikátnost…).",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct BuildingDetail {",
        "    pub id: u32,",
        "    pub cost_money: i64,",
        "    pub cost_donuts: i64,",
        "    /// Prodejní cena v % kupní ceny (money), -1 = neznámá.",
        "    pub sell_money_pct: i64,",
        "    pub sell_donuts: i64,",
        "    pub sell_allowed: bool,",
        "    pub unique: bool,",
        "    /// Doba stavby v sekundách, -1 = neznámá.",
        "    pub build_time_secs: i64,",
        "    /// Požadovaný level, -1 = bez požadavku/neznámý.",
        "    pub required_level: i64,",
        "    /// Zdrojový soubor/event v DLC datech.",
        "    pub source: &'static str,",
        "}",
        "",
        "/// Detaily postavy.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct CharacterDetail {",
        "    pub id: u32,",
        "    pub set: &'static str,",
        "    pub unlock_xp: i64,",
        "    pub source: &'static str,",
        "}",
        "",
        "/// Detaily jobu (doba, odměny, postava, lokace).",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct JobDetail {",
        "    pub id: u32,",
        "    pub time_secs: i64,",
        "    pub reward_money: i64,",
        "    pub reward_xp: i64,",
        "    pub reward_donuts: i64,",
        "    pub character: &'static str,",
        "    pub location: &'static str,",
        "    pub source: &'static str,",
        "}",
        "",
        "/// Detaily questu.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct QuestDetail {",
        "    pub id: u32,",
        "    pub character: &'static str,",
        "    pub tags: &'static str,",
        "    pub source: &'static str,",
        "}",
        "",
        "/// Historický event z DLC dat (předvolba plánování).",
        "/// Začátek/konec/akty jsou odhad z více zdrojů",
        "/// (gameconfig, dates, specialevents, menuconfig,",
        "/// notifications), ne záruka chování klienta.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct EventPreset {",
        "    pub key: &'static str,",
        "    pub name: &'static str,",
        "    pub internal_name: &'static str,",
        "    /// Začátek eventu (unix sekundy, herní čas lobbyTime).",
        "    pub start: i64,",
        "    /// Konec eventu (unix sekundy).",
        "    pub end: i64,",
        "    /// Akty: (název, začátek unix sekundy).",
        "    pub acts: &'static [(&'static str, i64)],",
        "    /// Zdroje, ze kterých preset vznikl (odhad).",
        "    pub sources: &'static [&'static str],",
        "    /// Počet pojmenovaných dat v *_dates.xml.",
        "    pub date_count: i64,",
        "    /// Počet SpecialEvent v *_specialevents.xml.",
        "    pub special_event_count: i64,",
        "    /// Existuje *_menuconfig.xml eventu.",
        "    pub has_menu_config: bool,",
        "    /// Počet Notification v *_notifications.xml.",
        "    pub notification_count: i64,",
        "}",
        "",
    ]

    def table(name, rows):
        lines.append("#[rustfmt::skip]")
        lines.append(f"pub static {name} = &[")
        lines.extend(rows)
        lines.append("];")
        lines.append("")

    # Kompaktní tuply místo struct literálů (velikost souboru
    # i snapshot pushe); lookup funkce skládají structy.
    lines += [
        "type BuildingRow = (u32, i64, i64, i64, i64, bool, bool, i64, i64, &'static str);",
        "type CharacterRow = (u32, &'static str, i64, &'static str);",
        "type JobRow = (",
        "    u32,",
        "    i64,",
        "    i64,",
        "    i64,",
        "    i64,",
        "    &'static str,",
        "    &'static str,",
        "    &'static str,",
        ");",
        "type QuestRow = (u32, &'static str, &'static str, &'static str);",
        "",
    ]
    table("BUILDING_DETAILS: &[BuildingRow]", [
        "    (%d,%d,%d,%d,%d,%s,%s,%d,%d,%s),"
        % (bid, e["cost_money"], e["cost_donuts"], e["sell_money_pct"],
           e["sell_donuts"], str(e["sell_allowed"]).lower(),
           str(e["unique"]).lower(), e["build_time"], e["level"],
           rust_str(e["source"]))
        for bid, e in sorted(buildings.items())
    ])
    table("CHARACTER_DETAILS: &[CharacterRow]", [
        "    (%d,%s,%d,%s),"
        % (cid, rust_str(e["set"]), e["unlock_xp"], rust_str(e["source"]))
        for cid, e in sorted(characters.items())
    ])
    table("JOB_DETAILS: &[JobRow]", [
        "    (%d,%d,%d,%d,%d,%s,%s,%s),"
        % (jid, e["time"], e["reward_money"], e["reward_xp"],
           e["reward_donuts"], rust_str(e["character"]),
           rust_str(e["location"]), rust_str(e["source"]))
        for jid, e in sorted(jobs.items())
    ])
    table("QUEST_DETAILS: &[QuestRow]", [
        "    (%d,%s,%s,%s),"
        % (qid, rust_str(e["character"]), rust_str(e["tags"]),
           rust_str(e["source"]))
        for qid, e in sorted(quests.items())
    ])
    event_rows = []
    for event in events:
        acts = ", ".join(
            "(%s, %d)" % (rust_str(name), moment)
            for name, moment in event["acts"]
        )
        sources = ", ".join(
            rust_str(source) for source in event.get("sources", ["gameconfig"]))
        event_rows.append(
            "    EventPreset { key: %s, name: %s, internal_name: %s, "
            "start: %d, end: %d, acts: &[%s], sources: &[%s], "
            "date_count: %d, special_event_count: %d, "
            "has_menu_config: %s, notification_count: %d },"
            % (rust_str(event["key"]), rust_str(event["name"]),
               rust_str(event["internal"]), event["start"], event["end"],
               acts, sources, event.get("date_count", 0),
               event.get("special_event_count", 0),
               str(event.get("has_menu_config", False)).lower(),
               event.get("notification_count", 0))
        )
    table("EVENT_PRESETS: &[EventPreset]", event_rows)

    lines += [
        "pub fn building_detail(id: u32) -> Option<BuildingDetail> {",
        "    BUILDING_DETAILS",
        "        .binary_search_by_key(&id, |entry| entry.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let e = BUILDING_DETAILS[index];",
        "            BuildingDetail {",
        "                id: e.0,",
        "                cost_money: e.1,",
        "                cost_donuts: e.2,",
        "                sell_money_pct: e.3,",
        "                sell_donuts: e.4,",
        "                sell_allowed: e.5,",
        "                unique: e.6,",
        "                build_time_secs: e.7,",
        "                required_level: e.8,",
        "                source: e.9,",
        "            }",
        "        })",
        "}",
        "",
        "pub fn character_detail(id: u32) -> Option<CharacterDetail> {",
        "    CHARACTER_DETAILS",
        "        .binary_search_by_key(&id, |entry| entry.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let e = CHARACTER_DETAILS[index];",
        "            CharacterDetail {",
        "                id: e.0,",
        "                set: e.1,",
        "                unlock_xp: e.2,",
        "                source: e.3,",
        "            }",
        "        })",
        "}",
        "",
        "pub fn job_detail(id: u32) -> Option<JobDetail> {",
        "    JOB_DETAILS",
        "        .binary_search_by_key(&id, |entry| entry.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let e = JOB_DETAILS[index];",
        "            JobDetail {",
        "                id: e.0,",
        "                time_secs: e.1,",
        "                reward_money: e.2,",
        "                reward_xp: e.3,",
        "                reward_donuts: e.4,",
        "                character: e.5,",
        "                location: e.6,",
        "                source: e.7,",
        "            }",
        "        })",
        "}",
        "",
        "pub fn quest_detail(id: u32) -> Option<QuestDetail> {",
        "    QUEST_DETAILS",
        "        .binary_search_by_key(&id, |entry| entry.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let e = QUEST_DETAILS[index];",
        "            QuestDetail {",
        "                id: e.0,",
        "                character: e.1,",
        "                tags: e.2,",
        "                source: e.3,",
        "            }",
        "        })",
        "}",
        "",
    ]
    lines += [
        "#[cfg(test)]",
        "mod tests {",
        "    use super::*;",
        "",
        "    #[test]",
        "    fn details_and_presets_present() {",
        "        assert!(BUILDING_DETAILS.len() > 3_000);",
        "        assert!(CHARACTER_DETAILS.len() > 900);",
        "        assert!(JOB_DETAILS.len() > 15_000);",
        "        assert!(QUEST_DETAILS.len() > 10_000);",
        "        assert!(EVENT_PRESETS.len() > 100);",
        "        let simpson_home = building_detail(1).unwrap();",
        "        assert!(simpson_home.unique);",
        "        assert!(character_detail(3).is_some());",
        "        assert!(job_detail(1006).is_some());",
        "        assert!(quest_detail(48014).is_some());",
        "        assert!(building_detail(999_999_999).is_none());",
        "        for preset in EVENT_PRESETS {",
        "            assert!(preset.end > preset.start, \"{}\", preset.key);",
        "        }",
        "    }",
        "",
        "    #[test]",
        "    fn detail_tables_sorted_unique() {",
        "        macro_rules! check {",
        "            ($table:ident) => {",
        "                for pair in $table.windows(2) {",
        "                    assert!(pair[0].0 < pair[1].0);",
        "                }",
        "            };",
        "        }",
        "        check!(BUILDING_DETAILS);",
        "        check!(CHARACTER_DETAILS);",
        "        check!(JOB_DETAILS);",
        "        check!(QUEST_DETAILS);",
        "    }",
        "}",
        "",
    ]
    return "\n".join(lines)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gamescripts", type=Path, help="DLC gamescripts directory")
    parser.add_argument("--output", type=Path, default=Path("src/game_data.rs"))
    parser.add_argument("--source-commit", default="d78e8af")
    parser.add_argument(
        "--generated-date", default=datetime.date.today().isoformat()
    )
    args = parser.parse_args(argv)
    if not args.gamescripts.is_dir():
        print(f"Adresář neexistuje: {args.gamescripts}", file=sys.stderr)
        return 2
    buildings = extract_buildings(args.gamescripts)
    characters = extract_characters(args.gamescripts)
    jobs = extract_jobs(args.gamescripts)
    quests = extract_quests(args.gamescripts)
    events = extract_events(args.gamescripts)
    if not buildings and not events:
        print("Nenalezena žádná herní data.", file=sys.stderr)
        return 1
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        render(buildings, characters, jobs, quests, events,
               args.source_commit, args.generated_date),
        encoding="utf-8",
    )
    print(
        f"budovy {len(buildings)}, postavy {len(characters)}, "
        f"joby {len(jobs)}, questy {len(quests)}, "
        f"eventy {len(events)} -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
