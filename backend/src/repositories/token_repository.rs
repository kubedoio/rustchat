use crate::models::session::{NewUserToken, UserToken};
use sqlx::PgPool;
use uuid::Uuid;

pub struct TokenRepository<'a> {
    pool: &'a PgPool,
}

impl<'a> TokenRepository<'a> {
    pub fn new(pool: &'a PgPool) -> Self {
        Self { pool }
    }
    pub async fn create(&self, token: &NewUserToken) -> Result<UserToken, sqlx::Error> {
        sqlx::query_as::<_, UserToken>(
            "INSERT INTO user_tokens (user_id, token_hash, token_prefix, description, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, $6) RETURNING *",
        )
        .bind(token.user_id)
        .bind(&token.token_hash)
        .bind(&token.token_prefix)
        .bind(&token.description)
        .bind(&token.scopes)
        .bind(token.expires_at)
        .fetch_one(self.pool)
        .await
    }
    pub async fn list_for_user(&self, user_id: Uuid) -> Result<Vec<UserToken>, sqlx::Error> {
        sqlx::query_as::<_, UserToken>(
            "SELECT * FROM user_tokens WHERE user_id = $1 ORDER BY created_at DESC, id",
        )
        .bind(user_id)
        .fetch_all(self.pool)
        .await
    }
    pub async fn list_all(&self, limit: i64, offset: i64) -> Result<Vec<UserToken>, sqlx::Error> {
        sqlx::query_as::<_, UserToken>(
            "SELECT * FROM user_tokens ORDER BY created_at DESC, id LIMIT $1 OFFSET $2",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(self.pool)
        .await
    }

    pub async fn search_all(
        &self,
        term: &str,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<UserToken>, sqlx::Error> {
        sqlx::query_as::<_, UserToken>(
            "SELECT * FROM user_tokens WHERE description ILIKE '%' || $1 || '%'
             ORDER BY created_at DESC, id LIMIT $2 OFFSET $3",
        )
        .bind(term)
        .bind(limit)
        .bind(offset)
        .fetch_all(self.pool)
        .await
    }

    pub async fn find_by_hash(&self, token_hash: &str) -> Result<Option<UserToken>, sqlx::Error> {
        sqlx::query_as::<_, UserToken>("SELECT * FROM user_tokens WHERE token_hash = $1")
            .bind(token_hash)
            .fetch_optional(self.pool)
            .await
    }

    pub async fn get_by_id(&self, token_id: Uuid) -> Result<Option<UserToken>, sqlx::Error> {
        sqlx::query_as::<_, UserToken>("SELECT * FROM user_tokens WHERE id = $1")
            .bind(token_id)
            .fetch_optional(self.pool)
            .await
    }
    pub async fn set_active(
        &self,
        token_id: Uuid,
        user_id: Uuid,
        active: bool,
    ) -> Result<u64, sqlx::Error> {
        sqlx::query("UPDATE user_tokens SET is_active = $3 WHERE id = $1 AND user_id = $2")
            .bind(token_id)
            .bind(user_id)
            .bind(active)
            .execute(self.pool)
            .await
            .map(|result| result.rows_affected())
    }
    pub async fn delete(&self, token_id: Uuid, user_id: Uuid) -> Result<u64, sqlx::Error> {
        sqlx::query("DELETE FROM user_tokens WHERE id = $1 AND user_id = $2")
            .bind(token_id)
            .bind(user_id)
            .execute(self.pool)
            .await
            .map(|result| result.rows_affected())
    }
}
