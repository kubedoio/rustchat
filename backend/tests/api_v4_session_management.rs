//! E2-T4: v4 session management endpoints.
//!
//! Exercises list/revoke/revoke-all against real PostgreSQL and Redis. The
//! tests cover self vs other-user vs admin access, the no-token-material
//! response contract, and that revocation immediately invalidates the bearer
//! token that was bound to the session.

use rustchat::auth::jwt::validate_token_with_policy;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

const JWT_SECRET: &str = "test-secret";

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Session Management Org {org_id}"))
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
            "display_name": "Session Management",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(200, response.status().as_u16());

    let (id,): (Uuid,) = sqlx::query_as("SELECT id FROM users WHERE email = $1")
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

async fn set_role(app: &TestApp, user_id: Uuid, role: &str) {
    sqlx::query("UPDATE users SET role = $2 WHERE id = $1")
        .bind(user_id)
        .bind(role)
        .execute(&app.db_pool)
        .await
        .expect("update role");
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

fn sid_of(access: &str) -> Uuid {
    validate_token_with_policy(access, JWT_SECRET, None, None)
        .expect("session claim decodes")
        .claims
        .sid
        .expect("session claim carries sid")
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

async fn list_sessions(app: &TestApp, path: &str, access: &str) -> (u16, Value) {
    let response = app
        .api_client
        .get(format!("{}{}", app.address, path))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("list sessions");
    let status = response.status().as_u16();
    let body: Value = response.json().await.expect("sessions JSON body");
    (status, body)
}

async fn post_json(app: &TestApp, path: &str, access: &str, body: Value) -> u16 {
    app.api_client
        .post(format!("{}{}", app.address, path))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("POST session endpoint")
        .status()
        .as_u16()
}

async fn post_empty(app: &TestApp, path: &str, access: &str) -> u16 {
    app.api_client
        .post(format!("{}{}", app.address, path))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("POST session endpoint")
        .status()
        .as_u16()
}

fn assert_no_secret_fields(session: &Value) {
    let object = session.as_object().expect("session is an object");
    assert_eq!(
        object.get("token").and_then(Value::as_str),
        Some(""),
        "session token is always empty"
    );
    for prohibited in ["token_hash", "token_prefix", "secret"] {
        assert!(
            !object.contains_key(prohibited),
            "session response must not expose {prohibited}"
        );
    }
    for field in [
        "id",
        "token",
        "create_at",
        "expires_at",
        "last_activity_at",
        "user_id",
        "device_id",
        "voip_device_id",
        "roles",
        "is_oauth",
        "expired_notify",
        "props",
        "team_members",
        "local",
    ] {
        assert!(
            object.contains_key(field),
            "session response must include {field}"
        );
    }
    assert_eq!(
        object.len(),
        14,
        "session response has exactly 14 Mattermost Session fields"
    );
    assert_eq!(
        26,
        object["id"].as_str().expect("id is a string").len(),
        "session id is a Mattermost-encoded 26-char id"
    );
    for field in ["create_at", "expires_at", "last_activity_at"] {
        assert!(
            object[field].as_i64().is_some(),
            "{field} is epoch milliseconds"
        );
    }
    assert!(object["device_id"].is_string());
    assert!(object["voip_device_id"].is_string());
    assert!(object["roles"].is_string());
    assert!(object["is_oauth"].is_boolean());
    assert!(object["expired_notify"].is_boolean());
    assert!(object["props"].is_object(), "props is a JSON object");
    assert!(object["team_members"].is_array());
    assert!(object["local"].is_boolean());
}

async fn audit_count(app: &TestApp, action: &str, target_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM audit_logs WHERE action = $1 AND target_id = $2")
        .bind(action)
        .bind(target_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count audit rows")
}

async fn revoked_reason(app: &TestApp, row_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT revoked_reason FROM user_sessions WHERE id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read session revocation reason")
}

async fn token_version(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read users.token_version")
}

#[tokio::test]
async fn list_sessions_returns_active_sessions_without_secrets() {
    let app = spawn_app().await;
    let target = register_member(&app, "sesslist").await;
    let other = register_member(&app, "sessother").await;
    let admin = register_member(&app, "sessadmin").await;
    set_role(&app, admin.id, "system_admin").await;

    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    assert_ne!(sid_of(&first), sid_of(&second));

    let (status, body) = list_sessions(&app, "/api/v4/users/me/sessions", &first).await;
    assert_eq!(200, status);
    let sessions = body.as_array().expect("sessions is an array");
    // Registration already issued one session, then two logins add two more.
    assert_eq!(3, sessions.len(), "every active session is listed");
    for session in sessions {
        assert_no_secret_fields(session);
        assert_eq!(
            encode_mm_id(target.id),
            session["user_id"].as_str().expect("user_id is a string")
        );
    }

    let explicit_path = format!("/api/v4/users/{}/sessions", target.id);
    let (explicit_status, explicit_body) = list_sessions(&app, &explicit_path, &first).await;
    assert_eq!(200, explicit_status);
    assert_eq!(body, explicit_body, "me and explicit paths agree");

    let (other_status, _) =
        list_sessions(&app, &explicit_path, &v4_login(&app, &other).await).await;
    assert_eq!(
        403, other_status,
        "non-admin cannot list another user's sessions"
    );

    let admin_token = v4_login(&app, &admin).await;
    let (admin_status, admin_body) = list_sessions(&app, &explicit_path, &admin_token).await;
    assert_eq!(
        200, admin_status,
        "system admin may list another user's sessions"
    );
    assert_eq!(3, admin_body.as_array().expect("array").len());

    let unknown = format!("/api/v4/users/{}/sessions", Uuid::new_v4());
    let (unknown_status, _) = list_sessions(&app, &unknown, &admin_token).await;
    assert_eq!(404, unknown_status, "unknown user is 404");

    sqlx::query("UPDATE users SET deleted_at = NOW() WHERE id = $1")
        .bind(target.id)
        .execute(&app.db_pool)
        .await
        .expect("soft-delete target user");
    let (deleted_status, _) = list_sessions(&app, &explicit_path, &admin_token).await;
    assert_eq!(404, deleted_status, "soft-deleted user is 404");
}

#[tokio::test]
async fn revoke_one_session_invalidates_only_that_token() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessrevoke").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    let third = v4_login(&app, &target).await;
    let first_sid = sid_of(&first);
    let third_sid = sid_of(&third);

    let revoke_path = format!("/api/v4/users/{}/sessions/revoke", target.id);
    let status = post_json(
        &app,
        &revoke_path,
        &first,
        json!({"session_id": encode_mm_id(first_sid)}),
    )
    .await;
    assert_eq!(200, status);

    assert_eq!(401, get_me(&app, &first).await, "revoked token dies");
    assert_eq!(200, get_me(&app, &second).await, "other token survives");
    assert_eq!(200, get_me(&app, &third).await, "unrelated token survives");
    assert_eq!(
        Some("revoke_session".to_string()),
        revoked_reason(&app, first_sid).await
    );
    assert_eq!(1, audit_count(&app, "auth.session_revoke", first_sid).await);

    // Raw UUIDs are accepted as well as Mattermost ids.
    let status = post_json(
        &app,
        &revoke_path,
        &second,
        json!({"session_id": third_sid.to_string()}),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(401, get_me(&app, &third).await);

    let replay = post_json(
        &app,
        &revoke_path,
        &second,
        json!({"session_id": encode_mm_id(first_sid)}),
    )
    .await;
    assert_eq!(404, replay, "already-revoked session is 404, never 200");
}

#[tokio::test]
async fn invalid_session_ids_return_404() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessinvalid").await;
    let token = v4_login(&app, &target).await;
    let path = format!("/api/v4/users/{}/sessions/revoke", target.id);

    assert_eq!(
        404,
        post_json(&app, &path, &token, json!({"session_id": "not-a-session"})).await
    );
    assert_eq!(
        404,
        post_json(
            &app,
            &path,
            &token,
            json!({"session_id": Uuid::new_v4().to_string()})
        )
        .await
    );
    assert_eq!(
        200,
        get_me(&app, &token).await,
        "failed revokes change nothing"
    );
}

#[tokio::test]
async fn empty_list_is_returned_only_when_no_active_sessions_exist() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessempty").await;
    let admin = register_member(&app, "sessemptyadmin").await;
    set_role(&app, admin.id, "system_admin").await;
    let admin_token = v4_login(&app, &admin).await;

    let path = format!("/api/v4/users/{}/sessions", target.id);
    let revoke_path = format!("/api/v4/users/{}/sessions/revoke/all", target.id);
    assert_eq!(200, post_empty(&app, &revoke_path, &admin_token).await);

    let (status, body) = list_sessions(&app, &path, &admin_token).await;
    assert_eq!(200, status);
    assert_eq!(
        json!([]),
        body,
        "a genuinely session-less user lists as an empty array"
    );
}

#[tokio::test]
async fn revocation_dependency_failure_returns_503() {
    let app = spawn_app().await;
    let target = register_member(&app, "sess503").await;
    let token = v4_login(&app, &target).await;
    let sid = sid_of(&token);

    // Warm both auth cache entries so the extractor does not need PostgreSQL;
    // the closed pool must only surface through the revocation path.
    assert_eq!(200, get_me(&app, &token).await);
    app.db_pool.close().await;

    let revoke_one = format!("/api/v4/users/{}/sessions/revoke", target.id);
    assert_eq!(
        503,
        post_json(
            &app,
            &revoke_one,
            &token,
            json!({"session_id": encode_mm_id(sid)})
        )
        .await,
        "database failure on revoke-one is Service Unavailable"
    );

    let revoke_all = format!("/api/v4/users/{}/sessions/revoke/all", target.id);
    assert_eq!(
        503,
        post_empty(&app, &revoke_all, &token).await,
        "database failure on revoke-all is Service Unavailable"
    );
}

#[tokio::test]
async fn team_manage_cannot_access_another_users_sessions() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessteamtarget").await;
    let manager = register_member(&app, "sessteammanager").await;
    set_role(&app, manager.id, "team_admin").await;

    let target_token = v4_login(&app, &target).await;
    let manager_token = v4_login(&app, &manager).await;

    // Cross-user session access requires global `SYSTEM_MANAGE`; the blanket
    // `TEAM_MANAGE` grant was removed so a team admin cannot inspect or revoke
    // arbitrary users' sessions.
    let path = format!("/api/v4/users/{}/sessions", target.id);
    let (status, _) = list_sessions(&app, &path, &manager_token).await;
    assert_eq!(
        403, status,
        "team_admin cannot list another user's sessions"
    );

    let revoke_path = format!("/api/v4/users/{}/sessions/revoke", target.id);
    assert_eq!(
        403,
        post_json(
            &app,
            &revoke_path,
            &manager_token,
            json!({"session_id": encode_mm_id(sid_of(&target_token))})
        )
        .await,
        "team_admin cannot revoke another user's session"
    );
    assert_eq!(
        200,
        get_me(&app, &target_token).await,
        "the target session remains active"
    );
    let revoke_all_path = format!("/api/v4/users/{}/sessions/revoke/all", target.id);
    assert_eq!(
        403,
        post_empty(&app, &revoke_all_path, &manager_token).await,
        "team_admin cannot revoke all of another user's sessions"
    );
}

#[tokio::test]
async fn revoke_all_bumps_version_and_invalidates_every_token() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessall").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;
    let version_before = token_version(&app, target.id).await;

    let path = format!("/api/v4/users/{}/sessions/revoke/all", target.id);
    assert_eq!(200, post_empty(&app, &path, &first).await);

    assert_eq!(401, get_me(&app, &first).await);
    assert_eq!(
        401,
        get_me(&app, &second).await,
        "second client is invalidated too"
    );
    assert_eq!(
        version_before + 1,
        token_version(&app, target.id).await,
        "revoke-all bumps users.token_version"
    );
    assert_eq!(
        1,
        audit_count(&app, "auth.session_revoke_all", target.id).await
    );
    for token in [&first, &second] {
        assert_eq!(
            Some("revoke_all".to_string()),
            revoked_reason(&app, sid_of(token)).await
        );
    }
}

#[tokio::test]
async fn current_user_revoke_all_route_invalidates_every_token() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessallme").await;
    let first = v4_login(&app, &target).await;
    let second = v4_login(&app, &target).await;

    assert_eq!(
        200,
        post_empty(&app, "/api/v4/users/sessions/revoke/all", &first).await
    );
    assert_eq!(401, get_me(&app, &first).await);
    assert_eq!(401, get_me(&app, &second).await);
}

#[tokio::test]
async fn revoke_all_requires_ownership_except_for_system_admin() {
    let app = spawn_app().await;
    let target = register_member(&app, "sessguard").await;
    let other = register_member(&app, "sessguardother").await;
    let admin = register_member(&app, "sessguardadmin").await;
    set_role(&app, admin.id, "system_admin").await;

    let target_token = v4_login(&app, &target).await;
    let other_token = v4_login(&app, &other).await;
    let path = format!("/api/v4/users/{}/sessions/revoke/all", target.id);

    assert_eq!(403, post_empty(&app, &path, &other_token).await);
    let revoke_one_path = format!("/api/v4/users/{}/sessions/revoke", target.id);
    assert_eq!(
        403,
        post_json(
            &app,
            &revoke_one_path,
            &other_token,
            json!({"session_id": encode_mm_id(sid_of(&target_token))})
        )
        .await
    );
    assert_eq!(200, get_me(&app, &target_token).await, "target still valid");

    let admin_token = v4_login(&app, &admin).await;
    assert_eq!(200, post_empty(&app, &path, &admin_token).await);
    assert_eq!(401, get_me(&app, &target_token).await);
    assert_eq!(
        200,
        get_me(&app, &admin_token).await,
        "admin's own token survives"
    );
}
