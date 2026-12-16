# Epic E6 — Mobile Light Client

**Goal:** the ten light-client journeys work end-to-end against a real backend.
**Depends on:** E1 (events, notifications, pinning), E2 (sessions), E3
(reconnect), E4 (real E2E harness).
**Exit gate:** P4.
**Contract:** [mobile-light-client](../contracts/mobile-light-client.md).
**Implementation plan:** [E6-implementation-plan](../plans/E6-implementation-plan.md).
**Target:** 5 weeks after E2/E3 land.

## Status (2026-12-15)

**Not started — issue [#419](https://github.com/kubedoio/rustchat/issues/419) remains open.**

All tasks E6-T1 through E6-T9 and the P4 gate are pending. E6 depends on E2
(staging enablement/P2) and E3 (24-hour staging burn-in/P3), both of which are
still awaiting staging evidence. CI live-spec list and
`frontend/e2e/quarantine.json` `expectedTests` wiring is tracked as E6-T9
(human/infra-owned) in the implementation plan.

## Tasks

### E6-T1 — Mobile journey contract tests
- **Scope:** `backend/tests/mobile/` (new), `tools/mm-compat/` fixtures.
- **Deliverable:** server-side tests for every endpoint in the contract, driven
  by recorded MM-shaped requests/responses; no mocks.
- **Tests:** all journeys J1–J10 at the API level.
- **Risk:** elevated (tests up to 500 lines).

### E6-T2 — Auth and session journeys on mobile
- **Scope:** `frontend/src/features/auth/**`,
  `frontend/src/composables/useWebSocket.ts`.
- **Deliverable:** token storage, silent session-expiry handling, revoked-session
  modal, logout-all, no token leakage in URLs/logs.
- **Tests:** Playwright mobile viewport: login, expiry, revoke, logout.
- **Risk:** standard/elevated.

### E6-T3 — Channel list, unread and presence
- **Scope:** `frontend/src/features/channels/**`, `features/unreads/**`,
  `features/presence/**`.
- **Deliverable:** responsive list, correct unread/mention badges, presence and
  custom status, live channel lifecycle updates.
- **Tests:** E2E: unread clears on view; rename/archive reflected live.
- **Risk:** standard.

### E6-T4 — Mobile messaging and reconnect
- **Scope:** `frontend/src/features/messages/**`,
  `frontend/src/composables/useWebSocket.ts`,
  `frontend/e2e/composer.spec.ts`, `websocket-disconnection.spec.ts`.
- **Deliverable:** optimistic send with `client_msg_id`, retry, dedupe, paging,
  reconnect + `resync_required` snapshot refresh, background/foreground,
  online/offline state and banner (offline banner is owned by T4, not T8).
- **Tests:** E2E with network flap; duplicate send produces one post.
- **Risk:** standard/elevated.

### E6-T5 — Threads, search and light interactions
- **Scope:** `frontend/src/components/channel/**`,
  `frontend/src/features/messages/**`, search modal.
- **Deliverable:** thread view with participants, reply/follow, scoped search,
  reactions, edit/delete, member pin.
- **Tests:** E2E for thread and search; pin as member.
- **Risk:** standard.

### E6-T6 — Push registration and deep links
- **Scope:** `frontend/src/features/notifications/**`, `push-proxy/**`,
  `backend/src/services/push_notifications.rs` (read-only unless a bug).
- **Deliverable:** device registration/unregistration; DM/mention/all-activity
  notifications honour prefs; cold-start deep link resolves exact post.
- **Tests:** push-proxy unit test; E2E deep-link route resolution; manual device
  checklist.
- **Risk:** elevated (push proxy).

### E6-T7 — Voice calls (light)
- **Scope:** `frontend/src/features/calls/**`,
  `backend/src/api/v4/calls_plugin/**` (read-only unless a bug).
- **Deliverable:** join/leave, mute, participant list, ringing/VoIP push; no
  video/screen share on mobile.
- **Tests:** two-client E2E join/leave/mute; `custom_com.mattermost.calls_signal`
  WS event received.
- **Risk:** elevated.

### E6-T8 — Mobile UX baseline
- **Scope:** `frontend/src/**` layout/responsive only; excludes
  `ConnectionStatusBar.vue` offline-banner work (owned by T4).
- **Deliverable:** 390×844 no horizontal scroll; primary actions reachable;
  touch targets ≥44px; basic screen-reader labels on J1–J3. Offline banner is
  owned by T4, not this task.
- **Tests:** Playwright viewport assertions; axe smoke on login/channel;
  offline-banner verification is T4's responsibility.
- **Risk:** standard.

### E6-T9 — CI live-spec and quarantine wiring (human/infra-owned)
- **Scope:** `.github/workflows/ci.yml` explicit live-spec list and
  `frontend/e2e/quarantine.json` `expectedTests` after spec PRs merge.
- **Deliverable:** every new mobile live spec wired into `frontend-e2e-live`
  with exact `expectedTests` reconciliation; details in the implementation plan.
- **Risk:** human/infra review required; not frontend-agent.

## Exit checklist

- [ ] T1 API journeys
- [ ] T2 auth/session
- [ ] T3 channels/unread/presence
- [ ] T4 messaging/reconnect
- [ ] T5 threads/search/interactions
- [ ] T6 push/deep links
- [ ] T7 voice calls
- [ ] T8 mobile UX baseline
- [ ] T9 mobile live-spec CI/quarantine wiring (human/infra-owned)
- [ ] P4 gate demonstrated
