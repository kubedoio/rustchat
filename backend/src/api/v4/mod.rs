use crate::api::AppState;
use axum::{
    body::{to_bytes, Body},
    extract::{DefaultBodyLimit, Request},
    http::{header::CONTENT_TYPE, HeaderName, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    Json, Router,
};
use serde_json::{json, Value};

/// Upper bound for reading a `501` body before rewriting it.
///
/// Unsupported responses are small JSON bodies; anything larger is not a
/// contract-shaped response and is replaced with the generic detail.
const MAX_501_BODY_BYTES: usize = 64 * 1024;

/// Fallback detail when a `501` body is not JSON or lacks `detailed_error`.
const GENERIC_501_DETAIL: &str = "This endpoint is not implemented on this server";

pub mod access_control;
pub mod admin;
pub mod bots;
pub mod calls_plugin;
pub mod categories;
pub mod channel_bookmarks;
pub mod channels;
pub mod commands;
pub mod config_client;
pub mod content_flagging;
pub mod custom_profile;
pub mod emoji;
pub mod extractors;
pub mod files;
pub mod groups;
pub mod hooks;
pub mod image;
pub mod imports_exports;
pub mod jobs;
pub mod oauth;
pub mod plugins;
pub mod posts;
pub mod push_targets;

pub mod reports;
pub mod roles;
pub mod schemes;
pub mod status;
pub mod stubs;
pub mod system;
pub mod teams;
pub mod terms_of_service;
pub mod threads;
pub mod uploads;
pub mod usage;
pub mod users;
pub mod websocket;

/// Create v4 router with configurable body size limits
///
/// # Arguments
/// * `small_limit` - For simple JSON APIs (auth, status, etc.)
/// * `medium_limit` - For larger payloads (posts with content, user profiles)
/// * `large_limit` - For file uploads
pub fn router_with_body_limits(
    state: AppState,
    small_limit: usize,
    medium_limit: usize,
    large_limit: usize,
) -> Router<AppState> {
    let websocket_router = Router::new()
        .route(
            "/websocket",
            axum::routing::get(websocket::handle_websocket),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit::websocket_ip_rate_limit,
        ));

    Router::new()
        // User management - medium limit for profiles
        .merge(users::router(state.clone()).layer(DefaultBodyLimit::max(medium_limit)))
        // Teams - small limit
        .merge(teams::router(state.clone()).layer(DefaultBodyLimit::max(small_limit)))
        // Groups - small limit
        .merge(groups::router().layer(DefaultBodyLimit::max(small_limit)))
        // Channels - medium limit for descriptions/settings
        .merge(channels::router(state.clone()).layer(DefaultBodyLimit::max(medium_limit)))
        // Emoji - small limit
        .merge(emoji::router(state.clone()).layer(DefaultBodyLimit::max(small_limit)))
        // Commands - small limit
        .merge(commands::router().layer(DefaultBodyLimit::max(small_limit)))
        // Plugins - medium limit
        .merge(plugins::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Categories - small limit
        .merge(categories::router().layer(DefaultBodyLimit::max(small_limit)))
        // Posts - medium limit for message content
        .merge(posts::router(state.clone()).layer(DefaultBodyLimit::max(medium_limit)))
        // Native Lite push target resolution - small limit
        .merge(push_targets::router().layer(DefaultBodyLimit::max(small_limit)))
        // Status - small limit
        .merge(status::router().layer(DefaultBodyLimit::max(small_limit)))
        // Bookmarks - small limit
        .merge(channel_bookmarks::router().layer(DefaultBodyLimit::max(small_limit)))
        // Files - large limit for uploads
        .merge(files::router(state.clone()).layer(DefaultBodyLimit::max(large_limit)))
        // System - small limit
        .merge(system::router().layer(DefaultBodyLimit::max(small_limit)))
        // Config - small limit
        .merge(config_client::router().layer(DefaultBodyLimit::max(small_limit)))
        // Hooks - medium limit for webhook payloads
        .merge(hooks::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Bots - small limit
        .merge(bots::router().layer(DefaultBodyLimit::max(small_limit)))
        // Email admin routes (must be before admin::router() to avoid fallback shadowing)
        .merge(crate::api::admin_email::router().layer(DefaultBodyLimit::max(small_limit)))
        // Admin - medium limit
        .merge(admin::router().layer(DefaultBodyLimit::max(medium_limit)))
        // OAuth - small limit
        .merge(oauth::router().layer(DefaultBodyLimit::max(small_limit)))
        // Schemes - small limit
        .merge(schemes::router().layer(DefaultBodyLimit::max(small_limit)))
        // Access control - small limit
        .merge(access_control::router(state.clone()).layer(DefaultBodyLimit::max(small_limit)))
        // Content flagging - small limit
        .merge(content_flagging::router(state.clone()).layer(DefaultBodyLimit::max(small_limit)))
        // Usage - small limit
        .merge(usage::router().layer(DefaultBodyLimit::max(small_limit)))
        // Custom profile - medium limit
        .merge(custom_profile::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Roles - small limit
        .merge(roles::router().layer(DefaultBodyLimit::max(small_limit)))
        // Jobs - small limit
        .merge(jobs::router().layer(DefaultBodyLimit::max(small_limit)))
        // Reports - small limit
        .merge(reports::router().layer(DefaultBodyLimit::max(small_limit)))
        // Imports/exports - large limit for data files
        .merge(imports_exports::router().layer(DefaultBodyLimit::max(large_limit)))
        // Terms of service - medium limit
        .merge(terms_of_service::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Uploads - large limit for file uploads
        .merge(
            uploads::router()
                .layer(DefaultBodyLimit::max(large_limit))
                .layer(axum::middleware::from_fn_with_state(
                    state.clone(),
                    crate::middleware::rate_limit::upload_ip_rate_limit,
                )),
        )
        // Threads - medium limit
        .merge(threads::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Image - medium limit for image processing
        .merge(image::router().layer(DefaultBodyLimit::max(medium_limit)))
        // Mattermost Calls plugin API - small limit
        .merge(calls_plugin::router().layer(DefaultBodyLimit::max(small_limit)))
        // Mattermost API Compatibility Stubs - small limit for general endpoints, medium limit for brand image
        .merge(stubs::router(state.clone()).layer(DefaultBodyLimit::max(small_limit)))
        .merge(stubs::brand_router().layer(DefaultBodyLimit::max(medium_limit)))
        // WebSocket - no body limit (upgrade request)
        .merge(websocket_router)
        .fallback(not_implemented)
        // Outermost layer: normalize every `501` to the capability-manifest §5
        // wire shape and advertise `x-mm-compat: unsupported`, regardless of
        // which helper produced the response (including the fallback). Every
        // other v4 response advertises `1` unless a handler set the header.
        .layer(middleware::from_fn(normalize_compat_response))
}

/// Normalize compatibility responses at the v4 router boundary.
///
/// * `501 Not Implemented` bodies are rewritten to the standard shape from
///   capability-manifest §5. A JSON `detailed_error` is preserved; otherwise a
///   generic detail is used. The header is always `x-mm-compat: unsupported`.
/// * Every other response gets `x-mm-compat: 1` only when no handler already
///   set the header, so explicit values are preserved.
async fn normalize_compat_response(request: Request, next: Next) -> Response {
    let response = next.run(request).await;

    if response.status() == StatusCode::NOT_IMPLEMENTED {
        return normalize_unsupported_response(response).await;
    }

    let mut response = response;
    if !response.headers().contains_key("x-mm-compat") {
        response.headers_mut().insert(
            HeaderName::from_static("x-mm-compat"),
            HeaderValue::from_static("1"),
        );
    }

    response
}

async fn normalize_unsupported_response(response: Response) -> Response {
    let (parts, body) = response.into_parts();
    let body_bytes = match to_bytes(body, MAX_501_BODY_BYTES).await {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            // The body cannot be inspected, but the status and headers are
            // still valid. Fall back to the generic detail instead of failing.
            tracing::debug!(error = %err, "failed to read 501 body; using generic detail");
            None
        }
    };

    let detailed_error = body_bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .and_then(|body| {
            body.get("detailed_error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .filter(|detail| !detail.is_empty())
        .unwrap_or_else(|| GENERIC_501_DETAIL.to_string());

    let payload = json!({
        "id": "api.context.501",
        "message": "This endpoint is not implemented on this server",
        "detailed_error": detailed_error,
        "request_id": "",
        "status_code": 501
    });

    // Keep the original status, extensions, and headers. The body is replaced
    // with the standard §5 shape below, so a preserved `content-length` would
    // be stale; drop it and let the server recompute it.
    let mut response = Response::from_parts(parts, Body::from(payload.to_string()));
    response.headers_mut().remove("content-length");
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert(
        HeaderName::from_static("x-mm-compat"),
        HeaderValue::from_static("unsupported"),
    );

    response
}

/// Build a legacy `501` response.
///
/// The route may keep its own id/message/detail, but the v4 normalization
/// middleware rewrites every `501` to the capability-manifest §5 shape on the
/// wire, so clients always see the standard body and `x-mm-compat: unsupported`.
pub fn mm_not_implemented(
    id: &str,
    message: &str,
    detailed_error: &str,
) -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "id": id,
            "message": message,
            "detailed_error": detailed_error,
            "request_id": "",
            "status_code": 501
        })),
    )
}

/// Fallback for unknown v4 routes.
///
/// The normalization middleware guarantees the wire body is the standard §5
/// shape even though this helper supplies the fallback-specific detail.
async fn not_implemented() -> impl IntoResponse {
    mm_not_implemented(
        "api.route.not_implemented.app_error",
        "This API route is not implemented.",
        "The requested Mattermost v4 endpoint is not available in this build.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, routing::get};
    use tower::ServiceExt;

    async fn read_json(response: Response) -> Value {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).expect("response body should be JSON")
    }

    async fn assert_standard_501(response: Response, detailed_error: &str) {
        assert_eq!(StatusCode::NOT_IMPLEMENTED, response.status());
        assert_eq!(
            Some("unsupported"),
            response
                .headers()
                .get("x-mm-compat")
                .and_then(|value| value.to_str().ok())
        );
        assert_eq!(
            Some("application/json"),
            response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
        );
        assert_eq!(
            json!({
                "id": "api.context.501",
                "message": "This endpoint is not implemented on this server",
                "detailed_error": detailed_error,
                "request_id": "",
                "status_code": 501
            }),
            read_json(response).await
        );
    }

    #[tokio::test]
    async fn normalizes_legacy_and_fallback_501_responses() {
        async fn legacy() -> impl IntoResponse {
            mm_not_implemented("legacy.id", "Legacy message", "legacy detail")
        }

        let app = Router::new()
            .route("/legacy", get(legacy))
            .fallback(not_implemented)
            .layer(middleware::from_fn(normalize_compat_response));

        let legacy_response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/legacy")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_standard_501(legacy_response, "legacy detail").await;

        let fallback_response = app
            .oneshot(
                Request::builder()
                    .uri("/missing")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_standard_501(
            fallback_response,
            "The requested Mattermost v4 endpoint is not available in this build.",
        )
        .await;
    }

    #[tokio::test]
    async fn standard_501_helper_is_idempotent() {
        async fn standard() -> Response {
            stubs::unsupported("feature_key")
        }

        let app = Router::new()
            .route("/standard", get(standard))
            .layer(middleware::from_fn(normalize_compat_response));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/standard")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_standard_501(response, "feature_key").await;
    }

    #[tokio::test]
    async fn normalization_preserves_custom_501_headers() {
        async fn custom() -> Response {
            let mut response =
                mm_not_implemented("legacy.id", "Legacy message", "legacy detail").into_response();
            response.headers_mut().insert(
                HeaderName::from_static("x-test"),
                HeaderValue::from_static("keep"),
            );
            response
        }

        let app = Router::new()
            .route("/custom", get(custom))
            .layer(middleware::from_fn(normalize_compat_response));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/custom")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            Some("keep"),
            response
                .headers()
                .get("x-test")
                .and_then(|value| value.to_str().ok())
        );
        assert_standard_501(response, "legacy detail").await;
    }

    #[tokio::test]
    async fn non_501_responses_advertise_compat_one_and_preserve_explicit_values() {
        async fn ok() -> impl IntoResponse {
            StatusCode::OK
        }

        async fn explicit() -> Response {
            let mut response = (StatusCode::OK, "ok").into_response();
            response.headers_mut().insert(
                HeaderName::from_static("x-mm-compat"),
                HeaderValue::from_static("custom"),
            );
            response
        }

        let app = Router::new()
            .route("/ok", get(ok))
            .route("/explicit", get(explicit))
            .layer(middleware::from_fn(normalize_compat_response));

        let ok_response = app
            .clone()
            .oneshot(Request::builder().uri("/ok").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(StatusCode::OK, ok_response.status());
        assert_eq!(
            Some("1"),
            ok_response
                .headers()
                .get("x-mm-compat")
                .and_then(|value| value.to_str().ok())
        );

        let explicit_response = app
            .oneshot(
                Request::builder()
                    .uri("/explicit")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            Some("custom"),
            explicit_response
                .headers()
                .get("x-mm-compat")
                .and_then(|value| value.to_str().ok())
        );
    }

    #[test]
    fn v4_router_builds_without_overlaps() {
        let _builder: fn(AppState, usize, usize, usize) -> axum::Router<AppState> =
            router_with_body_limits;
    }
}
