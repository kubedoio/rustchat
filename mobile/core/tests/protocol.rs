use rustchat_lite_core::*;
use serde_json::{from_str, Value};
use CoreError::*;
// Vectors computed with Python uuid.bytes + encode_base32 from backend/src/mattermost_compat/id.rs at 9c818eb9.
#[test]
fn id_normalization_and_lcg_overflow_safety() {
    let bad_id = |s: &str| assert_eq!(normalize_mm_id(s), Err(InvalidId));
    let pairs = "00000000-0000-0000-0000-000000000000:yyyyyyyyyyyyyyyyyyyyyyyyyy|ffffffff-ffff-ffff-ffff-ffffffffffff:9999999999999999999999999h|123e4567-e89b-12d3-a456-426614174000:ne9rk39eucjp8jnsejubef4yyy|6ba7b810-9dad-11d1-80b4-00c04fd430c8:pqu5orr7iwe7dyfwydyr9ibo3y";
    for pair in pairs.split('|') {
        let (uuid, mm) = pair.split_once(':').unwrap();
        let (u, m) = (uuid.to_uppercase(), mm.to_uppercase());
        for s in [uuid, u.as_str(), mm, m.as_str()] {
            assert_eq!(normalize_mm_id(s).as_deref(), Ok(mm));
        }
    }
    for last in ['y', 'b', 'n', 'd'] {
        let s = format!("{}{last}", "y".repeat(25));
        assert_eq!(normalize_mm_id(&s).unwrap(), "y".repeat(26));
    }
    let bads = r"short|                         |123e4567-e89b-12d3-a456-42661417400g|123e4567-e89b-12d3-a456-42661417400-|123e4567e89b12d3a456426614174000|ééééééééééééé|🦀🦀🦀🦀🦀🦀";
    for s in bads.split('|') {
        bad_id(s);
    }
    bad_id(&"y".repeat(25));
    bad_id(&"y".repeat(27));
    bad_id(&" ".repeat(26));
    bad_id(&"0".repeat(26));
    bad_id(&"2".repeat(26));
    let alphabet = b"ybndrfg8ejkmcpqxot1uwisza345h769012!YZ";
    let mut state: u64 = 0x9e3779b97f4a7c15;
    for _ in 0..10_000 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut s = String::new();
        for _ in 0..(state >> 32) as usize % 40 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            s.push(alphabet[(state >> 32) as usize % alphabet.len()] as char);
        }
        if let Ok(canon) = normalize_mm_id(&s) {
            assert_eq!(canon.len(), 26);
            assert_eq!(normalize_mm_id(&canon).unwrap(), canon);
        }
    }
}
#[test]
fn bounded_json_and_lite_user_contract() {
    let bad_json = |b: &[u8]| assert_eq!(parse_bounded_json::<Value>(b), Err(InvalidJson));
    let user_err = |b: &[u8], w| assert_eq!(LiteUser::from_json(b), Err(w));
    let too_big = |r: Result<LiteUser, CoreError>| assert!(matches!(r, Err(InputTooLarge { .. })));
    assert_eq!(parse_bounded_json::<Value>(b""), Err(EmptyInput));
    bad_json(b"  \n ");
    let big = vec![b'['; MAX_JSON_BYTES + 1];
    assert!(matches!(
        parse_bounded_json::<Value>(&big),
        Err(InputTooLarge { .. })
    ));
    let exact = format!("{{\"pad\":\"{}\"}}", "a".repeat(MAX_JSON_BYTES - 10)).into_bytes();
    assert_eq!(exact.len(), MAX_JSON_BYTES);
    assert!(parse_bounded_json::<Value>(&exact).is_ok());
    let err = parse_bounded_json::<Value>(br#"{"password":"supersecret"oops"#).unwrap_err();
    assert_eq!(err, InvalidJson);
    assert!(!err.to_string().contains("supersecret"));
    // Full mm::User field set from backend/src/mattermost_compat/models.rs at 9c818eb9 + unknown fields.
    let user = LiteUser::from_json(USER_JSON.as_bytes()).unwrap();
    assert_eq!(user.id, "ne9rk39eucjp8jnsejubef4yyy");
    assert_eq!(user.username, "alice_dev");
    let text = USER_JSON;
    let s = text.replace("NE9RK39EUCJP8JNSEJUBEF4YYY", "bad!id");
    user_err(s.as_bytes(), InvalidId);
    let over64 = "a".repeat(MAX_USERNAME_BYTES + 1);
    for name in ["", over64.as_str()] {
        user_err(text.replace("alice_dev", name).as_bytes(), InvalidInput);
    }
    let max64 = "a".repeat(MAX_USERNAME_BYTES);
    assert!(LiteUser::from_json(text.replace("alice_dev", &max64).as_bytes()).is_ok());
    too_big(LiteUser::from_json(&big));
}
const USER_JSON: &str = r#"{"id":"NE9RK39EUCJP8JNSEJUBEF4YYY","create_at":1766600000000,"update_at":1766600001000,"delete_at":0,"username":"alice_dev","first_name":"Alice","last_name":"Dev","nickname":"al","email":"alice@example.com","email_verified":true,"auth_service":"","roles":"system_user","locale":"en-US","notify_props":{"mention_keys":"alice","email":"true","push":"mention"},"props":{"custom_status":{"emoji":"wave"},"future_key":[1,2]},"last_password_update":1766600000000,"last_picture_update":0,"failed_attempts":0,"mfa_active":false,"timezone":{"automaticTimezone":"UTC"},"future_unknown_v4_field":{"nested":true}}"#;
// Shaped like mm::Post / WS `posted` post payload in models.rs at 9c818eb9.
const POST_JSON: &str = r#"{"id":"ne9rk39eucjp8jnsejubef4yyy","channel_id":"NE9RK39EUCJP8JNSEJUBEF4YYY","root_id":"","message":"  hello @channel  ","props":{},"file_ids":[],"pending_post_id":"p1","is_pinned":false}"#;
#[test]
fn post_draft_from_v4_post_and_limits() {
    let draft_err =
        |ch: &str, msg: &str, root: &str, w| assert_eq!(PostDraft::new(ch, msg, root), Err(w));
    let v: Value = from_str(POST_JSON).unwrap();
    let ch = v["channel_id"].as_str().unwrap();
    let msg = v["message"].as_str().unwrap();
    let root = v["root_id"].as_str().unwrap();
    let draft = PostDraft::new(ch, msg, root).unwrap();
    assert_eq!(draft.channel_id, "ne9rk39eucjp8jnsejubef4yyy");
    assert_eq!(draft.message, "  hello @channel  ");
    assert_eq!(draft.root_id, None);
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    let reply_root = PostDraft::new(ch, "reply", uuid).unwrap().root_id;
    assert_eq!(reply_root.as_deref(), Some("ne9rk39eucjp8jnsejubef4yyy"));
    draft_err(ch, "", "", InvalidInput);
    draft_err(ch, " \n\t ", "", InvalidInput);
    draft_err("bad", "ok", "", InvalidId);
    draft_err(ch, "ok", "bad root", InvalidId);
    assert!(PostDraft::new(ch, &"é".repeat(MAX_MESSAGE_CHARS), "").is_ok());
    let long_msg = "a".repeat(MAX_MESSAGE_CHARS + 1);
    assert!(matches!(
        PostDraft::new(ch, &long_msg, ""),
        Err(InputTooLarge { .. })
    ));
}
