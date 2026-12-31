//! Unit tests for push notification payload construction.
//!
//! Kept in a submodule so the production module stays within the RI-C05
//! module-growth tripwire.

use super::*;

#[test]
fn test_build_fcm_message() {
    let notification = PushNotification {
        device_token: "test_token".to_string(),
        platform: "android".to_string(),
        title: "Test Title".to_string(),
        body: "Test Body".to_string(),
        data: serde_json::json!({"key": "value"}),
        priority: PushPriority::High,
        sound: Some("default".to_string()),
        badge: Some(1),
        category: None,
        notification_type: NotificationType::Message,
    };

    let fcm_message = build_fcm_message(&notification);
    assert_eq!(fcm_message.message.token, "test_token");
    assert!(fcm_message.message.android.is_some());
}

#[test]
fn test_proxy_post_id_prefers_post_id_over_call_id() {
    let data = serde_json::json!({
        "post_id": "encoded-post-id",
        "call_id": "raw-call-uuid",
    });

    assert_eq!(proxy_post_id(&data), "encoded-post-id");
}

#[test]
fn test_proxy_post_id_falls_back_to_call_id() {
    let data = serde_json::json!({ "call_id": "raw-call-uuid" });

    assert_eq!(proxy_post_id(&data), "raw-call-uuid");
}

#[test]
fn test_call_ringing_post_id_is_encoded_without_thread() {
    let call_id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let encoded = crate::mattermost_compat::id::encode_mm_id(call_id);

    let post_id = call_ringing_post_id(None, call_id);

    assert_eq!(post_id, encoded);
    assert_ne!(post_id, call_id.to_string());
}

#[test]
fn test_call_ringing_post_id_uses_thread_when_known() {
    let call_id = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let thread_id = Uuid::from_u128(0xfedc_ba98_7654_3210_fedc_ba98_7654_3210);

    let post_id = call_ringing_post_id(Some(thread_id), call_id);

    assert_eq!(
        post_id,
        crate::mattermost_compat::id::encode_mm_id(thread_id)
    );
    assert_ne!(post_id, call_id.to_string());
}

#[test]
fn test_push_payload_ids_use_mattermost_encoding() {
    let uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    let encoded = crate::mattermost_compat::id::encode_mm_id(uuid);

    // The encoder output is distinct from a raw UUID string.
    assert_ne!(encoded, uuid.to_string());
    assert_eq!(encoded.len(), 26);

    // For the same UUID, channel_id and post_id encode identically and
    // both match the Mattermost encoder.
    let (channel_id, post_id) = push_payload_ids(uuid, uuid);
    assert_eq!(channel_id, encoded);
    assert_eq!(post_id, encoded);
    assert_eq!(post_id, channel_id);

    // Distinct UUIDs each map through the encoder independently, so a
    // post deep link does not accidentally reuse the channel encoding.
    let post_uuid = Uuid::from_u128(0xfedc_ba98_7654_3210_fedc_ba98_7654_3210);
    let (_, post_id) = push_payload_ids(uuid, post_uuid);
    assert_eq!(
        post_id,
        crate::mattermost_compat::id::encode_mm_id(post_uuid)
    );
    assert_ne!(post_id, post_uuid.to_string());
    assert_ne!(post_id, channel_id);
}

#[test]
fn push_service_sources_never_log_token_prefix_or_push_title() {
    let src = include_str!("../push_notifications.rs");
    assert!(
        !src.contains("token_prefix"),
        "push_notifications.rs must not log token prefixes"
    );
    assert!(
        !src.contains("title = %title"),
        "push_notifications.rs must not log push titles"
    );
    let native_src = include_str!("../native_push.rs");
    assert!(!native_src.contains("token_prefix"));
    assert!(!native_src.contains("token = %device"));
    assert!(!native_src.contains("target_ref = %"));
}
