# E3 / P3 Closure Plan

**Status:** **Closed on 2026-12-24 per maintainer disposition** ([#416](https://github.com/kubedoio/rustchat/issues/416) closed `completed` at `14:45:05Z`,
[closeout summary](https://github.com/kubedoio/rustchat/issues/416#issuecomment-8036692673)); Slice A observability and Slice B singleton locks merged.
Staging/closeout evidence is recorded in [v0.6.2-evidence.md](../releases/v0.6.2-evidence.md) (`1a68fcd8` matrix/alerts/locks (predating #653/#654) and `a39b99e8` delta evidence for #653 SSO/#654 upload — only `a39b99e8` app code is identical to published `v0.6.2` tag commit `9c818eb9` — with pre-#650 `3edbe924` 12h burn-in accepted by maintainer disposition).
`REALTIME_REPLAY_ENABLED` default remains `false` for `v0.6.2`; lock residuals and operator Alertmanager config caveat were accepted/assigned at closeout.
**Depends on:** E3-T1–T7 merged; the v0.6.1 two-node failure matrix and
user-approved 12h59m soak are recorded in the
[continuation analysis](../../../audits/2026-12-20-production-safe-e6-continuation-analysis.md).
**Scope:** observability contract implementation, shared worker ownership, and
operational evidence. Replay remains disabled by default (`REALTIME_REPLAY_ENABLED`
default `false` in `v0.6.2`).

## Current progress

Slice A registers replay-resume counters, defines their semantics in the
contract, adds the cross-instance ratio and flush p99 rules, and pins checker
and `promtool` rule tests in CI. Repository and Prometheus rule checks passed
in PR #619 CI. Isolated staging Prometheus/Alertmanager load-and-route evidence
(including natural `for:` firing and `firing`/`resolved` webhook delivery) is now
recorded on `1a68fcd8` ([evidence](../releases/v0.6.2-post-650-staging-evidence.md));
these deploy-only assets are still not activated on the deployed QA or production
stacks; operator Alertmanager route config remains an operator responsibility (accepted at closeout).

The first Slice B implementation covers upload-session cleanup: each bounded
pass holds a PostgreSQL transaction advisory lock in the same transaction as
up to 20 batches of 500 deletes, and shutdown cancellation rolls back the pass.
The [worker inventory](../../../../backend/src/bootstrap/worker-ownership.md)
records how each worker starts and which concurrency risks remain.
Upload cleanup tests exercise explicit rollback and abrupt connection loss
after an uncommitted delete. A competing pass must skip while the lock is held
and a retry must commit the delete within five seconds of release in the test.
This measures lock availability under active retries. Scheduled workers still
retry on their hourly tick. Advisory locks now also guard the other Slice B singleton-candidate passes (session locks on six, transaction lock on `upload-session-cleanup`; see [worker inventory](../../../../backend/src/bootstrap/worker-ownership.md)); residual lock-overlap, unfenced side-effect and hourly-tick semantics were accepted at closeout (see 2026-12-24 closeout note below), and deployment activation remains an operator step.

Replay retention now guards each bounded pass with a session advisory lock on
one checked-out PostgreSQL connection. Its delete and trim statements remain
autocommit operations, so replay writes use independent connections. Tests
cover competing passes, writer progress, takeover after owner disconnect, and
preserving a session refreshed while expiry cleanup waits on a row lock.

Generic retention now acquires one session advisory lock before reading
`server_config` and holds it through message/file cleanup and any due orphan
scan. Owned DB reads and writes, including orphan-reference checks, run on the
lock-owning session. Terminating that session cancels its in-flight SQL before
a takeover can proceed; tests block a cleanup DELETE, terminate the owner, and
verify the query stops before takeover. Lock ownership is also checked at S3
operation boundaries, and a separate monitor interrupts the pass if the lock
session disappears. An S3 delete already sent when ownership is lost may
finish; retries treat missing objects as successful deletes. The orphan scan
remains unqualified and should stay disabled until an upload reservation or
proven upper bound closes the existing upload-before-row race. Ownership tests
exercise file/object cleanup and blocked message cleanup with orphan scanning
disabled.

## Exit conditions

P3 can close only after all of the following are true:

1. Contract §6 alert expressions, thresholds, `for` durations, and severities
   are checked by repository validation and pass `promtool` rule tests.
2. A staging Prometheus loads the rules and an Alertmanager test proves the
   resync page route and warning routes. Direct metric scrapes alone do not
   satisfy this condition.
3. Every shared scheduled job is either proven safe for multiple workers via
   claims/leases and retry evidence, or has exactly one owner across backend
   nodes with bounded takeover after owner failure. Per-node listeners remain
   on every node.
4. Two-backend integration tests prove exclusivity, no overlapping execution,
   graceful release, and takeover after database connection loss.
5. A repeated two-node P3 matrix and burn-in record the image digests, worker
   ownership, rule evaluation, notification routing, any alert events, and the
   deployed Prometheus rule bundle and Alertmanager configuration digests.
6. Human review accepts the backend worker changes and confirms the staging
   evidence represents the intended deployment.

2026-12-23 UTC staging note: on isolated `1a68fcd8` staging images, condition 2's
Alertmanager route delivery was exercised by natural Prometheus rule evaluation
through `for:` windows (page 600.000s, warning 300.000s from `activeAt`), with
`firing` and `resolved` webhooks delivered to both `/page` and `/warning` routes
(see [post-#650 staging evidence](../releases/v0.6.2-post-650-staging-evidence.md)).
Method boundaries: synthetic counter/gauge series from a metric stub on isolated
Prometheus (not user traffic) and a test `alertmanager.yml` (`group_wait: 5s`,
separate warning sink) differing from the documented example in
`deploy/observability/README.md` (`group_wait: 30s`, warnings to default receiver;
the repo ships no canonical production `alertmanager.yml` in `deploy/`).
At that date, operator route-config matching and human exit-condition acceptance remained open (resolved at 2026-12-24 closeout; see next note).

2026-12-24 closeout note: the maintainer explicitly confirmed closeout and accepted the condition-4 lock overlap/unfenced side-effect/hourly-tick residuals, the operator Alertmanager route-config caveat above (operator applies its own config per `deploy/observability/README.md`) and condition 6 human acceptance ([closeout summary](https://github.com/kubedoio/rustchat/issues/416#issuecomment-8036692673)). Issue #416 closed `completed` at `2026-12-24T14:45:05Z`; `REALTIME_REPLAY_ENABLED` default remains `false` in `v0.6.2`.

## Slice A — make §6 alert semantics measurable

The current counter cannot serve as the numerator in the contract's reconnect
ratio: it includes live `queue_full` resyncs, and the repository has no metric
for replay resume attempts. The general WebSocket handshake counter includes
new connections and is not a reconnect denominator.

1. Add bounded-cardinality replay-resume attempt and replay-resume resync
   counters. Define their increment points in code comments and tests so the
   denominator counts reconnects that submit replay/resume state and the
   numerator counts only those same attempts ending in `resync_required`;
   retain the existing all-source resync counter for diagnosis. Do not add
   user, connection, or session labels. If reconnects without resume metadata
   are intended to count under contract §6, obtain maintainer approval and
   update the contract before implementation.
2. Add a recording rule using cross-instance aggregates of 10-minute counter
   increases: `sum(increase(replay_resume_resync_total[10m])) /
   sum(increase(replay_resume_attempts_total[10m]))`. Guard the aggregate zero
   denominator so no series is produced when there are no attempts. The
   rolling ratio and `for: 10m` together require the condition to persist over
   two adjacent rolling windows; confirm that interpretation against §6 before
   implementation. Test sparse scrapes and counter resets as well as a zero
   denominator.
3. Change the resync alert to page only when the ratio is greater than `0.01`
   for 10 minutes. Preserve the existing durable-lag warning at `> 1000` for
   5 minutes.
4. Add a flush p99 recording rule aggregated across histogram buckets and a
   warning alert at `> 1` second for 10 minutes. Preserve histogram bucket
   aggregation across instances before calculating quantiles.
5. Extend observability asset checks to assert the ratio inputs, threshold,
   duration, severity, lag semantics, and flush histogram query. Add
   `promtool test rules` cases for threshold crossings, no reconnect attempts,
   and recovered values.
6. In isolated staging, load the exact candidate rules and test Alertmanager
   routing for one page and one warning. Save the evaluated rule state and
   route result with P3 evidence; do not send a real incident page.

## Slice B — classify and coordinate backend workers

Before changing worker startup, document the ownership class for each worker
in `backend/src/bootstrap/workers.rs` (or its adjacent worker guide):

| Initial class | Workers | Qualification |
|---|---|---|
| Per-node | Auth-revocation listener, local voice listener, membership queue consumer, per-node realtime work | Every backend; these consume local state or close local sockets |
| Queue-safe candidate | Email outbox; Buzz outbox dispatcher | Verify existing row claims/leases, stale-work recovery, and duplicate external-delivery behavior before accepting all-node startup |
| Singleton candidate | Membership full reconciliation, Keycloak sync, custom-status expiry, generic retention, replay retention, upload-session cleanup, unread reconciliation | Start on one elected backend unless concurrency/idempotency review proves the job is safe on every node |

Verify this inventory against every task in current startup code before
implementation, including feature-gated and integration-gated tasks. Move a
worker between classes only with evidence for its concurrency and external
side effects. Keep auth revocation per-node.

The periodic membership full-reconciliation task currently enqueues work on a
node-local channel. Do not gate only that producer: it could enqueue on the
singleton owner while the queue consumer that can process it is on another
backend. Either keep the producer/consumer topology on every node with proven
idempotency, or redesign it as a directly executed or database-backed shared
pass before assigning singleton ownership.

For singleton jobs, use one PostgreSQL session advisory lock per worker type,
held on a dedicated pinned connection for the duration of ownership; never
return that connection to the SQLx pool while the lock is held, and explicitly
release it before pool reuse. A lost database connection must release the lock
and allow another backend to acquire it. Avoid a migration or a static
environment owner flag. The job loop must cancel and cease work promptly if
the lock connection is lost. Advisory locks do not fence an
external side effect already in flight after a partition or delayed failure
notification: make those effects idempotent or deduplicated, or use a fencing
mechanism where idempotency is unavailable. Review whether Buzz's existing
opt-out should be retained as an explicit operational override.

Integration coverage must use two independent backend worker sets and prove:

- exactly one owner executes each singleton job at a time;
- a non-owner performs no scheduled side effects;
- graceful shutdown releases ownership;
- dropping the owner's lock connection causes bounded takeover;
- owner loss cannot create overlapping database-owned critical sections;
- per-node listeners still start on both backends; and
- repeated/partial external work has documented retry semantics and is
  idempotent, deduplicated, or fenced where necessary; the advisory lock alone
  does not prove external side-effect non-overlap under delayed failure
  detection.

## Slice C — staging qualification

After slices A and B pass their targeted checks and full required backend and
observability checks, deploy the exact candidate to an isolated two-backend
staging project. Repeat: cross-node live fan-out; same-node restart durable
replay; Redis restart subscriber resubscription; durable replay after Redis
recovery; cross-node resume explicit resync; and forced-prefix-gap explicit
resync. Run the approved minimum burn-in and capture per-node readiness,
worker-owner state, scrape continuity, evaluated rule values, Alertmanager
test routes, and the deployed Prometheus rule bundle and Alertmanager
configuration digests. Keep QA and production configuration untouched during
this qualification.

## Review boundaries and validation

Worker runtime changes are in backend paths and require backend tests and human
review under `.governance/agent-contracts.yml`. Alert metrics, rule files, and
the checker are separate reviewable changes. Any change to the realtime
contract's metric meaning needs explicit maintainer review before merge.

Run the smallest relevant backend and observability checks first, then the
required complete backend checks for touched paths. Run `promtool check rules`
and `promtool test rules` against the checked-in assets. Do not treat successful
builds, unit tests, or metric scrapes as proof of Alertmanager delivery or
worker ownership.
