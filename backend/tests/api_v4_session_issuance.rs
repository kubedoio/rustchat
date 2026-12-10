//! E2-T3: every login path issues a durable session token.
//!
//! Each issued token must carry `sid`, `jti`, and `ver`, and must be backed by
//! an active `user_sessions` row. These tests exercise the v4 login, v1
//! register, and v1 login issuers against real PostgreSQL and Redis.

use chrono::{DateTime, Utc};
use rustchat::auth::jwt::validate_token_with_policy;
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

const JWT_SECRET: &str = "test-secret";

struct TestUser {
    id: Uuid,
    email: String,
    password: String,
}

async fn create_password_user(app: &TestApp, prefix: &str) -> TestUser {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Session Issuance Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("{prefix}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Session Issuance",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register user");
    assert_eq!(200, response.status().as_u16());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered user id");

    TestUser {
        id,
        email,
        password,
    }
}

async fn v4_login(app: &TestApp, user: &TestUser) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": user.email, "password": user.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, response.status().as_u16());

    response
        .headers()
        .get("Token")
        .expect("v4 login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn v1_login(app: &TestApp, user: &TestUser) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({"email": user.email, "password": user.password}))
        .send()
        .await
        .expect("v1 login");
    assert_eq!(200, response.status().as_u16());

    let body: serde_json::Value = response.json().await.expect("v1 login JSON");
    body["token"]
        .as_str()
        .expect("v1 login returns a token")
        .to_string()
}

async fn get_me(app: &TestApp, token: &str) -> u16 {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("GET /users/me")
        .status()
        .as_u16()
}

async fn user_token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

struct SessionRow {
    user_id: Uuid,
    token_version: i64,
    expires_at: DateTime<Utc>,
    revoked_at: Option<DateTime<Utc>>,
}

async fn session_row(app: &TestApp, sid: Uuid) -> SessionRow {
    let (user_id, token_version, expires_at, revoked_at): (
        Uuid,
        i64,
        DateTime<Utc>,
        Option<DateTime<Utc>>,
    ) = sqlx::query_as(
        "SELECT user_id, token_version, expires_at, revoked_at FROM user_sessions WHERE id = $1",
    )
    .bind(sid)
    .fetch_one(&app.db_pool)
    .await
    .expect("session row exists");

    SessionRow {
        user_id,
        token_version,
        expires_at,
        revoked_at,
    }
}

async fn evict_auth_cache(app: &TestApp, sid: Uuid, user_id: Uuid) {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    for key in [format!("sess:{sid}"), format!("uver:{user_id}")] {
        let _: i64 = deadpool_redis::redis::cmd("DEL")
            .arg(key)
            .query_async(&mut conn)
            .await
            .expect("DEL auth cache key");
    }
}

async fn active_session_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_sessions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count active sessions")
}

#[tokio::test]
async fn v4_login_issues_session_claims_and_active_row() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "v4issuance").await;

    let token = v4_login(&app, &user).await;
    let claims = validate_token_with_policy(&token, JWT_SECRET, None, None)
        .expect("login token decodes")
        .claims;

    let sid = claims.sid.expect("login token carries sid");
    assert!(claims.jti.is_some(), "login token carries jti");
    let ver = claims.ver.expect("login token carries ver");
    assert_eq!(ver, user_token_version(&app, user.id).await);

    let row = session_row(&app, sid).await;
    assert_eq!(row.user_id, user.id);
    assert_eq!(row.token_version, ver);
    assert!(row.revoked_at.is_none(), "new session is active");
    assert_eq!(row.expires_at.timestamp(), claims.exp);
}

#[tokio::test]
async fn v4_login_token_is_bound_to_its_session_row() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "v4bound").await;

    let token = v4_login(&app, &user).await;
    assert_eq!(200, get_me(&app, &token).await);

    let sid = validate_token_with_policy(&token, JWT_SECRET, None, None)
        .expect("login token decodes")
        .claims
        .sid
        .expect("login token carries sid");

    sqlx::query("UPDATE user_sessions SET revoked_at = NOW() WHERE id = $1")
        .bind(sid)
        .execute(&app.db_pool)
        .await
        .expect("revoke session row");

    // The positive cache entry from the 200 above is bounded at 60s; evict it
    // so the database is asked immediately, matching a real revocation event.
    evict_auth_cache(&app, sid, user.id).await;

    assert_eq!(401, get_me(&app, &token).await);
}

#[tokio::test]
async fn v1_register_issues_session_token_accepted_by_me() {
    let app = spawn_app().await;

    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Register Issuance Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("v1register{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Register Issuance",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("v1 register");
    assert_eq!(200, response.status().as_u16());

    let body: serde_json::Value = response.json().await.expect("register JSON");
    let token = body["token"].as_str().expect("register returns token");
    let claims = validate_token_with_policy(token, JWT_SECRET, None, None)
        .expect("register token decodes")
        .claims;

    let sid = claims.sid.expect("register token carries sid");
    assert!(claims.jti.is_some());
    assert!(claims.ver.is_some());
    assert_eq!(session_row(&app, sid).await.user_id, claims.sub);
    assert_eq!(200, get_me(&app, token).await);
}

#[tokio::test]
async fn v1_login_issues_session_token_accepted_by_me() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "v1login").await;

    let token = v1_login(&app, &user).await;
    let claims = validate_token_with_policy(&token, JWT_SECRET, None, None)
        .expect("v1 login token decodes")
        .claims;

    let sid = claims.sid.expect("v1 login token carries sid");
    assert!(claims.jti.is_some());
    assert_eq!(claims.ver, Some(user_token_version(&app, user.id).await));
    assert_eq!(session_row(&app, sid).await.user_id, user.id);
    assert_eq!(200, get_me(&app, &token).await);
}

#[tokio::test]
async fn second_login_creates_a_second_active_session() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "twologins").await;
    let baseline = active_session_count(&app, user.id).await;

    let first = v4_login(&app, &user).await;
    let second = v4_login(&app, &user).await;

    let first_sid = validate_token_with_policy(&first, JWT_SECRET, None, None)
        .expect("first token decodes")
        .claims
        .sid
        .expect("first token carries sid");
    let second_sid = validate_token_with_policy(&second, JWT_SECRET, None, None)
        .expect("second token decodes")
        .claims
        .sid
        .expect("second token carries sid");

    assert_ne!(first_sid, second_sid, "each login gets its own sid");
    assert!(session_row(&app, first_sid).await.revoked_at.is_none());
    assert!(session_row(&app, second_sid).await.revoked_at.is_none());
    assert_eq!(200, get_me(&app, &first).await);
    assert_eq!(200, get_me(&app, &second).await);
    assert_eq!(
        active_session_count(&app, user.id).await,
        baseline + 2,
        "each login leaves an active row without overwriting an earlier one"
    );
}
