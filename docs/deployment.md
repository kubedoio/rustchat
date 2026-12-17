# Deployment Guide

## Evaluation Deployment

The fastest way to run RustChat for evaluation or small teams is single-host Docker Compose.

### What You Get

| Component | Compose limit | Purpose |
|-----------|---------------|---------|
| Backend | 2 CPU, 2 GB | API server, WebSocket hub, business logic |
| Frontend | 1 CPU, 512 MB | Nginx serving the Vue.js SPA |
| Push proxy (optional) | 1 CPU, 512 MB | FCM/APNs push sidecar (`--profile push`) |
| PostgreSQL | 2 CPU, 2 GB | Primary data store |
| Redis | 1 CPU, 512 MB | Pub/sub, sessions, rate limiting |
| RustFS (S3) | 1 CPU, 1 GB | File uploads and storage |

The production Compose file enforces these as `deploy.resources.limits`
(`cpus`/`memory`) on every service. Limits are ceilings, not reservations.

**Minimum host:** 4 GB RAM, 2 vCPU, 10 GB disk.
**Recommended:** 8 GB RAM, 4 vCPUs, 20 GB disk.

### Quick Start

The default `docker-compose.yml` is the development/evaluation stack: it builds
the backend and frontend from source, so `--build` belongs on that file only.

```bash
cp .env.example .env
# Set secrets (see Required Secrets below)
docker compose up -d --build          # docker-compose.yml: builds from source
```

For a production-oriented single-host deployment, use the standalone production Compose file. It runs published release images instead of building locally:

```bash
cp .env.example .env
# Set all required production secrets and public URLs (see the hardening
# checklist below), then pin the release version:
# RUSTCHAT_VERSION=0.6.1
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d
```

The production file has **no `build:` sections**. Never pass `--build` to a
`docker compose -f docker-compose.prod.yml` command: it would fail, because every
application service is an `image:` reference. `--build` is only meaningful for
the development `docker-compose.yml`.

Add `--profile push` to the `pull`/`up` commands to start the optional
push-proxy sidecar.

The production Compose file does not publish PostgreSQL, Redis, or RustFS management ports to the host. Only the web frontend (`8080`) and calls media ports (`8443/tcp` and `8443/udp`) are exposed by default.

### Published Images

The production Compose file references published images, one per application
service, sharing an image prefix and release tag:

```text
${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-backend:${RUSTCHAT_VERSION:-<VERSION>}
${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-frontend:${RUSTCHAT_VERSION:-<VERSION>}
${RUSTCHAT_IMAGE_PREFIX:-ghcr.io/kubedoio/rustchat}-push-proxy:${RUSTCHAT_VERSION:-<VERSION>}
```

- `RUSTCHAT_VERSION` selects the release tag. Its Compose default tracks the
  repository `VERSION` file; set it explicitly to control upgrades.
- `RUSTCHAT_IMAGE_PREFIX` points at a registry mirror or namespace (default
  `ghcr.io/kubedoio/rustchat`).
- PostgreSQL (`pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30`), Redis (`public.ecr.aws/docker/library/redis:7-alpine`), and RustFS
  are pinned by version tag **and** `@sha256:` digest.

There is no local `build:` path in the production file; run `pull` before
`up -d` so a missing or mis-typed `RUSTCHAT_VERSION` fails fast.


### Generate Required Secrets

```bash
# Add these to your .env file
RUSTCHAT_JWT_SECRET=$(openssl rand -hex 32)
RUSTCHAT_ENCRYPTION_KEY=$(openssl rand -hex 32)
POSTGRES_PASSWORD=$(openssl rand -hex 32)
RUSTCHAT_S3_ACCESS_KEY=$(openssl rand -hex 16)
RUSTCHAT_S3_SECRET_KEY=$(openssl rand -hex 32)
RUSTFS_ACCESS_KEY="${RUSTCHAT_S3_ACCESS_KEY}"
RUSTFS_SECRET_KEY="${RUSTCHAT_S3_SECRET_KEY}"
```

### Verify the Deployment

```bash
# All services healthy?
docker compose ps

# Production Compose
docker compose -f docker-compose.prod.yml ps

# Web UI and API health through the frontend proxy
curl -s -o /dev/null -w "%{http_code}" http://localhost:8080
# Expected: 200
curl -s http://localhost:8080/api/v1/health/live | jq .

# Calls media (when enabled): 8443/tcp and 8443/udp are published on the host.
```

---

## Production-Oriented Deployment

Before running RustChat in production:

Use `docker-compose.prod.yml` as the production baseline for single-host deployments. The default `docker-compose.yml` remains optimized for local development and exposes internal services for debugging.

The production file runs published images. Pull the release you intend to run, then start it:

```bash
export RUSTCHAT_VERSION=0.6.1   # or leave unset to use the repository VERSION
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d
# Optional mobile push sidecar:
# docker compose -f docker-compose.prod.yml --profile push pull
# docker compose -f docker-compose.prod.yml --profile push up -d
```

Every `${VAR:?}` in the production file must be set in `.env`; Compose refuses
to render the config otherwise. That covers `POSTGRES_PASSWORD`,
`RUSTCHAT_SITE_URL`, `RUSTCHAT_CORS_ALLOWED_ORIGINS`, the JWT/issuer/audience
and encryption keys, the public S3 endpoint/bucket keys, the RustFS keys, the
first admin credentials, and `PUSH_PROXY_AUTH_KEY`. The repository
`.env.example` file is the full template.

### 1. Environment Hardening Checklist

```bash
# .env production baseline
RUSTCHAT_ENVIRONMENT=production
RUSTCHAT_SITE_URL=https://chat.example.com
RUSTCHAT_CORS_ALLOWED_ORIGINS=https://chat.example.com

# Cryptographic secrets (generate fresh, min 32 chars)
RUSTCHAT_JWT_SECRET=$(openssl rand -hex 32)
RUSTCHAT_ENCRYPTION_KEY=$(openssl rand -hex 32)

# Bundled PostgreSQL credential used by docker-compose.prod.yml
POSTGRES_PASSWORD=$(openssl rand -hex 32)

# Security hardening (all forwarded by docker-compose.prod.yml)
RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY=cookie
RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=true
RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE=10
RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE=30
# Comma-separated proxy addresses/CIDRs whose forwarding headers are trusted.
# Leave empty when clients reach the backend directly.
RUSTCHAT_SECURITY_TRUSTED_PROXIES=
```

`docker-compose.prod.yml` forwards the security settings and the database pool
into the backend, so setting them in `.env` is enough (recreate the backend
after a change). Pool names accept the prefixed form (preferred) or the bare
fallback:

| Preferred | Fallback | Default |
|-----------|----------|---------|
| `RUSTCHAT_DB_POOL_MAX_CONNECTIONS` | `DB_POOL_MAX_CONNECTIONS` | 20 |
| `RUSTCHAT_DB_POOL_MIN_CONNECTIONS` | `DB_POOL_MIN_CONNECTIONS` | 5 |
| `RUSTCHAT_DB_POOL_ACQUIRE_TIMEOUT` | `DB_POOL_ACQUIRE_TIMEOUT` | 3 |
| `RUSTCHAT_DB_POOL_IDLE_TIMEOUT` | `DB_POOL_IDLE_TIMEOUT` | 600 |
| `RUSTCHAT_DB_POOL_MAX_LIFETIME` | `DB_POOL_MAX_LIFETIME` | 1800 |

`RUSTCHAT_OPENAI_API_KEY` and `TAVILY_API_KEY` are also forwarded; empty means
the optional agent runtime or web-search tool stays disabled.

| Setting | Development | Production | Why |
|---------|-------------|------------|-----|
| `RUSTCHAT_ENVIRONMENT` | `development` (explicit override) | `production` | Enables strict validation; default is `production` |
| `RUSTCHAT_SITE_URL` | `http://localhost:8080` | `https://...` | Required for OAuth callbacks |
| `CORS_ALLOWED_ORIGINS` | Permissive | Exact HTTPS domains | Prevents cross-origin attacks |
| `OAUTH_TOKEN_DELIVERY` | `cookie` | `cookie` | Secure one-time OAuth token exchange |
| `RATE_LIMIT_ENABLED` | `true` | `true` | Brute-force protection |

### 2. Reverse Proxy

Place a reverse proxy in front of RustChat for TLS termination and static asset serving.

#### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name chat.example.com;

    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;

    location / {
        proxy_pass http://frontend:8080;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

#### Caddy

```caddy
chat.example.com {
    reverse_proxy frontend:8080 {
        header_up Host {host}
        header_up X-Real-IP {remote}
        header_up X-Forwarded-For {remote}
        header_up X-Forwarded-Proto {scheme}
    }
}
```

#### Traefik

```yaml
# docker-compose.yml labels for Traefik
labels:
  - "traefik.enable=true"
  - "traefik.http.routers.rustchat.rule=Host(`chat.example.com`)"
  - "traefik.http.routers.rustchat.tls=true"
  - "traefik.http.routers.rustchat.tls.certresolver=letsencrypt"
  - "traefik.http.services.rustchat.loadbalancer.server.port=8080"
```

**Critical:** WebSocket upgrade headers must be forwarded for real-time messaging to work.

### 3. TLS / Certificates

Use Let's Encrypt (via Caddy or Traefik) or bring your own certificates. RustChat itself runs on HTTP internally — TLS is terminated at the reverse proxy.

---

## Environment Variables

The most critical variables for deployment:

| Variable | Required | Description |
|----------|----------|-------------|
| `RUSTCHAT_JWT_SECRET` | Yes | Secret for JWT signing (min 32 chars) |
| `RUSTCHAT_ENCRYPTION_KEY` | Yes | 32-byte key for sensitive data |
| `RUSTCHAT_SITE_URL` | Yes | Public HTTPS URL |
| `RUSTCHAT_CORS_ALLOWED_ORIGINS` | Yes (prod) | Comma-separated allowed origins |
| `RUSTCHAT_DATABASE_URL` | Yes | PostgreSQL connection string |
| `RUSTCHAT_REDIS_URL` | Yes | Redis connection string |
| `RUSTCHAT_S3_ENDPOINT` | Yes | S3-compatible storage endpoint |
| `RUSTCHAT_S3_BUCKET` | Yes | S3 bucket name |
| `RUSTCHAT_S3_ACCESS_KEY` | Yes | S3 access key |
| `RUSTCHAT_S3_SECRET_KEY` | Yes | S3 secret key |
| `POSTGRES_PASSWORD` | Yes (prod compose) | Password for the bundled PostgreSQL service |
| `RUSTCHAT_ADMIN_USER` | No | Auto-created admin email |
| `RUSTCHAT_ADMIN_PASSWORD` | No | Auto-created admin password |
| `RUSTCHAT_VERSION` | No | Published image tag (defaults to `VERSION`) |

For the complete reference, see [Admin Configuration](./admin/configuration.md).

---

## Backup and Restore

The full procedure — daily job, retention, encryption, off-site copies,
verification and the restore drill — lives in
[Backup and Restore](./admin/backup-restore.md). Summary:

- **RPO 24 hours**, conditional on the daily job running **both** the database
  dump and the object mirror; Compose ships no scheduler, so the claim holds
  only while your job succeeds.
- **RTO 1 hour** for the documented restore (database → objects → reference
  verification) when the backup set is already reachable from the recovery
  host.
- **PITR is not shipped.** WAL archiving (`wal_level`, `archive_mode`,
  `archive_command`, base backups and retention) is operator-supplied.

`docker-compose.prod.yml` publishes only the frontend (`8080`) and calls media
(`8443`) ports. PostgreSQL and RustFS are reachable only on the Compose network,
as `postgres:5432` and `http://rustfs:9000`, so object commands run in a one-off
client container and database commands use `docker compose exec`. From
`/opt/rustchat`:

```bash
cd /opt/rustchat
set -a; . ./.env; set +a
NETWORK="${COMPOSE_PROJECT_NAME:-$(basename "$PWD")}_default"   # see: docker network ls
CLIENT_IMAGE="pgvector/pgvector:pg16@sha256:e6d8e5e37ceb25639628e11ca011b90ff6f2b7beb9c2698b2575f3b0038a4c30"
BUCKET="${RUSTCHAT_S3_BUCKET:-rustchat-uploads}"
```

The client image ships `psql`/`pg_dump`/`pg_restore` but no `mc` (or `jq`), so
the pinned host client is bind-mounted and JSON is processed on the host.
Compose reads `.env` for containers but does not export it, so the scheduler
must load it itself (systemd `EnvironmentFile=/opt/rustchat/.env`, or a
`chmod 700` wrapper with `set -a; . /opt/rustchat/.env; set +a`). Keep `.env`
mode 600: it holds the database password and S3/JWT keys.

### PostgreSQL

Use the custom-format dump; it is the format the restore path and the recovery
drills are validated against:

```bash
# Backup (one timestamp pairs the dump with its object snapshot)
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_dump -U rustchat -Fc -d rustchat > "rustchat-${STAMP}.dump"
test -s "rustchat-${STAMP}.dump"

# Restore. Stop the whole application first (`docker compose ... stop backend
# frontend push-proxy`), start only the dependencies with `up -d --wait postgres
# rustfs`, and never drop the live database before a scratch restore passes.
DUMP=rustchat-YYYYMMDDTHHMMSSZ.dump
test -s "$DUMP"
docker compose -f docker-compose.prod.yml exec -T postgres \
  pg_restore --list < "$DUMP" > /dev/null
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
# Only now swap the verified scratch database into place.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = 'rustchat' AND pid <> pg_backend_pid();"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c "DROP DATABASE IF EXISTS rustchat;"
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -v ON_ERROR_STOP=1 -U rustchat -d postgres -c \
  "ALTER DATABASE rustchat_restore RENAME TO rustchat;"
```

The full ordered procedure, including the object snapshot and reference
verification, is in the [admin guide](./admin/backup-restore.md).

`tools/backup-postgres.sh` and `tools/restore-postgres.sh` remain as ad-hoc
plain-SQL helpers; they are not the recovery-evidence path and do not satisfy
the RPO/RTO procedure above.

### S3 / File Storage (RustFS)

Mirror the bucket with `mc` in the client container — the single supported tool
path, using the same pinned client release as the drill scripts:

```bash
# Backup: dated snapshot next to the dump (default bucket is rustchat-uploads)
STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
docker run --rm --network "$NETWORK" \
  -v "/backups/rustchat/objects/${STAMP}:/backup" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT=http://rustfs:9000 \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on
    mc mirror --overwrite "rustfs/${BUCKET}" "/backup/${BUCKET}"
  '

# Restore: the snapshot with the same timestamp as the database dump.
# Create the bucket first, as the drill scripts do.
SNAPSHOT="YYYYMMDDTHHMMSSZ"
docker run --rm --network "$NETWORK" \
  -v "/backups/rustchat/objects:/backup:ro" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT=http://rustfs:9000 \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" -e SNAPSHOT="$SNAPSHOT" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    set -euo pipefail
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on
    mc mb --ignore-existing "rustfs/${BUCKET}"
    mc mirror --overwrite "/backup/${SNAPSHOT}/${BUCKET}" "rustfs/${BUCKET}"
  '
```

Inside the network the endpoint is the `rustfs` service, not the browser-facing
`RUSTCHAT_S3_ENDPOINT` from `.env`. An empty bucket is a valid snapshot.

If your provider supports bucket versioning or object lock, enable it as
protection against accidental deletion — it complements, and does not replace,
the daily snapshot and its off-site copy.

### Restore order

1. **Dependencies** — stop `backend`, `frontend` and `push-proxy`, then
   `docker compose -f docker-compose.prod.yml up -d --wait postgres rustfs`
   and wait for both healthchecks.
2. **Database** — preflight the dump, restore the `-Fc` dump into a scratch
   database, smoke-check it, and only then drop/rename it over the live one.
3. **Objects** — create the bucket (`mc mb --ignore-existing`) and restore the
   matching bucket snapshot.
4. **Reference verification** — every `files` row must have its object, and the
   bytes must match the recorded sha256; then
   `scripts/backup-restore-check.sh --with-objects` and
   `scripts/dr-consistency-check.sh`, run in the client container, prove the
   path on the recovery host.

```bash
# Reference check: keys from the database, objects from the bucket. The client
# image has no jq, so extraction runs on the host.
docker compose -f docker-compose.prod.yml exec -T postgres \
  psql -U rustchat -d rustchat -Atc "SELECT key FROM files ORDER BY key" \
  > /tmp/files-keys.txt
docker run --rm --network "$NETWORK" \
  -v "$(command -v mc):/usr/local/bin/mc:ro" \
  -e RUSTCHAT_S3_ENDPOINT=http://rustfs:9000 \
  -e RUSTCHAT_S3_ACCESS_KEY -e RUSTCHAT_S3_SECRET_KEY \
  -e BUCKET="$BUCKET" \
  --entrypoint bash "$CLIENT_IMAGE" -c '
    mc alias set rustfs "$RUSTCHAT_S3_ENDPOINT" "$RUSTCHAT_S3_ACCESS_KEY" \
      "$RUSTCHAT_S3_SECRET_KEY" --api S3v4 --path on >/dev/null
    mc ls --recursive --json "rustfs/${BUCKET}"
  ' > /tmp/object-keys.json
jq -r '.key' /tmp/object-keys.json | sort > /tmp/object-keys.txt
comm -23 /tmp/files-keys.txt /tmp/object-keys.txt   # must print nothing
```

Start the application only after verification passes and wait for
`/api/v1/health/ready`.

### Redis

Redis is used as a cache and pub/sub broker. Data loss is acceptable — it rebuilds from PostgreSQL on restart. No backup required.

---

## Scaling

### Horizontal Scaling

Run multiple backend containers behind a load balancer. Redis pub/sub handles cross-instance WebSocket fan-out.

```yaml
# docker-compose.yml snippet
services:
  backend:
    deploy:
      replicas: 3
```

**Requirements for horizontal scaling:**
- Shared PostgreSQL (managed service recommended)
- Shared Redis (or Redis Cluster)
- Shared S3-compatible storage
- Load balancer with sticky sessions for WebSocket (or use Redis pub/sub for stateless fan-out)

### Realtime Recovery

WebSocket replay is best-effort. Each backend keeps a short in-memory replay buffer for recently disconnected clients, while Redis pub/sub handles live cross-instance fan-out. The replay buffer is not a durable event log and is lost on process restart. Clients and mobile integrations must treat `resync_required`, reconnect after deploy, or a reconnect outside the replay window as a signal to refresh state from the REST APIs.

### Database

Use a managed PostgreSQL service (AWS RDS, Google Cloud SQL, Azure Database) for high availability.

### File Storage

Use a scalable S3-compatible object store (AWS S3, Cloudflare R2, RustFS cluster).

### Calls

> **Limitation:** The WebRTC media plane is instance-local. A distributed SFU mesh is not yet implemented. For calls to work correctly in a multi-backend setup, clients should connect to the same backend instance or use an external TURN server.

---

## Further Reading

- [Admin Security Guide](./admin/security.md) — Full hardening checklist
- [Admin Configuration](./admin/configuration.md) — Complete environment variable reference
- [Admin Scaling Guide](./admin/scaling.md) — Advanced scaling strategies
- [Reverse Proxy Guide](./admin/reverse-proxy.md) — Detailed proxy configuration
