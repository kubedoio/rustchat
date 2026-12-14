# Quick Start

Get RustChat running locally in under 5 minutes.

## Prerequisites

| Tool | Minimum Version | How to Check |
|------|-----------------|--------------|
| Docker | 24.0+ | `docker --version` |
| Docker Compose | 2.20+ | `docker compose version` |
| Git | 2.30+ | `git --version` |
| RAM | 2 GB | — |

> **macOS / Windows:** Docker Desktop includes Docker Compose.
> **Linux:** Install `docker-ce` and `docker-compose-plugin` via your package manager.

## One-Command Start

The fastest way to evaluate RustChat. These commands use the **development**
Compose file, `docker-compose.yml`, which builds the images from source:

```bash
# 1. Clone and enter the repository
git clone https://github.com/kubedoio/rustchat.git
cd rustchat

# 2. Run the automated setup (creates .env, starts dependencies, installs tools)
./scripts/dev-setup.sh

# 3. Start all services from docker-compose.yml (builds locally)
docker compose up -d --build
```

That's it. The stack builds and starts in the background.

For a production-oriented single-host deployment, use the published-image Compose file. These commands use `docker-compose.prod.yml` and **never** `--build` (the file has no `build:` sections):

```bash
# Set required secrets and public URLs in .env first, then pin the release:
# RUSTCHAT_VERSION=0.5.1
docker compose -f docker-compose.prod.yml pull
docker compose -f docker-compose.prod.yml up -d
# Optional push sidecar (FCM/APNs):
# docker compose -f docker-compose.prod.yml --profile push pull
# docker compose -f docker-compose.prod.yml --profile push up -d
```

Unlike the development stack, the production file does not build locally: it
pulls the `ghcr.io/kubedoio/rustchat` images for the `RUSTCHAT_VERSION` tag and
exposes the web UI on port `8080` (API health through
`http://localhost:8080/api/v1/health/live`). See
[Deployment Guide](deployment.md) before exposing the service publicly.

### What the setup script does

`dev-setup.sh` automates the boring parts:
- Creates `.env` from `.env.example` if it doesn't exist
- Starts PostgreSQL, Redis, and RustFS (S3-compatible storage)
- Waits for PostgreSQL to be ready
- Runs database migrations (if `sqlx-cli` is installed)
- Installs frontend dependencies (if Node.js is available)

### Manual steps (if you prefer)

```bash
cp .env.example .env
# Edit .env and set required secrets (see below)
docker compose up -d --build          # docker-compose.yml (development)
```

## Required Secrets

Before first launch, edit `.env` and set these secrets:

```bash
# Generate with: openssl rand -hex 32
RUSTCHAT_JWT_SECRET=replace-me-with-a-long-random-secret
RUSTCHAT_ENCRYPTION_KEY=replace-me-with-a-long-random-32-byte-key

# S3 credentials (can be any random strings for local evaluation)
RUSTCHAT_S3_ACCESS_KEY=rustchat-local-access
RUSTCHAT_S3_SECRET_KEY=rustchat-local-secret
RUSTFS_ACCESS_KEY=rustchat-local-access
RUSTFS_SECRET_KEY=rustchat-local-secret

# First admin user (created automatically on first startup)
RUSTCHAT_ADMIN_USER=admin@rustchat.local
RUSTCHAT_ADMIN_PASSWORD=changeme-strong-password

# Bundled PostgreSQL password (required by docker-compose.prod.yml)
POSTGRES_PASSWORD=changeme-strong-postgres-password
```

> **Evaluation only:** The example values above are safe for local testing. For production, generate cryptographically random secrets.

## Access the Application

The table shows the **development** stack (`docker-compose.yml`). The production
file (`docker-compose.prod.yml`) publishes only the frontend on `8080` (plus
`8443/tcp` and `8443/udp` for calls), and its API is reached through the frontend
proxy on that same port.

| Service | URL | Description |
|---------|-----|-------------|
| **Web UI** | http://localhost:8080 | Main application |
| **API** | http://localhost:8080/api/v1 | REST API (through the frontend proxy) |
| **WebSocket** | ws://localhost:8080/api/v4/websocket | Realtime socket (only this path is upgraded by the frontend proxy) |
| **API Health** | http://localhost:8080/api/v1/health/live | Liveness probe (public) |
| **RustFS Console** | http://localhost:9001 | S3-compatible storage UI (development stack only) |

The development file also publishes the backend directly on
`http://localhost:3000` for debugging; nothing in the production stack is served
from that port on the host.

### First Login

After the backend starts (wait for `docker compose logs -f backend` to show "Server running"), log in with:

- **Email:** The value you set for `RUSTCHAT_ADMIN_USER`
- **Password:** The value you set for `RUSTCHAT_ADMIN_PASSWORD`

## Check Service Status

The following use the development `docker-compose.yml` (the default Compose
file); add `-f docker-compose.prod.yml` for the production stack.

```bash
# View all containers
docker compose ps

# Follow backend logs
docker compose logs -f backend

# Follow all logs
docker compose logs -f
```

## Stop the Environment

```bash
# Stop all containers (keeps data), docker-compose.yml
docker compose down

# Stop and remove all data (full reset)
docker compose down -v
```

| Command | Data Preserved? | Use When |
|---------|-----------------|----------|
| `docker compose down` | ✅ Yes | Daily shutdown |
| `docker compose down -v` | ❌ No | Clean slate / troubleshooting |
| `docker compose restart backend` | ✅ Yes | Config change, code rebuild |

## Common First-Run Issues

### "Backend container keeps restarting" or fails to start

Check logs: `docker compose logs backend`

- **Missing or empty secrets:**
  - **Symptom:** Docker Compose output shows `RUSTCHAT_JWT_SECRET is not set` or `RUSTCHAT_ENCRYPTION_KEY is not set`.
  - **Cause:** `.env` file is missing or the keys are empty.
  - **Fix:** Run `./scripts/dev-setup.sh` to initialize `.env` or run `cp .env.example .env` and edit `.env` to populate the secrets.
- **Port conflicts:**
  - **Symptom:** `Error starting userland proxy: listen tcp 127.0.0.1:3000: bind: address already in use` or similar for ports `8080`, `5432`, `6379`, `9000` or `9001`.
  - **Cause:** Another local service (e.g. host Postgres, Redis, or Node.js) is already listening on that port. Only the development `docker-compose.yml` publishes these ports; the production file publishes just `8080` and `8443`, so a `3000` conflict cannot come from `docker-compose.prod.yml`.
  - **Fix:** Identify and stop the conflicting service with `lsof -i :<port>`, or change the host side of the mapping in `docker-compose.yml` (for example `"${RUSTCHAT_BIND_HOST:-127.0.0.1}:3001:3000"` for the backend, keeping the container port at `3000`).

### "Cannot log in — user not found"

The admin user is created **only on first startup**. If you started without `RUSTCHAT_ADMIN_USER` set:

1. Stop and remove data volumes: `docker compose down -v`
2. Set `RUSTCHAT_ADMIN_USER` and `RUSTCHAT_ADMIN_PASSWORD` in `.env`
3. Start: `docker compose up -d --build` (development `docker-compose.yml`)

### "File uploads fail" or S3 connection errors

- **Symptom:** Upload spinner spins indefinitely, or backend logs show `Connection refused (os error 111)` or `S3 connection failed`.
- **Cause:** The `rustfs` object storage container is still starting, or credentials mismatch in `.env`.
- **Fix:**
  1. Check that RustFS is healthy: `docker compose ps rustfs`
  2. Verify that the credentials in `.env` match:
     - `RUSTCHAT_S3_ACCESS_KEY` must equal `RUSTFS_ACCESS_KEY`
     - `RUSTCHAT_S3_SECRET_KEY` must equal `RUSTFS_SECRET_KEY`

### Frontend shows "Unable to connect to server"

- **Symptom:** The Web UI displays a connection error/reconnecting message on first page load.
- **Cause:** The frontend container has started but the backend is still running migrations or waiting for Postgres.
- **Fix:** Check backend logs via `docker compose logs -f backend`. The backend logs `Server running on 0.0.0.0:3000` from **inside its container** — `3000` is not published by the production file; the browser reaches the API through the frontend proxy on `8080`. Once that line appears, refresh your browser.

## Next Steps

- [Deployment Guide](./deployment.md) — Evaluation vs production deployment
- [Development Guide](./development/README.md) — Running from source
- [Architecture Overview](./architecture/overview.md) — How the system works
- [Admin Configuration](./admin/configuration.md) — All environment variables
