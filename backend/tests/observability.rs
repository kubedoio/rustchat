#![allow(clippy::needless_borrows_for_generic_args)]
//! Observability contract tests: request correlation across HTTP and WebSocket.
//!
//! These tests exercise a real application instance (built through
//! `bootstrap::build_application`, the same composition as `main`) so they
//! cover the router layer ordering rather than a hand-assembled router.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::spawn_app;
use reqwest::header::HeaderValue;
use rustchat::middleware::request_id::{with_request_context, RequestContext};
use rustchat::services::email_service::{
    extract_trace_context, EmailService, EnqueueOptions, TRACE_CONTEXT_KEY,
};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue as WsHeaderValue;
use tower::ServiceExt;
use uuid::Uuid;

const VALID_TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

fn notification_payload() -> serde_json::Value {
    serde_json::json!({
        "user_name": "Trace User",
        "sender_name": "Trace Sender",
        "channel_name": "general",
        "message": "hello from the observability test",
        "site_name": "RustChat",
    })
}

async fn outbox_trace(
    service: &EmailService,
    id: Uuid,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let entry = service
        .get_outbox_entry(id)
        .await
        .expect("outbox lookup should succeed")
        .expect("outbox row should exist");
    entry
        .payload_json
        .0
        .get(TRACE_CONTEXT_KEY)
        .and_then(serde_json::Value::as_object)
        .cloned()
}

fn request_id_header(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

fn assert_uuid_v4(value: &str, context: &str) {
    let parsed = Uuid::parse_str(value).unwrap_or_else(|err| {
        panic!("{context}: expected a generated UUIDv4, got {value:?} ({err})")
    });
    assert_eq!(
        parsed.get_version_num(),
        4,
        "{context}: expected UUIDv4, got {value:?}"
    );
}

fn live_url(app: &common::TestApp) -> String {
    format!("{}/api/v1/health/live", app.address)
}

#[tokio::test]
async fn http_request_id_is_echoed_generated_and_sanitised() {
    let app = spawn_app().await;

    // A valid client id is echoed exactly.
    let response = app
        .api_client
        .get(live_url(&app))
        .header("X-Request-ID", "client.req-1_ok")
        .send()
        .await
        .expect("liveness request failed");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        request_id_header(&response).as_deref(),
        Some("client.req-1_ok")
    );

    // A missing id is generated as a fresh UUIDv4 and reflected back.
    let first = app
        .api_client
        .get(live_url(&app))
        .send()
        .await
        .expect("liveness request failed");
    let first_id = request_id_header(&first).expect("generated request id header missing");
    assert_uuid_v4(&first_id, "missing header");

    let second = app
        .api_client
        .get(live_url(&app))
        .send()
        .await
        .expect("liveness request failed");
    let second_id = request_id_header(&second).expect("generated request id header missing");
    assert_uuid_v4(&second_id, "missing header");
    assert_ne!(first_id, second_id, "generated ids must be unique");

    // Hostile values are replaced, never echoed.
    let oversized = "a".repeat(129);
    let hostile_text_values = [
        ("oversized", oversized.as_str()),
        ("spaces", "bad request id"),
        ("path traversal", "../etc/passwd"),
        ("embedded tab", "bad\tid"),
    ];
    for (label, value) in hostile_text_values {
        let header = HeaderValue::from_str(value)
            .unwrap_or_else(|err| panic!("{label} must be sendable for the test: {err}"));
        let response = app
            .api_client
            .get(live_url(&app))
            .header("X-Request-ID", header)
            .send()
            .await
            .expect("liveness request failed");
        let resolved = request_id_header(&response)
            .unwrap_or_else(|| panic!("{label}: response is missing the request id"));
        assert_ne!(resolved, value, "{label}: hostile id must not be echoed");
        assert_uuid_v4(&resolved, label);
    }

    // CR/LF cannot be expressed in a valid HTTP field value, so the parser is
    // the first line of defence; cover the remaining opaque-byte boundary with
    // a non-ASCII value that `HeaderValue::to_str` rejects.
    let opaque = HeaderValue::from_bytes(b"opaque-\xff-id").expect("opaque bytes are sendable");
    let response = app
        .api_client
        .get(live_url(&app))
        .header("X-Request-ID", opaque)
        .send()
        .await
        .expect("liveness request failed");
    let resolved = request_id_header(&response).expect("response is missing the request id");
    assert_uuid_v4(&resolved, "opaque bytes");

    // Error paths carry the same correlation id: a failed authentication and an
    // unmatched route both pass through the correlation layer.
    let unauthorized = app
        .api_client
        .get(format!("{}/api/v1/users", app.address))
        .header("X-Request-ID", "auth-failure-id")
        .send()
        .await
        .expect("users request failed");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        request_id_header(&unauthorized).as_deref(),
        Some("auth-failure-id")
    );

    let not_found = app
        .api_client
        .get(format!("{}/api/v1/no-such-route", app.address))
        .header("X-Request-ID", "not-found-id")
        .send()
        .await
        .expect("unmatched request failed");
    assert_eq!(not_found.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        request_id_header(&not_found).as_deref(),
        Some("not-found-id")
    );
}

#[tokio::test]
async fn websocket_upgrade_response_carries_request_id() {
    let app = spawn_app().await;
    let user = common::create_test_user(&app.db_pool, "obs-ws-user").await;
    let token = rustchat::auth::jwt::create_token(
        user.id,
        &user.email,
        &user.role,
        user.org_id,
        &app.state.jwt_secret,
        1,
    )
    .expect("test JWT should be issued");

    let ws_url = format!("{}/api/v1/ws", app.address.replacen("http://", "ws://", 1));
    let mut request = ws_url
        .into_client_request()
        .expect("websocket request should be valid");
    request.headers_mut().insert(
        "X-Request-ID",
        WsHeaderValue::from_static("ws-handshake.req-1"),
    );
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        WsHeaderValue::from_str(&token).expect("valid websocket subprotocol token"),
    );

    let (stream, response) = tokio::time::timeout(Duration::from_secs(15), connect_async(request))
        .await
        .expect("websocket handshake timed out")
        .expect("websocket handshake should succeed");

    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        response
            .headers()
            .get("x-request-id")
            .and_then(|value| value.to_str().ok()),
        Some("ws-handshake.req-1"),
        "the upgrade response must carry the correlation id"
    );

    // Dropping the stream closes the connection; the server-side cleanup path
    // runs in the background and is not asserted here.
    drop(stream);
}

#[tokio::test]
async fn health_probes_stay_public_and_correlate() {
    let app = spawn_app().await;

    let live = app
        .api_client
        .get(live_url(&app))
        .send()
        .await
        .expect("liveness request failed");
    assert_eq!(live.status(), StatusCode::OK);
    let live_id = request_id_header(&live).expect("liveness request id missing");
    assert_uuid_v4(&live_id, "liveness");

    // Readiness depends on external services (S3 is typically absent locally),
    // so accept 200 or 503: the contract under test is that the probe stays
    // public and still carries/accepts the correlation id.
    let ready = tokio::time::timeout(
        Duration::from_secs(60),
        app.api_client
            .get(format!("{}/api/v1/health/ready", app.address))
            .header("X-Request-ID", "ready-probe-id")
            .send(),
    )
    .await
    .expect("readiness request timed out")
    .expect("readiness request failed");

    assert!(
        ready.status() == StatusCode::OK || ready.status() == StatusCode::SERVICE_UNAVAILABLE,
        "readiness must not be auth-gated, got {}",
        ready.status()
    );
    assert_eq!(
        request_id_header(&ready).as_deref(),
        Some("ready-probe-id"),
        "readiness must accept and echo the correlation id"
    );
}

#[tokio::test]
async fn email_outbox_persists_server_owned_trace_and_overwrites_caller_value() {
    let app = spawn_app().await;
    let service = EmailService::new(app.db_pool.clone());

    // A caller-supplied `_rustchat_trace`, including an auth-looking field,
    // must be discarded rather than persisted.
    let mut payload = notification_payload();
    payload[TRACE_CONTEXT_KEY] = serde_json::json!({
        "request_id": "spoofed-id",
        "traceparent": "00-00000000000000000000000000000000-0000000000000000-00",
        "access_token": "must-not-be-stored",
    });

    let context = RequestContext {
        request_id: "server.req-outbox-1".to_owned(),
        traceparent: Some(VALID_TRACEPARENT.to_owned()),
    };
    let outbox_id = with_request_context(
        context,
        service.enqueue_email(
            "offline_messages",
            "trace-outbox@example.com",
            None,
            payload,
            EnqueueOptions::default(),
        ),
    )
    .await
    .expect("email should enqueue inside a request context");

    let trace = outbox_trace(&service, outbox_id)
        .await
        .expect("outbox row must carry a trace object");
    assert_eq!(trace["request_id"], "server.req-outbox-1");
    assert_eq!(trace["traceparent"], VALID_TRACEPARENT);
    assert_eq!(
        trace.len(),
        2,
        "only request_id and traceparent may be persisted"
    );

    // No auth material is added by the server-owned merge.
    for forbidden in [
        "access_token",
        "authorization",
        "password",
        "token",
        "secret",
        "api_key",
    ] {
        assert!(
            !trace.contains_key(forbidden),
            "trace object must not carry {forbidden}"
        );
    }

    // The caller's auth-looking value must not survive anywhere in the row.
    let entry = service
        .get_outbox_entry(outbox_id)
        .await
        .expect("outbox lookup should succeed")
        .expect("outbox row should exist");
    assert!(
        !entry
            .payload_json
            .0
            .to_string()
            .contains("must-not-be-stored"),
        "caller-supplied auth material must not be persisted"
    );
}

#[tokio::test]
async fn email_outbox_without_context_removes_caller_trace() {
    let app = spawn_app().await;
    let service = EmailService::new(app.db_pool.clone());

    let mut payload = notification_payload();
    payload[TRACE_CONTEXT_KEY] = serde_json::json!({"request_id": "spoofed-id"});

    // No task-local context (for example an internal job): the reserved key is
    // still removed, so callers can never forge a trace.
    let outbox_id = service
        .enqueue_email(
            "offline_messages",
            "trace-off@example.com",
            None,
            payload,
            EnqueueOptions::default(),
        )
        .await
        .expect("email should enqueue without a request context");

    assert!(
        outbox_trace(&service, outbox_id).await.is_none(),
        "caller-supplied trace must not survive without a server context"
    );
}

#[tokio::test]
async fn email_outbox_invalid_context_is_omitted() {
    let app = spawn_app().await;
    let service = EmailService::new(app.db_pool.clone());

    let context = RequestContext {
        request_id: "invalid request id".to_owned(),
        traceparent: Some("not-a-traceparent".to_owned()),
    };
    let outbox_id = with_request_context(
        context,
        service.enqueue_email(
            "offline_messages",
            "trace-invalid@example.com",
            None,
            notification_payload(),
            EnqueueOptions::default(),
        ),
    )
    .await
    .expect("email should enqueue even when context is invalid");

    assert!(
        outbox_trace(&service, outbox_id).await.is_none(),
        "invalid fields must not be persisted"
    );
}

async fn enqueue_test_email(
    axum::extract::State(pool): axum::extract::State<sqlx::PgPool>,
    axum::Json(payload): axum::Json<serde_json::Value>,
) -> axum::Json<serde_json::Value> {
    let service = EmailService::new(pool);
    let outbox_id = service
        .enqueue_email(
            "offline_messages",
            "trace-e2e@example.com",
            None,
            payload,
            EnqueueOptions::default(),
        )
        .await
        .expect("email should enqueue inside the request context");

    axum::Json(serde_json::json!({ "outbox_id": outbox_id }))
}

/// Minimal router that exercises the real correlation middleware and the real
/// email service, so a request header reaches `email_outbox.payload_json`.
fn correlation_router(pool: sqlx::PgPool) -> axum::Router {
    axum::Router::new()
        .route("/enqueue", axum::routing::post(enqueue_test_email))
        .with_state(pool)
        .layer(axum::middleware::from_fn(
            rustchat::middleware::request_id::middleware,
        ))
}

async fn enqueue_with_traceparent(
    pool: sqlx::PgPool,
    request_id: &str,
    traceparent: Option<&str>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = axum::http::Request::builder()
        .method("POST")
        .uri("/enqueue")
        .header("content-type", "application/json")
        .header("x-request-id", request_id);
    if let Some(traceparent) = traceparent {
        builder = builder.header("traceparent", traceparent);
    }

    let request = builder
        .body(axum::body::Body::from(
            serde_json::to_vec(&notification_payload()).expect("payload serialises"),
        ))
        .expect("request should build");

    let response = correlation_router(pool)
        .oneshot(request)
        .await
        .expect("router should respond");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should be readable");
    let body = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);

    (status, body)
}

#[tokio::test]
async fn http_traceparent_reaches_outbox_and_worker_extraction() {
    let app = spawn_app().await;
    let (status, body) = enqueue_with_traceparent(
        app.db_pool.clone(),
        "trace-e2e.req-1",
        Some(VALID_TRACEPARENT),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enqueue request failed: {body}");

    let outbox_id = Uuid::parse_str(
        body["outbox_id"]
            .as_str()
            .expect("enqueue response returns an outbox id"),
    )
    .expect("outbox id should be a UUID");

    let service = EmailService::new(app.db_pool.clone());
    let entry = service
        .get_outbox_entry(outbox_id)
        .await
        .expect("outbox lookup should succeed")
        .expect("outbox row should exist");

    let trace = entry
        .payload_json
        .0
        .get(TRACE_CONTEXT_KEY)
        .and_then(serde_json::Value::as_object)
        .expect("outbox row must carry the server-owned trace object");
    assert_eq!(trace["request_id"], "trace-e2e.req-1");
    assert_eq!(trace["traceparent"], VALID_TRACEPARENT);

    // This is the same extraction the worker performs before resuming the span.
    let extracted = extract_trace_context(&entry.payload_json.0)
        .expect("worker should recover the stored trace context");
    assert_eq!(extracted.request_id.as_deref(), Some("trace-e2e.req-1"));
    assert_eq!(extracted.traceparent.as_deref(), Some(VALID_TRACEPARENT));
}

#[tokio::test]
async fn invalid_http_traceparent_falls_back_to_request_id_only() {
    let app = spawn_app().await;
    let all_zero = "00-00000000000000000000000000000000-0000000000000000-01";
    let (status, body) =
        enqueue_with_traceparent(app.db_pool.clone(), "trace-e2e.req-2", Some(all_zero)).await;
    assert_eq!(status, StatusCode::OK, "enqueue request failed: {body}");

    let outbox_id = Uuid::parse_str(
        body["outbox_id"]
            .as_str()
            .expect("enqueue response returns an outbox id"),
    )
    .expect("outbox id should be a UUID");

    let service = EmailService::new(app.db_pool.clone());
    let entry = service
        .get_outbox_entry(outbox_id)
        .await
        .expect("outbox lookup should succeed")
        .expect("outbox row should exist");

    let trace = entry
        .payload_json
        .0
        .get(TRACE_CONTEXT_KEY)
        .and_then(serde_json::Value::as_object)
        .expect("request id should still be stored");
    assert_eq!(trace["request_id"], "trace-e2e.req-2");
    assert!(
        !trace.contains_key("traceparent"),
        "an invalid inbound header must not be persisted"
    );

    let extracted =
        extract_trace_context(&entry.payload_json.0).expect("request id should survive extraction");
    assert!(extracted.traceparent.is_none());
}

#[test]
fn worker_reads_valid_trace_context_and_falls_back_for_invalid() {
    let payload = serde_json::json!({
        TRACE_CONTEXT_KEY: {
            "request_id": "worker.req-1",
            "traceparent": VALID_TRACEPARENT,
        }
    });
    let trace = extract_trace_context(&payload).expect("valid stored context");
    assert_eq!(trace.request_id.as_deref(), Some("worker.req-1"));
    assert_eq!(trace.traceparent.as_deref(), Some(VALID_TRACEPARENT));

    let invalid = serde_json::json!({
        TRACE_CONTEXT_KEY: {
            "request_id": "bad id",
            "traceparent": "not-a-traceparent",
        }
    });
    assert!(
        extract_trace_context(&invalid).is_none(),
        "invalid stored context must fall back to a root span"
    );

    // OTLP is off unless explicitly configured; the worker then only carries
    // the request id on a root span, exactly as before this change.
    if std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").is_err() {
        assert!(!rustchat::telemetry::otlp_enabled());
        let span = rustchat::jobs::email_worker::email_attempt_span(Uuid::nil(), Some(&trace));
        drop(span);
    }
}

// =============================================================================
// Metrics authentication and RED label cardinality (E5-T3a2)
// =============================================================================

/// Token configured for these tests; deliberately low entropy so secret
/// scanners do not treat it as a credential. // pragma: allowlist secret
const METRICS_TOKEN: &str = "metrics-token-for-observability-tests";

fn health_url(app: &common::TestApp, endpoint: &str) -> String {
    format!("{}/api/v1/health/{endpoint}", app.address)
}

async fn spawn_app_with_metrics_token(token: Option<&str>) -> common::TestApp {
    let mut config = common::test_config();
    config.security.metrics_token = token.map(str::to_owned);
    common::spawn_app_with_config(config).await
}

fn metrics_family<'a>(
    families: &'a [prometheus::proto::MetricFamily],
    name: &str,
) -> &'a prometheus::proto::MetricFamily {
    families
        .iter()
        .find(|family| family.name() == name)
        .unwrap_or_else(|| panic!("metric family {name} is not registered"))
}

fn metric_label<'a>(metric: &'a prometheus::proto::Metric, name: &str) -> Option<&'a str> {
    metric
        .get_label()
        .iter()
        .find(|pair| pair.name() == name)
        .map(|pair| pair.value())
}

async fn assert_public_probes(app: &common::TestApp) {
    let live = app
        .api_client
        .get(health_url(app, "live"))
        .send()
        .await
        .expect("liveness request failed");
    assert_eq!(
        live.status(),
        StatusCode::OK,
        "/live must stay public regardless of metrics auth"
    );

    let ready = tokio::time::timeout(
        Duration::from_secs(60),
        app.api_client.get(health_url(app, "ready")).send(),
    )
    .await
    .expect("readiness request timed out")
    .expect("readiness request failed");
    assert!(
        ready.status() == StatusCode::OK || ready.status() == StatusCode::SERVICE_UNAVAILABLE,
        "/ready must stay public and unchanged, got {}",
        ready.status()
    );
}

/// The pool gauges are process-global, so a successful `/metrics` or `/stats`
/// scrape in any test can overwrite the sentinels another test just wrote.
/// Every test that performs an authorized scrape takes this lock.
async fn metrics_scrape_lock() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await
}

#[tokio::test]
async fn metrics_and_stats_require_the_configured_bearer_token() {
    let _scrape = metrics_scrape_lock().await;
    let app = spawn_app_with_metrics_token(Some(METRICS_TOKEN)).await;

    for endpoint in ["metrics", "stats"] {
        let missing = app
            .api_client
            .get(health_url(&app, endpoint))
            .send()
            .await
            .unwrap_or_else(|err| panic!("{endpoint} request failed: {err}"));
        assert_eq!(
            missing.status(),
            StatusCode::UNAUTHORIZED,
            "/{endpoint} without a token must be rejected"
        );
        assert_eq!(
            missing
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer"),
            "/{endpoint} must advertise the Bearer scheme"
        );

        let wrong = app
            .api_client
            .get(health_url(&app, endpoint))
            .bearer_auth("not-the-configured-token")
            .send()
            .await
            .unwrap_or_else(|err| panic!("{endpoint} request failed: {err}"));
        assert_eq!(
            wrong.status(),
            StatusCode::UNAUTHORIZED,
            "/{endpoint} with a wrong token must be rejected"
        );

        let authorized = app
            .api_client
            .get(health_url(&app, endpoint))
            .bearer_auth(METRICS_TOKEN)
            .send()
            .await
            .unwrap_or_else(|err| panic!("{endpoint} request failed: {err}"));
        assert_eq!(
            authorized.status(),
            StatusCode::OK,
            "/{endpoint} with the configured token must succeed"
        );
    }

    assert_public_probes(&app).await;
}

#[tokio::test]
async fn metrics_and_stats_are_hidden_when_the_token_is_unset() {
    let _scrape = metrics_scrape_lock().await;
    let app = spawn_app_with_metrics_token(None).await;

    for endpoint in ["metrics", "stats"] {
        let response = app
            .api_client
            .get(health_url(&app, endpoint))
            .send()
            .await
            .unwrap_or_else(|err| panic!("{endpoint} request failed: {err}"));
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "/{endpoint} must not advertise its existence without a configured token"
        );

        // Even a presented credential must not turn the route back on.
        let with_bearer = app
            .api_client
            .get(health_url(&app, endpoint))
            .bearer_auth(METRICS_TOKEN)
            .send()
            .await
            .unwrap_or_else(|err| panic!("{endpoint} request failed: {err}"));
        assert_eq!(with_bearer.status(), StatusCode::NOT_FOUND);
    }

    assert_public_probes(&app).await;
}

#[tokio::test]
async fn metrics_scrape_refreshes_the_db_pool_gauges() {
    let _scrape = metrics_scrape_lock().await;
    let app = spawn_app_with_metrics_token(Some(METRICS_TOKEN)).await;

    // Sentinels that only a live refresh can overwrite. `/stats` is not called
    // first: the scrape itself must do the work.
    rustchat::telemetry::metrics::DB_POOL_SATURATION.set(-1.0);
    rustchat::telemetry::metrics::DB_CONNECTIONS_ACTIVE.set(i64::MAX);

    let response = app
        .api_client
        .get(health_url(&app, "metrics"))
        .bearer_auth(METRICS_TOKEN)
        .send()
        .await
        .expect("metrics scrape failed");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.expect("metrics body");

    for name in [
        "rustchat_db_pool_saturation_ratio",
        "rustchat_db_connections_active",
    ] {
        assert!(
            body.contains(name),
            "/metrics must expose {name} after refreshing pool gauges"
        );
    }

    let saturation = rustchat::telemetry::metrics::DB_POOL_SATURATION.get();
    assert!(
        (0.0..=1.0).contains(&saturation),
        "a scrape must overwrite the sentinel with a real saturation ratio, got {saturation}"
    );
    let active = rustchat::telemetry::metrics::DB_CONNECTIONS_ACTIVE.get();
    assert!(
        active < i64::MAX,
        "a scrape must overwrite the sentinel with a real connection count"
    );
}

#[tokio::test]
async fn parameterised_route_records_one_bounded_label_set() {
    let app = spawn_app_with_metrics_token(Some(METRICS_TOKEN)).await;

    // Two different ids on the same template: both must collapse onto the
    // router template, never the raw URI.
    let ids = [Uuid::new_v4(), Uuid::new_v4()];
    for id in ids {
        let response = app
            .api_client
            .get(format!("{}/api/v1/users/{id}", app.address))
            .send()
            .await
            .expect("user lookup request failed");
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "the probe request is unauthenticated by design"
        );
    }

    let families = prometheus::gather();
    let counter = metrics_family(&families, "rustchat_http_requests_total");

    let series: Vec<_> = counter
        .get_metric()
        .iter()
        .filter(|metric| metric_label(metric, "route") == Some("/api/v1/users/{id}"))
        .collect();
    assert_eq!(
        series.len(),
        1,
        "a parameterised route must produce exactly one bounded label set"
    );
    assert_eq!(
        series[0]
            .get_label()
            .iter()
            .map(|pair| pair.name())
            .collect::<Vec<_>>(),
        ["method", "route", "status"]
    );
    assert_eq!(metric_label(series[0], "method"), Some("GET"));
    assert_eq!(metric_label(series[0], "status"), Some("4xx"));
    assert!(
        series[0]
            .get_counter()
            .as_ref()
            .expect("counter payload")
            .value()
            >= 2.0,
        "both probe requests must land on the template series"
    );

    let id_labels: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    assert!(
        counter
            .get_metric()
            .iter()
            .all(|metric| metric_label(metric, "route")
                .is_some_and(|route| !id_labels.iter().any(|id| route.contains(id)))),
        "raw URI segments must never be used as a route label"
    );

    // The histogram must normalise identically.
    let histogram = metrics_family(&families, "rustchat_http_request_duration_seconds");
    let hist_series: Vec<_> = histogram
        .get_metric()
        .iter()
        .filter(|metric| metric_label(metric, "route") == Some("/api/v1/users/{id}"))
        .collect();
    assert_eq!(hist_series.len(), 1);
}
