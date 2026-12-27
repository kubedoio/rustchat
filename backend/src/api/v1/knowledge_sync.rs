use uuid::Uuid;

use crate::api::AppState;
use crate::error::{ApiResult, AppError};
use crate::services::outbound_http::OutboundPolicy;
use crate::services::sync::rustshare::client as rustshare_client;

pub(crate) fn rustshare_outbound_policy(state: &AppState) -> ApiResult<OutboundPolicy> {
    OutboundPolicy::with_trusted_hosts(&state.config.integrations.rustshare.trusted_hosts).map_err(
        |error| {
            tracing::error!(error = %error, "invalid RustShare trusted host configuration");
            AppError::Internal("Sync is misconfigured".to_string())
        },
    )
}

/// Reject sync source configs that the backend must not contact.
///
/// The orchestrator re-checks at request time because DNS can change. This
/// returns an immediate 4xx instead of persisting an invalid source.
pub(crate) fn validate_sync_source_config(
    source_type: Option<&str>,
    config: &serde_json::Value,
    policy: &OutboundPolicy,
) -> ApiResult<()> {
    let base_url = config.get("base_url");
    if base_url.is_none() && source_type != Some("rustshare") {
        return Ok(());
    }
    let base_url = base_url
        .and_then(|value| value.as_str())
        .ok_or_else(|| AppError::BadRequest("Sync source config requires base_url".to_string()))?;
    rustshare_client::validate_base_url(base_url, policy).map_err(|_| {
        AppError::BadRequest(
            "Sync source base_url must be a public http(s) URL without query or fragment, \
             or a host listed in RUSTCHAT_INTEGRATIONS_RUSTSHARE_TRUSTED_HOSTS"
                .to_string(),
        )
    })?;
    Ok(())
}

/// Map sync failures without echoing upstream content or transport details.
pub(crate) fn sync_error_response(
    sync_source_id: Uuid,
    error: crate::services::sync::rustshare::orchestrator::SyncError,
) -> AppError {
    use crate::services::sync::rustshare::{client::RustShareError, orchestrator::SyncError};
    let upstream_status = match &error {
        SyncError::RustShare(RustShareError::ApiError { status }) => Some(*status),
        _ => None,
    };
    tracing::error!(%sync_source_id, upstream_status = ?upstream_status, "RustShare sync failed");
    match error {
        SyncError::RustShare(RustShareError::Outbound(_)) => AppError::BadRequest(
            "Sync source base_url is not allowed by the outbound request policy".to_string(),
        ),
        SyncError::RustShare(RustShareError::ApiError { status }) => {
            AppError::Internal(format!("Sync failed: RustShare returned HTTP {status}"))
        }
        _ => AppError::Internal("Sync failed".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_source_config_rejects_internal_base_urls() {
        let policy = OutboundPolicy::public_only();
        let cfg = |url: &str| serde_json::json!({ "base_url": url, "folder_id": "a" });

        for url in [
            "http://169.254.169.254/latest/meta-data/#",
            "http://127.0.0.1",
            "http://rustshare:8080",
            "https://share.example.com/?",
        ] {
            assert!(
                validate_sync_source_config(Some("rustshare"), &cfg(url), &policy).is_err(),
                "{url} must be rejected"
            );
            assert!(
                validate_sync_source_config(None, &cfg(url), &policy).is_err(),
                "{url} must be rejected on update"
            );
        }
        assert!(
            validate_sync_source_config(Some("rustshare"), &serde_json::json!({}), &policy)
                .is_err(),
            "rustshare sources need a base_url"
        );
        assert!(
            validate_sync_source_config(Some("rustshare"), &cfg("https://1.1.1.1"), &policy)
                .is_ok()
        );

        let trusted = OutboundPolicy::with_trusted_hosts(&["rustshare:8080"]).unwrap();
        assert!(validate_sync_source_config(
            Some("rustshare"),
            &cfg("http://rustshare:8080"),
            &trusted
        )
        .is_ok());
    }

    #[test]
    fn sync_errors_report_only_upstream_status() {
        use crate::services::sync::rustshare::{client::RustShareError, orchestrator::SyncError};
        let error = sync_error_response(
            Uuid::nil(),
            SyncError::RustShare(RustShareError::ApiError { status: 404 }),
        );
        assert!(error.to_string().contains("404"));
    }
}
