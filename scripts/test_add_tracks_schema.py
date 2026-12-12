"""Exercise the published schema with the same cases as the Rust edit command."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

SCRIPTS = Path(__file__).resolve().parent


class AddTracksWidthSchemaTests(unittest.TestCase):
    def test_width_count_matches_command_cases(self):
        """Check omission, off-by-one counts, the upper limit and integer semantics."""
        contracts = json.loads((SCRIPTS.parent / "docs/schemas/command-contracts.json").read_text(encoding="utf-8"))
        schema = contracts["commands"]["pcb.add_tracks"]["params"]
        validator = Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER)
        cases = json.loads((SCRIPTS / "add_tracks_width_cases.json").read_text(encoding="utf-8"))
        for case in cases:
            with self.subTest(case=case):
                params = {
                    "layer": "01234567-89ab-4cde-8fab-0123456789ab",
                    "points": [{"x_nm": i * 1_000_000, "y_nm": 10_000_000} for i in range(case["points"])],
                }
                if not case.get("omit_revision"):
                    params["expected_revision"] = 1
                if "widths" in case:
                    params["segment_widths_nm"] = [case.get("width", 200_000)] * case["widths"]
                self.assertEqual(validator.is_valid(params), case["valid"])
