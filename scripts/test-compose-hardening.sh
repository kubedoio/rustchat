#!/usr/bin/env bash
# Mutation tests for scripts/check-compose-hardening.sh.
#
# Copies the real production Compose inputs (docker-compose.prod.yml,
# .env.example, VERSION) into a throwaway tree, proves the clean tree passes,
# then applies one hardening regression at a time and proves the checker fails.
# No Docker daemon or network access is required.
set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
CHECK="${SCRIPT_DIR}/check-compose-hardening.sh"

PASS=0
FAIL=0

ok() { echo "PASS: $1"; PASS=$((PASS + 1)); }
bad() { echo "FAIL: $1" >&2; FAIL=$((FAIL + 1)); }

TMP="$(mktemp -d)"
trap 'rm -rf "${TMP}"' EXIT

BASE="${TMP}/base"
mkdir -p "${BASE}"
for file in docker-compose.prod.yml .env.example VERSION; do
  if [[ ! -f "${REPO_ROOT}/${file}" ]]; then
    bad "missing real input ${file}"
  fi
  cp "${REPO_ROOT}/${file}" "${BASE}/${file}"
done

run_check() {
  local root="$1"
  local rc=0
  COMPOSE_HARDENING_ROOT="${root}" bash "${CHECK}" >"${TMP}/check.log" 2>&1 || rc=$?
  return "${rc}"
}

if run_check "${BASE}"; then
  ok "clean production tree passes the hardening checker"
else
  bad "clean production tree failed the hardening checker"
  sed 's/^/  /' "${TMP}/check.log" >&2
fi

# expect_fail <description> <mutation-function>
expect_fail() {
  local desc="$1"
  local mutate="$2"
  local case_dir="${TMP}/case"
  rm -rf "${case_dir}"
  cp -r "${BASE}" "${case_dir}"
  "${mutate}" "${case_dir}"
  if run_check "${case_dir}"; then
    bad "${desc} (checker still passed)"
  else
    ok "${desc}"
  fi
}

compose_file() { printf '%s/docker-compose.prod.yml\n' "$1"; }

mutate_build_block() {
  local file
  file="$(compose_file "$1")"
  awk '1; /^  backend:$/ { print "    build:"; print "      context: ./backend" }' \
    "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

mutate_unpublished_image() {
  local file
  file="$(compose_file "$1")"
  sed -i 's|^    image: .*-backend:.*$|    image: rustchat-backend|' "${file}"
}

mutate_version_drift() {
  local file version
  file="$(compose_file "$1")"
  version="$(tr -d '[:space:]' <"$1/VERSION")"
  sed -i "s|RUSTCHAT_VERSION:-${version}|RUSTCHAT_VERSION:-9.9.9|g" "${file}"
}

mutate_missing_digest() {
  local file
  file="$(compose_file "$1")"
  sed -i 's|^    image: pgvector/pgvector:pg16@sha256:[0-9a-f]*$|    image: pgvector/pgvector:pg16|' "${file}"
}

mutate_missing_frontend_healthcheck() {
  local file
  file="$(compose_file "$1")"
  awk '
    /^  frontend:$/ { in_frontend = 1; print; next }
    in_frontend && /^  [A-Za-z0-9_.-]+:$/ { in_frontend = 0 }
    in_frontend && /^    healthcheck:$/ { next }
    { print }
  ' "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

mutate_missing_limits() {
  local file
  file="$(compose_file "$1")"
  awk '
    /^  redis:$/ { in_redis = 1; print; next }
    in_redis && /^  [A-Za-z0-9_.-]+:$/ { in_redis = 0 }
    in_redis && /^        limits:$/ { next }
    { print }
  ' "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

mutate_published_port() {
  local file
  file="$(compose_file "$1")"
  awk '1; /^  postgres:$/ { print "    ports:"; print "      - \"5432:5432\"" }' \
    "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

mutate_missing_env_var() {
  sed -i '/^POSTGRES_PASSWORD=/d' "$1/.env.example"
}

mutate_missing_push_profile() {
  local file
  file="$(compose_file "$1")"
  awk '
    /^  push-proxy:$/ { in_push = 1; print; next }
    in_push && /^  [A-Za-z0-9_.-]+:$/ { in_push = 0 }
    in_push && /^      - push$/ { next }
    { print }
  ' "${file}" >"${file}.tmp" && mv "${file}.tmp" "${file}"
}

expect_fail "a build: block is rejected" mutate_build_block
expect_fail "an unpublished application image is rejected" mutate_unpublished_image
expect_fail "a RUSTCHAT_VERSION default that drifts from VERSION is rejected" mutate_version_drift
expect_fail "a base image without @sha256 is rejected" mutate_missing_digest
expect_fail "a service without a healthcheck is rejected" mutate_missing_frontend_healthcheck
expect_fail "a service without deploy.resources.limits is rejected" mutate_missing_limits
expect_fail "a published Postgres port is rejected" mutate_published_port
expect_fail "a required variable missing from .env.example is rejected" mutate_missing_env_var
expect_fail "a push-proxy missing from the push profile is rejected" mutate_missing_push_profile

echo ""
echo "compose-hardening tests: ${PASS} passed, ${FAIL} failed"
[[ "${FAIL}" -eq 0 ]]
