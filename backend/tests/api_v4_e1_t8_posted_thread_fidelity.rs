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

#[tokio::test]
async fn posted_event_carries_real_channel_and_sender_identity() {
    let app = spawn_app().await;
    let (org_id, team_id) = create_org_and_team(&app).await;
    let alice = register_user(&app, org_id, "e1t8alice").await;
    add_to_team(&app, team_id, alice.uuid).await;

    let cases = [
        ("public", "O", true),
        ("private", "P", true),
        ("direct", "D", false),
    ];

    for (channel_type_db, expected_type, has_team) in cases {
        let suffix = format!("e1t8-{channel_type_db}");
        let channel_id = insert_channel(
            &app,
            team_id,
            &suffix,
            &format!("{channel_type_db} display"),
            channel_type_db,
        )
        .await;

        let post = mm::Post {
            id: encode_mm_id(Uuid::new_v4()),
            create_at: 1_739_500_000_000,
            update_at: 1_739_500_000_000,
            delete_at: 0,
            edit_at: 0,
            user_id: alice.mm_id.clone(),
            channel_id: encode_mm_id(channel_id),
            root_id: String::new(),
            original_id: String::new(),
            message: "hello".to_string(),
            post_type: String::new(),
            props: json!({}),
            hashtags: String::new(),
            file_ids: Vec::new(),
            pending_post_id: String::new(),
            metadata: None,
            is_bot: false,
            edit_history: Vec::new(),
        };

        let posted = build_posted_data(
            &app.db_pool,
            channel_id,
            post,
            Some("e1t8alice".to_string()),
        )
        .await;

        assert_eq!(posted.channel_type, expected_type, "{channel_type_db} type");
        assert_eq!(posted.channel_name, suffix, "{channel_type_db} name");
        assert_eq!(
            posted.channel_display_name,
            format!("{channel_type_db} display"),
            "{channel_type_db} display name"
        );
        assert_eq!(posted.sender_name, "e1t8alice", "{channel_type_db} sender");
        if has_team {
            assert_eq!(posted.team_id, encode_mm_id(team_id));
        } else {
            assert!(posted.team_id.is_empty(), "DM must not advertise a team");
        }

        let env = WsEnvelope::event(EventType::MessageCreated, posted, Some(channel_id))
            .with_broadcast(WsBroadcast {
                channel_id: Some(channel_id),
                team_id: None,
                user_id: None,
                exclude_user_id: None,
            });
        let mapped = rustchat::api::v4::websocket::map_envelope_to_mm(&env)
            .expect("posted event should map");
        assert_eq!(mapped.data["channel_type"], expected_type);
        assert_eq!(mapped.data["channel_name"], suffix);
        assert_eq!(mapped.data["sender_name"], "e1t8alice");
    }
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

    let reply: serde_json::Value = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {}", bob.token))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": "reply",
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
