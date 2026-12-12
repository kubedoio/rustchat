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
- `realtime_replay_durable_lag_events` (gauge)

Alerts:

- `resync_required` rate > 1% of reconnects for 10 min → page.
- `durable_lag_events` > 1000 for 5 min → warn.
- flush p99 > 1s for 10 min → warn.

## 7. Test matrix (required)

| Test | Expected |
|---|---|
| reconnect inside memory TTL | exact replay, no resync |
| reconnect after memory loss, inside durable retention | exact replay from DB |
| disconnect past retention | `resync_required(session_expired)` |
| node kill with unflushed tail | `resync_required(durable_watermark_behind)` |
| Redis restart | flushed events replay; no silent gap |
| compaction trims needed prefix | `resync_required(durable_gap_truncated)` |
| backpressure drops an interior unflushed range (flush 1-10, drop 11-64, persist 65-128) | reconnect at 10 -> `resync_required(durable_gap_truncated)`; never replays 65-128 |
| duplicate flush | one row per `(connection_id, seq)` |
| sequence seeding | never reuses a persisted seq |
| slow client | `resync_required(queue_full)`, socket stays usable |
| replay races compaction | aborts with resync, never returns a hole |

## 8. Non-goals

- Exactly-once delivery to clients (duplicates are allowed; dedupe client-side).
- Cross-connection total ordering.
- Synchronous durability on every event (bounded tail is accepted and signalled).
- Re-filtering replayed events by current membership (deferred; see ADR-009).
