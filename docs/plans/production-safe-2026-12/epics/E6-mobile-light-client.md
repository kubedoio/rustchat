# Epic E6 — Mobile Light Client

**Goal:** the ten light-client journeys work end-to-end against a real backend.
**Depends on:** E1 (events, notifications, pinning), E2 (sessions), E3
(reconnect), E4 (real E2E harness).
**Exit gate:** P4.
**Contract:** [mobile-light-client](../contracts/mobile-light-client.md).
**Implementation plan:** [E6-implementation-plan](../plans/E6-implementation-plan.md).
**Target:** 5 weeks after E2/E3 land.

## Status (2026-12-20)

**Automated implementation complete — external gates pending; issue
[#419](https://github.com/kubedoio/rustchat/issues/419) remains open.**

E6 automated work is merged on `main` @ `ec37a481` (2026-12-18). On 2026-12-20,
full nightly CI including live-stack E2E passed on that exact revision (run
[50595474294](https://github.com/kubedoio/rustchat/actions/runs/50595474294));
integration tests passed (run
[50606030137](https://github.com/kubedoio/rustchat/actions/runs/50606030137)),
and the amd64/arm64 moving-alias build, scan and manifest promotion passed for
all three services (run
[50608602203](https://github.com/kubedoio/rustchat/actions/runs/50608602203)).
The same 13-spec live suite passed twice from the reviewed source on the QA
host: 67/67 tests per run, zero skips, using the isolated E2E stack. That
harness has session enforcement off and does not close P2/P3. CI and image
results also do not close real-device validation or P4.
Recently merged:

- [#603](https://github.com/kubedoio/rustchat/pull/603) (`ed402d67`, 2026-12-17)
  — E6-T1c J5–J8 contract journeys.
- [#604](https://github.com/kubedoio/rustchat/pull/604) (`b2b6418f`, 2026-12-18)
  — E6-T9 live-spec/quarantine wiring added 8 mobile specs to the existing 5,
  making the live suite 13 specs total with `expectedTests=67` suite-wide, plus
  approved unread-cache/broadcast fixes.
- [#605](https://github.com/kubedoio/rustchat/pull/605) (`2df65da9`, 2026-12-18)
  — runtime images migrated to digest-pinned Debian `bookworm-slim` with
  `frontend/nginx.conf` Lua module loading updated to fix the Trivy
  HIGH/CRITICAL Alpine busybox scan blocker (`CVE-2026-124747`). Post-merge
  `Docker Publish` succeeded on `2df65da9` (run
  [50320859303](https://github.com/kubedoio/rustchat/actions/runs/50320859303);
  amd64 build/scan/merge jobs passed). The later exact-revision promotion evidence
  above confirms amd64/arm64 builds, scans and manifest merges.

Automated coverage is complete: T1 (journeys J1–J10, 29
`backend/tests/mobile/` contract tests present), T2, T3, T4a/T4b, T5, T7, T8,
and T9 are merged; T6 push/deep-link code is integrated. The live E2E suite has
67 tests wired in total.

Remaining external gates:

- **T6 manual device checklist** — the real Android/iOS checklist
  ([E6-T1c manual device checklist](../plans/E6-T1c-manual-device-checklist.md))
  is open/external; integrated code does not replace device validation.
- **P2 staging evidence** — verified twice against current source and three
  times against the exact v0.6.1 QA backend image, including a production-mode
  run. These checks used isolated two-node topologies with fresh data stores;
  they did not exercise the deployed single-backend proxy path. Closeout is recorded
  in the [continuation analysis](../../../audits/2026-12-20-production-safe-e6-continuation-analysis.md)
  and remains to be attached/reconciled on [#415](https://github.com/kubedoio/rustchat/issues/415).
- **P3 staging evidence** — The user-approved 12-hour minimum was met by a
  12h59m isolated soak with all 390 cross-node smoke checks and 1,560 metric
  scrapes passing. P3 final acceptance remains open for alert-contract and
  worker-ownership qualifications ([#416](https://github.com/kubedoio/rustchat/issues/416)).
- **P4 exit evidence** — pending the external T6 manual and P3 burn-in evidence
  above. Post-#605 arm64/promotion scan confirmation is a separate
  release gate, and `v0.6.2` remains pending.

E6 depends on E2 (P2 verified; issue closeout pending) and E3 (P3 final
acceptance remains open after the approved duration waiver).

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

- [x] T1 API journeys — J1–J10 complete: T1a harness (#563), T1b (#596/#597), T1c J5–J8 (#603); 29 `backend/tests/mobile/` contract tests present
- [x] T2 auth/session (#562)
- [x] T3 channels/unread/presence (#602)
- [x] T4 messaging/reconnect — T4a (#569 via #588), T4b reconnect E2E (#598)
- [x] T5 threads/search/interactions (#564, #566, #587)
- [ ] T6 push/deep links — code integrated through `be009190`; #570 closed as superseded by #589, follow-up commits (`01e17b93`, `9b0f6a85`, `7d6f4abb`, `c475ef53`) are included in integration PR #593; real Android/iOS manual checklist ([E6-T1c manual device checklist](../plans/E6-T1c-manual-device-checklist.md)) remains open/external
- [x] T7 voice calls (#565)
- [x] T8 mobile UX baseline (#561) — built-in role/label smoke per D9; axe dependency gated follow-up
- [x] T9 mobile live-spec CI/quarantine wiring (#604) — added 8 mobile specs to the existing 5, live suite 13 specs total, `expectedTests=67` suite-wide
- [ ] P4 gate demonstrated
