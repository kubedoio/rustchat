//! E2-T18: system role changes revoke the target's sessions.
//!
//! v4 authorization reads the role claim from the signed token, so a role
//! change must bump `users.token_version` and revoke every session row in one
//! transaction, then publish the `auth:revoke` fence. Exercised here against
//! real PostgreSQL and Redis through the v4 role endpoints.

use reqwest::{Method, StatusCode};
use rustchat::auth::revocation::user_version_cache_key;
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Role Revocation Org {org_id}"))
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
            "display_name": "Role Revocation",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(StatusCode::OK, response.status());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered member");

    Member {
        id,
        email,
        password,
    }
}

async fn register_admin(app: &TestApp, prefix: &str) -> (Member, String) {
    let admin = register_member(app, prefix).await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin.id)
        .execute(&app.db_pool)
        .await
        .expect("promote admin");
    let token = v4_login(app, &admin).await;
    (admin, token)
}

async fn set_role(app: &TestApp, user_id: Uuid, role: &str) {
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(user_id)
        .bind(role)
        .execute(&app.db_pool)
        .await
        .expect("update user role");
}

async fn v4_login(app: &TestApp, member: &Member) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": member.email, "password": member.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(StatusCode::OK, response.status());

    response
        .headers()
        .get("Token")
        .expect("login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn get_me_response(app: &TestApp, token: &str) -> reqwest::Response {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("GET /users/me")
}

async fn get_me_status(app: &TestApp, token: &str) -> StatusCode {
    get_me_response(app, token).await.status()
}

async fn get_me_json(app: &TestApp, token: &str) -> serde_json::Value {
    let response = get_me_response(app, token).await;
    assert_eq!(StatusCode::OK, response.status());
    response.json().await.expect("GET /users/me JSON")
}

async fn put_roles(app: &TestApp, token: &str, target: Uuid, roles: &str) -> reqwest::Response {
    app.api_client
        .request(
            Method::PUT,
            format!("{}/api/v4/users/{}/roles", app.address, target),
        )
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "roles": roles }))
        .send()
        .await
        .expect("PUT /users/{id}/roles")
}

async fn post_role_action(
    app: &TestApp,
    token: &str,
    target: Uuid,
    action: &str,
) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v4/users/{}/{}",
            app.address, target, action
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("role action request")
}

async fn token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

async fn stored_role(app: &TestApp, user_id: Uuid) -> String {
    sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.role")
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

async fn session_row_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count session rows")
}

async fn revoked_with_reason(app: &TestApp, user_id: Uuid, reason: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM user_sessions
        WHERE user_id = $1
          AND revoked_at IS NOT NULL
          AND revoked_reason = $2
        "#,
    )
    .bind(user_id)
    .bind(reason)
    .fetch_one(&app.db_pool)
    .await
    .expect("count revoked sessions for reason")
}

async fn role_change_audit_count(app: &TestApp, actor: Uuid, target: Uuid, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'user.update'
          AND target_type = 'user'
          AND target_id = $2
          AND metadata->>'action' = 'role_change'
          AND metadata->>'role' = $3
        "#,
    )
    .bind(actor)
    .bind(target)
    .bind(role)
    .fetch_one(&app.db_pool)
    .await
    .expect("count role change audit rows")
}

async fn cached_token_version(app: &TestApp, user_id: Uuid) -> Option<String> {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("GET")
        .arg(user_version_cache_key(user_id))
        .query_async(&mut conn)
        .await
        .expect("read cached token version")
}

#[tokio::test]
async fn demote_revokes_the_old_token() {
    let app = spawn_app().await;
    let (admin, admin_token) = register_admin(&app, "roledemoteadmin").await;

    let target = register_member(&app, "roledemotetarget").await;
    set_role(&app, target.id, "system_admin").await;
    let old_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &old_token).await);
    let version_before = token_version(&app, target.id).await;

    let response = post_role_action(&app, &admin_token, target.id, "demote").await;
    assert_eq!(StatusCode::OK, response.status());

    let rejected = get_me_response(&app, &old_token).await;
    assert_eq!(StatusCode::UNAUTHORIZED, rejected.status());
    let body = rejected.text().await.expect("rejection body");
    assert!(
        !body.contains(&old_token),
        "the rejection body must not echo the bearer token"
    );

    assert_eq!("member", stored_role(&app, target.id).await);
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "the demotion bumps the version exactly once"
    );
    assert_eq!(
        1,
        role_change_audit_count(&app, admin.id, target.id, "member").await,
        "the actor, target, and new role are audited"
    );

    let fresh = v4_login(&app, &target).await;
    // The Mattermost projection renders the stored `member` role as
    // `system_user`.
    let me = get_me_json(&app, &fresh).await;
    assert_eq!(
        "system_user", me["roles"],
        "a fresh login reports the demoted role"
    );
}

#[tokio::test]
async fn promote_revokes_the_old_token() {
    let app = spawn_app().await;
    let (admin, admin_token) = register_admin(&app, "rolepromoteadmin").await;

    let target = register_member(&app, "rolepromotetarget").await;
    let old_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &old_token).await);
    let version_before = token_version(&app, target.id).await;

    let response = post_role_action(&app, &admin_token, target.id, "promote").await;
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await
    );
    assert_eq!("system_admin", stored_role(&app, target.id).await);
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "the promotion bumps the version exactly once"
    );
    assert_eq!(
        1,
        role_change_audit_count(&app, admin.id, target.id, "system_admin").await,
        "the actor, target, and new role are audited"
    );

    let fresh = v4_login(&app, &target).await;
    let me = get_me_json(&app, &fresh).await;
    assert_eq!(
        "system_admin system_user", me["roles"],
        "a fresh login reports the promoted role"
    );
}

#[tokio::test]
async fn roles_update_revokes_the_old_token() {
    let app = spawn_app().await;
    let (_, admin_token) = register_admin(&app, "rolerolesadmin").await;

    let target = register_member(&app, "rolerolestarget").await;
    set_role(&app, target.id, "system_admin").await;
    let admin_target_token = v4_login(&app, &target).await;
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &admin_target_token).await
    );

    let response = put_roles(&app, &admin_token, target.id, "member").await;
    assert_eq!(StatusCode::OK, response.status());
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &admin_target_token).await,
        "the token carrying system_admin stops working after demotion"
    );
    assert_eq!("member", stored_role(&app, target.id).await);

    let member_token = v4_login(&app, &target).await;
    assert_eq!(
        "system_user",
        get_me_json(&app, &member_token).await["roles"]
    );

    let response = put_roles(&app, &admin_token, target.id, "system_admin").await;
    assert_eq!(StatusCode::OK, response.status());
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &member_token).await,
        "the member token stops working after promotion"
    );
    assert_eq!("system_admin", stored_role(&app, target.id).await);

    let fresh = v4_login(&app, &target).await;
    assert_eq!(
        "system_admin system_user",
        get_me_json(&app, &fresh).await["roles"],
        "a fresh login reports the promoted role"
    );
}

#[tokio::test]
async fn unchanged_role_does_not_revoke() {
    let app = spawn_app().await;
    let (admin, admin_token) = register_admin(&app, "rolenopadmin").await;

    let target = register_member(&app, "rolenoptarget").await;
    let token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &token).await);

    let version_before = token_version(&app, target.id).await;
    let rows_before = session_row_count(&app, target.id).await;
    let revoked_before = revoked_with_reason(&app, target.id, "role_change").await;
    assert_eq!("member", stored_role(&app, target.id).await);

    let response = put_roles(&app, &admin_token, target.id, "member").await;
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &token).await,
        "an unchanged role must not log the user out"
    );
    assert_eq!(
        version_before,
        token_version(&app, target.id).await,
        "an unchanged role must not bump token_version"
    );
    assert_eq!(
        rows_before,
        session_row_count(&app, target.id).await,
        "an unchanged role must not create or revoke session rows"
    );
    assert_eq!(
        revoked_before,
        revoked_with_reason(&app, target.id, "role_change").await,
        "an unchanged role must not revoke any session"
    );
    assert_eq!(
        0,
        role_change_audit_count(&app, admin.id, target.id, "member").await,
        "a no-op role request is not audited as a change"
    );
}

#[tokio::test]
async fn session_rows_are_revoked_and_version_bumped() {
    let app = spawn_app().await;
    let (_, admin_token) = register_admin(&app, "rolesessionadmin").await;

    let target = register_member(&app, "rolesessiontarget").await;
    set_role(&app, target.id, "system_admin").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &first).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &second).await);

    let version_before = token_version(&app, target.id).await;
    assert_eq!(
        Some(version_before.to_string()),
        cached_token_version(&app, target.id).await,
        "the warm-up requests cached the old token version"
    );
    let rows = session_row_count(&app, target.id).await;
    assert!(rows >= 2, "both logins created session rows");

    let response = post_role_action(&app, &admin_token, target.id, "demote").await;
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        0,
        active_session_count(&app, target.id).await,
        "every session row is revoked"
    );
    assert_eq!(
        rows,
        revoked_with_reason(&app, target.id, "role_change").await,
        "every session row carries the role_change reason"
    );
    let new_version = token_version(&app, target.id).await;
    assert_eq!(
        version_before + 1,
        new_version,
        "token_version increases by exactly one"
    );
    assert_eq!(
        Some(new_version.to_string()),
        cached_token_version(&app, target.id).await,
        "the published fence moved the cached token version"
    );
}

#[tokio::test]
async fn non_admin_cannot_change_roles() {
    let app = spawn_app().await;
    let caller = register_member(&app, "rolenonadmin").await;
    let caller_token = v4_login(&app, &caller).await;

    let target = register_member(&app, "rolenonadmintarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &target_token).await);

    let version_before = token_version(&app, target.id).await;
    let rows_before = session_row_count(&app, target.id).await;
    let revoked_before = revoked_with_reason(&app, target.id, "role_change").await;

    let response = put_roles(&app, &caller_token, target.id, "system_admin").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());

    assert_eq!("member", stored_role(&app, target.id).await);
    assert_eq!(
        version_before,
        token_version(&app, target.id).await,
        "a denied role change must not bump the target version"
    );
    assert_eq!(
        rows_before,
        session_row_count(&app, target.id).await,
        "a denied role change must not touch session rows"
    );
    assert_eq!(
        revoked_before,
        revoked_with_reason(&app, target.id, "role_change").await,
        "a denied role change must not revoke sessions"
    );
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &target_token).await,
        "the target's session still works"
    );
}

#[tokio::test]
async fn unknown_target_returns_the_documented_error() {
    let app = spawn_app().await;
    let (_, admin_token) = register_admin(&app, "roleunknownadmin").await;

    let missing = Uuid::new_v4();
    let response = put_roles(&app, &admin_token, missing, "member").await;
    // The handler resolves a well-formed UUID without a lookup, and the
    // repository treats a missing row as "nothing to change", so the existing
    // contract is a 200 no-op rather than a 500.
    assert_eq!(StatusCode::OK, response.status());

    let response = post_role_action(&app, &admin_token, missing, "demote").await;
    assert_eq!(StatusCode::OK, response.status());
}
