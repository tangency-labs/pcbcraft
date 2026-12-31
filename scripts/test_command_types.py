"""Contract coverage and byte-for-byte regeneration for the MCP declarations."""

import contextlib
import io
import json
from pathlib import Path
import re
import tempfile
import unittest

import generate_command_types as generator


def snapshot(params, **entry):
    return {
        "command_api_version": 1,
        "commands": {"example.run": {"params": params, **entry}},
        "window_commands": {},
    }


class CommandTypes(unittest.TestCase):
    def test_current_catalog(self):
        source = generator.SCHEMAS / "command-contracts.json"
        contracts = json.loads(source.read_text(encoding="utf-8"))
        output = generator.generate(contracts)
        names = re.findall(r'^  "([^"]+)"\(options: ', output, re.MULTILINE)
        self.assertEqual(names, sorted([*contracts["commands"], *contracts["window_commands"]]))
        self.assertEqual(generator.OUTPUT.read_bytes(), output.encode("utf-8"))

    def test_library_source_needs_a_view_except_refresh_with_source(self):
        # The editor refuses every app.library_source action without a view except a refresh
        # that names its source; the generated client keeps that split on regeneration.
        source = generator.SCHEMAS / "command-contracts.json"
        contracts = json.loads(source.read_text(encoding="utf-8"))
        params = contracts["window_commands"]["app.library_source"]["params"]
        self.assertNotIn("view", params["required"])
        output = generator.SchemaTypes(contracts).render(params, params)
        self.assertIn('"view"?: number;', output)
        self.assertIn('"view": number;', output)
        self.assertIn('{\n  "view": number;\n} | {\n  "action": "refresh";\n  "source": string;\n}', output)

    def test_check_rejects_missing_and_crlf_without_rewriting(self):
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stderr(io.StringIO()):
            path = Path(directory) / "commands.d.ts"
            args = ["--output", str(path)]
            self.assertEqual(generator.main([*args, "--check"]), 1)
            self.assertEqual(generator.main(args), 0)
            self.assertEqual(generator.main([*args, "--check"]), 0)
            stale = path.read_bytes().replace(b"\n", b"\r\n")
            path.write_bytes(stale)
            self.assertEqual(generator.main([*args, "--check"]), 1)
            self.assertEqual(path.read_bytes(), stale)

    def test_references_nullable_fields_and_response(self):
        params = {
            "$defs": {"a/b": {"type": ["string", "null"]}},
            "type": "object",
            "properties": {
                "optional": {"type": "integer"},
                "required": {"$ref": "#/$defs/a~1b"},
            },
            "required": ["required"],
        }
        contracts = snapshot(params, response={"type": "array", "items": {"$ref": "#/$defs/status"}})
        contracts["$defs"] = {"status": {"oneOf": [{"const": "ok"}, {"type": "null"}]}}
        output = generator.generate(contracts)
        self.assertIn('"required": SchemaRef1;', output)
        self.assertIn('"optional"?: number;', output)
        self.assertIn("type SchemaRef1 = (string | null);", output)
        self.assertIn("): Array<SchemaRef2>;", output)
        self.assertIn('type SchemaRef2 = ("ok" | null);', output)
        params["properties"] = dict(reversed(params["properties"].items()))
        self.assertEqual(output, generator.generate(contracts))

    def test_recursive_result_and_dangling_pointer(self):
        node = {"type": "object", "properties": {"child": {"$ref": "#"}}}
        output = generator.generate(snapshot({"type": "object"}, result=node))
        self.assertIn('type SchemaRef1 = OpenRecord<{\n  "child"?: SchemaRef1;', output)
        with self.assertRaises(KeyError):
            generator.generate(snapshot({"$ref": "#/$defs/missing"}))

    def test_default_open_record_but_not_required_clause(self):
        params = {"type": "object", "required": ["id"]}
        output = generator.generate(snapshot(params))
        self.assertIn('"id": unknown;', output)
        self.assertIn("options: OpenRecord<{", output)
        closed = {
            "type": "object",
            "additionalProperties": False,
            "properties": {"id": {"type": "string"}},
            "allOf": [{"required": ["id"]}],
        }
        self.assertNotIn("OpenRecord<{", generator.generate(snapshot(closed)))

    def test_unconstrained_record_accepts_interfaces_but_maps_keep_value_types(self):
        for additional, expected in (
            (True, "object"),
            (False, "Record<string, never>"),
            ({"type": "string"}, "Record<string, string>"),
        ):
            params = {"type": "object", "additionalProperties": additional}
            self.assertIn(f"(options: {expected}):", generator.generate(snapshot(params)))

    def test_bare_object_guard_does_not_open_closed_branches(self):
        branch = {
            "type": "object",
            "additionalProperties": False,
            "properties": {"id": {"type": "string"}},
            "required": ["id"],
        }
        for keyword in ("oneOf", "anyOf", "allOf"):
            with self.subTest(keyword=keyword):
                output = generator.generate(snapshot({"type": "object", keyword: [branch]}))
                self.assertIn('"id": string;', output)
                self.assertIn("options: (object & {", output)
                self.assertNotIn("OpenRecord<{", output)

    def test_exclusive_required_keys_keep_their_types(self):
        params = {
            "type": "object",
            "properties": {"a": {"type": "string"}, "b": {"type": "integer"}},
            "oneOf": [{"required": ["a"]}, {"required": ["b"]}],
        }
        output = generator.generate(snapshot(params))
        self.assertIn('"a"?: string;', output)
        self.assertIn('"b"?: number;', output)
        self.assertIn('"a": string;\n    "b"?: never;', output)
        self.assertIn('"a"?: never;\n    "b": number;', output)

    def test_design_rule_definitions_exclude_the_other_forms(self):
        """A named set, an inline rule and a borrowing rule each forbid the others' fields."""
        source = generator.SCHEMAS / "command-contracts.json"
        contracts = json.loads(source.read_text(encoding="utf-8"))
        fields = {"kind", "scope", "priority", "enabled", "value_nm", "rule_set", "values"}
        shared = {"kind", "scope", "priority", "enabled"}
        for command in ("rules.create", "rules.update"):
            with self.subTest(command=command):
                definition = contracts["commands"][command]["params"]["properties"]["definition"]
                output = generator.SchemaTypes(contracts).render(definition, definition)
                branches = output.split(" & (", 1)[1].split("} | {")
                self.assertEqual(len(branches), 3)
                for branch, required in zip(branches, ({"values"}, shared | {"value_nm"}, shared | {"rule_set"})):
                    forbidden = set(re.findall(r'^  "([^"]+)"\?: never;', branch, re.MULTILINE))
                    self.assertEqual(set(re.findall(r'^  "([^"]+)": ', branch, re.MULTILINE)), required)
                    self.assertEqual(forbidden, fields - required)

    def test_exclusions_need_one_missing_name_and_a_required_only_guard(self):
        """Overlapping forms exclude one distinguishing name; other guards exclude nothing."""
        params = {
            "type": "object",
            "properties": {key: {"type": "string"} for key in "abcd"},
            "oneOf": [{"required": ["a", "b"]}, {"required": ["a", "c"]}, {"required": ["d"]}],
        }
        output = generator.generate(snapshot(params))
        self.assertIn('"a": string;\n    "b": string;\n    "c"?: never;\n    "d"?: never;', output)
        self.assertIn('"a": string;\n    "b"?: never;\n    "c": string;\n    "d"?: never;', output)
        # Forbidding either "a" or "b" alone would refuse valid input, so neither is excluded.
        self.assertIn('{\n    "d": string;\n  }', output)
        exclude = {"properties": {"a": False}}
        guarded = generator.generate(snapshot({**params, "allOf": [{"if": {"required": ["d"]}, "then": exclude}]}))
        self.assertIn('{\n    "a"?: never;\n    "d": string;\n  }', guarded)
        for guard in ({"required": ["b", "d"]}, {"required": ["d"], "properties": {"d": {"const": "x"}}}):
            with self.subTest(guard=guard):
                self.assertEqual(output, generator.generate(snapshot({**params, "allOf": [{"if": guard, "then": exclude}]})))

    def test_fence_route_and_constraint_only_branches_preserve_concrete_types(self):
        source = generator.SCHEMAS / "command-contracts.json"
        contracts = json.loads(source.read_text(encoding="utf-8"))
        params = contracts["commands"]["pcb.fence_route"]["params"]
        output = generator.SchemaTypes(contracts).render(params, params)
        self.assertIn(
            '{\n  "negative_tracks"?: never;\n  "pair"?: never;\n  "positive_tracks"?: never;\n  "tracks": Array<string>;\n}',
            output,
        )
        self.assertIn(
            '{\n  "negative_tracks": Array<string>;\n  "pair": string;\n  "positive_tracks": Array<string>;\n  "tracks"?: never;\n}',
            output,
        )
        self.assertNotIn(": unknown;", output)

        refined = {
            "type": "object",
            "properties": {"count": {"type": "integer"}, "items": {"type": "array", "items": {"type": "string"}}},
            "anyOf": [
                {"properties": {"count": {"minimum": 1}}, "required": ["count"]},
                {"properties": {"items": {"minItems": 1}}, "required": ["items"]},
            ],
        }
        refined_output = generator.generate(snapshot(refined))
        self.assertIn('"count": number;', refined_output)
        self.assertIn('"items": Array<string>;', refined_output)
        self.assertNotIn('"count": unknown;', refined_output)
        self.assertNotIn('"items": unknown;', refined_output)
