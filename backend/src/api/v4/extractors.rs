use axum::{
    extract::FromRequestParts,
    http::{
        header::{HeaderName, AUTHORIZATION},
        request::Parts,
    },
};
use uuid::Uuid;

use crate::api::AppState;
use crate::auth::middleware::{authenticate_claims, authenticate_pat, FromRef};
use crate::auth::policy::{AuthzResult, Permission, PolicyEngine};
use crate::auth::{validate_token_with_policy, Claims};
use crate::error::AppError;

pub struct MmAuthUser {
    pub user_id: Uuid,
    pub email: String,
    pub role: String,
    #[allow(dead_code)]
    pub org_id: Option<Uuid>,
    /// Session id from the signed token. `None` for a legacy token minted
    /// before sessions existed.
    pub sid: Option<Uuid>,
    /// True only for a sid-less JWT accepted during the migration window.
    /// Personal access tokens also have `sid: None` but are not legacy JWTs.
    pub legacy_jwt: bool,
}

impl From<Claims> for MmAuthUser {
    fn from(claims: Claims) -> Self {
        Self {
            user_id: claims.sub,
            email: claims.email,
            role: claims.role,
            org_id: claims.org_id,
            sid: claims.sid,
            legacy_jwt: claims.sid.is_none(),
        }
    }
}

impl MmAuthUser {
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

impl<S> FromRequestParts<S> for MmAuthUser
where
    S: Send + Sync,
    AppState: FromRef<S>,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let app_state = AppState::from_ref(state);

        // Track the transport: personal access tokens are Bearer-only, while
        // the Token header, bare Authorization, and MMAUTHTOKEN cookie remain
        // accepted only for session JWTs.
        let (token, is_bearer) = if let Some(auth_header) = parts.headers.get(AUTHORIZATION) {
            let auth_str = auth_header
                .to_str()
                .map_err(|_| AppError::Unauthorized("Invalid authorization header".to_string()))?;
            if let Some(stripped) = auth_str.strip_prefix("Bearer ") {
                (stripped.trim(), true)
            } else if let Some(stripped) = auth_str.strip_prefix("Token ") {
                (stripped.trim(), false)
            } else {
                (auth_str.trim(), false)
            }
        } else if let Some(token_header) = parts.headers.get(HeaderName::from_static("token")) {
            (
                token_header
                    .to_str()
                    .map_err(|_| AppError::Unauthorized("Invalid token header".to_string()))?
                    .trim(),
                false,
            )
        } else if let Some(cookie_header) = parts.headers.get(HeaderName::from_static("cookie")) {
            // Parse cookies to find MMAUTHTOKEN - used by img/video tags that can't send headers
            let cookie_str = cookie_header
                .to_str()
                .map_err(|_| AppError::Unauthorized("Invalid cookie header".to_string()))?;

            let token = cookie_str
                .split(';')
                .map(|s| s.trim())
                .find_map(|cookie| cookie.strip_prefix("MMAUTHTOKEN="))
                .ok_or_else(|| AppError::Unauthorized("Missing MMAUTHTOKEN cookie".to_string()))?;
            (token, false)
        } else {
            return Err(AppError::Unauthorized(
                "Missing authorization header".to_string(),
            ));
        };

        // Session JWTs keep the authoritative session-validation path. Only a
        // Bearer value that is not a valid JWT may fall back to personal access
        // token authentication; a stored but disabled/expired token is rejected.
        match validate_token_with_policy(
            token,
            &app_state.jwt_secret,
            app_state.jwt_issuer.as_deref(),
            app_state.jwt_audience.as_deref(),
        ) {
            Ok(token_data) => {
                authenticate_claims(&app_state, &token_data.claims).await?;
                Ok(MmAuthUser::from(token_data.claims))
            }
            Err(jwt_error) if is_bearer => match authenticate_pat(&app_state, token).await? {
                Some(user) => Ok(MmAuthUser {
                    user_id: user.user_id,
                    email: user.email,
                    role: user.role,
                    org_id: user.org_id,
                    sid: None,
                    legacy_jwt: false,
                }),
                None => Err(jwt_error),
            },
            Err(jwt_error) => Err(jwt_error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MmAuthUser;
    use uuid::Uuid;

    #[test]
    fn mm_auth_user_role_helpers_support_multi_role_strings() {
        let user = MmAuthUser {
            user_id: Uuid::new_v4(),
            email: "test@example.com".to_string(),
            role: "member admin".to_string(),
            org_id: None,
            sid: None,
            legacy_jwt: false,
        };

        assert!(user.has_role("admin"));
        assert!(user.has_role("member"));
        assert!(!user.has_role("org_admin"));
    }

    #[test]
    fn mm_auth_user_permission_helpers_work() {
        use crate::auth::policy::permissions;

        let user = MmAuthUser {
            user_id: Uuid::new_v4(),
            email: "test@example.com".to_string(),
            role: "org_admin member".to_string(),
            org_id: None,
            sid: None,
            legacy_jwt: false,
        };

        assert!(user.has_permission(&permissions::USER_MANAGE));
        assert!(!user.has_permission(&permissions::ADMIN_FULL));
        assert!(user.can_access_owned(user.user_id, &permissions::ADMIN_FULL));
    }
}
