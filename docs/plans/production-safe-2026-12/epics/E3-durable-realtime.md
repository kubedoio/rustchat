# Epic E3 — Durable Realtime Delivery

**Goal:** no silent event loss across reconnects, restarts or node failures.
**Depends on:** E1 (WS mapping), E2 (WS revocation registry).
**Exit gate:** P3.
**Decision record:** [ADR-009](../../../adr/ADR-009-durable-realtime-delivery-and-replay.md).
**Contract:** [realtime-delivery](../contracts/realtime-delivery.md).
**Adopted design:** `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` §3.
**Target:** 7 weeks.

## Status (2026-12-21)

**In progress — issue [#416](https://github.com/kubedoio/rustchat/issues/416) remains open.**

T1–T7 are merged. Six failure-matrix scenarios passed on both the exact v0.6.1
QA backend image and the exact `ec37a481` candidate backend in separate
two-node projects. They covered cross-node live fan-out, hard-kill restart
replay, Redis subscriber recovery and durable replay, cross-node fail-closed
resync, and forced-gap resync.

The v0.6.1 QA-image soak ran from `2026-12-20T19:03:12Z` to
`2026-12-21T08:02:30Z` with replay enabled. On 2026-12-21 the user approved a
12-hour minimum in place of the planned 24 hours. The run exceeded that
minimum at 12h59m: all 390/390 cross-node smoke checks and 1,560/1,560 metric
scrapes passed, with zero container restarts. Its runner reports
`status=interrupted` because it was deliberately stopped at the approved
cutoff; the duration deviation and observed counts are recorded in the
[continuation analysis](../../../audits/2026-12-20-production-safe-e6-continuation-analysis.md).

P3 remains open pending alert-delivery and worker-ownership qualifications.
Both isolated backend nodes ran the core worker set, so single-owner scheduling
was not demonstrated. The checked-in alert assets now implement contract §6
and pass repository and `promtool` tests, but these deploy-only assets have not
been loaded and routed in isolated staging. Direct metric sampling does not
prove Alertmanager delivery. The replay flag stays off by default until those
remaining qualifications are resolved.

The implementation sequence and acceptance checks for closing these remaining
qualifications are tracked in the [E3/P3 closure plan](../plans/E3-P3-closure-plan.md).

The maintainer identified the running v0.6.1 Compose stack as QA, with
`REALTIME_REPLAY_ENABLED=true`. This does not establish a burn-in: the backend
had less than 24 hours of uptime at inspection, and the stack has only one
backend instance. The failure matrix and 12h59 observation ran on separate
two-backend projects with the exact deployed image and fresh isolated stores.
The deployed QA project remained untouched.

## Tasks

### E3-T1 — Replay schema
- **Scope:** `backend/migrations/<ts>_realtime_replay_outbox.sql` (new).
- **Deliverable:** `realtime_connection_sessions` and
  `realtime_connection_events` exactly per ADR-009/design §3.2.
- **Constraints:** ≤150 lines; expand-only.
- **Tests:** apply from empty and `v0.5.1`; PK and cascade behaviour.
- **Risk:** elevated (migration). Human review.

### E3-T2 — Replay writer, batcher, config, metrics
- **Scope:** new `backend/src/realtime/replay_writer.rs` (or module),
  `backend/src/realtime/mod.rs`, `backend/src/config/**`,
  `backend/src/telemetry/metrics.rs`.
- **Deliverable:** shared batcher; group commit; watermark update; bounded queue
  with drop-oldest; all §5 config keys and §6 metrics.
- **Tests:** flush by size and time; idempotent re-flush; watermark invariant
  under drops; metrics emitted.
- **Risk:** elevated (realtime).

### E3-T3 — Durable replay fallback and seeding
- **Scope:** `backend/src/realtime/connection_store.rs`,
  `backend/src/realtime/websocket_actor.rs`,
  `backend/src/api/v4/websocket/connection.rs`.
- **Deliverable:** `resume_or_create` memory → durable → resync; seed at
  `max(assigned_seq, requested_seq) + 1`; prefix-only gap check; batched replay.
- **Tests:** memory hit; durable hit; expired session; wrong user; gap; seeding
  never reuses a seq; replay races compaction.
- **Risk:** elevated. Depends on T1, T2.

### E3-T4 — `resync_required` contract and client handling
- **Scope:** `backend/src/realtime/websocket_actor.rs`,
  `backend/src/api/v4/websocket/connection.rs`, frontend WS composable.
- **Deliverable:** all reasons from the contract; additive payload; client
  snapshot refresh path.
- **Tests:** each reason emitted in its scenario; unknown reason handled as
  resync; no duplicate snapshot storms.
- **Risk:** elevated (v4).

### E3-T5 — Compaction and retention job
- **Scope:** `backend/src/jobs/replay_retention.rs` (new),
  `backend/src/jobs/mod.rs`, `backend/src/bootstrap/workers.rs`.
- **Deliverable:** bounded batch deletion by `expires_at`; per-connection cap
  trimming oldest first; metrics; cancellation-aware.
- **Tests:** expired sessions deleted; cap trims prefix; live sessions
  untouched; job stops on shutdown.
- **Risk:** standard/elevated.

### E3-T6 — Fan-out scoping
- **Scope:** `backend/src/services/presence.rs` (new),
  `backend/src/repositories/team_repository.rs`,
  `backend/src/api/websocket_core.rs`, `backend/src/realtime/hub.rs`,
  presence/status emit sites, `backend/src/services/unreads.rs`.
- **Deliverable:** presence and status updates use the adopted shared-team
  audience: the subject plus every user sharing at least one team, carried in
  `WsBroadcast.user_ids`. An audience-lookup failure skips the update and never
  falls back to a global broadcast. Unread updates stay per-user and
  parser-consistent. Residual follow-up: status-driven `user_updated`
  (`api/preferences.rs`) and profile-update `user_updated` (`api/users.rs`) still
  broadcast globally with presence/status fields, which legacy `/api/ws` clients
  can observe until profile/presence visibility is decided.
- **Tests:** `presence_updates_are_scoped_to_shared_team_audience` (teammate
  receives, unrelated user does not); unread counts agree with the parser; load
  sanity (existing benchmark harness or a new micro-benchmark).
- **Risk:** elevated. May split if >300 lines.

### E3-T7 — Failure-injection test suite
- **Scope:** `backend/tests/realtime_failure_matrix.rs` (new), test helpers,
  existing E3 replay suites, CI job.
- **Deliverable:** every §7 matrix row automated, including Redis restart,
  writer flush failure, interior backpressure and slow client. Debug-only seams
  (`ACTOR_GATE_*`, `ClusterSubscriberControl`) make the failure timing
  deterministic without restarting shared services.
- **Tests:** [contract §7](../contracts/realtime-delivery.md#7-test-matrix-required)
  "Automated by" column names the covering test for each row.
- **Risk:** elevated (tests waived size limits up to 500 lines).

## Exit checklist

- [x] T1 schema
- [x] T2 writer/batcher/metrics
- [x] T3 replay fallback
- [x] T4 resync contract
- [x] T5 compaction
- [x] T6 fan-out scoping (T6a + T6b)
- [x] T7 failure-injection suite (T7a + T7b)
- [ ] P3 gate demonstrated; flag enabled after burn-in

**P3 exit gate:** T1–T7 are merged or in the final phase stack, and the
[contract §7 matrix](../contracts/realtime-delivery.md#7-test-matrix-required) is
fully automated. The gate itself is demonstrated by burn-in, not by the
checklist: keep `REALTIME_REPLAY_ENABLED` at its default `false` (contract §5),
enable it in staging, watch the §6 metrics and alerts, and only then flip the
default.
