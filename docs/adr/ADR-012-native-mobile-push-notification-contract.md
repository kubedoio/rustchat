# ADR-012: Native Mobile Push Notification Privacy Contract

**Date:** 2026-12-28
**Status:** Proposed
**Risk tier:** architectural (protocol/security contract for native mobile notifications)
**Related:** [ADR-011](./ADR-011-rustchat-lite-native-client.md),
[product design](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/product-design.md),
[proposed native push contract](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/push-notification-contract.md),
[compatibility baseline](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/compatibility-baseline.md),
[threat model](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/threat-model-masvs.md),
[existing push guide](../admin/push-notifications.md);
[#580](https://github.com/kubedoio/rustchat/issues/580),
[#581](https://github.com/kubedoio/rustchat/issues/581),
[#582](https://github.com/kubedoio/rustchat/issues/582)
**Baseline:** `fa17c4b5` (2026-12-16)

> Proposed for #580 review only. This ADR does not ratify a payload/protocol change,
> does not change E6/Mattermost-compatible push behavior, and authorizes no
> backend or push-proxy implementation. Maintainer, compatibility, and security
> review are required before implementation in #581.

## Context

The existing push path optimizes for Mattermost-compatible clients and browser
push: the backend sends a sender/channel title, a message preview of up to 100
characters, and channel/post/sender/server metadata through the
HMAC-authenticated push proxy to APNs/FCM. That behavior is useful for previews,
but it exposes message content and social metadata to Apple/Google and lock
screens. The current backend send path also logs a `token_prefix` (first 20
characters of a device token), which the [threat model](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/threat-model-masvs.md)
records as a gap to remove/redact under #580/#582.

RustChat Lite is a separate native client under ADR-011. Issue #580 calls for a
versioned native notification contract that defaults to generic notifications
with an opaque routing reference, excludes text, sender/channel names, and
session credentials, and preserves compatibility for existing clients. Issue
#581 owns the provider implementation and generic-default behavior; #583 owns
beta qualification. A native-only default must not silently break existing
Mattermost-compatible notifications or deep links.

## Alternatives considered

| Option | Trade-offs | Verdict |
|---|---|---|
| Change the existing push proxy `/send` contract globally to generic-only payloads | Simplest single code path, but silently changes existing Mattermost-compatible and browser push previews/deep links and breaks existing compatibility expectations. | Rejected |
| Add a versioned native push contract/profile on the existing push proxy; keep existing behavior unchanged until a separately reviewed migration | Requires explicit version/profile negotiation and compatibility tests, but lets native Lite default to minimal payloads without changing existing clients. | Proposed |
| Silent/data-only push with client-side fetch before display | Reduces provider-visible content, but OS background execution is not guaranteed; notifications may be delayed or missed and silent push cannot authorize access. | Rejected |
| End-to-end encrypted push or proxy-blind content | Stronger provider privacy, but RustChat has no E2EE architecture and adding one is out of scope for ADR-011/#580. | Rejected |

## Decision

Propose a versioned native push contract on the existing push proxy, detailed in
[`docs/plans/rustchat-lite/push-notification-contract.md`](https://github.com/kubedoio/rustchat/blob/main/docs/plans/rustchat-lite/push-notification-contract.md),
subject to #580 review:

1. **Generic default.** Native Lite notifications default to generic displayed
   text (for example "New RustChat activity") with no message/attachment
   content, sender names, or channel names in client-visible or APNs/FCM
   payloads. Any opt-in preview mode requires a separately reviewed
   content-delivery path and updated contract/tests.
2. **Opaque routing target.** Native delivery carries an opaque, non-authorizing
   routing reference instead of message content or direct access grants. The
   client resolves it only after authenticated launch against the configured
   server/account and re-checks current server authorization. The exact encoding
   and wire field names are finalized in #580; the reference must not reveal
   message content or sender/channel names and must never authorize access by
   itself.
3. **No credentials or content in logs or provider payloads.** Never include
   message/attachment content, sender/channel names, or session/access/refresh/
   OIDC credentials in client-visible or APNs/FCM payloads. Remove/redact the
   existing `token_prefix` logging and any device-token/secret logging in
   #581/#582. The backend→proxy HMAC envelope still needs the target device
   registration token to route to APNs/FCM; that token is infrastructure
   metadata, must not be placed in client-visible content, and must be redacted
   from logs.
4. **Session-bound registration and honest lifecycle.** Device registration and
   detach remain session-bound. Logout/account switch clears local notification
   and routing state and detaches registration where the server is reachable.
   A revoked/logged-out session must not authorize new delivery; already-queued
   provider delivery cannot be recalled and must be disclosed honestly.
5. **Compatibility preservation.** Existing Mattermost-compatible/E6 push
   payload and preview behavior remains in force until a separately reviewed
   compatibility change and migration are approved. The native contract must be
   versioned/selectable and covered by regression tests for the existing path.
6. **No new authorization surface.** Notification taps and opaque targets are
   untrusted input. APNs/FCM delivery does not authorize access, and the app
   fetches authoritative state from the server after authentication.

## Consequences

- **Positive:** native notifications can default to private generic content
  without exposing text, sender/channel names, or credentials to APNs/FCM, while
  existing clients keep working during a controlled migration.
- **Cost:** the push proxy/backend need versioned contract selection, additional
  payload/privacy tests, logging redaction, and compatibility coverage.
- **Risk:** generic notifications reduce at-a-glance usefulness; lock-screen
  semantics and any opt-in preview design remain open decisions. Queued
  provider deliveries cannot be recalled after logout/revocation.
- **Non-claims:** this ADR does not implement #580/#581, remove the current
  preview/token-prefix gaps by itself, add E2EE, or authorize G3/API changes. It
  remains Proposed until maintainer/compatibility/security review and issue
  acceptance evidence are recorded.
