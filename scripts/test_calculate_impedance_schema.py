"""Discovery must enforce stack, section and trial requirements before dispatch."""

import json
import unittest
from itertools import product
from pathlib import Path

from jsonschema import Draft202012Validator

CONTRACTS = Path(__file__).resolve().parents[1] / "docs/schemas/command-contracts.json"
PARAMS = json.loads(CONTRACTS.read_text(encoding="utf-8"))["commands"]["pcb.calculate_impedance"]["params"]
VALIDATOR = Draft202012Validator(PARAMS)
REFERENCES = [f"00000000-0000-0000-0000-00000000000{i}" for i in (2, 3)]


def request(topology, confirmed):
    buried = topology.endswith("stripline")
    if not confirmed:
        return {
            "topology": topology,
            "signal_layer": "00000000-0000-0000-0000-000000000001",
            "reference_layers": REFERENCES[:2 if buried else 1],
        }
    section = {
        "topology": topology,
        "signal_copper_thickness_nm": 35000,
        "dk_millionths": 4000000,
        "reference_spans": [{"side": side, "dielectric_thickness_nm": 100000}
                            for side in (["front", "back"] if buried else ["back"])],
    }
    if not buried:
        section["cover"] = "uncoated"
    return {"cross_section": section}


class CalculationSchema(unittest.TestCase):
    def test_command_examples(self):
        cases = Path(__file__).with_name("calculate_impedance_cases.json")
        for case in json.loads(cases.read_text(encoding="utf-8")):
            with self.subTest(case=case):
                self.assertEqual(VALIDATOR.is_valid(case["params"]), "status" in case)

    def test_trial_matrix(self):
        Draft202012Validator.check_schema(PARAMS)
        fields = ("width_nm", "gap_nm", "target_z0_milliohm", "target_zdiff_milliohm")
        for topology in PARAMS["properties"]["topology"]["enum"]:
            pair = topology.startswith("edge_coupled")
            for confirmed, mode in product((False, True), ("forward", "inverse_width", "inverse_gap")):
                for flags in product((False, True), repeat=4):
                    width, gap, single, diff = flags
                    if mode == "forward":
                        valid = width and (gap or not pair)
                    elif mode == "inverse_width":
                        valid = (gap and diff and not single) if pair else (single and not diff)
                    else:
                        valid = pair and width and diff and not single
                    if confirmed and topology == "embedded_microstrip":
                        valid = False
                    call = dict(request(topology, confirmed), mode=mode)
                    call.update({key: 100000 for key, present in zip(fields, flags) if present})
                    self.assertEqual(VALIDATOR.is_valid(call), valid, call)

    def test_stack_references_and_cover(self):
        for topology in PARAMS["properties"]["topology"]["enum"]:
            surface = topology in ("surface_microstrip", "edge_coupled_microstrip")
            for count, uncoated, height, dk in product((1, 2), (None, False, True), (False, True), (False, True)):
                call = dict(request(topology, False), mode="forward", width_nm=100000, gap_nm=50000)
                call["reference_layers"] = REFERENCES[:count]
                if uncoated is not None:
                    call["uncoated"] = uncoated
                if height:
                    call["cover_height_nm"] = 15000
                if dk:
                    call["cover_dk_millionths"] = 3800000
                refs_ok = count == (2 if topology.endswith("stripline") else 1)
                cover_ok = not (uncoated and (height or dk)) if surface else not (uncoated or height or dk)
                self.assertEqual(VALIDATOR.is_valid(call), refs_ok and cover_ok, call)

    def test_cover_and_exclusivity(self):
        for topology in ("surface_microstrip", "edge_coupled_microstrip", "symmetric_stripline",
                         "asymmetric_stripline", "edge_coupled_stripline"):
            call = dict(request(topology, True), mode="forward", width_nm=100000, gap_nm=50000)
            VALIDATOR.validate(call)
            self.assertFalse(VALIDATOR.is_valid({**call, **request(topology, False)}))
            section = call["cross_section"]
            if "cover" in section:
                del section["cover"]
            else:
                section["cover"] = "uncoated"
            self.assertFalse(VALIDATOR.is_valid(call), call)
