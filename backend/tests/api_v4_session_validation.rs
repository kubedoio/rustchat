//! E2-T2: session claim validation on authenticated v4 requests.
//!
//! Exercises the shared `authenticate_claims` path through `GET /api/v4/users/me`
//! with real PostgreSQL and Redis.

use chrono::{Duration, Utc};
use rustchat::auth::jwt::{
    create_session_token_with_policy, create_token_with_policy, validate_token_with_policy,
};
use rustchat::auth::middleware::{authenticate_claims, populate_auth_cache};
use rustchat::auth::revocation::{publish_revoke, REVOCATION_TOMBSTONE_TTL_SECS};
use rustchat::models::session::NewUserSession;
use rustchat::repositories::SessionRepository;
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, spawn_app_with_config, test_config, TestApp};

mod common;

const JWT_SECRET: &str = "test-secret";
const AUTH_REVOKE_CHANNEL: &str = "auth:revoke";

struct Fixture {
    user_id: Uuid,
    email: String,
    role: String,
    token_version: i64,
}

/// Register a user and return its persisted identity.
///
/// Login is intentionally not called here: tests that need a legacy token
/// mint one explicitly with [`mint_legacy_token`].
async fn register_fixture(app: &TestApp) -> Fixture {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Session Validation Org {org_id}"))
        .execute(&app.db_pool)
        .await
        .expect("create organization");

    let username = format!("session{}", Uuid::new_v4().simple());
    let email = format!("{username}@example.com");
    let password = format!("Pass-{}!", Uuid::new_v4().simple());

    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": password,
            "display_name": "Session Validation",
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register user");

    let (user_id, role, token_version): (Uuid, String, i64) =
        sqlx::query_as("SELECT id, role, token_version FROM users WHERE email = $1")
            .bind(&email)
            .fetch_one(&app.db_pool)
            .await
            .expect("read registered user");

    Fixture {
        user_id,
        email,
        role,
        token_version,
    }
}

/// Mint a pre-T3 token (no `sid`/`jti`/`ver`) explicitly.
fn mint_legacy_token(user: &Fixture) -> String {
    create_token_with_policy(
        user.user_id,
        &user.email,
        &user.role,
        None,
        JWT_SECRET,
        None,
        None,
        1,
    )
    .expect("mint legacy token")
}

async fn insert_session(
    app: &TestApp,
    user: &Fixture,
    sid: Uuid,
    expires_at: chrono::DateTime<Utc>,
    token_version: i64,
) {
    SessionRepository::new(&app.db_pool)
        .create_session(&NewUserSession {
            id: sid,
            user_id: user.user_id,
            token_version,
            expires_at,
            user_agent: Some("e2-t2-test".to_string()),
            ip_address: Some("127.0.0.1".to_string()),
            props: json!({}),
        })
        .await
        .expect("insert session");
}

fn mint_session_token(user: &Fixture, sid: Uuid, ver: i64) -> String {
    let (token, _claims) = create_session_token_with_policy(
        user.user_id,
        &user.email,
        &user.role,
        None,
        JWT_SECRET,
        None,
        None,
        1,
        sid,
        ver,
    )
    .expect("mint session token");
    token
}

async fn get_me(app: &TestApp, token: &str) -> reqwest::Response {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("GET /users/me")
}

async fn redis_exists(app: &TestApp, key: &str) -> i64 {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("EXISTS")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("EXISTS")
}

async fn redis_del(app: &TestApp, key: &str) {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let _: i64 = deadpool_redis::redis::cmd("DEL")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("DEL");
}

async fn redis_get(app: &TestApp, key: &str) -> Option<String> {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("GET")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("GET")
}

async fn redis_ttl(app: &TestApp, key: &str) -> i64 {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("TTL")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("TTL")
}

#[tokio::test]
async fn session_token_with_sid_jti_ver_is_accepted() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    assert_eq!(200, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn revoked_session_is_rejected_without_and_with_cache_eviction() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    sqlx::query("UPDATE user_sessions SET revoked_at = NOW() WHERE id = $1")
        .bind(sid)
        .execute(&app.db_pool)
        .await
        .expect("revoke session row");

    // No cache was warmed before revocation: the database decides.
    assert_eq!(401, get_me(&app, &token).await.status().as_u16());

    redis_del(&app, &format!("sess:{sid}")).await;
    redis_del(&app, &format!("uver:{}", user.user_id)).await;
    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn warm_cache_does_not_outlive_session_expiry() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::seconds(3),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    assert_eq!(200, get_me(&app, &token).await.status().as_u16());
    let ttl = redis_ttl(&app, &format!("sess:{sid}")).await;
    assert!(
        (1..=3).contains(&ttl),
        "cached session TTL must be bounded by remaining lifetime, got {ttl}"
    );

    tokio::time::sleep(std::time::Duration::from_secs(5)).await;

    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
    assert_eq!(
        0,
        redis_exists(&app, &format!("sess:{sid}")).await,
        "warm cache entry must expire no later than the session row"
    );
}

#[tokio::test]
async fn token_version_mismatch_is_rejected() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(user.user_id)
        .execute(&app.db_pool)
        .await
        .expect("bump token version");

    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn expired_session_is_rejected() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() - Duration::minutes(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn legacy_token_follows_enforcement_flag() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let legacy_token = mint_legacy_token(&user);

    // Default configuration: enforcement off, legacy tokens still work.
    assert_eq!(200, get_me(&app, &legacy_token).await.status().as_u16());

    let mut config = test_config();
    config.auth_session_enforcement = true;
    let strict_app = spawn_app_with_config(config).await;
    let strict_user = register_fixture(&strict_app).await;
    let strict_legacy_token = mint_legacy_token(&strict_user);

    assert_eq!(
        401,
        get_me(&strict_app, &strict_legacy_token)
            .await
            .status()
            .as_u16()
    );
}

#[tokio::test]
async fn auth_revoke_event_writes_cached_session_tombstone() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);
    let cached_entry = format!("sess:{sid}");

    assert_eq!(200, get_me(&app, &token).await.status().as_u16());
    assert_eq!(1, redis_exists(&app, &cached_entry).await);

    sqlx::query("UPDATE user_sessions SET revoked_at = NOW() WHERE id = $1")
        .bind(sid)
        .execute(&app.db_pool)
        .await
        .expect("revoke session row");

    // Simulate a revoke published by another node; the local subscriber must
    // apply the tombstone, not merely delete the key.
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let payload = json!({
        "sid": sid,
        "user_id": user.user_id,
        "reason": "test revoke",
        "current_version": user.token_version,
    });
    let _: i64 = deadpool_redis::redis::cmd("PUBLISH")
        .arg(AUTH_REVOKE_CHANNEL)
        .arg(payload.to_string())
        .query_async(&mut conn)
        .await
        .expect("publish auth:revoke");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if redis_get(&app, &cached_entry).await.as_deref() == Some("revoked") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "auth:revoke subscriber did not write the tombstone for {cached_entry} within 2s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn publish_revoke_writes_tombstones_and_blocks_next_request() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);
    let cached_entry = format!("sess:{sid}");
    let version_key = format!("uver:{}", user.user_id);

    assert_eq!(200, get_me(&app, &token).await.status().as_u16());
    assert!(redis_exists(&app, &cached_entry).await == 1);
    assert!(redis_exists(&app, &version_key).await == 1);

    publish_revoke(
        &app.redis_pool,
        sid,
        user.user_id,
        "test revoke",
        Some(user.token_version),
        REVOCATION_TOMBSTONE_TTL_SECS,
    )
    .await
    .expect("publish_revoke writes both local keys and publishes");

    assert_eq!(
        Some("revoked".to_string()),
        redis_get(&app, &cached_entry).await
    );
    assert_eq!(
        Some(user.token_version.to_string()),
        redis_get(&app, &version_key).await
    );
    assert!(
        redis_ttl(&app, &cached_entry).await > 86_000,
        "session tombstone must cover in-flight cache lifetimes"
    );
    // Equal versions are a deliberate no-op: the fence keeps the existing
    // 60s-bounded TTL rather than being extended to the revocation TTL.
    let version_ttl = redis_ttl(&app, &version_key).await;
    assert!(
        (1..=60).contains(&version_ttl),
        "equal-version revoke must not extend the version fence, got {version_ttl}"
    );

    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn revocation_tombstone_blocks_in_flight_cache_population() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    // The session row is still active: this test models the window where a
    // request has read the session from PostgreSQL but has not populated the
    // cache yet, while a revoke lands in between.
    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let cached_entry = format!("sess:{sid}");
    let version_key = format!("uver:{}", user.user_id);

    // Revocation publishes and fences with a *newer* token version, as a
    // revoke-all does.
    let bumped_version = user.token_version + 1;
    publish_revoke(
        &app.redis_pool,
        sid,
        user.user_id,
        "interleaved revoke",
        Some(bumped_version),
        REVOCATION_TOMBSTONE_TTL_SECS,
    )
    .await
    .expect("publish_revoke");

    // The in-flight populate carries the pre-revocation version and a long
    // TTL. `NX` must leave both fences untouched.
    populate_auth_cache(&app.redis_pool, sid, user.user_id, user.token_version, 60).await;

    assert_eq!(
        Some("revoked".to_string()),
        redis_get(&app, &cached_entry).await,
        "in-flight populate must not resurrect a revoked session"
    );
    assert_eq!(
        Some(bumped_version.to_string()),
        redis_get(&app, &version_key).await,
        "in-flight populate must not clobber the version fence"
    );

    let token = mint_session_token(&user, sid, user.token_version);
    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn stale_revocation_does_not_move_version_fence_backwards() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    // Warm both cache entries for this session.
    assert_eq!(200, get_me(&app, &token).await.status().as_u16());

    let cached_entry = format!("sess:{sid}");
    let version_key = format!("uver:{}", user.user_id);
    assert_eq!(
        Some(user.user_id.to_string()),
        redis_get(&app, &cached_entry).await
    );

    // Two version bumps: the token's `ver` is now two versions stale.
    let newer_version: i64 = sqlx::query_scalar::<_, i64>(
        "UPDATE users SET token_version = token_version + 2 WHERE id = $1 RETURNING token_version",
    )
    .bind(user.user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("bump token version");
    let stale_version = user.token_version + 1;
    assert_eq!(newer_version, user.token_version + 2);

    // Move the fence forwards via an unrelated session so the target `sess`
    // stays warm.
    let unrelated_sid = Uuid::new_v4();
    publish_revoke(
        &app.redis_pool,
        unrelated_sid,
        user.user_id,
        "newer revoke",
        Some(newer_version),
        REVOCATION_TOMBSTONE_TTL_SECS,
    )
    .await
    .expect("publish_revoke");
    assert_eq!(
        Some(newer_version.to_string()),
        redis_get(&app, &version_key).await
    );
    assert!(redis_ttl(&app, &version_key).await > 86_000);

    // A delayed, stale event must not move the fence backwards. Success here
    // means the compare-and-set kept the newer value (a no-op, not an error).
    publish_revoke(
        &app.redis_pool,
        unrelated_sid,
        user.user_id,
        "stale revoke",
        Some(stale_version),
        REVOCATION_TOMBSTONE_TTL_SECS,
    )
    .await
    .expect("stale publish_revoke is a no-op, not an error");
    assert_eq!(
        Some(newer_version.to_string()),
        redis_get(&app, &version_key).await
    );

    // Same assertion through the real subscriber, which is how every other
    // node applies the event.
    let subscriber_sid = Uuid::new_v4();
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let payload = json!({
        "sid": subscriber_sid,
        "user_id": user.user_id,
        "reason": "stale revoke via pubsub",
        "current_version": stale_version,
    });
    let _: i64 = deadpool_redis::redis::cmd("PUBLISH")
        .arg(AUTH_REVOKE_CHANNEL)
        .arg(payload.to_string())
        .query_async(&mut conn)
        .await
        .expect("publish auth:revoke");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let subscriber_key = format!("sess:{subscriber_sid}");
    loop {
        if redis_get(&app, &subscriber_key).await.as_deref() == Some("revoked") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "auth:revoke subscriber did not process the stale event within 5s"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        Some(newer_version.to_string()),
        redis_get(&app, &version_key).await,
        "subscriber must not move the version fence backwards"
    );

    // 401 must come from the version mismatch, not from evicting the warm
    // session entry.
    assert_eq!(401, get_me(&app, &token).await.status().as_u16());
    assert_eq!(
        Some(user.user_id.to_string()),
        redis_get(&app, &cached_entry).await
    );
}

#[tokio::test]
async fn cross_user_sid_is_rejected_cold_and_warm() {
    let app = spawn_app().await;
    let user_a = register_fixture(&app).await;
    let user_b = register_fixture(&app).await;
    let sid_b = Uuid::new_v4();

    insert_session(
        &app,
        &user_b,
        sid_b,
        Utc::now() + Duration::hours(1),
        user_b.token_version,
    )
    .await;

    let cached_entry = format!("sess:{sid_b}");
    let version_key = format!("uver:{}", user_b.user_id);

    // Token says sub = A, but sid points at B's session.
    let cross_token = mint_session_token(&user_a, sid_b, user_b.token_version);

    // Cold: database joins the session to B and rejects the subject mismatch.
    redis_del(&app, &cached_entry).await;
    redis_del(&app, &version_key).await;
    assert_eq!(401, get_me(&app, &cross_token).await.status().as_u16());

    // Warm: cache holds B's user id under the same sid, still rejected.
    let token_b = mint_session_token(&user_b, sid_b, user_b.token_version);
    assert_eq!(200, get_me(&app, &token_b).await.status().as_u16());
    assert_eq!(401, get_me(&app, &cross_token).await.status().as_u16());
}

#[tokio::test]
async fn redis_down_falls_back_to_postgres() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);
    let claims = validate_token_with_policy(&token, JWT_SECRET, None, None)
        .expect("decode minted session token")
        .claims;

    let bad_pool = deadpool_redis::Config::from_url("redis://127.0.0.1:1/")
        .create_pool(Some(deadpool_redis::Runtime::Tokio1))
        .expect("create bad redis pool");
    let mut bad_state = (*app.state).clone();
    bad_state.redis = bad_pool;

    authenticate_claims(&bad_state, &claims)
        .await
        .expect("valid session must validate from PostgreSQL when Redis is down");

    // Fail closed on a database miss even with Redis unavailable.
    let mut missing = claims.clone();
    missing.sid = Some(Uuid::new_v4());
    assert!(authenticate_claims(&bad_state, &missing).await.is_err());
}

#[tokio::test]
async fn postgres_outage_returns_503_for_session_token() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let sid = Uuid::new_v4();

    insert_session(
        &app,
        &user,
        sid,
        Utc::now() + Duration::hours(1),
        user.token_version,
    )
    .await;
    let token = mint_session_token(&user, sid, user.token_version);

    app.db_pool.close().await;

    assert_eq!(503, get_me(&app, &token).await.status().as_u16());
}

#[tokio::test]
async fn postgres_outage_returns_503_for_legacy_token() {
    let app = spawn_app().await;
    let user = register_fixture(&app).await;
    let legacy_token = mint_legacy_token(&user);

    app.db_pool.close().await;

    assert_eq!(503, get_me(&app, &legacy_token).await.status().as_u16());
}
