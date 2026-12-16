# Epic E6 — Mobile Light Client

**Goal:** the ten light-client journeys work end-to-end against a real backend.
**Depends on:** E1 (events, notifications, pinning), E2 (sessions), E3
(reconnect), E4 (real E2E harness).
**Exit gate:** P4.
**Contract:** [mobile-light-client](../contracts/mobile-light-client.md).
**Implementation plan:** [E6-implementation-plan](../plans/E6-implementation-plan.md).
**Target:** 5 weeks after E2/E3 land.

## Status (2026-12-16)

**In progress — issue [#419](https://github.com/kubedoio/rustchat/issues/419) remains open.**

The integrated E6 stack merged into `main` at merge commit `fa17c4b5` via
[#588](https://github.com/kubedoio/rustchat/pull/588) on 2026-12-16
(`target-v0.6.2` was the source branch; the v0.6.2 release is still pending).
Integrated so far:

- plan: #560
- T1a only — real-backend harness plus J1/J2/J10 journeys in
  `backend/tests/mobile/` (#563)
- T2 — auth/session mobile UX and logout-all (#562)
- T4a — messaging resilience (#569, closed and integrated through #588)
- T5a threads (#566), T5b team-scoped paged search (#564), T5c light
  interactions (#587)
- T6 through `be009190` (#570 stack integrated through #588); #570 was closed
  as superseded by #589, and its follow-up commits (`01e17b93`, `9b0f6a85`,
  `7d6f4abb`, `c475ef53`) are included in integration PR #593 and are not on
  the `fa17c4b5` baseline
- T7 light mobile calls (#565)
- T8 mobile UX baseline (#561)
- supporting v4 contract fixes (#567, #568, #585) and CI merge-queue triggers
  (#571)

Remaining work:

- **T1b/T1c** — real-backend journeys J3–J9 (T1a covers only J1/J2/J10).
- **T3** — channel list/unread/presence live behavior and
  `frontend/e2e/channels-unread-presence.spec.ts` are still missing.
- **T4b** — mobile-resilience/reconnect E2E
  (`frontend/e2e/mobile-resilience.spec.ts`) is still missing.
- **T9** — human/infra-owned live CI spec list and
  `frontend/e2e/quarantine.json` `expectedTests` wiring for the new mobile
  specs.
- **P4 evidence** — pending the remaining automated journeys/E2E, T9 wiring,
  P2/P3 staging evidence, and external device checks.

E6 depends on E2 (staging enablement/P2) and E3 (24-hour staging burn-in/P3),
both of which are still awaiting staging evidence.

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

- [ ] T1 API journeys — partial: T1a J1/J2/J10 harness merged (#563); T1b (J3/J4/J9) and T1c (J5–J8) pending
- [x] T2 auth/session (#562)
- [ ] T3 channels/unread/presence — live behavior and E2E spec missing
- [ ] T4 messaging/reconnect — partial: T4a merged (#569 via #588); T4b mobile-resilience/reconnect E2E missing
- [x] T5 threads/search/interactions (#564, #566, #587)
- [ ] T6 push/deep links — integrated through `be009190`; #570 closed as superseded by #589, follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are included in integration PR #593 and are not on the `fa17c4b5` baseline; manual device checklist pending
- [x] T7 voice calls (#565)
- [x] T8 mobile UX baseline (#561) — built-in role/label smoke per D9; axe dependency gated follow-up
- [ ] T9 mobile live-spec CI/quarantine wiring (human/infra-owned)
- [ ] P4 gate demonstrated
