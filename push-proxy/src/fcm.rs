//! Firebase Cloud Messaging (FCM) for Android pushes
//!
//! Handles sending push notifications to Android devices via FCM HTTP v1 API.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tracing::{info, warn};

/// Push notification payload from RustChat backend
#[derive(Debug, Serialize, Deserialize)]
pub struct PushPayload {
    pub token: String,
    pub title: String,
    pub body: String,
    pub data: PushData,
}

/// Data payload sent to mobile clients
#[derive(Debug, Serialize, Deserialize)]
pub struct PushData {
    pub channel_id: String,
    pub post_id: String,
    #[serde(rename = "type")]
    pub r#type: String, // "message", "clear", "session"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sub_type: Option<String>, // "calls" for call notifications
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_crt_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_url: Option<String>,
    /// Call UUID for VoIP pushes (iOS CallKit)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_uuid: Option<String>,
}

/// Build the full FCM HTTP v1 request body (`{"message": ...}`).
///
/// Pure payload construction so the wire shape can be unit-tested without
/// Firebase credentials or network access.
pub(crate) fn build_fcm_message_payload(
    token: &str,
    title: &str,
    body: &str,
    data: &PushData,
) -> serde_json::Value {
    let is_call = data.sub_type.as_deref() == Some("calls");

    // Android config — use the mobile app's existing notification channel IDs:
    // "channel_01" = High Importance (IMPORTANCE_HIGH, plays sound)
    // "channel_02" = Min Importance (IMPORTANCE_MIN, silent)
    // For VoIP/call notifications, we use data-only messages on Android to allow
    // the app to show a full-screen incoming call UI
    let android_config = if is_call {
        serde_json::json!({
            "priority": "high",
            "ttl": "0s",
            // NO "notification" field here either - for data-only messages
            // the app will handle displaying the UI
            "direct_boot_ok": true
        })
    } else {
        serde_json::json!({
            "priority": "normal",
            "notification": {
                "channel_id": "channel_01",
                "click_action": "TOP_STORY_ACTIVITY"
            }
        })
    };

    // Build APNS config for iOS (used as fallback when APNS client is not configured)
    let mut apns_headers = serde_json::Map::new();
    apns_headers.insert(
        "apns-priority".to_string(),
        if is_call {
            serde_json::json!("10")
        } else {
            serde_json::json!("5")
        },
    );

    let apns_sound = if is_call {
        "calls_ringtone.caf"
    } else {
        "default"
    };
    let apns_config = serde_json::json!({
        "headers": apns_headers,
        "payload": {
            "aps": {
                "alert": {
                    "title": title,
                    "body": body
                },
                "sound": apns_sound,
                "badge": 1,
                "content-available": 1,
                "mutable-content": 1
            }
        }
    });

    // Build the message
    // For call notifications on Android, we MUST use data-only messages (no "notification" field)
    // This allows the app to receive the message in onMessageReceived() even when in background/killed
    // and display a full-screen incoming call UI. If we include "notification", Android will just
    // show a system tray notification and the app won't wake up to show the call UI.
    let message = if is_call {
        serde_json::json!({
            "token": token,
            // NO "notification" field - this is critical for VoIP ringing!
            "data": {
                "type": "message",
                "sub_type": "calls",
                "channel_id": data.channel_id,
                "post_id": data.post_id,
                "sender_name": data.sender_name.clone().unwrap_or_default(),
                "server_url": data.server_url.clone().unwrap_or_default(),
                "call_uuid": data.call_uuid.clone().unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                // Include title/body in data for the app to use
                "title": title,
                "body": body,
            },
            "android": android_config,
            "apns": apns_config
        })
    } else {
        serde_json::json!({
            "token": token,
            "notification": {
                "title": title,
                "body": body
            },
            "data": data,
            "android": android_config,
            "apns": apns_config
        })
    };

    serde_json::json!({ "message": message })
}

#[derive(Debug, thiserror::Error)]
pub enum FcmError {
    #[error("OAuth2 error: {0}")]
    Auth(#[from] std::io::Error),
    #[error("Firebase API error: {0}")]
    Api(String),
    #[error("Request error: {0}")]
    Request(#[from] reqwest::Error),
    #[error("Internal error: {0}")]
    Internal(String),
}

/// FCM HTTP v1 API client
pub struct FcmClient {
    client: reqwest::Client,
    project_id: String,
    authenticator: yup_oauth2::authenticator::Authenticator<
        yup_oauth2::hyper_rustls::HttpsConnector<
            hyper_util::client::legacy::connect::HttpConnector,
        >,
    >,
}

impl FcmClient {
    /// Create a new FCM client
    pub async fn new(project_id: String, key_path: PathBuf) -> Result<Self, anyhow::Error> {
        let secret = yup_oauth2::read_service_account_key(key_path).await?;
        let auth = yup_oauth2::ServiceAccountAuthenticator::builder(secret)
            .build()
            .await?;

        Ok(Self {
            client: reqwest::Client::new(),
            project_id,
            authenticator: auth,
        })
    }

    /// Send a push notification via FCM
    pub async fn send(&self, payload: PushPayload) -> Result<(), FcmError> {
        info!(token_prefix = %&payload.token[..20.min(payload.token.len())], "Getting OAuth token for FCM");

        let token = self
            .authenticator
            .token(&["https://www.googleapis.com/auth/cloud-platform"])
            .await
            .map_err(|e| FcmError::Internal(format!("Failed to get OAuth token: {}", e)))?;

        info!("OAuth token obtained, building FCM message");

        let url = format!(
            "https://fcm.googleapis.com/v1/projects/{}/messages:send",
            self.project_id
        );

        let fcm_message = self.build_fcm_message(payload);

        info!("FCM message built, sending to FCM API");

        let response = self
            .client
            .post(&url)
            .bearer_auth(token.token().unwrap_or_default())
            .json(&fcm_message)
            .send()
            .await?;

        let status = response.status();
        info!(status = %status, "Received FCM API response");

        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            warn!(status = %status, body = %body, "FCM API error");
            return Err(FcmError::Api(format!("Status {}: {}", status, body)));
        }

        info!("Successfully sent notification to FCM");
        Ok(())
    }

    /// Build FCM message with proper Android and APNS configuration
    fn build_fcm_message(&self, payload: PushPayload) -> serde_json::Value {
        let is_call = payload.data.sub_type.as_deref() == Some("calls");
        info!(is_call = is_call, sub_type = ?payload.data.sub_type, "Building FCM message");
        build_fcm_message_payload(&payload.token, &payload.title, &payload.body, &payload.data)
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    fn base_data() -> PushData {
        PushData {
            channel_id: "channel-encoded-id".to_string(),
            post_id: "post-encoded-id".to_string(),
            r#type: "message".to_string(),
            sub_type: None,
            version: None,
            sender_id: None,
            sender_name: None,
            is_crt_enabled: None,
            server_url: None,
            call_uuid: None,
        }
    }

    #[test]
    fn standard_message_payload_shape_and_optional_fields() {
        let mut data = base_data();
        data.version = Some("2".to_string());
        data.sender_id = Some("sender-id".to_string());
        data.sender_name = Some("Alice".to_string());
        data.is_crt_enabled = Some(false);
        data.server_url = Some("https://chat.example.test".to_string());

        let payload = build_fcm_message_payload("fcm-token", "Alice in Town", "Hello", &data);
        let message = &payload["message"];
        assert_eq!(message["token"], "fcm-token");
        assert_eq!(message["notification"]["title"], "Alice in Town");
        assert_eq!(message["notification"]["body"], "Hello");

        let serialized_data = &message["data"];
        assert_eq!(serialized_data["type"], "message");
        assert_eq!(serialized_data["channel_id"], "channel-encoded-id");
        assert_eq!(serialized_data["post_id"], "post-encoded-id");
        assert_eq!(serialized_data["version"], "2");
        assert_eq!(serialized_data["sender_id"], "sender-id");
        assert_eq!(serialized_data["sender_name"], "Alice");
        assert_eq!(serialized_data["is_crt_enabled"], false);
        assert_eq!(serialized_data["server_url"], "https://chat.example.test");
        assert!(serialized_data.get("sub_type").is_none());
        assert!(serialized_data.get("call_uuid").is_none());

        let android = &message["android"];
        assert_eq!(android["priority"], "normal");
        assert_eq!(android["notification"]["channel_id"], "channel_01");
        assert_eq!(
            android["notification"]["click_action"],
            "TOP_STORY_ACTIVITY"
        );
        assert!(android.get("ttl").is_none());
        assert!(android.get("direct_boot_ok").is_none());

        let apns = &message["apns"];
        assert_eq!(apns["headers"]["apns-priority"], "5");
        let aps = &apns["payload"]["aps"];
        assert_eq!(aps["alert"]["title"], "Alice in Town");
        assert_eq!(aps["alert"]["body"], "Hello");
        assert_eq!(aps["sound"], "default");
        assert_eq!(aps["badge"], 1);
        assert_eq!(aps["content-available"], 1);
        assert_eq!(aps["mutable-content"], 1);
    }

    #[test]
    fn standard_message_omits_absent_optional_fields() {
        let data = base_data();
        let payload = build_fcm_message_payload("token", "Title", "Body", &data);
        let message = &payload["message"];

        assert!(message.get("notification").is_some());
        let serialized_data = &message["data"];
        assert_eq!(serialized_data["type"], "message");
        assert_eq!(serialized_data["channel_id"], "channel-encoded-id");
        assert_eq!(serialized_data["post_id"], "post-encoded-id");
        for field in [
            "sub_type",
            "version",
            "sender_id",
            "sender_name",
            "is_crt_enabled",
            "server_url",
            "call_uuid",
        ] {
            assert!(
                serialized_data.get(field).is_none(),
                "{field} should be omitted when absent"
            );
        }
    }

    #[test]
    fn standard_message_serializes_non_call_sub_type() {
        let mut data = base_data();
        data.sub_type = Some("thread".to_string());

        let payload = build_fcm_message_payload("token", "Title", "Body", &data);
        let message = &payload["message"];
        assert!(message.get("notification").is_some());
        assert_eq!(message["data"]["sub_type"], "thread");
        assert_eq!(message["android"]["priority"], "normal");
    }

    #[test]
    fn call_payload_is_data_only_with_expected_configs() {
        let mut data = base_data();
        data.sub_type = Some("calls".to_string());
        data.version = Some("2".to_string());
        data.sender_id = Some("caller-id".to_string());
        data.sender_name = Some("Bob".to_string());
        data.server_url = Some("https://chat.example.test".to_string());
        data.call_uuid = Some("call-uuid-preserved".to_string());

        let payload = build_fcm_message_payload(
            "fcm-token",
            "Incoming call from Bob",
            "Tap to answer",
            &data,
        );
        let message = &payload["message"];
        assert_eq!(message["token"], "fcm-token");
        assert!(
            message.get("notification").is_none(),
            "call push must be data-only"
        );

        let message_data = &message["data"];
        assert_eq!(message_data["type"], "message");
        assert_eq!(message_data["sub_type"], "calls");
        assert_eq!(message_data["channel_id"], "channel-encoded-id");
        assert_eq!(message_data["post_id"], "post-encoded-id");
        assert_eq!(message_data["sender_name"], "Bob");
        assert_eq!(message_data["server_url"], "https://chat.example.test");
        assert_eq!(message_data["call_uuid"], "call-uuid-preserved");
        assert_eq!(message_data["title"], "Incoming call from Bob");
        assert_eq!(message_data["body"], "Tap to answer");
        assert!(message_data.get("version").is_none());
        assert!(message_data.get("sender_id").is_none());

        let android = &message["android"];
        assert_eq!(android["priority"], "high");
        assert_eq!(android["ttl"], "0s");
        assert_eq!(android["direct_boot_ok"], true);
        assert!(android.get("notification").is_none());

        let apns = &message["apns"];
        assert_eq!(apns["headers"]["apns-priority"], "10");
        let aps = &apns["payload"]["aps"];
        assert_eq!(aps["alert"]["title"], "Incoming call from Bob");
        assert_eq!(aps["alert"]["body"], "Tap to answer");
        assert_eq!(aps["sound"], "calls_ringtone.caf");
        assert_eq!(aps["badge"], 1);
        assert_eq!(aps["content-available"], 1);
        assert_eq!(aps["mutable-content"], 1);
    }

    #[test]
    fn call_payload_generates_uuid_and_defaults_when_missing() {
        let mut data = base_data();
        data.sub_type = Some("calls".to_string());

        let payload = build_fcm_message_payload("token", "Incoming call", "Tap to answer", &data);
        let message_data = &payload["message"]["data"];

        assert_eq!(message_data["sender_name"], "");
        assert_eq!(message_data["server_url"], "");
        let call_uuid = message_data["call_uuid"]
            .as_str()
            .expect("call_uuid should be a string");
        assert!(!call_uuid.is_empty());
        assert!(
            uuid::Uuid::parse_str(call_uuid).is_ok(),
            "generated call_uuid must be a valid UUID, got {call_uuid}"
        );
    }
}
