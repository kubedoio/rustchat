//! DB-backed coverage for E1-T8: real `posted` identity, thread participants,
//! and persisted post edit history.

use crate::common::spawn_app;
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use rustchat::mattermost_compat::{models as mm, posted::build_posted_data};
use rustchat::realtime::{EventType, WsBroadcast, WsEnvelope};
use serde_json::json;
use uuid::Uuid;

mod common;

struct TestUser {
    token: String,
    mm_id: String,
    uuid: Uuid,
}

async fn register_user(app: &common::TestApp, org_id: Uuid, username: &str) -> TestUser {
    let email = format!("{username}@example.com");
    let password = "Password123!";

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": username,
            "org_id": org_id
        }))
        .send()
        .await
        .expect("register request");
    assert!(
        response.status().is_success(),
        "register failed: {}",
        response.status()
    );

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({ "login_id": email, "password": password }))
        .send()
        .await
        .expect("login request");
    assert_eq!(200, response.status().as_u16());

    let token = response
        .headers()
        .get("Token")
        .expect("login token")
        .to_str()
        .expect("token text")
        .to_string();

    let me: serde_json::Value = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("me request")
        .json()
        .await
        .expect("me json");

    let mm_id = me["id"].as_str().expect("user id").to_string();
    let uuid = parse_mm_or_uuid(&mm_id).expect("mm user id should parse");

    TestUser { token, mm_id, uuid }
}

async fn create_org_and_team(app: &common::TestApp) -> (Uuid, Uuid) {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind("E1T8 Org")
        .execute(&app.db_pool)
        .await
        .expect("organization");

    let team_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind("e1t8-team")
    .bind("E1T8 Team")
    .execute(&app.db_pool)
    .await
    .expect("team");

    (org_id, team_id)
}

async fn add_to_team(app: &common::TestApp, team_id: Uuid, user_id: Uuid) {
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("team member");
}

async fn insert_channel(
    app: &common::TestApp,
    team_id: Uuid,
    name: &str,
    display_name: &str,
    channel_type: &str,
) -> Uuid {
    let channel_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type) VALUES ($1, $2, $3, $4, $5::channel_type)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(name)
    .bind(display_name)
    .bind(channel_type)
    .execute(&app.db_pool)
    .await
    .expect("channel");

    channel_id
}

fn edit_history(value: &serde_json::Value) -> Vec<serde_json::Value> {
    value
        .get("edit_history")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn sample_post(user_id: &str, channel_id: Uuid) -> mm::Post {
    mm::Post {
        id: encode_mm_id(Uuid::new_v4()),
        create_at: 1_739_500_000_000,
        update_at: 1_739_500_000_000,
        delete_at: 0,
        edit_at: 0,
        user_id: user_id.to_string(),
        channel_id: encode_mm_id(channel_id),
        root_id: String::new(),
        original_id: String::new(),
        message: "hello".to_string(),
        post_type: String::new(),
        props: json!({}),
        hashtags: String::new(),
        file_ids: Vec::new(),
        pending_post_id: String::new(),
        is_pinned: false,
        metadata: None,
        is_bot: false,
        edit_history: Vec::new(),
    }
}

#[tokio::test]
async fn posted_event_carries_real_channel_and_sender_identity() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8alice").await;
    let bob = register_user(&app, org_id, "e1t8bob").await;
    add_to_team(&app, team_id, alice.uuid).await;

    let dm_name = rustchat::models::legacy_direct_channel_name(alice.uuid, bob.uuid);
    let dm_canonical = rustchat::models::canonical_direct_channel_name(alice.uuid, bob.uuid);

    // (db type, expected mm type, stored name, expected mm name, display, team?)
    let cases: [(&str, &str, String, String, &str, bool); 4] = [
        (
            "public",
            "O",
            "e1t8-public".to_string(),
            "e1t8-public".to_string(),
            "public display",
            true,
        ),
        (
            "private",
            "P",
            "e1t8-private".to_string(),
            "e1t8-private".to_string(),
            "private display",
            true,
        ),
        ("direct", "D", dm_name, dm_canonical, "alice", false),
        (
            "group",
            "G",
            "e1t8-group".to_string(),
            "e1t8-group".to_string(),
            "Project Group",
            false,
        ),
    ];

    for (channel_type_db, expected_type, stored_name, expected_name, display_name, has_team) in
        cases
    {
        let channel_id =
            insert_channel(&app, team_id, &stored_name, display_name, channel_type_db).await;

        let post = sample_post(&alice.mm_id, channel_id);
        let posted = build_posted_data(
            &app.db_pool,
            channel_id,
            post,
            Some("e1t8alice".to_string()),
        )
        .await;

        assert_eq!(posted.channel_type, expected_type, "{channel_type_db} type");
        assert_eq!(posted.channel_name, expected_name, "{channel_type_db} name");
        assert_eq!(
            posted.channel_display_name, display_name,
            "{channel_type_db} display name"
        );
        assert_eq!(posted.sender_name, "e1t8alice", "{channel_type_db} sender");
        if has_team {
            assert_eq!(
                posted.team_id,
                encode_mm_id(team_id),
                "{channel_type_db} team"
            );
        } else {
            assert!(
                posted.team_id.is_empty(),
                "{channel_type_db} must not advertise a team"
            );
        }

        let env = WsEnvelope::event(EventType::MessageCreated, posted, Some(channel_id))
            .with_broadcast(WsBroadcast {
                channel_id: Some(channel_id),
                team_id: None,
                user_id: None,
                exclude_user_id: None,
                user_ids: None,
            });
        let mapped = rustchat::api::v4::websocket::map_envelope_to_mm(&env)
            .expect("posted event should map");
        assert_eq!(mapped.data["channel_type"], expected_type);
        assert_eq!(mapped.data["channel_name"], expected_name);
        assert_eq!(mapped.data["sender_name"], "e1t8alice");
    }
}

#[tokio::test]
async fn posted_identity_resolves_username_and_tolerates_missing_author() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8resolved").await;
    add_to_team(&app, team_id, alice.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-resolve", "Resolve", "public").await;

    let posted = build_posted_data(
        &app.db_pool,
        channel_id,
        sample_post(&alice.mm_id, channel_id),
        None,
    )
    .await;
    assert_eq!(
        posted.sender_name, "e1t8resolved",
        "None must trigger a real username lookup"
    );

    let missing_author = encode_mm_id(Uuid::new_v4());
    let posted = build_posted_data(
        &app.db_pool,
        channel_id,
        sample_post(&missing_author, channel_id),
        None,
    )
    .await;
    assert!(
        posted.sender_name.is_empty(),
        "a missing author must not fabricate a name or panic"
    );
}

#[tokio::test]
async fn thread_response_returns_deduplicated_participants() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8threadalice").await;
    let bob = register_user(&app, org_id, "e1t8threadbob").await;
    add_to_team(&app, team_id, alice.uuid).await;
    add_to_team(&app, team_id, bob.uuid).await;

    let channel_id = insert_channel(&app, team_id, "e1t8-thread", "E1T8 Thread", "public").await;
    for user in [&alice, &bob] {
        sqlx::query(
            "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
        )
        .bind(channel_id)
        .bind(user.uuid)
        .execute(&app.db_pool)
        .await
        .expect("channel member");
    }

    let root: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": "root" }))
        .send()
        .await
        .expect("root post")
        .json()
        .await
        .expect("root json");
    let root_id = root["id"].as_str().expect("root id").to_string();

    // Repeated replies by the same authors must not add duplicate participants.
    for (author, message) in [
        (&bob, "reply one"),
        (&bob, "reply two"),
        (&alice, "reply three"),
    ] {
        let reply: serde_json::Value = app
            .api_client
            .post(format!("{}/api/v4/posts", app.address))
            .header("Authorization", format!("Bearer {}", author.token))
            .json(&json!({
                "channel_id": channel_id.to_string(),
                "message": message,
                "root_id": root_id
            }))
            .send()
            .await
            .expect("reply post")
            .json()
            .await
            .expect("reply json");
        assert!(
            reply["id"].is_string(),
            "reply should return a post id: {reply}"
        );
    }

    let follow = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}/following",
            app.address, alice.mm_id, team_id, root_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("follow thread");
    assert_eq!(200, follow.status().as_u16());

    let list: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            app.address, alice.mm_id, team_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("thread list")
        .json()
        .await
        .expect("thread list json");

    let threads = list["threads"].as_array().expect("threads array");
    assert_eq!(threads.len(), 1);
    let participants = threads[0]["participants"]
        .as_array()
        .expect("participants array");
    assert_eq!(participants.len(), 2, "root and reply authors");
    let mut usernames: Vec<&str> = participants
        .iter()
        .map(|user| user["username"].as_str().expect("participant username"))
        .collect();
    usernames.sort_unstable();
    assert_eq!(usernames, vec!["e1t8threadalice", "e1t8threadbob"]);
    assert!(
        participants
            .iter()
            .all(|user| user["email"].as_str() == Some("")),
        "participant emails must not leak: {participants:?}"
    );

    let detail: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}",
            app.address, alice.mm_id, team_id, root_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("thread detail")
        .json()
        .await
        .expect("thread detail json");
    assert_eq!(
        detail["participants"].as_array().map(Vec::len),
        Some(2),
        "thread detail participants"
    );
}

#[tokio::test]
async fn edited_post_exposes_original_message_in_edit_history() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8editalice").await;
    add_to_team(&app, team_id, alice.uuid).await;

    let channel_id = insert_channel(&app, team_id, "e1t8-edit", "E1T8 Edit", "public").await;
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel_id)
    .bind(alice.uuid)
    .execute(&app.db_pool)
    .await
    .expect("channel member");

    let original = "original message";
    let post: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": original }))
        .send()
        .await
        .expect("post")
        .json()
        .await
        .expect("post json");
    let post_id = post["id"].as_str().expect("post id").to_string();

    let patched: serde_json::Value = app
        .api_client
        .put(format!("{}/api/v4/posts/{}/patch", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "edited message" }))
        .send()
        .await
        .expect("patch")
        .json()
        .await
        .expect("patch json");

    assert_eq!(patched["message"], "edited message");
    let history = patched["edit_history"]
        .as_array()
        .expect("patched post edit_history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["message"], original);
    assert!(
        history[0]["timestamp"].as_i64().unwrap_or_default() > 0,
        "history revision must carry a real timestamp"
    );

    let fetched: serde_json::Value = app
        .api_client
        .get(format!("{}/api/v4/posts/{}", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("get post")
        .json()
        .await
        .expect("get post json");

    assert_eq!(fetched["edit_history"][0]["message"], original);
}

async fn add_channel_member(app: &common::TestApp, channel_id: Uuid, user_id: Uuid) {
    sqlx::query(
        "INSERT INTO channel_members (channel_id, user_id, role) VALUES ($1, $2, 'member')",
    )
    .bind(channel_id)
    .bind(user_id)
    .execute(&app.db_pool)
    .await
    .expect("channel member");
}

#[tokio::test]
async fn forged_edit_history_is_stripped_on_create_and_not_reused_on_edit() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8forged").await;
    add_to_team(&app, team_id, alice.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-forged", "Forged", "public").await;
    add_channel_member(&app, channel_id, alice.uuid).await;

    let forged = json!({
        "edit_history": [
            { "timestamp": 1, "message": "fabricated" }
        ],
        "custom": "kept"
    });
    let post: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": "original",
            "props": forged
        }))
        .send()
        .await
        .expect("post")
        .json()
        .await
        .expect("post json");

    assert!(
        edit_history(&post).is_empty(),
        "client-forged history must not be exposed: {post}"
    );
    assert!(post["props"].get("edit_history").is_none());
    assert_eq!(post["props"]["custom"], "kept");

    let post_id = post["id"].as_str().expect("post id").to_string();
    let patched: serde_json::Value = app
        .api_client
        .put(format!("{}/api/v4/posts/{}/patch", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "genuine edit" }))
        .send()
        .await
        .expect("patch")
        .json()
        .await
        .expect("patch json");

    let history = patched["edit_history"].as_array().expect("history");
    assert_eq!(history.len(), 1, "only the genuine revision is recorded");
    assert_eq!(history[0]["message"], "original");
}

#[tokio::test]
async fn scheduled_post_props_do_not_persist_client_edit_history() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8scheduled").await;
    add_to_team(&app, team_id, alice.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-sched", "Scheduled", "public").await;
    add_channel_member(&app, channel_id, alice.uuid).await;

    let forged = json!({ "edit_history": [{ "timestamp": 1, "message": "x" }], "keep": true });
    let scheduled_at = chrono::Utc::now().timestamp_millis() + 60_000;

    let created: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts/schedule", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": "later",
            "scheduled_at": scheduled_at,
            "props": forged
        }))
        .send()
        .await
        .expect("schedule")
        .json()
        .await
        .expect("schedule json");
    assert!(created["props"].get("edit_history").is_none());
    assert_eq!(created["props"]["keep"], true);

    let scheduled_id = created["id"].as_str().expect("scheduled id").to_string();
    let updated: serde_json::Value = app
        .api_client
        .put(format!(
            "{}/api/v4/posts/schedule/{}",
            app.address, scheduled_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({
            "id": scheduled_id,
            "user_id": alice.mm_id,
            "channel_id": channel_id.to_string(),
            "message": "later still",
            "scheduled_at": scheduled_at,
            "props": forged
        }))
        .send()
        .await
        .expect("update scheduled")
        .json()
        .await
        .expect("update scheduled json");
    assert!(updated["props"].get("edit_history").is_none());
    assert_eq!(updated["props"]["keep"], true);
}

#[tokio::test]
async fn malformed_edit_history_is_normalized_on_edit() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8malformed").await;
    add_to_team(&app, team_id, alice.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-malformed", "Malformed", "public").await;
    add_channel_member(&app, channel_id, alice.uuid).await;

    let post: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": "original" }))
        .send()
        .await
        .expect("post")
        .json()
        .await
        .expect("post json");
    let post_id = parse_mm_or_uuid(post["id"].as_str().expect("post id")).expect("post uuid");

    sqlx::query(
        "UPDATE posts SET props = jsonb_build_object('edit_history', 'not-an-array', 'keep', 'yes') WHERE id = $1",
    )
    .bind(post_id)
    .execute(&app.db_pool)
    .await
    .expect("malformed props update");

    let fetched: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/posts/{}",
            app.address,
            post["id"].as_str().unwrap()
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("get post")
        .json()
        .await
        .expect("get post json");
    assert!(
        edit_history(&fetched).is_empty(),
        "malformed history must map to an empty array"
    );

    let patched: serde_json::Value = app
        .api_client
        .put(format!(
            "{}/api/v4/posts/{}/patch",
            app.address,
            post["id"].as_str().unwrap()
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "edited" }))
        .send()
        .await
        .expect("patch")
        .json()
        .await
        .expect("patch json");

    let history = patched["edit_history"].as_array().expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0]["message"], "original");
    assert_eq!(patched["props"]["keep"], "yes");
}

#[tokio::test]
async fn no_op_edit_does_not_advance_the_next_history_timestamp() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8noop").await;
    add_to_team(&app, team_id, alice.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-noop", "No-op", "public").await;
    add_channel_member(&app, channel_id, alice.uuid).await;

    let post: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": "original" }))
        .send()
        .await
        .expect("post")
        .json()
        .await
        .expect("post json");
    let post_id = post["id"].as_str().expect("post id").to_string();
    let created_at = post["create_at"].as_i64().expect("create_at");

    let no_op: serde_json::Value = app
        .api_client
        .put(format!("{}/api/v4/posts/{}/patch", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "original" }))
        .send()
        .await
        .expect("no-op patch")
        .json()
        .await
        .expect("no-op json");
    assert_eq!(no_op["edit_at"], 0, "no-op must not mark the post edited");
    assert!(edit_history(&no_op).is_empty());

    let first_edit: serde_json::Value = app
        .api_client
        .put(format!("{}/api/v4/posts/{}/patch", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "first edit" }))
        .send()
        .await
        .expect("first edit")
        .json()
        .await
        .expect("first edit json");
    let first_history = first_edit["edit_history"].as_array().expect("history");
    assert_eq!(first_history.len(), 1);
    assert_eq!(
        first_history[0]["timestamp"].as_i64(),
        Some(created_at),
        "the superseded revision keeps the original save time"
    );
    let first_edit_at = first_edit["edit_at"].as_i64().expect("edit_at");

    let second_edit: serde_json::Value = app
        .api_client
        .put(format!("{}/api/v4/posts/{}/patch", app.address, post_id))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "message": "second edit" }))
        .send()
        .await
        .expect("second edit")
        .json()
        .await
        .expect("second edit json");
    let history = second_edit["edit_history"].as_array().expect("history");
    assert_eq!(history.len(), 2, "each previous revision is appended once");
    assert_eq!(history[0]["message"], "original");
    assert_eq!(history[1]["message"], "first edit");
    assert_eq!(history[1]["timestamp"].as_i64(), Some(first_edit_at));
    assert!(
        history[0]["timestamp"].as_i64() < history[1]["timestamp"].as_i64(),
        "history must stay ordered"
    );
}

#[tokio::test]
async fn soft_deleted_author_remains_a_thread_participant() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8deletedalice").await;
    let bob = register_user(&app, org_id, "e1t8deletedbob").await;
    add_to_team(&app, team_id, alice.uuid).await;
    add_to_team(&app, team_id, bob.uuid).await;
    let channel_id = insert_channel(&app, team_id, "e1t8-deleted", "Deleted", "public").await;
    add_channel_member(&app, channel_id, alice.uuid).await;
    add_channel_member(&app, channel_id, bob.uuid).await;

    let root: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": "root" }))
        .send()
        .await
        .expect("root post")
        .json()
        .await
        .expect("root json");
    let root_id = root["id"].as_str().expect("root id").to_string();

    app.api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", bob.token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": "reply",
            "root_id": root_id
        }))
        .send()
        .await
        .expect("reply post");

    sqlx::query("UPDATE users SET deleted_at = NOW() WHERE id = $1")
        .bind(bob.uuid)
        .execute(&app.db_pool)
        .await
        .expect("soft delete bob");

    let detail: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}",
            app.address, alice.mm_id, team_id, root_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("thread detail")
        .json()
        .await
        .expect("thread detail json");

    let participants = detail["participants"].as_array().expect("participants");
    assert_eq!(participants.len(), 2, "deleted authors must not vanish");
    let deleted = participants
        .iter()
        .find(|user| user["id"].as_str() == Some(bob.mm_id.as_str()))
        .expect("deleted participant");
    assert_eq!(deleted["username"], "Deleted user");
    assert!(
        deleted["delete_at"].as_i64().unwrap_or_default() > 0,
        "soft-deleted participants expose delete_at"
    );
    assert_eq!(deleted["email"], "");
}

#[tokio::test]
async fn outsider_cannot_read_thread_detail_or_see_it_in_the_list() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8outsideralice").await;
    let bob = register_user(&app, org_id, "e1t8outsiderbob").await;
    let charlie = register_user(&app, org_id, "e1t8outsidercharlie").await;
    for user in [&alice, &bob, &charlie] {
        add_to_team(&app, team_id, user.uuid).await;
    }
    let channel_id = insert_channel(&app, team_id, "e1t8-private", "Private", "private").await;
    add_channel_member(&app, channel_id, alice.uuid).await;
    add_channel_member(&app, channel_id, bob.uuid).await;

    let root: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", alice.token))
        .json(&json!({ "channel_id": channel_id.to_string(), "message": "root" }))
        .send()
        .await
        .expect("root post")
        .json()
        .await
        .expect("root json");
    let root_id = root["id"].as_str().expect("root id").to_string();

    app.api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", bob.token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": "reply",
            "root_id": root_id
        }))
        .send()
        .await
        .expect("reply post");

    // Charlie followed while still a member; membership was then revoked.
    for user_id in [alice.uuid, charlie.uuid] {
        sqlx::query(
            "INSERT INTO thread_memberships (user_id, post_id, following) VALUES ($1, $2, true)",
        )
        .bind(user_id)
        .bind(parse_mm_or_uuid(&root_id).expect("root uuid"))
        .execute(&app.db_pool)
        .await
        .expect("thread membership");
    }

    let detail = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}",
            app.address, charlie.mm_id, team_id, root_id
        ))
        .header("Authorization", format!("Bearer {}", charlie.token))
        .send()
        .await
        .expect("outsider detail");
    assert_eq!(
        403,
        detail.status().as_u16(),
        "same semantics as post detail for non-members"
    );

    let list: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            app.address, charlie.mm_id, team_id
        ))
        .header("Authorization", format!("Bearer {}", charlie.token))
        .send()
        .await
        .expect("outsider list")
        .json()
        .await
        .expect("outsider list json");
    assert_eq!(
        list["threads"].as_array().map(Vec::len),
        Some(0),
        "revoked membership must hide the thread and participants"
    );
    assert_eq!(list["total"], 0);

    let member_list: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads",
            app.address, alice.mm_id, team_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("member list")
        .json()
        .await
        .expect("member list json");
    let threads = member_list["threads"].as_array().expect("threads");
    assert_eq!(threads.len(), 1, "members still see the thread");
    assert_eq!(threads[0]["participants"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn team_thread_list_filters_channel_membership_before_pagination() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8pagealice").await;
    let bob = register_user(&app, org_id, "e1t8pagebob").await;
    add_to_team(&app, team_id, alice.uuid).await;
    add_to_team(&app, team_id, bob.uuid).await;

    let accessible = insert_channel(&app, team_id, "e1t8-page-old", "Old", "public").await;
    let inaccessible = insert_channel(&app, team_id, "e1t8-page-new", "New", "private").await;
    add_channel_member(&app, accessible, alice.uuid).await;
    add_channel_member(&app, inaccessible, bob.uuid).await;

    let accessible_root = Uuid::new_v4();
    let inaccessible_root = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO posts (id, channel_id, user_id, message, created_at) VALUES ($1, $2, $3, 'old root', NOW() - INTERVAL '2 hours')",
    )
    .bind(accessible_root)
    .bind(accessible)
    .bind(alice.uuid)
    .execute(&app.db_pool)
    .await
    .expect("accessible root");
    sqlx::query(
        "INSERT INTO posts (id, channel_id, user_id, message, created_at) VALUES ($1, $2, $3, 'new root', NOW())",
    )
    .bind(inaccessible_root)
    .bind(inaccessible)
    .bind(bob.uuid)
    .execute(&app.db_pool)
    .await
    .expect("inaccessible root");

    // Alice still follows both threads, but only remains a member of the older channel.
    for root_id in [accessible_root, inaccessible_root] {
        sqlx::query(
            "INSERT INTO thread_memberships (user_id, post_id, following) VALUES ($1, $2, true)",
        )
        .bind(alice.uuid)
        .bind(root_id)
        .execute(&app.db_pool)
        .await
        .expect("thread membership");
    }

    let list: serde_json::Value = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads?per_page=1",
            app.address, alice.mm_id, team_id
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("thread list")
        .json()
        .await
        .expect("thread list json");

    let threads = list["threads"].as_array().expect("threads");
    assert_eq!(
        threads.len(),
        1,
        "membership filtering must happen before LIMIT: {list}"
    );
    assert_eq!(
        threads[0]["id"],
        encode_mm_id(accessible_root),
        "the accessible older thread must occupy the page"
    );
    assert_eq!(list["total"], 1, "total must match the visible threads");

    let outsider_detail = app
        .api_client
        .get(format!(
            "{}/api/v4/users/{}/teams/{}/threads/{}",
            app.address,
            alice.mm_id,
            team_id,
            encode_mm_id(inaccessible_root)
        ))
        .header("Authorization", format!("Bearer {}", alice.token))
        .send()
        .await
        .expect("outsider detail");
    assert_eq!(
        403,
        outsider_detail.status().as_u16(),
        "outsider must still be denied the inaccessible thread"
    );
}
