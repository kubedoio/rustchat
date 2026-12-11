//! E2-T7: admin deactivation revokes sessions and bumps the token version.
//!
//! Exercises the v1 admin user API against real PostgreSQL and Redis. A
//! deactivation must be atomic (inactive user, version bump, revoked rows), the
//! version fence must reach the cache, and the audit trail must name the admin
//! actor and the deactivated target.

use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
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
