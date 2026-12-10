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
        .route("/status-stub", post(status_stub_handler))
        .route("/helper-success", get(helper_success_handler))
        .route("/mixed", get(mixed_handler))
        .route("/from-u16", get(from_u16_handler))
        .route("/tuple-501", get(tuple_501_handler))
}

async fn stub_handler() -> Json<Value> {
    Ok(Json(json!({})))
}

async fn status_stub_handler() -> Json<Value> {
    Ok(Json(serde_json::json!({"status": "OK"})))
}

async fn helper_success_handler() -> Json<Value> {
    helper_success_inner().await
}

async fn helper_success_inner() -> Json<Value> {
    let value = load().await;
    let _ = value;
    Ok(Json(serde_json::json!({"success": true})))
}

async fn mixed_handler() -> impl IntoResponse {
    if false {
        (StatusCode::NOT_IMPLEMENTED, Json(json!({"status_code": 501})))
    } else {
        (StatusCode::OK, Json(json!({"status": "OK"})))
    }
}

async fn from_u16_handler() -> impl IntoResponse {
    (StatusCode::from_u16(501).unwrap(), Json(json!({"status_code": 501})))
}

async fn tuple_501_handler() -> impl IntoResponse {
    (501, Json(json!({"status_code": 501})))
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


FABRICATED_SRC = """
use axum::{routing::{get, post}, Json, Router};
use serde_json::{json, Value};

pub fn router() -> Router<()> {
    Router::new()
        .route("/invite", post(invite_handler))
        .route("/cert-status", get(cert_status_handler))
        .route("/retention", get(retention_handler))
        .route("/honest", get(honest_handler))
        .route("/honest-enabled", get(honest_enabled_handler))
}

async fn invite_handler() -> Json<Value> {
    Ok(Json(json!({"invite_token": ""})))
}

async fn cert_status_handler() -> Json<Value> {
    Ok(Json(json!({
        "idp_certificate_file": false,
        "public_certificate_file": false
    })))
}

async fn retention_handler() -> Json<Value> {
    Ok(Json(json!({"policies": [], "total_count": 0})))
}

async fn honest_handler() -> Json<Value> {
    Ok(Json(json!({"allowed": false})))
}

async fn honest_enabled_handler() -> Json<Value> {
    Ok(Json(json!({"enabled": false})))
}
"""


REALWORK_FABRICATED_SRC = """
use axum::{extract::State, routing::{get, post}, Json, Router};
use serde_json::{json, Value};

pub fn router() -> Router<()> {
    Router::new()
        .route("/real-fake", post(real_fake_handler))
        .route("/real-honest", get(real_honest_handler))
        .route("/brace-fake", post(brace_fake_handler))
        .route("/honest-enabled", get(honest_enabled_handler))
        .route("/sentinel-ip", post(sentinel_ip_handler))
        .route("/sentinel-id", post(sentinel_id_handler))
        .route("/config-ip", get(config_ip_handler))
        .route("/honest-name", get(honest_name_handler))
}

async fn real_fake_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"invite_token": ""})))
}

async fn real_honest_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"allowed": false})))
}

async fn brace_fake_handler() -> Json<Value> {
    Ok(Json(json! { "invite_token": "" }))
}

async fn honest_enabled_handler() -> Json<Value> {
    Ok(Json(json!({"enabled": false})))
}

async fn sentinel_ip_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"ip": "127.0.0.1"})))
}

async fn sentinel_id_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"id": "stub-123"})))
}

async fn config_ip_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"ip": "8.8.8.8"})))
}

async fn honest_name_handler(State(state): State<AppState>) -> Json<Value> {
    let _cfg = &state.config;
    Ok(Json(json!({"name": "stubborn"})))
}
"""


EMPTY_BRACE_SRC = """
use axum::{routing::get, Json, Router};
use serde_json::{json, Value};

pub fn router() -> Router<()> {
    Router::new().route("/empty", get(empty_handler))
}

async fn empty_handler() -> Json<Value> {
    Ok(Json(json! {}))
}
"""


REAL_ONLY_SRC = """
use axum::{routing::get, Json, Router};
use serde_json::Value;

pub fn router() -> Router<()> {
    Router::new().route("/real", get(real_handler))
}

async fn real_handler() -> Json<Value> {
    let value = load().await;
    Ok(Json(value))
}
"""


BARE_LITERAL_SRC = """
use axum::{routing::get, Json, Router};
use axum::response::IntoResponse;
use serde_json::{json, Value};

pub fn router() -> Router<()> {
    Router::new()
        .route("/bare-true", get(bare_true_handler))
        .route("/bare-false", get(bare_false_handler))
        .route("/bare-one", get(bare_one_handler))
        .route("/bare-zero", get(bare_zero_handler))
        .route("/bare-suffixed", get(bare_suffixed_handler))
        .route("/unsupported", get(unsupported_handler))
        .route("/passed-literal", get(passed_literal_handler))
        .route("/placeholder", get(placeholder_handler))
}

async fn bare_true_handler() -> Json<Value> {
    Ok(Json(json!(true)))
}

async fn bare_false_handler() -> Json<Value> {
    Ok(Json(json!(false)))
}

async fn bare_one_handler() -> Json<Value> {
    Ok(Json(json!(1)))
}

async fn bare_zero_handler() -> Json<Value> {
    Ok(Json(json!(0)))
}

async fn bare_suffixed_handler() -> Json<Value> {
    Ok(Json(json!(0u64)))
}

async fn unsupported_handler() -> impl IntoResponse {
    unsupported("shared_channels")
}

async fn passed_literal_handler() -> Json<Value> {
    consume(json!(true));
    Ok(Json(load().await))
}

async fn placeholder_handler() -> Json<Value> {
    Ok(Json(json!({"invite_token": ""})))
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
        "POST /status-stub": {
            "status": "unsupported",
            "enforced": False,
            "reason": "direct status-only success literal",
            "replaces": "success-shaped stub; see E1-T2",
        },
        "GET /helper-success": {
            "status": "unsupported",
            "enforced": False,
            "reason": "helper does I/O and returns a hardcoded success object",
            "replaces": "success-shaped stub; see E1-T2",
        },
        "GET /mixed": {
            "status": "unsupported",
            "enforced": False,
            "reason": "mixed 501 and success branches",
            "replaces": "success-shaped stub; see E1-T2",
        },
        "GET /from-u16": {
            "status": "unsupported",
            "enforced": True,
            "reason": "StatusCode::from_u16(501)",
            "replaces": "already returns 501",
        },
        "GET /tuple-501": {
            "status": "unsupported",
            "enforced": True,
            "reason": "(501, ...) tuple return",
            "replaces": "already returns 501",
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

    def markers(self, body: str, method: str = "GET") -> list[str]:
        cleaned = validator.clean(body)
        return validator.direct_markers(
            cleaned, validator.mask_literals(cleaned), method
        )

    def test_valid_fixture_passes(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 0, stderr)

    def test_cfg_test_modules_are_not_scanned_as_routes(self) -> None:
        source = ROUTE_SRC + """

#[cfg(test)]
mod tests {
    use super::*;

    fn test_router() -> Router<()> {
        Router::new().route("/test-only", get(real_handler))
    }
}
"""
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        code, stderr = self.run_validator(manifest, source=source)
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

    def test_direct_success_literal_requires_override(self) -> None:
        code, stderr = self.run_validator(base_manifest())
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: POST /status-stub", stderr)

    def test_helper_io_then_success_literal_requires_override(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        del overrides["GET /helper-success"]
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: GET /helper-success", stderr)

    def test_mixed_handler_enforced_true_fails(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["GET /mixed"]["enforced"] = True
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /mixed` is enforced but its handler is mixed 501/success",
            stderr,
        )

    def test_mixed_handler_enforced_false_passes(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 0, stderr)

    def test_from_u16_501_marker_is_recognized(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["GET /from-u16"]["enforced"] = False
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /from-u16` is pending but its handler already returns 501",
            stderr,
        )

    def test_tuple_501_marker_is_recognized(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["GET /tuple-501"]["enforced"] = False
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /tuple-501` is pending but its handler already returns 501",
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

    def test_feature_unknown_field_fails(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["ldap"]["unexpected"] = True
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("feature `ldap` has unknown field 'unexpected'", stderr)

    def test_override_unknown_field_fails(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["POST /stub"]["note"] = "not allowed here"
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "route_overrides['POST /stub'] has unknown field 'note'", stderr
        )

    def test_unsupported_feature_forbids_since(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["ldap"]["since"] = "0.1.0"
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("feature `ldap` (unsupported) forbids since", stderr)

    def test_unsupported_feature_forbids_contract_test(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["ldap"]["contract_test"] = "backend/tests/ldap.rs::test"
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("feature `ldap` (unsupported) forbids contract_test", stderr)

    def test_contract_test_must_be_a_string(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["oidc"] = {
            "status": "supported",
            "since": "0.1.0",
            "note": "implemented",
            "contract_test": 42,
        }
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "feature `oidc` contract_test must be a string when present", stderr
        )

    def test_partial_contract_test_must_be_a_string(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        manifest["features"]["post_search"]["contract_test"] = 42
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn(
            "feature `post_search` contract_test must be a string when present",
            stderr,
        )

    def test_feature_requires_note(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = valid_override()
        del manifest["features"]["ldap"]["note"]
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("feature `ldap` must have a string note", stderr)

    def test_supported_override_status_is_rejected(self) -> None:
        manifest = base_manifest()
        overrides = valid_override()
        overrides["POST /stub"]["status"] = "supported"
        manifest["route_overrides"] = overrides
        code, stderr = self.run_validator(manifest)
        self.assertEqual(code, 1)
        self.assertIn("route_overrides['POST /stub'] has invalid status", stderr)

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
        self.assertIn(
            "strict mode: 4 unsupported route overrides are still success-shaped stubs",
            stderr,
        )

    def test_partial_override_with_contract_test_passes_check_and_strict(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "partial",
                "enforced": False,
                "reason": "returns the Mattermost status-only success envelope",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 0, stderr)
        code, stderr = self.run_validator(
            manifest, source=REAL_ONLY_SRC, flags=("--strict",)
        )
        self.assertEqual(code, 0, stderr)

    def test_unsupported_override_forbids_contract_test(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "unsupported",
                "enforced": False,
                "reason": "not implemented",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn(
            "route_overrides['GET /real'] (unsupported) forbids contract_test",
            stderr,
        )

    def test_non_partial_override_forbids_contract_test(self) -> None:
        # Only `partial` overrides may name a contract_test; a supported
        # override is already an invalid status, but the schema must also say
        # plainly that contract_test is not allowed there.
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "supported",
                "enforced": False,
                "reason": "claims full support",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn(
            "route_overrides['GET /real'] (supported) forbids contract_test",
            stderr,
        )

    def test_partial_override_rejects_non_string_contract_test(self) -> None:
        # An explicit JSON null is a present value, not an absent field.
        for value in (None, 1, True, ["api_v4_real::test_real_contract"]):
            with self.subTest(value=value):
                manifest = base_manifest()
                manifest["route_overrides"] = {
                    "GET /real": {
                        "status": "partial",
                        "enforced": False,
                        "reason": "returns the Mattermost status-only envelope",
                        "contract_test": value,
                    }
                }
                code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
                self.assertEqual(code, 1)
                self.assertIn(
                    "route_overrides['GET /real'] contract_test must be a "
                    "string when present",
                    stderr,
                )

    def test_partial_override_rejects_blank_contract_test(self) -> None:
        for value in ("", "   ", "\t\n"):
            with self.subTest(value=value):
                manifest = base_manifest()
                manifest["route_overrides"] = {
                    "GET /real": {
                        "status": "partial",
                        "enforced": False,
                        "reason": "returns the Mattermost status-only envelope",
                        "contract_test": value,
                    }
                }
                code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
                self.assertEqual(code, 1)
                self.assertIn(
                    "route_overrides['GET /real'] contract_test must be a "
                    "non-empty string",
                    stderr,
                )

    def test_partial_override_rejects_surrounding_whitespace(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "partial",
                "enforced": False,
                "reason": "returns the Mattermost status-only envelope",
                "contract_test": " api_v4_real::test_real_contract ",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn(
            "route_overrides['GET /real'] contract_test must not have "
            "surrounding whitespace",
            stderr,
        )

    def test_unsupported_override_with_null_contract_test_is_rejected(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "unsupported",
                "enforced": False,
                "reason": "not implemented",
                "contract_test": None,
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn(
            "route_overrides['GET /real'] (unsupported) forbids contract_test",
            stderr,
        )
        self.assertIn(
            "route_overrides['GET /real'] contract_test must be a string "
            "when present",
            stderr,
        )

    def test_missing_status_with_contract_test_does_not_forbid(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "enforced": False,
                "reason": "status omitted",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn("has invalid status None", stderr)
        self.assertNotIn("forbids contract_test", stderr)

    def test_invalid_status_with_contract_test_does_not_forbid(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "bogus",
                "enforced": False,
                "reason": "status is invalid",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn("has invalid status 'bogus'", stderr)
        self.assertNotIn("forbids contract_test", stderr)

    def test_partial_override_without_contract_test_fails_strict(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "partial",
                "enforced": False,
                "reason": "returns the Mattermost status-only success envelope",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 0, stderr)
        code, stderr = self.run_validator(
            manifest, source=REAL_ONLY_SRC, flags=("--strict",)
        )
        self.assertEqual(code, 1)
        self.assertIn(
            "strict mode: 1 partial route overrides have no contract test", stderr
        )

    def test_enforced_partial_with_contract_test_still_requires_501(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /real": {
                "status": "partial",
                "enforced": True,
                "reason": "returns the Mattermost status-only success envelope",
                "contract_test": "api_v4_real::test_real_contract",
            }
        }
        code, stderr = self.run_validator(manifest, source=REAL_ONLY_SRC)
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /real` is enforced but its handler is success-shaped",
            stderr,
        )

    def test_fabricated_placeholder_payloads_require_override(self) -> None:
        code, stderr = self.run_validator(base_manifest(), source=FABRICATED_SRC)
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: POST /invite", stderr)
        self.assertIn("missing route_overrides entry: GET /cert-status", stderr)
        self.assertIn("missing route_overrides entry: GET /retention", stderr)
        # Honest complete answers are not stubs: `allowed` and `enabled` are
        # narrow, documented exceptions; `total_count` is deliberately not.
        self.assertNotIn("/honest", stderr)
        self.assertNotIn("/honest-enabled", stderr)

    def test_real_work_with_fabricated_payload_requires_override(self) -> None:
        code, stderr = self.run_validator(base_manifest(), source=REALWORK_FABRICATED_SRC)
        self.assertEqual(code, 1)
        # A handler that only touches state and then returns a placeholder
        # object is still a stub.
        self.assertIn("missing route_overrides entry: POST /real-fake", stderr)
        # The brace form `json! { ... }` must be scanned too.
        self.assertIn("missing route_overrides entry: POST /brace-fake", stderr)
        # Narrow sentinels still fire for loopback addresses and stub ids.
        self.assertIn("missing route_overrides entry: POST /sentinel-ip", stderr)
        self.assertIn("missing route_overrides entry: POST /sentinel-id", stderr)
        # Real work plus an honest complete answer is not a stub.
        self.assertNotIn("/real-honest", stderr)
        self.assertNotIn("/honest-enabled", stderr)
        # A real address and a non-id `stubborn` string are data, not stubs.
        self.assertNotIn("/config-ip", stderr)
        self.assertNotIn("/honest-name", stderr)

    def test_real_work_with_fabricated_payload_passes_with_pending_overrides(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "POST /real-fake": {
                "status": "unsupported",
                "enforced": False,
                "reason": "invite tokens are not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
            "POST /brace-fake": {
                "status": "unsupported",
                "enforced": False,
                "reason": "invite tokens are not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
            "POST /sentinel-ip": {
                "status": "unsupported",
                "enforced": False,
                "reason": "IP filtering is not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
            "POST /sentinel-id": {
                "status": "unsupported",
                "enforced": False,
                "reason": "id allocation is not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
        }
        code, stderr = self.run_validator(manifest, source=REALWORK_FABRICATED_SRC)
        self.assertEqual(code, 0, stderr)

    def test_empty_brace_form_json_is_detected(self) -> None:
        code, stderr = self.run_validator(base_manifest(), source=EMPTY_BRACE_SRC)
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: GET /empty", stderr)

    def test_sentinel_detection_is_narrow(self) -> None:
        for body in (
            'Ok(Json(json!({"invite_token": ""})))',
            'Ok(Json(json!({"ip": "127.0.0.1"})))',
            'Ok(Json(json!({"ip": "0.0.0.0"})))',
            'Ok(Json(json!({"ip": "::1"})))',
            'Ok(Json(json!({"ip": ""})))',
            'Ok(Json(json!({"id": "stub-123"})))',
            'Ok(Json(json!({"invite_token": "stub-123"})))',
            'Ok(Json(json!({"token": "stub-abc"})))',
            'Ok(Json(json!({"invite_token": "stub"})))',
        ):
            self.assertTrue(validator.fabricated_payload(body), body)
        for body in (
            'Ok(Json(json!({"ip": "8.8.8.8"})))',
            'Ok(Json(json!({"name": "stubborn"})))',
            'Ok(Json(json!({"allowed": false})))',
        ):
            self.assertFalse(validator.fabricated_payload(body), body)

    def test_fabricated_payloads_pass_with_pending_overrides(self) -> None:
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "POST /invite": {
                "status": "unsupported",
                "enforced": False,
                "reason": "invite tokens are not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
            "GET /cert-status": {
                "status": "unsupported",
                "enforced": False,
                "reason": "SAML is not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
            "GET /retention": {
                "status": "unsupported",
                "enforced": False,
                "reason": "data retention is not implemented",
                "replaces": "success-shaped stub; see E1-T2",
            },
        }
        code, stderr = self.run_validator(manifest, source=FABRICATED_SRC)
        self.assertEqual(code, 0, stderr)

    def test_bare_json_literals_require_override(self) -> None:
        code, stderr = self.run_validator(base_manifest(), source=BARE_LITERAL_SRC)
        self.assertEqual(code, 1)
        for path in (
            "/bare-true",
            "/bare-false",
            "/bare-one",
            "/bare-zero",
            "/bare-suffixed",
        ):
            self.assertIn(f"missing route_overrides entry: GET {path}", stderr)
        # A non-literal placeholder object keeps its existing behavior.
        self.assertIn("missing route_overrides entry: GET /placeholder", stderr)
        # The 501 handler still needs its override, but for its real 501, not
        # as a fabricated success payload.
        self.assertIn("missing route_overrides entry: GET /unsupported", stderr)
        # A literal passed to another call is not the returned JSON payload.
        self.assertNotIn("/passed-literal", stderr)

    def test_bare_json_literal_marker_is_only_a_success_payload(self) -> None:
        for body in (
            "Ok(Json(json!(true)))",
            "Ok(Json(json!(false)))",
            "Ok(Json(json!(1)))",
            "Ok(Json(json!(0)))",
            "Json(json!(0))",
            "Ok(Json(serde_json::json!(1)))",
            "Ok(Json(json!(0u64)))",
            "Ok(Json(json!(-1i64)))",
            "Ok(Json(json!(1.)))",
            "Ok(Json(json!(0xff)))",
            "Ok(Json(json!(0o17)))",
            "Ok(Json(json!(0b1)))",
            "Ok(Json(json!(1.0f32)))",
            "Ok(Json(json!(1_000)))",
            "Ok(Json(json!(-1)))",
            "Ok(Json(json!(1e3)))",
        ):
            self.assertIn("success_literal", self.markers(body), body)
        for body in (
            "let x = Json(json!(true)); Ok(Json(value))",
            "consume(Json(json!(true))); Ok(Json(value))",
            "FooJson(json!(true))",
            "let x = match flag { _ => Json(json!(true)) };",
            "// Ok(Json(json!(true)))",
            'let s = "Ok(Json(json!(true)))";',
            'let s = r#"Ok(Json(json!(true)))"#;',
            "(StatusCode::NOT_IMPLEMENTED, Json(json!(true)))",
            "(StatusCode::from_u16(501).unwrap(), Json(json!(0)))",
            "(501, Json(json!(1)))",
            'Ok(Json(json!({"n": 1})))',
        ):
            self.assertNotIn("success_literal", self.markers(body), body)

    def test_block_wrapped_literals_are_not_returned(self) -> None:
        for body in (
            "let x = { if flag { Ok(Json(json!(true))) } }; Ok(Json(value))",
            "let x = if flag { if cond { Ok(Json(json!(true))) } }; "
            "Ok(Json(value))",
            "consume({ if cond { Ok(Json(json!(true))) } }); Ok(Json(value))",
            "let x = match flag { _ => { if cond { Ok(Json(json!(true))) } } }; "
            "Ok(Json(value))",
            "let x = { match flag { _ => Ok(Json(json!(true))) } }; "
            "Ok(Json(value))",
        ):
            self.assertNotIn("success_literal", self.markers(body), body)

    def test_return_position_match_arms_are_flagged(self) -> None:
        for body in (
            "match flag { _ => Ok(Json(json!(true))) }",
            "match flag { true => Json(json!(true)), false => Json(json!(false)) }",
            "return match flag { _ => Json(json!(true)) }",
            "match flag { _ => { Json(json!(true)) } }",
        ):
            self.assertIn("success_literal", self.markers(body), body)

    def test_tail_and_top_level_return_are_flagged(self) -> None:
        for body in (
            "Ok(Json(json!(true)))",
            "async fn h() -> Json<Value> { Ok(Json(json!(true))) }",
            "return Ok(Json(json!(true)));",
            'return unsupported("x"); return Ok(Json(json!(true)));',
            'if cond() { return unsupported("x"); } Ok(Json(json!(true)))',
        ):
            self.assertIn("success_literal", self.markers(body), body)

    def test_tail_if_and_else_are_flagged(self) -> None:
        for body in (
            "if c { Ok(Json(json!(true))) } else { Ok(Json(value)) }",
            "if c { Ok(Json(value)) } else { Ok(Json(json!(true))) }",
        ):
            self.assertIn("success_literal", self.markers(body), body)

    def test_non_value_wrappers_are_not_returned(self) -> None:
        for body in (
            "let x = { Ok(Json(json!(true))) }; Ok(Json(value))",
            "Some({ Ok(Json(json!(true))) })",
            "(|| { Ok(Json(json!(true))) })()",
            "loop { break Ok(Json(json!(true))) }",
            "unsafe { Ok(Json(json!(true))) }",
        ):
            self.assertNotIn("success_literal", self.markers(body), body)

    def test_only_tail_or_top_level_return_is_checked(self) -> None:
        self.assertNotIn(
            "success_literal",
            self.markers("Ok(Json(json!(true))); Ok(Json(value))"),
        )
        self.assertIn(
            "success_literal",
            self.markers("Ok(Json(value)); Ok(Json(json!(true)))"),
        )
        self.assertIn(
            "success_literal",
            self.markers("return Ok(Json(json!(true))); Ok(Json(value))"),
        )

    def test_discarded_tail_statements_are_not_flagged(self) -> None:
        for body in (
            "if c { match x { _ => Ok(Json(json!(true))) }; Ok(Json(value)) } "
            "else { Ok(Json(value)) }",
            "if c { { Ok(Json(json!(true))) }; Ok(Json(value)) } "
            "else { Ok(Json(value)) }",
        ):
            self.assertNotIn("success_literal", self.markers(body), body)
        self.assertIn(
            "success_literal",
            self.markers(
                "if c { do_thing(); Ok(Json(json!(true))) } "
                "else { Ok(Json(value)) }"
            ),
        )

    def test_return_operand_with_trailing_semicolon_is_flagged(self) -> None:
        for body in (
            "if c { return Ok(Json(json!(true))).into_response(); } "
            "Ok(Json(value)).into_response()",
            "if c { return Ok(Json(json!(true))); } Ok(Json(value))",
            "return Ok(Json(json!(true))).into_response(); Ok(Json(value))",
        ):
            self.assertIn("success_literal", self.markers(body), body)

    def test_early_501_branch_does_not_hide_success_tail(self) -> None:
        for body in (
            "if c { return (StatusCode::NOT_IMPLEMENTED, "
            'Json(json!({"status_code": 501}))).into_response(); } '
            "Ok(Json(json!(true))).into_response()",
            "if c { return (StatusCode::from_u16(501).unwrap(), "
            'Json(json!({"status_code": 501}))).into_response(); } '
            "Ok(Json(json!(true))).into_response()",
        ):
            markers = self.markers(body)
            self.assertIn("not_implemented", markers, body)
            self.assertIn("success_literal", markers, body)

    def test_non_returned_match_arms_are_not_flagged(self) -> None:
        for body in (
            "let x = match flag { _ => Json(json!(true)) };",
            "let x = match flag { _ => { Json(json!(true)) } };",
            "let x = match flag { _ => Ok(Json(json!(true))) };",
            "consume(match flag { _ => Json(json!(true)) });",
        ):
            self.assertNotIn("success_literal", self.markers(body), body)

    def test_trailing_generic_wrappers_are_flagged(self) -> None:
        for body in (
            "Ok(Json(json!(true)).into_response())",
            "Ok(Json(json!(true)))?",
            "Ok(Json(json!(true)),)",
        ):
            self.assertIn("success_literal", self.markers(body), body)

    def test_masking_immunizes_semicolons_and_wrappers(self) -> None:
        for body in (
            'let s = "x;Ok(Json(json!(true)));";',
            'let s = r#"x;Ok(Json(json!(true)));"#;',
            # The `return` makes the fake statement look like a top-level
            # return if masking is skipped, so this pair also fails the
            # clean_body mutation.
            'let s = ";return Ok(Json(json!(true)));";',
            'let s = r#";return Ok(Json(json!(true)));"#;',
        ):
            self.assertNotIn("success_literal", self.markers(body), body)

    def test_mixed_unsupported_and_bare_success_literal_is_flagged(self) -> None:
        markers = self.markers(
            'if cond() { return unsupported("x"); } Ok(Json(json!(true)))'
        )
        self.assertIn("success_literal", markers)
        self.assertIn("unsupported", markers)

    def test_computed_json_payload_is_not_a_literal(self) -> None:
        markers = self.markers(
            """
            async fn handler() -> Json<Value> {
                let value = load().await;
                Ok(Json(value))
            }
            """
        )
        self.assertNotIn("success_literal", markers)

    def test_bare_json_literals_pass_with_pending_overrides(self) -> None:
        pending = {
            "status": "unsupported",
            "enforced": False,
            "reason": "compatibility value is fabricated",
            "replaces": "success-shaped stub; see E1-T2",
        }
        manifest = base_manifest()
        manifest["route_overrides"] = {
            "GET /bare-true": dict(pending),
            "GET /bare-false": dict(pending),
            "GET /bare-one": dict(pending),
            "GET /bare-zero": dict(pending),
            "GET /bare-suffixed": dict(pending),
            "GET /placeholder": dict(pending),
            "GET /unsupported": {
                "status": "unsupported",
                "enforced": True,
                "reason": "already returns 501",
                "replaces": "already returns 501",
            },
        }
        code, stderr = self.run_validator(manifest, source=BARE_LITERAL_SRC)
        self.assertEqual(code, 0, stderr)
        # Dropping an override must surface the route again: the green run
        # above depends on the manifest, not on a disabled detector.
        del manifest["route_overrides"]["GET /bare-true"]
        code, stderr = self.run_validator(manifest, source=BARE_LITERAL_SRC)
        self.assertEqual(code, 1)
        self.assertIn("missing route_overrides entry: GET /bare-true", stderr)


if __name__ == "__main__":
    unittest.main()
