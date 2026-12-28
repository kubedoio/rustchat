# RustChat Lite Compatibility Baseline

**Status:** Proposed (2026-12-16)
**Backend revision:** `fa17c4b5` (`fa17c4b54504b93b8d144ba97d620fd2e33b531c`),
2026-12-16, repository `VERSION` 0.6.1
**Sources:** `backend/compat/capabilities.json` (schema 1, updated 2026-12-09,
`mm_compat_version` 9.5.0), `backend/compat/inventory_endpoints.csv`,
`backend/src/api/v4/**` router, `backend/tests/**`,
`docs/plans/production-safe-2026-12/contracts/mobile-light-client.md`,
`docs/plans/production-safe-2026-12/contracts/identity-session.md`,
`docs/plans/production-safe-2026-12/contracts/realtime-delivery.md`.
Proposed [product design](./product-design.md) and [native push contract](./push-notification-contract.md)
(#580/#581, [ADR-012](../../adr/ADR-012-native-mobile-push-notification-contract.md))
are not implemented and do not alter this pinned baseline.

Per ADR-010, a v4 route absent from `route_overrides` is treated as supported
only when implemented with a contract test; routes present in overrides use the
declared status. Features independently advertise supported/partial/unsupported.
This baseline records observed status at `fa17c4b5`; #575 must pin protocol
fixtures and reject unsupported/renamed routes rather than infer capability.

## Status key

- **S** — supported route (absent from `route_overrides`; subject to existing
  contract tests) or supported manifest feature.
- **P** — `partial` route override or feature; use only the documented subset.
- **U** — `unsupported` route override/feature (standard 501 where enforced, or
  explicitly not implemented); Lite must not call or advertise it.

## Feature manifest status

- **Supported:** `google_oauth`, `oidc`.
- **Partial:** `calls` (post-Lite; not Lite scope), `license` (not client
  feature), `office365_oauth` (generic OIDC provider only), `post_search`
  (PostgreSQL subset, no Elasticsearch modifiers).
- **Unsupported:** `compliance`, `data_retention`, `elasticsearch`, `ldap`,
  `mfa`, `oauth_apps`, `plugins`, `remote_cluster`, `saml`, `shared_channels`.
- Lite does not expose plugins, OAuth app management, admin console, compliance,
  retention policies, LDAP/SAML/MFA or shared channels. `post_search` partial
  means text search, team scope and `page`/`per_page` pagination only; channel/
  author filters are not advertised until the manifest marks them supported.

## J1–J10 route and event matrix

| Journey | Key routes/events at `/api/v4` (unless noted) | Status and notes | Existing evidence/gaps at `fa17c4b5` |
|---|---|---|---|
| **J1 Authenticate/sessions** | `POST /users/login`, `GET /users/me` (S); `POST /users/logout` (P); `GET /users/me/sessions`, `GET /users/{id}/sessions` (P); `POST /users/{id}/sessions/revoke`, `/revoke/all`, alias `POST /users/sessions/revoke/all` (P); OIDC v1 `/api/v1/oauth2/{provider}/login` + callback + `POST /users/login/sso/code-exchange` (S via `oidc` feature); `mfa`/`saml`/`ldap` (U) | Logout revokes only presented session; session objects use MM shape with `token: ""`; OIDC mobile PKCE returns opaque one-time code, one-use exchange returns session token only in its 200 JSON body (`{token, csrf:""}`); no token in callback URL, logs, headers or error bodies. `GET /users/logout` is a RustChat extension. | Backend journeys J1 in `backend/tests/mobile/j1_auth.rs` and `j1_sessions.rs` (E6-T1a). MFA remains unsupported. |
| **J2 Channels/unread/status** | `GET /users/me/teams`, `/users/me/teams/{team}/channels`, `/users/me/channels`, `/teams/{team}/channels`, channel members/unread, `POST /channels`, `PUT /channels/{id}/patch` (S); `POST /users/status/ids`, `GET/PUT /users/{id}/status` (S); `PUT /users/{id}/status/custom` (S), `DELETE /users/{id}/status/custom` (P), `GET /users/{id}/status/custom/recent` (S), `POST /users/{id}/status/custom/recent/delete` (P); `PUT /channels/{id}/members/{user}/notify_props` (P); `DELETE /channels/{id}` archive (P); custom status via profile `props["customStatus"]` | Custom status JSON keys `emoji,text,duration,expires_at`; status responses exclude text/emoji/expiry; `dnd_end_time` always 0 (known limitation). Events mapped in `map_envelope_to_mm`: `channel_created`, `channel_updated`, `channel_deleted`, `channel_restored`, `channel_viewed`, `status_change`, `user_updated`, `unread_counts_updated`. `channel_unread` is emitted (`backend/src/realtime/events.rs:126`, `backend/src/api/v4/channels/unread.rs:178`) but has no `map_envelope_to_mm` arm and is currently dropped by v4 mapping (gap pending implementation/tests; use `unread_counts_updated` or snapshot refresh). | Backend journeys J2 in `backend/tests/mobile/j2_channels.rs` (T1a); event mapping tested in `backend/tests/ws_event_mapping.rs`. E6-T3 live channel/unread/presence frontend gap: `frontend/e2e/channels-unread-presence.spec.ts` absent; no J2 lifecycle live event E2E. |
| **J3 Read/send messages** | `GET /channels/{id}/posts`, `POST /posts`, `PUT /posts/{id}/patch`, `DELETE /posts/{id}`, `POST /channels/members/me/view` (S); `POST /posts/{id}/ack`, `POST /posts/rewrite` (U, not needed) | Send uses `pending_post_id`/`client_msg_id`; duplicate send must not duplicate. Events: `posted`, `post_edited`, `post_deleted`, `post_unread`, `channel_viewed`. Deduplicate replay by channel/post ID. | E6-T1b missing: no `backend/tests/mobile/j3*` journey module. E6-T4a messaging resilience merged, but E6-T4b reconnect/network-flap E2E gap (`frontend/e2e/mobile-resilience.spec.ts` absent). |
| **J4 Light interactions** | `POST /reactions`, `POST /posts/{id}/pin`, `/posts/{id}/unpin`, `POST /files`, `GET /files/{id}`, `GET /files/{id}/preview`, `GET /files/{id}/thumbnail` (S); `DELETE /users/me/posts/{id}/reactions/{emoji}` and `/users/{user}/posts/{id}/reactions/{emoji}` (P); channel-scoped pin/unpin overrides (P); reaction add/remove and edit/delete routes require contract re-verification in #575 | Events: `reaction_added`, `reaction_removed`, `post_edited`, `post_deleted`. Pin/unpin and delete reaction have route-level contract tests named in manifest. | E6-T5c `frontend/e2e/light-interactions.spec.ts` exists (unwired by T9); E6-T1b backend J4 journey module missing. |
| **J5 Threads** | `GET /users/{id}/teams/{team}/threads` (use `/users/me/...` alias per contract), thread detail `GET /users/{id}/teams/{team}/threads/{thread_id}`, read/unread/following routes (`.../threads/{thread_id}/read/{timestamp}`, `.../set_unread/{post_id}`, `.../following`), `GET /posts/{id}/thread` (S); `PUT /users/{id}/teams/{team}/threads`, `/threads/read` (P) | Contract expects thread list/view with participants, reply, follow/unfollow; E6 decision D4 hydrates participants via thread list/detail APIs. Events: `thread_updated`, `post_edited`, `post_deleted`, `posted` (thread replies). | E6-T1c missing: no `backend/tests/mobile/j5*` module. E6-T5a `frontend/e2e/threads.spec.ts` exists (unwired by T9). |
| **J6 Search** | `POST /posts/search`, `POST /teams/{team}/posts/search` (route implemented; feature `post_search` P) | PostgreSQL subset only; no Elasticsearch. Use team-scoped search with `page`/`per_page`; advanced operators/channel/author filters are not advertised. Manifest `elasticsearch` U. | E6-T1c missing: no `backend/tests/mobile/j6*` module. E6-T5b `frontend/e2e/search.spec.ts` exists (unwired by T9). |
| **J7 Notifications/push** | `PUT /users/sessions/device` (P; MM route); `POST`/`DELETE /users/sessions/device` (P; RustChat extension, delete rejects malformed/empty body); `GET/PUT /users/{id}/preferences` (P); `GET/PUT /users/notifications`, `POST /notifications/ack` (U); push proxy `/send` contract | Device registration is session-bound and avoids logging tokens; existing server push-send path still logs first 20 chars via `token_prefix` (`backend/src/services/push_notifications.rs:128,401,468,478`), a gap to remove/redact under #580/#582. Push proxy payload: `token,title,body,platform,type,data{channel_id,post_id,type,sub_type?,version?,sender_id?,sender_name?,is_crt_enabled?,server_url?,call_uuid?}`; HMAC-authenticated backend→proxy. The proposed [native push contract](./push-notification-contract.md) (generic default, opaque target, no message/sender/channel content or credentials) is not implemented or part of this baseline; existing E6/Mattermost behavior remains current until #580/#581 review and migration. | #570 (device registration/deep links) was closed as superseded by #589; its follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are included in integration PR #593 and are not on the `fa17c4b5` baseline. E6-T1c missing: no J7 backend mobile journey; existing push-proxy unit tests (`push-proxy/src/main.rs:676-867`) cover HMAC validation, `/send` Android/iOS dispatch, and `/health`, while end-to-end backend↔push-proxy payload parity/contract coverage remains absent. Real-device APNs/FCM checklist open. E6-T6 `notification-deeplink.spec.ts` exists but unwired. |
| **J8 Voice (Lite non-goal)** | Calls plugin routes `GET /plugins/com.mattermost.calls/...` and signaling event `custom_com.mattermost.calls_signal`; feature `calls` P | Out of Lite first release; documented for contract completeness only. `plugins` feature U. Voice is post-Lite separate ADR/build profile (#584). | Backend call tests exist under `backend/tests/api_calls_signaling.rs`; E6-T7 `frontend/e2e/calls-mobile.spec.ts` exists (unwired). Not a Lite exit gate. |
| **J9 Reconnect/resync** | `GET /api/v4/websocket` subprotocol/auth (Authorization header or `Sec-WebSocket-Protocol`, never query token) with `connection_id`, `sequence_number`; events `hello`, `resync_required` reasons `hub_lagged`, `queue_full`, `durable_watermark_behind`, `durable_gap_truncated`, `session_expired`, plus close codes `4001`/`4002`/`4003` | Client treats any resync reason as snapshot refresh; revoked sessions must not auto-reconnect. Server `pong` includes `data.text="pong"` for mobile compatibility. Auth/session/revocation tests exist (`api_v4_websocket_lifecycle.rs`, `realtime_failure_matrix.rs`). | E6-T1b backend J9 journey module missing. E6-T4b reconnect/network-flap background E2E gap; no Lite native reconnect implementation yet. |
| **J10 Preferences/status** | `GET/PUT /users/{id}/preferences` (P); `PUT /users/{id}/status/custom` (S), `DELETE /users/{id}/status/custom` (P), `GET /users/{id}/status/custom/recent` (S), `POST /users/{id}/status/custom/recent/delete` (P); `GET /users/me` and `GET /users/{id}` expose `props["customStatus"]` (S) | Theme/notification prefs persist server-side where API supports; status read/write excludes text/emoji; custom statuses have exact keys and validation rules in contract. | Backend journeys J10 in `backend/tests/mobile/j10_preferences.rs` (T1a). |

## Event mapping summary

Events mapped via `map_envelope_to_mm` (verified by
`backend/tests/ws_event_mapping.rs` and
`backend/src/api/v4/websocket/connection.rs`): `posted`, `post_edited`,
`post_deleted`, `post_unread`, `reaction_added`, `reaction_removed`, `typing`,
`stop_typing`, `status_change`/`user_updated`, `channel_created`,
`channel_updated`, `channel_deleted`, `channel_restored`, `channel_viewed`,
`thread_updated`, `unread_counts_updated`, `ephemeral_message`,
`config_updated`, `user_added`, `user_removed`, and
`custom_com.mattermost.calls_signal` (post-Lite; via the generic `custom_`
passthrough around `connection.rs:1445-1452`).

Connection control messages are built directly in
`backend/src/api/v4/websocket/connection.rs`: `hello`
(`connection.rs:254-268`) and `resync_required`
(`connection.rs:38-54`, outside the normal sequence and triggers snapshot
refresh). They are covered by lifecycle/failure-matrix tests
(`api_v4_websocket_lifecycle.rs`, `realtime_failure_matrix.rs`), not
`ws_event_mapping.rs`.

`channel_unread` is emitted by RustChat but is not mapped in
`map_envelope_to_mm` and is dropped; Lite must use `unread_counts_updated` or
snapshot refresh until mapping/tests are added. Unknown events/fields must be
ignored safely by the Lite core.

## Concrete gaps at `fa17c4b5` (honest status)

- **Backend E6 journeys:** only J1/J2/J10 exist under `backend/tests/mobile/`
  (E6-T1a). J3–J9 backend journey modules (E6-T1b/T1c) are not present.
- **Frontend/E6:** `channels-unread-presence.spec.ts` (T3) and
  `mobile-resilience.spec.ts` (T4b) do not exist at this revision; mobile
  session journeys are intentionally folded into `frontend/e2e/auth.spec.ts`
  (no separate `session.spec.ts`). #570 was closed as superseded by #589; its
  follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are
  included in integration PR #593 and are not on the `fa17c4b5` baseline.
  E6-T9 CI
  live-spec/quarantine wiring is pending; new specs are not all wired.
- **Production-safe gates:** P2 staging evidence for session enforcement, P3
  24-hour durable-replay burn-in, and P4 mobile journey gate remain open. As of
  2026-12-16, E6 is In progress: T1a only (J1/J2/J10), with T1b/T1c, T3, T4b,
  T9, and P4 still open; proposed E7 does not redefine E6 or P4.
- **Compatibility caveat:** partial routes can still return Mattermost
  status-only envelopes (`enforced:false` with named route contract tests) until
  E1-T2 strict cleanup completes; Lite must only rely on fields/semantics
  verified by #575 fixtures, not assume full Mattermost parity.
- No unsupported route/feature is claimed for Lite. Unsupported calls,
  MFA/LDAP/SAML, plugins, elasticsearch, compliance/retention, OAuth apps and
  shared channels remain excluded.
