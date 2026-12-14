#!/usr/bin/env bash
# Mutation tests for scripts/check-image-security-policy.sh (E5-T2a).
#
# Copies the real workflow sources and `.gitleaks.toml` into a throwaway tree,
# proves the clean tree passes, then applies one scanning/secret-scan policy
# regression at a time and proves the checker fails. Benign comments at job
# indentation and decoy comments (for example `# scan: true`) must neither
# truncate a job block nor satisfy a check.
#
# When a gitleaks binary is available (`GITLEAKS_BIN` or on PATH) the script
# also proves against the pinned config that the known fixture keys are not
# reported while a novel `rck_` key still is. Without the binary that runtime
# proof is skipped; the static checker still rejects broad API-key patterns.
# No network, registry, Docker daemon or YAML parser is required.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
CHECK="${SCRIPT_DIR}/check-image-security-policy.sh"

PASS=0
FAIL=0

ok() { echo "PASS: $1"; PASS=$((PASS + 1)); }
bad() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

BASE="${TMP}/base"
mkdir -p "${BASE}/.github/workflows"
cp "${REPO_ROOT}"/.github/workflows/*.yml "${BASE}/.github/workflows/"
cp "${REPO_ROOT}/.gitleaks.toml" "${BASE}/.gitleaks.toml"

run_check() {
  local root="$1"
  local rc=0
  IMAGE_POLICY_ROOT="${root}" bash "${CHECK}" >"${TMP}/check.log" 2>&1 || rc=$?
  return "${rc}"
}

if run_check "${BASE}"; then
  ok "clean workflow tree passes the image-security policy checker"
else
  bad "clean workflow tree failed the image-security policy checker"
  sed 's/^/  /' "${TMP}/check.log" >&2
fi

# Replace the first occurrence of an exact string; a missing pattern is a test
# bug, not a pass (a silent no-op mutation would prove nothing).
replace_once() {
  python3 - "$1" "$2" "$3" <<'PY'
import sys
path, old, new = sys.argv[1:4]
text = open(path, encoding="utf-8").read()
if old not in text:
    sys.stderr.write(f"mutation pattern not found in {path}: {old!r}\n")
    raise SystemExit(1)
open(path, "w", encoding="utf-8").write(text.replace(old, new, 1))
PY
}

# Delete a whole `  <job>:` block under jobs: (up to the next two-space key).
delete_job() {
  local file="$1" job="$2"
  awk -v id="${job}" '
    function indent(s) { match(s, /^[ ]*/); return RLENGTH }
    $0 ~ "^  " id ":[ ]*$" { skip = 1; next }
    skip {
      if ($0 ~ /^[ ]*$/) next
      if (indent($0) > 2) next
      skip = 0
    }
    { print }
  ' "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

# Delete a mapping block (`<indent><key>:` plus its more-indented lines).
delete_block() {
  local file="$1" key="$2" start_indent="$3"
  awk -v key="${key}" -v start="${start_indent}" '
    function indent(s) { match(s, /^[ ]*/); return RLENGTH }
    !skip && indent($0) == start && $0 ~ "^[ ]*" key ":[ ]*$" { skip = 1; next }
    skip {
      if ($0 ~ /^[ ]*$/) next
      if (indent($0) > start) next
      skip = 0
    }
    { print }
  ' "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

# Delete every line matching an extended regex.
delete_matching() {
  local file="$1" pattern="$2"
  grep -vE "${pattern}" "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

# Replace the `if:` line of one job (identified by the `  <job>:` header), so a
# mutation cannot accidentally hit a step-level `if:` in another job.
mutate_job_if() {  # <file> <job> <new condition>
  python3 - "$1" "$2" "$3" <<'PY'
import re, sys
path, job, condition = sys.argv[1:4]
lines = open(path, encoding="utf-8").read().splitlines(keepends=True)
out, inside, done = [], False, False
for line in lines:
    if re.match(rf"^  {re.escape(job)}:\s*$", line):
        inside = True
        out.append(line)
        continue
    if inside and line.strip() and not line.lstrip().startswith("#") and (
        len(line) - len(line.lstrip(" ")) <= 2
    ):
        inside = False
    if inside and not done and re.match(r"^    if:", line):
        out.append(f"    if: {condition}\n")
        done = True
        continue
    out.append(line)
if not done:
    sys.exit(f"no if: line found in job {job} of {path}")
open(path, "w", encoding="utf-8").writelines(out)
PY
}

# expect_fail <description> <mutation-function> <mutation arg...>
expect_fail() {
  local desc="$1"
  local mutate="$2"
  shift 2
  local case_dir="${TMP}/case"
  rm -rf "${case_dir}"
  cp -r "${BASE}" "${case_dir}"
  if ! "${mutate}" "${case_dir}" "$@"; then
    bad "${desc} (mutation could not be applied)"
    return
  fi
  if run_check "${case_dir}"; then
    bad "${desc} (checker still passed)"
  else
    ok "${desc}"
  fi
}

# expect_pass <description> <mutation-function> — a benign change must not make
# the checker fail (no false positive).
expect_pass() {
  local desc="$1"
  local mutate="$2"
  local case_dir="${TMP}/case"
  rm -rf "${case_dir}"
  cp -r "${BASE}" "${case_dir}"
  if ! "${mutate}" "${case_dir}"; then
    bad "${desc} (mutation could not be applied)"
    return
  fi
  if run_check "${case_dir}"; then
    ok "${desc}"
  else
    bad "${desc} (checker rejected a benign change)"
    sed 's/^/  /' "${TMP}/check.log" >&2
  fi
}

bp() { printf '%s/.github/workflows/docker-build-push.yml\n' "$1"; }
sec() { printf '%s/.github/workflows/security.yml\n' "$1"; }

mutate_scan_input_removed() {
  delete_block "$(bp "$1")" scan 6
}

mutate_scan_default_true() {
  replace_once "$(bp "$1")" "        default: false" "        default: true"
}

mutate_security_job_removed() {
  delete_job "$(bp "$1")" security
}

mutate_security_condition_push_only() {
  # shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
  replace_once "$(bp "$1")" \
    'if: ${{ inputs.push && inputs.scan }}' \
    'if: ${{ inputs.push }}'
}

mutate_merge_barrier_removed() {
  replace_once "$(bp "$1")" "needs: [prepare, build, security]" "needs: [prepare, build]"
}

mutate_severity_lowered() {
  replace_once "$(bp "$1")" "--severity HIGH,CRITICAL" "--severity CRITICAL"
}

mutate_exit_code_disabled() {
  replace_once "$(bp "$1")" "--exit-code 1" "--exit-code 0"
}

mutate_ignore_unfixed_removed() {
  delete_matching "$(bp "$1")" '^[[:space:]]+--ignore-unfixed'
}

mutate_checksum_removed() {
  delete_matching "$(bp "$1")" 'sha256sum -c -'
}

mutate_oidc_granted() {
  replace_once "$(bp "$1")" "permissions:
  contents: read" "permissions:
  contents: read
  id-token: write"
}

mutate_release_scan_removed() {
  # Effective value is false; a decoy comment still says "scan: true" and must
  # not satisfy the check.
  replace_once "$1/.github/workflows/release.yml" \
    "      scan: true" "      scan: false  # scan: true"
}

mutate_promote_scan_removed() {
  delete_matching "$1/.github/workflows/promote.yml" '^      scan: true$'
}

mutate_publish_scan_removed() {
  delete_matching "$1/.github/workflows/docker-publish.yml" '^      scan: true$'
}

mutate_pr_path_pushes() {
  replace_once "$1/.github/workflows/docker-build.yml" "push: false" "push: true"
}

mutate_merge_status_override() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  mutate_job_if "$(bp "$1")" merge '${{ always() && inputs.push }}'
}

mutate_ignore_unfixed_commented() {
  # The real shell argument is commented out; a decoy comment must not count.
  replace_once "$(bp "$1")" \
    "                --ignore-unfixed \\" \
    "                # --ignore-unfixed \\"
}

mutate_gitleaks_inline_broad_path() {
  cat >>"$1/.gitleaks.toml" <<'TOML'

[[rules.allowlists]]
description = "test mutation: inline broad path allowlist"
paths = ['''backend/**''']
TOML
}

mutate_gitleaks_broad_rck_pattern() {
  replace_once "$1/.gitleaks.toml" \
    "  '''rck_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde'''," \
    "  '''rck_[0-9a-f]{16,}''',"
}

mutate_benign_comments() {
  # A legal comment line at job indentation must not truncate the job block,
  # and decoy comment text must not be parsed as effective YAML.
  replace_once "$(bp "$1")" \
    "  security:
    name: Scan" \
    "  security:
  # benign job-level comment inside the job (YAML ignores it)
    name: Scan" || return 1
  replace_once "$(bp "$1")" \
    "    if: \${{ inputs.push }}" \
    "    # decoy: if: \${{ always() && inputs.push }} --ignore-unfixed
    if: \${{ inputs.push }}" || return 1
  replace_once "$1/.gitleaks.toml" \
    "[extend]" \
    "# decoy example (must be ignored): paths = ['''backend/**'''], rck_[0-9a-f]{16,}
[extend]"
}

mutate_secret_scan_removed() {
  delete_job "$(sec "$1")" secret-scan
}

mutate_aggregate_member_removed() {
  local file
  file="$(sec "$1")"
  replace_once "${file}" ", secret-scan, image-policy]" ", image-policy]" || return 1
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  delete_matching "${file}" '^          SECRET_SCAN_RESULT: \${{ needs\.secret-scan\.result }}$' || return 1
  delete_matching "${file}" '^          SECRET_SCAN_RESULT$'
}

mutate_aggregate_argument_removed() {
  delete_matching "$(sec "$1")" '^          SECRET_SCAN_RESULT$'
}

mutate_image_policy_job_removed() {
  delete_job "$(sec "$1")" image-policy
}

mutate_image_policy_needs_removed() {
  replace_once "$(sec "$1")" ", image-policy]" "]"
}

mutate_image_policy_member_removed() {
  # Drops both the result env and the explicit aggregate argument.
  delete_matching "$(sec "$1")" '^[[:space:]]+IMAGE_POLICY_RESULT'
}

mutate_gitleaks_config_missing() {
  rm -f "$1/.gitleaks.toml"
}

mutate_gitleaks_command_weakened() {
  replace_once "$(sec "$1")" \
    "gitleaks dir --redact --no-banner --exit-code 1 --config .gitleaks.toml ." \
    "gitleaks dir --no-banner --config .gitleaks.toml ."
}

mutate_gitleaks_checksum_removed() {
  delete_matching "$(sec "$1")" 'sha256sum -c -'
}

mutate_gitleaks_broad_path_allowlist() {
  cat >>"$1/.gitleaks.toml" <<'TOML'

[[rules.allowlists]]
description = "test mutation: broad path allowlist"
paths = [
  '''backend/**''',
]
TOML
}

expect_fail "removing the scan input is rejected" mutate_scan_input_removed
expect_fail "a scan input defaulting to true is rejected" mutate_scan_default_true
expect_fail "removing the security scan job is rejected" mutate_security_job_removed
expect_fail "a security job that scans without push is rejected" mutate_security_condition_push_only
expect_fail "dropping the merge -> security barrier is rejected" mutate_merge_barrier_removed
expect_fail "overriding the merge barrier with always() is rejected" mutate_merge_status_override
expect_fail "ignoring --ignore-unfixed via a comment is rejected" mutate_ignore_unfixed_commented
expect_fail "lowering the scan severity is rejected" mutate_severity_lowered
expect_fail "disabling the scan exit code is rejected" mutate_exit_code_disabled
expect_fail "dropping --ignore-unfixed is rejected" mutate_ignore_unfixed_removed
expect_fail "removing the Trivy checksum verification is rejected" mutate_checksum_removed
expect_fail "granting id-token: write in the image workflow is rejected" mutate_oidc_granted
expect_fail "release.yml scan: false with a decoy scan: true comment is rejected" mutate_release_scan_removed
expect_fail "promote.yml losing scan: true is rejected" mutate_promote_scan_removed
expect_fail "docker-publish.yml losing scan: true is rejected" mutate_publish_scan_removed
expect_fail "the PR path starting to push is rejected" mutate_pr_path_pushes
expect_fail "removing the Secret Scan job is rejected" mutate_secret_scan_removed
expect_fail "removing Secret Scan from Security Complete is rejected" mutate_aggregate_member_removed
expect_fail "dropping SECRET_SCAN_RESULT from the aggregate argument list is rejected" mutate_aggregate_argument_removed
expect_fail "removing the Image Security Policy job is rejected" mutate_image_policy_job_removed
expect_fail "removing Image Security Policy from Security Complete is rejected" mutate_image_policy_needs_removed
expect_fail "dropping IMAGE_POLICY_RESULT from the aggregate is rejected" mutate_image_policy_member_removed
expect_fail "a missing .gitleaks.toml is rejected" mutate_gitleaks_config_missing
expect_fail "weakening the gitleaks tree scan command is rejected" mutate_gitleaks_command_weakened
expect_fail "removing the gitleaks checksum verification is rejected" mutate_gitleaks_checksum_removed
expect_fail "allowlisting a broad path in .gitleaks.toml is rejected" mutate_gitleaks_broad_path_allowlist
expect_fail "an inline broad path allowlist is rejected" mutate_gitleaks_inline_broad_path
expect_fail "a broad rck_ API-key value pattern is rejected" mutate_gitleaks_broad_rck_pattern
expect_pass "benign and decoy comments do not break or fool the checker" mutate_benign_comments

# --- Runtime allowlist proof (optional) ----------------------------------
# The mutation case above proves statically that a broad `rck_` value pattern
# is rejected. When a real gitleaks binary is available, prove the shipped
# config does not hide a novel key and does suppress the committed fixture.
# CI invocation of this script is a T2b follow-up; nothing here requires the
# binary to be installed.
GITLEAKS_BIN="${GITLEAKS_BIN:-$(command -v gitleaks || true)}"
if [[ -n "${GITLEAKS_BIN}" && -x "${GITLEAKS_BIN}" ]]; then
  novel_hex="$(python3 -c 'import secrets; print(secrets.token_hex(32))')"
  runtime_dir="${TMP}/gitleaks-runtime"
  mkdir -p "${runtime_dir}/novel" "${runtime_dir}/fixture"
  printf 'api_key = "rck_%s"\n' "${novel_hex}" >"${runtime_dir}/novel/key.rs"
  printf 'api_key = "rck_0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"\n' \
    >"${runtime_dir}/fixture/key.rs"
  if "${GITLEAKS_BIN}" dir --redact --no-banner --exit-code 1 \
      --config "${BASE}/.gitleaks.toml" "${runtime_dir}/novel" \
      >"${TMP}/gl-novel.log" 2>&1; then
    bad "a novel rck_ API key is detected by the pinned gitleaks config"
  else
    ok "a novel rck_ API key is detected by the pinned gitleaks config"
  fi
  if "${GITLEAKS_BIN}" dir --redact --no-banner --exit-code 1 \
      --config "${BASE}/.gitleaks.toml" "${runtime_dir}/fixture" \
      >"${TMP}/gl-fixture.log" 2>&1; then
    ok "the committed rck_ fixture value is allowlisted"
  else
    bad "the committed rck_ fixture value is allowlisted"
    sed 's/^/  /' "${TMP}/gl-fixture.log" >&2
  fi
else
  echo "SKIP: no gitleaks binary (${GITLEAKS_BIN:-unset}) available; runtime allowlist proof skipped"
fi

echo ""
echo "image-security policy tests: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
