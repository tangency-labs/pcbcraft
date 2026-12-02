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


def validate(definitions: list[Path], placements: list[Path], placement_version: int = 15) -> None:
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
            f"footprint-placement-v{placement_version}.schema.json",
            "library-common-v1.schema.json",
        )
    ]
    for schema in schemas:
        Draft202012Validator.check_schema(schema)
    registry = Registry().with_resources(
        (schema["$id"], Resource.from_contents(schema)) for schema in schemas
    )
    legacy, npth, slots, current, oriented, padstack, layer_padstack, polygon_pad, placement, _common = [Draft202012Validator(schema, registry=registry) for schema in schemas]
    # Other or malformed format fields are rejected by the format-1 validator.
    by_format = {"pcbcraft-footprint/4": npth, "pcbcraft-footprint/5": slots, "pcbcraft-footprint/6": current, "pcbcraft-footprint/7": oriented, "pcbcraft-footprint/8": padstack, "pcbcraft-footprint/9": layer_padstack, "pcbcraft-footprint/10": polygon_pad}
    bundled = sorted((root / "libraries/basic-components/footprints").glob("*.json"))
    if not bundled:
        raise ValueError("No bundled footprint definitions found.")
    for path, validator in [(p, legacy) for p in bundled + definitions] + [(p, placement) for p in placements]:
        try:
            value = json.loads(path.read_text(encoding="utf-8"))
            if validator is legacy and isinstance(value, dict) and isinstance(value.get("format"), str):
                validator = by_format.get(value["format"], legacy)
            validator.validate(value)
        except (OSError, ValueError, ValidationError) as error:
            raise ValueError(f"{path}: {error}") from error
    print(
        f"Validated {len(schemas)} schemas, {len(bundled) + len(definitions)} "
        f"footprint definitions and {len(placements)} physical placement records."
    )


def main() -> None:
    """Accept additional standalone records and report invalid input as a CLI error."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("definitions", nargs="*", type=Path, help="additional footprint definition JSON files")
    parser.add_argument("--placement", action="append", default=[], type=Path, help="one physical placement JSON record")
    parser.add_argument("--placement-version", type=int, choices=(15, 17), default=15, help="board vocabulary for physical placement records")
    arguments = parser.parse_args()
    try:
        validate(arguments.definitions, arguments.placement, arguments.placement_version)
    except (OSError, ValueError, SchemaError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
