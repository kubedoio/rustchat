//! JWT token handling

use chrono::{Duration, Utc};
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, TokenData, Validation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::AppError;

/// JWT claims
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    /// Subject (user ID)
    pub sub: Uuid,
    /// User email
    pub email: String,
    /// User role
    pub role: String,
    /// Organization ID (optional)
    pub org_id: Option<Uuid>,
    /// Session id (`user_sessions.id`). Absent on legacy tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sid: Option<Uuid>,
    /// Unique token id. Absent on legacy tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jti: Option<Uuid>,
    /// `users.token_version` at issue time. Absent on legacy tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ver: Option<i64>,
    /// JWT issuer
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iss: Option<String>,
    /// JWT audience
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aud: Option<String>,
    /// Issued at
    pub iat: i64,
    /// Expiration time
    pub exp: i64,
}

impl Claims {
    /// Create new claims for a user
    pub fn new(
        user_id: Uuid,
        email: String,
        role: String,
        org_id: Option<Uuid>,
        issuer: Option<String>,
        audience: Option<String>,
        expiry_hours: u64,
    ) -> Self {
        let now = Utc::now();
        let exp = now + Duration::hours(expiry_hours as i64);

        Self {
            sub: user_id,
            email,
            role,
            org_id,
            sid: None,
            jti: None,
            ver: None,
            iss: issuer,
            aud: audience,
            iat: now.timestamp(),
            exp: exp.timestamp(),
        }
    }

    /// Create session-aware claims for a user.
    ///
    /// The caller supplies `sid` (the row id of the `user_sessions` row being
    /// created) so the database row and the JWT share one identifier. `jti`
    /// is a fresh unique token id and `ver` is the user's current
    /// `token_version`.
    #[allow(clippy::too_many_arguments)]
    pub fn new_session(
        user_id: Uuid,
        email: String,
        role: String,
        org_id: Option<Uuid>,
        issuer: Option<String>,
        audience: Option<String>,
        expiry_hours: u64,
        sid: Uuid,
        jti: Uuid,
        ver: i64,
    ) -> Self {
        let now = Utc::now();
        let exp = now + Duration::hours(expiry_hours as i64);

        Self {
            sub: user_id,
            email,
            role,
            org_id,
            sid: Some(sid),
            jti: Some(jti),
            ver: Some(ver),
            iss: issuer,
            aud: audience,
            iat: now.timestamp(),
            exp: exp.timestamp(),
        }
    }
}

/// Create a JWT token for a user
pub fn create_token(
    user_id: Uuid,
    email: &str,
    role: &str,
    org_id: Option<Uuid>,
    secret: &str,
    expiry_hours: u64,
) -> Result<String, AppError> {
    create_token_with_policy(
        user_id,
        email,
        role,
        org_id,
        secret,
        None,
        None,
        expiry_hours,
    )
}

/// Create a JWT token for a user with optional issuer/audience policy.
#[allow(clippy::too_many_arguments)]
pub fn create_token_with_policy(
    user_id: Uuid,
    email: &str,
    role: &str,
    org_id: Option<Uuid>,
    secret: &str,
    issuer: Option<&str>,
    audience: Option<&str>,
    expiry_hours: u64,
) -> Result<String, AppError> {
    let claims = Claims::new(
        user_id,
        email.to_string(),
        role.to_string(),
        org_id,
        issuer.map(|s| s.to_string()),
        audience.map(|s| s.to_string()),
        expiry_hours,
    );
    let key = EncodingKey::from_secret(secret.as_bytes())
        .map_err(|e| AppError::Internal(format!("Failed to create token: {}", e)))?;

    encode(&Header::default(), &claims, &key)
        .map_err(|e| AppError::Internal(format!("Failed to create token: {}", e)))
}

/// Create a JWT token that carries the full session identity claims.
///
/// Every newly issued user token must include `sub`, `sid`, `jti`, and `ver`.
/// The caller owns the session row id (`sid`) so the insert and the claim can
/// be produced from the same value, and passes the user's current
/// `token_version` (`ver`).
#[allow(clippy::too_many_arguments)]
pub fn create_session_token_with_policy(
    user_id: Uuid,
    email: &str,
    role: &str,
    org_id: Option<Uuid>,
    secret: &str,
    issuer: Option<&str>,
    audience: Option<&str>,
    expiry_hours: u64,
    sid: Uuid,
    ver: i64,
) -> Result<(String, Claims), AppError> {
    let claims = Claims::new_session(
        user_id,
        email.to_string(),
        role.to_string(),
        org_id,
        issuer.map(|s| s.to_string()),
        audience.map(|s| s.to_string()),
        expiry_hours,
        sid,
        Uuid::new_v4(),
        ver,
    );

    let key = EncodingKey::from_secret(secret.as_bytes())
        .map_err(|e| AppError::Internal(format!("Failed to create token: {}", e)))?;
    let token = encode(&Header::default(), &claims, &key)
        .map_err(|e| AppError::Internal(format!("Failed to create token: {}", e)))?;

    Ok((token, claims))
}

/// Validate and decode a JWT token
pub fn validate_token(token: &str, secret: &str) -> Result<TokenData<Claims>, AppError> {
    validate_token_with_policy(token, secret, None, None)
}

/// Validate and decode a JWT token with optional issuer/audience requirements.
pub fn validate_token_with_policy(
    token: &str,
    secret: &str,
    issuer: Option<&str>,
    audience: Option<&str>,
) -> Result<TokenData<Claims>, AppError> {
    let mut validation = Validation {
        leeway: 0,
        ..Validation::default()
    };
    // The contract requires `exp` to be strictly in the future; the default
    // 60s leeway would accept tokens up to a minute past expiry.
    if let Some(aud) = audience {
        validation.set_audience(&[aud]);
    }
    if let Some(iss) = issuer {
        validation.set_issuer(&[iss]);
    }

    let key = DecodingKey::from_secret(secret.as_bytes())
        .map_err(|e| AppError::Unauthorized(format!("Invalid token: {}", e)))?;
    decode::<Claims>(token, &key, &validation)
        .map_err(|e| AppError::Unauthorized(format!("Invalid token: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_create_and_validate_token() {
        let user_id = Uuid::new_v4();
        let secret = "test-secret-key";

        let token = create_token(user_id, "test@example.com", "member", None, secret, 24).unwrap();

        let decoded = validate_token(&token, secret).unwrap();
        assert_eq!(decoded.claims.sub, user_id);
        assert_eq!(decoded.claims.email, "test@example.com");
    }

    #[test]
    fn test_invalid_token() {
        let result = validate_token("invalid-token", "secret");
        assert!(result.is_err());
    }

    #[test]
    fn session_claims_round_trip() {
        let user_id = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let secret = "test-secret-key";

        let (token, issued) = create_session_token_with_policy(
            user_id,
            "session@example.com",
            "member",
            None,
            secret,
            Some("rustchat-test"),
            None,
            24,
            sid,
            7,
        )
        .unwrap();

        assert_eq!(issued.sub, user_id);
        assert_eq!(issued.sid, Some(sid));
        assert!(issued.jti.is_some());
        assert_eq!(issued.ver, Some(7));

        let decoded =
            validate_token_with_policy(&token, secret, Some("rustchat-test"), None).unwrap();
        assert_eq!(decoded.claims.sub, user_id);
        assert_eq!(decoded.claims.sid, Some(sid));
        assert_eq!(decoded.claims.jti, issued.jti);
        assert_eq!(decoded.claims.ver, Some(7));
    }

    #[test]
    fn token_expired_by_a_few_seconds_is_rejected() {
        let secret = "test-secret-key";
        let now = Utc::now().timestamp();
        let mut claims = Claims::new(
            Uuid::new_v4(),
            "expired@example.com".to_string(),
            "member".to_string(),
            None,
            None,
            None,
            1,
        );
        claims.iat = now - 65;
        claims.exp = now - 5;

        let token = encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(secret.as_bytes()).unwrap(),
        )
        .unwrap();

        assert!(validate_token_with_policy(&token, secret, None, None).is_err());
    }

    #[test]
    fn legacy_claims_without_session_fields_deserialize() {
        let legacy_json = serde_json::json!({
            "sub": Uuid::new_v4(),
            "email": "legacy@example.com",
            "role": "member",
            "iat": 1_700_000_000_i64,
            "exp": 4_102_444_800_i64
        });

        let claims: Claims = serde_json::from_value(legacy_json).unwrap();
        assert!(claims.sid.is_none());
        assert!(claims.jti.is_none());
        assert!(claims.ver.is_none());
    }

    #[test]
    fn session_token_emits_all_four_identity_claims() {
        let secret = "test-secret-key";
        let sid = Uuid::new_v4();

        let (token, claims) = create_session_token_with_policy(
            Uuid::new_v4(),
            "all@example.com",
            "member",
            None,
            secret,
            None,
            None,
            1,
            sid,
            0,
        )
        .unwrap();

        let value: serde_json::Value =
            jsonwebtoken::dangerous::insecure_decode::<serde_json::Value>(&token)
                .unwrap()
                .claims;
        assert!(value.get("sub").is_some());
        assert_eq!(value["sid"], serde_json::json!(sid));
        assert!(value.get("jti").is_some());
        assert_eq!(value["ver"], serde_json::json!(0));
        assert_eq!(claims.sid, Some(sid));
    }
}
