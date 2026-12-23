//! Prometheus metrics for rustchat
//!
//! Provides metrics for monitoring system health, performance,
//! and business-critical operations.

use prometheus::{
    register_counter, register_gauge, register_gauge_vec, register_histogram,
    register_histogram_vec, register_int_counter, register_int_counter_vec, register_int_gauge,
    Counter, Gauge, Histogram, HistogramVec, IntCounter, IntCounterVec, IntGauge,
};
use std::sync::LazyLock;
use std::time::Instant;

use axum::extract::{MatchedPath, Request};
use axum::middleware::Next;
use axum::response::Response;

// ==================== HTTP Metrics ====================

/// Route label used when a request did not match any router template.
pub const UNMATCHED_ROUTE: &str = "unmatched";

/// HTTP request counter by method, route (router template) and status class.
///
/// Cardinality is bounded by construction: `method` comes from the fixed list
/// in [`method_label`] (`other` for anything else), `route` is the static
/// router template from [`MatchedPath`] (`unmatched` for 404s), and `status`
/// is one of `1xx`–`5xx` (see [`status_class`]). Raw URIs and user identifiers
/// are never used as labels.
pub static HTTP_REQUESTS_TOTAL: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "rustchat_http_requests_total",
        "Total HTTP requests",
        &["method", "route", "status"]
    )
    .expect("metric can be created")
});

/// HTTP request duration histogram with the same bounded label set as
/// [`HTTP_REQUESTS_TOTAL`] (`status` is the status class).
pub static HTTP_REQUEST_DURATION: LazyLock<HistogramVec> = LazyLock::new(|| {
    register_histogram_vec!(
        "rustchat_http_request_duration_seconds",
        "HTTP request duration in seconds",
        &["method", "route", "status"],
        vec![0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0]
    )
    .expect("metric can be created")
});

/// Active HTTP connections
///
/// Maintained by [`http_metrics_middleware`] as one increment per in-flight
/// request. Socket-level keep-alive counts are not visible to the router, so
/// in-flight requests are the closest bounded proxy for active connections.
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

/// Requests accepted with a legacy JWT (no sid/jti/ver) while enforcement is
/// off. Should trend to zero before `AUTH_SESSION_ENFORCEMENT` is enabled.
pub static LEGACY_JWT_ACCEPTED_TOTAL: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "rustchat_auth_legacy_jwt_accepted_total",
        "Legacy JWTs without session claims accepted while session enforcement is off"
    )
    .expect("metric can be created")
});

/// Privileged authorization checks denied because they used a legacy JWT.
pub static LEGACY_JWT_PRIVILEGED_DENIED_TOTAL: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "rustchat_auth_legacy_jwt_privileged_denied_total",
        "Privileged operations denied for legacy JWTs without session claims"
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

/// Reconnects that provide a connection ID and request replay resumption.
pub static REALTIME_REPLAY_RESUME_ATTEMPTS: LazyLock<IntCounter> = LazyLock::new(|| {
    register_int_counter!(
        "realtime_replay_resume_attempts_total",
        "WebSocket reconnects that requested replay resumption"
    )
    .expect("metric can be created")
});

/// Replay-resume attempts that require an explicit resync, by bounded reason.
pub static REALTIME_REPLAY_RESUME_RESYNC_REQUIRED: LazyLock<IntCounterVec> = LazyLock::new(|| {
    register_int_counter_vec!(
        "realtime_replay_resume_resync_required_total",
        "Replay-resume attempts that required resync, by reason",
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

/// Collapse a request method to a bounded label.
///
/// Standard methods keep their canonical uppercase form; extension methods
/// (WebDAV, WebSocket-ish probes, garbage) collapse to `other` so a client
/// cannot grow the series count.
fn method_label(method: &str) -> &'static str {
    match method {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        "HEAD" => "HEAD",
        "OPTIONS" => "OPTIONS",
        "TRACE" => "TRACE",
        "CONNECT" => "CONNECT",
        _ => "other",
    }
}

/// Collapse a status code to its one-hundred class.
///
/// `status` is the status class (`1xx`–`5xx`) on both the counter and the
/// histogram: five values keep the label set bounded while still supporting
/// RED error-rate and latency-by-class queries. Out-of-range values (which no
/// HTTP client can produce) map to `other`.
fn status_class(status: u16) -> &'static str {
    match status / 100 {
        1 => "1xx",
        2 => "2xx",
        3 => "3xx",
        4 => "4xx",
        5 => "5xx",
        _ => "other",
    }
}

/// Route template for a request, never the raw URI.
fn matched_route(request: &Request) -> &str {
    request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or(UNMATCHED_ROUTE)
}

/// Keeps [`HTTP_ACTIVE_CONNECTIONS`] accurate even when the request future is
/// dropped mid-flight (client disconnect, cancellation, panic).
struct ActiveRequestGuard;

impl ActiveRequestGuard {
    fn new() -> Self {
        HTTP_ACTIVE_CONNECTIONS.inc();
        Self
    }
}

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        HTTP_ACTIVE_CONNECTIONS.dec();
    }
}

/// Axum middleware recording the RED metrics for every HTTP request.
///
/// Both `rustchat_http_requests_total` and
/// `rustchat_http_request_duration_seconds` are recorded here from one place,
/// labelled by [`MatchedPath`] only: requests to `/api/v1/users/{id}` share a
/// single series no matter which id was requested, and requests that match no
/// route use the [`UNMATCHED_ROUTE`] fallback. The middleware also maintains
/// the in-flight gauge and counts `429` rejections in
/// `rustchat_rate_limit_hits_total{endpoint, limit_type="http"}`, the single
/// choke point where the per-IP and per-account limiters surface as a
/// response.
pub async fn http_metrics_middleware(request: Request, next: Next) -> Response {
    let method = method_label(request.method().as_str());
    let route = matched_route(&request).to_owned();
    let _active = ActiveRequestGuard::new();
    let started = Instant::now();

    let response = next.run(request).await;

    let status = response.status().as_u16();
    record_http_request(method, &route, status, started.elapsed());

    if status == 429 {
        RATE_LIMIT_HITS_TOTAL
            .with_label_values(&[route.as_str(), "http"])
            .inc();
    }

    response
}

/// Record an HTTP request metric (counter + histogram) with bounded labels.
///
/// `route` must be a router template ([`MatchedPath`]) or [`UNMATCHED_ROUTE`];
/// never a concrete URI.
pub fn record_http_request(method: &str, route: &str, status: u16, duration: std::time::Duration) {
    let method = method_label(method);
    let status = status_class(status);

    HTTP_REQUESTS_TOTAL
        .with_label_values(&[method, route, status])
        .inc();
    HTTP_REQUEST_DURATION
        .with_label_values(&[method, route, status])
        .observe(duration.as_secs_f64());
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

/// Record a reconnect that requested replay resumption.
pub fn record_realtime_replay_resume_attempt() {
    REALTIME_REPLAY_RESUME_ATTEMPTS.inc();
}

/// Record a replay-resume attempt that required explicit resync.
pub fn record_realtime_replay_resume_resync(reason: &str) {
    REALTIME_REPLAY_RESUME_RESYNC_REQUIRED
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

#[cfg(test)]
mod tests {
    use super::*;

    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    const TEMPLATE: &str = "/metrics-unit-test/items/{id}";

    fn label<'a>(metric: &'a prometheus::proto::Metric, name: &str) -> Option<&'a str> {
        metric
            .get_label()
            .iter()
            .find(|pair| pair.name() == name)
            .map(|pair| pair.value())
    }

    fn family<'a>(
        families: &'a [prometheus::proto::MetricFamily],
        name: &str,
    ) -> &'a prometheus::proto::MetricFamily {
        families
            .iter()
            .find(|family| family.name() == name)
            .unwrap_or_else(|| panic!("metric family {name} is not registered"))
    }

    #[test]
    fn labels_are_bounded() {
        for known in ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"] {
            assert_eq!(method_label(known), known);
        }
        assert_eq!(method_label("PROPFIND"), "other");
        assert_eq!(method_label(""), "other");

        assert_eq!(status_class(100), "1xx");
        assert_eq!(status_class(204), "2xx");
        assert_eq!(status_class(302), "3xx");
        assert_eq!(status_class(401), "4xx");
        assert_eq!(status_class(503), "5xx");
        assert_eq!(status_class(99), "other");
    }

    #[tokio::test]
    async fn parameterised_route_records_one_bounded_label_set() {
        let app = Router::new()
            .route(TEMPLATE, get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(http_metrics_middleware));

        let ids = ["7c9e6679-7425", "16fd2706-8baf"];
        for id in ids {
            let response = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .uri(format!("/metrics-unit-test/items/{id}"))
                        .body(Body::empty())
                        .expect("request"),
                )
                .await
                .expect("request executed");
            assert_eq!(response.status(), 200);
        }

        let families = prometheus::gather();

        let counter = family(&families, "rustchat_http_requests_total");
        let series: Vec<_> = counter
            .get_metric()
            .iter()
            .filter(|metric| label(metric, "route") == Some(TEMPLATE))
            .collect();
        assert_eq!(
            series.len(),
            1,
            "a parameterised route must produce exactly one label set"
        );
        assert_eq!(
            series[0]
                .get_label()
                .iter()
                .map(|pair| pair.name())
                .collect::<Vec<_>>(),
            ["method", "route", "status"]
        );
        assert_eq!(label(series[0], "method"), Some("GET"));
        assert_eq!(label(series[0], "status"), Some("2xx"));
        assert_eq!(
            series[0]
                .get_counter()
                .as_ref()
                .expect("counter payload")
                .value(),
            2.0
        );
        assert!(
            counter
                .get_metric()
                .iter()
                .all(|metric| label(metric, "route")
                    .is_some_and(|route| !ids.iter().any(|id| route.contains(id)))),
            "raw URI path segments must never be used as a route label"
        );

        let histogram = family(&families, "rustchat_http_request_duration_seconds");
        let hist_series: Vec<_> = histogram
            .get_metric()
            .iter()
            .filter(|metric| label(metric, "route") == Some(TEMPLATE))
            .collect();
        assert_eq!(
            hist_series.len(),
            1,
            "the histogram must be normalised like the counter"
        );
        assert_eq!(
            hist_series[0]
                .get_histogram()
                .as_ref()
                .expect("histogram payload")
                .get_sample_count(),
            2
        );
    }

    #[tokio::test]
    async fn rate_limit_rejections_are_counted_at_the_http_choke_point() {
        let app = Router::new()
            .route(
                "/metrics-unit-test/limited",
                get(|| async { axum::http::StatusCode::TOO_MANY_REQUESTS }),
            )
            .layer(axum::middleware::from_fn(http_metrics_middleware));

        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/metrics-unit-test/limited")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request executed");
        assert_eq!(response.status(), 429);

        let families = prometheus::gather();
        let counter = family(&families, "rustchat_rate_limit_hits_total");
        let hit = counter
            .get_metric()
            .iter()
            .find(|metric| {
                label(metric, "endpoint") == Some("/metrics-unit-test/limited")
                    && label(metric, "limit_type") == Some("http")
            })
            .expect("rate limit rejection must be recorded");
        assert_eq!(
            hit.get_counter().as_ref().expect("counter payload").value(),
            1.0
        );
    }

    #[tokio::test]
    async fn unmatched_request_uses_fallback_route_label() {
        let app = Router::new()
            .route("/metrics-unit-test/known", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(http_metrics_middleware));

        let response = app
            .oneshot(
                HttpRequest::builder()
                    .uri("/metrics-unit-test/does-not-exist")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("request executed");
        assert_eq!(response.status(), 404);

        let families = prometheus::gather();
        let counter = family(&families, "rustchat_http_requests_total");
        let series: Vec<_> = counter
            .get_metric()
            .iter()
            .filter(|metric| {
                label(metric, "route") == Some(UNMATCHED_ROUTE)
                    && label(metric, "status") == Some("4xx")
                    && label(metric, "method") == Some("GET")
            })
            .collect();
        assert_eq!(
            series.len(),
            1,
            "unmatched requests must collapse onto the bounded fallback label"
        );
    }
}
