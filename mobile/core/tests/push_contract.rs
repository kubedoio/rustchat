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

use rustchat_lite_core::normalize_mm_id;
use rustchat_lite_core::push_contract::{
    build_lite_device_attach_body, build_push_target_resolve_body, is_valid_target_ref,
    lite_device_id_for_install, parse_resolved_push_target, push_device_attach_path,
    push_target_resolve_path, PushDedupTracker, ResolvedPushTarget, LITE_CLIENT_KIND,
};

#[test]
fn lite_attach_ids_and_paths() {
    assert_eq!(LITE_CLIENT_KIND, "lite");
    assert_eq!(push_device_attach_path(), "/api/v4/users/sessions/device");
    assert_eq!(push_target_resolve_path(), "/api/v4/push-targets/resolve");

    let body = build_lite_device_attach_body(" android_lite_abc ", "  tok_123  ").unwrap();
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        v,
        json!({"device_id": "android_lite_abc:", "token": "tok_123", "client_kind": "lite"})
    );
    assert_eq!(v.as_object().unwrap().len(), 3);

    let hex = "123e4567e89b12d3a456426614174000";
    for platform in ["android", "ios"] {
        for input in [
            hex.to_owned(),
            "123E4567E89B12D3A456426614174000".to_owned(),
            "123e4567-e89b-12d3-a456-426614174000".to_owned(),
            "123E4567-E89B-12D3-A456-426614174000".to_owned(),
        ] {
            let id = lite_device_id_for_install(platform, &input).unwrap();
            assert_eq!(id, format!("{platform}_lite_{hex}:"));
            let attach: Value =
                serde_json::from_str(&build_lite_device_attach_body(&id, "tok").unwrap()).unwrap();
            assert_eq!(attach["device_id"], id);
        }
    }

    for bad_platform in ["Android", "IOS", "apple", "web", "", "android "] {
        assert_eq!(
            lite_device_id_for_install(bad_platform, hex).unwrap_err(),
            CoreError::InvalidInput
        );
    }
    for bad_hex in [
        "",
        "123",
        "123e4567-e89b-12d3-a456-42661417400", // short uuid
        "123e4567e89b12d3a45642661417400z",
        "zz3e4567e89b12d3a456426614174000",
        "123e4567-e89b-12d3-a456-42661417400g",
        "123e4567-e89b_12d3-a456-426614174000x",
    ] {
        let err = lite_device_id_for_install("ios", bad_hex).unwrap_err();
        assert_eq!(err, CoreError::InvalidInput);
        assert!(!format!("{err}{err:?}").contains(bad_hex) || bad_hex.is_empty());
    }

    // Lite attach rejects non-canonical/bad device ids and bad tokens just like legacy attach.
    for bad_id in ["unknown_base", "android:embedded", "ios space"] {
        assert_eq!(
            build_lite_device_attach_body(bad_id, "tok").unwrap_err(),
            build_device_attach_body(bad_id, "tok").unwrap_err()
        );
    }
    for bad_tok in ["", " ", "a b", "a\nb", "tok\x7f"] {
        assert_eq!(
            build_lite_device_attach_body("ios_lite_abc", bad_tok).unwrap_err(),
            build_device_attach_body("ios_lite_abc", bad_tok).unwrap_err()
        );
    }
    let long_tok = "x".repeat(MAX_TOKEN_BYTES + 1);
    assert_eq!(
        build_lite_device_attach_body("ios_lite_abc", &long_tok).unwrap_err(),
        build_device_attach_body("ios_lite_abc", &long_tok).unwrap_err()
    );
    let detach = build_device_detach_body(&format!("android_lite_{hex}")).unwrap();
    assert_eq!(detach, format!("{{\"device_id\":\"android_lite_{hex}:\"}}"));
}

#[test]
fn target_ref_validation_and_resolve_body() {
    assert!(is_valid_target_ref("Abc-123_XYZ"));
    assert!(is_valid_target_ref(&"a".repeat(128)));
    for bad in [
        "",
        &"a".repeat(129),
        "https://evil.example/x",
        "a/b",
        "a b",
        "tökén",
        "a.b",
        "a:b",
    ] {
        assert!(!is_valid_target_ref(bad), "{bad}");
        let err = build_push_target_resolve_body(bad).unwrap_err();
        let s = format!("{err}|{err:?}");
        if bad.len() >= 4 {
            assert!(!s.contains(bad));
        }
    }
    assert_eq!(
        build_push_target_resolve_body("Abc-123_XYZ").unwrap(),
        "{\"target_ref\":\"Abc-123_XYZ\"}"
    );
}

#[test]
fn resolved_push_target_parsing_and_bounds() {
    let ch_uuid = "123e4567-e89b-12d3-a456-426614174000";
    let post_uuid = "223e4567-e89b-12d3-a456-426614174001";
    let team_uuid = "323e4567-e89b-12d3-a456-426614174002";
    let body = format!(
        "{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"{post_uuid}\",\"team_id\":\"{team_uuid}\",\"expires_at_ms\":1700000000000}}"
    );
    let t = parse_resolved_push_target(body.as_bytes()).unwrap();
    assert_eq!(
        t,
        ResolvedPushTarget {
            channel_id: normalize_mm_id(ch_uuid).unwrap(),
            post_id: normalize_mm_id(post_uuid).unwrap(),
            team_id: normalize_mm_id(team_uuid).unwrap(),
            expires_at_ms: 1_700_000_000_000,
        }
    );
    assert_eq!(t.channel_id.len(), 26);
    // Uppercase MM ids normalize to canonical lowercase; empty post/team stay empty.
    let mm_upper = t.channel_id.to_ascii_uppercase();
    let t2 = parse_resolved_push_target(
        format!("{{\"channel_id\":\"{mm_upper}\",\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":1}}").as_bytes(),
    )
    .unwrap();
    assert_eq!(t2.channel_id, t.channel_id);
    assert_eq!((t2.post_id.as_str(), t2.team_id.as_str()), ("", ""));

    assert_eq!(
        parse_resolved_push_target(b"").unwrap_err(),
        CoreError::EmptyInput
    );
    for bad in [
        "{\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":1}".to_owned(), // missing channel_id
        format!("{{\"channel_id\":\"{ch_uuid}\",\"expires_at_ms\":1}}"), // missing post_id
        "{\"channel_id\":\"bad!\",\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":1}".to_owned(),
        format!("{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"bad\",\"team_id\":\"\",\"expires_at_ms\":1}}"),
        format!("{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"\",\"team_id\":\"bad\",\"expires_at_ms\":1}}"),
        format!("{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":0}}"),
        format!("{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":-5}}"),
        "not json".to_owned(),
    ] {
        let err = parse_resolved_push_target(bad.as_bytes()).unwrap_err();
        assert!(!format!("{err}{err:?}").contains("bad"));
    }
    let padded = format!("{{\"channel_id\":\"{ch_uuid}\",\"post_id\":\"\",\"team_id\":\"\",\"expires_at_ms\":1,\"pad\":\"{}\"}}", "x".repeat(16 * 1024));
    assert!(padded.len() > 16 * 1024);
    assert!(matches!(
        parse_resolved_push_target(padded.as_bytes()),
        Err(CoreError::InputTooLarge { max: 16_384, .. })
    ));
}

#[test]
fn push_dedup_tracker_fifo_capacity_clear_and_debug() {
    let mut d = PushDedupTracker::new(2);
    assert!(d.mark_if_new("r1"));
    assert!(d.mark_if_new("r2"));
    assert!(!d.mark_if_new("r1"));
    assert!(!d.mark_if_new(""));
    assert!(!d.mark_if_new("bad/ref"));
    assert!(d.mark_if_new("r3")); // evicts r1
    assert!(d.mark_if_new("r1")); // r1 was evicted, so new again (evicts r2)
    assert!(!d.mark_if_new("r3")); // r3 still present

    let dbg = format!("{d:?}");
    assert!(dbg.contains("capacity: 2") && dbg.contains("len: 2"));
    assert!(!dbg.contains("r1") && !dbg.contains("r3"));
    d.clear();
    assert!(format!("{d:?}").contains("len: 0"));
    assert!(d.mark_if_new("r3"));

    // Capacity clamps to [1, 512].
    let mut zero = PushDedupTracker::new(0);
    assert!(zero.mark_if_new("a1"));
    assert!(!zero.mark_if_new("a1"));
    assert!(zero.mark_if_new("b2"));
    assert!(zero.mark_if_new("a1"));
    let mut big = PushDedupTracker::new(10_000);
    assert!(format!("{big:?}").contains("capacity: 512"));
    for i in 0..512 {
        assert!(big.mark_if_new(&format!("k{i}")));
    }
    assert!(!big.mark_if_new("k0"));
    assert!(big.mark_if_new("k512")); // evicts k0
    assert!(big.mark_if_new("k0")); // k0 gone
}

#[test]
fn push_dedup_tracker_unmark_retry_order_and_unknown_noop() {
    let mut d = PushDedupTracker::new(3);
    assert!(d.mark_if_new("a"));
    assert!(d.mark_if_new("b"));
    assert!(d.mark_if_new("c"));
    // Middle removal preserves relative FIFO order of a, c and unknown removal is a no-op.
    d.unmark("b");
    d.unmark("never-present");
    d.unmark("bad ref");
    assert!(
        !d.mark_if_new("a"),
        "unrelated earlier ref must remain marked"
    );
    assert!(d.mark_if_new("d"));
    assert!(
        d.mark_if_new("e"),
        "evicts oldest remaining (a), not c or d"
    );
    assert!(!d.mark_if_new("c"));
    assert!(!d.mark_if_new("d"));
    assert!(!d.mark_if_new("e"));
    assert!(
        d.mark_if_new("a"),
        "a was evicted earlier, so it is fresh again"
    );

    // Unmark releases a failed slot for immediate retry and keeps capacity bounded.
    d.unmark("a");
    d.unmark("c");
    assert!(d.mark_if_new("a"));
    assert!(d.mark_if_new("c"));
    let dbg = format!("{d:?}");
    assert!(
        dbg.contains("len: 3"),
        "tracker length never exceeds capacity after unmark: {dbg}"
    );
}
