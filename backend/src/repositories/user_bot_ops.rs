use uuid::Uuid;

pub async fn lock_user_role_org(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
) -> Result<Option<(String, Option<Uuid>)>, sqlx::Error> {
    sqlx::query_as("SELECT role, org_id FROM users WHERE id = $1 AND deleted_at IS NULL FOR UPDATE")
        .bind(user_id)
        .fetch_optional(conn)
        .await
}

pub async fn mark_user_bot(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
) -> Result<u64, sqlx::Error> {
    sqlx::query("UPDATE users SET is_bot = true, updated_at = NOW() WHERE id = $1")
        .bind(user_id)
        .execute(conn)
        .await
        .map(|result| result.rows_affected())
}
