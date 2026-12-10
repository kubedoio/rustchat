//! E2-T3: logout revokes exactly the current session.
//!
//! These tests exercise the v4 and v1 logout handlers against real PostgreSQL
//! and Redis: the bearer token presented on logout must be rejected afterwards,
//! while other sessions for the same member stay valid.

use chrono::{DateTime, Utc};
use reqwest::Method;
use rustchat::auth::jwt::{create_token_with_policy, validate_token_with_policy};
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

const JWT_SECRET: &str = "test-secret";

struct Member {
    id: Uuid,
    email: String,
    password: String,
    role: String,
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Logout Revocation Org {org_id}"))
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
            "display_name": "Logout Revocation",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(200, response.status().as_u16());

    let (id, role): (Uuid, String) = sqlx::query_as("SELECT id, role FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered member");

    Member {
        id,
        email,
        password,
        role,
    }
}

async fn v4_login(app: &TestApp, member: &Member) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": member.email, "password": member.password}))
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

async fn v1_login(app: &TestApp, member: &Member) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({"email": member.email, "password": member.password}))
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

async fn request_logout(
    app: &TestApp,
    method: Method,
    path: &str,
    access: &str,
) -> reqwest::Response {
    app.api_client
        .request(method, format!("{}{}", app.address, path))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("logout request")
}

async fn get_me(app: &TestApp, access: &str) -> u16 {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("GET /users/me")
        .status()
        .as_u16()
}

fn sid_of(access: &str) -> Uuid {
    validate_token_with_policy(access, JWT_SECRET, None, None)
        .expect("session claim decodes")
        .claims
        .sid
        .expect("session claim carries sid")
}

async fn session_state(app: &TestApp, row_id: Uuid) -> (Option<DateTime<Utc>>, Option<String>) {
    sqlx::query_as("SELECT revoked_at, revoked_reason FROM user_sessions WHERE id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("session row exists")
}

async fn logout_audit_count(app: &TestApp, user_id: Uuid, row_id: Uuid) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'auth.logout'
          AND target_type = 'user_session'
          AND target_id = $2
        "#,
    )
    .bind(user_id)
    .bind(row_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count auth.logout rows")
}

async fn audit_legacy_flag(app: &TestApp, user_id: Uuid, row_id: Option<Uuid>) -> bool {
    let metadata: serde_json::Value = sqlx::query_scalar(
        r#"
        SELECT metadata
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'auth.logout'
          AND target_type = 'user_session'
          AND target_id IS NOT DISTINCT FROM $2
        ORDER BY created_at DESC
        LIMIT 1
        "#,
    )
    .bind(user_id)
    .bind(row_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("read auth.logout metadata");

    metadata["legacy"].as_bool().expect("legacy flag is a bool")
}

async fn session_row_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count session rows")
}

async fn active_session_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_sessions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count active session rows")
}

async fn token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

fn assert_cookie_cleared(response: &reqwest::Response) {
    let cookie = response
        .headers()
        .get("set-cookie")
        .expect("logout clears the auth cookie")
        .to_str()
        .expect("cookie header is valid ASCII");
    assert!(cookie.contains("MMAUTHTOKEN="), "cookie name is cleared");
    assert!(cookie.contains("Max-Age=0"), "cookie is expired");
}

#[tokio::test]
async fn v4_logout_revokes_only_the_presented_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4logout").await;
    let version_before = token_version(&app, member.id).await;

    let first = v4_login(&app, &member).await;
    let second = v4_login(&app, &member).await;
    let first_sid = sid_of(&first);
    let second_sid = sid_of(&second);
    assert_ne!(first_sid, second_sid);
    assert_eq!(200, get_me(&app, &first).await);
    assert_eq!(200, get_me(&app, &second).await);

    let response = request_logout(&app, Method::POST, "/api/v4/users/logout", &first).await;
    assert_eq!(200, response.status().as_u16());
    assert_cookie_cleared(&response);
    let body: serde_json::Value = response.json().await.expect("logout JSON body");
    assert_eq!(body["status"], "OK");

    assert_eq!(401, get_me(&app, &first).await, "logged-out session dies");
    assert_eq!(200, get_me(&app, &second).await, "other session survives");

    let (revoked_at, reason) = session_state(&app, first_sid).await;
    assert!(revoked_at.is_some(), "logout marks the session row");
    assert_eq!(reason.as_deref(), Some("logout"));
    assert!(
        session_state(&app, second_sid).await.0.is_none(),
        "second session row is untouched"
    );

    assert_eq!(
        version_before,
        token_version(&app, member.id).await,
        "logout never bumps users.token_version"
    );
    assert_eq!(1, logout_audit_count(&app, member.id, first_sid).await);
    assert!(!audit_legacy_flag(&app, member.id, Some(first_sid)).await);
}

#[tokio::test]
async fn replayed_logout_token_is_rejected_by_the_middleware() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4replay").await;
    let access = v4_login(&app, &member).await;

    let response = request_logout(&app, Method::POST, "/api/v4/users/logout", &access).await;
    assert_eq!(200, response.status().as_u16());

    assert_eq!(401, get_me(&app, &access).await);
    assert_eq!(401, get_me(&app, &access).await, "replay stays rejected");
}

#[tokio::test]
async fn legacy_token_logout_clears_cookie_without_touching_a_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4legacy").await;
    let rows_before = session_row_count(&app, member.id).await;
    let active_before = active_session_count(&app, member.id).await;

    let legacy = create_token_with_policy(
        member.id,
        &member.email,
        &member.role,
        None,
        JWT_SECRET,
        None,
        None,
        1,
    )
    .expect("mint legacy credential");

    let response = request_logout(&app, Method::POST, "/api/v4/users/logout", &legacy).await;
    assert_eq!(200, response.status().as_u16());
    assert_cookie_cleared(&response);
    let body: serde_json::Value = response.json().await.expect("logout JSON body");
    assert_eq!(body["status"], "OK");

    assert_eq!(
        rows_before,
        session_row_count(&app, member.id).await,
        "legacy logout touches no session row"
    );
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "legacy logout revokes nothing"
    );
    assert_eq!(
        200,
        get_me(&app, &legacy).await,
        "legacy token remains valid while enforcement is off"
    );
    assert!(audit_legacy_flag(&app, member.id, None).await);
}

#[tokio::test]
async fn v1_logout_revokes_only_the_presented_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v1logout").await;

    let first = v1_login(&app, &member).await;
    let second = v1_login(&app, &member).await;
    let first_sid = sid_of(&first);
    let second_sid = sid_of(&second);
    assert_eq!(200, get_me(&app, &first).await);
    assert_eq!(200, get_me(&app, &second).await);

    let response = request_logout(&app, Method::POST, "/api/v1/auth/logout", &first).await;
    assert_eq!(200, response.status().as_u16());
    assert_cookie_cleared(&response);
    let body: serde_json::Value = response.json().await.expect("logout JSON body");
    assert_eq!(body["success"], true);

    assert_eq!(401, get_me(&app, &first).await, "logged-out session dies");
    assert_eq!(200, get_me(&app, &second).await, "other session survives");

    let (revoked_at, reason) = session_state(&app, first_sid).await;
    assert!(revoked_at.is_some(), "logout marks the session row");
    assert_eq!(reason.as_deref(), Some("logout"));
    assert!(session_state(&app, second_sid).await.0.is_none());
    assert_eq!(1, logout_audit_count(&app, member.id, first_sid).await);
}

#[tokio::test]
async fn logout_revocation_dependency_failure_returns_503() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4failure").await;
    let access = v4_login(&app, &member).await;

    // Warm both auth cache entries so the extractor itself does not need
    // PostgreSQL; the closed pool must only affect the revocation write.
    assert_eq!(200, get_me(&app, &access).await);
    app.db_pool.close().await;

    let response = request_logout(&app, Method::POST, "/api/v4/users/logout", &access).await;
    assert_eq!(
        503,
        response.status().as_u16(),
        "dependency failure must be Service Unavailable, not Internal Server Error"
    );
}

#[tokio::test]
async fn get_logout_behaves_like_post_for_an_authenticated_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4getlogout").await;
    let access = v4_login(&app, &member).await;
    let row_id = sid_of(&access);

    let response = request_logout(&app, Method::GET, "/api/v4/users/logout", &access).await;
    assert_eq!(200, response.status().as_u16());
    assert_cookie_cleared(&response);
    let body: serde_json::Value = response.json().await.expect("logout JSON body");
    assert_eq!(body["status"], "OK");

    assert_eq!(401, get_me(&app, &access).await);
    let (revoked_at, reason) = session_state(&app, row_id).await;
    assert!(revoked_at.is_some());
    assert_eq!(reason.as_deref(), Some("logout"));
}
