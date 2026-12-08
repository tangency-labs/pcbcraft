"""Verify arc selection spelling and uniqueness in the published command contract."""

import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parents[1] / "docs/schemas/command-contracts.json"
FIRST = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
SECOND = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
NIL = "00000000-0000-0000-0000-000000000000"
INVALID_SELECTIONS = [
    [FIRST, FIRST],
    [FIRST, FIRST.upper()],
    [FIRST.upper()],
    [NIL],
    [NIL.upper()],
    [FIRST.replace("-", "")],
    ["{" + FIRST + "}"],
    [FIRST + "\n"],
]


class ArcSelectionTests(unittest.TestCase):
    """Published arc-ID schemas must agree with runtime validation across all five commands."""

    @classmethod
    def setUpClass(cls):
        cls.commands = json.loads(CONTRACTS.read_text(encoding="utf-8"))["commands"]

    def _validators(self, schema):
        return [
            Draft202012Validator(schema),
            Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER),
        ]

    def test_transform_arc_selection(self):
        schema = self.commands["pcb.transform_arc_tracks"]["params"]["properties"]["arcs"]
        for validator in self._validators(schema):
            for ids in [[FIRST], [FIRST, SECOND]]:
                with self.subTest(valid=ids):
                    self.assertTrue(validator.is_valid(ids))
            for ids in [[], *INVALID_SELECTIONS]:
                with self.subTest(invalid=ids):
                    self.assertFalse(validator.is_valid(ids))

    def test_board_items_arc_selection(self):
        for command in ("pcb.copy", "pcb.cut", "pcb.delete_items", "pcb.move_items"):
            schema = self.commands[command]["params"]["properties"]["items"]["properties"]["arcs"]
            for validator in self._validators(schema):
                for ids in [[], [FIRST], [FIRST, SECOND]]:
                    with self.subTest(command=command, valid=ids):
                        self.assertTrue(validator.is_valid(ids))
                for ids in INVALID_SELECTIONS:
                    with self.subTest(command=command, invalid=ids):
                        self.assertFalse(validator.is_valid(ids))


if __name__ == "__main__":
    unittest.main()
