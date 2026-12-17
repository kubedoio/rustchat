# E6-T1c — Manual Device Checklist (OPEN, external)

**Status: OPEN — not executed in this PR.** All items below are external
manual device checks to be performed by a maintainer with physical Android/iOS
devices and push credentials. Nothing here is a record of completed device
verification; every checkbox is intentionally left unchecked.

## Automated coverage boundary

Automated tests cover the API and payload-shape contract only:

- Backend mobile contract tests (J5–J8): threads, search, device
  registration/unregistration, notification preferences (including profile
  `email=false` suppression), calls lifecycle/TURN default-disabled/signaling
  events, and AC4 path checks. Real FCM/APNS delivery is not exercised by these
  tests.
- Real backend→loopback push-proxy contract test
  (`backend/tests/mobile/j7_push_contract.rs`): message and call-ringing request
  fields, Mattermost-encoded channel/post deep links, call `sub_type` and
  generated `call_uuid`, and `server_url` forwarding.
- Push-proxy payload shape unit tests (`push-proxy/src/fcm.rs`,
  `push-proxy/src/apns.rs`, `push-proxy/src/main.rs`): standard FCM message,
  data-only call message, APNs VoIP and standard alert payloads, deep-link
  fields, call UUID/title fallbacks, and optional field presence/absence.
- Backend unit tests (`backend/src/services/push_notifications/tests.rs`):
  proxy `post_id` precedence/encoding, Mattermost ID encoding for deep links,
  and FCM message construction. Push recipient selection
  (`all`/`mention`/`none`, channel `notify_props`, DM/mention/ordinary
  messages) is covered by backend unit tests in
  `backend/src/services/posts/posting.rs`; actual device delivery is verified
  manually below.
- AC4: `POST /notifications/ack` is marked `unsupported` in
  `backend/compat/capabilities.json` and is not required by any mobile
  notification path. Manual checks must not depend on it.

Real device delivery, OS notification behavior, CallKit/Android full-screen UI,
and lifecycle behavior remain unverified until this checklist is executed.

## Prerequisites

- [ ] Test deployment reachable by devices over the required network; push
      proxy configured with FCM and APNS credentials (and APNS sandbox vs
      production chosen consistently with the app build).
- [ ] At least one Android device (FCM) and one iOS device (APNS/CallKit) with a
      build that registers device tokens through `/users/sessions/device`.
- [ ] Two test accounts: sender and receiver, both members of a shared team and
      a DM channel; receiver devices signed in and registered.
- [ ] A second account/device or script able to send messages and start calls
      to the receiver.
- [ ] Server logs or push-proxy logs available to capture message/channel/post
      IDs, device token prefixes, and delivery results.
- [ ] Notification permissions granted on both devices; note OS versions, app
      build/version, and device models in the evidence record.

## Android (FCM)

- [ ] DM message notification arrives while app is foreground/background.
- [ ] Mention notification arrives in a shared channel.
- [ ] Channel notification arrives when the channel/user `notify_props` request
      all activity; no unexpected notification when set to mention-only.
- [ ] Notification shows expected title/body and uses the high-importance
      channel (`channel_01`).
- [ ] Tap notification while app is terminated (cold start) opens the exact
      channel and post (AC2), not just the channel or server root.
- [ ] Tap notification while app is backgrounded opens the exact channel and
      post (AC2).
- [ ] Data-only call push (no top-level FCM `notification`) wakes the app and
      shows the incoming-call/full-screen UI while foreground, background, and
      terminated; verify `type=message`, `sub_type=calls`, `channel_id`,
      `post_id`, `sender_name`, `server_url`, and `call_uuid` reach the app.
- [ ] Incoming call can be accepted and declined from the Android call UI;
      state returns to idle after either action.

## iOS (APNS)

- [ ] Standard alert push notification arrives while app is foreground, then
      background; alert/sound match the payload contract.
- [ ] DM notification arrives on iOS.
- [ ] Mention notification arrives in a shared channel on iOS.
- [ ] Channel notification arrives on iOS when the channel/user `notify_props`
      request all activity; no unexpected notification when set to mention-only.
- [ ] Tap standard alert notification while app is backgrounded opens the exact
      channel and post (AC2).
- [ ] Tap standard alert notification while app is terminated (cold start)
      opens the exact channel and post (AC2); verify `version: "2"`,
      `channel_id`, `post_id`, and `server_url` are preserved.
- [ ] VoIP/CallKit ringing push arrives while app is foreground.
- [ ] VoIP/CallKit ringing push arrives while app is backgrounded.
- [ ] VoIP/CallKit ringing push arrives while app is terminated/killed.
- [ ] Inspect a VoIP payload/topic: verify `.voip` topic (and
      `apns-push-type: voip`), `data.type=call`, `call_uuid`, `caller_name`,
      `channel_id`, `server_url`, and `is_voip=true`.
- [ ] Incoming call can be accepted and declined via CallKit; ringing stops,
      duplicate/stale call UI does not remain, and call state matches the
      backend lifecycle.
- [ ] Verify iOS push fallback behavior explicitly: standard iOS alert push
      falls back to FCM only when the APNS client is not configured; transient
      APNS send failures return an error. VoIP/call pushes do not fall back and
      return a `503` when APNS is not configured.

## Calls lifecycle, mute, and preferences

- [ ] Join/leave a channel call on real devices; participants list updates on
      both devices.
- [ ] Mute/unmute works on Android and iOS and is reflected to the remote peer.
- [ ] Call lifecycle transitions (ringing -> accepted -> ended/declined) are
      consistent on both real devices and after one side backgrounds the app.
- [ ] Push unregister (`DELETE /users/sessions/device` or app sign-out/unregister
      path) stops further FCM/APNS delivery to that device; re-registration
      restores delivery.
- [ ] Disabling the user's email notification preference suppresses notification
      email for a new DM/mention; re-enabling restores it.
- [ ] Set the per-user `notifications:push` preference to `none`, `mention`, and
      `all` in turn and confirm expected FCM and APNS delivery or suppression on
      subsequent messages without re-registering the device.
- [ ] Notification preference / channel `notify_props` changes take effect on
      subsequent pushes without needing device re-registration.
- [ ] Only if TURN is enabled on the test deployment: call endpoints return TURN
      credentials with the expected shape and a real call completes using them
      on both devices. (Default TURN-disabled behavior is covered by automated
      J8 tests.)

## Evidence capture

Record for each executed item; leave blank until external execution:

| Field | Value |
|---|---|
| Executor / date (UTC) | |
| Android device model / OS / app build | |
| iOS device model / OS / app build | |
| Server commit / deployment | |
| Push-proxy configuration (FCM project prefix, APNS environment) | |
| Channel ID / post ID / call UUID used | |
| Result per item (pass/fail/blocked) | |
| Screenshots or screen recordings | |
| Relevant push-proxy / backend log excerpts (redact tokens) | |
| Notes / defects filed | |

Execution status: **OPEN — external, not performed in this PR.**
