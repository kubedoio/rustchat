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

Cache key `sess:{sid}` holds the validation result for at most 60s. Revocation
deletes the key and publishes `auth:revoke` with `{sid, user_id, reason}`.
On cache miss, read PostgreSQL. If PostgreSQL is unavailable, return 503 — never
treat the request as authenticated.

## 3. Revocation triggers

| Trigger | Effect |
|---|---|
| `POST /users/logout` | revoke current `sid` |
| `POST /users/{id}/sessions/revoke` | revoke listed sessions (own, or admin) |
| `POST /users/{id}/sessions/revoke_all` | revoke all sessions for user |
| admin deactivate | bump `token_version`, revoke all sessions |
| password change / reset | bump `token_version`, revoke all except the acting session (configurable) |
| MFA reset (future) | bump `token_version` |
| personal token revoke | revoke that token row only |

## 4. HTTP endpoints

All paths under `/api/v4`. Shapes follow Mattermost v4.

| Method | Path | Behaviour |
|---|---|---|
| `GET` | `/users/{user_id}/sessions` | list active sessions; own user or admin; never returns tokens |
| `POST` | `/users/{user_id}/sessions/revoke` | revoke one session by id in the body |
| `POST` | `/users/{user_id}/sessions/revoke_all` | revoke every session |
| `GET` | `/users/{user_id}/tokens` | list personal access tokens (no secrets) |
| `POST` | `/users/{user_id}/tokens` | create token; secret returned exactly once |
| `GET` | `/users/tokens/{token_id}` | metadata |
| `PUT` | `/users/tokens/{token_id}/enable` | enable/disable |
| `DELETE` | `/users/tokens/{token_id}` | delete |

Rules:

- A non-admin may only act on their own `user_id`; otherwise `403`.
- Revoking another user's session requires `manage_system` or `manage_team`
  according to the existing policy model.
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

## 5. WebSocket semantics

- Handshake runs the full §2 validation before `hello`.
- Every connection registers `(sid, connection_id, node_id)`.
- On `auth:revoke` matching `sid` or `user_id`, the node closes the socket with:
  - `4001` session revoked,
  - `4002` account deactivated,
  - `4003` token version changed.
- A backstop revalidation runs every 5 minutes; mismatch closes with the same
  codes.
- Revocation closes must not trigger automatic reconnect loops in clients; the
  server sends no `hello` after close.

### SLA

| Path | Normal | Degraded (Redis pub/sub down) |
|---|---|---|
| HTTP rejection | ≤ 1s | ≤ cache TTL (60s) |
| WS close | ≤ 5s | ≤ backstop (5 min) |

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
2. `revoke_all` invalidates every token for the user, from a second client too.
3. Admin deactivation: existing HTTP token 401 and live socket closed ≤5s.
4. Password change bumps `token_version`; old tokens 401.
5. A user cannot list or revoke another user's sessions (403).
6. Cache invalidation: revoke is observed before the 60s TTL in the same process.
7. Redis unavailable: HTTP still rejects via database; no request is allowed
   through unvalidated.
8. Legacy token without `sid` is rejected when enforcement is on; flag-off mode
   logs but allows (migration window only).
9. Personal token create/list/revoke round-trip; secret shown once and stored
   hashed.
10. Audit entries exist for login, logout, revoke, revoke_all, deactivate.

## 8. Rollout

`AUTH_SESSION_ENFORCEMENT`:

- `off` — issue new-format tokens, validate signature only, log what would be
  rejected.
- `on` — full §2 validation.

Remove the legacy escape hatch before GA. The flag must not be exposed in the
client configuration.
