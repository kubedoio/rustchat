use uuid::Uuid;

use crate::models::User;

use super::escape_like_pattern;

impl<'a> super::UserRepository<'a> {
    /// Search active users by username/display name (ILIKE match).
    ///
    /// Email matching is only enabled for global administrators: matching on a
    /// hidden email address would otherwise let ordinary users confirm another
    /// user's email by probing search results.
    pub async fn search_active(
        &self,
        query: &str,
        org_id: Option<Uuid>,
        include_email: bool,
        limit: i64,
    ) -> Result<Vec<User>, sqlx::Error> {
        let like = format!("%{}%", escape_like_pattern(query));
        sqlx::query_as::<_, User>(
            r#"
            SELECT * FROM users
            WHERE (
                    username ILIKE $1
                 OR display_name ILIKE $1
                 OR ($4::bool AND email ILIKE $1)
            )
              AND is_active = true
              AND deleted_at IS NULL
              AND ($3::uuid IS NULL OR org_id = $3)
            ORDER BY username ASC
            LIMIT $2
            "#,
        )
        .bind(like)
        .bind(limit)
        .bind(org_id)
        .bind(include_email)
        .fetch_all(self.pool)
        .await
    }

    /// Search active team members by username/display name (ILIKE match).
    ///
    /// Email matching is only enabled for global administrators to avoid
    /// exposing hidden email addresses to ordinary members.
    pub async fn search_team_members(
        &self,
        team_id: Uuid,
        query: &str,
        include_email: bool,
        limit: i64,
    ) -> Result<Vec<User>, sqlx::Error> {
        let like = format!("%{}%", escape_like_pattern(query));
        sqlx::query_as::<_, User>(
            r#"
            SELECT u.*
            FROM users u
            JOIN team_members tm ON u.id = tm.user_id
            WHERE tm.team_id = $1
              AND (
                    u.username ILIKE $2
                 OR u.display_name ILIKE $2
                 OR ($4::bool AND u.email ILIKE $2)
              )
              AND u.is_active = true
              AND u.deleted_at IS NULL
            ORDER BY u.username ASC
            LIMIT $3
            "#,
        )
        .bind(team_id)
        .bind(like)
        .bind(limit)
        .bind(include_email)
        .fetch_all(self.pool)
        .await
    }

    /// Search active channel members by username/display name (ILIKE match).
    ///
    /// Email matching is only enabled for global administrators to avoid
    /// exposing hidden email addresses to ordinary members.
    pub async fn search_channel_members(
        &self,
        channel_id: Uuid,
        query: &str,
        include_email: bool,
        limit: i64,
    ) -> Result<Vec<User>, sqlx::Error> {
        let like = format!("%{}%", escape_like_pattern(query));
        sqlx::query_as::<_, User>(
            r#"
            SELECT u.*
            FROM users u
            JOIN channel_members cm ON u.id = cm.user_id
            WHERE cm.channel_id = $1
              AND (
                    u.username ILIKE $2
                 OR u.display_name ILIKE $2
                 OR ($4::bool AND u.email ILIKE $2)
              )
              AND u.is_active = true
              AND u.deleted_at IS NULL
            ORDER BY u.username ASC
            LIMIT $3
            "#,
        )
        .bind(channel_id)
        .bind(like)
        .bind(limit)
        .bind(include_email)
        .fetch_all(self.pool)
        .await
    }

    /// Filter status target IDs to those the viewer may observe.
    ///
    /// Visibility allows the viewer themselves, global admins, users in the
    /// same organization (when both belong to an organization), and users
    /// sharing at least one team or channel. Missing/deleted users are excluded
    /// so existing and nonexistent unauthorized IDs are indistinguishable.
    pub async fn filter_visible_status_user_ids(
        &self,
        viewer_id: Uuid,
        viewer_org_id: Option<Uuid>,
        target_ids: &[Uuid],
        viewer_is_admin: bool,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        if target_ids.is_empty() {
            return Ok(Vec::new());
        }
        if viewer_is_admin {
            return sqlx::query_scalar(
                "SELECT id FROM users WHERE id = ANY($1) AND deleted_at IS NULL",
            )
            .bind(target_ids)
            .fetch_all(self.pool)
            .await;
        }

        sqlx::query_scalar(
            r#"
            SELECT u.id
            FROM users u
            WHERE u.id = ANY($1)
              AND u.deleted_at IS NULL
              AND (
                    u.id = $2
                 OR ($3::uuid IS NOT NULL AND u.org_id = $3)
                 OR EXISTS (
                        SELECT 1
                        FROM team_members tm1
                        JOIN team_members tm2 ON tm1.team_id = tm2.team_id
                        WHERE tm1.user_id = $2 AND tm2.user_id = u.id
                    )
                 OR EXISTS (
                        SELECT 1
                        FROM channel_members cm1
                        JOIN channel_members cm2 ON cm1.channel_id = cm2.channel_id
                        WHERE cm1.user_id = $2 AND cm2.user_id = u.id
                    )
              )
            "#,
        )
        .bind(target_ids)
        .bind(viewer_id)
        .bind(viewer_org_id)
        .fetch_all(self.pool)
        .await
    }

    /// Check whether `target_id` exists and is visible to the viewer.
    pub async fn can_view_user_status(
        &self,
        viewer_id: Uuid,
        viewer_org_id: Option<Uuid>,
        target_id: Uuid,
        viewer_is_admin: bool,
    ) -> Result<bool, sqlx::Error> {
        let visible = self
            .filter_visible_status_user_ids(viewer_id, viewer_org_id, &[target_id], viewer_is_admin)
            .await?;
        Ok(visible.contains(&target_id))
    }
}
