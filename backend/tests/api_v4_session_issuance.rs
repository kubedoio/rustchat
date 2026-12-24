//! E2-T3: every login path issues a durable session token.
//!
//! Each issued token must carry `sid`, `jti`, and `ver`, and must be backed by
//! an active `user_sessions` row. These tests exercise the v4 login, v1
//! register, and v1 login issuers against real PostgreSQL and Redis.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{DateTime, Utc};
use rustchat::auth::jwt::validate_token_with_policy;
use rustchat::services::oauth_token_exchange::{
    create_exchange_code, create_exchange_code_with_sso, SsoExchangeChallenge,
};
use serde_json::json;
use sha2::{Digest, Sha256};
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

async fn session_ip_and_agent(app: &TestApp, sid: Uuid) -> (Option<String>, Option<String>) {
    sqlx::query_as("SELECT ip_address, user_agent FROM user_sessions WHERE id = $1")
        .bind(sid)
        .fetch_one(&app.db_pool)
        .await
        .expect("read session ip_address and user_agent")
}

fn token_sid(token: &str) -> Uuid {
    validate_token_with_policy(token, JWT_SECRET, None, None)
        .expect("token decodes")
        .claims
        .sid
        .expect("token carries sid")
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
        .header("User-Agent", "v1-register-agent/1.0")
        .header("X-Forwarded-For", "203.0.113.10")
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
    assert_eq!(
        session_ip_and_agent(&app, sid).await,
        (
            Some("127.0.0.1".to_string()),
            Some("v1-register-agent/1.0".to_string())
        )
    );
    assert_eq!(200, get_me(&app, token).await);
}

#[tokio::test]
async fn v1_and_v4_logins_record_peer_ip_and_ignore_spoofed_headers() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "loginip").await;

    let v1_response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .header("User-Agent", "v1-login-agent/1.0")
        .header("X-Forwarded-For", "203.0.113.10")
        .header("X-Real-IP", "198.51.100.5")
        .json(&json!({"email": user.email, "password": user.password}))
        .send()
        .await
        .expect("v1 login");
    assert_eq!(200, v1_response.status().as_u16());
    let v1_body: serde_json::Value = v1_response.json().await.expect("v1 login JSON");
    let v1_sid = token_sid(v1_body["token"].as_str().expect("v1 token"));
    assert_eq!(
        session_ip_and_agent(&app, v1_sid).await,
        (
            Some("127.0.0.1".to_string()),
            Some("v1-login-agent/1.0".to_string())
        )
    );

    let v4_response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .header("User-Agent", "v4-login-agent/1.0")
        .header("X-Forwarded-For", "203.0.113.10")
        .json(&json!({"login_id": user.email, "password": user.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, v4_response.status().as_u16());
    let v4_token = v4_response
        .headers()
        .get("Token")
        .expect("v4 Token header")
        .to_str()
        .expect("ASCII token")
        .to_string();
    assert_eq!(
        session_ip_and_agent(&app, token_sid(&v4_token)).await,
        (
            Some("127.0.0.1".to_string()),
            Some("v4-login-agent/1.0".to_string())
        )
    );
}

#[tokio::test]
async fn oauth_and_sso_exchanges_record_peer_ip() {
    let app = spawn_app().await;
    let user = create_password_user(&app, "exchangeip").await;

    let oauth_code = create_exchange_code(
        &app.redis_pool,
        user.id,
        user.email.clone(),
        "member".to_string(),
        None,
    )
    .await
    .expect("create oauth exchange code");
    let oauth_response = app
        .api_client
        .post(format!("{}/api/v1/oauth2/exchange", app.address))
        .header("User-Agent", "oauth-exchange-agent/1.0")
        .header("X-Forwarded-For", "203.0.113.10")
        .json(&json!({ "code": oauth_code }))
        .send()
        .await
        .expect("oauth exchange");
    assert_eq!(200, oauth_response.status().as_u16());
    let oauth_body: serde_json::Value = oauth_response.json().await.expect("oauth JSON");
    let oauth_sid = token_sid(oauth_body["token"].as_str().expect("oauth token"));
    assert_eq!(
        session_ip_and_agent(&app, oauth_sid).await,
        (
            Some("127.0.0.1".to_string()),
            Some("oauth-exchange-agent/1.0".to_string())
        )
    );

    let verifier = format!("verifier-{}", Uuid::new_v4().simple());
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = format!("state-{}", Uuid::new_v4().simple());
    let sso_code = create_exchange_code_with_sso(
        &app.redis_pool,
        user.id,
        user.email.clone(),
        "member".to_string(),
        None,
        Some(SsoExchangeChallenge {
            expected_state: state.clone(),
            code_challenge: challenge,
            code_challenge_method: "S256".to_string(),
        }),
    )
    .await
    .expect("create sso exchange code");
    let sso_response = app
        .api_client
        .post(format!(
            "{}/api/v4/users/login/sso/code-exchange",
            app.address
        ))
        .header("User-Agent", "sso-exchange-agent/1.0")
        .header("X-Forwarded-For", "203.0.113.10")
        .json(&json!({
            "login_code": sso_code,
            "code_verifier": verifier,
            "state": state,
        }))
        .send()
        .await
        .expect("sso exchange");
    assert_eq!(200, sso_response.status().as_u16());
    let sso_body: serde_json::Value = sso_response.json().await.expect("sso JSON");
    let sso_sid = token_sid(sso_body["token"].as_str().expect("sso token"));
    assert_eq!(
        session_ip_and_agent(&app, sso_sid).await,
        (
            Some("127.0.0.1".to_string()),
            Some("sso-exchange-agent/1.0".to_string())
        )
    );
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
