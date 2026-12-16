//! J1 authentication: v4 password login/logout and OIDC login with the
//! loopback provider fixture supported by the backend test harness.

use std::sync::Arc;

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::harness::{
    assert_shape, create_org, fixture, login_v4, register_user, spawn_app, TestApp,
};

fn query_param(url: &str, name: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == name {
            return urlencoding::decode(value)
                .ok()
                .map(|value| value.into_owned());
        }
    }
    None
}

fn cookie_value(set_cookie: &str, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for part in set_cookie.split(';') {
        if let Some(value) = part.trim().strip_prefix(&prefix) {
            return Some(value.to_string());
        }
    }
    None
}

#[derive(Clone)]
struct OidcIdentity {
    subject: String,
    email: String,
    username: String,
    name: String,
    groups: Vec<String>,
}

#[derive(Clone)]
struct OidcState {
    issuer: String,
    access_token: String,
    identity: Arc<Mutex<OidcIdentity>>,
}

struct OidcProvider {
    issuer: String,
    identity: Arc<Mutex<OidcIdentity>>,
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

async fn spawn_oidc_provider(identity: OidcIdentity) -> OidcProvider {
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
    OidcProvider {
        issuer,
        identity,
        handle,
    }
}

async fn create_oidc_sso(app: &TestApp, admin_token: &str, issuer: &str) -> String {
    let provider_key = format!("mobileoidc{}", &Uuid::new_v4().simple().to_string()[..8]);
    let response = app
        .api_client
        .post(format!("{}/api/v1/admin/sso", app.address))
        .bearer_auth(admin_token)
        .json(&json!({
            "provider_key": provider_key,
            "provider_type": "oidc",
            "display_name": "Mobile OIDC",
            "issuer_url": issuer,
            "client_id": format!("client-{}", Uuid::new_v4().simple()),
            "client_secret": format!("secret-{}", Uuid::new_v4().simple()),
            "is_active": true,
            "auto_provision": true,
            "default_role": "member",
            "groups_claim": "groups",
            "role_mappings": {"users": "member"},
        }))
        .send()
        .await
        .expect("create OIDC SSO config");
    assert_eq!(StatusCode::OK, response.status(), "SSO config creation");
    provider_key
}

#[tokio::test]
async fn j1_password_login_me_and_logout() {
    let app = spawn_app().await;
    let org_id = create_org(&app, "J1 Auth Org").await;
    let user = register_user(&app, org_id, "j1login").await;
    let token = login_v4(&app, &user).await;

    let me = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("GET /users/me");
    assert_eq!(StatusCode::OK, me.status());
    let me_body: Value = me.json().await.expect("me JSON");
    assert_shape(
        &fixture("auth.json", "login_response"),
        &me_body,
        "user_me_response",
    );
    assert_eq!(me_body["id"], user.mm_id);
    assert_eq!(me_body["username"], user.username);

    let logout = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("logout");
    assert_eq!(StatusCode::OK, logout.status());
    assert!(
        logout.headers().get("location").is_none(),
        "logout does not redirect with token material"
    );
    let cookie = logout
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("logout clears cookie");
    assert!(cookie.contains("MMAUTHTOKEN="), "clears auth cookie");
    assert!(cookie.contains("Max-Age=0"), "cookie is expired");
    let logout_body: Value = logout.json().await.expect("logout JSON");
    assert_shape(
        &fixture("auth.json", "logout_response"),
        &logout_body,
        "logout_response",
    );

    let denied = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("me after logout");
    assert_eq!(StatusCode::UNAUTHORIZED, denied.status());
    let error_body: Value = denied.json().await.expect("logout error JSON");
    assert_shape(
        &fixture("auth.json", "error_response"),
        &error_body,
        "logout_error_response",
    );

    let fresh_token = login_v4(&app, &user).await;
    let me_again = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&fresh_token)
        .send()
        .await
        .expect("me after fresh login");
    assert_eq!(StatusCode::OK, me_again.status());
}

#[tokio::test]
async fn j1_oidc_login_callback_and_code_exchange_issue_session() {
    let app = spawn_app().await;
    let org_id = create_org(&app, "J1 OIDC Org").await;
    let admin = register_user(&app, org_id, "j1oidcadmin").await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin.id)
        .execute(&app.db_pool)
        .await
        .expect("promote OIDC admin");
    let admin_token = login_v4(&app, &admin).await;

    let username = format!("oidcmobile{}", &Uuid::new_v4().simple().to_string()[..8]);
    let email = format!("{username}@example.test");
    let provider = spawn_oidc_provider(OidcIdentity {
        subject: format!("sub-{}", Uuid::new_v4().simple()),
        email: email.clone(),
        username: username.clone(),
        name: "OIDC Mobile User".to_string(),
        groups: vec!["users".to_string()],
    })
    .await;
    let _identity = provider.identity.clone();
    let provider_key = create_oidc_sso(&app, &admin_token, &provider.issuer).await;

    let login = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{provider_key}/login?redirect_uri=/",
            app.address
        ))
        .send()
        .await
        .expect("OIDC login redirect");
    assert!(
        login.status().is_redirection(),
        "OIDC login redirects to provider"
    );
    let location = login
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("OIDC login Location")
        .to_string();
    assert!(
        !location.contains("token="),
        "authorize redirect must not carry a session token"
    );
    let state = query_param(&location, "state").expect("redirect includes state");

    let callback = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{provider_key}/callback?code=fixture-code&state={}",
            app.address,
            urlencoding::encode(&state)
        ))
        .send()
        .await
        .expect("OIDC callback");
    assert!(
        callback.status().is_redirection(),
        "OIDC callback redirects with exchange cookie"
    );
    let callback_location = callback
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        !callback_location.contains("token="),
        "callback redirect must not carry token material"
    );
    let set_cookie = callback
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("callback sets RCOAUTHCODE cookie");
    let code = cookie_value(set_cookie, "RCOAUTHCODE").expect("exchange code cookie");

    let exchange = app
        .api_client
        .post(format!("{}/api/v1/oauth2/exchange", app.address))
        .json(&json!({"code": code}))
        .send()
        .await
        .expect("OIDC code exchange");
    assert_eq!(StatusCode::OK, exchange.status());
    let exchange_body: Value = exchange.json().await.expect("exchange JSON");
    let token = exchange_body["token"]
        .as_str()
        .expect("exchange returns token")
        .to_string();

    let me = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("OIDC /users/me");
    assert_eq!(StatusCode::OK, me.status());
    let me_body: Value = me.json().await.expect("OIDC me JSON");
    assert_shape(
        &fixture("auth.json", "login_response"),
        &me_body,
        "oidc_login_response",
    );
    assert_eq!(me_body["username"], username);
    assert_eq!(me_body["email"], email);

    let logout = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("OIDC logout");
    assert_eq!(StatusCode::OK, logout.status());
    let denied = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("OIDC me after logout");
    assert_eq!(StatusCode::UNAUTHORIZED, denied.status());
}
