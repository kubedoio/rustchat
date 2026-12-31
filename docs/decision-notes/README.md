# Decision Notes

This directory contains decision notes for elevated-tier changes.

A decision note is a short explanation (3–5 lines) of what was decided and why — required for any PR marked as `elevated` or `architectural` risk tier. Unlike ADRs (which are for architectural-scale decisions), decision notes cover routine elevated changes such as auth tweaks, migration strategies, or compat surface changes.

## When to create a decision note

Required when a PR's risk tier is `elevated` or `architectural` and the change is not covered by an existing ADR.

## Format

File naming: `YYYY-MM-DD-<short-description>.md`

```
# Decision Note: [Short title]

**Date:** YYYY-MM-DD
**PR:** #NNN
**Risk tier:** elevated | architectural

## What was decided

[2–4 sentences: what the decision is]

## Why

[2–4 sentences: context, constraints, alternatives considered]

## Scope and removal condition

[Optional for architectural/integration exceptions under RI-C10: exact bounded
scope and the condition under which the exception is removed]
```

Architectural or integration exceptions may add the optional
`## Scope and removal condition` section after `## Why`; keep the rest concise
and leave detailed review context in the PR body.

## Index

- [2026-12-16 — v0.6.2 integration branch and follow-up combination](./2026-12-16-v062-integration.md)
- [2026-12-24 — Record client IP on session login rows](./2026-12-24-session-login-ip-address.md)
- [2026-12-24 — Flush upload temp files before S3 upload](./2026-12-24-upload-temp-file-flush.md)
- [2026-12-25 — E7 G0 ratification (P1)](./2026-12-25-g0-ratification-p1.md)
- [2026-12-25 — G1a mobile core/UniFFI disposable prototype](./2026-12-25-g1a-mobile-prototype.md)
- [2026-12-25 — G1b Android shell and CI prototype](./2026-12-25-g1b-android-shell.md)
- [2026-12-25 — G1c iOS shell and CI prototype](./2026-12-25-g1c-ios-shell.md)
- [2026-12-26 — G1 startup timing marker interpretation](./2026-12-26-g1-startup-markers.md)
- [2026-12-28 — G1 Rust HTTPS transport probe and WS frame codec](./2026-12-28-g1-rust-transport-probe.md)
- [2026-12-28 — RustChat Lite product design and proposed push contract](./2026-12-28-mobile-product-design.md)
- [2026-12-29 — G1 Rust WSS transport probe](./2026-12-29-g1-rust-wss-probe.md)
- [2026-12-29 — #575 v4 protocol DTOs and bounds](./2026-12-29-g575-protocol-dtos.md)
- [2026-12-30 — Android app state holder](./2026-12-30-g-android-app-state.md)
- [2026-12-30 — Android MainActivity real app shell](./2026-12-30-g-android-main-activity.md)
- [2026-12-30 — G1 transport disposition for native messaging](./2026-12-30-g1-transport-disposition.md)
- [2026-12-30 — #575 capabilities and HTTP errors](./2026-12-30-g575-capabilities-errors.md)
- [2026-12-30 — #575 UniFFI protocol and REST exports](./2026-12-30-g575-ffi-protocol.md)
- [2026-12-30 — #575 UniFFI session and sync objects](./2026-12-30-g575-ffi-session-sync.md)
- [2026-12-30 — #575–#578 combined native messaging integration](./2026-12-30-g575-g578-integrated-messaging.md)
- [2026-12-30 — #575 REST DTOs and pagination bounds](./2026-12-30-g575-rest-models.md)
- [2026-12-30 — #575 session origin, namespace, and state machine](./2026-12-30-g575-session-iface.md)
- [2026-12-30 — #575 sync/reconnect/dedup engine and send idempotency](./2026-12-30-g575-sync-iface.md)
- [2026-12-30 — #575 bounded WebSocket event parsing](./2026-12-30-g575-ws-events.md)
- [2026-12-30 — Android auth session controller](./2026-12-30-g576-android-auth-client.md)
- [2026-12-30 — Bounded OkHttp transport for Android shell](./2026-12-30-g576-android-http.md)
- [2026-12-30 — Android Keystore-backed secure session storage](./2026-12-30-g576-android-keystore.md)
- [2026-12-30 — #576 Android system-browser OAuth callback bridge](./2026-12-30-g576-android-pkce-browser.md)
- [2026-12-30 — #576 Android PKCE session client](./2026-12-30-g576-android-pkce-client.md)
- [2026-12-30 — #576 pure-Rust auth and mobile OAuth core helpers](./2026-12-30-g576-auth-core.md)
- [2026-12-30 — #576 UniFFI auth FFI exports](./2026-12-30-g576-auth-ffi.md)
- [2026-12-30 — #576 bounded redirect-refusing iOS HTTP transport](./2026-12-30-g576-ios-http.md)
- [2026-12-30 — #576 iOS Keychain session storage](./2026-12-30-g576-ios-keychain.md)
- [2026-12-30 — #576 iOS PKCE session client](./2026-12-30-g576-ios-pkce-session-client.md)
- [2026-12-30 — #576 iOS session controller](./2026-12-30-g576-ios-session-controller.md)
- [2026-12-30 — #577 iOS app entry root wiring](./2026-12-30-g577-ios-app-entry.md)
- [2026-12-30 — iOS app state model](./2026-12-30-g577-ios-app-model.md)
- [2026-12-30 — #577 iOS bounded messaging session](./2026-12-30-g577-ios-messaging.md)
- [2026-12-30 — #577 iOS SwiftUI root view](./2026-12-30-g577-ios-root-view.md)
- [2026-12-30 — #577 Android messaging core controller](./2026-12-30-g577-messaging-core.md)
- [2026-12-30 — #577 Android native messaging screens](./2026-12-30-g577-messaging-ui.md)
- [2026-12-30 — iOS foreground WSS sync bridge](./2026-12-30-g578-ios-ws-bridge.md)
- [2026-12-30 — #578 Android foreground WebSocket sync bridge](./2026-12-30-g578-ws-bridge.md)
- [2026-12-30 — iOS reconnect initial_load snapshot refresh](./2026-12-30-ios-initial-load-resume-refresh.md)
- [2026-12-30 — #579 advanced messaging core and UniFFI contracts](./2026-12-30-g579-advanced-messaging-core-contracts.md)
- [2026-12-30 — #577 Android presence and mention badges](./2026-12-30-g577-android-presence-mention-badges.md)
- [2026-12-30 — #577 iOS presence and mention badges](./2026-12-30-g577-ios-presence-mention-badges.md)
- [2026-12-30 — Permanent mobile live acceptance and loopback control](./2026-12-30-permanent-mobile-live-acceptance.md)
- [2026-12-30 — #579 iOS advanced messaging UX and bounded file transport](./2026-12-30-g579-ios-advanced-messaging.md)
- [2026-12-30 — #580 native push contract preparation (non-ratifying)](./2026-12-30-issue-580-push-contract-preparation.md)
- [2026-12-30 — #579 Android advanced messaging](./2026-12-30-g579-android-advanced-messaging.md)

- [2026-12-31 — RustChat Lite G3 integrated delivery and native UI test target](./2026-12-31-g3-lite-integrated-delivery.md)
- [2026-12-31 — #580 native push contract ratification package (ADR-012)](./2026-12-31-g580-native-push-contract-ratification.md)
- [2026-12-31 — #580 staged backend and push-proxy native push contract](./2026-12-31-g580-backend-proxy-contract.md)
- [2026-12-31 — #581 Android FCM generic push client and R8 release size](./2026-12-31-g581-android-fcm-client.md)
- [2026-12-31 — #581 iOS APNs generic push client](./2026-12-31-g581-ios-apns-client.md)
- [2026-12-31 — #582 release supply-chain automation and push acceptance](./2026-12-31-g582-release-supply-chain.md)
- [2026-12-31 — #582 mobile release pipeline adoption, signing isolation, and versioning](./2026-12-31-g582-mobile-release-pipeline.md)
- [2026-12-31 — #580 native push mixed-version/downgrade privacy isolation and kill switch](./2026-12-31-g580-native-push-deployment-safety.md)

The directory currently holds one historical artifact retained for continuity:
- `code-quality-audit-2026-05.md` — a dated code-quality audit (evidence, not a
  decision note); dated audits also live under `docs/internal/` and
  `docs/audits/`.
