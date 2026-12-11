use sqlx::PgPool;
use uuid::Uuid;

/// A channel member eligible to receive a notification email.
///
/// Both persisted email-preference surfaces are returned raw so the caller can
/// combine them: `user_profile_email` is `users.notify_props ->> 'email'` (the
/// v4 profile patch) and `user_pref_email` is `user_preferences.notify_email`
/// (the web settings UI). `channel_mark_unread` is the legacy channel-mute
/// marker.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MemberEmailRecipient {
    pub user_id: Uuid,
    pub email: String,
    pub user_name: String,
    pub user_profile_email: Option<String>,
    pub user_pref_email: Option<String>,
    pub channel_mark_unread: String,
}

/// Notification-email recipient queries.
pub struct EmailNotificationRepository<'a> {
    pool: &'a PgPool,
}

impl<'a> EmailNotificationRepository<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }

    /// Load notification-email recipients for a channel in one query.
    ///
    /// Returns every active, non-deleted channel member except `exclude_user_id`
    /// (the post author) that has a usable email address. Selection is
    /// membership-based rather than presence-based: email is queued for members
    /// whose preferences allow it, whether or not they are currently connected.
    pub async fn get_email_recipients_for_members(
        &self,
        channel_id: Uuid,
        exclude_user_id: Uuid,
    ) -> Result<Vec<MemberEmailRecipient>, sqlx::Error> {
        sqlx::query_as::<_, MemberEmailRecipient>(
            r#"
            SELECT
                cm.user_id,
                u.email,
                COALESCE(NULLIF(u.display_name, ''), u.username) AS user_name,
                u.notify_props ->> 'email' AS user_profile_email,
                up.notify_email AS user_pref_email,
                COALESCE(cm.notify_props ->> 'mark_unread', '') AS channel_mark_unread
            FROM channel_members cm
            JOIN users u ON u.id = cm.user_id
            LEFT JOIN user_preferences up ON up.user_id = cm.user_id
            WHERE cm.channel_id = $1
              AND cm.user_id <> $2
              AND u.is_active = TRUE
              AND u.deleted_at IS NULL
              AND btrim(u.email) <> ''
            "#,
        )
        .bind(channel_id)
        .bind(exclude_user_id)
        .fetch_all(self.pool)
        .await
    }
}
