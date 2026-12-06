"""Regressions for schema string validation and checker setup failures."""

import copy
import json
import shutil
import subprocess
import sys
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

ROOT = Path(__file__).resolve().parent.parent
CHECKER = ROOT / "scripts/check-footprint-schemas.py"


class FootprintSchemaTests(unittest.TestCase):
    """Keep canonical string constraints consistent across schema consumers."""

    @classmethod
    def setUpClass(cls):
        """Load the published schema and an existing native library definition."""
        cls.schema = json.loads((ROOT / "docs/schemas/footprint-v1.schema.json").read_text())
        cls.validator = Draft202012Validator(cls.schema)
        cls.definition = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())

    def test_circular_non_plated_holes_require_new_format_and_no_terminal(self):
        """Accept only bounded mechanical records and leave the legacy schema closed."""
        schema = json.loads((ROOT / "docs/schemas/footprint-v4.schema.json").read_text())
        registry = Registry().with_resource(self.schema["$id"], Resource.from_contents(self.schema))
        validator = Draft202012Validator(schema, registry=registry)
        hole = {"center": {"x_nm": 0, "y_nm": 0}, "diameter_nm": 3200000}
        value = dict(self.definition, format="pcbcraft-footprint/4", non_plated_holes=[hole, hole])
        validator.validate(value)
        validator.validate(dict(value, pads=[]))
        self.assertFalse(self.validator.is_valid(value))
        self.assertFalse(validator.is_valid(self.definition))
        for invalid in ([], None, [dict(hole, number="1")], [dict(hole, diameter_nm=0)], [hole] * 129):
            self.assertFalse(validator.is_valid(dict(value, non_plated_holes=invalid)))

    def test_assembly_label_is_optional_in_format_21(self):
        """Accept format 21 with or without assembly label settings and keep the record closed."""
        schemas = [json.loads((ROOT / f"docs/schemas/footprint-v{n}.schema.json").read_text()) for n in (4, 5, 6, 7, 8, 9, 10, 14, 15, 21)]
        registry = Registry().with_resources((schema["$id"], Resource.from_contents(schema)) for schema in [self.schema, *schemas])
        validator = Draft202012Validator(schemas[-1], registry=registry)
        value = dict(self.definition, format="pcbcraft-footprint/21")
        validator.validate(value)
        orientation = {"polarized": True, "pin_1": value["pads"][0]["number"], "zero": "ipc-7351"}
        validator.validate(dict(value, orientation=orientation, assembly_label={"rotation": 90}))
        stacked = copy.deepcopy(value)
        stacked["pads"][0]["pad_stack"] = {"mounting_mask": {"kind": "omitted"}}
        validator.validate(dict(stacked, assembly_label={"rotation": 90}))
        self.assertFalse(validator.is_valid(dict(value, orientation={"polarized": True, "zero": "unknown"})))
        v7 = Draft202012Validator(schemas[3], registry=registry)
        earlier = dict(value, format="pcbcraft-footprint/7", orientation=orientation)
        v7.validate(earlier)
        self.assertFalse(v7.is_valid(dict(earlier, assembly_label={"rotation": 90})))
        v9 = Draft202012Validator(schemas[5], registry=registry)
        earlier_v9 = dict(stacked, format="pcbcraft-footprint/9")
        v9.validate(earlier_v9)
        self.assertFalse(v9.is_valid(dict(earlier_v9, assembly_label={"rotation": 90})))
        polygon = copy.deepcopy(value)
        polygon["pads"][0].pop("corner_radius_nm", None)
        polygon["pads"][0]["shape"] = {"polygon": {"points": [
            {"x_nm": -200, "y_nm": -200}, {"x_nm": 200, "y_nm": -200}, {"x_nm": 0, "y_nm": 200},
        ], "stroke_nm": 0}}
        validator.validate(dict(polygon, assembly_label={"rotation": 90}))
        v10 = Draft202012Validator(schemas[6], registry=registry)
        earlier_v10 = dict(polygon, format="pcbcraft-footprint/10")
        v10.validate(earlier_v10)
        self.assertFalse(v10.is_valid(dict(earlier_v10, assembly_label={"rotation": 90})))
        slot = {"center": {"x_nm": 0, "y_nm": 2000000}, "width_nm": 1000000, "length_nm": 3000000, "rotation_mdeg": 0}
        validator.validate(dict(value, mechanical_slots=[slot], assembly_label={"rotation": 90}))
        v14 = Draft202012Validator(schemas[7], registry=registry)
        earlier_v14 = dict(value, format="pcbcraft-footprint/14", mechanical_slots=[slot])
        v14.validate(earlier_v14)
        self.assertFalse(v14.is_valid(dict(earlier_v14, assembly_label={"rotation": 90})))
        opposite = copy.deepcopy(earlier_v14)
        opposite["pads"][0]["opposite_copper"] = {"width_nm": 300000, "height_nm": 300000, "rotation": 0, "shape": "rectangle"}
        v14.validate(opposite)
        self.assertFalse(validator.is_valid(dict(opposite, format="pcbcraft-footprint/21")))
        groups = [{"id": "bridge", "pads": [pad["number"] for pad in value["pads"][:2]]}]
        for key in ("net_ties", "jumper_groups"):
            v14.validate(dict(value, format="pcbcraft-footprint/14", **{key: groups}))
            validator.validate(dict(value, assembly_label={"rotation": 90}, **{key: groups}))
            self.assertFalse(validator.is_valid(dict(value, **{key: []})))
        asset = {"id": "photo", "sha256": "0" * 64, "media_type": "image/png", "storage": "library_relative", "path": "images/photo.png"}
        image = {"asset": "photo", "center": {"x_nm": 0, "y_nm": 0}, "width_nm": 2000000, "height_nm": 4000000}
        bare = {key: item for key, item in value.items() if key not in ("artwork", "silkscreen")}
        image_only = dict(bare, pads=[], graphics=[], assets=[asset], reference_images=[image])
        v14.validate(dict(image_only, format="pcbcraft-footprint/14"))
        validator.validate(image_only)
        self.assertFalse(validator.is_valid(dict(bare, pads=[], graphics=[], assets=[asset])))
        size = {"height_nm": 800000, "stroke_width_nm": 120000}
        for label in ({"size": size}, {"rotation": 90}, {"position": {"x_nm": 0, "y_nm": 0}},
                      {"position": {"x_nm": 300000, "y_nm": -200000}, "rotation": 359, "size": size}):
            validator.validate(dict(value, assembly_label=label))
        self.assertFalse(self.validator.is_valid(dict(self.definition, assembly_label={"rotation": 90})))
        for invalid in (
            {},
            None,
            {"text": "R1"},
            {"rotation": 360},
            {"rotation": -1},
            {"position": {"x_nm": 100000001, "y_nm": 0}},
            {"size": {"height_nm": 0, "stroke_width_nm": 1}},
            {"size": {"height_nm": 10000001, "stroke_width_nm": 1}},
        ):
            self.assertFalse(validator.is_valid(dict(value, assembly_label=invalid)))

    def test_format_6_schema_accepts_any_supported_mix(self):
        """Historical format 6 reads any supported pad and hole mix while format 5 keeps its slot rule."""
        npth, slots, current = [
            json.loads((ROOT / f"docs/schemas/footprint-v{version}.schema.json").read_text())
            for version in (4, 5, 6)
        ]
        registry = Registry().with_resources(
            (schema["$id"], Resource.from_contents(schema)) for schema in (self.schema, npth, slots, current)
        )
        validator = Draft202012Validator(current, registry=registry)
        hole = {"center": {"x_nm": 2000000, "y_nm": 0}, "diameter_nm": 500000}
        plain = dict(self.definition, format="pcbcraft-footprint/6")
        smd, template = plain["pads"]
        pth = dict(template, copper="all_copper", drill_nm=300000)
        slot = dict(template, number="SH", copper="all_copper",
                    plated_slot={"width_nm": 250000, "length_nm": 400000, "rotation_mdeg": 0})
        mixed = dict(plain, pads=[smd, pth, slot], non_plated_holes=[hole])
        for value in (plain, mixed, dict(plain, pads=[], non_plated_holes=[hole])):
            validator.validate(value)
        for value in (dict(plain, pads=[]), dict(plain, non_plated_holes=[]),
                      dict(plain, pads=[dict(slot, drill_nm=300000)])):
            self.assertFalse(validator.is_valid(value))
        historical = Draft202012Validator(slots, registry=registry)
        historical.validate(dict(mixed, format="pcbcraft-footprint/5"))
        self.assertFalse(historical.is_valid(dict(plain, format="pcbcraft-footprint/5")))

    def test_pad_stacks_require_their_format_and_a_closed_record(self):
        """Accept stacked pads and holes only in the pad-stack format, with every record closed."""
        schemas = [json.loads((ROOT / "docs/schemas" / f"footprint-v{n}.schema.json").read_text()) for n in (1, 4, 5, 6, 7, 8, 9, 10, 14, 15, 21, 22)]
        registry = Registry().with_resources((schema["$id"], Resource.from_contents(schema)) for schema in schemas)
        by_format = {schema["properties"]["format"]["const"]: Draft202012Validator(schema, registry=registry) for schema in schemas}
        oriented, padstack, layer_padstack, v14, v21, stacks = (
            by_format[f"pcbcraft-footprint/{n}"] for n in (7, 8, 9, 14, 21, 22)
        )
        through = {"number": "3", "center": {"x_nm": 0, "y_nm": 2540000}, "stack": {
            "hole": {"shape": "obround", "width_nm": 800000, "length_nm": 1600000, "rotation_mdeg": 90000, "plating": "plated",
                     "drilled": {"width_nm": 900000, "length_nm": 1700000}, "tool": {"size_nm": 900000}},
            "lands": {"component_side": {"shape": "roundrect", "size_x_nm": 1400000, "size_y_nm": 2200000, "radius_ratio_ppm": 250000},
                      "inner": "same", "opposite_side": "same", "inner_by_index": [{"index": 1, "land": "none"}]},
            "thermal": [{"purpose": "inner", "connect": "relief", "spokes": 4, "spoke_width_nm": 250000, "gap_nm": 250000, "angle_mdeg": 45000}],
            "mask": {"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "pad"}}}}
        mechanical = {"center": {"x_nm": 5000000, "y_nm": 0}, "stack": {
            "hole": {"shape": "circle", "width_nm": 3200000, "plating": "non_plated",
                     "countersink": [{"side": "component_side", "diameter_nm": 6000000, "angle_mdeg": 90000}]},
            "lands": {"component_side": "none", "inner": "none", "opposite_side": "none"}}}
        value = dict(self.definition, format="pcbcraft-footprint/22", pad_stacks=[through, mechanical])
        stacks.validate(value)
        stacks.validate(dict(value, pads=[], orientation={"polarized": True, "pin_1": "3"}))
        self.assertFalse(oriented.is_valid(dict(value, format="pcbcraft-footprint/7")))
        self.assertFalse(padstack.is_valid(dict(value, format="pcbcraft-footprint/8")))
        self.assertFalse(layer_padstack.is_valid(dict(value, format="pcbcraft-footprint/9")))
        self.assertFalse(v14.is_valid(dict(value, format="pcbcraft-footprint/14")))
        self.assertFalse(v21.is_valid(dict(value, format="pcbcraft-footprint/21")))
        plain = dict(self.definition, format="pcbcraft-footprint/22")
        stacks.validate(plain)
        stacks.validate(dict(plain, pads=[]))
        empty = {key: item for key, item in plain.items() if key not in ("artwork", "silkscreen")}
        self.assertFalse(stacks.is_valid(dict(empty, pads=[])))
        self.assertFalse(stacks.is_valid(dict(value, orientation={"pin_1": "3"})))
        hole = through["stack"]["hole"]
        circle_hole = {"shape": "circle", "width_nm": 1000000, "plating": "plated"}
        rect_hole = {"shape": "rect", "width_nm": 800000, "length_nm": 1600000, "plating": "plated"}
        tol = {"plus_nm": 50000, "minus_nm": 50000}
        cbore = [{"side": "component_side", "diameter_nm": 1400000, "depth_nm": 300000}]
        csink = [{"side": "component_side", "diameter_nm": 1500000, "angle_mdeg": 90000}]
        rect_land = {"shape": "rect", "size_x_nm": 1400000, "size_y_nm": 2200000}
        surface = {"number": "5", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
            "lands": {"component_side": rect_land, "inner": "none", "opposite_side": "none"}}}

        no_lands = {"component_side": "none", "inner": "none", "opposite_side": "none"}
        explicit_shapes = {"mode": "shapes", "shapes": [rect_land]}

        # Valid conditional forms: antipad-only thermal, non-plated with explicit false flags,
        # chamfered_rect, omitted opening mode, surface pad mask from="pad", component-side
        # surface thermal, explicit mask/paste openings without copper, indexed-only copper,
        # and rule-only unconnected_inner or none-only inner_by_index on mechanical holes.
        valid_stacks = (
            [dict(through, stack=dict(through["stack"], thermal=[{"purpose": "inner", "antipad_clearance_nm": 300000}]))],
            [dict(mechanical, stack=dict(mechanical["stack"],
                  hole=dict(mechanical["stack"]["hole"], press_fit=False, castellated=False)))],
            [dict(mechanical, stack=dict(mechanical["stack"], unconnected_inner="same"))],
            [dict(mechanical, stack=dict(mechanical["stack"], unconnected_inner="none",
                  lands=dict(no_lands, inner_by_index=[{"index": 1, "land": "none"}]),
                  mask={"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "hole"}}))],
            [dict(through, stack=dict(through["stack"], lands=dict(through["stack"]["lands"], component_side={
                "shape": "chamfered_rect", "size_x_nm": 1400000, "size_y_nm": 2200000,
                "chamfer_nm": 200000, "chamfered_corners": ["top_left"]})))],
            [dict(through, stack={"hole": circle_hole,
                  "lands": dict(no_lands, inner_by_index=[{"index": 2, "land": rect_land}])})],
            [dict(through, stack={"hole": circle_hole, "lands": no_lands,
                  "mask": {"opposite_side": explicit_shapes}})],
            [dict(surface, stack=dict(surface["stack"], mask={"component_side": {}}))],
            [dict(surface, stack=dict(surface["stack"],
                  mask={"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "pad"}}))],
            [dict(surface, stack=dict(surface["stack"], unconnected_inner="none",
                  thermal=[{"purpose": "component_side", "connect": "direct"}]))],
            [{"number": "6", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "lands": no_lands, "mask": {"component_side": explicit_shapes}}}],
            [{"number": "7", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "lands": no_lands, "paste": {"opposite_side": explicit_shapes}}}],
        )
        for valid in valid_stacks:
            stacks.validate(dict(value, pad_stacks=valid))

        def with_stack(**overrides):
            return [dict(through, stack=dict(through["stack"], **overrides))]

        def with_land(shape):
            return [dict(through, stack=dict(through["stack"],
                         lands=dict(through["stack"]["lands"], component_side=shape)))]

        def with_surface(**overrides):
            return [dict(surface, stack=dict(surface["stack"], **overrides))]

        def with_mechanical(**overrides):
            return [dict(mechanical, stack=dict(mechanical["stack"], **overrides))]

        invalid_stacks = (
            [], None, [dict(through, colour="red")],
            with_stack(hole=dict(hole, drill_nm=1)),
            with_stack(hole=dict(hole, shape="circle")),
            with_stack(lands=dict(through["stack"]["lands"], inner="half")),
            with_stack(lands=dict(through["stack"]["lands"], component_side="same")),
            [dict(mechanical, number="1\n")],
            # Hole conditional constraints
            with_stack(hole=dict(circle_hole, length_tolerance=tol)),
            with_stack(hole=dict(hole, counterbore=cbore)),
            with_stack(hole=dict(hole, countersink=csink)),
            with_stack(hole=dict(rect_hole, counterbore=cbore)),
            with_stack(hole=dict(rect_hole, countersink=csink)),
            with_mechanical(hole=dict(mechanical["stack"]["hole"], press_fit=True)),
            with_mechanical(hole=dict(mechanical["stack"]["hole"], castellated=True)),
            # Stacked pad / PadStack::validate number, plating, lands, thermal and opening parity
            [dict(mechanical, number="1")],
            with_stack(hole=mechanical["stack"]["hole"]),
            [{"center": {"x_nm": 0, "y_nm": 0}, "stack": through["stack"]}],
            [{"center": {"x_nm": 0, "y_nm": 0}, "stack": {"hole": circle_hole, "lands": no_lands}}],
            [{"center": {"x_nm": 0, "y_nm": 0}, "stack": surface["stack"]}],
            [{"center": {"x_nm": 0, "y_nm": 0}, "stack": {"lands": no_lands, "mask": {"component_side": explicit_shapes}}}],
            with_mechanical(lands=dict(no_lands, component_side=rect_land)),
            with_mechanical(lands=dict(no_lands, inner="same")),
            with_mechanical(lands=dict(no_lands, inner=rect_land)),
            with_mechanical(lands=dict(no_lands, opposite_side="same")),
            with_mechanical(lands=dict(no_lands, opposite_side=rect_land)),
            with_mechanical(lands=dict(no_lands, inner_by_index=[{"index": 1, "land": "same"}])),
            with_mechanical(lands=dict(no_lands, inner_by_index=[{"index": 1, "land": rect_land}])),
            with_mechanical(unconnected_inner=rect_land),
            with_mechanical(thermal=[{"purpose": "component_side", "connect": "direct"}]),
            with_surface(lands=dict(surface["stack"]["lands"], inner="same")),
            with_surface(lands=dict(surface["stack"]["lands"], inner=rect_land)),
            with_surface(lands=dict(surface["stack"]["lands"], opposite_side="same")),
            with_surface(lands=dict(surface["stack"]["lands"], opposite_side=rect_land)),
            with_surface(lands=dict(surface["stack"]["lands"], inner_by_index=[{"index": 1, "land": "none"}])),
            with_surface(lands=dict(surface["stack"]["lands"], inner_by_index=[{"index": 1, "land": rect_land}])),
            with_surface(unconnected_inner=rect_land),
            with_surface(thermal=[{"purpose": "inner", "connect": "direct"}]),
            with_surface(thermal=[{"purpose": "opposite_side", "connect": "direct"}]),
            [{"number": "5", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "lands": no_lands, "mask": {"component_side": explicit_shapes},
                "thermal": [{"purpose": "component_side", "connect": "direct"}]}}],
            [{"number": "5", "center": {"x_nm": 0, "y_nm": 0}, "stack": {"lands": no_lands}}],
            [{"number": "5", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "lands": no_lands, "mask": {"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "pad"}}}}],
            [{"number": "3", "center": {"x_nm": 0, "y_nm": 0}, "stack": {"hole": circle_hole, "lands": no_lands}}],
            [{"number": "3", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "hole": circle_hole, "lands": {"component_side": "none", "inner": "same", "opposite_side": "same"}}}],
            [{"number": "3", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "hole": circle_hole, "lands": dict(no_lands, inner_by_index=[{"index": 1, "land": "same"}])}}],
            [{"number": "3", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
                "hole": circle_hole, "lands": no_lands, "unconnected_inner": rect_land}}],
            # Land shape conditional constraints
            with_land({"shape": "roundrect", "size_x_nm": 1000000, "size_y_nm": 1000000}),
            with_land({"shape": "roundrect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "radius_nm": 100000, "radius_ratio_ppm": 250000}),
            with_land({"shape": "roundrect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "radius_nm": 100000, "chamfer_nm": 100000}),
            with_land({"shape": "chamfered_rect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "chamfer_nm": 100000}),
            with_land({"shape": "chamfered_rect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "chamfered_corners": ["top_left"]}),
            with_land({"shape": "chamfered_rect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "chamfer_nm": 100000, "chamfer_ratio_ppm": 100000, "chamfered_corners": ["top_left"]}),
            with_land({"shape": "chamfered_rect", "size_x_nm": 1000000, "size_y_nm": 1000000,
                       "chamfer_nm": 100000, "chamfered_corners": ["top_left"], "radius_nm": 100000}),
            with_land(dict(rect_land, radius_nm=100000)),
            with_land({"shape": "circle", "size_x_nm": 1000000, "size_y_nm": 1000000, "chamfer_nm": 100000}),
            with_land({"shape": "oval", "size_x_nm": 1000000, "size_y_nm": 1500000, "radius_ratio_ppm": 200000}),
            with_land({"shape": "polygon", "vertices": [{"x_nm": 0, "y_nm": 0}, {"x_nm": 100, "y_nm": 0}, {"x_nm": 0, "y_nm": 100}],
                       "chamfered_corners": ["top_left"]}),
            # Opening mode conditional constraints
            with_stack(mask={"component_side": {"expansion_nm": 50000}}),
            with_stack(mask={"component_side": {"from": "pad"}}),
            with_stack(mask={"component_side": {"shapes": [rect_land]}}),
            with_stack(mask={"component_side": {"mode": "rule", "expansion_nm": 50000}}),
            with_stack(mask={"component_side": {"mode": "none", "from": "pad"}}),
            with_stack(mask={"component_side": {"mode": "none", "shapes": [rect_land]}}),
            with_stack(mask={"component_side": {"mode": "expansion"}}),
            with_stack(mask={"component_side": {"mode": "expansion", "expansion_nm": 50000, "shapes": [rect_land]}}),
            with_stack(mask={"component_side": {"mode": "shapes"}}),
            with_stack(mask={"component_side": {"mode": "shapes", "shapes": [rect_land], "expansion_nm": 0}}),
            with_stack(mask={"component_side": {"mode": "shapes", "shapes": [rect_land], "from": "pad"}}),
            [dict(surface, stack=dict(surface["stack"],
                  mask={"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "hole"}}))],
            # Thermal conditional constraints
            with_stack(thermal=[{"purpose": "inner"}]),
            with_stack(thermal=[{"purpose": "inner", "connect": "relief", "spokes": 4}]),
            with_stack(thermal=[{"purpose": "inner", "connect": "direct", "spokes": 4}]),
            with_stack(thermal=[{"purpose": "inner", "connect": "none", "gap_nm": 250000}]),
            with_stack(thermal=[{"purpose": "inner", "antipad_clearance_nm": 300000, "angle_mdeg": 45000}]),
            with_stack(thermal=[{"purpose": "inner", "connect": "direct"}, {"purpose": "inner", "connect": "none"}]),
        )
        for invalid in invalid_stacks:
            self.assertFalse(stacks.is_valid(dict(value, pad_stacks=invalid)), invalid)

    def test_first_pad_stack_fixtures_validate(self):
        """Accept a surface pad, a plated pad with lands that differ by layer, and a mechanical hole."""
        schemas = [json.loads((ROOT / "docs/schemas" / f"footprint-v{n}.schema.json").read_text()) for n in (1, 4, 5, 6, 7, 8, 9, 10, 14, 15, 21, 22)]
        registry = Registry().with_resources((schema["$id"], Resource.from_contents(schema)) for schema in schemas)
        stacks = Draft202012Validator(schemas[-1], registry=registry)
        surface = {"number": "1", "center": {"x_nm": -2540000, "y_nm": 0}, "stack": {
            "lands": {"component_side": {"shape": "rect", "size_x_nm": 600000, "size_y_nm": 500000}, "inner": "none", "opposite_side": "none"},
            "mask": {"component_side": {"mode": "expansion", "expansion_nm": 50000, "from": "pad"}},
            "paste": {"component_side": {"mode": "expansion", "expansion_nm": -25000, "from": "pad"}}}}
        through = {"number": "2", "center": {"x_nm": 0, "y_nm": 0}, "stack": {
            "hole": {"shape": "circle", "width_nm": 1000000, "plating": "plated"},
            "lands": {"component_side": {"shape": "rect", "size_x_nm": 1800000, "size_y_nm": 1800000},
                      "inner": {"shape": "circle", "size_x_nm": 1400000, "size_y_nm": 1400000},
                      "opposite_side": {"shape": "oval", "size_x_nm": 1800000, "size_y_nm": 2400000},
                      "inner_by_index": [{"index": 2, "land": "none"}]}}}
        mechanical = {"center": {"x_nm": 3810000, "y_nm": 0}, "stack": {
            "hole": {"shape": "circle", "width_nm": 3200000, "plating": "non_plated"},
            "lands": {"component_side": "none", "inner": "none", "opposite_side": "none"}}}
        stacks.validate(dict(self.definition, format="pcbcraft-footprint/22", pads=[], pad_stacks=[surface, through, mechanical]))

    def test_reference_metadata_and_pad_identifiers_reject_control_characters(self):
        """Catch newline suffixes that Python's dollar anchor previously accepted."""
        paths = [
            ("library",), ("id",), ("name",), ("license",),
            ("source", "kind"), ("source", "reference"), ("source", "locator"),
            ("pads", 0, "number"),
        ]
        self.validator.validate(self.definition)
        for path in paths:
            for suffix in ["\n", "\r\n", "\x00", "\x85"]:
                with self.subTest(path=path, suffix=repr(suffix)):
                    value = copy.deepcopy(self.definition)
                    parent = value
                    for key in path[:-1]:
                        parent = parent[key]
                    parent[path[-1]] += suffix
                    self.assertFalse(self.validator.is_valid(value))

    def test_artwork_text_rejects_control_characters(self):
        """Exercise the text pattern through a complete footprint definition."""
        value = copy.deepcopy(self.definition)
        value["artwork"] = [{"purpose": "fabrication", "graphic": {
            "geometry": {"type": "text", "at": {"x_nm": 0, "y_nm": 0},
                         "text": "REF", "height_nm": 1000000, "rotation": 0, "align": "middle"},
            "stroke_nm": 100000, "fill": "none",
        }}]
        self.validator.validate(value)
        for suffix in ["\n", "\r\n", "\x00", "\x85"]:
            with self.subTest(suffix=repr(suffix)):
                value["artwork"][0]["graphic"]["geometry"]["text"] = "REF" + suffix
                self.assertFalse(self.validator.is_valid(value))

    @unittest.skipUnless(shutil.which("node"), "Node.js is needed for the JavaScript pattern check")
    def test_patterns_agree_in_python_and_javascript(self):
        """Check valid strings and forbidden suffixes using both regex dialects."""
        cases = []
        for pattern, valid in [
            (self.schema["$defs"]["library_id"]["pattern"], "resistor-0402"),
            (self.schema["$defs"]["terminal_id"]["pattern"], "A1"),
            (self.schema["properties"]["name"]["pattern"], "Reference label"),
        ]:
            for suffix in ["", "\n", "\r\n", "\x00", "\x85"]:
                text = valid + suffix
                expected = suffix == ""
                validator = Draft202012Validator({"type": "string", "pattern": pattern})
                self.assertEqual(validator.is_valid(text), expected)
                cases.append({"pattern": pattern, "text": text, "expected": expected})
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

    def test_local_print_overrides_are_sparse_and_typed(self):
        """Saved placement print records agree with the runtime's sparse constraints."""
        schema = json.loads((ROOT / "docs/schemas/footprint-placement-v15.schema.json").read_text())
        validator = Draft202012Validator(schema["properties"]["reference_text"])
        for value in [{"text": "Power input"}, {"visible": False}, {"rotation": 0},
                      {"size": {"height_nm": 1500000, "stroke_width_nm": 150000}}]:
            with self.subTest(valid=value):
                validator.validate(value)
        for value in [{}, None, {"text": ""}, {"text": "R1\n"}, {"text": "R" * 129},
                      {"text": None}, {"visible": 1}, {"font": "unknown"},
                      {"rotation": 360}, {"align": "left"}, {"unknown": True},
                      {"size": {"height_nm": 1500000}},
                      {"size": {"height_nm": 0, "stroke_width_nm": 1}}]:
            with self.subTest(invalid=value):
                self.assertFalse(validator.is_valid(value))

    def test_format_7_accepts_orientation_and_artwork_only_footprints(self):
        """Format 7 accepts authored orientation, supported holes and artwork-only definitions."""
        npth, slots, historical, schema = [
            json.loads((ROOT / f"docs/schemas/footprint-v{version}.schema.json").read_text())
            for version in (4, 5, 6, 7)
        ]
        registry = Registry().with_resources(
            (item["$id"], Resource.from_contents(item)) for item in (self.schema, npth, slots, historical)
        )
        validator = Draft202012Validator(schema, registry=registry)
        historical = Draft202012Validator(historical, registry=registry)
        value = copy.deepcopy(self.definition)
        value["format"] = "pcbcraft-footprint/7"
        value["orientation"] = {"polarized": True, "pin_1": "1", "zero": "ipc-7351"}
        validator.validate(value)
        self.assertFalse(self.validator.is_valid(value), "format 1 has no orientation")
        hole = {"center": {"x_nm": 0, "y_nm": 2000000}, "diameter_nm": 500000}
        validator.validate(dict(value, non_plated_holes=[hole]))
        validator.validate(dict(value, pads=[], non_plated_holes=[hole]))
        slot = {"width_nm": 125000, "length_nm": 400000, "rotation_mdeg": 30000}
        slotted_pad = dict(value["pads"][0], copper="all_copper", plated_slot=slot)
        validator.validate(dict(value, pads=[slotted_pad, value["pads"][1]], non_plated_holes=[hole]))
        self.assertFalse(validator.is_valid(dict(value, pads=[dict(slotted_pad, drill_nm=125000)])))
        artwork_only = dict(value, pads=[])
        del artwork_only["orientation"]
        validator.validate(artwork_only)
        empty = {key: item for key, item in artwork_only.items() if key not in ("artwork", "silkscreen")}
        self.assertFalse(validator.is_valid(empty), "a footprint needs a pad, a hole, or artwork")
        self.assertFalse(validator.is_valid(dict(value, non_plated_holes=[])))
        self.assertFalse(Draft202012Validator(npth, registry=registry).is_valid(dict(value, format="pcbcraft-footprint/4", non_plated_holes=[hole])))
        self.assertFalse(historical.is_valid(dict(value, format="pcbcraft-footprint/6")), "format 6 has no orientation")
        for orientation in [
            None, {}, [True, "1", "ipc-7351"], {"polarized": None},
            {"polarized": True, "zero": "ipc-7350"}, {"polarized": True, "zero": {"ipc-7351": None}},
            {"polarized": True, "pin_1": None}, {"polarized": True, "side": "top"},
        ]:
            with self.subTest(orientation=orientation):
                value["orientation"] = orientation
                self.assertFalse(validator.is_valid(value))
        del value["orientation"]
        validator.validate(value)
        validator.validate(dict(value, non_plated_holes=[hole]))
        historical.validate(dict(value, format="pcbcraft-footprint/6", non_plated_holes=[hole]))
        self.assertFalse(validator.is_valid(dict(value, format="pcbcraft-footprint/6")))

    def test_checker_selects_the_schema_by_format(self):
        """Supplied format-7 definitions pass with or without a statement; an oriented one as format 1, 4, 6 or 2 fails."""
        import tempfile
        value = copy.deepcopy(self.definition)
        value["format"] = "pcbcraft-footprint/7"
        value["orientation"] = {"polarized": True}
        value["non_plated_holes"] = [{"center": {"x_nm": 0, "y_nm": 2000000}, "diameter_nm": 500000}]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "diode.json"
            path.write_text(json.dumps(value))
            result = subprocess.run([sys.executable, str(CHECKER), str(path)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            plain = dict(value)
            del plain["orientation"]
            path.write_text(json.dumps(plain))
            result = subprocess.run([sys.executable, str(CHECKER), str(path)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            for other in ["pcbcraft-footprint/1", "pcbcraft-footprint/4", "pcbcraft-footprint/6", "pcbcraft-footprint/2"]:
                with self.subTest(format=other):
                    value["format"] = other
                    path.write_text(json.dumps(value))
                    result = subprocess.run([sys.executable, str(CHECKER), str(path)], capture_output=True, text=True)
                    self.assertEqual(result.returncode, 1)

    def test_missing_dependency_has_a_setup_message(self):
        """A Python environment without site packages receives an installation hint."""
        result = subprocess.run([sys.executable, "-S", str(CHECKER)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn('pip install "jsonschema>=4.18"', result.stderr)
        self.assertNotIn("Traceback", result.stderr)

    def test_older_dependency_has_a_version_message(self):
        """Reject a reported pre-registry version before validating any records."""
        program = """
import runpy
import sys
from unittest.mock import patch
with patch('importlib.metadata.version', return_value='4.17.3'):
    runpy.run_path(sys.argv[1], run_name='__main__')
"""
        result = subprocess.run([sys.executable, "-c", program, str(CHECKER)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn("requires jsonschema 4.18 or later", result.stderr)
        self.assertNotIn("Traceback", result.stderr)


class Footprint14CandidateTests(unittest.TestCase):
    """Exercise the format-14 interchange contract independently of native loading."""

    @staticmethod
    def example():
        """An original mixed footprint uses every new feature family."""
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        p = {"x_nm": 0, "y_nm": 0}
        q = {"x_nm": 500000, "y_nm": 500000}
        line = {"geometry": {"type": "line", "from": p, "to": q}, "fill": "none", "stroke_nm": 100000}
        fill = {"geometry": {"type": "circle", "center": p, "radius_nm": 300000}, "fill": "solid", "stroke_nm": 0}
        style = {"height_nm": 500000, "width_nm": 420000, "stroke_nm": 80000}
        drawing = {"kind": "user", "id": "drawings"}
        note = {"kind": "user", "id": "editor-reference"}
        copper = {"kind": "copper", "layer": {"side": "mounting"}}
        for pad in document["pads"]:
            pad.pop("corner_radius_nm", None)
        document["pads"][0].update(
            shape={"compound": {"anchor": "circle", "primitives": [fill, line]}},
            process={"mask_margin_nm": 25000, "thermal_gap_nm": 120000},
            fabrication_property="test_point",
        )
        document["pads"][1].update(
            shape={"chamfered": {"corners": ["top_left"], "cut_nm": 50000}},
            copper="all_copper", drill_nm=180000,
            machining=[{"kind": "counterbore", "side": "mounting", "diameter_nm": 250000, "depth_nm": 120000}],
        )
        document["pads"].append(dict(document["pads"][0], id="pad-one-shield"))
        document.update(
            format="pcbcraft-footprint/14",
            user_layers=[
                {"id": "drawings", "name": "Mechanical", "visibility": "board"},
                {"id": "editor-reference", "name": "Construction notes", "visibility": "footprint_only"},
            ],
            fields=[{"id": "edge-note", "name": "Edge note", "value": "Align edge", "role": "custom",
                     "visible": True, "layer": drawing, "at": q, "style": style}],
            layer_artwork=[
                {"kind": "shape", "layer": drawing, "shape": line},
                {"kind": "text", "layer": note, "text": {"at": p, "style": style, "content": {"kind": "field", "id": "edge-note"}}},
                {"kind": "dimension", "layer": drawing, "dimension": {"kind": "aligned", "from": p, "to": q, "offset_nm": 400000}},
                {"kind": "shape", "layer": copper, "shape": fill, "net_tie": "bond"},
            ],
            mechanical_slots=[{"center": p, "length_nm": 600000, "width_nm": 300000, "rotation_mdeg": 90000}],
            process={"clearance_nm": 130000, "paste_ratio_ppm": -100000, "zone_connection": "thermal"},
            net_ties=[{"id": "bond", "pads": ["1", "2"]}],
            jumper_duplicate_numbers=True,
            rule_areas=[{"id": "no-copper", "boundary": [p, q, {"x_nm": 0, "y_nm": 500000}],
                         "layers": [{"side": "mounting"}], "disallow": ["tracks", "pours"]}],
            assets=[
                {"id": "body", "sha256": "a" * 64, "media_type": "model/step", "storage": "packaged", "path": "models/body.step"},
                {"id": "guide", "sha256": "b" * 64, "media_type": "image/png", "storage": "library_relative", "path": "guides/edge.png"},
            ],
            imported_body_models=[{"asset": "body", "offset": {"x_nm": 0, "y_nm": 0, "z_nm": 750000}}],
            reference_images=[{"asset": "guide", "center": p, "width_nm": 1000000, "height_nm": 500000}],
        )
        return document

    def check(self, document, enable=True):
        """Run the same public checker with a disposable definition."""
        from tempfile import TemporaryDirectory

        with TemporaryDirectory() as directory:
            path = Path(directory) / "candidate.json"
            path.write_text(json.dumps(document))
            return subprocess.run([sys.executable, str(CHECKER), *(["--candidate"] if enable else []), str(path)],
                                  text=True, capture_output=True, check=False)

    def test_candidate_validates_and_the_released_checker_rejects_it(self):
        """Require explicit candidate validation until the native codec implements the contract."""
        document = self.example()
        result = self.check(document)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_user_artwork_schema_accepts_the_implemented_subset(self):
        """Native validation accepts multiple layers with shape and literal text records."""
        full = self.example()
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        layers = full["user_layers"]
        shapes = full["layer_artwork"][:2]
        for kind in ["reference", "value"]:
            shapes.append(dict(shapes[1], text=dict(shapes[1]["text"], content={"kind": kind})))
        shapes[1]["text"]["content"] = {"kind": "literal", "value": "PCB Edge"}
        document.update(format="pcbcraft-footprint/14", user_layers=layers, layer_artwork=shapes)
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)

        shape = shapes[0]["shape"]
        line = shape["geometry"]
        shape.update(fill="solid", stroke_nm=0)
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)
        shape["geometry"] = {"type": "circle", "center": line["from"], "radius_nm": 500000}
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        shape["fill"] = "none"
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_footprint_cutout_can_be_the_only_placement_geometry(self):
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        ring = [{"x_nm": x, "y_nm": y} for x, y in [(0, 0), (1000000, 0), (1000000, 1000000), (0, 1000000)]]
        document.update(format="pcbcraft-footprint/14", pads=[], graphics=[], outline_cutouts=[ring])
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        ring.append(ring[0])
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_footprint_and_pad_thermal_process_fields(self):
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        document.update(format="pcbcraft-footprint/14", process={"zone_connection": "thermal_through_hole", "thermal_gap_nm": 400000})
        document["pads"][0]["process"] = {"thermal_spoke_width_nm": 300000}
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        document["pads"][0]["process"] = {"thermal_spoke_width_nm": 0}
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_reference_dimension_uses_documentation_layer(self):
        full = self.example()
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        dimension = dict(full["layer_artwork"][2], label_at={"x_nm": 10000, "y_nm": 20000})
        document.update(format="pcbcraft-footprint/14", user_layers=full["user_layers"], layer_artwork=[dimension])
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        dimension["layer"] = {"kind": "technical", "purpose": "mask", "side": "mounting"}
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_footprint_fields_keep_user_layer_and_text_link(self):
        full = self.example()
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        document.update(
            format="pcbcraft-footprint/14",
            fields=full["fields"],
            user_layers=full["user_layers"],
            layer_artwork=full["layer_artwork"][:2],
        )
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        document.pop("fields")
        self.assertIn("unknown footprint field", self.check(document, enable=False).stderr)

    def test_native_footprint_slot_can_be_the_only_placement_geometry(self):
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        slot = dict(self.example()["mechanical_slots"][0], mounting_mask=True)
        document.update(format="pcbcraft-footprint/14", pads=[], graphics=[], mechanical_slots=[slot])
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        slot["mounting_mask"] = "open"
        self.assertNotEqual(self.check(document, enable=False).returncode, 0)

    def test_native_footprint_windowed_paste_openings(self):
        """Accept 2 to 64 simple paste openings per face in format 15 (format 21 is tested below), never beside a single opening."""
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        window = {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"},
                  "offset": {"x_nm": -130000, "y_nm": 0}}
        document["format"] = "pcbcraft-footprint/15"
        stack = document["pads"][0]["pad_stack"] = {
            "mounting_paste_openings": [window, dict(window, offset={"x_nm": 130000, "y_nm": 0})],
        }
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        # The closed format 14 vocabulary rejects the list as an unknown field.
        self.assertNotEqual(self.check(dict(document, format="pcbcraft-footprint/14"), enable=False).returncode, 0)
        for invalid in (
            {"mounting_paste_openings": [window]},
            {"mounting_paste_openings": [window] * 65},
            dict(stack, mounting_paste={"kind": "omitted"}),
            {"opposite_paste_openings": [dict(window, geometry=dict(window["geometry"], shape={"trapezoid": {"kind": "x", "delta_nm": 1000}})), window]},
            # Format 15 needs at least one pad with a paste opening list.
            {"mounting_paste": {"kind": "omitted"}},
        ):
            document["pads"][0]["pad_stack"] = invalid
            self.assertNotEqual(self.check(document, enable=False).returncode, 0, invalid)

    def test_format_21_accepts_windowed_paste_openings_without_requiring_them(self):
        """Format 21 carries the format 15 paste openings as optional pad stack members with the same limits."""
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        window = {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"},
                  "offset": {"x_nm": -130000, "y_nm": 0}}
        document["format"] = "pcbcraft-footprint/21"
        result = self.check(document, enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        stack = document["pads"][0]["pad_stack"] = {
            "mounting_paste_openings": [window, dict(window, offset={"x_nm": 130000, "y_nm": 0})],
        }
        result = self.check(dict(document, assembly_label={"rotation": 90}), enable=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        for invalid in (
            {"mounting_paste_openings": [window]},
            {"mounting_paste_openings": [window] * 65},
            dict(stack, mounting_paste={"kind": "omitted"}),
        ):
            document["pads"][0]["pad_stack"] = invalid
            self.assertNotEqual(self.check(document, enable=False).returncode, 0, invalid)

    def test_native_footprint_windowed_paste_needs_same_face_copper(self):
        """Mirror the engine: windows need copper on their own face, so no omitted same-face override and no opposite list on a component-side pad."""
        document = json.loads((ROOT / "libraries/basic-components/footprints/resistor-0402.json").read_text())
        window = {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"},
                  "offset": {"x_nm": -130000, "y_nm": 0}}
        windows = [window, dict(window, offset={"x_nm": 130000, "y_nm": 0})]
        land = {"geometry": {"width_nm": 600000, "height_nm": 600000, "rotation": 0, "shape": "rectangle"},
                "offset": {"x_nm": 0, "y_nm": 0}}
        omitted, shape = {"kind": "omitted"}, {"kind": "shape", "land": land}
        document["format"] = "pcbcraft-footprint/15"
        pad = document["pads"][0]
        through = dict(pad, copper="all_copper", drill_nm=200000)
        through.pop("corner_radius_nm", None)
        through["shape"] = "rectangle"
        valid = [
            (pad, {"mounting_paste_openings": windows, "copper": [{"layer": {"side": "mounting"}, "feature": shape}]}),
            (through, {"opposite_paste_openings": windows}),
            (through, {"opposite_paste_openings": windows, "copper": [{"layer": {"side": "mounting"}, "feature": omitted}]}),
            (through, {"mounting_paste_openings": windows, "copper": [{"layer": {"side": "opposite"}, "feature": omitted}]}),
        ]
        invalid = [
            (pad, {"opposite_paste_openings": windows}),
            (pad, {"mounting_paste_openings": windows, "copper": [{"layer": {"side": "mounting"}, "feature": omitted}]}),
            (through, {"opposite_paste_openings": windows, "copper": [{"layer": {"side": "opposite"}, "feature": omitted}]}),
        ]
        for expected, cases in ((0, valid), (1, invalid)):
            for base, stack in cases:
                document["pads"][0] = dict(base, pad_stack=stack)
                result = self.check(document, enable=False)
                self.assertEqual(result.returncode != 0, bool(expected), (stack, result.stderr))

    def test_candidate_supports_extended_land_shapes_in_the_pad_stack(self):
        """Use extended lands on an inner layer and an independently derived mask opening."""
        document = self.example()
        pad = document["pads"][1]
        pad["pad_stack"] = {
            "copper": [{"layer": {"side": "inner", "index": 1}, "feature": {
                "kind": "shape", "land": {"geometry": {
                    "width_nm": 600000, "height_nm": 600000, "rotation": 0,
                    "shape": {"trapezoid": {"kind": "x", "delta_nm": 80000}},
                }, "offset": {"x_nm": 0, "y_nm": 0}},
            }}],
            "opposite_mask": {"kind": "omitted"},
        }
        pad["machining"].append({"kind": "backdrill", "side": "opposite", "diameter_nm": 270000,
                                 "stop_layer": {"side": "inner", "index": 1}})
        document["jumper_groups"] = [{"id": "paired", "pads": ["1", "2"]}]
        result = self.check(document)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_candidate_rejects_invalid_bindings_and_manufacturing_intent(self):
        """Catch malformed layer, pad, asset and hole records before native adoption."""
        for edit, message in [
            (lambda doc: doc["user_layers"].pop(0), "unknown footprint user layer"),
            (lambda doc: doc["pads"][2].pop("id"), "physical pad IDs"),
            (lambda doc: doc["net_ties"][0]["pads"].append("Z99"), "net ties must reference existing pads"),
            (lambda doc: doc["mechanical_slots"][0].update(length_nm=200000), "slot length"),
            (lambda doc: doc["reference_images"][0].update(asset="body"), "matching media type"),
            (lambda doc: doc["assets"][0].update(path="../body.step"), "does not match"),
            (lambda doc: doc["layer_artwork"][-1].pop("net_tie"), "not valid"),
        ]:
            with self.subTest(message=message):
                document = self.example()
                edit(document)
                self.assertIn(message, self.check(document).stderr)


if __name__ == "__main__":
    unittest.main()
