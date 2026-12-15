//! E2-T16: revocation tombstones outlive the tokens they invalidate.
//!
//! `mark_revoked` writes `sess:{sid}` and `uver:{user_id}` with a fixed 24h TTL
//! while `jwt_expiry_hours` is operator-configurable. If the post-tombstone
//! `user_sessions` update then fails, a longer-lived token would be accepted
//! again once the tombstone expired. The effective TTL is now
//! `max(24h, configured JWT lifetime)`.

use rustchat::auth::jwt::validate_token_with_policy;
use rustchat::auth::revocation::{
    publish_revoke, session_cache_key, tombstone_ttl_secs, user_version_cache_key,
    REVOCATION_TOMBSTONE_TTL_SECS,
};
use serde_json::json;
use uuid::Uuid;

use crate::common::{spawn_app, spawn_app_with_config, test_config, TestApp};

mod common;

struct Member {
    id: Uuid,
    email: String,
    password: String,
}

async fn register_member(app: &TestApp, prefix: &str) -> Member {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(format!("Tombstone TTL Org {org_id}"))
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
            "display_name": "Tombstone TTL",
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
        .expect("read registered member");

    Member {
        id,
        email,
        password,
    }
}

async fn v4_login(app: &TestApp, member: &Member) -> String {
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
        .expect("v4 login returns a Token header")
        .to_str()
        .expect("token header is valid ASCII")
        .to_string()
}

async fn get_me_status(app: &TestApp, access: &str) -> u16 {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {access}"))
        .send()
        .await
        .expect("GET /users/me")
        .status()
        .as_u16()
}

fn sid_of(app: &TestApp, access: &str) -> Uuid {
    validate_token_with_policy(
        access,
        &app.state.jwt_secret,
        app.state.jwt_issuer.as_deref(),
        app.state.jwt_audience.as_deref(),
    )
    .expect("session claim decodes")
    .claims
    .sid
    .expect("session claim carries sid")
}

async fn redis_ttl(app: &TestApp, key: &str) -> i64 {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("TTL")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("read key TTL")
}

async fn redis_get(app: &TestApp, key: &str) -> Option<String> {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    deadpool_redis::redis::cmd("GET")
        .arg(key)
        .query_async(&mut conn)
        .await
        .expect("read key value")
}

/// `POST /api/v1/auth/logout` must tombstone the session for at least the
/// configured 48h JWT lifetime, not the historic 24h floor. Otherwise a failed
/// `user_sessions` update would let the token validate again after 24h.
#[tokio::test]
async fn tombstones_outlive_a_48_hour_jwt() {
    let app = spawn_app_with_config(rustchat::config::Config {
        jwt_expiry_hours: 48,
        ..test_config()
    })
    .await;
    assert_eq!(48, app.state.jwt_expiry_hours);

    let member = register_member(&app, "ttl48").await;
    let token = v4_login(&app, &member).await;
    let sid = sid_of(&app, &token);

    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/logout", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("logout request");
    assert_eq!(200, response.status().as_u16());

    let expected = 48 * 3600;
    let ttl = redis_ttl(&app, &session_cache_key(sid)).await;
    // Integer-second TTL rounding plus the HTTP/DB work between the write and
    // this read can shave a few seconds off a correct tombstone.
    assert!(
        ttl >= expected - 5,
        "tombstone TTL {ttl} must cover the 48h JWT lifetime"
    );
    assert!(
        ttl <= expected + 300,
        "tombstone TTL {ttl} must not be inflated beyond the JWT lifetime"
    );

    assert_eq!(
        401,
        get_me_status(&app, &token).await,
        "the logged-out token must be rejected"
    );
}

/// The version-fence write (`uver:{user_id}`) must use the same derived TTL so
/// revoke-all/deactivate fences also outlive a 168h token.
#[tokio::test]
async fn version_fence_tombstone_outlives_a_168_hour_jwt() {
    let app = spawn_app_with_config(rustchat::config::Config {
        jwt_expiry_hours: 168,
        ..test_config()
    })
    .await;
    let member = register_member(&app, "ttl168").await;

    publish_revoke(
        &app.state.redis,
        Uuid::new_v4(),
        member.id,
        "test",
        Some(42),
        tombstone_ttl_secs(168),
    )
    .await
    .expect("publish revoke with a derived TTL");

    let key = user_version_cache_key(member.id);
    let ttl = redis_ttl(&app, &key).await;
    // Integer-second TTL rounding can shave a few seconds.
    assert!(
        ttl >= 168 * 3600 - 5,
        "version fence TTL {ttl} must cover the 168h JWT lifetime"
    );
    assert_eq!(
        Some("42".to_string()),
        redis_get(&app, &key).await,
        "the fence keeps the published version"
    );
}

/// A production service caller must derive the TTL from `AppState` rather than
/// the constant. `publish_password_change_revocation` is used here because it
/// takes an explicit new version and needs no password HTTP flow.
#[tokio::test]
async fn password_change_propagation_uses_the_derived_ttl() {
    let app = spawn_app().await;
    let member = register_member(&app, "ttlservice").await;

    // Clone the state and raise the configured lifetime so the service helper
    // has to derive the TTL from the state rather than reading the default.
    let mut state = (*app.state).clone();
    state.jwt_expiry_hours = 168;

    rustchat::services::session_revocation::publish_password_change_revocation(
        &state, member.id, None, "test", 7,
    )
    .await
    .expect("publish password-change revocation");

    let key = user_version_cache_key(member.id);
    let ttl = redis_ttl(&app, &key).await;
    assert!(
        ttl >= 168 * 3600 - 5,
        "service-derived fence TTL {ttl} must cover the 168h lifetime"
    );
    assert_eq!(
        Some("7".to_string()),
        redis_get(&app, &key).await,
        "the fence carries the password-change version"
    );
}

/// The default test config issues 1h tokens, so the derived TTL stays at the
/// one-day floor and existing deployments see no change.
#[tokio::test]
async fn default_config_keeps_the_one_day_floor() {
    let app = spawn_app().await;
    assert_eq!(1, app.state.jwt_expiry_hours);

    let member = register_member(&app, "ttlfloor").await;
    let sid = Uuid::new_v4();

    publish_revoke(
        &app.state.redis,
        sid,
        member.id,
        "test",
        Some(42),
        tombstone_ttl_secs(app.state.jwt_expiry_hours),
    )
    .await
    .expect("publish revoke on the default config");

    let ttl = redis_ttl(&app, &session_cache_key(sid)).await;
    assert!(
        ttl >= REVOCATION_TOMBSTONE_TTL_SECS as i64 - 5,
        "default config tombstone TTL {ttl} must keep the one-day floor"
    );
    assert!(
        ttl <= REVOCATION_TOMBSTONE_TTL_SECS as i64 + 300,
        "default config tombstone TTL {ttl} must not exceed the floor materially"
    );
}
