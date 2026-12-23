use axum::{body::Bytes, extract::State, http::HeaderMap, Json};
use serde::Deserialize;

use super::MmAuthUser;
use crate::api::AppState;
use crate::auth::policy::{permissions, AuthzResult, PolicyEngine};
use crate::auth::{hash_password, verify_password};
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::parse_mm_or_uuid;
use crate::models::User;
use crate::repositories::{AdminRepository, SessionRepository, SystemRepository, UserRepository};
use crate::services::audit::{audit, AuditAction};
use crate::services::session_revocation::{
    deactivate_admin_user, password_change_db_error, publish_password_change_revocation,
    record_password_change_audit,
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

    // A role change moves the role claim out of every existing token: the
    // service commits the new role with a token-version bump and revokes the
    // target's sessions, then publishes the version fence.
    crate::services::session_revocation::update_user_role_and_publish(
        &state,
        auth.user_id,
        &auth.role,
        auth.org_id,
        user_id,
        role,
        serde_json::json!({ "action": "role_change", "role": role }),
    )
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

    // Deactivation and reactivation are system-admin operations, including when
    // the caller names themselves. Ownership never substitutes for
    // `system:manage` on this route.
    if !auth.has_permission(&permissions::SYSTEM_MANAGE) {
        return Err(AppError::InsufficientPermissions);
    }

    // RustChat has no Mattermost `EnableUserDeactivation` setting, so
    // self-deactivation is always denied. Mattermost permits it only when that
    // flag is enabled; this endpoint is therefore a tightened gate.
    if !input.active && user_id == auth.user_id {
        return Err(AppError::Forbidden(
            "Self-deactivation is disabled; another system administrator must deactivate this account"
                .to_string(),
        ));
    }

    // Read the current row before acting: it establishes existence (404) and
    // whether a reactivation actually needs to change state.
    let target = AdminRepository::new(&state.db)
        .get_user_by_id(user_id)
        .await?
        .ok_or(AppError::UserNotFound)?;

    if input.active {
        // Reactivation only clears `is_active`. It must not lower the token
        // version or resurrect session rows revoked at deactivation.
        if !target.is_active {
            AdminRepository::new(&state.db)
                .reactivate_user(user_id)
                .await?;
        }

        if let Err(error) = audit(
            &state.db,
            Some(auth.user_id),
            AuditAction::UserUpdate,
            "user",
            Some(user_id),
            serde_json::json!({"action": "reactivate", "via": "admin"}),
        )
        .await
        {
            tracing::warn!(%error, "failed to record reactivation audit entry");
        }

        return Ok(super::status_ok());
    }

    // Deactivation is a single transaction: inactive, version bump, and every
    // session row revoked. The audit is written before a publish failure can
    // surface as 503.
    deactivate_admin_user(&state, auth.user_id, user_id).await?;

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
    crate::services::session_revocation::update_user_role_and_publish(
        &state,
        auth.user_id,
        &auth.role,
        auth.org_id,
        user_id,
        "member",
        serde_json::json!({ "action": "role_change", "role": "member" }),
    )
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
    crate::services::session_revocation::update_user_role_and_publish(
        &state,
        auth.user_id,
        &auth.role,
        auth.org_id,
        user_id,
        "system_admin",
        serde_json::json!({ "action": "role_change", "role": "system_admin" }),
    )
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

    // Lock the target row so the role hierarchy/org check cannot race with a
    // concurrent promotion to system_admin.
    let mut tx = state.db.begin().await?;
    let target: Option<(String, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT role, org_id FROM users WHERE id = $1 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((target_role, target_org_id)) = target else {
        return Err(AppError::UserNotFound);
    };

    if let AuthzResult::Deny(reason) = PolicyEngine::check_role_mutation(
        &auth.role,
        auth.org_id,
        &target_role,
        target_org_id,
        None,
    ) {
        return Err(AppError::Forbidden(reason.to_string()));
    }

    // Bot conversion only changes presentation identity (`is_bot`); it does
    // not alter authorization claims or issue/revoke credentials. Sessions are
    // therefore intentionally left intact and the change is audited.
    sqlx::query("UPDATE users SET is_bot = true, updated_at = NOW() WHERE id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    if let Err(error) = audit(
        &state.db,
        Some(auth.user_id),
        AuditAction::UserUpdate,
        "user",
        Some(user_id),
        serde_json::json!({ "action": "convert_to_bot", "via": "v4" }),
    )
    .await
    {
        tracing::warn!(%error, "failed to record bot conversion audit entry");
    }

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
    let user_id = super::user_sidebar_categories::resolve_user_id(&state, &user_id, &auth).await?;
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

    // Enforce the configured password policy before hashing or touching any
    // password, token-version, session, or audit state.
    let password_rules = crate::services::auth_config::get_password_rules(&state.db).await?;
    crate::services::auth_config::validate_password(&input.new_password, &password_rules)?;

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
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&state, &user_id, &auth).await?;
    Ok(crate::api::v4::stubs::unsupported("mfa"))
}

pub async fn generate_mfa_secret(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&state, &user_id, &auth).await?;
    Ok(crate::api::v4::stubs::unsupported("mfa"))
}

pub async fn get_user_audits(
    State(state): State<AppState>,
    auth: MmAuthUser,
    axum::extract::Path(user_id): axum::extract::Path<String>,
) -> ApiResult<axum::response::Response> {
    let _ = super::user_sidebar_categories::resolve_user_id(&state, &user_id, &auth).await?;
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
