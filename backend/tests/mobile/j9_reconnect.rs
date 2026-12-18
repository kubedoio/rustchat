//! J9 websocket reconnect: sequence-number replay, snapshot refresh and
//! resync-required recovery against the real backend.

use std::time::Duration;

use reqwest::StatusCode;
use rustchat::mattermost_compat::id::parse_mm_or_uuid;
use serde_json::{json, Value};

use crate::harness::{assert_shape, create_post, fixture};
use crate::support::{
    connect_ws, get_json, post_json, setup_journey, wait_user_offline, Journey, WsClient,
};

const TIMEOUT: Duration = Duration::from_secs(10);

fn envelope_seq(envelope: &Value, context: &str) -> i64 {
    envelope["seq"]
        .as_i64()
        .unwrap_or_else(|| panic!("{context}: expected numeric seq in {envelope}"))
}

fn posted_post_id(envelope: &Value) -> String {
    assert_eq!(envelope["event"], "posted", "expected posted envelope");
    let raw = envelope["data"]["post"]
        .as_str()
        .unwrap_or_else(|| panic!("posted envelope embeds post JSON string: {envelope}"));
    let post: Value = serde_json::from_str(raw).expect("embedded post is valid JSON");
    post["id"]
        .as_str()
        .unwrap_or_else(|| panic!("embedded post has id: {post}"))
        .to_string()
}

fn channel_uuid(journey: &Journey) -> String {
    parse_mm_or_uuid(&journey.channel.mm_id)
        .unwrap_or_else(|| panic!("journey channel id decodes: {}", journey.channel.mm_id))
        .to_string()
}

async fn receive_unread_update(
    ws: &mut WsClient,
    expected_seq: i64,
    channel_uuid: &str,
    expected_count: i64,
) -> Value {
    let envelope = ws.next_envelope(TIMEOUT).await;
    assert_eq!(
        envelope["event"], "unread_counts_updated",
        "expected sequenced unread update: {envelope}"
    );
    assert_eq!(
        envelope_seq(&envelope, "unread_counts_updated"),
        expected_seq,
        "unread updates share the reliable sequence stream: {envelope}"
    );
    assert_eq!(
        envelope["data"]["channel_id"], channel_uuid,
        "unread update targets the journey channel: {envelope}"
    );
    assert_eq!(
        envelope["data"]["unread_count"], expected_count,
        "unread update reports the incremented count: {envelope}"
    );
    envelope
}

fn assert_hello(envelope: &Value, connection_id: &str, expected_seq: i64) {
    assert_eq!(envelope["event"], "hello");
    assert_shape(&fixture("reconnect.json", "hello"), envelope, "hello");
    assert_eq!(envelope["data"]["connection_id"], connection_id);
    assert_eq!(envelope_seq(envelope, "hello"), expected_seq);
}

fn assert_initial_load_snapshot(
    envelope: &Value,
    expected_seq: i64,
    channel_id: &str,
    user_id: &str,
) {
    assert_eq!(envelope["event"], "initial_load");
    assert_shape(
        &fixture("reconnect.json", "initial_load"),
        envelope,
        "initial_load",
    );
    assert_eq!(
        envelope_seq(envelope, "initial_load"),
        expected_seq,
        "snapshot seq follows the resumed/replayed stream"
    );
    let channels = envelope["data"]["channels"]
        .as_array()
        .expect("snapshot channels array");
    assert!(
        channels.iter().any(|channel| channel["id"] == channel_id),
        "snapshot includes the journey channel: {envelope}"
    );
    let server_time = envelope["data"]["server_time"]
        .as_i64()
        .expect("snapshot server_time is numeric");
    assert!(server_time > 0, "snapshot server_time is a timestamp");
    assert_eq!(
        envelope["broadcast"]["user_id"], user_id,
        "initial_load broadcast targets the reconnecting user"
    );
    for field in ["channel_members", "channel_unreads", "statuses"] {
        assert!(
            envelope["data"][field].is_array(),
            "snapshot has {field} array"
        );
    }
}

async fn receive_status_change(ws: &mut WsClient) -> Value {
    let envelope = ws.wait_event("status_change", TIMEOUT).await;
    assert!(
        envelope_seq(&envelope, "status_change") > 0,
        "presence events are sequenced on the reliable stream: {envelope}"
    );
    envelope
}

async fn fetch_channel_history(journey: &Journey) -> Value {
    let path = format!("/api/v4/channels/{}/posts", journey.channel.mm_id);
    let (status, body) = get_json(&journey.app, &journey.token_a, &path).await;
    assert_eq!(StatusCode::OK, status, "GET {path}: {body}");
    body
}

fn assert_history_has_exactly(history: &Value, expected_ids: &[&str]) {
    let order = history["order"]
        .as_array()
        .unwrap_or_else(|| panic!("post list order array: {history}"));
    let mut actual_ids: Vec<String> = order
        .iter()
        .map(|value| value.as_str().expect("order id string").to_string())
        .collect();
    let mut expected: Vec<String> = expected_ids.iter().map(|id| id.to_string()).collect();
    actual_ids.sort();
    expected.sort();
    assert_eq!(
        actual_ids, expected,
        "history must contain each expected post exactly once: {history}"
    );
    let posts = history["posts"]
        .as_object()
        .unwrap_or_else(|| panic!("post list posts map: {history}"));
    for id in expected_ids {
        assert!(
            posts.contains_key(*id),
            "history posts map contains {id}: {history}"
        );
    }
}

async fn mark_channel_viewed(journey: &Journey) {
    let body = json!({
        "channel_id": journey.channel.mm_id,
        "prev_channel_id": "",
    });
    let (status, response) = post_json(
        &journey.app,
        &journey.token_a,
        "/api/v4/channels/members/me/view",
        &body,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "view channel: {response}");
}

async fn channel_unread(journey: &Journey) -> Value {
    let path = format!("/api/v4/channels/{}/unread", journey.channel.mm_id);
    let (status, body) = get_json(&journey.app, &journey.token_a, &path).await;
    assert_eq!(StatusCode::OK, status, "GET {path}: {body}");
    body
}

#[tokio::test]
async fn j9_reconnect_with_sequence_number_replays_missed_events_once() {
    let journey = setup_journey("j9 replay").await;
    let mut ws_a = connect_ws(&journey.app, &journey.token_a, None, None).await;
    let hello = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(hello["event"], "hello");
    assert_shape(&fixture("reconnect.json", "hello"), &hello, "hello");
    assert_eq!(
        envelope_seq(&hello, "hello"),
        0,
        "a fresh stream starts at seq 0"
    );
    let connection_id = hello["data"]["connection_id"]
        .as_str()
        .expect("hello data.connection_id")
        .to_string();
    let channel_uuid = channel_uuid(&journey);

    // The online presence broadcast reaches the user themselves and is the
    // first sequenced event on the stream.
    let presence = receive_status_change(&mut ws_a).await;
    assert_eq!(envelope_seq(&presence, "presence"), 1);

    let p1 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "replay p1",
    )
    .await;
    let p1_id = p1["id"].as_str().expect("p1 id").to_string();
    let p1_event = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(posted_post_id(&p1_event), p1_id);
    assert_eq!(envelope_seq(&p1_event, "p1"), 2);
    let _p1_unread = receive_unread_update(
        &mut ws_a,
        envelope_seq(&p1_event, "p1") + 1,
        &channel_uuid,
        1,
    )
    .await;

    let p2 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "replay p2",
    )
    .await;
    let p2_id = p2["id"].as_str().expect("p2 id").to_string();
    let p2_event = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(posted_post_id(&p2_event), p2_id);
    assert_eq!(
        envelope_seq(&p2_event, "p2"),
        envelope_seq(&_p1_unread, "p1 unread") + 1,
        "posted events and unread updates advance the reliable sequence contiguously"
    );
    let _p2_unread = receive_unread_update(
        &mut ws_a,
        envelope_seq(&p2_event, "p2") + 1,
        &channel_uuid,
        2,
    )
    .await;

    let last_seen_before_close = envelope_seq(&p1_event, "p1");
    ws_a.close().await;
    wait_user_offline(&journey.app, &journey.user_a, &journey.token_a).await;

    // Resume from p1: every event after p1 (the p1 unread update, p2, and the
    // p2 unread update) was buffered on this connection while A was still
    // attached, so it must be replayed exactly once and in order.
    let mut ws_b = connect_ws(
        &journey.app,
        &journey.token_a,
        Some(&connection_id),
        Some(last_seen_before_close),
    )
    .await;
    let resumed_hello = ws_b.next_envelope(TIMEOUT).await;
    assert_hello(&resumed_hello, &connection_id, last_seen_before_close);

    let replayed_p1_unread = receive_unread_update(
        &mut ws_b,
        envelope_seq(&p1_event, "p1") + 1,
        &channel_uuid,
        1,
    )
    .await;
    let replay = ws_b.next_envelope(TIMEOUT).await;
    assert_eq!(replay["event"], "posted");
    assert_eq!(posted_post_id(&replay), p2_id);
    assert_eq!(
        envelope_seq(&replay, "replayed p2"),
        envelope_seq(&replayed_p1_unread, "replayed p1 unread") + 1
    );
    assert_eq!(
        envelope_seq(&replay, "replayed p2"),
        envelope_seq(&p2_event, "p2")
    );
    let replayed_p2_unread = receive_unread_update(
        &mut ws_b,
        envelope_seq(&replay, "replayed p2") + 1,
        &channel_uuid,
        2,
    )
    .await;

    let snapshot = ws_b.next_envelope(TIMEOUT).await;
    let snapshot_seq = envelope_seq(&replayed_p2_unread, "replayed p2 unread") + 1;
    assert_initial_load_snapshot(
        &snapshot,
        snapshot_seq,
        &journey.channel.mm_id,
        &journey.user_a.mm_id,
    );

    // Presence broadcast on the resumed socket follows the snapshot.
    let resumed_presence = receive_status_change(&mut ws_b).await;
    assert_eq!(
        envelope_seq(&resumed_presence, "resumed presence"),
        snapshot_seq + 1
    );

    let p3 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "replay p3",
    )
    .await;
    let p3_id = p3["id"].as_str().expect("p3 id").to_string();
    let p3_event = ws_b.next_envelope(TIMEOUT).await;
    assert_eq!(posted_post_id(&p3_event), p3_id);
    assert_eq!(
        envelope_seq(&p3_event, "p3"),
        envelope_seq(&resumed_presence, "resumed presence") + 1
    );

    let history = fetch_channel_history(&journey).await;
    assert_history_has_exactly(&history, &[&p1_id, &p2_id, &p3_id]);
    ws_b.close().await;
}

#[tokio::test]
async fn j9_reconnect_snapshot_refreshes_offline_gap_and_continues() {
    let journey = setup_journey("j9 snapshot").await;
    let mut ws_a = connect_ws(&journey.app, &journey.token_a, None, None).await;
    let hello = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(hello["event"], "hello");
    assert_shape(&fixture("reconnect.json", "hello"), &hello, "hello");
    assert_eq!(envelope_seq(&hello, "hello"), 0);
    let connection_id = hello["data"]["connection_id"]
        .as_str()
        .expect("hello data.connection_id")
        .to_string();

    let _presence = receive_status_change(&mut ws_a).await;

    let p1 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "offline p1",
    )
    .await;
    let p1_id = p1["id"].as_str().expect("p1 id").to_string();
    let p1_event = ws_a.wait_event("posted", TIMEOUT).await;
    assert_eq!(posted_post_id(&p1_event), p1_id);

    // Read p1 over REST and advance the read position so the channel is clean
    // before A disconnects.
    let post_path = format!("/api/v4/posts/{p1_id}");
    let (post_status, post_body) = get_json(&journey.app, &journey.token_a, &post_path).await;
    assert_eq!(StatusCode::OK, post_status, "GET {post_path}: {post_body}");
    assert_eq!(post_body["id"], p1_id);
    mark_channel_viewed(&journey).await;
    let viewed = ws_a.wait_event("channel_viewed", TIMEOUT).await;
    assert_eq!(viewed["data"]["channel_id"], journey.channel.mm_id);
    let last_seen = envelope_seq(&viewed, "channel_viewed");
    assert_eq!(
        channel_unread(&journey).await["msg_count"],
        0,
        "view clears unread before disconnect"
    );

    ws_a.close().await;
    wait_user_offline(&journey.app, &journey.user_a, &journey.token_a).await;

    // Current server replay does not buffer events generated while the
    // client is disconnected. p2 is never queued onto A's old stream; mobile
    // recovery uses the reconnect initial_load unread snapshot plus a REST
    // snapshot fetch of channel history rather than server-side offline replay.
    let p2 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "offline p2",
    )
    .await;
    let p2_id = p2["id"].as_str().expect("p2 id").to_string();

    let mut ws_b = connect_ws(
        &journey.app,
        &journey.token_a,
        Some(&connection_id),
        Some(last_seen),
    )
    .await;
    let resumed_hello = ws_b.next_envelope(TIMEOUT).await;
    assert_hello(&resumed_hello, &connection_id, last_seen);

    let snapshot = ws_b.next_envelope(TIMEOUT).await;
    let snapshot_seq = last_seen + 1;
    assert_initial_load_snapshot(
        &snapshot,
        snapshot_seq,
        &journey.channel.mm_id,
        &journey.user_a.mm_id,
    );
    let unreads = snapshot["data"]["channel_unreads"]
        .as_array()
        .expect("channel_unreads array");
    let unread = unreads
        .iter()
        .find(|entry| entry["channel_id"] == journey.channel.mm_id)
        .unwrap_or_else(|| panic!("snapshot unread for journey channel: {snapshot}"));
    assert_eq!(unread["msg_count"], 1, "one offline post is unread");
    assert_eq!(unread["msg_count_root"], 1);
    assert_eq!(unread["mention_count"], 0);

    // Mobile recovery step: refresh the channel history snapshot over REST.
    let history_snapshot = fetch_channel_history(&journey).await;
    assert_history_has_exactly(&history_snapshot, &[&p1_id, &p2_id]);

    let resumed_presence = receive_status_change(&mut ws_b).await;
    assert_eq!(
        envelope_seq(&resumed_presence, "resumed presence"),
        snapshot_seq + 1
    );

    let p3 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "offline p3",
    )
    .await;
    let p3_id = p3["id"].as_str().expect("p3 id").to_string();
    let p3_event = ws_b.wait_event("posted", TIMEOUT).await;
    assert_eq!(posted_post_id(&p3_event), p3_id);
    assert_eq!(
        envelope_seq(&p3_event, "p3"),
        envelope_seq(&resumed_presence, "resumed presence") + 1
    );

    let final_history = fetch_channel_history(&journey).await;
    assert_history_has_exactly(&final_history, &[&p1_id, &p2_id, &p3_id]);
    ws_b.close().await;
}

#[tokio::test]
async fn j9_resync_required_for_unservable_sequence_emits_fresh_stream_and_snapshot() {
    let journey = setup_journey("j9 resync").await;
    let mut ws_a = connect_ws(&journey.app, &journey.token_a, None, None).await;
    let hello = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(hello["event"], "hello");
    assert_shape(&fixture("reconnect.json", "hello"), &hello, "hello");
    assert_eq!(envelope_seq(&hello, "hello"), 0);
    let old_connection_id = hello["data"]["connection_id"]
        .as_str()
        .expect("hello data.connection_id")
        .to_string();
    let channel_uuid = channel_uuid(&journey);

    let presence = receive_status_change(&mut ws_a).await;
    assert_eq!(envelope_seq(&presence, "presence"), 1);

    let p1 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "resync p1",
    )
    .await;
    let p1_id = p1["id"].as_str().expect("p1 id").to_string();
    let p1_event = ws_a.next_envelope(TIMEOUT).await;
    assert_eq!(posted_post_id(&p1_event), p1_id);
    assert_eq!(envelope_seq(&p1_event, "p1"), 2);
    let p1_unread = receive_unread_update(
        &mut ws_a,
        envelope_seq(&p1_event, "p1") + 1,
        &channel_uuid,
        1,
    )
    .await;
    let last_seq = envelope_seq(&p1_unread, "p1 unread");
    assert_eq!(last_seq, 3);

    let post_path = format!("/api/v4/posts/{p1_id}");
    let (post_status, post_body) = get_json(&journey.app, &journey.token_a, &post_path).await;
    assert_eq!(StatusCode::OK, post_status, "GET {post_path}: {post_body}");
    assert_eq!(post_body["message"], "resync p1");

    ws_a.close().await;
    wait_user_offline(&journey.app, &journey.user_a, &journey.token_a).await;

    // A sequence the server never assigned cannot be replayed: the old stream
    // is replaced by a fresh stream announced by resync_required before hello.
    let mut ws_b = connect_ws(
        &journey.app,
        &journey.token_a,
        Some(&old_connection_id),
        Some(9999),
    )
    .await;
    let resync = ws_b.next_envelope(TIMEOUT).await;
    assert_eq!(resync["event"], "resync_required");
    assert_shape(
        &fixture("reconnect.json", "resync_required"),
        &resync,
        "resync_required",
    );
    assert!(
        resync.get("seq").is_none(),
        "resync_required is emitted before the sequenced stream: {resync}"
    );
    assert_eq!(resync["data"]["reason"], "replay_window_exceeded");
    assert_eq!(resync["data"]["last_seq"], last_seq);
    let new_connection_id = resync["data"]["connection_id"]
        .as_str()
        .expect("resync connection_id")
        .to_string();
    assert_ne!(new_connection_id, old_connection_id);
    assert!(resync["data"]["last_seq"].is_i64());

    let fresh_hello = ws_b.next_envelope(TIMEOUT).await;
    assert_hello(&fresh_hello, &new_connection_id, 0);

    let snapshot = ws_b.next_envelope(TIMEOUT).await;
    assert_initial_load_snapshot(&snapshot, 1, &journey.channel.mm_id, &journey.user_a.mm_id);

    let history_snapshot = fetch_channel_history(&journey).await;
    assert_history_has_exactly(&history_snapshot, &[&p1_id]);

    let resumed_presence = receive_status_change(&mut ws_b).await;
    assert_eq!(
        envelope_seq(&resumed_presence, "resumed presence"),
        2,
        "the fresh stream continues after the seq-1 snapshot"
    );

    let p2 = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        "resync p2",
    )
    .await;
    let p2_id = p2["id"].as_str().expect("p2 id").to_string();
    let p2_event = ws_b.wait_event("posted", TIMEOUT).await;
    assert_eq!(posted_post_id(&p2_event), p2_id);
    assert_eq!(
        envelope_seq(&p2_event, "p2"),
        envelope_seq(&resumed_presence, "resumed presence") + 1,
        "live post on the fresh stream follows contiguously with no silent gap"
    );

    let final_history = fetch_channel_history(&journey).await;
    assert_history_has_exactly(&final_history, &[&p1_id, &p2_id]);
    ws_b.close().await;
}
