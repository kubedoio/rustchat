# Epic E3 — Durable Realtime Delivery

**Goal:** no silent event loss across reconnects, restarts or node failures.
**Depends on:** E1 (WS mapping), E2 (WS revocation registry).
**Exit gate:** P3.
**Decision record:** [ADR-009](../../../adr/ADR-009-durable-realtime-delivery-and-replay.md).
**Contract:** [realtime-delivery](../contracts/realtime-delivery.md).
**Adopted design:** `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` §3.
**Target:** 7 weeks.

## Status (2026-12-15)

**In progress — issue [#416](https://github.com/kubedoio/rustchat/issues/416) remains open.**

T1–T7 are merged. P3 remains open pending the 24-hour staging burn-in with
`REALTIME_REPLAY_ENABLED=true` on the `v0.6.1` baseline, covering reconnect,
restart, Redis-outage, node-kill and forced-gap scenarios plus the replay
metrics/alerts. The flag stays off by default until that evidence exists.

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
