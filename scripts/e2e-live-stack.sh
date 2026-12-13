#!/usr/bin/env bash
#
# Deterministic live stack for the frontend Playwright suite.
#
# The stack is:
#   PostgreSQL + Redis + RustFS (docker compose or an already-running local set)
#   -> rustchat backend (seeded by Playwright global setup through the real API)
#   -> Vite dev server on 127.0.0.1:4173 (started by Playwright)
#
# Usage:
#   scripts/e2e-live-stack.sh up
#   scripts/e2e-live-stack.sh run -- e2e/auth.spec.ts e2e/composer.spec.ts --project=chromium
#   scripts/e2e-live-stack.sh down
#
# The `run` command executes the requested Playwright command twice
# consecutively (E2E_RUNS, default 2) so the acceptance criterion is checked
# by a single invocation.
#
# Useful overrides:
#   E2E_SKIP_SERVICES=1                 use already-running Postgres/Redis/S3
#                                       (requires redis-cli able to reach
#                                       E2E_REDIS_URL for rate-limit cleanup)
#   E2E_DATABASE_URL=...                default postgres://rustchat:rustchat@127.0.0.1:55433/rustchat
#   E2E_REDIS_URL=...                   default redis://127.0.0.1:56380/
#   E2E_S3_ENDPOINT=...                 default http://127.0.0.1:59010
#   E2E_BACKEND_BIN=...                 default backend/target/debug/rustchat
#   E2E_BACKEND_PORT=...                default 18080
#   E2E_FRONTEND_PORT=...               default 4173
#   E2E_REUSE_BACKEND=1                 reuse a backend already healthy on the port

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
COMPOSE_FILE="$ROOT_DIR/docker-compose.e2e.yml"
STATE_DIR="${E2E_STATE_DIR:-$ROOT_DIR/.e2e}"
PID_FILE="$STATE_DIR/backend.pid"
LOG_FILE="$STATE_DIR/backend.log"
BACKEND_BIN="${E2E_BACKEND_BIN:-$ROOT_DIR/backend/target/debug/rustchat}"
BACKEND_PORT="${E2E_BACKEND_PORT:-18080}"
FRONTEND_PORT="${E2E_FRONTEND_PORT:-4173}"

DATABASE_URL="${E2E_DATABASE_URL:-postgres://rustchat:rustchat@127.0.0.1:55433/rustchat}"
REDIS_URL="${E2E_REDIS_URL:-redis://127.0.0.1:56380/}"
S3_ENDPOINT="${E2E_S3_ENDPOINT:-http://127.0.0.1:59010}"
S3_BUCKET="${E2E_S3_BUCKET:-rustchat-e2e}"
S3_ACCESS_KEY="${E2E_S3_ACCESS_KEY:-testaccesskey}"
S3_SECRET_KEY="${E2E_S3_SECRET_KEY:-testsecretkey}"

# Deterministic throwaway credentials for the local/CI live stack. They are
# never used by a deployed environment; ggignore keeps the scanner quiet.
JWT_SECRET="${E2E_JWT_SECRET:-e2e-jwt-secret-0123456789-abcdefghijklmnopqrstuvwxyz}" # ggignore
ENCRYPTION_KEY="${E2E_ENCRYPTION_KEY:-e2e-encryption-key-0123456789-abcdefghijklmnopqrstuvwxyz}" # ggignore
ADMIN_EMAIL="${E2E_ADMIN_EMAIL:-e2e-admin@example.com}"
ADMIN_PASSWORD="${E2E_ADMIN_PASSWORD:-E2eAdmin!2026}" # ggignore
USER_EMAIL="${E2E_USER_EMAIL:-adam@example.com}"
USER_PASSWORD="${E2E_USER_PASSWORD:-E2eUser!2026}" # ggignore
TEAM_NAME="${E2E_TEAM_NAME:-e2e-workspace}"
CHANNEL_GENERAL="${E2E_CHANNEL_GENERAL:-general}"
CHANNEL_RANDOM="${E2E_CHANNEL_RANDOM:-random}"

BACKEND_URL="http://127.0.0.1:${BACKEND_PORT}"
FRONTEND_URL="http://127.0.0.1:${FRONTEND_PORT}"

log() {
  printf '[e2e-live] %s\n' "$*" >&2
}

die() {
  log "error: $*"
  exit 1
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

backend_healthy() {
  curl -fsS "${BACKEND_URL}/api/v1/health/live" >/dev/null 2>&1
}

REDIS_CLIENT_MODE=""

# Auth and WebSocket endpoints allow 10/30 requests per minute per IP and the
# backend exposes no environment switch for those limits. The suite opens many
# sockets per run, so the throwaway buckets must be cleared before every run.
# Resolve the client path once, before Playwright starts: if the configured
# Redis is unreachable, fail fast instead of silently continuing without
# cleanup (which would surface later as confusing 429s).
select_redis_client() {
  if [[ "${E2E_SKIP_SERVICES:-0}" == "1" ]]; then
    require_cmd redis-cli
    local pong
    if ! pong="$(redis-cli -u "$REDIS_URL" ping 2>&1)"; then
      die "E2E_SKIP_SERVICES=1 requires redis-cli to reach ${REDIS_URL} for rate-limit cleanup (ping failed: ${pong})"
    fi
    if [[ "$pong" != "PONG" ]]; then
      die "E2E_SKIP_SERVICES=1 requires redis-cli to reach ${REDIS_URL} for rate-limit cleanup (ping returned: ${pong})"
    fi
    REDIS_CLIENT_MODE=local
    log "rate-limit cleanup: redis-cli -> ${REDIS_URL}"
    return 0
  fi

  require_cmd docker
  if ! docker compose -f "$COMPOSE_FILE" exec -T test-redis redis-cli ping >/dev/null 2>&1; then
    die "cannot reach compose service test-redis for rate-limit cleanup; run 'scripts/e2e-live-stack.sh up' first"
  fi
  REDIS_CLIENT_MODE=compose
  log "rate-limit cleanup: docker compose exec test-redis"
}

reset_rate_limits() {
  case "$REDIS_CLIENT_MODE" in
    local)
      local keys
      if ! keys="$(redis-cli -u "$REDIS_URL" --scan --pattern 'ratelimit:*')"; then
        die "failed to scan rate-limit keys in ${REDIS_URL}"
      fi
      if [[ -n "$keys" ]]; then
        printf '%s\n' "$keys" |
          xargs -r redis-cli -u "$REDIS_URL" DEL >/dev/null ||
          die "failed to delete rate-limit keys in ${REDIS_URL}"
      fi
      ;;
    compose)
      if ! docker compose -f "$COMPOSE_FILE" exec -T test-redis \
        sh -c "keys=\$(redis-cli --scan --pattern 'ratelimit:*') || exit 1; [ -z \"\$keys\" ] || redis-cli DEL \$keys >/dev/null"; then
        die "failed to clear rate-limit keys in compose service test-redis"
      fi
      ;;
    *)
      die "internal error: rate-limit client path not selected"
      ;;
  esac
}

wait_for_backend() {
  local attempts=90
  local i
  for ((i = 1; i <= attempts; i++)); do
    if backend_healthy; then
      return 0
    fi
    if [[ -f "$PID_FILE" ]]; then
      local pid
      pid="$(cat "$PID_FILE")"
      if ! kill -0 "$pid" >/dev/null 2>&1; then
        log "backend exited before becoming ready"
        tail -n 80 "$LOG_FILE" >&2 || true
        return 1
      fi
    fi
    sleep 1
  done
  log "backend did not become ready at ${BACKEND_URL}"
  tail -n 80 "$LOG_FILE" >&2 || true
  return 1
}

wait_for_compose_health() {
  local services=(rustchat-e2e-postgres rustchat-e2e-redis rustchat-e2e-s3)
  local service status i
  for service in "${services[@]}"; do
    for ((i = 1; i <= 60; i++)); do
      status="$(docker inspect --format '{{.State.Health.Status}}' "$service" 2>/dev/null || true)"
      if [[ "$status" == "healthy" ]]; then
        log "$service healthy"
        break
      fi
      if [[ "$i" == "60" ]]; then
        docker logs "$service" >&2 || true
        die "$service did not become healthy"
      fi
      sleep 2
    done
  done
}

start_services() {
  if [[ "${E2E_SKIP_SERVICES:-0}" == "1" ]]; then
    log "E2E_SKIP_SERVICES=1: using existing Postgres/Redis/S3"
    curl -fsS "${S3_ENDPOINT}/health" >/dev/null 2>&1 ||
      die "S3 endpoint ${S3_ENDPOINT} is not healthy"
    return 0
  fi

  require_cmd docker
  docker compose -f "$COMPOSE_FILE" up -d
  wait_for_compose_health
}

start_backend() {
  mkdir -p "$STATE_DIR"

  if backend_healthy; then
    if [[ "${E2E_REUSE_BACKEND:-0}" == "1" ]]; then
      log "reusing healthy backend at ${BACKEND_URL}"
      return 0
    fi
    die "something is already listening at ${BACKEND_URL}; set E2E_REUSE_BACKEND=1 to reuse it"
  fi

  [[ -x "$BACKEND_BIN" ]] || die "backend binary not found/executable: $BACKEND_BIN (build it with: cd backend && cargo build --bin rustchat)"

  log "starting backend on ${BACKEND_URL}"
  (
    export RUSTCHAT_ENVIRONMENT=development
    export RUSTCHAT_SERVER_HOST=127.0.0.1
    export RUSTCHAT_SERVER_PORT="$BACKEND_PORT"
    export RUSTCHAT_DATABASE_URL="$DATABASE_URL"
    export RUSTCHAT_REDIS_URL="$REDIS_URL"
    export RUSTCHAT_JWT_SECRET="$JWT_SECRET"
    export RUSTCHAT_ENCRYPTION_KEY="$ENCRYPTION_KEY"
    export RUSTCHAT_JWT_EXPIRY_HOURS=24
    export RUSTCHAT_AUTH_SESSION_ENFORCEMENT=false
    export RUSTCHAT_ADMIN_USER="$ADMIN_EMAIL"
    export RUSTCHAT_ADMIN_PASSWORD="$ADMIN_PASSWORD"
    export RUSTCHAT_CORS_ALLOWED_ORIGINS="${FRONTEND_URL},http://localhost:${FRONTEND_PORT}"
    export RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT"
    export RUSTCHAT_S3_BUCKET="$S3_BUCKET"
    export RUSTCHAT_S3_ACCESS_KEY="$S3_ACCESS_KEY"
    export RUSTCHAT_S3_SECRET_KEY="$S3_SECRET_KEY"
    export RUSTCHAT_S3_REGION=us-east-1
    export RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS=5
    export RUSTCHAT_LOG_LEVEL="${RUSTCHAT_LOG_LEVEL:-info}"
    exec "$BACKEND_BIN"
  ) >"$LOG_FILE" 2>&1 &
  echo "$!" >"$PID_FILE"

  wait_for_backend
  log "backend ready (pid $(cat "$PID_FILE"))"
}

stop_backend() {
  if [[ ! -f "$PID_FILE" ]]; then
    return 0
  fi

  local pid
  pid="$(cat "$PID_FILE")"
  rm -f "$PID_FILE"

  if kill -0 "$pid" >/dev/null 2>&1; then
    log "stopping backend (pid $pid)"
    kill "$pid" >/dev/null 2>&1 || true
    local i
    for ((i = 1; i <= 20; i++)); do
      kill -0 "$pid" >/dev/null 2>&1 || return 0
      sleep 0.5
    done
    kill -9 "$pid" >/dev/null 2>&1 || true
  fi
}

stop_services() {
  if [[ "${E2E_SKIP_SERVICES:-0}" == "1" ]]; then
    return 0
  fi
  if command -v docker >/dev/null 2>&1; then
    docker compose -f "$COMPOSE_FILE" down --volumes --remove-orphans >/dev/null 2>&1 || true
  fi
}

run_suite() {
  start_services
  start_backend
  trap 'stop_backend' EXIT INT TERM
  select_redis_client

  export PLAYWRIGHT_LIVE=1
  export PLAYWRIGHT_BACKEND_URL="$BACKEND_URL"
  export VITE_API_URL="${BACKEND_URL}/api/v1"
  export VITE_WS_URL="ws://127.0.0.1:${BACKEND_PORT}"
  # Install the E2E-only browser helpers (real WebSocket/store controls).
  # A normal `npm run build` never sets this, so the helper chunk is omitted.
  export VITE_E2E=true
  export E2E_API_URL="$BACKEND_URL/api/v1"
  export E2E_REDIS_URL="$REDIS_URL"
  export E2E_SKIP_SERVICES="${E2E_SKIP_SERVICES:-0}"
  export E2E_JWT_SECRET="$JWT_SECRET"
  export E2E_ADMIN_EMAIL="$ADMIN_EMAIL"
  export E2E_ADMIN_PASSWORD="$ADMIN_PASSWORD"
  export E2E_USER_EMAIL="$USER_EMAIL"
  export E2E_USER_PASSWORD="$USER_PASSWORD"
  export E2E_TEAM_NAME="$TEAM_NAME"
  export E2E_CHANNEL_GENERAL="$CHANNEL_GENERAL"
  export E2E_CHANNEL_RANDOM="$CHANNEL_RANDOM"

  local runs="${E2E_RUNS:-2}"
  local run
  local result_file
  log "running Playwright ${runs} time(s): ${*:-<default args>}"
  mkdir -p "$ROOT_DIR/frontend/test-results"
  rm -f "$ROOT_DIR/frontend/test-results"/live-run-*.json
  for ((run = 1; run <= runs; run++)); do
    log "Playwright run ${run}/${runs}"
    reset_rate_limits
    result_file="$ROOT_DIR/frontend/test-results/live-run-${run}.json"
    rm -f "$result_file"
    export PLAYWRIGHT_JSON_OUTPUT_FILE="$result_file"

    local playwright_status=0
    local results_status=0
    (cd "$ROOT_DIR/frontend" && npm run test:e2e -- "$@") || playwright_status=$?
    # Check every invocation, including failed ones, so a skipped or flaky
    # result cannot be hidden by a green exit code or a later run.
    node "$ROOT_DIR/scripts/check-e2e-results.mjs" "$result_file" || results_status=$?
    if ((playwright_status != 0 || results_status != 0)); then
      log "run ${run}/${runs} failed (playwright=${playwright_status}, result-check=${results_status})"
      exit 1
    fi
  done

  log "all ${runs} Playwright run(s) passed"
  stop_backend
  trap - EXIT INT TERM
}

case "${1:-}" in
  up)
    start_services
    start_backend
    log "stack ready: backend=${BACKEND_URL} frontend=${FRONTEND_URL}"
    log "run the suite with: scripts/e2e-live-stack.sh run -- e2e/auth.spec.ts e2e/composer.spec.ts --project=chromium"
    ;;
  down)
    stop_backend
    stop_services
    ;;
  run)
    shift
    # Accept both `run e2e/...` and `run -- e2e/...`; npm already adds its own
    # `--` separator before forwarding args to `playwright test`.
    if [[ "${1:-}" == "--" ]]; then
      shift
    fi
    run_suite "$@"
    ;;
  *)
    cat <<'EOF'
Usage: scripts/e2e-live-stack.sh <up|down|run> [-- playwright args]

  up    Start the infrastructure and backend.
  run   Start everything, run Playwright twice consecutively, then stop the backend.
  down  Stop the backend and remove the compose services/volumes.
EOF
    exit 2
    ;;
esac
