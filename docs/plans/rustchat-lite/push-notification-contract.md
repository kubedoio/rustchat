# Proposed Contract: Native Mobile Push Notifications

**Status:** Proposed; requires #580 compatibility/privacy review and maintainer
approval. Not implemented and not an E6/Mattermost contract change.
**Date:** 2026-12-28
**Decision:** [ADR-012](../../adr/ADR-012-native-mobile-push-notification-contract.md)
**Product design:** [RustChat Lite product design](./product-design.md)
**Related:** [E6 mobile light-client contract](../production-safe-2026-12/contracts/mobile-light-client.md),
[compatibility baseline](./compatibility-baseline.md),
[threat model](./threat-model-masvs.md),
[existing push guide](../../admin/push-notifications.md)
**Owners:** contract/privacy review #580; implementation #581; logging/security
hardening #582; beta qualification #583.

## 1. Scope and compatibility

This contract specifies the proposed native Lite notification contract on the
existing HMAC-authenticated push proxy. It does not change the current
Mattermost-compatible/E6 push payload, preview, or deep-link contract described
in the [push guide](../../admin/push-notifications.md) and J7 of the
[E6 mobile light-client contract](../production-safe-2026-12/contracts/mobile-light-client.md).

- The native contract must be versioned/selectable so existing clients receive
  the existing behavior until a separately reviewed migration is implemented
  and tested.
- Exact wire field names and version negotiation are finalized in #580. The
  requirements below are normative for that design; where this document names
  no field, #580 must choose an encoding and add contract tests.
- **Current gap:** the backend currently sends title/body previews and
  channel/post/sender/server metadata and logs `token_prefix` in the push-send
  path. Those behaviors are not compliant with the proposed native default;
  #581/#582 own implementation and evidence. Do not cite this proposal as proof
  that current payloads or logs are private.

## 2. Native payload requirements

1. **Generic by default.** Native Lite notifications display generic text such
   as "New RustChat activity". By default, client-visible and APNs/FCM payloads
   must exclude:
   - message text and attachment content or filenames;
   - sender/display names, channel/DM names, team names, and message subjects;
   - session, access, refresh, or OIDC credentials and secrets.
2. **Opaque routing target.** Native payloads may include an opaque
   routing reference so a tap can open the authenticated app and navigate after
   an authoritative fetch. The reference is not a capability or credential and
   must not authorize access. The contract must ensure it does not reveal
   message content, sender/channel names, or credentials; #580 defines its
   encoding, lifetime, account/server binding, and behavior on stale/revoked
   targets.
3. **Minimal provider metadata.** APNs/FCM payload fields are limited to what is
   needed for OS delivery plus the generic text and opaque target (if #580
   retains one). Do not include raw message bodies or previews in a generic
   default notification.
4. **Device token boundary.** The backend→push-proxy request still needs the
   target device registration token to reach APNs/FCM. That token is
   infrastructure metadata: it must not appear in client-visible notification
   content, must not be logged in full or by prefix, and must be handled as a
   secret. FCM access tokens/APNs keys and HMAC secrets remain server-side.
5. **Logs and diagnostics.** Backend, push proxy, and client diagnostics must
   not log message/attachment content, sender/channel names, session/access/
   refresh/OIDC credentials, device tokens, their prefixes, or push secrets.
   #582 verifies redaction and log tests; #581 removes/redacts the current
   `token_prefix` gap.

## 3. Registration, delivery, and lifecycle

- Device registration/detach uses the existing session-bound device routes. The
  registration is associated with the authenticated session/server/account;
  logout/account switch detaches where the server is reachable and clears local
  notification/routing state and pending targets.
- A revoked or logged-out session must not authorize new delivery. Already
  queued provider delivery cannot be recalled; the product UX must disclose
  that limitation rather than promise immediate recall.
- APNs/FCM are delivery channels only. Do not rely on silent push for guaranteed
  background execution, authorization, or periodic polling.
- Delivery of a notification is not authorization to read content. On tap,
  after authenticated launch, the app validates the opaque target against the
  configured server/account, fetches authoritative data from the server, and
  re-checks server authorization.
- Stale, revoked, malformed, or wrong-account/server targets resolve safely to
  the inbox with an explanation, without disclosing prior content.

## 4. Preview setting and OS visibility

Generic text is the default for native Lite. Any user-visible message preview
is opt-in and requires a separately reviewed content-delivery contract, updated
threat model, tests, and compatibility review; it must still exclude session
credentials and secrets, and must explain that previews can appear on lock
screens/notification history according to OS settings. Whether the preference is
local-only or server-synced, and its interaction with OS preview controls, is
an open maintainer decision in the product design.

## 5. Required verification and evidence

- #580: finalized version/profile selection, payload schema/privacy review,
  compatibility plan, and tests proving existing clients retain current
  behavior.
- #581: backend/push-proxy implementation tests asserting no message/attachment
  content, sender/channel names, or session credentials in native
  client-visible/APNs/FCM payloads; device-token/log redaction tests; safe
  cold-start target resolution tests.
- #582: logging/redaction review, negative tests, and independent security
  review evidence.
- #583: real-device APNs/FCM checks, lock-screen/notification preview behavior,
  logout/revocation behavior, and residual-risk disclosure before beta.

## 6. Out of scope

- E2EE or provider-blind push content.
- Changing E6/Mattermost-compatible preview/deep-link behavior without a
  separately reviewed migration.
- Voice/call payload changes (#584) and plugin/remote notification surfaces.
- Claiming current backend/proxy behavior already meets this proposed contract.
