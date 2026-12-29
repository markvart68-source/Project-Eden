#!/usr/bin/env python3
"""Tests for generate_currency_names.py (synthetic XML only).

Run: python3 -m unittest tools.test_generate_currency_names
or:  python3 tools/test_generate_currency_names.py
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate_currency_names as gen


class PrettyNameTest(unittest.TestCase):
    def test_pretty_names(self):
        cases = {
            "Krustyland_Tickets": "Krustyland Tickets",
            "RealEstateValue": "Real Estate Value",
            "FriendPoint": "Friend Point",
            "BlackFriday2023_Currency": "Black Friday 2023 Currency",
            "ROSAPart": "ROSA Part",
            "RW_Fertilizer": "RW Fertilizer",
            "ColdTurkey_Currency": "Cold Turkey Currency",
            "NaughtyOrNiceLeaderboardPoints": "Naughty Or Nice Leaderboard Points",
        }
        for internal, expected in cases.items():
            self.assertEqual(gen.pretty_name(internal), expected, internal)


class ExtractTest(unittest.TestCase):
    def extract_from(self, files):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, content in files.items():
                (root / name).write_text(content, encoding="utf-8")
            return gen.extract(root)

    def test_duplicates_and_conflict(self):
        entries, conflicts, stats = self.extract_from(
            {
                "a_spendables.xml": (
                    '<SpendableCurrencies>'
                    '<SpendableCurrency Type="11" name="Krustyland_Tickets" '
                    'TextPoolID="UI_KRUSTYLAND_TICKET" />'
                    '<SpendableCurrency Type="11" name="Krustyland_Tickets" />'
                    '<SpendableCurrency Type="11" name="KrustyTickets" />'
                    "</SpendableCurrencies>"
                ),
                "b_spendables.xml": (
                    '<SpendableCurrency Type="105000" name="RealEstateValue" />'
                ),
                "ignored.xml": '<SpendableCurrency Type="1" name="Nope" />',
            }
        )
        self.assertEqual(stats["files"], 2)
        self.assertEqual(stats["definitions"], 4)
        self.assertEqual(entries[11][0], "Krustyland_Tickets")  # most frequent
        self.assertEqual(entries[11][1], "UI_KRUSTYLAND_TICKET")
        self.assertEqual(entries[105000][0], "RealEstateValue")
        self.assertIn(11, conflicts)
        self.assertNotIn(1, entries)

    def test_missing_name_or_type_skipped(self):
        entries, conflicts, stats = self.extract_from(
            {
                "a_spendables.xml": (
                    '<SpendableCurrency Type="5" />'
                    '<SpendableCurrency name="NoType" />'
                    '<SpendableCurrency Type="x" name="BadType" />'
                    '<SpendableCurrency Type="7" name="Good" />'
                )
            }
        )
        self.assertEqual(list(entries), [7])
        self.assertEqual(stats["skipped"], 3)
        self.assertEqual(conflicts, {})

    def test_render_contains_entries_and_header(self):
        text = gen.render({105000: ("RealEstateValue", "UI_RealEstateValue_name")},
                          "d78e8af", "2026-12-29")
        self.assertIn("Project-Springfield-DLC", text)
        self.assertIn("commit d78e8af", text)
        self.assertIn("licence MIT", text)
        self.assertIn('name: "Real Estate Value"', text)
        self.assertIn("spendable_type: 105000", text)


if __name__ == "__main__":
    unittest.main()
