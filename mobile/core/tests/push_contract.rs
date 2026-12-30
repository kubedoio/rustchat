use rustchat_lite_core::push_contract::{
    build_device_attach_body, build_device_detach_body, device_attach_path, evaluate_push_target,
    TargetFallbackReason as Reason, TargetGateDecision as Gate, MAX_DEVICE_ID_BYTES,
    MAX_TARGET_BYTES, MAX_TOKEN_BYTES,
};
use rustchat_lite_core::CoreError;
use serde_json::{json, Value};

const MARKER_TOKEN: &str = "secret-device-token-marker-1234567890";

#[test]
fn live_attach_and_detach_bodies() {
    assert_eq!(device_attach_path(), "/api/v4/users/sessions/device");

    #[rustfmt::skip]
    let cases = [
        ("android_rn-v2", MARKER_TOKEN, "android_rn-v2:", MARKER_TOKEN),
        ("  ios_rn-v2:  ", "  fallback-token-one  ", "ios_rn-v2:", "fallback-token-one"),
        ("apple_rn-v2", "apns-token", "apple_rn-v2:", "apns-token"),
    ];
    for (input_id, token, want_id, want_token) in cases {
        let body = build_device_attach_body(input_id, token).unwrap();
        let value: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(value, json!({"device_id": want_id, "token": want_token}));
        assert_eq!(value.as_object().unwrap().len(), 2);

        let detach = build_device_detach_body(&body_id(&value)).unwrap();
        let detach_value: Value = serde_json::from_str(&detach).unwrap();
        assert_eq!(detach_value, json!({"device_id": want_id}));
        assert_eq!(detach_value.as_object().unwrap().len(), 1);
    }
}

fn body_id(value: &Value) -> String {
    value["device_id"].as_str().unwrap().to_owned()
}

#[test]
fn device_id_and_token_validation_and_secret_errors() {
    #[rustfmt::skip]
    let bad_ids = [
        "", "   ", ":", "unknown_rn-v2", "web:abc", "desktop:abc", "ANDROID_rn-v2",
        "ios_rn-v2:embedded-token", "android:has space", "android\nbad", "android\0bad", "android\u{7f}bad",
    ];
    for bad in bad_ids {
        let err = build_device_attach_body(bad, MARKER_TOKEN).unwrap_err();
        let detach_err = build_device_detach_body(bad).unwrap_err();
        assert_eq!(err, CoreError::InvalidInput);
        assert_eq!(detach_err, CoreError::InvalidInput);
        let rendered = format!("{err}|{err:?}|{detach_err}|{detach_err:?}");
        assert!(!rendered.contains(MARKER_TOKEN));
    }

    #[rustfmt::skip]
    let bad_tokens = ["", "   ", "tok\nen", "tok\0en", "tok\ten", "tok en", "tok\x7f"];
    for bad_token in bad_tokens {
        let err = build_device_attach_body("ios_rn-v2", bad_token).unwrap_err();
        assert_eq!(err, CoreError::InvalidInput);
    }
    let ctrl_token = format!("{MARKER_TOKEN}\nX");
    let err = build_device_attach_body("ios_rn-v2", &ctrl_token).unwrap_err();
    assert_eq!(err, CoreError::InvalidInput);
    assert!(!format!("{err}{err:?}").contains(MARKER_TOKEN));
    let oversized_device = format!("android_{}", "a".repeat(MAX_DEVICE_ID_BYTES));
    assert!(matches!(
        build_device_attach_body(&oversized_device, MARKER_TOKEN),
        Err(CoreError::InputTooLarge {
            max: MAX_DEVICE_ID_BYTES,
            ..
        })
    ));
    assert!(matches!(
        build_device_detach_body(&oversized_device),
        Err(CoreError::InputTooLarge { .. })
    ));
    let max_base = format!("android{}", "a".repeat(MAX_DEVICE_ID_BYTES - 7));
    let max_body = build_device_attach_body(&max_base, &"t".repeat(MAX_TOKEN_BYTES)).unwrap();
    assert!(max_body.contains(&format!("\"device_id\":\"{max_base}:\"")));
    let too_long_token = format!("{MARKER_TOKEN}{}", "a".repeat(MAX_TOKEN_BYTES));
    let err = build_device_attach_body("ios_rn-v2", &too_long_token).unwrap_err();
    assert!(matches!(err, CoreError::InputTooLarge { .. }));
    assert!(!format!("{err}{err:?}").contains(MARKER_TOKEN));
}

#[test]
fn target_gate_branches() {
    const ORIGIN: &str = "https://chat.example.com";
    const ACCT: &str = "user-1";
    let check = |cand: &str, t_orig: &str, t_acct: &str, now: i64, exp: i64| {
        evaluate_push_target(cand, ORIGIN, t_orig, ACCT, t_acct, now, exp)
    };

    assert_eq!(
        check("Abc-123_XYZ", ORIGIN, ACCT, 1_000, 1_001),
        Gate::ResolveAfterAuth
    );
    assert_eq!(
        check(&"x".repeat(MAX_TARGET_BYTES), ORIGIN, ACCT, 0, 5),
        Gate::ResolveAfterAuth
    );

    let fallback = |cand: &str, t_orig: &str, t_acct: &str, now: i64, exp: i64, reason| {
        assert_eq!(
            check(cand, t_orig, t_acct, now, exp),
            Gate::InboxFallback(reason)
        );
    };
    fallback("", ORIGIN, ACCT, 0, 10, Reason::Empty);
    fallback(
        &"a".repeat(MAX_TARGET_BYTES + 1),
        ORIGIN,
        ACCT,
        0,
        10,
        Reason::TooLong,
    );
    #[rustfmt::skip]
    let malformed = ["https://chat.example.com/channel/post", "channel/post", "a.b", "a b", "a\nb", "tökén", "🔑", ":token"];
    for bad in malformed {
        fallback(bad, ORIGIN, ACCT, 0, 10, Reason::Malformed);
    }
    fallback(
        "valid-ref",
        "https://other.example.com",
        ACCT,
        0,
        10,
        Reason::ServerMismatch,
    );
    fallback(
        "valid-ref",
        ORIGIN,
        "user-2",
        0,
        10,
        Reason::AccountMismatch,
    );
    fallback("valid-ref", ORIGIN, ACCT, 10, 10, Reason::Expired);
    fallback("valid-ref", ORIGIN, ACCT, 11, 10, Reason::Expired);
    fallback("valid-ref", ORIGIN, ACCT, 0, 0, Reason::Expired);
    fallback("valid-ref", ORIGIN, ACCT, -100, -1, Reason::Expired);

    // Reason and decision Debug contain no candidate text.
    let secret_cand = "https://secret.example/post?id=1";
    let decision = check(secret_cand, ORIGIN, ACCT, 0, 10);
    assert!(!format!("{decision:?}").contains("secret"));
}
