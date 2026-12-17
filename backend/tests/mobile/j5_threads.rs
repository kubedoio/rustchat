//! J5 threads: detail/list, participants (sanitized, deduped, chronological),
//! replies, follow/unfollow and channel-membership isolation.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{add_channel_member, assert_shape, create_channel, create_post, fixture};
use crate::support::{delete_json, get_json, http_json, post_json, setup_journey, Journey};

fn expect_status(status: StatusCode, expected: StatusCode, body: &Value, context: &str) {
    assert_eq!(expected, status, "{context}: {body}");
}

fn assert_thread_shape(body: &Value, context: &str) {
    assert_shape(&fixture("threads.json", "thread"), body, context);
}

fn assert_thread_list_shape(body: &Value, context: &str) {
    assert_shape(
        &fixture("threads.json", "thread_list_response"),
        body,
        context,
    );
}

fn thread_ids(body: &Value) -> Vec<String> {
    body["threads"]
        .as_array()
        .unwrap_or_else(|| panic!("threads array: {body}"))
        .iter()
        .map(|thread| thread["id"].as_str().expect("thread id").to_string())
        .collect()
}

fn assert_participants(thread: &Value, journey: &Journey, context: &str) -> Vec<String> {
    let participants = thread["participants"]
        .as_array()
        .unwrap_or_else(|| panic!("{context}: participants array: {thread}"));
    assert!(
        !participants.is_empty(),
        "{context}: participants not empty"
    );
    let raw = thread.to_string();
    assert!(
        !raw.contains(&journey.user_a.email) && !raw.contains(&journey.user_b.email),
        "{context}: participant emails must not leak: {thread}"
    );
    let mut ids = Vec::new();
    for (index, participant) in participants.iter().enumerate() {
        let path = format!("{context}.participants[{index}]");
        assert_shape(&fixture("threads.json", "participant"), participant, &path);
        assert_eq!(participant["email"], "", "{path}: email cleared");
        assert_eq!(
            participant["email_verified"], false,
            "{path}: verified cleared"
        );
        ids.push(
            participant["id"]
                .as_str()
                .expect("participant id")
                .to_string(),
        );
    }
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{context}: participants deduped");
    ids
}

async fn create_reply(journey: &Journey, token: &str, root_id: &str, message: &str) -> Value {
    let request = json!({
        "channel_id": journey.channel.mm_id,
        "message": message,
        "root_id": root_id,
    });
    let (status, reply) = post_json(&journey.app, token, "/api/v4/posts", &request).await;
    expect_status(status, StatusCode::OK, &reply, "create reply");
    assert_shape(&fixture("posts.json", "post_response"), &reply, "reply");
    reply
}

async fn thread_list(journey: &Journey, token: &str, user: &str) -> Value {
    let path = format!("/api/v4/users/{user}/teams/{}/threads", journey.team_mm);
    let (status, body) = get_json(&journey.app, token, &path).await;
    expect_status(status, StatusCode::OK, &body, &path);
    assert_thread_list_shape(&body, &path);
    body
}

#[tokio::test]
async fn j5_thread_list_detail_participants_and_reply() {
    let journey = setup_journey("J5 Threads").await;
    let root_message = format!("j5 root {}", Uuid::new_v4().simple());
    let root = create_post(
        &journey.app,
        &journey.token_a,
        &journey.channel,
        &root_message,
    )
    .await;
    let post_fixture = fixture("posts.json", "post_response");
    assert_shape(&post_fixture, &root, "root post");
    let root_id = root["id"].as_str().expect("root id").to_string();
    assert_eq!(root["root_id"], "");
    assert_eq!(root["user_id"], journey.user_a.mm_id);
    assert_eq!(root["channel_id"], journey.channel.mm_id);
    assert_eq!(root["message"], root_message.as_str());
    assert!(root["create_at"].as_i64().unwrap_or(0) > 0);

    let mut replies = Vec::new();
    for (author_token, author_id, label) in [
        (&journey.token_b, &journey.user_b.mm_id, "one"),
        (&journey.token_b, &journey.user_b.mm_id, "two"),
        (&journey.token_a, &journey.user_a.mm_id, "three"),
    ] {
        tokio::time::sleep(Duration::from_millis(15)).await;
        let message = format!("j5 reply {label} {}", Uuid::new_v4().simple());
        let reply = create_reply(&journey, author_token, &root_id, &message).await;
        let id = reply["id"].as_str().expect("reply id").to_string();
        assert_eq!(reply["root_id"], root_id);
        assert_eq!(reply["channel_id"], journey.channel.mm_id);
        assert_eq!(reply["user_id"], author_id.as_str());
        assert_eq!(reply["message"], message.as_str());
        replies.push((id, message, author_id.clone()));
    }

    // POST /posts/{id}/thread returns the root then replies chronologically.
    let thread_path = format!("/api/v4/posts/{root_id}/thread");
    let (status, detail) = get_json(&journey.app, &journey.token_a, &thread_path).await;
    expect_status(status, StatusCode::OK, &detail, &thread_path);
    assert_shape(
        &fixture("threads.json", "thread_posts_response"),
        &detail,
        "thread_posts_response",
    );
    let mut expected_order = vec![root_id.clone()];
    expected_order.extend(replies.iter().map(|(id, _, _)| id.clone()));
    assert_eq!(detail["order"], json!(expected_order));
    assert!(detail["next_cursor"].is_null());
    let posts = detail["posts"].as_object().expect("thread posts map");
    assert_eq!(posts.len(), 4);
    let root_post = posts.get(&root_id).expect("root in thread");
    assert_shape(&post_fixture, root_post, "thread.root");
    assert_eq!(root_post["root_id"], "");
    assert_eq!(root_post["message"], root_message.as_str());
    for (id, message, author_id) in &replies {
        let reply = posts.get(id).expect("reply in thread");
        assert_shape(&post_fixture, reply, "thread.reply");
        assert_eq!(reply["id"], id.as_str());
        assert_eq!(reply["root_id"], root_id.as_str());
        assert_eq!(reply["channel_id"], journey.channel.mm_id.as_str());
        assert_eq!(reply["user_id"], author_id.as_str());
        assert_eq!(reply["message"], message.as_str());
    }

    // Unfollowed threads stay out of the list, but user thread detail works.
    let before = thread_list(&journey, &journey.token_a, "me").await;
    assert!(thread_ids(&before).is_empty());
    assert_eq!(before["total"], 0);

    let user_thread_path = format!(
        "/api/v4/users/me/teams/{}/threads/{root_id}",
        journey.team_mm
    );
    let (status, user_detail) = get_json(&journey.app, &journey.token_a, &user_thread_path).await;
    expect_status(status, StatusCode::OK, &user_detail, &user_thread_path);
    assert_thread_shape(&user_detail, "thread detail before follow");
    assert_eq!(user_detail["id"], root_id.as_str());
    assert_eq!(user_detail["reply_count"], 3);
    assert!(user_detail["last_reply_at"].as_i64().unwrap_or(0) > 0);
    assert_eq!(user_detail["last_viewed_at"], 0);
    assert_eq!(user_detail["unread_replies"], 0);
    assert_eq!(user_detail["unread_mentions"], 0);
    assert_eq!(user_detail["is_following"], false);
    assert_eq!(user_detail["post"]["id"], root_id.as_str());
    assert_eq!(user_detail["post"]["channel_id"], journey.channel.mm_id);
    assert_eq!(user_detail["post"]["user_id"], journey.user_a.mm_id);
    assert_eq!(user_detail["post"]["message"], root_message.as_str());
    let participant_ids = assert_participants(&user_detail, &journey, "detail");
    assert_eq!(
        participant_ids,
        vec![journey.user_a.mm_id.clone(), journey.user_b.mm_id.clone()],
        "root author then first reply author, deduped chronologically"
    );

    // Follow explicitly, then verify listing via both `/users/me` and user id.
    let follow_path = format!(
        "/api/v4/users/{}/teams/{}/threads/{root_id}/following",
        journey.user_a.mm_id, journey.team_mm
    );
    let (status, followed) = http_json(
        &journey.app,
        &journey.token_a,
        Method::PUT,
        &follow_path,
        None,
    )
    .await;
    expect_status(status, StatusCode::OK, &followed, &follow_path);
    assert_thread_shape(&followed, "follow response");
    assert_eq!(followed["is_following"], true);
    assert_eq!(followed["id"], root_id.as_str());

    let listed = thread_list(&journey, &journey.token_a, "me").await;
    assert_eq!(listed["total"], 1);
    let threads = listed["threads"].as_array().expect("threads array");
    assert_eq!(threads.len(), 1);
    let listed_thread = &threads[0];
    assert_eq!(listed_thread["id"], root_id.as_str());
    assert_eq!(listed_thread["reply_count"], 3);
    assert_eq!(listed_thread["is_following"], true);
    assert_eq!(listed_thread["unread_replies"], 0);
    assert_eq!(listed_thread["unread_mentions"], 0);
    assert_eq!(listed_thread["post"]["id"], root_id.as_str());
    assert_eq!(listed_thread["post"]["message"], root_message.as_str());
    assert_eq!(listed_thread["post"]["channel_id"], journey.channel.mm_id);
    assert_eq!(listed_thread["post"]["user_id"], journey.user_a.mm_id);
    assert!(listed_thread["last_reply_at"].as_i64().unwrap_or(0) > 0);
    assert_eq!(
        assert_participants(listed_thread, &journey, "list"),
        participant_ids
    );
    let by_id = thread_list(&journey, &journey.token_a, &journey.user_a.mm_id).await;
    assert_eq!(thread_ids(&by_id), vec![root_id]);
}

#[tokio::test]
async fn j5_follow_unfollow_and_thread_membership_isolation() {
    let journey = setup_journey("J5 Follow Isolation").await;
    let root_one = create_post(
        &journey.app,
        &journey.token_a,
        &journey.channel,
        &format!("j5 follow root {}", Uuid::new_v4().simple()),
    )
    .await;
    let root_one_id = root_one["id"].as_str().expect("root one").to_string();
    create_reply(
        &journey,
        &journey.token_b,
        &root_one_id,
        &format!("j5 follow reply {}", Uuid::new_v4().simple()),
    )
    .await;
    let root_two = create_post(
        &journey.app,
        &journey.token_b,
        &journey.channel,
        &format!("j5 second root {}", Uuid::new_v4().simple()),
    )
    .await;
    let root_two_id = root_two["id"].as_str().expect("root two").to_string();

    // List only includes followed threads.
    let initial = thread_list(&journey, &journey.token_a, "me").await;
    assert_eq!(initial["total"], 0);
    assert!(thread_ids(&initial).is_empty());

    let follow_one = format!(
        "/api/v4/users/{}/teams/{}/threads/{root_one_id}/following",
        journey.user_a.mm_id, journey.team_mm
    );
    let (status, body) = http_json(
        &journey.app,
        &journey.token_a,
        Method::PUT,
        &follow_one,
        None,
    )
    .await;
    expect_status(status, StatusCode::OK, &body, "follow root one");
    assert_thread_shape(&body, "follow root one");
    assert_eq!(body["is_following"], true);
    let after_one = thread_list(&journey, &journey.token_a, "me").await;
    assert_eq!(after_one["total"], 1);
    assert_eq!(thread_ids(&after_one), vec![root_one_id.clone()]);
    assert_eq!(after_one["threads"][0]["is_following"], true);

    let follow_two = format!(
        "/api/v4/users/{}/teams/{}/threads/{root_two_id}/following",
        journey.user_a.mm_id, journey.team_mm
    );
    let (status, body) = http_json(
        &journey.app,
        &journey.token_a,
        Method::PUT,
        &follow_two,
        None,
    )
    .await;
    expect_status(status, StatusCode::OK, &body, "follow root two");
    assert_eq!(body["is_following"], true);
    let both = thread_list(&journey, &journey.token_a, "me").await;
    assert_eq!(both["total"], 2);
    let mut both_ids = thread_ids(&both);
    both_ids.sort();
    let mut expected = vec![root_one_id.clone(), root_two_id.clone()];
    expected.sort();
    assert_eq!(both_ids, expected);

    let (status, unfollowed) = delete_json(&journey.app, &journey.token_a, &follow_one).await;
    expect_status(status, StatusCode::OK, &unfollowed, &follow_one);
    assert_thread_shape(&unfollowed, "unfollow root one");
    assert_eq!(unfollowed["is_following"], false);
    let after_unfollow = thread_list(&journey, &journey.token_a, "me").await;
    assert_eq!(after_unfollow["total"], 1);
    assert_eq!(thread_ids(&after_unfollow), vec![root_two_id]);

    // Private channel isolation: follow while a member, then revoke membership.
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let private = create_channel(
        &journey.app,
        &journey.token_a,
        journey.team_id,
        &format!("j5private{suffix}"),
        "J5 Private",
        "P",
    )
    .await;
    add_channel_member(&journey.app, &journey.token_a, &private, &journey.user_b).await;
    let private_root = create_post(
        &journey.app,
        &journey.token_a,
        &private,
        &format!("j5 private root {}", Uuid::new_v4().simple()),
    )
    .await;
    let private_root_id = private_root["id"]
        .as_str()
        .expect("private root")
        .to_string();
    let (status, body) = post_json(
        &journey.app,
        &journey.token_b,
        "/api/v4/posts",
        &json!({
            "channel_id": private.mm_id,
            "message": format!("j5 private reply {}", Uuid::new_v4().simple()),
            "root_id": private_root_id,
        }),
    )
    .await;
    expect_status(status, StatusCode::OK, &body, "private reply");

    let b_follow = format!(
        "/api/v4/users/{}/teams/{}/threads/{private_root_id}/following",
        journey.user_b.mm_id, journey.team_mm
    );
    let (status, followed) =
        http_json(&journey.app, &journey.token_b, Method::PUT, &b_follow, None).await;
    expect_status(status, StatusCode::OK, &followed, "B follow private");
    assert_eq!(followed["is_following"], true);
    let b_list = thread_list(&journey, &journey.token_b, "me").await;
    assert_eq!(b_list["total"], 1);
    assert_eq!(thread_ids(&b_list), vec![private_root_id.clone()]);
    assert_eq!(
        assert_participants(&b_list["threads"][0], &journey, "private list"),
        vec![journey.user_a.mm_id.clone(), journey.user_b.mm_id.clone()]
    );

    let leave_path = format!(
        "/api/v4/channels/{}/members/{}",
        private.mm_id, journey.user_b.mm_id
    );
    let (status, left) = delete_json(&journey.app, &journey.token_b, &leave_path).await;
    expect_status(status, StatusCode::OK, &left, &leave_path);

    let b_after = thread_list(&journey, &journey.token_b, "me").await;
    assert_eq!(b_after["total"], 0);
    assert!(
        thread_ids(&b_after).is_empty(),
        "revoked membership hidden: {b_after}"
    );
    let detail_path = format!(
        "/api/v4/users/me/teams/{}/threads/{private_root_id}",
        journey.team_mm
    );
    let (status, b_detail) = get_json(&journey.app, &journey.token_b, &detail_path).await;
    expect_status(status, StatusCode::FORBIDDEN, &b_detail, &detail_path);
    let posts_path = format!("/api/v4/posts/{private_root_id}/thread");
    let (status, b_thread) = get_json(&journey.app, &journey.token_b, &posts_path).await;
    expect_status(status, StatusCode::FORBIDDEN, &b_thread, &posts_path);

    let (status, a_detail) = get_json(&journey.app, &journey.token_a, &detail_path).await;
    expect_status(status, StatusCode::OK, &a_detail, &detail_path);
    assert_thread_shape(&a_detail, "member private thread detail");
    assert_eq!(a_detail["id"], private_root_id.as_str());

    // Outsider (neither team nor channel member) sees an empty list and is
    // denied direct access; cross-user reads and missing auth are denied too.
    let outsider_list = thread_list(&journey, &journey.token_outsider, "me").await;
    assert_eq!(outsider_list["total"], 0);
    assert!(thread_ids(&outsider_list).is_empty());
    let public_detail = format!(
        "/api/v4/users/me/teams/{}/threads/{root_one_id}",
        journey.team_mm
    );
    let (status, body) = get_json(&journey.app, &journey.token_outsider, &public_detail).await;
    expect_status(status, StatusCode::FORBIDDEN, &body, &public_detail);
    let public_posts = format!("/api/v4/posts/{root_one_id}/thread");
    let (status, body) = get_json(&journey.app, &journey.token_outsider, &public_posts).await;
    expect_status(status, StatusCode::FORBIDDEN, &body, &public_posts);
    let cross_user = format!(
        "/api/v4/users/{}/teams/{}/threads",
        journey.user_a.mm_id, journey.team_mm
    );
    let (status, body) = get_json(&journey.app, &journey.token_outsider, &cross_user).await;
    expect_status(status, StatusCode::FORBIDDEN, &body, &cross_user);
    let (status, body) = get_json(&journey.app, "not-a-valid-token", &cross_user).await;
    expect_status(
        status,
        StatusCode::UNAUTHORIZED,
        &body,
        "unauthenticated list",
    );
}
