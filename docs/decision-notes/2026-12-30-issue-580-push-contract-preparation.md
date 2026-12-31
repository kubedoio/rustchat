# Decision Note: #580 native push contract preparation (non-ratifying)

**Date:** 2026-12-30
**Tracking:** #580
**Risk tier:** architectural

## What was decided

This note and the accompanying pure-Rust helpers are **non-ratifying preparation** for issue `#580` (`risk/architectural`, `needs-adr`) under **Proposed**
[ADR-012](../adr/ADR-012-native-mobile-push-notification-contract.md). Nothing here ratifies a push wire contract, changes production push behavior, modifies backend
or push-proxy code, exports UniFFI symbols, or edits ADR-012. No production push code or ADR change is authorized by this note; ADR-012 remains Proposed until
maintainer, compatibility (`@zoorpha` for `api/v4`), and security review accept it in `#580`.

The only code added is `mobile/core/src/push_contract.rs` (pure Rust, no new dependencies, no I/O, unit-tested in `mobile/core/tests/push_contract.rs`):

- Live v4 body builders for `/api/v4/users/sessions/device`: `build_device_attach_body(device_id, token)` emits exactly `{"device_id":"<base>:","token":"<trimmed-token>"}` for `POST`/`PUT`, and
  `build_device_detach_body(device_id)` emits `{"device_id":"<base>:"}` for `DELETE` with JSON body (`device_attach_path()` returns the path). `platform` is omitted because the server ignores it.
  Both builders canonicalize to the identical `"<base>:"` ID: attach trims `device_id` and derives platform from the colon prefix, while detach does **not** trim server-side. Keeping the token
  out of `device_id` forces server body-token fallback, avoids storing the token inside `device_id`, and lets token-free detach delete the exact row.
- Local strict validation returns existing `CoreError::InvalidInput` or `CoreError::InputTooLarge` (no new variants): non-empty trimmed base with server-recognized prefix `android`/`ios`/`apple`
  (unknown prefixes rejected locally rather than registering as `platform="unknown"`), no embedded `:` (no embedded token), no control/whitespace in base, no ASCII control or non-graphic
  characters in token. Bounds are `MAX_DEVICE_ID_BYTES = 254` (base + `:` ≤255) and `MAX_TOKEN_BYTES = 255` to fit `user_devices` `VARCHAR(255)` columns. Errors are `CoreError` values that never
  echo token input; the attach body doc comment marks its return value secret and forbids logging it.
- Pure opaque-target safety gate
  `evaluate_push_target(candidate, expected_server_origin, target_server_origin, expected_account_id, target_account_id, now_ms, expires_at_ms) -> TargetGateDecision`. It parses no guessed push
  wire DTO and returns `InboxFallback(TargetFallbackReason)` (`Empty` for `""`, `TooLong` for `>128` bytes, `Malformed` for anything outside ASCII alphanumeric/`-`/`_`, `ServerMismatch`,
  `AccountMismatch`, `Expired` for `expires_at_ms <= 0` or `expires_at_ms <= now_ms`) or `ResolveAfterAuth`. Reasons and `Debug` never contain the target string. Caller contract: expected
  origin/account must come from the configured authenticated session, `now_ms` from trusted local clock, and `expires_at_ms` from trusted local/server resolution metadata (not an untrusted push
  claim alone). `ResolveAfterAuth` means **only** eligible to attempt authenticated server-side resolution after auth against the configured origin — it **never** authorizes opening content; the
  caller MUST re-fetch and verify server authorization and fall back to Inbox on 403/404, deleted, revoked, or stale targets.

## Why

The task explicitly authorizes only client-side, non-production preparation while the protocol/security contract and its profile-selection boundary are undecided.
Inventing `push_profile`/`device_profile` in today's attach JSON is ineffective (serde ignores unknown fields and no DB column stores it), hardcoding native
push-payload DTOs or UniFFI exports would prematurely freeze unfinalized wire names, and putting guessed URLs or raw IDs in local target handling would create an
unsafe deep-link/authorization surface. Building the live v4 registration bodies and a strict local pre-gate now is useful under any ratified payload schema and
leaves payload DTOs and UniFFI bindings until `#580` finalizes field names.

## Verified current state (at `d96a1b05`)

- **Routes and auth:** `POST` and `PUT` map to `attach_device` and `DELETE` to `detach_device` at `/api/v4/users/sessions/device` (`backend/src/api/v4/users/mod.rs:209-212`), authenticated via
  `MmAuthUser` (`backend/src/api/v4/users/sessions.rs:87-92,162-166`). Per `backend/compat/capabilities.json` (`POST`/`PUT`/`DELETE /users/sessions/device`), Mattermost 9.5 registers only `PUT`;
  `POST` and JSON-body `DELETE` are RustChat extensions (`DELETE` is idempotent `{"status":"OK"}`).
- **"Session-bound" today means user-bound, not session-row-bound:** attach and detach filter only on `auth.user_id` (`sessions.rs:128-137,167-170`). `user_devices` has
  `UNIQUE(user_id, device_id)` and **no `session_id` column** (`backend/migrations/20260125000001_mattermost_compat.sql:13-21`), so revoking one session does not by itself delete rows created by
  another session of the same user. `#580` must decide whether session-bound lifecycle requires adding `session_id` binding/cleanup or explicit detach on logout plus session-generation
  invalidation.
- **Attach fields and parsing:** `AttachDeviceRequest` has `device_id: Option<String>`, `token: Option<String>`, `platform: Option<String>` (`#[allow(dead_code)]`),
  `device_notification_disabled`, and `mobile_version` (`sessions.rs:25-37`). Unknown JSON fields are ignored (no `deny_unknown_fields`). `platform` is never read; `mobile_version` is only
  included in a log line (`sessions.rs:122`) and never persisted or used for payload/profile selection.
- **Platform and token derivation:** `device_id` is trimmed and empty-after-trim returns 400 (`sessions.rs:103-110`). `parse_mobile_device_id` splits on the first `:`: prefix
  `starts_with("android")` → `android`, `starts_with("apple")` or `starts_with("ios")` → `ios`, otherwise `unknown`; missing `:` also yields `unknown` platform and empty parsed token
  (`sessions.rs:46-74`). Non-empty suffix after `:` wins over trimmed body `token`, which is only a fallback (`resolve_device_token`, `sessions.rs:76-85`). `j7_notifications.rs:148-214` pins this
  behavior, including `platform` body field being ignored.
- **Schema and silent persistence failures:** `user_devices` columns are `device_id VARCHAR(255)`, `token VARCHAR(255)`, `platform VARCHAR(32)` — no client-profile column
  (`20260125000001_mattermost_compat.sql:13-21`). Attach logs `warn!` on SQL insert/upsert error but still returns `200 {"status":"OK"}` (`sessions.rs:126-159`), so oversized tokens (>255 bytes)
  can silently fail to persist. Detach binds raw `input.device_id` with no trim (`sessions.rs:167-170`).
- **Payload and log privacy gaps (current behavior, not fixed here):** message push builds `title` = sender (DM) or `"<sender> in <channel>"` and `body` = the `message` argument with no
  truncation in this function (`push_notifications.rs:603-607`), then serializes proxy `title`, `body`, `token`, `platform`, `type`, and `data` containing Mattermost-encoded
  `channel_id`/`post_id` plus `version="2"`, `sender_name`/`channel_name`/`server_url` (`push_notifications.rs:254-271,618-626`; asserted in `j7_push_contract.rs:152-195`). Full `title` is logged
  at `push_notifications.rs:425` and 20-char `token_prefix` at `push_notifications.rs:128,405,472,482`. Push proxy logs 20-char `token_prefix` at `push-proxy/src/main.rs:444-447`,
  `push-proxy/src/fcm.rs:189`, and `push-proxy/src/apns.rs:269,313`. Removal/redaction of `token_prefix` (and secret logging) belongs to `#581`/`#582` **only under a ratified ADR/contract** — not
  this PR.
- **HMAC proxy auth preserved:** backend signs `"{timestamp}:{nonce}:{sha256_hex(body)}"` with HMAC-SHA256 into `x-push-proxy-signature`, `x-push-proxy-timestamp`, `x-push-proxy-nonce`
  (`push_notifications.rs:277-308`). Proxy enforces ±300 s timestamp window, 5-minute nonce dedup with bounded capacity (50,000 nonces → 429 when full), and constant-time signature comparison
  (`push-proxy/src/main.rs:327-405`). Any new profile must keep this envelope intact.

## Compatibility boundary options for `product-design.md` open question 6

Open question 6 (`docs/plans/rustchat-lite/product-design.md:141`) asks how native Lite defaults to generic opaque-target pushes without altering existing
Mattermost-compatible notification behavior. Only Lite opt-in devices may receive the native profile; existing Mattermost/mobile clients with no explicit Lite opt-in
must keep byte-identical v4 attach payloads on the wire and the existing `PushRequest` `/send` payload shape (`token`, `title`, `body`, `platform`, `type`, `data`)
and preview/deep-link semantics. **Only `client_kind == "lite"` (or the ratified equivalent discriminator) selects the generic profile; default/absent/unknown values
MUST select the legacy profile.**

| Option | Mechanism and DB/compat cost | Existing-client compatibility and trade-offs | Verdict |
|---|---|---|---|
| **A — Explicit opt-in attach extension (`client_kind` or `device_profile`), persisted on `user_devices`** (recommended) | Add optional string field to `AttachDeviceRequest`, migration adding e.g. `client_kind VARCHAR(32) NOT NULL DEFAULT 'mattermost'` (or nullable defaulting to legacy), persist in upsert, branch payload builder on stored value. Costs one reviewed migration + `api/v4` struct/query change + compat tests. | Omitting field on MM/iOS/Android requests yields default legacy row and unchanged v4 body bytes and legacy push bytes. Explicit server-visible opt-in survives restart and selects per-device profile correctly on mixed-account devices. Must coordinate server-before-client rollout or server capability advertisement so an old server ignoring the field cannot silently give Lite preview pushes. | **Recommended** — clearest security invariant and auditability; highest review ceremony (migration + gated `api/v4`). |
| **B — Versioned profile field on proxy `/send` only** | Add optional `profile`/`version` field to proxy `PushRequest` (and backend `PushProxyPayload`), defaulting to legacy. Avoids v4 request struct edit if backend sets it from another signal. | Existing proxy requests missing the field stay byte/shape compatible via default. Alone it does not tell the backend *which devices* want Lite profile — backend still needs a stored per-device flag or prefix rule, otherwise selection becomes global or caller-spoofed. Also touches HMAC body bytes and proxy contract tests. | Useful as the **backend→proxy** internal carrier of Option A's decision, insufficient as sole registration boundary. |
| **C — `device_id` prefix namespace (e.g. `android_lite-v1:…`)** | No DB migration or `AttachDeviceRequest` change: existing `starts_with("android")`/`ios`/`apple` still derives correct `platform` and stores full `device_id`; send path parses prefix to choose profile. | Zero v4 wire/schema change and legacy clients never use the prefix. Encodes security policy in a client-controlled string, couples profile/version negotiation to Mattermost's device-ID convention, allows mixed profiles on one user and prefix squatting/spoofing by modified clients, and makes profile changes require device-ID migration. | Fallback only if maintainers reject migration; weaker explicit contract than Option A. |

For Option A, maintainers and compat reviewer (`@zoorpha` for `backend/src/api/v4/**` and `backend/compat/**`) plus human DB/migration review must approve: exact
field name (`client_kind` vs `device_profile`) and enum values, default/NULL semantics, migration backfill and rollback, updated `capabilities.json`
`reason`/contract-test entries, mixed legacy+Lite devices for one user, and rollout/capability negotiation proving existing clients' request and push bytes are
unchanged.

## UNRATIFIED candidate native profile and target design (for #580 to finalize)

All field names below are **illustrative candidates only** — intentionally not coded as Rust DTOs or UniFFI exports:

- **Selection/versioning:** persisted `client_kind = "lite"` on attach plus integer `version = 1` on the internal native profile; backend only emits native profile for `client_kind == "lite"`
  rows. Rollout gated on server advertising support (or capabilities entry) before Lite opts in.
- **Generic visible content:** OS-displayed alert title `"RustChat"` (or generic fallback title) and body exactly `"New RustChat activity"`, default sound, no sender/channel/team names, no
  message text, no filenames/attachments, no badge count if badge could leak activity (or fixed/normal badge — maintainer choice). Provider `data`/custom dictionary carries at most
  profile/version tag plus the opaque target string; the infrastructure `token` stays only in the HMAC-authenticated backend→proxy envelope, never in client-visible payload fields.
- **Opaque routing reference properties (recommendation):** server-minted **128-bit CSPRNG random** value encoded unpadded base64url (22 chars, strict `[A-Za-z0-9_-]` charset, well under 128
  bytes). Prefer random reference backed by a server-side mapping (keyed by random reference or its SHA-256 hash, storing user_id, bound session/auth-generation, and target identifiers) over
  self-contained HMAC blobs or client-visible channel/post IDs: random references are non-derivable, leak no ID correlation, and are trivially revocable/deletable. Bind server-side to account +
  session generation (or session ID once session-bound registration is added) with short TTL (e.g. 15–30 minutes, never exceeding session lifetime); single-purpose (target resolution only),
  non-authorizing, and invalidated on logout/revoke/account switch.
- **Deterministic resolution and fallback:** tap opens app → authenticate against configured origin → run local gate (`evaluate_push_target`-equivalent) → authenticated server resolve endpoint
  checks reference ownership/binding, expiry, current session/revocation state, and current channel/post membership permissions → only then navigate to fetched content. Any malformed,
  expired/stale, wrong-server, wrong-account, revoked, deleted, or 403/404 result deterministically opens **Inbox** with a non-sensitive explanation (no cached prior content shown from the push).
  Clear pending targets and local routing state on logout/server switch.
- **Why silent/data-only push was rejected (ADR-012 line 47):** iOS (APNs background pushes) and Android (FCM data messages under Doze/app-standby/battery restrictions or force-stop) do not
  guarantee timely background execution; fetches can be delayed or dropped, and silent push cannot authorize access. Users would miss notifications while payloads still could not carry previews —
  so ADR-012 chooses a visible generic alert and authenticated post-tap fetch instead.

## Privacy and compatibility verification matrix (for #580 / #581 / #582)

| Area | Required invariant / forbidden content | Planned test and regression anchors |
|---|---|---|
| Client-visible & APNs/FCM payload privacy (`#581`) | **Forbidden:** message/attachment content or text previews, filenames, sender/display names, channel/DM/team names, message subjects, session/access/refresh/OIDC tokens or credentials, device token or prefix inside visible payload. | Backend→proxy stub tests modeled on `backend/tests/mobile/j7_push_contract.rs` plus proxy→provider JSON tests asserting exact allowed keys and literal `"New RustChat activity"` for Lite rows; `notifications.json` legacy fixtures unchanged for non-Lite. |
| Logs and diagnostics (`#582`, with `#581` payload changes) | **Forbidden in backend, push-proxy, and client logs:** full device tokens or 20-char `token_prefix`, push body/title previews, sender/channel names in payload logs, session/OIDC/HMAC secrets. Must remove/redact `token_prefix` at `push_notifications.rs:128,405,472,482`, `push-proxy/src/main.rs:447`, `fcm.rs:189`, `apns.rs:269,313` and review `title` logging at `push_notifications.rs:425` and upstream error `body` logs. | Negative log-capture tests injecting unique canary tokens/names/bodies and asserting zero canary or 20-char prefix occurrences; grep/static checks in `#582`; log tests run under Proposed→Accepted ADR before implementation merges. |
| Legacy compatibility regression (`#580`/`#581`) | Existing MM/iOS/Android/E6 preview, `version="2"` data keys, MM-encoded `channel_id`/`post_id`, call VoIP fields, and `{"status":"OK"}` responses unchanged. | `j7_push_contract.rs`, `j7_notifications.rs`, `backend/tests/fixtures/mobile/notifications.json`, `backend/tests/api_v4_device_notifications_contracts.rs`, `backend/compat/capabilities.json`, and full compatibility CI matrix. |
| Proxy HMAC and rate limits (`#580`/`#582`) | HMAC-SHA256 `timestamp:nonce:body_hash` verification, ±300 s skew, nonce replay cache, and constant-time compare preserved. Test attach/send flood and proxy nonce capacity exhaustion returning 429 (proxy `main.rs:370-381`) and server route/IP rate limits (`rate_limit` middleware). | Existing `push-proxy/src/main.rs:730-806` tests (`hmac_valid_request`, `hmac_expired_timestamp`, `hmac_invalid_signature`, `hmac_replayed_nonce`, plus boundary/capacity tests) kept green; add flood/429 and signature-tamper tests with extra profile field present. |
| Ownership, lifecycle, and stale cleanup (`#580`/`#581`) | Cross-account ownership: same `device_id` under two users stays isolated (`user_devices` unique `(user_id, device_id)`, see `api_v4_device_notifications_contracts.rs:436`); user A cannot resolve or receive user B's opaque target; revoke/logout/deactivate blocks new delivery and invalidates references. Invalid/unregistered provider tokens cleaned by existing `delete_invalid_device` (`push_notifications.rs:395-405,478-485`) — verify Lite profile rows also cleaned. | Real backend/proxy integration tests: token rotation on re-attach upsert, cross-account `device_id` and opaque-target collision attempts, logout/revoke/session-expiry delivery refusal and reference invalidation, expired TTL target → Inbox, stale/wrong-server/wrong-account/malformed targets → Inbox, invalid APNs/FCM token row deletion, and silent SQL upsert failure fix or surfaced error. |
| Session-binding and migration gaps (`#580` decision required) | Close or explicitly disposition user-only binding (`user_devices` lacks `session_id`) and silent `200 OK` on failed attach insert (`sessions.rs:126-159`); verify server capability/rollout gate prevents silent legacy-preview fallback for opted-in Lite devices. | Tests for revoking one of two sessions of the same user, DB failure on >255-byte token/column constraint, attach on legacy server response handling, and mixed legacy + Lite devices for the same account. |

## Scope and removal condition

This preparation is bounded to `mobile/core/src/push_contract.rs`, its one-line module declaration, its integration test, and this decision note/README index entry.
Its scope expires once `#580` records a ratified decision and ADR-012 moves out of Proposed: before any UniFFI or production transport wiring, maintainers must
update or remove these helpers to match the ratified profile-selection field, registration schema/column widths, and target encoding/TTL. Until then,
`ResolveAfterAuth` and the body builders are test-only preparation and grant no runtime authorization or server capability.
