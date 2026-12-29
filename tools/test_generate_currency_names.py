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
        self.assertEqual(entries[11]["internal"], "Krustyland_Tickets")  # most frequent
        self.assertEqual(entries[11]["pool"], "UI_KRUSTYLAND_TICKET")
        self.assertEqual(entries[105000]["internal"], "RealEstateValue")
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

    def test_textpool_display_maximum_and_deprecated(self):
        entries, _, stats = self.extract_from(
            {
                "a_spendables.xml": (
                    "<SpendableCurrencies><MasterList>"
                    '<DataID id="127000" name="FestiveHat" onDeprecated="delete" />'
                    "</MasterList>"
                    '<SpendableCurrency Type="105000" name="RealEstateValue" '
                    'TextPoolID="UI_RealEstateValue_name" maximum="2000000000" />'
                    '<SpendableCurrency Type="127000" name="FestiveHat" '
                    'TextPoolID="RES_FestiveHat_plural" />'
                    "</SpendableCurrencies>"
                )
            }
        )
        # Without textpool: humanized names, but cap/deprecated known.
        self.assertEqual(entries[105000]["display"], "Real Estate Value")
        self.assertEqual(entries[105000]["maximum"], 2000000000)
        self.assertTrue(entries[127000]["deprecated"])
        self.assertEqual(stats["deprecated"], 1)
        self.assertEqual(stats["maximums"], 1)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a_spendables.xml").write_text(
                '<SpendableCurrency Type="127000" name="FestiveHat" '
                'TextPoolID="RES_FestiveHat_plural" />',
                encoding="utf-8",
            )
            texts = {"res_festivehat_plural": "Festive Hats"}
            entries, _, stats = gen.extract(root, texts)
        self.assertEqual(entries[127000]["display"], "Festive Hats")
        self.assertEqual(stats["display_names"], 1)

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
