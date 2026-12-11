//! E2-T5a: personal access token CRUD for the owning user.
//!
//! Covers create-once secret return, hash-only storage, self listing, ownership
//! isolation (403, not a hidden 404), enable/disable, hard-delete revoke,
//! input validation, and non-destructive expiry. Admin listing/search move to
//! the stacked E2-T5a admin change.

use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::common::{spawn_app, TestApp};

mod common;

struct TestUser {
    id: Uuid,
    email: String,
    password: String,
}

async fn create_user(app: &TestApp, prefix: &str) -> TestUser {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Token Org {org_id}"))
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
            "display_name": "Token User",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register user");
    assert_eq!(200, response.status().as_u16());

    let id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email = $1")
        .bind(&email)
        .fetch_one(&app.db_pool)
        .await
        .expect("read registered user");

    TestUser {
        id,
        email,
        password,
    }
}

async fn login(app: &TestApp, user: &TestUser) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({"login_id": user.email, "password": user.password}))
        .send()
        .await
        .expect("v4 login");
    assert_eq!(200, response.status().as_u16());

    response
        .headers()
        .get("Token")
        .expect("login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn create_token(
    app: &TestApp,
    access: &str,
    subject: Uuid,
    description: &str,
    expires_at: i64,
) -> Value {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/{}/tokens", app.address, subject))
        .header("Authorization", format!("Bearer {access}"))
        .json(&json!({"description": description, "expires_at": expires_at}))
        .send()
        .await
        .expect("create token");
    assert_eq!(200, response.status().as_u16());
    response.json().await.expect("create token JSON")
}

async fn create_token_status(app: &TestApp, access: &str, subject: Uuid, body: Value) -> u16 {
    app.api_client
        .post(format!("{}/api/v4/users/{}/tokens", app.address, subject))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("create token request")
        .status()
        .as_u16()
}

async fn get_json(app: &TestApp, access: &str, path: &str) -> (u16, Value) {
    let response = app
        .api_client
        .get(format!("{}{path}", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("GET request");
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
}

async fn post_json(app: &TestApp, access: &str, path: &str, body: Value) -> (u16, Value) {
    let response = app
        .api_client
        .post(format!("{}{path}", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .json(&body)
        .send()
        .await
        .expect("POST request");
    let status = response.status().as_u16();
    let body = response.json().await.unwrap_or(Value::Null);
    (status, body)
}

async fn db_token_hash_and_prefix(app: &TestApp, token_id: Uuid) -> (String, String) {
    sqlx::query_as("SELECT token_hash, token_prefix FROM user_tokens WHERE id = $1")
        .bind(token_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("stored token row")
}

async fn db_is_active(app: &TestApp, token_id: Uuid) -> bool {
    sqlx::query_scalar("SELECT is_active FROM user_tokens WHERE id = $1")
        .bind(token_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("read is_active")
}

async fn db_token_count(app: &TestApp, token_id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM user_tokens WHERE id = $1")
        .bind(token_id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count token")
}

fn is_lower_hex(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

fn assert_public_token(token: &Value, expected_id: &str) {
    assert_eq!(token["id"], expected_id);
    assert!(token["user_id"].is_string());
    assert!(token["description"].is_string());
    assert!(token["is_active"].is_boolean());
    assert!(token["create_at"].as_i64().unwrap_or(0) > 0);
    assert!(token["expires_at"].is_i64());
    for field in ["token", "token_hash", "token_prefix"] {
        assert!(
            token.get(field).is_none(),
            "public token must not expose {field}"
        );
    }
}

fn assert_status_ok(body: &Value) {
    assert_eq!(body["status"], "OK");
}

#[tokio::test]
async fn create_list_get_toggle_revoke_round_trip() {
    let app = spawn_app().await;
    let user = create_user(&app, "tok").await;
    let access = login(&app, &user).await;

    let created = create_token(&app, &access, user.id, "CI token", 0).await;
    let secret = created["token"].as_str().expect("plaintext returned once");
    assert!(secret.starts_with("rct_"));
    assert_eq!(secret.len(), 68);
    assert!(is_lower_hex(&secret[4..]));
    assert_eq!(created["description"], "CI token");
    assert_eq!(created["is_active"], true);
    assert_eq!(created["expires_at"], 0);

    let token_id = parse_mm_or_uuid(created["id"].as_str().unwrap()).expect("mm id");
    let (stored_hash, stored_prefix) = db_token_hash_and_prefix(&app, token_id).await;
    assert_ne!(stored_hash, secret);
    assert_eq!(stored_hash.len(), 64);
    assert!(is_lower_hex(&stored_hash));
    assert!(!stored_prefix.is_empty());
    assert!(secret.starts_with(&stored_prefix));

    let (status, list) =
        get_json(&app, &access, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 200);
    let items = list.as_array().expect("token list is an array");
    assert_eq!(items.len(), 1);
    assert_public_token(&items[0], created["id"].as_str().unwrap());

    let (status, fetched) = get_json(
        &app,
        &access,
        &format!("/api/v4/users/tokens/{}", created["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(status, 200);
    assert_public_token(&fetched, created["id"].as_str().unwrap());

    // Disable persists `is_active=false`; the response is the status envelope.
    let (status, disabled) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/disable",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&disabled);
    assert!(!db_is_active(&app, token_id).await);
    let (_, after_disable) = get_json(
        &app,
        &access,
        &format!("/api/v4/users/tokens/{}", created["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(after_disable["is_active"], false);

    let (status, enabled) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/enable",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&enabled);
    assert!(db_is_active(&app, token_id).await);
    let (_, after_enable) = get_json(
        &app,
        &access,
        &format!("/api/v4/users/tokens/{}", created["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(after_enable["is_active"], true);

    // Mattermost revokes by hard delete (`revokeUserAccessToken`); this is not
    // a soft `is_active=false` update, so the row must be gone afterwards.
    let (status, revoked) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/revoke",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&revoked);
    assert_eq!(db_token_count(&app, token_id).await, 0);

    let (status, _) = get_json(
        &app,
        &access,
        &format!("/api/v4/users/tokens/{}", created["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn second_user_cannot_see_edit_or_revoke_foreign_token() {
    let app = spawn_app().await;
    let owner = create_user(&app, "owner").await;
    let other = create_user(&app, "other").await;
    let owner_access = login(&app, &owner).await;
    let other_access = login(&app, &other).await;

    let created = create_token(&app, &owner_access, owner.id, "Owner CI", 0).await;
    let token_id = parse_mm_or_uuid(created["id"].as_str().unwrap()).expect("mm id");

    // `SessionHasPermissionToUserOrBot` yields 403 for a foreign token; a 404
    // is reserved for a token that genuinely does not exist.
    let (status, _) = get_json(
        &app,
        &other_access,
        &format!("/api/v4/users/tokens/{}", created["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(status, 403);

    let (status, _) = get_json(
        &app,
        &other_access,
        &format!("/api/v4/users/{}/tokens", owner.id),
    )
    .await;
    assert_eq!(status, 403);

    for action in ["disable", "enable", "revoke"] {
        let (status, _) = post_json(
            &app,
            &other_access,
            &format!("/api/v4/users/tokens/{action}"),
            json!({"token_id": created["id"]}),
        )
        .await;
        assert_eq!(status, 403, "{action} of a foreign token must be 403");
    }

    assert!(db_is_active(&app, token_id).await);
    assert_eq!(db_token_count(&app, token_id).await, 1);

    let missing_id = encode_mm_id(Uuid::new_v4());
    let (status, _) = get_json(
        &app,
        &other_access,
        &format!("/api/v4/users/tokens/{missing_id}"),
    )
    .await;
    assert_eq!(status, 404, "a missing token is 404, not 403");
    let (status, _) = post_json(
        &app,
        &other_access,
        "/api/v4/users/tokens/revoke",
        json!({"token_id": missing_id}),
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn validation_rejects_bad_description_and_negative_expiry() {
    let app = spawn_app().await;
    let user = create_user(&app, "invalid").await;
    let access = login(&app, &user).await;

    for body in [
        json!({}),
        json!({"description": ""}),
        json!({"description": "   "}),
        json!({"description": "x".repeat(256)}),
        json!({"description": "ok", "expires_at": -1}),
    ] {
        let status = create_token_status(&app, &access, user.id, body.clone()).await;
        assert_eq!(status, 400, "body should be rejected: {body}");
    }

    // The boundary value is accepted.
    let status = create_token_status(
        &app,
        &access,
        user.id,
        json!({"description": "x".repeat(255)}),
    )
    .await;
    assert_eq!(status, 200);

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_tokens WHERE user_id = $1")
        .bind(user.id)
        .fetch_one(&app.db_pool)
        .await
        .expect("count tokens");
    assert_eq!(count, 1, "rejected requests must not persist a row");
}

#[tokio::test]
async fn already_past_expiry_is_stored_and_returned() {
    let app = spawn_app().await;
    let user = create_user(&app, "expired").await;
    let access = login(&app, &user).await;
    let past = 1_600_000_000_000i64;

    // A positive, already-past expiry is allowed at creation; rejecting it at
    // authentication is E2-T5b's responsibility.
    let created = create_token(&app, &access, user.id, "Old token", past).await;
    assert_eq!(created["expires_at"], past);
    let token_id = parse_mm_or_uuid(created["id"].as_str().unwrap()).expect("mm id");

    let (status, list) =
        get_json(&app, &access, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 200);
    assert_eq!(list.as_array().map(Vec::len), Some(1));
    assert_eq!(list[0]["expires_at"], past);

    let (count, stored_expiry): (i64, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT COUNT(*), MAX(expires_at) FROM user_tokens WHERE id = $1")
            .bind(token_id)
            .fetch_one(&app.db_pool)
            .await
            .expect("read expired row");
    assert_eq!(count, 1);
    assert!(stored_expiry.is_some());
}

async fn me_user_id(app: &TestApp, credential: &str) -> (u16, Option<Uuid>) {
    let (status, body) = get_json(app, credential, "/api/v4/users/me").await;
    let user_id = body["id"].as_str().and_then(parse_mm_or_uuid);
    (status, user_id)
}

async fn get_with_header(app: &TestApp, name: &str, value: &str, path: &str) -> u16 {
    app.api_client
        .get(format!("{}{path}", app.address))
        .header(name, value)
        .send()
        .await
        .expect("header request")
        .status()
        .as_u16()
}

async fn set_user_active(app: &TestApp, user_id: Uuid, active: bool) {
    sqlx::query("UPDATE users SET is_active = $2 WHERE id = $1")
        .bind(user_id)
        .bind(active)
        .execute(&app.db_pool)
        .await
        .expect("update user is_active");
}

async fn set_user_deleted(app: &TestApp, user_id: Uuid) {
    sqlx::query("UPDATE users SET deleted_at = NOW() WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("soft-delete user");
}

/// Store a synthetic row whose hash matches `secret`, as if it were a PAT.
async fn insert_pat_hash(app: &TestApp, user_id: Uuid, secret: &str) -> Uuid {
    let hash = hex::encode(Sha256::digest(secret.as_bytes()));
    sqlx::query_scalar(
        "INSERT INTO user_tokens (user_id, token_hash, token_prefix, description)
         VALUES ($1, $2, 'rct_synthetic', 'synthetic') RETURNING id",
    )
    .bind(user_id)
    .bind(hash)
    .fetch_one(&app.db_pool)
    .await
    .expect("insert synthetic token")
}

#[tokio::test]
async fn pat_bearer_authenticates_until_disabled_or_revoked() {
    let app = spawn_app().await;
    let user = create_user(&app, "patbearer").await;
    let access = login(&app, &user).await;

    let created = create_token(&app, &access, user.id, "Bearer token", 0).await;
    let pat = created["token"]
        .as_str()
        .expect("plaintext returned once")
        .to_string();
    let token_id = parse_mm_or_uuid(created["id"].as_str().unwrap()).expect("mm id");

    // PolymorphicAuth route.
    let (status, me) = me_user_id(&app, &pat).await;
    assert_eq!(status, 200, "a live PAT must authenticate /users/me");
    assert_eq!(me, Some(user.id), "PAT maps to its owning user");

    // MmAuthUser route.
    let (status, list) = get_json(&app, &pat, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(
        status, 200,
        "a live PAT must authenticate MmAuthUser routes"
    );
    assert_eq!(list.as_array().map(Vec::len), Some(1));

    let (status, jwt_me) = me_user_id(&app, &access).await;
    assert_eq!(status, 200, "the session JWT still takes its normal path");
    assert_eq!(jwt_me, Some(user.id));

    let (status, body) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/disable",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&body);
    assert_eq!(me_user_id(&app, &pat).await.0, 401, "disabled PAT rejected");
    let (status, _) = get_json(&app, &pat, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 401, "disabled PAT rejected on MmAuthUser route");

    let (status, body) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/enable",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&body);
    assert_eq!(me_user_id(&app, &pat).await.0, 200, "re-enabled PAT works");

    let (status, body) = post_json(
        &app,
        &access,
        "/api/v4/users/tokens/revoke",
        json!({"token_id": created["id"]}),
    )
    .await;
    assert_eq!(status, 200);
    assert_status_ok(&body);
    assert_eq!(db_token_count(&app, token_id).await, 0);
    assert_eq!(me_user_id(&app, &pat).await.0, 401, "revoked PAT rejected");
    let (status, _) = get_json(&app, &pat, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 401, "revoked PAT rejected on MmAuthUser route");
}

#[tokio::test]
async fn expired_pat_is_rejected() {
    let app = spawn_app().await;
    let user = create_user(&app, "patexpired").await;
    let access = login(&app, &user).await;

    let created = create_token(&app, &access, user.id, "Already expired", 1).await;
    let pat = created["token"].as_str().expect("plaintext returned once");
    assert_eq!(
        me_user_id(&app, pat).await.0,
        401,
        "an expired PAT must be rejected"
    );
    let (status, _) = get_json(&app, pat, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 401, "expiry applies to MmAuthUser routes too");
}

#[tokio::test]
async fn future_expiry_pat_authenticates() {
    let app = spawn_app().await;
    let user = create_user(&app, "patfuture").await;
    let access = login(&app, &user).await;
    let future = chrono::Utc::now().timestamp_millis() + 3_600_000;

    let created = create_token(&app, &access, user.id, "Expires later", future).await;
    let pat = created["token"].as_str().expect("plaintext returned once");
    assert_eq!(me_user_id(&app, pat).await.0, 200);
}

#[tokio::test]
async fn pat_for_deactivated_user_is_rejected() {
    let app = spawn_app().await;
    let user = create_user(&app, "patinactive").await;
    let access = login(&app, &user).await;

    let created = create_token(&app, &access, user.id, "Active user", 0).await;
    let pat = created["token"]
        .as_str()
        .expect("plaintext returned once")
        .to_string();
    assert_eq!(me_user_id(&app, &pat).await.0, 200);

    set_user_active(&app, user.id, false).await;
    assert_eq!(
        me_user_id(&app, &pat).await.0,
        401,
        "a deactivated owner invalidates the PAT"
    );
}

#[tokio::test]
async fn pat_for_deleted_user_is_rejected() {
    let app = spawn_app().await;
    let user = create_user(&app, "patdeleted").await;
    let access = login(&app, &user).await;

    let created = create_token(&app, &access, user.id, "Deleted owner", 0).await;
    let pat = created["token"]
        .as_str()
        .expect("plaintext returned once")
        .to_string();
    assert_eq!(me_user_id(&app, &pat).await.0, 200);

    set_user_deleted(&app, user.id).await;
    assert_eq!(
        me_user_id(&app, &pat).await.0,
        401,
        "a deleted owner invalidates the PAT"
    );
}

#[tokio::test]
async fn unknown_pat_bearer_is_rejected() {
    let app = spawn_app().await;
    let unknown = format!("rct_{}", "a".repeat(64));
    assert_eq!(me_user_id(&app, &unknown).await.0, 401);
}

#[tokio::test]
async fn pat_rejected_via_token_header() {
    let app = spawn_app().await;
    let user = create_user(&app, "pattokenheader").await;
    let access = login(&app, &user).await;
    let created = create_token(&app, &access, user.id, "Header transport", 0).await;
    let pat = created["token"].as_str().expect("plaintext returned once");

    let path = format!("/api/v4/users/{}/tokens", user.id);
    assert_eq!(
        get_with_header(&app, "Token", pat, &path).await,
        401,
        "PATs are Bearer-only; the Token header must not authenticate"
    );
    // Bearer still works on the same MmAuthUser route.
    let (status, _) = get_json(&app, pat, &path).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn pat_rejected_via_mauthtoken_cookie() {
    let app = spawn_app().await;
    let user = create_user(&app, "patcookie").await;
    let access = login(&app, &user).await;
    let created = create_token(&app, &access, user.id, "Cookie transport", 0).await;
    let pat = created["token"].as_str().expect("plaintext returned once");

    let path = format!("/api/v4/users/{}/tokens", user.id);
    let cookie = format!("MMAUTHTOKEN={pat}");
    assert_eq!(
        get_with_header(&app, "Cookie", &cookie, &path).await,
        401,
        "PATs are Bearer-only; the MMAUTHTOKEN cookie must not authenticate"
    );
    let (status, _) = get_json(&app, pat, &path).await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn pat_rejected_via_token_header_on_polymorphic_route() {
    let app = spawn_app().await;
    let user = create_user(&app, "patpolyheader").await;
    let access = login(&app, &user).await;
    let created = create_token(&app, &access, user.id, "Poly header", 0).await;
    let pat = created["token"].as_str().expect("plaintext returned once");

    assert_eq!(
        get_with_header(&app, "Token", pat, "/api/v4/users/me").await,
        401,
        "PolymorphicAuth still accepts PATs only as Bearer"
    );
}

/// A valid-signature JWT whose session was revoked must not fall through to PAT
/// authentication, even if a token row hashes to that exact JWT.
#[tokio::test]
async fn revoked_session_jwt_does_not_fall_back_to_pat() {
    let app = spawn_app().await;
    let user = create_user(&app, "patjwtboundary").await;
    let access = login(&app, &user).await;

    // The synthetic row would authenticate `access` if the JWT path fell
    // through to PAT lookup after session validation failed.
    let synthetic_id = insert_pat_hash(&app, user.id, &access).await;
    assert_eq!(db_token_count(&app, synthetic_id).await, 1);

    let (status, _) = post_json(&app, &access, "/api/v4/users/logout", json!({})).await;
    assert_eq!(status, 200);

    let (status, _) = me_user_id(&app, &access).await;
    assert_eq!(
        status, 401,
        "a revoked JWT must stay rejected even when its hash matches a PAT row"
    );
    let (status, _) = get_json(&app, &access, &format!("/api/v4/users/{}/tokens", user.id)).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn pat_maps_to_owner_and_cannot_read_another_users_tokens() {
    let app = spawn_app().await;
    let first = create_user(&app, "patownera").await;
    let second = create_user(&app, "patownerb").await;
    let first_access = login(&app, &first).await;
    let second_access = login(&app, &second).await;

    let created = create_token(&app, &first_access, first.id, "Owner A", 0).await;
    let pat = created["token"].as_str().expect("plaintext returned once");
    create_token(&app, &second_access, second.id, "Owner B", 0).await;

    let (status, me) = me_user_id(&app, pat).await;
    assert_eq!(status, 200);
    assert_eq!(me, Some(first.id));
    let (status, _) = get_json(&app, pat, &format!("/api/v4/users/{}/tokens", second.id)).await;
    assert_eq!(
        status, 403,
        "PAT identity must not grant another user's scope"
    );
}
