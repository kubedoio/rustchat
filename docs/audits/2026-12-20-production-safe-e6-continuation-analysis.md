# Production-safe / E6 continuation analysis

Date: 2026-12-20. Reviewed checkout: `main` at
`ec37a481863f87ad21262c487feb90267371f4c5` (source version `0.6.1`).
Scope confirmed by the maintainer: December Production-safe / E6 work.

## Verdict

The automated E6 implementation is merged and has current green CI evidence.
The program is unfinished because its staging, real-device, and release exit
criteria remain open. There are also explicitly deferred implementation gaps.
There is no evidence that the old E6 notification branch needs to be merged.

The program records E1/P1, E4/P5 and E5/P6 as complete. E2 implementation and
P2 validation are complete, with #415 closeout pending; E3/P3 and E6/P4 remain
open. Proposed E7/RustChat Lite is a separate native-client program and is not
a missing E6 deliverable.

This analysis compared program contracts/checklists, production source, tests,
24 cached E6/release branch refs, live GitHub issue/check/release records, and
the running local containers. The working tree was clean at the start. No
`.kimi` directory or Kimi-specific handoff was found in the repository root;
the older May Kimi audit is outside the confirmed scope. Commit attribution
alone does not establish which changes were produced by Kimi.

## Findings and disposition

| Priority | Finding | Evidence | Required next action |
|---|---|---|---|
| Release gate | P2 timing and revocation checks pass in isolated two-node current-source and exact-v0.6.1-image runs; #415 closeout is pending | [E2 issue #415](https://github.com/kubedoio/rustchat/issues/415), identity contract, isolated results below | Reconcile the recorded evidence on #415. The deployed single-backend service path and worker ownership remain unvalidated |
| Release gate | P3 duration is accepted under a user-approved waiver; final acceptance remains open | [E3 issue #416](https://github.com/kubedoio/rustchat/issues/416), realtime contract | The 12h minimum passed on 2026-12-21. Checked-in §6 rules and tests now pass; keep live Prometheus/Alertmanager qualification and worker ownership open |
| Release gate | E6-T6 real Android/iOS checks and P4 exit are open | [E6 issue #419](https://github.com/kubedoio/rustchat/issues/419), [device checklist](https://github.com/kubedoio/rustchat/blob/main/docs/plans/production-safe-2026-12/plans/E6-T1c-manual-device-checklist.md) | Execute device push, cold-start links, preference changes, ringing/VoIP/CallKit and call lifecycle checks; attach device/app/server versions |
| High operational | The deployed stack predates this checkout and lacks a uniform three-service revision record | Read-only Docker inspection below | P2 was tested with isolated nodes using the exact deployed backend image; the deployed single-backend path, P3 topology/worker ownership, and push-proxy provenance still need evidence |
| Tracking correction | Repository status still lists successful CI/promotion checks as pending | December 20 exact-SHA workflow records below versus [release checklist](https://github.com/kubedoio/rustchat/blob/main/docs/plans/production-safe-2026-12/releases/v0.6.2-evidence.md) | Reconcile the dated status snapshot, retaining all genuinely open manual/P2/P3/P4 gates |
| Release gate | v0.6.2 is still unprepared/unpublished; manual release checks remain open | [Release issue #259](https://github.com/kubedoio/rustchat/issues/259), latest GitHub release v0.6.1, manifests/lockfiles at 0.6.1 | Complete evidence, then prepare a bounded version/changelog/release change and run the release gates for its exact commit |
| Deferred code | No user-session cleanup worker | [jobs registry](https://github.com/kubedoio/rustchat/blob/main/backend/src/jobs/mod.rs), E2 residuals | Design bounded expiry/revocation cleanup and retention policy, test live-session preservation and shutdown behavior; obtain auth/storage review |
| Deferred code | Session IP capture is absent at the issuance call sites inspected | [v4 login](https://github.com/kubedoio/rustchat/blob/main/backend/src/api/v4/users/auth.rs), [v1 auth](https://github.com/kubedoio/rustchat/blob/main/backend/src/api/auth.rs), [OIDC exchange](https://github.com/kubedoio/rustchat/blob/main/backend/src/api/oauth/exchange.rs) pass `None` | Decide trusted-proxy/IP policy, then wire capture with privacy and auth review |
| Deferred policy/code | Shared-team presence scoping has a legacy `user_updated` exception | [preferences](https://github.com/kubedoio/rustchat/blob/main/backend/src/api/preferences.rs), [users](https://github.com/kubedoio/rustchat/blob/main/backend/src/api/users.rs), E3-T6 residual | Decide profile/presence visibility, then cover the legacy `/api/ws` event path with unrelated-user isolation tests |
| Coverage improvement | E6's default harness does not prove journeys with both rollout flags enabled | [test config](https://github.com/kubedoio/rustchat/blob/main/backend/tests/common/mod.rs), [live-stack launcher](https://github.com/kubedoio/rustchat/blob/main/scripts/e2e-live-stack.sh) | Consider a dedicated opt-in rollout configuration for representative auth/reconnect journeys; do not treat this as missing all strict-auth/durable tests |

The deferred items are not newly reproduced release-blocking failures. They
remain separate from the formally required external gates unless the maintainer
changes their disposition. No claim is made that every production behavior has
been exhaustively verified by this review.

## Actual deployment baseline

Read-only inspection of the deployed QA Compose stack found:

| Container | Image reference | OCI revision/version | Relevant configuration |
|---|---|---|---|
| `rustchat-backend-1` | `ghcr.io/kubedoio/rustchat-backend:0.6.1` | `6f9ab9f337fd5c6ba5b12128a51929672b73a3ad`, `0.6.1` | `AUTH_SESSION_ENFORCEMENT=on`, `REALTIME_REPLAY_ENABLED=true`, `RUSTCHAT_NODE_ID=staging-node-1` |
| `rustchat-frontend-1` | `ghcr.io/kubedoio/rustchat-frontend:0.6.1` | same v0.6.1 revision | — |
| `rustchat-push-proxy-1` | `rustchat-push-proxy:latest` | OCI revision/version labels absent | — |

The maintainer identified this as the QA host. Docker reports the backend
runtime environment as `production`, and the Compose project names
`docker-compose.prod.yml` plus `/etc/rustchat/compose.override.yml`. The runtime
label and compose path conflict with the host's QA designation; verify the
deployment's intended environment before sending state-changing validation
requests. Configuration alone does not establish that P2/P3 passed.
The maintainer confirmed this host is QA despite those runtime labels. Read-only
checks on 2026-12-20 returned HTTP 200 from `/api/v1/health/live` and
`/api/v1/health/ready`. No user, session, or configuration rows in deployed QA
were intentionally changed during review.
After the maintainer confirmed the deployment is QA, the configured admin
credentials were compared in memory with the running container environment and
returned 401 on both deployed login endpoints. A read-only database check showed
that configured admin account is inactive; three other system-admin accounts
are active. Public registration is disabled. P2 account provisioning therefore
needs an active QA system-admin access path. The Compose topology has one backend
instance, so it can establish local revocation timing but cannot establish the
contract's two-node propagation check.
E3 originally requests burn-in on v0.6.1; results on that version can document
that baseline, but do not validate the later E6 and revocation fixes now on
`main`. Record the agreed baseline and whether evidence must be repeated after
upgrading. No deployment, restart, flag change, test-user creation, or
database/object-store mutation was performed against these containers during
the read-only deployment inspection.

Do not add a second backend with `docker compose --scale backend=2` on this
project. The override pins `RUSTCHAT_NODE_ID=staging-node-1` for the service and
the production Compose service publishes calls on host port `8443/tcp+udp`;
replicas would share replay identity and collide on host ports. Each process
also starts periodic/queue workers. A separate QA overlay or project needs
unique node IDs, node-specific API routing, no conflicting host port mapping,
and an explicit decision about which workers may run on each backend.

## P3 operational qualifications

The QA image and 12h59 P3 soak had no general worker-role switch. Both backend
processes started membership reconciliation, custom-status expiry, generic
retention, replay retention, upload cleanup, and email workers. The current
working tree adds transactional single-owner passes for upload cleanup; the
other workers remain unqualified. The isolated P3 project can safely run the
recorded topology only with test-only data, no membership-sync
policies, no email-outbox rows or routable SMTP settings, no expiring status or
upload fixtures, calls disabled, and a fresh isolated S3 bucket. Retention may
delete only data in that project. Evidence must say both nodes ran these
workers; it cannot establish single-owner production scheduling semantics.

At the QA inspection, the alert assets did not match contract §6: the resync
rule alerted on any positive rate, no flush p99 alert existed, and there was no
reconnect denominator. The working tree now adds dedicated authenticated
replay-resume attempt and successful pre-hello resync counters, defines their
semantics in the contract, adds the >1%/10m page and >1s p99/10m warning rules,
and checks them with repository tests and `promtool`. The deploy-only assets
have not been loaded or routed in staging, so the 12h59 metric-scrape evidence
still does not prove alert evaluation or delivery. P3 remains open for that
qualification and for worker ownership.

## Isolated two-node P2 validation

Fresh, loopback-only `rustchat-kimi-p2` Compose runs were used; each shared only
an isolated PostgreSQL, Redis, and RustFS with the two backend nodes. Both nodes
had unique IDs, session enforcement and replay enabled, and calls disabled.
Each trigger was sent to node A; the first protected request with the old token
went to node B. A live target socket was connected to node B before each
trigger. Audit rows were checked. An unaffected control admin token and socket
stayed valid, and logout also preserved a sibling target session.

A preliminary temporary-stack configuration exposed dependency ports on all
interfaces. A read-only review caught this before any account-level validation;
that stack was stopped, its temporary resources removed, and validation then
ran with every published port bound to `127.0.0.1`.

The first topology used the current-source backend binary built from
`ec37a481863f87ad21262c487feb90267371f4c5` (SHA-256
`f02af72a84b33fcf709101cb8b8242e0b39fa55f284a1da5f4347e7df841bac5`). It
passed twice:

| Trigger | HTTP result / worst time | WS close / worst time | Audit | Controls |
|---|---|---|---|---|
| Logout | `401` / 17.92 ms | `4001` / 18.11 ms | 1 logout row per run | sibling session and admin stayed valid |
| Password change | `401` / 127.40 ms | `4003` / 127.43 ms | 1 password-change row per run | admin stayed valid; new password login succeeded |
| Deactivation | `401` / 19.47 ms | `4002` / 19.51 ms | 1 deactivation row per run | admin stayed valid |

The second topology used the exact deployed QA backend image ID
`sha256:9a6a83b88dcc9a932232046eb5a1b15fb7ae9f65bef73012acd2caf39c8e06ae`,
OCI revision `6f9ab9f337fd5c6ba5b12128a51929672b73a3ad`. Its two
development-mode runs reported:

| Trigger | HTTP result / worst time | WS close / worst time | Audit | Controls |
|---|---|---|---|---|
| Logout | `401` / 14.13 ms | `4001` / 14.29 ms | 1 logout row per run | sibling session and admin stayed valid |
| Password change | `401` / 115.83 ms | `4003` / 115.84 ms | 1 password-change row per run | admin stayed valid; new password login succeeded |
| Deactivation | `401` / 13.45 ms | `4002` / 13.47 ms | 1 deactivation row per run | admin stayed valid |

One additional run used production mode with production-valid
issuer/audience/site/CORS and generated high-entropy secrets:

| Trigger | HTTP result / time | WS close / time | Audit | Controls |
|---|---|---|---|---|
| Logout | `401` / 11.86 ms | `4001` / 12.01 ms | 1 logout row | sibling session and admin stayed valid |
| Password change | `401` / 107.66 ms | `4003` / 107.67 ms | 1 password-change row | admin stayed valid; new password login succeeded |
| Deactivation | `401` / 13.32 ms | `4002` / 13.34 ms | 1 deactivation row | admin stayed valid |

An intermediate repeat hit the isolated test Redis login limiter after the
logout case; only its `ratelimit:*` keys were cleared before the second complete
pass. In production-mode startup, both isolated nodes initially raced to create
the bootstrap admin; one failed on the unique email constraint. The winner
completed bootstrap, then the failed node was restarted and became healthy.
No deployed QA container or data store was involved. All temporary backend and
dependency containers, network, and volumes were removed afterward; the
deployed QA readiness endpoint still returned 200.

The results meet the P2 timing contract against both current source and the
exact v0.6.1 QA backend image in a two-node topology. They do not validate the
deployed one-backend proxy path or worker ownership, and they do not substitute
for a signed release artifact. A current-source release-mode Docker image build
was attempted but canceled before OOM: the host had about 1.1 GiB available
while `rustc` used about 5.2 GiB. No candidate image was created; the exact
`ec37a481` source binary P2 run above remains the candidate-source evidence.

## P3 failure matrix and burn-in status

The exact v0.6.1 QA backend image (image ID and OCI revision above) passed a
six-case matrix on 2026-12-20 using a dedicated `rustchat-kimi-p3` project with
fresh PostgreSQL, Redis and RustFS, production-mode settings, unique node IDs,
strict auth/replay enabled, calls disabled, and only loopback-published ports:

| Scenario | Result |
|---|---|
| Node A to node B live post fan-out | Pass; node B received sequence 2 |
| Hard-kill node A, restart it, resume the same connection | Pass; exact durable post replayed at sequence 3 |
| Restart Redis, observe node B resubscribe, verify live fan-out | Pass; recovered subscriber received node A's post at sequence 3 |
| Replay flushed event after Redis and node recovery | Pass; exact durable post replayed at sequence 3 |
| Resume an A-owned stream on node B | Pass; explicit `durable_watermark_behind` resync with a replacement connection ID |
| Delete a replay prefix in isolated PostgreSQL and resume | Pass; explicit `durable_gap_truncated` resync, with retained row above the gap |

The one-shot matrix ran against only the labeled isolated project; its
preflight checked project labels, exact image/revision, loopback bindings,
isolated DB/Redis/S3 addresses, node IDs, shared secrets, required flags, and
the initial DB/outbox state before mutation. The first runner attempt used the
wrong team API prefix and failed at user/team setup; the P3 volumes were wiped
and recreated before the corrected matrix passed. No QA deployment containers
or stores were touched.

A soak with an original 24-hour target started at `2026-12-20T19:03:12Z` on the
same isolated project and image. It posts a synthetic message from node A to
clients on both nodes every two minutes and scrapes readiness plus replay
metrics from both nodes every minute. Its initial verification passed one
cross-node smoke post and two node metric scrapes. The then-incomplete status
below was superseded by the 2026-12-21 duration-waiver result later in this
document. Runtime samples and summary are in the mode-0700
`/tmp/rustchat-kimi-p3-evidence` directory on this QA host.

Both backend nodes start core workers. The isolated run uses no external
identity/integration/mail configuration, no membership-sync policies, no
email outbox work, no expiry fixtures, and a disposable S3 bucket. It therefore
does not validate single-owner worker scheduling. Direct metric sampling does
not exercise Prometheus alert delivery; the §6 rule mismatch above remains an
open P3 acceptance item.

## CI evidence superseding the repository snapshot

The following GitHub records were fetched during this review and resolve to
the exact reviewed SHA `ec37a481863f87ad21262c487feb90267371f4c5`:

| Evidence | Observed result |
|---|---|
| [December 20 Nightly / full reusable CI](https://github.com/kubedoio/rustchat/actions/runs/50595474294) | Success; includes frontend live E2E, backend/frontend checks, backup/restore, upgrade rehearsal, migration matrix, Docker validation, release build and aggregate CI |
| [December 20 Integration Tests](https://github.com/kubedoio/rustchat/actions/runs/50606030137) | Success |
| [Security](https://github.com/kubedoio/rustchat/actions/runs/50332736139) | Success |
| [December 20 Promote Moving Aliases](https://github.com/kubedoio/rustchat/actions/runs/50608602203) | Success; exact-SHA checks show all three services built/scanned for amd64/arm64 and all three manifests merged |
| [Earlier successful promotion](https://github.com/kubedoio/rustchat/actions/runs/50338903552) | Success; fetched jobs also confirm all six platform scans and all three manifest merges |

The live issue bodies for #419 and #259 already record the successful earlier
promotion and registry digest evidence. This review did not independently
query the registry for current moving-alias digests. Workflow success and
issue-recorded registry evidence should retain their separate provenance.

The repository's December 18 pre-promotion snapshot is historical, not a
current failed-image-scan finding. It should not be used to prioritize another
runtime base-image repair.

## E6 task reconciliation

| Task | Repository / CI evidence | Remaining work |
|---|---|---|
| T1: API journeys J1–J10 | `backend/tests/mobile/main.rs` maps every journey; 29 `#[tokio::test]` declarations; backend integration CI succeeds | No missing journey module identified; device-provider delivery is external |
| T2: mobile sessions | Auth store, terminal WS-close handling, session UX unit tests and live auth specs exist; P2 timing passed twice on source and three times on the exact deployed backend image in isolated two-node runs | Reconcile #415; deployed one-backend proxy path and worker ownership were not exercised |
| T3: channels/unread/presence | Live spec wired; unread cache fixes and one-connection Redis-pool deadlock regression test are merged | Legacy global `user_updated` residual is separately documented |
| T4: messaging/reconnect | Resilience unit tests, live network-flap/background coverage, J9 replay/resync tests; resync handler refreshes messages and requests a snapshot | P3 cross-restart/degraded-operation staging evidence |
| T5: threads/search/interactions | Journey modules and three live specs exist and are wired | No missing task implementation identified |
| T6: notifications/deep links | Device synchronization runtime, route/deep-link handling, push payload contract tests, live exact-post/thread-reply checks | Real Android/iOS delivery and VoIP/CallKit checklist |
| T7: light calls | Backend J8 and two-client mobile browser call test exist | Real-device/media-provider behavior remains external |
| T8: mobile UX | Mobile viewport/reachability/role-label smoke is wired | Full axe audit was explicitly deferred; browser smoke is not native OS accessibility evidence |
| T9: CI/count/quarantine | CI lists 13 specs, selected suite lists 67 tests, quarantine is empty, suite runs twice | No missing CI-wiring task identified |

The live suite is Chromium-based and uses mobile viewports for mobile journeys;
it is not a real iPhone/Android provider-delivery test. The notification journey
captures proxy requests and the OIDC harness uses a local identity-provider
fixture. These are useful automated boundaries, not substitutes for the
documented real-device and Keycloak operator gates.

### Rollout coverage nuance

`backend/tests/common/mod.rs` constructs test config with
`auth_session_enforcement: false` and default replay configuration. The E6
mobile harness reuses that default. The live-stack launcher sets
`RUSTCHAT_AUTH_SESSION_ENFORCEMENT=false` and does not explicitly enable replay.
Consequently, a green E6 suite does not establish both enabled rollout paths.
Dedicated strict-auth tests exist in `api_v4_session_validation.rs`, and E3 has
durable replay/failure-injection tests; their presence prevents interpreting
this as absence of auth or durable-replay coverage altogether.

### IP-capture nuance

The existing migration already defines nullable `user_sessions.ip_address`,
and `issue_session_token` accepts and persists `Option<&str>`. The inspected
v1/v4/OIDC callers supply `None`. The old statement that this necessarily
needs a migration is too broad: capturing the existing field alone does not
require adding a column. Trust, retention, privacy and approval decisions are
still needed before implementation.

## Branch leftovers

Ancestry and patch-equivalence inspection covered 24 cached refs under
`origin/prod-safe/E6/` and `origin/target-v0.6.2*`.

- Most refs are already ancestors of `HEAD`.
- T3a/T3b/T3c branch tips are not ancestors, but have zero unique non-merge
  commits after patch-equivalence filtering; their changes were integrated.
- T6 reports one unmatched commit ID, `c59c4ef9` (notification deep-link
  switching/logout synchronization). Its five affected files are identical to
  the same files at merged commit `01e17b93`. Current `main` includes that
  commit and later manual-logout/UUID/channel-route fixes.

Do not cherry-pick `c59c4ef9` or merge the old T6 branch to recover this work.
Cached remote refs were inspected without fetching; this does not assert that
every remote branch or external Kimi session has been examined.

## Verification run during this analysis

| Check | Result |
|---|---|
| Frontend `npm run test:unit` | PASS: 64 files, 664 tests |
| Frontend `npm run build` | PASS: TypeScript + Vite |
| `node scripts/check-e2e-quarantine.mjs` | PASS: 0 entries, expectedTests=67 |
| `node scripts/test-e2e-results-checker.mjs` | PASS |
| Playwright `test <the 13 CI specs> --project=chromium --list` | PASS: 67 tests in 13 files; discovery only |
| `python3 tools/mm-compat/validate_capabilities.py --strict` | PASS: 600 routes, 293 overrides (233 enforced, 60 pending E1-T2); the program documents the 60 partial-route entries |
| `bash scripts/check-p0-gates.sh` | PASS |
| Backend and push-proxy `cargo fmt --all -- --check` | PASS in both workspaces |
| Backend `cargo test --lib` | PASS: 421 tests, 0 failed/ignored |
| Current-source backend `cargo build --bin rustchat` | PASS on the QA host from checkout `ec37a481` |
| Current-source live Playwright suite on the QA host | PASS twice: 67/67 tests per run, 0 skips; dedicated E2E PostgreSQL/Redis/S3; deployed QA services remained healthy |
| Isolated current-source two-node P2 validation | PASS twice with strict session enforcement and replay enabled; logout/password-change/deactivation HTTP 401 on node B in ≤127.40 ms, WS close in ≤127.43 ms, audit rows present, unaffected controls valid; see detailed table above |
| Isolated exact-v0.6.1-image two-node P2 validation | PASS three times, including production mode; all revocation and control checks passed; see detailed tables above |
| Push proxy `cargo test` | PASS: 22 tests, 0 failed/ignored |
| `python3 tools/mm-compat/check_contract_tests.py` | PASS: 64 named entries, 1106 test functions scanned, docs matrix checked |
| `python3 tools/mm-compat/check_contract_schemas.py` | PASS: 4 schemas with contract references and representative payloads |

The first live E2E attempt stopped because Chromium was absent. After installing
the Playwright Chromium browser, both runs passed. The isolated harness starts
its own PostgreSQL/Redis/S3 and backend on dedicated ports; its backend config
has `AUTH_SESSION_ENFORCEMENT=false` and default replay configuration. It does
not prove P2/P3 on the deployed service. The E2E Compose file reported deployed
containers as orphans because they share the Compose project name; cleanup
removed only the three `rustchat-e2e-*` containers and their anonymous volumes.
The QA services remained healthy.

Frontend checks used existing `node_modules`, with Node `v22.23.1`; the
repository and CI require Node 24+. Installed Vitest reported `4.1.10`, while
the manifest requests `^4.1.12`. Treat these passes as local checks with an
environment mismatch; current exact-SHA CI is the clean-install evidence.
No production source changed, so dependencies were not reinstalled and the
complete Rust clippy/build/integration ladder was not repeated locally.

## Next-phase validation update (2026-12-20–21)

The immutable `ec37a481` promotion indexes were independently checked and
pulled by digest:

| Service | Candidate OCI index |
|---|---|
| Backend | `sha256:1d720337329f2845d7a582418ce56dbf0c31fe224bff7a3580a3105900c650ea` |
| Frontend | `sha256:94f2157fe070cec6d2998d8d71becb750916940ba9c12a271a585c1862753b9f` |
| Push proxy | `sha256:ca2b07f769d5d1ab177f59b9428c01540bacb398a08a2c562c823fadc4163ab2` |

A separate `rustchat-rc259-candidate` Compose project was started with the
candidate backend and frontend indexes plus fresh project-scoped PostgreSQL,
Redis and RustFS volumes. The candidate push-proxy index was verified and
pinned in the override, but its optional service was not started because this
host has no FCM/APNS credentials. Service ports are bound to `127.0.0.1` and
do not overlap live QA or the P3 project. Candidate Compose startup, backend
readiness and frontend readiness passed. The deployed QA Compose project and
active P3 project were not reconfigured.

| Candidate check | Result |
|---|---|
| Clean Compose start and readiness | PASS: backend, frontend, PostgreSQL, Redis and RustFS healthy |
| Published UI login | PASS: 1/1 Chromium login test |
| User/team/channel/post/thread/reaction/file flow | PASS through candidate public APIs; authenticated file download bytes matched the uploaded 1x1 PNG (68 bytes) |
| Backup/restore with S3 objects | PASS: 96 migrations, schema and seed checks passed; the drill deleted then restored its isolated object and verified size/SHA-256 |
| Candidate WebSocket | PASS in source-frontend live E2E: reconnect UI, retry, and missed-message recovery passed; the published candidate frontend separately passed handshake/`hello`. The candidate P3 matrix below also passed replay and resync scenarios. |
| OIDC/Keycloak | BLOCKED: no isolated Keycloak realm/client fixture is available on the host |
| Selected candidate Playwright live set | PASS: 47/47 Chromium tests, 0 skipped/flaky, across auth, composer, threads, light interactions and WebSocket disconnect/recovery specs. The source frontend at `ec37a481` was served by Vite with E2E helpers enabled and proxied to the pinned candidate Compose stack. |

The 47-test run used the exact checkout source in Vite development mode with
the pinned candidate backend and the isolated candidate services. It is not a
run against the published frontend image. That image does not include the
`VITE_E2E` helpers required by live specs; its standalone Chromium login passed,
and the API/file smoke above used the published candidate stack. The host uses
Node `v22.23.1` while the repository guide requires Node 24+, so treat the
local run as staging evidence with an environment caveat, not a replacement for
the exact-SHA CI run. The current candidate project is retained temporarily
for follow-up and remains isolated.

### Exact candidate backend P3 failure matrix

The six one-shot P3 failure scenarios were also repeated against the exact
`ec37a481` backend OCI index (`sha256:1d720337329f2845d7a582418ce56dbf0c31fe224bff7a3580a3105900c650ea`,
revision `ec37a481863f87ad21262c487feb90267371f4c5`). A fresh disposable
two-node project ran in production mode with session enforcement and realtime
replay enabled, unique node IDs, and project-scoped PostgreSQL, Redis and
RustFS. All published ports were loopback-only. The runner recovered both
backends and Redis, and both nodes were healthy after the matrix.

| Scenario | Result |
|---|---|
| Cross-node live fan-out | PASS |
| Same-node process restart with durable replay | PASS |
| Redis restart and subscriber resubscription | PASS |
| Durable replay after Redis recovery | PASS |
| Cross-node resume with explicit `resync_required` | PASS |
| Forced durable-prefix gap with explicit resync | PASS |

The candidate matrix project and its own volumes were removed after evidence
capture; its JSON record is at `/tmp/rustchat-rc259-p3-matrix/matrix-evidence.json`.
This matrix qualifies the candidate failure paths but does not replace the
separate soak evidence on the exact v0.6.1 QA backend image.

## P3 duration waiver and final soak evidence (2026-12-21)

The user approved replacing the 24-hour duration with a minimum 12-hour run.
The isolated soak ran from `2026-12-20T19:03:12.314Z` through
`2026-12-21T08:02:30.599Z` (12h59m18s) against the exact v0.6.1 QA backend
image (`sha256:9a6a83b88dcc9a932232046eb5a1b15fb7ae9f65bef73012acd2caf39c8e06ae`,
OCI revision `6f9ab9f3`), not the `ec37a481` candidate. It ended with
`status=interrupted` because the runner received SIGTERM at the approved
cutoff; its `error` and `lastSmokeError` were null.

| Final soak evidence | Result |
|---|---|
| Duration | 12h59m18s; approved 12h minimum exceeded |
| Cross-node smoke | 390/390 passed |
| Per-node readiness and replay-metric scrapes | 1,560/1,560 passed |
| Container restart count | 0 for both backends and all three dependencies |
| Sampling continuity | Per-node metrics max gap 60.3s; cross-node smoke max gap 120.4s; no gaps exceeded the corresponding 60s/120s intervals by more than the 5s tolerance |
| Queue depth, durable lag, dropped tails | 0 throughout recorded samples |
| Flush p99 upper bound | 0.01s throughout recorded samples |
| Readiness at shutdown | Both P3 nodes and deployed QA returned HTTP 200 |

The resync counters stayed at the value produced by the intentional failure
matrix; no new soak resync events were recorded. The P3 containers and their
own volumes were removed after evidence capture. Event, metrics and summary
files remain under `/tmp/rustchat-kimi-p3-evidence` on the QA host.

The user waived only the duration. P3 final acceptance remains open because
both nodes ran the core worker set, so single-owner scheduling was not
demonstrated, and direct scrapes do not verify Prometheus/Alertmanager delivery.
Contract §6 alert semantics also remain unresolved. Keep replay disabled by
default until these qualifications are addressed. Deployed QA readiness
remained HTTP 200.

P4 remains externally blocked: this Linux host has no `adb`, `xcrun`, Android
or iOS device, and there is no configured FCM/APNS device test setup. Browser
viewport coverage does not count as physical-device push, CallKit or lifecycle
evidence.

## Ordered continuation plan

1. Reconcile P2 evidence with #415. The isolated two-node acceptance checks are
   complete; include the current-source and exact-image runs, the production-mode
   run, cleanup result, and explicit limits (single-backend deployed QA path and
   worker ownership are unproven). Do not use the unavailable configured admin
   account for this step.
2. Record and qualify the active disposable two-backend project for P3. It uses
   fresh PostgreSQL/Redis/object storage, shared JWT configuration within that
   project, unique node IDs, loopback-only host ports, and the exact v0.6.1 QA
   backend image; the current QA Compose project is untouched. Both backends
   start the core worker set, so external integrations are disabled and test
   data avoids membership-sync policies, email, and expired fixtures. Keep the
   duplicate-worker limitation and effective alert rules in the evidence.
3. Record the user-approved 12-hour duration waiver and final soak evidence on
   #416. The 12h59m run passed 390/390 cross-node smoke checks and 1,560/1,560
   scrapes with zero restarts; the exact QA-image and candidate-image failure
   matrices passed. The waiver and evidence are recorded in this audit and the
   E3 epic. Next, execute the
   [E3/P3 closure plan](https://github.com/kubedoio/rustchat/blob/main/docs/plans/production-safe-2026-12/plans/E3-P3-closure-plan.md):
   complete the shared-worker ownership implementation and then qualify the
   alert assets and worker behavior in isolated staging. Keep P3 open and replay disabled by
   default until the plan's exit conditions pass.
4. Finish P3 first, then close the remaining #259 gap by providing an isolated
   Keycloak realm/client and completing the OIDC login flow. Candidate browser,
   replay/resync matrix, clean Compose, published UI login, API feature flow and
   backup/restore with S3 object-content verification already passed as
   recorded above. Record client, server and push-proxy versions.
5. Run the Android/iOS checklist on real devices with configured FCM/APNS,
   capture the per-journey evidence and keep P4 open until both platforms pass.
6. Evaluate P4 from the automated suite, P2/P3 evidence, and device results;
   reconcile #419 only when its acceptance criteria hold.
7. Prepare v0.6.2 metadata/changelog in a separate reviewed change, rerun exact
   release checks, and publish signed/scanned images, digests, SBOMs, signed
   tag and release evidence for the resulting commit.
8. Track session cleanup, IP attribution and legacy profile/presence visibility
   as separately scoped follow-ups. Changes touching auth, v4, permissions,
   storage or migrations retain the repository's review requirements.

This analysis and the linked status pages are documentation changes. The
disposable `rustchat-kimi-p3` project completed the approved 12h59m observation
and its containers/volumes were removed after evidence capture. The deployed
QA project was not changed. No issue was closed, rollout default changed,
branch merged, or release published.
