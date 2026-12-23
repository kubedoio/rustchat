//! E2-T20: OIDC login role sync revokes existing sessions on change.
//!
//! The login callback syncs the role from the IdP with the same
//! role + `token_version` bump + session revocation transaction and version
//! fence as an admin role change, while an unchanged role stays a no-op.

mod common;

use std::sync::Arc;

use axum::{
    extract::State,
    routing::{get, post},
    Json, Router,
};
use reqwest::StatusCode;
use rustchat::auth::jwt::validate_token_with_policy;
use serde_json::json;
use tokio::sync::Mutex;
use uuid::Uuid;

use common::{spawn_app, TestApp};

#[derive(Clone)]
struct MockIdentity {
    subject: String,
    email: String,
    username: String,
    name: String,
    groups: Vec<String>,
}

type SharedIdentity = Arc<Mutex<MockIdentity>>;

#[derive(Clone)]
struct MockOidcState {
    issuer: String,
    access_token: String,
    identity: SharedIdentity,
}

struct MockOidcProvider {
    issuer: String,
    identity: SharedIdentity,
    handle: tokio::task::JoinHandle<()>,
}

impl MockOidcProvider {
    async fn set_groups(&self, groups: &[&str]) {
        let mut identity = self.identity.lock().await;
        identity.groups = groups.iter().map(|group| (*group).to_string()).collect();
    }
}

impl Drop for MockOidcProvider {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn spawn_mock_oidc_provider(identity: MockIdentity) -> MockOidcProvider {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("mock OIDC listener should bind");
    let address = listener.local_addr().expect("mock OIDC local address");
    let issuer = format!("http://{}", address);
    let identity = Arc::new(Mutex::new(identity));
    let state = MockOidcState {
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

    MockOidcProvider {
        issuer,
        identity,
        handle,
    }
}

async fn discovery(State(state): State<MockOidcState>) -> Json<serde_json::Value> {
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

async fn token(State(state): State<MockOidcState>) -> Json<serde_json::Value> {
    // Deliberately omit id_token so the callback exercises the userinfo fallback.
    Json(json!({
        "access_token": state.access_token,
        "token_type": "Bearer",
        "expires_in": 3600,
    }))
}

async fn userinfo(State(state): State<MockOidcState>) -> Json<serde_json::Value> {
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
        let part = part.trim();
        if let Some(value) = part.strip_prefix(&prefix) {
            return Some(value.to_string());
        }
    }
    None
}

async fn create_test_admin(app: &TestApp) -> String {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("OIDC Role Sync Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("admin_{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.test");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "OIDC Admin",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register admin");
    assert_eq!(StatusCode::OK, response.status(), "admin registration");

    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("promote admin");

    password_login(app, &email, &password).await
}

async fn create_oidc_sso_config(
    app: &TestApp,
    admin_token: &str,
    provider_key: &str,
    issuer: &str,
) {
    let client_id = format!("client-{}", Uuid::new_v4().simple());
    let client_secret = format!("secret-{}", Uuid::new_v4().simple());
    let response = app
        .api_client
        .post(format!("{}/api/v1/admin/sso", app.address))
        .bearer_auth(admin_token)
        .json(&json!({
            "provider_key": provider_key,
            "provider_type": "oidc",
            "display_name": "OIDC Role Sync",
            "issuer_url": issuer,
            "client_id": client_id,
            "client_secret": client_secret,
            "is_active": true,
            "auto_provision": true,
            "default_role": "member",
            "groups_claim": "groups",
            "role_mappings": {"admins": "system_admin", "users": "member"},
        }))
        .send()
        .await
        .expect("create OIDC SSO config");
    assert_eq!(
        StatusCode::OK,
        response.status(),
        "OIDC SSO config creation"
    );
}

async fn password_login(app: &TestApp, email: &str, password: &str) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": email, "password": password}))
        .send()
        .await
        .expect("password login");
    assert_eq!(StatusCode::OK, response.status(), "password login");
    response
        .headers()
        .get("Token")
        .expect("login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn register_local_user(app: &TestApp, email: &str) -> String {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Local Link Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("local{}", Uuid::new_v4().simple());
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Local Link User",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register local user");
    assert_eq!(StatusCode::OK, response.status(), "local registration");

    password
}

async fn oidc_login_exchange_code(app: &TestApp, provider_key: &str) -> String {
    let login = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{}/login?redirect_uri=/",
            app.address, provider_key
        ))
        .send()
        .await
        .expect("OIDC login request");
    assert!(
        login.status().is_redirection(),
        "OIDC login should redirect to provider"
    );
    let location = login
        .headers()
        .get("location")
        .and_then(|value| value.to_str().ok())
        .expect("login response has a Location header")
        .to_string();
    let state = query_param(&location, "state").expect("login redirect includes state");
    let login_cookie = login
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("login sets the browser binding cookie");
    let binding_value = cookie_value(login_cookie, "RCOAUTHSTATE")
        .expect("login response carries the OAuth binding cookie");

    let callback = app
        .api_client
        .get(format!(
            "{}/api/v1/oauth2/{}/callback?code=mock-code&state={}",
            app.address,
            provider_key,
            urlencoding::encode(&state)
        ))
        .header("cookie", format!("RCOAUTHSTATE={binding_value}"))
        .send()
        .await
        .expect("OIDC callback request");
    assert!(
        callback.status().is_redirection(),
        "OIDC callback should redirect with an exchange cookie"
    );
    let set_cookie = callback
        .headers()
        .get("set-cookie")
        .and_then(|value| value.to_str().ok())
        .expect("callback sets the exchange cookie")
        .to_string();
    cookie_value(&set_cookie, "RCOAUTHCODE").expect("exchange code cookie")
}

async fn exchange_code_for_token(app: &TestApp, code: &str) -> String {
    let exchange = app
        .api_client
        .post(format!("{}/api/v1/oauth2/exchange", app.address))
        .json(&json!({"code": code}))
        .send()
        .await
        .expect("exchange request");
    assert_eq!(StatusCode::OK, exchange.status(), "exchange code for token");
    let body: serde_json::Value = exchange.json().await.expect("exchange response JSON");
    body["token"]
        .as_str()
        .expect("exchange response carries a token")
        .to_string()
}

async fn complete_oidc_login(app: &TestApp, provider_key: &str) -> String {
    let code = oidc_login_exchange_code(app, provider_key).await;
    exchange_code_for_token(app, &code).await
}

async fn post_role_action(
    app: &TestApp,
    token: &str,
    target: Uuid,
    action: &str,
) -> reqwest::Response {
    app.api_client
        .post(format!(
            "{}/api/v4/users/{}/{}",
            app.address, target, action
        ))
        .bearer_auth(token)
        .send()
        .await
        .expect("role action request")
}

async fn get_me_response(app: &TestApp, token: &str) -> reqwest::Response {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(token)
        .send()
        .await
        .expect("GET /api/v4/users/me")
}

async fn get_me_json(app: &TestApp, token: &str) -> serde_json::Value {
    let response = get_me_response(app, token).await;
    assert_eq!(StatusCode::OK, response.status(), "authenticated /users/me");
    response.json().await.expect("users/me JSON")
}

async fn row_id_by_email(app: &TestApp, email: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read account id by email")
}

async fn stored_role(app: &TestApp, row_id: Uuid) -> String {
    sqlx::query_scalar("SELECT role FROM users WHERE id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read stored role")
}

async fn token_version(app: &TestApp, row_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT token_version FROM users WHERE id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read token_version")
}

async fn active_session_count(app: &TestApp, row_id: Uuid) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM user_sessions WHERE user_id = $1 AND revoked_at IS NULL",
    )
    .bind(row_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("count active sessions")
}

async fn session_row_count(app: &TestApp, row_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM user_sessions WHERE user_id = $1")
        .bind(row_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count session rows")
}

async fn revoked_with_reason(app: &TestApp, row_id: Uuid, reason: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM user_sessions
        WHERE user_id = $1
          AND revoked_at IS NOT NULL
          AND revoked_reason = $2
        "#,
    )
    .bind(row_id)
    .bind(reason)
    .fetch_one(&app.db_pool)
    .await
    .expect("count revoked sessions for reason")
}

async fn oidc_role_sync_audit_count(app: &TestApp, row_id: Uuid, role: &str) -> i64 {
    sqlx::query_scalar(
        r#"
        SELECT COUNT(*)
        FROM audit_logs
        WHERE actor_user_id IS NULL
          AND action = 'user.update'
          AND target_type = 'user'
          AND target_id = $1
          AND metadata->>'action' = 'role_change'
          AND metadata->>'via' = 'oidc_role_sync'
          AND metadata->>'role' = $2
        "#,
    )
    .bind(row_id)
    .bind(role)
    .fetch_one(&app.db_pool)
    .await
    .expect("count OIDC role sync audit rows")
}

fn generated_identity(groups: &[&str]) -> MockIdentity {
    let suffix = Uuid::new_v4().simple().to_string();
    let short = &suffix[..12];
    MockIdentity {
        subject: format!("subject-{}", Uuid::new_v4().simple()),
        email: format!("oidc{short}@example.test"),
        username: format!("oidc{short}"),
        name: "OIDC User".to_string(),
        groups: groups.iter().map(|group| (*group).to_string()).collect(),
    }
}

#[tokio::test]
async fn oidc_demotion_revokes_old_sessions_and_issues_lower_role_token() {
    let app = spawn_app().await;
    let admin_token = create_test_admin(&app).await;
    let provider_key = "oidc-role-sync";
    let identity = generated_identity(&["admins"]);
    let email = identity.email.clone();
    let provider = spawn_mock_oidc_provider(identity).await;
    create_oidc_sso_config(&app, &admin_token, provider_key, &provider.issuer).await;

    let token_a = complete_oidc_login(&app, provider_key).await;
    let me_a = get_me_json(&app, &token_a).await;
    assert_eq!(
        "system_admin system_user", me_a["roles"],
        "first login carries the mapped admin role"
    );
    let row_id = row_id_by_email(&app, &email).await;
    assert_eq!(
        "system_admin",
        stored_role(&app, row_id).await,
        "new user is stored with the mapped admin role"
    );
    assert_eq!(
        0,
        token_version(&app, row_id).await,
        "new user starts at token_version 0"
    );
    let revoked_before = revoked_with_reason(&app, row_id, "role_change").await;

    provider.set_groups(&["users"]).await;

    let token_b = complete_oidc_login(&app, provider_key).await;

    let rejected = get_me_response(&app, &token_a).await;
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        rejected.status(),
        "demotion rejects the old token"
    );
    let rejection_body = rejected.text().await.expect("rejection body");
    assert!(
        !rejection_body.contains(&token_a),
        "the rejection body must not echo the bearer token"
    );

    let accepted = get_me_response(&app, &token_b).await;
    assert_eq!(
        StatusCode::OK,
        accepted.status(),
        "new token works after demotion"
    );
    let me_b: serde_json::Value = accepted.json().await.expect("users/me JSON");
    assert_eq!(
        "system_user", me_b["roles"],
        "the new token carries the lower role"
    );

    assert_eq!(
        "member",
        stored_role(&app, row_id).await,
        "the synced role is stored"
    );
    assert_eq!(
        1,
        token_version(&app, row_id).await,
        "the role sync bumps token_version"
    );
    assert_eq!(
        revoked_before + 1,
        revoked_with_reason(&app, row_id, "role_change").await,
        "the old session is revoked with the role_change reason"
    );
    assert_eq!(
        1,
        active_session_count(&app, row_id).await,
        "only the new login session remains active"
    );
    assert_eq!(
        1,
        oidc_role_sync_audit_count(&app, row_id, "member").await,
        "the OIDC role sync is audited without an acting user"
    );
}

#[tokio::test]
async fn oidc_unchanged_role_does_not_revoke_existing_tokens() {
    let app = spawn_app().await;
    let admin_token = create_test_admin(&app).await;
    let provider_key = "oidc-role-sync";
    let identity = generated_identity(&["users"]);
    let email = identity.email.clone();
    let provider = spawn_mock_oidc_provider(identity).await;
    create_oidc_sso_config(&app, &admin_token, provider_key, &provider.issuer).await;

    let token_a = complete_oidc_login(&app, provider_key).await;
    let me_a = get_me_json(&app, &token_a).await;
    assert_eq!(
        "system_user", me_a["roles"],
        "first login carries the mapped member role"
    );
    let row_id = row_id_by_email(&app, &email).await;
    let version_before = token_version(&app, row_id).await;
    let rows_before = session_row_count(&app, row_id).await;
    let revoked_before = revoked_with_reason(&app, row_id, "role_change").await;

    let token_b = complete_oidc_login(&app, provider_key).await;

    let old = get_me_response(&app, &token_a).await;
    assert_eq!(
        StatusCode::OK,
        old.status(),
        "an unchanged role must not revoke the existing token"
    );
    let new = get_me_response(&app, &token_b).await;
    assert_eq!(
        StatusCode::OK,
        new.status(),
        "the new login token also works"
    );

    assert_eq!(
        version_before,
        token_version(&app, row_id).await,
        "an unchanged role must not bump token_version"
    );
    assert_eq!(
        revoked_before,
        revoked_with_reason(&app, row_id, "role_change").await,
        "an unchanged role must not revoke any session"
    );
    assert_eq!(
        rows_before + 1,
        session_row_count(&app, row_id).await,
        "only the new login adds a session row"
    );
    assert_eq!(
        0,
        oidc_role_sync_audit_count(&app, row_id, "member").await,
        "an unchanged role is not audited as a role change"
    );
}

#[tokio::test]
async fn oidc_email_link_role_sync_revokes_existing_sessions() {
    let app = spawn_app().await;
    let admin_token = create_test_admin(&app).await;
    let provider_key = "oidc-role-sync";
    let identity = generated_identity(&["users"]);
    let email = identity.email.clone();
    let subject = identity.subject.clone();
    let provider = spawn_mock_oidc_provider(identity).await;
    create_oidc_sso_config(&app, &admin_token, provider_key, &provider.issuer).await;

    let password = register_local_user(&app, &email).await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE email = $1")
        .bind(&email)
        .execute(&app.db_pool)
        .await
        .expect("promote local user");
    let token_a = password_login(&app, &email, &password).await;
    let me_a = get_me_json(&app, &token_a).await;
    assert_eq!(
        "system_admin system_user", me_a["roles"],
        "local password token carries the admin role"
    );
    let row_id = row_id_by_email(&app, &email).await;
    let version_before = token_version(&app, row_id).await;
    let active_before = active_session_count(&app, row_id).await;
    assert!(
        active_before >= 1,
        "the local password login has an active session"
    );

    let token_b = complete_oidc_login(&app, provider_key).await;

    let rejected = get_me_response(&app, &token_a).await;
    assert_eq!(
        StatusCode::UNAUTHORIZED,
        rejected.status(),
        "email-link role sync rejects the old password token"
    );
    let rejection_body = rejected.text().await.expect("rejection body");
    assert!(
        !rejection_body.contains(&token_a),
        "the rejection body must not echo the bearer token"
    );

    let accepted = get_me_response(&app, &token_b).await;
    assert_eq!(
        StatusCode::OK,
        accepted.status(),
        "new OIDC token works after linking"
    );
    let me_b: serde_json::Value = accepted.json().await.expect("users/me JSON");
    assert_eq!(
        "system_user", me_b["roles"],
        "the new token carries the lower role"
    );

    let (auth_provider, auth_provider_id): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT auth_provider, auth_provider_id FROM users WHERE id = $1")
            .bind(row_id)
            .fetch_one(&app.db_pool)
            .await
            .expect("read linked provider fields");
    assert_eq!(
        Some(provider_key.to_string()),
        auth_provider,
        "the account is linked to the OIDC provider"
    );
    assert!(
        auth_provider_id.as_deref() == Some(subject.as_str()),
        "the account is linked to the provider subject"
    );
    assert_eq!(
        "member",
        stored_role(&app, row_id).await,
        "the synced role is stored"
    );
    assert_eq!(
        version_before + 1,
        token_version(&app, row_id).await,
        "the email-link role sync bumps token_version"
    );
    assert_eq!(
        active_before,
        revoked_with_reason(&app, row_id, "role_change").await,
        "every existing session is revoked with the role_change reason"
    );
    assert_eq!(
        1,
        active_session_count(&app, row_id).await,
        "only the new login session remains active"
    );
    assert_eq!(
        1,
        oidc_role_sync_audit_count(&app, row_id, "member").await,
        "the email-link role sync is audited"
    );
}

#[tokio::test]
async fn oidc_exchange_uses_current_db_role_after_intervening_change() {
    let app = spawn_app().await;
    let admin_token = create_test_admin(&app).await;
    let provider_key = "oidc-role-sync";
    let identity = generated_identity(&["admins"]);
    let email = identity.email.clone();
    let provider = spawn_mock_oidc_provider(identity).await;
    create_oidc_sso_config(&app, &admin_token, provider_key, &provider.issuer).await;

    let exchange_code = oidc_login_exchange_code(&app, provider_key).await;
    let row_id = row_id_by_email(&app, &email).await;
    assert_eq!(
        "system_admin",
        stored_role(&app, row_id).await,
        "the callback payload role is the mapped admin role"
    );

    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let raw: Option<String> = deadpool_redis::redis::cmd("GET")
        .arg(format!("rustchat:oauth:code:{exchange_code}"))
        .query_async(&mut conn)
        .await
        .expect("read exchange code payload");
    let payload: serde_json::Value = serde_json::from_str(&raw.expect("exchange code is stored"))
        .expect("exchange payload JSON");
    assert_eq!(
        "system_admin", payload["role"],
        "the exchange payload still carries the pre-demotion role"
    );

    let version_before = token_version(&app, row_id).await;
    let demote = post_role_action(&app, &admin_token, row_id, "demote").await;
    assert_eq!(StatusCode::OK, demote.status(), "admin demotion succeeds");
    assert_eq!(
        "member",
        stored_role(&app, row_id).await,
        "the intervening demotion updates the stored role"
    );
    assert_eq!(
        version_before + 1,
        token_version(&app, row_id).await,
        "the intervening demotion bumps token_version"
    );

    let token = exchange_code_for_token(&app, &exchange_code).await;
    let claims = validate_token_with_policy(
        &token,
        &app.state.jwt_secret,
        app.state.jwt_issuer.as_deref(),
        app.state.jwt_audience.as_deref(),
    )
    .expect("exchanged token decodes")
    .claims;
    assert_eq!(
        "member", claims.role,
        "the exchanged token signs the current database role"
    );
    assert_eq!(
        Some(token_version(&app, row_id).await),
        claims.ver,
        "the exchanged token carries the current token_version"
    );
    let me = get_me_json(&app, &token).await;
    assert_eq!(
        "system_user", me["roles"],
        "the exchanged token is valid with the lower role"
    );
    assert_eq!(
        "member",
        stored_role(&app, row_id).await,
        "the stored role stays at the demoted value"
    );
}

#[tokio::test]
async fn oidc_email_link_unchanged_role_does_not_revoke_existing_tokens() {
    let app = spawn_app().await;
    let admin_token = create_test_admin(&app).await;
    let provider_key = "oidc-role-sync";
    let identity = generated_identity(&["users"]);
    let email = identity.email.clone();
    let provider = spawn_mock_oidc_provider(identity).await;
    create_oidc_sso_config(&app, &admin_token, provider_key, &provider.issuer).await;

    let password = register_local_user(&app, &email).await;
    let token_a = password_login(&app, &email, &password).await;
    let me_a = get_me_json(&app, &token_a).await;
    assert_eq!(
        "system_user", me_a["roles"],
        "local password token carries the member role"
    );
    let row_id = row_id_by_email(&app, &email).await;
    let version_before = token_version(&app, row_id).await;

    let token_b = complete_oidc_login(&app, provider_key).await;

    let old = get_me_response(&app, &token_a).await;
    assert_eq!(
        StatusCode::OK,
        old.status(),
        "an unchanged role on email linking must not revoke the existing token"
    );
    let new = get_me_response(&app, &token_b).await;
    assert_eq!(
        StatusCode::OK,
        new.status(),
        "the new login token also works"
    );
    assert_eq!(
        version_before,
        token_version(&app, row_id).await,
        "an unchanged role must not bump token_version"
    );
    assert_eq!(
        0,
        revoked_with_reason(&app, row_id, "role_change").await,
        "an unchanged role must not revoke any session"
    );
    assert_eq!(
        0,
        oidc_role_sync_audit_count(&app, row_id, "member").await,
        "an unchanged role is not audited as a role change"
    );
}
