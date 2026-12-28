# Proposed RustChat Native Mobile Client Design

**Status:** Proposed; requires maintainer review
**Date:** 2026-12-28
**Parent architecture:** [ADR-011: RustChat Lite Native Client](../../adr/ADR-011-rustchat-lite-native-client.md)
**Tracking:** [#572](https://github.com/kubedoio/rustchat/issues/572), [#574](https://github.com/kubedoio/rustchat/issues/574)–[#583](https://github.com/kubedoio/rustchat/issues/583); optional voice follow-up [#584](https://github.com/kubedoio/rustchat/issues/584)

This proposal describes the product shape and mobile experience for a first-party RustChat client. It supplements ADR-011 and does not change its architecture, threat model, issue acceptance criteria, or provisional budgets. It does not claim that the current G1 prototype is a usable or production-ready client.

## 1. Product goal

Build a branded, native mobile client for people using self-hosted RustChat. It should make the common team-chat tasks quick and predictable while keeping the shipped code, permissions, background activity, and stored data deliberately small.

The app should feel familiar to people who use modern team chat, while preserving RustChat’s own identity. Reuse the supported RustChat v4 API, capabilities, session contracts, and push proxy. Own the mobile UI and release artifact; do not fork Mattermost Mobile or embed the desktop SPA.

## 2. Design principles

1. **Fast to the next message.** Launch into the current server and account, show unread and mentioned conversations clearly, and make opening, replying, and switching channels direct.
2. **Native and accessible.** Use Compose on Android and SwiftUI on iOS. Support platform back navigation, dynamic text, screen readers, keyboard/inset behavior, and familiar touch targets.
3. **Security with understandable defaults.** Explain server trust and session state in plain language. Reject invalid TLS certificates. Keep notification previews private by default and make recovery limits visible.
4. **Small by scope.** Ship only the collaboration features required for the messaging product. Avoid plugin runtimes, WebViews, analytics SDKs, bundled media calling, and always-on background work.
5. **Honest delivery state.** Distinguish locally queued, server-accepted, failed, and stale data. Do not promise recipient delivery receipts unless a supported server event defines them. Never make an optimistic send look confirmed before the server accepts it.
6. **Server authority.** The server remains authoritative for access, membership, message permissions, and revocation. Cached or pushed references never grant access by themselves.

## 3. Proposed user experience

### 3.1 First run and account setup

- Ask for the RustChat server address and validate it as a canonical HTTPS origin. Show the normalized host before connecting.
- Plan password and browser-based OIDC authorization-code + PKCE flows under issue #576. Do not invent refresh-token behavior or offer a certificate bypass.
- Explain why notification access is useful when the user reaches the notification setting. Allow the user to continue without it.
- On a successful login, show a small account/server switcher with clear names and host identity. Visually separate data and notification targets by server/account.
- When online, clear local credentials and account-scoped data and report server logout/revocation only after the server confirms it. When offline, clear local credentials, cached UI data, pending deep links, and connection state immediately; explain that the server session remains active until expiry or revocation from another authenticated session/device. Do not promise deferred server revocation after deleting the credentials needed to request it.

### 3.2 Main navigation

Use a compact native structure with four primary destinations:

| Destination | Purpose |
|---|---|
| **Inbox** | Unread conversations, direct mentions, and replies requiring attention. |
| **Channels** | Team and channel navigation, with a compact recent list and channel search. |
| **Messages** | Direct messages and group DMs, ordered by recent activity. |
| **Search** | Explicit, team-scoped search with results that retain channel and thread context. |

The active server/account should remain visible without taking space from the conversation. Channel and DM lists should show unread state consistently. Do not use unread badges as a substitute for surfacing mentions and replies.

### 3.3 Conversation and composer

- Show a paged, virtualized native message list. Keep the current channel or DM context visible while reading a thread.
- Provide a plain-text composer in the initial messaging slice. Preserve draft text for the current foreground view only; do not create a durable offline outbox.
- Show a clear retry action after a failed send. Use the existing `pending_post_id`/`client_msg_id` deduplication contract as the stable idempotency identifier for an ambiguous retry; do not introduce a new header or field under this proposal. Do not replay a pending send across account/server changes.
- Make thread replies legible from the conversation and provide an explicit route back to the parent message.
- Render server content as restricted native text and approved formatting. Treat names, message bodies, URLs, attachments, and push targets as untrusted. Do not render active HTML or automatically fetch remote previews.
- Keep edit, delete, reactions, and attachments behind capability checks. Hide unsupported controls rather than showing actions that cannot succeed.

### 3.4 Notifications and deep links

- Default displayed text to generic notification text such as “New RustChat activity”; expose message previews only through an explicit privacy setting.
- Proposed push payload behavior: exclude message bodies by default and never put tokens, credentials, or authorization decisions in push payloads. The current [push guide](../../admin/push-notifications.md) documents message notifications with a preview of up to 100 characters plus sender/channel metadata. Changing that contract requires the #581 implementation and compatibility review; this proposal does not claim that the existing push proxy already provides the proposed behavior. Any opt-in preview mode needs a separately reviewed content-delivery path and updated contract/tests.
- Use APNs/FCM for notification delivery only. Do not rely on silent push for guaranteed execution or use it to authorize access.
- Resolve an opaque target only after authenticated app launch, against the configured server/account, and re-check current server authorization.
- If a target is stale, revoked, malformed, or belongs to a different account/server, return safely to the inbox and explain why.
- Do not depend on silent push for guaranteed execution and do not run periodic polling.

## 4. Architecture and trust boundaries

Retain the architecture accepted in ADR-011:

- **SwiftUI iOS shell** and **Compose Android shell** own UI, accessibility, lifecycle, secure credential storage, push integration, and platform-specific transport.
- **Shared Rust core via UniFFI** owns typed protocol data, bounded parsing, identifier normalization, capabilities, and shared synchronization/retry rules.
- **RustChat backend** remains the source of truth. The mobile app uses supported v4 routes and event semantics; it must not import backend runtime crates or require an API expansion without the compatibility review required by the existing process.
- **OS trust and storage** provide certificate validation and platform credential protection. There is no trust-all mode, plaintext credential fallback, custom cryptography, or self-designed encryption protocol.

The mobile app is not end-to-end encrypted under the current ADR. Transport TLS protects network hops; server-side message data remains visible to the RustChat service and its configured operators. The UI and marketing must not imply otherwise.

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

### Competitive snapshot

The U.S. iOS App Store listings observed on 2026-12-28 report 102.4 MB for Mattermost, 228.5 MB for Element X, 256.3 MB for Signal, 276.3 MB for Telegram, 392.1 MB for Slack, and 464.5 MB for WhatsApp. These are store-reported listing sizes, not installed data, RAM, or battery measurements; they can change by release and distribution. They show that a focused client can set a more ambitious package goal, but they do not prove RustChat can meet its provisional budget.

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

1. **G1 feasibility and measurement — #574:** prove both native shells, compare platform HTTPS/WSS with the Rust option, and record real-device evidence. The test-only Android probe in [PR #676](https://github.com/kubedoio/rustchat/pull/676) exercises HTTPS certificate trust and hostname rejection, authorization-header placement, and WSS hello/close/cancel behavior against a local test server. It does not wire transport into the app, compare a Rust transport, cover iOS, or provide physical-device or resource-budget evidence; it satisfies only a small portion of G1.
2. **Foundation and authentication — #575–#576:** protocol DTOs, FFI safety, server/account selection, PKCE, secure credentials, and session revocation.
3. **Messaging vertical slice — #577–#578:** channel/DM navigation, unread state, composer, foreground realtime sync, deduplication, and explicit failure/recovery states.
4. **Collaboration and push — #579–#581:** threads, search, bounded attachments, session-bound device registration, APNs/FCM, safe cold-start routing, and a reviewed decision on the proposed push-payload privacy change.
5. **Security and beta qualification — #582–#583:** supply-chain evidence, independent security review, real-device tests, resource measurements, and release documentation.
6. **Voice — #584:** separate optional build profile, not a messaging-client dependency or Lite gate.

## 7. Acceptance criteria for this design

- A first-time user can add a server, authenticate, open a channel or DM, read, send, and recover from a failed send without seeing protocol jargon.
- A returning user can identify the active server/account and find unread, mentions, and replies without searching multiple unrelated screens.
- Screen-reader, text scaling, keyboard, reduced-motion, and platform navigation behavior are covered on both platforms.
- TLS errors, session expiration, revoked access, offline logout, unavailable notifications, stale deep links, and server changes have explicit safe UX.
- Message/attachment content is not logged or included in push by default; cache and retry behavior are bounded and documented.
- Resource claims are backed by repeatable Android and iOS measurements on declared devices. Package-size claims do not stand in for memory or battery evidence.

## 8. Open questions for maintainer review

1. Should the primary navigation use the four destinations above, or a more compact inbox-plus-workspace layout?
2. Which minimum devices and OS versions will count for resource and accessibility qualification?
3. How should the in-app message-preview preference interact with OS lock-screen visibility settings?
4. Which v4 capabilities should be hidden when the server does not advertise them, and which should show an unavailable explanation?
5. What evidence is needed before reconsidering E2EE or durable offline history as a separate architecture change?

No answer here authorizes backend API changes, feature expansion, changing ADR-011’s budgets, or a public release.
