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
  primitive type in the schema.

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


def check_property_shape(
    label: str, descriptor: object, errors: list[str]
) -> None:
    if not isinstance(descriptor, dict):
        errors.append(f"{label}: property definition must be an object")
        return
    declared = descriptor.get("type")
    declared_types = declared if isinstance(declared, list) else [declared]
    if (
        not declared_types
        or any(item not in JSON_TYPES for item in declared_types)
    ):
        errors.append(
            f"{label}: property type {declared!r} must be one of "
            f"{', '.join(sorted(JSON_TYPES))}"
        )
    if "enum" in descriptor and not isinstance(descriptor["enum"], list):
        errors.append(f"{label}: enum must be a list")
    if "items" in descriptor:
        if descriptor.get("type") != "array":
            errors.append(f"{label}: items is only valid for an array")
        elif not isinstance(descriptor["items"], dict):
            errors.append(f"{label}: array items must be an object")
        else:
            check_property_shape(f"{label}.items", descriptor["items"], errors)
    if "properties" in descriptor:
        if descriptor.get("type") != "object":
            errors.append(f"{label}: properties is only valid for an object")
        elif not isinstance(descriptor["properties"], dict):
            errors.append(f"{label}: properties must be an object")
        else:
            for name, child in descriptor["properties"].items():
                check_property_shape(
                    f"{label}.{name}", child, errors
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
    """Validate the JSON-Schema subset used by the compat contracts."""
    name = path.name
    if not isinstance(schema, dict):
        errors.append(f"{rel(path)}: schema must be a JSON object")
        return [], {}
    title = schema.get("title")
    if not isinstance(title, str) or not title.strip():
        errors.append(f"{rel(path)}: title must be a non-empty string")
    if schema.get("type") != "object":
        errors.append(f"{rel(path)}: top-level type must be 'object'")
    required = schema.get("required")
    if not isinstance(required, list) or not required:
        errors.append(f"{rel(path)}: required must be a non-empty list")
        required = []
    else:
        bad = [
            item
            for item in required
            if not isinstance(item, str) or not item.strip()
        ]
        if bad:
            errors.append(f"{rel(path)}: required entries must be non-empty strings")
        if len(set(required)) != len(required):
            errors.append(f"{rel(path)}: required contains duplicate fields")
    properties = schema.get("properties")
    if not isinstance(properties, dict) or not properties:
        errors.append(f"{rel(path)}: properties must be a non-empty object")
        properties = {}
    for field in required:
        if isinstance(field, str) and field not in properties:
            errors.append(
                f"{rel(path)}: required field `{field}` is missing from properties"
            )
    for field, descriptor in properties.items():
        check_property_shape(f"{rel(path)}:{field}", descriptor, errors)
    return [str(item) for item in required if isinstance(item, str)], properties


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


def check_value(
    label: str, value: object, descriptor: object, errors: list[str]
) -> None:
    if not isinstance(descriptor, dict):
        return
    declared = descriptor.get("type")
    if declared is not None and not matches_type(value, declared):
        errors.append(
            f"{label}: expected type {declared!r}, got "
            f"{type(value).__name__}"
        )
        return
    if "enum" in descriptor and isinstance(descriptor["enum"], list):
        if value not in descriptor["enum"]:
            errors.append(f"{label}: {value!r} is not one of {descriptor['enum']!r}")
    if isinstance(value, str) and isinstance(descriptor.get("minLength"), int):
        if len(value) < descriptor["minLength"]:
            errors.append(
                f"{label}: shorter than minLength {descriptor['minLength']}"
            )
    if isinstance(value, list) and isinstance(descriptor.get("items"), dict):
        for index, item in enumerate(value):
            check_value(f"{label}[{index}]", item, descriptor["items"], errors)
    if isinstance(value, dict) and isinstance(
        descriptor.get("properties"), dict
    ):
        for key, child in descriptor["properties"].items():
            if key in value:
                check_value(f"{label}.{key}", value[key], child, errors)


def check_payload(
    path: Path, schema: dict, payload: object, properties: dict,
    errors: list[str]
) -> None:
    if not isinstance(payload, dict):
        errors.append(f"{rel(path)}: representative payload must be a JSON object")
        return
    required = schema.get("required")
    required = required if isinstance(required, list) else []
    missing = [
        str(field)
        for field in required
        if isinstance(field, str) and field not in payload
    ]
    if missing:
        lines = [
            f"{rel(path)}: representative payload is missing required field(s)"
        ]
        lines += [f"  - {field}" for field in bounded(sorted(missing))]
        errors.append("\n".join(lines))
    unknown = [key for key in payload if key not in properties]
    if unknown:
        lines = [
            f"{rel(path)}: representative payload has field(s) not in the schema"
        ]
        lines += [f"  + {key}" for key in bounded(sorted(unknown))]
        errors.append("\n".join(lines))
    for key, value in payload.items():
        descriptor = properties.get(key)
        if descriptor is not None:
            check_value(f"{rel(path)}:{key}", value, descriptor, errors)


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
        if properties:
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
