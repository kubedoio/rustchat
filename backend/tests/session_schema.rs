//! Schema contract tests for E2-T1 (revocable sessions and personal tokens).
//!
//! `spawn_app` creates a fresh database and runs every migration, so a passing
//! run proves `20261208000001_user_sessions_and_tokens.sql` applies from empty.

use crate::common::{create_test_user, spawn_app};
use chrono::{Duration, Utc};
use rustchat::models::{UserSession, UserToken};
use uuid::Uuid;

mod common;

fn future() -> chrono::DateTime<Utc> {
    Utc::now() + Duration::hours(1)
}

#[tokio::test]
async fn session_and_token_round_trip_and_cascade() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e2t1-schema-user").await;

    let session: UserSession = sqlx::query_as(
        r#"
        INSERT INTO user_sessions
            (user_id, token_version, expires_at, user_agent, ip_address, props)
        VALUES ($1, 3, $2, 'session-schema-test', '127.0.0.1', '{"k":"v"}'::jsonb)
        RETURNING *
        "#,
    )
    .bind(user.id)
    .bind(future())
    .fetch_one(&app.db_pool)
    .await
    .expect("session insert should succeed");

    assert_eq!(session.user_id, user.id);
    assert_eq!(session.token_version, 3);
    assert!(session.revoked_at.is_none());
    assert_eq!(session.props["k"], "v");
    assert!(session.is_active());

    let loaded_session: UserSession = sqlx::query_as("SELECT * FROM user_sessions WHERE id = $1")
        .bind(session.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("session should be selectable by id");
    assert_eq!(loaded_session.id, session.id);

    let token: UserToken = sqlx::query_as(
        r#"
        INSERT INTO user_tokens
            (user_id, token_hash, token_prefix, description, scopes, expires_at)
        VALUES ($1, $2, 'rct_', 'CI token', ARRAY['chat:read'], $3)
        RETURNING *
        "#,
    )
    .bind(user.id)
    .bind(format!("hash-{}", Uuid::new_v4()))
    .bind(future())
    .fetch_one(&app.db_pool)
    .await
    .expect("token insert should succeed");

    assert_eq!(token.user_id, user.id);
    assert_eq!(token.scopes, vec!["chat:read".to_string()]);
    assert!(token.is_active);
    assert!(token.is_valid());

    let loaded_token: UserToken = sqlx::query_as("SELECT * FROM user_tokens WHERE id = $1")
        .bind(token.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("token should be selectable by id");
    assert_eq!(loaded_token.id, token.id);

    // Deleting the owner must cascade to both child tables.
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user.id)
        .execute(&app.db_pool)
        .await
        .expect("user delete should succeed");

    let remaining_sessions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&app.db_pool)
            .await
            .expect("session count should be queryable");
    let remaining_tokens: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_tokens WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&app.db_pool)
            .await
            .expect("token count should be queryable");

    assert_eq!(
        remaining_sessions, 0,
        "sessions should cascade on user delete"
    );
    assert_eq!(remaining_tokens, 0, "tokens should cascade on user delete");
}

#[tokio::test]
async fn not_null_constraints_are_enforced() {
    let app = spawn_app().await;
    let user = create_test_user(&app.db_pool, "e2t1-null-user").await;

    let missing_session_expiry = sqlx::query(
        "INSERT INTO user_sessions (user_id, token_version, expires_at) VALUES ($1, 0, NULL)",
    )
    .bind(user.id)
    .execute(&app.db_pool)
    .await;
    assert!(
        missing_session_expiry.is_err(),
        "user_sessions.expires_at must reject NULL"
    );

    let missing_token_hash =
        sqlx::query("INSERT INTO user_tokens (user_id, token_hash) VALUES ($1, NULL)")
            .bind(user.id)
            .execute(&app.db_pool)
            .await;
    assert!(
        missing_token_hash.is_err(),
        "user_tokens.token_hash must reject NULL"
    );
}
