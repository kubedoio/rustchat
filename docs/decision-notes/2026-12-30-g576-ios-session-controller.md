# Decision Note: #576 iOS session controller

**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576)
**Risk tier:** elevated

## What was decided

Tokens persist only through an injected `SessionKeychainStore` (isolated Keychain services per store instance) and `FfiSessionMachine` owns shared login-attempt and generation transitions; `restore` returns `offlineCredentialsKept` on network failure or non-auth `5xx` without activating an unverified token. `logout` and `revokeAllAndLogout` always attempt local teardown, report `serverRevocationConfirmed` only on confirmed 2xx, and compute `localCleared` by verifying the old token is absent from storage (or superseded by a newer token) rather than assuming deletion succeeded. `allowInsecureLocal` defaults to `false`, invalidation applies only to a controller's bound token at the current generation, and `onInvalidated` runs outside the controller lock.

## Why

Keeping the shell thin per ADR-011 leaves origin, input bounds, and session transitions in Rust while Keychain owns bearer tokens. Token-compare removal and generation checks prevent stale login or logout completions and unbound controllers from wiping a newer account, and static `AuthFailure.kind` descriptions never carry passwords or tokens. No WebView or third-party auth SDK is introduced.
