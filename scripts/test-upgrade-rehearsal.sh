#!/usr/bin/env bash
set -uo pipefail

# Database-free static and fail-closed tests for scripts/upgrade-rehearsal.sh
# (E5-T4).
#
# The real rehearsal needs Docker, published images and a database. These tests
# prove the parts that can be checked anywhere:
#   - semantic-version, port, integer and downtime validation;
#   - the downtime budget comparison;
#   - fail-closed behaviour at each stage with stubbed docker/curl/psql.
#
# Every command the rehearsal shells out to is provided by a temporary PATH;
# no Docker daemon, network, or database is used, and nothing on the host is
# modified.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REAL="${SCRIPT_DIR}/upgrade-rehearsal.sh"
EXPECTED_MIGRATIONS="$(find "${SCRIPT_DIR}/../backend/migrations" -maxdepth 1 -type f -name '[0-9]*_*.sql' | wc -l | tr -d ' ')"

PASS=0
FAIL=0
CASE=0

ok() { echo "PASS: $1"; PASS=$((PASS + 1)); }
bad() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT
BASH_BIN="$(command -v bash)"

if [[ ! -f "${REAL}" ]]; then
  echo "missing ${REAL}" >&2
  exit 1
fi

# A PATH containing the core utilities the script uses, but deliberately no
# docker/curl/psql. Individual cases add only the stubs they intend to allow.
CORE="${TMP}/core-bin"
mkdir -p "${CORE}"
for cmd in awk cat cp date dirname find grep head ls mkdir mktemp mv od rm sed sleep sort tail tr wc; do
  real_cmd="$(command -v "${cmd}")" || {
    echo "test harness requires ${cmd} on PATH" >&2
    exit 1
  }
  ln -s "${real_cmd}" "${CORE}/${cmd}"
done

make_docker_stub() {
  local dir="$1"
  cat >"${dir}/docker" <<'EOF'
#!/bin/bash
if [[ -n "${STUB_DOCKER_LOG:-}" ]]; then printf 'docker %s\n' "$*" >>"${STUB_DOCKER_LOG}"; fi
if [[ "${1:-}" == "compose" && "${2:-}" == "version" ]]; then exit "${STUB_COMPOSE_EXIT:-0}"; fi
if [[ "${1:-}" == "pull" ]]; then
  if [[ -n "${STUB_PULL_FAIL_MATCH:-}" && "${2:-}" == *"${STUB_PULL_FAIL_MATCH}"* ]]; then
    exit "${STUB_PULL_EXIT:-1}"
  fi
  exit 0
fi
if [[ "${1:-}" == "image" && "${2:-}" == "inspect" ]]; then exit "${STUB_INSPECT_EXIT:-0}"; fi
if [[ "$*" == *"pg_dump"* ]]; then printf 'stub-dump\n'; exit "${STUB_PG_DUMP_EXIT:-0}"; fi
if [[ "$*" == *"pg_isready"* ]]; then exit "${STUB_PG_READY_EXIT:-0}"; fi
if [[ "$*" == *"redis-cli"* ]]; then exit "${STUB_REDIS_READY_EXIT:-0}"; fi
if [[ "$*" == *"pg_restore"* ]]; then cat >/dev/null 2>&1 || true; exit "${STUB_PG_RESTORE_EXIT:-0}"; fi
if [[ "$*" == *"psql"* ]]; then exit "${STUB_DOCKER_PSQL_EXIT:-0}"; fi
exit 0
EOF
  chmod +x "${dir}/docker"
}

make_psql_stub() {
  local dir="$1"
  cat >"${dir}/psql" <<'EOF'
#!/bin/bash
if [[ -n "${STUB_PSQL_LOG:-}" ]]; then printf 'psql %s\n' "$*" >>"${STUB_PSQL_LOG}"; fi
query=""
previous=""
for arg in "$@"; do
  if [[ "${previous}" == "-tAc" ]]; then query="${arg}"; fi
  previous="${arg}"
done
if [[ -z "${query}" ]]; then
  cat >/dev/null 2>&1 || true
  exit "${STUB_PSQL_EXIT:-0}"
fi
case "${query}" in
  *"_sqlx_migrations"*)
    printf '%s\n' "${STUB_MIGRATION_STATE:-96|0}"
    ;;
  *"upgrade-rehearsal.test"*)
    if [[ -n "${STUB_SEED_SEQUENCE:-}" ]]; then
      state_file="${STUB_STATE_DIR:-/tmp}/seed-calls"
      count=0
      if [[ -f "${state_file}" ]]; then count="$(cat "${state_file}")"; fi
      count=$((count + 1))
      printf '%s\n' "${count}" >"${state_file}"
      case "${count}" in
        1) printf '%s\n' "${STUB_SEED_BASE:-2|1|2}" ;;
        2) printf '%s\n' "${STUB_SEED_TARGET:-2|1|2}" ;;
        *) printf '%s\n' "${STUB_SEED_ROLLBACK:-2|1|2}" ;;
      esac
    else
      printf '%s\n' "${STUB_SEED_COUNTS:-2|1|2}"
    fi
    ;;
  *)
    printf '0\n'
    ;;
esac
exit "${STUB_PSQL_QUERY_EXIT:-0}"
EOF
  chmod +x "${dir}/psql"
}

make_curl_stub() {
  local dir="$1"
  cat >"${dir}/curl" <<'EOF'
#!/bin/bash
if [[ -n "${STUB_CURL_LOG:-}" ]]; then printf 'curl %s\n' "$*" >>"${STUB_CURL_LOG}"; fi
if [[ "$*" == *"/health"* && "$*" != *"/api/v1/"* ]]; then
  exit "${STUB_CURL_HEALTH_EXIT:-0}"
fi
body="${STUB_CURL_BODY-}"
if [[ -z "${body}" ]]; then body='{"status":"ok","version":"0.5.1","uptime_seconds":1}'; fi
printf '%s\n' "${body}"
exit "${STUB_CURL_EXIT:-0}"
EOF
  chmod +x "${dir}/curl"
}

make_stub_dir() {
  local name="$1" with_docker="$2" with_curl="$3" with_psql="$4"
  local dir="${TMP}/stubs-${name}"
  mkdir -p "${dir}"
  [[ "${with_docker}" == "1" ]] && make_docker_stub "${dir}"
  [[ "${with_curl}" == "1" ]] && make_curl_stub "${dir}"
  [[ "${with_psql}" == "1" ]] && make_psql_stub "${dir}"
  printf '%s\n' "${dir}"
}

ALL_STUBS="$(make_stub_dir all 1 1 1)"
NO_DOCKER="$(make_stub_dir no-docker 0 1 1)"
NO_CURL="$(make_stub_dir no-curl 1 0 1)"
NO_PSQL="$(make_stub_dir no-psql 1 1 0)"

# run_case <expected-exit> <description> <stub-dir> [env assignments...] [-- script args...]
run_case() {
  local expected="$1" desc="$2" stubdir="$3"
  shift 3
  local -a env_assignments=() script_args=()
  local seen_separator=0 item
  for item in "$@"; do
    if [[ "${item}" == "--" ]]; then
      seen_separator=1
      continue
    fi
    if ((seen_separator == 1)); then
      script_args+=("${item}")
    else
      env_assignments+=("${item}")
    fi
  done
  CASE=$((CASE + 1))
  local work="${TMP}/work-${CASE}"
  mkdir -p "${work}"
  local output rc=0
  output="$(env PATH="${stubdir}:${CORE}" \
    RUSTCHAT_UPGRADE_WORKDIR="${work}" \
    RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS=2 \
    RUSTCHAT_UPGRADE_READY_POLL_SECONDS=0 \
    STUB_STATE_DIR="${work}" \
    "STUB_MIGRATION_STATE=${EXPECTED_MIGRATIONS}|0" \
    STUB_SEED_COUNTS="2|1|2" \
    "${env_assignments[@]}" "${BASH_BIN}" "${REAL}" "${script_args[@]}" 2>&1)" || rc=$?
  LAST_OUTPUT="${output}"
  LAST_WORK="${work}"
  if [[ "${rc}" -eq "${expected}" ]]; then
    ok "${desc}"
  else
    bad "${desc} (expected exit ${expected}, got ${rc})"
    while IFS= read -r line; do
      printf '  %s\n' "${line}" >&2
    done <<<"${output}"
  fi
}

# expect_output <fixed-string> <description>
expect_output() {
  if grep -Fq "$1" <<<"${LAST_OUTPUT}"; then
    ok "$2"
  else
    bad "$2"
  fi
}

# ---------- Unit-level validation (sourced, no main) ----------

sourced() {
  # shellcheck disable=SC2016 # The sourced snippet expands "$1"/"$@" itself.
  "${BASH_BIN}" -c 'set -euo pipefail; source "$1"; shift; "$@"' _ "${REAL}" "$@"
}

# check_image_refs <description> <expected-base> <expected-target> [env...]
check_image_refs() {
  local desc="$1" expected_base="$2" expected_target="$3"
  shift 3
  local refs base target
  # shellcheck disable=SC2016 # The sourced snippet expands "${BASE_IMAGE}" itself.
  refs="$(env -u RUSTCHAT_UPGRADE_BASE_IMAGE -u RUSTCHAT_UPGRADE_TARGET_IMAGE \
    -u RUSTCHAT_IMAGE_PREFIX -u RUSTCHAT_VERSION "$@" "${BASH_BIN}" -c \
    'source "$1"; printf "%s\n%s\n" "${BASE_IMAGE}" "${TARGET_IMAGE}"' _ "${REAL}")" \
    || { bad "${desc} (sourcing failed)"; return; }
  base="$(sed -n '1p' <<<"${refs}")"
  target="$(sed -n '2p' <<<"${refs}")"
  if [[ "${base}" == "${expected_base}" && "${target}" == "${expected_target}" ]]; then
    ok "${desc}"
  else
    bad "${desc} (got base='${base}' target='${target}')"
  fi
}

if sourced validate_version "VERSION" "0.5.1"; then
  ok "version parsing accepts 0.5.1"
else
  bad "version parsing accepts 0.5.1"
fi
if sourced validate_version "VERSION" "0.6.0-rc.1"; then
  ok "version parsing accepts a prerelease"
else
  bad "version parsing accepts a prerelease"
fi
if sourced validate_version "VERSION" "latest"; then
  bad "version parsing rejects 'latest'"
else
  ok "version parsing rejects 'latest'"
fi
if sourced validate_version "VERSION" "0.5"; then
  bad "version parsing rejects an incomplete version"
else
  ok "version parsing rejects an incomplete version"
fi

if sourced validate_port "PORT" "8080"; then
  ok "port validation accepts 8080"
else
  bad "port validation accepts 8080"
fi
if sourced validate_port "PORT" "70000"; then
  bad "port validation rejects 70000"
else
  ok "port validation rejects 70000"
fi
if sourced validate_port "PORT" "0"; then
  bad "port validation rejects 0"
else
  ok "port validation rejects 0"
fi

if sourced is_downtime_within_limit 90 120; then
  ok "downtime 90s is within a 120s budget"
else
  bad "downtime 90s is within a 120s budget"
fi
if sourced is_downtime_within_limit 120 120; then
  ok "downtime equal to the budget passes"
else
  bad "downtime equal to the budget passes"
fi
if sourced is_downtime_within_limit 121 120; then
  bad "downtime 121s exceeds a 120s budget"
else
  ok "downtime 121s exceeds a 120s budget"
fi

# ---------- Base and target image resolution ----------

DEFAULT_TARGET="ghcr.io/kubedoio/rustchat-backend:$(tr -d '[:space:]' <"${SCRIPT_DIR}/../VERSION")"
check_image_refs "default image refs use the published prefix" \
  "ghcr.io/kubedoio/rustchat-backend:0.5.1" "${DEFAULT_TARGET}"
check_image_refs "a custom prefix derives both image refs" \
  "example.test/rustchat-backend:0.5.1" "example.test/rustchat-backend:9.9.9" \
  RUSTCHAT_IMAGE_PREFIX=example.test/rustchat RUSTCHAT_VERSION=9.9.9
check_image_refs "explicit base and target image refs are honoured" \
  "ghcr.io/kubedoio/rustchat-backend:0.5.1" "upgrade-rehearsal-backend:0.0.0-head" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head
check_image_refs "CI overlays the published base while tagging the local target" \
  "ghcr.io/kubedoio/rustchat-backend:0.5.1" "upgrade-rehearsal-backend:0.0.0-head" \
  RUSTCHAT_IMAGE_PREFIX=upgrade-rehearsal RUSTCHAT_VERSION=0.0.0-head \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head

for workflow in ci.yml nightly.yml; do
  workflow_path="${SCRIPT_DIR}/../.github/workflows/${workflow}"
  if grep -Fq "RUSTCHAT_UPGRADE_BASE_IMAGE: ghcr.io/kubedoio/rustchat-backend:0.5.1" "${workflow_path}" \
    && grep -Fq "RUSTCHAT_UPGRADE_TARGET_IMAGE: upgrade-rehearsal-backend:0.0.0-head" "${workflow_path}"; then
    ok "${workflow} pins the published base and the locally built target"
  else
    bad "${workflow} pins the published base and the locally built target"
  fi
done

# ---------- A complete stub-backed rehearsal ----------

CLEAN_DOCKER_LOG="${TMP}/clean-docker.log"
rm -f "${CLEAN_DOCKER_LOG}"
run_case 0 "clean stub-backed rehearsal upgrades and rolls back" "${ALL_STUBS}" \
  STUB_SEED_SEQUENCE=1 "STUB_MIGRATION_STATE=${EXPECTED_MIGRATIONS}|0" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head \
  STUB_DOCKER_LOG="${CLEAN_DOCKER_LOG}"
if grep -q "result: PASS" "${LAST_WORK}/summary.txt" 2>/dev/null; then
  ok "clean rehearsal writes a PASS summary"
else
  bad "clean rehearsal writes a PASS summary"
fi
if grep -q "measured_downtime_seconds:" "${LAST_WORK}/summary.txt" 2>/dev/null; then
  ok "clean rehearsal records measured downtime"
else
  bad "clean rehearsal records measured downtime"
fi
if [[ -s "${LAST_WORK}/pre-upgrade.dump" ]]; then
  ok "clean rehearsal takes a pre-upgrade dump"
else
  bad "clean rehearsal takes a pre-upgrade dump"
fi
if grep -Fq "base_image: ghcr.io/kubedoio/rustchat-backend:0.5.1" "${LAST_WORK}/summary.txt" 2>/dev/null \
  && grep -Fq "target_image: upgrade-rehearsal-backend:0.0.0-head" "${LAST_WORK}/summary.txt" 2>/dev/null; then
  ok "clean rehearsal records the exact base and target images"
else
  bad "clean rehearsal records the exact base and target images"
fi
if grep -Fq "docker pull ghcr.io/kubedoio/rustchat-backend:0.5.1" "${CLEAN_DOCKER_LOG}" 2>/dev/null; then
  ok "clean rehearsal pulls the published base image"
else
  bad "clean rehearsal pulls the published base image"
fi
if grep -Fq "docker image inspect upgrade-rehearsal-backend:0.0.0-head" "${CLEAN_DOCKER_LOG}" 2>/dev/null; then
  ok "clean rehearsal uses the locally built target image"
else
  bad "clean rehearsal uses the locally built target image"
fi
if grep -Eq '^docker run -d --name rustchat-upgrade-[^ ]+-pg .* -e LANG=en_US\.utf8 ' "${CLEAN_DOCKER_LOG}" 2>/dev/null; then
  ok "clean rehearsal initializes Postgres with a UTF8 locale"
else
  bad "clean rehearsal initializes Postgres with a UTF8 locale"
fi

# ---------- Generated secrets avoid the published backend's weak patterns ----------

SECRET_STATE="${TMP}/rand-hex-state"
rm -f "${SECRET_STATE}"
generated="$(
  # shellcheck disable=SC2317 # invoked indirectly through the extracted rand_hex.
  od() {
    if [[ ! -f "${SECRET_STATE}" ]]; then
      : >"${SECRET_STATE}"
      printf '01 23 45 67 89 ab cd ef 01 23 45 67 89 ab cd ef 01 23 45 67 89 ab cd ef 01 23 45 67 89 ab cd ef\n'
    else
      printf 'ff ee dd cc bb aa 99 88 77 66 55 44 33 22 11 00 ff ee dd cc bb aa 99 88 77 66 55 44 33 22 11 00\n'
    fi
  }
  eval "$(sed -n '/^rand_hex()/,/^}/p' "${REAL}")"
  rand_hex
)"
if [[ "${generated}" == "ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100" ]]; then
  ok "generated secrets avoid weak-pattern substrings"
else
  bad "generated secrets avoid weak-pattern substrings (got '${generated}')"
fi

# ---------- Argument and environment validation ----------

run_case 1 "invalid base version fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_VERSION=latest
expect_output "semantic version" "invalid version message is explicit"

run_case 1 "non-numeric downtime budget fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS=two-minutes
run_case 1 "zero downtime budget fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS=0
run_case 1 "out-of-range port fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_PG_PORT=70000
run_case 1 "duplicate ports fail closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_PG_PORT=53000 RUSTCHAT_UPGRADE_BACKEND_PORT=53000
run_case 1 "unknown argument fails closed" "${ALL_STUBS}" -- --bogus
run_case 1 "an image reference without a tag fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=no-tag
expect_output "image reference" "invalid image reference message is explicit"

# ---------- Missing tools ----------

run_case 1 "missing docker fails closed" "${NO_DOCKER}"
expect_output "docker is required" "missing docker message is explicit"
run_case 1 "missing curl fails closed" "${NO_CURL}"
expect_output "curl is required" "missing curl message is explicit"
run_case 1 "missing psql fails closed" "${NO_PSQL}"
expect_output "psql" "missing psql message is explicit"

# ---------- Stage-by-stage fail-closed behaviour ----------

run_case 1 "dependency readiness failure fails closed" "${ALL_STUBS}" \
  STUB_PG_READY_EXIT=1 RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS=1

run_case 1 "backend readiness timeout fails closed" "${ALL_STUBS}" \
  STUB_CURL_EXIT=1 RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS=1
expect_output "not ready within" "readiness timeout message is explicit"

run_case 1 "pg_dump failure fails closed" "${ALL_STUBS}" \
  STUB_PG_DUMP_EXIT=1
expect_output "pg_dump failed" "pg_dump failure message is explicit"

run_case 1 "base image pull failure fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head \
  STUB_PULL_FAIL_MATCH=ghcr.io/kubedoio/rustchat-backend:0.5.1
expect_output "could not pull ghcr.io/kubedoio/rustchat-backend:0.5.1" \
  "base pull failure message names the published image"

run_case 1 "missing target with a failed target pull fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head \
  STUB_INSPECT_EXIT=1 STUB_PULL_FAIL_MATCH=upgrade-rehearsal-backend:0.0.0-head
expect_output "could not pull upgrade-rehearsal-backend:0.0.0-head" \
  "target pull failure message names the locally built image"

run_case 1 "missing seeded data after the upgrade fails closed" "${ALL_STUBS}" \
  STUB_SEED_SEQUENCE=1 STUB_SEED_TARGET="1|1|2"
expect_output "expected 2 users" "data-loss message is explicit"

run_case 1 "migration count below HEAD fails closed" "${ALL_STUBS}" \
  "STUB_MIGRATION_STATE=$((EXPECTED_MIGRATIONS - 1))|0"
expect_output "applied migrations at HEAD" "migration-count message is explicit"

run_case 1 "a failed migration fails closed" "${ALL_STUBS}" \
  "STUB_MIGRATION_STATE=${EXPECTED_MIGRATIONS}|1"
expect_output "migration(s) failed" "failed-migration message is explicit"

run_case 1 "unhealthy smoke response fails closed" "${ALL_STUBS}" \
  STUB_CURL_BODY='{"status":"degraded"}'
expect_output "did not report status ok" "smoke-failure message is explicit"

# The rollback must stop before restarting the base image when the restore
# fails. Count only `docker run ... <base-image>` lines: `docker pull` also
# names the image but does not start a container.
RESTORE_FAIL_LOG="${TMP}/restore-fail-docker.log"
rm -f "${RESTORE_FAIL_LOG}"
run_case 1 "pg_restore failure fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head \
  STUB_PG_RESTORE_EXIT=1 STUB_DOCKER_LOG="${RESTORE_FAIL_LOG}"
expect_output "pg_restore failed" "pg_restore failure message is explicit"
base_runs="$(grep -cE '^docker run .* ghcr\.io/kubedoio/rustchat-backend:0\.5\.1$' "${RESTORE_FAIL_LOG}" || true)"
if [[ "${base_runs}" == "1" ]]; then
  ok "a failed pg_restore does not restart the base image"
else
  bad "a failed pg_restore does not restart the base image (base starts: ${base_runs})"
fi

RESTORE_PSQL_LOG="${TMP}/restore-psql-docker.log"
rm -f "${RESTORE_PSQL_LOG}"
run_case 1 "restore-time psql failure fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_BASE_IMAGE=ghcr.io/kubedoio/rustchat-backend:0.5.1 \
  RUSTCHAT_UPGRADE_TARGET_IMAGE=upgrade-rehearsal-backend:0.0.0-head \
  STUB_DOCKER_PSQL_EXIT=1 STUB_DOCKER_LOG="${RESTORE_PSQL_LOG}"
expect_output "could not terminate connections for restore" \
  "restore-time psql failure message is explicit"
base_runs="$(grep -cE '^docker run .* ghcr\.io/kubedoio/rustchat-backend:0\.5\.1$' "${RESTORE_PSQL_LOG}" || true)"
if [[ "${base_runs}" == "1" ]]; then
  ok "a failed restore psql does not restart the base image"
else
  bad "a failed restore psql does not restart the base image (base starts: ${base_runs})"
fi

# ---------- Compose pinning ----------

DIGESTLESS_COMPOSE="${TMP}/digestless-compose.yml"
sed -E 's#(pgvector/pgvector:pg16)@sha256:[0-9a-f]+#\1#' \
  "${SCRIPT_DIR}/../docker-compose.prod.yml" >"${DIGESTLESS_COMPOSE}"
run_case 1 "a digest-less dependency image fails closed" "${ALL_STUBS}" \
  RUSTCHAT_UPGRADE_COMPOSE_FILE="${DIGESTLESS_COMPOSE}"
expect_output "pinned by digest" "digest pinning message is explicit"

# ---------- Summary ----------

echo
echo "upgrade-rehearsal tests: ${PASS} passed, ${FAIL} failed"
if [[ "${FAIL}" -ne 0 ]]; then
  exit 1
fi
