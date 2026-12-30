#![allow(clippy::needless_borrows_for_generic_args)]

use futures_util::{SinkExt, StreamExt};
use reqwest::StatusCode;
use serde_json::json;
use std::time::Duration;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message as WsMessage},
};
use uuid::Uuid;

use crate::common::{spawn_app, spawn_app_with_config, test_config};
use rustchat::auth::jwt::create_token_with_policy;
use rustchat::auth::revocation::{session_cache_key, user_version_cache_key, REVOKED_MARKER};
use rustchat::mattermost_compat::id::{encode_mm_id, parse_mm_or_uuid};
#[cfg(debug_assertions)]
use rustchat::realtime::{
    EventType, WsBroadcast, WsEnvelope, ACTOR_GATE_REACHED, ACTOR_GATE_USER, GATE_REACHED,
    GATE_USER,
};

mod common;

#[tokio::test]
async fn websocket_client_close_1000_echoes_code_and_reason() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Client Close Org").await;
    let (token, _user_id) = register_and_login(
        &app,
        org_id,
        "ws_client_close",
        "ws_client_close@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;
    assert_client_close_echo_1000(&mut ws).await;
}

#[tokio::test]
async fn legacy_websocket_client_close_1000_echoes_code_and_reason() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS v1 Client Close Org").await;
    let (token, _user_id) = register_and_login(
        &app,
        org_id,
        "ws_v1_client_close",
        "ws_v1_client_close@example.com",
    )
    .await;

    let mut ws = connect_ws_v1(&app, &token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;
    assert_client_close_echo_1000(&mut ws).await;
}

async fn assert_client_close_echo_1000(ws: &mut common::WsStream) {
    ws.send(WsMessage::Close(Some(
        tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: 1000.into(),
            reason: "done".into(),
        },
    )))
    .await
    .expect("send close frame");

    let close = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(WsMessage::Close(frame))) => break frame,
                Some(Ok(WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_))) => continue,
                other => panic!("expected close echo with code 1000, got {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for close echo");

    let frame = close.expect("close echo must carry code 1000, not an empty close/EOF");
    assert_eq!(u16::from(frame.code), 1000);
    assert_eq!(frame.reason, "done");

    let after_close = tokio::time::timeout(Duration::from_secs(5), ws.next()).await;
    assert!(
        matches!(after_close, Ok(None) | Ok(Some(Err(_)))),
        "connection should close after close echo, got {after_close:?}"
    );
}

#[tokio::test]
async fn websocket_connect_receives_hello() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Hello Org").await;
    let (token, _user_id) =
        register_and_login(&app, org_id, "ws_hello_user", "ws_hello_user@example.com").await;

    let mut ws = app.connect_ws_v4(&token).await;
    let hello = app.wait_for_event(&mut ws, "hello", 5000).await;
    assert!(!hello.is_null(), "hello event should contain data");

    let _ = ws.close(None).await;
}

#[tokio::test]
async fn websocket_deactivation_closes_with_4002() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Deactivate Org").await;
    let (_admin_token, admin_id) =
        register_and_login(&app, org_id, "ws_deact_admin", "ws_deact_admin@example.com").await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin_id)
        .execute(&app.db_pool)
        .await
        .expect("promote admin");
    // Re-login so the signed token carries the new role.
    let admin_token = login_v4(&app, "ws_deact_admin@example.com").await;

    let (target_token, target_id) = register_and_login(
        &app,
        org_id,
        "ws_deact_target",
        "ws_deact_target@example.com",
    )
    .await;
    let (other_token, _other_id) =
        register_and_login(&app, org_id, "ws_deact_other", "ws_deact_other@example.com").await;

    let mut ws = app.connect_ws_v4(&target_token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;
    let mut other_ws = app.connect_ws_v4(&other_token).await;
    app.wait_for_event(&mut other_ws, "hello", 5000).await;

    let response = app
        .api_client
        .put(format!("{}/api/v4/users/{}/active", app.address, target_id))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"active": false}))
        .send()
        .await
        .expect("deactivate request");
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        Some(4002),
        wait_for_close_code(&mut ws, 5000).await,
        "deactivation must close the target socket with 4002"
    );
    assert!(
        wait_for_close_code(&mut other_ws, 1500).await.is_none(),
        "an unrelated user's socket must stay open"
    );

    let _ = other_ws.close(None).await;
}

#[tokio::test]
async fn websocket_soft_delete_closes_with_4003_and_blocks_new_handshake() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Delete Org").await;
    let (_admin_token, admin_id) = register_and_login(
        &app,
        org_id,
        "ws_delete_admin",
        "ws_delete_admin@example.com",
    )
    .await;
    sqlx::query("UPDATE users SET role = 'system_admin' WHERE id = $1")
        .bind(admin_id)
        .execute(&app.db_pool)
        .await
        .expect("promote admin");
    // Re-login so the signed token carries the new role.
    let admin_token = login_v4(&app, "ws_delete_admin@example.com").await;

    let target_email = "ws_delete_target@example.com";
    let (target_token, target_id) =
        register_and_login(&app, org_id, "ws_delete_target", target_email).await;
    let (other_token, _other_id) = register_and_login(
        &app,
        org_id,
        "ws_delete_other",
        "ws_delete_other@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&target_token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;
    let mut other_ws = app.connect_ws_v4(&other_token).await;
    app.wait_for_event(&mut other_ws, "hello", 5000).await;

    let response = app
        .api_client
        .delete(format!("{}/api/v1/admin/users/{}", app.address, target_id))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"confirm": target_email, "reason": "websocket lifecycle"}))
        .send()
        .await
        .expect("delete request");
    assert_eq!(StatusCode::OK, response.status());

    // Deletion publishes a version fence (`current_version` is set), which
    // close_action maps to 4003 for every session of the user; deactivation
    // uses its reason-specific 4002 path instead.
    assert_eq!(
        Some(4003),
        wait_for_close_code(&mut ws, 5000).await,
        "soft deletion must close the target socket with 4003"
    );
    assert!(
        wait_for_close_code(&mut other_ws, 1500).await.is_none(),
        "an unrelated user's socket must stay open"
    );

    // The deleted user's token cannot complete a new handshake: no hello.
    let mut rejected = app.connect_ws_v4(&target_token).await;
    let hello = wait_for_possible_event(&mut rejected, "hello", 1500).await;
    assert!(
        hello.is_none(),
        "a deleted user's session must be rejected before hello"
    );
    let _ = rejected.close(None).await;

    let _ = other_ws.close(None).await;
}

#[tokio::test]
async fn websocket_logout_closes_with_4001_and_blocks_new_handshake() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Logout Org").await;
    let (token, _user_id) =
        register_and_login(&app, org_id, "ws_logout_user", "ws_logout_user@example.com").await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("logout request");
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "logout must close the socket with 4001"
    );

    // The revoked token cannot complete a new handshake: no hello.
    let mut rejected = app.connect_ws_v4(&token).await;
    let hello = wait_for_possible_event(&mut rejected, "hello", 1500).await;
    assert!(
        hello.is_none(),
        "revoked session must be rejected before hello"
    );
    let _ = rejected.close(None).await;
}

#[tokio::test]
async fn websocket_revoke_all_closes_with_4003() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Revoke All Org").await;
    let (token, subject_id) =
        register_and_login(&app, org_id, "ws_revoke_all", "ws_revoke_all@example.com").await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    let response = app
        .api_client
        .post(format!(
            "{}/api/v4/users/{}/sessions/revoke/all",
            app.address, subject_id
        ))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("revoke-all request");
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        Some(4003),
        wait_for_close_code(&mut ws, 5000).await,
        "revoke-all bumps the token version and must close with 4003"
    );
}

#[tokio::test]
async fn websocket_password_change_closes_with_4003() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Password Org").await;
    let (token, subject_id) = register_and_login(
        &app,
        org_id,
        "ws_password_user",
        "ws_password_user@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    let response = app
        .api_client
        .put(format!(
            "{}/api/v4/users/{}/password",
            app.address, subject_id
        ))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "current_password": "Password123!",
            "new_password": "NewPassword123!"
        }))
        .send()
        .await
        .expect("password change request");
    assert_eq!(StatusCode::OK, response.status());

    assert_eq!(
        Some(4003),
        wait_for_close_code(&mut ws, 5000).await,
        "password change bumps the token version and must close with 4003"
    );
}

#[tokio::test]
async fn websocket_legacy_token_follows_enforcement_flag() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Legacy Off Org").await;
    let (_token, user_id) =
        register_and_login(&app, org_id, "ws_legacy_off", "ws_legacy_off@example.com").await;
    let legacy = mint_legacy_token(&app, user_id).await;

    let mut ws = app.connect_ws_v4(&legacy).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;
    let _ = ws.close(None).await;

    let mut config = test_config();
    config.auth_session_enforcement = true;
    let strict_app = spawn_app_with_config(config).await;

    let strict_org = insert_org(&strict_app, "WS Legacy On Org").await;
    let (_strict_token, strict_user_id) = register_and_login(
        &strict_app,
        strict_org,
        "ws_legacy_on",
        "ws_legacy_on@example.com",
    )
    .await;
    let strict_legacy = mint_legacy_token(&strict_app, strict_user_id).await;

    let mut rejected = strict_app.connect_ws_v4(&strict_legacy).await;
    let hello = wait_for_possible_event(&mut rejected, "hello", 1500).await;
    assert!(
        hello.is_none(),
        "legacy sid-less token must be rejected when enforcement is on"
    );
    let _ = rejected.close(None).await;
}

#[tokio::test]
async fn websocket_v1_logout_close_is_deterministic() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS v1 Close Org").await;
    register_and_login(&app, org_id, "ws_v1_close", "ws_v1_close@example.com").await;

    // The v1 send task used to exit before flushing the close frame when the
    // hub dropped the broadcast sender. Loop enough times to catch the race.
    for iteration in 0..20 {
        let token = login_v4(&app, "ws_v1_close@example.com").await;
        let mut ws = connect_ws_v1(&app, &token).await;
        app.wait_for_event(&mut ws, "hello", 5000).await;

        let response = app
            .api_client
            .post(format!("{}/api/v4/users/logout", app.address))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("logout request");
        assert_eq!(StatusCode::OK, response.status());

        assert_eq!(
            Some(4001),
            wait_for_close_code(&mut ws, 5000).await,
            "iteration {iteration}: v1 logout must always deliver close 4001"
        );
    }
}

#[tokio::test]
async fn websocket_handshake_returns_503_when_session_validation_is_unavailable() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS 503 Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_503_user", "ws_503_user@example.com").await;

    // Login populated the positive auth cache, so clear it to force the
    // handshake through PostgreSQL. With the pool closed that is a dependency
    // outage, which the contract requires to surface as 503 rather than an
    // unauthenticated upgrade.
    clear_positive_auth_cache(&app, user_id).await;
    app.db_pool.close().await;

    let ws_url = format!(
        "{}/api/v4/websocket",
        app.address.replacen("http://", "ws://", 1)
    );
    let mut request = ws_url
        .into_client_request()
        .expect("websocket request should be valid");
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_str(&token).expect("valid websocket subprotocol token"),
    );

    let error = connect_async(request)
        .await
        .expect_err("handshake must fail when session validation is unavailable");
    match error {
        tokio_tungstenite::tungstenite::Error::Http(response) => {
            assert_eq!(StatusCode::SERVICE_UNAVAILABLE, response.status());
        }
        other => panic!("expected HTTP 503, got {other:?}"),
    }
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn websocket_revocation_after_registration_sends_no_hello() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Gap Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_gap_user", "ws_gap_user@example.com").await;

    // Hold the socket after hub registration but before hello, then revoke the
    // session. The post-registration check must close without hello.
    *GATE_USER.lock().expect("gate lock") = Some(user_id);
    GATE_REACHED.store(false, std::sync::atomic::Ordering::SeqCst);

    let mut ws = app.connect_ws_v4(&token).await;
    for _ in 0..100 {
        if GATE_REACHED.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        GATE_REACHED.load(std::sync::atomic::Ordering::SeqCst),
        "server never reached the post-registration gate"
    );

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("logout request");
    assert_eq!(StatusCode::OK, response.status());

    *GATE_USER.lock().expect("gate lock") = None;

    let (hello_seen, close_code) = wait_for_hello_or_close(&mut ws, 3000).await;
    assert!(
        !hello_seen,
        "revocation between validation and registration must suppress hello"
    );
    assert_eq!(
        Some(4001),
        close_code,
        "the gated socket must close with 4001, not stay open"
    );
}

#[tokio::test]
async fn websocket_backstop_closes_a_missed_logout() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Backstop Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_backstop", "ws_backstop@example.com").await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    // Revoke the row without publishing auth:revoke: the periodic backstop is
    // the only thing that can notice this socket.
    sqlx::query(
        "UPDATE user_sessions SET revoked_at = NOW(), revoked_reason = 'logout' WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&app.db_pool)
    .await
    .expect("revoke session row");
    clear_positive_auth_cache(&app, user_id).await;

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "the backstop must close a socket whose revocation event was missed"
    );
}

#[tokio::test]
async fn websocket_backstop_classifies_revoke_all_as_4003() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Backstop 4003 Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_backstop_4003",
        "ws_backstop_4003@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    sqlx::query(
        "UPDATE user_sessions SET revoked_at = NOW(), revoked_reason = 'revoke_all' WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&app.db_pool)
    .await
    .expect("revoke session row");
    clear_positive_auth_cache(&app, user_id).await;

    assert_eq!(
        Some(4003),
        wait_for_close_code(&mut ws, 5000).await,
        "a missed revoke-all must still use the token-version close code"
    );
}

#[tokio::test]
async fn websocket_backstop_retries_transient_validation_failures() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Backstop Retry Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_backstop_retry",
        "ws_backstop_retry@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    // The next ticks hit a closed pool. That is an outage, not a revocation,
    // so the socket must stay open instead of being mislabelled as revoked.
    clear_positive_auth_cache(&app, user_id).await;
    app.db_pool.close().await;

    assert!(
        wait_for_close_code(&mut ws, 2500).await.is_none(),
        "a transient validation failure must not close the socket"
    );
    assert_eq!(
        1,
        app.state.ws_hub.user_connection_count(user_id).await,
        "a transient outage must leave the socket registered for the next tick"
    );
}

#[tokio::test]
async fn legacy_v1_backstop_closes_a_missed_logout() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS v1 Backstop Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_v1_backstop", "ws_v1_backstop@example.com").await;

    let mut ws = connect_ws_v1(&app, &token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    sqlx::query(
        "UPDATE user_sessions SET revoked_at = NOW(), revoked_reason = 'logout' WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&app.db_pool)
    .await
    .expect("revoke session row");
    clear_positive_auth_cache(&app, user_id).await;

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "the legacy backstop must close a socket whose revocation event was missed"
    );
}

#[tokio::test]
async fn legacy_v1_backstop_keeps_a_valid_socket_registered() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS v1 Backstop Valid Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_v1_valid", "ws_v1_valid@example.com").await;

    let mut ws = connect_ws_v1(&app, &token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    tokio::time::sleep(Duration::from_millis(2500)).await;

    assert_eq!(
        1,
        app.state.ws_hub.user_connection_count(user_id).await,
        "a valid session must survive the periodic revalidation tick"
    );
}

#[tokio::test]
async fn websocket_backstop_closes_a_tombstone_only_revocation() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Backstop Tombstone Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_backstop_tombstone",
        "ws_backstop_tombstone@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    // Publish only the tombstone; the session row stays active. This is the
    // publish-succeeded/persist-failed case HTTP already rejects.
    let sid: Uuid = sqlx::query_scalar(
        "SELECT id FROM user_sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("latest session id");
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let _: () = deadpool_redis::redis::cmd("SET")
        .arg(session_cache_key(sid))
        .arg(REVOKED_MARKER)
        .query_async(&mut conn)
        .await
        .expect("write tombstone");

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "the backstop must honour a tombstone that has no revoked row"
    );
}

#[tokio::test]
async fn websocket_backstop_closes_a_version_only_bump_with_4003() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Backstop Version Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_backstop_version",
        "ws_backstop_version@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    // Bump the user version without revoking the row or publishing an event.
    sqlx::query("UPDATE users SET token_version = token_version + 1 WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("bump token version");
    clear_positive_auth_cache(&app, user_id).await;

    assert_eq!(
        Some(4003),
        wait_for_close_code(&mut ws, 5000).await,
        "a version-only bump must use the token-version close code"
    );
}

#[tokio::test]
async fn backstop_tombstone_closes_during_database_outage() {
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Tombstone Outage Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_tombstone_outage",
        "ws_tombstone_outage@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    // Persist-only revocation visible through Redis while the session row
    // stays active, then take PostgreSQL away entirely.
    let sid: Uuid = sqlx::query_scalar(
        "SELECT id FROM user_sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("latest session id");
    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let _: () = deadpool_redis::redis::cmd("SET")
        .arg(session_cache_key(sid))
        .arg(REVOKED_MARKER)
        .query_async(&mut conn)
        .await
        .expect("write tombstone");
    app.db_pool.close().await;

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "a tombstone must close the socket even when PostgreSQL is unavailable"
    );
}

#[cfg(debug_assertions)]
static ACTOR_GATE_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(debug_assertions)]
fn saturating_envelope(user_id: Uuid) -> WsEnvelope {
    WsEnvelope::event(
        EventType::ChannelViewed,
        json!({"channel_id": Uuid::new_v4()}),
        None,
    )
    .with_broadcast(WsBroadcast {
        channel_id: None,
        team_id: None,
        user_id: Some(user_id),
        exclude_user_id: None,
        user_ids: None,
    })
}

#[cfg(debug_assertions)]
async fn pause_and_saturate_actor(app: &common::TestApp, user_id: Uuid) {
    *ACTOR_GATE_USER.lock().expect("actor gate lock") = Some(user_id);
    ACTOR_GATE_REACHED.store(false, std::sync::atomic::Ordering::SeqCst);

    // Fill both the broadcast buffer and the 256-slot actor command queue;
    // the paused actor cannot drain either.
    for _ in 0..600 {
        app.state
            .ws_hub
            .broadcast_local(saturating_envelope(user_id))
            .await;
    }

    for _ in 0..100 {
        if ACTOR_GATE_REACHED.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ACTOR_GATE_REACHED.load(std::sync::atomic::Ordering::SeqCst),
        "server never paused the saturated actor"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
}

#[cfg(debug_assertions)]
async fn release_actor_gate() {
    *ACTOR_GATE_USER.lock().expect("actor gate lock") = None;
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn saturated_queue_still_delivers_revocation_close() {
    // The actor gate is process-global; keep the two gate tests serial.
    let _gate = ACTOR_GATE_SERIAL.lock().await;
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Saturated Org").await;
    let (token, user_id) =
        register_and_login(&app, org_id, "ws_saturated", "ws_saturated@example.com").await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    pause_and_saturate_actor(&app, user_id).await;

    let response = app
        .api_client
        .post(format!("{}/api/v4/users/logout", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("logout request");
    assert_eq!(StatusCode::OK, response.status());

    // The hub close signal is independent of the saturated command queue.
    release_actor_gate().await;

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "a revoked socket must receive 4001 even when its command queue is full"
    );
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn deferred_actor_close_wins_over_generic_teardown() {
    let _gate = ACTOR_GATE_SERIAL.lock().await;
    std::env::set_var("RUSTCHAT_WS_REVALIDATION_INTERVAL_SECS", "1");
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Deferred Close Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_deferred_close",
        "ws_deferred_close@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    pause_and_saturate_actor(&app, user_id).await;

    // Revoke without an event so the backstop calls actor.close() while the
    // actor's command queue is saturated.
    sqlx::query(
        "UPDATE user_sessions SET revoked_at = NOW(), revoked_reason = 'logout' WHERE user_id = $1",
    )
    .bind(user_id)
    .execute(&app.db_pool)
    .await
    .expect("revoke session row");
    clear_positive_auth_cache(&app, user_id).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;

    release_actor_gate().await;

    assert_eq!(
        Some(4001),
        wait_for_close_code(&mut ws, 5000).await,
        "a deferred application close must win over the generic 1001 teardown"
    );
}

#[tokio::test]
async fn websocket_typing_event_broadcast() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Typing Org").await;
    let (token_a, user_a) =
        register_and_login(&app, org_id, "ws_typing_a", "ws_typing_a@example.com").await;
    let (token_b, user_b) =
        register_and_login(&app, org_id, "ws_typing_b", "ws_typing_b@example.com").await;

    let channel_id = create_channel_with_members(&app, org_id, &[user_a, user_b]).await;

    let mut ws_a = app.connect_ws_v4(&token_a).await;
    let mut ws_b = app.connect_ws_v4(&token_b).await;

    app.wait_for_event(&mut ws_a, "hello", 5000).await;
    app.wait_for_event(&mut ws_b, "hello", 5000).await;

    app.send_ws_command(
        &mut ws_a,
        "user_typing",
        json!({
            "channel_id": channel_id,
            "parent_id": ""
        }),
    )
    .await;

    let typing = app.wait_for_event(&mut ws_b, "typing", 5000).await;
    assert_eq!(typing["user_id"], encode_mm_id(user_a));
    assert!(
        typing["display_name"].as_str().is_some(),
        "typing event should include display_name"
    );

    let _ = ws_a.close(None).await;
    let _ = ws_b.close(None).await;
}

#[tokio::test]
async fn websocket_deleted_user_cannot_connect() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Deleted User Org").await;
    let (token, user_id) = register_and_login(
        &app,
        org_id,
        "ws_deleted_user",
        "ws_deleted_user@example.com",
    )
    .await;

    // First connection should succeed
    let mut ws = app.connect_ws_v4(&token).await;
    let hello = app.wait_for_event(&mut ws, "hello", 5000).await;
    assert!(!hello.is_null(), "hello event should contain data");
    let _ = ws.close(None).await;

    // Delete the user directly from the database
    sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to delete user");

    // Try to connect again with the same token
    let mut ws2 = app.connect_ws_v4(&token).await;

    // Since the v4 handler upgrades before running the async check, the connection
    // will be established but immediately closed by run_connection.
    // We should not receive a hello event.
    let possible_hello = wait_for_possible_event(&mut ws2, "hello", 1500).await;
    assert!(
        possible_hello.is_none(),
        "deleted user should not receive hello event; connection should be rejected"
    );

    let _ = ws2.close(None).await;
}

#[tokio::test]
async fn websocket_non_member_cannot_subscribe_channel() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Subscribe Org").await;
    let (_token_a, user_a) =
        register_and_login(&app, org_id, "ws_sub_a", "ws_sub_a@example.com").await;
    let (token_b, _user_b) =
        register_and_login(&app, org_id, "ws_sub_b", "ws_sub_b@example.com").await;

    // Channel with only user_a as member
    let channel_id = create_channel_with_members(&app, org_id, &[user_a]).await;

    let mut ws_b = app.connect_ws_v4(&token_b).await;
    app.wait_for_event(&mut ws_b, "hello", 5000).await;

    let subscribe_payload = json!({
        "type": "command",
        "event": "subscribe_channel",
        "channel_id": channel_id,
        "data": {}
    });
    ws_b.send(tokio_tungstenite::tungstenite::Message::Text(
        subscribe_payload.to_string(),
    ))
    .await
    .expect("subscribe command should be sent");

    // Non-member should receive an error event, not a subscribed ack
    let error_data = app.wait_for_event(&mut ws_b, "error", 5000).await;
    assert!(
        error_data["message"]
            .as_str()
            .unwrap_or("")
            .contains("Not a member"),
        "non-member should receive membership error, got: {:?}",
        error_data
    );

    let _ = ws_b.close(None).await;
}

#[tokio::test]
async fn websocket_non_member_cannot_send_typing() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Typing Org").await;
    let (token_a, user_a) =
        register_and_login(&app, org_id, "ws_typing_a", "ws_typing_a@example.com").await;
    let (token_b, _user_b) =
        register_and_login(&app, org_id, "ws_typing_b", "ws_typing_b@example.com").await;

    // Channel with only user_a as member
    let channel_id = create_channel_with_members(&app, org_id, &[user_a]).await;

    let mut ws_a = app.connect_ws_v4(&token_a).await;
    let mut ws_b = app.connect_ws_v4(&token_b).await;

    app.wait_for_event(&mut ws_a, "hello", 5000).await;
    app.wait_for_event(&mut ws_b, "hello", 5000).await;

    // User B (non-member) sends typing to the channel via v4 action format
    let typing_payload = json!({
        "action": "user_typing",
        "seq": 1,
        "data": {
            "channel_id": channel_id,
            "parent_id": ""
        }
    });
    ws_b.send(tokio_tungstenite::tungstenite::Message::Text(
        typing_payload.to_string(),
    ))
    .await
    .expect("typing command should be sent");

    // User A should NOT receive typing because B is not a member
    let received_typing = wait_for_possible_event(&mut ws_a, "typing", 800).await;
    assert!(
        received_typing.is_none(),
        "typing from non-member must not be delivered to channel members"
    );

    let _ = ws_a.close(None).await;
    let _ = ws_b.close(None).await;
}

#[tokio::test]
async fn websocket_disconnect_presence_offline() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Disconnect Org").await;
    let (token, _user_id) = register_and_login(
        &app,
        org_id,
        "ws_disconnect_user",
        "ws_disconnect_user@example.com",
    )
    .await;

    let mut ws = app.connect_ws_v4(&token).await;
    app.wait_for_event(&mut ws, "hello", 5000).await;

    let status = poll_my_status(&app, &token, Duration::from_secs(3)).await;
    assert_eq!(status["status"], "online");

    ws.close(None)
        .await
        .expect("websocket close frame should be sent");
    drop(ws);

    let offline_status =
        wait_for_status(&app, &token, "offline", false, Duration::from_secs(8)).await;
    assert_eq!(offline_status["status"], "offline");
    assert_eq!(offline_status["manual"], false);
}

/// Drop the positive `sess:` / `uver:` entries written by a successful login
/// so the next validation has to consult PostgreSQL.
async fn clear_positive_auth_cache(app: &common::TestApp, user_id: Uuid) {
    let sid: Uuid = sqlx::query_scalar(
        "SELECT id FROM user_sessions WHERE user_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(user_id)
    .fetch_one(&app.db_pool)
    .await
    .expect("latest session id");

    let mut conn = app.redis_pool.get().await.expect("redis connection");
    let deleted: i64 = deadpool_redis::redis::cmd("DEL")
        .arg(session_cache_key(sid))
        .arg(user_version_cache_key(user_id))
        .query_async(&mut conn)
        .await
        .expect("delete cached auth state");
    assert_eq!(2, deleted, "expected cached session and version entries");
}

async fn login_v4(app: &common::TestApp, email: &str) -> String {
    let response = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!",
        }))
        .send()
        .await
        .expect("login request failed")
        .error_for_status()
        .expect("login should succeed");

    response
        .headers()
        .get("Token")
        .and_then(|value| value.to_str().ok())
        .expect("token header missing")
        .to_string()
}

async fn mint_legacy_token(app: &common::TestApp, user_id: Uuid) -> String {
    let (email, role): (String, String) =
        sqlx::query_as("SELECT email, role FROM users WHERE id = $1")
            .bind(user_id)
            .fetch_one(&app.db_pool)
            .await
            .expect("read user identity");

    create_token_with_policy(user_id, &email, &role, None, "test-secret", None, None, 1)
        .expect("mint legacy token")
}

/// Connect to the legacy `/api/ws` endpoint with a bearer token.
async fn connect_ws_v1(app: &common::TestApp, token: &str) -> common::WsStream {
    let ws_url = format!("{}/api/v1/ws", app.address.replacen("http://", "ws://", 1));
    let mut request = ws_url
        .into_client_request()
        .expect("v1 websocket request should be valid");
    request.headers_mut().insert(
        "Authorization",
        HeaderValue::from_str(&format!("Bearer {token}")).expect("valid bearer header"),
    );
    let (ws_stream, _) = connect_async(request)
        .await
        .expect("v1 websocket connection should succeed");
    ws_stream
}

/// Read until a hello text frame or close frame, whichever comes first.
async fn wait_for_hello_or_close(
    ws: &mut common::WsStream,
    timeout_ms: u64,
) -> (bool, Option<u16>) {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return (false, None);
        }
        let timeout_left = deadline.saturating_duration_since(now);
        let message = match tokio::time::timeout(timeout_left, ws.next()).await {
            Ok(Some(Ok(message))) => message,
            _ => return (false, None),
        };
        match message {
            WsMessage::Text(text) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                    if parsed["event"] == "hello" {
                        return (true, None);
                    }
                }
            }
            WsMessage::Close(frame) => {
                return (
                    false,
                    Some(frame.map(|frame| u16::from(frame.code)).unwrap_or(1005)),
                );
            }
            _ => {}
        }
    }
}

/// Read frames until the server sends a close frame or the timeout elapses.
async fn wait_for_close_code(ws: &mut common::WsStream, timeout_ms: u64) -> Option<u16> {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let timeout_left = deadline.saturating_duration_since(now);
        let message = match tokio::time::timeout(timeout_left, ws.next()).await {
            Ok(Some(Ok(message))) => message,
            _ => return None,
        };

        match message {
            tokio_tungstenite::tungstenite::Message::Close(frame) => {
                return Some(frame.map(|frame| u16::from(frame.code)).unwrap_or(1005));
            }
            tokio_tungstenite::tungstenite::Message::Text(_)
            | tokio_tungstenite::tungstenite::Message::Binary(_)
            | tokio_tungstenite::tungstenite::Message::Ping(_)
            | tokio_tungstenite::tungstenite::Message::Pong(_) => {}
            tokio_tungstenite::tungstenite::Message::Frame(_) => {}
        }
    }
}

async fn insert_org(app: &common::TestApp, name: &str) -> Uuid {
    let org_id = Uuid::new_v4();
    sqlx::query("INSERT INTO organizations (id, name) VALUES ($1, $2)")
        .bind(org_id)
        .bind(name)
        .execute(&app.db_pool)
        .await
        .expect("failed to create organization");
    org_id
}

async fn register_and_login(
    app: &common::TestApp,
    org_id: Uuid,
    username: &str,
    email: &str,
) -> (String, Uuid) {
    app.api_client
        .post(format!("{}/api/v1/auth/register", app.address))
        .json(&json!({
            "username": username,
            "email": email,
            "password": "Password123!",
            "display_name": username,
            "org_id": org_id,
        }))
        .send()
        .await
        .expect("register request failed")
        .error_for_status()
        .expect("register should succeed");

    let login = app
        .api_client
        .post(format!("{}/api/v4/users/login", app.address))
        .json(&json!({
            "login_id": email,
            "password": "Password123!",
        }))
        .send()
        .await
        .expect("login request failed")
        .error_for_status()
        .expect("login should succeed");

    let token = login
        .headers()
        .get("Token")
        .and_then(|v| v.to_str().ok())
        .expect("token header missing")
        .to_string();

    let me = app
        .api_client
        .get(format!("{}/api/v4/users/me", app.address))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .expect("me request failed")
        .error_for_status()
        .expect("me should succeed")
        .json::<serde_json::Value>()
        .await
        .expect("me response should be JSON");

    let user_id = me["id"]
        .as_str()
        .and_then(parse_mm_or_uuid)
        .expect("user id should parse");

    (token, user_id)
}

async fn create_channel_with_members(app: &common::TestApp, org_id: Uuid, users: &[Uuid]) -> Uuid {
    let suffix = Uuid::new_v4().to_string().replace('-', "");
    let team_id = Uuid::new_v4();
    let channel_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO teams (id, org_id, name, display_name, allow_open_invite) VALUES ($1, $2, $3, $4, true)",
    )
    .bind(team_id)
    .bind(org_id)
    .bind(format!("team_{suffix}"))
    .bind(format!("Team {suffix}"))
    .execute(&app.db_pool)
    .await
    .expect("failed to create team");

    sqlx::query(
        "INSERT INTO channels (id, team_id, name, type) VALUES ($1, $2, $3, 'public'::channel_type)",
    )
    .bind(channel_id)
    .bind(team_id)
    .bind(format!("channel_{suffix}"))
    .execute(&app.db_pool)
    .await
    .expect("failed to create channel");

    for user_id in users {
        sqlx::query("INSERT INTO team_members (team_id, user_id, role) VALUES ($1, $2, 'member')")
            .bind(team_id)
            .bind(*user_id)
            .execute(&app.db_pool)
            .await
            .expect("failed to add team member");

        sqlx::query(
            "INSERT INTO channel_members (channel_id, user_id, role, notify_props) VALUES ($1, $2, 'member', '{}')",
        )
        .bind(channel_id)
        .bind(*user_id)
        .execute(&app.db_pool)
        .await
        .expect("failed to add channel member");
    }

    channel_id
}

/// Poll ws for a given event for a short duration; return Some(data) if found, None otherwise.
async fn wait_for_possible_event(
    ws: &mut common::WsStream,
    expected_event: &str,
    timeout_ms: u64,
) -> Option<serde_json::Value> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let now = std::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let timeout_left = deadline.saturating_duration_since(now);
        let message = match tokio::time::timeout(timeout_left, ws.next()).await {
            Ok(Some(Ok(msg))) => msg,
            _ => return None,
        };
        if let tokio_tungstenite::tungstenite::Message::Text(text) = message {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&text) {
                if parsed["event"] == expected_event {
                    return Some(parsed["data"].clone());
                }
            }
        }
    }
}

async fn poll_my_status(app: &common::TestApp, token: &str, within: Duration) -> serde_json::Value {
    let deadline = std::time::Instant::now() + within;
    loop {
        let res = app
            .api_client
            .get(format!("{}/api/v4/users/me/status", app.address))
            .header("Authorization", format!("Bearer {token}"))
            .send()
            .await
            .expect("status request should succeed");
        if res.status() == StatusCode::OK {
            return res
                .json::<serde_json::Value>()
                .await
                .expect("status response should be valid json");
        }

        assert!(
            std::time::Instant::now() < deadline,
            "timed out polling my status endpoint"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_for_status(
    app: &common::TestApp,
    token: &str,
    expected_status: &str,
    expected_manual: bool,
    within: Duration,
) -> serde_json::Value {
    let deadline = std::time::Instant::now() + within;

    loop {
        let status = poll_my_status(app, token, Duration::from_secs(2)).await;
        let status_value = status["status"].as_str().unwrap_or_default();
        let manual_value = status["manual"].as_bool().unwrap_or(false);
        if status_value == expected_status && manual_value == expected_manual {
            return status;
        }

        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for status={expected_status} manual={expected_manual}; got status={status_value} manual={manual_value}"
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

#[tokio::test]
async fn websocket_removed_member_stops_receiving_channel_events() {
    let app = spawn_app().await;

    let org_id = insert_org(&app, "WS Remove Org").await;
    let (token_a, user_a) =
        register_and_login(&app, org_id, "ws_remove_a", "ws_remove_a@example.com").await;
    let (token_b, user_b) =
        register_and_login(&app, org_id, "ws_remove_b", "ws_remove_b@example.com").await;

    let channel_id = create_channel_with_members(&app, org_id, &[user_a, user_b]).await;

    // Make user_a a channel admin so they can remove user_b
    sqlx::query("UPDATE channel_members SET role = 'admin' WHERE channel_id = $1 AND user_id = $2")
        .bind(channel_id)
        .bind(user_a)
        .execute(&app.db_pool)
        .await
        .expect("failed to make user_a admin");

    let mut ws_a = app.connect_ws_v4(&token_a).await;
    let mut ws_b = app.connect_ws_v4(&token_b).await;

    app.wait_for_event(&mut ws_a, "hello", 5000).await;
    app.wait_for_event(&mut ws_b, "hello", 5000).await;

    // User A sends a message
    let first_message = "First message before removal";
    app.api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {token_a}"))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": first_message
        }))
        .send()
        .await
        .expect("failed to create first post")
        .error_for_status()
        .expect("create first post should succeed");

    // User B should receive the posted event
    let posted_event = app.wait_for_event(&mut ws_b, "posted", 5000).await;
    let post_data_str = posted_event["post"]
        .as_str()
        .expect("posted event data.post should be a JSON string");
    let post_data: serde_json::Value =
        serde_json::from_str(post_data_str).expect("post data should parse as JSON");
    assert_eq!(
        post_data["message"], first_message,
        "user B should receive first message"
    );

    // User A removes user B from the channel
    let remove_res = app
        .api_client
        .delete(format!(
            "{}/api/v4/channels/{}/members/{}",
            app.address, channel_id, user_b
        ))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .expect("remove member request failed");
    assert_eq!(
        remove_res.status(),
        StatusCode::OK,
        "remove member should succeed"
    );

    // User A sends another message
    let second_message = "Second message after removal";
    app.api_client
        .post(format!("{}/api/v4/posts", app.address))
        .header("Authorization", format!("Bearer {token_a}"))
        .json(&json!({
            "channel_id": channel_id.to_string(),
            "message": second_message
        }))
        .send()
        .await
        .expect("failed to create second post")
        .error_for_status()
        .expect("create second post should succeed");

    // User B should NOT receive the second posted event
    let second_posted = wait_for_possible_event(&mut ws_b, "posted", 1500).await;
    assert!(
        second_posted.is_none(),
        "removed user B should not receive channel events after removal"
    );

    let _ = ws_a.close(None).await;
    let _ = ws_b.close(None).await;
}
