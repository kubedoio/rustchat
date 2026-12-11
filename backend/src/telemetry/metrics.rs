//! Prometheus metrics for rustchat
//!
//! Provides metrics for monitoring system health, performance,
//! and business-critical operations.

use prometheus::{
    register_counter, register_gauge, register_gauge_vec, register_histogram, register_int_counter,
    register_int_counter_vec, register_int_gauge, Counter, Gauge, Histogram, IntCounter,
    IntCounterVec, IntGauge,
};
use std::sync::LazyLock;
use std::time::Instant;

// ==================== HTTP Metrics ====================

/// HTTP request counter by method, path, and status
pub static HTTP_REQUESTS_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_http_requests_total",
        "Total HTTP requests",
        &["method", "path", "status"]
    )
    .expect("metric can be created")
});

/// HTTP request duration histogram
pub static HTTP_REQUEST_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_http_request_duration_seconds",
        "HTTP request duration in seconds",
        vec![0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0]
    )
    .expect("metric can be created")
});

/// Active HTTP connections
pub static HTTP_ACTIVE_CONNECTIONS: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "rustchat_http_active_connections",
        "Number of active HTTP connections"
    )
    .expect("metric can be created")
});

// ==================== WebSocket Metrics ====================

/// WebSocket connections total
pub static WS_CONNECTIONS_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!(
        "rustchat_websocket_connections_total",
        "Total WebSocket connections established"
    )
    .expect("metric can be created")
});

/// Active WebSocket connections
pub static WS_ACTIVE_CONNECTIONS: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "rustchat_websocket_active_connections",
        "Number of active WebSocket connections"
    )
    .expect("metric can be created")
});

/// WebSocket connections by user
pub static WS_CONNECTIONS_BY_USER: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "rustchat_websocket_connections_by_user",
        "Number of users with active WebSocket connections"
    )
    .expect("metric can be created")
});

/// WebSocket messages sent/received
pub static WS_MESSAGES_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_websocket_messages_total",
        "Total WebSocket messages",
        &["direction", "event_type"]
    )
    .expect("metric can be created")
});

/// WebSocket dropped/lagged message counter
pub static WS_DROPPED_MESSAGES_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_websocket_dropped_messages_total",
        "Total dropped websocket messages",
        &["reason"]
    )
    .expect("metric can be created")
});

/// Best-effort identity lookups that failed while building `posted` events.
///
/// Missing records are expected and do not increment this counter; only real
/// database errors do.
pub static POSTED_IDENTITY_LOOKUP_FAILURES_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_posted_identity_lookup_failures_total",
        "Failed database lookups while enriching posted events",
        &["field"]
    )
    .expect("metric can be created")
});

/// WebSocket broadcast duration
pub static WS_BROADCAST_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_websocket_broadcast_duration_seconds",
        "WebSocket broadcast duration",
        vec![0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1]
    )
    .expect("metric can be created")
});

// ==================== Database Metrics ====================

/// Database query duration
pub static DB_QUERY_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_db_query_duration_seconds",
        "Database query duration",
        vec![0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0]
    )
    .expect("metric can be created")
});

/// Database connections in use
pub static DB_CONNECTIONS_ACTIVE: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "rustchat_db_connections_active",
        "Number of active database connections"
    )
    .expect("metric can be created")
});

/// Database connection pool saturation
pub static DB_POOL_SATURATION: LazyLock<Gauge> = LazyLock::new(|| {
    register_gauge!(
        "rustchat_db_pool_saturation_ratio",
        "Database pool saturation (0-1)"
    )
    .expect("metric can be created")
});

// ==================== Redis Metrics ====================

/// Redis operation duration
pub static REDIS_OP_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_redis_operation_duration_seconds",
        "Redis operation duration",
        vec![0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05]
    )
    .expect("metric can be created")
});

/// Redis connection errors
pub static REDIS_ERRORS_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!(
        "rustchat_redis_errors_total",
        "Total Redis connection errors"
    )
    .expect("metric can be created")
});

// ==================== Authentication Metrics ====================

/// Authentication attempts
pub static AUTH_ATTEMPTS_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_auth_attempts_total",
        "Total authentication attempts",
        &["method", "result"]
    )
    .expect("metric can be created")
});

/// Rate limit hits
pub static RATE_LIMIT_HITS_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_rate_limit_hits_total",
        "Total rate limit hits",
        &["endpoint", "limit_type"]
    )
    .expect("metric can be created")
});

// ==================== Business Metrics ====================

/// Messages sent
pub static MESSAGES_SENT_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!("rustchat_messages_sent_total", "Total messages sent")
        .expect("metric can be created")
});

/// Files uploaded
pub static FILES_UPLOADED_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!("rustchat_files_uploaded_total", "Total files uploaded")
        .expect("metric can be created")
});

/// Active users (guage)
pub static ACTIVE_USERS: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!("rustchat_active_users", "Number of active users")
        .expect("metric can be created")
});

// ==================== Circuit Breaker Metrics ====================

/// Circuit breaker state changes
pub static CIRCUIT_BREAKER_STATE: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_circuit_breaker_state_changes_total",
        "Circuit breaker state changes",
        &["service", "state"]
    )
    .expect("metric can be created")
});

/// Circuit breaker failures
pub static CIRCUIT_BREAKER_FAILURES: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_circuit_breaker_failures_total",
        "Circuit breaker recorded failures",
        &["service"]
    )
    .expect("metric can be created")
});

// ==================== RAG / Knowledge Base Metrics ====================

/// Document indexing duration
pub static RAG_INDEXING_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_rag_indexing_duration_seconds",
        "Time spent indexing a document",
        vec![0.1, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0]
    )
    .expect("metric can be created")
});

/// Total documents indexed
pub static RAG_INDEXING_DOCUMENTS_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!(
        "rustchat_rag_indexing_documents_total",
        "Total documents indexed"
    )
    .expect("metric can be created")
});

/// Total chunks indexed
pub static RAG_INDEXING_CHUNKS_TOTAL: LazyLock<Counter> = LazyLock::new(|| {
    register_counter!("rustchat_rag_indexing_chunks_total", "Total chunks indexed")
        .expect("metric can be created")
});

/// RAG semantic search duration
pub static RAG_SEARCH_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "rustchat_rag_search_duration_seconds",
        "Time spent on semantic search",
        vec![0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0]
    )
    .expect("metric can be created")
});

// ==================== Realtime Replay Metrics ====================
// Names come from the E3 realtime-delivery contract (§6) and are deliberately
// not prefixed with `rustchat_` so dashboards can use the contract names
// verbatim. No user/connection labels: cardinality stays bounded.

/// Time spent flushing one durable replay batch.
pub static REALTIME_REPLAY_FLUSH_DURATION: LazyLock<Histogram> = LazyLock::new(|| {
    register_histogram!(
        "realtime_replay_flush_duration_seconds",
        "Durable realtime replay flush duration in seconds",
        vec![0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0]
    )
    .expect("metric can be created")
});

/// Events waiting in the per-process replay writer queue.
pub static REALTIME_REPLAY_QUEUE_DEPTH: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "realtime_replay_queue_depth",
        "Events queued for durable realtime replay"
    )
    .expect("metric can be created")
});

/// Unflushed events dropped by backpressure or a failed flush.
pub static REALTIME_REPLAY_DROPPED_TAIL: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "realtime_replay_dropped_tail_total",
        "Unflushed realtime replay events dropped"
    )
    .expect("metric can be created")
});

/// `resync_required` emissions by reason.
pub static REALTIME_REPLAY_RESYNC_REQUIRED: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "realtime_replay_resync_required_total",
        "Realtime resync_required events by reason",
        &["reason"]
    )
    .expect("metric can be created")
});

/// Assigned-but-not-yet-durable events after the last successful flush.
pub static REALTIME_REPLAY_DURABLE_LAG: LazyLock<IntGauge> = LazyLock::new(|| {
    register_int_gauge!(
        "realtime_replay_durable_lag_events",
        "Assigned realtime events not yet durably persisted"
    )
    .expect("metric can be created")
});

/// Durable replay sessions removed by the retention job.
pub static REALTIME_REPLAY_SESSIONS_PRUNED: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "realtime_replay_sessions_pruned_total",
        "Expired realtime replay sessions pruned"
    )
    .expect("metric can be created")
});

/// Durable replay events removed by retention trimming.
pub static REALTIME_REPLAY_EVENTS_PRUNED: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "realtime_replay_events_pruned_total",
        "Realtime replay events pruned"
    )
    .expect("metric can be created")
});

// ==================== Helper Functions ====================

/// Record an HTTP request metric
pub fn record_http_request(method: &str, path: &str, status: u16, duration: std::time::Duration) {
    HTTP_REQUESTS_TOTAL
        .with_label_values(&[method, path, &status.to_string()])
        .inc();
    HTTP_REQUEST_DURATION.observe(duration.as_secs_f64());
}

/// Record WebSocket connection
pub fn record_ws_connection() {
    WS_CONNECTIONS_TOTAL.inc();
    WS_ACTIVE_CONNECTIONS.inc();
}

/// Record WebSocket disconnection
pub fn record_ws_disconnection() {
    WS_ACTIVE_CONNECTIONS.dec();
}

/// Record WebSocket message
pub fn record_ws_message(direction: &str, event_type: &str) {
    WS_MESSAGES_TOTAL
        .with_label_values(&[direction, event_type])
        .inc();
}

/// Record dropped websocket messages
pub fn record_ws_dropped(reason: &str, count: u64) {
    WS_DROPPED_MESSAGES_TOTAL
        .with_label_values(&[reason])
        .inc_by(count);
}

/// Record authentication attempt
pub fn record_auth_attempt(method: &str, success: bool) {
    let result = if success { "success" } else { "failure" };
    AUTH_ATTEMPTS_TOTAL
        .with_label_values(&[method, result])
        .inc();
}

/// Record rate limit hit
pub fn record_rate_limit_hit(endpoint: &str, limit_type: &str) {
    RATE_LIMIT_HITS_TOTAL
        .with_label_values(&[endpoint, limit_type])
        .inc();
}

/// Record one durable replay flush.
///
/// `batch_size` is the number of events handed to the flush; empty batches are
/// not observed so latency quantiles only reflect real work.
pub fn record_realtime_replay_flush(duration: std::time::Duration, batch_size: usize) {
    if batch_size == 0 {
        return;
    }
    REALTIME_REPLAY_FLUSH_DURATION.observe(duration.as_secs_f64());
}

/// Set the durable replay writer queue depth.
pub fn set_realtime_replay_queue_depth(depth: i64) {
    REALTIME_REPLAY_QUEUE_DEPTH.set(depth.max(0));
}

/// Record dropped unflushed replay events.
pub fn record_realtime_replay_dropped(count: u64) {
    REALTIME_REPLAY_DROPPED_TAIL.inc_by(count);
}

/// Record a `resync_required` emission for a fixed reason vocabulary.
pub fn record_realtime_replay_resync(reason: &str) {
    REALTIME_REPLAY_RESYNC_REQUIRED
        .with_label_values(&[reason])
        .inc();
}

/// Set the durable-lag gauge.
pub fn set_realtime_replay_durable_lag(lag: i64) {
    REALTIME_REPLAY_DURABLE_LAG.set(lag.max(0));
}

/// Record retention pruning of sessions and their events.
pub fn record_realtime_replay_pruned(sessions: u64, events: u64) {
    REALTIME_REPLAY_SESSIONS_PRUNED.inc_by(sessions);
    REALTIME_REPLAY_EVENTS_PRUNED.inc_by(events);
}

/// Create a timer for database queries
pub struct QueryTimer {
    start: Instant,
}

impl Default for QueryTimer {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl QueryTimer {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for QueryTimer {
    fn drop(&mut self) {
        DB_QUERY_DURATION.observe(self.start.elapsed().as_secs_f64());
    }
}

/// Create a timer for WebSocket broadcasts
pub struct BroadcastTimer {
    start: Instant,
}

impl Default for BroadcastTimer {
    fn default() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl BroadcastTimer {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Drop for BroadcastTimer {
    fn drop(&mut self) {
        WS_BROADCAST_DURATION.observe(self.start.elapsed().as_secs_f64());
    }
}

// ==================== Integration Outbox Metrics ====================
// Bounded-cardinality labels only: `provider` and `outcome`/`status` come
// from fixed code-defined vocabularies. Never add user, channel, message,
// or relay-URL labels here.

/// Integration outbox delivery outcomes (labels: provider, outcome).
/// `outcome` ∈ {delivered, retry, dead_letter} — fixed vocabulary.
pub static INTEGRATION_OUTBOX_EVENTS_TOTAL: LazyLock<prometheus::IntCounterVec> =
    LazyLock::new(|| {
        register_int_counter_vec!(
            "rustchat_integration_outbox_events_total",
            "Integration outbox delivery outcomes",
            &["provider", "outcome"]
        )
        .expect("metric can be created")
    });

/// Integration outbox backlog (labels: provider, status).
/// `status` ∈ {pending, dead_letter} — fixed vocabulary.
pub static INTEGRATION_OUTBOX_PENDING: LazyLock<prometheus::GaugeVec> = LazyLock::new(|| {
    register_gauge_vec!(
        "rustchat_integration_outbox_pending",
        "Integration outbox rows by status",
        &["provider", "status"]
    )
    .expect("metric can be created")
});
