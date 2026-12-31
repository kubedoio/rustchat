//! Native generic push profile validation and senders for Proposed ADR-012 / #580.

use axum::{Json, http::StatusCode};
use tracing::warn;

use crate::{AppState, PushRequest, PushResponse, apns, map_fcm_send_error};

pub(crate) async fn send_native_apns_push(
    state: &AppState,
    payload: &PushRequest,
) -> Result<StatusCode, (StatusCode, Json<PushResponse>)> {
    let apns_client = state
        .apns_client
        .as_ref()
        .ok_or_else(|| provider_unavailable("APNS"))?;
    let topic = apns::build_lite_alert_topic(
        &apns_client.config.bundle_id,
        std::env::var("APNS_LITE_BUNDLE_ID").ok().as_deref(),
    );

    match apns_client
        .send_native_push(&payload.token, &topic, payload.data.target_ref.as_deref())
        .await
    {
        Ok(()) => Ok(StatusCode::OK),
        Err(apns::ApnsError::InvalidToken) => Err(invalid_token_response()),
        Err(e) => Err(apns_error_response(&e)),
    }
}

pub(crate) async fn send_native_fcm_push(
    state: &AppState,
    payload: &PushRequest,
) -> Result<StatusCode, (StatusCode, Json<PushResponse>)> {
    let fcm_client = state
        .fcm_client
        .as_ref()
        .ok_or_else(|| provider_unavailable("FCM"))?;

    match fcm_client
        .send_native(&payload.token, payload.data.target_ref.as_deref())
        .await
    {
        Ok(()) => Ok(StatusCode::OK),
        Err(e) => Err(map_fcm_send_error(&e)),
    }
}

fn provider_unavailable(provider: &str) -> (StatusCode, Json<PushResponse>) {
    warn!(provider = provider, "Push provider client not configured");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(PushResponse {
            success: false,
            message: format!("{provider} not configured"),
        }),
    )
}

fn invalid_token_response() -> (StatusCode, Json<PushResponse>) {
    (
        StatusCode::GONE,
        Json(PushResponse {
            success: false,
            message: "Token unregistered".to_string(),
        }),
    )
}

fn apns_error_response(e: &apns::ApnsError) -> (StatusCode, Json<PushResponse>) {
    tracing::error!("Failed to send APNS push: {}", e);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(PushResponse {
            success: false,
            message: format!("APNS error: {}", e),
        }),
    )
}

pub(crate) const NATIVE_PROFILE: &str = "native_generic_v1";

pub(crate) fn is_valid_target_ref(target_ref: &str) -> bool {
    !target_ref.is_empty()
        && target_ref.len() <= 128
        && target_ref
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn validate_profile(
    profile: Option<&str>,
    notification_type: &str,
    sub_type: Option<&str>,
    target_ref: Option<&str>,
) -> Result<(), &'static str> {
    let Some(profile) = profile else {
        return Ok(());
    };
    if profile != NATIVE_PROFILE {
        return Err("unknown push profile");
    }
    if notification_type == "call" || sub_type == Some("calls") {
        return Err("call push is not allowed for native profile");
    }
    if let Some(target_ref) = target_ref
        && !is_valid_target_ref(target_ref)
    {
        return Err("invalid target_ref");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_validation_is_fail_closed() {
        assert!(validate_profile(None, "message", Some("calls"), None).is_ok());
        assert!(validate_profile(Some(NATIVE_PROFILE), "message", None, None).is_ok());
        assert_eq!(
            validate_profile(Some("legacy"), "message", None, None),
            Err("unknown push profile")
        );
        assert_eq!(
            validate_profile(Some(""), "message", None, None),
            Err("unknown push profile")
        );
        assert!(validate_profile(Some(NATIVE_PROFILE), "call", None, None).is_err());
        assert!(validate_profile(Some(NATIVE_PROFILE), "message", Some("calls"), None).is_err());
        assert!(validate_profile(Some(NATIVE_PROFILE), "message", None, Some("")).is_err());
        assert!(validate_profile(Some(NATIVE_PROFILE), "message", None, Some("a b")).is_err());
        assert!(
            validate_profile(Some(NATIVE_PROFILE), "message", None, Some("https://x")).is_err()
        );
        assert!(
            validate_profile(
                Some(NATIVE_PROFILE),
                "message",
                None,
                Some(&"a".repeat(129))
            )
            .is_err()
        );
        assert!(
            validate_profile(
                Some(NATIVE_PROFILE),
                "message",
                None,
                Some(&"a".repeat(128))
            )
            .is_ok()
        );
        assert!(validate_profile(Some(NATIVE_PROFILE), "message", None, Some("A0_-")).is_ok());
    }
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use crate::fcm;
    use axum::{body::Body, http::Request};
    use hmac::{Hmac, Mac};
    use http_body_util::BodyExt;
    use sha2::{Digest, Sha256};
    use std::collections::HashMap;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;
    use tower::ServiceExt;
    use tracing::instrument::WithSubscriber;

    const TEST_KEY: &str = "push-proxy-test-key";
    const CANARY_TOKEN: &str =
        "CANARYDEVICETOKEN0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    const CANARY_TITLE: &str = "CANARY_SECRET_TITLE_PREVIEW";

    #[derive(Clone, Default)]
    struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for CaptureWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn test_state(auth: bool) -> Arc<AppState> {
        Arc::new(AppState {
            fcm_client: None,
            apns_client: None,
            auth_key: auth.then(|| TEST_KEY.to_string()),
            seen_nonces: Mutex::new(HashMap::new()),
        })
    }

    fn sign(key: &str, ts: i64, nonce: &str, body: &[u8]) -> String {
        let hash = hex::encode(Sha256::digest(body));
        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
        mac.update(format!("{ts}:{nonce}:{hash}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    fn native_body(canary_fields: bool) -> String {
        let (title, body, ch, post, sender, url) = if canary_fields {
            (
                CANARY_TITLE,
                "CANARY_BODY_PREVIEW",
                "CANARY_CHANNEL_ID",
                "CANARY_POST_ID",
                "CANARY_SENDER_NAME",
                "https://canary.example.test",
            )
        } else {
            ("RustChat", "New RustChat activity", "", "", "n", "u")
        };
        serde_json::json!({
            "token": CANARY_TOKEN,
            "title": title,
            "body": body,
            "platform": "android",
            "type": "message",
            "profile": "native_generic_v1",
            "data": {
                "channel_id": ch,
                "post_id": post,
                "type": "message",
                "sender_name": sender,
                "server_url": url,
                "target_ref": "Ref0123456789_abcd-XYZ"
            }
        })
        .to_string()
    }

    fn unique_nonce(tag: &str) -> String {
        format!("{tag}-{}", uuid::Uuid::new_v4())
    }

    async fn send_raw(
        state: Arc<AppState>,
        body: &str,
        signer: Option<(i64, &str)>,
    ) -> (StatusCode, String) {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/send")
            .header("content-type", "application/json");
        if let Some((ts, nonce)) = signer {
            let sig = sign(TEST_KEY, ts, nonce, body.as_bytes());
            builder = builder
                .header("x-push-proxy-signature", sig)
                .header("x-push-proxy-timestamp", ts.to_string())
                .header("x-push-proxy-nonce", nonce);
        }
        let resp = crate::app(state)
            .oneshot(builder.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    #[tokio::test]
    async fn native_profile_validation_and_routing_via_router() {
        // Valid native profile passes validation and HMAC, then hits unconfigured provider -> 503.
        let body = native_body(true);
        let now = chrono::Utc::now().timestamp();
        let nonce_valid = unique_nonce("n-valid");
        let (status, resp) =
            send_raw(test_state(true), &body, Some((now, nonce_valid.as_str()))).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{resp}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&resp).unwrap()["message"],
            "FCM not configured"
        );

        // Unknown profile -> 400 with exact message, before provider call.
        let bad_profile = body.replace("native_generic_v1", "native_generic_v2");
        let (status, resp) = send_raw(test_state(false), &bad_profile, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(resp.contains("unknown push profile"));

        // Explicit "" or "legacy" profile -> 400 (fail closed).
        for bad in ["", "legacy", "mattermost"] {
            let b = body.replace("native_generic_v1", bad);
            let (status, _) = send_raw(test_state(false), &b, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "profile {bad:?}");
        }

        // Call type or sub_type calls -> 400 on native profile.
        let b_call_type = body.replace("\"type\":\"message\"", "\"type\":\"call\"");
        let (status, _) = send_raw(test_state(false), &b_call_type, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Invalid target_ref values -> 400.
        for bad_ref in ["https://evil.example", "", "has space", "ctl\u{1}char"] {
            let mut v: serde_json::Value = serde_json::from_str(&body).unwrap();
            v["data"]["target_ref"] = serde_json::Value::String(bad_ref.to_string());
            let (status, _) = send_raw(test_state(false), &v.to_string(), None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "ref {bad_ref:?}");
        }
        let mut v: serde_json::Value = serde_json::from_str(&body).unwrap();
        v["data"]["target_ref"] = serde_json::Value::String("a".repeat(129));
        assert_eq!(
            send_raw(test_state(false), &v.to_string(), None).await.0,
            StatusCode::BAD_REQUEST
        );
        v["data"]["target_ref"] = serde_json::Value::String("a".repeat(128));
        assert_eq!(
            send_raw(test_state(false), &v.to_string(), None).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        v["data"].as_object_mut().unwrap().remove("target_ref");
        assert_eq!(
            send_raw(test_state(false), &v.to_string(), None).await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        // Legacy request without profile keeps legacy behavior (and sub_type calls allowed).
        let legacy = serde_json::json!({
            "token": CANARY_TOKEN, "title": "T", "body": "B", "platform": "android",
            "type": "message",
            "data": {"channel_id": "c", "post_id": "p", "type": "message", "sub_type": "calls"}
        })
        .to_string();
        let (status, _) = send_raw(test_state(false), &legacy, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn native_ios_without_apns_client_returns_503_no_fcm_fallback() {
        // iOS native request with no APNS client returns APNS 503 and never touches FCM.
        let mut v: serde_json::Value = serde_json::from_str(&native_body(true)).unwrap();
        v["platform"] = serde_json::json!("ios");
        let (status, resp) = send_raw(test_state(false), &v.to_string(), None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        let msg = serde_json::from_str::<serde_json::Value>(&resp).unwrap()["message"].clone();
        assert_eq!(msg, "APNS not configured");
        assert_ne!(msg, "FCM not configured");

        // Legacy non-native iOS message push still uses legacy FCM fallback (unchanged).
        let legacy = serde_json::json!({
            "token": CANARY_TOKEN, "title": "T", "body": "B", "platform": "ios", "type": "message",
            "data": {"channel_id": "c", "post_id": "p", "type": "message"}
        })
        .to_string();
        let (lstatus, lresp) = send_raw(test_state(false), &legacy, None).await;
        assert_eq!(lstatus, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&lresp).unwrap()["message"],
            "FCM not configured"
        );
    }

    #[test]
    fn native_provider_builders_ignore_request_canaries() {
        let req: crate::PushRequest = serde_json::from_str(&native_body(true)).unwrap();
        let fcm_json =
            fcm::build_native_fcm_message(&req.token, req.data.target_ref.as_deref()).to_string();
        let apns_json =
            apns::build_native_alert_payload(req.data.target_ref.as_deref()).to_string();
        for canary in [
            CANARY_TITLE,
            "CANARY_BODY_PREVIEW",
            "CANARY_CHANNEL_ID",
            "CANARY_POST_ID",
            "CANARY_SENDER_NAME",
            "canary.example.test",
        ] {
            assert!(
                !fcm_json.contains(canary),
                "FCM leaked {canary}: {fcm_json}"
            );
            assert!(
                !apns_json.contains(canary),
                "APNS leaked {canary}: {apns_json}"
            );
        }
        assert!(fcm_json.contains("RustChat"));
        assert!(fcm_json.contains("New RustChat activity"));
        assert!(apns_json.contains("RustChat"));
        assert!(apns_json.contains("target_ref"));
        let fcm_v: serde_json::Value = serde_json::from_str(&fcm_json).unwrap();
        assert_eq!(fcm_v["message"]["token"], CANARY_TOKEN);
        assert!(!fcm_v["message"]["data"].to_string().contains(CANARY_TOKEN));
        assert!(
            !fcm_v["message"]["notification"]
                .to_string()
                .contains(CANARY_TOKEN)
        );
        assert!(!apns_json.contains(CANARY_TOKEN));
    }

    #[tokio::test]
    async fn hmac_covers_profile_tamper_replay_expiry_and_capacity() {
        let body = native_body(true);
        let now = chrono::Utc::now().timestamp();
        // Valid HMAC passes to provider (503).
        let nonce_one = unique_nonce("hm-one");
        assert_eq!(
            send_raw(test_state(true), &body, Some((now, nonce_one.as_str())))
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        // Tamper profile after signing -> 401.
        let tampered = body.replace("\"android\"", "\"ios\"");
        let (s_tamper, _) = {
            // Re-sign for android body, then send tampered bytes.
            let ts = chrono::Utc::now().timestamp();
            let nonce = unique_nonce("hm-tamper");
            let sig = sign(TEST_KEY, ts, nonce.as_str(), body.as_bytes());
            let req = Request::builder()
                .method("POST")
                .uri("/send")
                .header("content-type", "application/json")
                .header("x-push-proxy-signature", sig)
                .header("x-push-proxy-timestamp", ts.to_string())
                .header("x-push-proxy-nonce", nonce)
                .body(Body::from(tampered))
                .unwrap();
            let r = crate::app(test_state(true)).oneshot(req).await.unwrap();
            (r.status(), ())
        };
        assert_eq!(s_tamper, StatusCode::UNAUTHORIZED);

        // Replayed nonce -> 401.
        let state = test_state(true);
        let replay_nonce = unique_nonce("hm-replay");
        assert_eq!(
            send_raw(state.clone(), &body, Some((now, &replay_nonce)))
                .await
                .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            send_raw(state, &body, Some((now, &replay_nonce))).await.0,
            StatusCode::UNAUTHORIZED
        );

        // Expired timestamp -> 401.
        let old_ts = now - 3600;
        let nonce_old = unique_nonce("hm-old");
        assert_eq!(
            send_raw(test_state(true), &body, Some((old_ts, nonce_old.as_str())))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );

        // Nonce capacity 50,000 full -> 429. Pre-insert dummy nonces directly.
        let state = test_state(true);
        {
            let mut map = state.seen_nonces.lock().unwrap();
            let t0 = Instant::now();
            for i in 0..50_000usize {
                map.insert(format!("dummy-{i}"), t0);
            }
        }
        let nonce_overflow = unique_nonce("overflow");
        assert_eq!(
            send_raw(state, &body, Some((now, nonce_overflow.as_str())))
                .await
                .0,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn logs_never_contain_canary_token_prefix_or_title_on_send() {
        let buf = CaptureWriter::default();
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();

        let run = async {
            // Native valid request reaching provider-not-configured error path.
            let _ = send_raw(test_state(false), &native_body(true), None).await;
            // Bad profile rejection path.
            let bad = native_body(true).replace("native_generic_v1", "bad-profile");
            let _ = send_raw(test_state(false), &bad, None).await;
            // Legacy request path (no profile).
            let legacy = serde_json::json!({
                "token": CANARY_TOKEN, "title": CANARY_TITLE, "body": "CANARY_BODY_PREVIEW",
                "platform": "android", "type": "message",
                "data": {"channel_id": "CANARY_CHANNEL_ID", "post_id": "CANARY_POST_ID", "type": "message", "sender_name": "CANARY_SENDER"}
            })
            .to_string();
            let _ = send_raw(test_state(false), &legacy, None).await;
            // Invalid JSON body path.
            let _ = send_raw(test_state(false), "{not-json", None).await;
            // HMAC bad signature 401 path with canary token/title in body.
            {
                let body = native_body(true);
                let ts = chrono::Utc::now().timestamp();
                let req = Request::builder()
                    .method("POST")
                    .uri("/send")
                    .header("content-type", "application/json")
                    .header("x-push-proxy-signature", "deadbeef".repeat(8))
                    .header("x-push-proxy-timestamp", ts.to_string())
                    .header("x-push-proxy-nonce", unique_nonce("log-bad-sig"))
                    .body(Body::from(body))
                    .unwrap();
                let r = crate::app(test_state(true)).oneshot(req).await.unwrap();
                assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
            }
            // Expired timestamp 401 path with valid signature and canary body.
            let now_ts = chrono::Utc::now().timestamp();
            let nonce_exp = unique_nonce("log-exp-ts");
            let (st_exp, _) = send_raw(
                test_state(true),
                &native_body(true),
                Some((now_ts - 3600, nonce_exp.as_str())),
            )
            .await;
            assert_eq!(st_exp, StatusCode::UNAUTHORIZED);
        };
        run.with_subscriber(subscriber).await;

        let logs = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
        assert!(!logs.is_empty(), "expected log output was captured");
        let prefix20 = &CANARY_TOKEN[..20];
        for forbidden in [
            CANARY_TOKEN,
            prefix20,
            CANARY_TITLE,
            "CANARY_BODY_PREVIEW",
            "CANARY_CHANNEL_ID",
            "CANARY_POST_ID",
            "CANARY_SENDER",
        ] {
            assert!(
                !logs.contains(forbidden),
                "log leaked `{forbidden}`:\n{logs}"
            );
        }
    }
}
