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
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue as WsHeaderValue;
use uuid::Uuid;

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
