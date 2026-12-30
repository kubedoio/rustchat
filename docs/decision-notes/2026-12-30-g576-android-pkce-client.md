# Decision Note: #576 Android PKCE session client

**Date:** 2026-12-30
**Tracking:** #576
**Risk tier:** elevated

## What was decided

`PkceSessionClient` generates RFC 7636 verifier/state via `SecureRandom` (32 bytes base64url) and S256 challenge via JCA `SHA-256`, opens `mmauth://callback` via `authMobileOauthLoginPath` and resolves the relative path against the canonical `ServerOrigin`, and exchanges the one-time `login_code` via `POST /api/v4/users/login/sso/code-exchange` with `authSsoExchangeBody`/`authSsoTokenFromResponse` over `BoundedHttpClient` (no Bearer token on exchange). Before persisting it verifies identity with `GET /api/v4/users/me`, binds the attempt atomically through `machine.completeLogin(attemptId, userId)` (never saving on stale/superseded attempt), and saves the token into Keystore-backed `SecureSessionStore` under `ns.storageKey` (rolling back machine `logout(false)` to SignedOut if persistence fails after `completeLogin`). Malformed or wrong-origin (`srv`) callbacks are rejected by `authParseMobileOauthCallback` without clearing the pending attempt (protecting against malformed deep-link DoS), whereas syntactically valid `srv`-matching spoofed links pass local parsing but fail server exchange and abort the in-flight attempt (retryable availability-only local DoS); validated callbacks clear `pending` atomically before exchange so replays/double-taps fail with `no_pending_flow`. All callback, exchange, and verification failures throw `PkceClientException` with static kind/message and `cause == null`; tokens and codes are never logged or placed in exception text. `logout` best-effort POSTs `/api/v4/users/logout` with the stored Bearer token but always removes the tracked persisted storage key from `SecureSessionStore` and clears `SessionMachine` (`serverRevocationConfirmed` reported separately).

## Why

Keeping verifier/state in memory only for one active attempt and binding persistence to `completeLogin` prevents cross-attempt token substitution and replay races, while preserving pending state on malformed callbacks prevents an attacker-triggered `mmauth://` link from killing a victim's in-flight login. Static non-chained exceptions guarantee URLs containing `login_code` never leak through logs or crash reporting. The pure core helpers enforce scheme/host/`srv` origin equality and reject `token` query parameters or non-canonical providers, so shell logic stays thin and testable via an injected transport.
