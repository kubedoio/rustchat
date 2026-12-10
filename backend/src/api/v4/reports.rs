use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::ApiResult;
use axum::{
    extract::State,
    response::Response,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/reports/users", get(get_user_reports))
        .route("/reports/users/count", get(get_user_reports_count))
        .route(
            "/reports/users/export",
            post(export_user_reports).get(export_user_reports_legacy),
        )
        .route(
            "/reports/posts",
            post(get_post_reports).get(get_post_reports_legacy),
        )
        .route("/audit_logs/certificate", get(get_audit_cert))
}

#[derive(Debug, Deserialize)]
struct PostsReportRequest {
    channel_id: Option<String>,
}

fn ensure_system_manage(auth: &crate::api::v4::extractors::MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(crate::error::AppError::Forbidden(
            "Insufficient permissions to access reports".to_string(),
        ));
    }

    Ok(())
}

/// `GET /reports/users`
///
/// Mattermost 9.5 requires `SysconsoleReadUserManagementUsers` (`report.go`),
/// which maps to RustChat's `SYSTEM_MANAGE`. User reporting itself is not
/// implemented in this build, so authorized callers get the standard 501.
async fn get_user_reports(auth: crate::api::v4::extractors::MmAuthUser) -> ApiResult<Response> {
    ensure_system_manage(&auth)?;

    Ok(crate::api::v4::stubs::unsupported("reports"))
}

/// `GET /reports/users/count`
///
/// Mattermost 9.5's `getUserCountForReporting` requires
/// `SysconsoleReadUserManagementUsers` with `SetPermissionError`, which maps to
/// RustChat's `SYSTEM_MANAGE`. The count is not implemented in this build, so
/// authorized callers get the standard 501 instead of a fabricated `0`.
async fn get_user_reports_count(
    auth: crate::api::v4::extractors::MmAuthUser,
) -> ApiResult<Response> {
    ensure_system_manage(&auth)?;

    Ok(crate::api::v4::stubs::unsupported("reports"))
}

/// `POST /api/v4/reports/users/export`
///
/// Mattermost 9.5 has no user-report export route; current upstream gates it on
/// `IsSystemAdmin`/`PermissionManageSystem`, which maps to `SYSTEM_MANAGE`. The
/// export is not implemented here, so authorized callers get the standard 501.
async fn export_user_reports(auth: crate::api::v4::extractors::MmAuthUser) -> ApiResult<Response> {
    ensure_system_manage(&auth)?;

    Ok(crate::api::v4::stubs::unsupported("reports"))
}

/// `GET /api/v4/reports/users/export`
///
/// Temporary compatibility shim for legacy RustChat GET behavior. Gated on the
/// same `SYSTEM_MANAGE` permission as the POST form before returning 501.
async fn export_user_reports_legacy(
    auth: crate::api::v4::extractors::MmAuthUser,
) -> ApiResult<Response> {
    ensure_system_manage(&auth)?;
    Ok(crate::api::v4::stubs::unsupported("reports"))
}

/// POST /api/v4/reports/posts
async fn get_post_reports(
    State(_state): State<AppState>,
    auth: crate::api::v4::extractors::MmAuthUser,
    Json(payload): Json<PostsReportRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    ensure_system_manage(&auth)?;

    let channel_id = payload.channel_id.unwrap_or_default();
    if channel_id.trim().is_empty() {
        return Err(crate::error::AppError::BadRequest(
            "channel_id is required".to_string(),
        ));
    }

    Ok(Json(json!({
        "posts": {},
        "next_cursor": serde_json::Value::Null
    })))
}

/// Temporary compatibility shim for legacy RustChat GET behavior.
async fn get_post_reports_legacy(
    State(_state): State<AppState>,
    auth: crate::api::v4::extractors::MmAuthUser,
) -> ApiResult<Json<serde_json::Value>> {
    ensure_system_manage(&auth)?;
    Ok(Json(json!({
        "posts": {},
        "next_cursor": serde_json::Value::Null
    })))
}

/// `GET /api/v4/audit_logs/certificate`
///
/// Absent from the Mattermost 9.5 core route set; the audit-log signing
/// certificate is an admin compliance operation, gated on `SYSTEM_MANAGE`
/// here. Certificate retrieval is not implemented, so authorized callers get
/// the standard 501.
async fn get_audit_cert(auth: crate::api::v4::extractors::MmAuthUser) -> ApiResult<Response> {
    ensure_system_manage(&auth)?;
    Ok(crate::api::v4::stubs::unsupported("audit_certificate"))
}
