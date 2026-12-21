# Contract: Realtime Delivery

Implements [ADR-009](../../../adr/ADR-009-durable-realtime-delivery-and-replay.md)
and adopts `docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md` §3.

## 1. Guarantees

| Scenario | Guarantee |
|---|---|
| Client connected, healthy socket | Live delivery, best effort; slow clients get `resync_required(queue_full)` |
| Reconnect within memory TTL | Replay from the in-memory ring, ordered by `seq` |
| Reconnect after memory loss, within durable retention | Replay from durable state, ordered by `seq` |
| Reconnect after durable retention / with a gap | **Explicit** `resync_required(reason)`; never a truncated stream |
| Reconnect routed to a different node than the session's last writer | New connection id + `resync_required(durable_watermark_behind)` (sticky replay ownership) |
| Reconnect on a process with no durable node identity | New connection id + `resync_required(durable_watermark_behind)` (fail closed: ownership cannot be proven) |
| Node crash with unflushed tail | `resync_required(durable_watermark_behind)` |
| Redis restart | No loss of durably flushed events; live fan-out may briefly degrade |
| Duplicate delivery | Possible on replay; clients deduplicate by `(channel_id, post id)` |

**Hard rule:** there is no code path that silently skips an event the client was
entitled to and continues as if the stream were complete. Either the event is
delivered/replayed, or `resync_required` is sent.

## 2. Sequence contract

- One monotonic counter per connection, assigned at fan-out time under one
  atomic; never re-assigned.
- `assigned_seq` is the highest assigned; `durable_seq` is the highest durably
  persisted. Invariant: `assigned_seq >= durable_seq`.
- Seeding on rebuild: `max(assigned_seq, client_requested_seq) + 1`.
- Deletions are prefix-only (oldest first) for the **replayable** stream.
  Interior gaps are forbidden, not merely unexpected; this applies to
  compaction, retention trimming and backpressure alike.
- Backpressure never advances `durable_seq` across a hole. A dropped unflushed
  range persists a replay gap marker (`gap_floor`, the lowest sequence of the
  remaining contiguous run) — or drops the whole unflushed tail and records the
  loss — so any `requested_seq` below the first contiguously replayable sequence
  forces `resync_required(durable_gap_truncated)`. Rows above a hole are never
  presented as a contiguous continuation of rows below it.
- Cross-connection ordering is not claimed.

## 3. Persistence

Two tables exactly as specified in the adopted design:

- `realtime_connection_sessions(connection_id PK, user_id, node_id,
  assigned_seq, durable_seq, created_at, last_activity_at, expires_at)`
- `realtime_connection_events(connection_id, seq, event, payload JSONB,
  created_at, PRIMARY KEY(connection_id, seq))`

Write path: shared per-process batcher; flush every 250 ms or 128 rows
(configurable); one multi-row `INSERT ... ON CONFLICT DO NOTHING` per flush;
advance both watermarks in the same transaction. Backpressure drops only
unflushed rows and may advance `assigned_seq`, but must never advance
`durable_seq` across a hole. When a drop creates a discontinuity the writer
persists a replay gap marker (`gap_floor`) — or drops the entire unflushed tail
and records the loss — so replay can distinguish "continue from here" from "a
gap exists". A `requested_seq` below the first contiguously replayable sequence
is rejected with `resync_required(durable_gap_truncated)`; later rows above the
hole are never replayed as if contiguous with the prefix.

## 4. `resync_required` contract

Existing shape, extended additively:

```json
{
  "event": "resync_required",
  "data": {
    "reason": "hub_lagged",
    "connection_id": "…",
    "last_seq": 42
  }
}
```

`reason` and the event type are unchanged; clients must ignore fields they do
not know. `connection_id` identifies the stream that must be reset and
`last_seq` (optional) is the highest sequence the server can account for.

Queue-full resync: a live send that finds the per-connection command queue
saturated queues one `resync_required(queue_full)` on the separate actor event
channel. If that channel is also full, a resync is already pending; the
duplicate is dropped rather than spinning. The connection loop delivers that
notice by waiting up to 30 s for command-queue capacity (`send_resync`) instead
of re-entering the non-blocking send path, which would enqueue a new resync on
every failed attempt.

Reasons:

| Reason | Meaning | Client action |
|---|---|---|
| `hub_lagged` | Node fan-out receiver fell behind | Resync snapshot |
| `queue_full` | Per-connection actor queue saturated | Resync snapshot |
| `durable_watermark_behind` | Unflushed tail lost; requested seq cannot be satisfied | Resync snapshot |
| `durable_gap_truncated` | Compaction or backpressure removed rows still needed (a hole exists below the requested sequence) | Resync snapshot |
| `session_expired` | Replay state expired | Resync snapshot |

Clients must treat any unknown reason as "resync snapshot". The event is
additive data; its type does not change.

## 5. Configuration

| Key | Default | Notes |
|---|---|---|
| `REALTIME_REPLAY_ENABLED` | `false` | flip after burn-in |
| `REALTIME_REPLAY_RETENTION_HOURS` | `24` | compaction cutoff |
| `REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION` | `10000` | cap |
| `REALTIME_REPLAY_FLUSH_INTERVAL_MS` | `250` | max non-durable tail |
| `REALTIME_REPLAY_FLUSH_BATCH` | `128` | rows per flush |

## 6. Observability

Metrics (Prometheus):

- `realtime_replay_flush_duration_seconds` (histogram)
- `realtime_replay_queue_depth` (gauge)
- `realtime_replay_dropped_tail_total` (counter)
- `realtime_replay_resync_required_total{reason}` (counter)
- `realtime_replay_resume_attempts_total` (counter): authenticated,
  session-valid WebSocket reconnects with a normalized non-empty
  `connection_id` that reach replay resumption.
- `realtime_replay_resume_resync_required_total{reason}` (counter): the
  subset of replay-resume attempts where a pre-hello `resync_required` is
  accepted by the connection actor's outbound queue. This does not measure
  socket-write completion. Live `queue_full` and `hub_lagged` resyncs are
  excluded.
- `realtime_replay_durable_lag_events` (gauge)

Alerts:

- Replay-resume resyncs divided by replay-resume attempts over a rolling
  10-minute window > 1% continuously for 10 minutes → page.
- `durable_lag_events` > 1000 for 5 min → warn.
- flush p99 > 1s for 10 min → warn.

## 7. Test matrix (required)

Rows marked **debug-only** rely on seams compiled only with
`#[cfg(debug_assertions)]` (`ACTOR_GATE_*` and the debug-only
`ClusterSubscriberControl` accessor); release builds expose no usable test-only
control.

| Test | Expected | Suite | Automated by |
|---|---|---|---|
| reconnect inside memory TTL | exact replay, no resync | `resume` | `contiguous_memory_resume_replays_exactly` |
| reconnect after memory loss, inside durable retention | exact replay from DB | `resume` | `durable_exact_replay_keeps_connection_id_and_seeds_above_assigned`, `memory_gap_falls_back_to_durable_when_durable_covers_the_head` |
| disconnect past retention | `resync_required(session_expired)` | `resume`, `retention` | `expired_session_resyncs_session_expired`, `retention_deletes_expired_sessions_and_trims_over_cap_connections` |
| node kill with unflushed tail | `resync_required(durable_watermark_behind)` | `failure`, `resume`, `writer` | `restarted_writer_with_unflushed_tail_resyncs_at_the_durable_watermark`, `lost_durable_tail_resyncs_durable_watermark_behind`, `unflushed_writer_floor_above_the_session_resyncs`, `abandoned_dirty_floor_persists_its_head_then_is_reaped` |
| writer flush failure | assigned floor retained; durable watermarks stay at the last successful flush; lost tail counted | `failure` | `writer_flush_failure_retains_assigned_floor_and_records_dropped_tail` |
| Redis restart | flushed events replay; no silent gap | `failure` (**debug-only**) | `redis_subscriber_resubscribes_after_forced_disconnect_and_delivers` |
| compaction trims needed prefix | `resync_required(durable_gap_truncated)` | `resume`, `store`, `retention` | `compaction_gap_resyncs_and_never_replays_rows_above_the_hole`, `trim_connection_events_deletes_oldest_first`, `trim_connection_events_with_holes_keeps_exact_cap`, `retention_deletes_expired_sessions_and_trims_over_cap_connections` |
| backpressure drops an interior unflushed range (flush 1-10, drop 11-64, persist 65-128) | reconnect at 10 -> `resync_required(durable_gap_truncated)`; never replays 65-128 | `failure`, `store`, `unit` | `interior_backpressure_gap_resume_resyncs_instead_of_truncating`, `backpressure_gap_keeps_durable_behind_and_old_rows_readable`, `adr_backpressure_example_never_advances_across_the_hole` |
| duplicate flush | one row per `(connection_id, seq)` | `failure`, `store` | `duplicate_writer_flush_keeps_one_row_per_connection_sequence`, `flush_persists_events_and_duplicate_flush_is_idempotent` |
| sequence seeding | never reuses a persisted seq | `resume` | `seeding_never_reuses_a_persisted_sequence`, `restart_at_the_assigned_head_replays_nothing_and_seeds_the_next_seq`, `durable_exact_replay_keeps_connection_id_and_seeds_above_assigned` |
| slow client | at least one `resync_required(queue_full)`; socket stays usable (exact-once coalescing is unit-tested) | `failure` (**debug-only**), `unit` | `slow_client_queue_saturation_emits_queue_full_and_socket_remains_usable`, `queue_full_resync_is_coalesced_on_the_control_channel` |
| replay races compaction | contiguous replay or explicit resync; never returns a hole | `failure`, `resume` | `replay_racing_compaction_never_returns_a_hole`, `replay_held_against_uncommitted_compaction_stays_consistent_then_resyncs`, `compaction_gap_resyncs_and_never_replays_rows_above_the_hole`, `durable_rows_short_of_the_assigned_head_resync`, `replay_longer_than_the_fetch_cap_resyncs_instead_of_truncating` |

**Suite map:** `resume` = `backend/tests/realtime_replay_resume.rs`;
`store` = `backend/tests/realtime_replay_store.rs`; `writer` =
`backend/tests/realtime_replay_writer.rs`; `retention` =
`backend/tests/realtime_replay_retention.rs`; `failure` =
`backend/tests/realtime_failure_matrix.rs` (helpers in
`backend/tests/failure_matrix_support/`); `unit` = in-crate `#[cfg(test)]`
tests in `backend/src/realtime/`.

**Redis restart:** the test forces a pub/sub disconnect through the production
reconnect path and asserts delivery after resubscription. Flushed-event replay
itself is the durable-rows path exercised by the memory-loss row.

**Slow client:** the integration test asserts at least one
`resync_required(queue_full)` and that the same socket still delivers a later
event. Exact-once coalescing is a control-channel property unit-tested by
`queue_full_resync_is_coalesced_on_the_control_channel`.

**Race row:** `RealtimeReplayStore::load_session_with_rows` reads the session
and rows in one `REPEATABLE READ` snapshot and rejects a `LIMIT`-ed prefix via
`has_more`. The sequential tests assert the observable endpoint after a trim;
the race suite additionally starts replay and prefix compaction on a shared
barrier and joins both, and holds a real prefix deletion uncommitted during the
replay snapshot. All of them assert the universal invariant: a replay is either
contiguous from the requested sequence or an explicit `durable_gap_truncated`
resync, never a hole.

**Determinism:** node kill and Redis restart are simulated in-process (fresh
writer, forced subscriber disconnect, closed writer pool) instead of restarting
shared services.

## 8. Non-goals

- Exactly-once delivery to clients (duplicates are allowed; dedupe client-side).
- Cross-connection total ordering.
- Synchronous durability on every event (bounded tail is accepted and signalled).
- Re-filtering replayed events by current membership (deferred; see ADR-009).
