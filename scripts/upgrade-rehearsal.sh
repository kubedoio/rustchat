#!/usr/bin/env bash
set -euo pipefail

# Upgrade and rollback rehearsal for the supported single-host Compose
# deployment (E5-T4).
#
# The supported topology is one Compose host, so an upgrade is a maintenance
# window, not a zero-downtime rollout (see docs/operations/runbook.md and
# docs/release-process.md). This script rehearses the documented procedure with
# real images and a real database:
#
#   1. start digest-pinned Postgres/Redis/RustFS (the same refs as
#      docker-compose.prod.yml) and wait for them;
#   2. start the previously published backend image
#      (RUSTCHAT_UPGRADE_BASE_VERSION, default 0.5.1) and wait for readiness;
#   3. seed a representative organization/user/channel/message set;
#   4. take a pre-upgrade custom-format pg_dump;
#   5. measure the outage from stopping the base backend to the target backend
#      answering /api/v1/health/live and /ready;
#   6. assert the seeded rows survive, every embedded migration applied with no
#      failure, and a smoke request succeeds;
#   7. roll back: stop the target, restore the pre-upgrade dump, start the base
#      image again and assert the same rows.
#
# A measured outage above RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS (default 120)
# fails the run after the rollback has been exercised.
#
# Usage:
#   scripts/upgrade-rehearsal.sh [--help]
#
# Environment:
#   RUSTCHAT_UPGRADE_BASE_VERSION          previously published version (0.5.1)
#   RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS  outage budget in seconds (120)
#   RUSTCHAT_UPGRADE_WORKDIR               log/dump directory (mktemp -d by default)
#   RUSTCHAT_VERSION                       target image tag (default: VERSION file)
#   RUSTCHAT_IMAGE_PREFIX                  image repository prefix
#                                          (default: ghcr.io/kubedoio/rustchat)
#   RUSTCHAT_UPGRADE_BASE_IMAGE            published base image reference
#                                          (default: ${RUSTCHAT_IMAGE_PREFIX}-backend:${RUSTCHAT_UPGRADE_BASE_VERSION})
#   RUSTCHAT_UPGRADE_TARGET_IMAGE          target image reference
#                                          (default: ${RUSTCHAT_IMAGE_PREFIX}-backend:${RUSTCHAT_VERSION})
#   RUSTCHAT_UPGRADE_EXPECTED_MIGRATIONS   expected applied migration count
#                                          (default: backend/migrations/*.sql count)
#   RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS readiness timeout (180)
#   RUSTCHAT_UPGRADE_READY_POLL_SECONDS    readiness poll interval (2)
#   RUSTCHAT_UPGRADE_POSTGRES_PASSWORD     throwaway database password
#   RUSTCHAT_UPGRADE_PG_PORT               host port for Postgres (55432)
#   RUSTCHAT_UPGRADE_REDIS_PORT            host port for Redis (56379)
#   RUSTCHAT_UPGRADE_S3_PORT               host port for RustFS (59000)
#   RUSTCHAT_UPGRADE_BACKEND_PORT          host port for the backend (53000)
#   RUSTCHAT_UPGRADE_COMPOSE_FILE          Compose file supplying pinned deps
#   RUSTCHAT_UPGRADE_MIGRATIONS_DIR        migrations directory
#
# Requirements: Docker with Compose v2, curl, and a PostgreSQL 16 psql client.
# pg_dump/pg_restore run inside the pinned Postgres container so the client
# versions always match the server. No host database, no published images are
# modified, and every container/network is removed on exit.
#
# This script is exercised by scripts/test-upgrade-rehearsal.sh without Docker
# (stubbed commands). The real run is proven in CI and nightly on `main`.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"

COMPOSE_FILE="${RUSTCHAT_UPGRADE_COMPOSE_FILE:-${REPO_ROOT}/docker-compose.prod.yml}"
MIGRATIONS_DIR="${RUSTCHAT_UPGRADE_MIGRATIONS_DIR:-${REPO_ROOT}/backend/migrations}"

BASE_VERSION="${RUSTCHAT_UPGRADE_BASE_VERSION:-0.5.1}"
MAX_DOWNTIME="${RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS:-120}"
TARGET_VERSION="${RUSTCHAT_VERSION:-$(tr -d '[:space:]' <"${REPO_ROOT}/VERSION")}"
IMAGE_PREFIX="${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}"
BASE_IMAGE="${RUSTCHAT_UPGRADE_BASE_IMAGE:-${IMAGE_PREFIX}-backend:${BASE_VERSION}}"
TARGET_IMAGE="${RUSTCHAT_UPGRADE_TARGET_IMAGE:-${IMAGE_PREFIX}-backend:${TARGET_VERSION}}"
READY_TIMEOUT="${RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS:-180}"
READY_POLL="${RUSTCHAT_UPGRADE_READY_POLL_SECONDS:-2}"
PG_PASSWORD="${RUSTCHAT_UPGRADE_POSTGRES_PASSWORD:-upgrade-rehearsal-pg}"
PG_PORT="${RUSTCHAT_UPGRADE_PG_PORT:-55432}"
REDIS_PORT="${RUSTCHAT_UPGRADE_REDIS_PORT:-56379}"
S3_PORT="${RUSTCHAT_UPGRADE_S3_PORT:-59000}"
BACKEND_PORT="${RUSTCHAT_UPGRADE_BACKEND_PORT:-53000}"

SEED_EMAIL_DOMAIN="upgrade-rehearsal.test"
ADMIN_EMAIL="admin@upgrade-rehearsal-admin.test"

fail() {
  echo "upgrade-rehearsal: FAIL: $*" >&2
  exit 1
}

note() {
  echo "upgrade-rehearsal: $*"
}

# Generate a 64-character hex secret. The published 0.5.1 backend rejects
# secrets containing "123" as a weak pattern; because hex digits can spell
# that substring by chance, regenerate until it is absent.
rand_hex() {
  local value
  while :; do
    value="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
    if [[ "${value}" != *123* ]]; then
      printf '%s' "${value}"
      return 0
    fi
  done
}

validate_version() {
  local name="$1" value="$2"
  [[ "${value}" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$ ]] \
    || fail "${name} must be a semantic version such as 0.5.1 or 0.6.0-rc.1 (got '${value}')"
}

validate_positive_int() {
  local name="$1" value="$2"
  [[ "${value}" =~ ^[1-9][0-9]*$ && ${#value} -le 9 ]] \
    || fail "${name} must be a positive integer (got '${value}')"
}

validate_non_negative_int() {
  local name="$1" value="$2"
  [[ "${value}" =~ ^[0-9]+$ && ${#value} -le 3 ]] \
    || fail "${name} must be a non-negative integer (got '${value}')"
}

validate_port() {
  local name="$1" value="$2"
  [[ "${value}" =~ ^[1-9][0-9]{0,4}$ ]] \
    || fail "${name} must be a TCP port between 1 and 65535 (got '${value}')"
  ((value <= 65535)) || fail "${name} must be a TCP port between 1 and 65535 (got '${value}')"
}

validate_image_ref() {
  local name="$1" value="$2"
  [[ -n "${value}" && "${value}" != *[[:space:]]* && "${value}" == *:* ]] \
    || fail "${name} must be a non-empty image reference with a tag or digest (got '${value}')"
}

is_downtime_within_limit() {
  local measured="$1" limit="$2"
  ((measured <= limit))
}

# First image value declared for a service in the production Compose file.
# Keeps this script on the same digest pins as the deployment instead of
# duplicating dependency image refs.
compose_image() {
  local svc="$1"
  awk -v svc="${svc}" '
    /^services:[[:space:]]*$/ { in_services = 1; next }
    in_services && /^[^[:space:]]/ { in_services = 0 }
    in_services && /^  [A-Za-z0-9_.-]+:[[:space:]]*$/ {
      name = $1
      sub(/:$/, "", name)
      current = name
      next
    }
    in_services && current == svc && /^    image:[[:space:]]*/ {
      sub(/^    image:[[:space:]]*/, "")
      gsub(/["'"'"']/, "")
      print
      exit
    }
  ' "${COMPOSE_FILE}"
}

count_migrations() {
  find "${MIGRATIONS_DIR}" -maxdepth 1 -type f -name '[0-9]*_*.sql' | wc -l | tr -d ' '
}

start_dependencies() {
  note "starting Postgres/Redis/RustFS from ${COMPOSE_FILE}"
  docker run -d --name "${PG_CONTAINER}" --network "${NETWORK}" \
    -e POSTGRES_USER=rustchat \
    -e "POSTGRES_PASSWORD=${PG_PASSWORD}" \
    -e POSTGRES_DB=rustchat \
    -e LANG=en_US.utf8 \
    -p "127.0.0.1:${PG_PORT}:5432" \
    "${PG_IMAGE}" >/dev/null
  docker run -d --name "${REDIS_CONTAINER}" --network "${NETWORK}" \
    -p "127.0.0.1:${REDIS_PORT}:6379" \
    "${REDIS_IMAGE}" redis-server --appendonly yes >/dev/null
  docker run -d --name "${RUSTFS_CONTAINER}" --network "${NETWORK}" \
    -e "RUSTFS_ACCESS_KEY=${S3_ACCESS_KEY}" \
    -e "RUSTFS_SECRET_KEY=${S3_SECRET_KEY}" \
    -p "127.0.0.1:${S3_PORT}:9000" \
    "${RUSTFS_IMAGE}" >/dev/null
}

wait_for_dependencies() {
  local deadline
  deadline=$(( $(date +%s) + READY_TIMEOUT ))
  while :; do
    if docker exec "${PG_CONTAINER}" pg_isready -U rustchat -d rustchat >/dev/null 2>&1 \
      && docker exec "${REDIS_CONTAINER}" redis-cli ping >/dev/null 2>&1 \
      && curl -fsS --max-time 5 "http://127.0.0.1:${S3_PORT}/health" >/dev/null 2>&1; then
      note "Postgres, Redis and RustFS are ready"
      return 0
    fi
    if (( $(date +%s) >= deadline )); then
      docker logs "${PG_CONTAINER}" >&2 || true
      docker logs "${REDIS_CONTAINER}" >&2 || true
      docker logs "${RUSTFS_CONTAINER}" >&2 || true
      fail "dependencies were not ready within ${READY_TIMEOUT}s"
    fi
    sleep 1
  done
}

backend_env() {
  BACKEND_ENV=(
    -e "RUSTCHAT_SERVER_HOST=0.0.0.0"
    -e "RUSTCHAT_SERVER_PORT=3000"
    -e "RUSTCHAT_ENVIRONMENT=production"
    -e "RUSTCHAT_SITE_URL=https://localhost"
    -e "RUSTCHAT_CORS_ALLOWED_ORIGINS=https://localhost"
    -e "RUSTCHAT_ALLOW_DEV_CORS=false"
    -e "RUSTCHAT_DATABASE_URL=postgres://rustchat:${PG_PASSWORD}@${PG_CONTAINER}:5432/rustchat"
    -e "RUSTCHAT_REDIS_URL=redis://${REDIS_CONTAINER}:6379"
    -e "RUSTCHAT_JWT_SECRET=${JWT_SECRET}"
    -e "RUSTCHAT_JWT_ISSUER=upgrade-rehearsal"
    -e "RUSTCHAT_JWT_AUDIENCE=upgrade-rehearsal"
    -e "RUSTCHAT_ENCRYPTION_KEY=${ENCRYPTION_KEY}"
    -e "RUSTCHAT_S3_ENDPOINT=http://${RUSTFS_CONTAINER}:9000"
    -e "RUSTCHAT_S3_PUBLIC_ENDPOINT=http://127.0.0.1:${S3_PORT}"
    -e "RUSTCHAT_S3_BUCKET=rustchat-upgrade-rehearsal"
    -e "RUSTCHAT_S3_ACCESS_KEY=${S3_ACCESS_KEY}"
    -e "RUSTCHAT_S3_SECRET_KEY=${S3_SECRET_KEY}"
    -e "RUSTCHAT_ADMIN_USER=${ADMIN_EMAIL}"
    -e "RUSTCHAT_ADMIN_PASSWORD=${ADMIN_PASSWORD}"
    -e "RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=true"
    -e "RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY=cookie"
    -e "RUSTCHAT_CALLS_ENABLED=false"
    -e "PUSH_PROXY_AUTH_KEY=${PUSH_PROXY_AUTH_KEY}"
    -e "RUST_LOG=rustchat=info"
  )
}

start_backend() {
  local image="$1"
  docker rm -f -v "${BACKEND_CONTAINER}" >/dev/null 2>&1 || true
  docker run -d --name "${BACKEND_CONTAINER}" --network "${NETWORK}" \
    -p "127.0.0.1:${BACKEND_PORT}:3000" \
    "${BACKEND_ENV[@]}" \
    "${image}" >/dev/null
}

stop_backend() {
  docker stop "${BACKEND_CONTAINER}" >/dev/null 2>&1 || true
  docker rm -f -v "${BACKEND_CONTAINER}" >/dev/null 2>&1 || true
}

wait_for_backend_ready() {
  local phase="$1" deadline
  deadline=$(( $(date +%s) + READY_TIMEOUT ))
  while :; do
    if curl -fsS --max-time 5 "http://127.0.0.1:${BACKEND_PORT}/api/v1/health/live" >/dev/null 2>&1 \
      && curl -fsS --max-time 5 "http://127.0.0.1:${BACKEND_PORT}/api/v1/health/ready" >/dev/null 2>&1; then
      note "${phase}: /live and /ready are healthy"
      return 0
    fi
    if (( $(date +%s) >= deadline )); then
      docker logs "${BACKEND_CONTAINER}" >&2 || true
      fail "${phase}: not ready within ${READY_TIMEOUT}s (GET /api/v1/health/ready failed)"
    fi
    sleep "${READY_POLL}"
  done
}

db_query() {
  PGPASSWORD="${PG_PASSWORD}" psql -v ON_ERROR_STOP=1 \
    -h 127.0.0.1 -p "${PG_PORT}" -U rustchat -d rustchat -tAc "$1"
}

seed_data() {
  note "seeding representative data"
  PGPASSWORD="${PG_PASSWORD}" psql -v ON_ERROR_STOP=1 \
    -h 127.0.0.1 -p "${PG_PORT}" -U rustchat -d rustchat >/dev/null <<SQL
INSERT INTO organizations (id, name) VALUES
  ('11111111-1111-1111-1111-111111111111', 'Upgrade Rehearsal Org');
INSERT INTO users (id, username, email, password_hash, role) VALUES
  ('22222222-2222-2222-2222-222222222221', 'upgrade_alice', 'alice@${SEED_EMAIL_DOMAIN}', 'seed-hash-1', 'admin'),
  ('22222222-2222-2222-2222-222222222222', 'upgrade_bob', 'bob@${SEED_EMAIL_DOMAIN}', 'seed-hash-2', 'member');
INSERT INTO teams (id, org_id, name) VALUES
  ('33333333-3333-3333-3333-333333333333', '11111111-1111-1111-1111-111111111111', 'upgrade-rehearsal-team');
INSERT INTO team_members (team_id, user_id, role) VALUES
  ('33333333-3333-3333-3333-333333333333', '22222222-2222-2222-2222-222222222221', 'admin'),
  ('33333333-3333-3333-3333-333333333333', '22222222-2222-2222-2222-222222222222', 'member');
INSERT INTO channels (id, team_id, type, name, creator_id) VALUES
  ('44444444-4444-4444-4444-444444444444', '33333333-3333-3333-3333-333333333333', 'public', 'upgrade-rehearsal', '22222222-2222-2222-2222-222222222221');
INSERT INTO channel_members (channel_id, user_id, role) VALUES
  ('44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222221', 'admin'),
  ('44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222222', 'member');
INSERT INTO posts (id, channel_id, user_id, message, created_at) VALUES
  ('55555555-5555-5555-5555-555555555551', '44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222221', 'upgrade rehearsal root', '2026-01-01T00:00:00Z'),
  ('55555555-5555-5555-5555-555555555552', '44444444-4444-4444-4444-444444444444', '22222222-2222-2222-2222-222222222222', 'upgrade rehearsal reply', '2026-01-01T00:00:01Z');
UPDATE posts SET root_post_id = '55555555-5555-5555-5555-555555555551'
WHERE id = '55555555-5555-5555-5555-555555555552';
SQL
}

assert_seed_data() {
  local phase="$1" counts users channels posts
  counts="$(db_query "SELECT (SELECT count(*) FROM users WHERE email LIKE '%@${SEED_EMAIL_DOMAIN}')::text || '|' ||
    (SELECT count(*) FROM channels WHERE name = 'upgrade-rehearsal')::text || '|' ||
    (SELECT count(*) FROM posts WHERE message LIKE 'upgrade rehearsal %')::text")" \
    || fail "${phase}: seeded-data query failed"
  IFS='|' read -r users channels posts <<<"${counts}"
  [[ "${users}" == "2" && "${channels}" == "1" && "${posts}" == "2" ]] \
    || fail "${phase}: expected 2 users, 1 channel and 2 posts; got '${counts}'"
  note "${phase}: seeded users/channel/posts survived"
}

assert_migrations_at_head() {
  local state applied failed
  state="$(db_query "SELECT (SELECT count(*) FILTER (WHERE success) FROM _sqlx_migrations)::text || '|' ||
    (SELECT count(*) FILTER (WHERE NOT success) FROM _sqlx_migrations)::text")" \
    || fail "migration-state query failed"
  IFS='|' read -r applied failed <<<"${state}"
  [[ "${failed}" == "0" ]] || fail "${failed} migration(s) failed"
  [[ "${applied}" == "${EXPECTED_MIGRATIONS}" ]] \
    || fail "expected ${EXPECTED_MIGRATIONS} applied migrations at HEAD; got ${applied}"
  note "migrations: ${applied} applied, 0 failed (matches the HEAD migration set)"
}

dump_database() {
  note "taking the pre-upgrade custom-format dump"
  docker exec -e "PGPASSWORD=${PG_PASSWORD}" "${PG_CONTAINER}" \
    pg_dump -U rustchat -Fc -d rustchat >"${DUMP_FILE}" \
    || fail "pg_dump failed"
  [[ -s "${DUMP_FILE}" ]] || fail "pg_dump produced an empty dump"
  note "dump written to ${DUMP_FILE} ($(wc -c <"${DUMP_FILE}" | tr -d ' ') bytes)"
}

restore_database() {
  note "restoring the pre-upgrade dump into a fresh database"
  docker exec -e "PGPASSWORD=${PG_PASSWORD}" "${PG_CONTAINER}" \
    psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();" \
    >/dev/null || fail "could not terminate connections for restore"
  docker exec -e "PGPASSWORD=${PG_PASSWORD}" "${PG_CONTAINER}" \
    psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c "DROP DATABASE IF EXISTS rustchat;" \
    >/dev/null || fail "could not drop the rehearsal database"
  docker exec -e "PGPASSWORD=${PG_PASSWORD}" "${PG_CONTAINER}" \
    psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c "CREATE DATABASE rustchat OWNER rustchat;" \
    >/dev/null || fail "could not recreate the rehearsal database"
  docker exec -i -e "PGPASSWORD=${PG_PASSWORD}" "${PG_CONTAINER}" \
    pg_restore -U rustchat -d rustchat --no-owner --no-privileges --exit-on-error <"${DUMP_FILE}" \
    || fail "pg_restore failed"
  note "restore completed"
}

smoke_request() {
  local body
  body="$(curl -fsS --max-time 10 "http://127.0.0.1:${BACKEND_PORT}/api/v1/health/live")" \
    || fail "smoke request to /api/v1/health/live failed"
  [[ "${body}" == *'"status":"ok"'* ]] \
    || fail "smoke response did not report status ok: ${body}"
  note "smoke request: /api/v1/health/live reported status ok"
}

write_summary() {
  local result="$1"
  {
    echo "RustChat upgrade rehearsal"
    echo "base_image: ${BASE_IMAGE}"
    echo "target_image: ${TARGET_IMAGE}"
    echo "expected_migrations: ${EXPECTED_MIGRATIONS}"
    echo "measured_downtime_seconds: ${DOWNTIME}"
    echo "max_downtime_seconds: ${MAX_DOWNTIME}"
    echo "rollback: restored the pre-upgrade dump and restarted the base image"
    echo "result: ${result}"
  } >"${SUMMARY_FILE}"
  cat "${SUMMARY_FILE}"
}

cleanup() {
  local status=$?
  docker rm -f -v "${BACKEND_CONTAINER}" "${RUSTFS_CONTAINER}" "${REDIS_CONTAINER}" "${PG_CONTAINER}" \
    >/dev/null 2>&1 || true
  docker network rm "${NETWORK}" >/dev/null 2>&1 || true
  if ((WORKDIR_CREATED == 1)); then
    if ((status == 0)); then
      rm -rf "${WORKDIR}"
    else
      echo "upgrade-rehearsal: failure logs kept at ${WORKDIR}" >&2
    fi
  fi
}

main() {
  local arg
  for arg in "$@"; do
    case "${arg}" in
      -h|--help)
        sed -n '1,70p' "${BASH_SOURCE[0]}" | sed -n '/^# Usage:/,/^$/p'
        exit 0
        ;;
      *)
        fail "unknown argument '${arg}' (use --help)"
        ;;
    esac
  done

  validate_version "RUSTCHAT_UPGRADE_BASE_VERSION" "${BASE_VERSION}"
  validate_version "RUSTCHAT_VERSION" "${TARGET_VERSION}"
  validate_positive_int "RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS" "${MAX_DOWNTIME}"
  validate_positive_int "RUSTCHAT_UPGRADE_READY_TIMEOUT_SECONDS" "${READY_TIMEOUT}"
  validate_non_negative_int "RUSTCHAT_UPGRADE_READY_POLL_SECONDS" "${READY_POLL}"
  validate_port "RUSTCHAT_UPGRADE_PG_PORT" "${PG_PORT}"
  validate_port "RUSTCHAT_UPGRADE_REDIS_PORT" "${REDIS_PORT}"
  validate_port "RUSTCHAT_UPGRADE_S3_PORT" "${S3_PORT}"
  validate_port "RUSTCHAT_UPGRADE_BACKEND_PORT" "${BACKEND_PORT}"
  [[ "${PG_PORT}" != "${REDIS_PORT}" && "${PG_PORT}" != "${S3_PORT}" \
    && "${PG_PORT}" != "${BACKEND_PORT}" && "${REDIS_PORT}" != "${S3_PORT}" \
    && "${REDIS_PORT}" != "${BACKEND_PORT}" && "${S3_PORT}" != "${BACKEND_PORT}" ]] \
    || fail "RUSTCHAT_UPGRADE_*_PORT values must all be different"

  command -v docker >/dev/null 2>&1 || fail "docker is required"
  command -v curl >/dev/null 2>&1 || fail "curl is required"
  command -v psql >/dev/null 2>&1 || fail "psql (PostgreSQL 16 client) is required"
  docker compose version >/dev/null 2>&1 \
    || fail "Docker Compose v2 is required (docker compose version failed)"

  [[ -f "${COMPOSE_FILE}" ]] || fail "Compose file not found: ${COMPOSE_FILE}"
  [[ -d "${MIGRATIONS_DIR}" ]] || fail "migrations directory not found: ${MIGRATIONS_DIR}"

  PG_IMAGE="$(compose_image postgres)"
  REDIS_IMAGE="$(compose_image redis)"
  RUSTFS_IMAGE="$(compose_image rustfs)"
  [[ -n "${PG_IMAGE}" && "${PG_IMAGE}" == *"@sha256:"* ]] \
    || fail "postgres in ${COMPOSE_FILE} must be pinned by digest"
  [[ -n "${REDIS_IMAGE}" && "${REDIS_IMAGE}" == *"@sha256:"* ]] \
    || fail "redis in ${COMPOSE_FILE} must be pinned by digest"
  [[ -n "${RUSTFS_IMAGE}" && "${RUSTFS_IMAGE}" == *"@sha256:"* ]] \
    || fail "rustfs in ${COMPOSE_FILE} must be pinned by digest"

  EXPECTED_MIGRATIONS="${RUSTCHAT_UPGRADE_EXPECTED_MIGRATIONS:-$(count_migrations)}"
  validate_positive_int "expected migration count" "${EXPECTED_MIGRATIONS}"

  validate_image_ref "RUSTCHAT_UPGRADE_BASE_IMAGE" "${BASE_IMAGE}"
  validate_image_ref "RUSTCHAT_UPGRADE_TARGET_IMAGE" "${TARGET_IMAGE}"
  note "base image:   ${BASE_IMAGE}"
  note "target image: ${TARGET_IMAGE}"
  [[ "${BASE_IMAGE}" != "${TARGET_IMAGE}" ]] \
    || note "WARNING: base and target image references are identical; this run rehearses the procedure but not an image change"

  if [[ -n "${RUSTCHAT_UPGRADE_WORKDIR:-}" ]]; then
    WORKDIR="${RUSTCHAT_UPGRADE_WORKDIR}"
    mkdir -p "${WORKDIR}"
    WORKDIR="$(cd "${WORKDIR}" && pwd)"
    WORKDIR_CREATED=0
  else
    WORKDIR="$(mktemp -d)"
    WORKDIR_CREATED=1
  fi
  [[ -w "${WORKDIR}" ]] || fail "work directory is not writable: ${WORKDIR}"
  DUMP_FILE="${WORKDIR}/pre-upgrade.dump"
  SUMMARY_FILE="${WORKDIR}/summary.txt"

  local run_id
  run_id="$(date +%s)-$$"
  NETWORK="rustchat-upgrade-${run_id}"
  PG_CONTAINER="rustchat-upgrade-${run_id}-pg"
  REDIS_CONTAINER="rustchat-upgrade-${run_id}-redis"
  RUSTFS_CONTAINER="rustchat-upgrade-${run_id}-rustfs"
  BACKEND_CONTAINER="rustchat-upgrade-${run_id}-backend"

  JWT_SECRET="${RUSTCHAT_UPGRADE_JWT_SECRET:-$(rand_hex)}"
  ENCRYPTION_KEY="${RUSTCHAT_UPGRADE_ENCRYPTION_KEY:-$(rand_hex)}"
  ADMIN_PASSWORD="${RUSTCHAT_UPGRADE_ADMIN_PASSWORD:-$(rand_hex)}"
  PUSH_PROXY_AUTH_KEY="${RUSTCHAT_UPGRADE_PUSH_PROXY_AUTH_KEY:-$(rand_hex)}"
  S3_ACCESS_KEY="upgrade-rehearsal-access"
  S3_SECRET_KEY="$(rand_hex)"
  backend_env

  trap cleanup EXIT

  docker network create "${NETWORK}" >/dev/null
  start_dependencies
  wait_for_dependencies

  note "pulling base backend image"
  docker pull "${BASE_IMAGE}" >/dev/null || fail "could not pull ${BASE_IMAGE}"
  if ! docker image inspect "${TARGET_IMAGE}" >/dev/null 2>&1; then
    note "target image is not present locally; pulling it"
    docker pull "${TARGET_IMAGE}" >/dev/null || fail "could not pull ${TARGET_IMAGE}"
  fi

  note "starting base backend ${BASE_VERSION}"
  start_backend "${BASE_IMAGE}"
  wait_for_backend_ready "base ${BASE_VERSION}"

  seed_data
  assert_seed_data "base ${BASE_VERSION}"
  dump_database

  note "maintenance window: stopping base and starting target ${TARGET_VERSION}"
  local started_at finished_at downtime_ok=1
  started_at="$(date +%s)"
  stop_backend
  start_backend "${TARGET_IMAGE}"
  wait_for_backend_ready "target ${TARGET_VERSION}"
  finished_at="$(date +%s)"
  DOWNTIME=$((finished_at - started_at))
  note "measured downtime: ${DOWNTIME}s (budget ${MAX_DOWNTIME}s)"

  assert_seed_data "target ${TARGET_VERSION}"
  assert_migrations_at_head
  smoke_request

  if ! is_downtime_within_limit "${DOWNTIME}" "${MAX_DOWNTIME}"; then
    downtime_ok=0
  fi

  note "rolling back: stopping target, restoring the dump and starting base ${BASE_VERSION}"
  stop_backend
  restore_database
  start_backend "${BASE_IMAGE}"
  wait_for_backend_ready "rollback base ${BASE_VERSION}"
  assert_seed_data "rollback base ${BASE_VERSION}"

  if ((downtime_ok == 0)); then
    write_summary "FAIL (downtime ${DOWNTIME}s exceeded ${MAX_DOWNTIME}s)"
    fail "measured downtime ${DOWNTIME}s exceeds RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS=${MAX_DOWNTIME}"
  fi

  write_summary "PASS"
  note "PASS: upgrade preserved data, migrations reached HEAD, rollback restored the dump"
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
