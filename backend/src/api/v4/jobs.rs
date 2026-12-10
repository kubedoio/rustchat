use crate::api::v4::extractors::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use serde_json::json;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/jobs", get(get_jobs))
        .route("/jobs/{job_id}", get(get_job))
        .route("/jobs/{job_id}/download", get(download_job_data))
        .route("/jobs/{job_id}/cancel", post(cancel_job))
        .route("/jobs/type/{type}", get(get_jobs_by_type))
        .route("/jobs/{job_id}/status", get(get_job_status))
}

/// GET /api/v4/jobs
async fn get_jobs(
    State(state): State<AppState>,
    _auth: crate::api::v4::extractors::MmAuthUser,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    // Fetch jobs from DB
    #[allow(clippy::type_complexity)]
    let jobs: Vec<(uuid::Uuid, String, String, i32, serde_json::Value, Option<i32>, chrono::DateTime<chrono::Utc>)> = sqlx::query_as(
        "SELECT id, type, status, priority, data, progress, created_at FROM jobs ORDER BY created_at DESC LIMIT 100"
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();

    let jobs_json: Vec<serde_json::Value> = jobs
        .into_iter()
        .map(
            |(id, job_type, status, priority, data, progress, created_at)| {
                json!({
                    "id": crate::mattermost_compat::id::encode_mm_id(id),
                    "type": job_type,
                    "status": status,
                    "priority": priority,
                    "data": data,
                    "progress": progress.unwrap_or(0),
                    "create_at": created_at.timestamp_millis(),
                })
            },
        )
        .collect();

    Ok(Json(jobs_json))
}

// Mattermost gates job routes on per-job-type permissions. RustChat has no job
// store to resolve a job's type before authorization, and under-granting is
// forbidden, so every job-inspection route is tightened to `SYSTEM_MANAGE`.
// The implemented `GET /jobs` list route is intentionally left unchanged.
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to inspect system jobs".to_string(),
        ));
    }
    Ok(())
}

/// GET /api/v4/jobs/{job_id}
async fn get_job(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("jobs"))
}

/// GET /api/v4/jobs/{job_id}/download
async fn download_job_data(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("jobs"))
}

/// POST /api/v4/jobs/{job_id}/cancel
async fn cancel_job(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("jobs"))
}

/// GET /api/v4/jobs/type/{type}
async fn get_jobs_by_type(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("jobs"))
}

/// GET /api/v4/jobs/{job_id}/status
async fn get_job_status(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("jobs"))
}
