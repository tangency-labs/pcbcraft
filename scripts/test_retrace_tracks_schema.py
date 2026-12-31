"""Verify the published track-retrace contract: its selectors, and preview against apply."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parents[1] / "docs/schemas/command-contracts.json"
TRACK = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"


class RetraceTracksSchemaTests(unittest.TestCase):
    """The schema and the engine must agree on which retrace requests are valid."""

    def setUp(self):
        commands = json.loads(CONTRACTS.read_text(encoding="utf-8"))["commands"]
        self.validator = Draft202012Validator(commands["pcb.retrace_tracks"]["params"])
        self.board = {"board": TRACK, "expected_revision": 1}
        change = {"revision": 1, "old_width_nm": 200_000, "requested_width_nm": 300_000, "new_width_nm": 300_000}
        self.reviewed = {"reviewed": {TRACK: change}}

    def test_all_routes_is_true_or_absent(self):
        preview = self.board | {"dry_run": True}
        self.assertTrue(self.validator.is_valid(preview | {"all_routes": True}))
        self.assertTrue(self.validator.is_valid(preview | {"tracks": [TRACK]}))
        self.assertFalse(self.validator.is_valid(preview | {"all_routes": False}))
        self.assertFalse(self.validator.is_valid(preview | {"all_routes": True, "tracks": [TRACK]}))
        self.assertFalse(self.validator.is_valid(preview))

    def test_apply_needs_reviewed_and_preview_refuses_it(self):
        for selector in ({"tracks": [TRACK]}, {"all_routes": True}):
            request = self.board | selector
            self.assertTrue(self.validator.is_valid(request | {"dry_run": True}))
            self.assertTrue(self.validator.is_valid(request | self.reviewed))
            self.assertTrue(self.validator.is_valid(request | {"dry_run": False} | self.reviewed))
            self.assertFalse(self.validator.is_valid(request))
            self.assertFalse(self.validator.is_valid(request | {"dry_run": False}))
            self.assertFalse(self.validator.is_valid(request | {"dry_run": True} | self.reviewed))


if __name__ == "__main__":
    unittest.main()
