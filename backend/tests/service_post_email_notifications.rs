#![allow(clippy::needless_borrows_for_generic_args)]
//! End-to-end tests for post notification emails (E1-T5b).
//!
//! Each test gets an isolated database from `common::spawn_app`. Users are
//! registered through the public API; the team/channel graph is seeded with SQL
//! (matching `service_posts.rs`) so the tests do not depend on org-admin flows.
//! Posts are always created through the v4 API, which is the behaviour under
//! test.

use reqwest::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct PostEmailContext {
    app: TestApp,
    sender_token: String,
    sender_id: Uuid,
    enabled_id: Uuid,
    enabled_username: String,
    opted_out_id: Uuid,
    channel_id: Uuid,
    team_id: Uuid,
    org_id: Uuid,
}

async fn register_user(app: &TestApp, prefix: &str) -> (Uuid, String, String) {
    let username = format!("{prefix}_{}", &Uuid::new_v4().to_string()[..8]);
    let email = format!("{username}@example.com");

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": prefix,
        }))
        .send()
        .await
        .expect("register request should complete")
        .error_for_status()
        .expect("registration should succeed");

    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("registered user should exist");

    (user_id, username, email)
}

async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({ "login_id": email, "password": "Password123!" }))
        .send()
        .await
        .expect("login request should complete")
        .error_for_status()
        .expect("login should succeed");

    response
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("login should return a Token header")
        .to_string()
}

async fn setup_context() -> PostEmailContext {
    let app = spawn_app().await;

    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind("Post Email Test Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let (sender_id, _sender_username, sender_email) = register_user(&app, "sender").await;
    let (enabled_id, enabled_username, _enabled_email) = register_user(&app, "enabled").await;
    let (opted_out_id, _opted_out_username, _opted_out_email) =
        register_user(&app, "optedout").await;

    let sender_token = login(&app, &sender_email).await;

    // Users are intentionally left without an org_id here: the seeded
    // notification workflows are global (tenant_id NULL). Tests that exercise
    // a tenant-associated recipient set `users.org_id` explicitly.
    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("post-email-team-{}", &team_id.to_string()[..8]))
    .bind("Post Email Test Team")
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    for user_id in [sender_id, enabled_id, opted_out_id] {
        sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
            .bind(team_id)
            .bind(user_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to add team member");
    }

    let channel_id =
        create_channel_for(&app, team_id, &[sender_id, enabled_id, opted_out_id]).await;

    // The web/UI profile opt-out surface: JSON string "false".
    sqlx::query("UPDATE users SET notify_props = '{\"email\":\"false\"}'::jsonb WHERE id = $1")
        .bind(opted_out_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to set opted-out notify_props");

    PostEmailContext {
        app,
        sender_token,
        sender_id,
        enabled_id,
        enabled_username,
        opted_out_id,
        channel_id,
        team_id,
        org_id,
    }
}

/// Create another public channel in the same team and add the given members.
async fn create_channel_for(app: &TestApp, team_id: Uuid, members: &[Uuid]) -> Uuid {
    let channel_id = Uuid::new_v4();
    sqlx::query("INSERT INTO channels (id, team_id, name, type) VALUES ($1, $2, $3, 'public')")
        .bind(channel_id)
        .bind(team_id)
        .bind(format!("post-email-chan-{}", &channel_id.to_string()[..8]))
        .execute(&app.db_pool)
        .await
        .expect("failed to create channel");

    for user_id in members {
        sqlx::query(
            "INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')",
        )
        .bind(channel_id)
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add channel member");
    }

    channel_id
}

/// Persist the web Settings -> Notifications email preference.
async fn set_web_email_preference(app: &TestApp, user_id: Uuid, value: &str) {
    sqlx::query(
        "INSERT INTO user_preferences (user_id, notify_email) VALUES ($1, $2)
         ON CONFLICT (user_id) DO UPDATE SET notify_email = EXCLUDED.notify_email",
    )
    .bind(user_id)
    .bind(value)
    .execute(&app.db_pool)
    .await
    .expect("failed to set user_preferences.notify_email");
}

/// Persist the v4 profile email preference (`users.notify_props.email`).
async fn set_profile_email_preference(app: &TestApp, user_id: Uuid, value: &str) {
    sqlx::query(
        "UPDATE users SET notify_props = jsonb_build_object('email', $2::text) WHERE id = $1",
    )
    .bind(user_id)
    .bind(value)
    .execute(&app.db_pool)
    .await
    .expect("failed to set users.notify_props.email");
}

async fn create_post_in(
    context: &PostEmailContext,
    channel_id: Uuid,
    message: &str,
) -> reqwest::Response {
    context
        .app
        .api_client
        .post(format!("{}/api/v4/posts", context.app.address))
        .header("Authorization", format!("Bearer {}", context.sender_token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": message,
        }))
        .send()
        .await
        .expect("create post request should complete")
}

async fn create_post(context: &PostEmailContext, message: &str) -> reqwest::Response {
    create_post_in(context, context.channel_id, message).await
}

async fn outbox_for(
    app: &TestApp,
    recipient_user_id: Uuid,
) -> Vec<(Option<String>, String, String)> {
    sqlx::query_as::<_, (Option<String>, String, String)>(
        r#"
        SELECT workflow_key, subject, COALESCE(body_text, '')
        FROM email_outbox
        WHERE recipient_user_id = $1
        ORDER BY created_at ASC
        "#,
    )
    .bind(recipient_user_id)
    .fetch_all(&app.db_pool)
    .await
    .expect("email_outbox query should succeed")
}

#[tokio::test]
async fn normal_post_enqueues_offline_email_for_eligible_member_only() {
    let context = setup_context().await;

    let response = create_post(&context, "Hello from the notification email test").await;
    assert_eq!(response.status(), StatusCode::OK);

    let enabled_rows = outbox_for(&context.app, context.enabled_id).await;
    assert_eq!(
        enabled_rows.len(),
        1,
        "the enabled member should get exactly one email"
    );
    let (workflow, subject, body) = &enabled_rows[0];
    assert_eq!(workflow.as_deref(), Some("offline_messages"));
    assert!(!subject.trim().is_empty(), "subject must be rendered");
    assert!(!body.trim().is_empty(), "body_text must be rendered");

    assert!(
        outbox_for(&context.app, context.sender_id).await.is_empty(),
        "the sender must not receive their own notification email"
    );
    assert!(
        outbox_for(&context.app, context.opted_out_id)
            .await
            .is_empty(),
        "users.notify_props.email = false must suppress delivery"
    );
}

#[tokio::test]
async fn mention_post_uses_mention_workflow_for_mentioned_member() {
    let context = setup_context().await;

    let message = format!("Hey @{}, please take a look", context.enabled_username);
    let response = create_post(&context, &message).await;
    assert_eq!(response.status(), StatusCode::OK);

    let enabled_rows = outbox_for(&context.app, context.enabled_id).await;
    assert_eq!(enabled_rows.len(), 1, "the mentioned member gets one email");
    let (workflow, subject, body) = &enabled_rows[0];
    assert_eq!(workflow.as_deref(), Some("mention_notifications"));
    assert!(!subject.trim().is_empty(), "subject must be rendered");
    assert!(!body.trim().is_empty(), "body_text must be rendered");

    assert!(
        outbox_for(&context.app, context.sender_id).await.is_empty(),
        "the sender must not receive their own mention email"
    );
}

#[tokio::test]
async fn disabled_workflow_skips_email_but_post_still_succeeds() {
    let context = setup_context().await;

    sqlx::query(
        "UPDATE notification_workflows SET enabled = false WHERE workflow_key = 'mention_notifications'",
    )
    .execute(&context.app.db_pool)
    .await
    .expect("failed to disable mention_notifications workflow");

    let message = format!("Hey @{}, are you there?", context.enabled_username);
    let response = create_post(&context, &message).await;

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a disabled workflow must never fail the post"
    );
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "no email should be queued when the workflow is disabled"
    );
}

#[tokio::test]
async fn tenant_member_receives_email_through_global_workflow() {
    let context = setup_context().await;

    // A member that belongs to an organization must still resolve the seeded
    // global (tenant_id NULL) workflow.
    sqlx::query("UPDATE users SET org_id = $1 WHERE id = $2")
        .bind(context.org_id)
        .bind(context.enabled_id)
        .execute(&context.app.db_pool)
        .await
        .expect("failed to assign org_id");

    let response = create_post(&context, "Tenant member should still get this").await;
    assert_eq!(response.status(), StatusCode::OK);

    let rows = outbox_for(&context.app, context.enabled_id).await;
    assert_eq!(
        rows.len(),
        1,
        "a tenant-associated member should receive the global workflow email"
    );
    assert_eq!(rows[0].0.as_deref(), Some("offline_messages"));
}

#[tokio::test]
async fn default_web_preference_none_suppresses_email() {
    let context = setup_context().await;

    // `user_preferences.notify_email` defaults to `none`; the UI renders that
    // as email disabled, so no post email may be queued.
    set_web_email_preference(&context.app, context.enabled_id, "none").await;

    let response = create_post(&context, "This must not be emailed").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "notify_email = none must suppress ordinary post email"
    );
}

#[tokio::test]
async fn mentions_preference_only_allows_mention_email() {
    let context = setup_context().await;
    set_web_email_preference(&context.app, context.enabled_id, "mentions").await;

    let ordinary = create_post(&context, "Ordinary message with no mention").await;
    assert_eq!(ordinary.status(), StatusCode::OK);
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "notify_email = mentions must suppress ordinary post email"
    );

    let mention = create_post(
        &context,
        &format!("Hey @{}, this one mentions you", context.enabled_username),
    )
    .await;
    assert_eq!(mention.status(), StatusCode::OK);

    let rows = outbox_for(&context.app, context.enabled_id).await;
    assert_eq!(rows.len(), 1, "mentions preference allows mention email");
    assert_eq!(rows[0].0.as_deref(), Some("mention_notifications"));
}

#[tokio::test]
async fn profile_false_overrides_web_all() {
    let context = setup_context().await;
    set_web_email_preference(&context.app, context.enabled_id, "all").await;
    set_profile_email_preference(&context.app, context.enabled_id, "false").await;

    let response = create_post(&context, "Profile opt-out wins").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "an explicit profile opt-out must win over the web preference"
    );
}

#[tokio::test]
async fn legacy_muted_channel_suppresses_email() {
    let context = setup_context().await;

    sqlx::query(
        "UPDATE channel_members SET notify_props = '{\"mark_unread\":\"mention\"}'::jsonb
         WHERE channel_id = $1 AND user_id = $2",
    )
    .bind(context.channel_id)
    .bind(context.enabled_id)
    .execute(&context.app.db_pool)
    .await
    .expect("failed to mute the channel member");

    let response = create_post(&context, "Muted channel message").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "a legacy-muted channel must not send notification email"
    );
}

#[tokio::test]
async fn throttle_is_scoped_per_channel() {
    let context = setup_context().await;

    assert_eq!(
        create_post(&context, "first message").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        create_post(&context, "second message in the same channel")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        outbox_for(&context.app, context.enabled_id).await.len(),
        1,
        "a second post in the same channel must be throttled"
    );

    // The throttle key includes the channel, so an unrelated channel must not
    // be suppressed by the first channel's outbox row.
    let other_channel = create_channel_for(
        &context.app,
        context.team_id,
        &[context.sender_id, context.enabled_id],
    )
    .await;
    assert_eq!(
        create_post_in(&context, other_channel, "message in another channel")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        outbox_for(&context.app, context.enabled_id).await.len(),
        2,
        "each channel has its own throttle key"
    );
}

#[tokio::test]
async fn missing_template_does_not_fail_the_post() {
    let context = setup_context().await;

    // Unpublish the family the offline_messages workflow currently selects
    // (test users are tenantless, so the global tenant_id IS NULL row applies)
    // and verify the enqueue still fails closed without failing the post write.
    sqlx::query(
        r#"
        DELETE FROM email_template_versions
        WHERE family_id = (
            SELECT selected_template_family_id FROM notification_workflows
            WHERE workflow_key = 'offline_messages' AND tenant_id IS NULL
            ORDER BY tenant_id NULLS LAST LIMIT 1
        ) AND status = 'published'
        "#,
    )
    .execute(&context.app.db_pool)
    .await
    .expect("failed to unpublish the workflow-selected template");

    let response = create_post(&context, "This post must still be created").await;

    assert_eq!(
        response.status(),
        StatusCode::OK,
        "a template rendering failure must never fail the post"
    );
    assert!(
        outbox_for(&context.app, context.enabled_id)
            .await
            .is_empty(),
        "no email should be queued when no published template exists"
    );
    assert!(
        outbox_for(&context.app, context.sender_id).await.is_empty(),
        "the sender must never be a notification email recipient"
    );
}
