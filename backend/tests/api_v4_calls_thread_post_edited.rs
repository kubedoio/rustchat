use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use rustchat::constants::ROLE_CHANNEL_ADMIN;
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp, WsStream};

mod common;

#[tokio::test]
async fn calls_mobile_end_emits_post_edited_with_thread_and_end_at() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "Calls Mobile End Event Org").await;
    let (token_a, user_a, _password_a) =
        register_and_login(&app, org_id, "mobile_end_a", "mobile_end_a@example.com").await;
    let (token_b, user_b, _password_b) =
        register_and_login(&app, org_id, "mobile_end_b", "mobile_end_b@example.com").await;
    let channel_id = create_team_and_channel_with_members(&app, org_id, &[user_a, user_b]).await;

    // Promote user_a to channel admin so they can manage calls in this channel.
    sqlx::query("UPDATE channel_members SET role = $1 WHERE channel_id = $2 AND user_id = $3")
        .bind(ROLE_CHANNEL_ADMIN)
        .bind(channel_id)
        .bind(user_a)
        .execute(&app.db_pool)
        .await
        .expect("failed to promote user to channel admin");

    let mut ws = connect_ws(&app.address, &token_a).await;
    wait_for_event(&mut ws, "hello", Duration::from_secs(5)).await;
    subscribe_channel(&mut ws, channel_id).await;
    let _ = wait_for_event(&mut ws, "channel_subscribed", Duration::from_secs(5)).await;

    let start = app
        .api_client
        .post(format!(
            "{}/api/v4/plugins/com.mattermost.calls/calls/{}/start",
            app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("start call request failed");
    assert_eq!(start.status(), StatusCode::OK);

    let join = app
        .api_client
        .post(format!(
            "{}/api/v4/plugins/com.mattermost.calls/calls/{}/join",
            app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {token_b}"))
        .send()
        .await
        .expect("join call request failed");
    assert_eq!(join.status(), StatusCode::OK);

    let channel_state = app
        .api_client
        .get(format!(
            "{}/api/v4/plugins/com.mattermost.calls/{}?mobilev2=true",
            app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("get channel state request failed");
    assert_eq!(channel_state.status(), StatusCode::OK);
    let channel_state_body: serde_json::Value =
        channel_state.json().await.expect("channel state JSON");
    assert!(channel_state_body["enabled"].as_bool().unwrap());
    assert!(channel_state_body["call"].is_object());
    let thread_id = channel_state_body["call"]["thread_id"]
        .as_str()
        .expect("mobile channel state should include thread_id")
        .to_string();
    assert!(!thread_id.is_empty(), "thread_id should not be empty");

    let pre_end_thread = app
        .api_client
        .get(format!("{}/api/v4/posts/{}/thread", app.address, thread_id))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("get call thread request failed");
    assert_eq!(pre_end_thread.status(), StatusCode::OK);

    let end_ok = app
        .api_client
        .post(format!(
            "{}/api/v4/plugins/com.mattermost.calls/calls/{}/end",
            app.address, channel_id
        ))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("end call request failed");
    assert_eq!(end_ok.status(), StatusCode::OK);
    let end_body: serde_json::Value = end_ok.json().await.expect("end JSON");
    assert_eq!(end_body["status"], "OK");

    let post_edited = wait_for_event(&mut ws, "post_edited", Duration::from_secs(5)).await;
    let edited_post_json = post_edited["post"]
        .as_str()
        .expect("post_edited should include serialized post");
    let edited_post: serde_json::Value =
        serde_json::from_str(edited_post_json).expect("post_edited post should be valid JSON");
    assert_eq!(
        edited_post["id"].as_str(),
        Some(thread_id.as_str()),
        "post_edited should target the call thread post"
    );
    assert!(
        edited_post["props"]["end_at"].as_i64().unwrap_or(0) > 0,
        "post_edited should include call end timestamp"
    );

    let ended_thread = app
        .api_client
        .get(format!("{}/api/v4/posts/{}/thread", app.address, thread_id))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("get ended call thread request failed");
    assert_eq!(ended_thread.status(), StatusCode::OK);
    let ended_thread_body: serde_json::Value =
        ended_thread.json().await.expect("ended thread JSON");
    let ended_post = ended_thread_body["posts"]
        .get(&thread_id)
        .expect("thread root post should exist after call end");
    let ended_at = ended_post["props"]["end_at"]
        .as_i64()
        .expect("call thread post should contain numeric end_at");
    assert!(
        ended_at > 0,
        "call thread post end_at should be set once the call ends"
    );
}

async fn insert_org(app: &TestApp, name: &str) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(name)
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");
    org_id
}

async fn register_and_login(
    app: &TestApp,
    org_id: Uuid,
    username: &str,
    email: &str,
) -> (String, Uuid, String) {
    let password = format!("Pwd{}!", Uuid::new_v4().simple());

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&serde_json::json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request failed")
        .error_for_status()
        .expect("register should succeed");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&serde_json::json!({
            "login_id": email,
            "password": password,
        }))
        .send()
        .await
        .expect("login request failed")
        .error_for_status()
        .expect("login should succeed");

    let token = login
        .headers()
        .get("Token")
        .and_then(|v| v.to_str().ok())
        .expect("token header missing")
        .to_string();

    let me = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("me request failed")
        .error_for_status()
        .expect("me should succeed")
        .json::<serde_json::Value>()
        .await
        .expect("me response should be JSON");

    let user_id = me["id"]
        .as_str()
        .and_then(parse_mm_or_uuid)
        .expect("user id should parse");

    (token, user_id, password)
}

async fn create_team_and_channel_with_members(app: &TestApp, org_id: Uuid, users: &[Uuid]) -> Uuid {
    let suffix = Uuid::new_v4().to_string().replace('-', "");
    let team_id = Uuid::new_v4();
    let channel_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("team_{suffix}"))
    .bind(format!("Team {suffix}"))
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    sqlx::query(
        "INSERT INTO channels (id, team_id, name, type) VALUES ($1, $2, $3, $4::channel_type)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("channel_{suffix}"))
    .bind("public")
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");

    for user_id in users {
        sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
            .bind(team_id)
            .bind(user_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to add team member");

        sqlx::query("INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')")
            .bind(channel_id)
            .bind(user_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to add channel member");
    }

    channel_id
}

async fn connect_ws(base_http_url: &str, token: &str) -> WsStream {
    let ws_base = base_http_url.replacen("http://", "ws://", 1);
    let ws_url = format!("{ws_base}/api/v1/ws");
    let mut request = ws_url
        .into_client_request()
        .expect("websocket request should be valid");
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(token).expect("valid websocket subprotocol token"),
    );
    let (ws_stream, _) = connect_async(request)
        .await
        .expect("websocket connection should succeed");
    ws_stream
}

async fn wait_for_event(
    ws: &mut WsStream,
    expected_event: &str,
    within: Duration,
) -> serde_json::Value {
    let deadline = Instant::now() + within;

    loop {
        let now = Instant::now();
        assert!(
            now < deadline,
            "timed out waiting for websocket event {expected_event}"
        );

        let timeout_left = deadline.saturating_duration_since(now);
        let message = tokio::time::timeout(timeout_left, ws.next())
            .await
            .expect("timeout while waiting for websocket frame")
            .expect("websocket closed unexpectedly")
            .expect("websocket frame should be valid");

        if let Message::Text(text) = message {
            let parsed: serde_json::Value =
                serde_json::from_str(&text).expect("frame should be valid JSON");
            if parsed["event"] == expected_event {
                return parsed["data"].clone();
            }
        }
    }
}

async fn subscribe_channel(ws: &mut WsStream, channel_id: Uuid) {
    let command = serde_json::json!({
        "type": "command",
        "event": "subscribe_channel",
        "channel_id": channel_id,
        "data": {},
    });
    ws.send(Message::Text(command.to_string()))
        .await
        .expect("subscribe command should be sent");
}
