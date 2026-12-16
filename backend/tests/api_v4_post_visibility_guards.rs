#![allow(clippy::needless_borrows_for_generic_args)]
//! Regression tests for partial-v4 IDOR/authz gaps: pin/unpin, typing, and post
//! reminders must authorize against the post's real channel (or the requested
//! channel for typing), not an attacker-supplied path id.

use crate::common::spawn_app;
use serde_json::{json, Value};
use uuid::Uuid;

mod common;

struct TestUser {
    token: String,
    member: Uuid,
}

struct TestContext {
    app: common::TestApp,
    user: TestUser,
    team_id: Uuid,
}

async fn setup_user(app: &common::TestApp, label: &str, org_id: Uuid) -> TestUser {
    let username = format!("vis{}{}", label, Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Visibility Guard",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("Failed to register user.");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("Failed to log in.");
    assert_eq!(200, login.status().as_u16());
    let token = login
        .headers()
        .get("Token")
        .expect("login should return a Token header")
        .to_str()
        .unwrap()
        .to_string();

    let member: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE username = $1")
        .bind(&username)
        .fetch_one(&app.db_pool)
        .await
        .expect("registered user should be queryable");

    TestUser { token, member }
}

async fn setup_context(label: &str) -> TestContext {
    let app = spawn_app().await;
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Visibility Org {label} {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("Failed to create organization");
    let user = setup_user(&app, label, org_id).await;

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, 'Visibility Team', true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("visteam{label}"))
    .execute(&app.db_pool)
    .await
    .expect("Failed to create team");

    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(user.member)
        .execute(&app.db_pool)
        .await
        .expect("Failed to add team member");

    TestContext { app, user, team_id }
}

/// Create a public channel. `member` controls whether the test user belongs to it.
async fn create_channel(ctx: &TestContext, name: &str, member: bool) -> Uuid {
    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) VALUES ($1, $2, $3, $3, 'public')",
    )
    .bind(channel_id)
    .bind(ctx.team_id)
    .bind(name)
    .execute(&ctx.app.db_pool)
    .await
    .expect("Failed to create channel");

    if member {
        sqlx::query(
            "INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')",
        )
        .bind(channel_id)
        .bind(ctx.user.member)
        .execute(&ctx.app.db_pool)
        .await
        .expect("Failed to add channel member");
    }

    channel_id
}

/// Insert a post directly so it can live in a channel the test user is not in,
/// and so the id is a local fixture rather than a value parsed from a response.
async fn insert_post(ctx: &TestContext, channel_id: Uuid, message: &str) -> Uuid {
    let post_id = Uuid::new_v4();
    sqlx::query("INSERT INTO posts (id, channel_id, user_id, message) VALUES ($1, $2, $3, $4)")
        .bind(post_id)
        .bind(channel_id)
        .bind(ctx.user.member)
        .bind(message)
        .execute(&ctx.app.db_pool)
        .await
        .expect("Failed to insert post");
    post_id
}

async fn post_is_pinned(ctx: &TestContext, post_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT is_pinned FROM posts WHERE id = $1")
        .bind(post_id)
        .fetch_one(&ctx.app.db_pool)
        .await
        .expect("Failed to read post pin state")
}

async fn reminder_count(ctx: &TestContext, post_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM post_reminders WHERE user_id = $1 AND post_id = $2")
        .bind(ctx.user.member)
        .bind(post_id)
        .fetch_one(&ctx.app.db_pool)
        .await
        .expect("Failed to count reminders")
}

#[tokio::test]
async fn pin_and_unpin_authorize_post_channel_not_path_channel() {
    let ctx = setup_context("pin").await;
    let channel_a = create_channel(&ctx, "pin-a", true).await;
    let channel_b = create_channel(&ctx, "pin-b", false).await;

    // Positive: member of the post's channel can pin and unpin it.
    let post_a = insert_post(&ctx, channel_a, "Hello").await;
    let pin = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/pin",
            ctx.app.address, channel_a, post_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to pin post");
    assert_eq!(200, pin.status().as_u16());
    let pin_body: Value = pin.json().await.unwrap();
    assert_eq!(json!({"status": "OK"}), pin_body);
    assert!(post_is_pinned(&ctx, post_a).await, "post must be pinned");

    let unpin = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/unpin",
            ctx.app.address, channel_a, post_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to unpin post");
    assert_eq!(200, unpin.status().as_u16());
    assert!(!post_is_pinned(&ctx, post_a).await, "post must be unpinned");

    // Negative: path channel A is authorized, but the post lives in channel B.
    let post_b = insert_post(&ctx, channel_b, "secret in channel B").await;
    let cross_pin = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/pin",
            ctx.app.address, channel_a, post_b
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to call cross-channel pin");
    assert_eq!(403, cross_pin.status().as_u16());
    assert!(
        !post_is_pinned(&ctx, post_b).await,
        "cross-channel pin must not change post state"
    );

    sqlx::query("UPDATE posts SET is_pinned = true WHERE id = $1")
        .bind(post_b)
        .execute(&ctx.app.db_pool)
        .await
        .unwrap();
    let cross_unpin = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/{}/unpin",
            ctx.app.address, channel_a, post_b
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to call cross-channel unpin");
    assert_eq!(403, cross_unpin.status().as_u16());
    assert!(
        post_is_pinned(&ctx, post_b).await,
        "cross-channel unpin must not change post state"
    );

    // Missing post -> 404 for both operations.
    let missing_post = Uuid::new_v4();
    for action in ["pin", "unpin"] {
        let response = ctx
            .app
            .api_client
            .post(format!(
                "{}/api/v4/channels/{}/posts/{}/{}",
                ctx.app.address, channel_a, missing_post, action
            ))
            .header("Authorization", format!("Bearer {}", ctx.user.token))
            .send()
            .await
            .expect("Failed to call pin/unpin for missing post");
        assert_eq!(404, response.status().as_u16(), "missing post {action}");
    }

    // Malformed ids -> 400 (existing behavior).
    let malformed_channel = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/not-a-uuid/posts/{}/pin",
            ctx.app.address, post_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to call pin with malformed channel id");
    assert_eq!(400, malformed_channel.status().as_u16());

    let malformed_post = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/posts/not-a-uuid/pin",
            ctx.app.address, channel_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to call pin with malformed post id");
    assert_eq!(400, malformed_post.status().as_u16());
}

#[tokio::test]
async fn typing_requires_channel_membership() {
    let ctx = setup_context("typing").await;
    let channel_a = create_channel(&ctx, "typing-a", true).await;
    let channel_b = create_channel(&ctx, "typing-b", false).await;

    // Positive: member typing into their own channel.
    let allowed = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/{}/typing",
            ctx.app.address, ctx.user.member, channel_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to send typing event");
    assert_eq!(200, allowed.status().as_u16());
    let body: Value = allowed.json().await.unwrap();
    assert_eq!(json!({"status": "OK"}), body);

    // Negative: non-member must be denied and no broadcast happens.
    let denied = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/{}/typing",
            ctx.app.address, ctx.user.member, channel_b
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to send cross-channel typing event");
    assert_eq!(403, denied.status().as_u16());

    // Malformed channel id -> 400 (existing behavior).
    let malformed = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/channels/not-a-uuid/typing",
            ctx.app.address, ctx.user.member
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .send()
        .await
        .expect("Failed to send typing event with malformed channel id");
    assert_eq!(400, malformed.status().as_u16());
}

#[tokio::test]
async fn post_reminder_requires_post_visibility() {
    let ctx = setup_context("reminder").await;
    let channel_a = create_channel(&ctx, "reminder-a", true).await;
    let channel_b = create_channel(&ctx, "reminder-b", false).await;

    let target_at = (chrono::Utc::now() + chrono::Duration::minutes(5)).timestamp_millis();

    // Positive: reminder for a visible post is written.
    let post_a = insert_post(&ctx, channel_a, "Hello").await;
    let allowed = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/{}/reminder",
            ctx.app.address, ctx.user.member, post_a
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .json(&json!({"target_at": target_at}))
        .send()
        .await
        .expect("Failed to set reminder");
    assert_eq!(200, allowed.status().as_u16());
    let body: Value = allowed.json().await.unwrap();
    assert_eq!(json!({"status": "OK"}), body);
    assert_eq!(1, reminder_count(&ctx, post_a).await);

    // Negative: post in a channel the caller cannot see is hidden as not found.
    let post_b = insert_post(&ctx, channel_b, "secret reminder target").await;
    let hidden = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/{}/reminder",
            ctx.app.address, ctx.user.member, post_b
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .json(&json!({"target_at": target_at}))
        .send()
        .await
        .expect("Failed to set cross-channel reminder");
    assert_eq!(404, hidden.status().as_u16());
    assert_eq!(0, reminder_count(&ctx, post_b).await);

    // Missing post -> 404.
    let missing_post = Uuid::new_v4();
    let missing = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/{}/reminder",
            ctx.app.address, ctx.user.member, missing_post
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .json(&json!({"target_at": target_at}))
        .send()
        .await
        .expect("Failed to set reminder for missing post");
    assert_eq!(404, missing.status().as_u16());

    // Malformed post id keeps the existing validation status (422).
    let malformed = ctx
        .app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/posts/not-a-uuid/reminder",
            ctx.app.address, ctx.user.member
        ))
        .header("Authorization", format!("Bearer {}", ctx.user.token))
        .json(&json!({"target_at": target_at}))
        .send()
        .await
        .expect("Failed to set reminder with malformed post id");
    assert_eq!(422, malformed.status().as_u16());
}

#[tokio::test]
async fn post_pagination_cursor_must_match_channel_and_be_live() {
    let ctx = setup_context("cursor").await;
    let channel_a = create_channel(&ctx, "cursor-a", true).await;
    let channel_b = create_channel(&ctx, "cursor-b", false).await;

    let visible_post = insert_post(&ctx, channel_a, "visible").await;
    let foreign_post = insert_post(&ctx, channel_b, "foreign").await;
    let deleted_post = insert_post(&ctx, channel_a, "deleted").await;
    sqlx::query("UPDATE posts SET deleted_at = NOW() WHERE id = $1")
        .bind(deleted_post)
        .execute(&ctx.app.db_pool)
        .await
        .expect("soft-delete cursor post");

    for param in ["before", "after"] {
        let ok = ctx
            .app
            .api_client
            .get(format!(
                "{}/api/v4/channels/{}/posts?{}={}",
                ctx.app.address, channel_a, param, visible_post
            ))
            .header("Authorization", format!("Bearer {}", ctx.user.token))
            .send()
            .await
            .expect("visible cursor request");
        assert_eq!(200, ok.status().as_u16(), "own {param} cursor");
    }

    for (label, post_id) in [("foreign", foreign_post), ("deleted", deleted_post)] {
        for (param, expected_message) in [
            ("before", "Not found: Before post not found"),
            ("after", "Not found: After post not found"),
        ] {
            let res = ctx
                .app
                .api_client
                .get(format!(
                    "{}/api/v4/channels/{}/posts?{}={}",
                    ctx.app.address, channel_a, param, post_id
                ))
                .header("Authorization", format!("Bearer {}", ctx.user.token))
                .send()
                .await
                .expect("scoped cursor request");
            assert_eq!(404, res.status().as_u16(), "{label} {param}");
            let body: Value = res.json().await.unwrap();
            assert_eq!(body["error"]["code"], "NOT_FOUND", "{label} {param}");
            assert_eq!(
                body["error"]["message"], expected_message,
                "{label} {param}"
            );
        }
    }
}
