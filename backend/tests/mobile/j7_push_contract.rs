//! J7 push proxy contract: real backend -> push-proxy payload and deep-link
//! encoding for message and call ringing notifications.

use std::sync::{Arc, Mutex};

use axum::{extract::State, routing::post, Json, Router};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use rustchat::mattermost_compat::id::encode_mm_id;
use rustchat::services::push_notifications::{
    send_call_ringing_notification, send_message_notification,
};

use crate::harness::{assert_shape, filled, fixture, TestApp};
use crate::support::{http_json, setup_journey, Journey};

#[derive(Clone, Default)]
struct ProxyCapture {
    requests: Arc<Mutex<Vec<Value>>>,
}

impl ProxyCapture {
    fn clear(&self) {
        self.requests.lock().expect("capture lock").clear();
    }

    fn take_for_tokens(&self, tokens: &[String]) -> Vec<Value> {
        let mut requests = self.requests.lock().expect("capture lock");
        let matched = requests
            .iter()
            .filter(|request| {
                request["token"]
                    .as_str()
                    .is_some_and(|token| tokens.iter().any(|expected| expected == token))
            })
            .cloned()
            .collect();
        requests.retain(|request| {
            !request["token"]
                .as_str()
                .is_some_and(|token| tokens.iter().any(|expected| expected == token))
        });
        matched
    }
}

async fn capture_send(State(capture): State<ProxyCapture>, Json(body): Json<Value>) -> Json<Value> {
    capture.requests.lock().expect("capture lock").push(body);
    Json(json!({"status": "ok"}))
}

async fn start_proxy_stub() -> (String, ProxyCapture, tokio::task::JoinHandle<()>) {
    let capture = ProxyCapture::default();
    let router = Router::new()
        .route("/send", post(capture_send))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind push proxy stub");
    let address = format!("http://{}", listener.local_addr().expect("stub address"));
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (address, capture, handle)
}

// `RUSTCHAT_PUSH_PROXY_URL` is process-global. The guard restores it, and
// capture is filtered to this test's unique device tokens so concurrent pushes
// from other tests cannot affect assertions.
struct PushProxyEnvGuard {
    previous: Option<std::ffi::OsString>,
}

impl PushProxyEnvGuard {
    fn set(url: &str) -> Self {
        let previous = std::env::var_os("RUSTCHAT_PUSH_PROXY_URL");
        std::env::set_var("RUSTCHAT_PUSH_PROXY_URL", url);
        Self { previous }
    }
}

impl Drop for PushProxyEnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var("RUSTCHAT_PUSH_PROXY_URL", value),
            None => std::env::remove_var("RUSTCHAT_PUSH_PROXY_URL"),
        }
    }
}

async fn register_device(journey: &Journey, platform_prefix: &str, token: &str) {
    let device_id = format!("{platform_prefix}:{token}");
    let body = filled(
        fixture("notifications.json", "device_request"),
        &[
            ("__DEVICE_ID__", device_id.as_str()),
            ("__TOKEN__", "ignored"),
            ("__PLATFORM__", "ignored"),
        ],
    );
    let (status, response) = http_json(
        &journey.app,
        &journey.token_a,
        Method::POST,
        "/api/v4/users/sessions/device",
        Some(&body),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "register device: {response}");
    assert_eq!(response, json!({"status": "OK"}));
}

async fn set_site_url(app: &TestApp, value: &str) -> String {
    let previous: String = sqlx::query_scalar(
        "SELECT COALESCE(site->>'site_url', '') FROM server_config WHERE id = 'default'",
    )
    .fetch_one(&app.db_pool)
    .await
    .expect("read site_url");
    sqlx::query(
        "UPDATE server_config \
         SET site = jsonb_set(COALESCE(site, '{}'::jsonb), '{site_url}', to_jsonb($1::text), true) \
         WHERE id = 'default'",
    )
    .bind(value)
    .execute(&app.db_pool)
    .await
    .expect("set site_url");
    previous
}

fn assert_exact_keys(value: &Value, expected: &[&str], context: &str) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("{context}: expected object, got {value}"));
    let mut actual: Vec<&str> = object.keys().map(String::as_str).collect();
    let mut expected: Vec<&str> = expected.to_vec();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected, "{context}: keys");
}

fn request_for_token<'a>(requests: &'a [Value], token: &str, context: &str) -> &'a Value {
    requests
        .iter()
        .find(|request| request["token"] == token)
        .unwrap_or_else(|| panic!("{context}: missing request for token {token}: {requests:?}"))
}

fn assert_message_payload(
    request: &Value,
    token: &str,
    platform: &str,
    channel_id: Uuid,
    post_id: Uuid,
    server_url: &str,
) {
    let shape = fixture("notifications.json", "push_proxy_message_payload");
    assert_shape(&shape, request, "push proxy message payload");
    assert_exact_keys(
        request,
        &["token", "title", "body", "platform", "type", "data"],
        "push proxy message payload",
    );
    assert_eq!(request["token"], token);
    assert_eq!(request["platform"], platform);
    assert_eq!(request["type"], "message");
    assert_eq!(request["title"], "alice in Town Square");
    assert_eq!(request["body"], "hello mobile");
    let data = &request["data"];
    assert_exact_keys(
        data,
        &[
            "channel_id",
            "post_id",
            "type",
            "version",
            "sender_name",
            "server_url",
        ],
        "push proxy message data",
    );
    let encoded_channel = encode_mm_id(channel_id);
    let encoded_post = encode_mm_id(post_id);
    assert_eq!(data["channel_id"], encoded_channel);
    assert_eq!(data["post_id"], encoded_post);
    assert_ne!(data["channel_id"], channel_id.to_string());
    assert_ne!(data["post_id"], post_id.to_string());
    assert_eq!(data["type"], "message");
    assert_eq!(data["version"], "2");
    assert_eq!(data["sender_name"], "alice");
    assert_eq!(data["server_url"], server_url);
}

fn assert_call_payload(
    request: &Value,
    token: &str,
    platform: &str,
    channel_id: Uuid,
    call_id: Uuid,
    server_url: &str,
) {
    let shape = fixture("notifications.json", "push_proxy_call_payload");
    assert_shape(&shape, request, "push proxy call payload");
    assert_exact_keys(
        request,
        &["token", "title", "body", "platform", "type", "data"],
        "push proxy call payload",
    );
    assert_eq!(request["token"], token);
    assert_eq!(request["platform"], platform);
    assert_eq!(request["type"], "call");
    assert_eq!(request["title"], "Incoming call from Bob");
    assert_eq!(request["body"], "Tap to answer");
    let data = &request["data"];
    assert_exact_keys(
        data,
        &[
            "channel_id",
            "post_id",
            "type",
            "sub_type",
            "version",
            "sender_name",
            "server_url",
            "call_uuid",
        ],
        "push proxy call data",
    );
    let encoded_channel = encode_mm_id(channel_id);
    let encoded_post = encode_mm_id(call_id);
    assert_eq!(data["channel_id"], encoded_channel);
    assert_eq!(data["post_id"], encoded_post);
    assert_ne!(data["channel_id"], channel_id.to_string());
    assert_ne!(data["post_id"], call_id.to_string());
    assert_eq!(data["type"], "message");
    assert_eq!(data["sub_type"], "calls");
    assert_eq!(data["version"], "2");
    assert_eq!(data["sender_name"], "Bob");
    assert_eq!(data["server_url"], server_url);
    let call_uuid = data["call_uuid"].as_str().expect("call_uuid string");
    Uuid::parse_str(call_uuid).expect("call_uuid is a UUID");
}

#[tokio::test]
async fn j7_push_proxy_message_and_call_payload_deep_link_contract() {
    let journey = setup_journey("J7 Push Payload").await;
    let (proxy_url, capture, server) = start_proxy_stub().await;
    let previous_site_url = set_site_url(&journey.app, "https://mobile.example.test").await;
    let expected_server_url = "https://mobile.example.test";

    let suffix = Uuid::new_v4().simple().to_string();
    let ios_token = format!("j7-ios-{suffix}");
    let android_token = format!("j7-android-{suffix}");
    register_device(&journey, "ios_rn-v2", &ios_token).await;
    register_device(&journey, "android_rn-v2", &android_token).await;
    let tokens = vec![ios_token.clone(), android_token.clone()];

    let _env = PushProxyEnvGuard::set(&proxy_url);

    // Message notification from the real backend service to the loopback proxy.
    let channel_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let sent = send_message_notification(
        &journey.app.state,
        journey.user_a.id,
        channel_id,
        "Town Square".to_string(),
        "alice".to_string(),
        "hello mobile".to_string(),
        false,
        post_id,
    )
    .await
    .expect("send message notification via push proxy");
    assert_eq!(sent, 2, "both registered devices received the message push");
    let requests = capture.take_for_tokens(&tokens);
    assert_eq!(
        requests.len(),
        2,
        "one proxy request per device: {requests:?}"
    );
    assert_message_payload(
        request_for_token(&requests, &ios_token, "message ios"),
        &ios_token,
        "ios",
        channel_id,
        post_id,
        expected_server_url,
    );
    assert_message_payload(
        request_for_token(&requests, &android_token, "message android"),
        &android_token,
        "android",
        channel_id,
        post_id,
        expected_server_url,
    );

    // Call ringing notification: encoded post id falls back to call id and
    // carries sub_type/call_uuid for the mobile ringing/VoIP path.
    capture.clear();
    let call_channel_id = Uuid::new_v4();
    let call_id = Uuid::new_v4();
    let sent = send_call_ringing_notification(
        &journey.app.state,
        journey.user_a.id,
        call_channel_id,
        call_id,
        "Bob".to_string(),
    )
    .await
    .expect("send call ringing notification via push proxy");
    assert_eq!(sent, 2, "both registered devices received the call push");
    let requests = capture.take_for_tokens(&tokens);
    assert_eq!(
        requests.len(),
        2,
        "one proxy request per device: {requests:?}"
    );
    assert_call_payload(
        request_for_token(&requests, &ios_token, "call ios"),
        &ios_token,
        "ios",
        call_channel_id,
        call_id,
        expected_server_url,
    );
    assert_call_payload(
        request_for_token(&requests, &android_token, "call android"),
        &android_token,
        "android",
        call_channel_id,
        call_id,
        expected_server_url,
    );

    drop(_env);
    let _ = set_site_url(&journey.app, &previous_site_url).await;
    server.abort();
}
