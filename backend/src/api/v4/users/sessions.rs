use axum::{
    body::Bytes,
    extract::{Json, Path, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use uuid::Uuid;

use super::MmAuthUser;
use crate::api::AppState;
use crate::auth::clear_auth_cookie;
use crate::auth::policy::{permissions, AuthzResult, PolicyEngine};
use crate::error::{ApiResult, AppError};
use crate::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use crate::models::session::UserSession;
use crate::repositories::{SessionRepository, UserRepository};
use crate::services::audit::{audit, AuditAction};
use crate::services::session_revocation::{
    record_logout_audit, revoke_all_sessions_and_publish, revoke_current_session,
    revoke_session_and_publish, RevokeAllError,
};

#[derive(Deserialize)]
pub struct AttachDeviceRequest {
    pub device_id: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[allow(dead_code)]
    #[serde(default)]
    pub platform: Option<String>,
    // Fields sent by mobile app but not used
    #[serde(default)]
    pub device_notification_disabled: Option<String>,
    #[serde(default)]
    pub mobile_version: Option<String>,
    #[serde(default)]
    pub client_kind: Option<String>,
}

#[derive(Deserialize)]
pub struct DetachDeviceRequest {
    pub device_id: String,
}

/// Extract FCM token and platform from mobile app's device_id format
/// Format: "android_rn-v2:FCM_TOKEN" or "apple_rn-v2:FCM_TOKEN"
pub fn parse_mobile_device_id(device_id: &str) -> (String, String, String) {
    // device_id format: "prefix:FCM_TOKEN"
    // prefix examples: android_rn-v2, apple_rn-v2, android_rn-v2beta

    let parts: Vec<&str> = device_id.splitn(2, ':').collect();
    if parts.len() == 2 {
        let prefix = parts[0];
        let token = parts[1];

        // Extract platform from prefix
        let platform = if prefix.starts_with("android") {
            "android"
        } else if prefix.starts_with("apple") || prefix.starts_with("ios") {
            "ios"
        } else {
            "unknown"
        };

        // Return full device_id as stored ID, the token, and platform
        (
            device_id.to_string(),
            token.to_string(),
            platform.to_string(),
        )
    } else {
        // No colon found, treat entire string as device_id with no token
        (device_id.to_string(), String::new(), "unknown".to_string())
    }
}

pub fn resolve_device_token(parsed_token: &str, request_token: Option<&str>) -> Option<String> {
    if !parsed_token.is_empty() {
        return Some(parsed_token.to_string());
    }

    request_token
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(ToString::to_string)
}

pub async fn attach_device(
    State(state): State<AppState>,
    auth: MmAuthUser,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Response> {
    use tracing::{info, warn};

    // NOTE: the request body and device_id embed long-lived FCM/APNS push
    // tokens. Never log them (or prefixes of them) — logs are routinely
    // shipped to systems with weaker access control than production secrets.
    info!(user_id = %auth.user_id, body_len = body.len(), "attach_device received");

    let input: AttachDeviceRequest =
        super::parse_body::<AttachDeviceRequest>(&headers, &body, "Invalid device body")?;

    // Mattermost's attachDeviceId rejects a missing or empty device_id. Trim
    // first so a whitespace-only value cannot create a blank registration.
    let device_id = input
        .device_id
        .as_deref()
        .map(str::trim)
        .filter(|device_id| !device_id.is_empty())
        .ok_or_else(|| AppError::BadRequest("Invalid device_id".to_string()))?;

    match input.client_kind.as_deref() {
        None | Some("mattermost") => {}
        Some("lite") => {
            return attach_lite_device(&state, auth.user_id, auth.sid, device_id, &input).await;
        }
        Some(_) => {
            return Err(AppError::BadRequest("Unsupported client_kind".to_string()));
        }
    }

    // Parse device_id to extract FCM token (it's embedded in the device_id!)
    let (device_id_stored, parsed_token, platform) = parse_mobile_device_id(device_id);
    let resolved_token = resolve_device_token(&parsed_token, input.token.as_deref());

    info!(
        user_id = %auth.user_id,
        device_id_len = device_id_stored.len(),
        has_token = resolved_token.is_some(),
        platform = %platform,
        device_notification_disabled = ?input.device_notification_disabled,
        mobile_version = ?input.mobile_version,
        "Extracted token from device_id"
    );

    match sqlx::query(
        r#"
        INSERT INTO user_devices (user_id, device_id, token, platform)
        VALUES ($1, $2, $3, $4)
        ON CONFLICT (user_id, device_id)
        DO UPDATE SET token = $3, platform = $4, last_seen_at = NOW()
        "#,
    )
    .bind(auth.user_id)
    .bind(&device_id_stored)
    .bind(resolved_token.as_deref())
    .bind(&platform)
    .execute(&state.db)
    .await
    {
        Ok(result) => {
            info!(
                user_id = %auth.user_id,
                rows_affected = result.rows_affected(),
                "attach_device stored device registration"
            );
        }
        Err(e) => {
            warn!(
                user_id = %auth.user_id,
                platform = %platform,
                has_token = resolved_token.is_some(),
                error = %e,
                "attach_device failed to store device registration"
            );
        }
    }

    Ok(Json(serde_json::json!({"status": "OK"})).into_response())
}

async fn attach_lite_device(
    state: &AppState,
    user_id: Uuid,
    sid: Option<Uuid>,
    device_id: &str,
    input: &AttachDeviceRequest,
) -> ApiResult<Response> {
    if !crate::services::native_push::native_push_enabled() {
        return Err(AppError::ServiceUnavailable(
            "native push is disabled".to_string(),
        ));
    }
    let sid = sid.ok_or_else(|| {
        AppError::BadRequest("session-bound token required for native push".to_string())
    })?;
    let (device_id_stored, parsed_token, platform) = parse_mobile_device_id(device_id);
    let prefix = device_id.split(':').next().unwrap_or("");
    let canonical_base = !prefix.is_empty()
        && !prefix.chars().any(|c| c.is_whitespace() || c.is_control())
        && parsed_token.is_empty()
        && device_id_stored.ends_with(':');
    if device_id.len() > 255 || !canonical_base || (platform != "android" && platform != "ios") {
        return Err(AppError::BadRequest(
            "Invalid device_id for native push".to_string(),
        ));
    }

    let token = resolve_device_token(&parsed_token, input.token.as_deref())
        .map(|t| t.trim().to_string())
        .filter(|t| {
            !t.is_empty() && t.len() <= 255 && t.bytes().all(|b| (0x21..=0x7e).contains(&b))
        })
        .ok_or_else(|| AppError::BadRequest("Invalid push token".to_string()))?;

    SessionRepository::new(&state.db)
        .attach_lite_device(user_id, sid, &device_id_stored, &token, &platform)
        .await
        .map_err(|e| {
            tracing::warn!(
                user_id = %user_id,
                platform = %platform,
                error = %e,
                "lite attach_device failed to store device registration"
            );
            AppError::ServiceUnavailable("device registration unavailable".to_string())
        })?;

    Ok(Json(serde_json::json!({"status": "OK"})).into_response())
}

pub async fn detach_device(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Json(input): Json<DetachDeviceRequest>,
) -> ApiResult<impl IntoResponse> {
    sqlx::query("DELETE FROM user_devices WHERE user_id = $1 AND device_id = $2")
        .bind(auth.user_id)
        .bind(&input.device_id)
        .execute(&state.db)
        .await?;
    SessionRepository::new(&state.db)
        .detach_lite_device(auth.user_id, auth.sid, &input.device_id)
        .await?;

    Ok(Json(serde_json::json!({"status": "OK"})))
}

#[derive(Deserialize)]
pub struct RevokeSessionRequest {
    pub session_id: String,
}

fn session_json(session: UserSession, roles: &str) -> serde_json::Value {
    let props = session.props;
    let props = if props.is_object() {
        props
    } else {
        serde_json::json!({})
    };
    let device_id = props
        .get("device_id")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    serde_json::json!({
        "id": encode_mm_id(session.id),
        "token": "",
        "create_at": session.created_at.timestamp_millis(),
        "expires_at": session.expires_at.timestamp_millis(),
        "last_activity_at": session.last_activity_at.timestamp_millis(),
        "user_id": encode_mm_id(session.user_id),
        "device_id": device_id,
        "voip_device_id": "",
        "roles": roles,
        "is_oauth": false,
        "expired_notify": false,
        "props": props,
        "team_members": [],
        "local": false,
    })
}

/// Map a session-management storage failure to a retryable 503.
///
/// Listing and revocation both read or write `user_sessions`; when PostgreSQL
/// is unavailable the caller must see that the dependency failed rather than a
/// generic 500 or, worse, a successful empty list.
fn session_storage_unavailable(error: sqlx::Error) -> AppError {
    tracing::error!(%error, "session management storage unavailable");
    AppError::ServiceUnavailable("session management unavailable".to_string())
}

fn resolve_session_target(user_id: &str, auth: &MmAuthUser) -> ApiResult<Uuid> {
    let target = if user_id == "me" {
        auth.user_id
    } else {
        parse_mm_or_uuid(user_id)
            .ok_or_else(|| AppError::BadRequest("Invalid user ID".to_string()))?
    };

    if target == auth.user_id {
        return Ok(target);
    }

    // Cross-user session access is a global administration capability:
    // `TEAM_MANAGE` (org/team admins) does not grant access to another user's
    // sessions. Target organization is intentionally not consulted because the
    // only allowed non-self callers are global administrators. A legacy JWT
    // without a session identity is never accepted for another user's
    // sessions, even while `AUTH_SESSION_ENFORCEMENT` is off.
    if auth.legacy_jwt {
        crate::telemetry::metrics::LEGACY_JWT_PRIVILEGED_DENIED_TOTAL.inc();
        return Err(AppError::Forbidden(
            "Cannot access another user's sessions".to_string(),
        ));
    }

    if matches!(
        PolicyEngine::check_user_target(
            auth.user_id,
            &auth.role,
            auth.org_id,
            target,
            None,
            &permissions::SYSTEM_MANAGE,
        ),
        AuthzResult::Deny(_)
    ) {
        return Err(AppError::Forbidden(
            "Cannot access another user's sessions".to_string(),
        ));
    }

    Ok(target)
}

async fn ensure_user_exists(state: &AppState, user_id: Uuid) -> ApiResult<()> {
    UserRepository::new(&state.db)
        .get_by_id(user_id)
        .await
        .map_err(session_storage_unavailable)?
        .ok_or(AppError::UserNotFound)?;
    Ok(())
}

async fn list_sessions_for(
    state: &AppState,
    user_id: Uuid,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    let sessions = SessionRepository::new(&state.db)
        .list_active_for_user(user_id)
        .await
        .map_err(session_storage_unavailable)?;
    let user = UserRepository::new(&state.db)
        .get_by_id(user_id)
        .await
        .map_err(session_storage_unavailable)?
        .ok_or(AppError::UserNotFound)?;
    let roles = crate::mattermost_compat::mappers::map_system_role(&user.role);
    let sessions = sessions
        .into_iter()
        .map(|session| session_json(session, &roles))
        .collect();
    Ok(Json(sessions))
}

async fn record_session_audit(
    state: &AppState,
    actor: Uuid,
    action: AuditAction,
    target_type: &str,
    target_id: Uuid,
    metadata: serde_json::Value,
) {
    if let Err(error) = audit(
        &state.db,
        Some(actor),
        action,
        target_type,
        Some(target_id),
        metadata,
    )
    .await
    {
        tracing::warn!(%error, "failed to record session audit entry");
    }
}

pub async fn get_sessions(
    State(state): State<AppState>,
    auth: MmAuthUser,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    ensure_user_exists(&state, auth.user_id).await?;
    list_sessions_for(&state, auth.user_id).await
}

pub async fn logout(
    State(state): State<AppState>,
    auth: MmAuthUser,
) -> ApiResult<impl IntoResponse> {
    match auth.sid {
        Some(sid) => {
            revoke_current_session(&state, sid, auth.user_id).await?;
            record_logout_audit(&state, auth.user_id, Some(sid), false).await;
        }
        None => {
            // Legacy token (minted before session claims existed) has no sid,
            // so only the cookie can be cleared. Enforcement-off mode keeps
            // accepting that token until it expires.
            tracing::warn!(
                "legacy token without sid cannot be revoked on logout; clearing cookie only"
            );
            record_logout_audit(&state, auth.user_id, None, true).await;
        }
    }

    let mut headers = HeaderMap::new();
    let cookie_header =
        axum::http::HeaderValue::from_str(&clear_auth_cookie(state.config.is_production()))
            .map_err(|_| AppError::Internal("Invalid cookie characters".into()))?;
    headers.insert(axum::http::header::SET_COOKIE, cookie_header);

    Ok((headers, Json(serde_json::json!({"status": "OK"}))))
}

pub async fn get_user_sessions(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(user_id): Path<String>,
) -> ApiResult<Json<Vec<serde_json::Value>>> {
    let target = resolve_session_target(&user_id, &auth)?;
    ensure_user_exists(&state, target).await?;
    list_sessions_for(&state, target).await
}

pub async fn revoke_user_session(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<serde_json::Value>> {
    let target = resolve_session_target(&user_id, &auth)?;
    let input: RevokeSessionRequest = super::parse_body(&headers, &body, "Invalid session body")?;
    let sid = parse_mm_or_uuid(&input.session_id)
        .ok_or_else(|| AppError::NotFound("Session not found".to_string()))?;

    // Unknown, revoked, expired and foreign ids are 404, never a 200 no-op.
    if SessionRepository::new(&state.db)
        .get_session_for_user(sid, target, true)
        .await
        .map_err(session_storage_unavailable)?
        .is_none()
    {
        return Err(AppError::NotFound("Session not found".to_string()));
    }

    revoke_session_and_publish(&state, sid, target, "revoke_session").await?;
    record_session_audit(
        &state,
        auth.user_id,
        AuditAction::SessionRevoke,
        "user_session",
        sid,
        serde_json::json!({ "target_user_id": target }),
    )
    .await;
    Ok(super::status_ok())
}

pub async fn revoke_user_sessions(
    State(state): State<AppState>,
    auth: MmAuthUser,
    Path(user_id): Path<String>,
) -> ApiResult<Json<serde_json::Value>> {
    let target = resolve_session_target(&user_id, &auth)?;
    revoke_all_for_target(&state, &auth, target).await
}

pub async fn revoke_all_sessions(
    State(state): State<AppState>,
    auth: MmAuthUser,
) -> ApiResult<Json<serde_json::Value>> {
    revoke_all_for_target(&state, &auth, auth.user_id).await
}

async fn revoke_all_for_target(
    state: &AppState,
    auth: &MmAuthUser,
    target: Uuid,
) -> ApiResult<Json<serde_json::Value>> {
    ensure_user_exists(state, target).await?;

    match revoke_all_sessions_and_publish(state, target, "revoke_all").await {
        Ok(count) => {
            record_session_audit(
                state,
                auth.user_id,
                AuditAction::SessionRevokeAll,
                "user",
                target,
                serde_json::json!({ "revoked_sessions": count }),
            )
            .await;
            Ok(super::status_ok())
        }
        Err(RevokeAllError::Committed { revoked, error }) => {
            // The transaction committed, so the sessions are durably revoked
            // even though the cross-node fence failed and the caller gets a
            // 503. Audit the committed revocation before returning the error;
            // the audit write itself stays best-effort.
            record_session_audit(
                state,
                auth.user_id,
                AuditAction::SessionRevokeAll,
                "user",
                target,
                serde_json::json!({ "revoked_sessions": revoked }),
            )
            .await;
            Err(error)
        }
        Err(RevokeAllError::NotCommitted(error)) => Err(error),
    }
}
