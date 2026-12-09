"""Deliberate-drift tests for tools/mm-compat/check_contract_tests.py."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "check_contract_tests.py"
SPEC = importlib.util.spec_from_file_location("check_contract_tests", SCRIPT)
checker = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(checker)

TEST_NAME = "test_oidc_login_redirects_to_provider"
GOOD_RUST = f"""
use super::*;

#[tokio::test]
async fn {TEST_NAME}() {{
    let app = spawn_app().await;
    assert!(app.is_ok());
}}
"""


def features() -> dict:
    return {
        "oidc": {
            "status": "supported",
            "since": "0.5.0",
            "note": "OpenID Connect login is implemented.",
            "contract_test": TEST_NAME,
        },
        "mfa": {
            "status": "unsupported",
            "note": "Multi-factor authentication is not implemented.",
            "reason": "No TOTP or WebAuthn factor support.",
        },
    }


def matrix_for(items: dict) -> str:
    rows = [
        "# Matrix",
        "",
        "| Feature | Status |",
        "|---|---|",
    ]
    rows += [f"| `{key}` | {feature['status'].title()} |" for key, feature in sorted(items.items())]
    return "\n".join(rows) + "\n"


def scope_for(items: dict) -> str:
    unsupported = sorted(
        key for key, feature in items.items() if feature["status"] == "unsupported"
    )
    rows = ["# Scope", "", checker.UNSUPPORTED_START]
    rows += [f"- `{key}`" for key in unsupported]
    rows += [checker.UNSUPPORTED_END, ""]
    return "\n".join(rows)


class ContractCheckTest(unittest.TestCase):
    def run_check(
        self,
        items: dict,
        rust: str = GOOD_RUST,
        matrix: str | None = None,
        scope: str | None = None,
    ) -> tuple[int, str, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest = root / "capabilities.json"
            manifest.write_text(
                json.dumps(
                    {
                        "schema_version": 1,
                        "mm_compat_version": "9.5.0",
                        "updated_at": "2026-12-08",
                        "features": items,
                        "route_overrides": {},
                    }
                ),
                encoding="utf-8",
            )
            backend = root / "backend"
            (backend / "tests").mkdir(parents=True)
            (backend / "src").mkdir()
            (backend / "tests" / "oauth.rs").write_text(rust, encoding="utf-8")
            matrix_path = root / "matrix.md"
            matrix_path.write_text(matrix if matrix is not None else matrix_for(items), encoding="utf-8")
            scope_path = root / "scope.md"
            scope_path.write_text(scope if scope is not None else scope_for(items), encoding="utf-8")
            stdout, stderr = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = checker.main(
                    [
                        "--manifest", str(manifest),
                        "--backend", str(backend),
                        "--matrix", str(matrix_path),
                        "--scope", str(scope_path),
                    ]
                )
            return code, stdout.getvalue(), stderr.getvalue()

    def test_valid_fixture_passes(self) -> None:
        code, stdout, stderr = self.run_check(features())
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_missing_contract_test_function_fails(self) -> None:
        code, _, stderr = self.run_check(features(), rust="fn unrelated() {}\n")
        self.assertEqual(code, 1)
        self.assertIn(f"names contract_test `{TEST_NAME}`", stderr)
        self.assertIn(f"fn {TEST_NAME}(", stderr)

    def test_supported_feature_without_contract_test_fails(self) -> None:
        items = features()
        del items["oidc"]["contract_test"]
        code, _, stderr = self.run_check(items)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` is supported but has no contract_test", stderr)

    def test_comment_only_name_does_not_count(self) -> None:
        rust = f"""
// #[tokio::test]
// async fn {TEST_NAME}() {{}}
const NAME: &str = "{TEST_NAME}";
"""
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn(f"names contract_test `{TEST_NAME}`", stderr)

    def test_plain_function_without_test_attribute_does_not_count(self) -> None:
        code, _, stderr = self.run_check(
            features(), rust=f"async fn {TEST_NAME}() {{}}\n"
        )
        self.assertEqual(code, 1)
        self.assertIn(f"names contract_test `{TEST_NAME}`", stderr)

    def test_plain_test_attribute_is_accepted(self) -> None:
        rust = f"#[test]\nfn {TEST_NAME}() {{}}\n"
        code, stdout, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_matrix_status_drift_fails(self) -> None:
        items = features()
        matrix = matrix_for(items).replace("| `oidc` | Supported |", "| `oidc` | Unsupported |")
        code, _, stderr = self.run_check(items, matrix=matrix)
        self.assertEqual(code, 1)
        self.assertIn(
            "feature `oidc` is `unsupported` in the docs but `supported` in the manifest",
            stderr,
        )

    def test_matrix_missing_feature_fails(self) -> None:
        items = features()
        matrix = "# Matrix\n\n| Feature | Status |\n|---|---|\n| `mfa` | Unsupported |\n"
        code, _, stderr = self.run_check(items, matrix=matrix)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` (supported) is missing from the status table", stderr)

    def test_matrix_formatting_is_tolerated(self) -> None:
        items = features()
        matrix = "# Matrix\n\n| Feature | Status |\n|---|---|\n| oidc | SUPPORTED |\n| mfa | *Unsupported* |\n"
        code, stdout, stderr = self.run_check(items, matrix=matrix)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    def test_scope_missing_unsupported_feature_fails(self) -> None:
        items = features()
        code, _, stderr = self.run_check(items, scope="# Scope\n")
        self.assertEqual(code, 1)
        self.assertIn("missing `<!-- capabilities:unsupported:start -->`", stderr)

    def test_scope_missing_entry_fails(self) -> None:
        items = features()
        scope = (
            "# Scope\n"
            f"{checker.UNSUPPORTED_START}\n"
            f"{checker.UNSUPPORTED_END}\n"
        )
        code, _, stderr = self.run_check(items, scope=scope)
        self.assertEqual(code, 1)
        self.assertIn(
            "manifest feature `mfa` is unsupported but is missing", stderr
        )

    def test_scope_extra_supported_feature_fails(self) -> None:
        items = features()
        scope = (
            "# Scope\n"
            f"{checker.UNSUPPORTED_START}\n"
            "- `mfa`\n"
            "- `oidc`\n"
            f"{checker.UNSUPPORTED_END}\n"
        )
        code, _, stderr = self.run_check(items, scope=scope)
        self.assertEqual(code, 1)
        self.assertIn(
            "`oidc` is listed as unsupported but the manifest says `supported`", stderr
        )


if __name__ == "__main__":
    unittest.main()
