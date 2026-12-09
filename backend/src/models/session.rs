//! Revocable session and personal access token models.
//!
//! Types only: these mirror the `user_sessions` and `user_tokens` tables from
//! migration `20261208000001_user_sessions_and_tokens.sql`. Lookup and
//! revocation queries belong in repositories.

use chrono::{DateTime, Utc};
use sqlx::FromRow;
use uuid::Uuid;

/// Server-side session row. The `id` is the `sid` claim of an issued JWT.
#[derive(Debug, Clone, FromRow)]
pub struct UserSession {
    pub id: Uuid,
    pub user_id: Uuid,
    /// Snapshot of `users.token_version` at issue time.
    pub token_version: i64,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub revoked_reason: Option<String>,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub props: serde_json::Value,
}

impl UserSession {
    /// Row-local convenience predicate: usable while neither revoked nor expired.
    ///
    /// This only looks at the row itself. Authoritative validation must also
    /// check `users.token_version`, `users.is_active`, and `users.deleted_at`
    /// using database time.
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none() && self.expires_at > Utc::now()
    }
}

/// Personal access token row. Only the hash of the secret is stored.
#[derive(Debug, Clone, FromRow)]
pub struct UserToken {
    pub id: Uuid,
    pub user_id: Uuid,
    pub token_hash: String,
    pub token_prefix: String,
    pub description: String,
    pub scopes: Vec<String>,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub last_used_at: Option<DateTime<Utc>>,
}

impl UserToken {
    pub fn is_expired(&self) -> bool {
        self.expires_at
            .map(|expires_at| expires_at <= Utc::now())
            .unwrap_or(false)
    }

    /// Row-local convenience predicate: usable while active and not past expiry.
    ///
    /// This only looks at the row itself. Authoritative validation must also
    /// check `users.token_version`, `users.is_active`, and `users.deleted_at`
    /// using database time.
    pub fn is_valid(&self) -> bool {
        self.is_active && !self.is_expired()
    }
}

/// Insert DTO for a new `user_sessions` row.
#[derive(Debug, Clone)]
pub struct NewUserSession {
    pub user_id: Uuid,
    pub token_version: i64,
    pub expires_at: DateTime<Utc>,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub props: serde_json::Value,
}

/// Insert DTO for a new `user_tokens` row.
///
/// `token_hash` is the hash of the plaintext secret; the secret itself is
/// returned to the caller once and never persisted.
#[derive(Debug, Clone)]
pub struct NewUserToken {
    pub user_id: Uuid,
    pub token_hash: String,
    pub token_prefix: String,
    pub description: String,
    pub scopes: Vec<String>,
    pub expires_at: Option<DateTime<Utc>>,
}
