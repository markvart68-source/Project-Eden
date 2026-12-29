#!/usr/bin/env python3
"""Generate src/currency_names.rs from DLC spendables XML files.

Reads only text from ``*spendables*.xml`` files in a gamescripts
directory (Project-Springfield-DLC, MIT licensed) and extracts
``<SpendableCurrency Type="…" name="…" TextPoolID="…"/>``
definitions into a static Rust table. Nothing from the DLC
directory is executed or imported.

Usage:
    python3 tools/generate_currency_names.py <gamescripts-dir> \
        [--output src/currency_names.rs] \
        [--source-commit d78e8af] [--generated-date 2026-12-29]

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

SPENDABLE_RE = re.compile(r"<SpendableCurrency\b[^>]*?/?>", re.DOTALL)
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


def extract(gamescripts: Path):
    """Return (entries, conflicts, stats).

    entries: dict type_id -> (internal_name, text_pool_id)
    conflicts: dict type_id -> Counter of names seen
    """
    names = defaultdict(Counter)
    text_pools = defaultdict(Counter)
    files = sorted(gamescripts.glob("*spendables*.xml"))
    definitions = 0
    skipped = 0
    for path in files:
        text = path.read_text(encoding="utf-8-sig", errors="replace")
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
            pool = attrs.get("TextPoolID", "").strip()
            if pool and pool != "--":
                text_pools[type_id][pool] += 1
    entries = {}
    conflicts = {}
    for type_id, counter in names.items():
        # Most frequent name wins; ties break lexicographically.
        chosen = sorted(counter.items(), key=lambda kv: (-kv[1], kv[0]))[0][0]
        pool = ""
        if text_pools[type_id]:
            pool = sorted(
                text_pools[type_id].items(), key=lambda kv: (-kv[1], kv[0])
            )[0][0]
        entries[type_id] = (chosen, pool)
        if len(counter) > 1:
            conflicts[type_id] = counter
    stats = {"files": len(files), "definitions": definitions, "skipped": skipped}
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
        "}",
        "",
        "/// Slovník známých měn seřazený podle typu.",
        "#[rustfmt::skip]",
        "pub static CURRENCY_NAMES: &[CurrencyName] = &[",
    ]
    for type_id in sorted(entries):
        internal, pool = entries[type_id]
        lines.append(
            "    CurrencyName { spendable_type: %d, name: %s, "
            "internal_name: %s, text_pool_id: %s },"
            % (type_id, rust_str(pretty_name(internal)), rust_str(internal), rust_str(pool))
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
        "        assert_eq!(spendable_display_name(127_000), Some(\"Festive Hat\"));",
        "        assert_eq!(spendable_display_name(11), Some(\"Krustyland Tickets\"));",
        "        assert_eq!(spendable_display_name(57), Some(\"Friend Point\"));",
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
    parser.add_argument("--output", type=Path, default=Path("src/currency_names.rs"))
    parser.add_argument("--source-commit", default="d78e8af")
    parser.add_argument(
        "--generated-date", default=datetime.date.today().isoformat()
    )
    args = parser.parse_args(argv)
    if not args.gamescripts.is_dir():
        print(f"Adresář neexistuje: {args.gamescripts}", file=sys.stderr)
        return 2
    entries, conflicts, stats = extract(args.gamescripts)
    if not entries:
        print("Nenalezeny žádné definice měn.", file=sys.stderr)
        return 1
    for type_id in sorted(conflicts):
        variants = ", ".join(
            f"{name}×{count}" for name, count in sorted(conflicts[type_id].items())
        )
        print(
            f"konflikt typu {type_id}: {variants} -> {entries[type_id][0]}",
            file=sys.stderr,
        )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        render(entries, args.source_commit, args.generated_date), encoding="utf-8"
    )
    print(
        f"{stats['files']} souborů, {stats['definitions']} definic, "
        f"{len(entries)} měn, {len(conflicts)} konfliktů, "
        f"{stats['skipped']} přeskočeno -> {args.output}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
