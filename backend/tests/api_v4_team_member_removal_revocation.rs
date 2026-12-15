//! Removing a user from a team must also revoke their channel access.
//!
//! `channel_members` is the authorization source for channel reads, posts,
//! search, reactions, reminders, and channel-scoped integrations. All removal
//! paths therefore have to delete the team's channel memberships in the same
//! transaction as `team_members`, while leaving direct/group channel
//! memberships and post history untouched.

#![allow(clippy::needless_borrows_for_generic_args)]

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct Session {
    token: String,
    account_id: Uuid,
}

struct Fixture {
    app: TestApp,
    org: Uuid,
    team: Uuid,
    channel: Uuid,
    admin: Session,
    alice: Session,
    bob: Session,
}

fn bearer(session: &Session) -> String {
    format!("Bearer {}", session.token)
}

async fn register_and_login(app: &TestApp, org: Uuid, label: &str, role: &str) -> Session {
    let suffix = Uuid::new_v4().simple();
    let username = format!("{label}{suffix}");
    let email = format!("{username}@example.test");
    let password = format!("Pass-{suffix}!");

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": label,
            "org_id": org,
        }))
        .send()
        .await
        .expect("failed to register user");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "registration should succeed"
    );

    let account_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("registered user should exist");

    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(account_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to set user role");
    }

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(StatusCode::OK, login.status(), "login should succeed");
    let token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("Token header should be valid ASCII")
        .to_string();

    Session { token, account_id }
}

async fn add_team_member(app: &TestApp, team: Uuid, user: Uuid, role: &str) {
    sqlx::query(
        "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, $3) \
         ON CONFLICT (team_id, user_id) DO UPDATE SET role = EXCLUDED.role",
    )
    .bind(team)
    .bind(user)
    .bind(role)
    .execute(&app.db_pool)
    .await
    .expect("failed to add team member");
}

async fn add_channel_member(app: &TestApp, channel: Uuid, user: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, 'member', '{}'::jsonb) ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .bind(user)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind(format!("Team Removal Revocation Org {org}"))
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team)
    .bind(org)
    .bind(format!("team-removal-{team}"))
    .bind("Team Removal")
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let channel = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, $3, $4, 'public')",
    )
    .bind(channel)
    .bind(team)
    .bind(format!("channel-removal-{channel}"))
    .bind("Channel Removal")
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");

    let admin = register_and_login(&app, org, "removal-admin-", "system_admin").await;
    let alice = register_and_login(&app, org, "removal-alice-", "member").await;
    let bob = register_and_login(&app, org, "removal-bob-", "member").await;

    for user in [alice.account_id, bob.account_id] {
        add_team_member(&app, team, user, "member").await;
        add_channel_member(&app, channel, user).await;
    }

    Fixture {
        app,
        org,
        team,
        channel,
        admin,
        alice,
        bob,
    }
}

async fn channel_membership_rows(app: &TestApp, channel: Uuid, user: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(channel)
    .bind(user)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to count channel memberships")
}

async fn team_membership_rows(app: &TestApp, team: Uuid, user: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM team_members WHERE team_id = $1 AND user_id = $2")
        .bind(team)
        .bind(user)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to count team memberships")
}

async fn create_other_team_with_channel(app: &TestApp, org: Uuid, user: Uuid) -> (Uuid, Uuid) {
    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name) VALUES ($1, $2, $3, 'Other Team')",
    )
    .bind(team)
    .bind(org)
    .bind(format!("other-team-{team}"))
    .execute(&app.db_pool)
    .await
    .expect("failed to create unrelated team");
    add_team_member(app, team, user, "member").await;

    let channel = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, $3, 'Other Channel', 'public')",
    )
    .bind(channel)
    .bind(team)
    .bind(format!("other-channel-{channel}"))
    .execute(&app.db_pool)
    .await
    .expect("failed to create unrelated channel");
    add_channel_member(app, channel, user).await;

    (team, channel)
}

async fn remove_v4(app: &TestApp, caller: &Session, team: Uuid, target: Uuid) -> StatusCode {
    app.api_client
        .delete(format!(
            "{}/api/v4/teams/{}/members/{}",
            app.address,
            encode_mm_id(team),
            encode_mm_id(target)
        ))
        .header("Authorization", bearer(caller))
        .send()
        .await
        .expect("v4 team member removal failed")
        .status()
}

async fn create_direct_channel(app: &TestApp, caller: &Session, other: Uuid) -> Uuid {
    let response = app
        .api_client
        .post(format!("{}/api/v4/channels/direct", app.address))
        .header("Authorization", bearer(caller))
        .json(&json!([caller.account_id.to_string(), other.to_string(),]))
        .send()
        .await
        .expect("direct channel creation failed");
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response
        .json()
        .await
        .expect("invalid direct channel response");
    body["id"]
        .as_str()
        .and_then(parse_mm_or_uuid)
        .expect("direct channel id should be decodable")
}

/// Both the channel read endpoint and its posts endpoint must deny a removed
/// team member. They authorize directly against `channel_members`; the fixture
/// does not assume which status the deny maps to until it has observed one.
async fn assert_channel_access_revoked(fixture: &Fixture, user: &Session) {
    let channels = fixture
        .app
        .api_client
        .get(format!(
            "{}/api/v4/teams/{}/channels",
            fixture.app.address,
            encode_mm_id(fixture.team)
        ))
        .header("Authorization", bearer(user))
        .send()
        .await
        .expect("team channel list failed");
    assert_eq!(StatusCode::OK, channels.status());
    let listed: Value = channels.json().await.expect("invalid channel list");
    let listed_ids: Vec<&str> = listed
        .as_array()
        .expect("channel list should be an array")
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect();
    let removed_id = encode_mm_id(fixture.channel);
    assert!(
        !listed_ids.contains(&removed_id.as_str()),
        "the removed team member must not list the team channel: {listed}"
    );

    let channel = fixture
        .app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}",
            fixture.app.address,
            encode_mm_id(fixture.channel)
        ))
        .header("Authorization", bearer(user))
        .send()
        .await
        .expect("channel read failed");
    assert_eq!(
        StatusCode::FORBIDDEN,
        channel.status(),
        "channel reads authorize against channel_members"
    );

    let posts = fixture
        .app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}/posts",
            fixture.app.address,
            encode_mm_id(fixture.channel)
        ))
        .header("Authorization", bearer(user))
        .send()
        .await
        .expect("channel posts read failed");
    assert_eq!(
        StatusCode::FORBIDDEN,
        posts.status(),
        "post reads authorize against channel_members"
    );
}

#[tokio::test]
async fn v4_team_removal_deletes_channel_memberships() {
    let f = spawn_fixture().await;

    let status = remove_v4(&f.app, &f.admin, f.team, f.bob.account_id).await;
    assert_eq!(StatusCode::OK, status);

    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, f.bob.account_id).await
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );
    assert_eq!(
        1,
        channel_membership_rows(&f.app, f.channel, f.alice.account_id).await,
        "other members keep their channel access"
    );

    assert_channel_access_revoked(&f, &f.bob).await;

    // The remaining team member sees that the target is no longer a member.
    let member = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/teams/{}/members/{}",
            f.app.address,
            encode_mm_id(f.team),
            encode_mm_id(f.bob.account_id)
        ))
        .header("Authorization", bearer(&f.alice))
        .send()
        .await
        .expect("team member lookup failed");
    assert_eq!(StatusCode::NOT_FOUND, member.status());
}

#[tokio::test]
async fn v1_team_removal_deletes_channel_memberships() {
    let f = spawn_fixture().await;
    add_team_member(&f.app, f.team, f.alice.account_id, "admin").await;

    let response = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v1/teams/{}/members/{}",
            f.app.address, f.team, f.bob.account_id
        ))
        .header("Authorization", bearer(&f.alice))
        .send()
        .await
        .expect("v1 team member removal failed");
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, f.bob.account_id).await
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );

    assert_channel_access_revoked(&f, &f.bob).await;
}

#[tokio::test]
async fn v1_leave_team_deletes_channel_memberships() {
    let f = spawn_fixture().await;

    let response = f
        .app
        .api_client
        .post(format!("{}/api/v1/teams/{}/leave", f.app.address, f.team))
        .header("Authorization", bearer(&f.bob))
        .send()
        .await
        .expect("v1 leave team failed");
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response.json().await.expect("invalid leave response");
    assert_eq!(body["status"], "left");

    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, f.bob.account_id).await
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );

    assert_channel_access_revoked(&f, &f.bob).await;
}

#[tokio::test]
async fn admin_team_removal_deletes_channel_memberships() {
    let f = spawn_fixture().await;

    let response = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v1/admin/teams/{}/members/{}",
            f.app.address, f.team, f.bob.account_id
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("admin team member removal failed");
    assert_eq!(StatusCode::OK, response.status());
    let body: Value = response
        .json()
        .await
        .expect("invalid admin removal response");
    assert_eq!(body["status"], "removed");

    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, f.bob.account_id).await
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );

    assert_channel_access_revoked(&f, &f.bob).await;
}

/// Direct channels are user-scoped even though this schema records the
/// creator's first team in `channels.team_id`; removing the user from that team
/// must not delete the DM membership or close the DM.
#[tokio::test]
async fn direct_channel_membership_survives_team_removal() {
    let f = spawn_fixture().await;
    let direct = create_direct_channel(&f.app, &f.alice, f.bob.account_id).await;

    let recorded_team: Option<Uuid> =
        sqlx::query_scalar("SELECT team_id FROM channels WHERE id = $1")
            .bind(direct)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read direct channel team");
    assert_eq!(
        Some(f.team),
        recorded_team,
        "the fixture DM is anchored to the removal team"
    );

    let status = remove_v4(&f.app, &f.admin, f.team, f.bob.account_id).await;
    assert_eq!(StatusCode::OK, status);

    assert_eq!(
        1,
        channel_membership_rows(&f.app, direct, f.alice.account_id).await,
        "the other DM participant keeps the channel"
    );
    assert_eq!(
        1,
        channel_membership_rows(&f.app, direct, f.bob.account_id).await,
        "team removal must not delete direct channel membership"
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );

    let read = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}",
            f.app.address,
            encode_mm_id(direct)
        ))
        .header("Authorization", bearer(&f.bob))
        .send()
        .await
        .expect("direct channel read failed");
    assert_eq!(
        StatusCode::OK,
        read.status(),
        "the removed team member must still read the DM"
    );
}

#[tokio::test]
async fn removing_a_non_member_is_idempotent() {
    let f = spawn_fixture().await;
    let (_, unrelated_channel) =
        create_other_team_with_channel(&f.app, f.org, f.bob.account_id).await;

    assert_eq!(
        StatusCode::OK,
        remove_v4(&f.app, &f.admin, f.team, f.bob.account_id).await
    );
    assert_eq!(
        StatusCode::OK,
        remove_v4(&f.app, &f.admin, f.team, f.bob.account_id).await,
        "removing the same absent member twice must stay a no-op success"
    );
    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, f.bob.account_id).await
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, f.bob.account_id).await
    );
    assert_eq!(
        1,
        channel_membership_rows(&f.app, unrelated_channel, f.bob.account_id).await,
        "an unrelated team's channel membership must survive"
    );

    let outsider = register_and_login(&f.app, f.org, "removal-outsider-", "member").await;
    assert_eq!(
        StatusCode::OK,
        remove_v4(&f.app, &f.admin, f.team, outsider.account_id).await,
        "removing a user who was never in the team must succeed"
    );
    assert_eq!(
        0,
        team_membership_rows(&f.app, f.team, outsider.account_id).await
    );
    assert_eq!(
        0,
        channel_membership_rows(&f.app, f.channel, outsider.account_id).await
    );
}

#[tokio::test]
async fn outsider_cannot_remove_team_member() {
    let f = spawn_fixture().await;

    let status = remove_v4(&f.app, &f.bob, f.team, f.alice.account_id).await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "a plain team member cannot remove another member"
    );
    assert_eq!(
        1,
        channel_membership_rows(&f.app, f.channel, f.alice.account_id).await,
        "the denied removal must not delete channel membership"
    );
    assert_eq!(
        1,
        team_membership_rows(&f.app, f.team, f.alice.account_id).await,
        "the denied removal must not delete team membership"
    );
}
