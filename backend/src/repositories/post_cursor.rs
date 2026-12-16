//! Post pagination cursor queries.
//!
//! Keeps timestamp + `seq` tie-breaking and cursor lookup out of the large
//! post repository module.

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::error::ApiResult;
use crate::repositories::post_repository::{PostRepository, PostWithUser, PostWithUserRow};

impl PostRepository {
    /// List posts before a post cursor with pagination.
    ///
    /// Used for infinite scroll "load older messages" functionality.
    /// Returns posts before `(before, before_seq)` ordered newest first,
    /// using the monotonic `seq` column to break same-timestamp ties.
    pub async fn list_before(
        &self,
        channel_id: Uuid,
        before: DateTime<Utc>,
        before_seq: i64,
        limit: i64,
    ) -> ApiResult<Vec<PostWithUser>> {
        let rows = sqlx::query_as::<_, PostWithUserRow>(&format!(
            r#"
                SELECT {}
                FROM posts p
                LEFT JOIN users u ON p.user_id = u.id
                WHERE p.channel_id = $1
                  AND p.deleted_at IS NULL
                  AND (p.created_at < $2 OR (p.created_at = $2 AND p.seq < $4))
                ORDER BY p.created_at DESC, p.seq DESC
                LIMIT $3
                "#,
            Self::POST_COLUMNS
        ))
        .bind(channel_id)
        .bind(before)
        .bind(limit)
        .bind(before_seq)
        .fetch_all(&self.db)
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// List posts after a post cursor with pagination.
    ///
    /// Used for "load newer messages" functionality.
    /// Returns posts after `(after, after_seq)` ordered oldest first,
    /// using the monotonic `seq` column to break same-timestamp ties.
    pub async fn list_after(
        &self,
        channel_id: Uuid,
        after: DateTime<Utc>,
        after_seq: i64,
        limit: i64,
    ) -> ApiResult<Vec<PostWithUser>> {
        let rows = sqlx::query_as::<_, PostWithUserRow>(&format!(
            r#"
                SELECT {}
                FROM posts p
                LEFT JOIN users u ON p.user_id = u.id
                WHERE p.channel_id = $1
                  AND p.deleted_at IS NULL
                  AND (p.created_at > $2 OR (p.created_at = $2 AND p.seq > $4))
                ORDER BY p.created_at ASC, p.seq ASC
                LIMIT $3
                "#,
            Self::POST_COLUMNS
        ))
        .bind(channel_id)
        .bind(after)
        .bind(limit)
        .bind(after_seq)
        .fetch_all(&self.db)
        .await?;

        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// Get the `(created_at, seq)` cursor for a visible post in a channel.
    pub async fn get_post_cursor(
        &self,
        channel_id: Uuid,
        post_id: Uuid,
    ) -> ApiResult<Option<(DateTime<Utc>, i64)>> {
        let cursor = sqlx::query_as(
            "SELECT created_at, seq FROM posts WHERE id = $1 AND channel_id = $2 AND deleted_at IS NULL",
        )
        .bind(post_id)
        .bind(channel_id)
        .fetch_optional(&self.db)
        .await?;
        Ok(cursor)
    }
}
