# Realtime Architecture

RustChat's realtime layer is the WebSocket hub in `backend/src/realtime/`
together with the shared connection core in `backend/src/api/websocket_core.rs`.
This document describes the endpoints, wire formats, fan-out model, and client
connection-state behavior.

## Endpoints and wire formats

Two WebSocket endpoints share a common core (`api/websocket_core.rs`) but
present different wire formats:

| Endpoint | Clients | Wire format |
|---|---|---|
| `/api/v1/ws` | Internal clients and integration tests | Internal envelope (`type`, `event`, `data`, `channel_id`) |
| `/api/v4/websocket` | The native web app and Mattermost mobile/desktop clients | Mattermost framing (`event`, `data`, `broadcast`, `seq`) |

The shared core handles:

- Auth token normalization (header + `Sec-WebSocket-Protocol` fallback)
- Connection limit enforcement
- Default team/channel subscription bootstrap
- Presence lifecycle: `online` on connect, `offline` when the last connection for a user drops
- Shared commands: `subscribe_channel`, `unsubscribe_channel`, `typing`, `presence`, `ping`→`pong`

Channel subscription requires channel membership: `websocket_core.rs` verifies
`is_channel_member` before a subscribe is accepted, and the typing paths on
both v1 and v4 validate membership as well.

### v4-specific behavior

- Optional auth challenge exchange (`action=authentication_challenge`)
- Session resumption with `connection_id` and `sequence_number`
- Mattermost event name mapping: `posted`, `typing`, `post_edited`, `status_change`, etc.

## Event fan-out

```
Service writes event
  → realtime::hub
  → broadcast to subscribed local connections
  → Redis pub/sub → other backend instances → their hubs → their connections
```

1. A client sends a message (or a service emits an event) on Backend 1
2. Backend 1 persists to PostgreSQL
3. Backend 1 publishes the event to a Redis pub/sub channel
4. Every other backend instance receives the event from Redis
5. Each instance forwards the event to its locally connected, subscribed clients

This design allows horizontal scaling: add more backend instances behind a
load balancer, and Redis coordinates real-time delivery across all of them.
Sticky sessions are still recommended for WebSocket connections.

### Presence fan-out scoping

Presence and status changes use a shared-team audience instead of a global
broadcast. `broadcast_presence_to_audience` resolves the audience with
`TeamRepository::list_presence_audience` — the subject plus every user who
shares at least one team — and sets `WsBroadcast.user_ids`. The audience travels
in the envelope, so cluster fan-out applies the same filter on every node.

If the audience lookup fails, the update is skipped and logged; it is never
sent globally. A missed status update is recoverable from the status snapshot,
while a global leak is not.

This scoping is not yet absolute. The status-driven `user_updated` envelopes in
`api/preferences.rs` and the profile-update `user_updated` in `api/users.rs`
still broadcast globally, and their payload carries presence/status fields.
Mattermost v4 clients drop those envelopes when they lack a top-level `status`,
but the legacy `/api/ws` path forwards the original envelope when MM mapping
fails, so unrelated legacy clients can still observe presence-bearing profile
updates. This is a documented residual until profile/presence visibility is
decided; presence is not yet scoped system-wide.

### Durable replay and reconnect guarantees

With `REALTIME_REPLAY_ENABLED=true`, every sequenced payload is shadowed into
the durable replay outbox (`realtime_connection_sessions` /
`realtime_connection_events`) on a bounded, non-blocking writer. Reconnects
resolve in this order:

1. in-memory ring (inside the connection TTL);
2. durable rows (inside `REALTIME_REPLAY_RETENTION_HOURS`);
3. an explicit `resync_required` followed by a fresh stream.

The hard rule is that no path silently returns a truncated stream. If rows
needed below `requested_seq` were trimmed or a backpressure hole exists, the
client receives `resync_required(durable_gap_truncated)`; a lost/unflushed tail,
a client-ahead watermark, or a session last written by another node yields
`resync_required(durable_watermark_behind)`; an expired session yields
`resync_required(session_expired)`. The pre-hello event carries
`{ reason, connection_id, last_seq? }`; hub lag and a saturated per-connection
queue use the same additive body with `hub_lagged` / `queue_full`.

Cross-node replay ownership is sticky: a session written by a different node is
not resumed in place (that node's unflushed assignments are invisible here), so
the client gets a new connection id plus a resync instead of a possible sequence
reuse.

The writer flushes at `REALTIME_REPLAY_FLUSH_INTERVAL_MS` (default 250 ms) or
`REALTIME_REPLAY_FLUSH_BATCH` rows, retains the newest
`REALTIME_REPLAY_MAX_EVENTS_PER_CONNECTION` events per connection, and a
cancellation-aware retention job deletes expired sessions and trims over-cap
connections every ten minutes. Deletions are prefix-only; interior holes are
never created.

Without the flag, replay remains in-memory and best-effort. A ring that cannot
bridge the requested sequence now emits `resync_required(replay_window_exceeded)`
rather than replaying a partial stream.

Relevant metrics: `realtime_replay_flush_duration_seconds`,
`realtime_replay_queue_depth`, `realtime_replay_dropped_tail_total`,
`realtime_replay_resync_required_total{reason}`,
`realtime_replay_durable_lag_events`, `realtime_replay_sessions_pruned_total`,
and `realtime_replay_events_pruned_total`.

### Failure matrix

Every durability failure has an automated test. The authoritative row-to-test
mapping is the "Automated by" column of
[contract §7](../plans/production-safe-2026-12/contracts/realtime-delivery.md#7-test-matrix-required).
The failure-injection suite lives in `backend/tests/realtime_failure_matrix.rs`
with helpers in `backend/tests/failure_matrix_support/`, alongside the E3 replay
suites (`realtime_replay_resume.rs`, `realtime_replay_store.rs`,
`realtime_replay_writer.rs`, `realtime_replay_retention.rs`).

Two seams are debug-only: `ACTOR_GATE_*` parks a connection actor so its command
queue can be saturated deterministically, and `ClusterSubscriberControl` forces a
pub/sub disconnect through the production reconnect path. `ACTOR_GATE_*` is
compiled out of release builds, and the cluster control is only reachable through
a `#[cfg(debug_assertions)]` accessor, so a release build exposes no usable
test-only control. The tests still exercise production code paths; the seams only
make failure timing deterministic. Node kill and Redis restart are simulated
in-process (fresh writer, forced subscriber disconnect, closed writer pool)
rather than by restarting shared services.

## Client-side connection state management

The frontend implements progressive disconnection UX to handle network
interruptions gracefully:

| State | Duration | Visual | Behavior |
|-------|----------|--------|----------|
| `connected` | — | 🟢 Green dot | Normal operation |
| `reconnecting` | < 5s | 🟡 Yellow banner, 80% opacity | Auto-retry with backoff |
| `disconnected` | 5-30s | 🟠 Orange banner, 60% opacity | Manual retry option |
| `failed` | > 30s | 🔴 Full-screen modal | Explicit reconnect required |

State transitions:

```
CONNECTED → onClose → RECONNECTING (auto-retry, exponential backoff)
RECONNECTING → timeout 5s → DISCONNECTED (manual retry available)
DISCONNECTED → timeout 30s → FAILED (must reconnect or refresh)
```

On reconnect, the client resynchronizes missed messages and unread counts over
REST. See the user-facing behavior description in
[User Guide — Connection Status](../user/connection-status.md).

## Related paths

Changes to `backend/src/realtime/` are compatibility-sensitive (elevated risk
tier) because the v4 event contracts are part of the Mattermost compatibility
surface — see [Compatibility Scope](../compatibility-scope.md) and
`.governance/protected-paths.yml`.
