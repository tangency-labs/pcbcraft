#!/usr/bin/env python3
"""Validate native library JSON, including release wrappers, against the published schemas.

Uses Python 3.10+ and jsonschema 4.18+. References resolve from this repository
only. Cross-record semantic validation belongs to the engine's library resolver.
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
if tuple(int(part) for part in version("jsonschema").split(".")[:2]) < (4, 18):
    raise SystemExit('This checker requires jsonschema 4.18 or later.')

ROOT = Path(__file__).resolve().parent.parent
RELEASE_FORMAT_PREFIX = "pcbcraft-library-release/"
RELEASE_FORMAT = RELEASE_FORMAT_PREFIX + "1"
RELEASE_SCHEMA = "urn:pcbcraft:schema:library-release:1"
RELEASE_SUFFIX = ".pcrelease.json"
FORMATS = {
    "pcbcraft-symbol/1": "urn:pcbcraft:schema:symbol:1",
    "pcbcraft-symbol/2": "urn:pcbcraft:schema:symbol:2",
    "pcbcraft-symbol/4": "urn:pcbcraft:schema:symbol:4",
    "pcbcraft-symbol/5": "urn:pcbcraft:schema:symbol:5",
    "pcbcraft-symbol/6": "urn:pcbcraft:schema:symbol:6",
    "pcbcraft-symbol/7": "urn:pcbcraft:schema:symbol:7",
    "pcbcraft-symbol/8": "urn:pcbcraft:schema:symbol:8",
    "pcbcraft-symbol/9": "urn:pcbcraft:schema:symbol:9",
    "pcbcraft-symbol/10": "urn:pcbcraft:schema:symbol:10",
    "pcbcraft-symbol/11": "urn:pcbcraft:schema:symbol:11",
    "pcbcraft-symbol/12": "urn:pcbcraft:schema:symbol:12",
    "pcbcraft-symbol/3": "urn:pcbcraft:schema:symbol:3",
    "pcbcraft-footprint/1": "urn:pcbcraft:schema:footprint:1",
    "pcbcraft-footprint/4": "urn:pcbcraft:schema:footprint:4",
    "pcbcraft-footprint/5": "urn:pcbcraft:schema:footprint:5",
    "pcbcraft-footprint/6": "urn:pcbcraft:schema:footprint:6",
    "pcbcraft-footprint/7": "urn:pcbcraft:schema:footprint:7",
    "pcbcraft-footprint/8": "urn:pcbcraft:schema:footprint:8",
    "pcbcraft-footprint/9": "urn:pcbcraft:schema:footprint:9",
    "pcbcraft-footprint/10": "urn:pcbcraft:schema:footprint:10",
    "pcbcraft-footprint/14": "urn:pcbcraft:schema:footprint:14",
    "pcbcraft-footprint/15": "urn:pcbcraft:schema:footprint:15",
    "pcbcraft-footprint/21": "urn:pcbcraft:schema:footprint:21",
    "pcbcraft-footprint/22": "urn:pcbcraft:schema:footprint:22",
    "pcbcraft-footprint/23": "urn:pcbcraft:schema:footprint:23",
    "pcbcraft-footprint/24": "urn:pcbcraft:schema:footprint:24",
    "pcbcraft-footprint/25": "urn:pcbcraft:schema:footprint:25",
    "pcbcraft-footprint/26": "urn:pcbcraft:schema:footprint:26",
    "pcbcraft-category/1": "urn:pcbcraft:schema:category:1",
    "pcbcraft-part/1": "urn:pcbcraft:schema:part:1",
    "pcbcraft-part/2": "urn:pcbcraft:schema:part:2",
    "pcbcraft-part/4": "urn:pcbcraft:schema:part:4",
    "pcbcraft-part/5": "urn:pcbcraft:schema:part:5",
    "pcbcraft-part/6": "urn:pcbcraft:schema:part:6",
    "pcbcraft-part/7": "urn:pcbcraft:schema:part:7",
    "pcbcraft-part/8": "urn:pcbcraft:schema:part:8",
    "pcbcraft-manufacturer-part/1": "urn:pcbcraft:schema:manufacturer-part:1",
    "pcbcraft-model/1": "urn:pcbcraft:schema:model:1",
    "pcbcraft-lifecycle-assertion/1": "urn:pcbcraft:schema:lifecycle:1",
}
DIRECTORIES = {
    "symbols": "pcbcraft-symbol/",
    "footprints": "pcbcraft-footprint/",
    "categories": "pcbcraft-category/",
    "parts": "pcbcraft-part/",
    "manufacturer-parts": "pcbcraft-manufacturer-part/",
    "lifecycle-assertions": "pcbcraft-lifecycle-assertion/",
}
# Proposed 3D model records are discovered and checked here, but not yet packaged or loaded.
CHECKED_DIRECTORIES = {**DIRECTORIES, "models": "pcbcraft-model/"}


def distinct_object(pairs):
    """Reject duplicate JSON keys before a dictionary can discard their ambiguity."""
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key: {key}")
        result[key] = value
    return result


def parse_json(text):
    """Parse JSON while rejecting duplicate keys and unpaired UTF-16 surrogate escapes."""
    value = json.loads(text, object_pairs_hook=distinct_object)
    # Python's JSON reader permits lone surrogate escapes; Rust strings and the
    # native wire contract require Unicode scalars. Valid surrogate pairs combine.
    try:
        json.dumps(value, ensure_ascii=False).encode("utf-8")
    except UnicodeEncodeError as error:
        raise ValueError("JSON text must contain only Unicode scalar values") from error
    return value


def read_json(path):
    """Bound regular native records to the source loader's per-file limit."""
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"{path}: expected a regular file")
    with path.open("rb") as source:
        data = source.read(1024 * 1024 + 1)
    if len(data) > 1024 * 1024:
        raise ValueError(f"{path}: native record exceeds 1 MiB")
    return parse_json(data.decode("utf-8"))


def validators():
    """Check every published schema and register all references without network retrieval."""
    paths = sorted((ROOT / "docs/schemas").glob("*.schema.json"))
    schemas = [read_json(path) for path in paths]
    for path, schema in zip(paths, schemas):
        Draft202012Validator.check_schema(schema)
        if not isinstance(schema.get("$id"), str) or not schema["$id"]:
            raise ValueError(f"{path}: published schema needs a nonempty $id")
    registry = Registry().with_resources((schema["$id"], Resource.from_contents(schema)) for schema in schemas)
    return {schema["$id"]: Draft202012Validator(schema, registry=registry) for schema in schemas}


def records(root):
    """Discover flat native item directories; manifests are validated by the source loader."""
    return [path for name in CHECKED_DIRECTORIES for path in sorted((root / name).glob("*.json"))]


def validate(paths, sources):
    """Check discovered records against their directory kind; explicit files use their own formats."""
    checks = validators()
    bundled = [path for library in sorted((ROOT / "libraries").iterdir()) if library.is_dir() for path in records(library)]
    examples = records(ROOT / "examples/native-library") + records(ROOT / "examples/native-parts") + records(ROOT / "examples/sensor-node-library")
    discovered = bundled + examples + [path for source in sources for path in records(source)]
    inputs = [(path, path.parent.name) for path in discovered] + [(path, None) for path in paths]
    for path, directory in inputs:
        try:
            value = read_json(path)
            outer_format = value.get("format") if isinstance(value, dict) else None
            if isinstance(outer_format, str) and outer_format.startswith(RELEASE_FORMAT_PREFIX):
                if directory is not None and not path.name.endswith(RELEASE_SUFFIX):
                    raise ValueError(f"Release records require the {RELEASE_SUFFIX} suffix")
                checks[RELEASE_SCHEMA].validate(value)
                value = parse_json(value["native"])
                if isinstance(value, dict) and value.get("format") == "pcbcraft-lifecycle-assertion/1":
                    raise ValueError("Lifecycle assertions are not native release items")
            format_tag = value.get("format") if isinstance(value, dict) else None
            if not isinstance(format_tag, str) or format_tag not in FORMATS:
                raise ValueError("Unsupported native record format")
            if directory is not None and not format_tag.startswith(CHECKED_DIRECTORIES[directory]):
                raise ValueError(f"Format {format_tag} does not belong in {directory}/")
            checks[FORMATS[format_tag]].validate(value)
        except (OSError, ValueError, ValidationError) as error:
            raise ValueError(f"{path}: {error}") from error
    print(f"Validated {len(checks)} schemas and {len(inputs)} native library records offline.")


def main():
    """Expose structural validation without modifying library or project data."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("records", nargs="*", type=Path)
    parser.add_argument("--source", action="append", default=[], type=Path, help="additional flat native library folder")
    args = parser.parse_args()
    try:
        validate(args.records, args.source)
    except (OSError, ValueError, SchemaError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
