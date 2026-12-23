//! Auth middleware and extractors

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    extract::FromRequestParts,
    http::{header::AUTHORIZATION, request::Parts},
};
use deadpool_redis::redis::{cmd, AsyncCommands};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::jwt::{validate_token_with_policy, Claims};
use super::policy::{AuthzResult, Permission, PolicyEngine};
use super::revocation::{
    session_cache_key, user_version_cache_key, AUTH_CACHE_TTL_SECS, REVOKED_MARKER,
};
use crate::api::AppState;
use crate::error::AppError;
use crate::repositories::{SessionRepository, TokenRepository};

/// Authenticated user extracted from JWT
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub user_id: Uuid,
    pub email: String,
    pub role: String,
    pub org_id: Option<Uuid>,
    /// Session id from the signed token. `None` for a legacy token minted
    /// before sessions existed.
    pub sid: Option<Uuid>,
    /// True only for a sid-less JWT accepted during the migration window.
    /// Personal access tokens also have `sid: None` but are not legacy JWTs.
    pub legacy_jwt: bool,
}

impl From<Claims> for AuthUser {
    fn from(claims: Claims) -> Self {
        Self {
            user_id: claims.sub,
            email: claims.email,
            role: claims.role,
            org_id: claims.org_id,
            legacy_jwt: claims.sid.is_none(),
            sid: claims.sid,
        }
    }
}

impl AuthUser {
    pub fn has_role(&self, role: &str) -> bool {
        if self.legacy_jwt && PolicyEngine::is_privileged_role(role) {
            crate::telemetry::metrics::LEGACY_JWT_PRIVILEGED_DENIED_TOTAL.inc();
            return false;
        }
        self.role.split_whitespace().any(|r| r == role)
    }

    pub fn has_permission(&self, permission: &Permission) -> bool {
        if self.legacy_jwt && PolicyEngine::requires_session_bound(permission) {
            crate::telemetry::metrics::LEGACY_JWT_PRIVILEGED_DENIED_TOTAL.inc();
            return false;
        }
        matches!(
            PolicyEngine::check_permission(&self.role, permission),
            AuthzResult::Allow
        )
    }

    pub fn is_global_admin(&self) -> bool {
        !self.legacy_jwt && PolicyEngine::is_global_admin(&self.role)
    }

    pub fn can_access_owned(&self, owner_id: Uuid, permission: &Permission) -> bool {
        self.user_id == owner_id || self.has_permission(permission)
    }
}

impl<S> FromRequestParts<S> for AuthUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let app_state = AppState::from_ref(state);

        // Extract Authorization header
        let auth_header = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| AppError::Unauthorized("Missing authorization header".to_string()))?;

        // Parse Bearer token
        let token = auth_header
            .strip_prefix("Bearer ")
            .ok_or_else(|| AppError::Unauthorized("Invalid authorization format".to_string()))?;

        // A signed JWT always goes through session validation. Only a value
        // that is not a valid JWT may fall back to personal access token auth.
        match validate_token_with_policy(
            token,
            &app_state.jwt_secret,
            app_state.jwt_issuer.as_deref(),
            app_state.jwt_audience.as_deref(),
        ) {
            Ok(token_data) => {
                authenticate_claims(&app_state, &token_data.claims).await?;
                Ok(AuthUser::from(token_data.claims))
            }
            Err(jwt_error) => match authenticate_pat(&app_state, token).await? {
                Some(user) => Ok(user),
                None => Err(jwt_error),
            },
        }
    }
}

/// Process-wide rate limiter for the legacy-token warning.
static LEGACY_WARN_LAST: OnceLock<Mutex<Instant>> = OnceLock::new();

/// Warn at most once per minute while legacy tokens are still accepted.
fn warn_legacy_session_claims_once() {
    let last = LEGACY_WARN_LAST.get_or_init(|| {
        Mutex::new(
            Instant::now()
                .checked_sub(Duration::from_secs(61))
                .unwrap_or_else(Instant::now),
        )
    });

    let Ok(mut last) = last.lock() else {
        return;
    };

    if last.elapsed() >= Duration::from_secs(60) {
        *last = Instant::now();
        tracing::warn!(
            "legacy JWT without sid/jti/ver accepted because AUTH_SESSION_ENFORCEMENT is off; \
             enable enforcement after all clients have re-authenticated"
        );
    }
}

/// Validate the session identity carried by a signed, unexpired JWT.
///
/// This is the single validation path shared by `AuthUser` and `MmAuthUser`.
/// It runs after signature/expiry/issuer checks and fails closed:
///
/// * legacy tokens are allowed only while `AUTH_SESSION_ENFORCEMENT` is off;
/// * revocation and token-version checks use Redis (`sess:{sid}` and
///   `uver:{user_id}`, 60s TTL) with a PostgreSQL fallback on any cache miss
///   or Redis error;
/// * a database error returns 503, never an authenticated request.
pub async fn authenticate_claims(state: &AppState, claims: &Claims) -> Result<(), AppError> {
    let Some(sid) = claims.sid else {
        if state.config.auth_session_enforcement {
            return Err(AppError::Unauthorized("session required".to_string()));
        }

        warn_legacy_session_claims_once();
        ensure_user_access_active(state, claims.sub).await?;
        crate::telemetry::metrics::LEGACY_JWT_ACCEPTED_TOTAL.inc();
        return Ok(());
    };

    if claims.jti.is_none() {
        return Err(AppError::Unauthorized("invalid session claims".to_string()));
    }
    let Some(ver) = claims.ver else {
        return Err(AppError::Unauthorized("invalid session claims".to_string()));
    };

    // Cache read: a tombstone is authoritative and can never be overwritten
    // by an in-flight populate (`SET ... NX`). A known session is accepted
    // only when its user matches the subject and the cached token version
    // still equals the claim.
    if let Some(cached_value) = read_cached_session(&state.redis, sid).await {
        if cached_value == REVOKED_MARKER {
            return Err(unauthorized_session());
        }

        let Ok(cached_user_id) = Uuid::parse_str(&cached_value) else {
            return Err(unauthorized_session());
        };
        if cached_user_id != claims.sub {
            return Err(unauthorized_session());
        }
        if read_cached_version(&state.redis, cached_user_id).await == Some(ver) {
            return Ok(());
        }
    }

    let session = SessionRepository::new(&state.db)
        .get_active_session(sid, ver)
        .await
        .map_err(|error| {
            tracing::error!(%error, %sid, "session validation database query failed");
            AppError::ServiceUnavailable("session validation unavailable".to_string())
        })?;

    let Some(session) = session else {
        return Err(unauthorized_session());
    };

    // The session must belong to the subject in the signed token.
    if session.user_id != claims.sub {
        return Err(unauthorized_session());
    }

    populate_auth_cache(
        &state.redis,
        sid,
        session.user_id,
        session.token_version,
        session.remaining_ttl_secs,
    )
    .await;
    Ok(())
}

fn unauthorized_session() -> AppError {
    AppError::Unauthorized("session revoked or expired".to_string())
}

/// Whether Redis holds an authoritative revocation tombstone for `sid`.
///
/// Sockets use this in addition to the session row so a publish-then-persist
/// failure cannot leave an authenticated socket alive while HTTP rejects the
/// same token.
pub async fn is_session_tombstoned(redis: &deadpool_redis::Pool, sid: Uuid) -> bool {
    read_cached_session(redis, sid).await.as_deref() == Some(REVOKED_MARKER)
}

async fn read_cached_session(redis: &deadpool_redis::Pool, sid: Uuid) -> Option<String> {
    let mut conn = redis.get().await.ok()?;
    conn.get(session_cache_key(sid)).await.ok()?
}

async fn read_cached_version(redis: &deadpool_redis::Pool, user_id: Uuid) -> Option<i64> {
    let mut conn = redis.get().await.ok()?;
    let raw: Option<String> = conn.get(user_version_cache_key(user_id)).await.ok()?;
    raw.and_then(|value| value.parse::<i64>().ok())
}

/// Populate the positive cache entries without ever overwriting a tombstone.
///
/// `remaining_ttl_secs` comes from PostgreSQL, so the entry can never outlive
/// the session row. `NX` preserves a `revoked` marker written by a concurrent
/// revocation between the database read and this write.
///
/// Hidden from docs but `pub` so the integration suite can reproduce that
/// revoke-vs-repopulate interleaving deterministically.
#[doc(hidden)]
pub async fn populate_auth_cache(
    redis: &deadpool_redis::Pool,
    sid: Uuid,
    user_id: Uuid,
    ver: i64,
    remaining_ttl_secs: i64,
) {
    let ttl = remaining_ttl_secs.clamp(0, AUTH_CACHE_TTL_SECS as i64) as u64;
    if ttl == 0 {
        return;
    }

    let Ok(mut conn) = redis.get().await else {
        return;
    };

    let session_result: Result<Option<String>, redis::RedisError> = cmd("SET")
        .arg(session_cache_key(sid))
        .arg(user_id.to_string())
        .arg("EX")
        .arg(ttl)
        .arg("NX")
        .query_async(&mut conn)
        .await;
    if let Err(error) = session_result {
        tracing::debug!(%error, %sid, "failed to cache session validation");
    }

    let version_result: Result<Option<String>, redis::RedisError> = cmd("SET")
        .arg(user_version_cache_key(user_id))
        .arg(ver)
        .arg("EX")
        .arg(ttl)
        .arg("NX")
        .query_async(&mut conn)
        .await;
    if let Err(error) = version_result {
        tracing::debug!(%error, %user_id, "failed to cache token version");
    }
}

pub async fn ensure_user_access_active(
    app_state: &AppState,
    user_id: Uuid,
) -> Result<(), AppError> {
    let row: Option<(bool, Option<chrono::DateTime<chrono::Utc>>)> =
        sqlx::query_as("SELECT is_active, deleted_at FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(&app_state.db)
            .await
            .map_err(|error| {
                tracing::error!(%error, %user_id, "user access validation database query failed");
                AppError::ServiceUnavailable("session validation unavailable".to_string())
            })?;

    match row {
        Some((true, None)) => Ok(()),
        Some((false, _)) => Err(AppError::Unauthorized("Account is inactive".to_string())),
        Some((_, Some(_))) => Err(AppError::Unauthorized(
            "Account has been deleted".to_string(),
        )),
        None => Err(AppError::Unauthorized("User not found".to_string())),
    }
}

/// Authenticate a personal access token presented as a credential.
///
/// Returns `Ok(None)` when no stored token matches, letting the caller keep the
/// original JWT error. A matching row is accepted only while it is active and
/// unexpired and its owning user is active and not deleted. Token material is
/// never logged; database errors fail closed with 503.
pub async fn authenticate_pat(
    state: &AppState,
    token_secret: &str,
) -> Result<Option<AuthUser>, AppError> {
    let token_hash = hex::encode(Sha256::digest(token_secret.as_bytes()));
    let Some(token) = TokenRepository::new(&state.db)
        .find_by_hash(&token_hash)
        .await
        .map_err(|error| {
            tracing::error!(%error, "personal access token lookup failed");
            AppError::ServiceUnavailable("authentication unavailable".to_string())
        })?
    else {
        return Ok(None);
    };

    if !token.is_valid() {
        return Err(AppError::Unauthorized(
            "personal access token is inactive or expired".to_string(),
        ));
    }

    let owner: Option<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT id, email, role, org_id FROM users
         WHERE id = $1 AND is_active = true AND deleted_at IS NULL",
    )
    .bind(token.user_id)
    .fetch_optional(&state.db)
    .await
    .map_err(|error| {
        tracing::error!(%error, "personal access token owner lookup failed");
        AppError::ServiceUnavailable("authentication unavailable".to_string())
    })?;

    let Some((user_id, email, role, org_id)) = owner else {
        return Err(AppError::Unauthorized("Account is inactive".to_string()));
    };

    Ok(Some(AuthUser {
        user_id,
        email,
        role,
        org_id,
        sid: None,
        legacy_jwt: false,
    }))
}

/// Helper trait to extract AppState from state
pub trait FromRef<T> {
    fn from_ref(input: &T) -> Self;
}

impl FromRef<AppState> for AppState {
    fn from_ref(input: &AppState) -> Self {
        input.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::AuthUser;
    use uuid::Uuid;

    #[test]
    fn auth_user_role_helpers_support_multi_role_strings() {
        let user = AuthUser {
            user_id: Uuid::new_v4(),
            email: "test@example.com".to_string(),
            role: "system_admin team_admin".to_string(),
            org_id: None,
            sid: None,
            legacy_jwt: false,
        };

        assert!(user.has_role("system_admin"));
        assert!(user.has_role("team_admin"));
        assert!(!user.has_role("org_admin"));
    }

    #[test]
    fn auth_user_permission_helpers_work() {
        use crate::auth::policy::permissions;

        let user = AuthUser {
            user_id: Uuid::new_v4(),
            email: "test@example.com".to_string(),
            role: "member org_admin".to_string(),
            org_id: None,
            sid: None,
            legacy_jwt: false,
        };

        // org_admin does NOT grant SYSTEM_MANAGE (removed to prevent privilege escalation)
        assert!(!user.has_permission(&permissions::SYSTEM_MANAGE));
        assert!(user.has_permission(&permissions::USER_MANAGE));
        assert!(!user.has_permission(&permissions::ADMIN_FULL));

        assert!(user.can_access_owned(user.user_id, &permissions::ADMIN_FULL));
    }
}
