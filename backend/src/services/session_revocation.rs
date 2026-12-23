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
use crate::repositories::session_repository::{RoleChangeAuthorization, RoleChangeError};
use crate::repositories::{AdminRepository, SessionRepository};
use crate::services::audit::{audit, AuditAction};

/// Tombstone TTL for this node: one day, or the configured JWT lifetime when
/// that is longer, so a tombstone outlives every token it invalidates.
fn tombstone_ttl(state: &AppState) -> u64 {
    crate::auth::revocation::tombstone_ttl_secs(state.jwt_expiry_hours)
}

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
    // write is in flight. The tombstone TTL is `max(24h, configured JWT
    // lifetime)`, so a sufficiently long-lived JWT is still covered. If the row
    // update then fails, the token is rejected until the tombstone expires,
    // after which validation falls back to the still-active row only when the
    // tombstone expired before the token did. The caller sees the 503 and can
    // retry; this slice does not redesign the merged revocation module.
    publish_revoke(
        &state.redis,
        sid,
        user_id,
        "logout",
        None,
        tombstone_ttl(state),
    )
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

fn revocation_unavailable(error: impl std::fmt::Display, context: &str) -> AppError {
    tracing::error!(%error, context, "session revocation failed");
    AppError::ServiceUnavailable("session revocation unavailable".to_string())
}

pub async fn revoke_session_and_publish(
    state: &AppState,
    sid: Uuid,
    user_id: Uuid,
    reason: &str,
) -> Result<(), AppError> {
    publish_revoke(
        &state.redis,
        sid,
        user_id,
        reason,
        None,
        tombstone_ttl(state),
    )
    .await
    .map_err(|e| revocation_unavailable(e, "publish revoke"))?;
    let rows = SessionRepository::new(&state.db)
        .revoke_session(sid, user_id, reason)
        .await
        .map_err(|e| revocation_unavailable(e, "persist revoke"))?;
    if rows == 0 {
        return Err(AppError::NotFound("Session not found".to_string()));
    }
    Ok(())
}

pub enum RevokeAllError {
    /// Nothing was committed, so the revocation did not happen.
    NotCommitted(AppError),
    /// The transaction committed; only the post-commit version fence failed.
    /// The caller must still audit the durable revocation before returning the
    /// publish error.
    Committed { revoked: u64, error: AppError },
}

pub async fn revoke_all_sessions_and_publish(
    state: &AppState,
    user_id: Uuid,
    reason: &str,
) -> Result<u64, RevokeAllError> {
    let active_sids = SessionRepository::new(&state.db)
        .list_active_for_user(user_id)
        .await
        .map_err(|e| {
            RevokeAllError::NotCommitted(revocation_unavailable(
                e,
                "list active sessions for revoke-all",
            ))
        })?
        .into_iter()
        .map(|session| session.id)
        .collect::<Vec<_>>();

    // Tombstone every known sid before the row update. If the database write
    // then fails, a warm positive cache on any node still stops accepting
    // those tokens; the caller gets a 503 and can retry.
    for sid in &active_sids {
        publish_revoke(
            &state.redis,
            *sid,
            user_id,
            reason,
            None,
            tombstone_ttl(state),
        )
        .await
        .map_err(|e| {
            RevokeAllError::NotCommitted(revocation_unavailable(e, "revoke-all tombstone"))
        })?;
    }

    let (new_version, revoked_sids) = SessionRepository::new(&state.db)
        .revoke_all_and_bump(user_id, reason)
        .await
        .map_err(|e| {
            RevokeAllError::NotCommitted(revocation_unavailable(e, "revoke-all transaction"))
        })?;

    let revoked = revoked_sids.len() as u64;

    // Move the version fence on every node independently of the per-sid
    // tombstones. This also covers a session created between the pre-fetch and
    // the transaction and the no-active-rows case.
    publish_revoke(
        &state.redis,
        Uuid::new_v4(),
        user_id,
        reason,
        Some(new_version),
        tombstone_ttl(state),
    )
    .await
    .map_err(|e| RevokeAllError::Committed {
        revoked,
        error: revocation_unavailable(e, "revoke-all version fence"),
    })?;

    Ok(revoked)
}

/// Map a password-change transaction failure to 503.
///
/// The handler's password write, version bump, and session revocation share
/// one transaction, so any database failure rolls all of them back. Database
/// unavailability is reported as 503 (retryable), not 500, and the error is
/// logged without identifiers.
pub fn password_change_db_error(error: sqlx::Error) -> AppError {
    tracing::error!(%error, "password-change transaction failed");
    AppError::ServiceUnavailable("password change unavailable".to_string())
}

/// Deactivate a user, bump their token version, revoke every session, record
/// the audit entry, and publish the version fence.
///
/// The database write is durable before any of the follow-up work runs. The
/// audit is attempted *before* publishing so a publish failure (reported as
/// 503) can never leave a committed deactivation unaudited. Audit failure stays
/// warn-only: the deactivation itself already committed. A database failure is
/// mapped to 503 because the whole transaction rolled back and the request is
/// safe to retry.
pub async fn deactivate_admin_user(
    state: &AppState,
    actor_user_id: Uuid,
    target_user_id: Uuid,
) -> Result<i64, AppError> {
    let new_version = AdminRepository::new(&state.db)
        .deactivate_user_and_revoke_sessions(target_user_id)
        .await
        .map_err(|error| match error {
            AppError::Database(error) => {
                tracing::error!(%error, "user deactivation transaction failed");
                AppError::ServiceUnavailable("user deactivation unavailable".to_string())
            }
            other => other,
        })?;

    if let Err(error) = audit(
        &state.db,
        Some(actor_user_id),
        AuditAction::UserDeactivate,
        "user",
        Some(target_user_id),
        json!({ "via": "admin" }),
    )
    .await
    {
        tracing::warn!(%error, "failed to record user.deactivate audit entry");
    }

    publish_revoke(
        &state.redis,
        Uuid::new_v4(),
        target_user_id,
        "deactivated",
        Some(new_version),
        tombstone_ttl(state),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "failed to publish deactivation revocation");
        AppError::ServiceUnavailable("session revocation unavailable".to_string())
    })?;

    Ok(new_version)
}

/// Soft delete an admin-managed user, bump their token version, revoke every
/// session, record the audit entry, and publish the version fence.
///
/// Mirrors [`deactivate_admin_user`]: the database write is durable before any
/// of the follow-up work runs, and the audit is attempted *before* publishing
/// so a publish failure (reported as 503) can never leave a committed deletion
/// unaudited. Audit failure stays warn-only. Without the version fence a warm
/// `sess:{sid}` entry could keep accepting the deleted user's token for up to
/// the 60s auth cache TTL on other nodes; a database failure is mapped to 503
/// because the whole transaction rolled back and the request is safe to retry.
/// Returns the committed row and the new token version for the response.
pub async fn soft_delete_admin_user(
    state: &AppState,
    actor_user_id: Uuid,
    target_user_id: Uuid,
    reason: Option<&str>,
) -> Result<(crate::models::User, i64), AppError> {
    let (deleted_user, new_version) = AdminRepository::new(&state.db)
        .soft_delete_user_and_revoke_sessions(target_user_id, actor_user_id, reason)
        .await
        .map_err(|error| match error {
            AppError::Database(error) => {
                tracing::error!(%error, "user deletion transaction failed");
                AppError::ServiceUnavailable("user deletion unavailable".to_string())
            }
            other => other,
        })?;

    if let Err(error) = audit(
        &state.db,
        Some(actor_user_id),
        AuditAction::UserSoftDelete,
        "user",
        Some(target_user_id),
        json!({
            "username": deleted_user.username,
            "email": deleted_user.email,
            "reason": reason,
        }),
    )
    .await
    {
        tracing::warn!(%error, "failed to record user.soft_delete audit entry");
    }

    publish_revoke(
        &state.redis,
        Uuid::new_v4(),
        target_user_id,
        "delete",
        Some(new_version),
        tombstone_ttl(state),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "failed to publish deletion revocation");
        AppError::ServiceUnavailable("session revocation unavailable".to_string())
    })?;

    Ok((deleted_user, new_version))
}

/// Change a user's system role, revoke every session, audit the change, and
/// publish the version fence.
///
/// The signed token carries the role claim that v4 authorization reads, so a
/// role change is an authorization event: without the version bump and row
/// revocation a demoted user would keep the old privileges until the token
/// expired. The role write, the bump, and the revocation commit together, so a
/// database failure leaves nothing behind and is reported as 503 because the
/// request is safe to retry.
///
/// Nothing is written when the stored role already matches: an idempotent
/// Mattermost client call must not revoke the target's sessions. That case
/// returns `Ok(())` with no audit row and no publish.
///
/// Mirrors [`deactivate_admin_user`]: the audit is attempted *before* publishing
/// so a publish failure (reported as 503) can never leave a committed role
/// change unaudited, and audit failure stays warn-only.
pub async fn update_user_role_and_publish(
    state: &AppState,
    actor_user_id: Uuid,
    actor_role: &str,
    actor_org_id: Option<Uuid>,
    target_user_id: Uuid,
    role: &str,
    audit_metadata: serde_json::Value,
) -> Result<bool, AppError> {
    apply_role_change_and_publish(
        state,
        Some(actor_user_id),
        Some(RoleChangeAuthorization {
            actor_role,
            actor_org_id,
        }),
        target_user_id,
        role,
        audit_metadata,
    )
    .await
}

/// Sync a user's role from the IdP during OIDC login, revoke every existing
/// session, audit the change, and publish the version fence.
///
/// Uses the same transaction and fence as [`update_user_role_and_publish`] so a
/// demotion at the IdP takes effect immediately on the user's other devices and
/// existing tokens. There is no acting admin user, so the audit row has no
/// actor. An unchanged stored role, or a target user that no longer exists, is
/// a no-op and returns `Ok(false)` with no audit, revocation, or publish; a
/// change returns `Ok(true)`.
pub async fn sync_oidc_role_and_publish(
    state: &AppState,
    target_user_id: Uuid,
    role: &str,
) -> Result<bool, AppError> {
    apply_role_change_and_publish(
        state,
        None,
        None,
        target_user_id,
        role,
        json!({
            "action": "role_change",
            "via": "oidc_role_sync",
            "role": role,
        }),
    )
    .await
}

async fn apply_role_change_and_publish(
    state: &AppState,
    actor_user_id: Option<Uuid>,
    authorization: Option<RoleChangeAuthorization<'_>>,
    target_user_id: Uuid,
    role: &str,
    audit_metadata: serde_json::Value,
) -> Result<bool, AppError> {
    let mut tx = state.db.begin().await.map_err(|error| {
        tracing::error!(%error, "role change transaction failed");
        AppError::ServiceUnavailable("role change unavailable".to_string())
    })?;

    let new_version = SessionRepository::update_role_and_revoke_all_tx(
        &mut tx,
        target_user_id,
        role,
        "role_change",
        authorization,
    )
    .await
    .map_err(|error| match error {
        RoleChangeError::Forbidden(reason) => AppError::Forbidden(reason),
        RoleChangeError::Database(error) => {
            tracing::error!(%error, "role change transaction failed");
            AppError::ServiceUnavailable("role change unavailable".to_string())
        }
    })?;

    tx.commit().await.map_err(|error| {
        tracing::error!(%error, "role change transaction failed");
        AppError::ServiceUnavailable("role change unavailable".to_string())
    })?;

    let Some(new_version) = new_version else {
        // Missing user or unchanged role: nothing was written, so there is
        // nothing to audit or propagate.
        return Ok(false);
    };

    if let Err(error) = audit(
        &state.db,
        actor_user_id,
        AuditAction::UserUpdate,
        "user",
        Some(target_user_id),
        audit_metadata,
    )
    .await
    {
        tracing::warn!(%error, "failed to record role change audit entry");
    }

    publish_revoke(
        &state.redis,
        Uuid::new_v4(),
        target_user_id,
        "role_change",
        Some(new_version),
        tombstone_ttl(state),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "failed to publish role change revocation");
        AppError::ServiceUnavailable("session revocation unavailable".to_string())
    })?;

    Ok(true)
}

/// Publish the `auth:revoke` fence after a password transaction committed.
///
/// The version bump and row revocation committed with the password write; this
/// only propagates the new version so every node moves its `uver:{user_id}`
/// fence and warm `sess:{sid}` entries stop validating. `acting_sid` is the
/// session that performed the change when one exists, so its warm entry is
/// tombstoned too. An admin reset passes `None` because the admin's session
/// must survive; the version fence revokes the target's warm entries.
///
/// A publish failure after commit returns 503: the password change is durable
/// but other nodes may keep a warm cache for up to the 60s TTL.
pub async fn publish_password_change_revocation(
    state: &AppState,
    user_id: Uuid,
    acting_sid: Option<Uuid>,
    reason: &str,
    new_version: i64,
) -> Result<(), AppError> {
    publish_revoke(
        &state.redis,
        acting_sid.unwrap_or_else(Uuid::new_v4),
        user_id,
        reason,
        Some(new_version),
        tombstone_ttl(state),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "failed to publish password-change session revocation");
        AppError::ServiceUnavailable("session revocation unavailable".to_string())
    })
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
