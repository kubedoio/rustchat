# Configuration Reference

Complete reference for RustChat configuration options.

## Environment Variables

All configuration is done via environment variables with the `RUSTCHAT_` prefix.

### Core Settings

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_ENVIRONMENT` | No | `production` | Runtime mode: `development` or `production` |
| `RUSTCHAT_SITE_URL` | Yes | - | Public URL of your RustChat instance |
| `RUSTCHAT_JWT_SECRET` | Yes | - | Secret key for JWT signing (min 32 chars) |
| `RUSTCHAT_JWT_ISSUER` | Yes | - | JWT issuer claim |
| `RUSTCHAT_JWT_AUDIENCE` | Yes | - | JWT audience claim |
| `RUSTCHAT_JWT_EXPIRY_HOURS` | No | `24` | Access-token lifetime in hours |
| `AUTH_SESSION_ENFORCEMENT` | No | `false` | Reject legacy JWTs without `sid`/`jti`/`ver`. Privileged/admin routes already reject legacy JWTs while this is off. Temporary migration window; remove before GA (target 2027-03-31) |
| `RUSTCHAT_ENCRYPTION_KEY` | Yes | - | 32-byte key for sensitive data encryption |

### Database

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_DATABASE_URL` | Yes | - | PostgreSQL connection string |

Example:
```bash
RUSTCHAT_DATABASE_URL=postgres://user:password@localhost:5432/rustchat
```

### Redis

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_REDIS_URL` | Yes | - | Redis connection string |

Example:
```bash
RUSTCHAT_REDIS_URL=redis://localhost:6379/
```

### File Storage (S3-compatible)

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_S3_ENDPOINT` | Yes | - | S3 endpoint URL |
| `RUSTCHAT_S3_BUCKET` | Yes | - | S3 bucket name |
| `RUSTCHAT_S3_ACCESS_KEY` | Yes | - | S3 access key |
| `RUSTCHAT_S3_SECRET_KEY` | Yes | - | S3 secret key |
| `RUSTCHAT_S3_REGION` | No | `us-east-1` | S3 region |
| `RUSTCHAT_S3_PUBLIC_ENDPOINT` | No | - | Public endpoint used when file URLs must be rewritten for clients |

### CORS

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_CORS_ALLOWED_ORIGINS` | Production | - | Comma-separated allowed origins |
| `RUSTCHAT_ALLOW_DEV_CORS` | No | `false` | **Danger:** enables permissive CORS (`*`). Only for local development. |

Example:
```bash
RUSTCHAT_CORS_ALLOWED_ORIGINS=https://chat.example.com,https://app.example.com
```

Cross-origin requests are denied by default. For local development you must either set `RUSTCHAT_ALLOW_DEV_CORS=true` (never in production) or configure `RUSTCHAT_CORS_ALLOWED_ORIGINS` with the exact origins your frontend uses (e.g. `http://localhost:8080,http://localhost:5173`).

### Email delivery

Email is **not configured through environment variables**. SMTP/SES/SendGrid
settings are stored in the server configuration (mail provider settings) and
managed from the admin console or the admin email API. This keeps credentials
out of `.env` and lets an operator change the provider without a restart.

### Push Notifications

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_PUSH_PROXY_URL` | No | - | URL of push proxy service |

### Security

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY` | No | `cookie` | OAuth token delivery. Only `cookie` is accepted. |
| `RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED` | No | `true` | Enable rate limiting |
| `RUSTCHAT_SECURITY_RATE_LIMIT_AUTH_PER_MINUTE` | No | `10` | Auth endpoint rate limit |
| `RUSTCHAT_SECURITY_RATE_LIMIT_WS_PER_MINUTE` | No | `30` | WebSocket rate limit |
| `RUSTCHAT_SECURITY_TRUSTED_PROXIES` | No | - | Comma-separated proxy addresses/CIDRs whose `X-Forwarded-For`/`X-Real-IP` headers are trusted for per-IP rate limiting. Empty ignores forwarding headers. |
| `RUSTCHAT_METRICS_TOKEN` | No | - | Static bearer token for `/metrics` and `/stats`; unset or empty keeps both routes at `404`. |

### Legacy JWT migration window

`AUTH_SESSION_ENFORCEMENT` remains `false` by default in `v0.6.2` even though P2
staging evidence passed and #415 closed ([closeout](https://github.com/kubedoio/rustchat/issues/415)). Do not flip
the default without your own migration review.

Even with the flag off, legacy JWTs without a `sid` are rejected for
privileged/admin operations: `SYSTEM_MANAGE`/`ADMIN_FULL` permission checks,
v1 admin routes, legacy-aware role checks, role/bot/session administration, and
cross-user session management. Non-privileged routes (for example `GET
/api/v4/users/me`) continue to accept legacy tokens during the migration
window.

Legacy acceptance and privileged denials are observable:

- startup logs in `backend/src/main.rs` state the current enforcement mode and
  the 2027-03-31 target date;
- `rustchat_auth_legacy_jwt_accepted_total` counts accepted legacy JWTs;
- `rustchat_auth_legacy_jwt_privileged_denied_total` counts privileged
  authorization checks denied for legacy JWTs;
- acceptance also emits a rate-limited warning log.

Operators should watch the acceptance counter trend to zero before enabling
strict enforcement. P2 staging revocation evidence passed and #415 closed `completed` on 2026-12-24
([issue #415](https://github.com/kubedoio/rustchat/issues/415)); the default remains `false` for `v0.6.2`.

### Database pool

Both spellings are accepted; the prefixed name wins when both are set.

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_DB_POOL_MAX_CONNECTIONS` / `DB_POOL_MAX_CONNECTIONS` | No | `20` | Maximum connections in the pool |
| `RUSTCHAT_DB_POOL_MIN_CONNECTIONS` / `DB_POOL_MIN_CONNECTIONS` | No | `5` | Minimum idle connections |
| `RUSTCHAT_DB_POOL_ACQUIRE_TIMEOUT` / `DB_POOL_ACQUIRE_TIMEOUT` | No | `3` | Connection acquire timeout, seconds |
| `RUSTCHAT_DB_POOL_IDLE_TIMEOUT` / `DB_POOL_IDLE_TIMEOUT` | No | `600` | Idle connection timeout, seconds |
| `RUSTCHAT_DB_POOL_MAX_LIFETIME` / `DB_POOL_MAX_LIFETIME` | No | `1800` | Maximum connection lifetime, seconds |

### Feature flags

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_UNREAD_V2_ENABLED` | No | `false` | Unread-count v2 dual-write rollout |
| `RUSTCHAT_POST_UNREAD_WS_ENABLED` | No | `true` | Emit unread updates over WebSocket |
| `RUSTCHAT_TEAM_UNREAD_V2_ENABLED` | No | `true` | Team-level unread v2 |
| `RUSTCHAT_COLLAPSED_THREADS_ENABLED` | No | `true` | Collapse threads in channel view |
| `RUSTCHAT_POST_PRIORITY_ENABLED` | No | `false` | Post priority labels |
| `RUSTCHAT_THREAD_AUTO_FOLLOW` | No | `true` | Auto-follow threads you participate in |

### Retention

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_ENABLED` | No | `false` | Periodically delete S3 objects without a `files` row |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_INTERVAL_HOURS` | No | `24` | Scan interval |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_SIZE` | No | `1000` | S3 keys per list request |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_PAGE_DELAY_MS` | No | `100` | Delay between list pages |
| `RUSTCHAT_RETENTION_ORPHAN_SCAN_MIN_AGE_SECONDS` | No | `300` | Age before an object can be treated as orphaned |

### Realtime replay

Durable replay is opt-in (ADR-009). Off by default (`v0.6.2` P3 closeout kept the
default `false`); enable it deliberately per deployment after validation.

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `REALTIME_REPLAY_ENABLED` | No | `false` | Persist and replay WebSocket events |
| `REALTIME_REPLAY_RETENTION_HOURS` | No | `24` | Compaction cutoff |
| `REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION` | No | `10000` | Per-connection event cap |
| `REALTIME_REPLAY_FLUSH_INTERVAL_MS` | No | `250` | Max non-durable tail |
| `REALTIME_REPLAY_FLUSH_BATCH` | No | `128` | Rows per flush |

With replay enabled, a reconnect inside the retention window resumes without
loss; an unavoidable gap produces an explicit `resync_required` event. Watch
`realtime_replay_*` metrics and the replay alerts before enabling it in
production.

### Logging

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `RUST_LOG` | No | `info` | `tracing` filter; overrides the setting below |
| `RUSTCHAT_LOG_LEVEL` | No | `info` | Log level (error, warn, info, debug, trace) used when `RUST_LOG` is unset |

## Production Configuration

For production deployments, ensure:

```bash
# Environment
RUSTCHAT_ENVIRONMENT=production

# Security
RUSTCHAT_JWT_SECRET=<long-random-string-min-32-chars>
RUSTCHAT_ENCRYPTION_KEY=<32-byte-key>
RUSTCHAT_CORS_ALLOWED_ORIGINS=https://your-domain.com

# Security hardening
RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY=cookie
RUSTCHAT_SECURITY_RATE_LIMIT_ENABLED=true
```

## Docker Compose Example

See [Installation Guide](./installation.md) for complete Docker Compose configuration.

## Configuration Validation

The backend validates configuration at startup and will fail fast with clear error messages if required variables are missing or invalid.

Every variable documented here is forwarded by both Compose files. A new
backend setting that is not added to the Compose environment lists will fail
the executable-docs check (`docs:check-runbook`), because an operator setting
it in `.env` would otherwise be silently ignored.

---

*For security best practices: See [Security Guide](./security.md)*
