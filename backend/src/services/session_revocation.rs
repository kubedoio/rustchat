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
/// Both the Redis publish and the database update must succeed; any failure is
/// returned so the handler never reports a successful logout for a session that
/// can still be used.
pub async fn revoke_current_session(
    state: &AppState,
    sid: Uuid,
    user_id: Uuid,
) -> Result<(), AppError> {
    publish_revoke(&state.redis, sid, user_id, "logout", None).await?;

    SessionRepository::new(&state.db)
        .revoke_session(sid, user_id, "logout")
        .await?;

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
            %user_id,
            ?sid,
            "failed to record auth.logout audit entry"
        );
    }
}
