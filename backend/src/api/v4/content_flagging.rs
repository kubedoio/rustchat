use crate::api::v4::extractors::MmAuthUser;
use crate::api::v4::stubs::unsupported;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::parse_mm_or_uuid;
use axum::{
    extract::{Path, State},
    middleware,
    routing::{get, post, put},
    Router,
};

pub fn router(state: AppState) -> Router<AppState> {
    let search_routes = Router::new()
        .route(
            "/content_flagging/team/{team_id}/reviewers/search",
            get(search_content_flagging_reviewers),
        )
        .layer(middleware::from_fn_with_state(
            state,
            crate::middleware::rate_limit::search_ip_rate_limit,
        ));

    Router::new()
        .route(
            "/content_flagging/flag/config",
            get(get_content_flagging_flag_config),
        )
        .route(
            "/content_flagging/team/{team_id}/status",
            get(get_content_flagging_team_status),
        )
        .route(
            "/content_flagging/post/{post_id}/flag",
            post(flag_content_post),
        )
        .route("/content_flagging/fields", get(get_content_flagging_fields))
        .route(
            "/content_flagging/post/{post_id}/field_values",
            get(get_content_flagging_post_field_values),
        )
        .route(
            "/content_flagging/post/{post_id}",
            get(get_content_flagging_post),
        )
        .route(
            "/content_flagging/post/{post_id}/remove",
            put(remove_content_flagging_post),
        )
        .route(
            "/content_flagging/post/{post_id}/keep",
            put(keep_content_flagging_post),
        )
        .route("/content_flagging/config", get(get_content_flagging_config))
        .route(
            "/content_flagging/post/{post_id}/assign/{content_reviewer_id}",
            post(assign_content_flagging_post),
        )
        .merge(search_routes)
}

/// Reject callers without `system:manage` before a compatibility stub returns
/// its standard 501. Unsupported system-admin routes must still forbid plain
/// members rather than advertise the endpoint as merely unimplemented.
fn ensure_system_manage(auth: &MmAuthUser) -> ApiResult<()> {
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::Forbidden(
            "Insufficient permissions to manage system settings".to_string(),
        ));
    }
    Ok(())
}

// Content flagging
//
// Content flagging is absent from the Mattermost 9.5 checkout, so Mattermost
// `master` `server/channels/api4/content_flagging.go` is the reference for
// this surface. RustChat does not model the per-team content reviewer role, so
// the reviewer-only routes cannot use `requireTeamContentReviewer`; they are
// tightened to `SYSTEM_MANAGE` instead of being under-granted to a plain
// session. The config read maps directly to Mattermost's
// `PermissionManageSystem`. Every gated route below returns the standard 501
// once the caller clears the gate.
//
// `GET /content_flagging/team/{team_id}/status` mirrors `PermissionViewTeam`
// via `SessionHasPermissionToTeam` and therefore only requires team
// membership. `GET /content_flagging/fields` and
// `POST /content_flagging/post/{post_id}/flag` are session-only in Mattermost:
// they have no permission check beyond the session plus channel/post
// authorization against a flagging store that does not exist in this build,
// so the session gate is the honest boundary.

/// GET /api/v4/content_flagging/config
async fn get_content_flagging_config(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/flag/config
async fn get_content_flagging_flag_config(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/post/{post_id}
async fn get_content_flagging_post(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/post/{post_id}/field_values
async fn get_content_flagging_post_field_values(
    auth: MmAuthUser,
) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// PUT /api/v4/content_flagging/post/{post_id}/keep
async fn keep_content_flagging_post(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// PUT /api/v4/content_flagging/post/{post_id}/remove
async fn remove_content_flagging_post(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/team/{team_id}/reviewers/search
async fn search_content_flagging_reviewers(
    auth: MmAuthUser,
) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// POST /api/v4/content_flagging/post/{post_id}/assign/{content_reviewer_id}
async fn assign_content_flagging_post(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    ensure_system_manage(&auth)?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/team/{team_id}/status
async fn get_content_flagging_team_status(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(team_id): Path<String>,
) -> ApiResult<axum::response::Response> {
    let team_id = parse_mm_or_uuid(&team_id).ok_or(AppError::InvalidTeamId)?;
    crate::api::v4::teams::ensure_team_member(&state, team_id, auth.user_id).await?;
    Ok(unsupported("content_flagging"))
}

/// GET /api/v4/content_flagging/fields
async fn get_content_flagging_fields(_auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("content_flagging"))
}

/// POST /api/v4/content_flagging/post/{post_id}/flag
async fn flag_content_post(_auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    Ok(unsupported("content_flagging"))
}
