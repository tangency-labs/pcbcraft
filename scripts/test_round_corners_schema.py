"""Verify that the published corner-rounding contract takes exactly one radius."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parents[1] / "docs/schemas/command-contracts.json"
TRACKS = ["aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa", "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"]


class RoundCornersSchemaTests(unittest.TestCase):
    """The schema and the engine must agree on which radius requests are valid."""

    def test_exactly_one_radius(self):
        commands = json.loads(CONTRACTS.read_text(encoding="utf-8"))["commands"]
        validator = Draft202012Validator(commands["pcb.round_track_corners"]["params"])
        request = {"tracks": TRACKS, "expected_revision": 1}
        nm, widths = {"radius_nm": 1_000_000}, {"radius_widths": 3}
        self.assertTrue(validator.is_valid(request | nm))
        self.assertTrue(validator.is_valid(request | widths))
        self.assertFalse(validator.is_valid(request))
        self.assertFalse(validator.is_valid(request | nm | widths))


if __name__ == "__main__":
    unittest.main()
