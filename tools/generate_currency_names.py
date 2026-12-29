#!/usr/bin/env python3
"""Generate src/currency_names.rs from DLC spendables XML files.

Reads only text from ``*spendables*.xml`` files in a gamescripts
directory (Project-Springfield-DLC, MIT licensed) and extracts
``<SpendableCurrency Type="…" name="…" TextPoolID="…"/>``
definitions into a static Rust table. Nothing from the DLC
directory is executed or imported.

Usage:
    python3 tools/generate_currency_names.py <gamescripts-dir> \
        [--textpool-dir <textpools-en-dir>] \
        [--output src/currency_names.rs] \
        [--source-commit d78e8af] [--generated-date 2026-12-29]

With --textpool-dir the display name comes from the English
textpool (via TextPoolID / TextPoolResourcePluralID); without
it, or when the textpool has no entry, a humanized internal
name is used. The table also carries the currency ``maximum``
cap and a ``deprecated`` flag (MasterList ``onDeprecated=
"delete"`` / ``status="deprecated"``).

Conflicts (same Type, different name) are reported on stderr;
the most frequent name wins, ties break lexicographically, so
the output is deterministic.
"""

import argparse
import datetime
import html
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from dlc_textpool import load_textpool, textpool_id_name  # noqa: E402

SPENDABLE_RE = re.compile(r"<SpendableCurrency\b[^>]*?/?>", re.DOTALL)
DATAID_RE = re.compile(r"<DataID\b[^>]*?/?>", re.DOTALL)
ATTR_RE = re.compile(r'(\w+)\s*=\s*"([^"]*)"')


def pretty_name(internal: str) -> str:
    """Light deterministic humanizing of an internal name.

    Krustyland_Tickets -> Krustyland Tickets,
    RealEstateValue -> Real Estate Value,
    BlackFriday2023_Currency -> Black Friday 2023 Currency,
    ROSAPart -> ROSA Part.
    """
    name = internal.replace("_", " ")
    # Split camelCase, keeping acronym runs together.
    name = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", name)
    name = re.sub(r"(?<=[A-Z])(?=[A-Z][a-z])", " ", name)
    # Separate trailing/embedded digit groups from letters.
    name = re.sub(r"(?<=[A-Za-z])(?=[0-9])", " ", name)
    name = re.sub(r"(?<=[0-9])(?=[A-Za-z])", " ", name)
    return re.sub(r"\s+", " ", name).strip()


def extract(gamescripts: Path, texts=None):
    """Return (entries, conflicts, stats).

    entries: dict type_id -> dict with internal, pool, display,
    maximum (int or None) and deprecated (bool)
    conflicts: dict type_id -> Counter of names seen
    """
    texts = texts or {}
    names = defaultdict(Counter)
    text_pools = defaultdict(Counter)
    maximums = {}
    deprecated = set()
    files = sorted(gamescripts.glob("*spendables*.xml"))
    definitions = 0
    skipped = 0
    for path in files:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
        for tag in DATAID_RE.findall(text):
            attrs = {k: html.unescape(v) for k, v in ATTR_RE.findall(tag)}
            raw_id = attrs.get("id", "").strip()
            if raw_id.isdigit() and (
                attrs.get("onDeprecated", "").strip() == "delete"
                or attrs.get("status", "").strip() == "deprecated"
            ):
                deprecated.add(int(raw_id))
        for tag in SPENDABLE_RE.findall(text):
            attrs = {k: html.unescape(v) for k, v in ATTR_RE.findall(tag)}
            raw_type = attrs.get("Type", "").strip()
            name = attrs.get("name", "").strip()
            if not raw_type.isdigit() or not name:
                skipped += 1
                continue
            type_id = int(raw_type)
            definitions += 1
            names[type_id][name] += 1
            for key in ("TextPoolID", "TextPoolResourcePluralID",
                        "TextPoolResourceSingularID"):
                pool = attrs.get(key, "").strip()
                if pool and pool != "--":
                    text_pools[type_id][pool] += 1
                    break
            raw_max = attrs.get("maximum", "").strip()
            if raw_max.isdigit():
                maximums[type_id] = int(raw_max)
            if attrs.get("onDeprecated", "").strip() == "delete" or \
                    attrs.get("status", "").strip() == "deprecated":
                deprecated.add(type_id)
    entries = {}
    conflicts = {}
    display_count = 0
    for type_id, counter in names.items():
        # Most frequent name wins; ties break lexicographically.
        chosen = sorted(counter.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
        pool = ""
        display = None
        # Prefer a TextPoolID that actually resolves in the textpool.
        for candidate, _count in sorted(
            text_pools[type_id].items(), key=lambda kv: (-kv[1], kv[0])
        ):
            if not pool:
                pool = candidate
            display = textpool_id_name(texts, candidate)
            if display:
                pool = candidate
                break
        if display:
            display_count += 1
        entries[type_id] = {
            "internal": chosen,
            "pool": pool,
            "display": display or pretty_name(chosen),
            "maximum": maximums.get(type_id),
            "deprecated": type_id in deprecated,
        }
        if len(counter) > 1:
            conflicts[type_id] = counter
    stats = {
        "files": len(files),
        "definitions": definitions,
        "skipped": skipped,
        "display_names": display_count,
        "deprecated": sum(1 for e in entries.values() if e["deprecated"]),
        "maximums": sum(1 for e in entries.values() if e["maximum"] is not None),
    }
    return entries, conflicts, stats


def rust_str(value: str) -> str:
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def render(entries, source_commit: str, generated_date: str) -> str:
    lines = [
        "//! Názvy speciálních měn (spendables) podle typu.",
        "//!",
        "//! GENEROVANÝ SOUBOR – needituj ručně. Generátor:",
        "//! `tools/generate_currency_names.py`.",
        "//! Zdroj: Project-Springfield/Project-Springfield-DLC",
        f"//! (commit {source_commit}), soubory",
        "//! `Main/gamescripts/*spendables*.xml`, licence MIT.",
        f"//! Vygenerováno: {generated_date}.",
        "",
        "/// Jedna známá speciální měna ze slovníku.",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq)]",
        "pub struct CurrencyName {",
        "    /// Typ měny (`SpendableElement.type`).",
        "    pub spendable_type: u32,",
        "    /// Lidsky čitelný název pro UI.",
        "    pub name: &'static str,",
        "    /// Původní interní název z DLC dat.",
        "    pub internal_name: &'static str,",
        "    /// TextPoolID z DLC dat (může být prázdné).",
        "    pub text_pool_id: &'static str,",
        "    /// Strop měny z DLC dat (`maximum`), pokud existuje.",
        "    pub maximum: Option<u32>,",
        "    /// Měna je v DLC datech označená jako deprecated",
        "    /// (`onDeprecated=\"delete\"`).",
        "    pub deprecated: bool,",
        "}",
        "",
        "/// Slovník známých měn seřazený podle typu.",
        "#[rustfmt::skip]",
        "pub static CURRENCY_NAMES: &[CurrencyName] = &[",
    ]
    for type_id in sorted(entries):
        entry = entries[type_id]
        if isinstance(entry, tuple):  # older callers/tests
            entry = {"internal": entry[0], "pool": entry[1],
                     "display": pretty_name(entry[0]),
                     "maximum": None, "deprecated": False}
        maximum = (
            "Some(%d)" % entry["maximum"] if entry.get("maximum") is not None
            else "None"
        )
        lines.append(
            "    CurrencyName { spendable_type: %d, name: %s, "
            "internal_name: %s, text_pool_id: %s, maximum: %s, "
            "deprecated: %s },"
            % (
                type_id,
                rust_str(entry["display"]),
                rust_str(entry["internal"]),
                rust_str(entry["pool"]),
                maximum,
                "true" if entry.get("deprecated") else "false",
            )
        )
    lines += [
        "];",
        "",
        "/// Najde měnu podle typu (binární vyhledávání).",
        "pub fn currency_name(spendable_type: u32) -> Option<&'static CurrencyName> {",
        "    CURRENCY_NAMES",
        "        .binary_search_by_key(&spendable_type, |entry| entry.spendable_type)",
        "        .ok()",
        "        .map(|index| &CURRENCY_NAMES[index])",
        "}",
        "",
        "/// Lidský název měny, nebo `None` pro neznámý typ.",
        "pub fn spendable_display_name(spendable_type: u32) -> Option<&'static str> {",
        "    currency_name(spendable_type).map(|entry| entry.name)",
        "}",
        "",
        "#[cfg(test)]",
        "mod tests {",
        "    use super::*;",
        "",
        "    #[test]",
        "    fn known_currency_names() {",
        "        assert_eq!(spendable_display_name(105_000), Some(\"Real Estate Value\"));",
        "        assert_eq!(spendable_display_name(127_000), Some(\"Festive Hats\"));",
        "        assert_eq!(spendable_display_name(11), Some(\"Krustyland Tickets\"));",
        "        assert_eq!(spendable_display_name(57), Some(\"Friend Point\"));",
        "        assert_eq!(currency_name(105_000).unwrap().maximum, Some(2_000_000_000));",
        "    }",
        "",
        "    #[test]",
        "    fn unknown_currency_has_no_name() {",
        "        assert_eq!(spendable_display_name(999_999_999), None);",
        "        assert!(currency_name(999_999_999).is_none());",
        "    }",
        "",
        "    #[test]",
        "    fn dictionary_is_sorted_and_unique() {",
        "        assert!(CURRENCY_NAMES.len() > 400);",
        "        for pair in CURRENCY_NAMES.windows(2) {",
        "            assert!(pair[0].spendable_type < pair[1].spendable_type);",
        "        }",
        "    }",
        "}",
        "",
    ]
    return "\n".join(lines)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("gamescripts", type=Path, help="DLC gamescripts directory")
    parser.add_argument(
        "--textpool-dir", type=Path, default=None,
        help="English textpool directory (Main/textpools-en)",
    )
    parser.add_argument("--output", type=Path, default=Path("src/currency_names.rs"))
    parser.add_argument("--source-commit", default="d78e8af")
    parser.add_argument(
        "--generated-date", default=datetime.date.today().isoformat()
    )
    args = parser.parse_args(argv)
    if not args.gamescripts.is_dir():
        print(f"Adresář neexistuje: {args.gamescripts}", file=sys.stderr)
        return 2
    texts = load_textpool(args.textpool_dir)
    entries, conflicts, stats = extract(args.gamescripts, texts)
    if not entries:
        print("Nenalezeny žádné definice měn.", file=sys.stderr)
        return 1
    for type_id in sorted(conflicts):
        variants = ", ".join(
            f"{name}×{count}" for name, count in sorted(conflicts[type_id].items())
        )
        print(
            f"konflikt typu {type_id}: {variants} -> {entries[type_id]['internal']}",
            file=sys.stderr,
        )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        render(entries, args.source_commit, args.generated_date), encoding="utf-8"
    )
    print(
        f"{stats['files']} souborů, {stats['definitions']} definic, "
        f"{len(entries)} měn, {len(conflicts)} konfliktů, "
        f"{stats['skipped']} přeskočeno, {stats['display_names']} názvů "
        f"z textpoolu, {stats['deprecated']} deprecated, "
        f"{stats['maximums']} se stropem -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
