# Decision Note: iOS native generic APNs push client (#581)

**Date:** 2026-12-31
**Tracking:** #581
**Risk tier:** elevated

## What was decided

Implement iOS Lite push natively via `UNUserNotificationCenter` and APNs visible alerts with `[.alert, .sound]` permission only, `client_kind: "lite"` session-bound attach/detach on `/api/v4/users/sessions/device`, and `NativePushProfile` capability fail-closed gating. Requests notification permission only on explicit user action, keep APNs tokens and pending `target_ref` out of `UserDefaults` and logs, and gate opaque target resolution behind local validation, `FfiPushDedup`, authenticated `POST /api/v4/push-targets/resolve`, `gatePushTarget`, and post-await session identity checks. Apply `aps-environment` (`$(APS_ENVIRONMENT)`) through `CODE_SIGN_ENTITLEMENTS[sdk=iphoneos*]` on the app target only so simulator and unsigned CI builds stay unchanged.

## Why

ADR-012 (still `Proposed`, unmodified here) rejects silent push and payload previews because background execution is unreliable and previews leak message/social metadata to APNs and lock screens. Using visible generic APNs alerts plus server-verified opaque `target_ref` resolution gives non-authorizing routing with deterministic inbox fallback, while best-effort detach before keychain wipe plus clearing delivered/pending notifications and dedup on logout/account switch bounds stale-account exposure. Wiring lifecycle hooks as optional `LiteAppModel` closures keeps existing model unit tests and UI-test mocks free of push network/APNs side effects. Non-navigating resolve failures release their single-flight dedup slot via `unmark` (keeping `.ignoredDuplicate` and post-open marks intact) so a later tap retries transient 503/`x-mm-compat: unsupported`/timeout failures without waiting for process restart.

## Scope and removal condition

The session-bound `user_devices.session_id` detach rows, `NativePushProfile` advertisement, and `POST /api/v4/push-targets/resolve` server routes are the required companion #580 backend/proxy contract, staged separately and not on `main` `b29e1817`; ADR-012 stays `Proposed`. The client's fail-closed `nativePushProfileSupported` gate (plus `classifyHttpStatus` `unsupported` checks on 200 responses) prevents attach or navigation against servers lacking support. Best-effort detach runs under a 2.0 s wall-clock deadline (≤ 3 s ceiling) before keychain wipe. Scope is bounded to `mobile/ios/**`, `mobile/core/src/push_contract.rs` (`unmark` only), `mobile/core/tests/push_contract.rs`, `mobile/ffi/src/push_ffi.rs` (`unmark` only), `mobile/docs/ios-push-apns.md`, and this note. Maintainer signing must enable Push Notifications on provisioning profiles for `io.rustchat.lite.ios` and operators must set `APNS_LITE_BUNDLE_ID=io.rustchat.lite.ios` with matching `APNS_USE_PRODUCTION` on push-proxy. Client unit tests run with injected mocks on simulator and do not prove physical APNs delivery; physical-device APNs evidence and ratification of ADR-012 remain required for #581/#583 acceptance. Details in `mobile/docs/ios-push-apns.md`.
