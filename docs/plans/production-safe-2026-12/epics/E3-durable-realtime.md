# Epic E3 — Durable Realtime Delivery

**Goal:** no silent event loss across reconnects, restarts or node failures.
**Depends on:** E1 (WS mapping), E2 (WS revocation registry).
**Exit gate:** P3.
**Decision record:** [ADR-009](../../../adr/ADR-009-durable-realtime-delivery-and-replay.md).
**Contract:** [realtime-delivery](../contracts/realtime-delivery.md).
**Adopted design:** `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` §3.
**Target:** 7 weeks.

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
- **Scope:** `backend/src/api/websocket_core.rs`,
  `backend/src/realtime/hub.rs`, `backend/src/services/unreads.rs`.
- **Deliverable:** presence and unread updates scoped to interested users and
  channels instead of global broadcast; parser-consistent mention counting.
- **Tests:** presence not sent to unrelated users; unread counts agree with
  parser; load sanity (existing benchmark harness or a new micro-benchmark).
- **Risk:** elevated. May split if >300 lines.

### E3-T7 — Failure-injection test suite
- **Scope:** `backend/tests/` (new realtime durability tests), CI job.
- **Deliverable:** the §7 matrix automated: reconnect, memory loss, node kill,
  Redis restart, compaction gap, duplicate flush, slow client.
- **Tests:** as specified.
- **Risk:** elevated (tests waived size limits up to 500 lines).

## Exit checklist

- [ ] T1 schema
- [ ] T2 writer/batcher/metrics
- [ ] T3 replay fallback
- [ ] T4 resync contract
- [ ] T5 compaction
- [ ] T6 fan-out scoping
- [ ] T7 failure-injection suite
- [ ] P3 gate demonstrated; flag enabled after burn-in
