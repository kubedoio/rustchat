//! Session lookup and revocation queries.
//!
//! Backs the `sid`/`ver` claims validated on every authenticated request.
//! Authoritative validity is decided by [`SessionRepository::get_active_session`],
//! which combines the session row with the user row in a single query.

use sqlx::{PgPool, Postgres};
use uuid::Uuid;

use crate::auth::policy::{AuthzResult, PolicyEngine};
use crate::models::session::{NewUserSession, UserSession};
use crate::repositories::admin_repository::ADMIN_DEACTIVATION_GUARD_LOCK;

/// Actor context required to authorize a role mutation inside the same
/// transaction that reads and updates the target row.
#[derive(Debug, Clone, Copy)]
pub struct RoleChangeAuthorization<'a> {
    pub actor_role: &'a str,
    pub actor_org_id: Option<Uuid>,
}

#[derive(sqlx::FromRow)]
struct RoleChangeTarget {
    role: String,
    org_id: Option<Uuid>,
    is_active: bool,
    deleted_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Failure modes of the transactional role update.
#[derive(Debug)]
pub enum RoleChangeError {
    Database(sqlx::Error),
    Forbidden(String),
}

impl From<sqlx::Error> for RoleChangeError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

/// Minimal projection returned by active-session validation.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionWithUser {
    pub user_id: Uuid,
    pub token_version: i64,
    /// Whole seconds left before `expires_at`, computed by PostgreSQL so the
    /// cache TTL never outlives the session.
    pub remaining_ttl_secs: i64,
}

#[derive(Debug, sqlx::FromRow)]
pub struct LitePushDeviceRow {
    pub token: String,
    pub platform: String,
    pub session_id: Uuid,
}

/// Resolved native push target row after session, user, channel, membership,
/// and post checks. Formatting into v4 MM IDs happens in the API layer.
#[derive(Debug, sqlx::FromRow)]
pub struct NativePushTargetRow {
    pub channel_id: Uuid,
    pub post_id: Option<Uuid>,
    pub team_id: Uuid,
    pub channel_type: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
}

/// Delete all native push device rows and native target mappings for `user_id`
/// inside the caller's transaction. Legacy `user_devices` rows are never touched.
async fn delete_user_session_push_rows_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    user_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM lite_push_devices WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM native_push_targets WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Delete native push device rows and target mappings bound to `sids` inside
/// the caller's revocation transaction. An empty slice is a no-op.
pub async fn delete_session_bound_push_rows_tx(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    sids: &[Uuid],
) -> Result<(), sqlx::Error> {
    if sids.is_empty() {
        return Ok(());
    }
    sqlx::query("DELETE FROM lite_push_devices WHERE session_id = ANY($1)")
        .bind(sids)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM native_push_targets WHERE session_id = ANY($1)")
        .bind(sids)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

pub struct SessionRepository<'a> {
    pool: &'a PgPool,
}

impl<'a> SessionRepository<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Upsert a native Lite device registration bound to `sid` in the dedicated
    /// table that pre-#580 binaries never read.
    pub async fn attach_lite_device(
        &self,
        user_id: Uuid,
        sid: Uuid,
        device_id: &str,
        token: &str,
        platform: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"
            INSERT INTO lite_push_devices (user_id, device_id, token, platform, session_id)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (user_id, device_id)
            DO UPDATE SET token = EXCLUDED.token, platform = EXCLUDED.platform,
                          session_id = EXCLUDED.session_id, last_seen_at = NOW()
            "#,
        )
        .bind(user_id)
        .bind(device_id)
        .bind(token)
        .bind(platform)
        .bind(sid)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Detach a Lite device only for its owning session. Sid-less tokens no-op.
    pub async fn detach_lite_device(
        &self,
        user_id: Uuid,
        sid: Option<Uuid>,
        device_id: &str,
    ) -> Result<(), sqlx::Error> {
        let Some(sid) = sid else {
            return Ok(());
        };
        sqlx::query(
            "DELETE FROM lite_push_devices WHERE user_id = $1 AND device_id = $2 AND session_id = $3",
        )
        .bind(user_id)
        .bind(device_id)
        .bind(sid)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    /// Active Lite devices whose bound session is unrevoked, unexpired, and
    /// matches the user's current token_version.
    pub async fn get_active_lite_devices(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<LitePushDeviceRow>, sqlx::Error> {
        sqlx::query_as::<_, LitePushDeviceRow>(
            r#"
            SELECT d.token, d.platform, d.session_id
            FROM lite_push_devices d
            JOIN users u ON u.id = d.user_id
            JOIN user_sessions s ON s.id = d.session_id AND s.user_id = d.user_id
            WHERE d.user_id = $1
              AND u.is_active = true AND u.deleted_at IS NULL
              AND s.revoked_at IS NULL AND s.expires_at > NOW()
              AND s.token_version = u.token_version
            "#,
        )
        .bind(user_id)
        .fetch_all(self.pool)
        .await
    }

    pub async fn delete_lite_device_by_token(
        &self,
        user_id: Uuid,
        token: &str,
    ) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM lite_push_devices WHERE user_id = $1 AND token = $2")
            .bind(user_id)
            .bind(token)
            .execute(self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    /// Look up an active native push target bound to `(user_id, sid)` whose
    /// session, user, channel, membership, and post are all currently valid.
    pub async fn resolve_native_push_target(
        &self,
        token_hash: &str,
        user_id: Uuid,
        sid: Uuid,
    ) -> Result<Option<NativePushTargetRow>, sqlx::Error> {
        sqlx::query_as::<_, NativePushTargetRow>(
            r#"
            SELECT t.channel_id, t.post_id, c.team_id, c.type::text AS channel_type, t.expires_at
            FROM native_push_targets t
            JOIN user_sessions s ON s.id = t.session_id
            JOIN users u ON u.id = t.user_id
            JOIN channels c ON c.id = t.channel_id
            WHERE t.token_hash = $1
              AND t.user_id = $2
              AND t.session_id = $3
              AND t.expires_at > NOW()
              AND s.revoked_at IS NULL AND s.expires_at > NOW() AND s.token_version = u.token_version
              AND u.is_active = true AND u.deleted_at IS NULL
              AND c.is_archived = false AND c.deleted_at IS NULL
              AND EXISTS (
                  SELECT 1 FROM channel_members cm
                  WHERE cm.channel_id = t.channel_id AND cm.user_id = t.user_id
              )
              AND (
                  t.post_id IS NULL OR EXISTS (
                      SELECT 1 FROM posts p
                      WHERE p.id = t.post_id AND p.channel_id = t.channel_id AND p.deleted_at IS NULL
                  )
              )
            "#,
        )
        .bind(token_hash)
        .bind(user_id)
        .bind(sid)
        .fetch_optional(self.pool)
        .await
    }

    /// Insert a session row. The caller supplies `id` separately as `sid` for
    /// the JWT, so this method only takes the insert DTO.
    pub async fn create_session(
        &self,
        session: &NewUserSession,
    ) -> Result<UserSession, sqlx::Error> {
        sqlx::query_as::<_, UserSession>(
            r#"
            INSERT INTO user_sessions
                (id, user_id, token_version, expires_at, user_agent, ip_address, props)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING *
            "#,
        )
        .bind(session.id)
        .bind(session.user_id)
        .bind(session.token_version)
        .bind(session.expires_at)
        .bind(session.user_agent.as_deref())
        .bind(session.ip_address.as_deref())
        .bind(&session.props)
        .fetch_one(self.pool)
        .await
    }

    /// Return the session only when it is usable right now.
    ///
    /// Any mismatch — missing/revoked/expired session, stale token version,
    /// inactive or deleted user — returns `None` so callers cannot distinguish
    /// the failure reason.
    pub async fn get_active_session(
        &self,
        sid: Uuid,
        ver: i64,
    ) -> Result<Option<SessionWithUser>, sqlx::Error> {
        sqlx::query_as::<_, SessionWithUser>(
            r#"
            SELECT s.user_id,
                   s.token_version,
                   FLOOR(EXTRACT(EPOCH FROM (s.expires_at - NOW())))::BIGINT
                       AS remaining_ttl_secs
            FROM user_sessions s
            JOIN users u ON u.id = s.user_id
            WHERE s.id = $1
              AND s.revoked_at IS NULL
              AND s.expires_at > NOW()
              AND s.token_version = u.token_version
              AND u.is_active
              AND u.deleted_at IS NULL
              AND u.token_version = $2
            "#,
        )
        .bind(sid)
        .bind(ver)
        .fetch_optional(self.pool)
        .await
    }

    pub async fn list_active_for_user(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<UserSession>, sqlx::Error> {
        sqlx::query_as::<_, UserSession>(
            r#"SELECT * FROM user_sessions
               WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > NOW()"#,
        )
        .bind(user_id)
        .fetch_all(self.pool)
        .await
    }

    pub async fn get_session_for_user(
        &self,
        sid: Uuid,
        user_id: Uuid,
        active_only: bool,
    ) -> Result<Option<UserSession>, sqlx::Error> {
        sqlx::query_as::<_, UserSession>(
            r#"SELECT * FROM user_sessions
               WHERE id = $1 AND user_id = $2
                 AND ($3 = FALSE OR (revoked_at IS NULL AND expires_at > NOW()))"#,
        )
        .bind(sid)
        .bind(user_id)
        .bind(active_only)
        .fetch_optional(self.pool)
        .await
    }

    /// Current user-level token version, used to classify a rejected session.
    pub async fn get_user_token_version(&self, user_id: Uuid) -> Result<Option<i64>, sqlx::Error> {
        sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_optional(self.pool)
            .await
    }

    pub async fn revoke_all_and_bump(
        &self,
        user_id: Uuid,
        reason: &str,
    ) -> Result<(i64, Vec<Uuid>), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        // Lock order is `users` then `user_sessions`, matching
        // `bump_version_and_revoke_all_tx` used by password changes. Reversing
        // it lets a concurrent revoke-all and password change deadlock.
        let token_version: i64 = sqlx::query_scalar(
            r#"UPDATE users SET token_version = token_version + 1
               WHERE id = $1 RETURNING token_version"#,
        )
        .bind(user_id)
        .fetch_one(&mut *tx)
        .await?;
        let sids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT id FROM user_sessions
               WHERE user_id = $1 AND revoked_at IS NULL AND expires_at > NOW()
               FOR UPDATE"#,
        )
        .bind(user_id)
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            r#"UPDATE user_sessions SET revoked_at = NOW(), revoked_reason = $2
               WHERE user_id = $1 AND revoked_at IS NULL"#,
        )
        .bind(user_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        delete_user_session_push_rows_tx(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok((token_version, sids))
    }

    /// Revoke one session owned by `user_id`. Returns rows affected.
    pub async fn revoke_session(
        &self,
        sid: Uuid,
        user_id: Uuid,
        reason: &str,
    ) -> Result<u64, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            r#"
            UPDATE user_sessions
            SET revoked_at = NOW(), revoked_reason = $3
            WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
            "#,
        )
        .bind(sid)
        .bind(user_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        let rows = result.rows_affected();
        if rows > 0 {
            delete_session_bound_push_rows_tx(&mut tx, &[sid]).await?;
        }
        tx.commit().await?;
        Ok(rows)
    }

    /// Revoke every active session for a user. Returns rows affected.
    pub async fn revoke_all_for_user(
        &self,
        user_id: Uuid,
        reason: &str,
    ) -> Result<u64, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(
            r#"
            UPDATE user_sessions
            SET revoked_at = NOW(), revoked_reason = $2
            WHERE user_id = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(user_id)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        delete_user_session_push_rows_tx(&mut tx, user_id).await?;
        tx.commit().await?;
        Ok(result.rows_affected())
    }

    /// Increment `users.token_version`, invalidating every issued token.
    pub async fn bump_token_version(&self, user_id: Uuid) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"
            UPDATE users
            SET token_version = token_version + 1
            WHERE id = $1
            RETURNING token_version
            "#,
        )
        .bind(user_id)
        .fetch_one(self.pool)
        .await
    }

    /// Bump `users.token_version` and revoke every active session inside a
    /// caller-owned transaction.
    ///
    /// Password change/reset must never leave a session at a pre-bump version:
    /// validation requires `session.token_version == users.token_version`, so
    /// the fence, the password hash, and the row revocation all commit or roll
    /// back together. Returns the new token version for the revocation publish.
    pub async fn bump_version_and_revoke_all_tx(
        tx: &mut sqlx::Transaction<'_, Postgres>,
        user_id: Uuid,
        reason: &str,
    ) -> Result<i64, sqlx::Error> {
        let token_version: i64 = sqlx::query_scalar(
            r#"
            UPDATE users
            SET token_version = token_version + 1
            WHERE id = $1
            RETURNING token_version
            "#,
        )
        .bind(user_id)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE user_sessions
            SET revoked_at = NOW(), revoked_reason = $2
            WHERE user_id = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(user_id)
        .bind(reason)
        .execute(&mut **tx)
        .await?;
        delete_user_session_push_rows_tx(tx, user_id).await?;

        Ok(token_version)
    }

    /// Change `users.role` and revoke every active session inside a
    /// caller-owned transaction.
    ///
    /// The signed token carries the role claim, so a role change is an
    /// authorization event: the new role, the `token_version` bump, and the row
    /// revocation commit together or roll back together. A missing user returns
    /// `None`. An unchanged role is also `None` and writes nothing at all:
    /// revoking on a no-op would log a user out when an idempotent Mattermost
    /// client repeats the same role request.
    ///
    /// The transaction takes the shared admin advisory lock before reading the
    /// target and refuses to demote the final active `system_admin`; this
    /// serializes role changes with deactivation and soft deletion so
    /// concurrent demotions cannot race past the last-admin guard. When
    /// `authorization` is supplied, the role hierarchy and organization checks
    /// are evaluated against the locked row before any write.
    pub async fn update_role_and_revoke_all_tx(
        tx: &mut sqlx::Transaction<'_, Postgres>,
        user_id: Uuid,
        role: &str,
        reason: &str,
        authorization: Option<RoleChangeAuthorization<'_>>,
    ) -> Result<Option<i64>, RoleChangeError> {
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(ADMIN_DEACTIVATION_GUARD_LOCK)
            .execute(&mut **tx)
            .await?;

        // Lock order is `users` then `user_sessions`, matching
        // `bump_version_and_revoke_all_tx` and `revoke_all_and_bump`.
        let target: Option<RoleChangeTarget> = sqlx::query_as(
            "SELECT role, org_id, is_active, deleted_at FROM users WHERE id = $1 FOR UPDATE",
        )
        .bind(user_id)
        .fetch_optional(&mut **tx)
        .await?;

        let Some(RoleChangeTarget {
            role: current_role,
            org_id: target_org_id,
            is_active,
            deleted_at,
        }) = target
        else {
            return Ok(None);
        };

        if let Some(authorization) = authorization {
            match PolicyEngine::check_role_mutation(
                authorization.actor_role,
                authorization.actor_org_id,
                &current_role,
                target_org_id,
                Some(role),
            ) {
                AuthzResult::Allow => {}
                AuthzResult::Deny(reason) => {
                    return Err(RoleChangeError::Forbidden(reason.to_string()))
                }
            }
        }

        if current_role == role {
            return Ok(None);
        }

        let removing_system_admin = PolicyEngine::has_system_admin_role(&current_role)
            && !PolicyEngine::has_system_admin_role(role);
        if is_active && deleted_at.is_none() && removing_system_admin {
            let active_admins: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM users WHERE is_active = true AND deleted_at IS NULL \
                 AND role ~ '(^|[[:space:],])system_admin([[:space:],]|$)'",
            )
            .fetch_one(&mut **tx)
            .await?;

            if active_admins <= 1 {
                return Err(RoleChangeError::Forbidden(
                    "Cannot remove the last active system administrator".to_string(),
                ));
            }
        }

        let token_version: i64 = sqlx::query_scalar(
            r#"
            UPDATE users
            SET role = $2, token_version = token_version + 1, updated_at = NOW()
            WHERE id = $1
            RETURNING token_version
            "#,
        )
        .bind(user_id)
        .bind(role)
        .fetch_one(&mut **tx)
        .await?;

        sqlx::query(
            r#"
            UPDATE user_sessions
            SET revoked_at = NOW(), revoked_reason = $2
            WHERE user_id = $1 AND revoked_at IS NULL
            "#,
        )
        .bind(user_id)
        .bind(reason)
        .execute(&mut **tx)
        .await?;
        delete_user_session_push_rows_tx(tx, user_id).await?;

        Ok(Some(token_version))
    }
}
