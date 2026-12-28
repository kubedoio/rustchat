# RustChat Lite Threat Model and MASVS Mapping

**Status:** Proposed (2026-12-16)
**Backend baseline:** `fa17c4b5` (2026-12-16)
**Related:** [ADR-011](../../adr/ADR-011-rustchat-lite-native-client.md),
[product design](./product-design.md),
[proposed native push contract](./push-notification-contract.md),
[ADR-012](../../adr/ADR-012-native-mobile-push-notification-contract.md),
[compatibility baseline](./compatibility-baseline.md),
[benchmark protocol](./resource-benchmark-protocol.md)

This is a proposed planning artifact, not a security certification. #582/#583
must validate controls with implementation, tests and independent review.

## Assets and trust boundaries

**Assets:** session bearer tokens and OIDC one-time codes/verifiers; device push
tokens and server URL/account identifiers; message text, attachments, channel/
team/user metadata and search results; local secure-storage entries; clipboard,
screenshots and temporary attachment files; diagnostics/logs and crash data;
push notification title/body and payload data.

**Trust boundaries:** device OS/hardware and platform keystore/Keychain; thin
Kotlin/Compose and SwiftUI shells; Rust core and generated UniFFI FFI boundary;
platform secure storage; platform HTTPS/WSS/TLS stack (enterprise CA support);
RustChat v4 HTTP + WebSocket server; push proxy and APNs/FCM providers; external
browser/OIDC provider; deep links/universal links/URL schemes; account/server
switching.

## No-E2EE disclosure

RustChat Lite provides TLS transport encryption and server-side session
revocation, not end-to-end encryption. The RustChat server (and database,
backups and search index), the operator, and push infrastructure can observe
message content, attachment metadata and notification previews. **Current push
behavior** includes title/body previews plus channel/post/server/sender fields;
the [proposed native push contract](./push-notification-contract.md) (#580/#581,
[ADR-012](../../adr/ADR-012-native-mobile-push-notification-contract.md))
proposes a generic default with an opaque non-authorizing routing target and
no message/sender/channel content or credentials in client-visible/provider
payloads, while preserving existing E6/Mattermost-compatible clients until a
reviewed migration. That proposed contract is not implemented yet. The UI/docs
must not claim E2EE, secrecy from the server, or encrypted push.

## Threat actors and misuse cases

| Threat | Examples | Planned controls / verification |
|---|---|---|
| Malicious or compromised server content | Oversized/malformed JSON, unknown fields, hostile IDs/URLs, spoofed `server_url`, abusive markdown/HTML-like text, malicious attachments, path traversal, misleading deep links | Native widgets render plain text only (no WebView/HTML/JS); bounded parsers, strict ID normalization, unknown fields ignored, MIME/size/dimension limits, local attachment isolation and cleanup; validate server URL/scheme against configured origin; fixtures/fuzz tests (#575/#579) |
| Compromised session or device | Stolen bearer token, revoked session still reconnecting, token leaked in logs/URLs/clipboard, second account seeing first account cache | ADR-008 revocation checks, never auto-reconnect on 4001/4002/4003 or expiry; tokens in platform secure storage only (no URLs/logs/analytics); redact diagnostics; clear in-memory state and account caches on logout/switch; per-account isolation tests (#576/#582) |
| Cross-origin, account switching, deep links | Notification/deep link points to attacker server or wrong account; OIDC redirect interception; custom scheme hijacking; token in callback query | Allowlist configured server origins; validate scheme/host/path and target account before navigation; OIDC PKCE S256 + state + one-time code exchange; no token in callback URL; universal/app links preferred; pending target cleared on account change (#576/#581) |
| Lost or stolen device | Device offline before revocation, local data readable, push preview visible on lock screen | Non-exportable/OS-protected secure storage keys; logout/logout-all and server session revoke; bounded in-memory history default, no persistent history/outbox; app data/attachment temp cleanup; push preview privacy option/generic mode where feasible; document limits until revocation reaches server |
| Supply chain / update compromise | Malicious Rust crate, UniFFI/codegen, Gradle/Maven, SwiftPM/CocoaPods, Xcode toolchain, or remote update | Locked dependencies and toolchains, license/advisory scan, SBOM, minimal dependency count, pinned/reproducible binding generation, no dynamic code/plugins/remote updates, review of generated unsafe FFI boundary, signed release builds/provenance (#574/#575/#582) |
| Diagnostics, logs, clipboard, screenshots, temp files | Crash/log token or message body, analytics leak, clipboard read, screenshot leakage, orphaned attachment cache | No analytics/telemetry SDK by default; structured logs exclude tokens/codes/message bodies; opt-in minimal diagnostics only; clipboard actions user-initiated; OS screenshot controls documented; temp attachment cache bounded and purged on logout/background expiry (#582) |
| Push privacy / spoofing | Push proxy/APNs/FCM sees content; notification content on lock screen; forged notification deep link | HMAC-authenticated backend→proxy; session-bound device registration/detach on logout; device registration avoids token logs, but existing server push-send `token_prefix` (first 20 chars) logging (`backend/src/services/push_notifications.rs:128,401,468,478`) is a gap to remove/redact under #580/#582; no push secret logging; implement the proposed [native push contract](./push-notification-contract.md) (generic text default, opaque non-authorizing target, no message/sender/channel content or session credentials in client-visible/APNs/FCM payloads; device token only as redacted backend→proxy infrastructure metadata) while preserving existing clients until reviewed migration; validate payload/deep link and fetch authoritative post from server; privacy disclosure (#580/#581) |

## MASVS v2 control mapping (proposed)

| MASVS category | Planned controls in Lite | Evidence owner |
|---|---|---|
| **STORAGE** | Tokens only in Keystore/Keychain-backed secure storage; no token/message history in plain files/logs; exclude auth storage from backups; bounded temp attachment cache cleared on logout | #576, #582 |
| **CRYPTO** | Platform TLS/secure-storage crypto; no custom cryptography; validate certificate chain/expiry and configured enterprise CAs; no cleartext HTTP/WS fallback | #574, #576, #582 |
| **AUTH** | Password + OIDC PKCE login, logout/logout-all, session revocation, no reconnect on revoked/expired sessions, no token in URL/log/callback, account-switch isolation | #576, #578, #582 |
| **NETWORK** | HTTPS/WSS only, origin allowlist, no query-token WebSocket auth, bounded response sizes/timeouts, cancellation on background, reject malformed TLS/push/deep-link inputs | #574, #575, #578 |
| **PLATFORM** | Minimal permissions (network, notification, user-picked attachments only); no WebView/JS engine; validate intents/deep links/universal links; no exported unnecessary components; safe native rendering | #575, #581, #582 |
| **CODE** | Typed UniFFI boundary, documented unsafe FFI, panic isolation/owned errors, bounded parsing, fuzz/property tests for IDs/DTOs/events, release hardening flags, reviewed dependencies | #575, #582 |
| **RESILIENCE** | No silent message loss via dedupe + `resync_required` snapshot; fail closed on auth errors; bounded retries/backoff; no permanent background polling; graceful offline/foreground transitions | #578, #582 |
| **PRIVACY** | No analytics/plugins/remote updates; no persistent message history/outbox default; minimal push payload/preview privacy; diagnostics redaction; clear retention/disclosure and no-E2EE claim | #580, #581, #582 |

Controls are targets, not completed claims. #582 must map concrete tests and
review evidence; #583 must record residual risks before beta.

## Data retention defaults

- Messages/channels/search results exist in memory for the active session and
  are discarded when the app process ends or the user logs out.
- No persistent local message database, offline outbox or background sync queue;
  optimistic sends are in-memory with user-visible failure/retry only.
- Attachments are fetched on demand into a bounded temporary cache and purged on
  logout, account switch or cache eviction; no automatic media library writes.
- Credentials/tokens persist only in platform secure storage while the account
  is signed in, and are revoked server-side on logout/logout-all.

## Residual risks (explicit)

- No E2EE: server operator, database/backup access, search index and push
  infrastructure can read content and metadata.
- Rooted/jailbroken devices, OS compromise, malicious system keyboard/screen
  capture, or a user ignoring lock-screen preview settings can expose content.
- Revocation depends on server reachability/cache timing from ADR-008; a device
  lost offline may retain local state until connectivity/revocation.
- Push delivery traverses APNs/FCM. Current/existing notifications display
  server-provided title/body previews unless preview is restricted; the
  proposed native contract defaults to generic text with an opaque routing
  target once implemented (#580/#581), but provider-visible metadata still
  traverses APNs/FCM and already-queued delivery cannot be recalled.
  Notification deep links are validated but rely on OS link routing.
- Third-party libraries/OS toolchains may have undisclosed vulnerabilities;
  mitigations are dependency minimization, locks, SBOM, advisory scans and
  independent review, not zero risk.
- Malicious server content is constrained to native data rendering and bounded
  parsing, but visual spoofing/phishing text and user-initiated link opening
  remain user-visible risks.
