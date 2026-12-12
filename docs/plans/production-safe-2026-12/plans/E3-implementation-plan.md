# E3 implementation plan — durable realtime delivery

**Status:** implementation plan
**Date:** 2026-12-11
**ADR:** [ADR-009](../../../adr/ADR-009-durable-realtime-delivery-and-replay.md)
**Contract:** [realtime-delivery](../contracts/realtime-delivery.md)
**Epic:** [E3](../epics/E3-durable-realtime.md)

This plan turns ADR-009 and the adopted `2026-09-29-tier3-durable-realtime-replay-design.md`
into the slice stack we will implement. It follows the design's slicing plan
(§4) and keeps the feature flag default-off.

## Base and PR stack

E2-T6c (`#478`) is approved and changes the same actor/connection files. The
backend stack therefore starts from that branch and will be retargeted to
`main` once `#478` merges. PRs are stacked so each review shows only its slice.

| Order | Branch | Base | Scope |
|---|---|---|---|
| 1 | `prod-safe/E3/T1-replay-schema` | `prod-safe/E2/E2-T6c-ws-close-delivery` | migration + `replay_store` repository + repository tests |
| 2 | `prod-safe/E3/T2-replay-writer` | `prod-safe/E3/T1-replay-schema` | batcher, config, metrics, watermark logic + tests |
| 3 | `prod-safe/E3/T3-durable-fallback` | `prod-safe/E3/T2-replay-writer` | async `resume_or_create`, durable fallback, seeding + tests |
| 4 | `prod-safe/E3/T4-resync-contract` | `prod-safe/E3/T3-durable-fallback` | complete `resync_required` reasons, pre-hello emission, queue-full resync |
| 5 | `prod-safe/E3/T5-retention` | `prod-safe/E3/T4-resync-contract` | retention/compaction worker + tests |
| 6 | `prod-safe/E3/T7-failure-tests` | `prod-safe/E3/T5-retention` | failure-injection test suite + docs |
| 7 | `prod-safe/E3/T4-frontend-resync` | `main` | frontend `resync_required` handling + tests |

E3-T6 (fan-out scoping) is intentionally **not** in this stack. It is a
performance/scoping change, not a prerequisite for the P3 durability guarantee,
and it touches the global broadcast paths broadly. It should be its own
follow-up with a benchmark. This is recorded rather than silently skipped.

## Slice 1 — schema + repository

Migration `backend/migrations/20261211000001_realtime_replay_outbox.sql`:

- `realtime_connection_sessions`:
  `connection_id UUID PK`, `user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE`,
  `node_id VARCHAR(255)`, `assigned_seq BIGINT NOT NULL DEFAULT 0`,
  `durable_seq BIGINT NOT NULL DEFAULT 0`, `gap_floor BIGINT NOT NULL DEFAULT 0`,
  `created_at`, `last_activity_at`, `expires_at TIMESTAMPTZ NOT NULL`.
  Checks: `assigned_seq >= durable_seq`, `gap_floor >= 0`.
- `realtime_connection_events`:
  `(connection_id, seq)` PK, `event VARCHAR(128)`, `payload JSONB`,
  `created_at`, FK cascade to sessions.
- Index on `realtime_connection_sessions(expires_at)`.

`gap_floor` is the ADR-009 amendment-3 replay gap marker: `0` means no gap;
otherwise it is the lowest sequence of the contiguous run above a backpressure
hole. It is needed because `durable_seq` only advances across a contiguous
prefix and rows above a hole must not look like a continuation.

`backend/src/realtime/replay_store.rs` owns all SQL:

- `RealtimeReplayStore::upsert_session`
- `load_session` (returns `Active`/`Expired`/`Missing` so `session_expired` is possible)
- `load_replay_rows(connection_id, after_seq, limit)` returning rows + `MIN(seq)`
- `flush_connection(group)` — one transaction: upsert session, `INSERT ... ON CONFLICT DO NOTHING`,
  advance watermarks, refresh `last_activity_at`/`expires_at`
- `touch_session`
- `delete_expired_sessions(limit)`
- `trim_connection_events(connection_id, max_events)`

Watermark advancement is a pure function (`advance_watermarks`) and is unit
tested. Prefix-only invariant: deletions are oldest-first only; rows above a
hole are never spliced onto the prefix.

## Slice 2 — writer, batcher, config, metrics

`backend/src/realtime/replay_writer.rs`:

- one per-process writer with a bounded `VecDeque` + `Notify`;
- `enqueue(connection_id, seq, payload)` is synchronous and non-blocking;
- when full, drop the oldest queued event and increment the dropped-tail metric;
  the missing sequence becomes `gap_floor` on the next successful flush;
- flush on `flush_interval_ms` (250 default) or `flush_batch` (128 default);
- group rows by connection, call `flush_connection` per group;
- on flush error, log, count the batch as dropped, and never advance
  `durable_seq` over the lost range;
- drain on shutdown with a bounded timeout.

`RealtimeReplayConfig` is added to `Config` with the five contract keys plus
internal defaults. Explicit env overrides accept both `REALTIME_REPLAY_*` and
`RUSTCHAT_REALTIME_REPLAY_*`. Default `enabled = false`.

Metrics (contract names):

- `realtime_replay_flush_duration_seconds`
- `realtime_replay_queue_depth`
- `realtime_replay_dropped_tail_total`
- `realtime_replay_resync_required_total{reason}`
- `realtime_replay_durable_lag_events`

## Slice 3 — durable fallback

`ConnectionStore` keeps its in-memory hot path and gains:

- `ConnectionStore::with_replay(shutdown, ReplayContext)`; `new()` stays
  in-memory for tests and flag-off;
- async `resume_or_create` returning `ResumeOutcome { state, is_resumed,
  missed, resync, source }`;
- resolution order: memory hit → durable hit → explicit resync → fresh;
- seeding: `max(assigned_seq, requested_seq) + 1` (mandatory `+1`);
- gap check: `requested_seq + 1 < effective_floor` where `effective_floor` is
  `gap_floor` when set, otherwise `MIN(seq)`; `requested_seq > assigned_seq`,
  `durable_seq < requested_seq` with no gap, or an unserviceable tail yields
  `durable_watermark_behind`;
- durable sessions preserve the same `connection_id` and verify `user_id`;
- the session watermark and replay rows are read from one `REPEATABLE READ`
  snapshot, and the fetch requests `limit + 1` so a capped prefix becomes
  `durable_gap_truncated` instead of a silently truncated replay;
- the writer keeps a process-local assigned floor per connection; a floor
  above the session snapshot forces `durable_watermark_behind` (events are
  queued/in flight and the snapshot cannot describe them), and the floor is
  also included in `max(...) + 1` seeding;
- dirty floors are flushed even when the event queue is empty (including a
  final bounded shutdown attempt); `forget_connection` only drops clean
  floors and marks dirty ones abandoned until a successful flush persists
  them;
- sequence assignment and the resume swap share a per-connection assign lock,
  and `queue_message` re-checks that its state is still installed, so no
  enqueue can land between the seed sample and the replacement;
- a session last written by a different node is not resumed in place: its
  process-local assignments are invisible here, so the client gets a fresh
  connection id and `resync_required(durable_watermark_behind)`; the same
  fail-closed result applies when this process has no durable node identity;
- resumes for one connection id are serialized by striping, so two reconnect
  attempts cannot snapshot and replace the same state; a resume whose old
  state was removed while it waited resyncs instead of installing over it;
- hub events are dropped (never sent seq-less) when `queue_message` reports
  that the target state was replaced;
- a stored row run that stops short of `assigned_seq` (lost/unflushed tail) is
  unserviceable and yields `durable_watermark_behind`;
- replayed rows are not re-buffered into the ring buffer;
- `queue_message` shadows every sequenced payload into the writer;
- flag-off keeps the in-memory fast path, but a ring that cannot bridge the
  requested sequence now returns `resync_required(replay_window_exceeded)`
  instead of replaying a truncated stream; this is an intentional,
  compatibility-reviewed safety change for both modes;
- resume-failure resync is emitted **before** `hello` with the minimal additive
  payload `{ reason, connection_id, last_seq? }` and
  `realtime_replay_resync_required_total{reason}` is incremented per emission;
- replay is awaited and bounded so a stream longer than the actor command
  buffer is never silently truncated (it closes with `TRY_AGAIN_LATER` on
  timeout instead).

`WebSocketActor::new` becomes async and returns `ActorStartup` carrying the
resync notice and missed messages to `run_connection`.

## Slice 4 — `resync_required` contract

- Reasons: `hub_lagged`, `queue_full`, `durable_watermark_behind`,
  `durable_gap_truncated`, `session_expired`, plus `replay_window_exceeded`
  for the existing in-memory ring overflow (additive; unknown reasons already
  mean "resync").
- Unify the payload shape across the remaining paths (`hub_lagged` and
  `queue_full` still emit the legacy `{ reason }`-only body today) and add the
  missing metrics for the hub/queue emission paths.
- Port the queue-full `notify_queue_full` / `send_resync` behavior from the
  superseded T6b2 branch: a full actor command queue must ask the client to
  reconcile instead of silently dropping the event.
- Every emission (pre-hello and inline) increments
  `realtime_replay_resync_required_total{reason}`.

Slice 3 already ships pre-hello emission for failed resumes, the minimal
`{ reason, connection_id, last_seq? }` payload, and per-reason metrics for that
path; slice 4 owns payload unification, hub/queue-path metrics, and queue-full
resync.

## Slice 5 — retention

`backend/src/jobs/realtime_replay_retention.rs`, modelled on
`jobs/retention.rs`:

- every 10 minutes, delete expired sessions in bounded batches (cascade events);
- trim each over-cap connection oldest-first to `max_events_per_connection`;
- cancellation-aware and bounded per run;
- metrics for pruned sessions/events.

Wired in `bootstrap/workers.rs` and `jobs/mod.rs`.

## Slice 6 — failure-injection tests + docs

Integration tests (Postgres-backed) cover the §7 matrix:

- reconnect inside memory TTL;
- reconnect after memory loss inside durable retention;
- expired session → `session_expired`;
- requested seq above assigned / lost tail → `durable_watermark_behind`;
- backpressure hole flush 1–10, drop 11–64, persist 65–128 → reconnect at 10
  gets `durable_gap_truncated` and never receives 65–128;
- duplicate flush idempotence;
- seeding never reuses a persisted seq;
- compaction race aborts with resync;
- retention job expiry/cap.

Unit tests cover the pure watermark/gap function, queue drop-oldest, and the
frontend resync handler. `docs/architecture/realtime.md` and the contract are
updated to describe the flag, retention and reasons.

## Validation ladder

Backend:

```bash
cd backend
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --lib
```

DB-backed suites require PostgreSQL/Redis/S3 and are exercised in CI. Frontend:

```bash
cd frontend
npm ci --ignore-scripts
npm run apply:dependency-patches
npm run test:unit -- --run
npm run build
```

## Out of scope

- synchronous durability on every event;
- exactly-once delivery;
- cross-connection ordering;
- replay re-filtering by current membership (ADR-009 decision 7);
- multi-node persist-before-broadcast (design slice 7);
- E3-T6 fan-out scoping (follow-up).
