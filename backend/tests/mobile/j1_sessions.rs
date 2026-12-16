//! J1 session lifecycle: v1/v4 login tokens, session listing/revocation,
//! logout-all, expiry, and multi-journey revoked-token rejection.

use reqwest::StatusCode;
use rustchat::auth::jwt::validate_token_with_policy;
use rustchat::mattermost_compat::id::encode_mm_id;
use serde_json::Value;
use uuid::Uuid;

use crate::harness::{
    add_channel_member, add_team_member, assert_no_extra_top_level_keys, assert_shape,
    assert_token_not_in, create_channel, create_org, create_team, filled, fixture, login_v4,
    register_user, ChannelRef, MobileUser, TestApp,
};

const JWT_SECRET: &str = "test-secret";

fn claims_of(token: &str) -> rustchat::auth::jwt::Claims {
    validate_token_with_policy(token, JWT_SECRET, None, None)
        .expect("session token decodes")
        .claims
}

fn sid_of(token: &str) -> Uuid {
    claims_of(token).sid.expect("token carries sid")
}

async fn evict_auth_cache(app: &TestApp, sid: Uuid, user_id: Uuid) {
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    for key in [format!("sess:{sid}"), format!("uver:{user_id}")] {
        let _: i64 = deadpool_redis::redis::cmd("DEL")
            .arg(key)
            .query_async(&mut conn)
            .await
            .expect("delete auth cache key");
    }
}

async fn login_v1(app: &TestApp, user: &MobileUser) -> String {
    let request = filled(
        fixture("auth.json", "v1_login_request"),
        &[
            ("__LOGIN_ID__", &user.email),
            ("__PASSWORD__", crate::harness::PASSWORD),
        ],
    );
    let response = app
        .api_client
        .post(format!("{}/api/v1/auth/login", app.address))
        .json(&request)
        .send()
        .await
        .expect("v1 login");
    assert_eq!(StatusCode::OK, response.status(), "v1 login");
    let body: Value = response.json().await.expect("v1 login JSON");
    body["token"]
        .as_str()
        .expect("v1 login returns token")
        .to_string()
}

fn assert_session_contract(session_fixture: &Value, session: &Value) {
    assert_shape(session_fixture, session, "session_response");
    assert_no_extra_top_level_keys(session_fixture, session, "session_response");
    let object = session.as_object().expect("session object");
    assert_eq!(
        object.len(),
        14,
        "session_response has exact Mattermost session fields"
    );
    assert_eq!(
        object.get("token").and_then(Value::as_str),
        Some(""),
        "session token is always an empty string"
    );
    for prohibited in ["token_hash", "token_prefix", "secret"] {
        assert!(
            !object.contains_key(prohibited),
            "session response must not leak token metadata"
        );
    }
    assert_eq!(
        26,
        session["id"].as_str().expect("session id").len(),
        "session id is an MM-encoded 26-char id"
    );
    assert!(session["device_id"].is_string(), "device_id is a string");
    assert!(
        session["voip_device_id"].is_string(),
        "voip_device_id is a string"
    );
    assert!(session["roles"].is_string(), "roles is a string");
    assert!(session["is_oauth"].is_boolean(), "is_oauth is a boolean");
    assert!(
        session["expired_notify"].is_boolean(),
        "expired_notify is a boolean"
    );
    assert!(session["props"].is_object(), "props is an object");
    assert!(
        session["team_members"].is_array(),
        "team_members is an array"
    );
    assert!(session["local"].is_boolean(), "local is a boolean");
}

async fn me_status(app: &TestApp, token: &str) -> u16 {
    app.api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(token)
        .send()
        .await
        .expect("GET /users/me")
        .status()
        .as_u16()
}

#[tokio::test]
async fn j1_session_list_revoke_and_logout_all() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J1 Sessions Org").await;
    let user = register_user(&app, org_id, "j1sessions").await;

    let token_a = login_v4(&app, &user).await;
    let token_b = login_v1(&app, &user).await;
    assert_eq!(200, me_status(&app, &token_b).await, "v1 token works on v4");
    let claims_b = claims_of(&token_b);
    let sid_b = sid_of(&token_b);

    let list = app
        .api_client
        .get(format!("{}/api/v4/users/me/sessions", app.address))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("list sessions");
    assert_eq!(StatusCode::OK, list.status());
    let list_text = list.text().await.expect("sessions body");
    assert_token_not_in("session list body", &token_a, &list_text);
    assert_token_not_in("session list body", &token_b, &list_text);
    let sessions: Value = serde_json::from_str(&list_text).expect("sessions JSON");
    let items = sessions.as_array().expect("sessions array");
    assert!(items.len() >= 2, "registration plus logins are listed");
    let session_fixture = fixture("auth.json", "session_response");
    let mut saw_b_session = false;
    for session in items {
        assert_session_contract(&session_fixture, session);
        assert_eq!(session["user_id"], user.mm_id);
        let create_at = session["create_at"].as_i64().expect("create_at");
        let expires_at = session["expires_at"].as_i64().expect("expires_at");
        let last_activity_at = session["last_activity_at"]
            .as_i64()
            .expect("last_activity_at");
        assert!(create_at > 0, "session create_at is populated");
        assert!(expires_at > create_at, "session expires after creation");
        assert!(
            last_activity_at > 0,
            "session last_activity_at is populated"
        );
        if session["id"] == encode_mm_id(sid_b) {
            assert_eq!(
                expires_at,
                claims_b.exp * 1000,
                "session expiry matches the token exp claim"
            );
            saw_b_session = true;
        }
    }
    assert!(saw_b_session, "v1 login session is listed");

    let revoke = app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/sessions/revoke",
            app.address, user.mm_id
        ))
        .bearer_auth(&token_a)
        .json(&serde_json::json!({"session_id": encode_mm_id(sid_b)}))
        .send()
        .await
        .expect("revoke session");
    assert_eq!(StatusCode::OK, revoke.status());
    let revoke_text = revoke.text().await.expect("revoke body");
    assert_token_not_in("revoke response body", &token_a, &revoke_text);
    assert_token_not_in("revoke response body", &token_b, &revoke_text);
    let revoke_body: Value = serde_json::from_str(&revoke_text).expect("revoke JSON");
    assert_shape(
        &fixture("auth.json", "logout_response"),
        &revoke_body,
        "revoke_response",
    );
    assert_eq!(revoke_body["status"], "OK");
    assert_eq!(
        401,
        me_status(&app, &token_b).await,
        "revoked session denied"
    );
    assert_eq!(
        200,
        me_status(&app, &token_a).await,
        "other session survives"
    );

    let logout_all = app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/sessions/revoke/all",
            app.address, user.mm_id
        ))
        .bearer_auth(&token_a)
        .send()
        .await
        .expect("logout-all request");
    assert_eq!(StatusCode::OK, logout_all.status());
    let logout_text = logout_all.text().await.expect("logout-all body");
    assert_token_not_in("logout-all response body", &token_a, &logout_text);
    let logout_body: Value = serde_json::from_str(&logout_text).expect("logout-all JSON");
    assert_shape(
        &fixture("auth.json", "logout_response"),
        &logout_body,
        "logout_all_response",
    );
    assert_eq!(logout_body["status"], "OK");
    assert_eq!(
        401,
        me_status(&app, &token_a).await,
        "logout-all revokes caller"
    );

    let token_c = login_v4(&app, &user).await;
    assert_eq!(200, me_status(&app, &token_c).await, "fresh login is valid");
    let list = app
        .api_client
        .get(format!("{}/api/v4/users/me/sessions", app.address))
        .bearer_auth(&token_c)
        .send()
        .await
        .expect("list sessions after logout-all");
    let list_text = list.text().await.expect("sessions body");
    assert_token_not_in("session list after logout-all", &token_c, &list_text);
    let sessions: Value = serde_json::from_str(&list_text).expect("sessions JSON");
    assert_eq!(
        1,
        sessions.as_array().expect("array").len(),
        "only the fresh session remains active"
    );

    let alias_logout_all = app
        .api_client
        .post(format!("{}/api/v4/users/sessions/revoke/all", app.address))
        .bearer_auth(&token_c)
        .send()
        .await
        .expect("compatibility logout-all alias request");
    assert_eq!(StatusCode::OK, alias_logout_all.status());
    let alias_text = alias_logout_all.text().await.expect("alias body");
    assert_token_not_in("logout-all alias response body", &token_c, &alias_text);
    let alias_body: Value = serde_json::from_str(&alias_text).expect("alias JSON");
    assert_shape(
        &fixture("auth.json", "logout_response"),
        &alias_body,
        "logout_all_alias_response",
    );
    assert_eq!(
        401,
        me_status(&app, &token_c).await,
        "compatibility alias revokes caller sessions"
    );
}

#[tokio::test]
async fn j1_expired_session_returns_unauthorized_with_reason() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J1 Expiry Org").await;
    let user = register_user(&app, org_id, "j1expiry").await;
    let token = login_v4(&app, &user).await;
    assert_eq!(200, me_status(&app, &token).await);

    let sid = sid_of(&token);
    sqlx::query("UPDATE user_sessions SET expires_at = NOW() - INTERVAL '1 minute' WHERE id = $1")
        .bind(sid)
        .execute(&app.db_pool)
        .await
        .expect("expire session row");
    evict_auth_cache(&app, sid, user.id).await;

    let response = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("GET /users/me after expiry");
    assert_eq!(StatusCode::UNAUTHORIZED, response.status());
    let body: Value = response.json().await.expect("error JSON");
    assert_shape(
        &fixture("auth.json", "error_response"),
        &body,
        "expired_session_error",
    );
    let message = body["error"]["message"]
        .as_str()
        .expect("error message")
        .to_ascii_lowercase();
    assert!(
        message.contains("revoked or expired"),
        "clear session reason is returned, got {message}"
    );
}

async fn journey_responses(
    app: &TestApp,
    token: &str,
    team_mm: &str,
    channel: &ChannelRef,
    user_mm: &str,
) -> Vec<(&'static str, reqwest::Response)> {
    let status_body = filled(
        fixture("mobile.json", "status_ids_request"),
        &[("__USER_A__", user_mm), ("__USER_B__", user_mm)],
    );
    let view_body = filled(
        fixture("mobile.json", "view_channel_request"),
        &[("__CHANNEL_ID__", &channel.mm_id)],
    );

    let responses = vec![
        (
            "GET /users/me",
            app.api_client
                .get(format!("{}/api/v4/users/me", app.address))
                .bearer_auth(token)
                .send()
                .await
                .expect("users/me"),
        ),
        (
            "GET /users/me/teams",
            app.api_client
                .get(format!("{}/api/v4/users/me/teams", app.address))
                .bearer_auth(token)
                .send()
                .await
                .expect("my teams"),
        ),
        (
            "GET /users/me/teams/{team}/channels",
            app.api_client
                .get(format!(
                    "{}/api/v4/users/me/teams/{team_mm}/channels",
                    app.address
                ))
                .bearer_auth(token)
                .send()
                .await
                .expect("my team channels"),
        ),
        (
            "GET /users/me/channels",
            app.api_client
                .get(format!("{}/api/v4/users/me/channels", app.address))
                .bearer_auth(token)
                .send()
                .await
                .expect("my channels"),
        ),
        (
            "POST /users/status/ids",
            app.api_client
                .post(format!("{}/api/v4/users/status/ids", app.address))
                .bearer_auth(token)
                .json(&status_body)
                .send()
                .await
                .expect("status ids"),
        ),
        (
            "GET /users/me/preferences",
            app.api_client
                .get(format!("{}/api/v4/users/me/preferences", app.address))
                .bearer_auth(token)
                .send()
                .await
                .expect("preferences"),
        ),
        (
            "GET /channels/{id}/unread",
            app.api_client
                .get(format!(
                    "{}/api/v4/channels/{}/unread",
                    app.address, channel.mm_id
                ))
                .bearer_auth(token)
                .send()
                .await
                .expect("channel unread"),
        ),
        (
            "POST /channels/members/me/view",
            app.api_client
                .post(format!("{}/api/v4/channels/members/me/view", app.address))
                .bearer_auth(token)
                .json(&view_body)
                .send()
                .await
                .expect("channel view"),
        ),
    ];
    responses
}

#[tokio::test]
async fn j1_revoked_token_is_rejected_across_journeys() {
    let app = crate::harness::spawn_app().await;
    let org_id = create_org(&app, "J1 Revoked Journey Org").await;
    let user = register_user(&app, org_id, "j1revoked").await;
    let other = register_user(&app, org_id, "j1other").await;
    let team_id = create_team(&app, org_id, &user).await;
    add_team_member(&app, team_id, &other).await;
    let token = login_v4(&app, &user).await;
    let channel = create_channel(
        &app,
        &token,
        team_id,
        "j1revokedchannel",
        "J1 Revoked Channel",
        "O",
    )
    .await;
    add_channel_member(&app, &token, &channel, &other).await;

    let team_mm = encode_mm_id(team_id);
    for (label, response) in journey_responses(&app, &token, &team_mm, &channel, &user.mm_id).await
    {
        assert_eq!(StatusCode::OK, response.status(), "{label} before logout");
    }

    let logout = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .bearer_auth(&token)
        .send()
        .await
        .expect("logout request");
    assert_eq!(StatusCode::OK, logout.status());
    let logout_text = logout.text().await.expect("logout body");
    assert_token_not_in("logout response body", &token, &logout_text);
    let body: Value = serde_json::from_str(&logout_text).expect("logout JSON");
    assert_shape(
        &fixture("auth.json", "logout_response"),
        &body,
        "logout_response",
    );

    for (label, response) in journey_responses(&app, &token, &team_mm, &channel, &user.mm_id).await
    {
        assert_eq!(
            StatusCode::UNAUTHORIZED,
            response.status(),
            "{label} after logout"
        );
        let error_text = response.text().await.expect("revoked error body");
        assert_token_not_in(label, &token, &error_text);
        let body: Value = serde_json::from_str(&error_text).expect("revoked error JSON");
        assert_shape(
            &fixture("auth.json", "error_response"),
            &body,
            "revoked_session_error",
        );
        assert_eq!(body["error"]["code"], "UNAUTHORIZED");
    }
}
