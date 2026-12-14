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
//! - it is recorded as a field on the `http.request` span;
//! - a valid inbound W3C `traceparent` is continued (and, when OTLP export is
//!   active, replaced with the request span's own context) so background work
//!   can resume the distributed trace.

use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;

use axum::extract::{MatchedPath, Request};
use axum::http::{Extensions, HeaderMap, HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::TraceContextExt;
use regex::Regex;
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use uuid::Uuid;

/// Canonical (lowercase) request and response header name.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

/// Inbound W3C trace context header.
pub const TRACEPARENT_HEADER: &str = "traceparent";

/// Longest client-supplied correlation id accepted from the wire.
pub const MAX_REQUEST_ID_LEN: usize = 128;

/// W3C Trace Context `traceparent` shape:
/// `version-trace_id-parent_id-trace_flags`, all lowercase hex.
///
/// This matches only the strict four-field v00 shape. Future W3C versions may
/// append fields; those are intentionally rejected here (strict v00 policy)
/// rather than partially parsed. The OpenTelemetry `TraceContextPropagator`
/// used by [`traceparent_parent_context`] is the second validation layer for
/// values that pass this check.
///
/// Version `ff` also matches the shape but is explicitly reserved/invalid per
/// W3C, so [`is_valid_traceparent`] rejects it separately.
static TRACEPARENT_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9a-f]{2}-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}$")
        .expect("traceparent regex is valid")
});

/// Correlation id resolved for the current request.
///
/// Stored in request extensions so it survives the WebSocket upgrade callback,
/// which runs in a new task and therefore cannot see the request task-local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestId(pub String);

/// Per-request correlation context exposed through a task-local.
///
/// `traceparent` carries the distributed-trace context that background work
/// (for example the email outbox/worker) should resume as a remote parent.
#[derive(Clone, Debug, Default)]
pub struct RequestContext {
    /// Correlation id resolved for the request.
    pub request_id: String,
    /// W3C `traceparent` for this request, when one can be established.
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

/// Return `true` when `candidate` is a usable W3C `traceparent`.
///
/// The value must match the strict W3C shape and must not carry an all-zero
/// trace id or parent span id, which are invalid per the specification.
pub fn is_valid_traceparent(candidate: &str) -> bool {
    if !TRACEPARENT_PATTERN.is_match(candidate) {
        return false;
    }

    // W3C reserves version `ff`; it is not a forward-compatible version and
    // OpenTelemetry rejects it, so reject it before parsing the ids.
    if candidate.starts_with("ff-") {
        return false;
    }

    let mut parts = candidate.split('-');
    let (_version, trace_id, span_id) = (parts.next(), parts.next(), parts.next());
    let (Some(trace_id), Some(span_id)) = (trace_id, span_id) else {
        return false;
    };

    !trace_id.bytes().all(|byte| byte == b'0') && !span_id.bytes().all(|byte| byte == b'0')
}

/// Build a remote-parent [`opentelemetry::Context`] from a `traceparent`.
///
/// Returns `None` for malformed or all-zero values so callers can fall back to
/// a root span.
pub fn traceparent_parent_context(traceparent: &str) -> Option<opentelemetry::Context> {
    if !is_valid_traceparent(traceparent) {
        return None;
    }

    let mut carrier = HashMap::new();
    carrier.insert(TRACEPARENT_HEADER.to_owned(), traceparent.to_owned());
    let context = opentelemetry_sdk::propagation::TraceContextPropagator::new().extract(&carrier);

    context.span().span_context().is_valid().then_some(context)
}

/// Read a valid inbound `traceparent` header, ignoring malformed values.
///
/// W3C requires a receiver to discard the whole trace context when more than
/// one `traceparent` value is present, so duplicate headers yield `None`
/// instead of silently selecting one of them.
fn inbound_traceparent(headers: &HeaderMap) -> Option<String> {
    let mut values = headers.get_all(TRACEPARENT_HEADER).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }

    value
        .to_str()
        .ok()
        .filter(|value| is_valid_traceparent(value))
        .map(str::to_owned)
}

/// Return a `traceparent` describing `span`'s own OpenTelemetry context.
///
/// Returns `None` when no OpenTelemetry layer is installed (for example when
/// OTLP export is disabled), because `Span::context` then yields the default,
/// invalid context.
fn traceparent_from_span(span: &tracing::Span) -> Option<String> {
    let context = span.context();
    let span_context = context.span().span_context().clone();
    if !span_context.is_valid() {
        return None;
    }

    Some(format!(
        "00-{}-{}-{:02x}",
        span_context.trace_id(),
        span_context.span_id(),
        span_context.trace_flags().to_u8()
    ))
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
    let inbound_traceparent = inbound_traceparent(request.headers());
    let span = tracing::info_span!(
        "http.request",
        request_id = %request_id,
        method = %method,
        matched_path = matched_path,
    );

    // Continue an upstream trace when the caller supplied a valid context. The
    // span records this as a remote parent; when OTLP is active the stored
    // context below is the span's own child context, so the task-local and the
    // span always agree.
    if let Some(parent) = inbound_traceparent
        .as_deref()
        .and_then(traceparent_parent_context)
    {
        if let Err(error) = span.set_parent(parent) {
            tracing::debug!(error = %error, "could not attach inbound traceparent to request span");
        }
    }

    let traceparent = if crate::telemetry::otlp_enabled() {
        traceparent_from_span(&span)
    } else {
        // Without an exporter there is no span context to derive, but a valid
        // upstream traceparent is still propagated to background work.
        inbound_traceparent
    };

    let mut context = RequestContext::new(request_id.clone());
    context.traceparent = traceparent;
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

    #[test]
    fn validates_w3c_traceparent_including_nonzero_ids() {
        const VALID: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        assert!(is_valid_traceparent(VALID));

        for invalid in [
            "",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01\n",
        ] {
            assert!(
                !is_valid_traceparent(invalid),
                "{invalid:?} must be rejected"
            );
        }
    }

    const VALID_TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

    #[test]
    fn accepts_version_00_traceparent() {
        assert!(is_valid_traceparent(VALID_TRACEPARENT));
    }

    #[test]
    fn rejects_reserved_version_ff() {
        assert!(!is_valid_traceparent(
            "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        ));
    }

    #[test]
    fn rejects_malformed_and_future_version_shapes() {
        for invalid in [
            // Missing / extra fields.
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
            // Wrong field widths / non-hex characters.
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-1",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01\n",
        ] {
            assert!(
                !is_valid_traceparent(invalid),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_all_zero_trace_and_span_ids() {
        for invalid in [
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        ] {
            assert!(
                !is_valid_traceparent(invalid),
                "{invalid:?} must be rejected"
            );
        }
    }

    #[test]
    fn ignores_duplicate_traceparent_headers() {
        let mut headers = HeaderMap::new();
        headers.append(
            TRACEPARENT_HEADER,
            HeaderValue::from_static(VALID_TRACEPARENT),
        );
        headers.append(
            TRACEPARENT_HEADER,
            HeaderValue::from_static("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
        );

        assert!(
            inbound_traceparent(&headers).is_none(),
            "multiple traceparent values must discard the whole context"
        );
    }

    #[test]
    fn reads_only_valid_traceparent_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(
            TRACEPARENT_HEADER,
            HeaderValue::from_static(VALID_TRACEPARENT),
        );
        assert_eq!(
            inbound_traceparent(&headers).as_deref(),
            Some(VALID_TRACEPARENT)
        );

        headers.insert(
            TRACEPARENT_HEADER,
            HeaderValue::from_static("00-00000000000000000000000000000000-0000000000000000-01"),
        );
        assert!(inbound_traceparent(&headers).is_none());
    }

    #[test]
    fn span_without_otel_layer_has_no_traceparent() {
        let span = tracing::info_span!("test.without.otel");
        assert!(traceparent_from_span(&span).is_none());
    }

    #[test]
    fn derives_traceparent_from_the_span_own_context() {
        use opentelemetry::trace::TracerProvider as _;
        use opentelemetry_sdk::trace::SdkTracerProvider;
        use tracing_subscriber::layer::SubscriberExt as _;

        let provider = SdkTracerProvider::builder().build();
        let tracer = provider.tracer("request-id-middleware-test");
        let subscriber =
            tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));

        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::info_span!("http.request");
            let traceparent = traceparent_from_span(&span).expect("OTel span should have context");
            assert!(is_valid_traceparent(&traceparent));

            let context = span.context();
            let span_context = context.span().span_context().clone();
            assert_eq!(
                traceparent,
                format!(
                    "00-{}-{}-{:02x}",
                    span_context.trace_id(),
                    span_context.span_id(),
                    span_context.trace_flags().to_u8()
                ),
                "stored traceparent must match the span's own context"
            );
        });
    }

    #[tokio::test]
    async fn task_local_scope_is_visible_to_inner_futures() {
        let mut context = RequestContext::new("scope-id");
        context.traceparent =
            Some("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_owned());
        let context = with_request_context(context, async {
            current_context().expect("context visible inside scope")
        })
        .await;
        assert_eq!(context.request_id, "scope-id");
        assert!(context.traceparent.is_some());
        assert_eq!(current_request_id(), None);
    }
}
