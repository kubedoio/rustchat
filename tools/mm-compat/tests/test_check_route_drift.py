"""Deliberate-drift tests for tools/mm-compat/check_route_drift.py."""

from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "check_route_drift.py"
SPEC = importlib.util.spec_from_file_location("check_route_drift", SCRIPT)
checker = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(checker)

ROUTE_SRC = """
use axum::{routing::get, Router};

pub fn router() -> Router<()> {
    Router::new()
        .route("/users", get(list_users))
        .route("/teams/{team_id}", get(get_team))
}

async fn list_users() {}
async fn get_team() {}
"""


def allowlist(**overrides) -> dict:
    data = {
        "schema_version": 1,
        "inventory_implemented_not_in_router": {},
        "inventory_manifest_conflict": {},
        "mobile_paths_not_in_openapi": {},
        "mobile_paths_not_in_router": {},
    }
    data.update(overrides)
    return data


class RouteDriftTest(unittest.TestCase):
    def run_check(
        self,
        inventory_rows: list[str] | None = None,
        static_paths: list[str] | None = None,
        openapi_paths: list[str] | None = None,
        overrides: dict | None = None,
        allowlist_data: dict | None = None,
    ) -> list[str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            backend = root / "v4"
            backend.mkdir()
            (backend / "mod.rs").write_text(ROUTE_SRC, encoding="utf-8")

            inventory = root / "inventory.csv"
            rows = inventory_rows or [
                "GET,/users,users.ts,1,users.rs,1,yes,no,no,listUsers",
                "GET,/teams/{team_id},teams.ts,1,teams.rs,1,yes,no,no,getTeam",
            ]
            inventory.write_text(
                "method,path_template,mobile_file,mobile_line,"
                "rustchat_handler_file,rustchat_handler_line,"
                "implemented,tested_trace,tested_contract,notes\n"
                + "\n".join(rows)
                + "\n",
                encoding="utf-8",
            )

            static = root / "static.json"
            static.write_text(
                json.dumps(
                    [
                        {"path": path, "references": []}
                        for path in (static_paths or ["/api/v4/users"])
                    ]
                ),
                encoding="utf-8",
            )

            openapi = root / "openapi.json"
            openapi.write_text(
                json.dumps(
                    [
                        {"method": "GET", "path": path}
                        for path in (
                            openapi_paths
                            or ["/api/v4/users", "/api/v4/teams/{team_id}"]
                        )
                    ]
                ),
                encoding="utf-8",
            )

            manifest = root / "capabilities.json"
            manifest.write_text(
                json.dumps({"route_overrides": overrides or {}}),
                encoding="utf-8",
            )

            allowlist_path = root / "allowlist.json"
            allowlist_path.write_text(
                json.dumps(allowlist_data or allowlist()), encoding="utf-8"
            )

            return checker.check_route_drift(
                backend, manifest, inventory, static, openapi, allowlist_path
            )

    def test_matching_inventory_passes(self) -> None:
        self.assertEqual(self.run_check(), [])

    def test_inventory_route_missing_from_router_fails(self) -> None:
        errors = self.run_check(
            inventory_rows=["GET,/missing,users.ts,1,users.rs,1,yes,no,no,missing"]
        )
        text = "\n".join(errors)
        self.assertIn("inventory_implemented_not_in_router", text)
        self.assertIn("  - GET /missing", text)

    def test_reviewed_allowlist_entry_passes(self) -> None:
        errors = self.run_check(
            inventory_rows=["GET,/missing,users.ts,1,users.rs,1,yes,no,no,missing"],
            allowlist_data=allowlist(
                inventory_implemented_not_in_router={
                    "GET /missing": "Pre-existing inventory drift."
                }
            ),
        )
        self.assertEqual(errors, [])

    def test_stale_allowlist_entry_fails(self) -> None:
        errors = self.run_check(
            allowlist_data=allowlist(
                inventory_implemented_not_in_router={
                    "GET /missing": "No longer applies."
                }
            )
        )
        text = "\n".join(errors)
        self.assertIn("stale", text)
        self.assertIn("  - GET /missing", text)

    def test_inventory_manifest_conflict_fails(self) -> None:
        errors = self.run_check(
            overrides={
                "GET /users": {
                    "status": "unsupported",
                    "reason": "not implemented",
                    "enforced": True,
                }
            }
        )
        text = "\n".join(errors)
        self.assertIn("inventory_manifest_conflict", text)
        self.assertIn("  - GET /users", text)

    def test_static_route_missing_from_openapi_fails(self) -> None:
        errors = self.run_check(
            static_paths=["/api/v4/users"],
            openapi_paths=["/api/v4/teams/{team_id}"],
        )
        text = "\n".join(errors)
        self.assertIn("mobile_paths_not_in_openapi", text)
        self.assertIn("  - /api/v4/users", text)

    def test_documented_mobile_path_missing_from_router_fails(self) -> None:
        path = "/plugins/playbooks/api/v0/playbooks"
        errors = self.run_check(
            static_paths=[path],
            openapi_paths=[path],
        )
        text = "\n".join(errors)
        self.assertIn("mobile_paths_not_in_router", text)
        self.assertIn(f"  - {path}", text)

    def test_concrete_id_path_maps_to_documented_template(self) -> None:
        template = "/plugins/playbooks/api/v0/runs/{id}/property_fields"
        concrete = "/plugins/playbooks/api/v0/runs/run123/property_fields"
        errors = self.run_check(
            static_paths=[concrete],
            openapi_paths=[template],
        )
        text = "\n".join(errors)
        self.assertIn("mobile_paths_not_in_router", text)
        self.assertIn(template, text)
        self.assertIn(concrete, text)

    def test_reviewed_template_allowlist_covers_concrete_id_paths(self) -> None:
        template = "/plugins/playbooks/api/v0/runs/{id}/property_values"
        errors = self.run_check(
            static_paths=[
                "/plugins/playbooks/api/v0/runs/run123/property_values",
                "/plugins/playbooks/api/v0/runs/run456/property_values",
            ],
            openapi_paths=[template],
            allowlist_data=allowlist(
                mobile_paths_not_in_router={
                    template: "Reviewed unsupported plugin template."
                }
            ),
        )
        self.assertEqual(errors, [])

    def test_concrete_id_path_maps_to_router_template_missing_from_openapi(
        self,
    ) -> None:
        template = "/teams/{team_id}"
        errors = self.run_check(
            static_paths=["/api/v4/teams/team123"],
            openapi_paths=["/api/v4/users"],
        )
        text = "\n".join(errors)
        self.assertIn("mobile_paths_not_in_openapi", text)
        self.assertIn(template, text)

    def test_concrete_id_path_matching_both_templates_is_healthy(self) -> None:
        errors = self.run_check(
            static_paths=["/api/v4/teams/team123"],
            openapi_paths=["/api/v4/users", "/api/v4/teams/{team_id}"],
        )
        self.assertEqual(errors, [])

    def test_reviewed_documented_mobile_path_allowlist_passes(self) -> None:
        path = "/plugins/playbooks/api/v0/playbooks"
        errors = self.run_check(
            static_paths=[f"/api/v4{path}"],
            openapi_paths=[f"/api/v4{path}"],
            allowlist_data=allowlist(
                mobile_paths_not_in_router={path: "Reviewed unsupported plugin."}
            ),
        )
        self.assertEqual(errors, [])

    def test_stale_documented_mobile_allowlist_entry_fails(self) -> None:
        path = "/plugins/playbooks/api/v0/playbooks"
        errors = self.run_check(
            allowlist_data=allowlist(
                mobile_paths_not_in_router={path: "No longer applies."}
            )
        )
        text = "\n".join(errors)
        self.assertIn("stale", text)
        self.assertIn(f"  - {path}", text)

    def test_static_path_absent_from_router_and_openapi_is_ignored(self) -> None:
        errors = self.run_check(
            static_paths=["/assets/index-a1b2c3.js"],
            openapi_paths=["/api/v4/users", "/api/v4/teams/{team_id}"],
        )
        self.assertEqual(errors, [])

    def test_allowlist_requires_reason(self) -> None:
        errors = self.run_check(
            allowlist_data=allowlist(
                inventory_implemented_not_in_router={"GET /missing": "  "}
            )
        )
        self.assertTrue(any("needs a non-empty reason" in error for error in errors))


if __name__ == "__main__":
    unittest.main()
