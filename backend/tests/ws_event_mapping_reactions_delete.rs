//! Integration coverage for Mattermost reaction and deleted-post websocket
//! event mappings.

use rustchat::api::v4::websocket::map_envelope_to_mm;
use rustchat::mattermost_compat::{id::encode_mm_id, models as mm};
use rustchat::realtime::{WsBroadcast, WsEnvelope};
use uuid::Uuid;

fn mm_post_value(message: &str, channel_id: Uuid, user_id: Uuid) -> serde_json::Value {
    serde_json::to_value(mm::Post {
        id: encode_mm_id(Uuid::new_v4()),
        create_at: 1_739_500_000_000,
        update_at: 1_739_500_000_000,
        delete_at: 0,
        edit_at: 0,
        user_id: encode_mm_id(user_id),
        channel_id: encode_mm_id(channel_id),
        root_id: String::new(),
        original_id: String::new(),
        message: message.to_string(),
        post_type: "ephemeral".to_string(),
        props: serde_json::json!({}),
        hashtags: String::new(),
        file_ids: Vec::new(),
        pending_post_id: String::new(),
        is_pinned: false,
        metadata: None,
        is_bot: false,
        edit_history: Vec::new(),
    })
    .expect("mm post should serialize")
}

#[test]
fn reaction_events_pass_through_stringified_mm_reaction_payloads() {
    let channel_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let mm_reaction = mm::Reaction {
        user_id: encode_mm_id(user_id),
        post_id: encode_mm_id(post_id),
        emoji_name: "thumbsup".to_string(),
        create_at: 1_739_500_000_000,
        update_at: 1_739_500_000_000,
        delete_at: 0,
        channel_id: encode_mm_id(channel_id),
        remote_id: String::new(),
    };
    let reaction_json = serde_json::to_string(&mm_reaction).expect("reaction should serialize");

    for event in ["reaction_added", "reaction_removed"] {
        let env = WsEnvelope {
            msg_type: "event".to_string(),
            event: event.to_string(),
            seq: None,
            channel_id: Some(channel_id),
            data: serde_json::json!({ "reaction": reaction_json }),
            broadcast: Some(WsBroadcast {
                channel_id: Some(channel_id),
                team_id: Some(team_id),
                user_id: Some(user_id),
                exclude_user_id: None,
                user_ids: None,
            }),
        };

        let mapped = map_envelope_to_mm(&env).expect("v4 reaction event should map");
        assert_eq!(mapped.event, event);
        let embedded = mapped.data["reaction"]
            .as_str()
            .expect("reaction payload should stay a JSON string");
        let parsed: mm::Reaction =
            serde_json::from_str(embedded).expect("embedded reaction should parse");
        assert_eq!(parsed.user_id, encode_mm_id(user_id));
        assert_eq!(parsed.post_id, encode_mm_id(post_id));
        assert_eq!(parsed.emoji_name, "thumbsup");
        assert_eq!(parsed.create_at, 1_739_500_000_000);
        assert_eq!(parsed.channel_id, encode_mm_id(channel_id));
        assert_eq!(mapped.broadcast.channel_id, encode_mm_id(channel_id));
        assert_eq!(mapped.broadcast.team_id, encode_mm_id(team_id));
        assert_eq!(mapped.broadcast.user_id, encode_mm_id(user_id));
    }

    let malformed = WsEnvelope {
        msg_type: "event".to_string(),
        event: "reaction_added".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::json!({ "reaction": "{not valid json" }),
        broadcast: None,
    };
    assert!(
        map_envelope_to_mm(&malformed).is_none(),
        "malformed stringified reaction payloads must still be dropped"
    );
}

#[test]
fn reaction_events_still_map_internal_and_native_partial_payloads() {
    let channel_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();

    let internal = WsEnvelope {
        msg_type: "event".to_string(),
        event: "reaction_added".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::to_value(rustchat::models::reaction::Reaction {
            post_id,
            user_id,
            emoji_name: "thumbsup".to_string(),
            create_at: 1_739_500_000_000,
        })
        .expect("internal reaction should serialize"),
        broadcast: Some(WsBroadcast {
            channel_id: Some(channel_id),
            team_id: None,
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        }),
    };
    let mapped = map_envelope_to_mm(&internal).expect("internal reaction should map");
    assert_eq!(mapped.event, "reaction_added");
    let embedded = mapped.data["reaction"]
        .as_str()
        .expect("internal reaction should embed a JSON string");
    let parsed: mm::Reaction =
        serde_json::from_str(embedded).expect("internal reaction should parse as mm reaction");
    assert_eq!(parsed.user_id, encode_mm_id(user_id));
    assert_eq!(parsed.post_id, encode_mm_id(post_id));
    assert_eq!(parsed.emoji_name, "thumbsup");
    assert_eq!(parsed.channel_id, encode_mm_id(channel_id));
    assert_eq!(parsed.create_at, 1_739_500_000_000);

    let partial = WsEnvelope {
        msg_type: "event".to_string(),
        event: "reaction_removed".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::json!({
            "post_id": post_id,
            "user_id": user_id,
            "emoji_name": "👍",
        }),
        broadcast: None,
    };
    let mapped = map_envelope_to_mm(&partial).expect("partial native reaction should map");
    assert_eq!(mapped.event, "reaction_removed");
    let embedded = mapped.data["reaction"]
        .as_str()
        .expect("partial reaction should embed a JSON string");
    let parsed: mm::Reaction =
        serde_json::from_str(embedded).expect("partial reaction should parse as mm reaction");
    assert_eq!(parsed.user_id, encode_mm_id(user_id));
    assert_eq!(parsed.post_id, encode_mm_id(post_id));
    assert_eq!(parsed.emoji_name, "thumbsup");
    assert_eq!(parsed.channel_id, encode_mm_id(channel_id));
    assert!(
        parsed.create_at > 0,
        "missing partial create_at defaults to server time"
    );
    assert_eq!(parsed.update_at, parsed.create_at);
    assert_eq!(parsed.delete_at, 0);
    assert_eq!(parsed.remote_id, "");

    let explicit_partial = WsEnvelope {
        msg_type: "event".to_string(),
        event: "reaction_added".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::json!({
            "post_id": post_id,
            "user_id": user_id,
            "emoji_name": "👍",
            "create_at": 1_739_600_000_123_i64,
        }),
        broadcast: None,
    };
    let mapped = map_envelope_to_mm(&explicit_partial).expect("explicit partial reaction maps");
    let embedded = mapped.data["reaction"]
        .as_str()
        .expect("explicit partial reaction should embed a JSON string");
    let parsed: mm::Reaction =
        serde_json::from_str(embedded).expect("explicit partial reaction should parse");
    assert_eq!(parsed.create_at, 1_739_600_000_123);
    assert_eq!(parsed.update_at, 1_739_600_000_123);
}

fn post_response_value(
    post_id: Uuid,
    channel_id: Uuid,
    user_id: Uuid,
    is_pinned: bool,
    deleted_at: Option<chrono::DateTime<chrono::Utc>>,
) -> serde_json::Value {
    serde_json::to_value(rustchat::models::post::PostResponse {
        id: post_id,
        channel_id,
        user_id,
        root_post_id: None,
        message: "deleted post".to_string(),
        props: serde_json::json!({}),
        file_ids: Vec::new(),
        is_pinned,
        created_at: chrono::Utc::now(),
        edited_at: None,
        deleted_at,
        reply_count: 0,
        last_reply_at: None,
        username: Some("alice".to_string()),
        avatar_url: None,
        email: None,
        is_bot: false,
        files: Vec::new(),
        reactions: Vec::new(),
        is_saved: false,
        client_msg_id: None,
        seq: 1,
    })
    .expect("post response should serialize")
}

#[test]
fn post_deleted_maps_deleted_post_response_with_delete_at_and_is_pinned() {
    let channel_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let deleted_at = chrono::DateTime::from_timestamp_millis(1_739_600_000_000)
        .expect("valid deleted timestamp");

    let env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "post_deleted".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: post_response_value(post_id, channel_id, user_id, true, Some(deleted_at)),
        broadcast: Some(WsBroadcast {
            channel_id: Some(channel_id),
            team_id: Some(team_id),
            user_id: None,
            exclude_user_id: None,
            user_ids: None,
        }),
    };

    let mapped = map_envelope_to_mm(&env).expect("post_deleted should map");
    assert_eq!(mapped.event, "post_deleted");
    let post_json = mapped.data["post"]
        .as_str()
        .expect("post_deleted should embed a JSON post");
    let post: mm::Post = serde_json::from_str(post_json).expect("embedded deleted post parses");
    assert_eq!(post.id, encode_mm_id(post_id));
    assert_eq!(post.channel_id, encode_mm_id(channel_id));
    assert_eq!(post.delete_at, deleted_at.timestamp_millis());
    assert!(post.delete_at > 0);
    assert!(post.is_pinned);
    assert_eq!(mapped.broadcast.channel_id, encode_mm_id(channel_id));
    assert_eq!(mapped.broadcast.team_id, encode_mm_id(team_id));
}

#[test]
fn post_deleted_maps_direct_mm_post_payload() {
    let channel_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();
    let mm_post = mm::Post {
        id: encode_mm_id(post_id),
        create_at: 1_739_500_000_000,
        update_at: 1_739_500_000_000,
        delete_at: 1_739_600_000_000,
        edit_at: 0,
        user_id: encode_mm_id(user_id),
        channel_id: encode_mm_id(channel_id),
        root_id: String::new(),
        original_id: String::new(),
        message: "deleted".to_string(),
        post_type: String::new(),
        props: serde_json::json!({}),
        hashtags: String::new(),
        file_ids: Vec::new(),
        pending_post_id: String::new(),
        is_pinned: true,
        metadata: None,
        is_bot: false,
        edit_history: Vec::new(),
    };

    let env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "thread_reply_deleted".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::to_value(&mm_post).expect("mm post should serialize"),
        broadcast: None,
    };

    let mapped = map_envelope_to_mm(&env).expect("direct mm post post_deleted should map");
    assert_eq!(mapped.event, "post_deleted");
    let embedded = mapped.data["post"]
        .as_str()
        .expect("post_deleted should embed a JSON post");
    let parsed: mm::Post = serde_json::from_str(embedded).expect("embedded post parses");
    assert_eq!(parsed.id, encode_mm_id(post_id));
    assert_eq!(parsed.delete_at, 1_739_600_000_000);
    assert!(parsed.is_pinned);
}

#[test]
fn mm_post_serialization_includes_is_pinned_and_posted_edited_mappings_preserve_it() {
    let channel_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let post_id = Uuid::new_v4();

    let serialized = mm_post_value("pinned", channel_id, user_id);
    assert_eq!(serialized["is_pinned"], serde_json::json!(false));

    let mut legacy = serialized;
    legacy
        .as_object_mut()
        .expect("post object")
        .remove("is_pinned");
    let without_field: mm::Post =
        serde_json::from_value(legacy).expect("legacy post payload should parse");
    assert!(
        !without_field.is_pinned,
        "missing is_pinned defaults to false"
    );

    let mut pinned = without_field;
    pinned.is_pinned = true;

    let posted = mm::PostedData {
        post: pinned.clone(),
        channel_display_name: "Town Square".to_string(),
        channel_name: "town-square".to_string(),
        channel_type: "O".to_string(),
        sender_name: "alice".to_string(),
        team_id: String::new(),
    };
    let posted_env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "posted".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: serde_json::to_value(posted).expect("posted data should serialize"),
        broadcast: None,
    };
    let mapped_posted = map_envelope_to_mm(&posted_env).expect("posted should map");
    let posted_json = mapped_posted.data["post"]
        .as_str()
        .expect("posted should embed a JSON post");
    let parsed_posted: mm::Post =
        serde_json::from_str(posted_json).expect("embedded posted post parses");
    assert!(parsed_posted.is_pinned);
    assert_eq!(parsed_posted.id, pinned.id);

    let edited_env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "post_edited".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: post_response_value(post_id, channel_id, user_id, true, None),
        broadcast: None,
    };
    let mapped_edited = map_envelope_to_mm(&edited_env).expect("post_edited should map");
    let edited_json = mapped_edited.data["post"]
        .as_str()
        .expect("edited should embed a JSON post");
    let parsed_edited: mm::Post =
        serde_json::from_str(edited_json).expect("embedded edited post parses");
    assert_eq!(parsed_edited.id, encode_mm_id(post_id));
    assert!(parsed_edited.is_pinned);
}
