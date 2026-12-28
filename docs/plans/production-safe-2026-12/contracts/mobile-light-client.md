# Contract: Mobile Light Client

Defines the mobile surface this program commits to. "Light" means the journeys
below work reliably; it does not mean feature parity with the Mattermost mobile
app.

## 1. Client assumption

- Native E6 client scope excludes native Lite: E6 delivers no native app;
  native Lite under `mobile/**` follows ADR-011 only, outside E6 and #419.
- The supported clients are (a) the existing responsive web SPA at a mobile
  viewport / installed PWA, and (b) Mattermost-compatible mobile clients on the
  v4 API.
- Both consume the same v4 endpoints and WebSocket events.
- J7 push behavior in this contract remains the current E6/Mattermost-compatible
  contract. The proposed native Lite push contract
  ([`push-notification-contract.md`](../../rustchat-lite/push-notification-contract.md),
  [ADR-012](../../../adr/ADR-012-native-mobile-push-notification-contract.md))
  is outside E6 and not in force; #580/#581 must separately review and preserve
  existing behavior before any migration.

## 2. Required journeys

Each journey is an acceptance test that runs against a real backend (E4/E6).

### J1 — Authenticate

- Password login, OIDC login, logout, logout-all.
- Expired/revoked session returns the user to login with a clear message.
- Tokens stored securely; no token in URLs or logs.

Endpoints: `POST /users/login`, `/users/logout`, OIDC authorize/callback,
`GET /users/me`, session endpoints from the identity contract
(`POST /users/{user_id}/sessions/revoke/all`), plus the compatibility alias
`POST /users/sessions/revoke/all`.

### J2 — Browse channels and unread state

- Team/channel list, public/private/DM/GM, unread counts and mentions.
- Presence and custom status render.
- Channel created/renamed/archived arrives in real time (E1-T7).

Endpoints: `GET /users/me/teams`, `/users/me/teams/{team_id}/channels`,
`/users/me/channels`, `/teams/{team_id}/channels`, channel member and unread
endpoints, `GET/PUT /users/{user_id}/status`, `POST /users/status/ids`.

Custom status is exposed on user profiles: `GET /users/me` and
`GET /users/{user_id}` return `props["customStatus"]` as a JSON-encoded string
with exact keys `emoji`, `text`, `duration`, and `expires_at` (RFC3339;
`0001-01-01T00:00:00Z` when there is no expiry). RustChat implementation
behavior: when custom status is unset or expired, profiles clear/omit
`customStatus` and return `props: {}` (Mattermost stores an empty
`customStatus` string instead).

Status reads and writes (`GET/PUT /users/{user_id}/status`,
`POST /users/status/ids`, plus the RustChat convenience alias
`GET/PUT /users/me/status`; Mattermost v9.5 uses the per-user route) return
`{user_id,status,manual,last_activity_at,dnd_end_time}` only; they never include
`text`, `emoji`, or `expires_at`. `PUT /users/{user_id}/status` requires a body
with `user_id` matching the URL user id and a presence `status`. Known
limitation: `UserStatusResponse.dnd_end_time` is currently always `0`; timed DND
end-time persistence is not implemented (no schema migration).

`PUT /users/{user_id}/status/custom` accepts
`{emoji,text,duration,expires_at}` and returns `200 {"status":"OK"}`. It
rejects empty emoji and text, allows empty emoji when text is set (no default
emoji), and truncates text to 100 runes. Canonical durations are `""`,
`thirty_minutes`, `one_hour`, `four_hours`, `today`, `this_week`, and
`date_and_time`. RustChat compatibility aliases (not Mattermost v9.5; v9.5
rejects them) map `dont_clear` -> `""` and `custom_date_time` ->
`date_and_time`. Non-empty valid durations require a future RFC3339
`expires_at`; any past or non-RFC3339 `expires_at` is rejected regardless of
duration, while `duration: ""` with a future `expires_at` canonicalizes to
`date_and_time`. RustChat also rejects whitespace-only custom status emoji/text
(stricter than Mattermost v9.5's exact-empty check).
`DELETE /users/{user_id}/status/custom` clears the status and returns
`200 {"status":"OK"}`. `GET /users/{user_id}/status/custom/recent` is a RustChat
extension (Mattermost stores recent statuses in preference
`custom_status/recent_custom_statuses`); it returns status objects with the
same four keys, deduped by text and capped at 5 entries.
Create endpoints `POST /channels`, `POST /channels/direct`, `POST /channels/group`,
and `POST /channels/{channel_id}/members` return `201 Created`; D/G channel
objects report `team_id: ""` while O/P retain the team id.

Session objects use the full Mattermost shape (`id`, `token`, `create_at`,
`expires_at`, `last_activity_at`, `user_id`, `device_id`, `voip_device_id`,
`roles`, `is_oauth`, `expired_notify`, `props`, `team_members`, `local`) with
`token: ""`; token material is never returned.

### J3 — Read and send messages

- Open a channel, page backwards through posts, see new posts live.
- Send with `pending_post_id`/`client_msg_id`; duplicate sends do not duplicate.
- Optimistic send, failure state, retry.
- Mark channel viewed; unread clears consistently.

Endpoints: `GET /channels/{id}/posts`, `POST /posts`, `PUT /posts/{id}/patch`,
`DELETE /posts/{id}`, `POST /channels/members/me/view`.

### J4 — Light interactions

- React/unreact, edit own post, delete own post, pin/unpin (member, per E1-T6).
- Attachment upload and image preview.

Endpoints: reactions, `/posts/{id}/patch`, `/files`, `/posts/{id}/pin`.

### J5 — Threads

- Thread list and thread view with participants (not empty), reply, follow/unfollow.

Endpoints: `GET /users/me/teams/{team_id}/threads`, `GET /posts/{id}/thread`,
`GET /posts/{post_id}/thread` participants, `POST /posts`.

### J6 — Search

- Search within the current team; results paginate.
- Scope: message text, channel filter, author filter if the manifest marks it
  supported. Advanced operators are optional for the light client.

Endpoints: `POST /posts/search`, `POST /teams/{team_id}/posts/search`.

### J7 — Notifications

- Register/unregister push; receive DM, mention and (if `notify_props` says all
  activity) channel notifications.
- Tapping a notification opens the correct channel and post.
- Email notification preference is honoured (E1-T5).

Endpoints: `POST /users/sessions/device` device registration path used by push,
`PUT /users/{id}/preferences`, push proxy payload contract.

### J8 — Voice calls (light)

- Join/leave a channel call, mute/unmute, see participants.
- Ringing/VoIP push for incoming calls.
- Video and screen share on mobile are out of scope.

Endpoints: calls plugin lifecycle, TURN credentials,
`custom_com.mattermost.calls_signal` WS event (mapped in E1-T7).

### J9 — Reconnect

- Network loss and app backgrounding reconnect without duplicate or missing
  messages.
- On `resync_required`, fetch a snapshot and continue; no silent gap.

Endpoints: `/websocket` with `sequence_number`, `resync_required` contract.

### J10 — Preferences and status

- Notification prefs, theme (light/dark), custom status with expiry.
- Preferences persist server-side where the API supports it.

Endpoints: `/users/{id}/preferences`,
`PUT/DELETE /users/{user_id}/status/custom`,
`GET /users/{user_id}/status/custom/recent`. Current custom status is read from
`props["customStatus"]` on `GET /users/me` and `GET /users/{user_id}` (see J2).

## 3. Non-goals

- Native iOS/Android E6 client code (native Lite `mobile/**` is ADR-011 scope).
- Video capture, screen share on mobile, call recording.
- Advanced search operators, plugin UI, OAuth app management, admin console.
- Offline write queue beyond optimistic send + retry.
- i18n.

## 4. Acceptance criteria

1. Every journey has an automated test against a real backend, not a mock.
2. Push deep links resolve to the exact post after a cold start.
3. Reconnect tests cover app background/foreground and network flap.
4. No journey depends on a route that the capability manifest marks
   `unsupported`.
5. A revoked session cannot continue any journey.
6. Mobile viewport (390×844) has no horizontal scroll or unreachable primary
   action in J1–J3.

## 5. Failure UX rules

- offline: banner, queued-send state, automatic retry;
- revoked session: modal to sign in, no retry loop;
- `resync_required`: silent snapshot refresh, no user-facing error unless it
  repeats;
- call failure: explicit reason and a retry action.
