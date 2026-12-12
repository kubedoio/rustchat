#!/usr/bin/env bash
set -euo pipefail

# Static guard against silent ignored Rust tests.
#
# Usage:
#   scripts/check-ignored-tests.sh [repo-root]
#
# The scan is implemented in scripts/check_ignored_tests.py. It uses the shared
# tools/mm-compat/rust_scan.py lexer so comments and every Rust literal form
# are blanked before attributes are matched. Every ignored test must appear in
# the embedded allowlist as `path|module::test_name|reason` (top-level tests use
# `path|test_name|reason`). The check fails on an unlisted ignore, a stale
# allowlist entry, an empty reason, or a key that resolves to multiple
# functions. Function-body inner attributes such as `#![ignore]` fail closed
# because this allowlist cannot name an inner attribute.
#
# IGNORED_TESTS_ALLOWLIST_FILE can replace the embedded allowlist for
# self-tests while preserving the same file format and CLI.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "${SCRIPT_DIR}/check_ignored_tests.py" "$@"
