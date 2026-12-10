#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for group syncable unlinking:
//!
//! - `DELETE /api/v4/groups/{group_id}/channels/{channel_id}/link`
//! - `DELETE /api/v4/groups/{group_id}/teams/{team_id}/link`

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

struct AuthSession {
    access: String,
}

struct Fixture {
    app: common::TestApp,
    team: Uuid,
    channel: Uuid,
    root: AuthSession,
    member: AuthSession,
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    role: &str,
) -> AuthSession {
    let email = format!("{username}@example.com");
    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org
        }))
        .send()
        .await
        .expect("failed to register user");

    let subject: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("failed to look up registered user");
    if role != "member" {
        sqlx::query("UPDATE users SET role = $1 WHERE id = $2")
            .bind(role)
            .bind(subject)
            .execute(&app.db_pool)
            .await
            .expect("failed to set user role");
    }

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": "Password123!"}))
        .send()
        .await
        .expect("failed to log in");
    assert_eq!(200, login.status().as_u16(), "login should succeed");
    let access = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    AuthSession { access }
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Group Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'group-contract', 'Group Contract', true)",
    )
    .bind(team)
    .bind(org)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let channel = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) \
         VALUES ($1, $2, 'group-contract', 'Group Contract', 'public')",
    )
    .bind(channel)
    .bind(team)
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");

    let root = register_and_login(&app, org, "grouproot", "system_admin").await;
    let member = register_and_login(&app, org, "groupmember", "member").await;

    Fixture {
        app,
        team,
        channel,
        root,
        member,
    }
}

async fn insert_group(app: &common::TestApp, source: &str, label: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO groups (id, display_name, source, allow_reference) \
         VALUES ($1, $2, $3, true) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(label)
    .bind(source)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert group")
}

async fn link_syncable(app: &common::TestApp, group: Uuid, kind: &str, syncable: Uuid) {
    sqlx::query(
        "INSERT INTO group_syncables (group_id, syncable_type, syncable_id) \
         VALUES ($1, $2, $3)",
    )
    .bind(group)
    .bind(kind)
    .bind(syncable)
    .execute(&app.db_pool)
    .await
    .expect("failed to link group syncable");
}

async fn syncable_is_linked(
    app: &common::TestApp,
    group: Uuid,
    kind: &str,
    syncable: Uuid,
) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS( \
             SELECT 1 FROM group_syncables \
             WHERE group_id = $1 AND syncable_type = $2 AND syncable_id = $3 \
         )",
    )
    .bind(group)
    .bind(kind)
    .bind(syncable)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to read group syncable link")
}

async fn unlink(
    f: &Fixture,
    caller: &AuthSession,
    group: Uuid,
    kind: &str,
    syncable: Uuid,
) -> reqwest::Response {
    f.app
        .api_client
        .delete(format!(
            "{}/api/v4/groups/{}/{}/{}/link",
            f.app.address,
            encode_mm_id(group),
            if kind == "channel" {
                "channels"
            } else {
                "teams"
            },
            encode_mm_id(syncable)
        ))
        .header("Authorization", bearer(caller))
        .send()
        .await
        .expect("group unlink failed")
}

async fn assert_unlink_contract(f: &Fixture, kind: &str, syncable: Uuid) {
    // Only LDAP/plugin groups are syncable, mirroring Mattermost constraints.
    let group = insert_group(&f.app, "ldap", &format!("{kind}-link")).await;
    link_syncable(&f.app, group, kind, syncable).await;
    assert!(syncable_is_linked(&f.app, group, kind, syncable).await);

    // A plain member is neither a channel nor a team admin, so unlink is 403.
    let forbidden = unlink(f, &f.member, group, kind, syncable).await;
    assert_eq!(403, forbidden.status().as_u16());
    assert!(syncable_is_linked(&f.app, group, kind, syncable).await);

    // A system admin unlinks it and gets the status-only envelope.
    let unlinked = unlink(f, &f.root, group, kind, syncable).await;
    assert_eq!(200, unlinked.status().as_u16());
    assert_eq!(
        unlinked.json::<Value>().await.expect("invalid body"),
        json!({"status": "OK"})
    );
    assert!(!syncable_is_linked(&f.app, group, kind, syncable).await);

    // A second unlink has no live link row and is a 404.
    let again = unlink(f, &f.root, group, kind, syncable).await;
    assert_eq!(404, again.status().as_u16());

    // A missing group is 404.
    let unknown = unlink(f, &f.root, Uuid::new_v4(), kind, syncable).await;
    assert_eq!(404, unknown.status().as_u16());
}

#[tokio::test]
async fn unlink_group_channel_contract() {
    let f = spawn_fixture().await;
    assert_unlink_contract(&f, "channel", f.channel).await;
}

#[tokio::test]
async fn unlink_group_team_contract() {
    let f = spawn_fixture().await;
    assert_unlink_contract(&f, "team", f.team).await;
}
