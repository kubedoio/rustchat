#!/usr/bin/env bash
# Static image/secret scanning policy checker (E5-T2a).
#
# No YAML parser, registry or Docker daemon is required: the workflow sources
# are inspected directly with awk/grep so this runs in any CI job and against
# isolated fixtures. Point IMAGE_POLICY_ROOT at a directory that contains
# `.github/workflows/` and `.gitleaks.toml` to test mutations
# (scripts/test-image-security-policy.sh does exactly that).
#
# Comments are stripped before any semantic check (quote-aware, so a `#` inside
# a YAML/shell string is preserved). A decoy comment therefore can neither
# satisfy a check (`# scan: true`) nor break one (`# --severity CRITICAL`), and
# a comment line at job indentation does not truncate a job block.
#
# The policy it proves:
#   * docker-build-push.yml exposes `scan` (workflow_call, boolean, default
#     false) and has a `security` job that depends on the whole `build` matrix,
#     runs only for `push: true` + `scan: true`, downloads the per-service
#     platform digests, installs a pinned, checksum-verified Trivy release and
#     scans every `repository@sha256:<digest>` with
#     `--severity HIGH,CRITICAL --exit-code 1 --ignore-unfixed`;
#   * `merge` needs `security` and its condition stays an input-only gate: any
#     status function (`always()`, `failure()`, `cancelled()`, `success()`)
#     would bypass the skipped-needs barrier and is rejected;
#   * docker-build-push.yml never requests `id-token: write`;
#   * every `push: true` caller (release, promote, docker-publish) passes
#     `scan: true`, while the PR check build (docker-build.yml) stays
#     `push: false` and never scans untrusted code in the registry;
#   * docker-build-push.yml exposes `defer_tags` (boolean, default false): the
#     `merge` job always publishes the multi-arch index under an immutable
#     `staging-<run-id>-<attempt>-<service>` tag and uploads a
#     `staging-ref-<service>` artifact with the ref and index digest, and only
#     applies the caller's `tags` when `defer_tags` is false (E5-T2b);
#   * the platform builds attach `provenance: mode=max` (unsigned here: this
#     workflow never requests OIDC);
#   * docker-sign.yml exists, is called by release.yml's `image-sign` job and
#     by release-dry-run.yml, scans each staging index, generates an SPDX SBOM
#     (syft, linux/amd64), signs the index digest with cosign keyless, attaches
#     SPDX + SLSA provenance attestations, verifies with the GitHub OIDC issuer
#     and this repository's signing workflows, and only then applies every tag
#     with `crane tag` — asserting `crane digest repo:<tag>` equals the signed
#     index digest and re-verifying the final tag;
#   * docker-sign.yml's only permissions are `contents: read`,
#     `packages: write` and `id-token: write`;
#   * release.yml's `docker-release` defers tags, `image-sign` owns the tag
#     block, `image-evidence` needs `image-sign` and `release` needs
#     `image-evidence`;
#   * release-dry-run.yml is dispatch-only, builds `github.sha`, passes
#     `scan: true` + `defer_tags: true`, signs, and cannot create a GitHub
#     Release, move an alias or write repository contents;
#   * security.yml runs a pinned, checksum-verified gitleaks tree scan and the
#     `Secret Scan` job is a member of the `Security Complete` aggregate;
#   * security.yml has a read-only `Image Security Policy` job that runs this
#     checker and its mutation tests, and it too is an explicit `Security
#     Complete` member (needs, result env and aggregate argument);
#   * `.gitleaks.toml` extends the default rules, allows only exact placeholder
#     values (no broad `rck_`-style API-key pattern) and never allowlists broad
#     paths (inline or block form).
#
# Exit status: 0 when every check passes, 1 with a `FAIL:` line otherwise.
set -uo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${IMAGE_POLICY_ROOT:-$(cd -- "${SCRIPT_DIR}/.." && pwd)}"

WORKFLOW_DIR="${ROOT}/.github/workflows"
BUILD_PUSH="${WORKFLOW_DIR}/docker-build-push.yml"
DOCKER_SIGN="${WORKFLOW_DIR}/docker-sign.yml"
RELEASE="${WORKFLOW_DIR}/release.yml"
RELEASE_DRY_RUN="${WORKFLOW_DIR}/release-dry-run.yml"
PROMOTE="${WORKFLOW_DIR}/promote.yml"
DOCKER_PUBLISH="${WORKFLOW_DIR}/docker-publish.yml"
DOCKER_BUILD="${WORKFLOW_DIR}/docker-build.yml"
SECURITY="${WORKFLOW_DIR}/security.yml"
GITLEAKS_CONFIG="${ROOT}/.gitleaks.toml"

SERVICES=(backend frontend push-proxy)

PASS=0
FAIL=0

pass() { echo "PASS: $1"; PASS=$((PASS + 1)); }
fail() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

# --- YAML source helpers --------------------------------------------------

# Strip YAML/shell comments (stdin -> stdout). A `#` starts a comment at the
# start of a line or when preceded by whitespace, unless it is inside a quoted
# scalar (per-line quote tracking, which is enough for workflow sources).
strip_comments() {
  awk '
    BEGIN { SQ = sprintf("%c", 39); DQ = "\"" }
    {
      line = $0; out = ""; quote = ""; n = length(line)
      for (i = 1; i <= n; i++) {
        c = substr(line, i, 1)
        if (quote != "") {
          if (c == quote) quote = ""
          out = out c
          continue
        }
        if (c == DQ || c == SQ) { quote = c; out = out c; continue }
        if (c == "#") {
          prev = (i == 1) ? " " : substr(line, i - 1, 1)
          if (prev ~ /[[:space:]]/) break
        }
        out = out c
      }
      print out
    }
  '
}

# Print the effective (comment-stripped) job block: the `  <id>:` line under
# `jobs:` plus every more-indented line. Blank and comment lines never
# terminate the block — only a real key at two-space indentation (the next
# job) or a top-level key does.
job_block() {
  awk -v id="$2" '
    function indent(s) { match(s, /^[ ]*/); return RLENGTH }
    $0 ~ "^  " id ":[ ]*$" { inside = 1; print; next }
    inside {
      if ($0 ~ /^[[:space:]]*$/) { print; next }
      if ($0 ~ /^[[:space:]]*#/) { print; next }
      if (indent($0) <= 2) exit
      print
    }
  ' "$1" | strip_comments
}

# Print an effective workflow_call input block (keys indented six spaces).
input_block() {
  awk -v id="$2" '
    function indent(s) { match(s, /^[ ]*/); return RLENGTH }
    $0 ~ "^      " id ":[ ]*$" { inside = 1; print; next }
    inside {
      if ($0 ~ /^[[:space:]]*$/) { print; next }
      if ($0 ~ /^[[:space:]]*#/) { print; next }
      if (indent($0) <= 6) exit
      print
    }
  ' "$1" | strip_comments
}

# Job ids declared directly under `jobs:` (two-space keys).
job_ids() {
  grep -oE '^  [A-Za-z0-9_-]+:$' "$1" | sed -E 's/^  //; s/:$//'
}

# True when a job block's `needs:` (inline list or block list) names $2.
needs_contains() {
  local block="$1" name="$2" line rest list
  line="$(grep -m1 -E '^    needs:' <<<"${block}" || true)"
  [[ -n "${line}" ]] || return 1
  rest="${line#*needs:}"
  if [[ "${rest}" == *"["* ]]; then
    list="${rest#*[}"
    list="${list%%]*}"
    tr ',' '\n' <<<"${list}" \
      | sed -E 's/^[[:space:]]+|[[:space:]]+$//g' \
      | grep -qxF -- "${name}"
    return
  fi
  awk -v n="${name}" '
    function indent(s) { match(s, /^[ ]*/); return RLENGTH }
    /^    needs:[ ]*$/ { inside = 1; next }
    inside {
      if ($0 ~ /^[ ]*$/) next
      if (indent($0) <= 4) exit
      line = $0
      sub(/^[ -]+/, "", line)
      gsub(/[ ]+$/, "", line)
      if (line == n) found = 1
    }
    END { exit(found ? 0 : 1) }
  ' <<<"${block}"
}

# True when effective text contains a literal string.
has() { grep -qF -- "$2" <<<"$1"; }

# True when effective text has an exact `key: value` mapping line.
scalar_is() {
  local block="$1" key="$2" value="$3"
  grep -qE "^[[:space:]]+${key}:[[:space:]]*${value}[[:space:]]*$" <<<"${block}"
}

require_file() {
  if [[ -f "$1" ]]; then
    return 0
  fi
  fail "missing required file: ${1#"${ROOT}/"}"
  return 1
}

abort_if_missing=0
for file in "${BUILD_PUSH}" "${DOCKER_SIGN}" "${RELEASE}" "${RELEASE_DRY_RUN}" \
    "${PROMOTE}" "${DOCKER_PUBLISH}" "${DOCKER_BUILD}" "${SECURITY}" "${GITLEAKS_CONFIG}"; do
  require_file "${file}" || abort_if_missing=1
done
if [[ "${abort_if_missing}" -ne 0 ]]; then
  echo "image-security policy: ${PASS} passed, ${FAIL} failed" >&2
  exit 1
fi

# --- 1. docker-build-push.yml: scan input --------------------------------
SCAN_INPUT="$(input_block "${BUILD_PUSH}" scan)"
if [[ -z "${SCAN_INPUT}" ]]; then
  fail "docker-build-push.yml has no workflow_call 'scan' input"
else
  if has "${SCAN_INPUT}" "type: boolean"; then
    pass "scan input is a boolean workflow_call input"
  else
    fail "scan input must declare 'type: boolean'"
  fi
  if scalar_is "${SCAN_INPUT}" default false; then
    pass "scan input defaults to false (an explicit opt-in per caller)"
  else
    fail "scan input must default to false"
  fi
fi

# --- 2. docker-build-push.yml: security job ------------------------------
SECURITY_JOB="$(job_block "${BUILD_PUSH}" security)"
if [[ -z "${SECURITY_JOB}" ]]; then
  fail "docker-build-push.yml has no 'security' scan job"
else
  pass "docker-build-push.yml defines the 'security' scan job"

  if needs_contains "${SECURITY_JOB}" build && needs_contains "${SECURITY_JOB}" prepare; then
    pass "security job needs the whole build matrix (prepare, build)"
  else
    fail "security job must need [prepare, build] so it sees every service digest"
  fi

  scan_if="$(grep -m1 -E '^    if:' <<<"${SECURITY_JOB}" || true)"
  if [[ "${scan_if}" == *"&&"* && "${scan_if}" == *inputs.push* && "${scan_if}" == *inputs.scan* ]]; then
    pass "security job runs only for push + scan"
  else
    fail "security job condition must require both inputs.push and inputs.scan"
  fi

  # The matrix must be the platform-inclusive build matrix: each entry scans
  # exactly the platform index it built. With `provenance: mode=max` every
  # pushed digest is an index with an `unknown/unknown` attestation child, so a
  # default-platform Trivy scan resolves linux/amd64 and fails on the arm64
  # index.
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  if has "${SECURITY_JOB}" 'include: ${{ fromJSON(needs.prepare.outputs.matrix) }}'; then
    pass "security matrix reuses the platform-inclusive build matrix"
  else
    fail "security matrix must use 'include: \${{ fromJSON(needs.prepare.outputs.matrix) }}' so every platform is scanned"
  fi

  # The build matrix service names must be the same set and must retain the
  # platform dimension (single source of service naming: prepare's jq matrix).
  PREPARE_JOB="$(job_block "${BUILD_PUSH}" prepare)"
  build_services="$(grep -oE '\{service: "[A-Za-z0-9_-]+"' <<<"${PREPARE_JOB}" \
    | sed -E 's/.*"([A-Za-z0-9_-]+)"/\1/' | LC_ALL=C sort)"
  expected_services="$(printf '%s\n' "${SERVICES[@]}" | LC_ALL=C sort)"
  # shellcheck disable=SC2016  # Literal jq field names, not shell expansion.
  if [[ "${build_services}" == "${expected_services}" ]] \
    && has "${PREPARE_JOB}" 'platform: $p' \
    && has "${PREPARE_JOB}" 'platform_id:'; then
    pass "build matrix defines the three services and the platform dimension reused by security"
  else
    fail "build matrix must define backend/frontend/push-proxy plus platform/platform_id entries"
  fi

  # shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
  if has "${SECURITY_JOB}" 'pattern: digests-${{ matrix.service }}-${{ matrix.platform_id }}'; then
    pass "security job downloads the digest for its own matrix platform"
  else
    fail "security job must download 'digests-\${{ matrix.service }}-\${{ matrix.platform_id }}'"
  fi

  if scalar_is "${SECURITY_JOB}" packages read; then
    pass "security job logs in with read-only package access"
  else
    fail "security job must declare 'packages: read' to pull digests"
  fi
  if scalar_is "${SECURITY_JOB}" packages write; then
    fail "security job must not request packages: write"
  else
    pass "security job requests no write scope"
  fi

  # Pinned Trivy with an explicit archive checksum.
  trivy_version="$(grep -oE 'TRIVY_VERSION: [0-9]+\.[0-9]+\.[0-9]+' <<<"${SECURITY_JOB}" | head -1 | awk '{print $2}')"
  if [[ -n "${trivy_version}" ]]; then
    pass "Trivy version is pinned (${trivy_version})"
  else
    fail "Trivy install must pin a full version (TRIVY_VERSION: x.y.z)"
  fi
  if grep -qE '^[[:space:]]+TRIVY_SHA256: [0-9a-f]{64}[[:space:]]*$' <<<"${SECURITY_JOB}"; then
    pass "Trivy install pins the release archive SHA-256"
  else
    fail "Trivy install must pin TRIVY_SHA256 (64 hex chars)"
  fi
  if has "${SECURITY_JOB}" "sha256sum -c -"; then
    pass "Trivy archive is checksum verified before use"
  else
    fail "Trivy install must verify the archive with sha256sum -c"
  fi
  if grep -qE 'curl[^|]*\|[[:space:]]*(sudo[[:space:]]+)?(sh|bash)([[:space:]"'\'']|$)' <<<"${SECURITY_JOB}"; then
    fail "Trivy install must not pipe a download into a shell"
  else
    pass "Trivy install does not pipe a download into a shell"
  fi

  # Scan invocation: the platform digest, HIGH/CRITICAL, fail closed, fixed
  # vulnerabilities only. Matched against the effective (comment-stripped)
  # block, so a commented-out flag cannot satisfy the check.
  scan_ok=1
  for token in "trivy image" "--severity HIGH,CRITICAL" "--exit-code 1" "--ignore-unfixed" '@sha256:'; do
    if ! has "${SECURITY_JOB}" "${token}"; then
      fail "scan command is missing '${token}'"
      scan_ok=0
    fi
  done
  if [[ "${scan_ok}" -eq 1 ]]; then
    pass "scan command covers its platform digest with --severity HIGH,CRITICAL --exit-code 1 --ignore-unfixed"
  fi

  # An explicit platform is mandatory: provenance mode=max turns each pushed
  # digest into an index, and Trivy's default linux/amd64 resolution cannot
  # find a child in the arm64 index. The value must come from the scan's own
  # matrix entry, never a hardcoded runner platform.
  # shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
  if has "${SECURITY_JOB}" 'PLATFORM: ${{ matrix.platform }}' \
    && has "${SECURITY_JOB}" '--platform "${PLATFORM}"'; then
    pass "security scan passes its matrix platform explicitly to Trivy (--platform)"
  else
    fail "security scan must set PLATFORM: \${{ matrix.platform }} and pass '--platform \"\${PLATFORM}\"' to Trivy"
  fi

  if has "${SECURITY_JOB}" "refusing to pass an empty scan"; then
    pass "an empty digest set fails the scan instead of passing"
  else
    fail "security job must fail closed when no digests were downloaded"
  fi
fi

# --- 3. docker-build-push.yml: merge barrier -----------------------------
MERGE_JOB="$(job_block "${BUILD_PUSH}" merge)"
if [[ -z "${MERGE_JOB}" ]]; then
  fail "docker-build-push.yml has no 'merge' job"
else
  if needs_contains "${MERGE_JOB}" security && needs_contains "${MERGE_JOB}" build; then
    pass "merge needs the security scan (all-services barrier)"
  else
    fail "merge must need 'security' and 'build' so no tag is created before a clean scan"
  fi

  merge_if="$(grep -m1 -E '^    if:' <<<"${MERGE_JOB}" || true)"
  # A status function makes GitHub run the job even when a needed job was
  # skipped or failed, which would let an unscanned digest be tagged.
  if grep -qE '(^|[^A-Za-z_])(always|failure|cancelled|success)[[:space:]]*\(' <<<"${merge_if}"; then
    fail "merge condition must not use a status function (always/failure/cancelled/success): ${merge_if}"
  elif [[ "${merge_if}" == *inputs.push* ]]; then
    pass "merge still runs only on the publishing path (no status override)"
  else
    fail "merge condition must remain gated on inputs.push"
  fi
fi

# --- 4. no OIDC in the build/push workflow -------------------------------
if grep -qE '^[[:space:]]+id-token:[[:space:]]*write[[:space:]]*$' "${BUILD_PUSH}"; then
  fail "docker-build-push.yml must not request id-token: write"
else
  pass "docker-build-push.yml requests no id-token scope"
fi

# --- 5. callers ----------------------------------------------------------
# The effective job block that calls the reusable workflow.
docker_call_block() {
  local file="$1" id block
  while IFS= read -r id; do
    block="$(job_block "${file}" "${id}")"
    if has "${block}" "uses: ./.github/workflows/docker-build-push.yml"; then
      printf '%s\n' "${block}"
      return 0
    fi
  done < <(job_ids "${file}")
  return 1
}

# The effective job block that calls any reusable workflow by file name.
reusable_call_block() {
  local file="$1" workflow="$2" id block
  while IFS= read -r id; do
    block="$(job_block "${file}" "${id}")"
    if has "${block}" "uses: ./.github/workflows/${workflow}"; then
      printf '%s\n' "${block}"
      return 0
    fi
  done < <(job_ids "${file}")
  return 1
}

for caller in "${RELEASE}:release.yml" "${PROMOTE}:promote.yml" "${DOCKER_PUBLISH}:docker-publish.yml"; do
  file="${caller%%:*}"
  label="${caller#*:}"
  block="$(docker_call_block "${file}")"
  if [[ -z "${block}" ]]; then
    fail "${label} does not call docker-build-push.yml"
    continue
  fi
  if scalar_is "${block}" push true && scalar_is "${block}" scan true; then
    pass "${label} pushes and enables the scan barrier"
  else
    fail "${label} must pass both 'push: true' and 'scan: true'"
  fi
done

# The PR check path must stay a no-push, no-scan build: untrusted code is never
# pushed to the registry for scanning.
PR_BLOCK="$(docker_call_block "${DOCKER_BUILD}")"
if [[ -z "${PR_BLOCK}" ]]; then
  fail "docker-build.yml (PR path) does not call docker-build-push.yml"
else
  if scalar_is "${PR_BLOCK}" push false && ! scalar_is "${PR_BLOCK}" scan true; then
    pass "docker-build.yml (PR path) stays push: false with no scan"
  else
    fail "docker-build.yml (PR path) must remain push: false and must not pass scan: true"
  fi
fi

# --- 6. security.yml: Secret Scan job ------------------------------------
SECRET_JOB="$(job_block "${SECURITY}" secret-scan)"
if [[ -z "${SECRET_JOB}" ]]; then
  fail "security.yml has no 'secret-scan' job"
else
  if grep -qE '^    name: Secret Scan[[:space:]]*$' <<<"${SECRET_JOB}"; then
    pass "secret-scan job is named 'Secret Scan'"
  else
    fail "secret-scan job must be named 'Secret Scan'"
  fi
  if grep -qE '^    if:' <<<"${SECRET_JOB}"; then
    fail "Secret Scan must be unconditional (unexpected if: gate)"
  else
    pass "Secret Scan is unconditional (cannot be skipped by design)"
  fi

  gitleaks_version="$(grep -oE 'GITLEAKS_VERSION: [0-9]+\.[0-9]+\.[0-9]+' <<<"${SECRET_JOB}" | head -1 | awk '{print $2}')"
  if [[ -n "${gitleaks_version}" ]]; then
    pass "gitleaks version is pinned (${gitleaks_version})"
  else
    fail "gitleaks install must pin a full version (GITLEAKS_VERSION: x.y.z)"
  fi
  if grep -qE '^[[:space:]]+GITLEAKS_SHA256: [0-9a-f]{64}[[:space:]]*$' <<<"${SECRET_JOB}"; then
    pass "gitleaks install pins the release archive SHA-256"
  else
    fail "gitleaks install must pin GITLEAKS_SHA256 (64 hex chars)"
  fi
  if has "${SECRET_JOB}" "sha256sum -c -"; then
    pass "gitleaks archive is checksum verified before use"
  else
    fail "gitleaks install must verify the archive with sha256sum -c"
  fi
  if grep -qE 'curl[^|]*\|[[:space:]]*(sudo[[:space:]]+)?(sh|bash)([[:space:]"'\'']|$)' <<<"${SECRET_JOB}"; then
    fail "gitleaks install must not pipe a download into a shell"
  else
    pass "gitleaks install does not pipe a download into a shell"
  fi
  command="gitleaks dir --redact --no-banner --exit-code 1 --config .gitleaks.toml ."
  if has "${SECRET_JOB}" "${command}"; then
    pass "Secret Scan runs the fail-closed redacted tree scan"
  else
    fail "Secret Scan must run: ${command}"
  fi
fi

# --- 6b. security.yml: Image Security Policy job -------------------------
IMAGE_JOB="$(job_block "${SECURITY}" image-policy)"
if [[ -z "${IMAGE_JOB}" ]]; then
  fail "security.yml has no 'image-policy' job"
else
  if grep -qE '^    name: Image Security Policy[[:space:]]*$' <<<"${IMAGE_JOB}"; then
    pass "image-policy job is named 'Image Security Policy'"
  else
    fail "image-policy job must be named 'Image Security Policy'"
  fi
  if scalar_is "${IMAGE_JOB}" runs-on ubuntu-latest; then
    pass "image-policy job runs on ubuntu-latest"
  else
    fail "image-policy job must run on ubuntu-latest"
  fi
  if scalar_is "${IMAGE_JOB}" contents read; then
    pass "image-policy job is read-only (contents: read)"
  else
    fail "image-policy job must declare 'permissions: contents: read'"
  fi
  if has "${IMAGE_JOB}" "bash scripts/check-image-security-policy.sh"; then
    pass "image-policy job runs the static policy checker"
  else
    fail "image-policy job must run scripts/check-image-security-policy.sh"
  fi
  if has "${IMAGE_JOB}" "bash scripts/test-image-security-policy.sh"; then
    pass "image-policy job runs the policy mutation tests"
  else
    fail "image-policy job must run scripts/test-image-security-policy.sh"
  fi
  # The runtime proof is optional and is skipped without a binary; this job
  # must not download or install gitleaks itself.
  if has "${IMAGE_JOB}" "GITLEAKS_VERSION"; then
    fail "image-policy job must not install gitleaks (runtime proof is optional)"
  else
    pass "image-policy job installs no gitleaks (runtime proof stays optional)"
  fi
fi

# --- 7. security.yml: aggregate membership ------------------------------
AGG_JOB="$(job_block "${SECURITY}" security-complete)"
if [[ -z "${AGG_JOB}" ]]; then
  fail "security.yml has no 'security-complete' aggregate"
else
  if needs_contains "${AGG_JOB}" secret-scan; then
    pass "Security Complete needs the Secret Scan job"
  else
    fail "Security Complete must need 'secret-scan'"
  fi
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  if has "${AGG_JOB}" 'SECRET_SCAN_RESULT: ${{ needs.secret-scan.result }}'; then
    pass "Security Complete evaluates the Secret Scan result"
  else
    fail "Security Complete must pass SECRET_SCAN_RESULT to the aggregate"
  fi
  if grep -qE '^[[:space:]]+SECRET_SCAN_RESULT[[:space:]]*$' <<<"${AGG_JOB}"; then
    pass "Security Complete lists SECRET_SCAN_RESULT explicitly"
  else
    fail "Security Complete must list SECRET_SCAN_RESULT in the aggregate argument list"
  fi

  if needs_contains "${AGG_JOB}" image-policy; then
    pass "Security Complete needs the Image Security Policy job"
  else
    fail "Security Complete must need 'image-policy'"
  fi
  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  if has "${AGG_JOB}" 'IMAGE_POLICY_RESULT: ${{ needs.image-policy.result }}'; then
    pass "Security Complete evaluates the Image Security Policy result"
  else
    fail "Security Complete must pass IMAGE_POLICY_RESULT to the aggregate"
  fi
  if grep -qE '^[[:space:]]+IMAGE_POLICY_RESULT[[:space:]]*$' <<<"${AGG_JOB}"; then
    pass "Security Complete lists IMAGE_POLICY_RESULT explicitly"
  else
    fail "Security Complete must list IMAGE_POLICY_RESULT in the aggregate argument list"
  fi
fi

# --- 8. .gitleaks.toml ---------------------------------------------------
if grep -qE '^\[extend\][[:space:]]*$' "${GITLEAKS_CONFIG}" \
  && grep -qE '^[[:space:]]*useDefault[[:space:]]*=[[:space:]]*true[[:space:]]*$' "${GITLEAKS_CONFIG}"; then
  pass ".gitleaks.toml extends the default rule set"
else
  fail ".gitleaks.toml must extend the default rules ([extend] useDefault = true)"
fi

# Print a TOML list assignment (`key = [...]`), inline or block form, so both
# `paths = ['''backend/**''']` and a multi-line list are inspected. Only a
# standalone closing bracket ends a block: an entry may itself contain `]`
# (e.g. a character class), and stopping there would hide later entries.
toml_list_block() {
  awk -v key="$2" '
    function scrub(s) { sub(/[[:space:]]*#.*$/, "", s); return s }
    $0 ~ "^[[:space:]]*" key "[[:space:]]*=" {
      if (in_block) next
      print
      rest = $0
      sub(/^[^=]*=[[:space:]]*/, "", rest)
      rest = scrub(rest)
      if (rest ~ /^\[.*\][[:space:],]*$/) next
      in_block = 1
      next
    }
    in_block {
      print
      line = scrub($0)
      if (line ~ /^[[:space:]]*\][[:space:],]*$/) in_block = 0
    }
  ' "$1"
}

# Quoted entries in TOML list text, one per line, quotes stripped. Comment
# lines are ignored so a quoted example in a comment is not an entry.
toml_quoted_entries() {
  grep -vE '^[[:space:]]*#' \
    | grep -oE "'''[^']*'''|\"[^\"]*\"|'[^']*'" \
    | sed -E "s/^'''//; s/'''$//; s/^\"//; s/\"$//; s/^'//; s/'$//"
}

# Allowlisting by value is fine; allowlisting broad paths would blind the
# scanner for whole directories. `paths` may appear inline, in the global
# [allowlist] or in a [[rules.allowlists]] entry — all forms are inspected.
GITLEAKS_PATHS="$(toml_list_block "${GITLEAKS_CONFIG}" paths | toml_quoted_entries)"
broad_paths=""
while IFS= read -r entry; do
  [[ -z "${entry}" ]] && continue
  case "${entry}" in
    *'*'* | *'?'* | *'['* | *']'*)
      broad_paths+="${entry} "
      ;;
    *)
      if [[ "${entry}" != */* ]]; then
        broad_paths+="${entry} "
      fi
      ;;
  esac
done <<<"${GITLEAKS_PATHS}"
if [[ -z "${broad_paths}" ]]; then
  pass ".gitleaks.toml does not allowlist broad paths"
else
  fail ".gitleaks.toml allowlists broad path(s): ${broad_paths% }"
fi

# A value allowlist must name exact placeholders/fixtures, never an API-key
# shape: `rck_[0-9a-f]{16,}` would suppress every real RustChat key. This is
# checked on the raw non-comment line (up to the closing quote), so it cannot
# be hidden by a list-parsing quirk and cannot be fooled by a comment.
broad_values="$(awk '
  BEGIN { SQ = sprintf("%c", 39) }
  {
    if ($0 ~ /^[[:space:]]*#/) next
    i = index($0, "rck_")
    if (i == 0) next
    rest = substr($0, i + 4)
    q = index(rest, SQ)
    if (q > 0) rest = substr(rest, 1, q - 1)
    if (rest ~ /[][{}+*?|().]/) print
  }
' "${GITLEAKS_CONFIG}")"
if [[ -z "${broad_values}" ]]; then
  pass ".gitleaks.toml uses exact API-key fixtures, not a broad rck_ pattern"
else
  fail ".gitleaks.toml allowlists a broad API-key value pattern: ${broad_values% }"
fi

# --- 9. docker-build-push.yml: staging index and deferred tags (E5-T2b) ---
DEFER_INPUT="$(input_block "${BUILD_PUSH}" defer_tags)"
if [[ -z "${DEFER_INPUT}" ]]; then
  fail "docker-build-push.yml has no workflow_call 'defer_tags' input"
else
  if has "${DEFER_INPUT}" "type: boolean" && scalar_is "${DEFER_INPUT}" default false; then
    pass "defer_tags is a boolean input defaulting to false (explicit opt-in per caller)"
  else
    fail "defer_tags must declare 'type: boolean' and default to false"
  fi
fi

# shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
if has "${MERGE_JOB}" 'staging-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.service }}' \
  && has "${MERGE_JOB}" 'name: staging-ref-${{ matrix.service }}' \
  && has "${MERGE_JOB}" 'ref=%s' \
  && has "${MERGE_JOB}" 'digest=%s'; then
  pass "merge publishes an immutable run-scoped staging tag and uploads the ref + index digest"
else
  fail "merge must stage the index as 'staging-<run-id>-<attempt>-<service>' and upload 'staging-ref-<service>' with ref and digest"
fi

# shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
if has "${MERGE_JOB}" 'if: ${{ !inputs.defer_tags }}' \
  && has "${MERGE_JOB}" 'docker buildx imagetools create'; then
  pass "merge applies the caller's tags only when defer_tags is false"
else
  fail "merge must apply inputs.tags only in a step gated on '!inputs.defer_tags'"
fi

BUILD_JOB="$(job_block "${BUILD_PUSH}" build)"
if scalar_is "${BUILD_JOB}" provenance mode=max; then
  pass "platform builds attach provenance: mode=max"
else
  fail "build job must set 'provenance: mode=max' on the publishing build"
fi

# --- 10. docker-sign.yml: sign the index, then tag it (E5-T2b) -----------
SIGN_JOB="$(job_block "${DOCKER_SIGN}" sign)"
SIGN_TAGS_INPUT="$(input_block "${DOCKER_SIGN}" tags)"
if [[ -n "${SIGN_JOB}" && -n "${SIGN_TAGS_INPUT}" ]] \
  && has "${SIGN_TAGS_INPUT}" "type: string" \
  && has "${SIGN_TAGS_INPUT}" "required: true"; then
  pass "docker-sign.yml is a reusable workflow with a required string 'tags' input"
else
  fail "docker-sign.yml must define a 'sign' job and a required string workflow_call 'tags' input"
fi

if scalar_is "${SIGN_JOB}" contents read \
  && scalar_is "${SIGN_JOB}" packages write \
  && scalar_is "${SIGN_JOB}" id-token write; then
  pass "sign job requests contents: read, packages: write and id-token: write"
else
  fail "sign job must request contents: read, packages: write and id-token: write (keyless signing)"
fi
if scalar_is "${SIGN_JOB}" contents write; then
  fail "sign job must not request contents: write"
else
  pass "sign job never requests repository write access"
fi

# Pinned, checksum-verified toolchain (no unpinned installers, no curl | sh).
# The version/checksum pins live in the workflow-level env so the same values
# are available to any future signing job; the installer runs in `sign`.
SIGN_FILE_CLEAN="$(strip_comments <"${DOCKER_SIGN}")"
pins_ok=1
for pin in 'TRIVY_VERSION: ' 'CRANE_VERSION: ' 'SYFT_VERSION: ' 'COSIGN_VERSION: ' \
    'TRIVY_SHA256: ' 'CRANE_SHA256: ' 'SYFT_SHA256: ' 'COSIGN_SHA256: '; do
  if ! has "${SIGN_FILE_CLEAN}" "${pin}"; then
    fail "docker-sign.yml is missing the pinned tool input '${pin%%: }'"
    pins_ok=0
  fi
done
if [[ "${pins_ok}" -eq 1 ]] && has "${SIGN_JOB}" "sha256sum -c -"; then
  pass "crane, syft, cosign and Trivy are version- and checksum-pinned"
else
  fail "docker-sign.yml must pin every tool version and verify its checksum (sha256sum -c)"
fi
if grep -qE 'curl[^|]*\|[[:space:]]*(sudo[[:space:]]+)?(sh|bash)([[:space:]"'\'']|$)' <<<"${SIGN_JOB}"; then
  fail "docker-sign.yml must not pipe a download into a shell"
else
  pass "docker-sign.yml does not pipe any download into a shell"
fi

scan_ok=1
for token in "trivy image" "--severity HIGH,CRITICAL" "--exit-code 1" "--ignore-unfixed" "--platform"; do
  if ! has "${SIGN_JOB}" "${token}"; then
    fail "signing-time scan is missing '${token}'"
    scan_ok=0
  fi
done
if [[ "${scan_ok}" -eq 1 ]]; then
  pass "signing-time scan covers every index platform with the Trivy HIGH/CRITICAL gate"
fi

if has "${SIGN_JOB}" "syft scan" && has "${SIGN_JOB}" "spdx-json" \
  && has "${SIGN_JOB}" "--platform linux/amd64"; then
  pass "SPDX SBOM is generated with syft from the documented linux/amd64 variant"
else
  fail "docker-sign.yml must generate an SPDX JSON SBOM with syft (--platform linux/amd64)"
fi

# The signed identity must be the digest, never a mutable tag.
# shellcheck disable=SC2016  # Literal shell variable, not shell expansion.
if has "${SIGN_JOB}" 'cosign sign --yes' && has "${SIGN_JOB}" 'image="${repo}@${digest}"'; then
  pass "cosign signs the resolved index digest (repo@sha256:<digest>), not a tag"
else
  fail "docker-sign.yml must sign the index digest (image=\"\${repo}@\${digest}\")"
fi

attest_ok=1
for token in "cosign attest --yes" "--type spdxjson" "--type slsaprovenance" \
    'GITHUB_SHA' 'buildInvocationId'; do
  if ! has "${SIGN_JOB}" "${token}"; then
    fail "attestation step is missing '${token}'"
    attest_ok=0
  fi
done
if [[ "${attest_ok}" -eq 1 ]]; then
  pass "SPDX and SLSA provenance attestations are signed, with a predicate built from the GitHub context"
fi

# OIDC pinning for both the staging ref and the final tags.
verify_ok=1
for token in "cosign verify" "cosign verify-attestation" \
    "--certificate-oidc-issuer" "--certificate-identity-regexp" "docker-sign"; do
  if ! has "${SIGN_JOB}" "${token}"; then
    fail "signature verification is missing '${token}'"
    verify_ok=0
  fi
done
if ! has "${SIGN_FILE_CLEAN}" "https://token.actions.githubusercontent.com"; then
  fail "signature verification is missing the GitHub OIDC issuer pin"
  verify_ok=0
fi
if [[ "${verify_ok}" -eq 1 ]]; then
  pass "signature and attestations are verified against the GitHub OIDC issuer and signing-workflow identity"
fi

# Tags may only be applied after every requested service signed: the tag step
# is a separate step, and its exact `if ! grep -qxF -- "$service"
# "${EVIDENCE_DIR}/signed-services.txt"` guard re-checks the marker. Assert the
# real condition (anchored), not the neighbouring diagnostic text: replacing the
# condition with `if false` must fail this check.
sign_line="$(grep -nF -- 'cosign sign --yes' <<<"${SIGN_JOB}" | head -1 | cut -d: -f1)"
tag_step_line="$(grep -nF -- '- name: Apply tags to the signed digests' <<<"${SIGN_JOB}" | head -1 | cut -d: -f1)"
tag_line="$(grep -nF -- 'crane tag' <<<"${SIGN_JOB}" | head -1 | cut -d: -f1)"
# shellcheck disable=SC2016  # Literal shell/workflow variables, not shell expansion.
signed_guard_re='^[[:space:]]+if ! grep -qxF -- "\$service" "\$\{EVIDENCE_DIR\}/signed-services\.txt"; then[[:space:]]*$'
guard_line="$(grep -nE "${signed_guard_re}" <<<"${SIGN_JOB}" | head -1 | cut -d: -f1)"
if [[ -n "${sign_line}" && -n "${tag_step_line}" && -n "${guard_line}" && -n "${tag_line}" ]] \
  && [[ "${tag_step_line}" -gt "${sign_line}" ]] \
  && [[ "${guard_line}" -gt "${tag_step_line}" ]] \
  && [[ "${tag_line}" -gt "${guard_line}" ]] \
  && has "${SIGN_JOB}" 'refusing to apply any tag' \
  && ! has "${SIGN_JOB}" 'continue-on-error'; then
  pass "tags are applied only after every service signed (exact signed-services guard in the tag step, no continue-on-error)"
else
  fail "tag application must contain the exact 'if ! grep -qxF -- \"\$service\" \"\${EVIDENCE_DIR}/signed-services.txt\"' guard in its own step, after signing and before crane tag"
fi

# shellcheck disable=SC2016  # Literal shell variables, not shell expansion.
if has "${SIGN_JOB}" 'crane digest' && has "${SIGN_JOB}" 'not the signed index' \
  && has "${SIGN_JOB}" '"${repo}:${tag}"'; then
  pass "each final tag must resolve to the signed digest and re-verify signature and attestations"
else
  fail "tag application must assert crane digest equality and re-run cosign verify on each final tag"
fi

if has "${SIGN_JOB}" "image-security-"; then
  pass "SBOMs, digests and verification logs are uploaded as image-security-* artifacts"
else
  fail "docker-sign.yml must upload its evidence as image-security-* artifacts"
fi

# --- 11. release.yml: signing owns the tags ------------------------------
SIGN_CALL="$(job_block "${RELEASE}" image-sign)"
if has "${SIGN_CALL}" "uses: ./.github/workflows/docker-sign.yml" \
  && needs_contains "${SIGN_CALL}" docker-release \
  && grep -qE '^      tags:[[:space:]]*\|' <<<"${SIGN_CALL}"; then
  pass "release.yml image-sign calls docker-sign.yml after docker-release with a literal tag block"
else
  fail "release.yml must have an image-sign job that needs docker-release and passes the tag block to docker-sign.yml"
fi

REL_RELEASE_JOB="$(job_block "${RELEASE}" docker-release)"
if scalar_is "${REL_RELEASE_JOB}" scan true \
  && scalar_is "${REL_RELEASE_JOB}" defer_tags true \
  && ! grep -qE '^      tags:' <<<"${REL_RELEASE_JOB}"; then
  pass "release docker-release scans and defers every tag to image-sign"
else
  fail "release docker-release must pass scan: true + defer_tags: true and define no tags"
fi

REL_EVIDENCE_JOB="$(job_block "${RELEASE}" image-evidence)"
REL_FINAL_JOB="$(job_block "${RELEASE}" release)"
if needs_contains "${REL_EVIDENCE_JOB}" image-sign \
  && needs_contains "${REL_FINAL_JOB}" image-evidence; then
  pass "release image-evidence needs image-sign and the GitHub Release needs image-evidence"
else
  fail "image-evidence must need image-sign, and the release job must need image-evidence"
fi

if scalar_is "${SIGN_CALL}" id-token write && scalar_is "${SIGN_CALL}" packages write; then
  pass "release image-sign grants id-token: write and packages: write to the signing workflow"
else
  fail "release image-sign must grant id-token: write and packages: write"
fi

# --- 12. release-dry-run.yml: signed, alias-free rehearsal ---------------
DRYRUN_CLEAN="$(strip_comments <"${RELEASE_DRY_RUN}")"
if grep -qE '^  workflow_dispatch:[[:space:]]*$' <<<"${DRYRUN_CLEAN}" \
  && ! grep -qE '^  (push|pull_request|pull_request_target):' <<<"${DRYRUN_CLEAN}"; then
  pass "release-dry-run.yml is workflow_dispatch-only (it builds github.sha)"
else
  fail "release-dry-run.yml must be manual (workflow_dispatch) only"
fi

DRYRUN_BUILD_BLOCK="$(reusable_call_block "${RELEASE_DRY_RUN}" docker-build-push.yml)"
if [[ -n "${DRYRUN_BUILD_BLOCK}" ]] \
  && scalar_is "${DRYRUN_BUILD_BLOCK}" push true \
  && scalar_is "${DRYRUN_BUILD_BLOCK}" scan true \
  && scalar_is "${DRYRUN_BUILD_BLOCK}" defer_tags true; then
  pass "dry-run builds with push + scan and defers every tag"
else
  fail "dry-run must call docker-build-push.yml with push: true, scan: true and defer_tags: true"
fi

DRYRUN_SIGN_BLOCK="$(reusable_call_block "${RELEASE_DRY_RUN}" docker-sign.yml)"
# shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
if [[ -n "${DRYRUN_SIGN_BLOCK}" ]] \
  && has "${DRYRUN_SIGN_BLOCK}" 'type=raw,value=dryrun-${{ github.run_id }}-${{ github.run_attempt }}' \
  && needs_contains "${DRYRUN_SIGN_BLOCK}" build \
  && scalar_is "${DRYRUN_SIGN_BLOCK}" id-token write; then
  pass "dry-run signs after the build with exactly one immutable dryrun-<run>-<attempt> tag"
else
  fail "dry-run must call docker-sign.yml after the build with the dryrun-<run>-<attempt> tag and id-token: write"
fi

if ! has "${DRYRUN_CLEAN}" "action-gh-release" \
  && ! grep -qE '^[[:space:]]+contents:[[:space:]]*write' <<<"${DRYRUN_CLEAN}" \
  && ! has "${DRYRUN_CLEAN}" "type=raw,value=latest" \
  && ! has "${DRYRUN_CLEAN}" '{{major}}'; then
  pass "dry-run cannot create a GitHub Release, move an alias or write repository contents"
else
  fail "dry-run must never create a GitHub Release, move an alias or request contents: write"
fi

DRYRUN_EVIDENCE_JOB="$(job_block "${RELEASE_DRY_RUN}" evidence)"
if has "${DRYRUN_EVIDENCE_JOB}" "scripts/record-image-digests.sh" \
  && has "${DRYRUN_EVIDENCE_JOB}" "signing/digest-" \
  && has "${DRYRUN_EVIDENCE_JOB}" "verify-final-signature-"; then
  pass "dry-run records digests and proves the tag resolves to the signed index"
else
  fail "dry-run evidence job must record digests and verify the signed index/verification logs"
fi

# --- 13. backfill source SHA + release evidence binding ------------------
# A manual backfill must build the requested commit, not whatever the caller's
# workflow ref happens to be. The input is validated before any build job and
# feeds both the checkout ref and VCS_REF; promote.yml supplies the resolved
# target SHA while the tag/dispatch callers keep relying on github.sha.
SOURCE_INPUT="$(input_block "${BUILD_PUSH}" source_sha)"
if [[ -n "${SOURCE_INPUT}" ]] \
  && has "${SOURCE_INPUT}" "type: string" \
  && scalar_is "${SOURCE_INPUT}" default "''"; then
  pass "docker-build-push.yml exposes an empty-by-default string 'source_sha' input"
else
  fail "docker-build-push.yml must define a string workflow_call 'source_sha' input defaulting to ''"
fi

# shellcheck disable=SC2016  # Literal shell/workflow expressions, not shell expansion.
if has "${PREPARE_JOB}" 'SOURCE_SHA: ${{ inputs.source_sha }}' \
  && has "${PREPARE_JOB}" 'COMMIT_SHA: ${{ github.sha }}' \
  && has "${PREPARE_JOB}" '^[0-9a-f]{40}$' \
  && has "${PREPARE_JOB}" 'resolved="${SOURCE_SHA:-$COMMIT_SHA}"'; then
  pass "prepare validates a requested source SHA as a full 40-character commit SHA"
else
  fail "prepare must validate source_sha (^[0-9a-f]{40}\$) and resolve empty to github.sha"
fi

# shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
if has "${BUILD_JOB}" 'ref: ${{ inputs.source_sha || github.sha }}'; then
  pass "build checks out the requested source SHA (empty falls back to github.sha)"
else
  fail "build checkout must use 'ref: \${{ inputs.source_sha || github.sha }}'"
fi
vcs_ref_count="$(grep -cF 'VCS_REF=${{ inputs.source_sha || github.sha }}' <<<"${BUILD_JOB}" || true)"
if [[ "${vcs_ref_count}" -eq 2 ]]; then
  pass "both build steps label the image with the requested source SHA"
else
  fail "both build steps must set VCS_REF=\${{ inputs.source_sha || github.sha }} (found ${vcs_ref_count})"
fi

PROMOTE_CALL="$(docker_call_block "${PROMOTE}")"
# shellcheck disable=SC2016  # Literal workflow expressions, not shell expansion.
if has "${PROMOTE_CALL}" 'source_sha: ${{ needs.gate.outputs.sha }}' \
  && has "${PROMOTE_CALL}" 'expected_main_sha: ${{ needs.gate.outputs.expected_main_sha }}'; then
  pass "promote builds the gate-resolved SHA while keeping the tip check input"
else
  fail "promote must pass 'source_sha: \${{ needs.gate.outputs.sha }}' and keep expected_main_sha"
fi

# release.yml and release-dry-run.yml already build the tagged/dispatched
# commit via github.sha; an explicit source_sha there would be redundant and
# could point the build away from the released ref.
for ref_caller in "${RELEASE}:release.yml" "${RELEASE_DRY_RUN}:release-dry-run.yml"; do
  ref_file="${ref_caller%%:*}"
  ref_label="${ref_caller#*:}"
  if has "$(strip_comments <"${ref_file}")" "source_sha"; then
    fail "${ref_label} must not pass source_sha (github.sha is the tagged/dispatched commit)"
  else
    pass "${ref_label} keeps building github.sha (no source_sha override)"
  fi
done

# shellcheck disable=SC2016  # Literal shell/workflow expressions, not shell expansion.
if has "${REL_EVIDENCE_JOB}" 'signing/digest-' \
  && has "${REL_EVIDENCE_JOB}" 'version tag ${VERSION}: ${IMAGE_PREFIX}-${service}@${signed}' \
  && has "${REL_EVIDENCE_JOB}" 'signing/verify-final-signature-'; then
  pass "release evidence is bound to the signed digests and final-tag verification logs"
else
  fail "release image-evidence must require signing/digest-<service>.txt, compare the final tag digest and require the final-signature log"
fi

verify_line="$(grep -nF -- 'Verify recorded digests match the signed indexes' <<<"${REL_EVIDENCE_JOB}" | head -1 | cut -d: -f1)"
upload_line="$(grep -nF -- '- name: Upload image evidence' <<<"${REL_EVIDENCE_JOB}" | head -1 | cut -d: -f1)"
if [[ -n "${verify_line}" && -n "${upload_line}" && "${verify_line}" -lt "${upload_line}" ]]; then
  pass "release evidence digest binding fails before the evidence is uploaded"
else
  fail "image-evidence must verify the signed digests before uploading evidence"
fi

echo ""
echo "image-security policy: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
