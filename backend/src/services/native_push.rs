//! Native Lite push delivery for Proposed ADR-012 / issue #580 (staged).
//!
//! Builds preview-free generic notifications carrying only an opaque,
//! session-bound `target_ref` (or no target when IDs cannot be resolved).
//! Legacy `PushProxyPayload` and direct-FCM preview builders are never reused
//! on this path. Raw target refs are never stored or logged; only their
//! SHA-256 hex hashes are persisted.

use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::time::Duration;
use uuid::Uuid;

use super::push_notifications::{get_push_proxy_url, outbound_retry_config};
use crate::api::AppState;
use crate::mattermost_compat::id::parse_mm_or_uuid;
use crate::middleware::reliability::send_reqwest_with_retry;
use crate::repositories::session_repository::SessionRepository;

pub(crate) const NATIVE_PROFILE: &str = "native_generic_v1";

fn parse_native_push_enabled(raw: Option<&str>) -> bool {
    match raw.map(|s| s.trim().to_ascii_lowercase()) {
        Some(v) => matches!(v.as_str(), "1" | "true" | "yes" | "on"),
        None => false,
    }
}

pub fn native_push_enabled() -> bool {
    parse_native_push_enabled(std::env::var("NATIVE_PUSH_ENABLED").ok().as_deref())
}
pub(crate) const GENERIC_TITLE: &str = "RustChat";
pub(crate) const GENERIC_BODY: &str = "New RustChat activity";

#[derive(Debug, Serialize)]
struct NativeProxyPayload {
    token: String,
    title: &'static str,
    body: &'static str,
    platform: String,
    #[serde(rename = "type")]
    notification_type: &'static str,
    profile: &'static str,
    data: NativeProxyData,
}

#[derive(Debug, Serialize)]
struct NativeProxyData {
    channel_id: String,
    post_id: String,
    #[serde(rename = "type")]
    notification_type: &'static str,
    version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_ref: Option<String>,
}

pub(crate) fn mint_target_ref() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn target_token_hash(target_ref: &str) -> String {
    hex::encode(Sha256::digest(target_ref.as_bytes()))
}

pub(crate) fn is_valid_target_ref(target_ref: &str) -> bool {
    !target_ref.is_empty()
        && target_ref.len() <= 128
        && target_ref
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) async fn send_native_to_user(
    state: &AppState,
    user_id: Uuid,
    data: &serde_json::Value,
) -> usize {
    if !native_push_enabled() {
        return 0;
    }
    let is_call = data.get("sub_type").and_then(|v| v.as_str()) == Some("calls")
        || data.get("type").and_then(|v| v.as_str()) == Some("call");
    if is_call {
        tracing::debug!(user_id = %user_id, "Skipping native Lite push for call notification");
        return 0;
    }

    let native_devices = match SessionRepository::new(&state.db)
        .get_active_lite_devices(user_id)
        .await
    {
        Ok(devices) => devices,
        Err(error) => {
            tracing::warn!(user_id = %user_id, error = %error, "Failed to load native Lite devices");
            return 0;
        }
    };
    if native_devices.is_empty() {
        return 0;
    }

    let Some(proxy_url) = get_push_proxy_url().filter(|url| !url.trim().is_empty()) else {
        tracing::warn!(
            user_id = %user_id,
            device_count = native_devices.len(),
            "Push proxy URL not configured; skipping native Lite push delivery"
        );
        return 0;
    };
    let url = format!("{}/send", proxy_url.trim_end_matches('/'));
    #[allow(
        clippy::disallowed_methods,
        reason = "push proxy URL is operator-configured via env"
    )]
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build();
    let client = match client {
        Ok(client) => client,
        Err(error) => {
            tracing::warn!(user_id = %user_id, error = %error, "Failed to build native push HTTP client");
            return 0;
        }
    };

    if let Err(error) = sqlx::query(
        "DELETE FROM native_push_targets WHERE user_id = $1 AND (expires_at <= NOW() OR session_id IN (SELECT id FROM user_sessions WHERE user_id = $1 AND (revoked_at IS NOT NULL OR expires_at <= NOW())))",
    )
    .bind(user_id)
    .execute(&state.db)
    .await
    {
        tracing::warn!(user_id = %user_id, error = %error, "Failed to clean expired native push targets");
    }

    let channel_id = data
        .get("channel_id")
        .and_then(|v| v.as_str())
        .and_then(parse_mm_or_uuid);
    let post_id = channel_id.and_then(|_| {
        data.get("post_id")
            .and_then(|v| v.as_str())
            .and_then(parse_mm_or_uuid)
    });

    let mut sent = 0usize;
    for device in &native_devices {
        let sid = device.session_id;

        let target_ref = match channel_id {
            Some(cid) => match mint_target_for_session(&state.db, user_id, sid, cid, post_id).await
            {
                Ok(Some(raw_ref)) => Some(raw_ref),
                Ok(None) => {
                    tracing::debug!(
                        user_id = %user_id,
                        "Native target session no longer active; skipping push"
                    );
                    continue;
                }
                Err(error) => {
                    tracing::warn!(user_id = %user_id, error = %error, "Failed to mint native push target");
                    continue;
                }
            },
            None => None,
        };

        let payload = NativeProxyPayload {
            token: device.token.clone(),
            title: GENERIC_TITLE,
            body: GENERIC_BODY,
            platform: device.platform.clone(),
            notification_type: "message",
            profile: NATIVE_PROFILE,
            data: NativeProxyData {
                channel_id: String::new(),
                post_id: String::new(),
                notification_type: "message",
                version: "1",
                target_ref,
            },
        };

        match send_native_via_proxy(&client, &url, &payload).await {
            Ok(()) => sent += 1,
            Err(NativeSendError::InvalidToken) => {
                let _ =
                    sqlx::query("DELETE FROM lite_push_devices WHERE user_id = $1 AND token = $2")
                        .bind(user_id)
                        .bind(&device.token)
                        .execute(&state.db)
                        .await;
            }
            Err(NativeSendError::Failed(status)) => {
                tracing::warn!(
                    user_id = %user_id,
                    status = status,
                    "Native push proxy delivery failed"
                );
            }
        }
    }

    sent
}

async fn mint_target_for_session(
    db: &sqlx::PgPool,
    user_id: Uuid,
    sid: Uuid,
    channel_id: Uuid,
    post_id: Option<Uuid>,
) -> Result<Option<String>, sqlx::Error> {
    let raw_ref = mint_target_ref();
    let token_hash = target_token_hash(&raw_ref);
    let inserted = sqlx::query(
        r#"
        INSERT INTO native_push_targets (token_hash, user_id, session_id, channel_id, post_id, expires_at)
        SELECT $1, $2, $3, $4, $5, LEAST(NOW() + INTERVAL '20 minutes', s.expires_at)
        FROM user_sessions s
        WHERE s.id = $3 AND s.user_id = $2 AND s.revoked_at IS NULL AND s.expires_at > NOW()
        "#,
    )
    .bind(&token_hash)
    .bind(user_id)
    .bind(sid)
    .bind(channel_id)
    .bind(post_id)
    .execute(db)
    .await?;

    Ok((inserted.rows_affected() > 0).then_some(raw_ref))
}

#[derive(Debug)]
enum NativeSendError {
    InvalidToken,
    Failed(u16),
}

async fn send_native_via_proxy(
    client: &reqwest::Client,
    url: &str,
    payload: &NativeProxyPayload,
) -> Result<(), NativeSendError> {
    let body = serde_json::to_vec(payload).map_err(|_| NativeSendError::Failed(0))?;
    let body_hash = hex::encode(Sha256::digest(&body));
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let nonce = Uuid::new_v4().to_string();
    let sig_input = format!("{timestamp}:{nonce}:{body_hash}");

    let mut request = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(body);

    if let Ok(auth_key) = std::env::var("PUSH_PROXY_AUTH_KEY") {
        if !auth_key.is_empty() {
            let mut mac = Hmac::<Sha256>::new_from_slice(auth_key.as_bytes())
                .map_err(|_| NativeSendError::Failed(0))?;
            mac.update(sig_input.as_bytes());
            let signature = hex::encode(mac.finalize().into_bytes());
            request = request
                .header("x-push-proxy-signature", signature)
                .header("x-push-proxy-timestamp", timestamp.to_string())
                .header("x-push-proxy-nonce", nonce);
        }
    }

    let response = send_reqwest_with_retry(
        request,
        &outbound_retry_config(),
        |_| NativeSendError::Failed(0),
        || NativeSendError::Failed(0),
    )
    .await
    .map_err(|_| NativeSendError::Failed(0))?;

    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let status_code = status.as_u16();
    let body_text = response.text().await.unwrap_or_default();
    let body_lc = body_text.to_lowercase();
    if status_code == 410
        || (status_code == 400 && body_text.contains("INVALID_ARGUMENT"))
        || body_lc.contains("invalid token")
        || body_lc.contains("baddevicetoken")
        || body_lc.contains("devicetokennotfortopic")
        || body_lc.contains("token unregistered")
    {
        return Err(NativeSendError::InvalidToken);
    }
    Err(NativeSendError::Failed(status_code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_push_flag_parser_defaults_false_and_parses_bool_words() {
        for v in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(parse_native_push_enabled(Some(v)));
        }
        for v in [
            None,
            Some(""),
            Some("false"),
            Some("0"),
            Some("off"),
            Some("banana"),
        ] {
            assert!(!parse_native_push_enabled(v));
        }
    }

    #[test]
    fn minted_ref_is_22_char_urlsafe_with_64_hex_hash() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..256 {
            let r = mint_target_ref();
            assert_eq!(r.len(), 22);
            assert!(is_valid_target_ref(&r));
            assert_ne!(r, "");
            assert!(seen.insert(r.clone()));
            let h = target_token_hash(&r);
            assert_eq!(h.len(), 64);
            assert!(h
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
            assert_eq!(target_token_hash(&r), h);
        }
        assert!(!is_valid_target_ref(""));
        assert!(!is_valid_target_ref("https://evil"));
        assert!(!is_valid_target_ref(&"a".repeat(129)));
        assert!(is_valid_target_ref(&"a".repeat(128)));
    }

    #[test]
    fn native_proxy_payload_has_exact_generic_shape() {
        let payload = NativeProxyPayload {
            token: "lite-test-token".to_string(),
            title: GENERIC_TITLE,
            body: GENERIC_BODY,
            platform: "android".to_string(),
            notification_type: "message",
            profile: NATIVE_PROFILE,
            data: NativeProxyData {
                channel_id: String::new(),
                post_id: String::new(),
                notification_type: "message",
                version: "1",
                target_ref: Some("AbCdEf0123456789_-abcd".to_string()),
            },
        };
        let v = serde_json::to_value(&payload).unwrap();
        assert_eq!(v["title"], "RustChat");
        assert_eq!(v["body"], "New RustChat activity");
        assert_eq!(v["profile"], "native_generic_v1");
        assert_eq!(v["type"], "message");
        assert_eq!(v["data"]["target_ref"], "AbCdEf0123456789_-abcd");
        let top_keys: std::collections::BTreeSet<_> =
            v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            top_keys,
            ["token", "title", "body", "platform", "type", "profile", "data"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        let data_keys: std::collections::BTreeSet<_> =
            v["data"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            data_keys,
            ["channel_id", "post_id", "type", "version", "target_ref"]
                .into_iter()
                .map(String::from)
                .collect()
        );

        let mut no_ref = payload;
        no_ref.data.target_ref = None;
        let v2 = serde_json::to_value(&no_ref).unwrap();
        assert!(v2["data"].get("target_ref").is_none());
    }
}
