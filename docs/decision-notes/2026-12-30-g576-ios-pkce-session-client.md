# Decision Note: #576 iOS PKCE session client

**Date:** 2026-12-30
**Tracking:** [#576](https://github.com/kubedoio/rustchat/issues/576)
**Risk tier:** elevated

## What was decided

PKCE verifier and `state` are 32-byte values from `SecRandomCopyBytes` with S256 challenge computed by CryptoKit `SHA256`, and the authorize path comes from `authMobileOauthLoginPath` for `mmauth://callback`. Callback validation pins `srv` to the canonical expected origin and keeps `pending` without network on malformed callbacks; a valid callback atomically consumes single-use `pending` before exchanging verifier and `state` from stored `pending`, persisting the token in Keychain only after `/users/me` verification and `completeLogin`, rolling back machine state on save failure, and computing `localCleared` from a verified post-removal read on logout. Residual cross-app spoofed-link risk is availability-only: a hostile link can abort an in-flight login at exchange, but cannot inject a token or account because the backend verifies the stored `state` and S256 verifier and does not echo `state` in the redirect; `ASWebAuthenticationSession` and deep-link wiring follow separately.

## Why

OS CSPRNG/SHA-256 and Rust URL, callback, and body builders avoid custom crypto and percent-encoding bugs without WebViews or third-party SDKs. Clearing `pending` atomically before exchange blocks replay, while non-cancelling malformed-callback handling protects a user flow from stray or hostile deep links. Deferring system-browser session handoff and URL-scheme scene routing keeps this client deterministic under offline XCTest transport fakes.
