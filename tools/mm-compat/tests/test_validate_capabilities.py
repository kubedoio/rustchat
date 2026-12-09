"""Deliberate-drift tests for tools/mm-compat/validate_capabilities.py."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "validate_capabilities.py"
SPEC = importlib.util.spec_from_file_location("validate_capabilities", SCRIPT)
validator = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(validator)

ROUTE_SRC = """
use axum::{routing::{get, post}, http::StatusCode, Json, Router};
use axum::response::IntoResponse;
use serde_json::{json, Value};

pub fn router() -> Router<()> {
    Router::new()
        .route("/stub", post(stub_handler))
        .route("/real", get(real_handler))
        .route("/gone", get(gone_handler))
        .route("/delegated", post(delegated_handler))
        .route("/helper-real", get(helper_real_handler))
}

async fn stub_handler() -> Json<Value> {
    Ok(Json(json!({})))
}

async fn real_handler() -> Json<Value> {
    let value = load().await;
    Ok(Json(value))
}

async fn gone_handler() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({"status_code": 501})))
}

async fn delegated_handler() -> impl IntoResponse {
    saml_not_implemented()
}

fn saml_not_implemented() -> impl IntoResponse {
    stub_not_implemented()
}

fn stub_not_implemented() -> impl IntoResponse {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({"status_code": 501})))
}

async fn helper_real_handler() -> Json<Value> {
    real_handler().await
}
"""


def base_manifest() -> dict:
    features = {
        key: {
            "status": "unsupported",
            "note": "not implemented",
            "reason": "not implemented",
        }
        for key in validator.CONFIG_MAPPING
    }
    features["post_search"] = {
        "status": "partial",
        "since": "0.1.0",
        "client_visible": True,
        "note": "PostgreSQL search only",
        "reason": "Elasticsearch is unavailable",
    }
    return {
        "schema_version": 1,
        "mm_compat_version": "9.5.0",
        "updated_at": "2026-12-08",
        "features": features,
        "route_overrides": {},
    }


def valid_override() -> dict:
    return {
        "POST /stub": {
            "status": "unsupported",
            "enforced": False,
            "reason": "stub",
            "replaces": "success-shaped stub; see E1-T2",
        },
        "GET /gone": {
            "status": "unsupported",
            "enforced": True,
            "reason": "already returns 501",
            "replaces": "501",
        },
        "POST /delegated": {
            "status": "unsupported",
            "enforced": True,
            "reason": "delegates to a 501 helper",
            "replaces": "501",
        },
    }


class ValidatorTest(unittest.TestCase):
    def run_validator(
        self, manifest: dict, source: str = ROUTE_SRC, flags: tuple[str, ...] = ("--check",)
    ) -> tuple[int, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest_path = root / "capabilities.json"
            src = root / "src"
            src.mkdir()
            (src / "mod.rs").write_text(source, encoding="utf-8")
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr), contextlib.redirect_stdout(io.StringIO()):
                code = validator.main(
                    [*flags, "--manifest", str(manifest_path), "--src", str(src)]
                )
            return code, stderr.getvalue()

    def test_valid_fixture_passes(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 0, stderr)

    def test_delegated_501_helper_is_detected(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["POST /delegated"]["enforced"] = False
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `POST /delegated` is pending but its handler already returns 501",
            stderr,
        )

    def test_missing_override_for_stub_fails(self) -> None:
        code, stderr = self.run_validator(base_manifest())
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: POST /stub", stderr)

    def test_unknown_override_route_fails(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            **valid_override(),
            "GET /does-not-exist": {
                "status": "unsupported",
                "enforced": False,
                "reason": "stub",
                "replaces": "success-shaped stub; see E1-T2",
            },
        }
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("unknown route_overrides key: GET /does-not-exist", stderr)

    def test_version_must_be_plain_semver(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["mm_compat_version"] = "9.5"
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("must be plain X.Y.Z", stderr)

    def test_supported_feature_requires_contract_test(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["oidc"] = {
            "status": "supported",
            "since": "0.1.0",
            "note": "implemented",
        }
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` (supported) requires contract_test", stderr)

    def test_config_mapping_mismatch_fails(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        del manifest["features"]["mfa"]
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("/config/client feature `mfa` is missing from manifest", stderr)

    def test_enforced_true_on_success_stub_fails(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["POST /stub"]["enforced"] = True
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `POST /stub` is enforced but its handler is success-shaped",
            stderr,
        )

    def test_enforced_false_on_real_501_fails(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["GET /gone"]["enforced"] = False
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /gone` is pending but its handler already returns 501",
            stderr,
        )

    def test_enforced_must_be_boolean(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["POST /stub"]["enforced"] = "no"
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("requires boolean enforced", stderr)

    def test_strict_fails_while_pending_remains(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        code, stderr = self.run_validator(manifest, flags=("--strict",))
        self.assertEqual(code, 1)
        self.assertIn("pending E1-T2", stderr)


if __name__ == "__main__":
    unittest.main()
