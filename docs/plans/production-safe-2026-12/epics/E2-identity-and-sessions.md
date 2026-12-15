# Epic E2 — Revocable Identity and Sessions

**Goal:** make access grantable, auditable and immediately revocable.
**Depends on:** E1 (manifest/501 behaviour so old no-ops are gone).
**Exit gate:** P2 from the program definition of done.
**Decision record:** [ADR-008](../../../adr/ADR-008-revocable-identity-and-session-model.md).
**Contract:** [identity-session](../contracts/identity-session.md).
**Target:** 5 weeks.

## Status (2026-12-15)

**In progress — issue [#415](https://github.com/kubedoio/rustchat/issues/415) remains open.**

E2-T1 through E2-T7 are merged. E2-T8's flag is documented (default `off`,
startup summary, configuration docs) but **staging enablement and the P2
evidence are pending**, so E2-T8 and P2 stay open.

Merged task references:

- T1 schema: #426
- T2 JWT claims, validation middleware and cache: #446
- T3 login/logout/password-change wiring: #448, #450, #453 (v4 password
  policy follow-up #531)
- T4 session management endpoints: #458
- T5 personal access tokens: #460, #474, #471
- T6 WebSocket revalidation and force-close: #473, #477, #478; close before
  eviction retries #532
- T7 admin triggers and audit: #459; soft-delete revocation and serialized
  last-admin guard #525

Additional revocation hardening merged on 2026-12-15: derived revocation
tombstone TTL from `jwt_expiry_hours` (#548), team-removal channel membership
revocation (#549), v4 system role-change revocation (#551), OIDC role-sync
revocation (#554), group-sync team channel revocation (#556), and live
WebSocket unsubscribe on group-sync revocation (#557).

Documented residuals: **no `user_sessions` cleanup worker** and **no IP capture
at issuance** (needs a migration and its own review, deferred but not dropped).
Previously documented gaps now resolved: v4 password policy enforcement (#531),
fixed 24h tombstone TTL (#548), and close-before-eviction retries (#532).

## Tasks

### E2-T1 — Schema: sessions, token version, personal tokens
- **Scope:** `backend/migrations/<ts>_user_sessions.sql` (new),
  `backend/src/models/` (session/token models).
- **Deliverable:** `user_sessions`, `users.token_version`,
  `user_tokens`; indexes for lookup and expiry; `ON DELETE CASCADE`.
- **Constraints:** expand-only, no destructive change, ≤150 lines.
- **Tests:** migration applies from empty and from `v0.5.1`; constraints
  enforced.
- **Risk:** elevated (migration). Human review required.

### E2-T2 — JWT claims and validation middleware
- **Scope:** `backend/src/auth/jwt.rs`, `backend/src/auth/middleware.rs`,
  `backend/src/auth/extractors.rs`, new session repository.
- **Deliverable:** issue/verify `sid`, `jti`, `ver`; session validation with
  Redis cache; fail-closed fallback.
- **Tests:** claim round-trip; revoked/expired/version-mismatch rejection; cache
  hit/miss; Redis-down fallback.
- **Risk:** elevated (auth). Explicit maintainer approval.

### E2-T3 — Login, logout, password-change wiring
- **Scope:** `backend/src/api/oauth/**`, `backend/src/api/v4/users/auth.rs`,
  password reset/change services, `backend/src/api/v4/users/sessions.rs`.
- **Deliverable:** every login creates a session; logout revokes; password
  change/reset revokes others and bumps `token_version`; audit entries.
- **Tests:** login→logout→401; password change→old token 401; audit rows.
- **Risk:** elevated (auth).

### E2-T4 — Session management endpoints
- **Scope:** `backend/src/api/v4/users/sessions.rs`.
- **Deliverable:** list/revoke/revoke_all with ownership and admin rules.
- **Tests:** self vs other user; admin; revoke affects live socket (with T5);
  no token material in responses.
- **Risk:** elevated (v4+auth).

### E2-T5 — Personal access tokens
- **Scope:** `backend/src/api/v4/users/tokens.rs`, token repository.
- **Deliverable:** create (secret once), list, get, enable/disable, delete;
  hashed storage, scopes, expiry.
- **Tests:** round-trip; cannot read another user's tokens; disabled token
  rejected; revocation immediate.
- **Risk:** elevated (v4+auth).

### E2-T6 — WebSocket revalidation and force-close
- **Scope:** `backend/src/api/websocket_core.rs`,
  `backend/src/api/v4/websocket/**`, `backend/src/realtime/**`.
- **Deliverable:** handshake runs full validation; connection registry keyed by
  `sid`; `auth:revoke` subscriber closes matching sockets with 4001/4002/4003;
  5-minute backstop.
- **Tests:** deactivate → socket closes ≤5s; logout → closes; version bump →
  closes; unrelated user's socket unaffected; no reconnect storm.
- **Risk:** elevated (v4+realtime+auth). Compat co-approval.

### E2-T7 — Admin and audit integration
- **Scope:** `backend/src/api/admin_users.rs`, `backend/src/services/audit.rs`.
- **Deliverable:** deactivation, password reset and explicit revoke bump
  `token_version`, revoke sessions, and write audit entries; session list
  visible to admins.
- **Tests:** each trigger; audit action names; no privilege escalation.
- **Risk:** elevated.

### E2-T8 — Enforcement flag and migration window
- **Scope:** `backend/src/config/**`, `backend/src/main.rs` (startup log),
  docs.
- **Deliverable:** `AUTH_SESSION_ENFORCEMENT` off/on, startup summary, legacy
  token rejection once on; documented removal date.
- **Tests:** flag-off allows legacy with warning; flag-on rejects.
- **Risk:** elevated.

## Exit checklist

- [x] T1 schema merged (#426)
- [x] T2 validation live behind flag (#446)
- [x] T3 login/logout/password wiring (#448, #450, #453; v4 policy #531)
- [x] T4 sessions API real (#458)
- [x] T5 personal tokens real (#460, #474, #471)
- [x] T6 WS revocation enforced (#473, #477, #478; close-before-eviction #532)
- [x] T7 admin triggers + audit (#459; soft delete #525)
- [ ] T8 flag documented and enabled in staging — flag documented (default `off`); staging enablement and P2 evidence pending
- [ ] P2 gate demonstrated (HTTP ≤1s, WS ≤5s) — pending staging evidence
