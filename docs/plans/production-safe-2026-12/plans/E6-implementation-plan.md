# E6 — Mobile Light Client Implementation Plan

**Epic:** [E6](../epics/E6-mobile-light-client.md)
**Contract:** [mobile-light-client](../contracts/mobile-light-client.md)
**Exit gate:** P4 — the ten light-client journeys pass against a real backend in CI.
**Owner:** orchestrator; one subagent per task, reviewed before PR creation.
**Baseline:** `main` @ `8d65a5c5` (E1/E4/E5 completed; E2/E3 code complete
but P2/P3 staging evidence pending; v0.6.1).

## 1. Goal

Close the mobile light-client gaps without building a native app or widening the
v4 compatibility surface unnecessarily:

1. every contract journey J1–J10 has a real-backend API-level test under
   `backend/tests/mobile/`;
2. the responsive SPA satisfies the mobile failure UX rules (offline, revoked
   session, resync, call failure) and the 390x844 usability baseline;
3. the SPA uses the supported v4 surface for threads, team-scoped search,
   push-device registration and notification deep links;
4. mobile calls stay light: audio join/leave/mute, no video or screen share on
   mobile, explicit failure reasons with retry;
5. external device/real-push checks and the P4 exit demonstration remain
   explicitly open until executed with real infrastructure.

Non-goals stay as defined in the contract: no native iOS/Android code, no video
capture or screen share on mobile, no advanced search operators, no plugin UI,
no admin console, no offline write queue beyond optimistic send + retry, no i18n.

## 2. Baseline audit (short)

| Task | Actual state at `8d65a5c5` | Required change |
|---|---|---|
| T1 | Strong endpoint-fragmented v4 integration tests; no `backend/tests/mobile/` journey suite or MM-shaped fixtures; v1 Python smoke only | New real-backend journey suite with shared harness and recorded MM-shaped fixtures |
| T2 | Session expiry close handled; WS close codes 4001/4002/4003 treated as transient disconnects; no logout-all API/UI; logout reason discarded; login does not show session/revocation message | Close-code classification, reason propagation, revoked-session modal/login notice, logout-all, no token leakage tests |
| T3 | Live channel lifecycle only handles `channel_created` with wrong payload shape; `channel_updated/deleted/restored/viewed` ignored; unread badge reads channelStore while events write unreadStore; mention page payload lacks counts | Wire lifecycle events, unify unread source of truth, handle `channel_viewed`, live presence/custom status coverage |
| T4 | Optimistic send + `client_msg_id`; no retry action, queued/offline state or auto-retry; resync refetch drops local failed messages; no online/offline/visibility handling; no duplicate-send or network-flap E2E | Retry/queued state, preserve pending across resync, background/foreground and network flap, dedupe/paging E2E |
| T5 | ThreadPanel has no participants/follow/list and uses legacy store; v4 search exists but SPA uses global v1 search without team scope or pagination; reactions/edit/delete/pin UI exists without member E2E or optimistic rollback | Thread participants/follow/list UX, team-scoped paged search, member pin + interaction E2E, reaction failure rollback |
| T6 | Backend device registration and push dispatch exist; SPA has no device registration, notification click routing, post focus or deep-link route resolution; push-proxy lacks payload/deep-link assertions | Register/detach device from SPA, notification click deep links, cold-start route resolution, push-proxy payload tests, manual device checklist |
| T7 | Call lifecycle/signaling backend exists; SPA exposes video/screen share on all viewports; call failures only toast; controls below 44px and weak dialog semantics | Mobile light-call gating, explicit failure reason/retry, dialog/aria/touch targets, two-client E2E coverage |
| T8 | Responsive shell exists; no mobile Playwright assertions; no axe smoke; several primary touch targets <44px; overflow risks (offline banner is owned by T4a) | 390x844 viewport/overflow/primary-action assertions, >=44px targets, accessible labels, honest axe/accessibility smoke; offline banner excluded (T4a) |
| P4 | P2 staging evidence is available; P3's user-approved 12h minimum soak passed, but alert-contract and worker-ownership qualifications remain open; real device checks are unavailable in this workspace | Keep P4 unchecked and report the remaining external gates explicitly |

## 3. Decisions

- **D1 — Contract tests use real services and actual v4 routes.** The mobile
  journey suite runs against PostgreSQL, Redis and S3-compatible storage via
  `backend/tests/mobile/` (a Cargo integration target). Tests record MM-shaped
  request/response fixtures; no mocks. Where the contract names a route that
  differs from the implemented MM-compatible route, tests assert the actual
  supported route and the contract document is corrected in the same PR:
  `POST /users/status/ids` (not GET), `/channels/members/me/view` (not
  `/channels/{id}/view`), and `/users/sessions/device` for push registration.
- **D2 — One journey-to-test map.** The suite exposes modules by journey group
  and maintains a checked-in canonical journey-to-test map in
  `backend/tests/mobile/main.rs` (module index/table) so every J1–J10 has an
  identifiable test. T1a adds the map scaffold covering J1/J2/J10; T1b and T1c
  extend it for their journeys. Acceptance criterion 5 is tested explicitly by
  exercising multiple journeys with a revoked token and asserting denial.
- **D3 — SPA keeps working v1 endpoints where migration is not required, but
  new mobile features use v4.** Threads, team-scoped search, device
  registration and notification deep links use v4. Existing SPA auth, message,
  reaction and pin paths are not mass-migrated in E6 unless a journey requires
  it; the contract's client assumption is reconciled in docs with that scoped
  statement. This avoids a risky cross-cutting API rewrite while server
  contract tests still exercise the v4 routes required by the contract.
- **D4 — Thread participants come from the existing v4 thread detail/list
  APIs.** The SPA opens `GET /posts/{id}/thread` for replies and hydrates
  participants/following from `GET /users/me/teams/{team_id}/threads/{id}`;
  no change to the MM-shaped `GET /posts/{post_id}/thread` response is needed
  for mobile light-client parity. If tests show the detail endpoint cannot
  supply participants for a post not yet in the user's thread list, the task
  stops and reports the contract gap instead of widening the response blindly.
- **D5 — Team-scoped search stays within the supported PostgreSQL subset.**
  Search uses `POST /teams/{team_id}/posts/search` with page/per_page
  pagination. Channel/author filters are only exposed if the capability
  manifest marks them supported; the manifest currently marks `post_search`
  partial (PG subset, no advanced modifiers), so the light client provides
  text search + team scoping + pagination and documents channel/author filters
  as not advertised. Pagination uses page/per_page (the existing request
  fields), and the UI resets to page 0 on new terms.
- **D6 — Revoked sessions never reconnect.** WS close codes 4001/4002/4003 and
  expiry 1008-token closes funnel into one `logout(reason)` path with a clear
  reason. The router/login screen renders an explicit notice/modal, and the
  reconnect loop stops. HTTP 401 logs out with the session-expired reason;
  transient fetch-me failures do not log out.
- **D7 — Offline is real browser state plus socket state.** The SPA listens to
  `online`/`offline` and `visibilitychange`; the banner reflects offline and
  ws state; failed optimistic sends retain their `client_msg_id`, can be
  retried manually or automatically on reconnect, and are not discarded by
  resync refetch. There is no persistent offline write queue beyond these
  optimistic/retry records.
- **D8 — Mobile light calls.** On viewports below the existing desktop
  breakpoint, video and screen-share controls are not rendered and
  `getDisplayMedia` is never requested. Call failures surface an explicit
  reason and retry action. Video/screen-share behavior remains available on
  desktop. Two-client E2E covers join/leave/mute and signal receipt where the
  live stack permits it; any browser-capture limitation is recorded honestly.
- **D9 — Accessibility smoke without new dependency risk.** Touch targets and
  accessible names are fixed and covered by Playwright built-in role/label
  assertions. The epic's axe smoke cannot add `@axe-core/playwright` without
  explicit maintainer approval under `contracts/agent-execution.md`; the plan
  adds equivalent built-in checks now and records the axe dependency PR as a
  gated follow-up unless the maintainer approves the policy/dependency update.
- **D10 — External gates stay open.** P2/P3 staging evidence, real-device push
  /APNs/FCM checks, and the P4 exit demonstration cannot be executed from this
  workspace without those environments/devices. They remain unchecked and are
  reported as external evidence gaps; automated local/CI evidence is not
  presented as a substitute.
- **D11 — Path and approval boundaries.** Frontend tasks stay in
  `frontend/src/**` and `frontend/e2e/**`; backend tests stay in
  `backend/tests/**` plus fixture files under `tools/mm-compat/` if needed.
  `.github/workflows/**` and `scripts/**` are outside frontend-agent allowed
  paths; workflow/live-suite wiring edits require human/infra review and are
  tracked as E6-T9. `frontend/e2e/quarantine.json` is inside frontend allowed
  paths, but `expectedTests` is a suite-wide count reconciled as described in
  D12/T9. Any required edit under `backend/src/api/v4/**` is prepared as an
  elevated compat-reviewer change with the approval called out; no subagent
  merges.
- **D12 — Live-spec CI wiring is a human/infra-owned integration step.** The
  `frontend-e2e-live` job in `.github/workflows/ci.yml` runs an explicit
  live-spec list twice, and `scripts/check-e2e-results.mjs` enforces exact
  `expectedTests` from `frontend/e2e/quarantine.json` on each run. New specs
  created by frontend tasks are not wired by frontend-agent PRs; E6-T9
  (orchestrator + human/infra) owns adding every spec to the workflow list and
  updating `expectedTests` together after specs land, with task PRs updating
  `expectedTests` only when editing a spec already in the wired list.

## 4. Delivery order

| Wave | Task | Branch | Why |
|---|---|---|---|
| 0 | This plan | `prod-safe/E6/plan-mobile-light-client` | Records scope/decisions before code |
| 1 | T1a | `prod-safe/E6/T1a-mobile-contract-harness` | Shared real-backend harness + J1/J2/J10 journeys + fixtures |
| 1 | T2 | `prod-safe/E6/T2-session-mobile-ux` | Auth/session failure UX and logout-all |
| 1 | T5a | `prod-safe/E6/T5a-threads-mobile-ux` | Thread participants/follow/list UX |
| 1 | T5b | `prod-safe/E6/T5b-team-search` | Team-scoped paged search |
| 1 | T7 | `prod-safe/E6/T7-light-calls-mobile` | Mobile call gating/failure UX |
| 1 | T6 | `prod-safe/E6/T6-deep-links-device` | Device registration + notification deep links |
| 1 | T8 | `prod-safe/E6/T8-mobile-ux-baseline` | Viewport/touch/label baseline (non-overlapping files) |
| 2 | T4a | `prod-safe/E6/T4a-messaging-resilience` | Send retry/queue/offline + resync preservation |
| 2 | T1b | `prod-safe/E6/T1b-mobile-contract-posts-realtime` | J3/J4/J9 real-backend journeys |
| 3 | T3 | `prod-safe/E6/T3-channels-unread-presence` | Live lifecycle, unread source of truth, presence tests |
| 3 | T5c | `prod-safe/E6/T5c-light-interactions-e2e` | Member pin/interaction E2E + optimistic reaction rollback |
| 3 | T4b | `prod-safe/E6/T4b-reconnect-e2e` | Network flap, dedupe, paging, background E2E |
| 4 | T1c | `prod-safe/E6/T1c-mobile-contract-threads-push-calls` | J5–J8 journeys + push-proxy payload tests + manual checklist |
| 5 | T9 | `prod-safe/E6/T9-ci-live-wiring` | Human/infra-owned wiring of all mobile live specs into CI and `quarantine.json` `expectedTests` (after all spec PRs merge) |

Rules for every wave: branch from current `origin/main`; keep disjoint files;
use subagents; run targeted tests; run a review subagent loop and fix findings
before opening a PR; DCO-signed Conventional Commits; never merge in a
subagent. If a task would exceed the file/line limit, split it further and
report.

## 5. Task designs

### E6-T1a — Mobile contract harness and auth/channel journeys

**Files:** `backend/tests/mobile/**` (new harness + J1/J2/J10 test modules),
`backend/Cargo.toml` only if a target entry is required, contract docs for
route-name corrections, optional MM-shaped fixture JSON.

**Changes:** add a journey harness that boots the real test app (Postgres,
Redis, S3), registers/login users, creates teams/channels, and records/asserts
MM-shaped request/response bodies. Cover J1 (login, OIDC where test harness
supports it, logout, logout-all, expiry/revocation across journeys), J2
(teams/channels/public/private/DM/GM, unread/mentions, status/ids, channel
list), J10 (preferences, theme, custom status with expiry). Add the canonical
journey-to-test map scaffold in `backend/tests/mobile/main.rs` (module
index/table covering J1/J2/J10 tests added here, to be extended by T1b/T1c) and
fix contract route wording where D1 applies.

**Acceptance:** `cargo test --test mobile` (or the declared target) passes
against local/CI services; no mocks; revoked-session multi-journey rejection is
proven; map scaffold covers J1/J2/J10.

**Validation:** targeted backend test command; `cargo fmt --all -- --check`;
`cargo clippy --all-targets --all-features -- -D warnings` if Rust source
changes; `git diff --check`.

**Risk/approvals:** elevated (test up to 500 lines per test file; split tests
across modules under the target if needed); maintainer review.

### E6-T2 — Auth and session journeys on mobile

**Files:** `frontend/src/features/auth/**`, `frontend/src/api/client.ts`,
`frontend/src/api/users.ts`, `frontend/src/composables/useWebSocket.ts` and
tests, `frontend/src/router/index.ts`, `frontend/src/views/auth/LoginView.vue`,
`frontend/e2e/auth.spec.ts` (existing CI live spec; mobile session journeys
were folded into this spec, with no separate `session.spec.ts`).

**Changes:** classify WS close codes 4001/4002/4003 and 1008 token expiry as
terminal auth failure; stop reconnect; propagate logout reason through the HTTP
401 interceptor; do not logout on transient `fetchMe` errors; add logout-all
API/UI control; render a clear revoked/expired session modal/message on login;
verify token never appears in URL/console/request URLs in tests; mobile-viewport
Playwright coverage for login/logout/expiry/revoked/logout-all.

**Acceptance:** unit tests for close codes/reason/modal/API; live E2E mobile
flow (or recorded as live-stack-dependent if services unavailable locally, but
spec included); any test-count delta in already-wired `auth.spec.ts` updates
`frontend/e2e/quarantine.json` `expectedTests` in the T2 PR; the `auth.spec.ts`
count and quarantine state are verified for E6-T9 wiring, with no
`.github/workflows/**` edit (D12); no token leakage assertions.

**Validation:** `npm run test:unit -- auth` (or targeted vitest paths),
`npm run lint`, `npm run build`, targeted Playwright with live stack when
available; `git diff --check`.

**Risk/approvals:** standard/elevated (auth UX, no auth backend changes);
maintainer review.

### E6-T5a — Threads mobile UX

**Files:** `frontend/src/components/channel/ThreadPanel.vue` (and new child
components), `frontend/src/features/messages/stores/threadStore.ts` or a
focused thread composable, `frontend/src/api/threads.ts`, thread unit tests,
`frontend/e2e/threads.spec.ts`.

**Changes:** use v4 thread APIs; show non-empty participants; wire follow /
unfollow and thread list/activity view; reply appears once and pending/failed
reply has a retry path where feasible; hydrate participants/following via
thread detail without changing the MM `GET /posts/{id}/thread` response (D4).
Add unit and live E2E coverage for open thread, participants, reply, follow /
unfollow.

**Acceptance:** unit tests and E2E spec; no legacy duplicate thread store paths
left unhandled; no backend v4 change unless a documented gap is reported; report
`frontend/e2e/threads.spec.ts` test count for E6-T9 CI wiring (spec is unwired
until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, targeted Playwright live when
available.

**Risk/approvals:** standard; maintainer review.

### E6-T5b — Team-scoped search

**Files:** `frontend/src/api/search.ts`, `frontend/src/components/modals/SearchModal.vue`,
`frontend/src/components/channel/SearchPanel.vue`, search unit tests,
`frontend/e2e/search.spec.ts`.

**Changes:** call `POST /teams/{team_id}/posts/search` with current team scope;
render paged results with load-more/next page using page/per_page; reset on new
terms; keep membership scoping server-side; no advanced operators or
unadvertised filters (D5). Update docs to state the manifest's partial search
scope and remove misleading global v1 search behavior from the mobile path.

**Acceptance:** unit tests for page/page-scoping/termination/membership error
handling; live E2E for team-scoped search and pagination; report
`frontend/e2e/search.spec.ts` (exists, currently not in CI live list) test count
for E6-T9 wiring; no `.github/workflows/**` edit (D12).

**Validation:** targeted vitest, lint, build, targeted Playwright live when
available.

**Risk/approvals:** standard; maintainer review.

### E6-T7 — Voice calls (light) mobile

**Files:** `frontend/src/features/calls/stores/callsStore.ts`,
`frontend/src/components/calls/ActiveCall.vue`,
`frontend/src/components/calls/IncomingCallModal.vue`,
`frontend/src/components/modals/VideoCallModal.vue` if present,
`frontend/src/components/channel/ChannelHeader.vue` (call controls only),
call unit tests, `frontend/e2e/calls-mobile.spec.ts`.

**Changes:** suppress video/screen-share controls and capture on mobile
viewports per D8; add explicit call failure reason + retry action; make call
buttons/dialog accessible with >=44px touch targets; verify the existing
`custom_com.mattermost.calls_signal` handling works for signaling messages used
by the call path; add two-client live E2E for join/leave/mute and signal event
where the stack supports it.

**Acceptance:** unit tests for mobile gating/failure retry/aria; E2E spec (or
documented capture limitation) and backend signaling tests untouched; report
`frontend/e2e/calls-mobile.spec.ts` test count for E6-T9 wiring (spec is
unwired until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, live E2E when available.

**Risk/approvals:** elevated (calls UX); maintainer review; backend calls
plugin read-only unless a proven bug requires compat approval.

### E6-T6 — Notification deep links and device registration

**Files:** new `frontend/src/features/notifications/**`,
`frontend/src/api/users.ts` (or new devices API), `frontend/src/router/index.ts`,
`frontend/src/App.vue`, `frontend/src/features/channels/stores/channelStore.ts`
or focused deep-link resolver, unit tests, `frontend/e2e/notification-deeplink.spec.ts`.

**Changes:** register/unregister the current device through
`/users/sessions/device` when notifications are enabled and cleanly detach on
disable/logout; add notification click handling that routes to the target
channel and exact post, scrolls/focuses it, and survives cold start (URL/query
or stored pending target); add route-resolution tests and E2E; document
`/notifications/ack` unsupported and ensure no dependency on it. Do not edit
`backend/src/services/push_notifications.rs` unless a bug is proven.

**Acceptance:** unit tests for device registration payload/lifecycle and deep
link resolution; E2E route resolution; manual device checklist recorded as
external/open if no device environment; report
`frontend/e2e/notification-deeplink.spec.ts` test count for E6-T9 wiring (spec
is unwired until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, targeted Playwright when
available.

**Risk/approvals:** elevated (notifications/PWA); maintainer review.

### E6-T8 — Mobile UX baseline

**Files:** layout/responsive components (`AppShell.vue`, `ComposerActions.vue`,
`ComposerToolbar.vue`, `BaseInput.vue`), new `frontend/e2e/mobile-ux.spec.ts`,
unit tests for touch/aria where practical. Do not touch
`ConnectionStatusBar.vue` (offline banner owned by T4a), `ChannelHeader.vue`
(owned by T7) or `LoginView.vue` (owned by T2) in this task.

**Changes:** raise primary touch targets to >=44px; remove/fix horizontal
overflow risks at 390x844; add explicit aria labels/roles for J1–J3 primary
controls; add Playwright mobile-viewport viewport/no-horizontal-scroll/primary
action reachability assertions; add built-in accessible-name checks on login
and channel views. Offline banner implementation and mobile-presentation
verification are T4a's responsibility in Wave 2 (with live coverage in T4b);
T8 excludes offline banner work and verification. Record axe dependency as D9
gated follow-up unless maintainer approval is granted.

**Acceptance:** mobile-vitest/Playwright baseline passes; no new dependencies;
touch/overflow/primary-action criteria covered; offline banner not in T8 scope
(T4a owns it); report `frontend/e2e/mobile-ux.spec.ts` test count for E6-T9
wiring (spec is unwired until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, mobile Playwright spec.

**Risk/approvals:** standard; maintainer review.

### E6-T4a — Messaging resilience

**Files:** `frontend/src/composables/useWebSocket.ts` + tests,
`frontend/src/features/messages/stores/messageStore.ts`,
`frontend/src/components/channel/MessageItem.vue` + tests,
`frontend/src/features/messages/**` store/service if required,
`frontend/src/App.vue`/`ConnectionStatusBar.vue` for offline/visibility,
targeted e2e helper changes only if needed.

**Changes:** failed send shows retry action; automatic retry on reconnect when
online; queued/offline state visible; implement the online/offline banner
(including mobile presentation) and verify it in T4a tests, with live
network-flap/banner E2E in T4b after this lands (T8 does not cover offline
banner); optimistic/failed messages preserved across resync/refetch and
reconciled by `client_msg_id`; duplicate send does not create a duplicate
local/server post; listen to online/offline and visibilitychange to
reconnect/refresh; ensure resync snapshot updates unread channel state without
dropping pending sends.

**Acceptance:** unit tests for retry/queue/dedupe/resync preservation; existing
unit suite passes; E2E resilience spec added in T4b after this lands.

**Validation:** targeted vitest, lint, build.

**Risk/approvals:** standard/elevated; maintainer review.

### E6-T1b — Mobile contract tests: posts, interactions, reconnect

**Files:** `backend/tests/mobile/**` (new J3/J4/J9 modules + fixtures).

**Changes:** add real-backend journey tests for read/paging, send with
`pending_post_id` and `client_msg_id` duplicate semantics, optimistic/retry/
failure behavior at API level, edit/delete/reactions/pin/unpin member and
non-member rules, file upload/image preview metadata, mark viewed/unread
clearing, WS reconnect/resync and `resync_required` snapshot behavior. Extend
the canonical journey-to-test map in `backend/tests/mobile/main.rs` for
J3/J4/J9.

**Acceptance:** all new tests pass against real services; no mocks; line limits
respected via module split; canonical map covers J3/J4/J9.

**Validation:** targeted backend test target, `cargo fmt`, `clippy` if needed.

**Risk/approvals:** elevated tests; maintainer review.

### E6-T3 — Channels, unread and presence

**Files:** `frontend/src/features/channels/**`,
`frontend/src/features/unreads/**`, `frontend/src/features/presence/**`,
`frontend/src/composables/useWebSocket.ts` + tests,
`frontend/src/components/layout/ChannelSidebar.vue` + tests,
`frontend/src/components/channel/MessageList.vue`,
`frontend/src/views/main/ChannelView.vue`,
`frontend/e2e/channels-unread-presence.spec.ts`.

**Changes:** handle `channel_created` minimal payload by hydrating missing
channel/member state; handle `channel_updated/deleted/restored/viewed`; retire
or fix dead `channelSocketHandlers.ts`; make unread badges read one store
synchronized from WS/initial load/overview; handle mention counts and team
unread where payload supports it (backend payload extension only if required,
with compat review); handle `channel_viewed` clearing and live presence/custom
status updates/expiry; add unit + live E2E coverage for unread/mentions clearing
on view, live rename/archive/restore, presence/custom status.

**Acceptance:** unit tests and live E2E; unread source of truth consistent
across sidebar/header/read actions; no dead handler drift; report
`frontend/e2e/channels-unread-presence.spec.ts` test count for E6-T9 wiring
(spec is unwired until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, live Playwright when available.

**Risk/approvals:** standard; maintainer review; backend `api/v4` extension
only if proven necessary and co-approved.

### E6-T5c — Light interactions member E2E and rollback

**Files:** `frontend/src/components/channel/MessageItem.vue` + tests,
`frontend/src/features/messages/**` only as needed,
`frontend/e2e/light-interactions.spec.ts`.

**Changes:** optimistic reaction add/remove with rollback and visible error on
failure; explicit edit/delete failure feedback/retry; live E2E as a regular
member for react/unreact, edit own, delete own, pin/unpin, image preview, and
non-member pin denial at API boundary where covered. Keep endpoint alignment
decision D3 (no mass v1->v4 migration).

**Acceptance:** unit tests for rollback/error; live E2E member interactions;
report `frontend/e2e/light-interactions.spec.ts` test count for E6-T9 wiring
(spec is unwired until T9; no `.github/workflows/**` edit per D12).

**Validation:** targeted vitest, lint, build, live Playwright when available.

**Risk/approvals:** standard; maintainer review.

### E6-T4b — Reconnect/network-flap E2E

**Files:** `frontend/e2e/composer.spec.ts`,
`frontend/e2e/websocket-disconnection.spec.ts`,
`frontend/e2e/support/live.ts`, new `frontend/e2e/mobile-resilience.spec.ts`.

**Changes:** add network flap (`context.setOffline` + online), failed-send
retry, duplicate-send one-post assertion, scroll-back paging, visibility
background/foreground reconnect, and resync snapshot refresh tests using real
live-stack APIs; ensure deterministic rate-limit cleanup and mobile viewport
coverage where appropriate.

**Acceptance:** live E2E specs pass in CI/live stack; tests do not rely on
store-mutating test helpers for browser network behavior; any test-count deltas
in already-wired `composer.spec.ts`/`websocket-disconnection.spec.ts` update
`frontend/e2e/quarantine.json` `expectedTests` in the T4b PR; report new
`mobile-resilience.spec.ts` count for E6-T9 wiring and make no
`.github/workflows/**` edit (D12).

**Validation:** targeted live Playwright when stack available; lint/build; note
local stack limitations honestly.

**Risk/approvals:** standard; maintainer review.

### E6-T1c — Mobile contract tests: threads, search, push, calls

**Files:** `backend/tests/mobile/**` (J5–J8 modules), fixture JSON,
`push-proxy/src/**` tests only if needed.

**Changes:** add real-backend J5 thread list/detail/participants/reply/follow,
J6 team-scoped search/pagination/membership isolation, J7 device
registration/unregistration/preferences and push payload/deep-link contract
tests (including push-proxy FCM/APNS payload shape assertions if testable
without new deps), J8 calls lifecycle/TURN/signaling event. Extend the
canonical journey-to-test map in `backend/tests/mobile/main.rs` for J5–J8.
Verify `/notifications/ack` is not required by these paths (AC4). Add manual
device checklist document; leave execution unchecked/external.

**Acceptance:** new backend/push-proxy tests pass; AC4 path check documented;
manual device checklist added and explicitly open; canonical map covers J5–J8.

**Validation:** targeted backend test target, push-proxy `cargo test` if
touched, `cargo fmt`, `clippy`.

**Risk/approvals:** elevated; push-proxy elevated review if touched.

### E6-T9 — CI live-spec and quarantine wiring (human/infra-owned)

**Owner:** orchestrator + human/infra reviewer; not frontend-agent
(`.github/workflows/**` and `scripts/**` are outside frontend-agent allowed
paths per D11/D12).

**Timing:** Wave 5, after the live-spec PRs above have merged and before P4
evidence is evaluated. Incremental wiring between waves is allowed only if
done by the same human/infra owner; the task is complete only when every spec
below is wired and counted.

**Files:** `.github/workflows/ci.yml` (explicit live-spec list in the
`frontend-e2e-live` job and, only if needed, backend mobile target wiring),
`frontend/e2e/quarantine.json` (`expectedTests` and valid quarantine entries),
`scripts/**` only if result-count tooling needs repair.

**Approved scope extension (2026-12-18):** including the two pre-existing
backend unread bugs that prevented the newly wired
`e2e/channels-unread-presence.spec.ts` from passing in `frontend-e2e-live`:
`INCR key 1` aborted the unread pipeline so no `unread_counts_updated` broadcast
was emitted, and the v1 member read endpoint did not refresh the Redis unread
caches so `/api/v1/unreads/overview` stayed stale. Scope adds
`backend/src/services/unreads.rs`, `backend/src/services/posts/posting.rs`,
`backend/src/services/posts/system.rs`, `backend/src/api/channels.rs`, and
`backend/tests/service_unreads.rs`. `backend/src/api/v4/**` is not touched
(gated; requires compat-reviewer co-approval if changed later).

**CI-failure follow-up (2026-12-18):** once unread broadcasts were emitted, CI
exposed a nested Redis-pool checkout in `increment_unreads_external`: it held a
pooled connection while broadcasting to the cluster broadcaster, which checks
out another connection, deadlocking under concurrent posts on small CPU-count
runners (seen as `notification-deeplink.spec.ts` timing out after 50 parallel
posts). `backend/src/services/unreads.rs` now resolves mentions before checking
out a connection and drops the connection before broadcasting or writing dirty
markers; `backend/tests/service_unreads.rs` adds a one-connection-pool
regression test. `backend/tests/mobile/j9_reconnect.rs` now consumes the newly
sequenced `unread_counts_updated` events instead of assuming posted events have
contiguous sequence numbers. No additional production files were added.

**Changes:** the observed `frontend-e2e-live` job runs an explicit spec list
(`e2e/auth.spec.ts`, `e2e/composer.spec.ts`, `e2e/settings_parity.spec.ts`,
`e2e/dm-consistency.spec.ts`, `e2e/websocket-disconnection.spec.ts`) twice via
`scripts/e2e-live-stack.sh`; `scripts/check-e2e-results.mjs` fails unless the
reported test count equals `frontend/e2e/quarantine.json` `expectedTests`
exactly and every skip is quarantined with owner, ISO expiry, and issue/reason.
Add every new mobile live spec to the workflow list and set `expectedTests` to
the exact total for the expanded list in the same PR:

| Task/PR | Spec(s) | CI wiring state after task PR |
|---|---|---|
| T2 | `e2e/auth.spec.ts` (existing, wired); mobile session journeys landed in `auth.spec.ts` | `expectedTests` updated for the `auth.spec.ts` count delta; no separate `session.spec.ts` exists |
| T5a | new `e2e/threads.spec.ts` | wired by T9 |
| T5b | `e2e/search.spec.ts` (exists, currently not in live list) | wired by T9 |
| T7 | new `e2e/calls-mobile.spec.ts` | wired by T9 |
| T6 | new `e2e/notification-deeplink.spec.ts` | wired by T9 |
| T8 | new `e2e/mobile-ux.spec.ts` | wired by T9 |
| T3 | new `e2e/channels-unread-presence.spec.ts` | wired by T9 |
| T5c | new `e2e/light-interactions.spec.ts` | wired by T9 |
| T4b | `e2e/composer.spec.ts` + `e2e/websocket-disconnection.spec.ts` (existing, wired) + new `e2e/mobile-resilience.spec.ts` | any existing-spec count deltas update `expectedTests` in the T4b PR; `mobile-resilience.spec.ts` wired by T9 |

Each frontend task PR reports exact spec paths and test-count deltas and makes
no `.github/workflows/**` edit. T9 verifies that `backend/tests/mobile/` is
executed by backend integration CI (`cargo test --no-fail-fast` auto-discovers
integration targets; add an explicit command only if needed, with human/infra
review) and records results for `node scripts/check-e2e-quarantine.mjs`,
`node scripts/test-e2e-results-checker.mjs`, and the live suite.

**Acceptance:** `frontend-e2e-live` runs every new mobile live spec in CI;
`frontend/e2e/quarantine.json` `expectedTests` matches the selected-suite count
on both runs; no unquarantined skips; all new specs have green CI evidence.

**Validation:** `node scripts/check-e2e-quarantine.mjs`;
`node scripts/test-e2e-results-checker.mjs`; CI `frontend-e2e-live` (or
`scripts/e2e-live-stack.sh run -- <full spec list>` locally); `git diff --check`.

**Risk/approvals:** human/infra review required (workflow/CI); frontend-agent
does not edit `.github/workflows/**` or merge.

## 6. Evidence and exit handling

Each task report records exact commands/results, files, contract clauses,
approvals, and limitations. The orchestrator runs review loops against each PR
and fixes findings before merge. P4 remains unchecked until:

- E6-T9 has wired every new mobile live spec into `frontend-e2e-live` and
  reconciled `frontend/e2e/quarantine.json` `expectedTests` with green CI
  evidence;
- the automated J1–J10 suite and mobile E2E evidence are green in CI;
- P2 staging evidence (`AUTH_SESSION_ENFORCEMENT=on`, HTTP <=1s / WS <=5s) and
  P3's user-approved 12h minimum observation (`REALTIME_REPLAY_ENABLED=true`,
  metrics) are available, with alert-contract and worker-ownership findings
  resolved;
- E4 real-stack harness evidence is green;
- manual device push/VoIP checks are completed on real devices where required.

Items that cannot run in this workspace are reported as open external gates,
never claimed as passed.
