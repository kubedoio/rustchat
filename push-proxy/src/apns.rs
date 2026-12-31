//! Apple Push Notification Service (APNS) for VoIP pushes
//!
//! Handles sending VoIP push notifications to iOS devices via APNS HTTP/2 API.
//! Uses JWT-based authentication (recommended by Apple).

use serde::Serialize;
use std::path::PathBuf;
use tracing::{info, warn};

/// APNS VoIP push payload
#[derive(Debug, Serialize)]
pub struct ApnsVoipPayload {
    /// APNS topic (bundle ID + ".voip" suffix)
    pub topic: String,
    /// Device token
    pub device_token: String,
    /// Call UUID (required for CallKit)
    pub call_uuid: String,
    /// Caller name to display
    pub caller_name: String,
    /// Channel ID for navigation
    pub channel_id: String,
    /// Server URL so app knows which server
    pub server_url: String,
    /// Handle type (phone number, email, or generic)
    pub handle_type: String,
    /// Has video
    pub has_video: bool,
}

/// APNS standard notification payload
#[derive(Debug, Serialize)]
pub struct ApnsMessagePayload {
    /// APNS topic (bundle ID without ".voip")
    pub topic: String,
    /// Device token
    pub device_token: String,
    /// Notification title
    pub title: String,
    /// Notification body
    pub body: String,
    /// Channel ID for navigation
    pub channel_id: String,
    /// Post ID for navigation
    pub post_id: String,
    /// Server URL so app knows which server
    pub server_url: String,
    /// Notification type
    pub notification_type: String,
    /// Optional sub_type (e.g. "calls")
    pub sub_type: Option<String>,
    /// Optional sender name
    pub sender_name: Option<String>,
    /// Optional CRT flag
    pub is_crt_enabled: Option<bool>,
}

/// APNS configuration
#[derive(Debug, Clone)]
pub struct ApnsConfig {
    /// Path to the APNS auth key (.p8 file)
    pub key_path: PathBuf,
    /// Key ID from Apple Developer Portal
    pub key_id: String,
    /// Team ID from Apple Developer Portal
    pub team_id: String,
    /// Bundle identifier
    pub bundle_id: String,
    /// APNS server environment
    pub server: ApnsServer,
}

/// APNS server environment
#[derive(Debug, Clone, Copy)]
pub enum ApnsServer {
    /// Production server
    Production,
    /// Development/Sandbox server
    Development,
}

impl ApnsServer {
    pub fn url(&self) -> &'static str {
        match self {
            ApnsServer::Production => "https://api.push.apple.com",
            ApnsServer::Development => "https://api.development.push.apple.com",
        }
    }
}

/// Build the APNS VoIP payload JSON.
///
/// Pure payload construction so the wire shape can be unit-tested without
/// Apple credentials or network access.
pub(crate) fn build_voip_payload(payload: &ApnsVoipPayload) -> serde_json::Value {
    // This format is required for CallKit integration.
    serde_json::json!({
        "aps": {
            "alert": {
                "title": &payload.caller_name,
                "body": "Incoming call"
            },
            "sound": "calls_ringtone.caf",
            "badge": 1,
            "content-available": 1,
            "mutable-content": 1
        },
        // Custom data for the app
        "data": {
            "type": "call",
            "call_uuid": &payload.call_uuid,
            "caller_name": &payload.caller_name,
            "channel_id": &payload.channel_id,
            "server_url": &payload.server_url,
            "has_video": payload.has_video,
            "is_voip": true
        }
    })
}

/// Build the standard APNS alert payload JSON.
pub(crate) fn build_message_payload(payload: &ApnsMessagePayload) -> serde_json::Value {
    let mut apns_payload = serde_json::json!({
        "aps": {
            "alert": {
                "title": &payload.title,
                "body": &payload.body
            },
            "sound": "default",
            "badge": 1,
            "content-available": 1,
            "mutable-content": 1
        },
        "type": &payload.notification_type,
        "version": "2",
        "channel_id": &payload.channel_id,
        "post_id": &payload.post_id,
        "server_url": &payload.server_url,
    });

    if let Some(sub_type) = &payload.sub_type {
        apns_payload["sub_type"] = serde_json::Value::String(sub_type.clone());
    }
    if let Some(sender_name) = &payload.sender_name {
        apns_payload["sender_name"] = serde_json::Value::String(sender_name.clone());
    }
    if let Some(is_crt_enabled) = payload.is_crt_enabled {
        apns_payload["is_crt_enabled"] = serde_json::Value::Bool(is_crt_enabled);
    }

    apns_payload
}

#[derive(Debug, thiserror::Error)]
pub enum ApnsError {
    #[error("Certificate/Key error: {0}")]
    Certificate(String),
    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("APNS error: {0}")]
    Apns(String),
    #[error("Invalid device token")]
    InvalidToken,
    #[error("JWT error: {0}")]
    Jwt(String),
}

/// JWT claims for APNS authentication
#[derive(Debug, Serialize)]
struct ApnsJwtClaims {
    /// Issuer (Team ID)
    iss: String,
    /// Issued at (Unix timestamp)
    iat: i64,
}

/// A currently valid APNS JWT and when it expires.
struct ApnsAuthToken {
    jwt: String,
    expires_at: chrono::DateTime<chrono::Utc>,
}

/// APNS HTTP/2 client for VoIP pushes
pub struct ApnsClient {
    http_client: reqwest::Client,
    /// APNS configuration
    pub config: ApnsConfig,
    /// JWT authentication token, refreshed on demand before it expires.
    ///
    /// Apple rejects provider JWTs whose `iat` is stale (~1h validity). The
    /// token is minted once at startup and must be reissued during long
    /// process uptimes, otherwise every APNS push fails after the first
    /// hour. Guarded by an async mutex because the send paths take `&self`.
    token: tokio::sync::Mutex<ApnsAuthToken>,
}

impl ApnsClient {
    /// Create a new APNS client with JWT authentication
    pub async fn new(config: ApnsConfig) -> Result<Self, ApnsError> {
        // Build HTTP/2 client
        let http_client = reqwest::Client::builder()
            .http2_prior_knowledge()
            .build()
            .map_err(ApnsError::Network)?;

        // Generate initial JWT token
        let (jwt, expires_at) = generate_jwt_token(&config).await?;

        info!(
            bundle_id = %config.bundle_id,
            server = ?config.server,
            "APNS client initialized for VoIP pushes"
        );

        Ok(Self {
            http_client,
            config,
            token: tokio::sync::Mutex::new(ApnsAuthToken { jwt, expires_at }),
        })
    }

    /// Return a valid JWT, reissuing it when it expires within 5 minutes.
    async fn valid_auth_token(&self) -> Result<String, ApnsError> {
        /// Reissue this long before expiry so an in-flight request never
        /// carries an expired token.
        const REFRESH_MARGIN: chrono::TimeDelta = chrono::TimeDelta::minutes(5);

        let mut token = self.token.lock().await;
        if chrono::Utc::now() + REFRESH_MARGIN >= token.expires_at {
            info!("Refreshing APNS JWT (current token expiring soon)");
            let (jwt, expires_at) = generate_jwt_token(&self.config).await?;
            token.jwt = jwt;
            token.expires_at = expires_at;
        }
        Ok(token.jwt.clone())
    }

    /// Send a VoIP push notification
    ///
    /// # Important
    /// This must complete within milliseconds or iOS will terminate the app.
    pub async fn send_voip_push(&self, payload: ApnsVoipPayload) -> Result<(), ApnsError> {
        let url = format!(
            "{}/3/device/{}",
            self.config.server.url(),
            payload.device_token
        );

        // Build the APNS payload
        let apns_payload = build_voip_payload(&payload);

        // Send the request with JWT authentication (refreshed on demand)
        let auth_token = self.valid_auth_token().await?;
        let response = self
            .http_client
            .post(&url)
            .header("authorization", format!("bearer {}", auth_token))
            .header("apns-topic", &payload.topic)
            .header("apns-push-type", "voip")
            .header("apns-priority", "10") // Immediate delivery
            .json(&apns_payload)
            .send()
            .await?;

        let status = response.status();

        if status.is_success() {
            info!("VoIP push sent successfully");
            Ok(())
        } else {
            let body = response.text().await.unwrap_or_default();

            // Invalid token / topic-token mismatch cases from APNS.
            if status.as_u16() == 410 || (status.as_u16() == 400 && is_invalid_token_reason(&body))
            {
                warn!(status = %status, "APNS token is no longer valid");
                return Err(ApnsError::InvalidToken);
            }

            warn!(status = %status, body = %body, "APNS error");
            Err(ApnsError::Apns(format!("HTTP {}: {}", status, body)))
        }
    }

    /// Send a standard APNS push notification.
    pub async fn send_message_push(&self, payload: ApnsMessagePayload) -> Result<(), ApnsError> {
        let url = format!(
            "{}/3/device/{}",
            self.config.server.url(),
            payload.device_token
        );

        let apns_payload = build_message_payload(&payload);

        let auth_token = self.valid_auth_token().await?;
        let response = self
            .http_client
            .post(&url)
            .header("authorization", format!("bearer {}", auth_token))
            .header("apns-topic", &payload.topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .json(&apns_payload)
            .send()
            .await?;

        let status = response.status();
        if status.is_success() {
            info!("Standard APNS push sent successfully");
            Ok(())
        } else {
            let body = response.text().await.unwrap_or_default();
            if status.as_u16() == 410 || (status.as_u16() == 400 && is_invalid_token_reason(&body))
            {
                warn!(status = %status, "APNS token is no longer valid");
                return Err(ApnsError::InvalidToken);
            }

            warn!(status = %status, body = %body, "APNS error");
            Err(ApnsError::Apns(format!("HTTP {}: {}", status, body)))
        }
    }

    /// Send a native generic alert push via APNS (`apns-push-type: alert`,
    /// `apns-priority: 10`). Payload never carries preview or routing fields.
    pub async fn send_native_push(
        &self,
        device_token: &str,
        topic: &str,
        target_ref: Option<&str>,
    ) -> Result<(), ApnsError> {
        let url = format!("{}/3/device/{}", self.config.server.url(), device_token);
        let apns_payload = build_native_alert_payload(target_ref);
        let auth_token = self.valid_auth_token().await?;
        let response = self
            .http_client
            .post(&url)
            .header("authorization", format!("bearer {}", auth_token))
            .header("apns-topic", topic)
            .header("apns-push-type", "alert")
            .header("apns-priority", "10")
            .json(&apns_payload)
            .send()
            .await?;

        let status = response.status();
        if status.is_success() {
            info!("Native APNS push sent successfully");
            Ok(())
        } else {
            let body = response.text().await.unwrap_or_default();
            if status.as_u16() == 410 || (status.as_u16() == 400 && is_invalid_token_reason(&body))
            {
                warn!(status = %status, "APNS token is no longer valid");
                return Err(ApnsError::InvalidToken);
            }
            warn!(status = %status, body = %body, "APNS error");
            Err(ApnsError::Apns(format!("HTTP {}: {}", status, body)))
        }
    }
}

fn is_invalid_token_reason(body: &str) -> bool {
    let body_lc = body.to_lowercase();
    body_lc.contains("baddevicetoken")
        || body_lc.contains("devicetokennotfortopic")
        || body_lc.contains("unregistered")
}

/// Generate JWT token for APNS authentication
async fn generate_jwt_token(
    config: &ApnsConfig,
) -> Result<(String, chrono::DateTime<chrono::Utc>), ApnsError> {
    use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};

    // Read the private key
    let key_content = tokio::fs::read_to_string(&config.key_path)
        .await
        .map_err(|e| ApnsError::Certificate(format!("Failed to read APNS key: {}", e)))?;

    let now = chrono::Utc::now();
    let expires_at = now + chrono::Duration::hours(1); // Token valid for 1 hour

    let claims = ApnsJwtClaims {
        iss: config.team_id.clone(),
        iat: now.timestamp(),
    };

    let header = Header {
        alg: Algorithm::ES256,
        kid: Some(config.key_id.clone()),
        ..Default::default()
    };

    let key = EncodingKey::from_ec_pem(key_content.as_bytes())
        .map_err(|e| ApnsError::Jwt(format!("Failed to parse key: {}", e)))?;

    let token = encode(&header, &claims, &key)
        .map_err(|e| ApnsError::Jwt(format!("Failed to encode JWT: {}", e)))?;

    Ok((token, expires_at))
}

/// Build the native generic APNs body: fixed alert + sound, optional target_ref.
pub(crate) fn build_native_alert_payload(target_ref: Option<&str>) -> serde_json::Value {
    let mut payload = serde_json::json!({
        "aps": {
            "alert": {
                "title": "RustChat",
                "body": "New RustChat activity"
            },
            "sound": "default"
        }
    });
    if let Some(target_ref) = target_ref {
        payload["target_ref"] = serde_json::Value::String(target_ref.to_string());
    }
    payload
}

/// Resolve native alert topic from server config only (`APNS_LITE_BUNDLE_ID`
/// override or fallback `APNS_BUNDLE_ID`). Never taken from request input.
pub(crate) fn build_lite_alert_topic(bundle_id: &str, lite_bundle_id: Option<&str>) -> String {
    match lite_bundle_id.map(str::trim).filter(|id| !id.is_empty()) {
        Some(lite_id) => build_alert_topic(lite_id),
        None => build_alert_topic(bundle_id),
    }
}

/// Parse APNS topic from bundle ID
pub fn build_voip_topic(bundle_id: &str) -> String {
    if bundle_id.ends_with(".voip") {
        bundle_id.to_string()
    } else {
        format!("{}.voip", bundle_id)
    }
}

/// Build standard APNS topic (bundle ID without ".voip" suffix).
pub fn build_alert_topic(bundle_id: &str) -> String {
    bundle_id.trim_end_matches(".voip").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_voip_topic() {
        assert_eq!(
            build_voip_topic("com.rustchat.app"),
            "com.rustchat.app.voip"
        );
        assert_eq!(
            build_voip_topic("com.rustchat.app.voip"),
            "com.rustchat.app.voip"
        );
    }

    #[test]
    fn test_build_alert_topic() {
        assert_eq!(build_alert_topic("com.rustchat.app"), "com.rustchat.app");
        assert_eq!(
            build_alert_topic("com.rustchat.app.voip"),
            "com.rustchat.app"
        );
    }
}

#[cfg(test)]
mod payload_tests {
    use super::*;

    fn voip_payload() -> ApnsVoipPayload {
        ApnsVoipPayload {
            topic: "com.rustchat.app.voip".to_string(),
            device_token: "device-token".to_string(),
            call_uuid: "call-uuid-123".to_string(),
            caller_name: "Alice".to_string(),
            channel_id: "channel-encoded-id".to_string(),
            server_url: "https://chat.example.test".to_string(),
            handle_type: "generic".to_string(),
            has_video: true,
        }
    }

    fn message_payload() -> ApnsMessagePayload {
        ApnsMessagePayload {
            topic: "com.rustchat.app".to_string(),
            device_token: "device-token".to_string(),
            title: "Alice in Town".to_string(),
            body: "Hello".to_string(),
            channel_id: "channel-encoded-id".to_string(),
            post_id: "post-encoded-id".to_string(),
            server_url: "https://chat.example.test".to_string(),
            notification_type: "message".to_string(),
            sub_type: None,
            sender_name: None,
            is_crt_enabled: None,
        }
    }

    #[test]
    fn voip_payload_shape() {
        let payload = build_voip_payload(&voip_payload());
        let aps = &payload["aps"];
        assert_eq!(aps["alert"]["title"], "Alice");
        assert_eq!(aps["alert"]["body"], "Incoming call");
        assert_eq!(aps["sound"], "calls_ringtone.caf");
        assert_eq!(aps["badge"], 1);
        assert_eq!(aps["content-available"], 1);
        assert_eq!(aps["mutable-content"], 1);

        let data = &payload["data"];
        assert_eq!(data["type"], "call");
        assert_eq!(data["call_uuid"], "call-uuid-123");
        assert_eq!(data["caller_name"], "Alice");
        assert_eq!(data["channel_id"], "channel-encoded-id");
        assert_eq!(data["server_url"], "https://chat.example.test");
        assert_eq!(data["has_video"], true);
        assert_eq!(data["is_voip"], true);
        assert!(payload.get("version").is_none());
    }

    #[test]
    fn message_payload_shape_without_optional_fields() {
        let payload = build_message_payload(&message_payload());
        let aps = &payload["aps"];
        assert_eq!(aps["alert"]["title"], "Alice in Town");
        assert_eq!(aps["alert"]["body"], "Hello");
        assert_eq!(aps["sound"], "default");
        assert_eq!(aps["badge"], 1);
        assert_eq!(aps["content-available"], 1);
        assert_eq!(aps["mutable-content"], 1);

        assert_eq!(payload["type"], "message");
        assert_eq!(payload["version"], "2");
        assert_eq!(payload["channel_id"], "channel-encoded-id");
        assert_eq!(payload["post_id"], "post-encoded-id");
        assert_eq!(payload["server_url"], "https://chat.example.test");
        assert!(payload.get("sub_type").is_none());
        assert!(payload.get("sender_name").is_none());
        assert!(payload.get("is_crt_enabled").is_none());
        assert!(payload.get("data").is_none());
    }

    #[test]
    fn message_payload_includes_present_optional_fields() {
        let mut payload = message_payload();
        payload.sub_type = Some("calls".to_string());
        payload.sender_name = Some("Alice".to_string());
        payload.is_crt_enabled = Some(false);

        let built = build_message_payload(&payload);
        assert_eq!(built["sub_type"], "calls");
        assert_eq!(built["sender_name"], "Alice");
        assert_eq!(built["is_crt_enabled"], false);
        assert!(built.get("is_crt_enabled").is_some());
        assert_eq!(built["version"], "2");
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    /// Generate a throwaway P-256 key at test runtime and write it as PKCS#8
    /// PEM. The key is never hardcoded (secret scanners flag embedded
    /// private keys, and committing key material is bad hygiene regardless).
    fn write_test_key(path: &std::path::Path) {
        use p256::ecdsa::SigningKey;
        use p256::elliptic_curve::rand_core::OsRng;
        use p256::pkcs8::{EncodePrivateKey, LineEnding};

        let signing_key = SigningKey::random(&mut OsRng);
        let pem = signing_key
            .to_pkcs8_pem(LineEnding::LF)
            .expect("encode test key as PKCS#8 PEM");
        std::fs::write(path, pem.as_str()).expect("write test key");
    }

    async fn test_client() -> ApnsClient {
        let key_path = std::env::temp_dir().join(format!(
            "rustchat_push_proxy_test_apns_key_{}.pem",
            std::process::id()
        ));
        write_test_key(&key_path);
        ApnsClient::new(ApnsConfig {
            key_path: key_path.clone(),
            key_id: "TESTKEY1234".to_string(),
            team_id: "TEAM123456".to_string(),
            bundle_id: "com.example.rustchat.test".to_string(),
            server: ApnsServer::Development,
        })
        .await
        .expect("client should initialize with a valid key")
    }

    #[tokio::test]
    async fn fresh_token_is_reused_within_validity() {
        let client = test_client().await;
        let first = client.valid_auth_token().await.expect("valid token");
        let second = client.valid_auth_token().await.expect("valid token");
        // No reissue while far from expiry.
        assert_eq!(first, second);
    }

    #[tokio::test]
    async fn expired_token_is_reissued() {
        let client = test_client().await;
        let original_expiry = client.token.lock().await.expires_at;

        // Simulate the process outliving the token: age it past expiry.
        {
            let mut token = client.token.lock().await;
            token.expires_at = chrono::Utc::now() - chrono::TimeDelta::minutes(1);
        }

        let refreshed = client.valid_auth_token().await.expect("refreshed token");
        let token = client.token.lock().await;
        assert!(
            token.expires_at > chrono::Utc::now() + chrono::TimeDelta::minutes(50),
            "reissued token must carry a fresh ~1h validity, got {:?}",
            token.expires_at
        );
        assert!(
            token.expires_at > original_expiry,
            "expiry must have been recomputed by the refresh path"
        );
        // The refreshed JWT may be byte-identical to the original when both
        // are minted within the same second (iat has second resolution and
        // ES256 signing is deterministic); the refreshed expiry above is the
        // proof the reissue branch executed.
        assert!(!refreshed.is_empty());
    }

    #[test]
    fn native_alert_payload_exact_shape() {
        let with_ref = build_native_alert_payload(Some("Ref_123-abc"));
        assert_eq!(
            with_ref,
            serde_json::json!({
                "aps": {
                    "alert": {"title": "RustChat", "body": "New RustChat activity"},
                    "sound": "default"
                },
                "target_ref": "Ref_123-abc"
            })
        );
        let no_ref = build_native_alert_payload(None);
        assert_eq!(
            no_ref,
            serde_json::json!({
                "aps": {
                    "alert": {"title": "RustChat", "body": "New RustChat activity"},
                    "sound": "default"
                }
            })
        );
        for bad in [
            "badge",
            "content-available",
            "mutable-content",
            "thread-id",
            "type",
            "version",
            "channel_id",
            "post_id",
            "server_url",
            "sender_name",
        ] {
            assert!(!serde_json::to_string(&no_ref).unwrap().contains(bad));
        }
    }

    #[test]
    fn lite_alert_topic_uses_lite_override_else_bundle_id() {
        assert_eq!(
            build_lite_alert_topic("com.legacy.app", Some("io.rustchat.lite.ios")),
            "io.rustchat.lite.ios"
        );
        assert_eq!(
            build_lite_alert_topic("com.legacy.app", Some("")),
            "com.legacy.app"
        );
        assert_eq!(
            build_lite_alert_topic("com.legacy.app", Some("   ")),
            "com.legacy.app"
        );
        assert_eq!(
            build_lite_alert_topic("com.legacy.app", None),
            "com.legacy.app"
        );
        assert_eq!(
            build_lite_alert_topic("com.legacy.app", Some(" io.rustchat.lite.ios.voip ")),
            "io.rustchat.lite.ios"
        );
    }
}
