#![allow(clippy::needless_borrows_for_generic_args)]
//! Regression tests for group-sync team revocation (#553):
//!
//! Removing a team membership via group-sync cleanup must also revoke the
//! user's public/private channel memberships in that team, while direct/group
//! channel memberships anchored to the team survive.

use crate::common::{spawn_app, TestApp};
use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::json;
use uuid::Uuid;

mod common;

struct Session {
    access: String,
    id: Uuid,
}

struct Fixture {
    app: TestApp,
    org_id: Uuid,
    admin: Session,
    member: Session,
}

async fn register_user(app: &TestApp, org_id: Uuid, prefix: &str, role: &str) -> Session {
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
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request should complete");
    assert_eq!(StatusCode::OK, response.status());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("registered user should exist");
    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(id)
            .execute(&app.db_pool)
            .await
            .expect("user role update should succeed");
    }

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("login request should complete");
    assert_eq!(StatusCode::OK, login.status());
    let access = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("Token header should be ASCII")
        .to_string();

    Session { access, id }
}

fn bearer(session: &Session) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Group Sync Revocation Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("organization insert should succeed");

    let admin = register_user(&app, org_id, "gsadmin", "system_admin").await;
    let member = register_user(&app, org_id, "gsmember", "member").await;

    Fixture {
        app,
        org_id,
        admin,
        member,
    }
}

async fn insert_team(f: &Fixture) -> Uuid {
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(f.org_id)
    .bind(format!("team-{}", Uuid::new_v4().simple()))
    .bind("Group Sync Team")
    .execute(&f.app.db_pool)
    .await
    .expect("team insert should succeed");
    team_id
}

async fn insert_channel(f: &Fixture, team_id: Uuid, channel_type: &str) -> Uuid {
    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, $3, $4, $5::channel_type)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("ch-{}", Uuid::new_v4().simple()))
    .bind("Group Sync Channel")
    .bind(channel_type)
    .execute(&f.app.db_pool)
    .await
    .expect("channel insert should succeed");
    channel_id
}

async fn insert_group_member_syncable(f: &Fixture, syncable_kind: &str, syncable_id: Uuid) -> Uuid {
    let group_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO groups (id, name, display_name, source, allow_reference, deleted_at) \
         VALUES ($1, $2, $3, 'ldap', true, NOW())",
    )
    .bind(group_id)
    .bind(format!("group-{}", Uuid::new_v4().simple()))
    .bind("Group Sync Revocation Group")
    .execute(&f.app.db_pool)
    .await
    .expect("group insert should succeed");

    sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2)")
        .bind(group_id)
        .bind(f.member.id)
        .execute(&f.app.db_pool)
        .await
        .expect("group member insert should succeed");

    sqlx::query(
        "INSERT INTO group_syncables (group_id, syncable_type, syncable_id, auto_add, scheme_admin) \
         VALUES ($1, $2, $3, true, false)",
    )
    .bind(group_id)
    .bind(syncable_kind)
    .bind(syncable_id)
    .execute(&f.app.db_pool)
    .await
    .expect("group syncable insert should succeed");

    group_id
}

async fn restore_group_and_reconcile(f: &Fixture, group_id: Uuid) {
    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/groups/{}/restore",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("group restore request should complete");
    assert_eq!(StatusCode::OK, response.status());
}

async fn insert_channel_member(f: &Fixture, channel_id: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel_id)
    .bind(f.member.id)
    .execute(&f.app.db_pool)
    .await
    .expect("channel member insert should succeed");
}

async fn team_member_exists(app: &TestApp, team_id: Uuid, member_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM team_members WHERE team_id = $1 AND user_id = $2)",
    )
    .bind(team_id)
    .bind(member_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("team member lookup should succeed")
}

async fn channel_member_exists(app: &TestApp, channel_id: Uuid, member_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(channel_id)
    .bind(member_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("channel member lookup should succeed")
}

async fn tracked_rows_exist(
    app: &TestApp,
    group_id: Uuid,
    syncable_kind: &str,
    syncable_id: Uuid,
) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM group_syncable_memberships \
         WHERE group_id = $1 AND syncable_type = $2 AND syncable_id = $3)",
    )
    .bind(group_id)
    .bind(syncable_kind)
    .bind(syncable_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("tracking row lookup should succeed")
}

async fn tracked_team_rows_exist(
    app: &TestApp,
    group_id: Uuid,
    syncable_kind: &str,
    syncable_id: Uuid,
) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM group_syncable_memberships \
         WHERE group_id = $1 AND syncable_type = $2 AND syncable_id = $3 \
           AND target_type = 'team')",
    )
    .bind(group_id)
    .bind(syncable_kind)
    .bind(syncable_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("team tracking row lookup should succeed")
}

async fn get_channel_status(f: &Fixture, channel_id: Uuid) -> StatusCode {
    f.app
        .api_client
        .get(format!(
            "{}/api/v4/channels/{}",
            f.app.address,
            encode_mm_id(channel_id)
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("channel fetch request should complete")
        .status()
}

#[tokio::test]
async fn unlink_team_syncable_revokes_team_channel_memberships_but_keeps_dms() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let public_channel = insert_channel(&f, team_id, "public").await;
    let private_channel = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_dm_channel = insert_channel(&f, team_id, "group").await;
    let group_id = insert_group_member_syncable(&f, "team", team_id).await;

    restore_group_and_reconcile(&f, group_id).await;

    assert!(team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(tracked_rows_exist(&f.app, group_id, "team", team_id).await);

    insert_channel_member(&f, public_channel).await;
    insert_channel_member(&f, private_channel).await;
    insert_channel_member(&f, dm_channel).await;
    insert_channel_member(&f, group_dm_channel).await;
    assert_eq!(StatusCode::OK, get_channel_status(&f, public_channel).await);
    assert_eq!(StatusCode::OK, get_channel_status(&f, dm_channel).await);
    assert_eq!(
        StatusCode::OK,
        get_channel_status(&f, group_dm_channel).await
    );

    let unlink = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}/teams/{}/link",
            f.app.address,
            encode_mm_id(group_id),
            encode_mm_id(team_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("unlink request should complete");
    assert_eq!(StatusCode::OK, unlink.status());

    assert!(!team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(!tracked_rows_exist(&f.app, group_id, "team", team_id).await);
    assert!(!channel_member_exists(&f.app, public_channel, f.member.id).await);
    assert!(!channel_member_exists(&f.app, private_channel, f.member.id).await);
    assert!(channel_member_exists(&f.app, dm_channel, f.member.id).await);
    assert!(channel_member_exists(&f.app, group_dm_channel, f.member.id).await);
    assert_eq!(
        StatusCode::FORBIDDEN,
        get_channel_status(&f, public_channel).await
    );
    assert_eq!(StatusCode::OK, get_channel_status(&f, dm_channel).await);
    assert_eq!(
        StatusCode::OK,
        get_channel_status(&f, group_dm_channel).await
    );
}

#[tokio::test]
async fn reconcile_revocation_removes_team_channel_memberships_but_keeps_dms() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let public_channel = insert_channel(&f, team_id, "public").await;
    let private_channel = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_dm_channel = insert_channel(&f, team_id, "group").await;
    let group_id = insert_group_member_syncable(&f, "team", team_id).await;

    restore_group_and_reconcile(&f, group_id).await;

    assert!(team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(tracked_rows_exist(&f.app, group_id, "team", team_id).await);

    insert_channel_member(&f, public_channel).await;
    insert_channel_member(&f, private_channel).await;
    insert_channel_member(&f, dm_channel).await;
    insert_channel_member(&f, group_dm_channel).await;

    let remove = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}/members",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .json(&json!({"user_ids": [encode_mm_id(f.member.id)]}))
        .send()
        .await
        .expect("group member removal request should complete");
    assert_eq!(StatusCode::OK, remove.status());

    // The delete route spawns reconciliation asynchronously; restoring the
    // live group runs reconcile_group_syncables synchronously so the
    // cleanup assertions below are deterministic.
    restore_group_and_reconcile(&f, group_id).await;

    assert!(!team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(!tracked_rows_exist(&f.app, group_id, "team", team_id).await);
    assert!(!channel_member_exists(&f.app, public_channel, f.member.id).await);
    assert!(!channel_member_exists(&f.app, private_channel, f.member.id).await);
    assert!(channel_member_exists(&f.app, dm_channel, f.member.id).await);
    assert!(channel_member_exists(&f.app, group_dm_channel, f.member.id).await);
    assert_eq!(
        StatusCode::FORBIDDEN,
        get_channel_status(&f, public_channel).await
    );
    assert_eq!(StatusCode::OK, get_channel_status(&f, dm_channel).await);
    assert_eq!(
        StatusCode::OK,
        get_channel_status(&f, group_dm_channel).await
    );
}

#[tokio::test]
async fn soft_delete_group_revokes_team_channel_memberships_but_keeps_dms() {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let public_channel = insert_channel(&f, team_id, "public").await;
    let private_channel = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_id = insert_group_member_syncable(&f, "team", team_id).await;

    restore_group_and_reconcile(&f, group_id).await;

    assert!(team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(tracked_rows_exist(&f.app, group_id, "team", team_id).await);

    insert_channel_member(&f, public_channel).await;
    insert_channel_member(&f, private_channel).await;
    insert_channel_member(&f, dm_channel).await;

    let delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}",
            f.app.address,
            encode_mm_id(group_id)
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("group delete request should complete");
    assert_eq!(StatusCode::OK, delete.status());

    assert!(!team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(!tracked_rows_exist(&f.app, group_id, "team", team_id).await);
    assert!(!channel_member_exists(&f.app, public_channel, f.member.id).await);
    assert!(!channel_member_exists(&f.app, private_channel, f.member.id).await);
    assert!(channel_member_exists(&f.app, dm_channel, f.member.id).await);
    assert_eq!(
        StatusCode::FORBIDDEN,
        get_channel_status(&f, public_channel).await
    );
    assert_eq!(StatusCode::OK, get_channel_status(&f, dm_channel).await);
}

#[tokio::test]
async fn purge_channel_syncables_revokes_team_membership_and_other_channel_memberships_but_keeps_dms(
) {
    let f = spawn_fixture().await;
    let team_id = insert_team(&f).await;
    let synced_channel = insert_channel(&f, team_id, "public").await;
    let other_public = insert_channel(&f, team_id, "public").await;
    let other_private = insert_channel(&f, team_id, "private").await;
    let dm_channel = insert_channel(&f, team_id, "direct").await;
    let group_id = insert_group_member_syncable(&f, "channel", synced_channel).await;

    restore_group_and_reconcile(&f, group_id).await;

    assert!(team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(channel_member_exists(&f.app, synced_channel, f.member.id).await);
    assert!(tracked_rows_exist(&f.app, group_id, "channel", synced_channel).await);
    assert!(tracked_team_rows_exist(&f.app, group_id, "channel", synced_channel).await);

    insert_channel_member(&f, other_public).await;
    insert_channel_member(&f, other_private).await;
    insert_channel_member(&f, dm_channel).await;

    let delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v1/admin/channels/{}",
            f.app.address, synced_channel
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("admin channel delete request should complete");
    assert_eq!(StatusCode::OK, delete.status());

    let synced_channel_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM channels WHERE id = $1)")
            .bind(synced_channel)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("channel lookup should succeed");
    assert!(!synced_channel_exists);

    let link_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM group_syncables \
         WHERE syncable_type = 'channel' AND syncable_id = $1)",
    )
    .bind(synced_channel)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("syncable link lookup should succeed");
    assert!(!link_exists);

    assert!(!tracked_rows_exist(&f.app, group_id, "channel", synced_channel).await);
    assert!(!team_member_exists(&f.app, team_id, f.member.id).await);
    assert!(!channel_member_exists(&f.app, other_public, f.member.id).await);
    assert!(!channel_member_exists(&f.app, other_private, f.member.id).await);
    assert!(channel_member_exists(&f.app, dm_channel, f.member.id).await);
    assert_eq!(
        StatusCode::FORBIDDEN,
        get_channel_status(&f, other_public).await
    );
    assert_eq!(StatusCode::OK, get_channel_status(&f, dm_channel).await);
}
