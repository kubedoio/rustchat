//! Regression coverage for issue #534: the v1 slash-command **list** endpoint
//! must not disclose the command execution token to ordinary team members,
//! while the creator keeps access to the token from `create` and the
//! owner/admin-gated `GET /api/v1/commands/{id}`.
#![allow(clippy::needless_borrows_for_generic_args)]
use crate::common::{spawn_app, TestApp};
use rustchat::models::Team;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

/// Fresh credentials per test run; nothing here is shared or hard-coded.
struct Credentials {
    username: String,
    email: String,
    password: String,
}

impl Credentials {
    fn generate(label: &str) -> Self {
        let unique = Uuid::new_v4().simple().to_string();
        Self {
            username: format!("{label}{}", &unique[..12]),
            email: format!("{label}-{unique}@example.com"),
            password: format!("Pw-{unique}!"),
        }
    }
}

struct SlashFixture {
    team_id: Uuid,
    creator_token: String,
    member_token: String,
    outsider_token: String,
}

async fn register_user(app: &TestApp, credentials: &Credentials) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": credentials.username,
            "email": credentials.email,
            "password": credentials.password,
            "display_name": credentials.username,
        }))
        .send()
        .await
        .expect("registration request should be sent");
    assert!(
        response.status().is_success(),
        "registration for {} should succeed, got {}",
        credentials.username,
        response.status()
    );
}

/// Returns `(bearer token, user id)`.
async fn login_user(app: &TestApp, credentials: &Credentials) -> (String, Uuid) {
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({
            "email": credentials.email,
            "password": credentials.password,
        }))
        .send()
        .await
        .expect("login request should be sent");
    assert_eq!(
        200,
        response.status().as_u16(),
        "login for {} should succeed",
        credentials.username
    );
    let body: Value = response.json().await.expect("login body should be JSON");
    let token = body["token"]
        .as_str()
        .expect("login response should contain a token")
        .to_string();
    let user_id = body["user"]["id"]
        .as_str()
        .expect("login response should contain a user id");
    (
        token,
        Uuid::parse_str(user_id).expect("user id should be a UUID"),
    )
}

/// Creates a team owned by an `org_admin` creator and a second plain member of
/// the team (added through the v1 membership route), plus a registered user
/// that is deliberately not a member of the team.
async fn setup_team_with_member(app: &TestApp) -> SlashFixture {
    let creator = Credentials::generate("cmdowner");
    register_user(app, &creator).await;

    // Team creation requires TEAM_MANAGE, which plain members do not have.
    sqlx::query("UPDATE users SET role = 'org_admin' WHERE username = $1")
        .bind(&creator.username)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote slash-command owner to org_admin");

    let (creator_token, _creator_id) = login_user(app, &creator).await;

    let team_response = app
        .api_client
        .post(format!("{}/api/v1/teams", app.address))
        .header("Authorization", format!("Bearer {}", creator_token))
        .json(&json!({
            "name": format!("cmd-team-{}", &creator.username),
            "display_name": "Slash Command Team",
            "description": "Team for slash command token exposure tests",
        }))
        .send()
        .await
        .expect("team creation request should be sent");
    assert_eq!(
        200,
        team_response.status().as_u16(),
        "team creation should succeed"
    );
    let team: Team = team_response
        .json()
        .await
        .expect("team response should be JSON");

    let member = Credentials::generate("cmdmember");
    register_user(app, &member).await;
    let (member_token, member_user_id) = login_user(app, &member).await;

    // Same route `api_team_autosubscription` uses; the creator is a team admin.
    let add_member_response = app
        .api_client
        .post(format!("{}/api/v1/teams/{}/members", app.address, team.id))
        .header("Authorization", format!("Bearer {}", creator_token))
        .json(&json!({
            "user_id": member_user_id,
            "role": "member",
        }))
        .send()
        .await
        .expect("add member request should be sent");
    assert_eq!(
        200,
        add_member_response.status().as_u16(),
        "adding the second user to the team should succeed"
    );

    let outsider = Credentials::generate("cmdoutsider");
    register_user(app, &outsider).await;
    let (outsider_token, _outsider_id) = login_user(app, &outsider).await;

    SlashFixture {
        team_id: team.id,
        creator_token,
        member_token,
        outsider_token,
    }
}

/// Creates a slash command as the creator and returns the create response
/// (which still carries the token).
async fn create_command(app: &TestApp, fixture: &SlashFixture) -> Value {
    let create_response = app
        .api_client
        .post(format!(
            "{}/api/v1/commands?team_id={}",
            app.address, fixture.team_id
        ))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .json(&json!({
            "trigger": "/deploy",
            "url": "https://example.com/slash",
            "method": "POST",
            "display_name": "Deploy command",
            "description": "Created to check list token exposure",
            "hint": "environment",
        }))
        .send()
        .await
        .expect("slash command create request should be sent");
    assert_eq!(
        200,
        create_response.status().as_u16(),
        "slash command creation should succeed"
    );
    create_response
        .json()
        .await
        .expect("slash command create body should be JSON")
}

/// Strips the credential from a create response so it can be compared with the
/// token-free list projection.
fn projection_of(created: &Value) -> Value {
    let mut projection = created.clone();
    let object = projection
        .as_object_mut()
        .expect("create response should be a JSON object");
    assert!(
        object.remove("token").is_some(),
        "create response should contain the token"
    );
    projection
}

/// Asserts the list response is a JSON array with no `token` key on any item,
/// that the raw body never contains the credential value, and that the entry
/// for the created command matches the create response minus `token`.
async fn fetch_list_expecting_no_token(
    app: &TestApp,
    url: &str,
    bearer: &str,
    token: &str,
    command_id: &str,
    expected: &Value,
    label: &str,
) {
    let response = app
        .api_client
        .get(url)
        .header("Authorization", format!("Bearer {}", bearer))
        .send()
        .await
        .unwrap_or_else(|err| panic!("{label}: list request failed: {err}"));
    assert_eq!(
        200,
        response.status().as_u16(),
        "{label}: list request should succeed, got {}",
        response.status()
    );

    let body_text = response
        .text()
        .await
        .unwrap_or_else(|err| panic!("{label}: list body should be readable: {err}"));
    assert!(
        !body_text.contains(token),
        "{label}: list response leaked the slash command token: {body_text}"
    );

    let list: Value = serde_json::from_str(&body_text)
        .unwrap_or_else(|err| panic!("{label}: list body should be JSON: {err}"));
    let items = list
        .as_array()
        .unwrap_or_else(|| panic!("{label}: list body should be a JSON array, got {list}"));
    let item = items
        .iter()
        .find(|item| item["id"].as_str() == Some(command_id))
        .unwrap_or_else(|| panic!("{label}: expected command {command_id} in list: {list}"));
    assert!(
        item.get("token").is_none(),
        "{label}: list item must not expose the token: {item}"
    );
    assert_eq!(
        item, expected,
        "{label}: list item should match the create response without the token"
    );
}

fn command_token(created: &Value) -> String {
    let token = created["token"]
        .as_str()
        .expect("create response should return the token to the creator")
        .to_string();
    assert!(!token.is_empty(), "created token should be non-empty");
    token
}

#[tokio::test]
async fn creator_list_omits_token() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;
    let created = create_command(&app, &fixture).await;

    let command_id = created["id"]
        .as_str()
        .expect("create response should contain the command id")
        .to_string();
    let token = command_token(&created);

    // The token in the create response is the stored credential.
    let stored_token: String = sqlx::query_scalar("SELECT token FROM slash_commands WHERE id = $1")
        .bind(Uuid::parse_str(&command_id).expect("command id should be a UUID"))
        .fetch_one(&app.db_pool)
        .await
        .expect("created command should exist in the database");
    assert_eq!(
        token, stored_token,
        "create response token should equal slash_commands.token"
    );

    let list_url = format!(
        "{}/api/v1/commands?team_id={}",
        app.address, fixture.team_id
    );
    fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.creator_token,
        &token,
        &command_id,
        &projection_of(&created),
        "creator list",
    )
    .await;
}

#[tokio::test]
async fn other_team_member_list_omits_token() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;
    let created = create_command(&app, &fixture).await;

    let command_id = created["id"]
        .as_str()
        .expect("create response should contain the command id")
        .to_string();
    let token = command_token(&created);

    let list_url = format!(
        "{}/api/v1/commands?team_id={}",
        app.address, fixture.team_id
    );
    fetch_list_expecting_no_token(
        &app,
        &list_url,
        &fixture.member_token,
        &token,
        &command_id,
        &projection_of(&created),
        "team member list",
    )
    .await;
}

#[tokio::test]
async fn owner_get_still_returns_token() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;
    let created = create_command(&app, &fixture).await;

    let command_id = created["id"]
        .as_str()
        .expect("create response should contain the command id");
    let token = command_token(&created);

    let owner_get = app
        .api_client
        .get(format!("{}/api/v1/commands/{}", app.address, command_id))
        .header("Authorization", format!("Bearer {}", fixture.creator_token))
        .send()
        .await
        .expect("owner GET request should be sent");
    assert_eq!(
        200,
        owner_get.status().as_u16(),
        "creator should still be able to read their own slash command"
    );
    let owner_body: Value = owner_get
        .json()
        .await
        .expect("owner GET body should be JSON");
    assert_eq!(
        owner_body["token"].as_str(),
        Some(token.as_str()),
        "owner GET should retain the token exception"
    );
}

#[tokio::test]
async fn non_owner_get_is_forbidden() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;
    let created = create_command(&app, &fixture).await;

    let command_id = created["id"]
        .as_str()
        .expect("create response should contain the command id");
    let token = command_token(&created);

    let member_get = app
        .api_client
        .get(format!("{}/api/v1/commands/{}", app.address, command_id))
        .header("Authorization", format!("Bearer {}", fixture.member_token))
        .send()
        .await
        .expect("team member GET request should be sent");
    assert_eq!(
        403,
        member_get.status().as_u16(),
        "a non-owner team member should not read the slash command item"
    );
    let member_body = member_get
        .text()
        .await
        .expect("member GET body should be readable");
    assert!(
        !member_body.contains(&token),
        "forbidden GET response leaked the slash command token: {member_body}"
    );
}

#[tokio::test]
async fn non_member_list_is_forbidden() {
    let app = spawn_app().await;
    let fixture = setup_team_with_member(&app).await;
    let created = create_command(&app, &fixture).await;

    let token = command_token(&created);
    let list_url = format!(
        "{}/api/v1/commands?team_id={}",
        app.address, fixture.team_id
    );
    let response = app
        .api_client
        .get(&list_url)
        .header(
            "Authorization",
            format!("Bearer {}", fixture.outsider_token),
        )
        .send()
        .await
        .expect("non-member list request should be sent");
    assert_eq!(
        403,
        response.status().as_u16(),
        "a user outside the team should not list the team's slash commands"
    );
    let body_text = response
        .text()
        .await
        .expect("non-member list body should be readable");
    assert!(
        !body_text.contains(&token),
        "forbidden list response leaked the slash command token: {body_text}"
    );
}
