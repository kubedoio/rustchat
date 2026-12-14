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
RELEASE="${WORKFLOW_DIR}/release.yml"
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
for file in "${BUILD_PUSH}" "${RELEASE}" "${PROMOTE}" "${DOCKER_PUBLISH}" \
    "${DOCKER_BUILD}" "${SECURITY}" "${GITLEAKS_CONFIG}"; do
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

  missing_services=""
  job_services="$(grep -oE '^[[:space:]]*- service: [A-Za-z0-9_-]+$' <<<"${SECURITY_JOB}" \
    | sed -E 's/.*service:[[:space:]]*//' | LC_ALL=C sort)"
  for svc in "${SERVICES[@]}"; do
    if ! grep -qxF -- "${svc}" <<<"${job_services}"; then
      missing_services+="${svc} "
    fi
  done
  if [[ -z "${missing_services}" && "$(wc -l <<<"${job_services}")" -eq "${#SERVICES[@]}" ]]; then
    pass "security matrix covers exactly the three built services"
  else
    fail "security matrix must cover backend, frontend and push-proxy (missing/extra: ${missing_services:-unexpected entry})"
  fi

  # The build matrix service names must be the same set (single source of
  # service naming: prepare's jq matrix).
  PREPARE_JOB="$(job_block "${BUILD_PUSH}" prepare)"
  build_services="$(grep -oE '\{service: "[A-Za-z0-9_-]+"' <<<"${PREPARE_JOB}" \
    | sed -E 's/.*"([A-Za-z0-9_-]+)"/\1/' | LC_ALL=C sort)"
  if [[ "${build_services}" == "${job_services}" ]]; then
    pass "security matrix service names match the build matrix"
  else
    fail "security matrix services (${job_services//$'\n'/,}) differ from the build matrix (${build_services//$'\n'/,})"
  fi

  # shellcheck disable=SC2016  # Literal workflow expression, not shell expansion.
  if has "${SECURITY_JOB}" 'pattern: digests-${{ matrix.service }}-*'; then
    pass "security job downloads the per-service digest artifacts"
  else
    fail "security job must download 'digests-\${{ matrix.service }}-*' artifacts"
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

  # Scan invocation: every platform digest, HIGH/CRITICAL, fail closed,
  # fixed vulnerabilities only. Matched against the effective (comment-stripped)
  # block, so a commented-out flag cannot satisfy the check.
  scan_ok=1
  for token in "trivy image" "--severity HIGH,CRITICAL" "--exit-code 1" "--ignore-unfixed" '@sha256:'; do
    if ! has "${SECURITY_JOB}" "${token}"; then
      fail "scan command is missing '${token}'"
      scan_ok=0
    fi
  done
  if [[ "${scan_ok}" -eq 1 ]]; then
    pass "scan command covers every digest with --severity HIGH,CRITICAL --exit-code 1 --ignore-unfixed"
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

echo ""
echo "image-security policy: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
