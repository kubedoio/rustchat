//! J3 posts: backwards paging, live posts, mark viewed, and idempotent
//! pending sends.

use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{add_channel_member, assert_shape, filled, fixture, TestApp};
use crate::support::{connect_ws, get_json, post_json, setup_journey, Journey, WsClient};

fn expect_status(status: StatusCode, expected: StatusCode, body: &Value, context: &str) {
    assert_eq!(expected, status, "{context}: {body}");
}

fn expect_post(body: &Value, context: &str) -> String {
    assert_shape(&fixture("posts.json", "post_response"), body, context);
    let id = body["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: missing id: {body}"));
    assert!(!id.is_empty(), "{context}: post id must be nonempty");
    id.to_string()
}

fn assert_post_list_shape(body: &Value, context: &str) {
    assert_shape(&fixture("posts.json", "post_list_response"), body, context);
    let post_fixture = fixture("posts.json", "post_response");
    let order = body["order"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: order: {body}"));
    let posts = body["posts"]
        .as_object()
        .unwrap_or_else(|| panic!("{context}: posts: {body}"));
    assert_eq!(
        posts.len(),
        order.len(),
        "{context}: posts map/order mismatch"
    );
    for (index, id) in order.iter().enumerate() {
        let id = id
            .as_str()
            .unwrap_or_else(|| panic!("{context}: order[{index}]: {body}"));
        let post = posts
            .get(id)
            .unwrap_or_else(|| panic!("{context}: missing {id} in posts"));
        assert_shape(&post_fixture, post, &format!("{context}.posts[{index}]"));
    }
    assert!(
        posts
            .keys()
            .all(|id| order.iter().any(|item| item.as_str() == Some(id))),
        "{context}: extra posts map keys"
    );
}

fn order_ids(body: &Value) -> Vec<String> {
    body["order"]
        .as_array()
        .expect("post list order array")
        .iter()
        .map(|id| id.as_str().expect("order id").to_string())
        .collect()
}

fn message_count(body: &Value, message: &str) -> usize {
    body["posts"]
        .as_object()
        .expect("posts map")
        .values()
        .filter(|post| post["message"] == message)
        .count()
}

fn assert_disjoint(ids: &[String], other: &[String], context: &str) {
    for id in ids {
        assert!(!other.contains(id), "{context}: overlapping id {id}");
    }
}

async fn fetch_posts(journey: &Journey, token: &str, query: &str) -> Value {
    let path = format!("/api/v4/channels/{}/posts?{query}", journey.channel.mm_id);
    let (status, body) = get_json(&journey.app, token, &path).await;
    expect_status(status, StatusCode::OK, &body, &format!("GET {path}"));
    assert_post_list_shape(&body, &path);
    body
}

async fn fetch_page(journey: &Journey, cursor: Option<&str>) -> Value {
    let query = match cursor {
        Some(cursor) => format!("before={cursor}&per_page=2"),
        None => "per_page=2".to_string(),
    };
    fetch_posts(journey, &journey.token_a, &query).await
}

async fn history_count(journey: &Journey, message: &str) -> usize {
    let history = fetch_posts(journey, &journey.token_a, "per_page=200").await;
    message_count(&history, message)
}

async fn send_post(
    journey: &Journey,
    token: &str,
    message: &str,
    id: Option<(&str, &str)>,
) -> (StatusCode, Value) {
    let mut payload = json!({"channel_id": journey.channel.mm_id, "message": message});
    if let Some((field, value)) = id {
        payload[field] = Value::String(value.to_string());
    }
    post_json(&journey.app, token, "/api/v4/posts", &payload).await
}

async fn connect_with_hello(app: &TestApp, token: &str, context: &str) -> (WsClient, Value) {
    let mut ws = connect_ws(app, token, None, None).await;
    let hello = ws.next_envelope(Duration::from_secs(5)).await;
    assert_eq!(
        hello["event"], "hello",
        "{context}: expected hello: {hello}"
    );
    assert_eq!(hello["seq"].as_i64(), Some(0), "{context}: hello seq");
    let connection_id = hello["data"]["connection_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: hello connection_id: {hello}"));
    assert!(!connection_id.is_empty(), "{context}: empty connection_id");
    (ws, hello)
}

fn posted_event_post(envelope: &Value, context: &str) -> Value {
    assert_eq!(
        envelope["event"], "posted",
        "{context}: expected posted: {envelope}"
    );
    let raw = envelope["data"]["post"]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: data.post string: {envelope}"));
    serde_json::from_str(raw)
        .unwrap_or_else(|err| panic!("{context}: invalid data.post ({err}): {raw}"))
}

async fn expect_posted_for(
    ws: &mut WsClient,
    expected_id: &str,
    expected_message: &str,
    context: &str,
) {
    let envelope = ws.wait_event("posted", Duration::from_secs(10)).await;
    let post = posted_event_post(&envelope, context);
    assert_eq!(post["id"], expected_id, "{context}: posted id");
    assert_eq!(
        post["message"], expected_message,
        "{context}: posted message"
    );
}

async fn send_and_retry_idempotently(
    ws: &mut WsClient,
    journey: &Journey,
    field: &str,
    raw_id: &str,
    trimmed_id: &str,
    message: &str,
    context: &str,
) {
    let (status, first) =
        send_post(journey, &journey.token_a, message, Some((field, raw_id))).await;
    expect_status(
        status,
        StatusCode::OK,
        &first,
        &format!("{context} initial"),
    );
    let id = expect_post(&first, &format!("{context} initial"));
    assert_eq!(
        first["pending_post_id"], trimmed_id,
        "{context}: trimmed pending id"
    );
    expect_posted_for(ws, &id, message, &format!("{context} initial posted")).await;

    let (status, retry) =
        send_post(journey, &journey.token_a, message, Some((field, raw_id))).await;
    expect_status(status, StatusCode::OK, &retry, &format!("{context} retry"));
    assert_post_response(&retry, &format!("{context} retry"));
    assert_eq!(retry["id"], id.as_str(), "{context}: same id on retry");
    assert_eq!(
        retry["pending_post_id"], trimmed_id,
        "{context}: retry trimmed id"
    );
    assert_eq!(
        history_count(journey, message).await,
        1,
        "{context}: one stored post"
    );
}

// WsClient has no non-panicking absence helper, so post a sentinel after the
// retry and verify the next posted event is the sentinel: a duplicated retry
// event would be queued ahead of it.
async fn assert_retry_emits_no_posted(ws: &mut WsClient, journey: &Journey, label: &str) {
    let message = format!("j3 {label} sentinel {}", Uuid::new_v4().simple());
    let (status, sentinel) = send_post(journey, &journey.token_a, &message, None).await;
    expect_status(
        status,
        StatusCode::OK,
        &sentinel,
        &format!("{label} sentinel"),
    );
    let id = expect_post(&sentinel, &format!("{label} sentinel"));
    let context = format!("{label} retry must not emit duplicate posted");
    expect_posted_for(ws, &id, &message, &context).await;
}

fn assert_post_response(body: &Value, context: &str) {
    assert_shape(&fixture("posts.json", "post_response"), body, context);
}

#[tokio::test]
async fn j3_read_page_backwards_live_post_and_mark_viewed() {
    let journey = setup_journey("J3 Read Page").await;
    let channel_id = journey.channel.mm_id.as_str();

    let mut seeded_ids = Vec::new();
    for index in 0..4 {
        let message = format!("j3 seed {index} {}", Uuid::new_v4().simple());
        let (status, body) = send_post(&journey, &journey.token_b, &message, None).await;
        expect_status(status, StatusCode::OK, &body, &format!("seed {index}"));
        seeded_ids.push(expect_post(&body, &format!("seed {index}")));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let (mut ws_a, hello) = connect_with_hello(&journey.app, &journey.token_a, "J3 read").await;
    let hello_seq = hello["seq"].as_i64().expect("hello seq numeric");
    tokio::time::sleep(Duration::from_millis(15)).await;

    let live_message = format!("j3 live {}", Uuid::new_v4().simple());
    let (status, live_body) = send_post(&journey, &journey.token_b, &live_message, None).await;
    expect_status(status, StatusCode::OK, &live_body, "live post");
    let live_id = expect_post(&live_body, "live post");

    let posted = ws_a.wait_event("posted", Duration::from_secs(10)).await;
    let posted_seq = posted["seq"]
        .as_i64()
        .unwrap_or_else(|| panic!("posted seq numeric: {posted}"));
    assert!(
        posted_seq > hello_seq,
        "posted seq {posted_seq} <= {hello_seq}"
    );
    let posted_post = posted_event_post(&posted, "live posted");
    assert_post_response(&posted_post, "live posted post");
    assert_eq!(posted_post["id"], live_id.as_str());
    assert_eq!(posted_post["channel_id"], channel_id);
    assert_eq!(posted_post["message"], live_message.as_str());
    assert_eq!(
        posted["data"]["sender_name"],
        journey.user_b.username.as_str()
    );

    let page1 = fetch_page(&journey, None).await;
    let page1_ids = order_ids(&page1);
    assert_eq!(page1_ids.len(), 2, "newest page must have two posts");
    assert!(
        page1_ids.contains(&live_id),
        "newest page missing live post"
    );
    assert_eq!(page1["next_post_id"], "", "standard page next cursor");
    assert_eq!(page1["prev_post_id"], "", "standard page prev cursor");

    let cursor1 = page1_ids.last().expect("page1 cursor").clone();
    let page2 = fetch_page(&journey, Some(&cursor1)).await;
    let page2_ids = order_ids(&page2);
    assert_eq!(page2_ids.len(), 2, "second page must have two posts");
    assert_disjoint(&page2_ids, &page1_ids, "second page");
    for id in &page2_ids {
        assert!(seeded_ids.contains(id), "second page seeded id: {id}");
    }
    assert_eq!(
        page2["prev_post_id"], page2_ids[1],
        "before page prev cursor"
    );
    assert_eq!(page2["next_post_id"], "", "before page next cursor");
    let mut seen_ids = page1_ids.clone();
    seen_ids.extend(page2_ids.iter().cloned());

    let cursor2 = page2["prev_post_id"]
        .as_str()
        .expect("page2 cursor")
        .to_string();
    let page3 = fetch_page(&journey, Some(&cursor2)).await;
    let page3_ids = order_ids(&page3);
    assert_eq!(page3_ids.len(), 1, "oldest page must have one post");
    assert_disjoint(&page3_ids, &seen_ids, "oldest page");
    assert_eq!(page3["prev_post_id"], page3_ids[0], "oldest page cursor");
    assert_eq!(page3["next_post_id"], "", "oldest page next cursor");
    seen_ids.extend(page3_ids.iter().cloned());
    let mut expected_ids = seeded_ids;
    expected_ids.push(live_id);
    expected_ids.sort();
    seen_ids.sort();
    assert_eq!(seen_ids, expected_ids, "pages cover every post once");

    let cursor3 = page3["prev_post_id"].as_str().expect("page3 cursor");
    let page4 = fetch_page(&journey, Some(cursor3)).await;
    assert!(order_ids(&page4).is_empty(), "earlier page must be empty");
    assert_eq!(page4["prev_post_id"], "", "empty page prev cursor");
    assert_eq!(page4["next_post_id"], "", "empty page next cursor");

    let unread_path = format!("/api/v4/channels/{channel_id}/unread");
    let (status, unread) = get_json(&journey.app, &journey.token_a, &unread_path).await;
    expect_status(status, StatusCode::OK, &unread, "unread before view");
    assert_shape(
        &fixture("mobile.json", "unread_response"),
        &unread,
        "unread_before_view",
    );
    assert!(
        unread["msg_count"].as_i64().unwrap_or(0) > 0,
        "unread must be nonzero"
    );

    let view_request = filled(
        fixture("mobile.json", "view_channel_request"),
        &[("__CHANNEL_ID__", channel_id)],
    );
    let view_path = "/api/v4/channels/members/me/view";
    let (status, view_body) =
        post_json(&journey.app, &journey.token_a, view_path, &view_request).await;
    expect_status(status, StatusCode::OK, &view_body, "view channel");
    assert_shape(
        &fixture("mobile.json", "view_channel_response"),
        &view_body,
        "view_channel_response",
    );
    assert_eq!(view_body["status"], "OK");
    let viewed_at = view_body["last_viewed_at_times"][channel_id]
        .as_i64()
        .unwrap_or(0);
    assert!(
        viewed_at > 0,
        "view response positive timestamp: {view_body}"
    );
    let viewed = ws_a
        .wait_event("channel_viewed", Duration::from_secs(10))
        .await;
    assert_eq!(
        viewed["data"]["channel_id"], channel_id,
        "viewed channel id: {viewed}"
    );

    let (status, unread_after) = get_json(&journey.app, &journey.token_a, &unread_path).await;
    expect_status(status, StatusCode::OK, &unread_after, "unread after view");
    assert_shape(
        &fixture("mobile.json", "unread_response"),
        &unread_after,
        "unread_after_view",
    );
    assert_eq!(unread_after["msg_count"], 0, "msg_count cleared");
    assert_eq!(unread_after["mention_count"], 0, "mention_count cleared");
    assert_eq!(unread_after["msg_count_root"], 0, "msg_count_root cleared");
    ws_a.close().await;
}

#[tokio::test]
async fn j3_send_pending_post_and_client_msg_id_retries_are_idempotent() {
    let journey = setup_journey("J3 Idempotent Sends").await;
    let (mut ws_a, _hello) = connect_with_hello(&journey.app, &journey.token_a, "J3 send").await;

    let pending_raw = format!("  pending-{}  ", Uuid::new_v4().simple());
    let pending_trimmed = pending_raw.trim().to_string();
    let pending_message = format!("j3 pending send {}", Uuid::new_v4().simple());
    send_and_retry_idempotently(
        &mut ws_a,
        &journey,
        "pending_post_id",
        &pending_raw,
        &pending_trimmed,
        &pending_message,
        "pending",
    )
    .await;
    assert_retry_emits_no_posted(&mut ws_a, &journey, "pending").await;

    let client_id = format!("client-{}", Uuid::new_v4().simple());
    let client_message = format!("j3 client msg send {}", Uuid::new_v4().simple());
    send_and_retry_idempotently(
        &mut ws_a,
        &journey,
        "client_msg_id",
        &client_id,
        &client_id,
        &client_message,
        "client_msg_id",
    )
    .await;
    assert_retry_emits_no_posted(&mut ws_a, &journey, "client").await;
    ws_a.close().await;
}

#[tokio::test]
async fn j3_failed_send_leaves_no_post_and_retry_succeeds_after_membership() {
    let journey = setup_journey("J3 Membership Retry").await;
    let client_id = format!("membership-{}", Uuid::new_v4().simple());
    let message = format!("j3 outsider message {}", Uuid::new_v4().simple());

    let id = Some(("client_msg_id", client_id.as_str()));
    let (status, body) = send_post(&journey, &journey.token_outsider, &message, id).await;
    expect_status(status, StatusCode::FORBIDDEN, &body, "non-member send");
    assert_eq!(
        history_count(&journey, &message).await,
        0,
        "failed send must not store a post"
    );

    add_channel_member(
        &journey.app,
        &journey.token_a,
        &journey.channel,
        &journey.outsider,
    )
    .await;
    let (status, first) = send_post(&journey, &journey.token_outsider, &message, id).await;
    expect_status(status, StatusCode::OK, &first, "retry after membership");
    let post_id = expect_post(&first, "retry after membership");
    assert_eq!(first["pending_post_id"], client_id.as_str());
    assert_eq!(
        history_count(&journey, &message).await,
        1,
        "retry after membership stores one post"
    );

    let (status, retry) = send_post(&journey, &journey.token_outsider, &message, id).await;
    expect_status(status, StatusCode::OK, &retry, "membership retry");
    assert_eq!(retry["id"], post_id.as_str(), "second retry same id");
    assert_eq!(
        history_count(&journey, &message).await,
        1,
        "second retry remains idempotent"
    );

    let different_message = format!("j3 outsider different {}", Uuid::new_v4().simple());
    let (status, conflict) =
        send_post(&journey, &journey.token_outsider, &different_message, id).await;
    expect_status(
        status,
        StatusCode::CONFLICT,
        &conflict,
        "reused client_msg_id with different content",
    );
    assert_eq!(
        history_count(&journey, &message).await,
        1,
        "conflicting retry leaves original post unchanged"
    );
    assert_eq!(
        history_count(&journey, &different_message).await,
        0,
        "conflicting retry stores no different content"
    );
}
