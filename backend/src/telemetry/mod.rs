//! Telemetry module for rustchat
//!
//! Provides structured logging, tracing, and metrics setup.
//!
//! OTLP export is optional and strictly opt-in: when
//! `OTEL_EXPORTER_OTLP_ENDPOINT` is set a batch span exporter is layered on
//! top of the existing JSON formatter. When it is unset the process keeps the
//! exact same JSON-only subscriber as before (no exporter, no background
//! thread, no global provider).

pub mod metrics;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{Protocol, WithExportConfig};
use opentelemetry_sdk::{trace::SdkTracerProvider, Resource};
use tracing_subscriber::{
    fmt::{self, format::FmtSpan},
    layer::SubscriberExt,
    util::SubscriberInitExt,
    EnvFilter,
};

/// Environment variable that enables OTLP export when non-empty.
pub const OTEL_EXPORTER_OTLP_ENDPOINT_ENV: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";
/// Environment variable that overrides the reported service name.
pub const OTEL_SERVICE_NAME_ENV: &str = "OTEL_SERVICE_NAME";
/// Environment variable that selects the OTLP transport.
pub const OTEL_EXPORTER_OTLP_PROTOCOL_ENV: &str = "OTEL_EXPORTER_OTLP_PROTOCOL";

/// Service name reported when `OTEL_SERVICE_NAME` is unset.
pub const DEFAULT_SERVICE_NAME: &str = "rustchat";

/// Upper bound on how long shutdown may spend flushing spans.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Set once by [`init`] when an exporter was actually installed.
static OTLP_ENABLED: AtomicBool = AtomicBool::new(false);

/// Handle owning the optional OTLP tracer provider.
///
/// There is no custom `Drop` implementation. The guard keeps an
/// [`SdkTracerProvider`] alive for the life of the process while the
/// tracing-opentelemetry layer holds a tracer cloned from it. Call
/// [`TelemetryGuard::shutdown`] on the process exit path to flush buffered
/// spans and mark the provider shut down; dropping the guard without calling
/// `shutdown` relies on the last provider/tracer reference being released,
/// which may skip buffered spans.
#[derive(Default)]
pub struct TelemetryGuard {
    tracer_provider: Option<SdkTracerProvider>,
}

impl TelemetryGuard {
    /// Return `true` when this guard owns an installed OTLP provider.
    pub fn otlp_enabled(&self) -> bool {
        self.tracer_provider.is_some()
    }

    /// Flush and shut down the OTLP exporter, bounded by [`SHUTDOWN_TIMEOUT`].
    ///
    /// The blocking flush runs on a worker thread so a hung collector can
    /// never stall process exit. Errors and timeouts are logged and swallowed:
    /// telemetry must not fail a shutdown.
    pub async fn shutdown(self) {
        let Some(tracer_provider) = self.tracer_provider else {
            return;
        };

        let flush = tokio::task::spawn_blocking(move || tracer_provider.shutdown());
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, flush).await {
            Ok(Ok(Ok(()))) => tracing::info!("OTLP span exporter flushed on shutdown"),
            Ok(Ok(Err(error))) => {
                tracing::warn!(error = %error, "OTLP span exporter reported an error on shutdown")
            }
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "OTLP span exporter shutdown task failed")
            }
            Err(_) => tracing::warn!(
                timeout_secs = SHUTDOWN_TIMEOUT.as_secs(),
                "OTLP span exporter shutdown timed out; continuing exit"
            ),
        }
    }
}

/// Return `true` when an OTLP exporter is installed in this process.
///
/// Used by background jobs (for example the email worker) to decide whether a
/// stored `traceparent` can be resumed as a remote parent. Without an exporter
/// they keep the pre-OTLP behaviour of starting a root span.
pub fn otlp_enabled() -> bool {
    OTLP_ENABLED.load(Ordering::Relaxed)
}

/// Initialize telemetry (logging and tracing)
pub fn init(log_level: &str) -> TelemetryGuard {
    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(log_level));

    let fmt_layer = fmt::layer()
        .with_target(true)
        .with_thread_ids(true)
        .with_span_events(FmtSpan::NEW | FmtSpan::CLOSE)
        .json();

    let mut guard = TelemetryGuard::default();
    let mut otlp_error: Option<String> = None;

    let otlp_layer = if let Some(endpoint) = otlp_endpoint_from_env() {
        match build_tracer_provider(&endpoint) {
            Ok(tracer_provider) => {
                let tracer = tracer_provider.tracer(DEFAULT_SERVICE_NAME);
                OTLP_ENABLED.store(true, Ordering::Relaxed);
                guard.tracer_provider = Some(tracer_provider);
                Some(tracing_opentelemetry::layer().with_tracer(tracer))
            }
            Err(error) => {
                otlp_error = Some(error);
                None
            }
        }
    } else {
        None
    };

    tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer)
        .with(otlp_layer)
        .init();

    if let Some(error) = otlp_error {
        tracing::warn!(
            error = %error,
            "OTLP export requested but the exporter could not be built; continuing with JSON logs only"
        );
    }

    // Only warn about the transport when an exporter is genuinely active: with
    // OTLP disabled (the default) the protocol variable has no effect.
    if guard.otlp_enabled() {
        if let Some(protocol) = unsupported_protocol_from_env() {
            tracing::warn!(
                protocol = %protocol,
                "OTEL_EXPORTER_OTLP_PROTOCOL is not supported by this build; exporting with http/protobuf"
            );
        }
    }

    guard
}

/// Read the configured OTLP endpoint, treating whitespace as unset.
fn otlp_endpoint_from_env() -> Option<String> {
    std::env::var(OTEL_EXPORTER_OTLP_ENDPOINT_ENV)
        .ok()
        .map(|endpoint| endpoint.trim().to_owned())
        .filter(|endpoint| !endpoint.is_empty())
}

/// Return the configured protocol when it is not one this build supports.
///
/// Only the HTTP/protobuf transport is compiled in; `grpc` and other values
/// are reported (after the subscriber exists so the warning is visible) and
/// the exporter falls back to HTTP rather than disabling tracing entirely.
fn unsupported_protocol_from_env() -> Option<String> {
    let protocol = std::env::var(OTEL_EXPORTER_OTLP_PROTOCOL_ENV).ok()?;
    let protocol = protocol.trim();
    if protocol.is_empty()
        || protocol.eq_ignore_ascii_case("http/protobuf")
        || protocol.eq_ignore_ascii_case("http/proto")
    {
        None
    } else {
        Some(protocol.to_owned())
    }
}

/// Validate the configured OTLP endpoint before constructing an exporter.
///
/// A malformed endpoint (no scheme, unsupported scheme, missing host) must
/// degrade to stdio-only logging, never abort startup. `https` is supported by
/// the rustls-backed blocking client; `http` remains available for local
/// collectors.
fn validate_otlp_endpoint(endpoint: &str) -> Result<(), String> {
    if !endpoint.contains("://") {
        return Err(format!(
            "invalid {OTEL_EXPORTER_OTLP_ENDPOINT_ENV} {endpoint:?}: missing scheme (expected http:// or https://)"
        ));
    }

    let parsed = url::Url::parse(endpoint).map_err(|error| {
        format!("invalid {OTEL_EXPORTER_OTLP_ENDPOINT_ENV} {endpoint:?}: {error}")
    })?;

    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(format!(
                "unsupported {OTEL_EXPORTER_OTLP_ENDPOINT_ENV} scheme {scheme:?} in {endpoint:?}; only http and https are supported"
            ))
        }
    }

    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(format!(
            "{OTEL_EXPORTER_OTLP_ENDPOINT_ENV} {endpoint:?} is missing a host"
        ));
    }

    Ok(())
}

/// Resolve the OTLP/HTTP trace signal URL from a configured endpoint.
///
/// A bare collector base URL (`http://collector:4318`) or one ending in `/`
/// receives the default `/v1/traces` path. An explicit signal URL such as
/// `http://collector:4318/v1/traces` (or any other non-root path) is preserved
/// so operators can point at a gateway prefix.
fn resolved_signal_endpoint(endpoint: &str) -> String {
    let Ok(mut url) = url::Url::parse(endpoint) else {
        return endpoint.to_owned();
    };

    if url.path().is_empty() || url.path() == "/" {
        url.set_path("/v1/traces");
        url.to_string()
    } else {
        endpoint.to_owned()
    }
}

fn build_tracer_provider(endpoint: &str) -> Result<SdkTracerProvider, String> {
    validate_otlp_endpoint(endpoint)?;

    let signal_endpoint = resolved_signal_endpoint(endpoint);

    let service_name = std::env::var(OTEL_SERVICE_NAME_ENV)
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| DEFAULT_SERVICE_NAME.to_owned());

    let exporter = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_endpoint(signal_endpoint)
        .with_protocol(Protocol::HttpBinary)
        .build()
        .map_err(|error| error.to_string())?;

    let resource = Resource::builder().with_service_name(service_name).build();

    Ok(SdkTracerProvider::builder()
        .with_resource(resource)
        .with_batch_exporter(exporter)
        .build())
}

/// Create a tracing span for a request
#[macro_export]
macro_rules! request_span {
    ($request_id:expr) => {
        tracing::info_span!("request", request_id = %$request_id)
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_http_and_https_endpoints() {
        for endpoint in [
            "http://127.0.0.1:4318",
            "https://collector.example.com:4318",
            "https://collector.example.com/otlp",
        ] {
            assert!(
                validate_otlp_endpoint(endpoint).is_ok(),
                "{endpoint:?} should be accepted"
            );
        }
    }

    #[test]
    fn rejects_malformed_or_unsupported_endpoints() {
        for endpoint in [
            "",
            "127.0.0.1:4318",
            "collector.example.com:4318",
            "ftp://collector.example.com",
            "grpc://collector.example.com:4317",
            "https://",
        ] {
            assert!(
                validate_otlp_endpoint(endpoint).is_err(),
                "{endpoint:?} should be rejected"
            );
        }
    }

    #[test]
    fn resolves_default_trace_signal_path_for_base_endpoints() {
        assert_eq!(
            resolved_signal_endpoint("http://collector:4318"),
            "http://collector:4318/v1/traces"
        );
        assert_eq!(
            resolved_signal_endpoint("http://collector:4318/"),
            "http://collector:4318/v1/traces"
        );
        assert_eq!(
            resolved_signal_endpoint("https://collector.example.com:4318"),
            "https://collector.example.com:4318/v1/traces"
        );
    }

    #[test]
    fn preserves_explicit_trace_signal_endpoints() {
        for endpoint in [
            "http://collector:4318/v1/traces",
            "https://collector.example.com/otlp/v1/traces",
            "http://gateway.example.com/custom/otlp",
        ] {
            assert_eq!(
                resolved_signal_endpoint(endpoint),
                endpoint,
                "explicit signal path must not be rewritten"
            );
        }
    }
}
