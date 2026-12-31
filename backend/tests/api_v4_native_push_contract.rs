//! #580 native Lite push contract (staged, non-ratifying ADR-012 proposal).
//!
//! Exercises real v4 HTTP routes, session lifecycle cleanup, send-time session
//! guards, opaque target resolution, and mixed legacy/native fan-out against a
//! loopback proxy stub.

use std::sync::{Arc, LazyLock, Mutex};

use axum::{
    extract::State,
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use base64::Engine;
use hmac::{Hmac, Mac};
use reqwest::Method;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use rustchat::mattermost_compat::id::encode_mm_id;
use rustchat::repositories::admin_repository::AdminRepository;
use rustchat::services::push_notifications::{
    send_call_ringing_notification, send_message_notification, send_push_to_user, PushPriority,
};

mod common;
use common::{spawn_app, TestApp};

static PROXY_ENV_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));
static NO_COOKIE_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .cookie_store(false)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("test http client")
});

const ATTACH_PATH: &str = "/api/v4/users/sessions/device";
const RESOLVE_PATH: &str = "/api/v4/push-targets/resolve";

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

struct ChannelFixture {
    team_id: Uuid,
    channel_id: Uuid,
    post_id: Uuid,
}

#[derive(Clone, Default)]
struct ProxyCapture {
    requests: Arc<Mutex<Vec<Value>>>,
    hmac_key: Option<String>,
    hmac_failures: Arc<Mutex<usize>>,
    gone_tokens: Arc<Mutex<Vec<String>>>,
    ios_apns_503: Arc<Mutex<bool>>,
}

impl ProxyCapture {
    fn clear_for_tokens(&self, tokens: &[String]) {
        let mut reqs = self.requests.lock().expect("capture lock");
        reqs.retain(|r| {
            r["token"]
                .as_str()
                .map(|t| !tokens.contains(&t.to_string()))
                .unwrap_or(true)
        });
    }

    fn for_token(&self, token: &str) -> Vec<Value> {
        self.requests
            .lock()
            .expect("capture lock")
            .iter()
            .filter(|r| r["token"].as_str() == Some(token))
            .cloned()
            .collect()
    }
}

async fn capture_send(
    State(capture): State<ProxyCapture>,
    headers: HeaderMap,
    body_bytes: axum::body::Bytes,
) -> Response {
    if let Some(key) = &capture.hmac_key {
        let sig = headers
            .get("x-push-proxy-signature")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let ts_str = headers
            .get("x-push-proxy-timestamp")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let nonce = headers
            .get("x-push-proxy-nonce")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let ts_ok = ts_str
            .parse::<i64>()
            .map(|ts| (now_secs - ts).abs() <= 300)
            .unwrap_or(false);
        let body_hash = hex::encode(Sha256::digest(&body_bytes));
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("test HMAC key");
        mac.update(format!("{ts_str}:{nonce}:{body_hash}").as_bytes());
        let expected = hex::encode(mac.finalize().into_bytes());
        let sig_ok = sig.len() == 64 && sig.eq_ignore_ascii_case(&expected);
        if sig.is_empty() || nonce.is_empty() || !ts_ok || !sig_ok {
            *capture.hmac_failures.lock().expect("hmac lock") += 1;
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                Json(json!({"success": false, "message": "Unauthorized"})),
            )
                .into_response();
        }
    }

    let Ok(body) =
        rustchat::api::v4::users::parse_body::<Value>(&headers, &body_bytes, "Invalid proxy body")
    else {
        return (
            axum::http::StatusCode::BAD_REQUEST,
            Json(json!({"success": false})),
        )
            .into_response();
    };
    capture
        .requests
        .lock()
        .expect("capture lock")
        .push(body.clone());

    if body["token"].as_str().is_some_and(|t| {
        capture
            .gone_tokens
            .lock()
            .expect("gone lock")
            .iter()
            .any(|g| g == t)
    }) {
        return (
            axum::http::StatusCode::GONE,
            Json(json!({"success": false, "message": "Token unregistered"})),
        )
            .into_response();
    }
    if body["platform"].as_str() == Some("ios")
        && *capture.ios_apns_503.lock().expect("ios503 lock")
    {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"success": false, "message": "APNS not configured"})),
        )
            .into_response();
    }

    (axum::http::StatusCode::OK, Json(json!({"status": "ok"}))).into_response()
}

async fn start_proxy_stub() -> (String, ProxyCapture, tokio::task::JoinHandle<()>) {
    start_proxy_stub_with(ProxyCapture::default()).await
}

async fn start_proxy_stub_with(
    capture: ProxyCapture,
) -> (String, ProxyCapture, tokio::task::JoinHandle<()>) {
    let router = Router::new()
        .route("/send", post(capture_send))
        .with_state(capture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind proxy stub");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (url, capture, handle)
}

struct NativePushEnabledGuard {
    previous: Option<std::ffi::OsString>,
}

impl NativePushEnabledGuard {
    fn set(enabled: Option<&str>) -> Self {
        let previous = std::env::var_os("NATIVE_PUSH_ENABLED");
        match enabled {
            Some(v) => std::env::set_var("NATIVE_PUSH_ENABLED", v),
            None => std::env::remove_var("NATIVE_PUSH_ENABLED"),
        }
        Self { previous }
    }

    fn enable() -> Self {
        Self::set(Some("true"))
    }
}

impl Drop for NativePushEnabledGuard {
    fn drop(&mut self) {
        restore_env("NATIVE_PUSH_ENABLED", &self.previous);
    }
}

struct PushProxyEnvGuard {
    previous_url: Option<std::ffi::OsString>,
    previous_key: Option<std::ffi::OsString>,
    touched_key: bool,
}

fn restore_env(name: &str, prev: &Option<std::ffi::OsString>) {
    match prev {
        Some(value) => std::env::set_var(name, value),
        None => std::env::remove_var(name),
    }
}

impl PushProxyEnvGuard {
    fn set(url: &str) -> Self {
        Self::set_with_key(url, None)
    }

    fn set_with_key(url: &str, auth_key: Option<&str>) -> Self {
        let previous_url = std::env::var_os("RUSTCHAT_PUSH_PROXY_URL");
        std::env::set_var("RUSTCHAT_PUSH_PROXY_URL", url);
        let previous_key = std::env::var_os("PUSH_PROXY_AUTH_KEY");
        if let Some(key) = auth_key {
            std::env::set_var("PUSH_PROXY_AUTH_KEY", key);
        }
        Self {
            previous_url,
            previous_key,
            touched_key: auth_key.is_some(),
        }
    }
}

impl Drop for PushProxyEnvGuard {
    fn drop(&mut self) {
        restore_env("RUSTCHAT_PUSH_PROXY_URL", &self.previous_url);
        if self.touched_key {
            restore_env("PUSH_PROXY_AUTH_KEY", &self.previous_key);
        }
    }
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Native Push Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("{prefix}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Native Push Tester",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register member");
    assert_eq!(200, response.status().as_u16());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read user id");
    Member {
        id,
        email,
        password,
    }
}

async fn login(app: &TestApp, member: &Member) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": member.email, "password": member.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, response.status().as_u16());
    response
        .headers()
        .get("Token")
        .expect("Token header")
        .to_str()
        .unwrap()
        .to_string()
}

fn sid_of(access: &str) -> Uuid {
    let payload = access.split('.').nth(1).expect("jwt payload");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .expect("base64 payload");
    let claims: Value = serde_json::from_slice(&bytes).expect("claims json");
    let sid = claims["sid"].as_str().expect("sid claim present");
    Uuid::parse_str(sid).expect("sid uuid")
}

async fn create_pat(app: &TestApp, access: &str) -> String {
    let response = NO_COOKIE_CLIENT
        .post(format!("{}/api/v4/users/me/tokens", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"description": "lite-push-pat-test", "expires_at": 0}))
        .send()
        .await
        .expect("create PAT");
    assert_eq!(200, response.status().as_u16());
    let body: Value = response.json().await.unwrap();
    body["token"].as_str().expect("PAT secret").to_string()
}

async fn req_json(
    app: &TestApp,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Value,
) -> (u16, Value) {
    let mut req = NO_COOKIE_CLIENT
        .request(method, format!("{}{}", app.address, path))
        .json(&body);
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    let response = req.send().await.expect("http request");
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
}

async fn req_bytes(app: &TestApp, token: Option<&str>, path: &str, raw: &[u8]) -> u16 {
    let mut req = NO_COOKIE_CLIENT
        .post(format!("{}{}", app.address, path))
        .header("Content-Type", "application/json")
        .body(raw.to_vec());
    if let Some(t) = token {
        req = req.header("Authorization", format!("Bearer {t}"));
    }
    req.send().await.expect("raw request").status().as_u16()
}

type DeviceRow = (Option<String>, String, Option<Uuid>, Option<String>);

async fn device_row(app: &TestApp, user_id: Uuid, device_id: &str) -> Option<DeviceRow> {
    sqlx::query_as(
        "SELECT token, 'lite'::text AS client_kind, session_id, platform FROM lite_push_devices \
         WHERE user_id = $1 AND device_id = $2 \
         UNION ALL \
         SELECT token, 'mattermost'::text AS client_kind, NULL::uuid AS session_id, platform FROM user_devices \
         WHERE user_id = $1 AND device_id = $2",
    )
    .bind(user_id)
    .bind(device_id)
    .fetch_optional(&app.db_pool)
    .await
    .expect("query device row")
}

async fn device_count(app: &TestApp, user_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM lite_push_devices WHERE user_id = $1) + (SELECT COUNT(*) FROM user_devices WHERE user_id = $1)",
    )
        .bind(user_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count devices")
}

async fn target_count_for_session(app: &TestApp, sid: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM native_push_targets WHERE session_id = $1")
        .bind(sid)
        .fetch_one(&app.db_pool)
        .await
        .expect("count targets")
}

async fn insert_direct_target(
    app: &TestApp,
    user_id: Uuid,
    sid: Uuid,
    channel_id: Uuid,
    raw_ref: &str,
) {
    let hash = hex::encode(Sha256::digest(raw_ref.as_bytes()));
    sqlx::query(
        "INSERT INTO native_push_targets (token_hash, user_id, session_id, channel_id, post_id, expires_at) \
         VALUES ($1, $2, $3, $4, NULL, NOW() + INTERVAL '20 minutes')",
    )
    .bind(hash)
    .bind(user_id)
    .bind(sid)
    .bind(channel_id)
    .execute(&app.db_pool)
    .await
    .expect("insert target");
}

async fn insert_direct_lite_device(
    app: &TestApp,
    user_id: Uuid,
    sid: Uuid,
    device_id: &str,
    token: &str,
) {
    sqlx::query(
        "INSERT INTO lite_push_devices (user_id, device_id, token, platform, session_id) \
         VALUES ($1, $2, $3, 'android', $4)",
    )
    .bind(user_id)
    .bind(device_id)
    .bind(token)
    .bind(sid)
    .execute(&app.db_pool)
    .await
    .expect("insert direct lite device");
}

async fn make_channel(
    app: &TestApp,
    owner: &Member,
    channel_type: &str,
    add_member: bool,
) -> ChannelFixture {
    let team_id = Uuid::new_v4();
    let channel_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM users WHERE id = $1")
        .bind(owner.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("user org_id");
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, 'Native Push Team', true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("np-team-{}", Uuid::new_v4().simple()))
    .execute(&app.db_pool)
    .await
    .expect("insert team");

    sqlx::query(
        "INSERT INTO channels (id, team_id, name, display_name, type, creator_id) \
         VALUES ($1, $2, $3, 'Native Channel', $4::channel_type, $5)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("np-chan-{}", Uuid::new_v4().simple()))
    .bind(channel_type)
    .bind(owner.id)
    .execute(&app.db_pool)
    .await
    .expect("insert channel");
    if add_member {
        sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2)")
            .bind(channel_id)
            .bind(owner.id)
            .execute(&app.db_pool)
            .await
            .expect("insert channel member");
    }
    sqlx::query("INSERT INTO posts (id, channel_id, user_id, message) VALUES ($1, $2, $3, $4)")
        .bind(post_id)
        .bind(channel_id)
        .bind(owner.id)
        .bind("authoritative post body")
        .execute(&app.db_pool)
        .await
        .expect("insert post");

    ChannelFixture {
        team_id,
        channel_id,
        post_id,
    }
}

fn lite_device_id(platform: &str) -> String {
    format!("{platform}_lite_{}:", Uuid::new_v4().simple())
}

#[tokio::test]
async fn legacy_device_attach_and_capability_contract() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let member = register_member(&app, "lcap").await;
    let access = login(&app, &member).await;

    let resp = app
        .api_client
        .get(format!("{}/api/v4/config/client?format=old", app.address))
        .send()
        .await
        .expect("config client request");
    assert_eq!(200, resp.status().as_u16());
    let cfg: Value = resp.json().await.unwrap();
    assert_eq!(cfg["NativePushProfile"], "true");
    {
        let _off = NativePushEnabledGuard::set(None);
        let cfg_off: Value = app
            .api_client
            .get(format!("{}/api/v4/config/client?format=old", app.address))
            .send()
            .await
            .expect("config client request")
            .json()
            .await
            .unwrap();
        assert_eq!(cfg_off["NativePushProfile"], "false");
    }
    assert_eq!(std::env::var("NATIVE_PUSH_ENABLED").as_deref(), Ok("true"));

    for extra in [Value::Null, json!("mattermost")] {
        let mut body =
            json!({"device_id": "android_rn-v2:legacy-tok-1", "token": "body-token-ignored"});
        if !extra.is_null() {
            body["client_kind"] = extra;
        }
        let (status, resp_body) =
            req_json(&app, Some(&access), Method::POST, ATTACH_PATH, body).await;
        assert_eq!(200, status);
        assert_eq!(resp_body, json!({"status": "OK"}));
    }
    let row = device_row(&app, member.id, "android_rn-v2:legacy-tok-1")
        .await
        .expect("legacy row stored");
    assert_eq!(row.0.as_deref(), Some("legacy-tok-1"));
    assert_eq!(row.1, "mattermost");
    assert_eq!(row.2, None);
    assert_eq!(row.3.as_deref(), Some("android"));
}

#[tokio::test]
async fn lite_attach_validation_and_upsert_contract() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let member = register_member(&app, "lval").await;
    let access = login(&app, &member).await;
    let sid = sid_of(&access);
    let pat = create_pat(&app, &access).await;

    // PAT (sid None) rejected for lite profile, nothing persisted.
    let did = lite_device_id("android");
    let (status, _) = req_json(
        &app,
        Some(&pat),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": did, "token": "lite-tok-pat", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(400, status);
    assert!(device_row(&app, member.id, &did).await.is_none());

    // Explicit unknown client_kind values fail closed with 400.
    for kind in ["lite-v2", "", "foo", "Lite", "Mattermost"] {
        let d = lite_device_id("android");
        let (status, _) = req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": d, "token": "lite-tok-kind", "client_kind": kind}),
        )
        .await;
        assert_eq!(400, status, "client_kind {kind:?} must be 400");
        assert!(device_row(&app, member.id, &d).await.is_none());
    }

    // Invalid tokens: missing, empty, whitespace-only, internal space/control, >255 bytes.
    let long_token = "t".repeat(256);
    let bad_tokens: Vec<Value> = vec![
        Value::Null,
        json!(""),
        json!("   "),
        json!("tok with space"),
        json!("tok\nwith\nlines"),
        json!(long_token),
    ];
    for tok in bad_tokens {
        let d = lite_device_id("android");
        let mut body = json!({"device_id": d, "client_kind": "lite"});
        if !tok.is_null() {
            body["token"] = tok;
        }
        let (status, resp_body) =
            req_json(&app, Some(&access), Method::POST, ATTACH_PATH, body).await;
        assert_eq!(400, status, "bad token must be 400: {resp_body}");
        assert!(device_row(&app, member.id, &d).await.is_none());
        // Token is never echoed in error body.
        assert!(!resp_body.to_string().contains("tok with space"));
    }

    // Invalid device_id: unknown platform, missing colon, oversize, embedded token after colon.
    let oversize = format!("android_lite_{}", "a".repeat(260));
    for bad_did in [
        "windows_lite_abc:".to_string(),
        "android_lite_nocolon".to_string(),
        oversize,
        "android_lite_x:embeddedtoken".to_string(),
        ":notbase".to_string(),
    ] {
        let (status, _resp_body) = req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": bad_did, "token": "valid-lite-token", "client_kind": "lite"}),
        )
        .await;
        assert_eq!(400, status, "bad device_id must be 400");
        assert!(device_row(&app, member.id, &bad_did).await.is_none());
    }

    // Valid Lite attach on POST and PUT, then token rotation across sessions.
    let d_android = lite_device_id("android");
    let (status, body) = req_json(
        &app,
        Some(&access),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": format!("  {d_android}  "), "token": "  lite-tok-1  ", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(body, json!({"status": "OK"}));
    let row = device_row(&app, member.id, &d_android).await.unwrap();
    assert_eq!(row.0.as_deref(), Some("lite-tok-1"));
    assert_eq!(row.1, "lite");
    assert_eq!(row.2, Some(sid));
    assert_eq!(row.3.as_deref(), Some("android"));

    let second = login(&app, &member).await;
    let sid2 = sid_of(&second);
    let (status, _) = req_json(
        &app,
        Some(&second),
        Method::PUT,
        ATTACH_PATH,
        json!({"device_id": d_android, "token": "lite-tok-rotated", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(200, status);
    let row2 = device_row(&app, member.id, &d_android).await.unwrap();
    assert_eq!(row2.0.as_deref(), Some("lite-tok-rotated"));
    assert_eq!(row2.2, Some(sid2));
    assert_eq!(device_count(&app, member.id).await, 1);

    // iOS device prefix derives ios platform.
    let d_ios = lite_device_id("ios");
    let (status, _) = req_json(
        &app,
        Some(&access),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": d_ios, "token": "ios-lite-tok", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(200, status);
    assert_eq!(
        device_row(&app, member.id, &d_ios)
            .await
            .unwrap()
            .3
            .as_deref(),
        Some("ios")
    );
}

#[tokio::test]
async fn device_id_cross_account_isolation_and_session_bound_detach() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "liso-a").await;
    let b = register_member(&app, "liso-b").await;
    let a1 = login(&app, &a).await;
    let a2 = login(&app, &a).await;
    let b1 = login(&app, &b).await;
    let sid_a1 = sid_of(&a1);

    let shared_did = lite_device_id("android");
    for (token, tok) in [(&a1, "a-lite-device-tok"), (&b1, "b-lite-device-tok")] {
        let (status, _) = req_json(
            &app,
            Some(token),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": shared_did, "token": tok, "client_kind": "lite"}),
        )
        .await;
        assert_eq!(200, status);
    }
    assert_eq!(
        device_row(&app, a.id, &shared_did)
            .await
            .unwrap()
            .0
            .as_deref(),
        Some("a-lite-device-tok")
    );
    assert_eq!(
        device_row(&app, b.id, &shared_did)
            .await
            .unwrap()
            .0
            .as_deref(),
        Some("b-lite-device-tok")
    );

    // Session S2 of same user cannot detach S1's Lite row.
    let (s, _) = req_json(
        &app,
        Some(&a2),
        Method::DELETE,
        ATTACH_PATH,
        json!({"device_id": shared_did}),
    )
    .await;
    assert_eq!(s, 200);
    assert!(device_row(&app, a.id, &shared_did).await.is_some());

    // Sid-less PAT cannot detach Lite row either.
    let a_pat = create_pat(&app, &a1).await;
    req_json(
        &app,
        Some(&a_pat),
        Method::DELETE,
        ATTACH_PATH,
        json!({"device_id": shared_did}),
    )
    .await;
    assert!(device_row(&app, a.id, &shared_did).await.is_some());

    // Session S1 detaches its own Lite row; B's identical device_id untouched.
    req_json(
        &app,
        Some(&a1),
        Method::DELETE,
        ATTACH_PATH,
        json!({"device_id": shared_did}),
    )
    .await;
    assert!(device_row(&app, a.id, &shared_did).await.is_none());
    assert!(device_row(&app, b.id, &shared_did).await.is_some());

    // Legacy rows remain detachable by any session (or sid-less token).
    sqlx::query("INSERT INTO user_devices (user_id, device_id, token, platform) VALUES ($1, $2, $3, 'android')")
        .bind(a.id)
        .bind("android_rn-v2:legacy-detach")
        .bind("legacy-detach-tok")
        .execute(&app.db_pool)
        .await
        .unwrap();
    let (s, _) = req_json(
        &app,
        Some(&a_pat),
        Method::DELETE,
        ATTACH_PATH,
        json!({"device_id": "android_rn-v2:legacy-detach"}),
    )
    .await;
    assert_eq!(s, 200);
    assert!(device_row(&app, a.id, "android_rn-v2:legacy-detach")
        .await
        .is_none());

    // Re-insert S1 lite row and clean it directly via session S1 to assert sid match.
    insert_direct_lite_device(&app, a.id, sid_a1, &shared_did, "a-tok-2").await;
    req_json(
        &app,
        Some(&a1),
        Method::DELETE,
        ATTACH_PATH,
        json!({"device_id": shared_did}),
    )
    .await;
    assert!(device_row(&app, a.id, &shared_did).await.is_none());
}

#[tokio::test]
async fn session_revocation_logout_password_expiry_and_admin_cleanup() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let user = register_member(&app, "lrev").await;
    let s1 = login(&app, &user).await;
    let s2 = login(&app, &user).await;
    let sid1 = sid_of(&s1);
    let sid2 = sid_of(&s2);

    let chan = make_channel(&app, &user, "public", true).await;

    let legacy_id = "android_rn-v2:revoke-legacy-keep";
    let l1 = lite_device_id("android");
    let l2 = lite_device_id("android");
    req_json(
        &app,
        Some(&s1),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": legacy_id}),
    )
    .await;
    req_json(
        &app,
        Some(&s1),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": l1, "token": "s1-lite-token-0001", "client_kind": "lite"}),
    )
    .await;
    req_json(
        &app,
        Some(&s2),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": l2, "token": "s2-lite-token-0002", "client_kind": "lite"}),
    )
    .await;
    insert_direct_target(&app, user.id, sid1, chan.channel_id, "s1-target-ref-aaaa").await;
    insert_direct_target(&app, user.id, sid2, chan.channel_id, "s2-target-ref-bbbb").await;

    // Logout S1 removes only S1's native device row and targets.
    let (status, _) = req_json(
        &app,
        Some(&s1),
        Method::POST,
        "/api/v4/users/logout",
        json!({}),
    )
    .await;
    assert_eq!(200, status);
    assert!(device_row(&app, user.id, &l1).await.is_none());
    assert!(device_row(&app, user.id, &l2).await.is_some());
    assert!(device_row(&app, user.id, legacy_id).await.is_some());
    assert_eq!(target_count_for_session(&app, sid1).await, 0);
    assert_eq!(target_count_for_session(&app, sid2).await, 1);

    // Revoke S2 via session management route using fresh session S3.
    let s3 = login(&app, &user).await;
    let (status, _) = req_json(
        &app,
        Some(&s3),
        Method::POST,
        &format!("/api/v4/users/{}/sessions/revoke", user.id),
        json!({"session_id": encode_mm_id(sid2)}),
    )
    .await;
    assert_eq!(200, status);
    assert!(device_row(&app, user.id, &l2).await.is_none());
    assert_eq!(target_count_for_session(&app, sid2).await, 0);

    // Natural expiry + manual row re-insert bypass: send-time guard blocks.
    let expired_tok = "expired-lite-tok-9999";
    insert_direct_lite_device(&app, user.id, sid2, "android_lite_expired_1:", expired_tok).await;
    sqlx::query("UPDATE user_sessions SET expires_at = NOW() - INTERVAL '1 second' WHERE id = $1")
        .bind(sid2)
        .execute(&app.db_pool)
        .await
        .unwrap();

    // Revoked session with manually inserted device row also blocked.
    let revoked_tok = "revoked-lite-tok-8888";
    insert_direct_lite_device(&app, user.id, sid1, "android_lite_revoked_1:", revoked_tok).await;

    // Token-version mismatch row blocked (fresh session S4 then bump user token_version).
    let s4 = login(&app, &user).await;
    let sid4 = sid_of(&s4);
    let ver_tok = "ver-mismatch-lite-tok-7777";
    insert_direct_lite_device(&app, user.id, sid4, "android_lite_ver_1:", ver_tok).await;
    sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(user.id)
        .execute(&app.db_pool)
        .await
        .unwrap();

    let (proxy_url, capture, server) = start_proxy_stub().await;
    {
        let _env = PushProxyEnvGuard::set(&proxy_url);
        capture.clear_for_tokens(&[
            expired_tok.to_string(),
            revoked_tok.to_string(),
            ver_tok.to_string(),
        ]);
        send_message_notification(
            &app.state,
            user.id,
            chan.channel_id,
            "Town".to_string(),
            "sender".to_string(),
            "body".to_string(),
            false,
            chan.post_id,
        )
        .await
        .expect("message push runs");
        assert!(capture.for_token(expired_tok).is_empty());
        assert!(capture.for_token(revoked_tok).is_empty());
        assert!(capture.for_token(ver_tok).is_empty());
    }
    server.abort();

    // Revoke-all cleans native session-bound rows for all sessions of user.
    let s5 = login(&app, &user).await;
    let sid5 = sid_of(&s5);
    req_json(
        &app,
        Some(&s5),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": "s5-lite-tok-5555", "client_kind": "lite"}),
    )
    .await;
    insert_direct_target(&app, user.id, sid5, chan.channel_id, "s5-target-ref-cccc").await;
    let (st, _) = req_json(
        &app,
        Some(&s5),
        Method::POST,
        "/api/v4/users/sessions/revoke/all",
        json!({}),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(target_count_for_session(&app, sid5).await, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM lite_push_devices WHERE user_id = $1")
            .bind(user.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap(),
        0
    );
    assert!(
        device_row(&app, user.id, legacy_id).await.is_some(),
        "legacy row survives revoke-all"
    );

    // Password change cleans native rows via bump_version_and_revoke_all_tx.
    let s6 = login(&app, &user).await;
    let s6_did = lite_device_id("android");
    req_json(
        &app,
        Some(&s6),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": s6_did, "token": "s6-lite-tok-6666", "client_kind": "lite"}),
    )
    .await;
    let s6_sid = sid_of(&s6);
    insert_direct_target(&app, user.id, s6_sid, chan.channel_id, "s6-target-ref-dddd").await;
    let new_password = format!("NewPass-{}!", Uuid::new_v4().simple());
    let pw_resp = app
        .api_client
        .put(format!("{}/api/v4/users/{}/password", app.address, user.id))
        .header("Authorization", format!("Bearer {s6}"))
        .json(&json!({"current_password": user.password, "new_password": new_password}))
        .send()
        .await
        .unwrap();
    assert_eq!(200, pw_resp.status().as_u16());
    assert!(device_row(&app, user.id, &s6_did).await.is_none());
    assert_eq!(target_count_for_session(&app, s6_sid).await, 0);
}

#[tokio::test]
async fn password_and_role_change_clean_native_push_rows() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let admin = register_member(&app, "adm").await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin.id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    let admin_token = login(&app, &admin).await;

    let target = register_member(&app, "role-t").await;
    let t_access = login(&app, &target).await;
    req_json(
        &app,
        Some(&t_access),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": "role-lite-tok-1", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(device_count(&app, target.id).await, 1);

    // Role change via PUT /users/{id}/roles revokes all target sessions and cleans native rows.
    let (st, body) = req_json(
        &app,
        Some(&admin_token),
        Method::PUT,
        &format!("/api/v4/users/{}/roles", target.id),
        json!({"roles": "system_admin"}),
    )
    .await;
    assert_eq!(200, st, "role change: {body}");
    assert_eq!(device_count(&app, target.id).await, 0);

    // Re-attach after new login, then password change cleans it.
    let t2 = login(&app, &target).await;
    req_json(
        &app,
        Some(&t2),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": "pw-lite-tok-2", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(device_count(&app, target.id).await, 1);
    let new_password = format!("Changed-{}!", Uuid::new_v4().simple());
    let pw = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/password",
            app.address, target.id
        ))
        .header("Authorization", format!("Bearer {t2}"))
        .json(&json!({"current_password": target.password, "new_password": new_password}))
        .send()
        .await
        .unwrap();
    assert_eq!(200, pw.status().as_u16());
    assert_eq!(device_count(&app, target.id).await, 0);
}

#[tokio::test]
async fn admin_deactivate_and_soft_delete_clean_native_rows_only() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let u1 = register_member(&app, "deact1").await;
    let u2 = register_member(&app, "deact2").await;
    let t1 = login(&app, &u1).await;
    let t2 = login(&app, &u2).await;
    let ch = make_channel(&app, &u1, "public", true).await;
    req_json(
        &app,
        Some(&t1),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": "u1-lite-tok", "client_kind": "lite"}),
    )
    .await;
    req_json(
        &app,
        Some(&t1),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": "android_rn-v2:u1-legacy-tok"}),
    )
    .await;
    insert_direct_target(
        &app,
        u1.id,
        sid_of(&t1),
        ch.channel_id,
        "u1-admin-target-ref",
    )
    .await;

    req_json(
        &app,
        Some(&t2),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": "u2-lite-tok", "client_kind": "lite"}),
    )
    .await;

    let repo = AdminRepository::new(&app.db_pool);
    repo.deactivate_user_and_revoke_sessions(u1.id)
        .await
        .expect("deactivate user");
    assert_eq!(
        device_count(&app, u1.id).await,
        1,
        "legacy row kept, native row deleted"
    );
    assert!(device_row(&app, u1.id, "android_rn-v2:u1-legacy-tok")
        .await
        .is_some());
    assert_eq!(device_count(&app, u2.id).await, 1, "other user untouched");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM native_push_targets WHERE user_id = $1")
            .bind(u1.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap(),
        0
    );

    // Reactivate u1, attach new native row, then soft delete cleans again.
    repo.reactivate_user(u1.id).await.expect("reactivate");
    req_json(
        &app,
        Some(&login(&app, &u1).await),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("ios"), "token": "u1-lite-tok-2", "client_kind": "lite"}),
    )
    .await;
    repo.soft_delete_user_and_revoke_sessions(u1.id, u2.id, Some("test cleanup"))
        .await
        .expect("soft delete user");
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM lite_push_devices WHERE user_id = $1")
            .bind(u1.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn native_push_payload_privacy_mixed_fanout_and_resolve_e2e() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "e2e-a").await;
    let b = register_member(&app, "e2e-b").await;
    let a_s1 = login(&app, &a).await;
    let sid1 = sid_of(&a_s1);
    let b_token = login(&app, &b).await;

    let chan = make_channel(&app, &a, "public", true).await;
    let dm_chan = make_channel(&app, &a, "direct", true).await;

    // Legacy + native devices on same account.
    let legacy_tok = format!("e2e-legacy-{}", Uuid::new_v4().simple());
    let native_tok = format!("e2e-native-{}", Uuid::new_v4().simple());
    let native_did = lite_device_id("android");
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": format!("android_rn-v2:{legacy_tok}")})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": native_did, "token": native_tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    let (proxy_url, capture, server) = start_proxy_stub().await;
    let _env = PushProxyEnvGuard::set(&proxy_url);

    // Mixed message fan-out: legacy preview unchanged, native generic opaque.
    let sent = send_message_notification(
        &app.state,
        a.id,
        chan.channel_id,
        "CANARY_CHANNEL_NAME".to_string(),
        "CANARY_SENDER_NAME".to_string(),
        "CANARY_MESSAGE_TEXT".to_string(),
        false,
        chan.post_id,
    )
    .await
    .expect("send_message_notification");
    assert_eq!(2, sent, "one native + one legacy delivery");

    let legacy_reqs = capture.for_token(&legacy_tok);
    assert_eq!(legacy_reqs.len(), 1);
    let lr = &legacy_reqs[0];
    assert!(
        lr.get("profile").is_none(),
        "legacy payload has no profile key"
    );
    assert_eq!(lr["type"], "message");
    assert_eq!(lr["data"]["channel_id"], encode_mm_id(chan.channel_id));
    assert_eq!(lr["data"]["post_id"], encode_mm_id(chan.post_id));
    assert_eq!(lr["body"], "CANARY_MESSAGE_TEXT");
    assert!(lr["title"].as_str().unwrap().contains("CANARY_SENDER_NAME"));

    let native_reqs = capture.for_token(&native_tok);
    assert_eq!(native_reqs.len(), 1);
    let nr = &native_reqs[0];
    let nr_str = nr.to_string();
    for canary in [
        "CANARY_MESSAGE_TEXT",
        "CANARY_SENDER_NAME",
        "CANARY_CHANNEL_NAME",
        &encode_mm_id(chan.channel_id),
        &encode_mm_id(chan.post_id),
    ] {
        assert!(
            !nr_str.contains(canary),
            "native proxy payload contained forbidden canary content"
        );
    }
    let top_keys: Vec<&str> = {
        let mut k: Vec<&str> = nr.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort_unstable();
        k
    };
    assert_eq!(
        top_keys,
        vec!["body", "data", "platform", "profile", "title", "token", "type"]
    );
    assert_eq!(nr["profile"], "native_generic_v1");
    assert_eq!(nr["title"], "RustChat");
    assert_eq!(nr["body"], "New RustChat activity");
    assert_eq!(nr["type"], "message");
    assert_eq!(nr["platform"], "android");
    let data_keys: std::collections::BTreeSet<&str> = nr["data"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        data_keys,
        ["channel_id", "post_id", "type", "version", "target_ref"]
            .into_iter()
            .collect()
    );
    assert_eq!(nr["data"]["channel_id"], "");
    assert_eq!(nr["data"]["post_id"], "");
    assert!(nr["data"].get("sender_name").is_none());
    assert!(nr["data"].get("server_url").is_none());
    let target_ref = nr["data"]["target_ref"].as_str().unwrap().to_string();
    assert_eq!(target_ref.len(), 22);
    assert!(target_ref
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));

    // Resolve happy path (and re-tap reuse).
    for _ in 0..2 {
        let (status, resolved) = req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref}),
        )
        .await;
        assert_eq!(200, status, "resolve body: {resolved}");
        assert_eq!(resolved["channel_id"], encode_mm_id(chan.channel_id));
        assert_eq!(resolved["post_id"], encode_mm_id(chan.post_id));
        assert_eq!(resolved["team_id"], encode_mm_id(chan.team_id));
        assert!(
            resolved["expires_at_ms"].as_i64().unwrap() > chrono::Utc::now().timestamp_millis()
        );
        assert_eq!(resolved.as_object().unwrap().keys().len(), 4);
    }

    // Unauthenticated -> 401; PAT (sid None) -> 404; cross-account -> 404; other session of same user -> 404.
    let (unauth_st, _) = req_json(
        &app,
        None,
        Method::POST,
        RESOLVE_PATH,
        json!({"target_ref": target_ref}),
    )
    .await;
    assert_eq!(401, unauth_st);
    let a_pat = create_pat(&app, &a_s1).await;
    assert_eq!(
        req_json(
            &app,
            Some(&a_pat),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );
    assert_eq!(
        req_json(
            &app,
            Some(&b_token),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );
    let a_s2 = login(&app, &a).await;
    assert_eq!(
        req_json(
            &app,
            Some(&a_s2),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        200
    );

    // Malformed refs (valid JSON) -> uniform 404; unknown valid ref -> 404.
    for bad_ref in ["", "https://evil.example/x", "has space", &"a".repeat(129)] {
        assert_eq!(
            req_json(
                &app,
                Some(&a_s1),
                Method::POST,
                RESOLVE_PATH,
                json!({"target_ref": bad_ref})
            )
            .await
            .0,
            404,
            "ref {bad_ref:?} must be 404"
        );
    }
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": "UnknownRef1234567890_-"})
        )
        .await
        .0,
        404
    );
    // Malformed JSON -> 400.
    assert_eq!(
        400,
        req_bytes(&app, Some(&a_s1), RESOLVE_PATH, b"{not-json").await
    );
    assert_eq!(
        400,
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": 42})
        )
        .await
        .0
    );

    // Membership removal / archive / post soft delete -> 404 (resolve non-destructive once restored).
    sqlx::query("DELETE FROM channel_members WHERE channel_id = $1 AND user_id = $2")
        .bind(chan.channel_id)
        .bind(a.id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );
    sqlx::query("INSERT INTO channel_members (channel_id, user_id) VALUES ($1, $2)")
        .bind(chan.channel_id)
        .bind(a.id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        200
    );

    sqlx::query("UPDATE channels SET is_archived = true WHERE id = $1")
        .bind(chan.channel_id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );
    sqlx::query("UPDATE channels SET is_archived = false WHERE id = $1")
        .bind(chan.channel_id)
        .execute(&app.db_pool)
        .await
        .unwrap();

    sqlx::query("UPDATE posts SET deleted_at = NOW() WHERE id = $1")
        .bind(chan.post_id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        req_json(
            &app,
            Some(&a_s1),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref})
        )
        .await
        .0,
        404
    );

    // DM channel: team_id is empty string; expired target -> 404; target TTL capped at session expiry.
    capture.clear_for_tokens(std::slice::from_ref(&native_tok));
    let dm_sent = send_message_notification(
        &app.state,
        a.id,
        dm_chan.channel_id,
        "DM".to_string(),
        "dm-sender".to_string(),
        "dm body canary".to_string(),
        true,
        dm_chan.post_id,
    )
    .await
    .expect("dm push");
    assert_eq!(2, dm_sent, "one native + one legacy device receive DM push");
    let dm_reqs = capture.for_token(&native_tok);
    let dm_ref = dm_reqs.last().unwrap()["data"]["target_ref"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, dm_resolved) = req_json(
        &app,
        Some(&a_s1),
        Method::POST,
        RESOLVE_PATH,
        json!({"target_ref": dm_ref}),
    )
    .await;
    assert_eq!(200, st);
    assert_eq!(dm_resolved["channel_id"], encode_mm_id(dm_chan.channel_id));
    assert_eq!(dm_resolved["team_id"], "");
    assert_eq!(dm_resolved["post_id"], encode_mm_id(dm_chan.post_id));

    // Session expiry cap: shorten S2 session to 2 min, mint ref via S2 push, check expires_at_ms <= session expiry.
    let s2_for_cap = login(&app, &a).await;
    let sid2_cap = sid_of(&s2_for_cap);
    let cap_tok = format!("cap-tok-{}", Uuid::new_v4().simple());
    req_json(
        &app,
        Some(&s2_for_cap),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": cap_tok, "client_kind": "lite"}),
    )
    .await;
    sqlx::query("UPDATE user_sessions SET expires_at = NOW() + INTERVAL '2 minutes' WHERE id = $1")
        .bind(sid2_cap)
        .execute(&app.db_pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lite_push_devices WHERE user_id = $1 AND session_id = $2")
        .bind(a.id)
        .bind(sid1)
        .execute(&app.db_pool)
        .await
        .unwrap();
    capture.clear_for_tokens(std::slice::from_ref(&cap_tok));
    send_message_notification(
        &app.state,
        a.id,
        dm_chan.channel_id,
        "T".to_string(),
        "S".to_string(),
        "M".to_string(),
        true,
        dm_chan.post_id,
    )
    .await
    .expect("send capped target push");
    let cap_reqs = capture.for_token(&cap_tok);
    assert_eq!(1, cap_reqs.len());
    let s2_ref = cap_reqs[0]["data"]["target_ref"]
        .as_str()
        .unwrap()
        .to_string();
    let (cap_st, cap_resolved) = req_json(
        &app,
        Some(&s2_for_cap),
        Method::POST,
        RESOLVE_PATH,
        json!({"target_ref": s2_ref}),
    )
    .await;
    assert_eq!(200, cap_st);
    let session_exp_ms: i64 = sqlx::query_scalar(
        "SELECT (EXTRACT(EPOCH FROM expires_at) * 1000)::BIGINT FROM user_sessions WHERE id = $1",
    )
    .bind(sid2_cap)
    .fetch_one(&app.db_pool)
    .await
    .unwrap();
    assert!(cap_resolved["expires_at_ms"].as_i64().unwrap() <= session_exp_ms);

    // Logout S2: ref no longer resolves AND no new push even if row manually re-inserted.
    assert_eq!(
        req_json(
            &app,
            Some(&s2_for_cap),
            Method::POST,
            "/api/v4/users/logout",
            json!({})
        )
        .await
        .0,
        200
    );
    // Logout deleted the target rows AND revoked the session token (401 at auth
    // extractor before handler 404; never 200).
    assert_eq!(target_count_for_session(&app, sid2_cap).await, 0);
    let post_logout_resolve = req_json(
        &app,
        Some(&s2_for_cap),
        Method::POST,
        RESOLVE_PATH,
        json!({"target_ref": s2_ref}),
    )
    .await
    .0;
    assert!(
        matches!(post_logout_resolve, 401 | 404),
        "got {post_logout_resolve}"
    );

    let s2_bypass_tok = format!("s2-bypass-{}", Uuid::new_v4().simple());
    let s2_dev = lite_device_id("android");
    insert_direct_lite_device(&app, a.id, sid2_cap, &s2_dev, &s2_bypass_tok).await;
    capture.clear_for_tokens(std::slice::from_ref(&s2_bypass_tok));
    send_message_notification(
        &app.state,
        a.id,
        dm_chan.channel_id,
        "T".to_string(),
        "S".to_string(),
        "M".to_string(),
        true,
        dm_chan.post_id,
    )
    .await
    .expect("send after logout");
    assert!(
        capture.for_token(&s2_bypass_tok).is_empty(),
        "revoked session got no native push"
    );

    // Expired target row -> 404 (fresh target on a live session S3).
    let a_s3 = login(&app, &a).await;
    let s3_tok = format!("s3-live-{}", Uuid::new_v4().simple());
    req_json(
        &app,
        Some(&a_s3),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_device_id("android"), "token": s3_tok, "client_kind": "lite"}),
    )
    .await;
    capture.clear_for_tokens(std::slice::from_ref(&s3_tok));
    send_message_notification(
        &app.state,
        a.id,
        dm_chan.channel_id,
        "T".to_string(),
        "S".to_string(),
        "M".to_string(),
        true,
        dm_chan.post_id,
    )
    .await
    .expect("send on s3");
    let s3_ref = capture.for_token(&s3_tok).last().unwrap()["data"]["target_ref"]
        .as_str()
        .unwrap()
        .to_string();
    let s3_hash = hex::encode(Sha256::digest(s3_ref.as_bytes()));
    sqlx::query("UPDATE native_push_targets SET expires_at = NOW() - INTERVAL '1 second' WHERE token_hash = $1")
        .bind(&s3_hash)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        req_json(
            &app,
            Some(&a_s3),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": s3_ref})
        )
        .await
        .0,
        404
    );

    // Unparseable channel_id -> generic native push with no target_ref key.
    capture.clear_for_tokens(std::slice::from_ref(&s3_tok));
    send_push_to_user(
        &app.state,
        a.id,
        "preview-title".to_string(),
        "preview-body".to_string(),
        json!({"type": "message", "channel_id": "%%%unparseable%%%"}),
        PushPriority::Normal,
    )
    .await
    .expect("send generic no-ref push");
    let generic_reqs = capture.for_token(&s3_tok);
    assert_eq!(generic_reqs.len(), 1);
    assert_eq!(generic_reqs[0]["title"], "RustChat");
    assert_eq!(generic_reqs[0]["body"], "New RustChat activity");
    assert!(generic_reqs[0]["data"].get("target_ref").is_none());
    assert!(!generic_reqs[0].to_string().contains("preview"));

    // Call ringing never sends to Lite rows; legacy device on same account still gets legacy call push.
    sqlx::query("DELETE FROM user_devices WHERE user_id = $1")
        .bind(a.id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO user_devices (user_id, device_id, token, platform) VALUES ($1, $2, $3, 'android')")
        .bind(a.id)
        .bind("android_rn-v2:legacy-call-check")
        .bind("legacy-call-tok-unique")
        .execute(&app.db_pool)
        .await
        .unwrap();
    capture.clear_for_tokens(&["legacy-call-tok-unique".to_string(), s3_tok.clone()]);
    let call_sent = send_call_ringing_notification(
        &app.state,
        a.id,
        chan.channel_id,
        Uuid::new_v4(),
        "Caller".to_string(),
    )
    .await
    .expect("call ringing");
    assert_eq!(
        1, call_sent,
        "legacy device gets call, lite devices skipped"
    );
    assert!(capture.for_token(&s3_tok).is_empty());
    assert_eq!(capture.for_token("legacy-call-tok-unique").len(), 1);

    server.abort();
}

#[tokio::test]
async fn native_send_hmac_headers_verified_end_to_end() {
    let key = "lite-hmac-test-secret-0001";
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "hmac-a").await;
    let access = login(&app, &a).await;
    let tok = format!("hmac-lite-tok-{}", Uuid::new_v4().simple());
    let did = lite_device_id("android");
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": did, "token": tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    let capture = ProxyCapture {
        hmac_key: Some(key.to_string()),
        ..Default::default()
    };
    let (proxy_url, capture, server) = start_proxy_stub_with(capture).await;
    let _env = PushProxyEnvGuard::set_with_key(&proxy_url, Some(key));

    let chan = make_channel(&app, &a, "public", true).await;
    let sent = send_message_notification(
        &app.state,
        a.id,
        chan.channel_id,
        "Secret Channel".to_string(),
        "Secret Sender".to_string(),
        "Secret Body".to_string(),
        false,
        chan.post_id,
    )
    .await
    .expect("native push with HMAC");
    assert_eq!(1, sent);
    assert_eq!(*capture.hmac_failures.lock().unwrap(), 0);
    let reqs = capture.for_token(&tok);
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["profile"], "native_generic_v1");
    assert_eq!(reqs[0]["title"], "RustChat");
    assert_eq!(reqs[0]["body"], "New RustChat activity");

    // Negative control: unsigned request to the stub is rejected with 401 and counted.
    let unsigned = NO_COOKIE_CLIENT
        .post(format!("{proxy_url}/send"))
        .header("Content-Type", "application/json")
        .body(r#"{"token":"unsigned","title":"x","body":"y"}"#)
        .send()
        .await
        .expect("unsigned stub post");
    assert_eq!(401, unsigned.status().as_u16());
    assert_eq!(*capture.hmac_failures.lock().unwrap(), 1);

    server.abort();
}

#[tokio::test]
async fn lite_attach_db_failure_returns_503_non_leaky_and_keeps_existing_row() {
    // Harness creates an isolated random database per spawn_app() call, so a
    // temporary trigger on this DB's lite_push_devices cannot affect other tests.
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "dbfail").await;
    let access = login(&app, &a).await;
    let sid = sid_of(&access);

    let existing_did = format!("android_lite_trigfail_{}:", Uuid::new_v4().simple());
    let new_did = format!("android_lite_trigfail_{}:", Uuid::new_v4().simple());
    let original_tok = "original-existing-token-0001";
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": existing_did, "token": original_tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    sqlx::query(
        "CREATE FUNCTION public.test_block_lite_attach() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
             IF NEW.device_id LIKE 'android_lite_trigfail_%' THEN \
                 RAISE EXCEPTION 'simulated lite persistence failure'; \
             END IF; \
             RETURN NEW; \
         END; \
         $$;",
    )
    .execute(&app.db_pool)
    .await
    .expect("create failure trigger function");
    sqlx::query(
        "CREATE TRIGGER test_block_lite_attach BEFORE INSERT ON lite_push_devices \
         FOR EACH ROW EXECUTE FUNCTION public.test_block_lite_attach();",
    )
    .execute(&app.db_pool)
    .await
    .expect("create failure trigger");

    let replacement_tok = "replacement-secret-token-987654321";
    let resp = NO_COOKIE_CLIENT
        .post(format!("{}{}", app.address, ATTACH_PATH))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"device_id": existing_did, "token": replacement_tok, "client_kind": "lite"}))
        .send()
        .await
        .expect("upsert failing with 503");
    assert_eq!(503, resp.status().as_u16());
    let text = resp.text().await.expect("503 body text");
    for secret in [
        replacement_tok,
        &replacement_tok[..20],
        "simulated lite persistence failure",
        "sqlx",
        "database",
    ] {
        assert!(
            !text.to_lowercase().contains(&secret.to_lowercase()),
            "503 response body contained forbidden sensitive content"
        );
    }

    // Existing row survived failed upsert with original token and session.
    let row = device_row(&app, a.id, &existing_did)
        .await
        .expect("existing row survives");
    assert_eq!(row.0.as_deref(), Some(original_tok));
    assert_eq!(row.2, Some(sid));

    // New insert also fails 503 and persists nothing.
    let new_secret = "brand-new-secret-token-1122334455";
    let resp2 = NO_COOKIE_CLIENT
        .post(format!("{}{}", app.address, ATTACH_PATH))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"device_id": new_did, "token": new_secret, "client_kind": "lite"}))
        .send()
        .await
        .expect("insert failing with 503");
    assert_eq!(503, resp2.status().as_u16());
    let text2 = resp2.text().await.expect("503 text");
    assert!(!text2.contains(new_secret));
    assert!(device_row(&app, a.id, &new_did).await.is_none());

    // Cleanup trigger and verify recovery.
    sqlx::query("DROP TRIGGER test_block_lite_attach ON lite_push_devices")
        .execute(&app.db_pool)
        .await
        .expect("drop trigger");
    sqlx::query("DROP FUNCTION public.test_block_lite_attach()")
        .execute(&app.db_pool)
        .await
        .expect("drop function");
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": new_did, "token": new_secret, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );
}

#[tokio::test]
async fn native_resolve_cache_control_and_body_edge_cases() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "rcedge").await;
    let access = login(&app, &a).await;
    let tok = format!("rcedge-tok-{}", Uuid::new_v4().simple());
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": lite_device_id("android"), "token": tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    let (proxy_url, capture, server) = start_proxy_stub().await;
    let _env = PushProxyEnvGuard::set(&proxy_url);
    let chan = make_channel(&app, &a, "public", true).await;
    send_message_notification(
        &app.state,
        a.id,
        chan.channel_id,
        "C".to_string(),
        "S".to_string(),
        "M".to_string(),
        false,
        chan.post_id,
    )
    .await
    .expect("mint push");
    let target_ref = capture.for_token(&tok)[0]["data"]["target_ref"]
        .as_str()
        .unwrap()
        .to_string();

    let ok_resp = NO_COOKIE_CLIENT
        .post(format!("{}{}", app.address, RESOLVE_PATH))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"target_ref": target_ref}))
        .send()
        .await
        .expect("resolve 200 response");
    assert_eq!(200, ok_resp.status().as_u16());
    assert_eq!(
        ok_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let ok_body: Value = ok_resp.json().await.unwrap();
    assert_eq!(ok_body["channel_id"], encode_mm_id(chan.channel_id));

    // Missing key and wrong JSON type -> 400.
    assert_eq!(
        400,
        req_json(&app, Some(&access), Method::POST, RESOLVE_PATH, json!({}))
            .await
            .0
    );
    assert_eq!(
        400,
        req_json(
            &app,
            Some(&access),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": 123}),
        )
        .await
        .0
    );

    // Oversize body (>64 KiB small_limit) -> bounded extractor non-2xx (413).
    let big_raw = serde_json::to_vec(&json!({
        "target_ref": target_ref,
        "padding": "x".repeat(70_000),
    }))
    .unwrap();
    assert!(big_raw.len() > 64 * 1024);
    let big_status = req_bytes(&app, Some(&access), RESOLVE_PATH, &big_raw).await;
    assert_eq!(413, big_status, "oversize body must be rejected 413");

    // Channel soft-deletion -> 404; restoring deleted_at resolves again.
    sqlx::query("UPDATE channels SET deleted_at = NOW() WHERE id = $1")
        .bind(chan.channel_id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        404,
        req_json(
            &app,
            Some(&access),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref}),
        )
        .await
        .0
    );
    sqlx::query("UPDATE channels SET deleted_at = NULL WHERE id = $1")
        .bind(chan.channel_id)
        .execute(&app.db_pool)
        .await
        .unwrap();
    assert_eq!(
        200,
        req_json(
            &app,
            Some(&access),
            Method::POST,
            RESOLVE_PATH,
            json!({"target_ref": target_ref}),
        )
        .await
        .0
    );

    server.abort();
}

#[tokio::test]
async fn notifications_test_endpoint_sends_generic_native_without_test_fields() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "ntf-test").await;
    let access = login(&app, &a).await;
    let native_tok = format!("ntf-native-{}", Uuid::new_v4().simple());
    let legacy_tok = format!("ntf-legacy-{}", Uuid::new_v4().simple());
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": lite_device_id("android"), "token": native_tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": format!("android_rn-v2:{legacy_tok}")}),
        )
        .await
        .0,
        200
    );

    let (proxy_url, capture, server) = start_proxy_stub().await;
    let _env = PushProxyEnvGuard::set(&proxy_url);

    let (st, body) = req_json(
        &app,
        Some(&access),
        Method::POST,
        "/api/v4/notifications/test",
        json!({}),
    )
    .await;
    assert_eq!(200, st, "test notification response: {body}");
    assert_eq!(body["status"], "OK");

    let native_reqs = capture.for_token(&native_tok);
    assert_eq!(1, native_reqs.len());
    let nr = &native_reqs[0];
    assert_eq!(nr["profile"], "native_generic_v1");
    assert_eq!(nr["title"], "RustChat");
    assert_eq!(nr["body"], "New RustChat activity");
    let raw = nr.to_string();
    for forbidden in [
        "test_channel_",
        "test_post_",
        "This is a test push notification",
        "Test Notification",
        "Test Notifications",
    ] {
        assert!(
            !raw.contains(forbidden),
            "native test push contained forbidden content"
        );
    }
    assert!(nr["data"].get("target_ref").is_none());

    // Legacy device still receives legacy test preview unchanged.
    let legacy_reqs = capture.for_token(&legacy_tok);
    assert_eq!(1, legacy_reqs.len());
    assert_eq!(legacy_reqs[0]["title"], "Test Notification");

    server.abort();
}

#[tokio::test]
async fn native_invalid_token_cleanup_preserves_rotated_and_503_keeps_ios_row() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "inv-tok-a").await;
    let b = register_member(&app, "inv-tok-b").await;
    let a_tok = login(&app, &a).await;
    let b_tok = login(&app, &b).await;
    let ch = make_channel(&app, &a, "public", true).await;

    let t1 = format!("rot-t1-{}", Uuid::new_v4().simple());
    let t2 = format!("rot-t2-{}", Uuid::new_v4().simple());
    let d1 = lite_device_id("android");
    assert_eq!(
        req_json(
            &app,
            Some(&a_tok),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": d1, "token": t1, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    let capture = ProxyCapture {
        gone_tokens: Arc::new(Mutex::new(vec![t1.clone()])),
        ..Default::default()
    };
    let (proxy_url, capture, server) = start_proxy_stub_with(capture).await;
    let _env = PushProxyEnvGuard::set(&proxy_url);

    // Dead T1 returns 410 from proxy -> backend removes T1 row.
    send_message_notification(
        &app.state,
        a.id,
        ch.channel_id,
        "C".to_string(),
        "S".to_string(),
        "M".to_string(),
        false,
        ch.post_id,
    )
    .await
    .expect("send to dead token");
    assert!(device_row(&app, a.id, &d1).await.is_none());

    // Rotate to T2 on D1; stale duplicate T1 row also re-inserted on another device_id.
    assert_eq!(
        req_json(
            &app,
            Some(&a_tok),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": d1, "token": t2, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );
    let d_stale = lite_device_id("android");
    insert_direct_lite_device(&app, a.id, sid_of(&a_tok), &d_stale, &t1).await;
    assert_eq!(device_count(&app, a.id).await, 2);

    send_message_notification(
        &app.state,
        a.id,
        ch.channel_id,
        "C".to_string(),
        "S".to_string(),
        "M".to_string(),
        false,
        ch.post_id,
    )
    .await
    .expect("send after rotation");
    // Stale T1 row deleted by exact token match; rotated T2 row survives.
    assert!(device_row(&app, a.id, &d_stale).await.is_none());
    let rotated_row = device_row(&app, a.id, &d1)
        .await
        .expect("rotated row survives");
    assert_eq!(rotated_row.0.as_deref(), Some(t2.as_str()));
    assert_eq!(capture.for_token(&t2).len(), 1);

    // Native iOS receiving proxy 503 APNS-not-configured does NOT delete the row.
    let ios_tok = format!("ios-apns-tok-{}", Uuid::new_v4().simple());
    let ios_did = lite_device_id("ios");
    assert_eq!(
        req_json(
            &app,
            Some(&b_tok),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": ios_did, "token": ios_tok, "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );
    *capture.ios_apns_503.lock().unwrap() = true;
    let b_ch = make_channel(&app, &b, "public", true).await;
    let sent = send_message_notification(
        &app.state,
        b.id,
        b_ch.channel_id,
        "C".to_string(),
        "S".to_string(),
        "M".to_string(),
        false,
        b_ch.post_id,
    )
    .await
    .expect("ios push proxy 503 fanout");
    assert_eq!(
        0, sent,
        "unavailable APNS proxy send is not a successful delivery"
    );
    let ios_row = device_row(&app, b.id, &ios_did)
        .await
        .expect("iOS row survives 503");
    assert_eq!(ios_row.0.as_deref(), Some(ios_tok.as_str()));
    assert_eq!(ios_row.3.as_deref(), Some("ios"));
    assert_eq!(capture.for_token(&ios_tok).len(), 1);
    assert_eq!(capture.for_token(&ios_tok)[0]["platform"], "ios");

    server.abort();
}

#[tokio::test]
async fn admin_wipe_user_cascades_lite_devices_and_targets() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let u = register_member(&app, "wipe-lt").await;
    let t = login(&app, &u).await;
    let sid = sid_of(&t);
    let did = lite_device_id("android");
    assert_eq!(
        req_json(
            &app,
            Some(&t),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": did, "token": "wipe-lite-tok-0001", "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );
    let ch = make_channel(&app, &u, "public", true).await;
    insert_direct_target(&app, u.id, sid, ch.channel_id, "wipe-target-ref-123").await;
    assert_eq!(device_count(&app, u.id).await, 1);

    AdminRepository::new(&app.db_pool)
        .wipe_user(u.id)
        .await
        .expect("wipe user with lite device and target");
    assert_eq!(device_count(&app, u.id).await, 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
            .bind(u.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(target_count_for_session(&app, sid).await, 0);
}

#[tokio::test]
async fn native_push_rollout_gate_and_emergency_disable() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _flag = NativePushEnabledGuard::set(Some("false"));
    let a = register_member(&app, "rollout").await;
    let access = login(&app, &a).await;
    let chan = make_channel(&app, &a, "public", true).await;

    let cfg: Value = app
        .api_client
        .get(format!("{}/api/v4/config/client?format=old", app.address))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cfg["NativePushProfile"], "false");

    let lite_did = lite_device_id("android");
    let (st, body) = req_json(
        &app,
        Some(&access),
        Method::POST,
        ATTACH_PATH,
        json!({"device_id": lite_did, "token": "rollout-lite-tok-1", "client_kind": "lite"}),
    )
    .await;
    assert_eq!(503, st, "disabled native push attach: {body}");
    assert_eq!(device_count(&app, a.id).await, 0);

    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": "android_rn-v2:rollout-legacy-tok"}),
        )
        .await
        .0,
        200
    );

    let cols: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns WHERE table_name = 'user_devices'",
    )
    .fetch_all(&app.db_pool)
    .await
    .unwrap();
    assert!(!cols.iter().any(|c| c == "client_kind" || c == "session_id"));

    insert_direct_lite_device(
        &app,
        a.id,
        sid_of(&access),
        &lite_did,
        "rollout-lite-tok-pre",
    )
    .await;
    let (proxy_url, capture, server) = start_proxy_stub().await;
    {
        let _env = PushProxyEnvGuard::set(&proxy_url);
        send_message_notification(
            &app.state,
            a.id,
            chan.channel_id,
            "Preview title".to_string(),
            "Preview sender".to_string(),
            "PREVIEW BODY".to_string(),
            false,
            chan.post_id,
        )
        .await
        .unwrap();
        assert!(capture.for_token("rollout-lite-tok-pre").is_empty());
        assert_eq!(capture.for_token("rollout-legacy-tok").len(), 1);

        std::env::set_var("NATIVE_PUSH_ENABLED", "true");
        let cfg_on: Value = app
            .api_client
            .get(format!("{}/api/v4/config/client?format=old", app.address))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cfg_on["NativePushProfile"], "true");
        let did2 = lite_device_id("android");
        assert_eq!(
            req_json(
                &app,
                Some(&access),
                Method::POST,
                ATTACH_PATH,
                json!({"device_id": did2, "token": "rollout-lite-tok-2", "client_kind": "lite"}),
            )
            .await
            .0,
            200
        );
        let in_legacy_table: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM user_devices WHERE token = $1")
                .bind("rollout-lite-tok-2")
                .fetch_one(&app.db_pool)
                .await
                .unwrap();
        assert_eq!(in_legacy_table, 0);

        std::env::set_var("NATIVE_PUSH_ENABLED", "false");
        let before = capture.requests.lock().unwrap().len();
        send_message_notification(
            &app.state,
            a.id,
            chan.channel_id,
            "Preview title".to_string(),
            "Preview sender".to_string(),
            "PREVIEW BODY".to_string(),
            false,
            chan.post_id,
        )
        .await
        .unwrap();
        let reqs = capture.requests.lock().unwrap();
        let new_reqs = &reqs[before..];
        assert!(new_reqs.iter().all(|r| r["profile"] != "native_generic_v1"));
        assert!(new_reqs
            .iter()
            .all(|r| r["token"] != "rollout-lite-tok-pre"));
        assert!(new_reqs.iter().all(|r| r["token"] != "rollout-lite-tok-2"));
        assert_eq!(
            new_reqs
                .iter()
                .filter(|r| r["token"] == "rollout-legacy-tok")
                .count(),
            1
        );
    }
    server.abort();
}

#[tokio::test]
async fn pre_580_legacy_queries_never_select_lite_rows_and_downgrade_safe() {
    let app = spawn_app().await;
    let _lock = PROXY_ENV_LOCK.lock().await;
    let _native_flag = NativePushEnabledGuard::enable();
    let a = register_member(&app, "mixedold").await;
    let access = login(&app, &a).await;

    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": "android_rn-v2:oldworker-legacy-tok"}),
        )
        .await
        .0,
        200
    );
    let lite_did = lite_device_id("android");
    assert_eq!(
        req_json(
            &app,
            Some(&access),
            Method::POST,
            ATTACH_PATH,
            json!({"device_id": lite_did, "token": "oldworker-lite-secret-tok", "client_kind": "lite"}),
        )
        .await
        .0,
        200
    );

    // Exact pre-#580 SQL strings from main (push_notifications.rs and system_repository.rs).
    let pn_src = include_str!("../src/services/push_notifications.rs");
    assert!(pn_src.contains(
        "SELECT token, platform FROM user_devices WHERE user_id = $1 AND token IS NOT NULL"
    ));
    let old_push_rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT token, platform FROM user_devices WHERE user_id = $1 AND token IS NOT NULL",
    )
    .bind(a.id)
    .fetch_all(&app.db_pool)
    .await
    .unwrap();
    let old_diag_rows: Vec<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT token, platform FROM user_devices WHERE user_id = $1")
            .bind(a.id)
            .fetch_all(&app.db_pool)
            .await
            .unwrap();

    for rows in [&old_push_rows, &old_diag_rows] {
        assert_eq!(rows.len(), 1);
        let tok = rows[0].0.as_deref().unwrap_or("");
        assert_eq!(tok, "oldworker-legacy-tok");
        assert_ne!(tok, "oldworker-lite-secret-tok");
    }

    // Legacy binary's attach upsert statement still works unchanged on user_devices.
    sqlx::query(
        "INSERT INTO user_devices (user_id, device_id, token, platform) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (user_id, device_id) \
         DO UPDATE SET token = $3, platform = $4, last_seen_at = NOW()",
    )
    .bind(a.id)
    .bind("android_rn-v2:oldworker-upsert")
    .bind("oldworker-upsert-tok")
    .bind("android")
    .execute(&app.db_pool)
    .await
    .expect("pre-#580 INSERT shape compatible with migrated schema");

    // Downgrade to pre-#580 code: old SELECT still only sees legacy rows while Lite rows
    // remain untouched for forward rollback (or explicit operator purge).
    let after_downgrade: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT token, platform FROM user_devices WHERE user_id = $1 AND token IS NOT NULL",
    )
    .bind(a.id)
    .fetch_all(&app.db_pool)
    .await
    .unwrap();
    assert!(after_downgrade
        .iter()
        .all(|r| { r.0.as_deref() != Some("oldworker-lite-secret-tok") }));
    let lite_after_downgrade: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM lite_push_devices WHERE user_id = $1")
            .bind(a.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap();
    assert_eq!(
        lite_after_downgrade, 1,
        "Lite row retained for forward rollback"
    );

    sqlx::query("DELETE FROM native_push_targets")
        .execute(&app.db_pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lite_push_devices")
        .execute(&app.db_pool)
        .await
        .unwrap();
    let lite_after_purge: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM lite_push_devices WHERE user_id = $1")
            .bind(a.id)
            .fetch_one(&app.db_pool)
            .await
            .unwrap();
    assert_eq!(lite_after_purge, 0);
    assert!(device_row(&app, a.id, "android_rn-v2:oldworker-upsert")
        .await
        .is_some());
    assert!(device_row(&app, a.id, "android_rn-v2:oldworker-legacy-tok")
        .await
        .is_some());
}
