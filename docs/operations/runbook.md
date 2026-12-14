# RustChat Operations Runbook

This runbook provides procedures for common operational tasks and incident response.

## Table of Contents

1. [Deployment](#deployment)
2. [Monitoring](#monitoring)
3. [Incident Response](#incident-response)
4. [Maintenance](#maintenance)

---

## Deployment

### First-Time Deployment

```bash
# 1. Generate secrets
export RUSTCHAT_JWT_SECRET="$(openssl rand -base64 48)"
export RUSTCHAT_ENCRYPTION_KEY="$(openssl rand -base64 48)"

# 2. Create environment file
cat > .env << EOF
RUSTCHAT_ENVIRONMENT=production
RUSTCHAT_SITE_URL=https://chat.example.com
RUSTCHAT_JWT_SECRET=${RUSTCHAT_JWT_SECRET}
RUSTCHAT_ENCRYPTION_KEY=${RUSTCHAT_ENCRYPTION_KEY}
RUSTCHAT_JWT_ISSUER=rustchat
RUSTCHAT_JWT_AUDIENCE=rustchat-users
RUSTCHAT_DATABASE_URL=postgres://user:pass@db:5432/rustchat
RUSTCHAT_REDIS_URL=redis://redis:6379
RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY=cookie
EOF

# 3. Start service (migrations run automatically)
./rustchat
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
export RUSTCHAT_PREVIOUS_VERSION=0.5.1
export RUSTCHAT_VERSION=0.5.2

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
docker compose -f docker-compose.prod.yml --profile push exec -T push-proxy \
  wget -qO- http://localhost:3000/health
docker compose -f docker-compose.prod.yml --profile push logs --tail=100 backend \
  | grep -i migration
```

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

# 1. Stop every target application container, keeping the database service.
docker compose -f docker-compose.prod.yml --profile push stop \
  backend frontend push-proxy

# 2. Restore the pre-upgrade dump into a fresh database. The shell and psql
#    both stop on the first error, and pg_restore uses --exit-on-error.
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "CREATE DATABASE rustchat OWNER rustchat;"
if ! docker compose -f docker-compose.prod.yml --profile push exec -T postgres \
  pg_restore -U rustchat -d rustchat --no-owner --no-privileges --exit-on-error \
  < "rustchat-pre-upgrade-${STAMP}.dump"; then
  echo "pg_restore failed; not starting the previous image" >&2
  exit 1
fi

# 3. Pin the previous image tag and start it. The old binary will not contain
#    the newer migrations, so the restored schema is the one it expects.
export RUSTCHAT_VERSION="${RUSTCHAT_PREVIOUS_VERSION}"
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

| Metric | Query | Alert Threshold |
|--------|-------|-----------------|
| Error Rate | `rate(rustchat_http_requests_total{status=~"5.."}[5m])` | > 1% |
| Latency p99 | `histogram_quantile(0.99, rate(rustchat_http_request_duration_seconds_bucket[5m]))` | > 500ms |
| DB Pool Saturation | `rustchat_db_pool_saturation_ratio` | > 0.8 |
| WS Connections | `rustchat_websocket_active_connections` | Per-node limit |
| Circuit Breaker | `rustchat_circuit_breaker_state_changes_total` | Any state change |
| RAG Indexing Duration | `rustchat_rag_indexing_duration_seconds` | Sustained increase |
| RAG Search Duration | `rustchat_rag_search_duration_seconds` | p99 > 500ms |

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
curl http://localhost:8080/api/v1/health/metrics
# Expected: Prometheus exposition format

# Stats (JSON)
curl http://localhost:8080/api/v1/health/stats
# Expected: {"websocket_connections":150,"active_users":42,"db_pool_saturation":0.3}
```

Direct container probes (for debugging only):

```bash
docker compose -f docker-compose.prod.yml exec -T backend \
  wget -qO- http://127.0.0.1:3000/api/v1/health/live
```

### Log Queries

```bash
# Error spikes
docker compose logs --no-log-prefix backend | jq 'select(.level=="ERROR")'

# Slow queries
docker compose logs --no-log-prefix backend | jq 'select(.fields.latency_ms > 1000)'

# Authentication failures
docker compose logs --no-log-prefix backend | jq 'select(.message | contains("Unauthorized"))'

# WebSocket events
docker compose logs --no-log-prefix backend | jq 'select(.span.name=="ws_handler")'

# Agent runtime events
docker compose logs --no-log-prefix backend | jq 'select(.target | contains("agent"))'

# RAG indexing/search events
docker compose logs --no-log-prefix backend | jq 'select(.target | contains("knowledge"))'
```

---

## Incident Response

### P1: Service Down

**Symptoms**: Health checks failing, 0% availability

```bash
# 1. Check if process is running
systemctl status rustchat

# 2. Check logs for startup errors
journalctl -u rustchat -n 100 --no-pager

# 3. Verify database connectivity
psql $RUSTCHAT_DATABASE_URL -c "SELECT 1"

# 4. Verify Redis connectivity
redis-cli -u $RUSTCHAT_REDIS_URL PING

# 5. Check port binding
ss -tlnp | grep 3000

# 6. Emergency restart
systemctl restart rustchat
```

### P2: High Error Rate

**Symptoms**: > 5% 5xx errors

```bash
# 1. Identify error types
docker compose logs --no-log-prefix backend | jq -r '.message' | sort | uniq -c | sort -rn | head -20

# 2. Check database performance
# Look for slow queries in PostgreSQL logs

# 3. Check Redis latency
redis-cli --latency -h redis

# 4. Check circuit breaker states
curl -s http://localhost:3000/api/v1/health/metrics | grep circuit_breaker

# 5. Scale up if needed (add backend replicas behind your load balancer)
```

### P3: Database Connection Exhaustion

**Symptoms**: "pool timed out" errors

```bash
# 1. Check current connections
psql -c "SELECT count(*) FROM pg_stat_activity WHERE application_name='rustchat';"

# 2. Check for idle connections
psql -c "SELECT pid, state, query_start, query FROM pg_stat_activity WHERE state='idle in transaction';"

# 3. Kill idle transactions (carefully!)
psql -c "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE state='idle in transaction' AND age(now(), query_start) > interval '5 minutes';"

# 4. Temporary fix: Increase pool size
export DB_POOL_MAX_CONNECTIONS=100
systemctl restart rustchat

# 5. Permanent fix: Check for connection leaks in code
```

### P4: WebSocket Connection Issues

**Symptoms**: Users reporting real-time updates not working

```bash
# 1. Check WebSocket connection count
curl http://localhost:3000/api/v1/health/stats | jq '.websocket_connections'

# 2. Check for connection limit violations
docker compose logs --no-log-prefix backend | grep "Too many connections"

# 3. Check Redis pub/sub
redis-cli PUBSUB CHANNELS | grep rustchat

# 4. Check cluster heartbeat
docker compose logs --no-log-prefix backend | grep "cluster heartbeat"

# 5. Test WebSocket directly
websocat ws://localhost:3000/api/v1/ws -H "Authorization: Bearer TOKEN"
```

### P5: OAuth Authentication Failure

**Symptoms**: Users can't log in via OAuth

```bash
# 1. Check circuit breaker state for OIDC
docker compose logs --no-log-prefix backend | grep "circuit.*oidc"

# 2. Test OIDC discovery
curl https://accounts.google.com/.well-known/openid-configuration | jq '.authorization_endpoint'

# 3. Check OAuth callback URL configuration
# Verify RUSTCHAT_SITE_URL matches registered redirect URI

# 4. Check for state parameter mismatches
docker compose logs --no-log-prefix backend | grep "OAuth state"

# 5. Reset circuit breaker (emergency)
# Restart affected node or wait for auto-recovery
```

### P6: Rate Limiting Too Aggressive

**Symptoms**: Legitimate users getting 429 errors

IP-based rate limits are hardcoded; they cannot be tuned via environment variables.

```bash
# 1. Identify source of high traffic (log-based diagnostics)
docker compose logs --no-log-prefix backend | grep -E "Too many (authentication|registration|WebSocket)" | jq -r '.fields.remote_addr // .ip // empty' | sort | uniq -c | sort -rn | head -10

# 2. Tune the per-account login sliding window if needed
# This only affects per-account auth throttling, not the IP-based middleware.
export RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE=20
systemctl restart rustchat
```

### P7: AI Agents Not Responding

**Symptoms**: Users mention an agent but no response appears

```bash
# 1. Confirm the runtime registered a provider
docker compose logs --no-log-prefix backend | grep -E "OpenAI LLM provider registered|agent runtime disabled"

# 2. Check provider and tool environment
docker compose exec backend printenv | grep -E 'RUSTCHAT_OPENAI_API_KEY|OPENAI_API_KEY|TAVILY_API_KEY'

# 3. Check for LLM errors or rate limits
docker compose logs --no-log-prefix backend | grep -Ei "agent|llm|rate limit|provider"

# 4. Verify the agent is assigned to the channel in the admin UI
# Admin Console > AI Agents > Agent detail > Channels

# 5. Restart after adding provider keys
docker compose restart backend
```

If the backend logs `No LLM providers configured; agent runtime disabled`, configure `RUSTCHAT_OPENAI_API_KEY` or `OPENAI_API_KEY` and restart the backend.

### P8: Knowledge Base Indexing Failure

**Symptoms**: Agent answers ignore uploaded documents, or knowledge base status remains unindexed

```bash
# 1. Check pgvector availability
psql $RUSTCHAT_DATABASE_URL -c "SELECT extname FROM pg_extension WHERE extname = 'vector';"

# 2. Check RAG metrics
curl http://localhost:3000/api/v1/health/metrics | grep rag

# 3. Check backend logs for ingestion failures
docker compose logs --no-log-prefix backend | grep -Ei "knowledge|embedding|vector|sync source"

# 4. Verify S3 access from backend configuration
docker compose logs --no-log-prefix backend | grep -Ei "s3|storage"

# 5. Retry sync from Admin Console > Knowledge Bases
```

Large RustShare folders can take seconds to minutes to index. If indexing repeatedly fails, verify S3 credentials, provider key validity, outbound network access, and the `pgvector` extension.

### P9: Agent Cost or Usage Spike

**Symptoms**: Provider usage increases suddenly, responses appear too often, or channels receive too many agent posts

```bash
# 1. Check agent-related logs
docker compose logs --no-log-prefix --since 1h backend | grep -Ei "agent|tokens|usage"

# 2. Disable optional web search tool if needed
unset TAVILY_API_KEY
systemctl restart rustchat
```

Agent rate limits are internal constants (10 requests/minute and 100,000 tokens/hour per agent) and are not configurable via environment variables.

Review agents with `respond_to_all` enabled, broad channel assignments, and large knowledge base assignments. Disable or narrow the agent in the admin UI before increasing provider limits.

---

## Maintenance

### Secret Rotation

```bash
# 1. Generate new secret
NEW_JWT_SECRET="$(openssl rand -base64 48)"

# 2. Redeploy with the new secret (brief maintenance window; see Upgrade above)
# Users will be logged out as tokens become invalid

# 3. Monitor for auth errors
watch 'docker compose logs --no-log-prefix backend | grep -c "Invalid token"'

# 4. Users will naturally re-authenticate
```

### Database Maintenance

```bash
# 1. Check table bloat
psql -c "SELECT schemaname, tablename, n_tup_ins, n_tup_upd, n_tup_del FROM pg_stat_user_tables ORDER BY n_tup_del DESC;"

# 2. Vacuum analyze
psql -c "VACUUM ANALYZE;"

# 3. Check index usage
psql -c "SELECT schemaname, tablename, indexname, idx_scan FROM pg_stat_user_indexes ORDER BY idx_scan DESC;"

# 4. Reindex if needed
psql -c "REINDEX INDEX CONCURRENTLY idx_name;"
```

### Redis Maintenance

```bash
# 1. Check memory usage
redis-cli INFO memory

# 2. Check key count
redis-cli DBSIZE

# 3. Find large keys
redis-cli --bigkeys

# 4. Expire old keys manually (if needed)
redis-cli EVAL "return redis.call('del', unpack(redis.call('keys', 'rustchat:oauth:code:*')))" 0
```

### Retention and Orphan S3 Cleanup

Retention cleanup removes expired posts and file records from the database and now also deletes the corresponding objects from S3-compatible storage.

An optional orphan scanner can periodically scan S3 for objects that have no matching row in the `files` table and delete them. Enable it when you want S3 storage to remain consistent with the database.

Configuration variables (set in `.env`):

| Variable | Default | Purpose |
|----------|---------|---------|
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED` | `false` | Enable the orphan scanner |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS` | `24` | Hours between scans |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE` | `1000` | S3 keys listed per page |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS` | `100` | Delay between pages (milliseconds) |

Enable the scanner:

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

**Back up both legs**, paired under one timestamp:

```bash
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"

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

# 3. Record the dump checksum, then copy both legs off-site (host-side mc to
#    the https:// off-site alias: same pairing, outside this failure domain).
sha256sum "rustchat-${STAMP}.dump" > "rustchat-${STAMP}.dump.sha256"
mc cp "rustchat-${STAMP}.dump" "offsite/rustchat-db/"
mc mirror --overwrite "/backups/rustchat/objects/${STAMP}/${BUCKET}" \
  "offsite/rustchat-objects/${BUCKET}"

# 4. Redis needs no backup (cache/sessions/pub-sub rebuild from PostgreSQL).
# 5. Back up .env, TLS keys and reverse-proxy config through your secret
#    manager — never inside the object bucket.
```

Cron does not inherit Compose's `.env` (Compose reads it for containers; it does
not export it to the scheduler), so the daily job must load it explicitly:
systemd `EnvironmentFile=/opt/rustchat/.env`, or a `chmod 700` wrapper doing
`set -a; . /opt/rustchat/.env; set +a`. `.env` holds the Postgres password and
S3/JWT keys — keep it mode 600. Retention, encryption (encrypted volume at rest,
`https://`/SSH in transit, never `mc --insecure`) and the off-site copy
requirement are defined in the admin guide; the sample daily job there enforces
14 local days and writes a `last-success` marker (alert at 26 hours). An empty
bucket is a valid snapshot: the job records `object_count=0` and still succeeds.

### Restore Procedure and Verification

Restore in this order: **database → objects → reference verification**, with the
application still stopped. Restore the custom-format dump into a **fresh
database**, never over the live one:

```bash
# NETWORK, CLIENT_IMAGE, S3_ENDPOINT_INTERNAL and BUCKET are exported above.

# 0. Start only the dependencies and wait for their healthchecks; keep
#    backend/frontend/push-proxy stopped.
docker compose -f docker-compose.prod.yml up -d --wait postgres rustfs

# 1. Database: recreate empty from template0 and restore the dump.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "CREATE DATABASE rustchat OWNER rustchat TEMPLATE template0;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore -U rustchat -d rustchat --no-owner --no-privileges --exit-on-error \
  < rustchat-YYYYMMDDTHHMMSSZ.dump

# 2. Objects: restore the snapshot with the SAME timestamp as the dump; create
#    the bucket first, as the drill scripts do.
docker run --rm --network "$NETWORK" \
  -v "/backups/rustchat/objects:/backup:ro" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT="$S3_ENDPOINT_INTERNAL" \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" -e SNAPSHOT="YYYYMMDDTHHMMSSZ" \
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
psql $RUSTCHAT_DATABASE_URL -c "CREATE EXTENSION IF NOT EXISTS vector;"

# Review recent agent runtime errors
docker compose logs --no-log-prefix --since 24h backend | grep -Ei "agent|llm|knowledge|embedding|tool"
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

# Example for 4 vCPU instance
export DB_POOL_MAX_CONNECTIONS=16
export DB_POOL_MIN_CONNECTIONS=4
```

### WebSocket Optimization

```bash
# Increase per-node connection limit (if memory allows)
# Update in database:
UPDATE server_config 
SET site = jsonb_set(site, '{max_simultaneous_connections}', '10')
WHERE id = 'default';

# Scale horizontally instead of vertically by running backend replicas behind
# your own load balancer. A single Compose host publishes the backend port once.
```

---

## Security Incident Response

### Suspected Breach

1. **Immediate Actions**:
   ```bash
   # Rotate all secrets immediately: update JWT/encryption keys in .env
   # (or your secret manager), then recreate the backend container:
   docker compose up -d backend
   ```

2. **Audit**:
   ```bash
   # Check auth logs
   docker compose logs --no-log-prefix --since 24h backend | jq 'select(.message | contains("auth"))'
   
   # Check for unusual access patterns
   docker compose logs --no-log-prefix backend | jq 'select(.fields.status | tonumber > 400)'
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
