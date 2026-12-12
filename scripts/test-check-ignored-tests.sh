#!/usr/bin/env bash
set -euo pipefail

# Self-tests for scripts/check-ignored-tests.sh.
#
# Each case builds a throwaway repository root under a temp directory, points
# the checker at it, and supplies a fixture allowlist through
# IGNORED_TESTS_ALLOWLIST_FILE. The cases prove that the guard:
#   * allows the intentional API-key performance test;
#   * finds a real ignore after a raw string containing `/*`;
#   * finds a same-line `#[test] #[ignore] fn ...`;
#   * distinguishes duplicate function names in different modules;
#   * detects fail-closed `cfg_attr(..., ignore)` and raw `r#` spellings;
#   * rejects function-body inner `#![ignore]` / `#![cfg_attr(..., ignore)]`;
#   * rejects an unlisted ignore in backend/tests, backend/src, and a nested
#     backend/src/target directory;
#   * rejects a stale allowlist entry and an entry with an empty reason;
#   * ignores `#[ignore]` text in comments, markdown, and raw/normal strings.
#
# Runnable from any working directory:
#
#   scripts/test-check-ignored-tests.sh
#
# Exit status: 0 when every case behaves as expected.

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
CHECKER="${SCRIPT_DIR}/check-ignored-tests.sh"

PASS=0
FAIL=0

ok() { echo "PASS: $1"; PASS=$((PASS + 1)); }

bad() {
  echo "FAIL: $1" >&2
  FAIL=$((FAIL + 1))
}

WORK="$(mktemp -d)"
trap 'rm -rf "${WORK}"' EXIT

new_root() {
  # new_root <name> -> prints the fixture repository root
  local name="$1"
  local root="${WORK}/${name}"
  mkdir -p "${root}/backend/src" "${root}/backend/tests"
  printf '%s' "${root}"
}

run_case() {
  # run_case <label> <expected-status> <expected-text> <root> [allowlist-file]
  local label="$1"
  local expected_status="$2"
  local expected_text="$3"
  local root="$4"
  local allowlist="${5:-}"
  local output status

  if [[ -n "${allowlist}" ]]; then
    if output="$(IGNORED_TESTS_ALLOWLIST_FILE="${allowlist}" bash "${CHECKER}" "${root}" 2>&1)"; then
      status=0
    else
      status=$?
    fi
  else
    if output="$(bash "${CHECKER}" "${root}" 2>&1)"; then
      status=0
    else
      status=$?
    fi
  fi

  if [[ "${status}" -eq "${expected_status}" ]] &&
    { [[ -z "${expected_text}" ]] || [[ "${output}" == *"${expected_text}"* ]]; }; then
    ok "${label}"
  else
    bad "${label} (status=${status}, expected=${expected_status}, text='${expected_text}')"
    printf '%s\n' "${output}" | sed 's/^/    /' >&2
  fi
}

# --- the real repository must pass its embedded allowlist ------------------
run_case "real repository matches the embedded allowlist" 0 "" "$(cd -- "${SCRIPT_DIR}/.." && pwd)"

# --- positive: the intentional performance test is allowlisted -------------
root="$(new_root performance)"
cat >"${root}/backend/tests/test_api_key_auth.rs" <<'EOF'
/// Doc comments may mention #[ignore] without becoming an ignored test.
// A line comment may mention #[ignore] too.

#[sqlx::test]
#[ignore = "performance benchmark; run manually"]
async fn test_api_key_auth_performance_with_entities(_pool: sqlx::PgPool) {}
EOF
cat >"${root}/backend/src/lib.rs" <<'EOF'
//! Crate docs: `#[ignore]` is only allowed for the performance test.

/* A block comment:
#[ignore]
*/

pub fn ok() {}
EOF
cat >"${root}/backend/tests/test_status.md" <<'EOF'
# Status
Ignored tests are marked #[ignore] in Rust source, never in this markdown file.
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' 'backend/tests/test_api_key_auth.rs|test_api_key_auth_performance_with_entities|Performance benchmark; manual command on the attribute' >"${allowlist}"
run_case "allows the allowlisted performance test" 0 "all 1 ignored test(s) are allowlisted" "${root}" "${allowlist}"

# --- positive: comments, markdown and string literals are not code ---------
root="$(new_root comments-and-strings-only)"
cat >"${root}/backend/src/lib.rs" <<'EOF'
//! `#[ignore]` in a doc comment is documentation, not an attribute.

// #[ignore] in a line comment is ignored as well.

/*
#[ignore]
*/
const NORMAL: &str = "#[ignore] fn fake_normal() {}";
const RAW: &str = r#"#[ignore] fn fake_raw() {}"#;
const BYTE: &[u8] = b"#[ignore]";
pub fn ok() {}
EOF
cat >"${root}/backend/tests/test_status.md" <<'EOF'
# Status
This markdown mentions #[ignore] for documentation only.
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "does not flag #[ignore] in comments, markdown or strings" 0 "no ignored tests" "${root}" "${allowlist}"

# --- positive: a real ignore after a raw string containing /* is found -----
# The raw literal must be blanked as a string, not treated as a block comment.
root="$(new_root raw-block-marker)"
cat >"${root}/backend/tests/raw_marker.rs" <<'EOF'
const MARKER: &str = r#"/* not a comment"#;

#[test]
#[ignore]
fn test_after_raw_block_marker() {}
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' 'backend/tests/raw_marker.rs|test_after_raw_block_marker|Regression: raw string containing a block-comment opener' >"${allowlist}"
run_case "finds an ignore after a raw string containing /*" 0 "all 1 ignored test(s) are allowlisted" "${root}" "${allowlist}"

# --- positive: a same-line #[test] #[ignore] fn is found -------------------
root="$(new_root same-line)"
cat >"${root}/backend/tests/same_line.rs" <<'EOF'
#[test] #[ignore] fn test_same_line_ignore() {}
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' 'backend/tests/same_line.rs|test_same_line_ignore|Regression: ignore is not the first token on the line' >"${allowlist}"
run_case "finds a same-line #[test] #[ignore] fn" 0 "all 1 ignored test(s) are allowlisted" "${root}" "${allowlist}"

# --- positive: duplicate names in different modules are distinguished ------
root="$(new_root modules)"
cat >"${root}/backend/tests/modules.rs" <<'EOF'
mod alpha {
    #[test]
    #[ignore]
    fn duplicate() {}
}

mod beta {
    #[test]
    #[ignore]
    fn duplicate() {}
}
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' \
  'backend/tests/modules.rs|alpha::duplicate|Alpha module placeholder' \
  'backend/tests/modules.rs|beta::duplicate|Beta module placeholder' >"${allowlist}"
run_case "distinguishes duplicate names in different modules" 0 "all 2 ignored test(s) are allowlisted" "${root}" "${allowlist}"

# --- negative: cfg_attr(..., ignore) is treated as an ignore ---------------
root="$(new_root cfg-attr)"
cat >"${root}/backend/tests/cfg_attr.rs" <<'EOF'
#[test]
#[cfg_attr(feature = "slow-tests", ignore)]
fn test_cfg_attr_ignored() {}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "detects cfg_attr(..., ignore) fail-closed" 1 \
  "ignored test is not allowlisted: backend/tests/cfg_attr.rs::test_cfg_attr_ignored" \
  "${root}" "${allowlist}"

# --- negative: a function-body inner #![ignore] fails closed ----------------
root="$(new_root inner-ignore)"
cat >"${root}/backend/tests/inner_ignore.rs" <<'EOF'
#[test]
fn test_inner_ignore() {
    #![ignore]
}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects a function-body #![ignore]" 1 \
  "inner ignore attribute is not allowlisted" \
  "${root}" "${allowlist}"

# --- negative: an inner #![cfg_attr(..., ignore)] fails closed -------------
root="$(new_root inner-cfg-attr)"
cat >"${root}/backend/tests/inner_cfg_attr.rs" <<'EOF'
#[test]
fn test_inner_cfg_attr() {
    #![cfg_attr(feature = "x", ignore)]
}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects a function-body #![cfg_attr(..., ignore)]" 1 \
  "inner ignore attribute is not allowlisted" \
  "${root}" "${allowlist}"

# --- negative: raw inner spellings fail closed -----------------------------
root="$(new_root inner-raw-ignore)"
cat >"${root}/backend/tests/inner_raw_ignore.rs" <<'EOF'
#[test]
fn test_inner_raw_ignore() {
    #![r#ignore]
}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects a function-body #![r#ignore]" 1 \
  "inner ignore attribute is not allowlisted" \
  "${root}" "${allowlist}"

root="$(new_root inner-raw-cfg-attr)"
cat >"${root}/backend/tests/inner_raw_cfg_attr.rs" <<'EOF'
#[test]
fn test_inner_raw_cfg_attr() {
    #![r#cfg_attr(feature = "x", r#ignore)]
}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects a function-body #![r#cfg_attr(..., r#ignore)]" 1 \
  "inner ignore attribute is not allowlisted" \
  "${root}" "${allowlist}"

# --- negative: raw outer #[r#ignore] is detected ---------------------------
root="$(new_root raw-ignore)"
cat >"${root}/backend/tests/raw_outer.rs" <<'EOF'
#[test]
#[r#ignore]
fn test_raw_ignore() {}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "detects raw #[r#ignore]" 1 \
  "ignored test is not allowlisted: backend/tests/raw_outer.rs::test_raw_ignore" \
  "${root}" "${allowlist}"

# --- negative: raw outer #[r#cfg_attr(..., ignore)] is detected ------------
root="$(new_root raw-cfg-attr)"
cat >"${root}/backend/tests/raw_cfg_attr.rs" <<'EOF'
#[test]
#[r#cfg_attr(feature = "x", ignore)]
fn test_raw_cfg_attr() {}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "detects raw #[r#cfg_attr(..., ignore)]" 1 \
  "ignored test is not allowlisted: backend/tests/raw_cfg_attr.rs::test_raw_cfg_attr" \
  "${root}" "${allowlist}"

# --- negative: backend/src/target is not filtered out ----------------------
root="$(new_root hidden-target)"
mkdir -p "${root}/backend/src/target"
cat >"${root}/backend/src/target/hidden.rs" <<'EOF'
#[test]
#[ignore]
fn test_hidden_target_ignore() {}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "detects an ignored test under backend/src/target" 1 \
  "ignored test is not allowlisted: backend/src/target/hidden.rs::test_hidden_target_ignore" \
  "${root}" "${allowlist}"

# --- negative: an unlisted ignore in backend/tests fails -------------------
root="$(new_root unlisted-tests)"
cat >"${root}/backend/tests/unlisted.rs" <<'EOF'
#[tokio::test]
#[ignore]
async fn test_unlisted_ignore() {}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects an unlisted ignore in backend/tests" 1 \
  "ignored test is not allowlisted: backend/tests/unlisted.rs::test_unlisted_ignore" \
  "${root}" "${allowlist}"

# --- negative: an unlisted ignore in backend/src fails ---------------------
root="$(new_root unlisted-src)"
cat >"${root}/backend/src/inline_tests.rs" <<'EOF'
#[cfg(test)]
mod tests {
    #[test]
    #[ignore]
    fn test_src_ignore() {}
}
EOF
allowlist="${root}/allowlist.txt"
: >"${allowlist}"
run_case "rejects an unlisted ignore in backend/src" 1 \
  "ignored test is not allowlisted: backend/src/inline_tests.rs::tests::test_src_ignore" \
  "${root}" "${allowlist}"

# --- negative: a stale allowlist entry fails -------------------------------
# The file still exists, but the ignored test it referenced was removed.
root="$(new_root stale)"
cat >"${root}/backend/tests/present.rs" <<'EOF'
pub fn test_removed_helper() {}
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' 'backend/tests/present.rs|test_removed|Removed when the placeholder suite was deleted' >"${allowlist}"
run_case "rejects a stale allowlist entry" 1 \
  "stale allowlist entry (no matching ignored test): backend/tests/present.rs::test_removed" \
  "${root}" "${allowlist}"

# --- negative: an allowlist entry with an empty reason fails ---------------
root="$(new_root empty-reason)"
cat >"${root}/backend/tests/empty_reason.rs" <<'EOF'
#[test]
#[ignore = "placeholder"]
fn test_needs_reason() {}
EOF
allowlist="${root}/allowlist.txt"
printf '%s\n' 'backend/tests/empty_reason.rs|test_needs_reason|' >"${allowlist}"
run_case "rejects an allowlist entry with an empty reason" 1 \
  "allowlist entry has an empty reason: backend/tests/empty_reason.rs::test_needs_reason" \
  "${root}" "${allowlist}"

# --- summary ---------------------------------------------------------------
echo ""
if ((FAIL == 0)); then
  echo "All ${PASS} ignored-test guard cases passed."
  exit 0
fi

echo "${FAIL} ignored-test guard case(s) failed (${PASS} passed)." >&2
exit 1
