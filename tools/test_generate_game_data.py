#!/usr/bin/env python3
"""Tests for generate_game_data.py (synthetic XML only).

Run: python3 tools/test_generate_game_data.py
"""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generate_game_data as gen


class ExtractTest(unittest.TestCase):
    def root_with(self, files):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        for name, content in files.items():
            (root / name).write_text(content, encoding="utf-8")
        return root

    def test_building_character_job_quest_details(self):
        root = self.root_with({
            "buildings.xml": (
                "<Buildings>"
                '<Building id="1" name="SimpsonHome">'
                '<Cost money="100" donuts="0" />'
                '<Sell allowed="false" />'
                '<Unique value="true" />'
                '<BuildTime time="4h" />'
                "<Requirements>"
                '<Requirement type="level" level="5" />'
                "</Requirements>"
                '<Job id="1006" name="IncomeTax0" time="45">'
                '<Reward money="3" xp="1" />'
                "</Job>"
                "</Building>"
                "</Buildings>"
            ),
            "characters.xml": (
                "<Characters>"
                '<Character id="3" name="Homer" unlockXP="25">'
                '<Set index="2" name="TheSimpsons" />'
                "</Character>"
                "</Characters>"
            ),
            "event_quests.xml": (
                "<Quests>"
                '<Quest id="48014" name="Mutate_Listener" '
                'tags="sidequest" character="Homer" />'
                "</Quests>"
            ),
        })
        buildings = gen.extract_buildings(root)
        self.assertEqual(buildings[1]["cost_money"], 100)
        self.assertTrue(buildings[1]["unique"])
        self.assertFalse(buildings[1]["sell_allowed"])
        self.assertEqual(buildings[1]["build_time"], 14400)
        self.assertEqual(buildings[1]["level"], 5)
        characters = gen.extract_characters(root)
        self.assertEqual(characters[3]["set"], "TheSimpsons")
        jobs = gen.extract_jobs(root)
        self.assertEqual(jobs[1006]["time"], 45)
        self.assertEqual(jobs[1006]["reward_money"], 3)
        quests = gen.extract_quests(root)
        self.assertEqual(quests[48014]["character"], "Homer")
        self.assertEqual(quests[48014]["source"], "event")

    def test_event_catalog_with_acts_and_bad_end(self):
        root = self.root_with({
            "xmas_gameconfig.xml": (
                "<Attributes><Dates>"
                '<Attribute name="XMAS_Start" value="2014-12-08 8:00" />'
                '<Attribute name="XMAS_ActOne" value="2014-12-08 8:00" />'
                '<Attribute name="XMAS_ActTwo" value="2014-12-19 8:00" />'
                '<Attribute name="XMAS_End" value="2015-01-02 8:00" />'
                '<Attribute name="Promo_Start" value="2014-12-10 8:00" />'
                "</Dates></Attributes>"
            ),
            "bad_gameconfig.xml": (
                "<Attributes><Dates>"
                '<Attribute name="Bad_Start" value="2017-03-08 8:00" />'
                '<Attribute name="Bad_End" value="2016-03-15 8:00" />'
                "</Dates></Attributes>"
            ),
        })
        events = gen.extract_events(root)
        self.assertEqual(len(events), 2)
        xmas = next(e for e in events if e["key"] == "xmas")
        self.assertEqual(xmas["internal"], "XMAS")
        self.assertGreater(xmas["end"], xmas["start"])
        self.assertEqual([name for name, _ in xmas["acts"]],
                         ["Act One", "Act Two"])
        bad = next(e for e in events if e["key"] == "bad")
        # Inconsistent end falls back to a two-week window.
        self.assertEqual(bad["end"] - bad["start"], 14 * 86400)

    def test_event_catalog_multi_source(self):
        root = self.root_with({
            "multi_gameconfig.xml": (
                "<Attributes><Dates>"
                '<Attribute name="Multi_Start" value="2020-01-01 8:00" />'
                '<Attribute name="Multi_End" value="2020-01-15 8:00" />'
                "</Dates></Attributes>"
            ),
            "multi_dates.xml": (
                "<Dates>"
                '<Date name="Multi_Start" date="__x__" />'
                '<Date name="Multi_End" date="__x__" />'
                "</Dates>"
            ),
            "multi_specialevents.xml": (
                "<SpecialEvents>"
                '<SpecialEvent id="1" name="Multi_Event" />'
                '<SpecialEvent id="2" name="Multi_Event_Week1" />'
                "</SpecialEvents>"
            ),
            "multi_menuconfig.xml": "<Attributes />",
            "multi_notifications.xml": (
                "<Attributes><Notifications>"
                '<Notification name="MaxVisitors" />'
                "</Notifications></Attributes>"
            ),
        })
        events = gen.extract_events(root)
        self.assertEqual(len(events), 1)
        event = events[0]
        self.assertEqual(
            event["sources"],
            ["gameconfig", "dates", "specialevents",
             "menuconfig", "notifications"],
        )
        self.assertEqual(event["date_count"], 2)
        self.assertEqual(event["special_event_count"], 2)
        self.assertTrue(event["has_menu_config"])
        self.assertEqual(event["notification_count"], 1)

    def test_duration_and_date_parsing(self):
        self.assertEqual(gen.duration_secs("6"), 6)
        self.assertEqual(gen.duration_secs("30m"), 1800)
        self.assertEqual(gen.duration_secs("4h"), 14400)
        self.assertEqual(gen.duration_secs("__Config__"), -1)
        self.assertIsNotNone(gen.parse_date("2024-08-07 15:01"))
        self.assertIsNone(gen.parse_date("soon"))


if __name__ == "__main__":
    unittest.main()
