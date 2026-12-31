"""Generate type-only MCP client signatures from the command contract snapshot."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from textwrap import indent
from typing import Any

SCHEMAS = Path(__file__).resolve().parents[1] / "docs/schemas"
OUTPUT = SCHEMAS / "pcbcraft_commands.d.ts"
REGENERATE = "python scripts/generate_command_types.py"


def distinct_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Reject duplicate JSON object keys when loading a contract snapshot."""
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key: {key!r}")
        result[key] = value
    return result


def resolve_json_pointer(doc, pointer):
    """Resolve a local schema reference, including escaped property names."""
    if pointer == "#":
        return doc
    if not pointer.startswith("#/"):
        raise ValueError(f"Unsupported $ref: {pointer!r}")
    for raw_seg in pointer[2:].split("/"):
        seg = raw_seg.replace("~1", "/").replace("~0", "~")
        if isinstance(doc, dict) and seg in doc:
            doc = doc[seg]
        elif isinstance(doc, list) and seg.isdigit() and int(seg) < len(doc):
            doc = doc[int(seg)]
        else:
            raise KeyError(f"Unresolvable $ref pointer {pointer!r} at segment {seg!r}")
    return doc


def literal(value):
    return json.dumps(value, sort_keys=True, allow_nan=False)


def combine(parts, operator):
    unique = list(dict.fromkeys(parts))
    if not unique:
        return "unknown" if operator == "&" else "never"
    if len(unique) == 1:
        return unique[0]
    return "(" + f" {operator} ".join(unique) + ")"


def forbidden_fields(schema):
    """not-required and not-any-of-required forbid individual keys."""
    negative = schema.get("not", {})
    if isinstance(negative, dict):
        for clause in negative.get("anyOf", [negative]):
            if key := single_requirement(clause):
                yield key


def single_requirement(schema):
    if isinstance(schema, dict) and set(schema) == {"required"} and len(schema["required"]) == 1:
        return schema["required"][0]
    return None


def conditional_exclusions(schema):
    """Yield (names, excluded) for each `if` that only requires names and whose `then` forbids fields."""
    for clause in [schema, *schema.get("allOf", [])]:
        if not isinstance(clause, dict):
            continue
        condition, then = clause.get("if"), clause.get("then")
        if isinstance(condition, dict) and set(condition) == {"required"} and isinstance(then, dict):
            excluded = {key for key, value in then.get("properties", {}).items() if value is False}
            if excluded:
                yield set(condition["required"]), excluded


class SchemaTypes:
    def __init__(self, contracts):
        self.contracts = contracts
        self.aliases = {}

    def reference(self, root, pointer):
        try:
            target = resolve_json_pointer(root, pointer)
        except KeyError:
            root = self.contracts
            target = resolve_json_pointer(root, pointer)
        # Reserve the name before descending into potentially recursive records.
        key = (id(root), pointer)
        if key not in self.aliases:
            name = f"SchemaRef{len(self.aliases) + 1}"
            self.aliases[key] = name, None
            self.aliases[key] = name, self.render(target, root)
        return self.aliases[key][0]

    @staticmethod
    def _merge_inherited(inherited, properties):
        merged = dict(inherited) if inherited else {}
        for key, value in properties.items():
            if key not in merged or not isinstance(value, dict) or any(
                keyword in value
                for keyword in ("type", "const", "enum", "$ref", "properties", "required", "oneOf", "anyOf", "allOf")
            ):
                merged[key] = value
        return merged

    def tagged_fields(self, schema, root, inherited=None):
        """Collect fields introduced only by if/then on a required string enum."""
        branch_inherited = self._merge_inherited(inherited, schema.get("properties", {}))
        for tag in sorted(schema.get("required", [])):
            prop = schema.get("properties", {}).get(tag)
            if not isinstance(prop, dict) or "enum" not in prop:
                continue
            cases = {}
            for clause in [schema, *schema.get("allOf", [])]:
                if not isinstance(clause, dict) or "else" in clause or "then" not in clause:
                    continue
                condition = clause.get("if", {})
                if not isinstance(condition, dict):
                    continue
                selector = condition.get("properties", {}).get(tag, {})
                if not isinstance(selector, dict) or not isinstance(selector.get("const"), str):
                    continue
                value = selector["const"]
                if condition != {"properties": {tag: {"const": value}}, "required": [tag]}:
                    continue
                if value in prop["enum"]:
                    cases.setdefault(value, []).append(self.render(clause["then"], root, branch_inherited))
            if cases:
                variants = []
                for value, fields in cases.items():
                    selector = f"{{ {literal(tag)}: {literal(value)} }}"
                    variants.append(combine([selector, *fields], "&"))
                # Keep the fallback disjoint so it cannot bypass required fields.
                rest = [literal(value) for value in prop["enum"] if value not in cases]
                if rest:
                    variants.append(f"{{ {literal(tag)}: {combine(rest, '|')} }}")
                yield combine(variants, "|")

    def record(self, schema, root, inherited=None):
        props = schema.get("properties", {})
        required = set(schema.get("required", []))
        forbidden = set(forbidden_fields(schema))
        additional = schema.get("additionalProperties", True)
        inherited = inherited or {}
        fields = []
        for key in sorted(props.keys() | required | forbidden):
            optional = "" if key in required else "?"
            if key in forbidden:
                rendered = "never"
            elif key in props:
                prop_inherited = (
                    inherited[key].get("properties")
                    if isinstance(inherited.get(key), dict)
                    else None
                )
                rendered = self.render(props[key], root, prop_inherited)
                if rendered == "unknown" and key in inherited:
                    rendered = self.render(inherited[key], root)
            elif key in inherited:
                rendered = self.render(inherited[key], root)
            else:
                rendered = self.render(additional, root)
            fields.append(f"{literal(key)}{optional}: {rendered};")
        if not fields:
            if additional is True:
                return "object"
            return f"Record<string, {self.render(additional, root)}>"
        variants = list(self.tagged_fields(schema, root, inherited)) if additional is True else []
        record = "{\n" + indent("\n".join(fields), "  ") + "\n}"
        # A typeless required-only clause must not open its enclosing closed record.
        if additional is True and (
            variants or "additionalProperties" in schema or schema.get("type") == "object"
        ):
            record = f"OpenRecord<{record}>"
        return combine([record, *variants], "&")

    def alternatives(self, branches, root, exclusive, inherited=None, conditions=()):
        """Render a union whose branches exclude keys that belong only to the others.

        `conditions` holds the enclosing schema's (names, excluded) pairs; a branch
        that requires all the names also excludes those fields.
        """
        # A union of object literals alone permits mixing keys from closed
        # alternatives. Explicitly exclude the other variants' extra keys.
        keys = set()
        for branch in branches:
            if isinstance(branch, dict):
                keys.update(branch.get("properties", {}))
        required_only = []
        if exclusive:
            required_only = [
                set(branch["required"]) for branch in branches if isinstance(branch, dict) and set(branch) == {"required"}
            ]
        parts = []
        for branch in branches:
            if isinstance(branch, dict):
                props = branch.get("properties", {})
                required = set(branch.get("required", []))
                excluded = set()
                # One missing name separates this branch from a required-only one,
                # so adding that name would match both and fail oneOf.
                for names in required_only:
                    if len(missing := names - required) == 1:
                        excluded |= missing
                for names, fields in conditions:
                    if names <= required:
                        excluded |= fields
                if branch.get("additionalProperties") is False:
                    excluded.update(keys.difference(props))
                if excluded:
                    branch = dict(branch, properties={**props, **dict.fromkeys(excluded, False)})
            parts.append(self.render(branch, root, inherited))
        return combine(parts, "|")

    def render(self, schema, root, inherited=None):
        if isinstance(schema, bool):
            return "unknown" if schema else "never"
        if not isinstance(schema, dict):
            raise ValueError(f"Expected schema, got {schema!r}")
        parts = []
        if "$ref" in schema:
            parts.append(self.reference(root, schema["$ref"]))
        if "const" in schema:
            parts.append(literal(schema["const"]))
        elif "enum" in schema:
            parts.append(combine(map(literal, schema["enum"]), "|"))
        else:
            kind = schema.get("type")
            if isinstance(kind, list):
                return combine((self.render(dict(schema, type=t), root, inherited) for t in kind), "|")
            has_fields = "properties" in schema or "required" in schema
            if kind == "object" or (kind is None and has_fields):
                # A bare object guard must not give closed alternatives an
                # index signature or require one on interface-typed inputs.
                if not has_fields and "additionalProperties" not in schema and any(
                    key in schema for key in ("oneOf", "anyOf", "allOf")
                ):
                    parts.append("object")
                else:
                    parts.append(self.record(schema, root, inherited))
            elif kind == "array":
                parts.append(f"Array<{self.render(schema.get('items', True), root)}>")
            elif kind is not None:
                if kind not in ("integer", "number", "string", "boolean", "null"):
                    raise ValueError(f"Unsupported schema type: {kind!r}")
                parts.append("number" if kind == "integer" else kind)
        branch_inherited = self._merge_inherited(inherited, schema.get("properties", {}))
        conditions = list(conditional_exclusions(schema))
        for key in ("oneOf", "anyOf"):
            if key in schema:
                parts.append(self.alternatives(schema[key], root, key == "oneOf", branch_inherited, conditions))
        parts.extend(self.render(branch, root, branch_inherited) for branch in schema.get("allOf", []))
        # Ranges and more general conditionals remain server-side checks.
        return combine((part for part in parts if part != "unknown"), "&")


def generate(contracts):
    commands = contracts["commands"]
    windows = contracts["window_commands"]
    if commands.keys() & windows.keys():
        raise ValueError("Duplicate command across project and window catalogs")
    types = SchemaTypes(contracts)
    lines = [
        f"// Generated from command-contracts.json by {REGENERATE}. Do not edit.",
        f"// Command API version {contracts['command_api_version']}",
        "// Payload signatures only. Check list_commands for availability in this session.",
        "// Window commands need a live editor. Results without schemas are unknown.",
        "// Interfaces need no index signature; fresh literals may include extra keys.",
        "type OpenRecord<T extends object> = T | (T & Record<string, unknown>);",
        "",
        "export interface CommandSignatures {",
    ]
    for name, entry in sorted((commands | windows).items()):
        params = entry["params"]
        response = entry.get("response", entry.get("result", True))
        options = types.render(params, params)
        result = types.render(response, response)
        if name in windows:
            lines.append("  /** Window command. */")
        lines.append(indent(f"{literal(name)}(options: {options}): {result};", "  "))
    lines.append("}")
    for name, definition in types.aliases.values():
        lines.extend(["", f"type {name} = {definition};"])
    return "\n".join(lines) + "\n"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail on missing or stale output")
    parser.add_argument("--output", type=Path, default=OUTPUT)
    args = parser.parse_args(argv)
    source = (SCHEMAS / "command-contracts.json").read_text(encoding="utf-8")
    expected = generate(json.loads(source, object_pairs_hook=distinct_object)).encode("utf-8")
    if not args.check:
        args.output.write_bytes(expected)
    elif not args.output.is_file() or args.output.read_bytes() != expected:
        print(f"Missing or stale {args.output}; run {REGENERATE}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
