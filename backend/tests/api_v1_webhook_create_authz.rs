#![allow(clippy::needless_borrows_for_generic_args)]

mod common;

use crate::common::{spawn_app, TestApp};
use reqwest::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

const VALID_CALLBACK_URL: &str = "https://example.com/webhook";

struct UserContext {
    token: String,
    user_id: Uuid,
    password: String,
}

/// Generated per registration: CodeQL flags hard-coded cryptographic values
/// even in test fixtures, and a literal here would be a real credential in the
/// source tree.
fn test_password() -> String {
    format!("T3st-{}!aA", Uuid::new_v4().simple())
}

async fn register_user(app: &TestApp, username: &str, email: &str) -> UserContext {
    register_user_with_role(app, username, email, Some("org_admin"), None).await
}

/// Registers a user without org administration, so team-level rules are
/// exercised instead of short-circuiting on the org `TEAM_MANAGE` permission.
async fn register_plain_user(app: &TestApp, username: &str, email: &str) -> UserContext {
    register_user_with_role(app, username, email, None, None).await
}

async fn register_user_with_role(
    app: &TestApp,
    username: &str,
    email: &str,
    role: Option<&str>,
    org_id: Option<Uuid>,
) -> UserContext {
    let password = test_password();
    let mut payload = json!({
        "username": username,
        "email": email,
        "password": password,
        "display_name": username
    });
    if let Some(org_id) = org_id {
        payload["org_id"] = json!(org_id);
    }

    let register_response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&payload)
        .send()
        .await
        .expect("register request should complete");
    assert_eq!(StatusCode::OK, register_response.status());

    if let Some(role) = role {
        // Update the role BEFORE login so the JWT carries the intended claim.
        sqlx::query("UPDATE users SET role = $1 WHERE email = $2")
            .bind(role)
            .bind(email)
            .execute(&app.db_pool)
            .await
            .expect("user role should be updated before login");
    }

    let mut ctx = login_user(app, email, &password).await;
    ctx.password = password;
    ctx
}

async fn login_user(app: &TestApp, email: &str, password: &str) -> UserContext {
    let login_response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({
            "email": email,
            "password": password
        }))
        .send()
        .await
        .expect("login request should complete");
    assert_eq!(StatusCode::OK, login_response.status());
    let body: Value = login_response
        .json()
        .await
        .expect("login should return JSON");
    let token = body["token"]
        .as_str()
        .expect("token should exist")
        .to_string();
    let user_id = Uuid::parse_str(body["user"]["id"].as_str().expect("user id should exist"))
        .expect("user id should be a UUID");

    UserContext {
        token,
        user_id,
        password: String::new(),
    }
}

/// Read the role claim from the signed session token without trusting it: the
/// server is what validates it, tests only assert the claim did not change.
fn jwt_role(token: &str) -> String {
    let data =
        jsonwebtoken::dangerous::insecure_decode::<Value>(token).expect("test JWT should decode");
    data.claims["role"]
        .as_str()
        .expect("role claim should exist")
        .to_string()
}

async fn create_team(app: &TestApp, token: &str, name: &str) -> Uuid {
    let response = app
        .api_client
        .post(format!("{}/api/v1/teams", app.address))
        .bearer_auth(token)
        .json(&json!({
            "name": name,
            "display_name": name,
            "description": "webhook authorization test team"
        }))
        .send()
        .await
        .expect("team create request should complete");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "team creation should succeed"
    );
    let body: Value = response.json().await.expect("team response should be JSON");
    Uuid::parse_str(body["id"].as_str().expect("team id should exist"))
        .expect("team id should be a UUID")
}

async fn create_channel(app: &TestApp, token: &str, team_id: Uuid, name: &str) -> Uuid {
    let response = app
        .api_client
        .post(format!("{}/api/v1/channels", app.address))
        .bearer_auth(token)
        .json(&json!({
            "team_id": team_id,
            "name": name,
            "display_name": name,
            "channel_type": "public"
        }))
        .send()
        .await
        .expect("channel create request should complete");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "channel creation should succeed"
    );
    let body: Value = response
        .json()
        .await
        .expect("channel response should be JSON");
    Uuid::parse_str(body["id"].as_str().expect("channel id should exist"))
        .expect("channel id should be a UUID")
}

async fn add_team_member(app: &TestApp, actor_token: &str, team_id: Uuid, user_id: Uuid) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/teams/{}/members", app.address, team_id))
        .bearer_auth(actor_token)
        .json(&json!({ "user_id": user_id, "role": "member" }))
        .send()
        .await
        .expect("add team member request should complete");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "adding a team member should succeed"
    );
}

async fn add_channel_member(app: &TestApp, actor_token: &str, channel_id: Uuid, user_id: Uuid) {
    let response = app
        .api_client
        .post(format!(
            "{}/api/v1/channels/{}/members",
            app.address, channel_id
        ))
        .bearer_auth(actor_token)
        .json(&json!({ "user_id": user_id, "role": "member" }))
        .send()
        .await
        .expect("add channel member request should complete");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "adding a channel member should succeed"
    );
}

async fn post_incoming(
    app: &TestApp,
    token: &str,
    team_id: Uuid,
    channel_id: Uuid,
) -> (StatusCode, Value) {
    let response = app
        .api_client
        .post(format!(
            "{}/api/v1/hooks/incoming?team_id={}",
            app.address, team_id
        ))
        .bearer_auth(token)
        .json(&json!({
            "channel_id": channel_id,
            "display_name": "Authz Test Hook",
            "description": "webhook authorization test"
        }))
        .send()
        .await
        .expect("incoming webhook create request should complete");
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

async fn post_outgoing(
    app: &TestApp,
    token: &str,
    team_id: Uuid,
    channel_id: Option<Uuid>,
    callback_urls: &[&str],
) -> (StatusCode, Value) {
    let response = app
        .api_client
        .post(format!(
            "{}/api/v1/hooks/outgoing?team_id={}",
            app.address, team_id
        ))
        .bearer_auth(token)
        .json(&json!({
            "channel_id": channel_id,
            "display_name": "Authz Test Hook",
            "description": "webhook authorization test",
            "trigger_words": ["authz"],
            "callback_urls": callback_urls
        }))
        .send()
        .await
        .expect("outgoing webhook create request should complete");
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

fn assert_error(body: &Value, code: &str, message: &str) {
    assert_eq!(
        Some(code),
        body["error"]["code"].as_str(),
        "unexpected error body: {body}"
    );
    assert_eq!(
        Some(message),
        body["error"]["message"].as_str(),
        "unexpected error body: {body}"
    );
}

#[tokio::test]
async fn v1_incoming_hook_creation_requires_team_membership() {
    let app = spawn_app().await;
    let owner = register_user(&app, "incoming_owner", "incoming_owner@example.com").await;
    let outsider = register_user(&app, "incoming_outsider", "incoming_outsider@example.com").await;

    let team_id = create_team(&app, &owner.token, "incoming-authz-team").await;
    let channel_id = create_channel(&app, &owner.token, team_id, "incoming-authz-channel").await;

    let (status, body) = post_incoming(&app, &outsider.token, team_id, channel_id).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    let hook_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM incoming_webhooks WHERE team_id = $1")
            .bind(team_id)
            .fetch_one(&app.db_pool)
            .await
            .expect("failed to count incoming webhooks");
    assert_eq!(0, hook_count, "no webhook should have been created");
}

#[tokio::test]
async fn v1_outgoing_hook_creation_requires_team_membership() {
    let app = spawn_app().await;
    let owner = register_user(&app, "outgoing_owner", "outgoing_owner@example.com").await;
    let outsider = register_user(&app, "outgoing_outsider", "outgoing_outsider@example.com").await;

    let team_id = create_team(&app, &owner.token, "outgoing-authz-team").await;
    let channel_id = create_channel(&app, &owner.token, team_id, "outgoing-authz-channel").await;

    // Channel-scoped hook with a valid URL.
    let (status, body) = post_outgoing(
        &app,
        &outsider.token,
        team_id,
        Some(channel_id),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    // An invalid URL must not downgrade the authorization failure into a
    // validation error that leaks URL-check details to a non-member.
    let (status, body) = post_outgoing(
        &app,
        &outsider.token,
        team_id,
        Some(channel_id),
        &["http://127.0.0.1/webhook"],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    // Team-wide outgoing hooks are gated by team membership too.
    let (status, body) =
        post_outgoing(&app, &outsider.token, team_id, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    let hook_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM outgoing_webhooks WHERE team_id = $1")
            .bind(team_id)
            .fetch_one(&app.db_pool)
            .await
            .expect("failed to count outgoing webhooks");
    assert_eq!(0, hook_count, "no webhook should have been created");
}

#[tokio::test]
async fn v1_incoming_hook_creation_requires_channel_membership() {
    let app = spawn_app().await;
    let owner = register_user(&app, "channel_owner", "channel_owner@example.com").await;
    let member = register_user(&app, "channel_outsider", "channel_outsider@example.com").await;

    let team_id = create_team(&app, &owner.token, "channel-authz-team").await;
    let channel_id = create_channel(&app, &owner.token, team_id, "channel-authz-channel").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;

    let is_team_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM team_members WHERE team_id = $1 AND user_id = $2)",
    )
    .bind(team_id)
    .bind(member.user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to check team membership");
    assert!(is_team_member, "fixture user should be a team member");

    let is_channel_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(channel_id)
    .bind(member.user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to check channel membership");
    assert!(
        !is_channel_member,
        "fixture user should not be a channel member"
    );

    let (status, body) = post_incoming(&app, &member.token, team_id, channel_id).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Not a member of this channel",
    );
}

#[tokio::test]
async fn v1_hook_creation_rejects_channel_from_another_team() {
    let app = spawn_app().await;
    let user = register_user(&app, "cross_team_user", "cross_team_user@example.com").await;

    // The caller is a member of both teams, including the channel's team.
    let team_a = create_team(&app, &user.token, "cross-team-a").await;
    let team_b = create_team(&app, &user.token, "cross-team-b").await;
    let channel_b = create_channel(&app, &user.token, team_b, "cross-team-b-channel").await;

    let (status, body) = post_incoming(&app, &user.token, team_a, channel_b).await;
    assert_eq!(
        StatusCode::UNPROCESSABLE_ENTITY,
        status,
        "unexpected body: {body}"
    );
    assert_error(
        &body,
        "VALIDATION_ERROR",
        "Validation error: Channel does not belong to the specified team",
    );

    let (status, body) = post_outgoing(
        &app,
        &user.token,
        team_a,
        Some(channel_b),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(
        StatusCode::UNPROCESSABLE_ENTITY,
        status,
        "unexpected body: {body}"
    );
    assert_error(
        &body,
        "VALIDATION_ERROR",
        "Validation error: Channel does not belong to the specified team",
    );
}

#[tokio::test]
async fn v1_channel_member_can_create_channel_scoped_hooks() {
    let app = spawn_app().await;
    let owner = register_user(&app, "positive_owner", "positive_owner@example.com").await;
    let member = register_user(&app, "positive_member", "positive_member@example.com").await;

    let team_id = create_team(&app, &owner.token, "positive-authz-team").await;
    let channel_id = create_channel(&app, &owner.token, team_id, "positive-authz-channel").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;
    add_channel_member(&app, &owner.token, channel_id, member.user_id).await;

    let (status, body) = post_incoming(&app, &member.token, team_id, channel_id).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(channel_id.to_string().as_str()),
        body["channel_id"].as_str(),
        "unexpected body: {body}"
    );
    assert_eq!(
        Some(team_id.to_string().as_str()),
        body["team_id"].as_str(),
        "unexpected body: {body}"
    );
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include the hook token: {body}"
    );

    let (status, body) = post_outgoing(
        &app,
        &member.token,
        team_id,
        Some(channel_id),
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert_eq!(
        Some(channel_id.to_string().as_str()),
        body["channel_id"].as_str(),
        "unexpected body: {body}"
    );
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include the hook token: {body}"
    );
}

#[tokio::test]
async fn v1_team_wide_outgoing_hook_requires_team_admin() {
    let app = spawn_app().await;
    let owner = register_user(&app, "team_wide_owner", "team_wide_owner@example.com").await;
    let member =
        register_plain_user(&app, "team_wide_member", "team_wide_member@example.com").await;

    let team_id = create_team(&app, &owner.token, "team-wide-authz-team").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;

    // A team-wide hook receives messages from every channel in the team,
    // including private channels, so plain membership is not sufficient.
    let (status, body) =
        post_outgoing(&app, &member.token, team_id, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );

    let hook_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(team_id)
    .bind(member.user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count outgoing webhooks");
    assert_eq!(0, hook_count, "the denied hook must not be stored");

    // The team creator is an administrative member of this team and may create
    // one directly (same-org positive control).
    let (status, body) =
        post_outgoing(&app, &owner.token, team_id, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");

    // The same member can create it once they administer the team.
    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(member.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote team member to team admin");

    let (status, body) =
        post_outgoing(&app, &member.token, team_id, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert!(
        body["channel_id"].is_null(),
        "team-wide hook should not have a channel: {body}"
    );
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include the hook token: {body}"
    );
}

#[tokio::test]
async fn v1_team_wide_hook_team_admin_claim_is_scoped_to_team_membership() {
    let app = spawn_app().await;
    let owner = register_user(&app, "scoped_admin_owner", "scoped_admin_owner@example.com").await;
    let team_admin = register_user_with_role(
        &app,
        "scoped_team_admin",
        "scoped_team_admin@example.com",
        Some("team_admin"),
        None,
    )
    .await;
    assert_eq!(
        "team_admin",
        jwt_role(&team_admin.token),
        "fixture must carry the global team_admin claim"
    );

    let team_id = create_team(&app, &owner.token, "scoped-team-admin-team").await;

    // No team membership row: the membership floor denies before the manager
    // check is reached.
    let (status, body) = post_outgoing(
        &app,
        &team_admin.token,
        team_id,
        None,
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Not a member of this team");

    // A plain membership row satisfies the floor. `team_admin` grants
    // TEAM_MANAGE as a global JWT claim, which must not authorize this team.
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(team_admin.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to insert plain team membership");

    let (status, body) = post_outgoing(
        &app,
        &team_admin.token,
        team_id,
        None,
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );

    // Only the database-scoped administrative role unlocks the same session.
    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(team_admin.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote team member to team admin");

    let (status, body) = post_outgoing(
        &app,
        &team_admin.token,
        team_id,
        None,
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert!(
        body["channel_id"].is_null(),
        "team-wide hook should not have a channel: {body}"
    );

    // The session's JWT role never changed; authorization used team_members.
    assert_eq!("team_admin", jwt_role(&team_admin.token));
}

#[tokio::test]
async fn v1_team_wide_hook_org_admin_is_limited_to_own_org() {
    let app = spawn_app().await;
    let owner = register_user(&app, "org_scope_owner", "org_scope_owner@example.com").await;
    let team_a = create_team(&app, &owner.token, "org-scope-team-a").await;
    let org_a: Uuid = sqlx::query_scalar("SELECT org_id FROM teams WHERE id = $1")
        .bind(team_a)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read the team's organization");

    // Team creation assigns the creator's org in the database after the JWT was
    // issued, so log in again to get a token carrying the org claim.
    let owner = login_user(&app, "org_scope_owner@example.com", &owner.password).await;

    // A second organization and a team inside it, created directly so no
    // team-creation path can reassign the caller's own organization.
    let org_b = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_b)
        .bind("org-scope-other-org")
        .execute(&app.db_pool)
        .await
        .expect("failed to insert the second organization");
    let team_b = Uuid::new_v4();
    sqlx::query("INSERT INTO teams (id, org_id, name, display_name) VALUES ($1, $2, $3, $4)")
        .bind(team_b)
        .bind(org_b)
        .bind("org-scope-team-b")
        .bind("Org Scope Team B")
        .execute(&app.db_pool)
        .await
        .expect("failed to insert the second team");

    // Plain membership of the other org's team passes the membership floor, so
    // only the organization-scoped manager rule decides the outcome.
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_b)
        .bind(owner.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add the default-org admin to the second team");

    let (status, body) =
        post_outgoing(&app, &owner.token, team_b, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected body: {body}");
    assert_error(
        &body,
        "FORBIDDEN",
        "Forbidden: Team-wide webhooks require team administration",
    );

    let hook_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM outgoing_webhooks WHERE team_id = $1 AND creator_id = $2",
    )
    .bind(team_b)
    .bind(owner.user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count outgoing webhooks");
    assert_eq!(0, hook_count, "the denied hook must not be stored");

    // Same-organization org_admin as a plain team member is allowed: the org
    // claim matches this team's organization.
    let org_mate = register_user_with_role(
        &app,
        "org_scope_mate",
        "org_scope_mate@example.com",
        Some("org_admin"),
        Some(org_a),
    )
    .await;
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_a)
        .bind(org_mate.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add the same-org admin to team A");

    let (status, body) =
        post_outgoing(&app, &org_mate.token, team_a, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert!(
        body["channel_id"].is_null(),
        "team-wide hook should not have a channel: {body}"
    );
}

#[tokio::test]
async fn v1_team_wide_hook_admin_alias_is_scoped_to_own_org() {
    let app = spawn_app().await;
    let owner = register_user(&app, "admin_alias_owner", "admin_alias_owner@example.com").await;
    let team_id = create_team(&app, &owner.token, "admin-alias-team").await;
    let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM teams WHERE id = $1")
        .bind(team_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read the team's organization");

    // `admin` is the policy-engine alias for `org_admin`. The user belongs to
    // the team's organization but holds only a plain team membership row, so
    // the organization-scoped alias branch is the only rule that can allow it.
    let admin = register_user_with_role(
        &app,
        "admin_alias_user",
        "admin_alias_user@example.com",
        Some("admin"),
        Some(org_id),
    )
    .await;
    assert_eq!(
        "admin",
        jwt_role(&admin.token),
        "fixture must carry the admin alias claim"
    );
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(admin.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add the admin-alias user to the team");

    let (status, body) =
        post_outgoing(&app, &admin.token, team_id, None, &[VALID_CALLBACK_URL]).await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
    assert!(
        body["channel_id"].is_null(),
        "team-wide hook should not have a channel: {body}"
    );
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include the hook token: {body}"
    );

    // SSO role mappings are copied into `users.role` verbatim, so a
    // comma-separated claim is reachable in production. `PolicyEngine` already
    // treats it as org administration; creation must agree.
    let comma_role = register_user_with_role(
        &app,
        "comma_alias_user",
        "comma_alias_user@example.com",
        Some("member,org_admin"),
        Some(org_id),
    )
    .await;
    assert_eq!("member,org_admin", jwt_role(&comma_role.token));
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(comma_role.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add the comma-role user to the team");

    let (status, body) = post_outgoing(
        &app,
        &comma_role.token,
        team_id,
        None,
        &[VALID_CALLBACK_URL],
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected body: {body}");
}
