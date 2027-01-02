"""Published library schemas cover real native records and reject lossy/ambiguous encodings."""
import copy
import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("library_schema_checker", ROOT / "scripts/check-library-schemas.py")
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class LibrarySchemaTests(unittest.TestCase):
    """Exercise actual fixtures, version boundaries and canonical numeric values."""

    @classmethod
    def setUpClass(cls):
        cls.checks = checker.validators()
        cls.common = json.loads((ROOT / "docs/schemas/library-common-v1.schema.json").read_text())
        cls.part = checker.read_json(ROOT / "examples/native-parts/parts/resistor.json")
        cls.category = checker.read_json(ROOT / "examples/native-parts/categories/resistor.json")
        cls.symbol = checker.read_json(ROOT / "examples/native-parts/symbols/resistor.json")

    def test_land_pattern_command_source_and_family(self):
        # The generated command catalog is repository metadata, not a native library record.
        with (ROOT / "docs/schemas/command-contracts.json").open(encoding="utf-8") as snapshot:
            contracts = json.load(snapshot, object_pairs_hook=checker.distinct_object)["commands"]
        schema = checker.Draft202012Validator(contracts["library.check_land_pattern_deviation"]["params"])
        chip = {"family": "chip", "density": "b", "nominal_length_nm": 1600000,
                "lead_span": {"min_nm": 1500000.0, "max_nm": 1700000},
                "terminal_length": {"min_nm": 200000, "max_nm": 500000},
                "terminal_width": {"min_nm": 700000, "max_nm": 900000},
                "fabrication_tolerance_nm": 100000, "placement_tolerance_nm": 50000}
        ref = {"library": "basic-components", "definition": "resistor-0603", "definition_revision": 4.0}
        schema.validate({**ref, "input": chip, "tolerance_nm": 1.0})
        for source in [{}, {"library": "basic-components"}, {**ref, "item": {}}, {"item": {}, "definition_revision": 1}]:
            self.assertFalse(schema.is_valid({**source, "input": chip}), source)
        for wrong in [{**chip, "pitch_nm": 123}, {**chip, "family": "gull_wing"}, {k: v for k, v in chip.items() if k != "nominal_length_nm"}]:
            self.assertFalse(schema.is_valid({**ref, "input": wrong}), wrong)
        self.assertFalse(schema.is_valid({**ref, "input": chip, "tolerance_nm": 1.5}))

        gull = {**chip, "family": "gull_wing", "pin_count": 8, "pitch_nm": 1270000,
                "body_width": {"min_nm": 3800000, "max_nm": 4000000}}
        del gull["nominal_length_nm"]
        for valid in [chip, gull]:
            schema.validate({**ref, "input": valid})
            for key in ["family", "density", "lead_span", "terminal_length", "terminal_width", "body_width"]:
                if key not in valid:
                    continue
                value = valid[key]
                alternate = {value: None} if isinstance(value, str) else [value["min_nm"], value["max_nm"]]
                with self.subTest(family=valid["family"], field=key):
                    self.assertFalse(schema.is_valid({**ref, "input": {**valid, key: alternate}}))

    def test_bundled_and_example_records_validate_offline(self):
        checker.validate([], [])

    def test_part_keeps_drawing_manufacturer_and_instance_ownership_separate(self):
        validator = self.checks[checker.FORMATS["pcbcraft-part/1"]]
        validator.validate(self.part)
        for key, value in [("manufacturer", "Vendor"), ("mpn", "ABC"), ("reference", "R1"),
                           ("pads", []), ("drawing", []), ("stock", 100), ("price", 1)]:
            with self.subTest(key=key):
                changed = copy.deepcopy(self.part)
                changed[key] = value
                self.assertFalse(validator.is_valid(changed))
        uncategorized = copy.deepcopy(self.part)
        del uncategorized["category"]
        uncategorized["packages"] = {}
        validator.validate(uncategorized)
        uncategorized["fixed_parameters"] = {"pcbcraft:resistance": {"type": "quantity", "value": "0.1", "unit": "Ohm"}}
        self.assertFalse(validator.is_valid(uncategorized))

    def test_manufacturer_metadata_and_instance_requirements(self):
        manufacturer = checker.read_json(ROOT / "examples/native-parts/manufacturer-parts/test-resistor-100m.json")
        validator = self.checks[checker.FORMATS["pcbcraft-manufacturer-part/1"]]
        validator.validate(manufacturer)
        for field, value in [("stock", 10), ("price", 1), ("datasheet", "file:///tmp/test.pdf")]:
            changed = copy.deepcopy(manufacturer)
            changed[field] = value
            self.assertFalse(validator.is_valid(changed))
        selection = {"definition": manufacturer["part"], "package": "0603", "requirements": {
            "pcbcraft:resistance": {"operator": "range", "minimum": {"type": "quantity", "value": "0.1", "unit": "Ohm"},
                                    "maximum": {"type": "quantity", "value": "100", "unit": "Ohm"}}}}
        validator = self.checks["urn:pcbcraft:schema:part-selection:15"]
        validator.validate(selection)
        selection["requirements"]["pcbcraft:resistance"]["minimum"]["unit"] = "mOhm"
        self.assertFalse(validator.is_valid(selection))

    def test_multipad_placement_requires_extended_vocabulary(self):
        placement = {"id": 1, "component": 2, "library": "parts-demo", "definition": "test", "definition_revision": 1,
                     "x_nm": 0, "y_nm": 0, "mapping": {"1": ["1", "EP"], "2": "2"}, "unconnected_pads": ["MH"]}
        self.checks["urn:pcbcraft:schema:footprint-placement:17"].validate(placement)
        self.assertFalse(self.checks["urn:pcbcraft:schema:footprint-placement:15"].is_valid(placement))
        placement["mapping"]["1"] = ["1", "1"]
        self.assertFalse(self.checks["urn:pcbcraft:schema:footprint-placement:17"].is_valid(placement))

    def test_discovered_records_must_match_their_directory(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "parts" / "wrong-kind.json"
            path.parent.mkdir()
            path.write_text(json.dumps(self.category))
            with self.assertRaisesRegex(ValueError, "does not belong in parts/"):
                checker.validate([], [source])
            checker.validate([path], [])

    def test_lifecycle_assertions_are_discovered_and_validated(self):
        assertion = {"format": "pcbcraft-lifecycle-assertion/1",
                     "address": {"library": "lifecycle-demo", "id": "drawing-assessment", "revision": 1},
                     "target": {"library": "lifecycle-demo", "kind": "symbol", "id": "resistor", "revision": 1},
                     "scheme": {"library": "pcbcraft", "id": "lifecycle", "revision": 1},
                     "state": "released", "reason": "Drawing review completed",
                     "provenance": {"publisher": "Lifecycle demo"}}
        validator = self.checks[checker.FORMATS[assertion["format"]]]
        validator.validate(assertion)
        validator.validate({"assertions": [assertion], "policies": [{"scheme": assertion["scheme"], "states": [
            {"id": "released", "label": "Released", "disposition": "released"}]}]})
        for change in [{"format": "pcbcraft-lifecycle-assertion/2"}, {"reason": None}, {"unexpected_field": True},
                       {"state": "Released"}, {"address": {**assertion["address"], "revision": 0}}]:
            with self.subTest(change=change):
                self.assertFalse(validator.is_valid({**assertion, **change}))
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "lifecycle-assertions" / "drawing-assessment.r1.json"
            path.parent.mkdir()
            path.write_text(json.dumps(assertion))
            checker.validate([], [source])
            path.write_text(json.dumps({**assertion, "unknown": 1}))
            with self.assertRaisesRegex(ValueError, "drawing-assessment.r1.json"):
                checker.validate([], [source])
            path.write_text(json.dumps(self.category))
            with self.assertRaisesRegex(ValueError, "does not belong in lifecycle-assertions/"):
                checker.validate([], [source])

    def test_every_published_schema_has_an_identifier(self):
        for path in sorted((ROOT / "docs/schemas").glob("*.schema.json")):
            with self.subTest(path=path.name):
                self.assertIsInstance(checker.read_json(path).get("$id"), str)

    def test_release_wrapper_validates_enclosed_native_record(self):
        release = {"format": checker.RELEASE_FORMAT, "change": {"reason": "error_fix", "note": "Fix pin name"},
                   "native": json.dumps(self.symbol)}
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "symbols" / "resistor.pcrelease.json"
            path.parent.mkdir()
            path.write_text(json.dumps(release), encoding="utf-8")
            checker.validate([path], [])
            checker.validate([], [source])

            bad_native = copy.deepcopy(self.symbol)
            del bad_native["category"]
            cases = [(json.dumps(bad_native), "'category' is a required property"),
                     ('{"format":"pcbcraft-symbol/3","format":"pcbcraft-symbol/3"}', "Duplicate JSON key"),
                     (json.dumps(release), "Unsupported native record format")]
            for native, error in cases:
                with self.subTest(error=error):
                    path.write_text(json.dumps(dict(release, native=native)), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, error):
                        checker.validate([path], [])

            path.write_text(json.dumps(dict(release, native=json.dumps(self.category))), encoding="utf-8")
            checker.validate([path], [])
            with self.assertRaisesRegex(ValueError, "does not belong in symbols/"):
                checker.validate([], [source])
            path.write_text(json.dumps(release), encoding="utf-8")
            path.rename(path.with_name("resistor.json"))
            with self.assertRaisesRegex(ValueError, "suffix"):
                checker.validate([], [source])

    def test_legacy_release_suffix_and_malformed_wrapper_diagnostics(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "symbols" / "resistor.pcrelease.json"
            path.parent.mkdir()
            path.write_text(json.dumps(self.symbol), encoding="utf-8")
            checker.validate([], [source])

            broken = {"format": checker.RELEASE_FORMAT, "change": {"reason": "other"},
                      "native": json.dumps(self.symbol)}
            path.write_text(json.dumps(broken), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "'note' is a required property"):
                checker.validate([], [source])

    def test_offline_release_decoder_requires_unicode_scalar_notes(self):
        fixture = ROOT / "crates/engine/tests/fixtures/library-release-note-escapes.json"
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "symbols" / "resistor.pcrelease.json"
            path.parent.mkdir()
            for literal, expected in json.loads(fixture.read_text(encoding="utf-8")):
                with self.subTest(literal=literal):
                    raw = ('{"format":"' + checker.RELEASE_FORMAT + '","change":{"reason":"other","note":' + literal
                           + '},"native":' + json.dumps(json.dumps(self.symbol)) + '}')
                    path.write_text(raw, encoding="utf-8")
                    if expected:
                        checker.validate([], [source])
                    else:
                        with self.assertRaisesRegex(ValueError, r"Unicode scalar values|does not match"):
                            checker.validate([], [source])

    def test_offline_release_decoder_rejects_surrogates_inside_enclosed_native(self):
        base_native = json.dumps(self.symbol)
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            path = source / "symbols" / "resistor.pcrelease.json"
            path.parent.mkdir()
            for escape in (r"\ud800", r"\udc00", r"\udc00\ud800", r"\ud800\u0041"):
                with self.subTest(escape=escape):
                    bad_native = base_native.replace('"name": "Resistor"', f'"name": "Bad {escape}"')
                    self.assertNotEqual(bad_native, base_native)
                    release = {"format": checker.RELEASE_FORMAT, "change": {"reason": "other", "note": "Check native"},
                               "native": bad_native}
                    path.write_text(json.dumps(release), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "Unicode scalar values"):
                        checker.validate([], [source])
            good_native = base_native.replace('"name": "Resistor"', r'"name": "Good \ud83d\ude00"')
            release = {"format": checker.RELEASE_FORMAT, "change": {"reason": "other", "note": "Check native"},
                       "native": good_native}
            path.write_text(json.dumps(release), encoding="utf-8")
            checker.validate([], [source])

    def test_release_note_schema_matches_runtime_contract(self):
        validator = self.checks[checker.RELEASE_SCHEMA]
        cases_path = ROOT / "crates/engine/tests/fixtures/library-release-notes.json"
        cases = json.loads(cases_path.read_text(encoding="utf-8"))
        cases.extend([("é" * 1024, True), ("é" * 1025, False)])
        for note, expected in cases:
            with self.subTest(note=note):
                release = {"format": checker.RELEASE_FORMAT, "change": {"reason": "error_fix", "note": note},
                           "native": json.dumps(self.symbol)}
                self.assertEqual(validator.is_valid(release), expected)

    def test_symbol_binding_is_explicit_and_versioned(self):
        validator = self.checks[checker.FORMATS["pcbcraft-symbol/3"]]
        validator.validate(self.symbol)
        missing = copy.deepcopy(self.symbol)
        del missing["category"]
        self.assertFalse(validator.is_valid(missing))
        for version in (1, 2):
            old = copy.deepcopy(self.symbol)
            old["format"] = f"pcbcraft-symbol/{version}"
            self.assertFalse(self.checks[checker.FORMATS[old["format"]]].is_valid(old))
            del old["category"]
            self.checks[checker.FORMATS[old["format"]]].validate(old)

    def test_terminal_pull_settings(self):
        # Common terminals (1–4), alternate functions (5) and exact pins (6 and later).
        for version in (1, 5, 6):
            with self.subTest(version=version):
                symbol = copy.deepcopy(self.symbol)
                symbol["format"] = f"pcbcraft-symbol/{version}"
                if version == 1:
                    del symbol["category"]
                validator = self.checks[checker.FORMATS[symbol["format"]]]
                validator.validate(symbol)
                terminal = symbol["terminals"][0]
                for direction, bounds in (("none", {"min_ohms": 1}), ("down", {"max_ohms": 10000}),
                                          ("up", {"min_ohms": 1000, "max_ohms": 10000})):
                    terminal.update(internal_pull=direction, pull_resistance_range=bounds)
                    validator.validate(symbol)
                for invalid in ("sideways", None):
                    terminal["internal_pull"] = invalid
                    self.assertFalse(validator.is_valid(symbol))
                del terminal["internal_pull"]
                for invalid in (None, {}, {"min_ohms": 0}, {"max_ohms": -1}, {"min_ohms": 1.5},
                                {"min_ohms": 1, "max_ohms": None}, {"max_ohms": 2**64}, {"ohms": 1}):
                    terminal["pull_resistance_range"] = invalid
                    self.assertFalse(validator.is_valid(symbol))

    def test_multiunit_extension_is_versioned_and_bounded(self):
        symbol = checker.read_json(ROOT / "examples/native-parts/symbols/dual-amplifier.json")
        self.checks[checker.FORMATS["pcbcraft-symbol/4"]].validate(symbol)
        self.checks["urn:pcbcraft:schema:symbol"].validate(symbol)
        for version in (1, 2, 3):
            changed = copy.deepcopy(symbol)
            changed["format"] = f"pcbcraft-symbol/{version}"
            self.assertFalse(self.checks[checker.FORMATS[changed["format"]]].is_valid(changed))
        for count in (0, 33):
            changed = copy.deepcopy(symbol)
            changed["units"] = [symbol["units"][0]] * count
            self.assertFalse(self.checks[checker.FORMATS["pcbcraft-symbol/4"]].is_valid(changed))

    def test_exact_pin_positions_and_pinless_units_require_version_six(self):
        exact = copy.deepcopy(self.symbol)
        exact["format"] = "pcbcraft-symbol/6"
        exact["units"][0]["pins"][0]["at_nm"] = [-15000001, 750000]
        validator = self.checks["urn:pcbcraft:schema:symbol"]
        validator.validate(exact)
        legacy = copy.deepcopy(exact)
        legacy["format"] = "pcbcraft-symbol/5"
        self.assertFalse(validator.is_valid(legacy))
        exact["units"][0]["pins"][0]["at_nm"] = [100000001, 0]
        self.assertFalse(validator.is_valid(exact))
        exact["units"][0]["pins"] = []
        exact["terminals"] = []
        validator.validate(exact)
        exact["format"] = "pcbcraft-symbol/5"
        self.assertFalse(validator.is_valid(exact))

    def test_alternate_pin_functions_are_versioned_and_bounded(self):
        symbol = checker.read_json(ROOT / "examples/native-parts/symbols/dual-amplifier.json")
        symbol["format"] = "pcbcraft-symbol/5"
        validator = self.checks["urn:pcbcraft:schema:symbol"]
        terminal = symbol["terminals"][0]
        validator.validate(symbol)
        terminal["alternates"] = [{"name": "ADC_IN", "electrical_type": "input"}]
        validator.validate(symbol)
        for invalid in ([], None, [{"name": "ADC_IN", "electrical_type": "unknown"}],
                        [{"name": str(i), "electrical_type": "input"} for i in range(17)]):
            broken = copy.deepcopy(symbol)
            broken["terminals"][0]["alternates"] = invalid
            self.assertFalse(validator.is_valid(broken))
        large = copy.deepcopy(symbol)
        count = len(large["terminals"])
        large["terminals"].extend({"id": f"T{i}", "electrical_type": "input"} for i in range(count, 1024))
        validator.validate(large)
        large["terminals"].append({"id": "T1024", "electrical_type": "input"})
        self.assertFalse(validator.is_valid(large))
        symbol["format"] = "pcbcraft-symbol/4"
        self.assertFalse(validator.is_valid(symbol))

    def test_units_are_canonical_and_bound_to_the_declared_quantity(self):
        validator = self.checks[checker.FORMATS["pcbcraft-category/1"]]
        for unit in ["mOhm", "Ω", "V", "ohms"]:
            changed = copy.deepcopy(self.category)
            changed["fields"]["pcbcraft:resistance"]["value_type"]["unit"] = unit
            self.assertFalse(validator.is_valid(changed))
        common = self.checks["urn:pcbcraft:schema:library-common:1"]
        value_validator = common.evolve(schema={"$ref": "urn:pcbcraft:schema:library-common:1#/$defs/parameter_value"})
        value_validator.validate({"type": "quantity", "value": "0.1", "unit": "Ohm"})
        for value in [{"type": "quantity", "value": 0.1, "unit": "Ohm"},
                      {"type": "quantity", "value": "100", "unit": "mOhm"},
                      {"type": "quantity", "value": "0.10", "unit": "Ohm"},
                      {"type": "quantity", "value": "1e-1", "unit": "Ohm"},
                      {"type": "quantity", "value": "-0", "unit": "Ohm"}]:
            self.assertFalse(value_validator.is_valid(value), value)

    def test_optional_drawings_are_versioned_and_pin_maps_require_a_symbol(self):
        """Format 2 permits independent drawings without weakening the retained format 1."""
        validator = self.checks[checker.FORMATS["pcbcraft-part/2"]]
        part = copy.deepcopy(self.part)
        part["format"] = "pcbcraft-part/2"
        validator.validate(part)
        del part["symbol"]
        self.assertFalse(validator.is_valid(part))
        for package in part["packages"].values():
            package["mapping"] = {}
            package.pop("unconnected_pads", None)
        validator.validate(part)
        part["packages"] = {}
        validator.validate(part)
        part["symbol"] = None
        self.assertFalse(validator.is_valid(part))
        del part["symbol"]
        part["format"] = "pcbcraft-part/1"
        self.assertFalse(self.checks[checker.FORMATS["pcbcraft-part/1"]].is_valid(part))

    def test_pin_identifiers_and_mapping_are_preserved(self):
        validator = self.checks[checker.FORMATS["pcbcraft-part/1"]]
        value = copy.deepcopy(self.part)
        package = value["packages"]["0603"]
        package["mapping"]["1"] = ["01", "EP"]
        package["unconnected_pads"] = ["SHIELD"]
        validator.validate(value)
        for pads in [[], ["01", "01"], ["01\n"]]:
            package["mapping"]["1"] = pads
            self.assertFalse(validator.is_valid(value))

    def test_model_record_holds_geometry_by_hash_and_only_a_canonical_source_frame(self):
        validator = self.checks[checker.FORMATS["pcbcraft-model/1"]]
        model = {"format": "pcbcraft-model/1", "library": "parts-demo", "id": "sot-23", "revision": 1,
                 "name": "SOT-23 body", "license": "CC0-1.0",
                 "source": {"kind": "original", "reference": "pcbcraft", "locator": "tests"},
                 "redistribution": "allowed",
                 "geometry": {"kind": "step", "sha256": "0" * 63 + "a", "size_bytes": 1024}}
        validator.validate(model)
        framed = copy.deepcopy(model)
        framed["source_frame"] = {"up_axis": "y", "origin_offset": {"x_nm": 0, "y_nm": 0, "z_nm": -350000}}
        validator.validate(framed)
        invalid = [
            ("placement", {"x_nm": 0}), ("bounds", [0, 0, 0]), ("unit", "mm"), ("scale", 1),
            ("redistribution", "maybe"), ("geometry", {"kind": "glb", "sha256": "0" * 64, "size_bytes": 1}),
            ("geometry", {"kind": "step", "sha256": "A" * 64, "size_bytes": 1}),
            ("geometry", {"kind": "step", "sha256": "0" * 64, "size_bytes": 0}),
            ("geometry", {"kind": "step", "sha256": "0" * 64, "size_bytes": 64 * 1024 * 1024 + 1}),
            ("source_frame", {}), ("source_frame", {"up_axis": "z"}),
            ("source_frame", {"origin_offset": {"x_nm": 0, "y_nm": 0, "z_nm": 0}}),
            ("source_frame", {"origin_offset": {"x_nm": 100000001, "y_nm": 0, "z_nm": 0}}),
            ("source_frame", {"unit": "mm"}),
        ]
        for field, value in invalid:
            with self.subTest(field=field, value=value):
                changed = copy.deepcopy(model)
                changed[field] = value
                self.assertFalse(validator.is_valid(changed))
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            (source / "models").mkdir()
            (source / "models" / "sot-23.r1.json").write_text(json.dumps(model))
            checker.validate([], [source])
            (source / "models" / "wrong-kind.json").write_text(json.dumps(self.category))
            with self.assertRaisesRegex(ValueError, "does not belong in models/"):
                checker.validate([], [source])

    def test_duplicate_keys_are_rejected_before_validation(self):
        with self.assertRaisesRegex(ValueError, "Duplicate JSON key"):
            json.loads('{"field":1,"field":2}', object_pairs_hook=checker.distinct_object)

    @unittest.skipUnless(shutil.which("node"), "Node.js is needed for cross-language regex validation")
    def test_decimal_patterns_agree_in_python_and_javascript(self):
        common = self.checks["urn:pcbcraft:schema:library-common:1"]
        validator = common.evolve(schema=self.common["$defs"]["decimal"])
        pattern = self.common["$defs"]["decimal"]["pattern"]
        cases = []
        for value in ["0", "0.1", "-0.1", "1", "1" * 36, "0." + "0" * 17 + "1",
                      "00", "1.0", "1e3", "1\n", "1" * 37, "0." + "0" * 18 + "1"]:
            cases.append({"pattern": pattern, "text": value, "expected": validator.is_valid(value)})
        program = "const cases=JSON.parse(require('fs').readFileSync(0,'utf8'));for(const c of cases){if(new RegExp(c.pattern).test(c.text)!==c.expected)throw new Error(JSON.stringify(c));}"
        subprocess.run(["node", "-e", program], input=json.dumps(cases), text=True, check=True, capture_output=True)

    def test_lifecycle_text_rules_match_runtime_and_cross_language_regex(self):
        validator = self.checks["urn:pcbcraft:schema:lifecycle:1"]
        assertion = {
            "format": "pcbcraft-lifecycle-assertion/1",
            "address": {"library": "lifecycle-demo", "id": "drawing-assessment", "revision": 1},
            "target": {"library": "lifecycle-demo", "kind": "symbol", "id": "resistor", "revision": 1},
            "scheme": {"library": "pcbcraft", "id": "lifecycle", "revision": 1},
            "state": "draft",
            "reason": "é" * 4096,
            "provenance": {"publisher": "é" * 256},
        }
        validator.validate(assertion)
        policy = {
            "scheme": {"library": "pcbcraft", "id": "lifecycle", "revision": 1},
            "states": [{"id": "draft", "label": "é" * 256, "disposition": "draft"}],
        }
        assessments = {"assertions": [assertion], "policies": [policy]}
        validator.validate(assessments)
        for bad_reason in ["", " ", " Drawing review", "Drawing review ", "Drawing review\n", "Drawing review\r\n", "\ufeffA", "A\ufeff", "Drawing\nreview", "Drawing\treview", "A\x00B", "é" * 4097]:
            changed = copy.deepcopy(assertion)
            changed["reason"] = bad_reason
            self.assertFalse(validator.is_valid(changed), repr(bad_reason))
        for bad_short in ["", " ", " Released", "Released ", "Released\n", "Released\r\n", "\ufeffA", "A\ufeff", "Re\nleased", "A\x7fB", "é" * 257]:
            changed = copy.deepcopy(assertion)
            changed["provenance"]["publisher"] = bad_short
            self.assertFalse(validator.is_valid(changed), repr(bad_short))
            changed_assessments = copy.deepcopy(assessments)
            changed_assessments["policies"][0]["states"][0]["label"] = bad_short
            self.assertFalse(validator.is_valid(changed_assessments), repr(bad_short))
        for bad_id in ["lifecycle-demo\n", "lifecycle-demo\r\n", "a\n"]:
            for section in ("address", "target", "scheme"):
                for field in ("library", "id"):
                    changed = copy.deepcopy(assertion)
                    changed[section][field] = bad_id
                    self.assertFalse(validator.is_valid(changed), f"{section}.{field}={bad_id!r}")
        for bad_state in ["draft\n", "draft\r\n", "released\n"]:
            changed = copy.deepcopy(assertion)
            changed["state"] = bad_state
            self.assertFalse(validator.is_valid(changed), f"state={bad_state!r}")
            changed_assessments = copy.deepcopy(assessments)
            changed_assessments["policies"][0]["states"][0]["id"] = bad_state
            self.assertFalse(validator.is_valid(changed_assessments), f"policy.state.id={bad_state!r}")
        if shutil.which("node"):
            lifecycle = json.loads((ROOT / "docs/schemas/lifecycle-v1.schema.json").read_text())
            pattern = lifecycle["$defs"]["singleLineText"]["pattern"]
            native_id = lifecycle["$defs"]["nativeId"]["pattern"]
            state_id = lifecycle["$defs"]["stateId"]["pattern"]
            cases = [
                {"pattern": pattern, "text": value, "expected": ok}
                for value, ok in [
                    ("A", True), ("Drawing review", True), ("é" * 4096, True),
                    ("", False), (" ", False), (" A", False), ("A ", False),
                    ("A\n", False), ("Drawing review\n", False), ("Drawing review\r\n", False),
                    ("\ufeffA", False), ("A\ufeff", False),
                    ("A\nB", False), ("A\tB", False), ("A\x00B", False), ("A\x7fB", False),
                ]
            ] + [
                {"pattern": pat, "text": value, "expected": ok}
                for pat in (native_id, state_id)
                for value, ok in [
                    ("a", True), ("lifecycle-demo", True),
                    ("a\n", False), ("lifecycle-demo\n", False), ("lifecycle-demo\r\n", False),
                ]
            ]
            program = "const cases=JSON.parse(require('fs').readFileSync(0,'utf8'));for(const c of cases){if(new RegExp(c.pattern).test(c.text)!==c.expected)throw new Error(JSON.stringify(c));}"
            subprocess.run(["node", "-e", program], input=json.dumps(cases), text=True, check=True, capture_output=True)

    def test_missing_checker_dependency_has_an_installation_hint(self):
        result = subprocess.run([sys.executable, "-S", str(ROOT / "scripts/check-library-schemas.py")], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn('pip install "jsonschema>=4.18"', result.stderr)

    def part5(self):
        """A valid /5 record built from the original /1 example, with one of each metadata field."""
        value = copy.deepcopy(self.part)
        value["format"] = "pcbcraft-part/5"
        value["description"] = "Precision thin-film resistor"
        value["keywords"] = ["precision", "thin film"]
        value["links"] = [{"label": "Datasheet", "url": "https://example.invalid/ds.pdf"}]
        return value

    def test_part5_accepts_metadata_with_and_without_ratings(self):
        self.assertIn("pcbcraft-part/5", checker.FORMATS)
        part = self.part5()
        validator = self.checks[checker.FORMATS["pcbcraft-part/5"]]
        validator.validate(part)
        part["terminal_ratings"] = {"1": {"supply_min": {"type": "quantity", "value": "4.5", "unit": "V"}}}
        validator.validate(part)
        # A metadata-only part needs no symbol, but its packages then carry no terminal map.
        del part["terminal_ratings"]
        del part["symbol"]
        for package in part["packages"].values():
            package["mapping"] = {}
            package.pop("unconnected_pads", None)
        validator.validate(part)
        # Ratings still require the exact symbol they belong to.
        part["terminal_ratings"] = {"1": {"supply_max": {"type": "quantity", "value": "36", "unit": "V"}}}
        self.assertFalse(validator.is_valid(part))

    def test_current_part_accepts_omitted_ratings_and_metadata(self):
        validator = self.checks[checker.FORMATS["pcbcraft-part/6"]]
        part = self.part5()
        part["format"] = "pcbcraft-part/6"
        part["terminal_ratings"] = {"1": {"supply_min": {"type": "quantity", "value": "4.5", "unit": "V"}}}
        validator.validate(part)
        for field in ("description", "keywords", "links"):
            del part[field]
            validator.validate(part)
        invalid = copy.deepcopy(part)
        del invalid["symbol"]
        self.assertFalse(validator.is_valid(invalid))
        invalid["packages"] = {}
        self.assertFalse(validator.is_valid(invalid))
        del part["terminal_ratings"]
        validator.validate(part)
        del part["symbol"]
        self.assertFalse(validator.is_valid(part))
        part["packages"] = {}
        validator.validate(part)
        part["keywords"] = []
        self.assertFalse(validator.is_valid(part))

    def test_part8_requires_explicit_polarity_and_symbol(self):
        validator = self.checks[checker.FORMATS["pcbcraft-part/8"]]
        part = self.part5()
        part["format"] = "pcbcraft-part/8"
        self.assertFalse(validator.is_valid(part))
        part["capacitor_polarity"] = {"kind": "terminals", "positive": "2", "negative": "1"}
        validator.validate(part)
        del part["capacitor_polarity"]["negative"]
        self.assertFalse(validator.is_valid(part))
        part["capacitor_polarity"] = {"kind": "unknown"}
        validator.validate(part)
        del part["symbol"]
        self.assertFalse(validator.is_valid(part))

    def test_part7_binds_package_models_in_canonical_form_only(self):
        validator = self.checks[checker.FORMATS["pcbcraft-part/7"]]
        part = self.part5()
        part["format"] = "pcbcraft-part/7"
        validator.validate(part)
        package = next(iter(part["packages"].values()))
        body = {"library": "parts-demo", "id": "resistor-0603-body", "revision": 1}
        package["model"] = {"kind": "library", "definition": body,
                            "alignment": {"offset": {"x_nm": 0, "y_nm": 0, "z_nm": -50000},
                                          "rotation_mdeg": {"x": 0, "y": 0, "z": 90000}}}
        validator.validate(part)
        package["model"] = {"kind": "no_body"}
        validator.validate(part)
        refused = [
            None,
            {"kind": "no_body", "definition": body},
            {"kind": "library"},
            {"kind": "library", "definition": body, "alignment": {}},
            {"kind": "library", "definition": body, "alignment": {"offset": {"x_nm": 0, "y_nm": 0, "z_nm": 0}}},
            {"kind": "library", "definition": body, "alignment": {"rotation_mdeg": {"x": 0, "y": 0, "z": 0}}},
            {"kind": "library", "definition": body, "alignment": {"rotation_mdeg": {"x": 360000, "y": 0, "z": 0}}},
            {"kind": "library", "definition": body, "scale": 1},
        ]
        for model in refused:
            package["model"] = model
            self.assertFalse(validator.is_valid(part), model)
        # Older formats have no model field, so a format-6 reader never drops a binding silently.
        package["model"] = {"kind": "no_body"}
        part["format"] = "pcbcraft-part/6"
        self.assertFalse(self.checks[checker.FORMATS["pcbcraft-part/6"]].is_valid(part))

    def test_legacy_part_schemas_still_reject_all_metadata(self):
        for version in (1, 2, 4):
            old = copy.deepcopy(self.part5())
            old["format"] = f"pcbcraft-part/{version}"
            if version == 4:
                old["terminal_ratings"] = {"1": {"supply_min": {"type": "quantity", "value": "4.5", "unit": "V"}}}
            validator = self.checks[checker.FORMATS[old["format"]]]
            self.assertFalse(validator.is_valid(old), f"format {version} accepted metadata")
            for field in ("description", "keywords", "links"):
                del old[field]
            validator.validate(old)
            schema = checker.read_json(ROOT / f"docs/schemas/part-v{version}.schema.json")
            self.assertFalse(schema["additionalProperties"])
            for field in ("description", "keywords", "links"):
                self.assertNotIn(field, schema["properties"])

    def test_part5_bounds_and_metadata_ownership(self):
        part = self.part5()
        validator = self.checks[checker.FORMATS["pcbcraft-part/5"]]
        for field in ("description", "keywords", "links"):
            alone = copy.deepcopy(part)
            for other in ("description", "keywords", "links"):
                if other != field:
                    del alone[other]
            validator.validate(alone)
        empty = copy.deepcopy(part)
        for field in ("description", "keywords", "links"):
            del empty[field]
        self.assertFalse(validator.is_valid(empty))
        for field, value in [
            ("description", None), ("description", ""), ("description", "x" * 513),
            ("description", "line\nbreak"),
            ("keywords", None), ("keywords", []), ("keywords", [""]),
            ("keywords", ["x" * 65]), ("keywords", ["k" for _ in range(17)]),
            ("links", None), ("links", []),
            ("links", [{"label": "", "url": "https://example.invalid"}]),
            ("links", [{"label": "x" * 65, "url": "https://example.invalid"}]),
            ("links", [{"label": f"L{i}", "url": "https://example.invalid"} for i in range(9)]),
            ("links", [{"label": "Datasheet", "url": "https://example.invalid", "fetched": True}]),
        ]:
            with self.subTest(field=field, value=value):
                changed = copy.deepcopy(part)
                changed[field] = value
                self.assertFalse(validator.is_valid(changed))
        valid = copy.deepcopy(part)
        valid["description"] = "x" * 512
        valid["keywords"] = [f"k{i}" for i in range(16)]
        valid["links"] = [{"label": f"L{i}", "url": "https://example.invalid"} for i in range(8)]
        validator.validate(valid)

    def test_part5_link_urls_are_http_only_and_whitespace_free(self):
        part = self.part5()
        validator = self.checks[checker.FORMATS["pcbcraft-part/5"]]
        for url in ["ftp://example.invalid/x", "file:///tmp/x", "//example.invalid/x", "http://",
                    "https://?x", "https://example.invalid/a b", "https://exa mple.invalid",
                    "HTTP://example.invalid", "example.invalid", "x" * 2049]:
            with self.subTest(url=url):
                changed = copy.deepcopy(part)
                changed["links"] = [{"label": "Datasheet", "url": url}]
                self.assertFalse(validator.is_valid(changed))
        for url in ["http://example.invalid", "https://example.invalid/a?b=1#c"]:
            changed = copy.deepcopy(part)
            changed["links"] = [{"label": "Datasheet", "url": url}]
            validator.validate(changed)


if __name__ == "__main__":
    unittest.main()
