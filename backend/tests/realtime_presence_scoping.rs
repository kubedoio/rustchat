#![allow(clippy::needless_borrows_for_generic_args)]

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use uuid::Uuid;

use crate::common::spawn_app;

mod common;

type WsClient =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

#[tokio::test]
async fn presence_updates_are_scoped_to_shared_team_audience() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "Presence Scoping Org").await;
    let suffix = Uuid::new_v4().simple().to_string();

    let (token_a, user_a) = register_and_login(
        &app,
        org_id,
        &format!("presence_scope_a_{suffix}"),
        &format!("presence_scope_a_{suffix}@example.com"),
    )
    .await;
    let (token_b, user_b) = register_and_login(
        &app,
        org_id,
        &format!("presence_scope_b_{suffix}"),
        &format!("presence_scope_b_{suffix}@example.com"),
    )
    .await;
    let (token_c, _user_c) = register_and_login(
        &app,
        org_id,
        &format!("presence_scope_c_{suffix}"),
        &format!("presence_scope_c_{suffix}@example.com"),
    )
    .await;

    // A and B share a team; C shares none with either.
    ensure_team_membership(&app, org_id, &[user_a, user_b]).await;

    let mut ws_a = connect_ws_v4(&app.address, &token_a).await;
    app.wait_for_event(&mut ws_a, "hello", 5000).await;
    let mut ws_b = connect_ws_v4(&app.address, &token_b).await;
    app.wait_for_event(&mut ws_b, "hello", 5000).await;
    let mut ws_c = connect_ws_v4(&app.address, &token_c).await;
    app.wait_for_event(&mut ws_c, "hello", 5000).await;

    let update = app
        .api_client
        .put(format!("{}/api/v4/users/me/status", app.address))
        .header("Authorization", format!("Bearer {token_a}"))
        .json(&json!({
            "user_id": encode_mm_id(user_a),
            "status": "away"
        }))
        .send()
        .await
        .expect("status update should succeed");
    assert_eq!(update.status(), StatusCode::OK);

    let expected_user = encode_mm_id(user_a);

    let event_a =
        wait_for_status_change_for_user(&mut ws_a, user_a, "away", Duration::from_secs(5)).await;
    assert_eq!(event_a["user_id"], expected_user);
    assert_eq!(event_a["status"], "away");

    let event_b =
        wait_for_status_change_for_user(&mut ws_b, user_a, "away", Duration::from_secs(5)).await;
    assert_eq!(event_b["user_id"], expected_user);
    assert_eq!(event_b["status"], "away");

    assert!(
        wait_for_absent_status_change_for_user(&mut ws_c, user_a, Duration::from_millis(1000))
            .await
            .is_none(),
        "C shares no team with A and must not receive A's status_change"
    );

    let _ = ws_a.close(None).await;
    let _ = ws_b.close(None).await;
    let _ = ws_c.close(None).await;
}

async fn wait_for_status_change_for_user(
    ws: &mut WsClient,
    expected_user_id: Uuid,
    expected_status: &str,
    within: Duration,
) -> Value {
    let deadline = Instant::now() + within;
    let expected_user_mm_id = encode_mm_id(expected_user_id);

    loop {
        let now = Instant::now();
        assert!(
            now < deadline,
            "timed out waiting for status_change for user {expected_user_mm_id}"
        );

        let timeout_left = deadline.saturating_duration_since(now);
        let message = tokio::time::timeout(timeout_left, ws.next())
            .await
            .expect("timeout while waiting for websocket frame")
            .expect("websocket closed unexpectedly")
            .expect("websocket frame should be valid");

        if let Message::Text(text) = message {
            let parsed: Value = serde_json::from_str(&text).expect("frame should be valid JSON");
            if parsed["event"] == "status_change"
                && parsed["data"]["user_id"] == expected_user_mm_id
                && parsed["data"]["status"] == expected_status
            {
                return parsed["data"].clone();
            }
        }
    }
}

/// Read frames until the deadline and return the status_change for the subject
/// if one shows up; `None` means the bounded window elapsed without it.
async fn wait_for_absent_status_change_for_user(
    ws: &mut WsClient,
    expected_user_id: Uuid,
    within: Duration,
) -> Option<Value> {
    let deadline = Instant::now() + within;
    let expected_user_mm_id = encode_mm_id(expected_user_id);

    loop {
        let now = Instant::now();
        if now >= deadline {
            return None;
        }

        let timeout_left = deadline.saturating_duration_since(now);
        let message = match tokio::time::timeout(timeout_left, ws.next()).await {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(error))) => {
                panic!("websocket frame error while waiting for absence: {error}")
            }
            Ok(None) => panic!("websocket closed before the absence window elapsed"),
            Err(_) => return None,
        };

        if let Message::Text(text) = message {
            let parsed: Value = serde_json::from_str(&text).expect("frame should be valid JSON");
            if parsed["event"] == "status_change"
                && parsed["data"]["user_id"] == expected_user_mm_id
            {
                return Some(parsed["data"].clone());
            }
        }
    }
}

async fn insert_org(app: &common::TestApp, name: &str) -> Uuid {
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
    app: &common::TestApp,
    org_id: Uuid,
    username: &str,
    email: &str,
) -> (String, Uuid) {
    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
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
        .json(&json!({
            "login_id": email,
            "password": "Password123!",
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
        .json::<Value>()
        .await
        .expect("me response should be JSON");

    let user_id = me["id"]
        .as_str()
        .and_then(rustchat::mattermost_compat::id::parse_mm_or_uuid)
        .expect("user id should parse");

    (token, user_id)
}

async fn ensure_team_membership(app: &common::TestApp, org_id: Uuid, user_ids: &[Uuid]) {
    let team_id = Uuid::new_v4();
    let team_name = format!("presence-scope-{}", &team_id.simple().to_string()[..8]);

    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(&team_name)
    .bind("Presence Scope Team")
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    for user_id in user_ids {
        sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
            .bind(team_id)
            .bind(*user_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to create team membership");
    }
}

async fn connect_ws_v4(base_http_url: &str, token: &str) -> WsClient {
    let ws_base = base_http_url.replacen("http://", "ws://", 1);
    let ws_url = format!("{ws_base}/api/v4/websocket");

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
