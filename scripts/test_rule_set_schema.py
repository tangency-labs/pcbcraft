"""The published rule set schema accepts what the program writes and refuses other documents."""
import copy
import json
import unittest
import uuid
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

ROOT = Path(__file__).resolve().parent.parent
SCHEMA = ROOT / "docs/schemas/rule-set.schema.json"
TEMPLATE_SCHEMA = ROOT / "docs/schemas/rule-template-v1.schema.json"
CONTRACTS = ROOT / "docs/schemas/command-contracts.json"
# The engine tests read, write and import the same file.
FIXTURE = ROOT / "crates/engine/src/rule_set/fixtures/five-rules.json"
MISSING = object()


def read(path):
    """Read one JSON file."""
    return json.loads(path.read_text(encoding="utf-8"))


def changed(document, path, value):
    """Copy `document` with the field at `path` set, or removed for MISSING."""
    result = copy.deepcopy(document)
    owner = result
    for key in path[:-1]:
        owner = owner[key]
    if value is MISSING:
        del owner[path[-1]]
    else:
        owner[path[-1]] = value
    return result


class RuleSetSchemaTests(unittest.TestCase):
    """Check the schema against the shared fixture and the command contract."""

    @classmethod
    def setUpClass(cls):
        """Load the schema and the shared fixture."""
        cls.schema = read(SCHEMA)
        Draft202012Validator.check_schema(cls.schema)
        cls.validator = Draft202012Validator(cls.schema)
        cls.document = read(FIXTURE)

    def accepts(self, document):
        """Whether the schema accepts `document`."""
        return self.validator.is_valid(document)

    def test_the_fixture_validates(self):
        """The fixture has five rules and two classes and uses both scope terms of format 1."""
        self.validator.validate(self.document)
        self.assertEqual((len(self.document["scoped_rules"]), len(self.document["net_classes"])), (5, 2))
        used = {term for rule in self.document["scoped_rules"] for term in rule["scope"]}
        self.assertEqual(used, {"boards", "net_classes"})

    def test_sections_are_optional(self):
        """Each section may be left out or empty, but not null."""
        for section in ("board", "net_classes", "scoped_rules"):
            with self.subTest(section=section):
                self.assertTrue(self.accepts(changed(self.document, [section], MISSING)))
                self.assertFalse(self.accepts(changed(self.document, [section], None)))
        for section in ("net_classes", "scoped_rules"):
            self.assertTrue(self.accepts(changed(self.document, [section], [])))

    def test_drill_and_slot_limits_need_format_2(self):
        """Format 2 needs a board limit that differs from its default, or any class limit."""
        second = changed(self.document, ["format"], "pcbcraft-rule-set/2")
        values, rules = ["board", "values"], ["net_classes", 0, "rules"]
        self.assertFalse(self.accepts(second))
        self.assertFalse(self.accepts(changed(second, ["board"], MISSING)))
        limits = [([*values, "min_non_plated_drill_nm"], 500_000), ([*values, "max_plated_slot_width_nm"], 6_000_000),
                  ([*rules, "min_plated_drill_nm"], 0), ([*rules, "max_plated_slot_width_nm"], 100_000_000)]
        for path, value in limits:
            with self.subTest(path=path):
                self.assertTrue(self.accepts(changed(second, path, value)))
                self.assertFalse(self.accepts(changed(self.document, path, value)))
        for field, default in (("min_plated_drill_nm", 0), ("max_plated_drill_nm", 100_000_000)):
            with self.subTest(field=field):
                # A board limit at its default belongs in neither format on its own, not even
                # beside a class limit, but may accompany another board limit in format 2.
                for document in (self.document, second, changed(second, *limits[2])):
                    self.assertFalse(self.accepts(changed(document, [*values, field], default)))
                self.assertTrue(self.accepts(changed(changed(second, *limits[0]), [*values, field], default)))
        self.assertFalse(self.accepts(changed(second, [*rules, "min_non_plated_drill_nm"], 0)))

    def test_other_documents_are_refused(self):
        """Unknown fields, formats and IDs, missing fields and values out of range fail."""
        rule, board, net_class = ["scoped_rules", 0], ["board"], ["net_classes", 0]
        nil = str(uuid.UUID(int=0))
        for path, value in [
            (["format"], "pcbcraft-rule-set/3"),
            (["revision"], 1),
            (["source_board"], MISSING),
            (["source_board"], nil),
            (["name"], ""),
            ([*board, "id"], str(uuid.UUID(int=1))),
            ([*board, "values", "clearance_nm"], MISSING),
            ([*board, "values", "clearance_nm"], -1),
            ([*board, "hole_spacing"], None),
            ([*board, "hole_spacing"], {}),
            ([*board, "solder_mask"], {}),
            ([*board, "parallel_runs", 0, "classes"], [None]),
            ([*net_class, "revision"], 1),
            ([*net_class, "authored_intent"], {}),
            ([*net_class, "clearance_to"], {"Power": 1}),
            ([*net_class, "rules", "width"], 1),
            ([*rule, "revision"], 1),
            ([*rule, "enabled"], {"live": True}),
            ([*rule, "scope", "layers"], []),
            ([*rule, "scope", "nets"], [str(uuid.UUID(int=7))]),
            ([*rule, "scope", "boards"], []),
            ([*rule, "kind"], "width"),
            ([*rule, "value_nm"], 1.5),
            (["scoped_rules", 4, "value_nm"], 10_000_000),
        ]:
            with self.subTest(path=path, value=value):
                self.assertFalse(self.accepts(changed(self.document, path, value)))

    def test_values_match_the_commands(self):
        """The file takes the same fields and ranges as the commands that edit the rules."""
        commands = read(CONTRACTS)["commands"]
        board = commands["pcb.set_rules"]["params"]["properties"]
        net_class = commands["net_classes.create"]["params"]["properties"]
        rule = commands["rules.create"]["params"]["properties"]["definition"]
        defs = self.schema["$defs"]
        values = next(option for option in board["rules"]["oneOf"] if option["type"] == "object")
        self.assertEqual(defs["board"]["properties"]["values"], values)
        for field in ("hole_spacing", "solder_mask"):
            # A command clears these with an empty object; a file leaves them out instead.
            self.assertEqual(defs["board"]["properties"][field], {**board[field], "minProperties": 1})
        runs, published = defs["board"]["properties"]["parallel_runs"], board["parallel_runs"]
        self.assertEqual(runs["maxItems"], published["maxItems"])
        for field in ("layers", "gap_nm", "length_nm"):
            self.assertEqual(runs["items"]["properties"][field], published["items"]["properties"][field])
        self.assertEqual(set(runs["items"]["properties"]), set(published["items"]["properties"]))
        for field in ("rules", "thermal"):
            self.assertEqual(defs["net_class"]["properties"][field], net_class[field])
        for field in ("kind", "priority", "enabled"):
            self.assertEqual(defs["scoped_rule"]["properties"][field], rule["properties"][field])
        self.assertEqual(defs["scoped_rule"]["allOf"], rule["allOf"])
        self.assertEqual(set(defs["scoped_rule"]["properties"]), {"id", *rule["properties"]})


class RuleTemplateSchemaTests(unittest.TestCase):
    """Check the published versioned rule-template schema alongside rule-set.schema.json."""

    @classmethod
    def setUpClass(cls):
        """Load both schemas into a local registry so $ref resolves offline."""
        cls.rule_set_schema = read(SCHEMA)
        cls.schema = read(TEMPLATE_SCHEMA)
        Draft202012Validator.check_schema(cls.schema)
        registry = Registry().with_resources([
            (cls.rule_set_schema["$id"], Resource.from_contents(cls.rule_set_schema)),
            (cls.schema["$id"], Resource.from_contents(cls.schema)),
        ])
        cls.validator = Draft202012Validator(cls.schema, registry=registry)
        cls.minimal = {
            "format": "pcbcraft-rule-template/1",
            "net_classes": [],
            "scoped_rules": [],
        }
        cls.full = {
            "format": "pcbcraft-rule-template/1",
            "board": {
                "values": {
                    "clearance_nm": 150000,
                    "min_track_width_nm": 120000,
                    "edge_clearance_nm": 250000,
                    "min_annular_ring_nm": 100000,
                    "min_via_diameter_nm": 450000,
                    "max_via_diameter_nm": 2000000,
                    "min_via_drill_nm": 200000,
                    "max_via_drill_nm": 1000000,
                    "preferred_track_width_nm": 200000,
                    "preferred_via_diameter_nm": 600000,
                    "preferred_via_drill_nm": 300000,
                    "min_plated_drill_nm": 250000,
                },
                "hole_spacing": {"hole_to_hole_nm": 250000},
                "solder_mask": {"min_mask_sliver_nm": 100000},
                "parallel_runs": [
                    {"classes": [0, None], "layers": "same", "gap_nm": 300000, "length_nm": 20000000},
                ],
            },
            "net_classes": [
                {"rules": {"clearance_nm": 200000}, "clearance_to": {"1": 400000}, "thermal": {"connection": "solid"}},
                {"rules": {"min_track_width_nm": 120000}},
            ],
            "scoped_rules": [
                {
                    "kind": "min_track_width_nm",
                    "scope": {"boards": [0], "net_classes": [1], "nets": [0]},
                    "value_nm": 300000,
                    "priority": 1,
                    "enabled": {"live": True, "full": True},
                }
            ],
        }

    def accepts(self, document):
        """Whether the template schema accepts `document`."""
        return self.validator.is_valid(document)

    def test_valid_templates_validate(self):
        """Minimal and full templates validate against rule-template-v1.schema.json."""
        self.validator.validate(self.minimal)
        self.validator.validate(self.full)

    def test_project_fields_and_bad_slots_are_refused(self):
        """Project names/IDs, bad slot keys, out-of-range slots and default-only drill fields fail."""
        for path, value in [
            (["format"], "pcbcraft-rule-template/2"),
            (["name"], "Project name"),
            (["source_board"], str(uuid.UUID(int=1))),
            (["net_classes"], MISSING),
            (["scoped_rules"], MISSING),
            (["board", "values", "min_plated_drill_nm"], 0),
            (["board", "hole_spacing"], {}),
            (["board", "solder_mask"], {}),
            (["board", "parallel_runs", 0, "classes"], [256, None]),
            (["net_classes", 0, "name"], "Power"),
            (["net_classes", 0, "id"], str(uuid.UUID(int=1))),
            (["net_classes", 0, "clearance_to"], {"01": 400000}),
            (["net_classes", 0, "clearance_to"], {"256": 400000}),
            (["scoped_rules", 0, "name"], "Wide tracks"),
            (["scoped_rules", 0, "id"], str(uuid.UUID(int=2))),
            (["scoped_rules", 0, "scope", "net_classes"], []),
            (["scoped_rules", 0, "scope", "net_classes"], [256]),
        ]:
            with self.subTest(path=path, value=value):
                self.assertFalse(self.accepts(changed(self.full, path, value)))

    def test_template_apply_command_contracts(self):
        """rules.preview_template_apply and rules.apply_template contracts accept valid params."""
        commands = read(CONTRACTS)["commands"]
        for cmd in ("rules.preview_template_apply", "rules.apply_template"):
            params = commands[cmd]["params"]
            validator = Draft202012Validator(params)
            base = {
                "template": self.full,
                "bindings": {
                    "boards": {"0": str(uuid.UUID(int=1))},
                    "net_classes": {
                        "0": str(uuid.UUID(int=2)),
                        "1": {"create": "High speed"},
                    },
                    "nets": {"0": str(uuid.UUID(int=3))},
                    "scoped_rules": {"0": {"create": "Wide tracks"}},
                },
            }
            if cmd == "rules.apply_template":
                base["expected_revision"] = 1
                base["acceptance"] = "a" * 64
            validator.validate(base)
            self.assertFalse(validator.is_valid({**base, "bindings": {"unknown": {}}}))
            self.assertFalse(validator.is_valid({**base, "bindings": {"net_classes": {"0": {"create": ""}}}}))


if __name__ == "__main__":
    unittest.main()
