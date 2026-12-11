use axum::{body::Bytes, extract::State, http::HeaderMap, Json};
use serde::Deserialize;

use super::MmAuthUser;
use crate::api::AppState;
use crate::auth::policy::permissions;
use crate::auth::{hash_password, verify_password};
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::parse_mm_or_uuid;
use crate::models::User;
use crate::repositories::{SessionRepository, SystemRepository, UserRepository};
use crate::services::session_revocation::{
    password_change_db_error, publish_password_change_revocation, record_password_change_audit,
    revoke_all_sessions_and_publish,
};

#[derive(Deserialize)]
pub struct UserRolesRequest {
    pub roles: String,
}

pub async fn update_user_roles(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
    Json(input): Json<UserRolesRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    // Only system admins can grant system_admin role - prevents org_admin self-escalation
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }
    let user_id = parse_mm_or_uuid(&user_id).ok_or_else(|| AppError::InvalidUserId)?;
    let role = if input.roles.contains("system_admin") {
        "system_admin"
    } else {
        "member"
    };

    UserRepository::new(&state.db)
        .update_role(user_id, role)
        .await?;

    Ok(super::status_ok())
}

#[derive(Deserialize)]
pub struct UserActiveRequest {
    pub active: bool,
}

pub async fn update_user_active(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
    Json(input): Json<UserActiveRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user_id = parse_mm_or_uuid(&user_id).ok_or_else(|| AppError::InvalidUserId)?;
    if !auth.can_access_owned(user_id, &permissions::USER_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }
    UserRepository::new(&state.db)
        .update_active(user_id, input.active)
        .await?;

    // Deactivation must invalidate every issued token and close live sockets,
    // not merely flip `is_active`. The existing revoke-all path bumps the
    // token version atomically with row revocation and publishes `auth:revoke`.
    if !input.active {
        revoke_all_sessions_and_publish(&state, user_id, "deactivated")
            .await
            .map_err(|_| {
                AppError::ServiceUnavailable("session revocation unavailable".to_string())
            })?;
    }

    Ok(super::status_ok())
}

pub async fn demote_user(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !auth.has_permission(&permissions::USER_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }
    let user_id = parse_mm_or_uuid(&user_id).ok_or_else(|| AppError::InvalidUserId)?;
    UserRepository::new(&state.db)
        .update_role(user_id, "member")
        .await?;
    Ok(super::status_ok())
}

pub async fn promote_user(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    // Only system admins can promote to system_admin - prevents org_admin self-escalation
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }
    let user_id = parse_mm_or_uuid(&user_id).ok_or_else(|| AppError::InvalidUserId)?;
    UserRepository::new(&state.db)
        .update_role(user_id, "system_admin")
        .await?;
    Ok(super::status_ok())
}

pub async fn convert_user_to_bot(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    if !auth.has_permission(&permissions::USER_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }
    let user_id = parse_mm_or_uuid(&user_id).ok_or_else(|| AppError::InvalidUserId)?;
    UserRepository::new(&state.db)
        .update_is_bot(user_id)
        .await?;
    Ok(super::status_ok())
}

#[derive(Deserialize)]
pub struct UpdatePasswordRequest {
    pub current_password: Option<String>,
    pub new_password: String,
}

pub async fn update_user_password(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
    Json(input): Json<UpdatePasswordRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    let user_id = super::user_sidebar_categories::resolve_user_id(&user_id, &auth)?;
    let user: User = UserRepository::new(&state.db)
        .get_by_id(user_id)
        .await?
        .ok_or_else(|| AppError::UserNotFound)?;

    let is_self = user_id == auth.user_id;

    if !is_self {
        // Admins resetting another user's password do not need current_password
        if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
            return Err(AppError::Forbidden(
                "Cannot change another user's password".to_string(),
            ));
        }
    } else {
        // Self-service: current_password is mandatory
        let current = input
            .current_password
            .as_deref()
            .ok_or_else(|| AppError::BadRequest("current_password is required".to_string()))?;
        let password_hash = user
            .password_hash
            .as_deref()
            .ok_or_else(|| AppError::BadRequest("No existing password to change".to_string()))?;
        if !verify_password(current, password_hash)? {
            return Err(AppError::BadRequest("Invalid current password".to_string()));
        }
    }

    let new_hash = hash_password(&input.new_password)?;

    // Password, token-version fence, and session revocation commit together.
    // A failure in any of them rolls the password back too.
    let mut tx = state.db.begin().await.map_err(password_change_db_error)?;
    UserRepository::update_password_hash_tx(&mut tx, user_id, &new_hash)
        .await
        .map_err(password_change_db_error)?;
    let new_version =
        SessionRepository::bump_version_and_revoke_all_tx(&mut tx, user_id, "password_change")
            .await
            .map_err(password_change_db_error)?;
    tx.commit().await.map_err(password_change_db_error)?;

    // Every session, including the one that performed a self-service change,
    // was revoked at the new token version. An admin reset passes `None` so
    // the admin's own session is not tombstoned.
    publish_password_change_revocation(
        &state,
        user_id,
        if is_self { auth.sid } else { None },
        "password_change",
        new_version,
    )
    .await?;

    record_password_change_audit(
        &state,
        auth.user_id,
        user_id,
        if is_self { "self" } else { "admin" },
    )
    .await;

    Ok(super::status_ok())
}

pub async fn reset_password() -> ApiResult<axum::response::Response> {
    Ok(crate::api::v4::stubs::unsupported("password_reset"))
}

pub async fn send_password_reset() -> ApiResult<axum::response::Response> {
    Ok(crate::api::v4::stubs::unsupported("password_reset"))
}

#[derive(Deserialize)]
pub struct CheckMfaRequest {
    #[serde(rename = "login_id")]
    pub _login_id: String,
}

pub async fn check_user_mfa(headers: HeaderMap, body: Bytes) -> ApiResult<Json<serde_json::Value>> {
    let _input: CheckMfaRequest = super::parse_body(&headers, &body, "Invalid mfa body")?;
    Ok(Json(serde_json::json!({"mfa_required": false})))
}

pub async fn update_user_mfa(
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&user_id, &auth)?;
    Ok(crate::api::v4::stubs::unsupported("mfa"))
}

pub async fn generate_mfa_secret(
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&user_id, &auth)?;
    Ok(crate::api::v4::stubs::unsupported("mfa"))
}

pub async fn get_user_audits(
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&user_id, &auth)?;
    Ok(crate::api::v4::stubs::unsupported("audits"))
}

pub async fn verify_member_email(auth: MmAuthUser) -> ApiResult<axum::response::Response> {
    super::ensure_system_manage(&auth)?;
    Ok(crate::api::v4::stubs::unsupported("email_verification"))
}

#[derive(Debug, Deserialize)]
pub struct VerifyEmailRequest {
    pub token: String,
}

pub async fn verify_email(
    State(state): State<AppState>,
    Json(input): Json<VerifyEmailRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    crate::services::email_verification::verify_token(&state.db, &input.token, "registration")
        .await?;

    Ok(super::status_ok())
}

#[derive(Debug, Deserialize)]
pub struct SendVerificationRequest {
    pub email: String,
}

pub async fn send_email_verification(
    State(state): State<AppState>,
    Json(input): Json<SendVerificationRequest>,
) -> ApiResult<Json<serde_json::Value>> {
    // Find user by email
    let user = UserRepository::new(&state.db)
        .get_by_email(&input.email)
        .await?;

    if let Some(user) = user {
        if !user.email_verified {
            // Fetch site_url from server_config
            let site_url = SystemRepository::new(&state.db).get_site_url().await?;

            if let Some(site_url) = site_url {
                let verification_base_url = format!("{}/verify-email", site_url);
                // Send but ignore errors to prevent email enumeration
                let _ = crate::services::email_verification::send_verification_email(
                    &state.db,
                    user.id,
                    &user.username,
                    &user.email,
                    &verification_base_url,
                )
                .await;
            }
        }
    }

    // Always return success to prevent email enumeration
    Ok(super::status_ok())
}
