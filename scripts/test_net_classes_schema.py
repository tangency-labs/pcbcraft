"""Regressions for published `net_classes` `clearance_to` schema validation."""

import json
import shutil
import subprocess
import unittest
import uuid
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parent.parent
CONTRACTS = ROOT / "docs/schemas/command-contracts.json"

CLASS_ID = "01234567-89ab-4cde-8fab-0123456789ab"
UPPER_CLASS_ID = CLASS_ID.upper()
MIXED_CLASS_ID = "01234567-89Ab-4cde-8fab-0123456789ab"
NIL_CLASS_ID = "00000000-0000-0000-0000-000000000000"
REJECTED_KEYS = [
    UPPER_CLASS_ID,
    MIXED_CLASS_ID,
    CLASS_ID.replace("-", ""),
    "{" + CLASS_ID + "}",
    "urn:uuid:" + CLASS_ID,
    CLASS_ID + "\n",
    NIL_CLASS_ID,
    "not-a-uuid",
]


class NetClassesClearanceToSchemaTests(unittest.TestCase):
    """Evaluate published `net_classes.create` and `net_classes.update` `clearance_to` schemas."""

    @classmethod
    def setUpClass(cls):
        """Load the published `clearance_to` schemas for create and update."""
        contracts = json.loads(CONTRACTS.read_text(encoding="utf-8"))
        cls.schemas = {
            command: contracts["commands"][command]["params"]["properties"]["clearance_to"]
            for command in ("net_classes.create", "net_classes.update")
        }
        cls.validators = {
            command: Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER)
            for command, schema in cls.schemas.items()
        }

    def test_published_clearance_to_keys_require_canonical_non_nil_uuids(self):
        """Lowercase hyphenated UUIDs pass; uppercase, duplicates, aliases, and nil fail."""
        for command, validator in self.validators.items():
            with self.subTest(command=command):
                self.assertTrue(validator.is_valid({}))
                self.assertTrue(validator.is_valid({CLASS_ID: 6_000_000}))
                self.assertFalse(validator.is_valid({CLASS_ID: 6_000_000, UPPER_CLASS_ID: 7_000_000}))
                for bad_key in REJECTED_KEYS:
                    with self.subTest(command=command, bad_key=bad_key):
                        self.assertFalse(validator.is_valid({bad_key: 6_000_000}))

    def test_published_clearance_to_values_match_draft_2020_12_integer_bounds(self):
        """Integer-valued decimals within bounds pass; fractional, out-of-range, and non-numbers fail."""
        for command, schema in self.schemas.items():
            validator = self.validators[command]
            min_nm = schema["additionalProperties"]["minimum"]
            max_nm = schema["additionalProperties"]["maximum"]
            max_props = schema["maxProperties"]
            self.assertEqual((min_nm, max_nm, max_props), (0, 987_300_000, 255))
            for accepted in (min_nm, 0.0, -0.0, 6_000_000.0, max_nm, float(max_nm)):
                with self.subTest(command=command, accepted=accepted):
                    self.assertTrue(validator.is_valid({CLASS_ID: accepted}))
            for rejected in (-1, -1.0, max_nm + 1, float(max_nm + 1), 6_000_000.5, 1.5, True, False, "100", None):
                with self.subTest(command=command, rejected=rejected):
                    self.assertFalse(validator.is_valid({CLASS_ID: rejected}))
            overflow = {str(uuid.UUID(int=index)): 1_000 for index in range(1, max_props + 2)}
            self.assertFalse(validator.is_valid(overflow))
            self.assertFalse(validator.is_valid(None))
            self.assertFalse(validator.is_valid([]))

    @unittest.skipUnless(shutil.which("node"), "Node.js is needed for the JavaScript pattern check")
    def test_published_property_name_pattern_matches_ecmascript_regex(self):
        """Evaluate the published ECMA-262 `propertyNames.pattern` directly in Node.js."""
        patterns = {schema["propertyNames"]["pattern"] for schema in self.schemas.values()}
        self.assertEqual(len(patterns), 1)
        pattern = next(iter(patterns))
        cases = [{"pattern": pattern, "text": CLASS_ID, "expected": True}] + [
            {"pattern": pattern, "text": text, "expected": False}
            for text in REJECTED_KEYS
            if text != NIL_CLASS_ID
        ]
        program = """
const fs = require('fs');
const cases = JSON.parse(fs.readFileSync(0, 'utf8'));
for (const item of cases) {
    if (new RegExp(item.pattern).test(item.text) !== item.expected) {
        throw new Error(JSON.stringify(item));
    }
}
"""
        subprocess.run(["node", "-e", program], input=json.dumps(cases), text=True, check=True, capture_output=True)


if __name__ == "__main__":
    unittest.main()
