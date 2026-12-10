use crate::api::v4::extractors::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use axum::{
    routing::{get, put},
    Router,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/schemes", get(get_schemes).post(create_scheme))
        .route(
            "/schemes/{scheme_id}",
            get(get_scheme).put(patch_scheme).delete(delete_scheme),
        )
        .route("/schemes/{scheme_id}/patch", put(patch_scheme))
        .route("/schemes/{scheme_id}/teams", get(get_scheme_teams))
        .route("/schemes/{scheme_id}/channels", get(get_scheme_channels))
}

// Mattermost gates scheme routes on the system-console permissions
// `SysconsoleRead/WriteUserManagementPermissions`, `SysconsoleReadUserManagementTeams`,
// and `SysconsoleReadUserManagementChannels`, which map exactly to
// `SYSTEM_MANAGE`. RustChat has no permission-scheme store, and under-granting
// is forbidden, so every scheme route is tightened to `SYSTEM_MANAGE`.
// `patch_scheme` serves both `PUT /schemes/{id}` and `PUT /schemes/{id}/patch`.
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to manage permission schemes".to_string(),
        ));
    }
    Ok(())
}

/// GET /api/v4/schemes
async fn get_schemes(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// POST /api/v4/schemes
async fn create_scheme(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// GET /api/v4/schemes/{scheme_id}
async fn get_scheme(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// PUT /api/v4/schemes/{scheme_id}/patch
async fn patch_scheme(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// DELETE /api/v4/schemes/{scheme_id}
async fn delete_scheme(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// GET /api/v4/schemes/{scheme_id}/teams
async fn get_scheme_teams(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}

/// GET /api/v4/schemes/{scheme_id}/channels
async fn get_scheme_channels(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("schemes"))
}
