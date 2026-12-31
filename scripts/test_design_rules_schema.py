"""Regressions for published `rules.create` and `rules.update` schema validation."""

import json
import unittest
import uuid
from pathlib import Path

from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parent.parent
CONTRACTS = ROOT / "docs/schemas/command-contracts.json"

SAMPLE_ID = "01234567-89ab-4cde-8fab-0123456789ab"
MAX_SCOPE_IDS = 256
KIND_RANGES = {
    "clearance_nm": (0, 987_300_000),
    "min_track_width_nm": (0, 10_000_000),
    "edge_clearance_nm": (0, 987_300_000),
    "min_annular_ring_nm": (0, 987_300_000),
    "min_via_diameter_nm": (50_001, 10_000_000),
    "max_via_diameter_nm": (50_001, 10_000_000),
    "min_via_drill_nm": (50_000, 9_999_999),
    "max_via_drill_nm": (50_000, 9_999_999),
    "preferred_track_width_nm": (10_000, 10_000_000),
    "preferred_via_diameter_nm": (50_001, 10_000_000),
    "preferred_via_drill_nm": (50_000, 9_999_999),
}


def make_definition(kind="clearance_nm", value_nm=0, scope=None, enabled=None):
    """Build a valid design-rule definition object with optional field overrides."""
    return {
        "name": "Rule",
        "kind": kind,
        "scope": {} if scope is None else scope,
        "value_nm": value_nm,
        "priority": 0,
        "enabled": {"live": True, "full": True} if enabled is None else enabled,
    }


class DesignRulesSchemaTests(unittest.TestCase):
    """Evaluate published `rules.create` and `rules.update` `definition` schemas."""

    @classmethod
    def setUpClass(cls):
        """Load the published `definition` schemas for create and update."""
        contracts = json.loads(CONTRACTS.read_text(encoding="utf-8"))
        cls.schemas = {
            command: contracts["commands"][command]["params"]["properties"]["definition"]
            for command in ("rules.create", "rules.update")
        }
        cls.validators = {
            command: Draft202012Validator(schema, format_checker=Draft202012Validator.FORMAT_CHECKER)
            for command, schema in cls.schemas.items()
        }

    def test_scope_sets_enforce_non_empty_bounds_uniqueness_and_non_null(self):
        """Empty lists, over-limit lists, duplicates and explicit nulls fail; 1..256 unique UUIDs pass."""
        at_limit = [str(uuid.UUID(int=index)) for index in range(1, MAX_SCOPE_IDS + 1)]
        over_limit = [str(uuid.UUID(int=index)) for index in range(1, MAX_SCOPE_IDS + 2)]
        for command, schema in self.schemas.items():
            validator = self.validators[command]
            self.assertTrue(validator.is_valid(make_definition(scope={})))
            for term in ("boards", "net_classes", "nets"):
                term_schema = schema["properties"]["scope"]["properties"][term]
                self.assertEqual((term_schema["minItems"], term_schema["maxItems"], term_schema["uniqueItems"]), (1, MAX_SCOPE_IDS, True))
                self.assertTrue(validator.is_valid(make_definition(scope={term: [SAMPLE_ID]})))
                self.assertTrue(validator.is_valid(make_definition(scope={term: at_limit})))
                for bad_value in ([], over_limit, [SAMPLE_ID, SAMPLE_ID], None):
                    with self.subTest(command=command, term=term, bad_value=type(bad_value).__name__):
                        self.assertFalse(validator.is_valid(make_definition(scope={term: bad_value})))
            self.assertFalse(validator.is_valid(make_definition(scope={"boards": [SAMPLE_ID], "net_classes": None})))
            self.assertFalse(validator.is_valid(make_definition(scope={"boards": None, "net_classes": [SAMPLE_ID]})))

    def test_class_pairs_require_clearance_in_both_modes(self):
        """Cell constraints apply to either value source, but not to unary scopes."""
        pair = {"class_pair": [str(uuid.UUID(int=1)), str(uuid.UUID(int=2))]}
        for command, validator in self.validators.items():
            for source in ("value_nm", "rule_set"):
                cell = make_definition(scope=pair)
                if source == "rule_set":
                    del cell["value_nm"]
                    cell["rule_set"] = SAMPLE_ID
                with self.subTest(command=command, source=source):
                    self.assertTrue(validator.is_valid(cell))
                    for change in (
                        {"kind": "min_track_width_nm"},
                        {"enabled": {"live": False, "full": True}},
                        {"enabled": {"live": True, "full": False}},
                    ):
                        with self.subTest(change=change):
                            self.assertFalse(validator.is_valid({**cell, **change}))
                            self.assertTrue(validator.is_valid({**cell, **change, "scope": {}}))

    def test_definitions_take_exactly_one_form(self):
        """A named set, an inline rule and a borrowing rule are valid alone and refused when mixed."""
        inline = make_definition()
        reference = {**inline, "rule_set": SAMPLE_ID}
        del reference["value_nm"]
        shared = {"name": "Isolation", "values": {"clearance_nm": 300_000}}
        for command, validator in self.validators.items():
            with self.subTest(command=command):
                for definition in (inline, reference, shared):
                    self.assertTrue(validator.is_valid(definition))
                self.assertFalse(validator.is_valid({**inline, "rule_set": SAMPLE_ID}))
                self.assertFalse(validator.is_valid({"name": "Nothing"}))
                for field, value in [*reference.items(), ("value_nm", 0)]:
                    if field != "name":
                        with self.subTest(field=field):
                            self.assertFalse(validator.is_valid({**shared, field: value}))
                self.assertFalse(validator.is_valid({**inline, **shared}))
                self.assertFalse(validator.is_valid({**reference, **shared}))

    def test_positional_arrays_fail_for_definition_scope_and_enabled(self):
        """Object-shaped definition, scope and enabled schemas reject positional arrays."""
        for command, validator in self.validators.items():
            with self.subTest(command=command):
                self.assertFalse(validator.is_valid(["Rule", "clearance_nm", {}, 0, 0, {"live": True, "full": True}]))
                self.assertFalse(validator.is_valid(make_definition(scope=[None, None])))
                self.assertFalse(validator.is_valid(make_definition(scope=[[SAMPLE_ID], [SAMPLE_ID]])))
                self.assertFalse(validator.is_valid(make_definition(enabled=[True, False])))

    def test_per_kind_value_nm_ranges_match_property_bounds(self):
        """Every Property kind accepts its min/max bounds and rejects min-1, max+1 and non-integers."""
        for command, schema in self.schemas.items():
            validator = self.validators[command]
            self.assertEqual(set(schema["properties"]["kind"]["enum"]), set(KIND_RANGES))
            for kind, (min_nm, max_nm) in KIND_RANGES.items():
                for accepted in (min_nm, max_nm):
                    with self.subTest(command=command, kind=kind, accepted=accepted):
                        self.assertTrue(validator.is_valid(make_definition(kind=kind, value_nm=accepted)))
                for rejected in (min_nm - 1, max_nm + 1, 1.5, True, False, "100", None):
                    with self.subTest(command=command, kind=kind, rejected=rejected):
                        self.assertFalse(validator.is_valid(make_definition(kind=kind, value_nm=rejected)))


if __name__ == "__main__":
    unittest.main()
