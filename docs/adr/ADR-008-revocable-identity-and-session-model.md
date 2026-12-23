# ADR-008: Revocable Identity and Session Model

**Date:** 2026-12-08
**Status:** Accepted
**Acceptance:** Maintainer direction on 2026-12-08 ("proceed with Production-safe"),
with design inputs from the four 2026-12-08 maturity audits and
`docs/plans/2026-12-08-mattermost-parity-production-readiness.md`.
**Risk tier:** architectural (authentication/security model)
**Supersedes:** none
**Related:** ADR-010 (capability advertisement), `.governance/agent-contracts.yml`,
`backend/src/auth/**` (explicit-approval path)

## Context

RustChat issues stateless JWTs with no `jti`, session identifier or token
version (`backend/src/auth/jwt.rs:12-31`). The default lifetime is 24 hours
(`backend/src/config/mod.rs:778-780`). Consequences verified on `main`
@ `1d785ddf`:

- Logout only clears a cookie; a copied bearer token remains valid until `exp`.
- Administrative deactivation does not terminate an existing session.
- The WebSocket handshake validates signature and expiry only
  (`backend/src/api/websocket_core.rs:370-392`), so a deactivated or logged-out
  user keeps a live socket and continues to receive events.
- Session and personal-token endpoints are success-shaped no-ops
  (`backend/src/api/v4/users/sessions.rs:174-176`, `tokens.rs:6-31`).

This is disqualifying for production: access cannot be revoked after
offboarding, credential compromise, password change or device loss.

At the same time, the Mattermost clients this product targets treat the bearer
token as long-lived and do not implement a short-lived access/refresh cycle.
Any solution that silently shortens token life to minutes would break real
Mattermost mobile/desktop clients.

## Options considered

1. **Keep stateless JWTs and shorten lifetime to minutes.** Rejected: clients
   still cannot be revoked before expiry, and Mattermost clients would have to
   re-authenticate constantly because they do not refresh.
2. **Fully opaque server-side tokens only.** Rejected as the sole mechanism:
   it forces a database lookup on every request with no cache path and discards
   the existing signed-token interoperability. It is otherwise viable.
3. **JWT with session identity + server-side revocation state (chosen).**
   Preserve the JWT wire format and 24-hour maximum lifetime for client
   compatibility, but bind every token to a server-side session row and a
   per-user token version. Validate revocation on every authenticated request
   and on the WebSocket handshake, with a short-TTL cache in front of the
   database. Logout and deactivation revoke the session row; WebSockets are
   force-closed through a revocation channel.
4. **Token introspection endpoint per request.** Rejected: doubles request
   count and adds a network hop; the cache-backed session lookup achieves the
   same effect in-process.

## Decision

### Session state is authoritative

Add `user_sessions` as the source of truth for session validity:

| Column | Purpose |
|---|---|
| `id UUID PK` | Session id (`sid` claim) |
| `user_id UUID NOT NULL` | Owner, FK `users(id) ON DELETE CASCADE` |
| `token_version BIGINT NOT NULL` | Snapshot of `users.token_version` at issue time |
| `created_at`, `last_activity_at`, `expires_at` | Lifecycle |
| `revoked_at`, `revoked_reason` | Revocation record |
| `user_agent`, `ip_address` | Session list UI / audit (`client_id` can be added later) |

Add `users.token_version BIGINT NOT NULL DEFAULT 0`. Bumping it invalidates
every session for that user at once.

### Token claims

JWTs gain `sid`, `jti` and `ver` while keeping the existing `sub`, `iat` and
`exp` claims. The maximum access-token lifetime remains configurable and
defaults to the current 24 hours, because Mattermost clients expect it.
`ver` must equal the user's current `token_version`.

### Validation and revocation

Every authenticated HTTP request and every WebSocket handshake must verify:

1. signature and expiry (existing),
2. `sid` exists, is not revoked, and is not expired,
3. `ver` equals `users.token_version`,
4. the user is active and not deleted.

The check is cached under `sess:{sid}` and the user's current token version
under `uver:{user_id}`, both for a short TTL (default 60s, config). Revocation
writes the database row, **deletes/invalidates both `sess:{sid}` and
`uver:{user_id}` on the local node**, and publishes `auth:revoke` with
`{sid, user_id, reason}` on Redis. Every node consuming that event must evict
`sess:{sid}` and `uver:{user_id}` from its own cache **in addition to** closing
matching sockets with a documented close code. Closing sockets alone is
insufficient: a request handled by another node could otherwise be accepted from
a stale cache for up to the 60s TTL while the SLA claims ≤1s. Long-lived sockets
additionally revalidate every 5 minutes as a backstop.

Fail-closed rule: if the cache is unavailable, fall back to the database. If
both are unavailable, reject authenticated requests rather than assume validity.

### Revocation triggers

Bump `users.token_version` and/or revoke sessions on: logout (this device),
logout-all, admin deactivation, admin password reset, user password change,
MFA reset, and explicit admin "revoke sessions".

### Personal access tokens

Personal access tokens become first-class rows (`user_tokens`): hashed secret,
scopes, expiry, last-used timestamp, revocation. The v4 token endpoints map to
them instead of returning success-shaped no-ops. Bot tokens keep their existing
separate path.

### Compatibility

The login response shape and bearer-token usage are unchanged, so Mattermost
clients continue to work. New session/token endpoints implement the
Mattermost v4 shapes. Legacy tokens issued before this change have no `sid` and
are rejected after rollout; `AUTH_ALLOW_LEGACY_TOKENS` (default `false`) exists
only for an orderly migration window and must be removed before GA.

### Rollout

1. Expand-only migration (tables and column, no destructive change).
2. Ship validation behind `AUTH_SESSION_ENFORCEMENT` (default `off`, audit-only
   logging). Privileged/admin routes reject sid-less legacy JWTs even while the
   flag is off.
3. Turn on in staging; verify revoke-this-device, revoke-all, deactivation,
   WS force-close and cache invalidation. This staging evidence is tracked under
   #415 and remains pending as of 2026-12-23.
4. Turn on in production once staging evidence and maintainer approval are
   recorded; remove the legacy-token escape hatch before GA, with 2027-03-31 as
   the documented target.

### E8 authorization and migration hardening (2026-12-23)

The December 2026 security review added the following normative clarifications
to this decision:

- **Delegated-admin boundaries:** organization-scoped delegated administration
  requires matching non-null `org_id` values; global administration remains
  required to modify a `system_admin`, assign `system_admin`, or manage another
  user's sessions. Bot conversion is presentation-only, audited, and keeps
  sessions because it does not change authorization claims.
- **Serialized role changes:** every role writer (v4 roles/demote/promote, v1
  admin user update, and OIDC role sync) uses the transactional role-change
  path that bumps `token_version`, revokes sessions, and publishes `auth:revoke`.
  It shares the admin advisory lock and refuses to remove the last active
  `system_admin`.
- **Legacy JWT migration:** while `AUTH_SESSION_ENFORCEMENT` is `false`,
  sid-less legacy JWTs are denied on privileged/admin routes (permission checks
  for `SYSTEM_MANAGE`/`ADMIN_FULL`, v1 admin routes, role/bot changes, and
  cross-user session management) and remain accepted only on non-privileged
  routes during the migration window. Acceptance and privileged denial are
  observable through startup logs and the
  `rustchat_auth_legacy_jwt_accepted_total` and
  `rustchat_auth_legacy_jwt_privileged_denied_total` metrics. The escape hatch
  remains targeted for removal by 2027-03-31; flipping the default is gated on
  #415 staging evidence and maintainer approval, which are not claimed here.

## Consequences

- **Positive:** immediate revocation; deactivation actually terminates access;
  real session and token management; auditable login/session history.
- **Cost:** one cached lookup per authenticated request; a new table and index;
  Redis pub/sub used for revocation propagation (revocation is also enforced by
  the 5-minute socket backstop and by per-request database checks).
- **Client impact:** no wire-format change for login; users may be asked to sign
  in once when legacy tokens are rejected.
- **Security posture:** cache TTL bounds worst-case stale acceptance to 60s for
  HTTP and 5 minutes for sockets if Redis pub/sub is down. The target SLA is
  ≤1s for HTTP and ≤5s for sockets under normal operation.
- **Follow-up:** MFA remains unimplemented and must be advertised as unsupported
  (ADR-010) until a separate decision implements it.

## Testing requirements

- Revocation matrix: logout-this-device, logout-all, deactivation, password
  change, token-version bump; each asserted at the HTTP and WebSocket layers.
- Cache invalidation and Redis-unavailable fallback.
- Two-node revocation: revoke a session on node A; the next HTTP request on
  node B is rejected in ≤1s with healthy Redis, proving both nodes evicted
  `sess:{sid}` and `uver:{user_id}` (not just closed sockets).
- Legacy token rejection and the escape-hatch flag.
- Session listing scoping (a user cannot list or revoke another user's sessions).
- Audit entries for login, logout, revoke, deactivate.
