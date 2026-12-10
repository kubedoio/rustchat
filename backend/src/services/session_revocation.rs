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
                %user_id,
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
                %user_id,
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
            %user_id,
            has_sid = sid.is_some(),
            "failed to record auth.logout audit entry"
        );
    }
}
