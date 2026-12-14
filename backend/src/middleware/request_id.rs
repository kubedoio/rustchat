//! Request correlation middleware
//!
//! Resolves a correlation id for every HTTP request and makes it available to
//! the rest of the request:
//!
//! - a client-supplied `X-Request-ID` is accepted only when it is a bounded,
//!   safe token (`^[A-Za-z0-9._-]{1,128}$`); everything else is replaced by a
//!   fresh UUIDv4 so hostile input is never echoed back;
//! - the resolved id is stored in request extensions as [`RequestId`], so
//!   handlers (including the WebSocket handshake) can read it without relying
//!   on the task-local;
//! - it is reflected on the `X-Request-ID` response header, including error,
//!   panic and unmatched-route responses, because the middleware is the
//!   outermost layer;
//! - the inner service runs inside the [`RequestContext`] task-local scope for
//!   the whole request future;
//! - it is recorded as a field on the `http.request` span.

use std::future::Future;

use axum::extract::{MatchedPath, Request};
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use tracing::Instrument;
use uuid::Uuid;

/// Canonical (lowercase) request and response header name.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Longest client-supplied correlation id accepted from the wire.
pub const MAX_REQUEST_ID_LEN: usize = 128;

/// Correlation id resolved for the current request.
///
/// Stored in request extensions so it survives the WebSocket upgrade callback,
/// which runs in a new task and therefore cannot see the request task-local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestId(pub String);

/// Per-request correlation context exposed through a task-local.
///
/// `traceparent` is intentionally unused for now: it reserves the shape needed
/// by the follow-up outbox/OTLP work without changing this middleware's
/// contract.
#[derive(Clone, Debug, Default)]
pub struct RequestContext {
    /// Correlation id resolved for the request.
    pub request_id: String,
    /// Reserved for upstream distributed-trace context (W3C `traceparent`).
    pub traceparent: Option<String>,
}

impl RequestContext {
    /// Build a context that carries only a correlation id.
    pub fn new(request_id: impl Into<String>) -> Self {
        Self {
            request_id: request_id.into(),
            traceparent: None,
        }
    }
}

tokio::task_local! {
    static REQUEST_CONTEXT: RequestContext;
}

/// Return `true` when `candidate` is an acceptable correlation id.
///
/// Only `[A-Za-z0-9._-]` is allowed and the value must be 1..=128 bytes. This
/// rejects CR/LF (header injection), spaces, path separators and unbounded
/// client values.
pub fn is_valid_request_id(candidate: &str) -> bool {
    !candidate.is_empty()
        && candidate.len() <= MAX_REQUEST_ID_LEN
        && candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Resolve the correlation id for a request from its inbound headers.
///
/// An inbound `X-Request-ID` is used only when it passes
/// [`is_valid_request_id`]; otherwise a UUIDv4 is generated.
pub fn resolve_request_id(headers: &HeaderMap) -> String {
    headers
        .get(REQUEST_ID_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| is_valid_request_id(value))
        .map(str::to_owned)
        .unwrap_or_else(|| Uuid::new_v4().to_string())
}

/// Read the correlation id inserted by [`middleware`].
pub fn request_id_from_extensions(extensions: &Extensions) -> Option<String> {
    extensions.get::<RequestId>().map(|id| id.0.clone())
}

/// Return the correlation context of the current request, if any.
///
/// Only code running inside the request future sees this; tasks spawned with
/// `tokio::spawn` do not inherit task-locals and must be passed the id
/// explicitly.
pub fn current_context() -> Option<RequestContext> {
    REQUEST_CONTEXT.try_with(Clone::clone).ok()
}

/// Return the correlation id of the current request, if any.
pub fn current_request_id() -> Option<String> {
    current_context().map(|context| context.request_id)
}

/// Run `future` inside the given correlation context.
pub async fn with_request_context<F>(context: RequestContext, future: F) -> F::Output
where
    F: Future,
{
    REQUEST_CONTEXT.scope(context, future).await
}

/// Correlation middleware.
///
/// Must be registered outside `TraceLayer` so the request span it creates is
/// the only `http.request` span and already carries `request_id`.
pub async fn middleware(mut request: Request, next: Next) -> Response {
    let request_id = resolve_request_id(request.headers());
    request
        .extensions_mut()
        .insert(RequestId(request_id.clone()));

    // Routing has already matched by the time `Router::layer` middleware runs,
    // including routes added with `.nest(...)`, so `MatchedPath` is the full
    // route template. Fall back to a constant for unmatched requests instead of
    // ever logging a raw URI (paths such as /api/v4/hooks/<token> embed
    // credentials).
    let matched_path = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or("<unknown>");
    let method = request.method().as_str().to_owned();
    let span = tracing::info_span!(
        "http.request",
        request_id = %request_id,
        method = %method,
        matched_path = matched_path,
    );

    let context = RequestContext::new(request_id.clone());
    let response = with_request_context(context, next.run(request).instrument(span)).await;

    attach_request_id(response, &request_id)
}

fn attach_request_id(mut response: Response, request_id: &str) -> Response {
    // `request_id` is either a validated token or a UUID, so this cannot fail;
    // if it somehow did, dropping the header is safer than panicking.
    if let Ok(value) = HeaderValue::from_str(request_id) {
        response
            .headers_mut()
            .insert(HeaderName::from_static(REQUEST_ID_HEADER), value);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_bounded_token_charset() {
        for candidate in [
            "a",
            "req-123",
            "trace_id.42",
            "A".repeat(MAX_REQUEST_ID_LEN).as_str(),
        ] {
            assert!(
                is_valid_request_id(candidate),
                "{candidate:?} should be accepted"
            );
        }
    }

    #[test]
    fn rejects_hostile_and_oversized_values() {
        let oversized = "a".repeat(MAX_REQUEST_ID_LEN + 1);
        for candidate in [
            "",
            "has space",
            "new\nline",
            "carriage\rreturn",
            "tab\there",
            "../etc/passwd",
            "a/b",
            "semi;colon",
            "ünïcode",
            oversized.as_str(),
        ] {
            assert!(
                !is_valid_request_id(candidate),
                "{candidate:?} should be rejected"
            );
        }
    }

    #[test]
    fn resolves_valid_header_and_generates_for_invalid() {
        let mut headers = HeaderMap::new();
        headers.insert(REQUEST_ID_HEADER, HeaderValue::from_static("client-id.1"));
        assert_eq!(resolve_request_id(&headers), "client-id.1");

        headers.insert(REQUEST_ID_HEADER, HeaderValue::from_static("../bad path"));
        let generated = resolve_request_id(&headers);
        assert_ne!(generated, "../bad path");
        assert_eq!(Uuid::parse_str(&generated).unwrap().get_version_num(), 4);
    }

    #[tokio::test]
    async fn task_local_scope_is_visible_to_inner_futures() {
        let id = with_request_context(RequestContext::new("scope-id"), async {
            current_request_id()
        })
        .await;
        assert_eq!(id.as_deref(), Some("scope-id"));
        assert_eq!(current_request_id(), None);
    }
}
