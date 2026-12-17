//! Shared real-backend harness for the E6 mobile light-client journeys.
//!
//! Every test boots the production application through `common::spawn_app`
//! (PostgreSQL, Redis and S3-compatible storage). These helpers only register
//! users, create team/channel fixtures, and assert Mattermost-shaped payloads
//! against the checked-in JSON fixtures.

pub use crate::common::{spawn_app, TestApp};

use std::sync::Arc;

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use reqwest::StatusCode;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use uuid::Uuid;

pub const PASSWORD: &str = "Mobile-Pass-123!";

pub struct MobileUser {
    pub id: Uuid,
    pub mm_id: String,
    pub username: String,
    pub email: String,
}

pub struct ChannelRef {
    pub mm_id: String,
}

pub fn fixture(file: &str, key: &str) -> Value {
    let raw = match file {
        "auth.json" => include_str!("../fixtures/mobile/auth.json"),
        "mobile.json" => include_str!("../fixtures/mobile/mobile.json"),
        "threads.json" => include_str!("../fixtures/mobile/threads.json"),
        "search.json" => include_str!("../fixtures/mobile/search.json"),
        "notifications.json" => include_str!("../fixtures/mobile/notifications.json"),
        "calls.json" => include_str!("../fixtures/mobile/calls.json"),
        "posts.json" | "interactions.json" | "reconnect.json" => {
            include_str!("../fixtures/mobile/journeys.json")
        }
        other => panic!("unknown mobile fixture file {other}"),
    };
    let root: Value = serde_json::from_str(raw).expect("fixture file is valid JSON");
    let root = match file {
        "posts.json" => root.get("posts"),
        "interactions.json" => root.get("interactions"),
        "reconnect.json" => root.get("reconnect"),
        _ => Some(&root),
    }
    .unwrap_or_else(|| panic!("fixture {file} has no section"));
    root.get(key)
        .unwrap_or_else(|| panic!("fixture {file} has no key {key}"))
        .clone()
}

pub fn filled(template: Value, replacements: &[(&str, &str)]) -> Value {
    match template {
        Value::String(value) => {
            let mut out = value;
            for (from, to) in replacements {
                out = out.replace(from, to);
            }
            Value::String(out)
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| filled(item, replacements))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| (key, filled(value, replacements)))
                .collect(),
        ),
        other => other,
    }
}

pub fn assert_shape(fixture: &Value, actual: &Value, path: &str) {
    match fixture {
        Value::Object(expected) => {
            let object = actual
                .as_object()
                .unwrap_or_else(|| panic!("{path}: expected object, got {actual}"));
            for (key, expected_value) in expected {
                let actual_value = object
                    .get(key)
                    .unwrap_or_else(|| panic!("{path}.{key}: missing in {actual}"));
                assert_shape(expected_value, actual_value, &format!("{path}.{key}"));
            }
        }
        Value::Array(expected) => {
            let array = actual
                .as_array()
                .unwrap_or_else(|| panic!("{path}: expected array, got {actual}"));
            if let Some(item_shape) = expected.first() {
                for (index, item) in array.iter().enumerate() {
                    assert_shape(item_shape, item, &format!("{path}[{index}]"));
                }
            }
        }
        Value::String(_) => assert!(actual.is_string(), "{path}: expected string, got {actual}"),
        Value::Number(_) => assert!(actual.is_number(), "{path}: expected number, got {actual}"),
        Value::Bool(_) => assert!(actual.is_boolean(), "{path}: expected bool, got {actual}"),
        Value::Null => assert!(actual.is_null(), "{path}: expected null, got {actual}"),
    }
}

/// Reject unexpected top-level response fields for sensitive payloads while
/// still allowing nested values (for example opaque `props`/`timezone` maps)
/// to vary.
pub fn assert_no_extra_top_level_keys(fixture: &Value, actual: &Value, path: &str) {
    let (Some(expected), Some(object)) = (fixture.as_object(), actual.as_object()) else {
        panic!("{path}: expected objects for top-level key check");
    };
    for key in object.keys() {
        assert!(
            expected.contains_key(key),
            "{path}: unexpected response key {key}"
        );
    }
}

/// Compare an issued credential against a recorded location/body without ever
/// printing the credential or the payload in failure output.
pub fn assert_token_not_in(assertion: &str, token: &str, haystack: &str) {
    assert!(
        !haystack.contains(token),
        "{assertion}: issued token material leaked"
    );
}

#[derive(Clone)]
pub struct OidcIdentity {
    pub subject: String,
    pub email: String,
    pub username: String,
    pub name: String,
    pub groups: Vec<String>,
}

#[derive(Clone)]
struct OidcState {
    issuer: String,
    access_token: String,
    identity: Arc<Mutex<OidcIdentity>>,
}

pub struct OidcProvider {
    pub issuer: String,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for OidcProvider {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn discovery(State(state): State<OidcState>) -> Json<Value> {
    let issuer = state.issuer;
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/jwks"),
        "userinfo_endpoint": format!("{issuer}/userinfo"),
        "scopes_supported": ["openid", "profile", "email"],
    }))
}

async fn token(State(state): State<OidcState>) -> Json<Value> {
    Json(json!({
        "access_token": state.access_token,
        "token_type": "Bearer",
        "expires_in": 3600,
    }))
}

async fn userinfo(State(state): State<OidcState>) -> Json<Value> {
    let identity = state.identity.lock().await.clone();
    Json(json!({
        "sub": identity.subject,
        "email": identity.email,
        "email_verified": true,
        "preferred_username": identity.username,
        "name": identity.name,
        "groups": identity.groups,
    }))
}

pub async fn spawn_oidc_provider(identity: OidcIdentity) -> OidcProvider {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback OIDC provider");
    let issuer = format!("http://{}", listener.local_addr().expect("local address"));
    let identity = Arc::new(Mutex::new(identity));
    let state = OidcState {
        issuer: issuer.clone(),
        access_token: format!("access-{}", Uuid::new_v4().simple()),
        identity: identity.clone(),
    };
    let router = Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/token", post(token))
        .route("/userinfo", get(userinfo))
        .with_state(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    OidcProvider { issuer, handle }
}

pub async fn create_org(app: &TestApp, label: &str) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("{label} {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");
    org_id
}

pub async fn register_user(app: &TestApp, org_id: Uuid, prefix: &str) -> MobileUser {
    let username = format!("{prefix}{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.test");

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": PASSWORD,
            "display_name": format!("Mobile {prefix}"),
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register mobile user");
    assert_eq!(StatusCode::OK, response.status(), "register {prefix}");

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("lookup registered user");
    MobileUser {
        id,
        mm_id: encode_mm_id(id),
        username,
        email,
    }
}

pub async fn login_v4(app: &TestApp, user: &MobileUser) -> String {
    let request = filled(
        fixture("auth.json", "login_request"),
        &[("__LOGIN_ID__", &user.email), ("__PASSWORD__", PASSWORD)],
    );
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&request)
        .send()
        .await
        .expect("v4 password login");
    assert_eq!(StatusCode::OK, response.status(), "v4 login");
    assert!(
        response.headers().get("location").is_none(),
        "login must not redirect with credentials or tokens in the URL"
    );
    let cookie = response
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("v4 login sets MMAUTHTOKEN cookie");
    assert!(cookie.contains("MMAUTHTOKEN="), "auth cookie is set");
    assert!(cookie.contains("HttpOnly"), "auth cookie is HttpOnly");
    let token = response
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("v4 login returns Token header")
        .to_string();
    let body: Value = response.json().await.expect("login JSON body");
    let login_fixture = fixture("auth.json", "login_response");
    assert_shape(&login_fixture, &body, "login_response");
    assert_no_extra_top_level_keys(&login_fixture, &body, "login_response");
    assert_eq!(body["id"], user.mm_id);
    assert_eq!(body["username"], user.username);
    assert_eq!(body["email"], user.email);
    assert_eq!(body["email_verified"], true);
    assert_eq!(
        body["props"],
        json!({}),
        "login props is an empty object without a custom status"
    );
    assert!(
        body["roles"]
            .as_str()
            .unwrap_or_default()
            .split_whitespace()
            .any(|role| role == "system_user"),
        "login response roles include system_user"
    );
    assert_token_not_in("login response body", &token, &body.to_string());
    token
}

pub async fn create_team(app: &TestApp, org_id: Uuid, creator: &MobileUser) -> Uuid {
    let team_id = Uuid::new_v4();
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let name = format!("mobileteam{suffix}");
    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) \
         VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(&name)
    .bind(format!("Mobile Team {suffix}"))
    .execute(&app.db_pool)
    .await
    .expect("create team fixture");
    sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
        .bind(team_id)
        .bind(creator.id)
        .execute(&app.db_pool)
        .await
        .expect("add creator to team");
    team_id
}

pub async fn add_team_member(app: &TestApp, team_id: Uuid, user: &MobileUser) {
    sqlx::query(
        "INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member') \
         ON CONFLICT DO NOTHING",
    )
    .bind(team_id)
    .bind(user.id)
    .execute(&app.db_pool)
    .await
    .expect("add team member fixture");
}

pub async fn create_channel(
    app: &TestApp,
    token: &str,
    team_id: Uuid,
    name: &str,
    display_name: &str,
    channel_type: &str,
) -> ChannelRef {
    let mut request = filled(
        fixture("mobile.json", "channel_create_request"),
        &[
            ("__TEAM_ID__", &encode_mm_id(team_id)),
            ("__NAME__", name),
            ("__DISPLAY_NAME__", display_name),
        ],
    );
    request["type"] = Value::String(channel_type.to_string());
    let response = app
        .api_client
        .post(format!("{}/api/v4/channels", app.address))
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .expect("create channel");
    assert_eq!(
        StatusCode::CREATED,
        response.status(),
        "create channel {name}"
    );
    let body: Value = response.json().await.expect("channel JSON");
    assert_shape(
        &fixture("mobile.json", "channel_response"),
        &body,
        "channel_response",
    );
    assert_eq!(
        body["team_id"],
        encode_mm_id(team_id),
        "channel keeps its team id"
    );
    let mm_id = body["id"]
        .as_str()
        .expect("channel response has id")
        .to_string();
    ChannelRef { mm_id }
}

pub async fn add_channel_member(
    app: &TestApp,
    token: &str,
    channel: &ChannelRef,
    user: &MobileUser,
) {
    let response = app
        .api_client
        .post(format!(
            "{}/api/v4/channels/{}/members",
            app.address, channel.mm_id
        ))
        .bearer_auth(token)
        .json(&json!({"user_id": user.mm_id}))
        .send()
        .await
        .expect("add channel member");
    assert_eq!(StatusCode::CREATED, response.status(), "add channel member");
    let body: Value = response.json().await.expect("channel member JSON");
    assert_shape(
        &fixture("mobile.json", "channel_member_response"),
        &body,
        "channel_member_response",
    );
}

pub async fn create_dm(app: &TestApp, token: &str, a: &MobileUser, b: &MobileUser) -> ChannelRef {
    let request = filled(
        fixture("mobile.json", "direct_channel_request"),
        &[("__USER_A__", &a.mm_id), ("__USER_B__", &b.mm_id)],
    );
    let response = app
        .api_client
        .post(format!("{}/api/v4/channels/direct", app.address))
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .expect("create DM channel");
    assert_eq!(StatusCode::CREATED, response.status(), "create DM");
    let body: Value = response.json().await.expect("DM JSON");
    assert_shape(
        &fixture("mobile.json", "channel_response"),
        &body,
        "dm_channel_response",
    );
    assert_eq!(body["team_id"], "", "D channel has empty team_id");
    let mm_id = body["id"].as_str().expect("DM id").to_string();
    ChannelRef { mm_id }
}

pub async fn create_group_dm(
    app: &TestApp,
    token: &str,
    a: &MobileUser,
    b: &MobileUser,
    c: &MobileUser,
) -> ChannelRef {
    let request = filled(
        fixture("mobile.json", "group_channel_request"),
        &[
            ("__USER_A__", &a.mm_id),
            ("__USER_B__", &b.mm_id),
            ("__USER_C__", &c.mm_id),
        ],
    );
    let response = app
        .api_client
        .post(format!("{}/api/v4/channels/group", app.address))
        .bearer_auth(token)
        .json(&request)
        .send()
        .await
        .expect("create group DM");
    assert_eq!(StatusCode::CREATED, response.status(), "create group DM");
    let body: Value = response.json().await.expect("GM JSON");
    assert_shape(
        &fixture("mobile.json", "channel_response"),
        &body,
        "gm_channel_response",
    );
    assert_eq!(body["team_id"], "", "G channel has empty team_id");
    let mm_id = body["id"].as_str().expect("GM id").to_string();
    ChannelRef { mm_id }
}

pub async fn create_post(app: &TestApp, token: &str, channel: &ChannelRef, message: &str) -> Value {
    let response = app
        .api_client
        .post(format!("{}/api/v4/posts", app.address))
        .bearer_auth(token)
        .json(&json!({"channel_id": channel.mm_id, "message": message}))
        .send()
        .await
        .expect("create post");
    assert_eq!(StatusCode::OK, response.status(), "create post");
    response.json().await.expect("post JSON")
}
