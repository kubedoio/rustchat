//! E2-T7: admin deactivation revokes sessions and bumps the token version.
//!
//! Exercises the v1 admin user API against real PostgreSQL and Redis. A
//! deactivation must be atomic (inactive user, version bump, revoked rows), the
//! version fence must reach the cache, and the audit trail must name the admin
//! actor and the deactivated target.

use reqwest::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

async fn insert_org(app: &TestApp) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Admin Revocation Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");
    org_id
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = insert_org(app).await;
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
            "display_name": "Admin Revocation",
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
        .expect("registered user exists");

    Member {
        id,
        email,
        password,
    }
}

async fn promote_to_system_admin(app: &TestApp, user_id: Uuid) {
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("promote admin");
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

async fn get_me_status(app: &TestApp, token: &str) -> StatusCode {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("GET /users/me")
        .status()
}

async fn post_admin_action(
    app: &TestApp,
    token: &str,
    user_id: Uuid,
    action: &str,
) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v1/admin/users/{}/{}",
            app.address, user_id, action
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("admin action request")
}

async fn token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

async fn is_active(app: &TestApp, user_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT is_active FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.is_active")
}

async fn session_revocation_counts(app: &TestApp, user_id: Uuid) -> (i64, i64) {
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count session rows");
    let revoked: i64 = sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM user_sessions
        WHERE user_id = $1
          AND revoked_at IS NOT NULL
          AND revoked_reason = 'deactivate'
        "#,
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count revoked session rows");
    (total, revoked)
}

async fn deactivate_audit_count(app: &TestApp, actor_id: Uuid, target_id: Uuid) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'user.deactivate'
          AND target_type = 'user'
          AND target_id = $2
          AND metadata->>'via' = 'admin'
        "#,
    )
    .bind(actor_id)
    .bind(target_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count user.deactivate audit rows")
}

async fn reactivate_audit_count(app: &TestApp, actor_id: Uuid, target_id: Uuid) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'user.update'
          AND target_type = 'user'
          AND target_id = $2
          AND metadata->>'action' = 'reactivate'
        "#,
    )
    .bind(actor_id)
    .bind(target_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count reactivation audit rows")
}

#[tokio::test]
async fn admin_deactivate_revokes_sessions_and_writes_audit() {
    let app = spawn_app().await;
    let admin = register_member(&app, "deactadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "deacttarget").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &first).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &second).await);

    let version_before = token_version(&app, target.id).await;

    let response = post_admin_action(&app, &admin_token, target.id, "deactivate").await;
    assert_eq!(StatusCode::OK, response.status());
    let body: serde_json::Value = response.json().await.expect("deactivate JSON");
    assert_eq!(body["status"], "deactivated");
    assert_eq!(
        body["token_version"].as_i64(),
        Some(version_before + 1),
        "response reports the new token version"
    );

    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &first).await,
        "first target token is revoked"
    );
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &second).await,
        "second target token is revoked"
    );

    assert!(!is_active(&app, target.id).await, "target is inactive");
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "token version is incremented exactly once"
    );

    let (total, revoked) = session_revocation_counts(&app, target.id).await;
    assert!(total >= 2, "both logins created session rows");
    assert_eq!(total, revoked, "every target session row is revoked");

    assert_eq!(
        1,
        deactivate_audit_count(&app, admin.id, target.id).await,
        "actor, action, target, and detail are recorded"
    );
}

#[tokio::test]
async fn non_admin_cannot_deactivate_and_no_version_bump() {
    let app = spawn_app().await;
    let member = register_member(&app, "nonadmin").await;
    let member_token = v4_login(&app, &member).await;
    let version_before = token_version(&app, member.id).await;

    let response = post_admin_action(&app, &member_token, member.id, "deactivate").await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());

    assert_eq!(
        version_before,
        token_version(&app, member.id).await,
        "denied request must not bump the version"
    );
    assert!(is_active(&app, member.id).await, "user stays active");
    assert_eq!(StatusCode::OK, get_me_status(&app, &member_token).await);
}

#[tokio::test]
async fn reactivation_allows_new_login_and_old_tokens_stay_revoked() {
    let app = spawn_app().await;
    let admin = register_member(&app, "reactadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "reacttarget").await;
    let old_token = v4_login(&app, &target).await;
    let version_before = token_version(&app, target.id).await;

    let deactivate = post_admin_action(&app, &admin_token, target.id, "deactivate").await;
    assert_eq!(StatusCode::OK, deactivate.status());
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await
    );

    let reactivate = post_admin_action(&app, &admin_token, target.id, "reactivate").await;
    assert_eq!(StatusCode::OK, reactivate.status());
    let body: serde_json::Value = reactivate.json().await.expect("reactivate JSON");
    assert_eq!(body["status"], "reactivated");

    assert!(is_active(&app, target.id).await, "target is active again");
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "reactivation does not bump the version again"
    );

    let new_token = v4_login(&app, &target).await;
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &new_token).await,
        "the target can authenticate after reactivation"
    );
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await,
        "pre-deactivation tokens stay invalid"
    );

    assert_eq!(
        1,
        reactivate_audit_count(&app, admin.id, target.id).await,
        "reactivation uses user.update with action=reactivate"
    );
}
