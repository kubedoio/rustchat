use super::*;
use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use bytes::Bytes;
use http_body_util::BodyExt;
use std::collections::HashMap;
use std::time::Instant;
use tower::ServiceExt;

const TEST_AUTH_KEY: &str = "test-secret-key";

fn test_state_without_auth() -> Arc<AppState> {
    Arc::new(AppState {
        fcm_client: None,
        apns_client: None,
        auth_key: None,
        seen_nonces: Mutex::new(HashMap::new()),
    })
}

fn generate_signature(auth_key: &str, timestamp: i64, nonce: &str, body: &Bytes) -> String {
    let body_hash = {
        let mut hasher = sha2::Sha256::new();
        hasher.update(body);
        hex::encode(hasher.finalize())
    };
    let expected_sig_input = format!("{}:{}:{}", timestamp, nonce, body_hash);
    let mut mac = Hmac::<Sha256>::new_from_slice(auth_key.as_bytes()).unwrap();
    mac.update(expected_sig_input.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn make_headers(timestamp: i64, nonce: &str, signature: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-push-proxy-signature", signature.parse().unwrap());
    headers.insert(
        "x-push-proxy-timestamp",
        timestamp.to_string().parse().unwrap(),
    );
    headers.insert("x-push-proxy-nonce", nonce.parse().unwrap());
    headers
}

#[tokio::test]
async fn hmac_valid_request() {
    let body = Bytes::from(
        r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#,
    );
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let nonce = uuid::Uuid::new_v4().to_string();
    let signature = generate_signature(TEST_AUTH_KEY, timestamp, &nonce, &body);
    let headers = make_headers(timestamp, &nonce, &signature);
    let mut nonces = HashMap::new();
    let now = Instant::now();

    let result = validate_hmac(TEST_AUTH_KEY, &headers, &body, &mut nonces, timestamp, now);
    assert!(result.is_ok());
}

#[tokio::test]
async fn hmac_expired_timestamp() {
    let body = Bytes::from(
        r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#,
    );
    let timestamp = 1000i64;
    let nonce = uuid::Uuid::new_v4().to_string();
    let signature = generate_signature(TEST_AUTH_KEY, timestamp, &nonce, &body);
    let headers = make_headers(timestamp, &nonce, &signature);
    let mut nonces = HashMap::new();
    let now = Instant::now();
    let now_secs = 10000i64;

    let result = validate_hmac(TEST_AUTH_KEY, &headers, &body, &mut nonces, now_secs, now);
    assert!(result.is_err());
    let (status, _) = result.unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn hmac_invalid_signature() {
    let body = Bytes::from(
        r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#,
    );
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let nonce = uuid::Uuid::new_v4().to_string();
    let headers = make_headers(timestamp, &nonce, "invalid-signature");
    let mut nonces = HashMap::new();
    let now = Instant::now();

    let result = validate_hmac(TEST_AUTH_KEY, &headers, &body, &mut nonces, timestamp, now);
    assert!(result.is_err());
    let (status, _) = result.unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(nonces.is_empty());
}

#[tokio::test]
async fn hmac_invalid_signature_does_not_burn_nonce_or_consume_capacity() {
    let body = Bytes::from(
        r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#,
    );
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let now = Instant::now();

    let mut nonces = HashMap::new();
    let reuse_nonce = uuid::Uuid::new_v4().to_string();
    let bad_headers = make_headers(timestamp, &reuse_nonce, "invalid-signature");
    let (status, _) = validate_hmac(
        TEST_AUTH_KEY,
        &bad_headers,
        &body,
        &mut nonces,
        timestamp,
        now,
    )
    .unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(nonces.is_empty());

    let sig = generate_signature(TEST_AUTH_KEY, timestamp, &reuse_nonce, &body);
    let good_headers = make_headers(timestamp, &reuse_nonce, &sig);
    assert!(
        validate_hmac(
            TEST_AUTH_KEY,
            &good_headers,
            &body,
            &mut nonces,
            timestamp,
            now
        )
        .is_ok()
    );
    assert!(nonces.contains_key(&reuse_nonce));

    let mut full_nonces: HashMap<String, Instant> = (0..MAX_TRACKED_NONCES)
        .map(|i| (format!("dummy-{i}"), now))
        .collect();
    let bad_full_nonce = uuid::Uuid::new_v4().to_string();
    let bad_full = make_headers(timestamp, &bad_full_nonce, "invalid-signature");
    let (status, _) = validate_hmac(
        TEST_AUTH_KEY,
        &bad_full,
        &body,
        &mut full_nonces,
        timestamp,
        now,
    )
    .unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(full_nonces.len(), MAX_TRACKED_NONCES);

    let good_full_nonce = uuid::Uuid::new_v4().to_string();
    let sig_full = generate_signature(TEST_AUTH_KEY, timestamp, &good_full_nonce, &body);
    let good_full = make_headers(timestamp, &good_full_nonce, &sig_full);
    let (status, _) = validate_hmac(
        TEST_AUTH_KEY,
        &good_full,
        &body,
        &mut full_nonces,
        timestamp,
        now,
    )
    .unwrap_err();
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(full_nonces.len(), MAX_TRACKED_NONCES);

    let mut flood_nonces = HashMap::new();
    for i in 0..200 {
        let nonce = format!("bad-flood-{i}");
        let headers = make_headers(timestamp, &nonce, "invalid-signature");
        let (status, _) = validate_hmac(
            TEST_AUTH_KEY,
            &headers,
            &body,
            &mut flood_nonces,
            timestamp,
            now,
        )
        .unwrap_err();
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    assert!(flood_nonces.is_empty());
}

#[tokio::test]
async fn concurrent_hmac_requests_replay_and_rejection_safety() {
    fn signed_request(timestamp: i64, nonce: &str, body: &'static str) -> Request<Body> {
        let body_bytes = Bytes::from(body);
        let sig = generate_signature(TEST_AUTH_KEY, timestamp, nonce, &body_bytes);
        let headers = make_headers(timestamp, nonce, &sig);
        let mut builder = Request::builder()
            .method("POST")
            .uri("/send")
            .header("content-type", "application/json");
        for (k, v) in headers.iter() {
            builder = builder.header(k, v);
        }
        builder.body(Body::from(body)).unwrap()
    }

    fn bad_sig_request(timestamp: i64, nonce: &str, body: &'static str) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/send")
            .header("content-type", "application/json")
            .header("x-push-proxy-signature", "bad-signature")
            .header("x-push-proxy-timestamp", timestamp.to_string())
            .header("x-push-proxy-nonce", nonce)
            .body(Body::from(body))
            .unwrap()
    }

    let body = r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#;
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // a) 32 concurrent valid requests sharing one nonce: exactly one passes HMAC.
    let state = Arc::new(AppState {
        fcm_client: None,
        apns_client: None,
        auth_key: Some(TEST_AUTH_KEY.to_string()),
        seen_nonces: Mutex::new(HashMap::new()),
    });
    let router = app(state.clone());
    let mut handles = Vec::new();
    let shared_nonce = uuid::Uuid::new_v4().to_string();
    for _ in 0..32 {
        let r = router.clone();
        let nonce = shared_nonce.clone();
        handles.push(tokio::spawn(async move {
            r.oneshot(signed_request(now_secs, &nonce, body))
                .await
                .unwrap()
                .status()
        }));
    }
    let mut non_401 = 0;
    let mut unauthorized = 0;
    for h in handles {
        let status = h.await.unwrap();
        if status == StatusCode::UNAUTHORIZED {
            unauthorized += 1;
        } else {
            non_401 += 1;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    assert_eq!(non_401, 1);
    assert_eq!(unauthorized, 31);
    assert_eq!(state.seen_nonces.lock().unwrap().len(), 1);

    // b) One valid request racing 32 bad-signature requests (16 sharing its nonce).
    let state = Arc::new(AppState {
        fcm_client: None,
        apns_client: None,
        auth_key: Some(TEST_AUTH_KEY.to_string()),
        seen_nonces: Mutex::new(HashMap::new()),
    });
    let router = app(state.clone());
    let mut bad_handles = Vec::new();
    let race_nonce = uuid::Uuid::new_v4().to_string();
    for i in 0..32 {
        let nonce = if i < 16 {
            race_nonce.clone()
        } else {
            format!("race-bad-{i}")
        };
        let r = router.clone();
        bad_handles.push(tokio::spawn(async move {
            r.oneshot(bad_sig_request(now_secs, &nonce, body))
                .await
                .unwrap()
                .status()
        }));
    }
    let valid_router = router.clone();
    let valid_nonce = race_nonce.clone();
    let valid_handle = tokio::spawn(async move {
        valid_router
            .oneshot(signed_request(now_secs, &valid_nonce, body))
            .await
            .unwrap()
            .status()
    });

    for h in bad_handles {
        assert_eq!(h.await.unwrap(), StatusCode::UNAUTHORIZED);
    }
    assert_eq!(valid_handle.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
    {
        let nonces = state.seen_nonces.lock().unwrap();
        assert_eq!(nonces.len(), 1);
        assert!(nonces.contains_key(&race_nonce));
    }

    let replay_status = router
        .oneshot(signed_request(now_secs, &race_nonce, body))
        .await
        .unwrap()
        .status();
    assert_eq!(replay_status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn hmac_replayed_nonce() {
    let body = Bytes::from(
        r#"{"token":"t","title":"T","body":"B","platform":"android","type":"message","data":{"channel_id":"c","post_id":"p","type":"message"}}"#,
    );
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let nonce = uuid::Uuid::new_v4().to_string();
    let signature = generate_signature(TEST_AUTH_KEY, timestamp, &nonce, &body);
    let headers = make_headers(timestamp, &nonce, &signature);
    let mut nonces = HashMap::new();
    let now = Instant::now();

    let result = validate_hmac(TEST_AUTH_KEY, &headers, &body, &mut nonces, timestamp, now);
    assert!(result.is_ok());

    let result2 = validate_hmac(TEST_AUTH_KEY, &headers, &body, &mut nonces, timestamp, now);
    assert!(result2.is_err());
    let (status, _) = result2.unwrap_err();
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn route_android() {
    let state = test_state_without_auth();
    let app = app(state);

    let body = r#"{"token":"android-token","title":"Test","body":"Body","platform":"android","type":"message","data":{"channel_id":"ch1","post_id":"p1","type":"message"}}"#;

    let request = Request::builder()
        .method("POST")
        .uri("/send")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json["message"], "FCM not configured");
}

#[tokio::test]
async fn route_ios() {
    let state = test_state_without_auth();
    let app = app(state);

    let body = r#"{"token":"ios-token","title":"Test","body":"Body","platform":"ios","type":"call","data":{"channel_id":"ch1","post_id":"p1","type":"call","call_uuid":"call-123"}}"#;

    let request = Request::builder()
        .method("POST")
        .uri("/send")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json["message"], "APNS not configured");
}

#[tokio::test]
async fn health_check() {
    let state = test_state_without_auth();
    let app = app(state);

    let request = Request::builder()
        .method("GET")
        .uri("/health")
        .body(Body::empty())
        .unwrap();

    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let body_bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["service"], "rustchat-push-proxy");
}

#[test]
fn call_routing_detects_sub_type_or_type() {
    assert!(is_call_push(Some("calls"), "message"));
    assert!(is_call_push(None, "call"));
    assert!(is_call_push(Some("calls"), "call"));
    assert!(!is_call_push(None, "message"));
    assert!(!is_call_push(Some("mention"), "message"));
}

#[test]
fn resolve_call_uuid_preserves_given_and_generates_valid_fallback() {
    assert_eq!(resolve_call_uuid(Some("call-123")), "call-123");
    assert_eq!(resolve_call_uuid(Some("")), "");
    let generated = resolve_call_uuid(None);
    assert!(!generated.is_empty());
    assert!(uuid::Uuid::parse_str(&generated).is_ok());
}

#[test]
fn resolve_caller_name_prefers_sender_name_and_falls_back_to_title() {
    assert_eq!(resolve_caller_name(Some("Alice"), "Incoming call"), "Alice");
    assert_eq!(resolve_caller_name(Some(""), "Incoming call"), "");
    assert_eq!(resolve_caller_name(None, "Incoming call"), "Incoming call");
}
