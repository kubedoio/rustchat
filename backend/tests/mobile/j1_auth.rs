//! J1 authentication: v4 password login/logout and mobile OIDC login with the
//! loopback provider fixture supported by the backend test harness.

use std::sync::Arc;

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use reqwest::StatusCode;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::harness::{
    assert_no_extra_top_level_keys, assert_shape, assert_token_not_in, create_org, fixture,
    login_v4, register_user, spawn_app, TestApp,
};

fn s256_challenge(code_verifier: &str) -> String {
    let hash = Sha256::digest(code_verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(hash)
}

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
    OidcProvider { issuer, handle }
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

async fn configure_rustchat_redirect_scheme(app: &TestApp) {
    let updated = sqlx::query(
        "UPDATE server_config \
         SET site = jsonb_set(COALESCE(site, '{}'::jsonb), '{app_custom_url_schemes}', $1::jsonb, true) \
         WHERE id = 'default'",
    )
    .bind(json!(["mmauth://", "mmauthbeta://", "rustchat://"]))
    .execute(&app.db_pool)
    .await
    .expect("configure mobile redirect schemes");
    assert_eq!(
        1,
        updated.rows_affected(),
        "default server_config row updated"
    );
}

#[tokio::test]
async fn j1_oidc_mobile_login_callback_and_code_exchange_issue_session() {
    let app = spawn_app().await;
    let org_id = create_org(&app, "J1 OIDC Org").await;
    let admin = register_user(&app, org_id, "j1oidcadmin").await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin.id)
        .execute(&app.db_pool)
        .await
        .expect("promote OIDC admin");
    let admin_token = login_v4(&app, &admin).await;
    configure_rustchat_redirect_scheme(&app).await;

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
    let provider_key = create_oidc_sso(&app, &admin_token, &provider.issuer).await;

    let mobile_state = format!("mobile-state-{}", Uuid::new_v4().simple());
    let code_verifier = format!("mobile-verifier-{}", Uuid::new_v4().simple());
    let code_challenge = s256_challenge(&code_verifier);

    let login = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{provider_key}/login?mobile=true&redirect_to={}&state={}&code_challenge={}&code_challenge_method=S256",
            app.address,
            urlencoding::encode("rustchat://callback"),
            urlencoding::encode(&mobile_state),
            urlencoding::encode(&code_challenge),
        ))
        .send()
        .await
        .expect("mobile OIDC login redirect");
    assert!(
        login.status().is_redirection(),
        "mobile OIDC login redirects to provider"
    );
    let login_location = login
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("mobile OIDC login Location")
        .to_string();
    assert!(
        login_location.starts_with(&format!("{}/authorize?", provider.issuer)),
        "authorize redirect targets the configured provider"
    );
    for forbidden in ["access_token=", "token=", "login_code="] {
        assert!(
            !login_location.contains(forbidden),
            "authorize redirect must not carry {forbidden}"
        );
    }
    let oauth_state = query_param(&login_location, "state").expect("redirect includes state");

    let callback = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{provider_key}/callback?code=fixture-code&state={}",
            app.address,
            urlencoding::encode(&oauth_state)
        ))
        .send()
        .await
        .expect("mobile OIDC callback");
    assert!(
        callback.status().is_redirection(),
        "mobile OIDC callback redirects to the app callback"
    );
    assert!(
        callback.headers().get("set-cookie").is_none(),
        "mobile callback must not set an auth cookie"
    );
    let callback_location = callback
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let callback_body = callback.text().await.expect("mobile callback body");
    assert!(
        callback_location.starts_with("rustchat://callback?"),
        "callback uses the requested mobile redirect"
    );
    let login_code = query_param(&callback_location, "login_code")
        .expect("callback redirect includes one-time login_code");
    assert!(!login_code.is_empty(), "login_code is non-empty");
    assert_eq!(
        query_param(&callback_location, "code").as_deref(),
        Some(login_code.as_str()),
        "legacy code alias matches the one-time login_code"
    );
    assert!(
        query_param(&callback_location, "srv").is_some(),
        "callback includes the server URL hint"
    );
    for forbidden in ["token", "access_token", "mmauthtoken", "jwt"] {
        assert!(
            query_param(&callback_location, forbidden).is_none(),
            "mobile callback must not expose {forbidden}"
        );
    }
    assert!(
        !login_code.contains('.'),
        "login_code is an opaque exchange code, not a JWT"
    );

    let exchange = app
        .api_client
        .post(format!(
            "{}/api/v4/users/login/sso/code-exchange",
            app.address
        ))
        .json(&json!({
            "login_code": login_code,
            "code_verifier": code_verifier,
            "state": mobile_state,
        }))
        .send()
        .await
        .expect("mobile SSO code exchange");
    assert_eq!(StatusCode::OK, exchange.status());
    let exchange_body: Value = exchange.json().await.expect("mobile SSO exchange JSON");
    assert_eq!(exchange_body["csrf"], "");
    let token = exchange_body["token"]
        .as_str()
        .expect("mobile SSO exchange returns token")
        .to_string();
    assert!(!token.is_empty(), "exchanged token is non-empty");
    assert_ne!(token, login_code, "session token differs from login_code");
    assert_ne!(token, code_verifier, "session token differs from verifier");
    assert_token_not_in("login redirect location", &token, &login_location);
    assert_token_not_in("callback redirect location", &token, &callback_location);
    assert_token_not_in("callback response body", &token, &callback_body);

    let replay = app
        .api_client
        .post(format!(
            "{}/api/v4/users/login/sso/code-exchange",
            app.address
        ))
        .json(&json!({
            "login_code": login_code,
            "code_verifier": code_verifier,
            "state": mobile_state,
        }))
        .send()
        .await
        .expect("mobile SSO code replay");
    assert_eq!(StatusCode::BAD_REQUEST, replay.status());
    let replay_body = replay.text().await.expect("replay error body");
    assert_token_not_in("replay error body", &token, &replay_body);

    let me = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("mobile SSO /users/me");
    assert_eq!(StatusCode::OK, me.status());
    let me_body_text = me.text().await.expect("mobile SSO me body");
    let me_body: Value = serde_json::from_str(&me_body_text).expect("mobile SSO me JSON");
    let login_fixture = fixture("auth.json", "login_response");
    assert_shape(&login_fixture, &me_body, "oidc_login_response");
    assert_no_extra_top_level_keys(&login_fixture, &me_body, "oidc_login_response");
    assert_eq!(me_body["username"], username);
    assert_eq!(me_body["email"], email);
    assert_token_not_in("users/me body", &token, &me_body_text);

    let logout = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("mobile SSO logout");
    assert_eq!(StatusCode::OK, logout.status());
    let logout_body_text = logout.text().await.expect("logout body");
    assert_token_not_in("logout body", &token, &logout_body_text);
    let denied = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("mobile SSO me after logout");
    assert_eq!(StatusCode::UNAUTHORIZED, denied.status());
    let denied_body = denied.text().await.expect("post-logout error body");
    assert_token_not_in("post-logout error body", &token, &denied_body);
}
