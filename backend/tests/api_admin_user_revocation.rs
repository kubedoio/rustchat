//! Admin deactivation and soft deletion revoke sessions and bump the token
//! version.
//!
//! Exercises the v1 admin user API against real PostgreSQL and Redis. A
//! deactivation or soft deletion must be atomic (inactive user, version bump,
//! revoked rows), the version fence must reach the cache, and the audit trail
//! must name the admin actor and the deactivated or deleted target.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use rustchat::auth::revocation::{session_cache_key, user_version_cache_key};
use serde_json::json;
use tokio::sync::Barrier;
use tokio::time::{sleep, timeout, Instant};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

/// Test-only exclusive/shared advisory lock used by the concurrency regression
/// barrier. It must stay distinct from the production guard lock.
const DEACTIVATION_RACE_BARRIER_LOCK: i64 = 0x5445_5354_5241_4345;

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
    subject: Uuid,
    action: &str,
) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v1/admin/users/{}/{}",
            app.address, subject, action
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("admin action request")
}

async fn v4_set_active(
    app: &TestApp,
    token: &str,
    subject: Uuid,
    active: bool,
) -> reqwest::Response {
    app.api_client
        .put(format!("{}/api/v4/users/{}/active", app.address, subject))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({"active": active}))
        .send()
        .await
        .expect("v4 set active request")
}

async fn set_role(app: &TestApp, user_id: Uuid, role: &str) {
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(user_id)
        .bind(role)
        .execute(&app.db_pool)
        .await
        .expect("update user role");
}

async fn token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

async fn latest_session_id(app: &TestApp, user_id: Uuid) -> Uuid {
    sqlx::query_scalar(
        "SELECT id FROM user_sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("read latest user session id")
}

async fn cached_session_value(app: &TestApp, sid: Uuid) -> Option<String> {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("GET")
        .arg(session_cache_key(sid))
        .query_async(&mut conn)
        .await
        .expect("read cached session value")
}

async fn cached_token_version(app: &TestApp, user_id: Uuid) -> Option<String> {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("GET")
        .arg(user_version_cache_key(user_id))
        .query_async(&mut conn)
        .await
        .expect("read cached token version")
}

async fn is_active(app: &TestApp, user_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT is_active FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.is_active")
}

async fn session_revocation_counts(app: &TestApp, user_id: Uuid) -> (i64, i64) {
    session_revocation_counts_for(app, user_id, "deactivate").await
}

async fn session_revocation_counts_for(app: &TestApp, user_id: Uuid, reason: &str) -> (i64, i64) {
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
          AND revoked_reason = $2
        "#,
    )
    .bind(user_id)
    .bind(reason)
    .fetch_one(&app.db_pool)
    .await
    .expect("count revoked session rows");
    (total, revoked)
}

async fn is_deleted(app: &TestApp, user_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT deleted_at IS NOT NULL FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.deleted_at")
}

async fn deletion_metadata(app: &TestApp, user_id: Uuid) -> (Option<Uuid>, Option<String>) {
    sqlx::query_as("SELECT deleted_by, delete_reason FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.deletion metadata")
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

async fn soft_delete_audit_count(
    app: &TestApp,
    actor_id: Uuid,
    target_id: Uuid,
    reason: &str,
) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'user.soft_delete'
          AND target_type = 'user'
          AND target_id = $2
          AND metadata->>'reason' = $3
          AND metadata ? 'username'
          AND metadata ? 'email'
        "#,
    )
    .bind(actor_id)
    .bind(target_id)
    .bind(reason)
    .fetch_one(&app.db_pool)
    .await
    .expect("count user.soft_delete audit rows")
}

async fn delete_admin_user_request(
    app: &TestApp,
    token: &str,
    subject: Uuid,
    confirm: &str,
    reason: Option<&str>,
) -> reqwest::Response {
    app.api_client
        .delete(format!("{}/api/v1/admin/users/{}", app.address, subject))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({"confirm": confirm, "reason": reason}))
        .send()
        .await
        .expect("delete admin user request")
}

fn failure_function(row_id: Uuid) -> String {
    format!("fail_admin_revoke_{}", row_id.simple())
}

async fn install_revocation_failure(app: &TestApp, row_id: Uuid) {
    let name = failure_function(row_id);
    sqlx::query(&format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'injected admin revocation failure'; END; $$ LANGUAGE plpgsql"
    ))
    .execute(&app.db_pool)
    .await
    .expect("create failure function");
    sqlx::query(&format!(
        "CREATE TRIGGER {name} BEFORE UPDATE ON user_sessions \
         FOR EACH ROW WHEN (OLD.user_id = '{row_id}') EXECUTE FUNCTION {name}()"
    ))
    .execute(&app.db_pool)
    .await
    .expect("create failure trigger");
}

async fn drop_revocation_failure(app: &TestApp, row_id: Uuid) {
    let name = failure_function(row_id);
    sqlx::query(&format!("DROP TRIGGER IF EXISTS {name} ON user_sessions"))
        .execute(&app.db_pool)
        .await
        .expect("drop failure trigger");
    sqlx::query(&format!("DROP FUNCTION IF EXISTS {name}()"))
        .execute(&app.db_pool)
        .await
        .expect("drop failure function");
}

/// Install a `BEFORE UPDATE ON users` barrier that records each request that
/// reached the write and then blocks on a shared advisory lock. The test holds
/// the exclusive side so both pre-fix transactions can finish their guard
/// count before either commits.
async fn install_deactivation_race_barrier(app: &TestApp) {
    sqlx::query("CREATE SEQUENCE admin_deactivation_race_seq")
        .execute(&app.db_pool)
        .await
        .expect("create race sequence");
    sqlx::query(&format!(
        "CREATE FUNCTION admin_deactivation_race_barrier() RETURNS trigger AS $$ \
         BEGIN \
           PERFORM nextval('admin_deactivation_race_seq'); \
           PERFORM pg_advisory_xact_lock_shared({DEACTIVATION_RACE_BARRIER_LOCK}); \
           RETURN NEW; \
         END; $$ LANGUAGE plpgsql"
    ))
    .execute(&app.db_pool)
    .await
    .expect("create race barrier function");
    sqlx::query(
        "CREATE TRIGGER admin_deactivation_race_barrier BEFORE UPDATE ON users \
         FOR EACH ROW EXECUTE FUNCTION admin_deactivation_race_barrier()",
    )
    .execute(&app.db_pool)
    .await
    .expect("create race barrier trigger");
}

async fn drop_deactivation_race_barrier(app: &TestApp) {
    sqlx::query("DROP TRIGGER IF EXISTS admin_deactivation_race_barrier ON users")
        .execute(&app.db_pool)
        .await
        .expect("drop race barrier trigger");
    sqlx::query("DROP FUNCTION IF EXISTS admin_deactivation_race_barrier()")
        .execute(&app.db_pool)
        .await
        .expect("drop race barrier function");
    sqlx::query("DROP SEQUENCE IF EXISTS admin_deactivation_race_seq")
        .execute(&app.db_pool)
        .await
        .expect("drop race sequence");
}

async fn deactivation_race_arrivals(app: &TestApp) -> i64 {
    let (last_value, is_called): (i64, bool) =
        sqlx::query_as("SELECT last_value, is_called FROM admin_deactivation_race_seq")
            .fetch_one(&app.db_pool)
            .await
            .expect("read race sequence");
    if is_called {
        last_value
    } else {
        0
    }
}

async fn active_system_admin_count(app: &TestApp) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM users WHERE is_active = true AND deleted_at IS NULL \
         AND role ~ '(^|[[:space:],])system_admin([[:space:],]|$)'",
    )
    .fetch_one(&app.db_pool)
    .await
    .expect("count active system admins")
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

#[tokio::test]
async fn v4_deactivate_revokes_sessions_and_writes_audit() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4deactadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "v4deacttarget").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &first).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &second).await);

    let version_before = token_version(&app, target.id).await;

    let response = v4_set_active(&app, &admin_token, target.id, false).await;
    assert_eq!(StatusCode::OK, response.status());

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
        "v4 writes the same user.deactivate audit row"
    );
}

#[tokio::test]
async fn v4_reactivate_keeps_version_and_revoked_sessions() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4reactadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "v4reacttarget").await;
    let old_token = v4_login(&app, &target).await;
    let version_before = token_version(&app, target.id).await;

    let deactivate = v4_set_active(&app, &admin_token, target.id, false).await;
    assert_eq!(StatusCode::OK, deactivate.status());
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await
    );

    let (total_before, revoked_before) = session_revocation_counts(&app, target.id).await;
    assert_eq!(total_before, revoked_before);

    let reactivate = v4_set_active(&app, &admin_token, target.id, true).await;
    assert_eq!(StatusCode::OK, reactivate.status());

    assert!(is_active(&app, target.id).await, "target is active again");
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "reactivation does not bump or lower the version"
    );
    assert_eq!(
        (total_before, revoked_before),
        session_revocation_counts(&app, target.id).await,
        "reactivation does not restore revoked session rows"
    );
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &old_token).await,
        "pre-deactivation tokens stay invalid"
    );

    let new_token = v4_login(&app, &target).await;
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &new_token).await,
        "the target can authenticate after reactivation"
    );

    assert_eq!(
        1,
        reactivate_audit_count(&app, admin.id, target.id).await,
        "v4 reactivation records user.update with action=reactivate"
    );
}

#[tokio::test]
async fn v4_self_deactivation_is_forbidden() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4selfmember").await;
    let member_token = v4_login(&app, &member).await;
    let member_version = token_version(&app, member.id).await;

    let response = v4_set_active(&app, &member_token, member.id, false).await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        response.status(),
        "a plain member cannot deactivate themselves"
    );
    assert!(is_active(&app, member.id).await);
    assert_eq!(member_version, token_version(&app, member.id).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &member_token).await);

    let admin = register_member(&app, "v4selfadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;
    let admin_version = token_version(&app, admin.id).await;

    let response = v4_set_active(&app, &admin_token, admin.id, false).await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        response.status(),
        "self-deactivation is denied even for a system admin"
    );
    assert!(is_active(&app, admin.id).await);
    assert_eq!(admin_version, token_version(&app, admin.id).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &admin_token).await);
}

#[tokio::test]
async fn v4_non_admin_cannot_deactivate_another_user() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4nonadmin").await;
    let member_token = v4_login(&app, &member).await;

    let target = register_member(&app, "v4nonadmintarget").await;
    let target_version = token_version(&app, target.id).await;

    let response = v4_set_active(&app, &member_token, target.id, false).await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());

    assert!(is_active(&app, target.id).await, "target stays active");
    assert_eq!(target_version, token_version(&app, target.id).await);
}

#[tokio::test]
async fn v4_unknown_user_returns_not_found() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4unknownadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let missing = Uuid::new_v4();
    let deactivate = v4_set_active(&app, &admin_token, missing, false).await;
    assert_eq!(StatusCode::NOT_FOUND, deactivate.status());

    let reactivate = v4_set_active(&app, &admin_token, missing, true).await;
    assert_eq!(StatusCode::NOT_FOUND, reactivate.status());
}

#[tokio::test]
async fn v4_last_active_system_admin_cannot_be_deactivated() {
    let app = spawn_app().await;
    let caller = register_member(&app, "lastadmincaller").await;
    promote_to_system_admin(&app, caller.id).await;
    let caller_token = v4_login(&app, &caller).await;

    let target = register_member(&app, "lastadmintarget").await;
    promote_to_system_admin(&app, target.id).await;
    let target_version = token_version(&app, target.id).await;

    // The caller's signed token still carries system_admin, but its database
    // row is no longer counted. That leaves the target as the only active
    // system_admin while still exercising the route as a system-admin caller.
    set_role(&app, caller.id, "member").await;

    let response = v4_set_active(&app, &caller_token, target.id, false).await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    let body: serde_json::Value = response.json().await.expect("last-admin JSON");
    let message = body["error"]["message"]
        .as_str()
        .expect("error message is a string");
    assert!(
        message.contains("last active system administrator"),
        "clear last-admin message, got: {message}"
    );

    assert!(is_active(&app, target.id).await, "target stays active");
    assert_eq!(
        target_version,
        token_version(&app, target.id).await,
        "refused deactivation must not bump the version"
    );
}

#[tokio::test]
async fn v4_deactivation_db_failure_rolls_back() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4rollbackadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "v4rollbacktarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &target_token).await);
    let version_before = token_version(&app, target.id).await;

    install_revocation_failure(&app, target.id).await;
    let response = v4_set_active(&app, &admin_token, target.id, false).await;
    drop_revocation_failure(&app, target.id).await;

    assert_eq!(
        StatusCode::SERVICE_UNAVAILABLE,
        response.status(),
        "transaction failure is reported as 503"
    );
    assert!(
        is_active(&app, target.id).await,
        "user row update rolled back"
    );
    assert_eq!(
        version_before,
        token_version(&app, target.id).await,
        "version bump rolled back"
    );
    let (_, revoked) = session_revocation_counts(&app, target.id).await;
    assert_eq!(0, revoked, "no session row was revoked");
    assert_eq!(
        0,
        deactivate_audit_count(&app, admin.id, target.id).await,
        "rolled-back deactivations are not audited"
    );
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &target_token).await,
        "the old bearer survives the rollback"
    );
}

#[tokio::test]
async fn v4_deactivation_publish_failure_is_503_and_audited() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4pubfailadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "v4pubfailtarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &target_token).await);
    let version_before = token_version(&app, target.id).await;

    // Closing the pool makes only the publish step fail; the database still
    // commits the deactivation and the audit row.
    app.redis_pool.close();

    let response = v4_set_active(&app, &admin_token, target.id, false).await;
    assert_eq!(
        StatusCode::SERVICE_UNAVAILABLE,
        response.status(),
        "publish failure must not be reported as 200 or 500"
    );

    assert!(!is_active(&app, target.id).await, "deactivation committed");
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "version bump committed"
    );
    let (total, revoked) = session_revocation_counts(&app, target.id).await;
    assert_eq!(total, revoked, "session revocation committed");
    assert_eq!(
        1,
        deactivate_audit_count(&app, admin.id, target.id).await,
        "the audit row exists even though the request returned 503"
    );
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &target_token).await,
        "database revocation still stops the token when Redis is unavailable"
    );
}

#[tokio::test]
async fn concurrent_admin_deactivations_are_serialized() {
    let app = Arc::new(spawn_app().await);
    let first = register_member(&app, "racefirst").await;
    let second = register_member(&app, "racesecond").await;
    promote_to_system_admin(&app, first.id).await;
    promote_to_system_admin(&app, second.id).await;

    let first_token = v4_login(&app, &first).await;
    let second_token = v4_login(&app, &second).await;
    assert_eq!(2, active_system_admin_count(&app).await);

    install_deactivation_race_barrier(&app).await;

    // Hold the exclusive side of the barrier so transactions that reach the
    // target update block until both sides have completed their guard check.
    let mut gate = app
        .db_pool
        .begin()
        .await
        .expect("begin race barrier transaction");
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(DEACTIVATION_RACE_BARRIER_LOCK)
        .execute(&mut *gate)
        .await
        .expect("take race barrier lock");

    let start = Arc::new(Barrier::new(2));
    let first_task = {
        let app = Arc::clone(&app);
        let start = Arc::clone(&start);
        let token = first_token.clone();
        let target = second.id;
        tokio::spawn(async move {
            start.wait().await;
            v4_set_active(&app, &token, target, false).await
        })
    };
    let second_task = {
        let app = Arc::clone(&app);
        let start = Arc::clone(&start);
        let token = second_token.clone();
        let target = first.id;
        tokio::spawn(async move {
            start.wait().await;
            v4_set_active(&app, &token, target, false).await
        })
    };

    // Pre-fix, both requests reach the write barrier. With the advisory guard,
    // only the first can; wait a bounded interval, then let it finish so the
    // second re-runs the guard against the committed state.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if deactivation_race_arrivals(&app).await >= 2 {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert!(
        deactivation_race_arrivals(&app).await >= 1,
        "at least one deactivation reached the write barrier"
    );

    gate.rollback().await.expect("release race barrier");

    let (first_response, second_response) = timeout(Duration::from_secs(10), async {
        tokio::join!(first_task, second_task)
    })
    .await
    .expect("concurrent deactivations finished without deadlock");

    let first_response = first_response.expect("first deactivation task");
    let second_response = second_response.expect("second deactivation task");
    drop_deactivation_race_barrier(&app).await;

    let statuses = [first_response.status(), second_response.status()];
    let successes = statuses
        .iter()
        .filter(|status| **status == StatusCode::OK)
        .count();
    let forbidden = statuses
        .iter()
        .filter(|status| **status == StatusCode::FORBIDDEN)
        .count();

    assert_eq!(
        1, successes,
        "exactly one concurrent deactivation may succeed, got {statuses:?}"
    );
    assert_eq!(
        1, forbidden,
        "the other request must be refused by the last-admin guard, got {statuses:?}"
    );
    assert_eq!(
        1,
        active_system_admin_count(&app).await,
        "exactly one active system admin remains"
    );
}

#[tokio::test]
async fn admin_soft_delete_revokes_sessions_and_writes_audit() {
    let app = spawn_app().await;
    let admin = register_member(&app, "deladmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "deltarget").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &first).await);
    assert_eq!(StatusCode::OK, get_me_status(&app, &second).await);

    let version_before = token_version(&app, target.id).await;
    let reason = "policy violation";

    let response =
        delete_admin_user_request(&app, &admin_token, target.id, &target.email, Some(reason)).await;
    assert_eq!(StatusCode::OK, response.status());
    let body: serde_json::Value = response.json().await.expect("delete JSON");
    assert_eq!(body["status"], "deleted");
    assert_eq!(body["user_id"], target.id.to_string());
    assert!(
        body["deleted_at"].is_string(),
        "response reports the committed deleted_at"
    );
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
    assert!(is_deleted(&app, target.id).await, "target is soft-deleted");
    assert_eq!(
        (Some(admin.id), Some(reason.to_string())),
        deletion_metadata(&app, target.id).await,
        "deleter and reason are recorded"
    );
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "token version is incremented exactly once"
    );

    let (total, revoked) = session_revocation_counts_for(&app, target.id, "delete").await;
    assert!(total >= 2, "both logins created session rows");
    assert_eq!(
        total, revoked,
        "every target session row is revoked with reason=delete"
    );

    assert_eq!(
        1,
        soft_delete_audit_count(&app, admin.id, target.id, reason).await,
        "actor, action, target, username/email, and reason are recorded"
    );
}

#[tokio::test]
async fn soft_delete_rejects_warm_cached_session_immediately() {
    let app = spawn_app().await;
    let admin = register_member(&app, "cacheadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "cachetarget").await;
    let target_token = v4_login(&app, &target).await;
    let version_before = token_version(&app, target.id).await;
    let sid = latest_session_id(&app, target.id).await;

    // The first authenticated request populates `sess:{sid}` and
    // `uver:{user_id}` for up to the 60s auth cache TTL.
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &target_token).await,
        "member request succeeds and warms the auth cache"
    );
    assert_eq!(
        Some(target.id.to_string()),
        cached_session_value(&app, sid).await,
        "the warm-up request cached the session under sess:{{sid}}"
    );
    assert_eq!(
        Some(version_before.to_string()),
        cached_token_version(&app, target.id).await,
        "the warm-up request cached the old token version"
    );

    let response = delete_admin_user_request(
        &app,
        &admin_token,
        target.id,
        &target.email,
        Some("cache fence"),
    )
    .await;
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        Some((version_before + 1).to_string()),
        cached_token_version(&app, target.id).await,
        "the published fence moved the cached token version"
    );

    // No sleep: the version fence published with the new token version must
    // reject the still-warm positive cache entry right away.
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &target_token).await,
        "warm cached session is rejected immediately after deletion"
    );
}

#[tokio::test]
async fn last_active_system_admin_cannot_be_deleted() {
    let app = spawn_app().await;
    let caller = register_member(&app, "dellastcaller").await;
    promote_to_system_admin(&app, caller.id).await;
    let caller_token = v4_login(&app, &caller).await;

    let target = register_member(&app, "dellasttarget").await;
    promote_to_system_admin(&app, target.id).await;
    let target_version = token_version(&app, target.id).await;

    // Leave the target as the only active system_admin while the caller's
    // signed token still carries system_admin for `require_global_admin`.
    set_role(&app, caller.id, "member").await;

    let response =
        delete_admin_user_request(&app, &caller_token, target.id, &target.email, None).await;
    assert_eq!(
        StatusCode::CONFLICT,
        response.status(),
        "the handler's last-global-admin pre-check refuses the delete"
    );
    assert!(is_active(&app, target.id).await, "target stays active");
    assert!(!is_deleted(&app, target.id).await, "target stays undeleted");
    assert_eq!(
        target_version,
        token_version(&app, target.id).await,
        "refused delete must not bump the version"
    );

    // A multi-role string bypasses the handler's exact-equality pre-check, so
    // the repository guard must apply the same role matching as deactivation.
    set_role(&app, target.id, "member, system_admin").await;
    let response =
        delete_admin_user_request(&app, &caller_token, target.id, &target.email, None).await;
    assert_eq!(StatusCode::FORBIDDEN, response.status());
    let body: serde_json::Value = response.json().await.expect("last-admin JSON");
    let message = body["error"]["message"]
        .as_str()
        .expect("error message is a string");
    assert!(
        message.contains("last active system administrator"),
        "clear last-admin message, got: {message}"
    );
    assert!(is_active(&app, target.id).await, "target stays active");
    assert!(!is_deleted(&app, target.id).await, "target stays undeleted");
    assert_eq!(
        target_version,
        token_version(&app, target.id).await,
        "refused delete must not bump the version"
    );
}

#[tokio::test]
async fn soft_delete_db_failure_rolls_back() {
    let app = spawn_app().await;
    let admin = register_member(&app, "delrollbackadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "delrollbacktarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &target_token).await);
    let version_before = token_version(&app, target.id).await;

    install_revocation_failure(&app, target.id).await;
    let response = delete_admin_user_request(
        &app,
        &admin_token,
        target.id,
        &target.email,
        Some("rollback"),
    )
    .await;
    drop_revocation_failure(&app, target.id).await;

    assert_eq!(
        StatusCode::SERVICE_UNAVAILABLE,
        response.status(),
        "transaction failure is reported as 503"
    );
    assert!(
        is_active(&app, target.id).await,
        "user row update rolled back"
    );
    assert!(
        !is_deleted(&app, target.id).await,
        "soft delete rolled back atomically"
    );
    assert_eq!(
        (None, None),
        deletion_metadata(&app, target.id).await,
        "deleter and reason rolled back"
    );
    assert_eq!(
        version_before,
        token_version(&app, target.id).await,
        "version bump rolled back"
    );
    let (_, revoked) = session_revocation_counts_for(&app, target.id, "delete").await;
    assert_eq!(0, revoked, "no session row was revoked");
    assert_eq!(
        0,
        soft_delete_audit_count(&app, admin.id, target.id, "rollback").await,
        "rolled-back deletions are not audited"
    );
    assert_eq!(
        StatusCode::OK,
        get_me_status(&app, &target_token).await,
        "the old bearer survives the rollback"
    );
}

#[tokio::test]
async fn soft_delete_publish_failure_is_503_and_audited() {
    let app = spawn_app().await;
    let admin = register_member(&app, "delpubfailadmin").await;
    promote_to_system_admin(&app, admin.id).await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "delpubfailtarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(StatusCode::OK, get_me_status(&app, &target_token).await);
    let version_before = token_version(&app, target.id).await;

    // Closing the pool makes only the publish step fail; the database still
    // commits the deletion and the audit row.
    app.redis_pool.close();

    let response = delete_admin_user_request(
        &app,
        &admin_token,
        target.id,
        &target.email,
        Some("publish failure"),
    )
    .await;
    assert_eq!(
        StatusCode::SERVICE_UNAVAILABLE,
        response.status(),
        "publish failure must not be reported as 200 or 500"
    );

    assert!(!is_active(&app, target.id).await, "deletion committed");
    assert!(is_deleted(&app, target.id).await, "deletion committed");
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "version bump committed"
    );
    let (total, revoked) = session_revocation_counts_for(&app, target.id, "delete").await;
    assert_eq!(total, revoked, "session revocation committed");
    assert_eq!(
        1,
        soft_delete_audit_count(&app, admin.id, target.id, "publish failure").await,
        "the audit row exists even though the request returned 503"
    );
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        get_me_status(&app, &target_token).await,
        "database revocation still stops the token when Redis is unavailable"
    );
}
