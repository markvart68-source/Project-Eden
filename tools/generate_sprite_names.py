#!/usr/bin/env python3
"""Generate src/sprite_names.rs from DLC gamescript XML files.

Reads only text from gamescript XML files (Project-Springfield-DLC,
MIT licensed) and extracts the BSv2 sprite name for each building /
decoration id, so the town viewer can find the sprite file inside
the operator's own DLC packages (``<sprite>.rgb`` / ``.bcell`` /
``.bsv3``) without a supplied sprite catalog. Nothing from the DLC
directory is executed or imported, and no graphic assets are copied:
only factual id -> sprite-name pairs are emitted.

Sources:
- ``*_buildings.xml`` / ``*_decorations.xml`` / ``buildings.xml`` /
  ``decorations.xml``: ``<Building id name type>`` definitions (some
  carry a nested ``<BSv2 name flippedname>``) and MasterList
  ``<DataID id name>`` entries.
- ``*assetdata.xml``: ``<Building name><BSv2 name flippedname>``
  blocks keyed by the building's internal name.

Usage:
    python3 tools/generate_sprite_names.py <gamescripts-dir> \\
        [--output src/sprite_names.rs] \\
        [--source-commit d78e8af] [--generated-date 2026-12-29]

Conflicts (same id, different internal name) resolve to the most
frequent name, ties break lexicographically, so output is
deterministic. A nested BSv2 in the definition itself wins over the
assetdata mapping for the same internal name.
"""

import argparse
import datetime
import html
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generate_currency_names import rust_str  # noqa: E402

ATTR_RE = re.compile(r'(\w+)\s*=\s*"([^"]*)"')
DEFINITION_RE = re.compile(r"<(?:Building|DataID)\b[^>]*?/?>", re.DOTALL)
BUILDING_OPEN_RE = re.compile(r"<Building\s+([^>]*?)(/?)>", re.DOTALL)
BSV2_RE = re.compile(r"<BSv2\b[^>]*?/?>", re.DOTALL)


def building_blocks(text):
    """Yield (attrs, inner) for non-self-closing <Building> blocks.

    A naive non-greedy block regex would span across self-closing
    definitions (``<Building ... />``) into the next real block, so
    blocks whose inner text contains another ``<Building`` opening
    tag are rejected.
    """
    for match in BUILDING_OPEN_RE.finditer(text):
        if match.group(2) == "/":
            continue
        end = text.find("</Building>", match.end())
        if end < 0:
            continue
        inner = text[match.end():end]
        if "<Building" in inner:
            continue
        yield match.group(1), inner


def attrs(tag):
    return {k: html.unescape(v) for k, v in ATTR_RE.findall(tag)}


def bsv2_sprite(tag):
    """(sprite, flipped) from a <BSv2> tag, or None.

    Directional decorations (fences, walls, benches) carry
    nameFlipNE/SE/NW/SW instead of name/flippedname; the NE
    (or SE) variant is the neutral sprite and NW its flipped
    counterpart.
    """
    a = attrs(tag)
    if a.get("name"):
        return (a["name"], a.get("flippedname", ""))
    sprite = (
        a.get("nameFlipNE")
        or a.get("nameFlipSE")
        or a.get("nameFlipNW")
        or a.get("nameFlipSW")
    )
    if not sprite:
        return None
    flipped = a.get("nameFlipNW", "")
    if flipped == sprite:
        flipped = ""
    return (sprite, flipped)


def extract(gamescripts: Path):
    """Return (entries, stats).

    entries: dict id -> (sprite_lower, flipped_lower, decoration)
    """
    definition_files = sorted(
        set(gamescripts.glob("*_buildings.xml"))
        | set(gamescripts.glob("*_decorations.xml"))
        | {gamescripts / "buildings.xml", gamescripts / "decorations.xml"}
    )
    id_names = defaultdict(Counter)
    id_types = {}
    direct = {}
    for path in definition_files:
        if not path.is_file():
            continue
        text = path.read_text(encoding="utf-8-sig", errors="replace")
        for tag in DEFINITION_RE.findall(text):
            a = attrs(tag)
            if a.get("id", "").isdigit() and a.get("name"):
                entry_id = int(a["id"])
                id_names[entry_id][a["name"]] += 1
                if a.get("type"):
                    id_types.setdefault(entry_id, Counter())[a["type"]] += 1
        for block_attrs, inner in building_blocks(text):
            a = attrs(block_attrs)
            bsv2 = BSV2_RE.search(inner)
            if bsv2 and a.get("id", "").isdigit():
                sprite = bsv2_sprite(bsv2.group(0))
                if sprite:
                    direct[int(a["id"])] = sprite

    by_name = {}
    for path in sorted(gamescripts.glob("*assetdata.xml")):
        text = path.read_text(encoding="utf-8-sig", errors="replace")
        for block_attrs, inner in building_blocks(text):
            a = attrs(block_attrs)
            bsv2 = BSV2_RE.search(inner)
            if bsv2 and a.get("name"):
                sprite = bsv2_sprite(bsv2.group(0))
                if sprite:
                    by_name.setdefault(a["name"], sprite)

    entries = {}
    for entry_id, counter in id_names.items():
        internal = sorted(counter.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
        sprite = direct.get(entry_id) or by_name.get(internal)
        if not sprite:
            continue
        kind = ""
        if entry_id in id_types:
            kind = sorted(
                id_types[entry_id].items(), key=lambda kv: (-kv[1], kv[0])
            )[0][0]
        entries[entry_id] = (
            sprite[0].lower(),
            sprite[1].lower(),
            "decoration" in kind.lower(),
        )
    stats = {
        "ids": len(id_names),
        "mapped": len(entries),
        "direct": len(direct),
        "by_name": len(by_name),
    }
    return entries, stats


def render(entries, source_commit, generated_date):
    lines = [
        "//! Názvy spritů budov/dekorací (BSv2) pro town viewer.",
        "//!",
        "//! GENEROVANÝ SOUBOR – needituj ručně. Generátor:",
        "//! `tools/generate_sprite_names.py`.",
        "//! Zdroj: Project-Springfield/Project-Springfield-DLC",
        f"//! (commit {source_commit}), `Main/gamescripts/*.xml`,",
        "//! licence MIT. Jen faktické páry id -> název sprite;",
        "//! grafické assety se nekopírují, viewer je čte z DLC",
        "//! provozovatele. Vygenerováno: " + generated_date + ".",
        "",
        "/// Sprite budovy/dekorace podle BSv2 názvu z gamescriptů.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct SpriteName {",
        "    pub id: u32,",
        "    /// Základ názvu souboru v DLC, malými písmeny",
        "    /// (`<sprite>.rgb`, `<sprite>.bcell`, `<sprite>.bsv3`).",
        "    pub sprite: &'static str,",
        "    /// Překlopená varianta, prázdné = neznámá/žádná.",
        "    pub flipped: &'static str,",
        "    pub decoration: bool,",
        "}",
        "",
        "type SpriteRow = (u32, &'static str, &'static str, bool);",
        "",
        "#[rustfmt::skip]",
        "pub static SPRITE_NAMES: &[SpriteRow] = &[",
    ]
    for entry_id in sorted(entries):
        sprite, flipped, decoration = entries[entry_id]
        lines.append(
            "    (%d,%s,%s,%s),"
            % (
                entry_id,
                rust_str(sprite),
                rust_str(flipped),
                "true" if decoration else "false",
            )
        )
    lines += [
        "];",
        "",
        "/// Sprite název pro typ budovy/dekorace, pokud je známý.",
        "pub fn sprite_name(id: u32) -> Option<SpriteName> {",
        "    SPRITE_NAMES",
        "        .binary_search_by_key(&id, |row| row.0)",
        "        .ok()",
        "        .map(|index| {",
        "            let row = SPRITE_NAMES[index];",
        "            SpriteName {",
        "                id: row.0,",
        "                sprite: row.1,",
        "                flipped: row.2,",
        "                decoration: row.3,",
        "            }",
        "        })",
        "}",
        "",
    ]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gamescripts", type=Path)
    parser.add_argument("--output", type=Path, default=Path("src/sprite_names.rs"))
    parser.add_argument("--source-commit", default="d78e8af")
    parser.add_argument(
        "--generated-date", default=datetime.date.today().isoformat()
    )
    args = parser.parse_args()
    entries, stats = extract(args.gamescripts)
    args.output.write_text(
        render(entries, args.source_commit, args.generated_date),
        encoding="utf-8",
    )
    print(
        "sprite names: %(mapped)d mapped of %(ids)d ids "
        "(%(direct)d direct BSv2, %(by_name)d assetdata names)" % stats,
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
