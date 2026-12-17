//! J8 voice calls: calls plugin config/TURN contract, membership-guarded call
//! lifecycle, and mobile calls websocket signaling/ringing payloads.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::Value;
use uuid::Uuid;

use crate::harness::{assert_no_extra_top_level_keys, assert_shape, fixture, TestApp};
use crate::support::{connect_ws, get_json, http_json, setup_journey, Journey};

const CALLS_BASE: &str = "/api/v4/plugins/com.mattermost.calls";

fn expect_status(status: StatusCode, expected: StatusCode, body: &Value, context: &str) {
    assert_eq!(expected, status, "{context}: {body}");
}

fn assert_status_ok(body: &Value, context: &str) {
    let expected = fixture("calls.json", "status_ok_response");
    assert_shape(&expected, body, context);
    assert_no_extra_top_level_keys(&expected, body, context);
    assert_eq!(body, &expected, "{context}");
}

async fn call_action(
    app: &TestApp,
    token: &str,
    channel_mm_id: &str,
    action: &str,
) -> (StatusCode, Value) {
    let path = format!("{CALLS_BASE}/calls/{channel_mm_id}/{action}");
    http_json(app, token, Method::POST, &path, None).await
}

async fn call_http_ok(journey: &Journey, token: &str, action: &str) -> Value {
    let (status, body) = call_action(&journey.app, token, &journey.channel.mm_id, action).await;
    expect_status(status, StatusCode::OK, &body, action);
    body
}

async fn call_ok(journey: &Journey, token: &str, action: &str) -> Value {
    let body = call_http_ok(journey, token, action).await;
    assert_status_ok(&body, action);
    body
}

async fn call_state(journey: &Journey, token: &str, context: &str) -> (StatusCode, Value) {
    let path = format!("{CALLS_BASE}/calls/{}", journey.channel.mm_id);
    let (status, body) = get_json(&journey.app, token, &path).await;
    if status == StatusCode::OK {
        assert_shape(
            &fixture("calls.json", "call_state_response"),
            &body,
            context,
        );
    }
    (status, body)
}

async fn active_call_state(journey: &Journey, token: &str, context: &str) -> Value {
    let (status, state) = call_state(journey, token, context).await;
    expect_status(status, StatusCode::OK, &state, context);
    state
}

fn session_for_user<'a>(state: &'a Value, user_mm_id: &str) -> &'a Value {
    state["sessions"]
        .as_object()
        .unwrap_or_else(|| panic!("call state sessions object: {state}"))
        .values()
        .find(|session| session["user_id"] == user_mm_id)
        .unwrap_or_else(|| panic!("session for {user_mm_id} missing in {state}"))
}

fn participant_ids(state: &Value) -> Vec<String> {
    state["participants"]
        .as_array()
        .unwrap_or_else(|| panic!("participants array: {state}"))
        .iter()
        .map(|value| value.as_str().expect("participant id string").to_string())
        .collect()
}

/// Snapshot the calls section of the shared `server_config` row so the test can
/// prove config/TURN reads and call lifecycle actions do not mutate it.
async fn server_calls_config_snapshot(app: &TestApp) -> Option<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT COALESCE((plugins->'calls')::text, '') \
         FROM server_config WHERE id = 'default'",
    )
    .fetch_optional(&app.db_pool)
    .await
    .expect("read server_config calls section")
}

#[tokio::test]
async fn j8_call_lifecycle_membership_mute_and_turn_disabled_contract() {
    let journey = setup_journey("J8 Calls Lifecycle").await;
    let config_before = server_calls_config_snapshot(&journey.app).await;

    // Calls plugin config shape and TURN-disabled defaults. Reading config must
    // not write to the shared server_config row.
    let config_path = format!("{CALLS_BASE}/config");
    let (status, config) = get_json(&journey.app, &journey.token_a, &config_path).await;
    expect_status(status, StatusCode::OK, &config, "GET calls config");
    let config_fixture = fixture("calls.json", "config_response");
    assert_shape(&config_fixture, &config, "calls config");
    assert_no_extra_top_level_keys(&config_fixture, &config, "calls config");
    assert_eq!(config["NeedsTURNCredentials"], false);
    let ice_servers = config["ICEServersConfigs"]
        .as_array()
        .expect("ICEServersConfigs array");
    assert!(!ice_servers.is_empty(), "default STUN servers are listed");
    for (index, server) in ice_servers.iter().enumerate() {
        let object = server
            .as_object()
            .unwrap_or_else(|| panic!("calls config ICE server {index} is not an object"));
        for secret_field in ["username", "credential", "credentialType"] {
            assert!(
                !object.contains_key(secret_field),
                "calls config ICE server {index} leaked a forbidden secret field"
            );
        }
        assert!(
            server["urls"].is_array(),
            "calls config ICE server {index} urls missing"
        );
    }

    // TURN credentials are refused with a typed 400 and no credential material.
    let turn_path = format!("{CALLS_BASE}/turn-credentials");
    let (status, turn_error) = get_json(&journey.app, &journey.token_a, &turn_path).await;
    expect_status(
        status,
        StatusCode::BAD_REQUEST,
        &turn_error,
        "turn credentials",
    );
    let turn_fixture = fixture("calls.json", "turn_disabled_error");
    assert_shape(&turn_fixture, &turn_error, "turn disabled error");
    assert_no_extra_top_level_keys(&turn_fixture, &turn_error, "turn disabled error");
    assert_eq!(turn_error, turn_fixture);
    assert_eq!(
        turn_error["error"]["message"], "Bad request: TURN server is disabled",
        "TURN disabled message"
    );
    let turn_text = turn_error.to_string().to_lowercase();
    for leaked in ["credential", "username", "secret", "password"] {
        assert!(
            !turn_text.contains(leaked),
            "TURN disabled error leaked {leaked}: {turn_error}"
        );
    }
    let config_after_reads = server_calls_config_snapshot(&journey.app).await;
    assert_eq!(
        config_before, config_after_reads,
        "calls config and TURN reads must not mutate server_config"
    );

    // Outsiders (not channel members) cannot start or join a call.
    let forbidden_fixture = fixture("calls.json", "forbidden_error");
    for action in ["start", "join"] {
        let (status, body) = call_action(
            &journey.app,
            &journey.token_outsider,
            &journey.channel.mm_id,
            action,
        )
        .await;
        let context = format!("outsider {action}");
        expect_status(status, StatusCode::FORBIDDEN, &body, &context);
        assert_eq!(body, forbidden_fixture, "{context} membership guard");
    }

    // Start as A: owner/host fields are populated and the owner joins muted.
    let start_body = call_http_ok(&journey, &journey.token_a, "start").await;
    let start_fixture = fixture("calls.json", "start_call_response");
    assert_shape(&start_fixture, &start_body, "start call");
    assert_no_extra_top_level_keys(&start_fixture, &start_body, "start call");
    assert_eq!(start_body["channel_id"], journey.channel.mm_id);
    let channel_raw = start_body["channel_id_raw"]
        .as_str()
        .expect("channel_id_raw string")
        .to_string();
    Uuid::parse_str(&channel_raw).expect("channel_id_raw is a raw UUID");
    assert_eq!(start_body["owner_id"], journey.user_a.mm_id);
    assert_eq!(start_body["owner_id_raw"], journey.user_a.id.to_string());
    assert_eq!(start_body["host_id"], journey.user_a.mm_id);
    assert_eq!(start_body["host_id_raw"], journey.user_a.id.to_string());
    assert!(start_body["start_at"].as_i64().unwrap_or_default() > 0);
    let call_id = start_body["id"]
        .as_str()
        .expect("start call id")
        .to_string();
    let call_id_raw = start_body["id_raw"]
        .as_str()
        .expect("start call id_raw")
        .to_string();
    Uuid::parse_str(&call_id_raw).expect("call id_raw is a raw UUID");

    // B joins the active call and shows up in call state/sessions.
    call_ok(&journey, &journey.token_b, "join").await;
    let state = active_call_state(&journey, &journey.token_a, "state after join").await;
    assert_eq!(state["id"], call_id);
    assert_eq!(state["id_raw"], call_id_raw);
    assert_eq!(state["channel_id"], journey.channel.mm_id);
    assert_eq!(state["channel_id_raw"], channel_raw);
    assert_eq!(state["owner_id"], journey.user_a.mm_id);
    assert_eq!(state["host_id"], journey.user_a.mm_id);
    let participants = participant_ids(&state);
    assert!(
        participants.contains(&journey.user_a.mm_id),
        "A participant"
    );
    assert!(
        participants.contains(&journey.user_b.mm_id),
        "B participant"
    );
    let session_fixture = fixture("calls.json", "call_session_response");
    let session_a = session_for_user(&state, &journey.user_a.mm_id);
    assert_shape(&session_fixture, session_a, "owner session");
    assert_eq!(session_a["user_id_raw"], journey.user_a.id.to_string());
    assert_eq!(session_a["unmuted"], false, "owner starts muted");
    let session_b = session_for_user(&state, &journey.user_b.mm_id);
    assert_shape(&session_fixture, session_b, "joined session");
    assert_eq!(session_b["user_id_raw"], journey.user_b.id.to_string());
    assert_eq!(session_b["unmuted"], false, "joiner starts muted");

    // Mute/unmute round-trip reflected in call state.
    call_ok(&journey, &journey.token_b, "mute").await;
    let state = active_call_state(&journey, &journey.token_a, "state after mute").await;
    assert_eq!(
        session_for_user(&state, &journey.user_b.mm_id)["unmuted"],
        false
    );
    call_ok(&journey, &journey.token_b, "unmute").await;
    let state = active_call_state(&journey, &journey.token_a, "state after unmute").await;
    assert_eq!(
        session_for_user(&state, &journey.user_b.mm_id)["unmuted"],
        true
    );

    // Leave removes B from participants while the call remains active for A.
    call_ok(&journey, &journey.token_b, "leave").await;
    let state = active_call_state(&journey, &journey.token_a, "state after leave").await;
    assert_eq!(participant_ids(&state), vec![journey.user_a.mm_id.clone()]);
    assert!(
        state["sessions"]
            .as_object()
            .expect("sessions object")
            .values()
            .all(|session| session["user_id"] != journey.user_b.mm_id),
        "left participant session is removed"
    );

    // Host ends the call; call state then reports the documented 404 envelope.
    call_ok(&journey, &journey.token_a, "end").await;
    let (status, idle_state) =
        call_state(&journey, &journey.token_a, "GET call state after end").await;
    expect_status(
        status,
        StatusCode::NOT_FOUND,
        &idle_state,
        "GET call state after end",
    );
    assert_eq!(idle_state, fixture("calls.json", "no_active_call_error"));

    let config_after_lifecycle = server_calls_config_snapshot(&journey.app).await;
    assert_eq!(
        config_before, config_after_lifecycle,
        "call lifecycle must not mutate server_config"
    );
}

#[tokio::test]
async fn j8_calls_signaling_event_and_ringing_contract() {
    let journey = setup_journey("J8 Calls Signaling").await;
    let mut ws_a = connect_ws(&journey.app, &journey.token_a, None, None).await;
    let mut ws_b = connect_ws(&journey.app, &journey.token_b, None, None).await;
    for (label, ws) in [("A", &mut ws_a), ("B", &mut ws_b)] {
        let hello = ws.wait_event("hello", Duration::from_secs(5)).await;
        assert_eq!(hello["event"], "hello", "hello envelope for {label}");
        assert!(
            hello["data"]["connection_id"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "hello connection_id for {label}: {hello}"
        );
    }
    // Both users are channel members, so the v4 socket setup subscribes them to
    // the journey channel before call events are broadcast.

    // Starting a call broadcasts call_start/ringing to other channel members and
    // sends the starter a ready calls_signal over their user-targeted WS.
    let start_body = call_http_ok(&journey, &journey.token_a, "start").await;
    let start_fixture = fixture("calls.json", "start_call_response");
    assert_shape(&start_fixture, &start_body, "start call for WS");
    let call_id = start_body["id"].clone();
    let call_id_raw = start_body["id_raw"].clone();
    let channel_raw = start_body["channel_id_raw"].clone();

    let signal_envelope = ws_a
        .wait_event(
            "custom_com.mattermost.calls_signal",
            Duration::from_secs(10),
        )
        .await;
    assert_eq!(
        signal_envelope["event"],
        "custom_com.mattermost.calls_signal"
    );
    let signal = &signal_envelope["data"];
    let signal_fixture = fixture("calls.json", "signal_payload");
    assert_shape(&signal_fixture, signal, "calls_signal data");
    assert_no_extra_top_level_keys(&signal_fixture, signal, "calls_signal data");
    assert_eq!(signal["channel_id"], journey.channel.mm_id);
    assert_eq!(signal["channel_id_raw"], channel_raw);
    assert_eq!(signal["user_id"], journey.user_a.mm_id);
    assert_eq!(signal["user_id_raw"], journey.user_a.id.to_string());
    let conn_id = signal["connID"].as_str().expect("calls_signal connID");
    assert!(!conn_id.is_empty(), "connID must be non-empty");
    let conn_uuid = Uuid::parse_str(conn_id).expect("connID is a raw UUID");
    assert_eq!(signal["conn_id"], conn_id);
    let session_id = signal["session_id"]
        .as_str()
        .expect("calls_signal session_id");
    assert_eq!(session_id, conn_id);
    assert_eq!(
        Uuid::parse_str(session_id).expect("session UUID"),
        conn_uuid
    );
    assert_eq!(signal["session_id_raw"], session_id);
    assert_eq!(signal["signal"]["type"], "connection-state");
    assert_eq!(signal["signal"]["state"], "ready");
    let serialized = signal["data"]
        .as_str()
        .expect("calls_signal data must be stringified JSON");
    let parsed_signal: Value =
        serde_json::from_str(serialized).expect("calls_signal data parses as JSON");
    assert_eq!(parsed_signal, signal["signal"]);
    assert_eq!(parsed_signal["type"], "connection-state");
    assert_eq!(parsed_signal["state"], "ready");

    let ringing_envelope = ws_b
        .wait_event(
            "custom_com.mattermost.calls_ringing",
            Duration::from_secs(10),
        )
        .await;
    assert_eq!(
        ringing_envelope["event"],
        "custom_com.mattermost.calls_ringing"
    );
    let ringing = &ringing_envelope["data"];
    let ringing_fixture = fixture("calls.json", "ringing_payload");
    assert_shape(&ringing_fixture, ringing, "calls_ringing data");
    assert_no_extra_top_level_keys(&ringing_fixture, ringing, "calls_ringing data");
    assert_eq!(ringing["channelID"], journey.channel.mm_id);
    assert_eq!(ringing["channel_id"], journey.channel.mm_id);
    assert_eq!(ringing["channel_id_raw"], channel_raw);
    assert_eq!(ringing["call_id"], call_id);
    assert_eq!(ringing["call_id_raw"], call_id_raw);
    assert_eq!(ringing["sender_id"], journey.user_a.mm_id);
    assert_eq!(ringing["sender_id_raw"], journey.user_a.id.to_string());
    assert_eq!(ringing["username"], journey.user_a.username);
    assert!(
        ringing["display_name"]
            .as_str()
            .is_some_and(|value| !value.is_empty()),
        "ringing display_name should be populated: {ringing}"
    );

    // Clean up the active call and close both sockets.
    call_ok(&journey, &journey.token_a, "end").await;
    ws_a.close().await;
    ws_b.close().await;
}
