//! Table-driven coverage for Mattermost websocket event mappings.
//!
//! These tests live in `tests/` so the production module stays small while the
//! mapping assertions remain exhaustive.

use rustchat::api::v4::websocket::map_envelope_to_mm;
use rustchat::mattermost_compat::{id::encode_mm_id, models as mm};
use rustchat::models::{Channel, ChannelType};
use rustchat::realtime::{WsBroadcast, WsEnvelope};
use uuid::Uuid;

fn internal_channel_value(name: &str, channel_id: Uuid, team_id: Uuid) -> serde_json::Value {
    serde_json::to_value(Channel {
        id: channel_id,
        team_id,
        channel_type: ChannelType::Public,
        name: name.to_string(),
        display_name: Some(format!("{name} display")),
        purpose: Some(String::new()),
        header: Some(String::new()),
        is_archived: false,
        creator_id: Some(Uuid::new_v4()),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        deleted_at: None,
    })
    .expect("internal channel should serialize")
}

fn mm_channel_value(name: &str, channel_id: Uuid, team_id: Uuid) -> serde_json::Value {
    serde_json::to_value(mm::Channel {
        id: encode_mm_id(channel_id),
        create_at: 1_739_500_000_000,
        update_at: 1_739_500_000_000,
        delete_at: 0,
        team_id: encode_mm_id(team_id),
        channel_type: "O".to_string(),
        display_name: format!("{name} display"),
        name: name.to_string(),
        header: String::new(),
        purpose: String::new(),
        last_post_at: 0,
        total_msg_count: 0,
        extra_update_at: 0,
        creator_id: encode_mm_id(Uuid::new_v4()),
    })
    .expect("mm channel should serialize")
}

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
fn map_envelope_to_mm_maps_previously_dropped_events() {
    let channel_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let sender_id = Uuid::new_v4();

    let cases: Vec<(&str, WsEnvelope, &str)> = vec![
        (
            "channel_created",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "channel_created".to_string(),
                seq: None,
                channel_id: Some(channel_id),
                data: internal_channel_value("new-channel", channel_id, team_id),
                broadcast: Some(WsBroadcast {
                    channel_id: None,
                    team_id: Some(team_id),
                    user_id: None,
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "channel_created",
        ),
        (
            "channel_updated",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "channel_updated".to_string(),
                seq: None,
                channel_id: Some(channel_id),
                data: internal_channel_value("renamed-channel", channel_id, team_id),
                broadcast: Some(WsBroadcast {
                    channel_id: Some(channel_id),
                    team_id: Some(team_id),
                    user_id: None,
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "channel_updated",
        ),
        (
            "channel_deleted",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "channel_deleted".to_string(),
                seq: None,
                channel_id: Some(channel_id),
                data: serde_json::json!({
                    "channel_id": channel_id.to_string(),
                    "team_id": team_id.to_string(),
                    "delete_at": 1_739_600_000_000_i64,
                }),
                broadcast: Some(WsBroadcast {
                    channel_id: Some(channel_id),
                    team_id: Some(team_id),
                    user_id: None,
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "channel_deleted",
        ),
        (
            "channel_restored",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "channel_restored".to_string(),
                seq: None,
                channel_id: Some(channel_id),
                data: mm_channel_value("restored-channel", channel_id, team_id),
                broadcast: Some(WsBroadcast {
                    channel_id: Some(channel_id),
                    team_id: Some(team_id),
                    user_id: None,
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "channel_restored",
        ),
        (
            "ephemeral_message",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "ephemeral_message".to_string(),
                seq: None,
                channel_id: Some(channel_id),
                data: mm_post_value("ephemeral reply", channel_id, sender_id),
                broadcast: Some(WsBroadcast {
                    channel_id: Some(channel_id),
                    team_id: None,
                    user_id: Some(sender_id),
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "ephemeral_message",
        ),
        (
            "config_updated",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "config_updated".to_string(),
                seq: None,
                channel_id: None,
                data: serde_json::json!({
                    "category": "site",
                    "config": { "SiteName": "RustChat" },
                }),
                broadcast: None,
            },
            "config_updated",
        ),
        (
            "unread_counts_updated",
            WsEnvelope {
                msg_type: "event".to_string(),
                event: "unread_counts_updated".to_string(),
                seq: None,
                channel_id: None,
                data: serde_json::json!({
                    "channel_id": channel_id,
                    "team_id": team_id,
                    "unread_count": 7,
                }),
                broadcast: Some(WsBroadcast {
                    channel_id: None,
                    team_id: None,
                    user_id: Some(sender_id),
                    exclude_user_id: None,
                    user_ids: None,
                }),
            },
            "unread_counts_updated",
        ),
    ];

    for (name, env, expected_event) in cases {
        let mapped = map_envelope_to_mm(&env)
            .unwrap_or_else(|| panic!("{name} should map to a Mattermost event"));
        assert_eq!(mapped.event, expected_event, "{name} event name");

        match name {
            "channel_created" => {
                assert_eq!(
                    mapped.data["channel_id"],
                    serde_json::json!(encode_mm_id(channel_id)),
                    "channel_created must carry the encoded channel id"
                );
                assert_eq!(
                    mapped.data["team_id"],
                    serde_json::json!(encode_mm_id(team_id)),
                    "channel_created must carry the encoded team id"
                );
            }
            "channel_updated" => {
                let channel_json = mapped.data["channel"]
                    .as_str()
                    .expect("channel_updated must embed a JSON-encoded channel");
                let channel: mm::Channel =
                    serde_json::from_str(channel_json).expect("embedded channel should parse");
                assert_eq!(channel.id, encode_mm_id(channel_id));
                assert_eq!(channel.name, "renamed-channel");
                assert_eq!(channel.channel_type, "O");
            }
            "channel_deleted" => {
                assert_eq!(
                    mapped.data["channel_id"],
                    serde_json::json!(encode_mm_id(channel_id))
                );
                assert_eq!(
                    mapped.data["team_id"],
                    serde_json::json!(encode_mm_id(team_id))
                );
                assert_eq!(
                    mapped.data["delete_at"],
                    serde_json::json!(1_739_600_000_000_i64),
                    "channel_deleted must carry the persisted delete timestamp in milliseconds"
                );
                assert_eq!(mapped.broadcast.channel_id, encode_mm_id(channel_id));
            }
            "channel_restored" => {
                assert_eq!(
                    mapped.data["channel_id"],
                    serde_json::json!(encode_mm_id(channel_id))
                );
            }
            "ephemeral_message" => {
                let post_json = mapped.data["post"]
                    .as_str()
                    .expect("ephemeral_message must embed a JSON-encoded post");
                let post: mm::Post =
                    serde_json::from_str(post_json).expect("embedded post should parse");
                assert_eq!(post.message, "ephemeral reply");
                assert_eq!(post.post_type, "ephemeral");
                assert_eq!(post.channel_id, encode_mm_id(channel_id));
                assert_eq!(post.user_id, encode_mm_id(sender_id));
            }
            "config_updated" => {
                assert_eq!(mapped.data["category"], "site");
                assert_eq!(mapped.data["config"]["SiteName"], "RustChat");
            }
            "unread_counts_updated" => {
                assert_eq!(
                    mapped.data["channel_id"],
                    serde_json::json!(channel_id),
                    "extension events keep internal UUIDs for the SPA unread store"
                );
                assert_eq!(mapped.data["team_id"], serde_json::json!(team_id));
                assert_eq!(mapped.data["unread_count"], 7);
            }
            other => panic!("unhandled case {other}"),
        }
    }
}

#[test]
fn calls_signal_uses_custom_passthrough_unchanged() {
    let channel_id = Uuid::new_v4();
    let signal = serde_json::json!({
        "type": "ice-candidate",
        "candidate": "candidate:1 1 udp 1 127.0.0.1 5000 typ host",
    });
    let data = serde_json::json!({
        "connID": "session-1",
        "conn_id": "session-1",
        "data": signal.to_string(),
        "signal": signal,
        "channel_id": encode_mm_id(channel_id),
    });
    let env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "custom_com.mattermost.calls_signal".to_string(),
        seq: None,
        channel_id: Some(channel_id),
        data: data.clone(),
        broadcast: Some(WsBroadcast {
            channel_id: None,
            team_id: None,
            user_id: Some(Uuid::new_v4()),
            exclude_user_id: None,
            user_ids: None,
        }),
    };

    let mapped = map_envelope_to_mm(&env).expect("calls signal should pass through");
    assert_eq!(mapped.event, "custom_com.mattermost.calls_signal");
    assert_eq!(
        mapped.data, data,
        "custom_ passthrough must not rewrite the calls signal payload"
    );
}

#[test]
fn map_envelope_to_mm_returns_none_for_unknown_events() {
    let env = WsEnvelope {
        msg_type: "event".to_string(),
        event: "definitely_not_a_mapped_event".to_string(),
        seq: None,
        channel_id: None,
        data: serde_json::json!({}),
        broadcast: None,
    };

    assert!(map_envelope_to_mm(&env).is_none());
}
