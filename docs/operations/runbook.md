# RustChat Operations Runbook

This runbook provides procedures for common operational tasks and incident response.

It covers the **supported deployment**: one host running the published images from
`docker-compose.prod.yml`. A short [bare-metal appendix](#appendix-bare-metal-unsupported)
records the alternative that is *not* shipped or supported. The local development
stack is the separate `docker-compose.yml` file, which builds from source.

## Table of Contents

1. [Deployment](#deployment)
2. [Monitoring](#monitoring)
3. [Incident Response](#incident-response)
4. [Maintenance](#maintenance)
5. [Appendix: Bare-Metal (Unsupported)](#appendix-bare-metal-unsupported)

---

## Deployment

### The shipped Compose topology

`docker-compose.prod.yml` runs six services from published images:

| Service | Published host port | Reachability |
|---|---|---|
| `frontend` | `8080:8080` | Serves the SPA and proxies `/api/*` to `backend:3000` |
| `backend` | none (container port `3000`) | Internal only; also publishes `8443/tcp` and `8443/udp` for calls media |
| `postgres` | none | `postgres:5432` on the Compose network |
| `redis` | none | `redis:6379` on the Compose network |
| `rustfs` | none | `http://rustfs:9000` on the Compose network |
| `push-proxy` | none | Optional, profile `push`; `http://push-proxy:3000` on the Compose network |

Images are `${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-backend|frontend|push-proxy:${RUSTCHAT_VERSION:-0.6.1}`.
The production file has **no `build:` sections**: never add `--build` to a
`docker compose -f docker-compose.prod.yml` command. Reach the API through the
published frontend port (`http://localhost:8080/api/v1/...`), or enter the
container (`docker compose -f docker-compose.prod.yml exec backend ...`) for a
container-internal probe.

### First-Time Deployment (Compose)

Run this from the deployment directory (for example `/opt/rustchat`) on the host.

```bash
# 1. Generate every required secret.
export POSTGRES_PASSWORD="$(openssl rand -hex 32)"
export RUSTCHAT_JWT_SECRET="$(openssl rand -hex 32)"
export RUSTCHAT_ENCRYPTION_KEY="$(openssl rand -hex 32)"
export RUSTCHAT_S3_ACCESS_KEY="$(openssl rand -hex 16)"
export RUSTCHAT_S3_SECRET_KEY="$(openssl rand -hex 32)"
export RUSTFS_ACCESS_KEY="${RUSTCHAT_S3_ACCESS_KEY}"
export RUSTFS_SECRET_KEY="${RUSTCHAT_S3_SECRET_KEY}"
export RUSTCHAT_ADMIN_PASSWORD="$(openssl rand -hex 24)"
export PUSH_PROXY_AUTH_KEY="$(openssl rand -hex 32)"
export RUSTCHAT_METRICS_TOKEN="$(openssl rand -hex 32)"

# 2. Write .env. Every ${VAR:?} in docker-compose.prod.yml must be present or
#    Compose refuses to render the config. The repository .env.example is the
#    full template; this is the minimum required set.
cat > .env << EOF
# Public identity
RUSTCHAT_SITE_URL=https://chat.example.com
RUSTCHAT_CORS_ALLOWED_ORIGINS=https://chat.example.com
RUSTCHAT_ENVIRONMENT=production

# Bundled database
POSTGRES_PASSWORD=${POSTGRES_PASSWORD}

# JWT / encryption
RUSTCHAT_JWT_SECRET=${RUSTCHAT_JWT_SECRET}
RUSTCHAT_JWT_ISSUER=rustchat
RUSTCHAT_JWT_AUDIENCE=rustchat-users
RUSTCHAT_ENCRYPTION_KEY=${RUSTCHAT_ENCRYPTION_KEY}

# S3-compatible storage. The backend talks to http://rustfs:9000 inside the
# Compose network. RUSTCHAT_S3_PUBLIC_ENDPOINT must be an origin a browser can
# actually reach, because presigned upload/download URLs are built from it.
# The bundled stack keeps RustFS private and the frontend proxy has no /s3
# route, so publish RustFS on its own hostname and point this at it (see
# docs/admin/reverse-proxy.md > Object storage). Uploads and downloads fail
# while this points at a host that does not serve RustFS.
RUSTCHAT_S3_PUBLIC_ENDPOINT=https://files.example.com
RUSTCHAT_S3_ACCESS_KEY=${RUSTCHAT_S3_ACCESS_KEY}
RUSTCHAT_S3_SECRET_KEY=${RUSTCHAT_S3_SECRET_KEY}
RUSTFS_ACCESS_KEY=${RUSTFS_ACCESS_KEY}
RUSTFS_SECRET_KEY=${RUSTFS_SECRET_KEY}

# First admin (created on first startup only)
RUSTCHAT_ADMIN_USER=admin@example.com
RUSTCHAT_ADMIN_PASSWORD=${RUSTCHAT_ADMIN_PASSWORD}

# Optional push sidecar (profile push)
PUSH_PROXY_AUTH_KEY=${PUSH_PROXY_AUTH_KEY}

# Optional: enables /api/v1/health/metrics and /stats; unset means both 404.
# docker-compose.prod.yml forwards it into the backend, so setting it here is
# enough — recreate the backend after changing it.
RUSTCHAT_METRICS_TOKEN=${RUSTCHAT_METRICS_TOKEN}

# Pin the release (leave unset to use the image default)
RUSTCHAT_VERSION=0.6.1
EOF
chmod 600 .env

# 3. Pull the published images and start the stack. Migrations run automatically
#    at backend startup; there is no build step for this file.
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d --wait
# Optional mobile push sidecar:
# docker compose -f docker-compose.prod.yml --profile push pull
# docker compose -f docker-compose.prod.yml --profile push up -d

# 4. Verify through the published frontend port.
curl -fsS http://localhost:8080/api/v1/health/live
curl -fsS http://localhost:8080/api/v1/health/ready
```

### Migration Policy

Database migrations live in `backend/migrations/` and are applied by the
backend at startup (`sqlx::migrate!`), before the process serves traffic. The
policy for every release is:

- **Append-only.** Never edit, rename, reorder or delete a migration that has
  shipped. SQLx records a checksum in `_sqlx_migrations`; changing a shipped
  file makes the next start fail closed on that checksum.
- **Expand/contract for destructive changes.** Add a nullable column (or a new
  table/index) in one release, backfill it in a bounded job or migration, switch
  reads and writes to it, and only drop/rename the old column or table in a
  **later** release. Never combine the switch and the drop in a single release:
  the previous image must still be able to run against the migrated schema for
  the rollback path to be meaningful.
- **Startup behaviour.** Pending migrations run inside SQLx's PostgreSQL
  advisory lock, so two backends starting at once serialize; the second waits
  rather than racing. The backend does not answer `/api/v1/health/ready` until
  every embedded migration applied successfully and none failed. A failed
  migration leaves the backend unready and the previous container stopped.
- **Back up before upgrading.** A pre-upgrade `pg_dump -Fc` is mandatory; it is
  the rollback source for destructive or unknown migrations.
- **Single-host limitation.** The supported topology is one Compose host. An
  upgrade is a **maintenance window**, not a rolling zero-downtime deploy: the
  old backend must stop before the new image starts on the same container port
  and against the same database.

### Upgrade (Maintenance Window)

The supported Compose deployment runs the published images
`ghcr.io/kubedoio/rustchat-{backend,frontend,push-proxy}:${RUSTCHAT_VERSION}`
(the prefix is `${RUSTCHAT_IMAGE_PREFIX}`). A zero-downtime rolling update is
**not** shipped for this topology; plan a short maintenance window and follow
the procedure below. `scripts/upgrade-rehearsal.sh` exercises the same steps in
CI and nightly on `main`.

**Before the window**

```bash
# 0. Record the version you are leaving (the tag currently pinned in .env, or
#    the RUSTCHAT_VERSION default in docker-compose.prod.yml) and pick the
#    published target release.
export RUSTCHAT_PREVIOUS_VERSION=0.6.0
export RUSTCHAT_VERSION=0.6.1

# This deployment also runs the mobile push sidecar. Keep `--profile push` on
# every Compose command below so push-proxy is pulled, stopped, upgraded,
# verified and rolled back with the rest. If you do not run push, drop
# `--profile push` and the `push-proxy` service name from the commands.
# Alternatively export COMPOSE_PROFILES=push once and omit the flag.

# 1. Read the release notes and confirm the migration policy was followed.
#    (CHANGELOG.md and the release assets on the GitHub Release.)

# 2. Take a pre-upgrade dump. Keep it outside the Compose project.
STAMP="$(date +%Y%m%dT%H%M%SZ)"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  pg_dump -U rustchat -Fc -d rustchat > "rustchat-pre-upgrade-${STAMP}.dump"
test -s "rustchat-pre-upgrade-${STAMP}.dump"

# 3. Pull the target images while the old version is still serving. With the
#    push profile this also pulls the push-proxy image.
docker compose -f docker-compose.prod.yml --profile push pull

# 4. Announce the window. Existing WebSocket connections drop when the backend
#    stops; clients reconnect automatically.
```

**During the window**

```bash
# 1. Stop every application container (Postgres/Redis/RustFS keep running).
docker compose -f docker-compose.prod.yml --profile push stop \
  backend frontend push-proxy

# 2. Start the target version. The backend applies pending migrations under
#    SQLx's advisory lock before it becomes ready.
docker compose -f docker-compose.prod.yml --profile push up -d

# 3. Wait for /live and /ready with a bounded loop through the frontend proxy.
deadline=$((SECONDS + 180))
until curl -fsS http://localhost:8080/api/v1/health/live >/dev/null 2>&1 \
  && curl -fsS http://localhost:8080/api/v1/health/ready >/dev/null 2>&1; do
  if (( SECONDS >= deadline )); then
    echo "backend did not become ready within 180s" >&2
    exit 1
  fi
  sleep 2
done
curl -fsS http://localhost:8080/api/v1/health/ready
# /ready returns 200 only when the database, Redis, object storage, email
# outbox and the embedded migration set are all healthy.

# 4. Confirm the running version, the push sidecar and the migration logs.
curl -fsS http://localhost:8080/api/v1/health/live
docker compose -f docker-compose.prod.yml --profile push ps
# push-proxy's own container listens on 3000; it is not published on the host.
docker compose -f docker-compose.prod.yml --profile push exec -T push-proxy \
  wget -qO- http://localhost:3000/health
docker compose -f docker-compose.prod.yml --profile push logs --tail=100 backend \
  | grep -i migration

# 5. Persist the release you actually started. Compose reads RUSTCHAT_VERSION
#    from the shell or .env. A later `docker compose up -d` from a fresh shell
#    without it falls back to the image default and silently reintroduces the
#    old images.
if grep -q '^RUSTCHAT_VERSION=' .env; then
  sed -i "s/^RUSTCHAT_VERSION=.*/RUSTCHAT_VERSION=${RUSTCHAT_VERSION}/" .env
else
  printf 'RUSTCHAT_VERSION=%s\n' "${RUSTCHAT_VERSION}" >> .env
fi
# Prove the rendered tags instead of trusting the shell.
docker compose -f docker-compose.prod.yml --profile push config | grep 'image:'
```

If you keep a dedicated `release.env` instead of `.env`, source it before every
Compose command (or pass `--env-file release.env`); an unsourced file has the
same effect as no pin at all. Persisting the tag is not a zero-downtime claim:
the stop/start above is still the maintenance window.

Record the measured outage (stop → `/ready`). The rehearsal fails above
`RUSTCHAT_UPGRADE_MAX_DOWNTIME_SECONDS` (default 120 seconds).

**Rollback**

Rollback is the previous `RUSTCHAT_VERSION` plus the pre-upgrade dump. Use it
when the new image is unhealthy or a destructive migration must be undone.
**Restoring the dump discards every write made after the dump**, so prefer a
forward fix for additive migrations if the new release already accepted
traffic.

```bash
# Fail fast: stop on the first failed restore step so a partial restore never
# reaches `docker compose up` with the previous image.
set -euo pipefail

# Preflight the exact pre-upgrade dump before any destructive command. Use the
# STAMP from the pre-upgrade dump taken "Before the window".
DUMP="rustchat-pre-upgrade-${STAMP}.dump"
test -s "$DUMP"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  pg_restore --list < "$DUMP" > /dev/null

# 1. Stop every target application container, keeping the database service.
docker compose -f docker-compose.prod.yml --profile push stop \
  backend frontend push-proxy

# 2. Restore the pre-upgrade dump into a scratch database and smoke-check it.
#    The live database is not dropped until this succeeds.
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat_restore;"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "CREATE DATABASE rustchat_restore OWNER rustchat TEMPLATE template0;"
if ! docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  pg_restore -U rustchat -d rustchat_restore --no-owner --no-privileges --exit-on-error \
  < "$DUMP"; then
  echo "pg_restore into rustchat_restore failed; live database untouched" >&2
  exit 1
fi
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc "SELECT 1"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM _sqlx_migrations"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM users"

# 3. Only now swap the verified scratch database into place.
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "ALTER DATABASE rustchat_restore RENAME TO rustchat;"

# 4. Pin the previous image tag, persist it, and start it. The old binary will
#    not contain the newer migrations, so the restored schema is the one it
#    expects. Without the .env pin, a later `up -d` from a fresh shell falls
#    back to the image default and reintroduces the bad release.
export RUSTCHAT_VERSION="${RUSTCHAT_PREVIOUS_VERSION}"
if grep -q '^RUSTCHAT_VERSION=' .env; then
  sed -i "s/^RUSTCHAT_VERSION=.*/RUSTCHAT_VERSION=${RUSTCHAT_VERSION}/" .env
else
  printf 'RUSTCHAT_VERSION=%s\n' "${RUSTCHAT_VERSION}" >> .env
fi
docker compose -f docker-compose.prod.yml --profile push config | grep 'image:'
docker compose -f docker-compose.prod.yml --profile push up -d
deadline=$((SECONDS + 180))
until curl -fsS http://localhost:8080/api/v1/health/live >/dev/null 2>&1 \
  && curl -fsS http://localhost:8080/api/v1/health/ready >/dev/null 2>&1; do
  if (( SECONDS >= deadline )); then
    echo "rollback backend did not become ready within 180s" >&2
    exit 1
  fi
  sleep 2
done
curl -fsS http://localhost:8080/api/v1/health/ready
```

Do not reuse a pre-upgrade dump after the target has written data unless losing
those writes is acceptable. If the failed migration is additive and the previous
image can still run against the expanded schema, roll forward with a patch
release instead.

---

## Monitoring

### Key Metrics

The HTTP metrics carry bounded labels: `method` (known verb, else `other`),
`route` (the matched route **template**, or `unmatched`) and `status` (the
status **class**, `1xx`–`5xx`). There is no `path` label and no raw-URI
labelling. Every query below uses those labels.

| Metric | Query | Alert Threshold |
|--------|-------|-----------------|
| Error Rate | `sum(rate(rustchat_http_requests_total{status="5xx"}[5m])) / sum(rate(rustchat_http_requests_total[5m]))` (recording rule `rustchat:http_5xx_ratio:rate5m`) | > 1% of total |
| Latency p99 | `histogram_quantile(0.99, sum by (le) (rate(rustchat_http_request_duration_seconds_bucket[5m])))` | > 500ms |
| Slowest routes | `topk(5, histogram_quantile(0.99, sum by (le, route) (rate(rustchat_http_request_duration_seconds_bucket[5m]))))` | Per-route SLO |
| In-flight requests | `rustchat_http_active_connections` | Host capacity |
| Rate-limit hits | `sum by (endpoint, limit_type) (rate(rustchat_rate_limit_hits_total[5m]))` | Sustained increase |
| DB Pool Saturation | `rustchat_db_pool_saturation_ratio` | > 0.8 |
| WS Connections | `rustchat_websocket_active_connections` | Per-node limit |
| Circuit Breaker | `rustchat_circuit_breaker_state_changes_total` | Any state change |
| RAG Indexing Duration | `histogram_quantile(0.95, sum by (le) (rate(rustchat_rag_indexing_duration_seconds_bucket[5m])))` | Sustained increase |
| RAG Search Duration | `histogram_quantile(0.99, sum by (le) (rate(rustchat_rag_search_duration_seconds_bucket[5m])))` | p99 > 500ms |

### Health Checks

The published Compose topology exposes the frontend on `8080` (`8443` is the
calls port); the backend itself is not published. Probe through the frontend
proxy:

```bash
# Liveness probe (public)
curl http://localhost:8080/api/v1/health/live
# Expected: {"status":"ok","version":"<build version>","uptime_seconds":3600}

# Readiness probe (public; 503 until dependencies and migrations are healthy)
curl http://localhost:8080/api/v1/health/ready
# Expected: 200 OK with all checks passing

# Metrics (Prometheus; nested under /api/v1/health)
curl -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/metrics
# Expected: Prometheus exposition format

# Stats (JSON)
curl -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/stats
# Expected: {"websocket_connections":150,"active_users":42,"db_pool_saturation":0.3}
```

`/api/v1/health/metrics` and `/api/v1/health/stats` require
`Authorization: Bearer $RUSTCHAT_METRICS_TOKEN`. A configured token with a
missing or wrong header returns **401** with `WWW-Authenticate: Bearer`. When
`RUSTCHAT_METRICS_TOKEN` is unset or blank, both routes return **404** — an
unconfigured deployment does not advertise them. `/live` and `/ready` stay
public.

`docker-compose.prod.yml` forwards the value into the backend container
(`- RUSTCHAT_METRICS_TOKEN=${RUSTCHAT_METRICS_TOKEN:-}`), so setting it in
`.env` is enough. Recreate the backend for it to take effect:

```bash
docker compose -f docker-compose.prod.yml up -d backend
```

Deployments that pin their own copy of the Compose file or use a derived
override must forward the variable themselves:

```yaml
# backend service environment override
- RUSTCHAT_METRICS_TOKEN=${RUSTCHAT_METRICS_TOKEN}
```

Prometheus must send the same header:

```yaml
scrape_configs:
  - job_name: rustchat
    metrics_path: /api/v1/health/metrics
    authorization:
      credentials: ${RUSTCHAT_METRICS_TOKEN}
    static_configs:
      # The frontend's published port proxies /api to the backend.
      - targets: ["127.0.0.1:8080"]
```

Direct container probes (for debugging only; `3000` is the backend's
container-internal port and is not published on the host):

```bash
docker compose -f docker-compose.prod.yml exec -T backend \
  wget -qO- http://127.0.0.1:3000/api/v1/health/live
```

### Log Queries

Backend logs are JSON. Request correlation is provided by the request-id
middleware: every request gets an `http.request` span carrying `request_id`,
`method` and `matched_path`, and the id is reflected in the `X-Request-ID`
response header. There is **no `ws_handler` span**; filter on the real span
fields instead of a handler name. Optional OTLP export is controlled by
`OTEL_EXPORTER_OTLP_ENDPOINT`.

```bash
# Error spikes
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.level=="ERROR")'

# Slow queries
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.fields.latency_ms > 1000)'

# Authentication failures
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.message | contains("Unauthorized"))'

# WebSocket traffic: the matched route template is on the request span.
# /api/v4/websocket is the path browsers use through the frontend proxy;
# /api/v1/ws is only reachable when the backend is addressed directly.
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.span.matched_path | test("/api/(v1/ws|v4/websocket)"))'

# Follow one request end to end (use the X-Request-ID response header value).
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.span.request_id=="<request-id>")'

# Agent runtime events
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.target | contains("agent"))'

# RAG indexing/search events
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq 'select(.target | contains("knowledge"))'
```

---

## Incident Response

### P1: Service Down

**Symptoms**: Health checks failing, 0% availability

```bash
# 1. Check container state, health and restart counts
docker compose -f docker-compose.prod.yml ps

# 2. Check logs for startup errors
docker compose -f docker-compose.prod.yml logs --tail=100 backend

# 3. Verify database connectivity through the service (no host port)
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_isready -U rustchat -d rustchat

# 4. Verify Redis connectivity
docker compose -f docker-compose.prod.yml exec -T redis redis-cli PING

# 5. Check port binding. Only 8080 (frontend) and 8443 tcp/udp (calls) are
#    published; 3000 is the backend's container-internal port.
ss -tlnp | grep -E ':(8080|8443)\b'
docker compose -f docker-compose.prod.yml port frontend 8080
docker compose -f docker-compose.prod.yml exec -T backend \
  wget -qO- http://127.0.0.1:3000/api/v1/health/live

# 6. Emergency restart of the application services (data services keep running)
docker compose -f docker-compose.prod.yml restart backend frontend
```

### P2: High Error Rate

**Symptoms**: > 5% 5xx errors

Confirm the ratio, not the raw rate:
`sum(rate(rustchat_http_requests_total{status="5xx"}[5m])) / sum(rate(rustchat_http_requests_total[5m])) > 0.05`
(this is what `RustchatHttp5xxRateCritical` evaluates).

```bash
# 1. Identify error types
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | jq -r '.message' | sort | uniq -c | sort -rn | head -20

# 2. Check database performance
# Look for slow queries in PostgreSQL logs

# 3. Check Redis latency
docker compose -f docker-compose.prod.yml exec -T redis redis-cli --latency

# 4. Check circuit breaker states (metrics require the bearer token)
curl -s -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/metrics | grep circuit_breaker

# 5. Scale up if needed (add backend replicas behind your own load balancer;
#    the single-host Compose file publishes the frontend once)
```

### P3: Database Connection Exhaustion

**Symptoms**: "pool timed out" errors

```bash
# 1. Check current connections
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT count(*) FROM pg_stat_activity WHERE application_name='rustchat';"

# 2. Check for idle connections
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT pid, state, query_start, query FROM pg_stat_activity WHERE state='idle in transaction';"

# 3. Kill idle transactions (carefully!)
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE state='idle in transaction' AND age(now(), query_start) > interval '5 minutes';"

# 4. Temporary fix: raise the pool size. docker-compose.prod.yml forwards the
#    pool variables into the backend. Put the prefixed name in .env (preferred;
#    the bare DB_POOL_MAX_CONNECTIONS is also accepted), then recreate the
#    backend. An exported shell value alone does not survive a fresh shell.
export RUSTCHAT_DB_POOL_MAX_CONNECTIONS=100
docker compose -f docker-compose.prod.yml up -d backend

# 5. Permanent fix: Check for connection leaks in code
```

### P4: WebSocket Connection Issues

**Symptoms**: Users reporting real-time updates not working

```bash
# 1. Check WebSocket connection count (requires the bearer token)
curl -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/stats | jq '.websocket_connections'

# 2. Check for connection limit violations
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep "Too many connections"

# 3. Check Redis pub/sub
docker compose -f docker-compose.prod.yml exec -T redis \
  redis-cli PUBSUB CHANNELS | grep rustchat

# 4. Check cluster heartbeat
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep "cluster heartbeat"

# 5. Test WebSocket through the published frontend port. The frontend only
#    forwards Upgrade headers for /api/v4/websocket; /api/v1/ws is a direct
#    backend route and is not proxied.
websocat ws://localhost:8080/api/v4/websocket -H "Authorization: Bearer TOKEN"
```

### P5: OAuth Authentication Failure

**Symptoms**: Users can't log in via OAuth

```bash
# 1. Check circuit breaker state for OIDC
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep "circuit.*oidc"

# 2. Test OIDC discovery
curl https://accounts.google.com/.well-known/openid-configuration | jq '.authorization_endpoint'

# 3. Check OAuth callback URL configuration
# Verify RUSTCHAT_SITE_URL matches registered redirect URI

# 4. Check for state parameter mismatches
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep "OAuth state"

# 5. Reset circuit breaker (emergency)
# Restart the backend container or wait for auto-recovery
docker compose -f docker-compose.prod.yml restart backend
```

### P6: Rate Limiting Too Aggressive

**Symptoms**: Legitimate users getting 429 errors

IP-based rate limits are hardcoded; they cannot be tuned via environment variables.

```bash
# 1. Identify source of high traffic (log-based diagnostics)
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep -E "Too many (authentication|registration|WebSocket)" \
  | jq -r '.fields.remote_addr // .ip // empty' | sort | uniq -c | sort -rn | head -10

# 2. Tune the per-account login sliding window. This only affects per-account
#    auth throttling, not the IP-based middleware. The Compose file forwards
#    RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE and
#    RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE; set it in .env, then recreate.
export RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE=20
docker compose -f docker-compose.prod.yml up -d backend

# 3. Confirm the rate-limit counter for the affected endpoint
curl -s -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/metrics \
  | grep 'rustchat_rate_limit_hits_total'
```

### P7: AI Agents Not Responding

**Symptoms**: Users mention an agent but no response appears

```bash
# 1. Confirm the runtime registered a provider
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep -E "OpenAI LLM provider registered|agent runtime disabled"

# 2. Check provider and tool environment
docker compose -f docker-compose.prod.yml exec backend printenv \
  | grep -E 'RUSTCHAT_OPENAI_API_KEY|OPENAI_API_KEY|TAVILY_API_KEY'

# 3. Check for LLM errors or rate limits
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep -Ei "agent|llm|rate limit|provider"

# 4. Verify the agent is assigned to the channel in the admin UI
# Admin Console > AI Agents > Agent detail > Channels

# 5. Restart after adding provider keys
docker compose -f docker-compose.prod.yml restart backend
```

If the backend logs `No LLM providers configured; agent runtime disabled`, set `RUSTCHAT_OPENAI_API_KEY` in `.env` (the Compose file forwards it) and restart the backend.

### P8: Knowledge Base Indexing Failure

**Symptoms**: Agent answers ignore uploaded documents, or knowledge base status remains unindexed

```bash
# 1. Check pgvector availability
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT extname FROM pg_extension WHERE extname = 'vector';"

# 2. Check RAG metrics (requires the bearer token)
curl -s -H "Authorization: Bearer $RUSTCHAT_METRICS_TOKEN" \
  http://localhost:8080/api/v1/health/metrics | grep rag

# 3. Check backend logs for ingestion failures
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep -Ei "knowledge|embedding|vector|sync source"

# 4. Verify S3 access from backend configuration
docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
  | grep -Ei "s3|storage"

# 5. Retry sync from Admin Console > Knowledge Bases
```

Large RustShare folders can take seconds to minutes to index. If indexing repeatedly fails, verify S3 credentials, provider key validity, outbound network access, and the `pgvector` extension.

### P9: Agent Cost or Usage Spike

**Symptoms**: Provider usage increases suddenly, responses appear too often, or channels receive too many agent posts

```bash
# 1. Check agent-related logs
docker compose -f docker-compose.prod.yml logs --no-log-prefix --since 1h backend \
  | grep -Ei "agent|tokens|usage"

# 2. Disable the optional web search tool by removing TAVILY_API_KEY from .env,
#    then recreate the backend.
docker compose -f docker-compose.prod.yml up -d backend
```

Agent rate limits are internal constants (10 requests/minute and 100,000 tokens/hour per agent) and are not configurable via environment variables.

Review agents with `respond_to_all` enabled, broad channel assignments, and large knowledge base assignments. Disable or narrow the agent in the admin UI before increasing provider limits.

---

## Maintenance

### Secret Rotation

```bash
# 1. Generate new secret
NEW_JWT_SECRET="$(openssl rand -hex 32)"

# 2. Update RUSTCHAT_JWT_SECRET in .env, then recreate the backend (brief
#    maintenance window; see Upgrade above). Users will be logged out as tokens
#    become invalid.
docker compose -f docker-compose.prod.yml up -d backend

# 3. Monitor for auth errors
watch 'docker compose -f docker-compose.prod.yml logs --no-log-prefix backend | grep -c "Invalid token"'

# 4. Users will naturally re-authenticate
```

### Database Maintenance

```bash
# 1. Check table bloat
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT schemaname, tablename, n_tup_ins, n_tup_upd, n_tup_del FROM pg_stat_user_tables ORDER BY n_tup_del DESC;"

# 2. Vacuum analyze
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c "VACUUM ANALYZE;"

# 3. Check index usage
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c \
  "SELECT schemaname, tablename, indexname, idx_scan FROM pg_stat_user_indexes ORDER BY idx_scan DESC;"

# 4. Reindex if needed
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c "REINDEX INDEX CONCURRENTLY idx_name;"
```

### Redis Maintenance

```bash
# 1. Check memory usage
docker compose -f docker-compose.prod.yml exec -T redis redis-cli INFO memory

# 2. Check key count
docker compose -f docker-compose.prod.yml exec -T redis redis-cli DBSIZE

# 3. Find large keys
docker compose -f docker-compose.prod.yml exec -T redis redis-cli --bigkeys

# 4. Expire old keys manually (if needed)
docker compose -f docker-compose.prod.yml exec -T redis \
  redis-cli EVAL "return redis.call('del', unpack(redis.call('keys', 'rustchat:oauth:code:*')))" 0
```


### Retention and Orphan S3 Cleanup

Retention cleanup removes expired posts and file records from the database and now also deletes the corresponding objects from S3-compatible storage.

An optional orphan scanner can periodically scan S3 for objects that have no matching row in the `files` table and delete them.

**Keep the orphan scanner disabled (`RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED=false`, the default) until upload reservation exists.** Upload paths write the S3 object before committing the `files` row (and, in the v4 upload paths, image variants before that insert; in v1, thumbnails upload asynchronously after the row insert). The scanner takes a session advisory lock for single-pass ownership and checks `last_modified` against `RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS` (default 300s), but that age filter is a grace heuristic, not a proven upper bound on upload-to-commit latency: a stalled upload older than the cutoff can have its object deleted before its `files` row commits.

Configuration variables (set in `.env`):

| Variable | Default | Purpose |
|----------|---------|---------|
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED` | `false` | Enable the orphan scanner (unqualified — keep `false` until upload reservation exists) |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS` | `24` | Hours between scans |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE` | `1000` | S3 keys listed per page |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS` | `100` | Delay between pages (milliseconds) |

If you deliberately accept that residual on a test/non-critical deployment, enable it only after reviewing the risk above:

```bash
RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED=true
# Optional tuning:
# RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS=24
# RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE=1000
# RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS=100
```

After changing these values, restart the backend. Monitor logs for lines from the retention/orphan-scan task.

### Frontend Container User Verification

The frontend container runs as the non-root `rustchat` user. Verify after deployment:

```bash
docker exec <frontend-container> id
# Expected output includes: uid=... rustchat gid=... rustchat
```

If the container is running as `root`, check `docker/frontend.Dockerfile` for the `USER rustchat` directive and rebuild the image.

### Backup and Restore

The canonical procedure — daily job, retention, encryption, off-site copy and
verification requirements — is [Backup and Restore](../admin/backup-restore.md).
This section is the operational summary.

**Declared targets.** RPO **24 hours**, conditional on the daily job running
**both** the database dump and the object mirror; RTO **1 hour** for the
procedure below with the backup set already reachable from the recovery host.
Compose ships no scheduler: the 24-hour RPO holds only while the operator's
daily job succeeds, so alert when its `last-success` marker is older than 26
hours. PITR is **operator-supplied** (WAL archiving, `wal_level`, base backups,
retention) and **not shipped**; do not claim a recovery point better than the
last dump.

**Reach the data services on the Compose network.** `docker-compose.prod.yml`
publishes only the frontend (`8080`) and calls media (`8443`) ports; PostgreSQL
and RustFS have no host port and are reachable only as `postgres:5432` and
`http://rustfs:9000`. Host-side `psql`/`mc` against `localhost` will not connect,
so run the object commands in a one-off client container on that network
(`docker compose exec` already enters the database container). From
`/opt/rustchat`, with the deployment variables exported:

```bash
cd /opt/rustchat
set -a; . ./.env; set +a     # interactive shell only; the scheduler loads .env itself
export NETWORK="${COMPOSE_PROJECT_NAME:-$(basename "$PWD")}_default"
export CLIENT_IMAGE="pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30"
export S3_ENDPOINT_INTERNAL="http://rustfs:9000"
export BUCKET="${RUSTCHAT_S3_BUCKET:-rustchat-uploads}"
# Confirm the names if the directory is not the Compose project name:
docker compose -f docker-compose.prod.yml ps
docker network ls | grep -F _default
```

Inside the network the S3 endpoint is the `rustfs` service, **not** the
browser-facing `RUSTCHAT_S3_ENDPOINT` from `.env`. The client image contains
`psql`/`pg_dump`/`pg_restore` but no `mc`, so bind-mount the pinned host client.

**Back up both legs**, paired under one timestamp. The default is **quiesced**:
stop the backend for the duration so no write or upload lands between the dump
and the mirror. The admin guide's script does this with an `EXIT` trap that
always restarts the backend; the summary below restarts it explicitly. An
online backup (`QUIESCE=false`) is crash-consistent only; the reconciliation
step is then mandatory and the job must not write `last-success` on a mismatch.

```bash
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"

# 0. Quiesce application writes (default). Dependencies stay up.
docker compose -f docker-compose.prod.yml stop backend

# 1. Database: custom format — the format the restore procedure and the
#    backup/restore drills are validated against.
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_dump -U rustchat -Fc -d rustchat > "rustchat-${STAMP}.dump"
test -s "rustchat-${STAMP}.dump"

# 2. Objects: pinned mc inside the Compose network, path-style addressing.
docker run --rm --network "$NETWORK" \
  -v "/backups/rustchat/objects/${STAMP}:/backup" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on
    mc mirror --overwrite "rustfs/${BUCKET}" "/backup/${BUCKET}"
  '

# 3. Reconcile: the dumped files rows and the mirrored keys must match. A
#    count-only check cannot detect a swapped or missing object; a mismatch
#    means this recovery point is not safe to mark successful.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -Atc "SELECT key FROM files ORDER BY key" \
  > "db-keys-${STAMP}.txt"
( cd "/backups/rustchat/objects/${STAMP}/${BUCKET}" \
  && find . -type f -printf '%P\n' | sort ) > "object-keys-${STAMP}.txt"
diff -u "db-keys-${STAMP}.txt" "object-keys-${STAMP}.txt" \
  || { echo "files rows and mirrored objects disagree" >&2; exit 1; }

# 4. Copy both legs off-site under the SAME timestamped prefix. A new prefix
#    per recovery point is never overwritten; --remove makes the mirror
#    authoritative, so a deleted object does not linger in the copy.
sha256sum "rustchat-${STAMP}.dump" > "rustchat-${STAMP}.dump.sha256"
mc cp "rustchat-${STAMP}.dump" "offsite/rustchat-db/${STAMP}/"
mc mirror --overwrite --remove "/backups/rustchat/objects/${STAMP}/${BUCKET}" \
  "offsite/rustchat-objects/${STAMP}/${BUCKET}"

# 5. Restart the application once the recovery point is complete.
docker compose -f docker-compose.prod.yml start backend

# 6. Redis needs no backup (cache/sessions/pub-sub rebuild from PostgreSQL).
# 7. Back up .env, TLS keys and reverse-proxy config through your secret
#    manager — never inside the object bucket.
```

Cron does not inherit Compose's `.env` (Compose reads it for containers; it does
not export it to the scheduler), so the daily job must load it explicitly:
systemd `EnvironmentFile=/opt/rustchat/.env`, or a `chmod 700` wrapper doing
`set -a; . /opt/rustchat/.env; set +a`. `.env` holds the Postgres password and
S3/JWT keys — keep it mode 600. Retention, encryption (encrypted volume at rest,
`https://`/SSH in transit, never `mc --insecure`) and the off-site copy
requirement are defined in the admin guide. The sample job implements 14 days
of **local** pruning and writes `last-success` only after both legs and the
reconciliation pass (alert at 26 hours); off-site prefixes are append-only and
weekly/monthly retention must be enforced by the target's lifecycle policy or a
reviewed prune. An empty bucket is a valid snapshot: the job records
`object_count=0`, the key reconciliation is empty on both sides, and it still
succeeds.

### Restore Procedure and Verification

Restore in this order: **database → objects → reference verification**, with the
application still stopped. The live database is not dropped until a scratch
restore has passed its smoke checks.

```bash
# NETWORK, CLIENT_IMAGE, S3_ENDPOINT_INTERNAL and BUCKET are exported above.

# 0. Preflight the exact recovery point, then stop the WHOLE application and
#    start only the dependencies. The dump and object snapshot share one
#    timestamp. `pg_restore --list` reads the archive header over stdin and
#    fails on a corrupt/truncated dump without touching PostgreSQL.
DUMP=/backups/rustchat/db/rustchat-YYYYMMDDTHHMMSSZ.dump
SNAPSHOT=YYYYMMDDTHHMMSSZ
test -s "$DUMP"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore --list < "$DUMP" > /dev/null
test -d "/backups/rustchat/objects/${SNAPSHOT}/${BUCKET}" \
  || { echo "object snapshot ${SNAPSHOT} is missing" >&2; exit 1; }
# A running backend reconnects and writes between the drop and the rename.
docker compose -f docker-compose.prod.yml stop backend frontend push-proxy
docker compose -f docker-compose.prod.yml up -d --wait postgres rustfs

# 1. Restore into a scratch database and smoke-check it. Never drop the live
#    database before this passes.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat_restore;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "CREATE DATABASE rustchat_restore OWNER rustchat TEMPLATE template0;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore -U rustchat -d rustchat_restore --no-owner --no-privileges --exit-on-error \
  < "$DUMP"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc "SELECT 1"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM _sqlx_migrations"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d rustchat_restore -Atc \
  "SELECT count(*) FROM users"

# Only now replace the live database with the verified scratch copy.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "ALTER DATABASE rustchat_restore RENAME TO rustchat;"

# 2. Objects: restore the snapshot with the SAME timestamp as the dump; create
#    the bucket first, as the drill scripts do. The preflight above already
#    proved the snapshot directory exists.
docker run --rm --network "$NETWORK" \
  -v "/backups/rustchat/objects:/backup:ro" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" -e SNAPSHOT="$SNAPSHOT" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on
    mc mb --ignore-existing "rustfs/${BUCKET}"
    mc mirror --overwrite "/backup/${SNAPSHOT}/${BUCKET}" "rustfs/${BUCKET}"
  '

# 3. Reference verification: every files row must have its object. The client
#    image has no jq, so key extraction runs on the host.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -Atc "SELECT key FROM files ORDER BY key" \
  > /tmp/files-keys.txt
docker run --rm --network "$NETWORK" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    mc ls --recursive --json "rustfs/${BUCKET}"
  ' > /tmp/object-keys.json
jq -r '.key' /tmp/object-keys.json | sort > /tmp/object-keys.txt
comm -23 /tmp/files-keys.txt /tmp/object-keys.txt   # must print nothing

# 4. Prove the whole path: both drills run in the client container and install
#    their own pinned mc (full commands: admin guide, Verification requirements).
docker run --rm --network "$NETWORK" \
  -v "$PWD:/work:ro" -w /work \
  -e PGHOST=postgres -e PGPORT=5432 -e PGUSER=rustchat \
  -e PGPASSWORD="$POSTGRES_PASSWORD" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_BUCKET="$BUCKET" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  --entrypoint bash "$CLIENT_IMAGE" \
  scripts/backup-restore-check.sh --with-objects
docker run --rm --network "$NETWORK" \
  -v "$PWD:/work:ro" -w /work \
  -e PGHOST=postgres -e PGPORT=5432 -e PGUSER=rustchat \
  -e PGPASSWORD="$POSTGRES_PASSWORD" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_BUCKET="$BUCKET" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  --entrypoint bash "$CLIENT_IMAGE" \
  scripts/dr-consistency-check.sh

# 5. Start the stack and wait for readiness.
docker compose -f docker-compose.prod.yml up -d
until curl -fsS http://localhost:8080/api/v1/health/ready >/dev/null; do sleep 2; done
```

Both drills create their own scratch database and write only under a unique
prefix in the bucket they are pointed at (`drills/e5-t5a-<pid>-<timestamp>/` or
`dr-drill/<pid>/`), removing it on exit — `backup-restore-check.sh` warns if
cleanup fails, while `dr-consistency-check.sh` ignores teardown errors, so check
for a leftover `dr-drill/` prefix after an interrupted run. They never open the
live `rustchat` database or modify an
existing object, but the writes are real and transient, so prefer a dedicated
drill/backup bucket. Both need the deployment's `RUSTCHAT_S3_*` variables; they
install their own pinned `mc` (or use `RUSTCHAT_MC_BIN`, mounted into the
client container).

Recovery evidence covers both legs. `Backup Restore` in `ci.yml`
(path-filtered) runs the database-free drill tests and
`scripts/backup-restore-check.sh --with-objects`; the nightly `DR Drill` runs
`scripts/dr-consistency-check.sh` on every scheduled `main` run; release
`Restore Evidence (P006)` runs `--with-objects` on the exact tagged commit. The
database leg proves schema objects (tables, columns, indexes, constraints,
sequences, views, triggers, enums, extensions, functions), sqlx migration
bookkeeping, row counts, content checksums and referential integrity; the object
leg proves the seeded object's size, sha256 and `files` row survive the round
trip. A measured local run (2026-12-14, PostgreSQL 16.16 + digest-pinned RustFS
1.0.0-alpha.99 + pinned `mc`) recorded 6/6 checks in `scripts/dr-consistency-check.sh`
and `ALL CHECKS PASSED` for `scripts/backup-restore-check.sh --with-objects`;
see the [admin guide](../admin/backup-restore.md#measured-drill-result-2026-12-14).

After any manual restore, run the same verification against the restored
database by diffing a fresh dump of it against a dump taken before the
incident, or re-run `scripts/backup-restore-check.sh` (it never touches
`DATABASE_URL`; see its header for connection variables).

### AI Agent Maintenance

```bash
# Confirm optional runtime configuration
grep -E 'RUSTCHAT_OPENAI_API_KEY|OPENAI_API_KEY|TAVILY_API_KEY|RUSTCHAT_AGENT_' .env

# Confirm pgvector for RAG
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -c "CREATE EXTENSION IF NOT EXISTS vector;"

# Review recent agent runtime errors
docker compose -f docker-compose.prod.yml logs --no-log-prefix --since 24h backend \
  | grep -Ei "agent|llm|knowledge|embedding|tool"
```

Maintenance checklist:
- Rotate LLM provider and tool keys with the regular secret rotation schedule.
- Review agent channel assignments after team or permission changes.
- Review knowledge base assignments after new sensitive documents are added.
- Confirm backups include both PostgreSQL and the S3 bucket that stores knowledge documents.

---

## Performance Tuning

### Database Optimization

```sql
-- Add index for common queries if missing
CREATE INDEX CONCURRENTLY IF NOT EXISTS idx_posts_channel_created 
ON posts(channel_id, created_at DESC);

-- Check for slow queries
SELECT query, mean_exec_time, calls 
FROM pg_stat_statements 
ORDER BY mean_exec_time DESC 
LIMIT 10;
```

### Connection Pool Tuning

```bash
# Formula: max_connections = (CPU cores * 2) + effective_spindle_count
# For cloud: max_connections = vCPU * 4

# Example for a 4 vCPU instance. Prefixed names are preferred; the bare
# DB_POOL_* names are accepted as a fallback. docker-compose.prod.yml forwards
# both, so set these in .env and recreate the backend.
export RUSTCHAT_DB_POOL_MAX_CONNECTIONS=16
export RUSTCHAT_DB_POOL_MIN_CONNECTIONS=4
```

### WebSocket Optimization

```bash
# Increase per-node connection limit (if memory allows)
# Update in database:
UPDATE server_config 
SET site = jsonb_set(site, '{max_simultaneous_connections}', '10')
WHERE id = 'default';

# Scale horizontally instead of vertically by running backend replicas behind
# your own load balancer. The shipped Compose topology publishes only the
# frontend (8080); the backend port stays internal.
```

---

## Security Incident Response

### Suspected Breach

1. **Immediate Actions**:
   ```bash
   # Rotate all secrets immediately: update JWT/encryption keys in .env
   # (or your secret manager), then recreate the backend container:
   docker compose -f docker-compose.prod.yml up -d backend
   ```

2. **Audit**:
   ```bash
   # Check auth logs
   docker compose -f docker-compose.prod.yml logs --no-log-prefix --since 24h backend \
     | jq 'select(.message | contains("auth"))'

   # Check for unusual access patterns
   docker compose -f docker-compose.prod.yml logs --no-log-prefix backend \
     | jq 'select(.fields.status | tonumber > 400)'
   ```

3. **Notify**:
   - Security team
   - Users (if data affected)

---

## Contact & Escalation

| Severity | Response Time | Contact |
|----------|--------------|---------|
| P1 (Service Down) | 15 minutes | On-call engineer |
| P2 (Degraded) | 1 hour | Engineering team |
| P3 (Minor) | 4 hours | Engineering team |
| Security | Immediate | Security team |

---

## Appendix: Bare-Metal (Unsupported)

> **Not supported, not shipped.** The project publishes no systemd unit, no
> install script and no zero-downtime procedure for a bare-metal install. This
> appendix only records what an operator takes on by choosing that path;
> nothing below is exercised by CI, and the maintenance-window upgrade
> procedure above does not apply to it. Use the Compose deployment instead
> unless you have a specific reason not to.

A bare-metal deployment is operator-managed: build the backend from source,
run it under your own supervisor, and serve the built frontend with your own
web server.

```bash
# Build (from the repository root)
cargo build --release --manifest-path backend/Cargo.toml
npm --prefix frontend ci --ignore-scripts
npm --prefix frontend run build
```

You then supply, yourself:

- a supervisor (systemd or equivalent) with `RUSTCHAT_*` environment variables
  matching the Compose file, including `RUSTCHAT_SERVER_HOST=0.0.0.0`,
  `RUSTCHAT_SERVER_PORT=3000` and the database/Redis/S3 URLs;
- PostgreSQL, Redis and S3-compatible storage endpoints reachable from the
  backend;
- a web server that serves `frontend/dist` and proxies `/api/*` to the backend
  listen port;
- backups, log shipping, TLS termination, restarts and upgrades.

Because no systemd unit ships, `systemctl` examples are deliberately absent
from this runbook: there is no `rustchat` unit to manage. Target the Compose
services with `docker compose -f docker-compose.prod.yml ...` as documented
above.
