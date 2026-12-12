"""Deliberate-drift tests for tools/mm-compat/check_contract_schemas.py."""

from __future__ import annotations

import copy
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "check_contract_schemas.py"
SPEC = importlib.util.spec_from_file_location("check_contract_schemas", SCRIPT)
checker = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(checker)

REAL_CONTRACTS = Path(__file__).resolve().parents[3] / "backend" / "compat" / "contracts"


class SchemaCheckTest(unittest.TestCase):
    def run_check(self, mutate=None, extra=None, specs=None) -> list[str]:
        with tempfile.TemporaryDirectory() as directory:
            contracts = Path(directory)
            for name in checker.SCHEMA_CONTRACTS:
                schema = json.loads((REAL_CONTRACTS / name).read_text())
                if mutate is not None:
                    schema = mutate(name, schema)
                (contracts / name).write_text(
                    json.dumps(schema), encoding="utf-8"
                )
            if extra:
                for name, schema in extra.items():
                    (contracts / name).write_text(
                        json.dumps(schema), encoding="utf-8"
                    )
            return checker.check_contracts(
                contracts, checker.ROOT, specs or checker.SCHEMA_CONTRACTS
            )

    def test_current_contracts_pass(self) -> None:
        self.assertEqual(self.run_check(), [])

    def test_malformed_json_fails(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            contracts = Path(directory)
            for name in checker.SCHEMA_CONTRACTS:
                (contracts / name).write_text("{not json", encoding="utf-8")
            errors = checker.check_contracts(contracts, checker.ROOT)
        self.assertTrue(any("cannot parse JSON schema" in error for error in errors))

    def test_malformed_schema_shape_fails(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["required"] = "id"
            return schema

        errors = self.run_check(mutate)
        self.assertTrue(
            any("required must be a non-empty list" in error for error in errors)
        )

    def test_ref_and_union_schema_passes(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"].update(
                    {
                        "tags": {
                            "type": ["array", "null"],
                            "items": {"type": "string"},
                        },
                        "owner": {"$ref": "#/definitions/owner"},
                        "choice": {
                            "anyOf": [{"type": "string"}, {"type": "integer"}]
                        },
                        "either": {
                            "oneOf": [{"type": "boolean"}, {"type": "null"}]
                        },
                        "combined": {
                            "allOf": [{"type": "object"}, {"type": "object"}]
                        },
                    }
                )
                schema["definitions"] = {"owner": {"type": "object"}}
            return schema

        self.assertEqual(self.run_check(mutate), [])

    def test_unhashable_malformed_type_and_required_fail_cleanly(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["id"]["type"] = {"bad": True}
                schema["properties"]["roles"]["type"] = ["string", {"bad": 1}]
                schema["required"] = ["id", {"bad": 1}]
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("type must be a string or a non-empty list", text)
        self.assertIn("type entries must be strings", text)
        self.assertIn("required entries must be non-empty strings", text)

    def test_missing_ref_fails(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["owner"] = {
                    "$ref": "#/definitions/missing"
                }
            return schema

        errors = self.run_check(mutate)
        self.assertTrue(
            any("unresolved $ref '#/definitions/missing'" in error for error in errors)
        )

    def test_removed_required_list_fails_even_if_payload_omits_fields(
        self,
    ) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        del specs["user.schema.json"]["payload"]["roles"]

        def mutate(name, schema):
            if name == "user.schema.json":
                del schema["required"]
            return schema

        errors = self.run_check(mutate, specs=specs)
        text = "\n".join(errors)
        self.assertIn("required must be a non-empty list", text)
        self.assertIn("required fields drifted from the reviewed contract", text)
        self.assertIn("  - roles", text)

    def test_empty_required_list_fails(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["required"] = []
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("required must be a non-empty list", text)
        self.assertIn("required fields drifted from the reviewed contract", text)

    def test_allof_branch_only_payload_property_is_not_unknown(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["branch_only"] = "value"

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["allOf"] = [
                    {
                        "type": "object",
                        "properties": {"branch_only": {"type": "string"}},
                    }
                ]
            return schema

        self.assertEqual(self.run_check(mutate, specs=specs), [])

    def test_ref_branch_only_payload_property_is_not_unknown(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["branch_only"] = "value"

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["$ref"] = "#/definitions/extra"
                schema["definitions"] = {
                    "extra": {
                        "type": "object",
                        "properties": {"branch_only": {"type": "string"}},
                    }
                }
            return schema

        self.assertEqual(self.run_check(mutate, specs=specs), [])

    def test_unsupported_json_schema_keyword_fails_closed(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["username"]["pattern"] = "^[a-z]+$"
                schema["definitions"] = {
                    "unused": {"not": {"type": "null"}}
                }
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("unsupported JSON Schema keyword 'pattern'", text)
        self.assertIn("unsupported JSON Schema keyword 'not'", text)

    def test_unsupported_format_value_fails_closed(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["id"]["format"] = "uuid"
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("unsupported JSON Schema keyword 'format'", text)
        self.assertIn("uuid", text)

    def test_invalid_email_payload_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["email"] = "not-an-email"

        errors = self.run_check(specs=specs)
        self.assertTrue(
            any("is not a valid email address" in error for error in errors)
        )

    def test_nonlocal_ref_inside_unused_definition_fails(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["definitions"] = {
                    "external": {
                        "$ref": "https://example.com/user.schema.json#/user"
                    }
                }
            return schema

        errors = self.run_check(mutate)
        self.assertTrue(
            any(
                "must be a local #/ JSON pointer" in error
                and "https://example.com/user.schema.json#/user" in error
                for error in errors
            )
        )

    def test_unhashable_ref_inside_definition_fails_cleanly(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["definitions"] = {
                    "bad": {"$ref": {"unhashable": True}}
                }
            return schema

        errors = self.run_check(mutate)
        self.assertTrue(
            any("$ref must be a non-empty string" in error for error in errors)
        )

    def test_missing_ref_inside_nested_unused_definition_fails(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["definitions"] = {
                    "broken": {
                        "allOf": [{"$ref": "#/definitions/does-not-exist"}]
                    }
                }
            return schema

        errors = self.run_check(mutate)
        self.assertTrue(
            any(
                "unresolved $ref '#/definitions/does-not-exist'" in error
                for error in errors
            )
        )

    def test_top_level_allof_rejects_mismatched_payload_field(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["allOf"] = [
                    {"properties": {"id": {"type": "integer"}}}
                ]
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("expected type 'integer'", text)
        self.assertIn("id", text)

    def test_valid_top_level_allof_passes(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["allOf"] = [
                    {
                        "type": "object",
                        "properties": {"id": {"type": "string"}},
                    }
                ]
            return schema

        self.assertEqual(self.run_check(mutate), [])

    def test_valid_top_level_ref_passes(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["$ref"] = "#/definitions/user"
                schema["definitions"] = {
                    "user": {
                        "type": "object",
                        "properties": {"id": {"type": "string"}},
                    }
                }
            return schema

        self.assertEqual(self.run_check(mutate), [])

    def test_ref_payload_is_validated_against_target(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["owner"] = {}

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["owner"] = {
                    "$ref": "#/definitions/owner"
                }
                schema["definitions"] = {
                    "owner": {
                        "type": "object",
                        "required": ["id"],
                        "properties": {"id": {"type": "string"}},
                    }
                }
            return schema

        errors = self.run_check(mutate, specs=specs)
        text = "\n".join(errors)
        self.assertIn("missing required field(s)", text)
        self.assertIn("  - id", text)

    def test_anyof_payload_matching_none_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["choice"] = True

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["choice"] = {
                    "anyOf": [{"type": "string"}, {"type": "integer"}]
                }
            return schema

        errors = self.run_check(mutate, specs=specs)
        self.assertTrue(
            any("does not match any anyOf schema" in error for error in errors)
        )

    def test_oneof_payload_matching_multiple_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["either"] = "value"

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["either"] = {
                    "oneOf": [
                        {"type": "string"},
                        {"type": ["string", "null"]},
                    ]
                }
            return schema

        errors = self.run_check(mutate, specs=specs)
        self.assertTrue(
            any(
                "oneOf matched 2 schemas; expected exactly one" in error
                for error in errors
            )
        )

    def test_union_type_payload_is_validated(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["user.schema.json"]["payload"]["tags"] = "not-an-array"

        def mutate(name, schema):
            if name == "user.schema.json":
                schema["properties"]["tags"] = {"type": ["array", "null"]}
            return schema

        errors = self.run_check(mutate, specs=specs)
        self.assertTrue(
            any("expected type ['array', 'null']" in error for error in errors)
        )

    def test_dropped_required_field_fails_with_diff(self) -> None:
        def mutate(name, schema):
            if name == "user.schema.json":
                schema["required"].remove("roles")
            return schema

        errors = self.run_check(mutate)
        text = "\n".join(errors)
        self.assertIn("required fields drifted from the reviewed contract", text)
        self.assertIn("  - roles", text)

    def test_payload_missing_required_field_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        del specs["user.schema.json"]["payload"]["roles"]
        errors = self.run_check(specs=specs)
        text = "\n".join(errors)
        self.assertIn("representative payload is missing required field", text)
        self.assertIn("  - roles", text)

    def test_wrong_payload_primitive_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["error.schema.json"]["payload"]["status_code"] = "401"
        errors = self.run_check(specs=specs)
        self.assertTrue(
            any("expected type 'integer'" in error for error in errors)
        )

    def test_unreferenced_schema_fails(self) -> None:
        errors = self.run_check(
            extra={"team.schema.json": {"type": "object", "required": []}}
        )
        self.assertTrue(
            any("unreferenced schema `team.schema.json`" in error for error in errors)
        )

    def test_unknown_mapped_schema_fails(self) -> None:
        specs = copy.deepcopy(checker.SCHEMA_CONTRACTS)
        specs["team.schema.json"] = copy.deepcopy(specs["error.schema.json"])
        errors = self.run_check(specs=specs)
        self.assertTrue(
            any("unknown schema `team.schema.json`" in error for error in errors)
        )


if __name__ == "__main__":
    unittest.main()
