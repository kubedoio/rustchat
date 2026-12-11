#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the `partial` threads, sidebar-category and
//! typing overrides that still return the Mattermost status-only success
//! envelope.
//!
//! Each test asserts the response contract, the persisted effect and the
//! authorization rule that protects the route.

use crate::common::spawn_app;
use chrono::{DateTime, Duration, Utc};
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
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
    channel: Uuid,
    owner: AuthSession,
    peer: AuthSession,
    outsider: AuthSession,
}

async fn register_and_login(
    app: &common::TestApp,
    org: Uuid,
    username: &str,
    email: &str,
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

async fn insert_team(app: &common::TestApp, org: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'contract-thread-team', 'Contract Thread Team', true) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(org)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to create team")
}

async fn insert_channel(app: &common::TestApp, team: Uuid) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, 'contract-thread-channel', 'Contract Thread Channel', 'public'::channel_type) \
         RETURNING id",
    )
    .bind(team)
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

async fn add_channel_member(app: &common::TestApp, channel: Uuid, subject: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, 'member', '{}')",
    )
    .bind(channel)
    .bind(subject)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn insert_post(
    app: &common::TestApp,
    channel: Uuid,
    author: Uuid,
    message: &str,
    root: Option<Uuid>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO posts (channel_id, user_id, message, root_post_id) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(channel)
    .bind(author)
    .bind(message)
    .bind(root)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert post")
}

async fn set_thread_state(
    app: &common::TestApp,
    user: Uuid,
    post: Uuid,
    unread_replies: i32,
    mentions: i32,
) {
    sqlx::query(
        "INSERT INTO thread_memberships \
             (user_id, post_id, following, last_read_at, mention_count, unread_replies_count) \
         VALUES ($1, $2, true, NOW() - INTERVAL '1 hour', $3, $4) \
         ON CONFLICT (user_id, post_id) DO UPDATE SET \
             following = true, \
             last_read_at = NOW() - INTERVAL '1 hour', \
             mention_count = EXCLUDED.mention_count, \
             unread_replies_count = EXCLUDED.unread_replies_count",
    )
    .bind(user)
    .bind(post)
    .bind(mentions)
    .bind(unread_replies)
    .execute(&app.db_pool)
    .await
    .expect("failed to seed thread membership");
}

async fn thread_state(
    app: &common::TestApp,
    user: Uuid,
    post: Uuid,
) -> (i32, i32, Option<DateTime<Utc>>) {
    sqlx::query_as(
        "SELECT unread_replies_count, mention_count, last_read_at \
         FROM thread_memberships WHERE user_id = $1 AND post_id = $2",
    )
    .bind(user)
    .bind(post)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to read thread membership")
}

async fn thread_membership_exists(app: &common::TestApp, user: Uuid, post: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS(
             SELECT 1 FROM thread_memberships WHERE user_id = $1 AND post_id = $2
         )",
    )
    .bind(user)
    .bind(post)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to check thread membership")
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Thread Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = insert_team(&app, org).await;
    let channel = insert_channel(&app, team).await;

    let owner = register_and_login(
        &app,
        org,
        "threadcontractowner",
        "threadcontractowner@example.com",
    )
    .await;
    let peer = register_and_login(
        &app,
        org,
        "threadcontractpeer",
        "threadcontractpeer@example.com",
    )
    .await;
    // `outsider` belongs to neither the team nor the channel.
    let outsider = register_and_login(
        &app,
        org,
        "threadcontractoutsider",
        "threadcontractoutsider@example.com",
    )
    .await;

    for session in [&owner, &peer] {
        add_team_member(&app, team, session.subject).await;
        add_channel_member(&app, channel, session.subject).await;
    }

    Fixture {
        app,
        team,
        channel,
        owner,
        peer,
        outsider,
    }
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

#[tokio::test]
async fn mark_all_threads_read_contract() {
    let f = spawn_fixture().await;

    let root = insert_post(&f.app, f.channel, f.peer.subject, "Thread root", None).await;
    insert_post(
        &f.app,
        f.channel,
        f.peer.subject,
        "Thread reply",
        Some(root),
    )
    .await;

    set_thread_state(&f.app, f.owner.subject, root, 2, 1).await;
    set_thread_state(&f.app, f.peer.subject, root, 3, 2).await;

    // A non-member cannot mark their own team threads read.
    let outsider_self = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            f.app.address, f.outsider.subject, f.team
        ))
        .header("Authorization", bearer(&f.outsider))
        .send()
        .await
        .expect("outsider self request failed");
    assert_eq!(403, outsider_self.status().as_u16());

    // A non-member cannot mark another user's team threads read either.
    let outsider_other = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            f.app.address, f.owner.subject, f.team
        ))
        .header("Authorization", bearer(&f.outsider))
        .send()
        .await
        .expect("outsider other request failed");
    assert_eq!(403, outsider_other.status().as_u16());

    // The failed attempts must not have changed any persisted state.
    let (owner_unread, owner_mentions, _) = thread_state(&f.app, f.owner.subject, root).await;
    assert_eq!((owner_unread, owner_mentions), (2, 1));
    let (peer_unread, peer_mentions, _) = thread_state(&f.app, f.peer.subject, root).await;
    assert_eq!((peer_unread, peer_mentions), (3, 2));

    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            f.app.address, f.owner.subject, f.team
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("mark all read request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid mark all read body");
    assert_eq!(body, json!({"status": "OK"}));

    let (unread, mentions, last_read) = thread_state(&f.app, f.owner.subject, root).await;
    assert_eq!(
        (unread, mentions),
        (0, 0),
        "owner thread state must be cleared"
    );
    let last_read = last_read.expect("last_read_at should be set");
    assert!(
        last_read > Utc::now() - Duration::minutes(5),
        "last_read_at should be refreshed to now"
    );

    // Another user's thread state is scoped out of the update.
    let (peer_unread, peer_mentions, _) = thread_state(&f.app, f.peer.subject, root).await;
    assert_eq!((peer_unread, peer_mentions), (3, 2));
}

#[tokio::test]
async fn mark_all_threads_read_explicit_contract() {
    let f = spawn_fixture().await;

    let root = insert_post(
        &f.app,
        f.channel,
        f.peer.subject,
        "Explicit alias root",
        None,
    )
    .await;
    set_thread_state(&f.app, f.owner.subject, root, 4, 2).await;

    let response = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads/read",
            f.app.address, f.owner.subject, f.team
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("explicit mark all read request failed");
    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response
        .json()
        .await
        .expect("invalid explicit mark all read body");
    assert_eq!(body, json!({"status": "OK"}));

    let (unread, mentions, last_read) = thread_state(&f.app, f.owner.subject, root).await;
    assert_eq!(
        (unread, mentions),
        (0, 0),
        "owner thread state must be cleared"
    );
    assert!(
        last_read.is_some(),
        "the explicit alias must refresh last_read_at"
    );
}

#[tokio::test]
async fn delete_channel_category_contract() {
    let f = spawn_fixture().await;

    let create_res = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories",
            f.app.address, f.owner.subject, f.team
        ))
        .header("Authorization", bearer(&f.owner))
        .json(&json!({
            "display_name": "Contract Custom Category",
            "type": "custom"
        }))
        .send()
        .await
        .expect("create category request failed");
    assert_eq!(200, create_res.status().as_u16());
    let created: serde_json::Value = create_res.json().await.expect("invalid category body");
    assert_eq!(created["display_name"], "Contract Custom Category");
    let category_path_id = created["id"]
        .as_str()
        .expect("category response should carry an id")
        .to_string();
    let category_id = parse_mm_or_uuid(&category_path_id).expect("category id should parse");

    let delete_res = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories/{}",
            f.app.address, f.owner.subject, f.team, category_path_id
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("delete category request failed");
    assert_eq!(200, delete_res.status().as_u16());
    let body: serde_json::Value = delete_res.json().await.expect("invalid delete body");
    assert_eq!(body, json!({"status": "OK"}));

    let delete_at: i64 =
        sqlx::query_scalar("SELECT delete_at FROM channel_categories WHERE id = $1")
            .bind(category_id)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read deleted category");
    assert!(delete_at > 0, "the custom category must be soft deleted");

    let get_deleted = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories/{}",
            f.app.address, f.owner.subject, f.team, category_path_id
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("get deleted category request failed");
    assert_eq!(404, get_deleted.status().as_u16());

    // Default categories are protected from deletion.
    let default_category = Uuid::new_v4();
    let now = Utc::now().timestamp_millis();
    sqlx::query(
        "INSERT INTO channel_categories \
             (id, team_id, user_id, type, display_name, sorting, muted, collapsed, \
              sort_order, create_at, update_at, delete_at) \
         VALUES ($1, $2, $3, 'channels', 'Channels', 'alpha', false, false, 0, $4, $4, 0)",
    )
    .bind(default_category)
    .bind(f.team)
    .bind(f.owner.subject)
    .bind(now)
    .execute(&f.app.db_pool)
    .await
    .expect("failed to insert default category");

    let default_delete = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories/{}",
            f.app.address, f.owner.subject, f.team, default_category
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("default category delete request failed");
    assert_eq!(400, default_delete.status().as_u16());

    let default_delete_at: i64 =
        sqlx::query_scalar("SELECT delete_at FROM channel_categories WHERE id = $1")
            .bind(default_category)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read default category");
    assert_eq!(0, default_delete_at, "default category must remain active");

    // A non-admin cannot delete another user's category.
    let peer_create = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories",
            f.app.address, f.peer.subject, f.team
        ))
        .header("Authorization", bearer(&f.peer))
        .json(&json!({
            "display_name": "Peer Category",
            "type": "custom"
        }))
        .send()
        .await
        .expect("peer create category request failed");
    assert_eq!(200, peer_create.status().as_u16());
    let peer_created: serde_json::Value = peer_create
        .json()
        .await
        .expect("invalid peer category body");
    let peer_category_path_id = peer_created["id"]
        .as_str()
        .expect("peer category response should carry an id")
        .to_string();
    let peer_category =
        parse_mm_or_uuid(&peer_category_path_id).expect("peer category id should parse");

    let forbidden = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories/{}",
            f.app.address, f.peer.subject, f.team, peer_category_path_id
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("cross-user category delete request failed");
    assert_eq!(403, forbidden.status().as_u16());

    let peer_delete_at: i64 =
        sqlx::query_scalar("SELECT delete_at FROM channel_categories WHERE id = $1")
            .bind(peer_category)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read peer category");
    assert_eq!(0, peer_delete_at, "peer category must remain active");

    // Unknown categories are 404.
    let unknown = f
        .app
        .api_client
        .delete(format!(
            "{}/api/v4/users/{}/teams/{}/channels/categories/{}",
            f.app.address,
            f.owner.subject,
            f.team,
            Uuid::new_v4()
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("unknown category delete request failed");
    assert_eq!(404, unknown.status().as_u16());
}

#[tokio::test]
async fn user_typing_contract() {
    let f = spawn_fixture().await;

    let member = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/{}/typing",
            f.app.address, f.owner.subject, f.channel
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("member typing request failed");
    assert_eq!(200, member.status().as_u16());
    let body: serde_json::Value = member.json().await.expect("invalid typing body");
    assert_eq!(body, json!({"status": "OK"}));

    // A mismatched path user is rejected even when the caller is a member.
    let mismatched = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/{}/typing",
            f.app.address, f.owner.subject, f.channel
        ))
        .header("Authorization", bearer(&f.peer))
        .send()
        .await
        .expect("mismatched typing request failed");
    assert_eq!(403, mismatched.status().as_u16());

    // A non-member cannot publish typing events into the channel.
    let non_member = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/{}/typing",
            f.app.address, f.outsider.subject, f.channel
        ))
        .header("Authorization", bearer(&f.outsider))
        .send()
        .await
        .expect("non-member typing request failed");
    assert_eq!(403, non_member.status().as_u16());
}

#[tokio::test]
async fn mark_thread_read_unknown_and_cross_user_contract() {
    let f = spawn_fixture().await;

    let root = insert_post(&f.app, f.channel, f.owner.subject, "Read root", None).await;
    let unknown_thread = Uuid::new_v4();
    let timestamp = Utc::now().timestamp_millis();

    // Unknown threads are 404 and must not leave a thread membership behind.
    let unknown = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}/read/{}",
            f.app.address, f.owner.subject, f.team, unknown_thread, timestamp
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("unknown thread read request failed");
    assert_eq!(404, unknown.status().as_u16());
    assert!(
        !thread_membership_exists(&f.app, f.owner.subject, unknown_thread).await,
        "unknown thread read must not create a thread membership"
    );

    // A different user cannot mark the owner's thread read.
    let cross_user = f
        .app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}/read/{}",
            f.app.address, f.owner.subject, f.team, root, timestamp
        ))
        .header("Authorization", bearer(&f.peer))
        .send()
        .await
        .expect("cross-user thread read request failed");
    assert_eq!(403, cross_user.status().as_u16());
    assert!(
        !thread_membership_exists(&f.app, f.owner.subject, root).await,
        "cross-user thread read must not create a thread membership"
    );
}

#[tokio::test]
async fn set_thread_unread_unknown_and_cross_user_contract() {
    let f = spawn_fixture().await;

    let root = insert_post(&f.app, f.channel, f.owner.subject, "Unread root", None).await;
    let reply = insert_post(
        &f.app,
        f.channel,
        f.peer.subject,
        "Unread reply",
        Some(root),
    )
    .await;
    let unknown_thread = Uuid::new_v4();

    // Unknown threads are 404 and must not leave a thread membership behind.
    let unknown = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}/set_unread/{}",
            f.app.address, f.owner.subject, f.team, unknown_thread, reply
        ))
        .header("Authorization", bearer(&f.owner))
        .send()
        .await
        .expect("unknown thread unread request failed");
    assert_eq!(404, unknown.status().as_u16());
    assert!(
        !thread_membership_exists(&f.app, f.owner.subject, unknown_thread).await,
        "unknown thread unread must not create a thread membership"
    );

    // A different user cannot mark the owner's thread unread.
    let cross_user = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}/set_unread/{}",
            f.app.address, f.owner.subject, f.team, root, reply
        ))
        .header("Authorization", bearer(&f.peer))
        .send()
        .await
        .expect("cross-user thread unread request failed");
    assert_eq!(403, cross_user.status().as_u16());
    assert!(
        !thread_membership_exists(&f.app, f.owner.subject, root).await,
        "cross-user thread unread must not create a thread membership"
    );
}
