#!/usr/bin/env python3
"""Validate the Mattermost contract schemas and their representative payloads.

Part of the E4-T3 compatibility gate. Standard library only, deterministic.

Every ``backend/compat/contracts/*.schema.json`` file must:

* be a well-formed JSON object with a supported JSON-Schema shape;
* appear in the explicit ``SCHEMA_CONTRACTS`` mapping, which binds it to the
  contract test that validates that entity and to the reviewed set of required
  fields;
* keep exactly the reviewed ``required`` list (a dropped or newly added field
  fails with a bounded diff);
* accept the representative payload defined below for every required field and
  primitive type in the schema;
* resolve local ``$ref`` pointers, and enforce union ``type`` declarations,
  ``allOf`` (all branches), ``anyOf`` (at least one branch), and ``oneOf``
  (exactly one branch) while checking that payload;
* walk every nested schema node, including ``properties``, ``items``,
  combinators, ``definitions``/``$defs``, and ``$ref`` targets, so a
  non-local or missing reference in an unused branch still fails.

An extra schema file without a mapping fails as an *unreferenced schema*; a
mapping without a file fails as an *unknown schema*. The output is capped so a
bad change cannot flood CI logs.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CONTRACTS = ROOT / "backend" / "compat" / "contracts"
MAX_ERRORS = 20
MAX_DIFF_ITEMS = 10

JSON_TYPES = {
    "string",
    "integer",
    "number",
    "boolean",
    "object",
    "array",
    "null",
}

# Explicit contract mapping. A schema that is not named here is unreferenced.
# ``reference`` names the Rust contract-test function that exercises the same
# entity, so docs/tests and schemas cannot drift apart silently.
SCHEMA_CONTRACTS = {
    "user.schema.json": {
        "reference": (
            "backend/compat/tests/contract_validation.rs",
            "validate_user_response",
        ),
        "required": (
            "id",
            "create_at",
            "update_at",
            "username",
            "auth_service",
            "roles",
            "nickname",
        ),
        "payload": {
            "id": "12345678901234567890123456",
            "create_at": 1700000000000,
            "update_at": 1700000000000,
            "delete_at": 0,
            "username": "testuser",
            "auth_service": "",
            "email": "test@example.com",
            "email_verified": True,
            "nickname": "",
            "first_name": "",
            "last_name": "",
            "position": "",
            "roles": "system_user",
            "locale": "en",
            "timezone": {
                "useAutomaticTimezone": "true",
                "manualTimezone": "",
                "automaticTimezone": "",
            },
            "props": {},
            "notify_props": {},
            "last_picture_update": 0,
            "last_password_update": 0,
        },
    },
    "channel.schema.json": {
        "reference": (
            "backend/compat/tests/contract_validation.rs",
            "validate_channel_response",
        ),
        "required": (
            "id",
            "create_at",
            "update_at",
            "team_id",
            "type",
            "name",
            "display_name",
        ),
        "payload": {
            "id": "abcdefghijklmnopqrstuvwxyz",
            "create_at": 1700000000000,
            "update_at": 1700000000000,
            "delete_at": 0,
            "team_id": "",
            "type": "O",
            "name": "town-square",
            "display_name": "Town Square",
            "header": "",
            "purpose": "",
            "last_post_at": 1700000000000,
            "total_msg_count": 0,
            "creator_id": "12345678901234567890123456",
            "props": {},
            "policy_id": None,
        },
    },
    "post.schema.json": {
        "reference": (
            "backend/compat/tests/contract_validation.rs",
            "validate_post_response",
        ),
        "required": (
            "id",
            "create_at",
            "update_at",
            "user_id",
            "channel_id",
            "message",
            "type",
        ),
        "payload": {
            "id": "abcdefghijklmnopqrstuvwxyz",
            "create_at": 1700000000000,
            "update_at": 1700000000000,
            "edit_at": 0,
            "delete_at": 0,
            "user_id": "12345678901234567890123456",
            "channel_id": "abcdefghijklmnopqrstuvwxyz",
            "root_id": "",
            "original_id": "",
            "message": "hello",
            "type": "",
            "props": {},
            "file_ids": [],
            "metadata": {
                "embeds": [],
                "emojis": [],
                "files": [],
                "images": {},
                "reactions": [],
            },
            "reply_count": 0,
            "is_pinned": False,
            "has_reactions": False,
        },
    },
    "error.schema.json": {
        "reference": (
            "backend/compat/tests/contract_validation.rs",
            "validate_error_response",
        ),
        "required": ("id", "message", "status_code"),
        "payload": {
            "id": "api.user.login.invalid_credentials",
            "message": "Invalid credentials",
            "detailed_error": "",
            "request_id": "abc123",
            "status_code": 401,
        },
    },
}


def rel(path: Path) -> str:
    try:
        return path.resolve().relative_to(ROOT).as_posix()
    except ValueError:
        return path.as_posix()


def bounded(items: list[str]) -> list[str]:
    """Cap a diff/summary list so a single bad change stays readable."""
    if len(items) <= MAX_DIFF_ITEMS:
        return items
    shown = items[:MAX_DIFF_ITEMS]
    shown.append(f"... ({len(items) - MAX_DIFF_ITEMS} more)")
    return shown


def diff_lines(dropped: list[str], added: list[str]) -> list[str]:
    dropped = sorted(dropped)
    added = sorted(added)
    lines = [f"  - {item}" for item in dropped[:MAX_DIFF_ITEMS]]
    if len(dropped) > MAX_DIFF_ITEMS:
        lines.append(f"  ... ({len(dropped) - MAX_DIFF_ITEMS} more dropped)")
    lines += [f"  + {item}" for item in added[:MAX_DIFF_ITEMS]]
    if len(added) > MAX_DIFF_ITEMS:
        lines.append(f"  ... ({len(added) - MAX_DIFF_ITEMS} more added)")
    return lines


def matches_type(value: object, declared: object) -> bool:
    """Return True when ``value`` matches a JSON-Schema ``type`` declaration."""
    if isinstance(declared, list):
        return any(matches_type(value, item) for item in declared)
    if declared == "string":
        return isinstance(value, str)
    if declared == "integer":
        return isinstance(value, int) and not isinstance(value, bool)
    if declared == "number":
        return isinstance(value, (int, float)) and not isinstance(value, bool)
    if declared == "boolean":
        return isinstance(value, bool)
    if declared == "object":
        return isinstance(value, dict)
    if declared == "array":
        return isinstance(value, list)
    if declared == "null":
        return value is None
    return False


def check_type_declaration(
    label: str, descriptor: dict, errors: list[str]
) -> list[str]:
    """Validate ``type`` and return the known JSON types it declares.

    ``type`` may be a string or a non-empty list (a union such as
    ``["array", "null"]``). Malformed values, including unhashable JSON
    structures, are reported as bounded errors instead of raising.
    """
    declared = descriptor.get("type")
    if declared is None:
        return []
    if isinstance(declared, str):
        candidates = [declared]
    elif isinstance(declared, list) and declared:
        candidates = declared
    else:
        errors.append(
            f"{label}: type must be a string or a non-empty list of strings"
        )
        return []
    types: list[str] = []
    for item in candidates:
        if not isinstance(item, str):
            errors.append(
                f"{label}: type entries must be strings, got "
                f"{type(item).__name__}"
            )
            continue
        if item not in JSON_TYPES:
            errors.append(
                f"{label}: unknown type {item!r}; expected one of "
                f"{', '.join(sorted(JSON_TYPES))}"
            )
            continue
        types.append(item)
    return types


def check_required_list(
    label: str, value: object, properties: object, errors: list[str]
) -> list[str]:
    """Validate a ``required`` array safely, including malformed entries.

    Only string entries are returned; unhashable or non-string entries become
    bounded errors so duplicate detection and diffing never traceback.
    """
    if not isinstance(value, list) or not value:
        errors.append(f"{label}: required must be a non-empty list")
        return []
    fields: list[str] = []
    for item in value:
        if not isinstance(item, str) or not item.strip():
            errors.append(f"{label}: required entries must be non-empty strings")
            continue
        fields.append(item)
    if len(set(fields)) != len(fields):
        errors.append(f"{label}: required contains duplicate fields")
    if isinstance(properties, dict):
        for field in fields:
            if field not in properties:
                errors.append(
                    f"{label}: required field `{field}` is missing from properties"
                )
    return fields


def check_schema_node(
    label: str,
    descriptor: object,
    root: object,
    errors: list[str],
    seen_refs: set[str] | None = None,
    require_declaration: bool = True,
) -> None:
    """Validate one schema node, including every nested construct.

    ``seen_refs`` is shared across the document walk so a reference cycle is
    visited once. A missing or non-local ``$ref`` is always an error, even
    when no representative payload reaches that node.
    """
    if seen_refs is None:
        seen_refs = set()
    if not isinstance(descriptor, dict):
        errors.append(f"{label}: schema must be an object")
        return
    declared_types = check_type_declaration(label, descriptor, errors)
    has_alternative = False
    if "$ref" in descriptor:
        has_alternative = True
        reference = descriptor["$ref"]
        if not isinstance(reference, str) or not reference.strip():
            errors.append(f"{label}: $ref must be a non-empty string")
        else:
            target, ref_error = resolve_ref(reference, root)
            if ref_error:
                errors.append(f"{label}: {ref_error}")
            elif reference not in seen_refs:
                seen_refs.add(reference)
                check_schema_node(
                    f"{label} -> {reference}",
                    target,
                    root,
                    errors,
                    seen_refs,
                    require_declaration=False,
                )
    for keyword in ("anyOf", "oneOf", "allOf"):
        if keyword not in descriptor:
            continue
        has_alternative = True
        alternatives = descriptor[keyword]
        if not isinstance(alternatives, list) or not alternatives:
            errors.append(f"{label}: {keyword} must be a non-empty list")
            continue
        for index, alternative in enumerate(alternatives):
            if not isinstance(alternative, dict):
                errors.append(
                    f"{label}.{keyword}[{index}]: schema must be an object"
                )
                continue
            check_schema_node(
                f"{label}.{keyword}[{index}]",
                alternative,
                root,
                errors,
                seen_refs,
                require_declaration=False,
            )
    if require_declaration and not declared_types and not has_alternative:
        errors.append(
            f"{label}: property must declare type or $ref/anyOf/oneOf/allOf"
        )
    if "required" in descriptor:
        check_required_list(
            label,
            descriptor["required"],
            descriptor.get("properties"),
            errors,
        )
    if "enum" in descriptor and not isinstance(descriptor["enum"], list):
        errors.append(f"{label}: enum must be a list")
    if "items" in descriptor:
        if declared_types and "array" not in declared_types:
            errors.append(
                f"{label}: items is only valid when type includes array"
            )
        if not isinstance(descriptor["items"], dict):
            errors.append(f"{label}: array items must be an object")
        else:
            check_schema_node(
                f"{label}.items",
                descriptor["items"],
                root,
                errors,
                seen_refs,
                require_declaration=True,
            )
    if "properties" in descriptor:
        if declared_types and "object" not in declared_types:
            errors.append(
                f"{label}: properties is only valid when type includes object"
            )
        if not isinstance(descriptor["properties"], dict):
            errors.append(f"{label}: properties must be an object")
        else:
            for name, child in descriptor["properties"].items():
                check_schema_node(
                    f"{label}.{name}",
                    child,
                    root,
                    errors,
                    seen_refs,
                    require_declaration=True,
                )
    for keyword in ("definitions", "$defs"):
        if keyword not in descriptor:
            continue
        definitions = descriptor[keyword]
        if not isinstance(definitions, dict):
            errors.append(f"{label}: {keyword} must be an object")
            continue
        for name, definition in definitions.items():
            check_schema_node(
                f"{label}:{keyword}/{name}",
                definition,
                root,
                errors,
                seen_refs,
                require_declaration=False,
            )
    if "minLength" in descriptor and (
        not isinstance(descriptor["minLength"], int)
        or isinstance(descriptor["minLength"], bool)
        or descriptor["minLength"] < 0
    ):
        errors.append(f"{label}: minLength must be a non-negative integer")


def check_schema_shape(
    path: Path, schema: object, errors: list[str]
) -> tuple[list[str], dict]:
    """Validate the JSON-Schema subset used by the compat contracts.

    The whole document is walked, not only its top-level ``properties``, so
    malformed nested combinators, definitions, and references cannot hide
    behind an unused branch.
    """
    if not isinstance(schema, dict):
        errors.append(f"{rel(path)}: schema must be a JSON object")
        return [], {}
    title = schema.get("title")
    if not isinstance(title, str) or not title.strip():
        errors.append(f"{rel(path)}: title must be a non-empty string")
    if schema.get("type") != "object":
        errors.append(f"{rel(path)}: top-level type must be 'object'")
    properties = schema.get("properties")
    if not isinstance(properties, dict) or not properties:
        errors.append(f"{rel(path)}: properties must be a non-empty object")
        properties = {}
    required_value = schema.get("required")
    required = (
        [item for item in required_value if isinstance(item, str)]
        if isinstance(required_value, list)
        else []
    )
    check_schema_node(
        rel(path),
        schema,
        schema,
        errors,
        set(),
        require_declaration=False,
    )
    return required, properties


def check_required(
    path: Path, schema_required: list[str], expected: tuple[str, ...],
    errors: list[str]
) -> None:
    dropped = [field for field in expected if field not in schema_required]
    added = [field for field in schema_required if field not in expected]
    if not dropped and not added:
        return
    lines = [f"{rel(path)}: required fields drifted from the reviewed contract"]
    lines += diff_lines(dropped, added)
    errors.append("\n".join(lines))


def resolve_ref(reference: object, root: object) -> tuple[dict | None, str | None]:
    """Resolve a local ``#/...`` JSON pointer against ``root``.

    Returns ``(target, error)``. External references and missing pointers are
    rejected so a contract schema cannot silently depend on an unresolved
    definition.
    """
    if not isinstance(reference, str) or not reference.strip():
        return None, "$ref must be a non-empty string"
    if reference == "#":
        if isinstance(root, dict):
            return root, None
        return None, "$ref '#' does not resolve to an object schema"
    if not reference.startswith("#/"):
        return None, f"$ref {reference!r} must be a local #/ JSON pointer"
    current = root
    for raw_token in reference[2:].split("/"):
        token = raw_token.replace("~1", "/").replace("~0", "~")
        if isinstance(current, dict) and token in current:
            current = current[token]
        elif (
            isinstance(current, list)
            and token.isdigit()
            and int(token) < len(current)
        ):
            current = current[int(token)]
        else:
            return None, f"unresolved $ref {reference!r}"
    if not isinstance(current, dict):
        return None, f"$ref {reference!r} does not resolve to an object schema"
    return current, None


def value_errors(
    label: str,
    value: object,
    descriptor: object,
    root: object,
    seen_refs: frozenset[str] = frozenset(),
    top_level: bool = False,
) -> list[str]:
    """Validate a payload value against the supported JSON-Schema subset.

    Supports local ``$ref`` resolution, union ``type`` declarations,
    ``allOf`` (all must pass), ``anyOf`` (at least one must pass), and
    ``oneOf`` (exactly one must pass). A missing or non-local reference is a
    hard error rather than an ignored constraint.
    """
    errors: list[str] = []
    if not isinstance(descriptor, dict):
        return errors
    if "$ref" in descriptor:
        reference = descriptor["$ref"]
        target, ref_error = resolve_ref(reference, root)
        if ref_error:
            errors.append(f"{label}: {ref_error}")
        elif isinstance(reference, str) and reference not in seen_refs:
            assert target is not None
            errors.extend(
                value_errors(
                    label,
                    value,
                    target,
                    root,
                    seen_refs | {reference},
                    top_level,
                )
            )
    declared = descriptor.get("type")
    if declared is not None and not matches_type(value, declared):
        errors.append(
            f"{label}: expected type {declared!r}, got "
            f"{type(value).__name__}"
        )
        return errors
    if "enum" in descriptor and isinstance(descriptor["enum"], list):
        if value not in descriptor["enum"]:
            errors.append(f"{label}: {value!r} is not one of {descriptor['enum']!r}")
    if (
        isinstance(value, str)
        and isinstance(descriptor.get("minLength"), int)
        and not isinstance(descriptor.get("minLength"), bool)
    ):
        if len(value) < descriptor["minLength"]:
            errors.append(
                f"{label}: shorter than minLength {descriptor['minLength']}"
            )
    if isinstance(value, dict):
        required = descriptor.get("required")
        if isinstance(required, list):
            missing = [
                field
                for field in required
                if isinstance(field, str) and field not in value
            ]
            if missing:
                prefix = (
                    "representative payload is missing required field(s)"
                    if top_level
                    else "missing required field(s)"
                )
                lines = [f"{label}: {prefix}"]
                lines += [f"  - {field}" for field in bounded(sorted(missing))]
                errors.append("\n".join(lines))
        properties = descriptor.get("properties")
        if isinstance(properties, dict):
            for key, child in properties.items():
                if key in value:
                    errors.extend(
                        value_errors(
                            f"{label}.{key}",
                            value[key],
                            child,
                            root,
                            seen_refs,
                        )
                    )
    if isinstance(value, list) and isinstance(descriptor.get("items"), dict):
        for index, item in enumerate(value):
            errors.extend(
                value_errors(
                    f"{label}[{index}]",
                    item,
                    descriptor["items"],
                    root,
                    seen_refs,
                )
            )
    all_of = descriptor.get("allOf")
    if isinstance(all_of, list):
        for alternative in all_of:
            if not isinstance(alternative, dict):
                errors.append(f"{label}: allOf entries must be schema objects")
                continue
            errors.extend(
                value_errors(
                    label,
                    value,
                    alternative,
                    root,
                    seen_refs,
                    top_level,
                )
            )
    any_of = descriptor.get("anyOf")
    if isinstance(any_of, list):
        if not any(
            isinstance(alternative, dict)
            and not value_errors(
                label, value, alternative, root, seen_refs, top_level
            )
            for alternative in any_of
        ):
            errors.append(f"{label}: does not match any anyOf schema")
    one_of = descriptor.get("oneOf")
    if isinstance(one_of, list):
        matches = sum(
            1
            for alternative in one_of
            if isinstance(alternative, dict)
            and not value_errors(
                label, value, alternative, root, seen_refs, top_level
            )
        )
        if matches != 1:
            errors.append(
                f"{label}: oneOf matched {matches} schemas; "
                "expected exactly one"
            )
    return errors


def check_payload(
    path: Path, schema: dict, payload: object, properties: dict,
    errors: list[str]
) -> None:
    """Enforce the representative payload against the whole top-level schema."""
    if not isinstance(payload, dict):
        errors.append(f"{rel(path)}: representative payload must be a JSON object")
        return
    if properties:
        unknown = [key for key in payload if key not in properties]
        if unknown:
            lines = [
                f"{rel(path)}: representative payload has field(s) not in the schema"
            ]
            lines += [f"  + {key}" for key in bounded(sorted(unknown))]
            errors.append("\n".join(lines))
    # Validate the whole top-level schema, not only property descriptors, so
    # top-level $ref/allOf/anyOf/oneOf constraints also apply to the payload.
    errors.extend(
        value_errors(
            rel(path), payload, schema, schema, top_level=True
        )
    )


def check_reference(
    name: str, spec: dict, reference_root: Path, errors: list[str]
) -> None:
    reference = spec.get("reference")
    if (
        not isinstance(reference, tuple)
        or len(reference) != 2
        or not all(isinstance(item, str) and item for item in reference)
    ):
        errors.append(
            f"unreferenced schema `{name}`: SCHEMA_CONTRACTS must name a "
            "contract test file and function"
        )
        return
    reference_path, needle = reference
    path = reference_root / reference_path
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError) as exc:
        errors.append(
            f"unreferenced schema `{name}`: cannot read {reference_path}: {exc}"
        )
        return
    if needle not in text:
        errors.append(
            f"unreferenced schema `{name}`: {reference_path} does not contain "
            f"`{needle}`"
        )


def check_contracts(
    contracts_dir: Path = CONTRACTS,
    reference_root: Path = ROOT,
    specs: dict = SCHEMA_CONTRACTS,
) -> list[str]:
    errors: list[str] = []
    discovered = {
        path.name: path
        for path in sorted(contracts_dir.glob("*.schema.json"))
    }
    for name in sorted(discovered):
        if name not in specs:
            errors.append(
                f"unreferenced schema `{name}`: add an explicit SCHEMA_CONTRACTS "
                "mapping with a contract-test reference and representative payload"
            )
            continue
        path = discovered[name]
        spec = specs[name]
        try:
            schema = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError) as exc:
            errors.append(f"{rel(path)}: cannot parse JSON schema: {exc}")
            continue
        required, properties = check_schema_shape(path, schema, errors)
        if required:
            expected = spec.get("required", ())
            check_required(
                path,
                required,
                tuple(expected) if isinstance(expected, (tuple, list)) else (),
                errors,
            )
        if properties or spec.get("payload") is not None:
            check_payload(path, schema, spec.get("payload"), properties, errors)
        check_reference(name, spec, reference_root, errors)
    for name in sorted(set(specs) - set(discovered)):
        errors.append(
            f"unknown schema `{name}`: mapped by check_contract_schemas.py but "
            f"not found in {rel(contracts_dir)}"
        )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--contracts-dir", type=Path, default=CONTRACTS)
    parser.add_argument("--reference-root", type=Path, default=ROOT)
    args = parser.parse_args(argv)

    errors = check_contracts(args.contracts_dir, args.reference_root)
    if errors:
        for index, message in enumerate(sorted(set(errors))):
            if index >= MAX_ERRORS:
                print(
                    f"error: ... ({len(set(errors)) - MAX_ERRORS} more errors)",
                    file=sys.stderr,
                )
                break
            print(f"error: {message}", file=sys.stderr)
        return 1
    print(
        "contract schemas OK: "
        f"{len(SCHEMA_CONTRACTS)} schemas, each referenced by a contract test "
        "and backed by a representative payload"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
