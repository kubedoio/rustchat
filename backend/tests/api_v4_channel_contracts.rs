#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the `partial` channel overrides that still
//! return the Mattermost status-only success envelope.
//!
//! Each test asserts the response contract and the persisted effect, plus the
//! authorization rule that protects the route.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::json;
use uuid::Uuid;

mod common;

struct AuthSession {
    access: String,
    subject: Uuid,
}

struct Fixture {
    app: common::TestApp,
    team: Uuid,
    channel_a: Uuid,
    channel_b: Uuid,
    root: AuthSession,
    admin: AuthSession,
    member: AuthSession,
    target: AuthSession,
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    email: &str,
    role: &str,
) -> AuthSession {
    let user_data = json!({
        "username": username,
        "email": email,
        "password": "Password123!",
        "display_name": username,
        "org_id": org
    });

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&user_data)
        .send()
        .await
        .expect("failed to register user");

    let subject: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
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

    let login_res = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!"
        }))
        .send()
        .await
        .expect("failed to log in");

    assert_eq!(200, login_res.status().as_u16(), "login should succeed");
    let access = login_res
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .expect("login Token header should be valid ASCII")
        .to_string();

    AuthSession { access, subject }
}

async fn insert_channel(app: &common::TestApp, team: Uuid, name: &str, kind: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, $2, $3, $4::channel_type) RETURNING id",
    )
    .bind(team)
    .bind(name)
    .bind(name)
    .bind(kind)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert channel")
}

async fn add_team_member(app: &common::TestApp, team: Uuid, subject: Uuid) {
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team)
        .bind(subject)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");
}

async fn add_channel_member(
    app: &common::TestApp,
    channel: Uuid,
    subject: Uuid,
    role: &str,
    notify_props: serde_json::Value,
) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(channel)
    .bind(subject)
    .bind(role)
    .bind(notify_props)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn insert_post(app: &common::TestApp, channel: Uuid, author: Uuid, message: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO posts (channel_id, user_id, message) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(channel)
    .bind(author)
    .bind(message)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert post")
}

async fn insert_bookmark(app: &common::TestApp, channel: Uuid, owner: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channel_bookmarks (channel_id, owner_id, type, display_name, link_url, sort_order) \
         VALUES ($1, $2, 'link', $3, $4, 0) RETURNING id",
    )
    .bind(channel)
    .bind(owner)
    .bind(name)
    .bind(format!("https://example.invalid/{name}"))
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert bookmark")
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'contract-team', 'Contract Team', true)",
    )
    .bind(team)
    .bind(org)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let root = register_and_login(
        &app,
        org,
        "contractroot",
        "contractroot@example.com",
        "system_admin",
    )
    .await;
    let admin = register_and_login(
        &app,
        org,
        "contractadmin",
        "contractadmin@example.com",
        "member",
    )
    .await;
    let member = register_and_login(
        &app,
        org,
        "contractmember",
        "contractmember@example.com",
        "member",
    )
    .await;
    let target = register_and_login(
        &app,
        org,
        "contracttarget",
        "contracttarget@example.com",
        "member",
    )
    .await;

    for session in [&root, &admin, &member, &target] {
        add_team_member(&app, team, session.subject).await;
    }

    let channel_a = insert_channel(&app, team, "contract-public", "public").await;
    let channel_b = insert_channel(&app, team, "contract-private", "private").await;

    // `admin` is a channel administrator through `channel_members.role`; the
    // other two accounts stay plain members.
    add_channel_member(&app, channel_a, admin.subject, "channel_admin", json!({})).await;
    add_channel_member(&app, channel_a, member.subject, "member", json!({})).await;
    add_channel_member(&app, channel_b, admin.subject, "channel_admin", json!({})).await;
    add_channel_member(&app, channel_b, target.subject, "member", json!({})).await;

    Fixture {
        app,
        team,
        channel_a,
        channel_b,
        root,
        admin,
        member,
        target,
    }
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

#[tokio::test]
async fn delete_channel_contract() {
    let f = spawn_fixture().await;

    let malformed = f
        .app
        .api_client
        .delete(format!("{}/api/v4/channels/not-a-channel", f.app.address))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("malformed delete request failed");
    assert_eq!(400, malformed.status().as_u16());

    let missing = Uuid::new_v4();
    let unknown = f
        .app
        .api_client
        .delete(format!("{}/api/v4/channels/{}", f.app.address, missing))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("unknown delete request failed");
    assert_eq!(404, unknown.status().as_u16());

    let unknown_system = f
        .app
        .api_client
        .delete(format!("{}/api/v4/channels/{}", f.app.address, missing))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("unknown system-admin delete request failed");
    assert_eq!(404, unknown_system.status().as_u16());

    let forbidden = f
        .app
        .api_client
        .delete(format!("{}/api/v4/channels/{}", f.app.address, f.channel_a))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("member delete request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let still_active: bool =
        sqlx::query_scalar("SELECT deleted_at IS NULL FROM channels WHERE id = $1")
            .bind(f.channel_a)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read channel state");
    assert!(still_active);

    let response = f
        .app
        .api_client
        .delete(format!("{}/api/v4/channels/{}", f.app.address, f.channel_a))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("admin delete request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid delete body");
    assert_eq!(body["status"], "OK");

    let (archived, is_archived): (bool, bool) =
        sqlx::query_as("SELECT deleted_at IS NOT NULL, is_archived FROM channels WHERE id = $1")
            .bind(f.channel_a)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read archived channel");
    assert!(archived, "channel should be soft deleted");
    assert!(is_archived, "channel should be marked archived");
}

#[tokio::test]
async fn delete_channel_bookmark_contract() {
    let f = spawn_fixture().await;
    let bookmark =
        insert_bookmark(&f.app, f.channel_a, f.member.subject, "Contract bookmark").await;

    // A user outside the channel gets 403 and the bookmark stays active.
    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/bookmarks/{}",
            f.app.address, f.channel_a, bookmark
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("non-member bookmark delete failed");
    assert_eq!(403, forbidden.status().as_u16());

    let still_active: bool =
        sqlx::query_scalar("SELECT delete_at = 0 FROM channel_bookmarks WHERE id = $1")
            .bind(bookmark)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read bookmark state");
    assert!(still_active);

    // Any channel member may delete a bookmark, even one they do not own.
    add_channel_member(&f.app, f.channel_a, f.target.subject, "member", json!({})).await;
    let response = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/bookmarks/{}",
            f.app.address, f.channel_a, bookmark
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("channel member bookmark delete failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid bookmark body");
    assert_eq!(body["status"], "OK");

    let delete_at: i64 =
        sqlx::query_scalar("SELECT delete_at FROM channel_bookmarks WHERE id = $1")
            .bind(bookmark)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read bookmark delete_at");
    assert!(delete_at > 0, "bookmark row should be soft deleted");

    // A second delete no longer matches the active-bookmark filter, so the
    // handler reports the bookmark as missing.
    let second = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/bookmarks/{}",
            f.app.address, f.channel_a, bookmark
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("second bookmark delete failed");
    assert_eq!(404, second.status().as_u16());

    // A system admin may delete another user's bookmark without joining the
    // channel.
    let other = insert_bookmark(
        &f.app,
        f.channel_a,
        f.member.subject,
        "System admin bookmark",
    )
    .await;
    let system = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/bookmarks/{}",
            f.app.address, f.channel_a, other
        ))
        .header("Authorization", bearer(&f.root))
        .send()
        .await
        .expect("system-admin bookmark delete failed");
    assert_eq!(200, system.status().as_u16());
    let system_body: serde_json::Value = system.json().await.expect("invalid bookmark body");
    assert_eq!(system_body["status"], "OK");

    let system_delete_at: i64 =
        sqlx::query_scalar("SELECT delete_at FROM channel_bookmarks WHERE id = $1")
            .bind(other)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read system-admin bookmark delete_at");
    assert!(
        system_delete_at > 0,
        "system admin should soft-delete the row"
    );
}

#[tokio::test]
async fn leave_channel_contract() {
    let f = spawn_fixture().await;

    let listed_before = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/me/teams/{}/channels",
            f.app.address, f.team
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("channel listing failed");
    assert_eq!(200, listed_before.status().as_u16());
    let before_body: serde_json::Value =
        listed_before.json().await.expect("invalid channel listing");
    let before_ids = before_body
        .as_array()
        .expect("channel listing should be an array")
        .iter()
        .filter_map(|channel| channel["id"].as_str().map(str::to_string))
        .collect::<Vec<_>>();
    assert!(before_ids.contains(&encode_mm_id(f.channel_a)));

    let response = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/members/me",
            f.app.address, f.channel_a
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("leave channel request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid leave body");
    assert_eq!(body["status"], "OK");

    let membership: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(f.channel_a)
    .bind(f.member.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read membership");
    assert!(!membership, "leaving should delete the membership row");

    let listed_after = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/me/teams/{}/channels",
            f.app.address, f.team
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("channel listing failed");
    assert_eq!(200, listed_after.status().as_u16());
    let after_body: serde_json::Value = listed_after.json().await.expect("invalid channel listing");
    let after_ids = after_body
        .as_array()
        .expect("channel listing should be an array")
        .iter()
        .filter_map(|channel| channel["id"].as_str().map(str::to_string))
        .collect::<Vec<_>>();
    assert!(!after_ids.contains(&encode_mm_id(f.channel_a)));
}

#[tokio::test]
async fn remove_channel_member_contract() {
    let f = spawn_fixture().await;
    add_channel_member(&f.app, f.channel_a, f.target.subject, "member", json!({})).await;

    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/members/{}",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("plain member removal failed");
    assert_eq!(403, forbidden.status().as_u16());

    let still_member: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read membership");
    assert!(still_member);

    let response = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/members/{}",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("channel admin removal failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid removal body");
    assert_eq!(body["status"], "OK");

    let removed: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM channel_members WHERE channel_id = $1 AND user_id = $2)",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read membership");
    assert!(removed, "target membership should be removed");
}

#[tokio::test]
async fn mark_channel_read_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_a, f.target.subject, "unread message").await;
    let sequence: i64 = sqlx::query_scalar("SELECT seq FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read post sequence");

    sqlx::query(
        "UPDATE channel_members SET last_viewed_at = NULL, manually_unread = true \
         WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.member.subject)
    .execute(&f.app.db_pool)
    .await
    .expect("failed to reset read state");

    let forbidden = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/members/{}/read",
            f.app.address, f.channel_a, f.member.subject
        ))
        .header("Authorization", bearer(&f.admin))
        .send()
        .await
        .expect("foreign mark-read request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/members/{}/read",
            f.app.address, f.channel_a, f.member.subject
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("mark-read request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid mark-read body");
    assert_eq!(body["status"], "OK");

    let (viewed, manually_unread): (bool, bool) = sqlx::query_as(
        "SELECT last_viewed_at IS NOT NULL, manually_unread \
         FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.member.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read member read state");
    assert!(viewed, "last_viewed_at should be recorded");
    assert!(
        !manually_unread,
        "marking read should clear manually_unread"
    );

    let last_read: Option<i64> = sqlx::query_scalar(
        "SELECT last_read_message_id FROM channel_reads WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.member.subject)
    .fetch_optional(&f.app.db_pool)
    .await
    .expect("failed to read channel read cursor");
    assert_eq!(Some(sequence), last_read);
}

#[tokio::test]
async fn pin_post_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_b, f.target.subject, "pinnable post").await;

    // Path-channel member who is not a member of the post's real channel is
    // denied even though the path channel parses fine.
    let forbidden = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/pin",
            f.app.address, f.channel_a, post
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("cross-channel pin request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let pinned_after_denial: bool = sqlx::query_scalar("SELECT is_pinned FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read pin state");
    assert!(!pinned_after_denial);

    // A member of the post's real channel may pin it even when the path
    // channel differs, matching Mattermost's permission-by-post behavior.
    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/pin",
            f.app.address, f.channel_a, post
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("real-channel member pin request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid pin body");
    assert_eq!(body["status"], "OK");

    let pinned: bool = sqlx::query_scalar("SELECT is_pinned FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read pin state");
    assert!(pinned, "post should be pinned");

    let missing = Uuid::new_v4();
    let not_found = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/pin",
            f.app.address, f.channel_a, missing
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("missing post pin request failed");
    assert_eq!(404, not_found.status().as_u16());
}

#[tokio::test]
async fn unpin_post_contract() {
    let f = spawn_fixture().await;
    let post = insert_post(&f.app, f.channel_b, f.target.subject, "pinned post").await;
    sqlx::query("UPDATE posts SET is_pinned = true WHERE id = $1")
        .bind(post)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to seed pin state");

    let forbidden = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/unpin",
            f.app.address, f.channel_a, post
        ))
        .header("Authorization", bearer(&f.member))
        .send()
        .await
        .expect("cross-channel unpin request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let pinned_after_denial: bool = sqlx::query_scalar("SELECT is_pinned FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read pin state");
    assert!(pinned_after_denial);

    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/unpin",
            f.app.address, f.channel_a, post
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("real-channel member unpin request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid unpin body");
    assert_eq!(body["status"], "OK");

    let pinned: bool = sqlx::query_scalar("SELECT is_pinned FROM posts WHERE id = $1")
        .bind(post)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to read pin state");
    assert!(!pinned, "post should be unpinned");

    let missing = Uuid::new_v4();
    let not_found = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/unpin",
            f.app.address, f.channel_a, missing
        ))
        .header("Authorization", bearer(&f.target))
        .send()
        .await
        .expect("missing post unpin request failed");
    assert_eq!(404, not_found.status().as_u16());
}

#[tokio::test]
async fn update_notify_props_contract() {
    let f = spawn_fixture().await;
    add_channel_member(&f.app, f.channel_a, f.target.subject, "member", json!({})).await;

    let props = json!({"desktop": "mention", "mark_unread": "all"});
    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/notify_props",
            f.app.address, f.channel_a, f.member.subject
        ))
        .header("Authorization", bearer(&f.member))
        .json(&props)
        .send()
        .await
        .expect("self notify_props request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid notify body");
    assert_eq!(body["status"], "OK");

    let stored: serde_json::Value = sqlx::query_scalar(
        "SELECT notify_props FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.member.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read notify_props");
    assert_eq!(stored, props);

    // A plain member cannot change another member's notification props.
    let other_props = json!({"desktop": "none", "mark_unread": "mention"});
    let forbidden = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/notify_props",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.member))
        .json(&other_props)
        .send()
        .await
        .expect("foreign notify_props request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let target_props: serde_json::Value = sqlx::query_scalar(
        "SELECT notify_props FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read target notify_props");
    assert_eq!(target_props, json!({}));

    // A system admin may update another user's notification props.
    let admin_props = json!({"desktop": "all", "mark_unread": "all"});
    let system = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/notify_props",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.root))
        .json(&admin_props)
        .send()
        .await
        .expect("system-admin notify_props request failed");
    assert_eq!(200, system.status().as_u16());
    let system_body: serde_json::Value = system.json().await.expect("invalid notify body");
    assert_eq!(system_body["status"], "OK");

    let updated_props: serde_json::Value = sqlx::query_scalar(
        "SELECT notify_props FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read updated target notify_props");
    assert_eq!(updated_props, admin_props);
}

#[tokio::test]
async fn update_scheme_roles_contract() {
    let f = spawn_fixture().await;
    add_channel_member(&f.app, f.channel_a, f.target.subject, "member", json!({})).await;

    let forbidden = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/schemeRoles",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.member))
        .json(&json!({"scheme_admin": true, "scheme_user": true}))
        .send()
        .await
        .expect("plain member schemeRoles request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let unchanged: String = sqlx::query_scalar(
        "SELECT role FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read role");
    assert_eq!(unchanged, "member");

    let promote = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/schemeRoles",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.admin))
        .json(&json!({"scheme_admin": true, "scheme_user": true}))
        .send()
        .await
        .expect("promote schemeRoles request failed");
    assert_eq!(200, promote.status().as_u16());
    let promote_body: serde_json::Value = promote.json().await.expect("invalid schemeRoles body");
    assert_eq!(promote_body["status"], "OK");

    let promoted: String = sqlx::query_scalar(
        "SELECT role FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read promoted role");
    assert_eq!(promoted, "admin");

    let demote = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/channels/{}/members/{}/schemeRoles",
            f.app.address, f.channel_a, f.target.subject
        ))
        .header("Authorization", bearer(&f.admin))
        .json(&json!({"scheme_admin": false, "scheme_user": true}))
        .send()
        .await
        .expect("demote schemeRoles request failed");
    assert_eq!(200, demote.status().as_u16());

    let demoted: String = sqlx::query_scalar(
        "SELECT role FROM channel_members WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(f.channel_a)
    .bind(f.target.subject)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read demoted role");
    assert_eq!(demoted, "member");
}
