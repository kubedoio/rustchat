# Decision Note: Android auth session controller

**Date:** 2026-12-30
**Tracking:** #576
**Risk tier:** elevated

## What was decided

`AuthSessionController` orchestrates password login, `/users/me` restore, online/offline logout, logout-all, 401 invalidation, and auth-terminal WS closes over an injected `AuthTransport` backed by `BoundedHttpClient`, storing bare tokens only in `SecureSessionStore` and keeping session phase in `FfiSessionMachine`.

## Why

- The controller binds `persistedStorageKey` + `boundToken` itself and wipes secure storage via atomic `SecureSessionStore.removeIfTokenMatches` independently of machine `LogoutOutcome` (in-memory only); explicit `allowInsecureLocal` defaults to `false`.
- Offline restore or transient `/users/me` failure returns `OfflineCredentialsKept` without calling `restoreVerified` (never marks an unverified token Active) or deleting credentials; 401/user-ID mismatch wipes that stored token, calls `machine.onUnauthorized()`, and fires `onSessionInvalidated()` to clear caches and navigate to login.
- Login failures use static non-token/non-password messages; `completeLogin` and `restoreVerified` are attempt/generation-gated under a lock not held across network I/O, and 401/terminal-WS invalidation wipes only this controller's bound key+token (with required caller socket `generation` on `onWsClosed`) and only then fires the invalidation callback.
