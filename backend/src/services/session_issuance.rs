//! Durable session issuance.
//!
//! Every login path funnels through [`issue_session_token`] so a token can
//! never be minted without a matching `sid`/`jti`/`ver` claim and an active
//! `user_sessions` row. The row is inserted *after* the token is minted: a
//! failed insert fails the login instead of leaving an orphan session, and a
//! failed mint cannot leave an orphan row.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::jwt::{create_session_token_with_policy, Claims};
use crate::error::AppError;
use crate::models::session::NewUserSession;
use crate::repositories::SessionRepository;

/// A freshly issued session token and the row identity it is bound to.
pub struct IssuedSession {
    pub token: String,
    pub claims: Claims,
    pub sid: Uuid,
    pub ver: i64,
}

/// Issue a JWT bound to a new active `user_sessions` row.
///
/// Order matters:
/// 1. read the current `users.role` and `users.token_version` atomically from
///    the database for an active, non-deleted user (a deactivated user never
///    gets a token, and a stale caller-supplied role can never be signed);
/// 2. mint the token with the database role and session claims;
/// 3. derive `expires_at` from the signed `exp`;
/// 4. insert the session row keyed by the same `sid`.
///
/// The token itself is never persisted. `ip_address` is validated as an IP
/// address before storage; a missing or invalid value stores NULL.
#[allow(clippy::too_many_arguments)]
pub async fn issue_session_token(
    state: &AppState,
    user_id: Uuid,
    email: &str,
    org_id: Option<Uuid>,
    user_agent: Option<&str>,
    ip_address: Option<&str>,
) -> Result<IssuedSession, AppError> {
    let current: Option<(String, i64)> = sqlx::query_as(
        "SELECT role, token_version FROM users WHERE id = $1 AND is_active = true AND deleted_at IS NULL",
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?;

    let (role, ver) = current
        .ok_or_else(|| AppError::Unauthorized("User is not allowed to sign in".to_string()))?;

    let sid = Uuid::new_v4();
    let (token, claims) = create_session_token_with_policy(
        user_id,
        email,
        &role,
        org_id,
        &state.jwt_secret,
        state.jwt_issuer.as_deref(),
        state.jwt_audience.as_deref(),
        state.jwt_expiry_hours,
        sid,
        ver,
    )?;

    let expires_at = DateTime::<Utc>::from_timestamp(claims.exp, 0)
        .ok_or_else(|| AppError::Internal("Failed to derive session expiry".to_string()))?;

    let normalized_ip = normalize_ip_address(ip_address);
    SessionRepository::new(&state.db)
        .create_session(&NewUserSession {
            id: sid,
            user_id,
            token_version: ver,
            expires_at,
            user_agent: user_agent.map(str::to_owned),
            ip_address: normalized_ip,
            props: serde_json::json!({}),
        })
        .await?;

    Ok(IssuedSession {
        token,
        claims,
        sid,
        ver,
    })
}

fn normalize_ip_address(ip_address: Option<&str>) -> Option<String> {
    ip_address
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<std::net::IpAddr>().ok())
        .map(|ip| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::normalize_ip_address;

    #[test]
    fn normalize_ip_address_accepts_ipv4_and_canonicalizes_ipv6() {
        assert_eq!(
            normalize_ip_address(Some("203.0.113.7")).as_deref(),
            Some("203.0.113.7")
        );
        assert_eq!(
            normalize_ip_address(Some("2001:0db8::0001")).as_deref(),
            Some("2001:db8::1")
        );
    }

    #[test]
    fn normalize_ip_address_trims_whitespace() {
        assert_eq!(
            normalize_ip_address(Some("  192.0.2.1  ")).as_deref(),
            Some("192.0.2.1")
        );
    }

    #[test]
    fn normalize_ip_address_rejects_missing_or_invalid_values() {
        for value in [
            None,
            Some(""),
            Some("   "),
            Some("unknown"),
            Some("garbage"),
        ] {
            assert_eq!(normalize_ip_address(value), None, "value: {value:?}");
        }
    }
}
