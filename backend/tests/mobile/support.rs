#![allow(dead_code)]
//! Shared helpers for the J3 posts, J4 interactions/files and J9 reconnect
//! mobile journeys.

use std::time::{Duration, Instant};

use futures_util::StreamExt;
use reqwest::{Method, StatusCode};
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::Value;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};
use uuid::Uuid;

use crate::common::WsStream;
use crate::harness::{
    add_channel_member, add_team_member, create_channel, create_org, create_team, login_v4,
    register_user, ChannelRef, MobileUser, TestApp,
};

pub struct Journey {
    pub app: TestApp,
    pub org_id: Uuid,
    pub team_id: Uuid,
    pub team_mm: String,
    pub channel: ChannelRef,
    pub user_a: MobileUser,
    pub user_b: MobileUser,
    pub outsider: MobileUser,
    pub token_a: String,
    pub token_b: String,
    pub token_outsider: String,
}

/// Create an org, a team with A and B, a public channel with A and B, and an
/// outsider who is a member of neither the team nor the channel.
pub async fn setup_journey(label: &str) -> Journey {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, label).await;
    let user_a = register_user(&app, org_id, "journey_alpha").await;
    let user_b = register_user(&app, org_id, "journey_bravo").await;
    let outsider = register_user(&app, org_id, "journey_outsider").await;
    let team_id = create_team(&app, org_id, &user_a).await;
    add_team_member(&app, team_id, &user_b).await;
    let token_a = login_v4(&app, &user_a).await;
    let token_b = login_v4(&app, &user_b).await;
    let token_outsider = login_v4(&app, &outsider).await;
    let channel = create_channel(&app, &token_a, team_id, "journey", "Journey Channel", "O").await;
    add_channel_member(&app, &token_a, &channel, &user_b).await;
    let team_mm = encode_mm_id(team_id);
    Journey {
        app,
        org_id,
        team_id,
        team_mm,
        channel,
        user_a,
        user_b,
        outsider,
        token_a,
        token_b,
        token_outsider,
    }
}

async fn read_json(response: reqwest::Response) -> (StatusCode, Value) {
    let status = response.status();
    let text = response.text().await.expect("read response body");
    let body = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text)
            .unwrap_or_else(|err| panic!("invalid JSON response ({status}): {err}: {text}"))
    };
    (status, body)
}

/// Authenticated JSON request against the real backend. Empty bodies become
/// `Value::Null`.
pub async fn http_json(
    app: &TestApp,
    token: &str,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> (StatusCode, Value) {
    let mut request = app
        .api_client
        .request(method, format!("{}{}", app.address, path))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(body);
    }
    let response = request
        .send()
        .await
        .unwrap_or_else(|err| panic!("request to {path} failed: {err}"));
    read_json(response).await
}

pub async fn get_json(app: &TestApp, token: &str, path: &str) -> (StatusCode, Value) {
    http_json(app, token, Method::GET, path, None).await
}

pub async fn post_json(
    app: &TestApp,
    token: &str,
    path: &str,
    body: &Value,
) -> (StatusCode, Value) {
    http_json(app, token, Method::POST, path, Some(body)).await
}

pub async fn put_json(app: &TestApp, token: &str, path: &str, body: &Value) -> (StatusCode, Value) {
    http_json(app, token, Method::PUT, path, Some(body)).await
}

pub async fn delete_json(app: &TestApp, token: &str, path: &str) -> (StatusCode, Value) {
    http_json(app, token, Method::DELETE, path, None).await
}

/// DELETE with a JSON body (for routes such as device detach that require one).
pub async fn delete_json_with_body(
    app: &TestApp,
    token: &str,
    path: &str,
    body: &Value,
) -> (StatusCode, Value) {
    http_json(app, token, Method::DELETE, path, Some(body)).await
}

pub struct WsClient {
    ws: WsStream,
}

async fn connect_ws_inner(
    app: &TestApp,
    token: &str,
    connection_id: Option<&str>,
    sequence_number: Option<i64>,
) -> WsClient {
    let ws_base = app.address.replacen("http://", "ws://", 1);
    let mut url = reqwest::Url::parse(&format!("{ws_base}/api/v4/websocket"))
        .expect("websocket URL should be valid");
    {
        let mut pairs = url.query_pairs_mut();
        if let Some(connection_id) = connection_id {
            pairs.append_pair("connection_id", connection_id);
        }
        if let Some(sequence_number) = sequence_number {
            pairs.append_pair("sequence_number", &sequence_number.to_string());
        }
    }
    let mut request = url
        .as_str()
        .into_client_request()
        .expect("websocket request should be valid");
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(token).expect("valid websocket subprotocol token"),
    );
    let (ws, _) = connect_async(request)
        .await
        .expect("websocket connection should succeed");
    WsClient { ws }
}

pub async fn connect_ws(
    app: &TestApp,
    token: &str,
    connection_id: Option<&str>,
    sequence_number: Option<i64>,
) -> WsClient {
    connect_ws_inner(app, token, connection_id, sequence_number).await
}

impl WsClient {
    async fn next_envelope_until(&mut self, deadline: Instant, context: &str) -> Value {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for websocket {context}"
            );
            let message = match tokio::time::timeout(remaining, self.ws.next()).await {
                Err(_) => panic!("timed out waiting for websocket {context}"),
                Ok(None) => panic!("websocket closed while waiting for {context}"),
                Ok(Some(Err(err))) => {
                    panic!("websocket frame error while waiting for {context}: {err}")
                }
                Ok(Some(Ok(message))) => message,
            };
            match message {
                Message::Text(text) => {
                    return serde_json::from_str(&text).unwrap_or_else(|err| {
                        panic!("invalid websocket JSON while waiting for {context}: {err}: {text}")
                    });
                }
                Message::Close(frame) => {
                    panic!("websocket closed while waiting for {context}: {frame:?}")
                }
                _ => continue,
            }
        }
    }

    /// Return the full raw envelope (including `seq`), preserving frame order.
    pub async fn next_envelope(&mut self, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        self.next_envelope_until(deadline, "envelope").await
    }

    /// Return the next envelope whose `event` matches, preserving frame order.
    pub async fn wait_event(&mut self, event: &str, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        let context = format!("event {event}");
        loop {
            let envelope = self.next_envelope_until(deadline, &context).await;
            if envelope["event"] == event {
                return envelope;
            }
        }
    }

    /// Close the websocket, ignoring transport errors during cleanup.
    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

/// Poll `GET /api/v4/users/{user}/status` until presence is no longer online.
pub async fn wait_user_offline(app: &TestApp, user: &MobileUser, token: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    let path = format!("/api/v4/users/{}/status", user.mm_id);
    tokio::task::yield_now().await;
    loop {
        let (status, body) = get_json(app, token, &path).await;
        if status == StatusCode::OK && body["status"] != "online" {
            return body;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {} to leave online status; last response ({status}): {body}",
            user.mm_id
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Upload a valid PNG of exact `width` x `height` through the v4 multipart
/// `/files` endpoint, with `channel_id` before the `files` part.
pub async fn upload_png(
    app: &TestApp,
    token: &str,
    channel_mm_id: &str,
    filename: &str,
    width: u32,
    height: u32,
) -> (StatusCode, Value) {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([255, 0, 0, 255]));
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png_bytes, image::ImageFormat::Png)
        .expect("encode PNG fixture");
    let part = reqwest::multipart::Part::bytes(png_bytes.into_inner())
        .file_name(filename.to_string())
        .mime_str("image/png")
        .expect("valid multipart mime type");
    let form = reqwest::multipart::Form::new()
        .text("channel_id", channel_mm_id.to_string())
        .part("files", part);
    let response = app
        .api_client
        .post(format!("{}/api/v4/files", app.address))
        .bearer_auth(token)
        .multipart(form)
        .send()
        .await
        .expect("upload png");
    read_json(response).await
}
