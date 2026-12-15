//! E2-T3: password change/reset terminates every existing session.
//!
//! Self-service and admin paths bump `users.token_version` and revoke every
//! session in one transaction, then publish an `auth:revoke` fence. A token
//! reset does the same in the handler because the service avoids Redis.

use reqwest::Method;
use serde_json::json;
use sha2::Digest;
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
        .bind(format!("Password Revocation Org {org_id}"))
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
            "display_name": "Password Revocation",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(200, response.status().as_u16());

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

async fn set_role(app: &TestApp, row_id: Uuid, role: &str) {
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(row_id)
        .bind(role)
        .execute(&app.db_pool)
        .await
        .expect("update role");
}

async fn v4_login_response(app: &TestApp, email: &str, password: &str) -> reqwest::Response {
    app.api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("v4 login request")
}

async fn v4_login_with(app: &TestApp, email: &str, password: &str) -> String {
    let response = v4_login_response(app, email, password).await;
    assert_eq!(200, response.status().as_u16());

    response
        .headers()
        .get("Token")
        .expect("v4 login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn v4_login(app: &TestApp, member: &Member) -> String {
    v4_login_with(app, &member.email, &member.password).await
}

async fn v1_login_with(app: &TestApp, email: &str, password: &str) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({"email": email, "password": password}))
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

async fn token_version(app: &TestApp, row_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

async fn active_session_count(app: &TestApp, row_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_sessions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(row_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count active sessions")
}

async fn revoked_with_reason(app: &TestApp, row_id: Uuid, reason: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_sessions WHERE user_id = $1 AND revoked_reason = $2",
    )
    .bind(row_id)
    .bind(reason)
    .fetch_one(&app.db_pool)
    .await
    .expect("count sessions revoked for reason")
}

/// `(row_count, latest via marker)` for `auth.password_change` audit rows.
async fn password_audit(app: &TestApp, actor: Uuid, target: Uuid) -> (i64, Option<String>) {
    sqlx::query_as(
        r#"
        SELECT COUNT(*) AS count,
               (array_agg(metadata->>'via' ORDER BY created_at DESC))[1] AS via
        FROM audit_logs
        WHERE actor_user_id = $1
          AND action = 'auth.password_change'
          AND target_type = 'user'
          AND target_id = $2
        "#,
    )
    .bind(actor)
    .bind(target)
    .fetch_one(&app.db_pool)
    .await
    .expect("read auth.password_change rows")
}

async fn v4_change_password(
    app: &TestApp,
    access: &str,
    row_id: Uuid,
    current_password: Option<&str>,
    new_password: &str,
) -> reqwest::Response {
    let mut body = json!({ "new_password": new_password });
    if let Some(current) = current_password {
        body["current_password"] = json!(current);
    }

    app.api_client
        .request(
            Method::PUT,
            format!("{}/api/v4/users/{}/password", app.address, row_id),
        )
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("v4 change password request")
}

async fn v1_change_password(
    app: &TestApp,
    access: &str,
    row_id: Uuid,
    current_password: &str,
    new_password: &str,
) -> reqwest::Response {
    app.api_client
        .post(format!("{}/api/v1/users/{}/password", app.address, row_id))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({
            "current_password": current_password,
            "new_password": new_password,
        }))
        .send()
        .await
        .expect("v1 change password request")
}

async fn insert_reset_token(app: &TestApp, member: &Member, token: &str) {
    let token_hash = format!("{:x}", sha2::Sha256::digest(token.as_bytes()));
    sqlx::query(
        r#"
        INSERT INTO password_reset_tokens (token_hash, user_id, email, purpose, expires_at)
        VALUES ($1, $2, $3, 'password_reset', NOW() + INTERVAL '1 hour')
        "#,
    )
    .bind(&token_hash)
    .bind(member.id)
    .bind(&member.email)
    .execute(&app.db_pool)
    .await
    .expect("insert reset token");
}

async fn reset_password_via_api(app: &TestApp, token: &str, new_password: &str) -> u16 {
    app.api_client
        .post(format!("{}/api/v1/auth/password/reset", app.address))
        .json(&json!({"token": token, "new_password": new_password}))
        .send()
        .await
        .expect("reset password request")
        .status()
        .as_u16()
}

fn strong_password() -> String {
    format!("New-{}!", Uuid::new_v4().simple())
}

/// Fails the default policy (missing the required uppercase character) while
/// staying unique per call, so it is not a reusable credential literal.
fn weak_password() -> String {
    format!("weak-{}", Uuid::new_v4().simple())
}

#[tokio::test]
async fn v4_self_change_revokes_every_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4selfpw").await;
    let version_before = token_version(&app, member.id).await;

    let acting = v4_login(&app, &member).await;
    let sibling = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &acting).await);
    assert_eq!(200, get_me(&app, &sibling).await);
    let sessions_before = active_session_count(&app, member.id).await;

    let new_password = strong_password();
    let response = v4_change_password(
        &app,
        &acting,
        member.id,
        Some(&member.password),
        &new_password,
    )
    .await;
    assert_eq!(200, response.status().as_u16());

    // Immediate rejection, not after the 60s cache TTL: the tombstone and
    // version fence land before the response is written.
    assert_eq!(401, get_me(&app, &acting).await);
    assert_eq!(401, get_me(&app, &sibling).await);

    assert_eq!(version_before + 1, token_version(&app, member.id).await);
    assert_eq!(0, active_session_count(&app, member.id).await);
    assert_eq!(
        sessions_before,
        revoked_with_reason(&app, member.id, "password_change").await,
        "every session row carries the password_change reason"
    );

    assert_eq!(
        401,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16(),
        "old password must stop working"
    );

    let fresh = v4_login_with(&app, &member.email, &new_password).await;
    assert_eq!(200, get_me(&app, &fresh).await, "new token works");

    let (rows, via) = password_audit(&app, member.id, member.id).await;
    assert_eq!(1, rows, "one auth.password_change row");
    assert_eq!(Some("self".to_string()), via);
}

#[tokio::test]
async fn v1_change_revokes_every_session() {
    let app = spawn_app().await;
    let member = register_member(&app, "v1selfpw").await;
    let version_before = token_version(&app, member.id).await;

    let acting = v1_login_with(&app, &member.email, &member.password).await;
    let sibling = v1_login_with(&app, &member.email, &member.password).await;
    assert_eq!(200, get_me(&app, &acting).await);
    assert_eq!(200, get_me(&app, &sibling).await);

    let new_password = strong_password();
    let response =
        v1_change_password(&app, &acting, member.id, &member.password, &new_password).await;
    assert_eq!(200, response.status().as_u16());

    assert_eq!(401, get_me(&app, &acting).await);
    assert_eq!(401, get_me(&app, &sibling).await);
    assert_eq!(version_before + 1, token_version(&app, member.id).await);
    assert_eq!(0, active_session_count(&app, member.id).await);

    assert_eq!(
        401,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16()
    );
    let fresh = v1_login_with(&app, &member.email, &new_password).await;
    assert_eq!(200, get_me(&app, &fresh).await);

    let (rows, via) = password_audit(&app, member.id, member.id).await;
    assert_eq!(1, rows);
    assert_eq!(Some("self".to_string()), via);
}

#[tokio::test]
async fn token_reset_revokes_every_session_and_cannot_be_replayed() {
    let app = spawn_app().await;
    let member = register_member(&app, "tokenreset").await;
    let version_before = token_version(&app, member.id).await;

    let first = v4_login(&app, &member).await;
    let second = v1_login_with(&app, &member.email, &member.password).await;
    assert_eq!(200, get_me(&app, &first).await);
    assert_eq!(200, get_me(&app, &second).await);

    let reset_token = format!("reset-{}", Uuid::new_v4().simple());
    insert_reset_token(&app, &member, &reset_token).await;

    let new_password = strong_password();
    assert_eq!(
        200,
        reset_password_via_api(&app, &reset_token, &new_password).await
    );

    assert_eq!(401, get_me(&app, &first).await);
    assert_eq!(401, get_me(&app, &second).await);
    assert_eq!(version_before + 1, token_version(&app, member.id).await);
    assert_eq!(0, active_session_count(&app, member.id).await);

    assert_eq!(
        400,
        reset_password_via_api(&app, &reset_token, &strong_password()).await,
        "a used reset token cannot be replayed"
    );

    assert_eq!(
        401,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16()
    );
    let fresh = v1_login_with(&app, &member.email, &new_password).await;
    assert_eq!(200, get_me(&app, &fresh).await);

    let (rows, via) = password_audit(&app, member.id, member.id).await;
    assert_eq!(1, rows);
    assert_eq!(Some("token".to_string()), via);
}

#[tokio::test]
async fn admin_reset_revokes_target_but_not_the_admin() {
    let app = spawn_app().await;
    let admin = register_member(&app, "pwadmin").await;
    set_role(&app, admin.id, "system_admin").await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "pwtarget").await;
    let target_first = v4_login(&app, &target).await;
    let target_second = v1_login_with(&app, &target.email, &target.password).await;
    assert_eq!(200, get_me(&app, &target_first).await);
    assert_eq!(200, get_me(&app, &target_second).await);
    assert_eq!(200, get_me(&app, &admin_token).await);

    let new_password = strong_password();
    let response = v4_change_password(&app, &admin_token, target.id, None, &new_password).await;
    assert_eq!(200, response.status().as_u16());

    assert_eq!(401, get_me(&app, &target_first).await);
    assert_eq!(401, get_me(&app, &target_second).await);
    assert_eq!(
        200,
        get_me(&app, &admin_token).await,
        "the admin's own session survives another user's reset"
    );
    assert_eq!(0, active_session_count(&app, target.id).await);

    assert_eq!(
        401,
        v4_login_response(&app, &target.email, &target.password)
            .await
            .status()
            .as_u16()
    );
    let fresh = v4_login_with(&app, &target.email, &new_password).await;
    assert_eq!(200, get_me(&app, &fresh).await);

    let (rows, via) = password_audit(&app, admin.id, target.id).await;
    assert_eq!(1, rows);
    assert_eq!(Some("admin".to_string()), via);
}

#[tokio::test]
async fn failed_change_leaves_sessions_and_version_untouched() {
    let app = spawn_app().await;
    let member = register_member(&app, "pwreject").await;
    let version_before = token_version(&app, member.id).await;
    let access = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &access).await);
    let active_before = active_session_count(&app, member.id).await;

    let response = v4_change_password(
        &app,
        &access,
        member.id,
        Some("definitely-not-the-password"),
        &strong_password(),
    )
    .await;
    assert_eq!(400, response.status().as_u16());

    let response = v1_change_password(&app, &access, member.id, &member.password, "weak").await;
    assert_eq!(422, response.status().as_u16());

    assert_eq!(
        version_before,
        token_version(&app, member.id).await,
        "failed validation must not bump token_version"
    );
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "failed validation must not revoke sessions"
    );
    assert_eq!(200, get_me(&app, &access).await, "session still valid");
    assert_eq!(
        0,
        password_audit(&app, member.id, member.id).await.0,
        "failed changes are not audited as successes"
    );
}

#[tokio::test]
async fn v4_self_change_rejects_weak_password_without_mutation() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4weakself").await;
    let version_before = token_version(&app, member.id).await;

    let acting = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &acting).await);
    let active_before = active_session_count(&app, member.id).await;

    let weak = weak_password();
    let response =
        v4_change_password(&app, &acting, member.id, Some(&member.password), &weak).await;

    // `AppError::Validation` maps to 422 in v4; a policy rejection is a client
    // error, never a server failure.
    assert_eq!(422, response.status().as_u16());

    assert_eq!(
        version_before,
        token_version(&app, member.id).await,
        "policy rejection must not bump token_version"
    );
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "policy rejection must not revoke sessions"
    );
    assert_eq!(
        200,
        get_me(&app, &acting).await,
        "the caller's session survives a rejected change"
    );
    assert_eq!(
        200,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16(),
        "the old password still verifies"
    );
    assert_eq!(
        401,
        v4_login_response(&app, &member.email, &weak)
            .await
            .status()
            .as_u16(),
        "the weak password was never stored"
    );
    assert_eq!(
        0,
        password_audit(&app, member.id, member.id).await.0,
        "a rejected change is not audited as a success"
    );
}

#[tokio::test]
async fn v4_self_change_checks_current_password_before_policy() {
    let app = spawn_app().await;
    let member = register_member(&app, "v4order").await;
    let version_before = token_version(&app, member.id).await;

    let acting = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &acting).await);
    let active_before = active_session_count(&app, member.id).await;

    let response = v4_change_password(
        &app,
        &acting,
        member.id,
        Some("definitely-wrong"),
        &weak_password(),
    )
    .await;

    // Verifying the current password is an authorization check, so it wins
    // over the weak new password: 400, not the 422 a policy rejection returns.
    assert_eq!(400, response.status().as_u16());

    assert_eq!(
        version_before,
        token_version(&app, member.id).await,
        "a rejected change must not bump token_version"
    );
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "a rejected change must not revoke sessions"
    );
    assert_eq!(
        200,
        get_me(&app, &acting).await,
        "the caller's session survives a rejected change"
    );
}

#[tokio::test]
async fn v4_admin_reset_rejects_weak_password_without_mutation() {
    let app = spawn_app().await;
    let admin = register_member(&app, "v4weakadmin").await;
    set_role(&app, admin.id, "system_admin").await;
    let admin_token = v4_login(&app, &admin).await;

    let target = register_member(&app, "v4weaktarget").await;
    let target_token = v4_login(&app, &target).await;
    assert_eq!(200, get_me(&app, &target_token).await);

    let version_before = token_version(&app, target.id).await;
    let active_before = active_session_count(&app, target.id).await;

    let weak = weak_password();
    let response = v4_change_password(&app, &admin_token, target.id, None, &weak).await;
    assert_eq!(422, response.status().as_u16());

    assert_eq!(
        version_before,
        token_version(&app, target.id).await,
        "policy rejection must not bump the target's token_version"
    );
    assert_eq!(
        active_before,
        active_session_count(&app, target.id).await,
        "policy rejection must not revoke the target's sessions"
    );
    assert_eq!(
        200,
        get_me(&app, &target_token).await,
        "the target's session survives a rejected reset"
    );
    assert_eq!(
        200,
        get_me(&app, &admin_token).await,
        "the admin's own session is unaffected"
    );
    assert_eq!(
        200,
        v4_login_response(&app, &target.email, &target.password)
            .await
            .status()
            .as_u16(),
        "the target's old password still verifies"
    );
    assert_eq!(
        401,
        v4_login_response(&app, &target.email, &weak)
            .await
            .status()
            .as_u16(),
        "the weak password was never stored"
    );
    assert_eq!(
        0,
        password_audit(&app, admin.id, target.id).await.0,
        "a rejected admin reset is not audited as a success"
    );
}

#[tokio::test]
async fn revocation_publish_failure_returns_503_not_200() {
    let app = spawn_app().await;
    let member = register_member(&app, "pwfail").await;
    let version_before = token_version(&app, member.id).await;
    let access = v4_login(&app, &member).await;

    // Warm the auth cache, then close the Redis pool so only the publish fails.
    assert_eq!(200, get_me(&app, &access).await);
    app.redis_pool.close();

    let response = v4_change_password(
        &app,
        &access,
        member.id,
        Some(&member.password),
        &strong_password(),
    )
    .await;
    assert_eq!(
        503,
        response.status().as_u16(),
        "dependency failure must be Service Unavailable, not 200/500"
    );

    // The failure is surfaced: version and rows committed before the publish.
    assert_eq!(version_before + 1, token_version(&app, member.id).await);
    assert_eq!(0, active_session_count(&app, member.id).await);
    assert_eq!(
        401,
        get_me(&app, &access).await,
        "DB revocation still stops the token when Redis is unavailable"
    );
}

fn failure_function(row_id: Uuid) -> String {
    format!("fail_sessions_{}", row_id.simple())
}

async fn install_revocation_failure(app: &TestApp, row_id: Uuid) {
    let name = failure_function(row_id);
    sqlx::query(&format!(
        "CREATE FUNCTION {name}() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'injected revocation failure'; END; $$ LANGUAGE plpgsql"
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

#[tokio::test]
async fn revocation_db_failure_rolls_back_v4_change() {
    let app = spawn_app().await;
    let member = register_member(&app, "pwrollback").await;
    let version_before = token_version(&app, member.id).await;
    let access = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &access).await);
    let active_before = active_session_count(&app, member.id).await;

    install_revocation_failure(&app, member.id).await;
    let new_password = strong_password();
    let response = v4_change_password(
        &app,
        &access,
        member.id,
        Some(&member.password),
        &new_password,
    )
    .await;
    drop_revocation_failure(&app, member.id).await;

    assert_eq!(
        503,
        response.status().as_u16(),
        "transaction failure is 503"
    );
    assert_eq!(version_before, token_version(&app, member.id).await);
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "no session row was revoked"
    );
    assert_eq!(
        200,
        get_me(&app, &access).await,
        "old bearer survives the rollback"
    );
    assert_eq!(
        200,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16(),
        "old password was rolled back"
    );
    assert_eq!(
        401,
        v4_login_response(&app, &member.email, &new_password)
            .await
            .status()
            .as_u16(),
        "new password was not committed"
    );
}

#[tokio::test]
async fn revocation_db_failure_rolls_back_token_reset() {
    let app = spawn_app().await;
    let member = register_member(&app, "resetrollback").await;
    let version_before = token_version(&app, member.id).await;
    let access = v4_login(&app, &member).await;
    assert_eq!(200, get_me(&app, &access).await);
    let active_before = active_session_count(&app, member.id).await;

    let reset_token = format!("reset-{}", Uuid::new_v4().simple());
    insert_reset_token(&app, &member, &reset_token).await;
    let new_password = strong_password();

    install_revocation_failure(&app, member.id).await;
    assert_eq!(
        503,
        reset_password_via_api(&app, &reset_token, &new_password).await
    );
    drop_revocation_failure(&app, member.id).await;

    let used_at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT used_at FROM password_reset_tokens WHERE user_id = $1")
            .bind(member.id)
            .fetch_one(&app.db_pool)
            .await
            .expect("read token state");
    assert!(used_at.is_none(), "reset token rolled back to unused");
    assert_eq!(version_before, token_version(&app, member.id).await);
    assert_eq!(
        active_before,
        active_session_count(&app, member.id).await,
        "no session row was revoked"
    );
    assert_eq!(200, get_me(&app, &access).await);
    assert_eq!(
        200,
        v4_login_response(&app, &member.email, &member.password)
            .await
            .status()
            .as_u16(),
        "old password was rolled back"
    );

    // The same token can be retried once the dependency recovers.
    assert_eq!(
        200,
        reset_password_via_api(&app, &reset_token, &new_password).await
    );
}
