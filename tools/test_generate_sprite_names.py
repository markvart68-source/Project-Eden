#!/usr/bin/env python3
"""Tests for generate_sprite_names.py (synthetic XML only).

Run: python3 tools/test_generate_sprite_names.py
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate_sprite_names as gen


class ExtractTest(unittest.TestCase):
    def extract_from(self, files):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, content in files.items():
                (root / name).write_text(content, encoding="utf-8")
            return gen.extract(root)

    def test_assetdata_and_direct_bsv2(self):
        entries, stats = self.extract_from(
            {
                "buildings.xml": (
                    "<Buildings>"
                    '<Building id="1" name="SimpsonHome" type="Building" />'
                    '<Building id="2" name="FuturisticHighRise" '
                    'type="Building"><BSv2 name="FuturisticHighRise" '
                    'flippedname="FuturisticHighRiseFlipped" /></Building>'
                    '<Building id="3" name="NoSprite" type="Building" />'
                    "</Buildings>"
                ),
                "event_decorations.xml": (
                    "<Buildings><MasterList>"
                    '<DataID id="1002" name="ChainFence" />'
                    "</MasterList>"
                    '<Building id="1002" name="ChainFence" '
                    'type="Decoration" />'
                    "</Buildings>"
                ),
                "buildingsassetdata.xml": (
                    "<Buildings>"
                    '<Building name="SimpsonHome">'
                    '<BSv2 name="SimpsonsHouse" '
                    'flippedname="SimpsonsHouseFlipped" />'
                    "</Building>"
                    '<Building name="ChainFence">'
                    '<BSv2 name="ChainFence" />'
                    "</Building>"
                    "</Buildings>"
                ),
            }
        )
        self.assertEqual(
            entries[1], ("simpsonshouse", "simpsonshouseflipped", False)
        )
        self.assertEqual(
            entries[2],
            ("futuristichighrise", "futuristichighriseflipped", False),
        )
        self.assertEqual(entries[1002], ("chainfence", "", True))
        self.assertNotIn(3, entries)
        self.assertEqual(stats["mapped"], 3)


if __name__ == "__main__":
    unittest.main()
