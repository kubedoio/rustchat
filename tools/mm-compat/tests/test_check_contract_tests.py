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
ROUTE_TEST_NAME = "test_partial_route_envelope"
GOOD_RUST = f"""
use super::*;

#[tokio::test]
async fn {TEST_NAME}() {{
    let app = spawn_app().await;
    assert!(app.is_ok());
}}
"""
MISSING_TEXT = f"names contract_test `{TEST_NAME}`"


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
    rows = ["# Matrix", "", "| Feature | Status |", "|---|---|"]
    rows += [
        f"| `{key}` | {feature['status'].title()} |"
        for key, feature in sorted(items.items())
    ]
    return "\n".join(rows) + "\n"


def matrix_doc(*rows: tuple[str, str]) -> str:
    body = "\n".join(f"| {key} | {status} |" for key, status in rows)
    return f"# Matrix\n\n| Feature | Status |\n|---|---|\n{body}\n"


def scope_for(items: dict) -> str:
    unsupported = sorted(
        key for key, feature in items.items() if feature["status"] == "unsupported"
    )
    rows = ["# Scope", "", checker.UNSUPPORTED_START]
    rows += [f"- `{key}`" for key in unsupported]
    rows += [checker.UNSUPPORTED_END, ""]
    return "\n".join(rows)


def scope_doc(body: str) -> str:
    return (
        "# Scope\n\n"
        f"{checker.UNSUPPORTED_START}\n"
        f"{body.strip()}\n"
        f"{checker.UNSUPPORTED_END}\n"
    )


class ContractCheckTest(unittest.TestCase):
    def run_check(
        self,
        items: dict,
        *,
        rust: str | bytes = GOOD_RUST,
        matrix: str | None = None,
        scope: str | None = None,
        cargo_list: str | None = None,
        manifest_bytes: bytes | None = None,
        files: dict[str, str | bytes] | None = None,
        create_dirs: tuple[str, ...] = ("src", "tests"),
        overrides: dict | None = None,
    ) -> tuple[int, str, str]:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            manifest = root / "capabilities.json"
            if manifest_bytes is not None:
                manifest.write_bytes(manifest_bytes)
            else:
                manifest.write_text(
                    json.dumps(
                        {
                            "schema_version": 1,
                            "mm_compat_version": "9.5.0",
                            "updated_at": "2026-12-08",
                            "features": items,
                            "route_overrides": overrides or {},
                        }
                    ),
                    encoding="utf-8",
                )
            backend = root / "backend"
            backend.mkdir()
            for name in create_dirs:
                (backend / name).mkdir()
            written = files if files is not None else {"tests/oauth.rs": rust}
            for name, content in written.items():
                target = backend / name
                target.parent.mkdir(parents=True, exist_ok=True)
                if isinstance(content, bytes):
                    target.write_bytes(content)
                else:
                    target.write_text(content, encoding="utf-8")
            matrix_path = root / "matrix.md"
            matrix_path.write_text(
                matrix if matrix is not None else matrix_for(items), encoding="utf-8"
            )
            scope_path = root / "scope.md"
            scope_path.write_text(
                scope if scope is not None else scope_for(items), encoding="utf-8"
            )
            args = [
                "--manifest", str(manifest),
                "--backend", str(backend),
                "--matrix", str(matrix_path),
                "--scope", str(scope_path),
            ]
            if cargo_list is not None:
                list_path = root / "cargo-list.txt"
                list_path.write_text(cargo_list, encoding="utf-8")
                args += ["--cargo-test-list", str(list_path)]
            stdout, stderr = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                code = checker.main(args)
            return code, stdout.getvalue(), stderr.getvalue()

    # -- baseline ---------------------------------------------------------
    def test_valid_fixture_passes(self) -> None:
        code, stdout, stderr = self.run_check(features())
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_missing_contract_test_function_fails(self) -> None:
        code, _, stderr = self.run_check(features(), rust="fn unrelated() {}\n")
        self.assertEqual(code, 1)
        self.assertIn(MISSING_TEXT, stderr)

    def test_supported_feature_without_contract_test_fails(self) -> None:
        items = features()
        del items["oidc"]["contract_test"]
        code, _, stderr = self.run_check(items)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` is supported but has no contract_test", stderr)

    def test_qualified_contract_test_matches_final_segment(self) -> None:
        items = features()
        items["oidc"]["contract_test"] = f"api_v4::oauth::{TEST_NAME}"
        code, stdout, stderr = self.run_check(items)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    # -- route-level contract_test entries -------------------------------
    def route_override(self, value: object, status: str = "partial") -> dict:
        return {
            "GET /real": {
                "status": status,
                "enforced": False,
                "reason": "returns the Mattermost status-only success envelope",
                "contract_test": value,
            }
        }

    def test_route_contract_test_naming_real_test_passes(self) -> None:
        rust = GOOD_RUST + f"\n#[test]\nfn {ROUTE_TEST_NAME}() {{}}\n"
        code, stdout, stderr = self.run_check(
            features(), rust=rust, overrides=self.route_override(ROUTE_TEST_NAME)
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_missing_route_contract_test_function_fails_with_route_label(self) -> None:
        missing = "test_missing_route_envelope"
        code, _, stderr = self.run_check(
            features(), overrides=self.route_override(missing)
        )
        self.assertEqual(code, 1)
        self.assertIn(
            f"route override `GET /real` names contract_test `{missing}`", stderr
        )

    def test_ignored_route_contract_test_is_rejected(self) -> None:
        rust = (
            GOOD_RUST
            + f"#[test]\n#[ignore]\nfn {ROUTE_TEST_NAME}() {{}}\n"
        )
        code, _, stderr = self.run_check(
            features(), rust=rust, overrides=self.route_override(ROUTE_TEST_NAME)
        )
        self.assertEqual(code, 1)
        self.assertIn(
            f"route override `GET /real` names contract_test `{ROUTE_TEST_NAME}`",
            stderr,
        )
        self.assertIn("marked #[ignore]", stderr)

    def test_unsupported_route_contract_test_is_rejected(self) -> None:
        # The validator forbids contract_test on unsupported overrides; the
        # checker rejects it too so it stays safe when run standalone.
        code, _, stderr = self.run_check(
            features(),
            overrides=self.route_override("test_never_exists", status="unsupported"),
        )
        self.assertEqual(code, 1)
        self.assertIn(
            "route override `GET /real` is unsupported and must not define "
            "contract_test",
            stderr,
        )

    def test_route_contract_test_rejects_non_string_values(self) -> None:
        for value in (None, 3, True, ["test_real"]):
            with self.subTest(value=value):
                code, _, stderr = self.run_check(
                    features(), overrides=self.route_override(value)
                )
                self.assertEqual(code, 1)
                self.assertIn(
                    "route override `GET /real` contract_test must be a "
                    "non-empty string",
                    stderr,
                )

    def test_route_contract_test_rejects_blank_values(self) -> None:
        for value in ("", "   "):
            with self.subTest(value=value):
                code, _, stderr = self.run_check(
                    features(), overrides=self.route_override(value)
                )
                self.assertEqual(code, 1)
                self.assertIn(
                    "route override `GET /real` contract_test must be a "
                    "non-empty string",
                    stderr,
                )

    def test_cargo_list_covers_route_entries(self) -> None:
        listing = f"{TEST_NAME}: test\n{ROUTE_TEST_NAME}: test\n"
        code, stdout, stderr = self.run_check(
            features(),
            cargo_list=listing,
            overrides=self.route_override(ROUTE_TEST_NAME),
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("tests listed by cargo", stdout)
        code, _, stderr = self.run_check(
            features(),
            cargo_list=f"{TEST_NAME}: test\n",
            overrides=self.route_override(ROUTE_TEST_NAME),
        )
        self.assertEqual(code, 1)
        self.assertIn(
            f"route override `GET /real` names contract_test `{ROUTE_TEST_NAME}`",
            stderr,
        )

    # -- B1: strict status parsing ---------------------------------------
    def test_negated_or_qualified_statuses_are_parse_errors(self) -> None:
        for cell in ("Not supported", "Partially supported", "Not partial", "Supported (partial)"):
            with self.subTest(cell=cell):
                matrix = matrix_doc(("`oidc`", cell), ("`mfa`", "Unsupported"))
                code, _, stderr = self.run_check(features(), matrix=matrix)
                self.assertEqual(code, 1)
                self.assertIn("is not exactly one of supported/partial/unsupported", stderr)
                self.assertNotIn("in the docs but", stderr)

    def test_plain_unsupported_status_is_accepted(self) -> None:
        matrix = matrix_doc(("`oidc`", "Supported"), ("`mfa`", "unsupported"))
        code, stdout, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    # -- B2: comments, strings and lifetimes ------------------------------
    def test_nested_block_comment_does_not_count(self) -> None:
        rust = (
            "/* outer /* inner */\n"
            "#[test]\n"
            f"async fn {TEST_NAME}() {{}}\n"
            "*/\n"
        )
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn(MISSING_TEXT, stderr)

    def test_raw_string_does_not_count(self) -> None:
        rust = f'const NAME: &str = r##"#[test] fn {TEST_NAME}() {{}}"##;\n'
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn(MISSING_TEXT, stderr)

    def test_byte_c_strings_do_not_count(self) -> None:
        rust = (
            f'const B: &[u8] = b"#[test] fn {TEST_NAME}()";\n'
            'const C: &core::ffi::CStr = c"#[test]";\n'
        )
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn(MISSING_TEXT, stderr)

    def test_lifetimes_are_not_char_literals(self) -> None:
        rust = (
            "fn helper<'a>(value: &'a str) -> &'static str {\n"
            "    let _ = 'x';\n"
            "    value\n"
            "}\n"
            f"#[test]\nfn {TEST_NAME}() {{}}\n"
        )
        code, stdout, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    # -- S1: multi-line attributes ---------------------------------------
    def test_multiline_should_panic_attribute_is_accepted(self) -> None:
        rust = (
            "#[test]\n"
            "#[should_panic(\n"
            '    expected = "a long expected panic message that rustfmt would wrap"\n'
            ")]\n"
            f"fn {TEST_NAME}() {{\n    panic!(\"boom\");\n}}\n"
        )
        code, stdout, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_multiline_tokio_test_attribute_is_accepted(self) -> None:
        rust = (
            "#[tokio::test(\n"
            '    flavor = "multi_thread",\n'
            "    worker_threads = 2\n"
            ")]\n"
            f"async fn {TEST_NAME}() {{}}\n"
        )
        code, stdout, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_same_line_attribute_and_fn_is_accepted(self) -> None:
        code, stdout, stderr = self.run_check(
            features(), rust=f"#[test] fn {TEST_NAME}() {{}}\n"
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    # -- S4: ignored tests -----------------------------------------------
    def test_ignored_test_is_rejected(self) -> None:
        rust = f"#[test]\n#[ignore]\nfn {TEST_NAME}() {{}}\n"
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn("marked #[ignore]", stderr)

    def test_cfg_attr_ignore_is_rejected(self) -> None:
        rust = (
            "#[test]\n"
            '#[cfg_attr(feature = "slow-tests", ignore)]\n'
            f"fn {TEST_NAME}() {{}}\n"
        )
        code, _, stderr = self.run_check(features(), rust=rust)
        self.assertEqual(code, 1)
        self.assertIn("marked #[ignore]", stderr)

    # -- S5 / N4: diagnostics --------------------------------------------
    def test_missing_backend_directories_fail_cleanly(self) -> None:
        code, _, stderr = self.run_check(features(), files={}, create_dirs=())
        self.assertEqual(code, 1)
        self.assertIn("no backend/src or backend/tests directory", stderr)
        self.assertNotIn("Traceback", stderr)

    def test_no_rust_files_fails_cleanly(self) -> None:
        code, _, stderr = self.run_check(features(), files={})
        self.assertEqual(code, 1)
        self.assertIn("no .rs files found", stderr)
        self.assertNotIn("Traceback", stderr)

    def test_undecodable_rust_file_fails_cleanly(self) -> None:
        code, _, stderr = self.run_check(
            features(), files={"tests/broken.rs": b"\xff\xfe\x00#[test]\n"}
        )
        self.assertEqual(code, 1)
        self.assertIn("cannot read", stderr)
        self.assertNotIn("Traceback", stderr)

    def test_undecodable_manifest_fails_cleanly(self) -> None:
        code, _, stderr = self.run_check(features(), manifest_bytes=b"\xff\xfe{}")
        self.assertEqual(code, 1)
        self.assertIn("cannot read", stderr)
        self.assertNotIn("Traceback", stderr)

    # -- B3: cargo test --list mode --------------------------------------
    def test_cargo_list_accepts_listed_tests(self) -> None:
        listing = (
            "     Running unittests src/lib.rs (target/debug/deps/rustchat-abc)\n"
            f"api_v4::oauth::{TEST_NAME}: test\n"
            "api_v4::oauth::other: test\n"
            "api_v4::oauth::bench: benchmark\n"
            "0 tests, 1 benchmark\n"
        )
        code, stdout, stderr = self.run_check(features(), cargo_list=listing)
        self.assertEqual(code, 0, stderr)
        self.assertIn("tests listed by cargo", stdout)

    def test_cargo_list_ignores_benches_and_merges_listings(self) -> None:
        listing = (
            "     Running unittests src/lib.rs (target/debug/deps/rustchat-lib)\n"
            f"api_v4::oauth::{TEST_NAME}: test\n"
            f"api_v4::oauth::{TEST_NAME}: test\n"
            "api_v4::bench::throughput: bench\n"
            "api_v4::bench::latency: benchmark\n"
            f"api_v4::other::{TEST_NAME}: test\n"
            "3 tests, 2 benchmarks\n"
            "     Running tests/api_oauth.rs (target/debug/deps/api_oauth-bin)\n"
            "not a harness line\n"
            f"{TEST_NAME}: test\n"
            "1 test, 0 benchmarks\n"
        )
        self.assertEqual(checker.cargo_test_names(listing), {TEST_NAME})
        code, stdout, stderr = self.run_check(features(), cargo_list=listing)
        self.assertEqual(code, 0, stderr)
        self.assertIn("1 tests listed by cargo", stdout)

    def test_cargo_list_missing_test_fails(self) -> None:
        listing = "api_v4::oauth::some_other_test: test\n"
        code, _, stderr = self.run_check(features(), cargo_list=listing)
        self.assertEqual(code, 1)
        self.assertIn("does not list", stderr)
        self.assertIn("not built by Cargo", stderr)

    def test_cargo_list_matches_qualified_manifest_names(self) -> None:
        items = features()
        items["oidc"]["contract_test"] = f"api_v4::oauth::{TEST_NAME}"
        listing = f"rustchat::api_v4::oauth::{TEST_NAME}: test\n"
        code, stdout, stderr = self.run_check(items, cargo_list=listing)
        self.assertEqual(code, 0, stderr)
        self.assertIn("contract tests OK", stdout)

    def test_cargo_list_without_test_lines_fails(self) -> None:
        code, _, stderr = self.run_check(features(), cargo_list="nothing useful\n")
        self.assertEqual(code, 1)
        self.assertIn("no `<name>: test` lines found", stderr)

    def test_cargo_mode_does_not_require_sources(self) -> None:
        listing = f"{TEST_NAME}: test\n"
        code, stdout, stderr = self.run_check(
            features(), cargo_list=listing, files={}, create_dirs=()
        )
        self.assertEqual(code, 0, stderr)
        self.assertIn("tests listed by cargo", stdout)

    # -- S2: matrix formatting -------------------------------------------
    def test_matrix_linked_key_and_emphasis_are_tolerated(self) -> None:
        matrix = (
            "# Matrix\n\n| Feature | Status |\n|---|---|\n"
            "| [`oidc`](#feature-status) | **Supported** |\n"
            "| _mfa_ | `Unsupported` |\n"
        )
        code, stdout, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    def test_matrix_without_outer_pipes_is_tolerated(self) -> None:
        matrix = "# Matrix\n\nFeature | Status\n---|---\noidc | Supported\nmfa | Unsupported\n"
        code, stdout, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    def test_matrix_missing_feature_fails(self) -> None:
        matrix = matrix_doc(("`mfa`", "Unsupported"))
        code, _, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` (supported) is missing from the status table", stderr)

    def test_matrix_status_drift_fails(self) -> None:
        matrix = matrix_doc(("`oidc`", "Unsupported"), ("`mfa`", "Unsupported"))
        code, _, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 1)
        self.assertIn(
            "feature `oidc` is `unsupported` in the docs but `supported` in the manifest",
            stderr,
        )

    def test_matrix_duplicate_row_fails(self) -> None:
        matrix = matrix_doc(
            ("`oidc`", "Supported"), ("`oidc`", "Supported"), ("`mfa`", "Unsupported")
        )
        code, _, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 1)
        self.assertIn("feature `oidc` appears more than once", stderr)

    def test_unparseable_status_is_not_also_reported_missing(self) -> None:
        matrix = matrix_doc(("`oidc`", "Not supported"), ("`mfa`", "Unsupported"))
        code, _, stderr = self.run_check(features(), matrix=matrix)
        self.assertEqual(code, 1)
        self.assertNotIn("feature `oidc` (supported) is missing from the status table", stderr)

    # -- S3: scope formatting --------------------------------------------
    def test_scope_table_with_header_is_tolerated(self) -> None:
        scope = scope_doc("| Feature | Reason |\n|---|---|\n| `mfa` | not implemented |")
        code, stdout, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    def test_scope_label_bullet_and_emphasis_are_tolerated(self) -> None:
        scope = scope_doc(
            "- Unsupported:\n"
            "- [`mfa`](#unsupported-features)\n"
        )
        code, stdout, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 0, stderr)
        self.assertIn("docs OK", stdout)

    def test_scope_missing_entry_fails(self) -> None:
        code, _, stderr = self.run_check(features(), scope=scope_doc(""))
        self.assertEqual(code, 1)
        self.assertIn("manifest feature `mfa` is unsupported but is missing", stderr)

    def test_scope_extra_supported_feature_fails(self) -> None:
        scope = scope_doc("- `mfa`\n- `oidc`")
        code, _, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 1)
        self.assertIn(
            "`oidc` is listed as unsupported but the manifest says `supported`", stderr
        )

    def test_scope_duplicate_marker_pair_fails(self) -> None:
        scope = (
            scope_doc("- `mfa`")
            + "\n"
            + scope_doc("- `mfa`\n- `oidc`")
        )
        code, _, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 1)
        self.assertIn("expected exactly one", stderr)

    def test_scope_reversed_markers_fail(self) -> None:
        scope = (
            "# Scope\n"
            f"{checker.UNSUPPORTED_END}\n"
            "- `mfa`\n"
            f"{checker.UNSUPPORTED_START}\n"
        )
        code, _, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 1)
        self.assertIn("markers are reversed", stderr)

    def test_scope_missing_end_marker_fails(self) -> None:
        scope = f"# Scope\n{checker.UNSUPPORTED_START}\n- `mfa`\n"
        code, _, stderr = self.run_check(features(), scope=scope)
        self.assertEqual(code, 1)
        self.assertIn("expected exactly one", stderr)


if __name__ == "__main__":
    unittest.main()
