//! Authorization tests for slash-command execution.
//!
//! `POST /api/v1/commands/execute` and `POST /api/v4/commands/execute` take the
//! command target (`channel_id`, `team_id`) from the request body. These tests
//! prove that the shared dispatch entry point refuses to run any command for a
//! caller who is not a member of that channel, that team channels additionally
//! require current team membership (channel rows survive a team removal), that
//! Direct channels only require channel membership, and that `/join` cannot be
//! used to self-add to a private channel, another team's channel, or a team the
//! caller was removed from.

#![allow(clippy::needless_borrows_for_generic_args)]

use crate::common::{spawn_app, TestApp};
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

const NOT_CHANNEL_MEMBER: &str = "Forbidden: Not a member of this channel";
const NOT_TEAM_MEMBER: &str = "Forbidden: Not a member of this team";

/// One generated credential per test process: CodeQL flags hard-coded
/// cryptographic values even in fixtures, and the value never leaves the
/// ephemeral test database.
fn test_password() -> &'static str {
    static PASSWORD: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| format!("T3st-{}!aA", Uuid::new_v4().simple()));
    &PASSWORD
}

struct Session {
    user_id: Uuid,
    token: String,
    role: String,
}

/// Register a user and return its id. Registration always creates a `member`;
/// privileged roles are only applied deliberately by the test that needs them.
async fn register(app: &TestApp, username: &str, email: &str) -> Uuid {
    let res = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": test_password(),
            "display_name": username,
        }))
        .send()
        .await
        .expect("registration request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(200, status, "registration failed with status {status}");

    Uuid::parse_str(
        body["user"]["id"]
            .as_str()
            .expect("registration should return the user id"),
    )
    .expect("registration user id should be a UUID")
}

async fn login(app: &TestApp, email: &str) -> Session {
    let res = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&json!({ "email": email, "password": test_password() }))
        .send()
        .await
        .expect("login request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(200, status, "login failed with status {status}");

    Session {
        user_id: Uuid::parse_str(
            body["user"]["id"]
                .as_str()
                .expect("login should return the user id"),
        )
        .expect("login user id should be a UUID"),
        token: body["token"]
            .as_str()
            .expect("login should return a token")
            .to_string(),
        role: body["user"]["role"]
            .as_str()
            .expect("login should return the user role")
            .to_string(),
    }
}

/// Register a plain, unprivileged user and assert the account was not silently
/// promoted: a promoted `org_admin` could defeat the membership checks under
/// test (for example by being allowed to create teams or manage channels).
async fn plain_user(app: &TestApp, username: &str, email: &str) -> Session {
    let user_id = register(app, username, email).await;
    let session = login(app, email).await;
    assert_eq!(
        user_id, session.user_id,
        "registered and logged-in user differ"
    );
    assert_eq!(
        session.role, "member",
        "fixture user must stay unprivileged, got role {:?}",
        session.role
    );
    session
}

/// Register a user and promote it to `org_admin` before login so the token
/// carries `TEAM_MANAGE` (team creation requires it).
async fn team_owner(app: &TestApp, username: &str, email: &str) -> Session {
    let user_id = register(app, username, email).await;
    sqlx::query("UPDATE users SET role = 'org_admin' WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote fixture user");
    let session = login(app, email).await;
    assert_eq!(user_id, session.user_id);
    session
}

async fn create_team(app: &TestApp, token: &str, name: &str) -> Uuid {
    let res = app
        .api_client
        .post(format!("{}/api/v1/teams", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "name": name,
            "display_name": format!("Team {name}"),
            "description": "command authorization fixture",
        }))
        .send()
        .await
        .expect("team creation request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(200, status, "team creation failed for {name}: {body}");

    Uuid::parse_str(body["id"].as_str().expect("team id should be present"))
        .expect("team id should be a UUID")
}

async fn create_channel(
    app: &TestApp,
    token: &str,
    team_id: Uuid,
    name: &str,
    channel_type: &str,
) -> Uuid {
    let res = app
        .api_client
        .post(format!("{}/api/v1/channels", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "team_id": team_id,
            "name": name,
            "display_name": name,
            "channel_type": channel_type,
        }))
        .send()
        .await
        .expect("channel creation request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(
        200, status,
        "channel creation failed for {name} ({channel_type}): {body}"
    );

    Uuid::parse_str(body["id"].as_str().expect("channel id should be present"))
        .expect("channel id should be a UUID")
}

async fn add_team_member(app: &TestApp, token: &str, team_id: Uuid, user_id: Uuid) {
    let res = app
        .api_client
        .post(format!("{}/api/v1/teams/{team_id}/members", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "user_id": user_id, "role": "member" }))
        .send()
        .await
        .expect("add team member request should be sent");

    let status = res.status().as_u16();
    assert_eq!(200, status, "failed to add team member");
}

async fn add_channel_member(app: &TestApp, token: &str, channel_id: Uuid, user_id: Uuid) {
    let res = app
        .api_client
        .post(format!(
            "{}/api/v1/channels/{channel_id}/members",
            app.address
        ))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "user_id": user_id.to_string(), "role": "member" }))
        .send()
        .await
        .expect("add channel member request should be sent");

    let status = res.status().as_u16();
    assert_eq!(200, status, "failed to add channel member");
}

async fn create_post(app: &TestApp, token: &str, channel_id: Uuid, message: &str) {
    let res = app
        .api_client
        .post(format!(
            "{}/api/v1/channels/{channel_id}/posts",
            app.address
        ))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({ "message": message }))
        .send()
        .await
        .expect("create post request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(200, status, "failed to create post in {channel_id}: {body}");
}

async fn create_custom_command(app: &TestApp, token: &str, team_id: Uuid, trigger: &str) {
    let res = app
        .api_client
        .post(format!("{}/api/v1/commands?team_id={team_id}", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "trigger": trigger,
            "url": "http://rustchat-test.invalid/hook",
            "method": "POST",
            "display_name": "Foreign command",
            "description": "Registered in another team",
            "hint": "args",
        }))
        .send()
        .await
        .expect("create custom command request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(200, status, "failed to create custom command: {body}");
}

async fn execute_v1(
    app: &TestApp,
    token: &str,
    command: &str,
    channel_id: Uuid,
    team_id: Option<Uuid>,
) -> (u16, Value) {
    let mut body = json!({ "command": command, "channel_id": channel_id });
    if let Some(team_id) = team_id {
        body["team_id"] = json!(team_id);
    }

    let res = app
        .api_client
        .post(format!("{}/api/v1/commands/execute", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&body)
        .send()
        .await
        .expect("v1 command execution request should be sent");

    let status = res.status().as_u16();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn execute_v4(
    app: &TestApp,
    token: &str,
    command: &str,
    channel_id: Uuid,
    team_id: Option<Uuid>,
) -> (u16, Value) {
    let mut body = json!({ "command": command, "channel_id": channel_id });
    if let Some(team_id) = team_id {
        body["team_id"] = json!(team_id);
    }

    let res = app
        .api_client
        .post(format!("{}/api/v4/commands/execute", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .json(&body)
        .send()
        .await
        .expect("v4 command execution request should be sent");

    let status = res.status().as_u16();
    (status, res.json().await.unwrap_or(Value::Null))
}

async fn channel_membership_rows(app: &TestApp, channel_id: Uuid, user_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(channel_id)
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count channel memberships")
}

async fn channel_post_count(app: &TestApp, channel_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE channel_id = $1")
        .bind(channel_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to count posts")
}

async fn team_membership_rows(app: &TestApp, team_id: Uuid, user_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team_id)
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to count team memberships")
}

/// Create a Direct channel through the v4 route. The channel is filed under the
/// creator's first team; the other participant needs no team membership while
/// the DM ACL is disabled (the test default).
async fn create_dm(app: &TestApp, token: &str, self_id: Uuid, other_id: Uuid) -> Uuid {
    let res = app
        .api_client
        .post(format!("{}/api/v4/channels/direct", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!([self_id.to_string(), other_id.to_string()]))
        .send()
        .await
        .expect("direct channel creation request should be sent");

    let status = res.status().as_u16();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    assert_eq!(
        201, status,
        "direct channel creation failed with status {status}"
    );

    body["id"]
        .as_str()
        .and_then(parse_mm_or_uuid)
        .expect("direct channel id should be a Mattermost or UUID id")
}

fn assert_forbidden(status: u16, body: &Value, message: &str) {
    assert_eq!(403, status, "expected 403 Forbidden, got body {body}");
    assert_eq!(body["error"]["code"], "FORBIDDEN");
    assert_eq!(body["error"]["message"], message);
}

#[tokio::test]
async fn outsider_cannot_execute_commands_in_foreign_channel_on_v1_or_v4() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner1", "authzowner1@example.com").await;
    let team = create_team(&app, &owner.token, "authzone").await;
    let channel = create_channel(&app, &owner.token, team, "authzone-general", "public").await;

    let outsider = plain_user(&app, "authzoutsider1", "authzoutsider1@example.com").await;

    let (status, body) = execute_v1(&app, &outsider.token, "/echo hi", channel, None).await;
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);

    let (v4_status, v4_body) =
        execute_v4(&app, &outsider.token, "/echo hi", channel, Some(team)).await;
    assert_forbidden(v4_status, &v4_body, NOT_TEAM_MEMBER);

    assert_eq!(
        0,
        channel_membership_rows(&app, channel, outsider.user_id).await,
        "the rejected /echo must not create a channel membership"
    );
    assert_eq!(
        0,
        channel_post_count(&app, channel).await,
        "the rejected /echo must not create a post"
    );
}

#[tokio::test]
async fn outsider_cannot_join_public_channel_of_foreign_team() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner2", "authzowner2@example.com").await;
    let team = create_team(&app, &owner.token, "authztwo").await;
    let source = create_channel(&app, &owner.token, team, "authztwo-source", "public").await;
    let target = create_channel(&app, &owner.token, team, "authztwo-target", "public").await;

    let outsider = plain_user(&app, "authzoutsider2", "authzoutsider2@example.com").await;

    let (status, body) = execute_v1(
        &app,
        &outsider.token,
        "/join ~authztwo-target",
        source,
        None,
    )
    .await;
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);

    assert_eq!(
        0,
        channel_membership_rows(&app, source, outsider.user_id).await,
        "the outsider must not be added to the channel they named in the payload"
    );
    assert_eq!(
        0,
        channel_membership_rows(&app, target, outsider.user_id).await,
        "the outsider must not be added to the /join target"
    );
}

#[tokio::test]
async fn team_member_cannot_join_private_channel_of_own_team() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner3", "authzowner3@example.com").await;
    let team = create_team(&app, &owner.token, "authzthree").await;
    let source = create_channel(&app, &owner.token, team, "authzthree-source", "public").await;
    let private = create_channel(&app, &owner.token, team, "authzthree-secret", "private").await;
    create_post(&app, &owner.token, private, "private channel secret").await;

    let member = plain_user(&app, "authzmember3", "authzmember3@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    add_channel_member(&app, &owner.token, source, member.user_id).await;
    assert_eq!(
        1,
        channel_membership_rows(&app, source, member.user_id).await
    );

    let (status, body) = execute_v1(
        &app,
        &member.token,
        "/join ~authzthree-secret",
        source,
        Some(team),
    )
    .await;

    assert_eq!(200, status, "expected an ephemeral response, got {body}");
    assert_eq!(body["response_type"], "ephemeral");
    assert_eq!(
        body["text"], "Channel ~authzthree-secret not found",
        "private channels must answer like an unknown channel"
    );
    assert!(
        body["goto_location"].is_null(),
        "a failed /join must not redirect anywhere"
    );

    assert_eq!(
        0,
        channel_membership_rows(&app, private, member.user_id).await,
        "/join must not add the caller to a private channel"
    );

    // Private-channel content stays unreadable because channel authorization
    // reads channel_members directly.
    let posts = app
        .api_client
        .get(format!("{}/api/v1/channels/{private}/posts", app.address))
        .header("Authorization", format!("Bearer {}", member.token))
        .send()
        .await
        .expect("list posts request should be sent");
    assert_eq!(
        403,
        posts.status().as_u16(),
        "the private channel's posts must stay unreadable"
    );
}

#[tokio::test]
async fn team_member_can_join_public_channel_of_own_team() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner4", "authzowner4@example.com").await;
    let team = create_team(&app, &owner.token, "authzfour").await;
    let source = create_channel(&app, &owner.token, team, "authzfour-source", "public").await;
    let target = create_channel(&app, &owner.token, team, "authzfour-target", "public").await;

    let member = plain_user(&app, "authzmember4", "authzmember4@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    add_channel_member(&app, &owner.token, source, member.user_id).await;

    let (status, body) = execute_v1(
        &app,
        &member.token,
        "/join ~authzfour-target",
        source,
        Some(team),
    )
    .await;

    assert_eq!(200, status, "expected /join to succeed, got {body}");
    assert_eq!(body["response_type"], "ephemeral");
    assert_eq!(body["text"], "You have joined ~authzfour-target");
    assert_eq!(
        body["goto_location"],
        format!("/channels/{target}"),
        "a successful /join still redirects to the channel"
    );

    assert_eq!(
        1,
        channel_membership_rows(&app, target, member.user_id).await,
        "the caller must be added to the public channel"
    );
}

#[tokio::test]
async fn mismatched_team_id_is_rejected_without_membership_change() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner5", "authzowner5@example.com").await;
    let team_a = create_team(&app, &owner.token, "authzfive-a").await;
    let team_b = create_team(&app, &owner.token, "authzfive-b").await;
    let channel_a =
        create_channel(&app, &owner.token, team_a, "authzfive-a-general", "public").await;

    let member = plain_user(&app, "authzmember5", "authzmember5@example.com").await;
    add_team_member(&app, &owner.token, team_a, member.user_id).await;
    add_channel_member(&app, &owner.token, channel_a, member.user_id).await;

    let (status, body) = execute_v1(&app, &member.token, "/echo hi", channel_a, Some(team_b)).await;

    assert_eq!(
        422, status,
        "expected team/channel mismatch to be rejected, got {body}"
    );
    assert_eq!(body["error"]["code"], "VALIDATION_ERROR");
    assert_eq!(
        body["error"]["message"],
        "Validation error: Command team does not match the channel's team"
    );

    assert_eq!(
        1,
        channel_membership_rows(&app, channel_a, member.user_id).await,
        "the rejected command must not change membership"
    );
}

#[tokio::test]
async fn team_member_cannot_invoke_custom_command_registered_in_another_team() {
    let app = spawn_app().await;

    // Team A: the caller's team.
    let owner = team_owner(&app, "authzowner6", "authzowner6@example.com").await;
    let team_a = create_team(&app, &owner.token, "authzsix-a").await;
    let channel_a =
        create_channel(&app, &owner.token, team_a, "authzsix-a-general", "public").await;

    // Team B: owns the custom command, and a channel the caller cannot see.
    let other_owner = team_owner(&app, "authzowner6b", "authzowner6b@example.com").await;
    let team_b = create_team(&app, &other_owner.token, "authzsix-b").await;
    let channel_b = create_channel(
        &app,
        &other_owner.token,
        team_b,
        "authzsix-b-general",
        "public",
    )
    .await;
    create_custom_command(&app, &other_owner.token, team_b, "/secret-callback").await;

    let member = plain_user(&app, "authzmember6", "authzmember6@example.com").await;
    add_team_member(&app, &owner.token, team_a, member.user_id).await;
    add_channel_member(&app, &owner.token, channel_a, member.user_id).await;

    let (status, body) = execute_v1(
        &app,
        &member.token,
        "/secret-callback exfiltrate",
        channel_b,
        Some(team_b),
    )
    .await;

    // The custom-command branch returns 200 with an ephemeral result (or a
    // callback error), so a 403 proves authorization ran before dispatch and
    // the foreign callback was never invoked.
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);
    assert_ne!(
        body["text"], "Command URL is not valid or points to an internal address",
        "the foreign command callback must not be reached"
    );
}

#[tokio::test]
async fn channel_member_can_still_execute_echo() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner7", "authzowner7@example.com").await;
    let team = create_team(&app, &owner.token, "authzseven").await;
    let channel = create_channel(&app, &owner.token, team, "authzseven-general", "public").await;

    let member = plain_user(&app, "authzmember7", "authzmember7@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    add_channel_member(&app, &owner.token, channel, member.user_id).await;

    let (status, body) = execute_v1(&app, &member.token, "/echo hi", channel, Some(team)).await;

    assert_eq!(
        200, status,
        "a channel member must still execute /echo: {body}"
    );
    assert_eq!(body["text"], "Echo: hi");
}

#[tokio::test]
async fn unknown_channel_id_is_rejected_as_not_found() {
    let app = spawn_app().await;

    let outsider = plain_user(&app, "authzoutsider8", "authzoutsider8@example.com").await;

    let (status, body) = execute_v1(&app, &outsider.token, "/echo hi", Uuid::new_v4(), None).await;

    assert_eq!(
        404, status,
        "an unknown channel must be distinguishable from a forbidden one: {body}"
    );
    assert_eq!(body["error"]["code"], "NOT_FOUND");
    assert_eq!(body["error"]["message"], "Not found: Channel not found");
}

#[tokio::test]
async fn team_member_without_channel_membership_is_rejected() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner8", "authzowner8@example.com").await;
    let team = create_team(&app, &owner.token, "authzeight").await;
    let channel = create_channel(&app, &owner.token, team, "authzeight-general", "public").await;

    let member = plain_user(&app, "authzmember8", "authzmember8@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;

    let (status, body) = execute_v1(&app, &member.token, "/echo hi", channel, Some(team)).await;
    assert_forbidden(status, &body, NOT_CHANNEL_MEMBER);
}

#[tokio::test]
async fn dm_participant_without_team_membership_cannot_enter_the_team() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzdmowner", "authzdmowner@example.com").await;
    let team = create_team(&app, &owner.token, "authzdm").await;
    let target = create_channel(&app, &owner.token, team, "authzdm-target", "public").await;
    create_custom_command(&app, &owner.token, team, "/secret-dm").await;

    let outsider = plain_user(&app, "authzdmoutsider", "authzdmoutsider@example.com").await;
    let dm = create_dm(&app, &owner.token, owner.user_id, outsider.user_id).await;

    // The DM was filed under the owner's team; the outsider only holds the DM
    // channel membership.
    assert_eq!(
        1,
        channel_membership_rows(&app, dm, outsider.user_id).await,
        "the outsider must be a participant of the DM"
    );
    assert_eq!(
        0,
        team_membership_rows(&app, team, outsider.user_id).await,
        "the outsider must not gain team membership"
    );

    // /join derives the owner's team from the DM but the outsider is not a
    // team member, so the target is reported as unknown.
    let (status, body) = execute_v1(&app, &outsider.token, "/join ~authzdm-target", dm, None).await;
    assert_eq!(200, status, "expected an ephemeral reply, got {body}");
    assert_eq!(body["text"], "Channel ~authzdm-target not found");
    assert_eq!(
        0,
        channel_membership_rows(&app, target, outsider.user_id).await,
        "/join through a DM must not add a team channel membership"
    );

    // DMs themselves keep working for their participants.
    let (status, body) = execute_v1(&app, &outsider.token, "/echo hi", dm, None).await;
    assert_eq!(200, status, "DM commands must still work: {body}");
    assert_eq!(body["text"], "Echo: hi");

    // A custom command of the owner's team must not be reachable through the
    // DM: it answers exactly like a missing command and never calls back.
    let (status, body) = execute_v1(&app, &outsider.token, "/secret-dm leak", dm, None).await;
    assert_eq!(200, status, "expected an ephemeral reply, got {body}");
    assert_eq!(body["text"], "Command /secret-dm not found");
}

#[tokio::test]
async fn removed_team_member_with_stale_channel_membership_cannot_execute_commands() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner9", "authzowner9@example.com").await;
    let team = create_team(&app, &owner.token, "authznine").await;
    let old_channel = create_channel(&app, &owner.token, team, "authznine-old", "public").await;
    let join_target = create_channel(&app, &owner.token, team, "authznine-target", "public").await;

    let member = plain_user(&app, "authzmember9", "authzmember9@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    add_channel_member(&app, &owner.token, old_channel, member.user_id).await;

    // A DM participant keeps the channel row after the team removal, and the
    // Direct source is the only channel type that reaches the /join handler.
    let dm = create_dm(&app, &owner.token, owner.user_id, member.user_id).await;

    sqlx::query("DELETE FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team)
        .bind(member.user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to remove the team membership");

    assert_eq!(
        0,
        team_membership_rows(&app, team, member.user_id).await,
        "the team membership must be gone"
    );
    assert_eq!(
        1,
        channel_membership_rows(&app, old_channel, member.user_id).await,
        "the stale channel membership must survive the team removal"
    );
    assert_eq!(
        1,
        channel_membership_rows(&app, dm, member.user_id).await,
        "the DM membership must survive the team removal"
    );

    // From the stale team channel the entry point already rejects the caller.
    let (status, body) = execute_v1(
        &app,
        &member.token,
        "/join ~authznine-target",
        old_channel,
        Some(team),
    )
    .await;
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);
    assert_eq!(
        0,
        channel_membership_rows(&app, join_target, member.user_id).await,
        "a rejected /join must add no membership"
    );

    // From the DM the /join handler itself enforces the team floor and reports
    // the target as unknown without revealing the team.
    let (status, body) = execute_v1(&app, &member.token, "/join ~authznine-target", dm, None).await;
    assert_eq!(200, status, "expected an ephemeral reply, got {body}");
    assert_eq!(body["text"], "Channel ~authznine-target not found");
    assert_eq!(
        0,
        channel_membership_rows(&app, join_target, member.user_id).await,
        "/join with a removed team membership must add no channel membership"
    );

    // The stale channel membership is not enough to use the team channel.
    let (status, body) = execute_v1(&app, &member.token, "/echo hi", old_channel, Some(team)).await;
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);
}

#[tokio::test]
async fn outsider_call_is_rejected_and_creates_no_call_state() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner10", "authzowner10@example.com").await;
    let team = create_team(&app, &owner.token, "authzten").await;
    let channel = create_channel(&app, &owner.token, team, "authzten-call", "public").await;

    let outsider = plain_user(&app, "authzoutsider10", "authzoutsider10@example.com").await;

    let (status, body) = execute_v1(&app, &outsider.token, "/call", channel, Some(team)).await;
    assert_forbidden(status, &body, NOT_TEAM_MEMBER);

    assert!(
        app.state
            .call_state_manager
            .get_call_by_channel(&channel)
            .await
            .is_none(),
        "the rejected /call must not create call state"
    );
}

#[tokio::test]
async fn channel_member_call_starts_and_ends() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzowner11", "authzowner11@example.com").await;
    let team = create_team(&app, &owner.token, "authzeleven").await;
    let channel = create_channel(&app, &owner.token, team, "authzeleven-call", "public").await;

    let member = plain_user(&app, "authzmember11", "authzmember11@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    add_channel_member(&app, &owner.token, channel, member.user_id).await;

    let (status, body) = execute_v1(&app, &member.token, "/call", channel, Some(team)).await;
    assert_eq!(
        200, status,
        "a channel member must be able to start a call: {body}"
    );
    assert_eq!(body["text"], "Call started");
    assert!(
        app.state
            .call_state_manager
            .get_call_by_channel(&channel)
            .await
            .is_some(),
        "starting a call must create call state"
    );

    let (status, body) = execute_v1(&app, &member.token, "/call end", channel, Some(team)).await;
    assert_eq!(
        200, status,
        "a channel member must be able to end the call: {body}"
    );
    assert_eq!(body["text"], "Call ended");
    assert!(
        app.state
            .call_state_manager
            .get_call_by_channel(&channel)
            .await
            .is_none(),
        "ending a call must clear its state"
    );
}

#[tokio::test]
async fn team_id_on_dm_is_ignored() {
    let app = spawn_app().await;

    // The DM is filed under owner A's team; the caller belongs to team B only.
    let owner_a = team_owner(&app, "authzowner12a", "authzowner12a@example.com").await;
    let team_a = create_team(&app, &owner_a.token, "authztwelve-a").await;

    let owner_b = team_owner(&app, "authzowner12b", "authzowner12b@example.com").await;
    let team_b = create_team(&app, &owner_b.token, "authztwelve-b").await;

    let member = plain_user(&app, "authzmember12", "authzmember12@example.com").await;
    add_team_member(&app, &owner_b.token, team_b, member.user_id).await;
    let dm = create_dm(&app, &owner_a.token, owner_a.user_id, member.user_id).await;

    let dm_team: Uuid = sqlx::query_scalar("SELECT team_id FROM channels WHERE id = $1")
        .bind(dm)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to read the DM's team");
    assert_eq!(
        team_a, dm_team,
        "the DM should be filed under its creator's first team"
    );
    assert_ne!(
        team_b, dm_team,
        "the supplied team must differ from the DM's team"
    );
    assert_eq!(
        0,
        team_membership_rows(&app, team_a, member.user_id).await,
        "the caller must not belong to the DM's team"
    );

    let (status, body) = execute_v1(&app, &member.token, "/echo hi", dm, Some(team_b)).await;
    assert_eq!(
        200, status,
        "a team id that differs from the DM's team must be ignored: {body}"
    );
    assert_eq!(body["text"], "Echo: hi");
}

#[tokio::test]
async fn dm_participant_who_belongs_to_the_team_can_still_join() {
    let app = spawn_app().await;

    let owner = team_owner(&app, "authzdmjoinowner", "authzdmjoinowner@example.com").await;
    let team = create_team(&app, &owner.token, "authzdmjoin").await;
    let target = create_channel(&app, &owner.token, team, "authzdmjoin-target", "public").await;

    // Grant team membership through the API (the owner is a team admin).
    let member = plain_user(&app, "authzdmjoinmember", "authzdmjoinmember@example.com").await;
    add_team_member(&app, &owner.token, team, member.user_id).await;
    assert_eq!(
        1,
        team_membership_rows(&app, team, member.user_id).await,
        "the second user must be a team member"
    );

    let dm = create_dm(&app, &owner.token, owner.user_id, member.user_id).await;
    assert_eq!(
        1,
        channel_membership_rows(&app, dm, member.user_id).await,
        "the second user must be a participant of the DM"
    );
    assert_eq!(
        0,
        channel_membership_rows(&app, target, member.user_id).await,
        "the fixture must not add the target membership up front"
    );

    // A DM participant who does belong to the owner's team can still join the
    // team's public channel through /join.
    let (status, body) =
        execute_v1(&app, &member.token, "/join ~authzdmjoin-target", dm, None).await;
    assert_eq!(200, status, "expected /join to succeed, got {body}");
    assert_eq!(body["text"], "You have joined ~authzdmjoin-target");
    assert_eq!(
        1,
        channel_membership_rows(&app, target, member.user_id).await,
        "exactly one target membership row must exist"
    );
}
