use crate::api::v4::extractors::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use axum::{routing::get, Router};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/imports", get(list_imports).post(create_import))
        .route("/imports/{import_name}", get(get_import))
        .route("/exports", get(list_exports).post(create_export))
        .route(
            "/exports/{export_name}",
            get(get_export).delete(delete_export),
        )
}

// Mattermost gates export routes on `PermissionManageSystem`, and import routes
// on `PermissionManageSystem` plus `IsSystemAdmin`; the POST and GET-by-name
// import forms are absent from 9.5. RustChat has no import/export store to
// evaluate that ownership, and under-granting is forbidden, so every route is
// tightened to `SYSTEM_MANAGE`.
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to manage system imports and exports".to_string(),
        ));
    }
    Ok(())
}

async fn list_imports(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("imports"))
}

async fn create_import(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("imports"))
}

async fn get_import(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("imports"))
}

async fn list_exports(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("exports"))
}

async fn create_export(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("exports"))
}

async fn get_export(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("exports"))
}

async fn delete_export(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("exports"))
}
