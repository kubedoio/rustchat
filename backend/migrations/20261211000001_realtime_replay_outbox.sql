-- E3-T1: durable realtime replay outbox (expand-only).
--
-- Adds the PostgreSQL-backed shadow of the per-connection realtime stream
-- described by ADR-009 and docs/plans/2026-09-29-tier3-durable-realtime-replay-design.md.
-- These tables are inert while `REALTIME_REPLAY_ENABLED=false`; the in-memory
-- ring buffer remains the hot path.
--
-- Nothing here changes an existing table, so the migration is additive and safe
-- to apply to an existing database. Migrations are irreversible: rollback is
-- flag-off + code revert, not a schema revert.

CREATE TABLE IF NOT EXISTS realtime_connection_sessions (
    -- Same UUIDs the server already mints for v4 websocket connections.
    connection_id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    -- Node that owns the socket (observability; sticky sessions expected).
    node_id VARCHAR(255),
    -- Highest sequence ever assigned by the in-memory counter, including rows
    -- not yet flushed or dropped by backpressure.
    assigned_seq BIGINT NOT NULL DEFAULT 0,
    -- Highest sequence durably persisted for this connection.
    durable_seq BIGINT NOT NULL DEFAULT 0,
    -- ADR-009 amendment 3 replay gap marker. `0` means no gap. Otherwise this
    -- is the lowest sequence (>= 1) of the contiguous run stored ABOVE a
    -- backpressure hole: `durable_seq` only advances through a contiguous
    -- prefix, so rows above a hole must not look like a continuation. Any
    -- `requested_seq` below the first contiguously replayable sequence forces
    -- `resync_required(durable_gap_truncated)`.
    gap_floor BIGINT NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_activity_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Retention deadline; compaction deletes sessions past this (cascades
    -- events).
    expires_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT realtime_connection_sessions_assigned_ge_durable
        CHECK (assigned_seq >= durable_seq),
    CONSTRAINT realtime_connection_sessions_gap_floor_non_negative
        CHECK (gap_floor >= 0)
);

CREATE TABLE IF NOT EXISTS realtime_connection_events (
    connection_id UUID NOT NULL
        REFERENCES realtime_connection_sessions(connection_id) ON DELETE CASCADE,
    -- Per-connection sequence number, assigned at fan-out time. Never reused.
    seq BIGINT NOT NULL,
    -- Mattermost event name ('posted', 'post_edited', ...).
    event VARCHAR(128) NOT NULL,
    -- Replay payload: {"event","data","broadcast"} with the same values the
    -- in-memory ring buffer stores. JSONB is semantically identical, not
    -- byte-identical, to the original frame.
    payload JSONB NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Orders replay scans and makes re-flushes idempotent via
    -- `ON CONFLICT DO NOTHING`; no separate (connection_id, seq) index needed.
    PRIMARY KEY (connection_id, seq)
);

-- Compaction scan: expired sessions.
CREATE INDEX IF NOT EXISTS idx_realtime_sessions_expiry
    ON realtime_connection_sessions (expires_at);

COMMENT ON TABLE realtime_connection_sessions IS
    'Durable replay session state (per v4 websocket connection); shadow of the in-memory store.';
COMMENT ON TABLE realtime_connection_events IS
    'Durable replay events for a connection; prefix-only deletion keeps the stream contiguous.';
COMMENT ON COLUMN realtime_connection_sessions.gap_floor IS
    'ADR-009 replay gap marker: 0 = no gap, otherwise the lowest seq of the contiguous run above a hole.';
COMMENT ON COLUMN realtime_connection_sessions.assigned_seq IS
    'Highest assigned seq, including unflushed/dropped rows; invariant assigned_seq >= durable_seq.';
