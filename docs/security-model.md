# Security Model

## Authentication and Sessions

RustChat uses JWT tokens for authentication:

- Tokens are signed with `RUSTCHAT_JWT_SECRET` (HS256)
- Token expiry is configurable (default 24 hours)
- Passwords are hashed with Argon2id
- OAuth/OIDC SSO is supported via configurable providers. SAML and LDAP compatibility endpoints are present, but backend operations are not implemented in this build.

### WebSocket Authentication

WebSocket connections accept tokens via:
- `Authorization: Bearer <token>` header (preferred)
- `Sec-WebSocket-Protocol` header fallback

Query-string token transport is rejected.

### Session Storage

JWTs authenticate requests. Redis stores realtime connection state, presence, and rate-limit state. PostgreSQL is the source of truth for users, teams, and permissions.

## Authorization

Role-based access control (RBAC) is implemented:

- `system_admin` — Full platform access
- `team_admin` — Team-level administration
- `channel_admin` — Channel-level administration
- Standard user roles

Permissions are checked at the API handler layer before reaching services.

### Delegated Administration Boundaries

- Only global administrators (`SYSTEM_MANAGE`/`ADMIN_FULL`) may modify a user
  holding `system_admin`, assign `system_admin`, or manage another user's
  sessions. `TEAM_MANAGE` does not grant cross-user session access.
- Delegated `org_admin`/`team_admin` operations on another user require both
  callers and target to have the same non-null `org_id`; unset organizations
  are denied unless the caller is a global administrator. Self accesses and
  existing self-service shortcuts remain allowed.
- Role and bot mutations (v4 roles/demote/promote/convert-to-bot, v1 admin
  updates, and OIDC role sync) share one policy and transactional change path.
  The last active `system_admin` cannot be demoted, deactivated, or deleted;
  the check runs under the same advisory lock as admin deactivation/soft-delete
  so concurrent requests cannot remove the final administrator.
- Bot conversion is presentation-only (`is_bot`): it is audited, follows the
  same hierarchy/organization checks, and intentionally leaves sessions intact
  because it does not change authorization claims or credentials.
- Custom profile attribute reads and writes follow the org-aware user target
  policy: self, global administrators, or same-organization admins with
  `USER_MANAGE`. Unrelated and cross-organization callers receive 403 without
  learning whether the target exists. The same-organization visibility rule is
  the default because fields have no per-field privacy metadata.
- `received_group` WebSocket events are targeted to current group members,
  system administrators, and linked team/channel administrators (including
  `channel_admin`), with deleted-group events falling back to administrators
  rather than former group members. Bookmark file references must exist, belong
  to the target channel, and be accessible to the caller.

### Legacy JWT Privileged-Route Mitigation

While `AUTH_SESSION_ENFORCEMENT` is off, sid-less legacy JWTs are still
accepted on non-privileged routes but are denied for privileged/admin
authorization checks, v1 admin routes, role and bot mutations, and cross-user
session management. Acceptance and privileged denials are counted by
`rustchat_auth_legacy_jwt_accepted_total` and
`rustchat_auth_legacy_jwt_privileged_denied_total`; startup logs report the
current mode and the 2027-03-31 removal target. The default remains off until
the #415 staging evidence and an approved rollout gate are available.

### Session and Role Revocation

System role changes (`PUT /api/v4/users/{id}/roles`, `POST /api/v4/users/{id}/demote`, `POST /api/v4/users/{id}/promote`, and `PATCH /api/v1/admin/users/{id}`) commit the new role, a `users.token_version` bump, and the revocation of all of that user's session rows in a single transaction. The handler then publishes the `auth:revoke` fence on Redis so other nodes' warm session and version cache entries fail validation immediately (they are invalidated, not physically removed), because v4 authorization reads the role claim from the signed token and the old tokens would otherwise keep their previous privileges until expiry. A request that does not change the stored role is a no-op: it writes nothing and revokes nothing, so idempotent client retries do not log the user out. OIDC role sync in the login callback uses the same role, `token_version` bump, and session-revocation transaction and `auth:revoke` fence when the synced role changes; an unchanged synced role is a no-op, and the new login's token is minted afterwards at the new version. Team and channel roles are resolved from the database on each request rather than from token claims, so changing them does not revoke sessions.

## Outbound Requests (SSRF)

Any URL that a user, tenant admin or remote server can influence (RustShare
sync source `base_url`, webhook and slash-command callbacks, Buzz relay URLs)
is fetched through `services::outbound_http::guarded_client` (or the
equivalent webhook helper). It allows only `http`/`https` without embedded
credentials, rejects private, loopback, link-local, CGNAT and other reserved
addresses and non-80/443 ports, resolves DNS once and pins the vetted
addresses, never follows redirects, and bypasses system proxies. The check runs
on every request, not only when the URL is saved.

Operators can let RustShare sync reach an internal instance by listing it in
`RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS` (comma-separated `host` or
`host:port`). Link-local addresses, including cloud metadata endpoints, stay
blocked even for trusted hosts.

Upstream response bodies and transport errors are logged, not returned to API
callers.

The rule is enforced in CI: `backend/clippy.toml` denies constructing
`reqwest` clients directly in the library crate, and a unit test catches
`Client::default()`, which clippy cannot target. A call site whose destination
is fixed or operator-configured must carry
`#[allow(clippy::disallowed_methods, reason = "...")]` explaining why the URL is
trusted.

## Dependency Security Process

- **Dependabot** monitors Cargo, npm, GitHub Actions, and Docker dependencies
- **cargo audit** runs in CI on every push and weekly to detect known vulnerable crates
- **npm audit** runs in CI for frontend dependencies
- **CodeQL** static analysis runs for Rust and JavaScript
- Security-related dependency updates are treated as high priority

## Vulnerability Reporting

**Do not open public issues for security vulnerabilities.**

Report privately via GitHub Security Advisories or contact maintainers directly. See `SECURITY.md` for full instructions.

## Supported Versions

RustChat is currently pre-1.0 and under active development.

| Version | Supported |
|---------|-----------|
| `main` (current development) | Yes |
| Latest tagged release | Yes |
| Older releases | No |

Before 1.0, minor version bumps may include breaking changes. Review `CHANGELOG.md` before upgrading.

## Nightly Stability Disclaimer

Nightly container images are built automatically from `main`. They are not guaranteed to be stable and should be used for testing only.

## Production Hardening Checklist

- [ ] Set `RUSTCHAT_ENVIRONMENT=production`
- [ ] Generate strong secrets (≥32 chars, high entropy, unique per secret)
- [ ] Set explicit `RUSTCHAT_CORS_ALLOWED_ORIGINS` (no wildcards)
- [ ] Only list hosts you control in `RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS`
- [ ] Use `RUSTCHAT_SECURITY_OAUTH_TOKEN_DELIVERY=cookie`
- [ ] Keep WebSocket tokens out of query strings; query-token transport is rejected by the server
- [ ] Enable rate limiting (on by default)
- [ ] Terminate TLS at a reverse proxy
- [ ] Forward `X-Forwarded-For` for accurate rate limiting
- [ ] Configure security headers (HSTS, X-Frame-Options, X-Content-Type-Options)

See [Security Deployment Guide](security-deployment-guide.md) for a complete hardening guide.
