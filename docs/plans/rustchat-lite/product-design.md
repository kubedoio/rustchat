# Proposed RustChat Native Mobile Client Product Design

**Status:** Proposed; requires maintainer review (no architecture, API, or push-contract change is ratified)
**Date:** 2026-12-28
**Parent architecture:** [ADR-011: RustChat Lite Native Client](../../adr/ADR-011-rustchat-lite-native-client.md)
**Proposed notification decision:** [ADR-012: Native Mobile Push Notification Privacy Contract](../../adr/ADR-012-native-mobile-push-notification-contract.md)
**Baseline documents:** [compatibility baseline](./compatibility-baseline.md), [threat model](./threat-model-masvs.md), [resource benchmark protocol](./resource-benchmark-protocol.md)
**Tracking:** [#572](https://github.com/kubedoio/rustchat/issues/572), [#574](https://github.com/kubedoio/rustchat/issues/574)–[#583](https://github.com/kubedoio/rustchat/issues/583); optional voice follow-up [#584](https://github.com/kubedoio/rustchat/issues/584)

This proposal describes the product shape and mobile experience for a first-party RustChat client. It supplements ADR-011 and does not change its architecture, threat model, issue acceptance criteria, or provisional budgets. It does not claim that the current G1 prototype is a usable or production-ready client.

## 1. Product goal

Build a branded, native mobile client for people using self-hosted RustChat. It should make the common team-chat tasks quick and predictable while keeping the shipped code, permissions, background activity, and stored data deliberately small.

The app should feel familiar to people who use modern team chat, while preserving RustChat’s own identity. Reuse the supported RustChat v4 API, capabilities, session contracts, push proxy, and compatibility boundaries. Own the mobile UI and release artifact; do not fork Mattermost Mobile or embed the desktop SPA.

## 2. Design principles

1. **Fast to the next message.** Launch into the current server and account, show unread and mentioned conversations clearly, and make opening, replying, and switching channels direct.
2. **Native and accessible.** Use Compose on Android and SwiftUI on iOS. Support platform back navigation, dynamic text, screen readers, keyboard/inset behavior, and familiar touch targets.
3. **Security with understandable defaults.** Explain server trust and session state in plain language. Reject invalid TLS certificates. Keep notification previews private by default and make recovery limits visible.
4. **Small by scope.** Ship only the collaboration features required for the messaging product. Avoid plugin runtimes, WebViews, analytics SDKs, bundled media calling, and always-on background work.
5. **Honest delivery state.** Distinguish locally queued, server-accepted, failed, and stale data. Do not promise recipient delivery receipts unless a supported server event defines them. Never make an optimistic send look confirmed before the server accepts it.
6. **Server authority.** The server remains authoritative for access, membership, message permissions, and revocation. Cached or pushed references never grant access by themselves.
7. **No invented server surface.** Product behavior must map to documented supported v4 routes/events and the capability manifest. If a UX item needs an unsupported route or field, it stays out of scope until a compatibility-reviewed backend change exists.

## 3. Proposed user experience

### 3.1 First run and account setup

- Ask for the RustChat server address and validate it as a canonical HTTPS origin. Show the normalized host before connecting.
- Plan password and browser-based OIDC authorization-code + PKCE flows under issue #576. Do not invent refresh-token behavior or offer a certificate bypass. The existing mobile PKCE contract uses an opaque one-time code exchanged for a session token; tokens never appear in callback URLs, logs, headers, or error bodies.
- Explain why notification access is useful when the user reaches the notification setting. Allow the user to continue without it.
- On a successful login, show a small account/server switcher with clear names and host identity. Visually separate data and notification targets by server/account.
- For an online logout, use the current session to detach the push registration where reachable and send the logout request before discarding the credential needed to make it. Regardless of the response, clear local credentials, account-scoped data, pending deep links, connection state, and local notification/routing state. Report server logout/revocation only after a confirmed success; if the request fails or is ambiguous, explain that the server session may remain active until expiry or revocation from another authenticated session/device and do not claim revocation.
- For an offline logout, clear local credentials, cached UI data, pending deep links, and connection state immediately; explain that the server session remains active until expiry or revocation from another authenticated session/device. Do not queue a deferred server revocation or promise one after deleting the credentials needed to request it.
- On logout or account/server switch, detach the current session’s push-device registration where the server is reachable and clear local notification/routing state. A revoked/logged-out session must not authorize new delivery; already-queued provider delivery cannot be recalled and must be explained honestly.

### 3.2 Main navigation

Use a compact native structure with four primary destinations:

| Destination | Purpose |
|---|---|
| **Inbox** | Unread conversations, direct mentions, and replies requiring attention. |
| **Channels** | Team and channel navigation, with a compact recent list and channel search. |
| **Messages** | Direct messages and group DMs, ordered by recent activity. |
| **Search** | Explicit, team-scoped search with results that retain channel and thread context. |

The active server/account should remain visible without taking space from the conversation. Channel and DM lists should show unread state consistently. Do not use unread badges as a substitute for surfacing mentions and replies.

Navigation is presentation only; it assumes no new endpoint. Inbox state must be derived from supported unread/mention/thread data (for example channel unread counts and thread list/mention counts), and channel search uses the existing supported team/channel search routes or a filtered local channel list. `POST /notifications/ack` remains unsupported and must not be presented as a working action. The final navigation shape remains open for maintainer review.

### 3.3 Conversation and composer

- Show a paged, virtualized native message list. Keep the current channel or DM context visible while reading a thread.
- Provide a plain-text composer in the initial messaging slice. Preserve draft text for the current foreground view only; do not create a durable offline outbox.
- Show a clear retry action after a failed send. Use the existing `client_msg_id` field (with `pending_post_id` as its legacy alias, preferred order `client_msg_id` first) as the stable idempotency identifier for an ambiguous retry; do not introduce a new header or field under this proposal. The backend trims the value, ignores empty values, caps it at 64 characters, and makes it unique per user. Reusing the same value for the same channel/root/message/file list returns the existing post; reusing it for different content is rejected with a conflict. Reuse the identifier only while retrying the same logical post in the same server/account context, and do not replay a pending send across account/server changes.
- Make thread replies legible from the conversation and provide an explicit route back to the parent message.
- Render server content as restricted native text and approved formatting. Treat names, message bodies, URLs, attachments, and push targets as untrusted. Do not render active HTML or automatically fetch remote previews.
- Keep edit, delete, reactions, and attachments behind capability checks. Hide unsupported controls rather than showing actions that cannot succeed. The capability manifest currently advertises feature keys rather than per-action edit/delete/reaction/file flags; #575 and #579 must derive behavior from documented supported routes, manifest/runtime config, and fail-closed handling of 501/403 responses without inventing new server fields.

### 3.4 Notifications and deep links

- Default displayed text to generic notification text such as “New RustChat activity”; expose message previews only through an explicit privacy setting that is off by default. The preference’s local-versus-server scope and its interaction with OS lock-screen visibility remain open questions.
- **Current behavior (not yet changed):** the [push guide](../../admin/push-notifications.md) and current backend send a sender/channel title, a message preview of up to 100 characters, and channel/post/sender/server metadata through the HMAC-authenticated push proxy for Mattermost-compatible clients. Existing E6/Mattermost-compatible behavior and the push proxy payload contract remain in force until a separately reviewed contract change is implemented. That change requires #580 contract/privacy review, compatibility review, and #581 native provider implementation; it is not claimed by this proposal.
- **Proposed native contract:** under [ADR-012](../../adr/ADR-012-native-mobile-push-notification-contract.md), the [proposed native push contract](./push-notification-contract.md) and #580, add a versioned native push contract on the existing push proxy that defaults to a generic notification with an opaque routing target. Exclude message bodies, sender names, channel names, and session/access/refresh/OIDC credentials from client-visible and APNs/FCM payloads; preserve existing clients until a separately reviewed migration. The backend→proxy HMAC envelope still needs the device registration token to reach APNs/FCM; that device token is infrastructure metadata, must not be placed in client-visible content, and must be redacted from logs. Any opt-in preview mode needs a separately reviewed content-delivery path and updated contract/tests.
- Use APNs/FCM for notification delivery only. Do not rely on silent push for guaranteed execution, use it to authorize access, or run periodic polling. Notification payload content sent to Apple/Google must be minimized; the server still sees message content because RustChat Lite is not end-to-end encrypted.
- Resolve an opaque target only after authenticated app launch, against the configured server/account, and re-check current server authorization.
- If a target is stale, revoked, malformed, or belongs to a different account/server, return safely to the inbox and explain why.

## 4. Architecture and trust boundaries

Retain the architecture accepted in ADR-011:

- **SwiftUI iOS shell** and **Compose Android shell** own UI, accessibility, lifecycle, secure credential storage, push integration, and platform-specific transport.
- **Shared Rust core via UniFFI** owns typed protocol data, bounded parsing, identifier normalization, capabilities, and shared synchronization/retry rules.
- **RustChat backend** remains the source of truth. The mobile app uses supported v4 routes and event semantics; it must not import backend runtime crates or require an API expansion without the compatibility review required by the existing process.
- **OS trust and storage** provide certificate validation and platform credential protection. There is no trust-all mode, plaintext credential fallback, custom cryptography, or self-designed encryption protocol.

The mobile app is not end-to-end encrypted under the current ADR. Transport TLS protects network hops; server-side message data remains visible to the RustChat service and its configured operators, and push infrastructure can observe whatever the current or future notification contract sends through it. The UI and marketing must not imply otherwise.

## 5. Resource and attack-surface goals

ADR-011 records provisional targets that this proposal carries forward unchanged:

| Measure | Provisional target |
|---|---:|
| Android compressed per-device download | ≤ 10 MB |
| iOS thinned download | ≤ 15 MB |
| Active messaging memory | ≤ 100 MB (Android total PSS; iOS physical footprint) |
| p95 cold start | ≤ 1.5 seconds on declared reference devices |
| Periodic background polling | 0 |

These are not established results. Issue #574 owns the platform comparison and first measurements; issue #583 owns release qualification. Report download size, installed size, memory, startup, idle battery/network, active sync, and cache growth separately. Bound lists, attachment transfer sizes, retries, queued UI work, and in-memory state. Do not silently relax the budgets; use the ADR process for evidence-backed changes.

### Competitive snapshot (non-normative)

The U.S. iOS App Store listings observed on 2026-12-28 report 102.4 MB for Mattermost, 228.5 MB for Element X, 256.3 MB for Signal, 276.3 MB for Telegram, 392.1 MB for Slack, and 464.5 MB for WhatsApp. These are store-reported listing sizes, not installed data, RAM, or battery measurements; they can change by release and distribution. They are context only and show that a focused client can set a more ambitious package goal, but they do not prove RustChat can meet its provisional budget.

| Product pattern | Useful lesson | RustChat implication |
|---|---|---|
| Signal | Private-by-default messaging can be straightforward; recovery choices need clear handling. | Keep safe defaults simple and make recovery trade-offs visible. |
| WhatsApp | Familiar interaction patterns and broad adoption reduce onboarding friction. | Reuse familiar chat conventions; don’t copy unnecessary product breadth. |
| Telegram | Cloud sync is convenient, but “encrypted” must not be presented as synonymous with E2EE. | State the actual server trust model clearly. |
| Element X | Federation and E2EE provide stronger user/server separation but increase key and recovery complexity. | Avoid adopting a key system that RustChat’s current contract does not support. |
| Mattermost and Slack | Channels, mentions, and search are central to team use; enterprise features expand mobile footprint and complexity. | Prioritize the messaging path; defer calls, plugin ecosystems, AI, and automation. |

Sources: [Mattermost App Store listing](https://apps.apple.com/us/app/mattermost/id1257222717), [Element X](https://apps.apple.com/us/app/element-x-secure-chat-call/id1631335820), [Signal](https://apps.apple.com/us/app/signal-private-messenger/id874139669), [Telegram](https://apps.apple.com/us/app/telegram-messenger/id686449807), [Slack](https://apps.apple.com/us/app/slack/id618783545), [WhatsApp](https://apps.apple.com/us/app/whatsapp/id310633997); [Telegram encryption model](https://www.telegram.org/faq); [Element E2EE behavior](https://web-docs.element.dev/e2ee.html); [Mattermost mobile security](https://docs.mattermost.com/security-guide/mobile-security); [Slack security](https://slack.com/intl/en-gb/resources/why-use-slack/security-at-slack).

## 6. Scope by delivery phase

This proposal does not replace the issue plan:

1. **G1 feasibility and measurement — #574:** prove both native shells, compare platform HTTPS/WSS with the Rust option, and record real-device evidence. The disposable G1a core/FFI, G1b Android shell, G1c iOS shell, startup-marker instrumentation/analyzer, and iOS simulator FFI smoke are merged; the test-only Android transport probe in [PR #676](https://github.com/kubedoio/rustchat/pull/676) is also merged. The Android probe exercises HTTPS certificate trust and hostname rejection, authorization-header placement, and WSS hello/close/cancel behavior against a local test server. It does not wire transport into the app, compare a Rust transport, cover iOS, authenticate against a real backend, or provide physical-device or resource-budget evidence; it satisfies only a small portion of G1. #574 remains open.
2. **Foundation and authentication — #575–#576:** protocol DTOs, FFI safety, server/account selection, PKCE, secure credentials, and session revocation.
3. **Messaging vertical slice — #577–#578:** channel/DM navigation, unread state, composer, foreground realtime sync, deduplication, and explicit failure/recovery states.
4. **Collaboration and push — #579–#581:** threads, search, bounded attachments, session-bound device registration, versioned native push contract/privacy review, APNs/FCM, safe cold-start routing, and a reviewed decision on the proposed push-payload privacy change.
5. **Security and beta qualification — #582–#583:** supply-chain evidence, independent security review, real-device tests, resource measurements, and release documentation.
6. **Voice — #584:** separate optional build profile, not a messaging-client dependency or Lite gate.

## 7. Acceptance criteria for this design

- A first-time user can add a server, authenticate, open a channel or DM, read, send, and recover from a failed send without seeing protocol jargon.
- A returning user can identify the active server/account and find unread, mentions, and replies without searching multiple unrelated screens, using only supported server routes.
- Retries use the same `client_msg_id`/`pending_post_id` for the same logical post within one server/account; no recipient delivery receipt is claimed, and an optimistic send is not shown as confirmed before server acceptance.
- Online logout confirms server revocation before reporting it; offline logout clears local state immediately and discloses that the server session remains active until expiry or revocation from another authenticated session/device.
- Screen-reader, text scaling, keyboard, reduced-motion, and platform navigation behavior are covered on both platforms.
- TLS errors, session expiration, revoked access, offline logout, unavailable notifications, stale deep links, and server changes have explicit safe UX.
- No message/attachment content or session credentials are logged or included in client-visible/provider push payloads for native Lite by default. The current backend/proxy preview and token-prefix logging behavior remains a documented gap until the reviewed #580 contract and #581/#582 implementation land.
- Resource claims are backed by repeatable Android and iOS measurements on declared devices. Package-size claims do not stand in for memory or battery evidence.

## 8. Open questions for maintainer review

1. Should the primary navigation use the four destinations above, or a more compact inbox-plus-workspace layout?
2. Which minimum devices and OS versions will count for resource and accessibility qualification? The provisional matrix is in the [resource benchmark protocol](./resource-benchmark-protocol.md).
3. How should the in-app message-preview preference interact with OS lock-screen visibility settings, and should it be local-only or synced through existing user preferences?
4. Which v4 capabilities should be hidden when the server does not advertise them, and which should show an unavailable explanation, given that the manifest has feature flags but not per-action flags?
5. What evidence is needed before reconsidering E2EE or durable offline history as a separate architecture change?
6. Which compatibility boundary should #580 use to preserve existing Mattermost-compatible notification behavior while native Lite defaults to the generic opaque-target push contract?

No answer here authorizes backend API changes, feature expansion, changing ADR-011’s budgets, or a public release.
