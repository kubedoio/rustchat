//! Authorization tests for v1 integration creation.
//!
//! Creating a team-wide slash command requires team-scoped administration
//! (system, team-admin membership, or same-organization org admin), and
//! creating a bot requires system administration. Denials happen before
//! callback-URL validation or any row creation.
#![allow(clippy::needless_borrows_for_generic_args)]

mod common;

use crate::common::{spawn_app, TestApp};
use reqwest::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

const VALID_CALLBACK_URL: &str = "https://example.com/hook";
const SSRF_CALLBACK_URL: &str = "http://127.0.0.1:12345/hook";
const SLASH_COMMAND_DENIAL: &str =
    "Forbidden: Team-wide slash commands require team administration";

struct UserContext {
    token: String,
    user_id: Uuid,
}

fn unique_suffix() -> String {
    Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// Generated per registration: CodeQL flags hard-coded cryptographic values
/// even in test fixtures, and a literal here would be a real credential in the
/// source tree.
fn test_password() -> String {
    format!("T3st-{}!aA", Uuid::new_v4().simple())
}

async fn register_plain_user(app: &TestApp, label: &str) -> UserContext {
    register_user_with_role(app, label, None, None).await
}

async fn register_user_with_role(
    app: &TestApp,
    label: &str,
    role: Option<&str>,
    org_id: Option<Uuid>,
) -> UserContext {
    let suffix = unique_suffix();
    let username = format!("{label}_{suffix}");
    let email = format!("{label}-{suffix}@example.com");
    let password = test_password();
    let mut payload = json!({
        "username": username,
        "email": email,
        "password": password,
        "display_name": username,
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
    assert_eq!(
        StatusCode::OK,
        register_response.status(),
        "registration should succeed"
    );

    if let Some(role) = role {
        // Update the role BEFORE login so the JWT carries the intended claim.
        sqlx::query("UPDATE users SET role = $1 WHERE email = $2")
            .bind(role)
            .bind(&email)
            .execute(&app.state.db)
            .await
            .expect("user role should be updated before login");
    }

    let login_response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({
            "email": email,
            "password": password,
        }))
        .send()
        .await
        .expect("login request should complete");
    assert_eq!(
        StatusCode::OK,
        login_response.status(),
        "login should succeed"
    );
    let body: Value = login_response
        .json()
        .await
        .expect("login should return JSON");
    let token = body["token"]
        .as_str()
        .expect("login response should contain a token")
        .to_string();
    let user_id = Uuid::parse_str(
        body["user"]["id"]
            .as_str()
            .expect("login response should contain a user id"),
    )
    .expect("user id should be a UUID");

    UserContext { token, user_id }
}

/// Read the role claim from the signed session token without trusting it: the
/// server is what validates it, tests only assert the claim is what the fixture
/// intended.
fn jwt_role(token: &str) -> String {
    let data =
        jsonwebtoken::dangerous::insecure_decode::<Value>(token).expect("test JWT should decode");
    data.claims["role"]
        .as_str()
        .expect("role claim should exist")
        .to_string()
}

async fn create_team(app: &TestApp, token: &str, label: &str) -> Uuid {
    let name = format!("{label}-{}", unique_suffix());
    let response = app
        .api_client
        .post(format!("{}/api/v1/teams", app.address))
        .bearer_auth(token)
        .json(&json!({
            "name": name,
            "display_name": name,
            "description": "integration creation authorization test team"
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

async fn team_member_role(app: &TestApp, team_id: Uuid, user_id: Uuid) -> Option<String> {
    sqlx::query_scalar("SELECT role FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .fetch_optional(&app.state.db)
        .await
        .expect("failed to read team membership role")
}

async fn post_slash_command(
    app: &TestApp,
    token: &str,
    team_id: Uuid,
    trigger: &str,
    url: &str,
) -> (StatusCode, Value) {
    let response = app
        .api_client
        .post(format!(
            "{}/api/v1/commands?team_id={}",
            app.address, team_id
        ))
        .bearer_auth(token)
        .json(&json!({
            "trigger": trigger,
            "url": url,
            "method": "POST",
            "display_name": "Authz Test Command",
            "description": "slash command authorization test",
            "hint": "args",
        }))
        .send()
        .await
        .expect("slash command create request should complete");
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

async fn count_slash_commands(app: &TestApp, team_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM slash_commands WHERE team_id = $1")
        .bind(team_id)
        .fetch_one(&app.state.db)
        .await
        .expect("failed to count slash commands")
}

async fn post_bot(app: &TestApp, token: &str) -> (StatusCode, Value) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/bots", app.address))
        .bearer_auth(token)
        .json(&json!({
            "display_name": "Authz Test Bot",
            "description": "bot creation authorization test",
        }))
        .send()
        .await
        .expect("bot create request should complete");
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    (status, body)
}

async fn count_bots_for_owner(app: &TestApp, owner_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM bots WHERE owner_id = $1")
        .bind(owner_id)
        .fetch_one(&app.state.db)
        .await
        .expect("failed to count bots for owner")
}

async fn count_bot_users(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE is_bot = TRUE")
        .fetch_one(&app.state.db)
        .await
        .expect("failed to count bot users")
}

fn assert_error(body: &Value, code: &str, message: &str) {
    assert_eq!(
        Some(code),
        body["error"]["code"].as_str(),
        "unexpected error code"
    );
    assert_eq!(
        Some(message),
        body["error"]["message"].as_str(),
        "unexpected error message"
    );
    assert!(
        body.get("token").is_none(),
        "denial must not return a token"
    );
}

#[tokio::test]
async fn slash_command_create_forbids_non_member() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_owner", Some("org_admin"), None).await;
    let outsider = register_plain_user(&app, "sc_outsider").await;
    let team_id = create_team(&app, &owner.token, "sc-nonmember").await;
    let before = count_slash_commands(&app, team_id).await;

    let (status, body) = post_slash_command(
        &app,
        &outsider.token,
        team_id,
        "/outsider",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", SLASH_COMMAND_DENIAL);
    assert!(
        !body.to_string().contains("example.com"),
        "denial must not echo the callback URL"
    );

    assert_eq!(
        before,
        count_slash_commands(&app, team_id).await,
        "no slash command should have been created"
    );
}

#[tokio::test]
async fn slash_command_create_forbids_plain_team_member() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_member_owner", Some("org_admin"), None).await;
    let member = register_plain_user(&app, "sc_plain_member").await;
    let team_id = create_team(&app, &owner.token, "sc-plain-member").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;
    assert_eq!(
        Some("member".to_string()),
        team_member_role(&app, team_id, member.user_id).await,
        "fixture user should have plain team membership"
    );
    let before = count_slash_commands(&app, team_id).await;

    let (status, body) =
        post_slash_command(&app, &member.token, team_id, "/member", VALID_CALLBACK_URL).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", SLASH_COMMAND_DENIAL);
    assert!(
        !body.to_string().contains("example.com"),
        "denial must not echo the callback URL"
    );

    assert_eq!(
        before,
        count_slash_commands(&app, team_id).await,
        "no slash command should have been created"
    );
}

#[tokio::test]
async fn slash_command_create_unknown_team_is_forbidden_for_non_admin() {
    let app = spawn_app().await;
    let member = register_plain_user(&app, "sc_unknown_member").await;
    let unknown_team = Uuid::new_v4();

    let (status, body) = post_slash_command(
        &app,
        &member.token,
        unknown_team,
        "/unknown",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", SLASH_COMMAND_DENIAL);
    assert_eq!(
        0,
        count_slash_commands(&app, unknown_team).await,
        "no slash command should exist for a missing team"
    );
}

#[tokio::test]
async fn slash_command_create_unknown_team_is_not_found_for_system_admin() {
    let app = spawn_app().await;
    let system_admin =
        register_user_with_role(&app, "sc_unknown_sysadmin", Some("system_admin"), None).await;
    assert_eq!("system_admin", jwt_role(&system_admin.token));
    let unknown_team = Uuid::new_v4();

    let (status, body) = post_slash_command(
        &app,
        &system_admin.token,
        unknown_team,
        "/unknown",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::NOT_FOUND, status, "unexpected status: {status}");
    assert_ne!(
        StatusCode::INTERNAL_SERVER_ERROR,
        status,
        "missing team must not reach the insert foreign key"
    );
    assert_error(&body, "NOT_FOUND", "Not found: Team not found");
    assert_eq!(
        0,
        count_slash_commands(&app, unknown_team).await,
        "no slash command should exist for a missing team"
    );
}

#[tokio::test]
async fn slash_command_create_allows_team_admin() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_admin_owner", Some("org_admin"), None).await;
    let admin = register_plain_user(&app, "sc_team_admin").await;
    let team_id = create_team(&app, &owner.token, "sc-team-admin").await;
    add_team_member(&app, &owner.token, team_id, admin.user_id).await;
    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(admin.user_id)
        .execute(&app.state.db)
        .await
        .expect("failed to promote team member to team admin");

    let (status, body) = post_slash_command(
        &app,
        &admin.token,
        team_id,
        "/teamadmin",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected status: {status}");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include a non-empty command token"
    );
    assert_eq!(
        1,
        count_slash_commands(&app, team_id).await,
        "the allowed slash command should be stored"
    );
}

#[tokio::test]
async fn slash_command_create_allows_system_admin_non_member() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_sys_owner", Some("org_admin"), None).await;
    let system_admin =
        register_user_with_role(&app, "sc_sys_admin", Some("system_admin"), None).await;
    assert_eq!("system_admin", jwt_role(&system_admin.token));
    let team_id = create_team(&app, &owner.token, "sc-system-admin").await;
    assert_eq!(
        None,
        team_member_role(&app, team_id, system_admin.user_id).await,
        "system admin fixture must not be a team member"
    );

    let (status, body) = post_slash_command(
        &app,
        &system_admin.token,
        team_id,
        "/sysadmin",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected status: {status}");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include a non-empty command token"
    );
    assert_eq!(1, count_slash_commands(&app, team_id).await);
}

#[tokio::test]
async fn slash_command_create_allows_same_org_admin() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_org_owner", Some("org_admin"), None).await;
    let team_id = create_team(&app, &owner.token, "sc-same-org").await;
    let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM teams WHERE id = $1")
        .bind(team_id)
        .fetch_one(&app.state.db)
        .await
        .expect("failed to read the team's organization");
    let org_admin =
        register_user_with_role(&app, "sc_same_org_admin", Some("org_admin"), Some(org_id)).await;
    assert_eq!("org_admin", jwt_role(&org_admin.token));
    assert_eq!(
        None,
        team_member_role(&app, team_id, org_admin.user_id).await,
        "same-org org_admin is authorized by organization scope, not membership"
    );

    let (status, body) = post_slash_command(
        &app,
        &org_admin.token,
        team_id,
        "/sameorg",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "unexpected status: {status}");
    assert!(
        body["token"]
            .as_str()
            .is_some_and(|token| !token.is_empty()),
        "create response should include a non-empty command token"
    );
    assert_eq!(1, count_slash_commands(&app, team_id).await);
}

#[tokio::test]
async fn slash_command_create_forbids_other_org_admin() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_other_owner", Some("org_admin"), None).await;
    let team_id = create_team(&app, &owner.token, "sc-other-org").await;
    let org_b = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_b)
        .bind(format!("sc-other-org-{}", unique_suffix()))
        .execute(&app.state.db)
        .await
        .expect("failed to insert the second organization");
    let other_org_admin =
        register_user_with_role(&app, "sc_other_org_admin", Some("org_admin"), Some(org_b)).await;
    assert_eq!("org_admin", jwt_role(&other_org_admin.token));
    let before = count_slash_commands(&app, team_id).await;

    let (status, body) = post_slash_command(
        &app,
        &other_org_admin.token,
        team_id,
        "/otherorg",
        VALID_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", SLASH_COMMAND_DENIAL);
    assert!(
        !body.to_string().contains("example.com"),
        "denial must not echo the callback URL"
    );
    assert_eq!(
        before,
        count_slash_commands(&app, team_id).await,
        "no slash command should have been created"
    );
}

#[tokio::test]
async fn slash_command_create_authorizes_before_url_validation() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_ssrf_owner", Some("org_admin"), None).await;
    let member = register_plain_user(&app, "sc_ssrf_member").await;
    let team_admin = register_plain_user(&app, "sc_ssrf_admin").await;
    let team_id = create_team(&app, &owner.token, "sc-ssrf-order").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;
    add_team_member(&app, &owner.token, team_id, team_admin.user_id).await;
    sqlx::query("UPDATE team_members SET role = 'admin' WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(team_admin.user_id)
        .execute(&app.state.db)
        .await
        .expect("failed to promote team member to team admin");

    // A plain member must be denied before the SSRF validator runs.
    let (status, body) = post_slash_command(
        &app,
        &member.token,
        team_id,
        "/ssrfmember",
        SSRF_CALLBACK_URL,
    )
    .await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", SLASH_COMMAND_DENIAL);
    assert!(
        !body.to_string().contains("127.0.0.1"),
        "denial must not leak SSRF validation details"
    );
    assert_eq!(0, count_slash_commands(&app, team_id).await);

    // A team admin reaches callback-URL validation and gets the 422.
    let (status, body) = post_slash_command(
        &app,
        &team_admin.token,
        team_id,
        "/ssrfadmin",
        SSRF_CALLBACK_URL,
    )
    .await;
    assert_eq!(
        StatusCode::UNPROCESSABLE_ENTITY,
        status,
        "unexpected status: {status}"
    );
    assert_eq!(
        Some("VALIDATION_ERROR"),
        body["error"]["code"].as_str(),
        "unexpected error code"
    );
    assert!(
        body["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("Invalid command callback URL")),
        "unexpected error message"
    );
    assert_eq!(
        0,
        count_slash_commands(&app, team_id).await,
        "invalid URL must not create a slash command"
    );
}

#[tokio::test]
async fn bot_create_forbids_plain_member() {
    let app = spawn_app().await;
    let member = register_plain_user(&app, "bot_plain_member").await;
    let bot_users_before = count_bot_users(&app).await;
    let owner_bots_before = count_bots_for_owner(&app, member.user_id).await;

    let (status, body) = post_bot(&app, &member.token).await;
    assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
    assert_error(&body, "FORBIDDEN", "Forbidden: Insufficient permissions");
    assert_eq!(
        owner_bots_before,
        count_bots_for_owner(&app, member.user_id).await,
        "no bot row should have been created"
    );
    assert_eq!(
        bot_users_before,
        count_bot_users(&app).await,
        "no bot user should have been created"
    );
}

#[tokio::test]
async fn bot_create_forbids_team_and_org_admin() {
    let app = spawn_app().await;
    let team_admin =
        register_user_with_role(&app, "bot_team_admin", Some("team_admin"), None).await;
    let org_admin = register_user_with_role(&app, "bot_org_admin", Some("org_admin"), None).await;
    assert_eq!("team_admin", jwt_role(&team_admin.token));
    assert_eq!("org_admin", jwt_role(&org_admin.token));
    let bot_users_before = count_bot_users(&app).await;

    for actor in [&team_admin, &org_admin] {
        let owner_bots_before = count_bots_for_owner(&app, actor.user_id).await;
        let (status, body) = post_bot(&app, &actor.token).await;
        assert_eq!(StatusCode::FORBIDDEN, status, "unexpected status: {status}");
        assert_error(&body, "FORBIDDEN", "Forbidden: Insufficient permissions");
        assert_eq!(
            owner_bots_before,
            count_bots_for_owner(&app, actor.user_id).await,
            "no bot row should have been created"
        );
    }

    assert_eq!(
        bot_users_before,
        count_bot_users(&app).await,
        "no bot user should have been created"
    );
}

#[tokio::test]
async fn bot_create_allows_system_admin() {
    let app = spawn_app().await;
    let system_admin =
        register_user_with_role(&app, "bot_system_admin", Some("system_admin"), None).await;
    assert_eq!("system_admin", jwt_role(&system_admin.token));
    let bot_users_before = count_bot_users(&app).await;

    let (status, body) = post_bot(&app, &system_admin.token).await;
    assert_eq!(StatusCode::OK, status, "unexpected status: {status}");
    assert_eq!(
        Some(system_admin.user_id.to_string().as_str()),
        body["owner_id"].as_str(),
        "unexpected bot owner"
    );
    let bot_id = Uuid::parse_str(body["id"].as_str().expect("bot id should exist"))
        .expect("bot id should be a UUID");
    let bot_user_id = Uuid::parse_str(body["user_id"].as_str().expect("bot user id should exist"))
        .expect("bot user id should be a UUID");
    assert_eq!(
        1,
        count_bots_for_owner(&app, system_admin.user_id).await,
        "the allowed bot should be stored"
    );
    let (id,): (Uuid,) = sqlx::query_as("SELECT id FROM bots WHERE id = $1 AND user_id = $2")
        .bind(bot_id)
        .bind(bot_user_id)
        .fetch_one(&app.state.db)
        .await
        .expect("bot row should exist for the returned ids");
    assert_eq!(bot_id, id);
    let is_bot: bool = sqlx::query_scalar("SELECT is_bot FROM users WHERE id = $1")
        .bind(bot_user_id)
        .fetch_one(&app.state.db)
        .await
        .expect("bot user should exist");
    assert!(is_bot, "bot account should be marked as a bot user");
    assert_eq!(
        bot_users_before + 1,
        count_bot_users(&app).await,
        "exactly one bot user should have been created"
    );
}

#[tokio::test]
async fn slash_command_list_stays_open_to_team_members() {
    let app = spawn_app().await;
    let owner = register_user_with_role(&app, "sc_list_owner", Some("org_admin"), None).await;
    let member = register_plain_user(&app, "sc_list_member").await;
    let team_id = create_team(&app, &owner.token, "sc-list-open").await;
    add_team_member(&app, &owner.token, team_id, member.user_id).await;
    assert_eq!(
        Some("member".to_string()),
        team_member_role(&app, team_id, member.user_id).await
    );

    let (status, created) =
        post_slash_command(&app, &owner.token, team_id, "/listed", VALID_CALLBACK_URL).await;
    assert_eq!(StatusCode::OK, status, "unexpected status: {status}");
    let created_token = created["token"]
        .as_str()
        .expect("create response should include the command token")
        .to_string();
    assert!(!created_token.is_empty());

    let list_response = app
        .api_client
        .get(format!(
            "{}/api/v1/commands?team_id={}",
            app.address, team_id
        ))
        .bearer_auth(&member.token)
        .send()
        .await
        .expect("slash command list request should complete");
    assert_eq!(
        StatusCode::OK,
        list_response.status(),
        "plain team member should still list commands"
    );
    let list_body: Value = list_response
        .json()
        .await
        .expect("slash command list should return JSON");
    let items = list_body
        .as_array()
        .expect("slash command list should be an array");
    assert_eq!(1, items.len(), "unexpected slash command count");
    assert_eq!(Some("listed"), items[0]["trigger"].as_str());
    assert!(
        items[0].get("token").is_none(),
        "list response must omit the token field"
    );
    assert!(
        !list_body.to_string().contains(&created_token),
        "list response must not contain the command token"
    );
}
