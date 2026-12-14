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
signer() { printf '%s/.github/workflows/docker-sign.yml\n' "$1"; }
rel() { printf '%s/.github/workflows/release.yml\n' "$1"; }
dryrun() { printf '%s/.github/workflows/release-dry-run.yml\n' "$1"; }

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

mutate_security_platform_removed() {
  delete_matching "$(bp "$1")" '^[[:space:]]+--platform "\$\{PLATFORM\}" \\$' || return 1
}

mutate_security_platform_hardcoded() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    'PLATFORM: ${{ matrix.platform }}' \
    'PLATFORM: linux/amd64'
}

mutate_security_matrix_platform_less() {
  # Only the security job's matrix is downgraded; the build matrix stays intact
  # so the mutation isolates the platform dimension of the scan matrix.
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    '      matrix:
        include: ${{ fromJSON(needs.prepare.outputs.matrix) }}
    runs-on: ubuntu-latest
    timeout-minutes: 30' \
    '      matrix:
        include: [{service: backend, image_suffix: -backend}]
    runs-on: ubuntu-latest
    timeout-minutes: 30'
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

# --- E5-T2b: staging index, signing, provenance and dry-run mutations ----

mutate_defer_input_removed() {
  delete_block "$(bp "$1")" defer_tags 6
}

mutate_defer_default_true() {
  replace_once "$(bp "$1")" \
    "        description: 'Apply no inputs.tags; leave tagging to docker-sign.yml'
        type: boolean
        default: false" \
    "        description: 'Apply no inputs.tags; leave tagging to docker-sign.yml'
        type: boolean
        default: true"
}

mutate_staging_ref_artifact_renamed() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    'name: staging-ref-${{ matrix.service }}' \
    'name: digests-${{ matrix.service }}'
}

mutate_defer_guard_removed() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    'if: ${{ !inputs.defer_tags }}' \
    'if: ${{ inputs.push }}'
}

mutate_provenance_removed() {
  delete_matching "$(bp "$1")" '^[[:space:]]+provenance: mode=max$'
}

mutate_sign_tags_input_optional() {
  replace_once "$(signer "$1")" "        required: true" "        required: false"
}

mutate_sign_permissions_removed() {
  delete_matching "$(signer "$1")" '^[[:space:]]+id-token: write$'
}

mutate_sign_contents_write_granted() {
  replace_once "$(signer "$1")" \
    "      contents: read
      packages: write
      id-token: write" \
    "      contents: write
      packages: write
      id-token: write"
}

mutate_sign_tool_unpinned() {
  delete_matching "$(signer "$1")" '^[[:space:]]+COSIGN_VERSION: .*$'
}

mutate_sign_curl_pipe() {
  # shellcheck disable=SC2016  # Literal shell snippet for the mutation.
  replace_once "$(signer "$1")" \
    '          echo "${bin}" >> "$GITHUB_PATH"' \
    '          curl -fsSL https://example.invalid/install.sh | sh
          echo "${bin}" >> "$GITHUB_PATH"'
}

mutate_sign_scan_severity_lowered() {
  replace_once "$(signer "$1")" "--severity HIGH,CRITICAL" "--severity CRITICAL"
}

mutate_sbom_platform_changed() {
  replace_once "$(signer "$1")" "--platform linux/amd64" "--platform linux/arm64"
}

mutate_sign_by_tag_instead_of_digest() {
  # shellcheck disable=SC2016  # Literal shell variable, not shell expansion.
  replace_once "$(signer "$1")" 'image="${repo}@${digest}"' 'image="${ref}"'
}

mutate_attestation_type_removed() {
  # Both the attest and the verify line name the predicate type; removing the
  # type entirely (not just renaming one) is the mutation under test.
  delete_matching "$(signer "$1")" 'type slsaprovenance'
}

mutate_oidc_issuer_removed() {
  replace_once "$(signer "$1")" \
    "  OIDC_ISSUER: https://token.actions.githubusercontent.com" \
    "  OIDC_ISSUER: ''"
}

mutate_signing_barrier_removed() {
  # Replace the real guard condition while leaving its diagnostic message in
  # place: the checker must require the exact `if ! grep -qxF ...` condition,
  # not merely the presence of the error text.
  # shellcheck disable=SC2016  # Literal shell variables, not shell expansion.
  replace_once "$(signer "$1")" \
    '            if ! grep -qxF -- "$service" "${EVIDENCE_DIR}/signed-services.txt"; then' \
    '            if false; then'
}

mutate_digest_equality_removed() {
  delete_matching "$(signer "$1")" 'crane digest'
}

mutate_signing_evidence_renamed() {
  # shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
  replace_once "$(signer "$1")" \
    'name: image-security-${{ github.run_id }}-${{ github.run_attempt }}' \
    'name: signing-evidence-${{ github.run_id }}'
}

mutate_release_sign_tags_removed() {
  # shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
  replace_once "$(rel "$1")" \
    "      tags: |
        type=semver,pattern={{version}}
        type=semver,pattern={{major}}.{{minor}},enable=\${{ !contains(github.ref_name, '-') }}
        type=raw,value=latest,enable=\${{ !contains(github.ref_name, '-') }}" \
    "      tags: type=semver,pattern={{version}}"
}

mutate_release_defer_disabled() {
  replace_once "$(rel "$1")" "      defer_tags: true" "      defer_tags: false"
}

mutate_release_evidence_needs_docker_release() {
  replace_once "$(rel "$1")" \
    "    needs: [validate, gate, image-sign]" \
    "    needs: [validate, gate, docker-release]"
}

mutate_release_sign_id_token_removed() {
  delete_matching "$(rel "$1")" '^[[:space:]]+id-token: write$'
}

mutate_dryrun_push_trigger_added() {
  replace_once "$(dryrun "$1")" \
    "on:
  workflow_dispatch:" \
    "on:
  push:
    branches: [\"main\"]
  workflow_dispatch:"
}

mutate_dryrun_scan_removed() {
  replace_once "$(dryrun "$1")" "      scan: true" "      scan: false"
}

mutate_dryrun_sign_tag_not_run_scoped() {
  replace_once "$(dryrun "$1")" \
    "      tags: |
        type=raw,value=dryrun-\${{ github.run_id }}-\${{ github.run_attempt }}
      timeout-minutes: 60" \
    "      tags: |
        type=raw,value=0.5.1
      timeout-minutes: 60"
}

mutate_dryrun_alias_added() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(dryrun "$1")" \
    'type=raw,value=dryrun-${{ github.run_id }}-${{ github.run_attempt }}' \
    'type=raw,value=latest'
}

mutate_dryrun_contents_write_granted() {
  replace_once "$(dryrun "$1")" \
    "permissions:
  contents: read" \
    "permissions:
  contents: write"
}

mutate_dryrun_release_action_added() {
  replace_once "$(dryrun "$1")" \
    "      - name: Upload dry-run evidence" \
    "      - uses: softprops/action-gh-release@3bb12739c298aeb8a4eeaf626c5b8d85266b0e65 # v2.6.2
      - name: Upload dry-run evidence"
}

mutate_dryrun_evidence_record_removed() {
  delete_matching "$(dryrun "$1")" 'scripts/record-image-digests.sh'
}

# --- E5 supply-chain trust: backfill SHA and release evidence binding -----

mutate_source_sha_input_removed() {
  delete_block "$(bp "$1")" source_sha 6
}

mutate_source_sha_validation_removed() {
  # Keep the diagnostic text but replace the real guard: only the exact
  # `if [[ ! "${resolved}" =~ ^[0-9a-f]{40}$ ]]` condition may satisfy the
  # checker.
  # shellcheck disable=SC2016  # Literal shell snippet for the mutation.
  replace_once "$(bp "$1")" \
    '          if [[ ! "${resolved}" =~ ^[0-9a-f]{40}$ ]]; then' \
    '          if false; then'
}

mutate_backfill_builds_workflow_ref() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    'ref: ${{ inputs.source_sha || github.sha }}' \
    'ref: ${{ github.sha }}'
}

mutate_backfill_vcs_ref_uses_workflow_sha() {
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  replace_once "$(bp "$1")" \
    'VCS_REF=${{ inputs.source_sha || github.sha }}' \
    'VCS_REF=${{ github.sha }}'
}

mutate_promote_source_sha_removed() {
  delete_matching "$1/.github/workflows/promote.yml" '^      source_sha:'
}

mutate_release_evidence_digest_comparison_removed() {
  # shellcheck disable=SC2016  # Literal shell snippet for the mutation.
  replace_once "$(rel "$1")" \
    'version tag ${VERSION}: ${IMAGE_PREFIX}-${service}@${signed}' \
    'version tag ${VERSION}: ${IMAGE_PREFIX}-${service}@latest'
}

mutate_release_evidence_signature_log_removed() {
  # shellcheck disable=SC2016  # Literal shell snippet for the mutation.
  replace_once "$(rel "$1")" \
    'signing/verify-final-signature-${service}.log' \
    'signing/verify-${service}.log'
}

expect_fail "removing the scan input is rejected" mutate_scan_input_removed
expect_fail "a scan input defaulting to true is rejected" mutate_scan_default_true
expect_fail "removing the security scan job is rejected" mutate_security_job_removed
expect_fail "a security job that scans without push is rejected" mutate_security_condition_push_only
expect_fail "a security scan without an explicit platform is rejected" mutate_security_platform_removed
expect_fail "hardcoding the scan platform to linux/amd64 is rejected" mutate_security_platform_hardcoded
expect_fail "a platform-less security matrix is rejected" mutate_security_matrix_platform_less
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

# --- E5-T2b: staging index, signing, provenance and dry-run ---------------
expect_fail "removing the defer_tags input is rejected" mutate_defer_input_removed
expect_fail "a defer_tags default of true is rejected" mutate_defer_default_true
expect_fail "renaming the staging-ref artifact is rejected" mutate_staging_ref_artifact_renamed
expect_fail "applying tags regardless of defer_tags is rejected" mutate_defer_guard_removed
expect_fail "dropping provenance: mode=max is rejected" mutate_provenance_removed
expect_fail "an optional signing tags input is rejected" mutate_sign_tags_input_optional
expect_fail "removing id-token: write from the sign job is rejected" mutate_sign_permissions_removed
expect_fail "granting contents: write in the sign job is rejected" mutate_sign_contents_write_granted
expect_fail "an unpinned signing tool is rejected" mutate_sign_tool_unpinned
expect_fail "piping a signing-tool download into a shell is rejected" mutate_sign_curl_pipe
expect_fail "lowering the signing-time scan severity is rejected" mutate_sign_scan_severity_lowered
expect_fail "changing the SBOM platform away from linux/amd64 is rejected" mutate_sbom_platform_changed
expect_fail "signing a tag instead of the index digest is rejected" mutate_sign_by_tag_instead_of_digest
expect_fail "dropping the SLSA attestation is rejected" mutate_attestation_type_removed
expect_fail "removing the OIDC issuer pin is rejected" mutate_oidc_issuer_removed
expect_fail "applying tags without the signed-services barrier is rejected" mutate_signing_barrier_removed
expect_fail "removing the crane digest equality assertion is rejected" mutate_digest_equality_removed
expect_fail "renaming the image-security evidence artifact is rejected" mutate_signing_evidence_renamed
expect_fail "removing the release signing tag block is rejected" mutate_release_sign_tags_removed
expect_fail "release no longer deferring tags is rejected" mutate_release_defer_disabled
expect_fail "release evidence depending on docker-release instead of image-sign is rejected" mutate_release_evidence_needs_docker_release
expect_fail "release signing call without id-token: write is rejected" mutate_release_sign_id_token_removed
expect_fail "giving the dry run a push trigger is rejected" mutate_dryrun_push_trigger_added
expect_fail "dropping scan from the dry run is rejected" mutate_dryrun_scan_removed
expect_fail "a dry-run tag that is not run-scoped is rejected" mutate_dryrun_sign_tag_not_run_scoped
expect_fail "an alias tag in the dry run is rejected" mutate_dryrun_alias_added
expect_fail "granting the dry run contents: write is rejected" mutate_dryrun_contents_write_granted
expect_fail "adding a GitHub Release action to the dry run is rejected" mutate_dryrun_release_action_added
expect_fail "removing dry-run digest recording is rejected" mutate_dryrun_evidence_record_removed

# --- E5 supply-chain trust: backfill SHA and release evidence binding -----
expect_fail "removing the source_sha input is rejected" mutate_source_sha_input_removed
expect_fail "skipping source_sha validation is rejected" mutate_source_sha_validation_removed
expect_fail "a backfill checking out the workflow ref is rejected" mutate_backfill_builds_workflow_ref
expect_fail "stamping VCS_REF with the workflow ref is rejected" mutate_backfill_vcs_ref_uses_workflow_sha
expect_fail "promote not passing the gate SHA as source_sha is rejected" mutate_promote_source_sha_removed
expect_fail "release evidence accepting a non-signed final tag digest is rejected" mutate_release_evidence_digest_comparison_removed
expect_fail "release evidence dropping the final-signature log is rejected" mutate_release_evidence_signature_log_removed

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
