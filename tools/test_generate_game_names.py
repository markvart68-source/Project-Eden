#!/usr/bin/env python3
"""Tests for generate_game_names.py (synthetic XML only).

Run: python3 -m unittest tools.test_generate_game_names
or:  python3 tools/test_generate_game_names.py
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate_game_names as gen


class ExtractTest(unittest.TestCase):
    def extract_from(self, files):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, content in files.items():
                (root / name).write_text(content, encoding="utf-8")
            return gen.extract(root)

    def test_categories_duplicates_and_conflict(self):
        entries, conflicts, stats = self.extract_from(
            {
                "buildings.xml": (
                    "<Buildings>"
                    '<Building id="1" name="SimpsonHome" />'
                    '<Building id="1" name="SimpsonHome" />'
                    '<Building id="1" name="SimpsonsHome" />'
                    '<Job id="1006" name="IncomeTax0" />'
                    "</Buildings>"
                ),
                "event_decorations.xml": (
                    "<Buildings><MasterList>"
                    '<DataID id="1002" name="ChainFence" />'
                    "</MasterList>"
                    '<Building id="1002" name="ChainFence" />'
                    "</Buildings>"
                ),
                "characters.xml": '<Characters><Character id="3" name="Homer" /></Characters>',
                "event_characters.xml": (
                    "<Characters><MasterList>"
                    '<DataID id="175000" name="AngerWatkins" />'
                    "</MasterList></Characters>"
                ),
                "jobs.xml": '<Jobs><Job id="59" name="CondemnScience" /></Jobs>',
                "event_quests.xml": (
                    "<Quests><MasterList>"
                    '<DataID id="48014" name="Mutate_Listener" />'
                    "</MasterList>"
                    '<Quest id="48014" name="Mutate_Listener" />'
                    "</Quests>"
                ),
                "ignored.xml": '<Building id="9" name="Nope" />',
            }
        )
        self.assertEqual(entries["buildings"][1]["internal"], "SimpsonHome")  # most frequent
        self.assertEqual(entries["buildings"][1002]["internal"], "ChainFence")
        self.assertNotIn(9, entries["buildings"])
        self.assertEqual(len(conflicts["buildings"]), 1)
        self.assertEqual(entries["characters"][3]["internal"], "Homer")
        self.assertEqual(entries["characters"][175000]["internal"], "AngerWatkins")
        # Income job nested in a buildings file lands in jobs.
        self.assertEqual(entries["jobs"][1006]["internal"], "IncomeTax0")
        self.assertEqual(entries["jobs"][59]["internal"], "CondemnScience")
        self.assertEqual(entries["quests"][48014]["internal"], "Mutate_Listener")
        self.assertEqual(stats["quests"]["definitions"], 2)

    def test_missing_id_or_name_skipped(self):
        entries, _, stats = self.extract_from(
            {
                "jobs.xml": (
                    "<Jobs>"
                    '<Job name="NoId" />'
                    '<Job id="7" />'
                    '<Job id="abc" name="BadId" />'
                    '<Job id="8" name="GoodJob" />'
                    "</Jobs>"
                )
            }
        )
        self.assertEqual(entries["jobs"][8]["internal"], "GoodJob")
        self.assertEqual(stats["jobs"]["skipped"], 3)

    def test_textpool_display_and_deprecated(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "buildings.xml").write_text(
                "<Buildings><MasterList>"
                '<DataID id="1" name="SimpsonHome" />'
                '<DataID id="2" name="OldHouse" onDeprecated="delete" />'
                "</MasterList>"
                '<Building id="1" name="SimpsonHome" />'
                '<Building id="2" name="OldHouse" />'
                "</Buildings>",
                encoding="utf-8",
            )
            texts = {"bld_simpsonhome_name": "Simpson House"}
            entries, _, stats = gen.extract(root, texts)
        self.assertEqual(entries["buildings"][1]["display"], "Simpson House")
        self.assertEqual(entries["buildings"][2]["display"], "Old House")
        self.assertTrue(entries["buildings"][2]["deprecated"])
        self.assertEqual(stats["buildings"]["display_names"], 1)

    def test_render_contains_tables_and_pretty_names(self):
        entries = {
            "buildings": {1: "SimpsonHome"},
            "characters": {3: "Homer"},
            "jobs": {1006: "IncomeTax0"},
            "quests": {48014: "Mutate_Listener"},
        }
        text = gen.render(entries, "d78e8af", "2026-12-29")
        self.assertIn('(1, "Simpson Home", "SimpsonHome", false)', text)
        self.assertIn('(1006, "Income Tax 0", "IncomeTax0", false)', text)
        self.assertIn("pub static QUEST_NAMES", text)
        self.assertIn("licence MIT", text)


if __name__ == "__main__":
    unittest.main()
