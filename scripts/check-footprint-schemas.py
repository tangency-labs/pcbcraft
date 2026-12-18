#!/usr/bin/env python3
"""Validate footprint schemas and canonical records without opening project files.

Requires Python 3.10 or later and jsonschema 4.18 or later, with its referencing
support. The engine performs the additional semantic checks documented in
docs/libraries/footprint-schema.md.
"""

import argparse
import json
import sys
from importlib.metadata import version
from pathlib import Path

if sys.version_info < (3, 10):
    raise SystemExit("Use Python 3.10 or later to run this checker.")

try:
    from jsonschema import Draft202012Validator
    from jsonschema.exceptions import SchemaError, ValidationError
    from referencing import Registry, Resource
except ImportError:
    raise SystemExit('Install the checker dependency with python3 -m pip install "jsonschema>=4.18".') from None

installed_version = version("jsonschema").split(".")
if (int(installed_version[0]), int(installed_version[1])) < (4, 18):
    raise SystemExit('This checker requires jsonschema 4.18 or later. Run python3 -m pip install "jsonschema>=4.18".')


def validate(definitions: list[Path], placements: list[Path], placement_version: int = 15, *, candidate: bool = False) -> None:
    """Check the selected vocabulary offline, then validate bundled and supplied records."""
    root = Path(__file__).resolve().parent.parent
    schemas = [
        json.loads((root / "docs/schemas" / name).read_text(encoding="utf-8"))
        for name in (
            "footprint-v1.schema.json",
            "footprint-v4.schema.json",
            "footprint-v5.schema.json",
            "footprint-v6.schema.json",
            "footprint-v7.schema.json",
            "footprint-v8.schema.json",
            "footprint-v9.schema.json",
            "footprint-v10.schema.json",
            "footprint-v14.schema.json",
            "footprint-v15.schema.json",
            "footprint-v21.schema.json",
            "footprint-v22.schema.json",
            "footprint-v23.schema.json",
            "footprint-v24.schema.json",
            "footprint-v25.schema.json",
            "footprint-v26.schema.json",
            f"footprint-placement-v{placement_version}.schema.json",
            "library-common-v1.schema.json",
        )
    ]
    if candidate:
        schemas.append(json.loads((root / "docs/schemas/footprint-v14-candidate.schema.json").read_text(encoding="utf-8")))
    for schema in schemas:
        Draft202012Validator.check_schema(schema)
    registry = Registry().with_resources(
        (schema["$id"], Resource.from_contents(schema)) for schema in schemas
    )
    by_format = {
        schema["properties"]["format"]["const"]: Draft202012Validator(schema, registry=registry)
        for schema in schemas
        if schema["$id"].startswith("urn:pcbcraft:schema:footprint:")
    }
    legacy = by_format["pcbcraft-footprint/1"]
    placement = Draft202012Validator(registry.contents(f"urn:pcbcraft:schema:footprint-placement:{placement_version}"), registry=registry)
    bundled = sorted((root / "libraries/basic-components/footprints").glob("*.json"))
    if not bundled:
        raise ValueError("No bundled footprint definitions found.")
    for path, validator in [(p, legacy) for p in bundled + definitions] + [(p, placement) for p in placements]:
        try:
            value = json.loads(path.read_text(encoding="utf-8"))
            if validator is legacy and isinstance(value, dict) and isinstance(value.get("format"), str):
                validator = by_format.get(value["format"], legacy)
            validator.validate(value)
            if isinstance(value, dict) and value.get("format") in ("pcbcraft-footprint/14", "pcbcraft-footprint/15", "pcbcraft-footprint/21", "pcbcraft-footprint/22", "pcbcraft-footprint/23", "pcbcraft-footprint/24", "pcbcraft-footprint/25", "pcbcraft-footprint/26"):
                validate_candidate(value)
        except (OSError, ValueError, ValidationError) as error:
            raise ValueError(f"{path}: {error}") from error
    print(
        f"Validated {len(schemas)} schemas, {len(bundled) + len(definitions)} "
        f"footprint definitions and {len(placements)} physical placement records."
    )


def unique_ids(document: dict, field: str) -> dict:
    """Index a footprint-local catalog and reject duplicate stable IDs."""
    items = document.get(field, [])
    by_id = {item["id"]: item for item in items}
    if len(by_id) != len(items):
        raise ValueError(f"{field} repeats a local ID")
    return by_id


def validate_candidate(document: dict) -> None:
    """Check cross-references and dimensional relationships in a format-14, format-15, format-21, format-22, format-23, format-24, format-25 or format-26 definition."""
    layers = unique_ids(document, "user_layers")
    fields = unique_ids(document, "fields")
    assets = unique_ids(document, "assets")
    ties = unique_ids(document, "net_ties")
    jumpers = unique_ids(document, "jumper_groups")
    unique_ids(document, "rule_areas")
    pads = document["pads"]
    physical_ids = {pad.get("id", pad["number"]) for pad in pads}
    if len(physical_ids) != len(pads):
        raise ValueError("physical pad IDs must be unique, including pads sharing a number")
    numbers = {pad["number"] for pad in pads}
    pin_one = document.get("orientation", {}).get("pin_1")
    if pin_one is not None and pin_one not in numbers:
        raise ValueError("orientation pin_1 does not name a pad")
    for area in document.get("rule_areas", []):
        if set(area.get("allow_pad_nets", [])) - numbers:
            raise ValueError(f"rule area {area['id']!r} allows the net of a pad the footprint does not have")
    for hole in [*pads, *document.get("non_plated_holes", [])]:
        size = hole.get("drill_nm") or hole.get("diameter_nm") or hole.get("plated_slot", {}).get("width_nm", 0)
        if hole.get("finished_hole", {}).get("tolerance", {}).get("minus_nm", 0) >= size > 0:
            raise ValueError("the minus tolerance of a hole must be smaller than the hole")
    for label, groups in (("net ties", ties), ("jumper groups", jumpers)):
        used = set()
        for group in groups.values():
            members = set(group["pads"])
            if members - numbers or members & used:
                raise ValueError(f"{label} must reference existing pads without repeating them across groups")
            used.update(members)
    roles = [field["role"] for field in fields.values() if field["role"] != "custom"]
    if len(set(roles)) != len(roles):
        raise ValueError("a footprint may define only one field per generated role")
    for item in [*fields.values(), *document.get("layer_artwork", [])]:
        layer = item.get("layer", {})
        if layer.get("kind") == "user" and layer["id"] not in layers:
            raise ValueError(f"unknown footprint user layer {layer['id']!r}")
        if layer.get("kind") == "outline" and (item["kind"] != "shape" or item["shape"]["fill"] != "none"):
            raise ValueError("footprint outline artwork must be unfilled geometry")
        content = item.get("text", {}).get("content", {})
        if content.get("kind") == "field" and content["id"] not in fields:
            raise ValueError(f"unknown footprint field {content['id']!r}")
        if "pad" in item and item["pad"] not in physical_ids:
            raise ValueError(f"unknown copper artwork pad {item['pad']!r}")
        if "net_tie" in item and item["net_tie"] not in ties:
            raise ValueError(f"unknown copper artwork net tie {item['net_tie']!r}")
    slots = [*document.get("mechanical_slots", []), *(pad["plated_slot"] for pad in pads if "plated_slot" in pad)]
    if any(slot["length_nm"] < slot["width_nm"] for slot in slots):
        raise ValueError("slot length must be at least its width")
    for hole in [*pads, *document.get("mechanical_slots", [])]:
        diameter = hole.get("drill_nm", hole.get("width_nm", 0))
        for machining in hole.get("machining", []):
            if machining["diameter_nm"] <= diameter:
                raise ValueError("post-machining diameter must exceed the original hole width")
    for field, media in (("imported_body_models", "model/"), ("reference_images", "image/")):
        for item in document.get(field, []):
            if field == "imported_body_models" and "asset" not in item and "source_path" in item:
                continue
            asset = assets.get(item.get("asset"))
            if asset is None or not asset["media_type"].startswith(media):
                raise ValueError(f"{field} must reference an asset with a matching media type")


def main() -> None:
    """Accept additional standalone records and report invalid input as a CLI error."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("definitions", nargs="*", type=Path, help="additional footprint definition JSON files")
    parser.add_argument("--placement", action="append", default=[], type=Path, help="one physical placement JSON record")
    parser.add_argument("--placement-version", type=int, choices=(15, 17), default=15, help="board vocabulary for physical placement records")
    parser.add_argument("--candidate", action="store_true", help="also validate the experimental footprint/14 contract")
    arguments = parser.parse_args()
    try:
        validate(arguments.definitions, arguments.placement, arguments.placement_version, candidate=arguments.candidate)
    except (OSError, ValueError, SchemaError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
