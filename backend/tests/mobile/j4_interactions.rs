//! J4 post interactions: reactions, edits, deletes, pins and authorization
//! guards against the real v4 routes and live websocket stream.

use std::time::Duration;

use reqwest::{Method, StatusCode};
use serde_json::Value;

use crate::harness::{assert_no_extra_top_level_keys, assert_shape, create_post, filled, fixture};
use crate::support::{
    connect_ws, delete_json, get_json, http_json, post_json, put_json, setup_journey,
};

fn parse_embedded(event: &Value, field: &str, context: &str) -> Value {
    let raw = event["data"][field]
        .as_str()
        .unwrap_or_else(|| panic!("{context}: data.{field} must be a JSON string: {event}"));
    serde_json::from_str(raw)
        .unwrap_or_else(|err| panic!("{context}: invalid data.{field} JSON: {err}: {raw}"))
}

fn assert_broadcast_channel(event: &Value, channel_id: &str, context: &str) {
    assert_eq!(
        event["broadcast"]["channel_id"], channel_id,
        "{context}: broadcast.channel_id"
    );
}

fn reaction_emojis(post: &Value) -> Vec<String> {
    post.get("metadata")
        .and_then(|metadata| metadata.get("reactions"))
        .and_then(Value::as_array)
        .map(|reactions| {
            reactions
                .iter()
                .filter_map(|reaction| reaction["emoji_name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn assert_live_reaction(event: &Value, journey: &crate::support::Journey, post_id: &str) -> Value {
    let context = event["event"].as_str().expect("event name");
    assert_broadcast_channel(event, &journey.channel.mm_id, context);
    let reaction = parse_embedded(event, "reaction", context);
    let fixture = fixture("interactions.json", "reaction_response");
    assert_shape(&fixture, &reaction, &format!("{context}.reaction"));
    assert_eq!(reaction["user_id"], journey.user_a.mm_id);
    assert_eq!(reaction["post_id"], post_id);
    assert_eq!(reaction["emoji_name"], "thumbsup");
    reaction
}

fn assert_status_ok(body: &Value, context: &str) {
    let fixture = fixture("interactions.json", "status_ok_response");
    assert_shape(&fixture, body, context);
    assert_no_extra_top_level_keys(&fixture, body, context);
    assert_eq!(body["status"], "OK", "{context}: status OK");
}

async fn fetch_post(journey: &crate::support::Journey, post_id: &str, context: &str) -> Value {
    let path = format!("/api/v4/posts/{post_id}");
    let (status, post) = get_json(&journey.app, &journey.token_a, &path).await;
    assert_eq!(StatusCode::OK, status, "{context}: GET post: {post}");
    assert_shape(
        &fixture("interactions.json", "post_response"),
        &post,
        context,
    );
    post
}

async fn fetch_reactions(journey: &crate::support::Journey, post_id: &str) -> Vec<Value> {
    let (status, body) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/posts/{post_id}/reactions"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET post reactions: {body}");
    body.as_array()
        .unwrap_or_else(|| panic!("reactions must be an array: {body}"))
        .clone()
}

async fn pin_action(
    journey: &crate::support::Journey,
    token: &str,
    post_id: &str,
    action: &str,
) -> (StatusCode, Value) {
    http_json(
        &journey.app,
        token,
        Method::POST,
        &format!("/api/v4/posts/{post_id}/{action}"),
        None,
    )
    .await
}

async fn fetch_pinned_order(journey: &crate::support::Journey) -> Vec<String> {
    let (status, body) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/channels/{}/pinned", journey.channel.mm_id),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET pinned posts: {body}");
    let list_fixture = fixture("interactions.json", "post_list_response");
    assert_shape(&list_fixture, &body, "pinned post_list_response");
    body["order"]
        .as_array()
        .unwrap_or_else(|| panic!("pinned order must be an array: {body}"))
        .iter()
        .map(|id| {
            id.as_str()
                .unwrap_or_else(|| panic!("pinned order entries are strings: {body}"))
                .to_string()
        })
        .collect()
}

#[tokio::test]
async fn j4_react_unreact_edit_and_delete_own_post_with_live_events() {
    let journey = setup_journey("J4 Interactions Live").await;
    let mut ws = connect_ws(&journey.app, &journey.token_a, None, None).await;
    let hello = ws.next_envelope(Duration::from_secs(5)).await;
    assert_eq!(hello["event"], "hello", "opens with hello: {hello}");
    let post_fixture = fixture("interactions.json", "post_response");
    let reaction_fixture = fixture("interactions.json", "reaction_response");
    let create_request = filled(
        fixture("interactions.json", "post_create_request"),
        &[
            ("__CHANNEL_ID__", &journey.channel.mm_id),
            ("__MESSAGE__", "original body"),
        ],
    );
    let (status, created) = post_json(
        &journey.app,
        &journey.token_a,
        "/api/v4/posts",
        &create_request,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "create post: {created}");
    assert_shape(&post_fixture, &created, "post_response");
    let post_id = created["id"].as_str().expect("created post id").to_string();
    assert_eq!(created["message"], "original body");
    assert_eq!(created["user_id"], journey.user_a.mm_id);
    assert_eq!(created["channel_id"], journey.channel.mm_id);
    let posted = ws.wait_event("posted", Duration::from_secs(5)).await;
    assert_broadcast_channel(&posted, &journey.channel.mm_id, "posted");
    let posted_post = parse_embedded(&posted, "post", "posted");
    assert_eq!(
        posted_post["id"], post_id,
        "posted event carries the new post"
    );
    // React as A.
    let reaction_request = filled(
        fixture("interactions.json", "reaction_request"),
        &[
            ("__USER_ID__", &journey.user_a.mm_id),
            ("__POST_ID__", &post_id),
        ],
    );
    let (status, reaction) = post_json(
        &journey.app,
        &journey.token_a,
        "/api/v4/reactions",
        &reaction_request,
    )
    .await;
    assert_eq!(StatusCode::CREATED, status, "add reaction: {reaction}");
    assert_shape(&reaction_fixture, &reaction, "reaction_response");
    assert_no_extra_top_level_keys(&reaction_fixture, &reaction, "reaction_response");
    assert_eq!(reaction["user_id"], journey.user_a.mm_id);
    assert_eq!(reaction["post_id"], post_id);
    assert_eq!(reaction["emoji_name"], "thumbsup");
    assert_eq!(reaction["channel_id"], journey.channel.mm_id);
    assert_eq!(reaction["delete_at"], 0);
    assert!(reaction["create_at"].as_i64().unwrap_or(0) > 0);
    let added = ws
        .wait_event("reaction_added", Duration::from_secs(5))
        .await;
    let added_reaction = assert_live_reaction(&added, &journey, &post_id);
    assert_eq!(added_reaction["delete_at"], 0);
    let post_with_reaction = fetch_post(&journey, &post_id, "post_response after react").await;
    assert!(
        reaction_emojis(&post_with_reaction)
            .iter()
            .any(|emoji| emoji == "thumbsup"),
        "GET post metadata reactions contains thumbsup: {post_with_reaction}"
    );
    let persisted = fetch_reactions(&journey, &post_id).await;
    assert_eq!(persisted.len(), 1, "exactly one reaction persisted");
    assert_shape(&reaction_fixture, &persisted[0], "post_reactions[0]");
    assert_eq!(persisted[0]["emoji_name"], "thumbsup");
    assert_eq!(persisted[0]["user_id"], journey.user_a.mm_id);
    // Unreact.
    let (status, removed) = delete_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/users/me/posts/{post_id}/reactions/thumbsup"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "remove reaction: {removed}");
    assert_status_ok(&removed, "remove reaction status_ok_response");
    let removed_event = ws
        .wait_event("reaction_removed", Duration::from_secs(5))
        .await;
    assert_live_reaction(&removed_event, &journey, &post_id);
    let post_after_unreact = fetch_post(&journey, &post_id, "post_response after unreact").await;
    assert!(
        !reaction_emojis(&post_after_unreact)
            .iter()
            .any(|emoji| emoji == "thumbsup"),
        "post metadata no longer lists thumbsup: {post_after_unreact}"
    );
    assert!(
        fetch_reactions(&journey, &post_id).await.is_empty(),
        "reaction list is empty after unreact"
    );
    // Edit own post.
    let patch_request = filled(
        fixture("interactions.json", "post_patch_request"),
        &[("__MESSAGE__", "edited body")],
    );
    let (status, patched) = put_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/posts/{post_id}/patch"),
        &patch_request,
    )
    .await;
    assert_eq!(StatusCode::OK, status, "patch own post: {patched}");
    assert_shape(&post_fixture, &patched, "patched post_response");
    assert_eq!(patched["id"], post_id);
    assert_eq!(patched["message"], "edited body");
    assert!(
        patched["edit_at"].as_i64().unwrap_or(0) > 0,
        "edited post has edit_at: {patched}"
    );
    let fetched_edit = fetch_post(&journey, &post_id, "post_response after edit").await;
    assert_eq!(fetched_edit["message"], "edited body");
    assert_eq!(fetched_edit["edit_at"], patched["edit_at"]);
    let edited_event = ws.wait_event("post_edited", Duration::from_secs(5)).await;
    assert_broadcast_channel(&edited_event, &journey.channel.mm_id, "post_edited");
    let edited_post = parse_embedded(&edited_event, "post", "post_edited");
    assert_shape(&post_fixture, &edited_post, "post_edited.post");
    assert_eq!(edited_post["id"], post_id);
    assert_eq!(edited_post["message"], "edited body");
    // Delete own post.
    let (status, deleted) = delete_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/posts/{post_id}"),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "delete own post: {deleted}");
    let delete_fixture = fixture("interactions.json", "post_delete_response");
    assert_shape(&delete_fixture, &deleted, "post_delete_response");
    assert_no_extra_top_level_keys(&delete_fixture, &deleted, "post_delete_response");
    assert_eq!(deleted["status"], "OK");
    assert_eq!(deleted["id"], post_id);
    let (status, missing) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/posts/{post_id}"),
    )
    .await;
    assert_eq!(StatusCode::NOT_FOUND, status, "deleted post GET: {missing}");
    let (status, channel_posts) = get_json(
        &journey.app,
        &journey.token_a,
        &format!("/api/v4/channels/{}/posts", journey.channel.mm_id),
    )
    .await;
    assert_eq!(StatusCode::OK, status, "GET channel posts: {channel_posts}");
    let list_fixture = fixture("interactions.json", "post_list_response");
    assert_shape(&list_fixture, &channel_posts, "channel post_list_response");
    let order = channel_posts["order"]
        .as_array()
        .unwrap_or_else(|| panic!("channel order must be an array: {channel_posts}"));
    assert!(
        !order.iter().any(|id| id == post_id.as_str()),
        "deleted post is absent from channel history: {channel_posts}"
    );
    let deleted_event = ws.wait_event("post_deleted", Duration::from_secs(5)).await;
    assert_eq!(deleted_event["event"], "post_deleted");
    assert_broadcast_channel(&deleted_event, &journey.channel.mm_id, "post_deleted");
    let deleted_post = parse_embedded(&deleted_event, "post", "post_deleted");
    assert_shape(&post_fixture, &deleted_post, "post_deleted.post");
    assert_eq!(deleted_post["id"], post_id);
    assert_eq!(deleted_post["channel_id"], journey.channel.mm_id);
    assert!(
        deleted_post["delete_at"].as_i64().unwrap_or(0) > 0,
        "post_deleted carries delete_at: {deleted_post}"
    );
    assert_eq!(deleted_post["is_pinned"], false);
    ws.close().await;
}
#[tokio::test]
async fn j4_member_pin_unpin_and_pinned_list() {
    let journey = setup_journey("J4 Interactions Pins").await;
    let created = create_post(
        &journey.app,
        &journey.token_a,
        &journey.channel,
        "pinnable post",
    )
    .await;
    let post_fixture = fixture("interactions.json", "post_response");
    assert_shape(&post_fixture, &created, "post_response");
    let post_id = created["id"].as_str().expect("created post id").to_string();

    // A non-author channel member may pin.
    let (status, body) = pin_action(&journey, &journey.token_b, &post_id, "pin").await;
    assert_eq!(StatusCode::OK, status, "member pin: {body}");
    assert_status_ok(&body, "pin status_ok_response");

    let pinned_post = fetch_post(&journey, &post_id, "post_response after pin").await;
    assert_eq!(
        pinned_post["is_pinned"], true,
        "GET post exposes is_pinned=true after pin: {pinned_post}"
    );
    let pinned_order = fetch_pinned_order(&journey).await;
    assert!(
        pinned_order.iter().any(|id| id == &post_id),
        "pinned list contains the post: {pinned_order:?}"
    );
    let (status, body) = pin_action(&journey, &journey.token_b, &post_id, "unpin").await;
    assert_eq!(StatusCode::OK, status, "member unpin: {body}");
    assert_status_ok(&body, "unpin status_ok_response");
    let unpinned_post = fetch_post(&journey, &post_id, "post_response after unpin").await;
    assert_eq!(
        unpinned_post["is_pinned"], false,
        "GET post exposes is_pinned=false after unpin: {unpinned_post}"
    );
    let after_unpin = fetch_pinned_order(&journey).await;
    assert!(
        !after_unpin.iter().any(|id| id == &post_id),
        "pinned list excludes the unpinned post: {after_unpin:?}"
    );
    // Outsider pin is denied and leaves the unpinned state untouched.
    let (status, body) = pin_action(&journey, &journey.token_outsider, &post_id, "pin").await;
    assert_eq!(StatusCode::FORBIDDEN, status, "outsider pin denied: {body}");
    let still_unpinned = fetch_post(&journey, &post_id, "post_response after denied pin").await;
    assert_eq!(
        still_unpinned["is_pinned"], false,
        "outsider pin leaves is_pinned unchanged: {still_unpinned}"
    );

    // Pin again, then verify outsider unpin is denied and leaves it pinned.
    let (status, body) = pin_action(&journey, &journey.token_b, &post_id, "pin").await;
    assert_eq!(
        StatusCode::OK,
        status,
        "re-pin before outsider unpin: {body}"
    );
    assert_status_ok(&body, "re-pin status_ok_response");

    let (status, body) = pin_action(&journey, &journey.token_outsider, &post_id, "unpin").await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "outsider unpin denied: {body}"
    );
    let still_pinned = fetch_post(&journey, &post_id, "post_response after denied unpin").await;
    assert_eq!(
        still_pinned["is_pinned"], true,
        "outsider unpin leaves is_pinned unchanged: {still_pinned}"
    );
}

#[tokio::test]
async fn j4_edit_delete_and_reaction_authorization_guards() {
    let journey = setup_journey("J4 Interactions Guards").await;
    let created = create_post(
        &journey.app,
        &journey.token_a,
        &journey.channel,
        "author owned post",
    )
    .await;
    let post_fixture = fixture("interactions.json", "post_response");
    assert_shape(&post_fixture, &created, "post_response");
    let post_id = created["id"].as_str().expect("created post id").to_string();

    // Non-author B cannot edit or delete A's post.
    let patch_request = filled(
        fixture("interactions.json", "post_patch_request"),
        &[("__MESSAGE__", "hijacked body")],
    );
    let (status, body) = put_json(
        &journey.app,
        &journey.token_b,
        &format!("/api/v4/posts/{post_id}/patch"),
        &patch_request,
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "non-author patch must be forbidden: {body}"
    );
    let (status, body) = delete_json(
        &journey.app,
        &journey.token_b,
        &format!("/api/v4/posts/{post_id}"),
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "non-author delete must be forbidden: {body}"
    );
    let retained = fetch_post(&journey, &post_id, "post_response after denied edits").await;
    assert_eq!(retained["message"], "author owned post");
    assert_eq!(retained["delete_at"], 0, "post remains undeleted");
    assert_eq!(retained["user_id"], journey.user_a.mm_id);
    // Outsider cannot react using their own user id.
    let outsider_request = filled(
        fixture("interactions.json", "reaction_request"),
        &[
            ("__USER_ID__", &journey.outsider.mm_id),
            ("__POST_ID__", &post_id),
        ],
    );
    let (status, body) = post_json(
        &journey.app,
        &journey.token_outsider,
        "/api/v4/reactions",
        &outsider_request,
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "outsider reaction must be forbidden: {body}"
    );

    // B cannot react on A's behalf.
    let other_user_request = filled(
        fixture("interactions.json", "reaction_request"),
        &[
            ("__USER_ID__", &journey.user_a.mm_id),
            ("__POST_ID__", &post_id),
        ],
    );
    let (status, body) = post_json(
        &journey.app,
        &journey.token_b,
        "/api/v4/reactions",
        &other_user_request,
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "reacting for another user must be forbidden: {body}"
    );
    let message = body["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("forbidden response carries an error message: {body}"));
    assert!(
        message.contains("Cannot react for other user"),
        "cross-user reaction error message: {body}"
    );

    assert!(
        fetch_reactions(&journey, &post_id).await.is_empty(),
        "rejected reactions are not persisted"
    );
    let post_without_reactions = fetch_post(&journey, &post_id, "post_response no reactions").await;
    assert!(
        reaction_emojis(&post_without_reactions).is_empty(),
        "post metadata has no reactions after rejected writes: {post_without_reactions}"
    );

    // Outsider cannot remove a reaction on a channel post via /users/me.
    let (status, body) = delete_json(
        &journey.app,
        &journey.token_outsider,
        &format!("/api/v4/users/me/posts/{post_id}/reactions/thumbsup"),
    )
    .await;
    assert_eq!(
        StatusCode::FORBIDDEN,
        status,
        "outsider unreact must be forbidden: {body}"
    );
    assert!(
        fetch_reactions(&journey, &post_id).await.is_empty(),
        "outsider unreact leaves reaction state unchanged"
    );
}
