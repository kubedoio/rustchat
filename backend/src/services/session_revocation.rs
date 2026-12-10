//! Revoke the session bound to an authenticated request.
//!
//! Logout kills exactly one session. The Redis tombstone is published first so
//! a positive validation cache entry cannot keep accepting the token while the
//! database write is in flight; the `user_sessions` row is then marked so every
//! node that falls back to PostgreSQL also rejects it. `users.token_version` is
//! deliberately untouched: other sessions stay alive.

use serde_json::json;
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::revocation::publish_revoke;
use crate::error::AppError;
use crate::repositories::SessionRepository;
use crate::services::audit::{audit, AuditAction};

/// Revoke `sid` for `user_id` and mark the reason as `logout`.
///
/// Both the Redis publish and the database update must succeed. Dependency
/// failures are reported as 503: returning 500 (the default for `Database` and
/// `Redis`) would hide that the service, not the request, is unavailable.
pub async fn revoke_current_session(
    state: &AppState,
    sid: Uuid,
    user_id: Uuid,
) -> Result<(), AppError> {
    // Ordering guarantee: the tombstone is published before the row update so
    // a warm positive cache cannot keep accepting the token while the database
    // write is in flight. Limitation: the tombstone TTL (24h) is shorter than a
    // sufficiently long-lived JWT. If the row update then fails, the token is
    // rejected until the tombstone expires, after which validation falls back
    // to the still-active row. The caller sees the 503 and can retry; this
    // slice does not redesign the merged revocation module.
    publish_revoke(&state.redis, sid, user_id, "logout", None)
        .await
        .map_err(|error| {
            tracing::error!(
                %error,
                "failed to publish session revocation on logout"
            );
            AppError::ServiceUnavailable("session revocation unavailable".to_string())
        })?;

    SessionRepository::new(&state.db)
        .revoke_session(sid, user_id, "logout")
        .await
        .map_err(|error| {
            tracing::error!(
                %error,
                "failed to persist session revocation on logout"
            );
            AppError::ServiceUnavailable("session revocation unavailable".to_string())
        })?;

    Ok(())
}

/// Record an `auth.logout` audit row.
///
/// Audit failure must never fail the logout itself: the session is already
/// revoked by the time this runs, so the error is only logged.
pub async fn record_logout_audit(state: &AppState, user_id: Uuid, sid: Option<Uuid>, legacy: bool) {
    if let Err(error) = audit(
        &state.db,
        Some(user_id),
        AuditAction::Logout,
        "user_session",
        sid,
        json!({ "legacy": legacy }),
    )
    .await
    {
        tracing::warn!(
            %error,
            has_sid = sid.is_some(),
            "failed to record auth.logout audit entry"
        );
    }
}

/// Invalidate every session for `user_id` after a password change or reset.
///
/// The version bump and row revocation commit together (see
/// [`SessionRepository::bump_version_and_revoke_all`]); the `auth:revoke` event
/// is published afterwards with `current_version = Some(new_version)` so every
/// node moves its `uver:{user_id}` fence. `acting_sid` is the session that
/// performed the change when one exists, so its warm `sess:{sid}` entry is
/// tombstoned too. An admin reset passes `None` because the admin's session
/// must survive; the version fence is what revokes the target's warm entries.
///
/// Dependency failure returns 503 rather than 500: the request, not the
/// service, is available and the caller may retry.
pub async fn revoke_all_after_password_change(
    state: &AppState,
    user_id: Uuid,
    acting_sid: Option<Uuid>,
    reason: &str,
) -> Result<(), AppError> {
    let new_version = SessionRepository::new(&state.db)
        .bump_version_and_revoke_all(user_id, reason)
        .await
        .map_err(|error| {
            tracing::error!(%error, "failed to persist password-change session revocation");
            AppError::ServiceUnavailable("session revocation unavailable".to_string())
        })?;

    publish_revoke(
        &state.redis,
        acting_sid.unwrap_or_else(Uuid::new_v4),
        user_id,
        reason,
        Some(new_version),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "failed to publish password-change session revocation");
        AppError::ServiceUnavailable("session revocation unavailable".to_string())
    })?;

    Ok(())
}

/// Record an `auth.password_change` audit row.
///
/// `detail` distinguishes the path that performed the change: `self`, `admin`,
/// or `token`. Audit failure only warns: the password and revocation are
/// already committed.
pub async fn record_password_change_audit(
    state: &AppState,
    actor_user_id: Uuid,
    target_user_id: Uuid,
    detail: &str,
) {
    if let Err(error) = audit(
        &state.db,
        Some(actor_user_id),
        AuditAction::PasswordChange,
        "user",
        Some(target_user_id),
        json!({ "via": detail }),
    )
    .await
    {
        tracing::warn!(%error, "failed to record auth.password_change audit entry");
    }
}
