use rustchat_lite_core::events::{parse_ws_frame, WsEvent, MAX_WS_FRAME_BYTES};
use rustchat_lite_core::{normalize_mm_id, CoreError as E};
use serde_json::{from_str, to_string, Value};
use WsEvent::*;
const RAW: &str = include_str!("fixtures/v062_real.json");
const CID: &str = "29dcc059-0ab7-4e27-8a45-a0fe14684021";
fn parse_str(s: &str) -> Result<WsEvent, E> {
    parse_ws_frame(s.as_bytes())
}
fn rj(ev: &str, data: &str) -> String {
    format!("{{\"event\":\"{ev}\",\"seq\":1,\"data\":{data}}}")
}
fn resync(r: &str, extra: &str) -> String {
    format!("{{\"event\":\"resync_required\",\"data\":{{\"reason\":\"{r}\",\"connection_id\":\"{CID}\"{extra}}}}}")
}
fn post_env(post: &str, bc: &str, seq: &str) -> String {
    let p = to_string(post).unwrap();
    let d = format!("\"post\":{p},\"channel_type\":\"O\",\"sender_name\":\"u\"");
    format!("{{\"event\":\"posted\",\"seq\":{seq},\"data\":{{{d}}},\"broadcast\":{{\"channel_id\":\"{bc}\"}}}}")
}
fn is_post(ev: &WsEvent, seq: i64, id: &str, ch: &str) -> bool {
    match ev {
        Posted { seq: s, post, .. }
        | PostEdited { seq: s, post }
        | PostDeleted { seq: s, post } => *s == seq && post.id == id && post.channel_id == ch,
        _ => false,
    }
}
#[test]
fn real_fixture_frames_parse() {
    let v: Value = from_str(RAW).unwrap();
    let ids = &v["meta"]["ids"];
    let ch = ids["public_channel_id"].as_str().unwrap();
    let ua = ids["user_a_id"].as_str().unwrap();
    let pid = v["post_single"]["id"].as_str().unwrap();
    let h = parse_str(&v["ws_hello"].to_string()).unwrap();
    assert!(matches!(h, Hello { seq: 0, ref connection_id, .. } if connection_id == CID));
    assert!(matches!(&h, Hello { server_version: sv, .. } if sv == "rustchat-0.6.2"));
    let p = parse_str(&v["ws_posted"].to_string()).unwrap();
    assert!(is_post(&p, 2, pid, ch) && !p.is_snapshot_refresh());
    assert!(matches!(&p, Posted { post, .. } if post.user_id == ua));
    assert!(
        matches!(&p, Posted { channel_type: t, sender_name: n, .. } if t == "O" && n == "lite_user_a")
    );
    let e = parse_str(&v["ws_post_edited"].to_string()).unwrap();
    assert!(is_post(&e, 4, pid, ch));
    let dv: Value = from_str(v["ws_post_deleted"]["data"]["post"].as_str().unwrap()).unwrap();
    let d = parse_str(&v["ws_post_deleted"].to_string()).unwrap();
    assert!(is_post(&d, 7, dv["id"].as_str().unwrap(), ch));
    assert!(matches!(d, PostDeleted { post: p, .. } if p.delete_at > 0));
    let c = parse_str(&v["ws_channel_viewed"].to_string()).unwrap();
    assert!(matches!(c, ChannelViewed { seq: 9, ref channel_id } if channel_id == ch));
    let t = parse_str(&v["ws_typing"].to_string()).unwrap();
    assert!(matches!(t, Other { ref event, seq: Some(8) } if event == "typing"));
}
#[test]
fn resync_is_snapshot_only_and_misc_typed_events() {
    for r in "hub_lagged queue_full durable_watermark_behind durable_gap_truncated session_expired future_reason".split(' ') {
        // Even "session_expired" is replay retention expiry; auth ends via close 1008/4001/4002/4003 or HTTP 401.
        let ev = parse_str(&resync(r, "")).unwrap();
        assert!(ev.is_snapshot_refresh() && matches!(&ev, ResyncRequired { reason, last_seq: None, .. } if reason == r));
    }
    let ev = parse_str(&resync("hub_lagged", ",\"last_seq\":42")).unwrap();
    assert!(matches!(&ev, ResyncRequired { last_seq: Some(42), .. } if ev.is_snapshot_refresh()));
    let cn = normalize_mm_id(CID).unwrap();
    let d1 = format!("\"channel_id\":\"{CID}\",\"post_id\":\"{CID}\"");
    let d2 = format!("{d1},\"msg_count\":3,\"mention_count\":1");
    let u_ev = parse_str(&rj("post_unread", &format!("{{{d2}}}"))).unwrap();
    assert!(!u_ev.is_snapshot_refresh());
    assert!(matches!(&u_ev, PostUnread { channel_id: a, post_id: b, .. } if a == &cn && a == b));
    assert!(matches!(&u_ev, PostUnread { msg_count, mention_count: 1, .. } if *msg_count == 3));
    let v: Value = from_str(RAW).unwrap();
    let ub = v["meta"]["ids"]["user_b_id"].as_str().unwrap();
    let st = parse_str(&rj(
        "status_change",
        &format!("{{\"user_id\":\"{ub}\",\"status\":\"in_a_meeting\"}}"),
    ))
    .unwrap();
    assert!(
        matches!(&st, StatusChange { seq: 1, ref status, user_id } if status == "in_a_meeting" && user_id == ub)
    );
    let o = parse_str("{\"event\":\"unread_counts_updated\"}").unwrap();
    assert!(matches!(o, Other { ref event, seq: None } if event == "unread_counts_updated"));
}
#[test]
fn boundary_and_negative_frames() {
    let mk = |pad: usize| {
        let s = "x".repeat(pad);
        format!("{{\"event\":\"future_event\",\"seq\":3,\"pad\":\"{s}\"}}")
    };
    let base = mk(0).len();
    let exact = parse_str(&mk(MAX_WS_FRAME_BYTES - base));
    assert!(matches!(exact, Ok(Other { ref event, seq: Some(3) }) if event == "future_event"));
    let over = parse_str(&mk(MAX_WS_FRAME_BYTES - base + 1));
    let cap = MAX_WS_FRAME_BYTES;
    assert!(matches!(over, Err(E::InputTooLarge { actual, max }) if max == cap && actual > max));
    assert_eq!(parse_ws_frame(b""), Err(E::EmptyInput));
    assert_eq!(parse_ws_frame(b"{"), Err(E::InvalidJson));
    assert_eq!(parse_ws_frame(&[0xff, 0xfe]), Err(E::InvalidJson));
    let v: Value = from_str(RAW).unwrap();
    let post = v["ws_posted"]["data"]["post"].as_str().unwrap();
    let ch = v["meta"]["ids"]["public_channel_id"].as_str().unwrap();
    let ch_priv = v["meta"]["ids"]["private_channel_id"].as_str().unwrap();
    assert!(parse_str(&post_env(post, ch, "1")).is_ok());
    assert!(parse_str(&post_env(post, "", "1")).is_ok());
    assert!(parse_str(&format!("{{\"event\":\"{}\",\"seq\":1}}", "a".repeat(64))).is_ok());
    let mut bad_pv: Value = from_str(post).unwrap();
    bad_pv["channel_id"] = Value::String("bad-ch".into());
    #[rustfmt::skip]
    let bad: Vec<String> = vec![
        "{\"event\":\"\",\"seq\":1}".into(), "{\"event\":\"a b\",\"seq\":1}".into(), "{\"event\":\"a\nb\",\"seq\":1}".into(),
        "{\"event\":\"é\",\"seq\":1}".into(), format!("{{\"event\":\"{}\",\"seq\":1}}", "a".repeat(65)),
        post_env(post, ch_priv, "1"), post_env("not json", "", "1"), post_env(post, "bad-bc", "1"),
        rj("posted", "{\"post\":{\"id\":1},\"channel_type\":\"O\"}"),
        post_env(post, "", "-1"), post_env(post, "", "null"), post_env(&bad_pv.to_string(), "", "1"),
        "{\"event\":\"future\",\"seq\":-2}".into(), "{\"event\":\"future\",\"seq\":1e100}".into(),
        "{\"event\":\"future\",\"seq\":18446744073709551615}".into(),
        rj("channel_viewed", "{\"channel_id\":\"bad\"}"), rj("status_change", "{\"user_id\":\"bad\",\"status\":\"online\"}"),
        rj("status_change", &format!("{{\"user_id\":\"{ch}\",\"status\":\"\"}}")),
        rj("status_change", &format!("{{\"user_id\":\"{ch}\",\"status\":\"{}\"}}", "x".repeat(33))),
        resync("hub_lagged", ",\"last_seq\":-1"), resync("Hub_Lagged", ""), resync("", ""),
        resync("hub_lagged", "").replace("\"event\":", "\"seq\":-1,\"event\":"),
        v["ws_hello"].to_string().replace(CID, ""), v["ws_hello"].to_string().replace(CID, "a b"),
        v["ws_hello"].to_string().replace(CID, &"x".repeat(65)), v["ws_hello"].to_string().replace("rustchat-0.6.2", ""),
        post_env(post, "", "1").replace("\"channel_type\":\"O\"", "\"channel_type\":\"\""), resync("hub_lagged", "").replace(CID, ""),
    ];
    for b in &bad {
        let e = parse_str(b).expect_err("must reject");
        assert!(e.to_string().len() < 64);
    }
    assert!(parse_str(&resync("hub_lagged", "").replace("\"data\"", "\"seq\":0,\"data\"")).is_ok());
}
#[test]
fn lcg_mutation_fuzz_no_panic() {
    let v: Value = from_str(RAW).unwrap();
    let seed = v["ws_posted"].to_string().into_bytes();
    let (mut st, mut ok, n) = (0x9e37_79b9_7f4a_7c15_u64, 0usize, 4_000usize);
    let mut next = || {
        st = st.wrapping_mul(0x5851f42d4c957f2d).wrapping_add(1);
        st
    };
    for _ in 0..n {
        let buf = if next() % 4 == 0 {
            (0..(next() % 256)).map(|_| (next() >> 32) as u8).collect()
        } else {
            let mut b = seed.clone();
            let i = (next() as usize) % b.len();
            b[i] = (next() >> 56) as u8;
            if next() % 5 == 0 {
                b.truncate((next() as usize) % b.len());
            }
            b
        };
        ok += parse_ws_frame(&buf).is_ok() as usize;
    }
    assert!(ok > 0 && ok < n);
}
