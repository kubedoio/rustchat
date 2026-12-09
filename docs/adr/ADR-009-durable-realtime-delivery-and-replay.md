# ADR-009: Durable Realtime Delivery and Replay

**Date:** 2026-12-08
**Status:** Accepted
**Acceptance:** Maintainer direction on 2026-12-08 ("proceed with Production-safe").
Adopts, with the amendments below, the design reviewed in
`docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` (rev 2).
**Risk tier:** architectural (storage/data model, WebSocket protocol contract)
**Related:** ADR-008 (session revocation and WS force-close), ADR-010
(capability advertisement), `backend/src/realtime/**` (elevated path)

## Context

Realtime replay today is process-local and bounded: the last 128 messages per
connection, retained for 5 minutes (`backend/src/realtime/connection_store.rs:20-25`).
Multi-node fan-out is Redis Pub/Sub with no persistence, acknowledgement or
catch-up (`backend/src/realtime/cluster_broadcast.rs:120-145,197-218`).

Verified failure modes:

- a server restart loses every connection's sequence counter and buffer;
- a node failure or Redis interruption drops events while unread counts diverge;
- a client reconnecting after the 5-minute window receives a truncated replay
  with no signal that events were lost.

Users forgive downtime; they do not forgive a chat product that silently eats
messages. This is a Production-safe blocker, not a scale-only concern.

## Options considered

1. **Keep in-memory replay, raise the limits.** Rejected: bounded memory per
   connection, still lost on restart, still silent on overflow.
2. **Persist every event transactionally with the message write.** Rejected as
   the general mechanism: realtime events are produced after commit, after hub
   fan-out, after per-connection permission filtering and after Mattermost
   mapping. Making capture transactional would require restructuring the whole
   fan-out path and would persist events for connections that never receive
   them.
3. **Durable asynchronous shadow of the per-connection stream (chosen).** Keep
   the in-memory ring buffer as the hot path and add a PostgreSQL-backed shadow
   written by bounded group-commit batches. On reconnect, resolve from memory,
   then durable state, then an explicit `resync_required`.
4. **External log/broker (Kafka/NATS) as the source of truth.** Rejected for
   this phase: adds an operational dependency and a second consistency domain;
   PostgreSQL already provides the durability, ordering and transactional
   guarantees required.

## Decision

Adopt `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` §3 as the
implementation contract, with these binding amendments:

1. **Guarantee is "no silent loss", not "zero loss on crash".** The durable
   shadow is asynchronous. Under normal operation the non-durable tail is bounded
   by the flush interval (default 250 ms / 128 events). If a node dies with an
   unflushed tail, replay must fail **explicitly** into `resync_required` with a
   precise reason; it must never return a truncated stream that looks complete.
2. **`assigned_seq >= durable_seq` is a hard invariant.** Rebuilding in-memory
   state seeds the sequence counter at
   `max(assigned_seq, client_requested_seq) + 1`.
3. **Prefix-only deletion is a hard invariant of the replayable stream, not
   just compaction.** Compaction, retention trimming and backpressure may delete
   only the oldest sequences first; an interior hole in the *replayable* stream
   is forbidden. Backpressure must never advance `durable_seq` across a hole.
   When unflushed rows are dropped, the writer must persist an explicit replay
   gap marker — a `gap_floor` equal to the lowest sequence of the remaining
   contiguous run, or an equivalent gap record — or drop the entire unflushed
   tail *and* record that loss. Any `requested_seq` below the first contiguously
   replayable sequence forces `resync_required(durable_gap_truncated)`, and rows
   persisted above a hole must never be spliced onto the pre-hole prefix and
   presented as a contiguous replay. The replay gap check depends on this and
   must be covered by tests.
4. **Redis Pub/Sub is never the source of truth.** It may wake subscribers and
   propagate live fan-out, but correctness comes from PostgreSQL plus in-memory
   state. A Redis restart must not lose events that were durably flushed.
5. **`resync_required` is a first-class contract.** Existing reasons
   (`hub_lagged`, `queue_full`) are retained; add `durable_watermark_behind`,
   `durable_gap_truncated` and `session_expired`. Clients must treat it as
   "discard local replay assumptions and resync from REST/snapshot".
6. **Retention defaults:** 24 hours, 10,000 events per connection, both
   configurable. Compaction runs as a bounded background job modelled on
   `backend/src/jobs/retention.rs`.
7. **Replay entitlement is as-sequenced for this phase.** A replayed event was
   filtered by the subscription state at fan-out time. Re-filtering by current
   membership is deferred until membership revocation lands; the trade-off is
   documented and tested.
8. **Feature-flagged rollout.** `REALTIME_REPLAY_ENABLED` defaults to `false`;
   enable after burn-in. The in-memory path remains available and correct for
   short disconnects.

### Schema and write path

The schema, write path, batching, backpressure policy and replay algorithm are
exactly as specified in the adopted design (§3.2–§3.4). Summary:

- `realtime_connection_sessions` — one row per connection with
  `assigned_seq`, `durable_seq`, `expires_at`.
- `realtime_connection_events` — `(connection_id, seq)` primary key, JSONB
  payload, `ON CONFLICT DO NOTHING` for idempotent re-flush.
- One shared per-process batcher; per-connection grouping at flush time.

## Consequences

- **Positive:** reconnects recover across restarts and nodes; overflow produces
  an explicit resync instead of silent truncation; unread divergence becomes
  detectable and recoverable.
- **Cost:** additional PostgreSQL writes proportional to delivered events;
  storage bounded by retention and the per-connection cap; a new compaction job;
  roughly one extra round trip per flush batch, not per event.
- **Operational:** new metrics (flush latency, queue depth, dropped-tail count,
  `resync_required` reasons) and alert thresholds; `resync_required` rate is a
  first-class health signal.
- **Protocol:** additive only. Sequence numbers, `hello`, `posted` and
  `resync_required` shapes remain Mattermost-compatible; new reasons are
  additive data, not a new event type.
- **Residual risk:** a crash within the flush window can lose the unflushed
  tail. This is surfaced, not hidden, and bounded. A future synchronous variant
  is possible but explicitly out of scope.

## Testing requirements

- Reconnect within TTL replays both memory-hit and durable-fallback paths.
- Node kill with an unflushed tail yields `resync_required(durable_watermark_behind)`.
- Redis restart does not lose durably flushed events.
- Compaction trimming the needed prefix yields `resync_required(durable_gap_truncated)`.
- Backpressure hole: flush 1-10, drop 11-64, persist 65-128; a reconnect at 10
  yields `resync_required(durable_gap_truncated)` and never replays 65-128.
- Duplicate flush is idempotent; `(connection_id, seq)` cannot duplicate.
- Sequence-counter seeding never reuses a persisted sequence.
- Long replays that race compaction abort cleanly rather than returning a gap.
