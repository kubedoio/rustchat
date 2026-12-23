# Contract: Identity and Sessions

Implements [ADR-008](../../../adr/ADR-008-revocable-identity-and-session-model.md).
This contract is normative for E2 and for any code that authenticates a request
or a socket.

## 1. Token format

JWT HS256 (unchanged algorithm) with claims:

| Claim | Type | Meaning |
|---|---|---|
| `sub` | string (UUID) | user id |
| `sid` | string (UUID) | `user_sessions.id` |
| `jti` | string (UUID) | unique token id |
| `ver` | integer | `users.token_version` at issue |
| `iat` | integer | issued-at |
| `exp` | integer | expiry, ≤ configured max (default 24h) |
| `iss` | string | server issuer (existing) |

No token may be issued without all of `sub`, `sid`, `jti`, `ver`.

## 2. Validation (every authenticated request and WS handshake)

Order, fail closed:

1. signature valid, `exp` in the future, `iss` matches;
2. `users.token_version == ver` (user row read or cached);
3. session `sid` exists, `revoked_at IS NULL`, `expires_at > now()`;
4. user `is_active` and not deleted.

Validation results are cached under `sess:{sid}` and the user's current token
version under `uver:{user_id}`, each for at most 60s. Revocation deletes both
keys on the local node and publishes `auth:revoke` with `{sid, user_id, reason}`.
Every node that consumes `auth:revoke` must evict `sess:{sid}` and
`uver:{user_id}` from its own cache in addition to closing matching sockets;
closing sockets alone does not stop an HTTP request on another node from being
served from a stale cache. On cache miss, read PostgreSQL. If PostgreSQL is
unavailable, return 503 — never treat the request as authenticated.

## 3. Revocation triggers

| Trigger | Effect |
|---|---|
| `POST /users/logout` | revoke current `sid` |
| `POST /users/{user_id}/sessions/revoke` | revoke listed sessions (own, or admin) |
| `POST /users/{user_id}/sessions/revoke/all` | revoke all sessions for user |
| admin deactivate | bump `token_version`, revoke all sessions |
| password change / reset | bump `token_version` and **either** reissue the acting session at the new version in the same transaction **or** revoke all sessions including the acting one; no session may survive with an old `ver` |
| MFA reset (future) | bump `token_version` |
| personal token revoke | revoke that token row only |

Password change/reset must not leave the acting session holding a pre-bump
`ver`: validation requires `ver == users.token_version`, so a survivor with the
old version would immediately fail. Choose (a) bump `token_version` and reissue
the acting session at the new version inside the same transaction, or (b)
include the acting session in the revocation. There is no "survives with old
`ver`" option.

## 4. HTTP endpoints

All paths under `/api/v4`. Shapes follow Mattermost v4.

| Method | Path | Behaviour |
|---|---|---|
| `GET` | `/users/{user_id}/sessions` | list active sessions; own user or admin; never returns tokens |
| `POST` | `/users/{user_id}/sessions/revoke` | revoke one session by id in the body |
| `POST` | `/users/{user_id}/sessions/revoke/all` | revoke every session |
| `GET` | `/users/{user_id}/tokens` | list personal access tokens (no secrets) |
| `POST` | `/users/{user_id}/tokens` | create token; secret returned exactly once |
| `GET` | `/users/tokens` | system-admin list of every user's tokens |
| `POST` | `/users/tokens/search` | system-admin search by description |
| `GET` | `/users/tokens/{token_id}` | metadata |
| `POST` | `/users/tokens/revoke` | revoke token by id in the body |
| `POST` | `/users/tokens/enable` | enable token by id in the body |
| `POST` | `/users/tokens/disable` | disable token by id in the body |

Paths verified against `backend/src/api/v4/users/mod.rs` (2026-12-11).

Rules:

- A non-admin may only act on their own `user_id`; otherwise `403`.
- Listing or revoking another user's sessions requires global
  `SYSTEM_MANAGE`/`ADMIN_FULL`; `TEAM_MANAGE` alone does not grant cross-user
  session access.
- Role changes through v4 roles/demote/promote, v1 admin user updates, and OIDC
  role sync share the transactional role-change path (role write,
  `token_version` bump, session revocation, `auth:revoke` publish) and enforce
  the organization-scoped role hierarchy plus last-active-`system_admin` guard.
- `GET /users/{user_id}/sessions` returns `[]` only when there are genuinely no
  sessions — never as a placeholder.
- Invalid/expired session ids return `404` or `400`, not `200`.

### Session object

```json
{
  "id": "<uuid>",
  "user_id": "<uuid>",
  "create_at": 0,
  "expires_at": 0,
  "last_activity_at": 0,
  "props": {}
}
```

No `token` field is ever returned by list/get.

### Token object

```json
{
  "id": "<uuid>",
  "user_id": "<uuid>",
  "description": "CI",
  "is_active": true,
  "create_at": 0,
  "expires_at": 0
}
```

Create response additionally contains `"token": "<plaintext>"`, once.

### Personal access token bearer authentication

A personal access token is accepted only as a **Bearer** credential in the
`Authorization` header. The `Authorization: Token` form, a bare `Authorization`
value, the `Token` header, and the `MMAUTHTOKEN` cookie remain JWT-only
transports; presenting a PAT through any of them returns `401`. A PAT is also
considered only when the value is not a valid session JWT. Session JWTs always
take the §2 path; a value that is both a well-formed JWT and a stored token is
validated as a JWT first.

PATs use the `rct_` prefix and are stored as SHA-256 hashes, so the plaintext
exists only once in the create response. Validation is fail closed:

1. look the row up by token hash;
2. `is_active = true`;
3. `expires_at` is null or in the future;
4. the owning user `is_active` and `deleted_at IS NULL`.

A disabled, revoked (hard-deleted), or expired token returns `401`. A
deactivated or deleted owner returns `401`. Lookup or user-read failures return
`503`, never an authenticated request. PAT validation does not consult
`users.token_version` or the session cache: revoking a token deletes the row,
and disabling it flips `is_active`, so the next request fails immediately.
Token material is never logged.

PAT authentication is wired through the shared extractors (`AuthUser`,
`MmAuthUser`, and `PolymorphicAuth`), so `is_pat` on `PolymorphicAuth` marks the
credential type without changing handler authorization rules.

## 5. WebSocket semantics

- Handshake runs the full §2 validation before `hello`.
- Every connection registers `(sid, connection_id, node_id)`.
- On `auth:revoke` matching `sid` or `user_id`, the node closes the socket with:
  - `4001` session revoked,
  - `4002` account deactivated,
  - `4003` token version changed.
- On every `auth:revoke`, each node also evicts `sess:{sid}` and
  `uver:{user_id}` from its local cache. Socket close and cache eviction are
  both required; socket close alone leaves cross-node HTTP acceptance possible
  for up to the 60s TTL.
- A backstop revalidation runs every 5 minutes; mismatch closes with the same
  codes.
- Revocation closes must not trigger automatic reconnect loops in clients; the
  server sends no `hello` after close.

### SLA

| Path | Normal | Degraded (Redis pub/sub down) |
|---|---|---|
| HTTP rejection | ≤ 1s | ≤ cache TTL (60s) |
| WS close | ≤ 5s | ≤ backstop (5 min) |

The ≤1s HTTP SLA is cross-node: it holds only because every node consuming
`auth:revoke` evicts `sess:{sid}` and `uver:{user_id}`, not just closes its own
sockets.

## 6. Error shape

All failures use the Mattermost-shaped error:

```json
{
  "id": "api.context.unauthorized",
  "message": "Invalid or expired session",
  "detailed_error": "",
  "request_id": "<request id>",
  "status_code": 401
}
```

## 7. Acceptance tests

1. `logout` revokes the current session; the same bearer token then returns 401.
2. `revoke-all` invalidates every token for the user, from a second client too.
3. Admin deactivation: existing HTTP token 401 and live socket closed ≤5s.
4. Password change bumps `token_version`; old tokens 401.
5. A user cannot list or revoke another user's sessions (403).
6. Cache invalidation: revoke is observed before the 60s TTL in the same process.
7. Redis unavailable: HTTP still rejects via database; no request is allowed
   through unvalidated.
8. Legacy token without `sid` is rejected when enforcement is on; flag-off mode
   logs and allows only non-privileged routes while rejecting privileged/admin
   routes (migration window only).
9. Personal token create/list/revoke round-trip; secret shown once and stored
   hashed.
10. Audit entries exist for login, logout, revoke, revoke-all, deactivate.
11. Two-node revocation: revoke on node A; the next HTTP request on node B is
    rejected in ≤1s with healthy Redis, because every node evicted
    `sess:{sid}` and `uver:{user_id}` — not merely closed sockets.

## 8. Rollout

`AUTH_SESSION_ENFORCEMENT` controls whether tokens without a `sid` — issued
before the session model — are still accepted:

- `off` (default, migration window) — new-format tokens are always validated by
  §2; legacy tokens without `sid` are accepted only on non-privileged routes
  during the migration window. Legacy JWTs are rejected for privileged/admin
  operations (`SYSTEM_MANAGE`/`ADMIN_FULL`, v1 admin routes, role/bot changes,
  and cross-user session management) even while this flag is off. Each
  acceptance is logged and counted by
  `rustchat_auth_legacy_jwt_accepted_total`; privileged denials are counted by
  `rustchat_auth_legacy_jwt_privileged_denied_total`.
- `on` — §2 applies to every token; legacy tokens are rejected with `401`.

New-format tokens are never accepted on signature alone, even when the flag is
off. Issuance and enforcement ship together, so revocation must take effect as
soon as a token exists; the flag therefore does not weaken revocation for any
token the server issues.

Migration gate and end date:

- The default remains `off` until #415 records staging enablement evidence
  (revoke/revoke-all, deactivation, WS force-close, cache invalidation) and a
  maintainer approves flipping the default. As of 2026-12-23 that evidence is
  still pending and is not claimed by this contract.
- The legacy escape hatch has a documented removal target of **2027-03-31**.
  Extending that date requires maintainer approval recorded with #415.
- Startup logs report the current enforcement mode and target date. Operators
  must watch the legacy acceptance metric trend to zero before enabling strict
  enforcement.

Remove the legacy escape hatch before GA. The flag must not be exposed in the
client configuration.
