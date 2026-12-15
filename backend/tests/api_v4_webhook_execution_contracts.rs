#![allow(clippy::needless_borrows_for_generic_args)]
//! Route-level contract tests for the public incoming-webhook execution route
//! `POST /api/v4/hooks/{token}`.
//!
//! The route creates a post on behalf of the hook creator (or the system bot
//! when one exists), needs no `Authorization` header, and must reject unknown
//! tokens and malformed payloads without persisting anything. The webhook token
//! is a credential: the create response returns it once so the caller can build
//! the execution URL, but the v4 read APIs must not echo it (see
//! `docs/architecture/integrations.md`).

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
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
    other_channel: Uuid,
    creator: AuthSession,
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

async fn insert_channel(app: &common::TestApp, team: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO channels (team_id, name, display_name, type) \
         VALUES ($1, $2, $3, 'public'::channel_type) RETURNING id",
    )
    .bind(team)
    .bind(name)
    .bind(name)
    .fetch_one(&app.db_pool)
    .await
    .expect("failed to insert channel")
}

async fn add_channel_member(app: &common::TestApp, channel: Uuid, subject: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role, notify_props) \
         VALUES ($1, $2, 'member', '{}'::jsonb) ON CONFLICT DO NOTHING",
    )
    .bind(channel)
    .bind(subject)
    .execute(&app.db_pool)
    .await
    .expect("failed to add channel member");
}

async fn spawn_fixture() -> Fixture {
    let app = spawn_app().await;

    let org = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org)
        .bind("Webhook Contract Org")
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");

    let team = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, 'webhook-contract-team', 'Webhook Contract Team', true)",
    )
    .bind(team)
    .bind(org)
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    let creator =
        register_and_login(&app, org, "webhookcontract", "webhookcontract@example.com").await;

    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team)
        .bind(creator.subject)
        .execute(&app.db_pool)
        .await
        .expect("failed to add team member");

    let channel = insert_channel(&app, team, "webhook-target").await;
    let other_channel = insert_channel(&app, team, "webhook-other").await;
    add_channel_member(&app, channel, creator.subject).await;
    add_channel_member(&app, other_channel, creator.subject).await;

    Fixture {
        app,
        team,
        channel,
        other_channel,
        creator,
    }
}

fn bearer(session: &AuthSession) -> String {
    format!("Bearer {}", session.access)
}

/// Creates an incoming webhook through the v4 API and returns its database id,
/// its credential token, and the raw create response.
///
/// The token comes from the create response: RustChat executes incoming hooks
/// by token, so that response is how a caller learns the
/// `/api/v4/hooks/{token}` URL. Asserting it matches the stored token protects
/// that contract without widening read APIs.
async fn create_hook(f: &Fixture) -> (Uuid, String, serde_json::Value) {
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/incoming", f.app.address))
        .header("Authorization", bearer(&f.creator))
        .json(&json!({
            "channel_id": f.channel,
            "display_name": "Deploy Hook",
            "description": "contract test hook"
        }))
        .send()
        .await
        .expect("create incoming hook request failed");

    assert_eq!(
        200,
        response.status().as_u16(),
        "creating an incoming webhook should succeed"
    );
    let body: serde_json::Value = response.json().await.expect("invalid hook body");

    let encoded_id = body["id"]
        .as_str()
        .expect("hook response should carry an id");
    let hook_id = parse_mm_or_uuid(encoded_id).expect("hook id should decode");
    assert_eq!(
        f.channel,
        sqlx::query_scalar::<_, Uuid>("SELECT channel_id FROM incoming_webhooks WHERE id = $1")
            .bind(hook_id)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read hook channel"),
        "the hook should target the requested channel"
    );

    let token = body["token"]
        .as_str()
        .expect("create response should return the execution token")
        .to_string();
    assert!(!token.is_empty(), "a webhook token should be generated");

    let stored_token: String =
        sqlx::query_scalar("SELECT token FROM incoming_webhooks WHERE id = $1")
            .bind(hook_id)
            .fetch_one(&f.app.db_pool)
            .await
            .expect("failed to read hook token");
    assert_eq!(
        token, stored_token,
        "the create response token must match the stored token"
    );

    (hook_id, token, body)
}

/// The service posts as the first bot user when one exists, otherwise as the
/// hook creator. Return whichever author the execution path will use, making
/// sure that author may post in the target channel.
async fn expected_author(f: &Fixture) -> Uuid {
    let bot: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE is_bot = true LIMIT 1")
        .fetch_optional(&f.app.db_pool)
        .await
        .expect("failed to look up bot user");

    match bot {
        Some(bot_id) => {
            add_channel_member(&f.app, f.channel, bot_id).await;
            bot_id
        }
        None => f.creator.subject,
    }
}

async fn posts_with_message(
    f: &Fixture,
    channel: Uuid,
    message: &str,
) -> Vec<(Uuid, Uuid, String)> {
    sqlx::query_as("SELECT id, user_id, message FROM posts WHERE channel_id = $1 AND message = $2")
        .bind(channel)
        .bind(message)
        .fetch_all(&f.app.db_pool)
        .await
        .expect("failed to query posts")
}

async fn post_count(f: &Fixture, channel: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM posts WHERE channel_id = $1")
        .bind(channel)
        .fetch_one(&f.app.db_pool)
        .await
        .expect("failed to count posts")
}

#[tokio::test]
async fn incoming_webhook_execution_creates_post_without_authorization() {
    let f = spawn_fixture().await;
    let exerciser = expected_author(&f).await;
    let (_, token, _) = create_hook(&f).await;

    let message = "deploy finished: incoming webhook contract";
    let response = f
        .app
        .api_client
        // No Authorization header: the execution route is public.
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .json(&json!({
            "text": message,
            "username": "deploy-bot",
            "icon_url": "https://example.invalid/icon.png"
        }))
        .send()
        .await
        .expect("execute incoming webhook request failed");

    assert_eq!(200, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid execution body");
    assert_eq!(
        json!({"status": "OK"}),
        body,
        "the execution route returns the documented status envelope"
    );

    let posts = posts_with_message(&f, f.channel, message).await;
    assert_eq!(1, posts.len(), "exactly one post should be created");
    let (_, author, persisted_message) = &posts[0];
    assert_eq!(message, persisted_message.as_str());
    assert_eq!(
        &exerciser, author,
        "the post should be authored by the bot/creator the service selects"
    );

    let (stored_channel, props): (Uuid, serde_json::Value) = sqlx::query_as(
        "SELECT channel_id, props FROM posts WHERE channel_id = $1 AND message = $2",
    )
    .bind(f.channel)
    .bind(message)
    .fetch_one(&f.app.db_pool)
    .await
    .expect("failed to read persisted post");
    assert_eq!(f.channel, stored_channel);
    assert_eq!(json!(true), props["from_webhook"]);
    assert_eq!(json!("deploy-bot"), props["override_username"]);
}

#[tokio::test]
async fn incoming_webhook_execution_unknown_token_returns_not_found() {
    let f = spawn_fixture().await;

    let response = f
        .app
        .api_client
        .post(format!(
            "{}/api/v4/hooks/{}",
            f.app.address,
            Uuid::new_v4().simple()
        ))
        .json(&json!({"text": "should not be posted"}))
        .send()
        .await
        .expect("unknown token request failed");

    assert_eq!(404, response.status().as_u16());
    let body: serde_json::Value = response.json().await.expect("invalid error body");
    assert_eq!("NOT_FOUND", body["error"]["code"]);

    assert_eq!(
        0,
        post_count(&f, f.channel).await,
        "an unknown token must not create a post"
    );
}

#[tokio::test]
async fn incoming_webhook_execution_invalid_payload_returns_bad_request_without_post() {
    let f = spawn_fixture().await;
    let (_, token, _) = create_hook(&f).await;

    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .json(&json!({"username": "missing-text"}))
        .send()
        .await
        .expect("invalid payload request failed");

    assert_eq!(
        400,
        response.status().as_u16(),
        "a payload without the required text field is a bad request"
    );

    assert_eq!(
        0,
        post_count(&f, f.channel).await,
        "an invalid payload must not create a post"
    );
}

#[tokio::test]
async fn incoming_webhook_execution_malformed_json_returns_bad_request_without_post() {
    let f = spawn_fixture().await;
    let (_, token, _) = create_hook(&f).await;

    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .header("Content-Type", "application/json")
        .body("{ this is not valid json")
        .send()
        .await
        .expect("malformed payload request failed");

    assert_eq!(
        400,
        response.status().as_u16(),
        "syntactically malformed JSON is a bad request, not a server error"
    );
    assert_eq!(
        0,
        post_count(&f, f.channel).await,
        "malformed JSON must not create a post"
    );
}

#[tokio::test]
async fn incoming_webhook_execution_disabled_token_returns_not_found_without_post() {
    let f = spawn_fixture().await;
    let (hook_id, token, _) = create_hook(&f).await;

    sqlx::query("UPDATE incoming_webhooks SET is_active = false WHERE id = $1")
        .bind(hook_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to disable hook");

    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .json(&json!({"text": "disabled hook must not post"}))
        .send()
        .await
        .expect("disabled token request failed");

    assert_eq!(404, response.status().as_u16());
    assert_eq!(
        0,
        post_count(&f, f.channel).await,
        "a disabled token must not create a post"
    );
}

#[tokio::test]
async fn incoming_webhook_execution_deleted_token_returns_not_found_without_post() {
    let f = spawn_fixture().await;
    let (hook_id, token, _) = create_hook(&f).await;

    sqlx::query("DELETE FROM incoming_webhooks WHERE id = $1")
        .bind(hook_id)
        .execute(&f.app.db_pool)
        .await
        .expect("failed to delete hook");

    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .json(&json!({"text": "deleted hook must not post"}))
        .send()
        .await
        .expect("deleted token request failed");

    assert_eq!(404, response.status().as_u16());
    assert_eq!(
        0,
        post_count(&f, f.channel).await,
        "a deleted token must not create a post"
    );
}

#[tokio::test]
async fn incoming_webhook_execution_ignores_channel_override() {
    let f = spawn_fixture().await;
    expected_author(&f).await;
    let (_, token, _) = create_hook(&f).await;

    let message = "channel override must be ignored";
    let response = f
        .app
        .api_client
        .post(format!("{}/api/v4/hooks/{}", f.app.address, token))
        .json(&json!({
            "text": message,
            "channel": encode_mm_id(f.other_channel)
        }))
        .send()
        .await
        .expect("channel override request failed");

    assert_eq!(200, response.status().as_u16());
    assert_eq!(
        1,
        posts_with_message(&f, f.channel, message).await.len(),
        "the post must land in the hook's own channel"
    );
    assert_eq!(
        0,
        post_count(&f, f.other_channel).await,
        "the payload channel override must not redirect the post"
    );
}

#[tokio::test]
async fn incoming_webhook_token_is_not_returned_by_read_apis() {
    let f = spawn_fixture().await;
    let (hook_id, token, _) = create_hook(&f).await;

    // The create response is not a read API: RustChat's execution URL is
    // token-based, so create returns the token once. This suite therefore only
    // asserts secrecy on GET and list.
    let encoded_id = encode_mm_id(hook_id);
    let get_response = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/incoming/{}",
            f.app.address, encoded_id
        ))
        .header("Authorization", bearer(&f.creator))
        .send()
        .await
        .expect("get incoming hook request failed");
    assert_eq!(200, get_response.status().as_u16());
    let get_body: serde_json::Value = get_response.json().await.expect("invalid hook body");
    assert!(get_body.get("token").is_none());
    assert!(!get_body.to_string().contains(&token));

    let list_response = f
        .app
        .api_client
        .get(format!(
            "{}/api/v4/hooks/incoming?team_id={}",
            f.app.address, f.team
        ))
        .header("Authorization", bearer(&f.creator))
        .send()
        .await
        .expect("list incoming hooks request failed");
    assert_eq!(200, list_response.status().as_u16());
    let list_body: serde_json::Value = list_response.json().await.expect("invalid hook list");
    let hooks = list_body.as_array().expect("hook list should be an array");
    assert_eq!(1, hooks.len());
    assert!(hooks[0].get("token").is_none());
    assert!(!list_body.to_string().contains(&token));
}
